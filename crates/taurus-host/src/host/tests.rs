use super::*;
use crate::testing::{isolated_home, HomeGuard};
use async_trait::async_trait;
use taurus_agents::AgentTier;
use taurus_tools::builtin::fs::{ReadFile, WriteFile};
use taurus_tools::{DenyAll, Tool, ToolError};
use tempfile::TempDir;

fn tool_def(name: &str) -> taurus_provider::ToolDef {
    taurus_provider::ToolDef {
        name: name.into(),
        description: "does a thing".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }
}

#[test]
fn a_server_is_charged_for_its_own_tools_and_nothing_else() {
    let advertised = [
        tool_def(&taurus_mcp::namespaced("notes", "search")),
        tool_def(&taurus_mcp::namespaced("notes", "write")),
        tool_def(&taurus_mcp::namespaced("github", "create_issue")),
        // A built-in belongs to no server and must not land on one.
        tool_def("read_file"),
    ];
    let names = ["notes".to_string(), "github".to_string()];

    let costs = mcp_schema_tokens(&names, &advertised);

    assert_eq!(
        costs.get("notes").copied(),
        Some(usage::schema_cost(&advertised[0]) + usage::schema_cost(&advertised[1]))
    );
    assert_eq!(
        costs.get("github").copied(),
        Some(usage::schema_cost(&advertised[2]))
    );
    // Every advertised tool but the built-in, and no entry invented for it.
    assert_eq!(costs.len(), 2);
}

#[test]
fn a_server_with_no_tools_is_absent_rather_than_zero() {
    // The panel turns absence into a real zero for a connected server and
    // into "not known" for a disabled one. It can only do that if this
    // does not decide for it.
    let costs = mcp_schema_tokens(&["quiet".to_string()], &[]);
    assert!(costs.is_empty());
}

#[test]
fn a_server_whose_name_contains_the_separator_keeps_its_own_tools() {
    // `mcp__code__` prefixes `mcp__code__search__query` as surely as
    // `mcp__code__search__` does, so matching every prefix would charge one
    // tool to two servers and splitting on `__` would charge it to the
    // wrong one. The longest configured name that matches is the one that
    // registered it.
    let advertised = [
        tool_def(&taurus_mcp::namespaced("code__search", "query")),
        tool_def(&taurus_mcp::namespaced("code", "lint")),
    ];
    let names = ["code".to_string(), "code__search".to_string()];

    let costs = mcp_schema_tokens(&names, &advertised);

    assert_eq!(
        costs.get("code__search").copied(),
        Some(usage::schema_cost(&advertised[0]))
    );
    assert_eq!(
        costs.get("code").copied(),
        Some(usage::schema_cost(&advertised[1]))
    );
}

struct DenyingPrompts;

impl PermissionPromptFactory for DenyingPrompts {
    fn create(&self) -> Box<dyn PermissionPrompt> {
        Box::new(DenyAll)
    }
}

struct NoProposals;

#[async_trait]
impl ProposalSink for NoProposals {
    async fn submit(&self, _: taurus_skills::SkillProposal) {}
}

#[async_trait]
impl AgentProposalSink for NoProposals {
    async fn submit(&self, _: taurus_agents::AgentProposal) {}
}

/// A host over an isolated config home.
///
/// The guard comes back with it and must be held for the whole test:
/// `set_workspace` and `remember_session` write config as a side effect,
/// so dropping it early points those writes at the real `~/.taurus`.
pub(super) fn host(workspace: &Path) -> (Host, HomeGuard) {
    let home = isolated_home();
    // Trusted here so the tests below are about what they say they are
    // about. Nearly every one of them writes project config and then
    // asserts it took effect, which is the trusted case; the untrusted case
    // has its own tests rather than being smuggled into all of these as a
    // default. Order matters — trust is recorded under `TAURUS_HOME`, so
    // the guard has to exist first.
    crate::trust::trust(workspace).expect("trust the test workspace");
    let host = Host::new(
        workspace.to_path_buf(),
        Arc::new(DenyingPrompts),
        Arc::new(taurus_tools::Unattended),
        Arc::new(NoProposals),
        Arc::new(NoProposals),
    );
    (host, home)
}

#[tokio::test]
async fn every_turn_in_a_workspace_shares_what_its_commands_read() {
    // Built the way `build_agent` builds a turn's context. A cache per
    // turn read the whole workspace again before each turn's first
    // command; the host holds one for the workspace instead, and opening
    // a turn's checkpoints must not swap in a fresh one.
    let dir = tempfile::TempDir::new().unwrap();
    let (host, _home) = host(dir.path());
    let mut caches = Vec::new();
    for (session, prompt) in [("s1", "first turn"), ("s2", "second turn")] {
        let recorder = host
            .checkpoints()
            .await
            .begin_turn(session, dir.path(), prompt);
        let context = host
            .tool_context(CancellationToken::new())
            .await
            .with_checkpoints(recorder);
        caches.push(context.sweeps.expect("a turn's context sweeps"));
    }
    assert!(Arc::ptr_eq(&caches[0], &caches[1]));
}

fn keyed_provider(id: &str, base_url: &str) -> ProviderConfig {
    ProviderConfig {
        id: id.into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: base_url.into(),
        models: Vec::new(),
        default_model: None,
        api_key_env: None,
        api_key_header: None,
        native_tools: None,
        context_length: None,
        vision: None,
        api_prefix: None,
        thinking: None,
        wire_api: None,
        reasoning_effort: None,
        prompt_cache_key: None,
        cache_ttl: None,
    }
}

#[tokio::test]
async fn a_provider_is_built_once_so_a_turn_does_not_reach_the_keychain() {
    // Every message asks for its conversation's provider, and building one
    // reads its key out of the OS credential store — a keychain call on
    // macOS, and one that waits on a dialog when the keychain is locked.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let id = "built-once";
    host.set_providers(vec![keyed_provider(id, "http://127.0.0.1:9")])
        .await
        .unwrap();
    host.set_provider_key(id, "sk-first").await.unwrap();

    let before = secrets::reads(id);
    let first = host.provider(id).await.unwrap();
    let again = host.provider(id).await.unwrap();
    assert_eq!(
        secrets::reads(id) - before,
        1,
        "the key was read for every call rather than once"
    );
    assert!(Arc::ptr_eq(&first, &again));

    // A new key is a new provider: one built with the old key would go on
    // sending it.
    host.set_provider_key(id, "sk-second").await.unwrap();
    let rekeyed = host.provider(id).await.unwrap();
    assert!(!Arc::ptr_eq(&first, &rekeyed));
    assert_eq!(secrets::reads(id) - before, 2);

    // And an edited config, for the same reason: an edited base URL takes
    // effect on the next message, not the next launch.
    host.set_providers(vec![keyed_provider(id, "http://127.0.0.1:10")])
        .await
        .unwrap();
    let edited = host.provider(id).await.unwrap();
    assert!(!Arc::ptr_eq(&rekeyed, &edited));
}

#[tokio::test]
async fn a_reload_that_changes_no_provider_keeps_the_ones_already_built() {
    // A folder switch reloads everything. Rebuilding every provider on it cost
    // a keychain read and a fresh connection pool each, and threw away the
    // capabilities the old one had already asked its backend for.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let id = "kept-across-reloads";
    host.set_providers(vec![keyed_provider(id, "http://127.0.0.1:9")])
        .await
        .unwrap();
    host.set_provider_key(id, "sk-kept").await.unwrap();

    let before = secrets::reads(id);
    let first = host.provider(id).await.unwrap();
    host.reload_local().await;
    let again = host.provider(id).await.unwrap();
    assert!(
        Arc::ptr_eq(&first, &again),
        "an unchanged provider was rebuilt"
    );
    assert_eq!(secrets::reads(id) - before, 1);

    // And a folder whose own config changes it is not handed the old one.
    let other = TempDir::new().unwrap();
    let other = other.path().canonicalize().unwrap();
    crate::trust::trust(&other).unwrap();
    std::fs::create_dir_all(other.join(".taurus")).unwrap();
    std::fs::write(
        other.join(".taurus/providers.json"),
        format!(r#"[{{"id": "{id}", "base_url": "http://127.0.0.1:10"}}]"#),
    )
    .unwrap();
    host.set_workspace(&other).await.unwrap();
    let moved = host.provider(id).await.unwrap();
    assert!(!Arc::ptr_eq(&first, &moved), "a changed provider was kept");
}

#[tokio::test]
async fn wiring_in_semantic_search_reads_no_key_until_something_is_embedded() {
    // Every reload wires the embedding backend in, including the one a window
    // waits on before it can draw — and building a provider reads its key,
    // which on a keychain that does not trust this build is a dialog.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let id = "embeds-later";
    host.set_providers(vec![keyed_provider(id, "http://127.0.0.1:9")])
        .await
        .unwrap();
    host.set_provider_key(id, "sk-embed").await.unwrap();

    let before = secrets::reads(id);
    host.set_embedding_model("nomic-embed-text", id)
        .await
        .unwrap();
    host.reload_local().await;
    assert!(
        host.registry.read().await.get("search_code").is_some(),
        "search_code should be registered on the provider's config alone"
    );
    assert_eq!(
        secrets::reads(id) - before,
        0,
        "the key was read to wire search in"
    );

    // The first use reads it, once. Nothing answers on this port; the call
    // failing is fine, it is the read being counted.
    let deferred = host.deferred_provider(id).await.unwrap();
    assert_eq!(deferred.id(), id);
    let _ = deferred.embed("nomic-embed-text", &["x".into()]).await;
    let _ = deferred.embed("nomic-embed-text", &["y".into()]).await;
    assert_eq!(secrets::reads(id) - before, 1);
}

#[tokio::test]
async fn built_in_search_is_offered_only_once_its_model_is_downloaded() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let model = taurus_embed::DEFAULT_MODEL;
    host.set_embedding_model(model, taurus_embed::PROVIDER_ID)
        .await
        .unwrap();
    host.reload_local().await;

    // Not downloaded: no tool for the model to try, and a problem that says
    // where to go.
    assert!(host.registry.read().await.get("search_code").is_none());
    let problems: Vec<String> = host
        .problems()
        .await
        .into_iter()
        .map(|p| p.message)
        .collect();
    assert!(
        problems
            .iter()
            .any(|m| m.contains(model) && m.contains("Settings → Search")),
        "{problems:?}"
    );

    // Downloaded — files of the pinned sizes are what "installed" checks.
    let spec = taurus_embed::spec(model).unwrap();
    let folder = host.local_embeddings().files().path(spec);
    std::fs::create_dir_all(&folder).unwrap();
    for file in &spec.files {
        let f = std::fs::File::create(folder.join(file.name)).unwrap();
        f.set_len(file.bytes).unwrap();
    }
    host.reload_local().await;
    assert!(host.registry.read().await.get("search_code").is_some());
}

#[tokio::test]
async fn the_built_in_engine_refuses_a_model_it_cannot_run() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let err = host
        .set_embedding_model("nomic-embed-text", taurus_embed::PROVIDER_ID)
        .await
        .unwrap_err();
    assert!(err.contains("CodeRankEmbed"), "{err}");
    assert!(host.settings().await.embedding_model.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn the_theme_in_force_is_read_again_only_when_its_file_moves() {
    // It rides on every status push, and reading it means reading and
    // encoding its logo. Made unreadable after the first read — which moves
    // neither its length nor its time — it must still be served, because
    // nothing it was read from has changed.
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let themes = theme::ensure_themes_dir(Scope::Global, None).unwrap();
    let file = themes.join("brand.json");
    std::fs::write(&file, r##"{"name":"Brand","dark":{"ink":"#000"}}"##).unwrap();
    host.set_theme_id("brand".into()).await.unwrap();
    let name = |theme: Option<CustomTheme>| theme.map(|t| t.name);

    assert_eq!(name(host.active_theme().await).as_deref(), Some("Brand"));

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let served = name(host.active_theme().await);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        served.as_deref(),
        Some("Brand"),
        "the theme was read again though nothing it came from had moved"
    );

    // Edited, it is read again.
    std::fs::write(&file, r##"{"name":"Rebranded","dark":{"ink":"#000"}}"##).unwrap();
    assert_eq!(
        name(host.active_theme().await).as_deref(),
        Some("Rebranded")
    );
}

#[tokio::test]
async fn nothing_indexes_a_workspace_that_never_asked() {
    // Semantic search is opt-in by naming an embedding model, and the
    // warm-up must not be the thing that opts somebody in.
    let dir = tempfile::TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);

    host.warm_index().await;
    assert!(!host.indexing.busy());
}

#[tokio::test]
async fn leaving_a_workspace_stops_its_index_build() {
    // The index being built belongs to the workspace being left, and
    // finishing it would write the wrong one.
    let dir = tempfile::TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);

    let (_, cancel) = host
        .indexing
        .take_over(&tokio_util::sync::CancellationToken::new());

    let next = tempfile::TempDir::new().unwrap();
    host.set_workspace(next.path()).await.unwrap();
    assert!(cancel.is_cancelled());
    assert!(!host.indexing.busy());
}

/// Registers a dataset the way `load_dataset` does, so the reads below
/// have something to read.
fn load_csv(host: &Host, workspace: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(workspace.join("data")).unwrap();
    let relative = format!("data/{name}.csv");
    std::fs::write(workspace.join(&relative), body).unwrap();
    let dir = taurus_data::data_dir(
        &config::home_dir(),
        &crate::sessions::workspace_key(workspace),
    );
    let _ = host;
    taurus_data::catalog::register(
        &dir,
        taurus_data::Dataset {
            name: name.to_string(),
            path: relative,
            format: taurus_data::Format::Csv,
        },
    )
    .unwrap();
}

/// The read the query box's completion runs on: every table, its columns,
/// and nothing that would need the file to be scanned.
#[tokio::test]
async fn every_loaded_table_reports_its_columns_without_being_counted() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(dir.path());
    load_csv(
        &host,
        dir.path(),
        "events",
        "user_id,event\n1,view\n2,click\n",
    );
    load_csv(&host, dir.path(), "users", "user_id,country\n1,SE\n");

    let found = host.dataset_schemas().await;
    let named: Vec<&str> = found.iter().map(|(d, _)| d.name.as_str()).collect();
    assert_eq!(named, vec!["events", "users"]);

    let columns: Vec<&str> = found[0].1.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(columns, vec!["user_id", "event"]);
    // A CSV keeps no count, and this call is the one that refuses to read
    // the file to find one. Saying nothing beats saying a guess.
    assert_eq!(found[0].1.rows, None);
}

/// The property that makes this usable for completion: one dead entry must
/// not cost the reader the tables that are fine. Opening the missing one in
/// the pane still says so, from the read that actually needed it.
#[tokio::test]
async fn a_dataset_whose_file_has_gone_is_left_out_rather_than_failing_the_call() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(dir.path());
    load_csv(&host, dir.path(), "events", "user_id,event\n1,view\n");
    load_csv(&host, dir.path(), "gone", "a\n1\n");
    std::fs::remove_file(dir.path().join("data/gone.csv")).unwrap();

    let found = host.dataset_schemas().await;
    assert_eq!(
        found
            .iter()
            .map(|(d, _)| d.name.as_str())
            .collect::<Vec<_>>(),
        vec!["events"]
    );
    // And the list itself still has both, because forgetting one is a
    // decision the person makes rather than one a failed read makes.
    assert_eq!(host.datasets().await.len(), 2);
}

/// Writes an agent file into a workspace's `.taurus/agents`.
fn write_agent(workspace: &Path, name: &str, frontmatter: &str) {
    let dir = workspace.join(".taurus/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.md")),
        format!("---\nname: {name}\ndescription: does {name}\n{frontmatter}---\n\nBe {name}.\n"),
    )
    .unwrap();
}

pub(super) fn write_settings(workspace: &Path, json: &str) {
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(workspace.join(".taurus/settings.json"), json).unwrap();
}

/// How many agents a roster has before anything is read from disk. Derived,
/// so that shipping another built-in is a change to one file rather than to
/// every test that happens to count the roster.
fn builtins() -> usize {
    taurus_agents::builtin::definitions().len()
}

/// A delegation driven through the real wiring: the host builds the agent,
/// the agent's own registry carries the spawn tool, and the child runs
/// under whatever recorder `build_agent` attached.
///
/// The unit tests either side of this one prove that a recorder records and
/// that the host can build one. This is the only test that would notice
/// nobody had connected them.
#[tokio::test]
async fn a_delegation_leaves_its_transcript_under_the_conversation_that_spawned_it() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);

    // Parent asks for a delegation, child answers, parent wraps up. One
    // queue serves both, in the order the two turns actually run.
    let provider = taurus_core::testing::FakeProvider::new(vec![
        taurus_core::testing::ScriptedTurn::tool_call(
            "call1",
            taurus_core::SPAWN_TOOL,
            serde_json::json!({
                "agent_type": "explorer",
                "prompt": "Look through this project and report what is in it."
            }),
        ),
        taurus_core::testing::ScriptedTurn::text("Nothing but a temp directory."),
        taurus_core::testing::ScriptedTurn::text("It is empty."),
    ]);

    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "what is in this project?",
                unattended: None,
            },
        )
        .await;

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("what is in this project?"),
            tx,
        )
        .await
        .expect("the turn should finish");
    drain.await.unwrap();

    let delegates = crate::sessions::list_subagents("conversation1");
    assert_eq!(delegates.len(), 1, "{delegates:#?}");
    assert_eq!(delegates[0].agent.as_deref(), Some("explorer"));

    let child = crate::sessions::load_subagent("conversation1", &delegates[0].id)
        .expect("the delegate's own conversation should be readable");
    assert!(child.session.messages[0]
        .text()
        .contains("Look through this project"));
    assert!(
        child
            .session
            .messages
            .iter()
            .any(|m| m.text().contains("Nothing but a temp directory.")),
        "the child's answer is in its own transcript, not only in the parent's tool result"
    );
}

/// Runs one turn that asks for two explorers in the same round, and returns
/// how many of them had to wait for a slot.
async fn delegates_queued_with(settings: &str) -> usize {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(&workspace, settings);
    let (host, _home) = host(&workspace);
    host.reload().await;

    let explore = |id| {
        (
            id,
            taurus_core::SPAWN_TOOL,
            serde_json::json!({ "agent_type": "explorer", "prompt": "Report what is here." }),
        )
    };
    let provider = taurus_core::testing::FakeProvider::new(vec![
        taurus_core::testing::ScriptedTurn::tool_calls(vec![explore("a"), explore("b")]),
        taurus_core::testing::ScriptedTurn::text("Nothing."),
        taurus_core::testing::ScriptedTurn::text("Nothing."),
        taurus_core::testing::ScriptedTurn::text("It is empty."),
    ]);
    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "what is here?",
                unattended: None,
            },
        )
        .await;

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let collect = tokio::spawn(async move {
        let mut queued = 0;
        while let Some(event) = rx.recv().await {
            if let taurus_core::UiEvent::DelegateActivity {
                step: taurus_tools::DelegateStep::Queued { .. },
                ..
            } = event
            {
                queued += 1;
            }
        }
        queued
    });
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("what is here?"),
            tx,
        )
        .await
        .expect("the turn should finish");
    collect.await.unwrap()
}

/// The setting has to reach the spawn tool a turn is built with, not only
/// the settings file: this is the test that would notice the turn still
/// reading the compiled-in default.
#[tokio::test]
async fn a_turn_runs_as_many_delegates_at_once_as_settings_allow() {
    assert_eq!(
        delegates_queued_with(r#"{"max_concurrent_agents": 1}"#).await,
        1
    );
    assert_eq!(
        delegates_queued_with(r#"{"max_concurrent_agents": 2}"#).await,
        0
    );
}

fn agent_problems(problems: &[Problem]) -> Vec<String> {
    problems
        .iter()
        .filter(|p| p.source == ProblemSource::Agents)
        .map(|p| p.message.clone())
        .collect()
}

#[tokio::test]
async fn a_machine_with_no_agents_directory_still_has_the_builtins() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;

    let names: Vec<String> = host.agents().await.into_iter().map(|a| a.name).collect();
    assert_eq!(
        names,
        vec![
            "coder".to_string(),
            "explorer".to_string(),
            "worker".to_string()
        ]
    );
    assert!(agent_problems(&host.problems().await).is_empty());
}

#[tokio::test]
async fn retuning_an_agent_keeps_everything_else_in_its_file() {
    // The trap this exists for: the editor's save path rebuilds a file from
    // an `AgentProposal`, which drops `model:` and `provider:` on purpose —
    // a model does not get to choose what its delegate costs. Reusing it to
    // change one number would silently strip both from a file whose author
    // set them by hand.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(
        &workspace,
        "reviewer",
        "tools: [read_file, grep]\nmax_iterations: 12\nmodel: gpt-4o\nprovider: apim\n",
    );

    let (host, _home) = host(&workspace);
    host.reload().await;
    host.set_agent_iterations("reviewer", 40).await.unwrap();

    let agent = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "reviewer")
        .expect("reviewer should still be on the roster");
    assert_eq!(agent.max_iterations, 40);
    assert_eq!(agent.model.as_deref(), Some("gpt-4o"));
    assert_eq!(agent.provider.as_deref(), Some("apim"));
    assert_eq!(
        agent.tools.as_deref(),
        Some(&["read_file".to_string(), "grep".to_string()][..])
    );

    // The body is this agent's system prompt; losing it would leave a file
    // the loader rejects.
    let text = std::fs::read_to_string(workspace.join(".taurus/agents/reviewer.md")).unwrap();
    assert!(text.contains("Be reviewer."), "{text}");
}

#[tokio::test]
async fn retuning_a_builtin_writes_an_override_rather_than_failing() {
    // A built-in has no file. Refusing would make the control dead on the
    // three agents that ship, which are the ones most likely to need
    // retuning before anyone has written one of their own.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    let path = host.set_agent_iterations("worker", 45).await.unwrap();
    assert!(path.ends_with("worker.md"), "{path}");
    assert!(std::path::Path::new(&path).exists(), "{path} should exist");

    let worker = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "worker")
        .expect("worker should still be on the roster");
    assert_eq!(worker.max_iterations, 45);
    // The copy shadows the built-in rather than joining it — one `worker`,
    // not two.
    assert_eq!(
        host.agents()
            .await
            .iter()
            .filter(|a| a.name == "worker")
            .count(),
        1
    );
}

#[tokio::test]
async fn an_agents_limit_is_clamped_to_the_same_ceiling_a_file_is() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(&workspace, "reviewer", "max_iterations: 12\n");

    let (host, _home) = host(&workspace);
    host.reload().await;
    host.set_agent_iterations("reviewer", 100_000)
        .await
        .unwrap();

    let agent = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "reviewer")
        .unwrap();
    assert_eq!(agent.max_iterations, taurus_agents::MAX_ITERATIONS_LIMIT);
}

#[tokio::test]
async fn retuning_an_agent_nobody_has_says_so() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    let err = host.set_agent_iterations("nobody", 30).await.unwrap_err();
    assert!(err.contains("nobody"), "{err}");
}

#[tokio::test]
async fn a_project_agent_file_joins_the_roster() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(&workspace, "reviewer", "tools: [read_file, grep]\n");

    let (host, _home) = host(&workspace);
    host.reload().await;

    let agents = host.agents().await;
    let reviewer = agents.iter().find(|a| a.name == "reviewer").unwrap();
    assert_eq!(reviewer.tier, AgentTier::Project);
    assert_eq!(
        reviewer.tools.as_deref(),
        Some(["read_file", "grep"].map(String::from).as_slice())
    );
    assert!(reviewer.degraded.is_none());
}

#[tokio::test]
async fn an_agent_whose_whole_tool_list_was_disabled_is_refused_not_widened() {
    // The one failure in this feature that widens a permission rather than
    // breaking a feature: an empty scope means *every* tool downstream, so
    // an agent the user narrowed must never arrive there by attrition.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(&workspace, r#"{"disabled_tools": ["run_command"]}"#);
    write_agent(&workspace, "shell-only", "tools: [run_command]\n");

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(
        !host.agents().await.iter().any(|a| a.name == "shell-only"),
        "an agent with nothing left to be scoped to must not stay in the roster"
    );
    let reported = agent_problems(&host.problems().await);
    assert!(
        reported.iter().any(|m| m.contains("refused")),
        "the refusal must be reported, not silent: {reported:?}"
    );
}

#[tokio::test]
async fn an_agent_that_loses_only_some_tools_is_degraded_and_kept() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(&workspace, r#"{"disabled_tools": ["run_command"]}"#);
    write_agent(&workspace, "mixed", "tools: [read_file, run_command]\n");

    let (host, _home) = host(&workspace);
    host.reload().await;

    let agents = host.agents().await;
    let mixed = agents.iter().find(|a| a.name == "mixed").unwrap();
    assert!(mixed
        .degraded
        .as_ref()
        .is_some_and(|d| d.contains("run_command")));
}

#[tokio::test]
async fn an_agent_naming_an_unconfigured_provider_loads_degraded() {
    // A repo can ship an agent that names a cloud model without breaking for
    // the contributor who runs Ollama only.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(
        &workspace,
        "cloud-thinker",
        "model: gpt-5\nprovider: not-configured\n",
    );

    let (host, _home) = host(&workspace);
    host.reload().await;

    let agents = host.agents().await;
    let agent = agents.iter().find(|a| a.name == "cloud-thinker").unwrap();
    let reason = agent.degraded.as_ref().expect("it should say why");
    assert!(reason.contains("not-configured"));
    assert!(
        reason.contains("session's model"),
        "and what it falls back to"
    );

    // Degradation is not a problem: the agent still runs, so there is
    // nothing for the status strip to send anyone to fix.
    assert!(agent_problems(&host.problems().await).is_empty());
}

fn write_providers(workspace: &Path, json: &str) {
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(workspace.join(".taurus/providers.json"), json).unwrap();
}

fn route(provider: &str, model: &str) -> crate::config::ModelRoute {
    crate::config::ModelRoute {
        provider: provider.into(),
        model: model.into(),
    }
}

/// Where each agent will run, as `provider/model`, or `session/model` for a
/// model on the conversation's provider. Absent means the conversation's own.
async fn runs_on(host: &Host, agent: &str) -> Option<String> {
    let models = host.agent_models.read().await;
    let over = models.get(agent)?;
    let provider = over.provider.as_ref().map_or("session", |p| p.id());
    Some(format!("{provider}/{}", over.model))
}

#[tokio::test]
async fn delegates_follow_their_routes_but_a_usable_file_model_wins() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_providers(
        &workspace,
        r#"[{"id": "local", "kind": "ollama", "base_url": "http://127.0.0.1:9"}]"#,
    );
    write_agent(&workspace, "plain", "");
    write_agent(&workspace, "special", "");
    write_agent(&workspace, "pinned", "model: big\nprovider: local\n");
    write_agent(
        &workspace,
        "stranded",
        "model: gpt-5\nprovider: not-configured\n",
    );

    let (host, _home) = host(&workspace);
    host.reload().await;
    host.set_routes(crate::config::ModelRoutes {
        delegate: Some(route("local", "small")),
        agents: BTreeMap::from([("special".into(), route("", "mid"))]),
        ..Default::default()
    })
    .await
    .unwrap();

    assert_eq!(
        runs_on(&host, "plain").await.as_deref(),
        Some("local/small")
    );
    // By name, over the route for every delegate; an empty provider is the
    // conversation's.
    assert_eq!(
        runs_on(&host, "special").await.as_deref(),
        Some("session/mid")
    );
    // The file is the more specific statement, and it can be honored.
    assert_eq!(runs_on(&host, "pinned").await.as_deref(), Some("local/big"));
    // It can't be here, so the route takes over rather than the session.
    assert_eq!(
        runs_on(&host, "stranded").await.as_deref(),
        Some("local/small")
    );

    let agents = host.agents().await;
    let find = |name: &str| agents.iter().find(|a| a.name == name).unwrap();
    assert_eq!(find("plain").route.as_deref(), Some("local/small"));
    assert_eq!(find("pinned").route, None, "its own file decided");
    let reason = find("stranded").degraded.as_deref().unwrap();
    assert!(
        reason.contains("its Settings route, local/small"),
        "{reason}"
    );
}

#[tokio::test]
async fn a_route_to_a_provider_that_isnt_configured_is_refused() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(dir.path());
    host.reload().await;

    let err = host
        .set_routes(crate::config::ModelRoutes {
            review: Some(route("nowhere", "m")),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(
        err.contains("review route") && err.contains("'nowhere'"),
        "{err}"
    );
    assert_eq!(host.routes().await, crate::config::ModelRoutes::default());
}

#[tokio::test]
async fn a_route_whose_provider_has_no_key_is_a_problem_and_its_job_falls_back() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_providers(
        &workspace,
        r#"[{"id": "local", "kind": "ollama", "base_url": "http://127.0.0.1:9"},
            {"id": "route-test-keyless", "kind": "anthropic", "base_url": "http://127.0.0.1:9"}]"#,
    );
    write_agent(&workspace, "plain", "");

    let (host, _home) = host(&workspace);
    host.reload().await;
    host.set_routes(crate::config::ModelRoutes {
        delegate: Some(route("route-test-keyless", "haiku")),
        review: Some(route("route-test-keyless", "opus")),
        ..Default::default()
    })
    .await
    .unwrap();

    let problems: Vec<String> = host
        .problems()
        .await
        .into_iter()
        .filter(|p| p.source == ProblemSource::Routes)
        .map(|p| p.message)
        .collect();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].contains("has no API key"), "{problems:?}");
    assert!(problems[0].contains("conversation's model"), "{problems:?}");

    // Neither job is refused: each runs on the conversation's model.
    assert_eq!(runs_on(&host, "plain").await, None);
    let conversation = host.provider("local").await.unwrap();
    let (provider, model) = host
        .routed(RouteJob::Review, conversation, "qwen3:8b")
        .await;
    assert_eq!((provider.id(), model.as_str()), ("local", "qwen3:8b"));
}

#[tokio::test]
async fn a_job_with_a_usable_route_runs_on_it() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_providers(
        &workspace,
        r#"[{"id": "local", "kind": "ollama", "base_url": "http://127.0.0.1:9"},
            {"id": "other", "kind": "ollama", "base_url": "http://127.0.0.1:10"}]"#,
    );
    let (host, _home) = host(&workspace);
    host.reload().await;
    host.set_routes(crate::config::ModelRoutes {
        utility: Some(route("other", "gemma3")),
        review: Some(route("", "qwen3:32b")),
        ..Default::default()
    })
    .await
    .unwrap();

    let conversation = host.provider("local").await.unwrap();
    let (provider, model) = host
        .routed(RouteJob::Utility, conversation.clone(), "qwen3:8b")
        .await;
    assert_eq!((provider.id(), model.as_str()), ("other", "gemma3"));
    // An empty provider is a different model on the conversation's.
    let (provider, model) = host
        .routed(RouteJob::Review, conversation, "qwen3:8b")
        .await;
    assert_eq!((provider.id(), model.as_str()), ("local", "qwen3:32b"));
}

#[tokio::test]
async fn an_oversized_roster_reports_what_it_costs() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    // Descriptions are capped at 200 characters each, so this is what
    // "too many agents" looks like: enough of them to be worth saying.
    for i in 0..20 {
        let name = format!("agent-{i:02}");
        let agents_dir = workspace.join(".taurus/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join(format!("{name}.md")),
            format!(
                "---\nname: {name}\ndescription: {}\n---\n\nBe {name}.\n",
                "x".repeat(180)
            ),
        )
        .unwrap();
    }

    let (host, _home) = host(&workspace);
    host.reload().await;

    let reported = agent_problems(&host.problems().await);
    assert!(
        reported
            .iter()
            .any(|m| m.contains("characters of every request")),
        "an expense this size should be visible, not silent: {reported:?}"
    );
    assert_eq!(
        host.agents().await.len(),
        builtins() + 20,
        "and nothing is dropped for it"
    );
}

#[tokio::test]
async fn a_rescan_picks_up_a_file_written_since_the_reload() {
    // The drawer's whole job. Editing a file and reopening the drawer to see
    // the old catalog is the feature not working, not a papercut.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(host.agents().await.len(), builtins());

    write_agent(&workspace, "late-arrival", "");
    host.rescan_agents().await;

    assert!(host.agents().await.iter().any(|a| a.name == "late-arrival"));
}

#[tokio::test]
async fn a_rescan_that_finds_nothing_new_says_so() {
    // Opening a drawer and returning to the window both rescan, and each
    // pushes a status only when the rescan moved something the shell
    // shows. A rescan that always said it had would rebuild the whole
    // status — git included — on every alt-tab.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(!host.rescan_agents().await, "the same roster, read again");
    assert!(!host.rescan_skills().await, "the same library, read again");
    assert!(!host.refresh_config().await, "nothing on disk moved");

    write_agent(&workspace, "late-arrival", "");
    assert!(host.rescan_agents().await, "a new agent is a new count");
}

#[tokio::test]
async fn a_rescan_clears_a_problem_the_user_has_since_fixed() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus/agents")).unwrap();
    let broken = workspace.join(".taurus/agents/broken.md");
    std::fs::write(&broken, "not an agent file").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(agent_problems(&host.problems().await).len(), 1);

    std::fs::remove_file(&broken).unwrap();
    host.rescan_agents().await;

    assert!(agent_problems(&host.problems().await).is_empty());
}

#[tokio::test]
async fn a_rescan_leaves_other_sources_problems_alone() {
    // The problem list is shared. A rescan that swept it would silently
    // clear a providers.json error nobody had fixed.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(workspace.join(".taurus/providers.json"), "{ not json").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    let before = host.problems_from(&[ProblemSource::Providers]).await.len();
    assert!(before > 0);

    host.rescan_agents().await;
    assert_eq!(
        host.problems_from(&[ProblemSource::Providers]).await.len(),
        before
    );
}

#[tokio::test]
async fn reload_registers_the_skill_tools_alongside_the_builtins() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;

    let tools = host.tool_names().await;
    for expected in ["read_file", "run_command", "load_skill"] {
        assert!(tools.iter().any(|t| t == expected), "missing {expected}");
    }
    // The spawn tool is deliberately absent here; it is added per turn.
    assert!(!tools.iter().any(|t| t == taurus_core::SPAWN_TOOL));
    // So is the proposal tool, which a delegate must not reach.
    assert!(!tools.iter().any(|t| t == taurus_skills::PROPOSE_TOOL));
    assert!(turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_skills::PROPOSE_TOOL));
}

#[tokio::test]
async fn the_agent_proposal_tool_follows_its_own_setting() {
    // Two capabilities, two switches. Wanting the model to write procedures
    // is no reason to want it writing delegates, and the schemas are paid
    // for separately on every request.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"agent_synthesis_enabled": false}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let tools = turn_tools(&host).await;
    assert!(!tools.iter().any(|t| t == taurus_core::PROPOSE_AGENT_TOOL));
    assert!(
        tools.iter().any(|t| t == taurus_skills::PROPOSE_TOOL),
        "turning one off must not take the other with it"
    );
}

#[tokio::test]
async fn toggling_agent_synthesis_adds_and_removes_the_tool_without_a_reload() {
    // A checkbox must not restart every MCP server to take effect, which is
    // what rebuilding the registry here would do.
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;
    assert!(turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_core::PROPOSE_AGENT_TOOL));

    host.set_agent_synthesis(false).await.unwrap();
    assert!(!turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_core::PROPOSE_AGENT_TOOL));

    host.set_agent_synthesis(true).await.unwrap();
    assert!(turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_core::PROPOSE_AGENT_TOOL));
}

#[tokio::test]
async fn the_proposal_tool_is_not_advertised_when_synthesis_is_off() {
    // Its schema is one of the largest the harness ships, and with the
    // setting off nothing in the prompt tells the model what it is for.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"skill_synthesis_enabled": false}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let tools = turn_tools(&host).await;
    assert!(!tools.iter().any(|t| t == taurus_skills::PROPOSE_TOOL));
    // The rest of the skill tools are about using skills, not writing them.
    assert!(tools.iter().any(|t| t == "load_skill"));
}

#[tokio::test]
async fn toggling_synthesis_adds_and_removes_the_tool_without_a_reload() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;
    assert!(turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_skills::PROPOSE_TOOL));

    host.set_skill_synthesis(false).await.unwrap();
    assert!(!turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_skills::PROPOSE_TOOL));

    host.set_skill_synthesis(true).await.unwrap();
    assert!(turn_tools(&host)
        .await
        .iter()
        .any(|t| t == taurus_skills::PROPOSE_TOOL));
}

/// An MCP tool with no server behind it: what the registry holds, without a
/// process to start.
struct StandIn(String);

#[async_trait]
impl Tool for StandIn {
    fn name(&self) -> &str {
        &self.0
    }
    fn description(&self) -> &str {
        "a stand-in for a server's tool"
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    fn effect(&self) -> taurus_tools::Effect {
        taurus_tools::Effect::Execute
    }
    async fn execute(
        &self,
        _: serde_json::Value,
        _: &taurus_tools::ToolContext,
    ) -> taurus_tools::ToolResult {
        Err(ToolError::Rejected("a stand-in has no server".into()))
    }
}

/// An `mcp.json` naming one server that starts and then never answers, so a
/// reload that reaches it stays there for as long as a test is looking.
fn a_server_that_never_answers(home: &Path) {
    let (command, args) = if cfg!(windows) {
        (
            "powershell",
            r#"["-NoProfile", "-Command", "Start-Sleep -Seconds 20"]"#,
        )
    } else {
        ("sleep", r#"["20"]"#)
    };
    std::fs::write(
        taurus_mcp::config::config_file(home),
        format!(r#"{{"mcpServers": {{"silent": {{"command": "{command}", "args": {args}}}}}}}"#),
    )
    .unwrap();
}

/// Polls `reload` until it is waiting on something, and fails if it
/// finishes instead.
async fn until_waiting(
    reload: std::pin::Pin<&mut impl std::future::Future<Output = ()>>,
    why: &str,
) {
    tokio::select! {
        _ = reload => panic!("{why}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
    }
}

#[tokio::test]
async fn a_turn_that_starts_while_servers_reconnect_sees_no_dead_tools() {
    // A reload shuts the old connections down before it starts the new
    // ones. A tool still registered in between points at a connection that
    // is gone and fails every call; no tool at all is something a turn can
    // work without.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    let old = taurus_mcp::namespaced("silent", "search");
    host.registry
        .write()
        .await
        .register(Arc::new(StandIn(old.clone())));
    a_server_that_never_answers(home.path());

    let reload = host.reload_mcp();
    tokio::pin!(reload);
    until_waiting(reload.as_mut(), "a server that never answers was answered").await;

    assert!(
        !host.tool_names().await.contains(&old),
        "a tool whose connection is closed is still offered mid-reload"
    );
}

#[tokio::test]
async fn a_second_mcp_reload_waits_for_the_one_in_flight() {
    // The MCP panel starts a reload on every save. One running alongside
    // another shuts down what the first has just connected, and the first
    // then registers tools that point at nothing.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    a_server_that_never_answers(home.path());

    let first = host.reload_mcp();
    tokio::pin!(first);
    until_waiting(first.as_mut(), "a server that never answers was answered").await;

    // Nothing to connect to this time, so on its own this one is instant.
    std::fs::write(
        taurus_mcp::config::config_file(home.path()),
        r#"{"mcpServers": {}}"#,
    )
    .unwrap();
    let second = host.reload_mcp();
    tokio::pin!(second);
    until_waiting(
        second.as_mut(),
        "a second reload ran alongside the one in flight",
    )
    .await;
}

/// What this binary does when a test below starts it as an MCP server. See
/// `taurus_mcp::testing`.
#[test]
#[ignore = "started as a server by the MCP reload tests, not run on its own"]
fn stand_in_mcp_server() {
    taurus_mcp::testing::serve();
}

fn stand_in(tools: &[&str]) -> taurus_mcp::ServerConfig {
    taurus_mcp::testing::stand_in("host::tests::stand_in_mcp_server", tools)
}

/// Writes one layer's `mcp.json`. Built as JSON rather than formatted, because
/// the stand-in's command is a path, and on Windows a path is backslashes.
fn write_mcp(dir: &Path, servers: &[(&str, taurus_mcp::ServerConfig)]) {
    let servers: serde_json::Map<String, serde_json::Value> = servers
        .iter()
        .map(|(name, server)| (name.to_string(), serde_json::to_value(server).unwrap()))
        .collect();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        taurus_mcp::config::config_file(dir),
        serde_json::json!({ "mcpServers": servers }).to_string(),
    )
    .unwrap();
}

/// The registered tool of that name, to compare by identity: a server left
/// running hands back the very tool it registered, and one started again
/// makes a new one.
async fn registered(host: &Host, name: &str) -> Option<Arc<dyn Tool>> {
    host.registry.read().await.get(name)
}

async fn connected(host: &Host, server: &str) -> bool {
    host.mcp_statuses()
        .await
        .iter()
        .any(|status| status.name == server && status.connected)
}

#[tokio::test]
async fn a_folder_switch_leaves_a_global_server_running() {
    // The finding this closes: a switch restarted every server, global ones
    // included, and four of them took 1.7 seconds to come back with nothing
    // about them changed.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    write_mcp(home.path(), &[("notes", stand_in(&["search"]))]);
    host.reload_mcp().await;
    let search = taurus_mcp::namespaced("notes", "search");
    let before = registered(&host, &search)
        .await
        .expect("the server connected");

    let other = TempDir::new().unwrap();
    host.set_workspace(other.path()).await.unwrap();
    host.reload_mcp().await;

    let after = registered(&host, &search)
        .await
        .expect("its tool survived the switch");
    assert!(
        Arc::ptr_eq(&before, &after),
        "a server nothing about had changed was started again"
    );
    assert!(connected(&host, "notes").await);
}

#[tokio::test]
async fn a_folder_that_changes_or_drops_a_server_restarts_or_stops_it() {
    // What a folder does to a server, it does through its layer of
    // `mcp.json`. So a switch is a restart for exactly the servers whose
    // merged entry differs between the two folders, and a stop for the ones
    // only the old folder named.
    let dir = TempDir::new().unwrap();
    let first = dir.path().canonicalize().unwrap();
    let (host, home) = host(&first);
    write_mcp(home.path(), &[("notes", stand_in(&["search"]))]);
    write_mcp(
        &config::workspace_dir(&first),
        &[("project", stand_in(&["build"]))],
    );
    host.reload_mcp().await;
    let search = taurus_mcp::namespaced("notes", "search");
    let build = taurus_mcp::namespaced("project", "build");
    let before = registered(&host, &search).await.unwrap();
    assert!(registered(&host, &build).await.is_some());

    // The second folder overrides the global server with an entry of its own.
    let other = TempDir::new().unwrap();
    let second = other.path().canonicalize().unwrap();
    let mut overridden = stand_in(&["search"]);
    if let taurus_mcp::ServerConfig::Stdio { env, .. } = &mut overridden {
        env.insert("NOTES_DIR".into(), "docs".into());
    }
    write_mcp(&config::workspace_dir(&second), &[("notes", overridden)]);
    crate::trust::trust(&second).unwrap();
    host.set_workspace(&second).await.unwrap();
    host.reload_mcp().await;

    let after = registered(&host, &search)
        .await
        .expect("the override connected");
    assert!(
        !Arc::ptr_eq(&before, &after),
        "a server whose entry the folder changed kept running as it was"
    );
    assert!(
        registered(&host, &build).await.is_none(),
        "a server only the old folder named still offers its tools"
    );
    let names: Vec<String> = host
        .mcp_statuses()
        .await
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, ["notes"]);
}

#[tokio::test]
async fn reconnect_restarts_a_server_whose_entry_did_not_change() {
    // Pressed for a server that has hung while its entry stayed the same, and
    // done after a sign-in, whose credentials only a new connection reads. A
    // reload that kept it would be a button that does nothing.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    write_mcp(
        home.path(),
        &[
            ("notes", stand_in(&["search"])),
            ("git", stand_in(&["log"])),
        ],
    );
    host.reload_mcp().await;
    let search = taurus_mcp::namespaced("notes", "search");
    let log = taurus_mcp::namespaced("git", "log");
    let notes = registered(&host, &search).await.unwrap();
    let git = registered(&host, &log).await.unwrap();

    host.restart_mcp(taurus_mcp::Restart::Server("git")).await;
    assert!(Arc::ptr_eq(
        &notes,
        &registered(&host, &search).await.unwrap()
    ));
    let git_again = registered(&host, &log).await.unwrap();
    assert!(!Arc::ptr_eq(&git, &git_again), "the named server was kept");

    host.restart_mcp(taurus_mcp::Restart::All).await;
    assert!(!Arc::ptr_eq(
        &notes,
        &registered(&host, &search).await.unwrap()
    ));
    assert!(!Arc::ptr_eq(
        &git_again,
        &registered(&host, &log).await.unwrap()
    ));
    assert!(connected(&host, "notes").await && connected(&host, "git").await);
}

#[tokio::test]
async fn a_dead_servers_tools_leave_the_registry_until_a_reconnect() {
    // The finding this closes: the panel learned the server was gone, but its
    // tools stayed registered, so every later turn offered the model tools
    // that could only fail. Now a death takes them out the way a disconnect
    // does, and the reload Reconnect runs puts them back.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    write_mcp(
        home.path(),
        &[
            ("notes", stand_in(&["search"])),
            ("git", stand_in(&["log"])),
        ],
    );
    host.reload_mcp().await;
    let search = taurus_mcp::namespaced("notes", "search");
    let log = taurus_mcp::namespaced("git", "log");
    // What a turn under way holds: its own copy of the registry.
    let turn = host.registry.read().await.clone();

    // Every server's process, ended without the manager dropping a connection:
    // what a crash looks like from here.
    host.mcp.end_all_now();
    let context = host.tool_context(CancellationToken::new()).await;
    let error = turn
        .get(&search)
        .unwrap()
        .execute(serde_json::json!({}), &context)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("'notes' server"), "{error}");
    assert!(!connected(&host, "notes").await);
    assert!(
        registered(&host, &search).await.is_none(),
        "the next turn is still offered a dead server's tool"
    );
    assert!(
        registered(&host, &log).await.is_some(),
        "git's death has not been noticed yet, so its tools stay"
    );

    host.reload_mcp().await;
    assert!(registered(&host, &search).await.is_some());
    assert!(connected(&host, "notes").await);
}

#[tokio::test]
async fn a_kept_servers_tool_follows_the_disabled_setting() {
    // A kept server's tools were registered by an earlier reload, under an
    // earlier reading of the settings. Switching one off must take it out
    // without restarting the server, and switching it back on must bring it
    // back the same way — the local half cannot, having nothing to carry.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    write_mcp(home.path(), &[("notes", stand_in(&["search", "write"]))]);
    host.reload().await;
    let search = taurus_mcp::namespaced("notes", "search");
    let write = taurus_mcp::namespaced("notes", "write");
    let kept = registered(&host, &write).await.unwrap();

    let settings = config::workspace_dir(&workspace).join("settings.json");
    std::fs::create_dir_all(config::workspace_dir(&workspace)).unwrap();
    std::fs::write(&settings, format!(r#"{{"disabled_tools": ["{search}"]}}"#)).unwrap();
    host.reload().await;
    assert!(registered(&host, &search).await.is_none());
    assert!(Arc::ptr_eq(
        &kept,
        &registered(&host, &write).await.unwrap()
    ));

    std::fs::write(&settings, r#"{"disabled_tools": []}"#).unwrap();
    host.reload().await;
    assert!(
        registered(&host, &search).await.is_some(),
        "a tool switched back on stayed off because its server was kept"
    );
    assert!(Arc::ptr_eq(
        &kept,
        &registered(&host, &write).await.unwrap()
    ));
}

#[tokio::test]
async fn reloading_mcp_leaves_every_other_tool_where_it_was() {
    // The reason this is narrower than `reload`: a change to `mcp.json`
    // cannot affect a skill, an agent, or a provider, and restarting them to
    // pick one up costs a visible pause on every save in the panel. The
    // invariant is that the registry comes back with everything that was not
    // an MCP tool still in it.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    host.reload().await;

    let before = host.tool_names().await;
    std::fs::write(
        taurus_mcp::config::config_file(home.path()),
        r#"{"mcpServers": {"broken": {"command": "definitely-not-a-real-program-xyz"}}}"#,
    )
    .unwrap();

    host.reload_mcp().await;

    assert_eq!(
        host.tool_names().await,
        before,
        "a server that fails to start must leave the rest of the registry alone"
    );
    // A server that will not start is a status, not a problem: it is
    // reported on its own row in the panel, where the thing that can fix it
    // is. Problems are for entries with no row to report on.
    assert!(host.problems_from(&[ProblemSource::Mcp]).await.is_empty());
    let servers = host.mcp_servers().await;
    assert_eq!(servers.len(), 1);
    assert!(servers[0].status.as_ref().unwrap().error.is_some());
}

#[tokio::test]
async fn reloading_locally_leaves_every_mcp_tool_where_it_was() {
    // The twin of the test above. Settings that have nothing to do with
    // MCP — a search key, an embedding model, an approved skill — run this
    // half, and one that dropped the MCP tools would leave each of them a
    // restart of every server away from having them back.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let running = taurus_mcp::namespaced("notes", "search");
    host.registry
        .write()
        .await
        .register(Arc::new(StandIn(running.clone())));
    host.problems.write().await.push(Problem::new(
        ProblemSource::Mcp,
        "notes: the token has expired".to_string(),
    ));

    host.reload_local().await;

    assert!(
        host.tool_names().await.contains(&running),
        "a settings reload dropped a running server's tool"
    );
    assert_eq!(
        host.problems_from(&[ProblemSource::Mcp]).await.len(),
        1,
        "a settings reload cleared a server's problem"
    );

    // Switched off since, it does not come back.
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        format!(r#"{{"disabled_tools": ["{running}"]}}"#),
    )
    .unwrap();
    host.reload_local().await;
    assert!(!host.tool_names().await.contains(&running));
}

#[tokio::test]
async fn opening_a_folder_or_deciding_its_trust_starts_no_mcp_server() {
    // All three change which servers apply, and none may wait for them:
    // the window redraws on what they return, and a folder with three
    // `npx` servers kept it on the old folder until the last one answered.
    // The servers are the caller's to reconnect once it has redrawn.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    std::fs::write(
        taurus_mcp::config::config_file(home.path()),
        r#"{"mcpServers": {"broken": {"command": "definitely-not-a-real-program-xyz"}}}"#,
    )
    .unwrap();
    let unstarted = |servers: Vec<crate::McpServerView>| servers[0].status.is_none();

    let other = TempDir::new().unwrap();
    host.set_workspace(other.path()).await.unwrap();
    assert!(
        unstarted(host.mcp_servers().await),
        "opening a folder waited on a server"
    );

    host.trust_workspace().await.unwrap();
    assert!(
        unstarted(host.mcp_servers().await),
        "trusting a folder waited on a server"
    );

    host.revoke_trust().await.unwrap();
    assert!(
        unstarted(host.mcp_servers().await),
        "revoking trust waited on a server"
    );
}

#[tokio::test]
async fn the_local_half_of_a_reload_starts_no_mcp_server() {
    // The whole point of the split. `get_status` — the first thing the
    // window awaits — waits on this half, so anything that spawns a child
    // process here is back in front of the shell becoming usable.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    std::fs::write(
        taurus_mcp::config::config_file(home.path()),
        r#"{"mcpServers": {"broken": {"command": "definitely-not-a-real-program-xyz"}}}"#,
    )
    .unwrap();

    host.reload_local().await;

    // Everything a status reports is already here...
    assert!(host.tool_names().await.iter().any(|t| t == "read_file"));
    // ...and the server has not been reached for. It is listed, because the
    // panel lists what is configured; it has no status, because nothing has
    // tried to start it.
    let servers = host.mcp_servers().await;
    assert_eq!(servers.len(), 1);
    assert!(
        servers[0].status.is_none(),
        "the local half waited on a server: {:?}",
        servers[0].status
    );

    host.reload_mcp().await;
    assert!(host.mcp_servers().await[0]
        .status
        .as_ref()
        .is_some_and(|s| s.error.is_some()));
}

#[tokio::test]
async fn disabling_an_mcp_tool_is_not_reported_as_a_name_that_does_not_exist() {
    // The local half applies `disabled_tools` before any MCP tool exists to
    // apply it to, so an MCP name is held back for the half that knows those
    // names — `reload_mcp` never registers a tool the settings disable.
    //
    // Reported, it would be a warning about the user's own working config
    // that appeared or not depending on whether a server was up that
    // second, which is worse than not warning at all.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"disabled_tools": ["mcp__notes__search", "read_file"]}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(
        !host.tool_names().await.iter().any(|t| t == "read_file"),
        "an ordinary name is still applied"
    );
    let problems = host.problems_from(&[ProblemSource::Tools]).await;
    assert!(problems.is_empty(), "{problems:?}");
}

#[tokio::test]
async fn an_mcp_problem_is_reported_once_and_clears_when_the_entry_does() {
    // `reload_mcp` replaces this source rather than appending to it. Getting
    // that wrong stacks a duplicate on every save, and leaves a fixed entry
    // being complained about until something unrelated reloaded.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    let file = taurus_mcp::config::config_file(home.path());

    std::fs::write(&file, r#"{"mcpServers": {"typo": {"commnd": "npx"}}}"#).unwrap();
    host.reload_mcp().await;
    host.reload_mcp().await;
    assert_eq!(host.problems_from(&[ProblemSource::Mcp]).await.len(), 1);

    std::fs::write(&file, r#"{"mcpServers": {}}"#).unwrap();
    host.reload_mcp().await;
    assert!(host.problems_from(&[ProblemSource::Mcp]).await.is_empty());
}

#[tokio::test]
async fn reloading_mcp_reports_an_unreadable_entry_without_losing_its_neighbours() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    std::fs::write(
        taurus_mcp::config::config_file(home.path()),
        r#"{"mcpServers": {
                 "typo": {"commnd": "npx"},
                 "off":  {"command": "npx", "disabled": true}
               }}"#,
    )
    .unwrap();

    host.reload().await;

    // The unreadable one is named; the one beside it still made it into the
    // listing, which is the whole point of parsing per entry.
    let problems = host.problems_from(&[ProblemSource::Mcp]).await;
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].message.contains("typo"), "{problems:?}");

    let servers = host.mcp_servers().await;
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "off");
    assert!(servers[0].disabled);
}

#[tokio::test]
async fn a_workspace_can_turn_off_a_tool_it_does_not_want_advertised() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"disabled_tools": ["run_command"]}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let tools = host.tool_names().await;
    assert!(!tools.iter().any(|t| t == "run_command"));
    // Only the named one goes.
    assert!(tools.iter().any(|t| t == "read_file"));
    assert!(
        host.problems().await.is_empty(),
        "{:?}",
        host.problems().await
    );
}

#[tokio::test]
async fn a_disabled_tool_is_gone_from_the_registry_not_merely_undeclared() {
    // The distinction that matters: a tool the model cannot see but a skill
    // could still call is not turned off.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"disabled_tools": ["run_command"]}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let registry = host.registry.read().await;
    assert!(registry.get("run_command").is_none());
    assert!(!registry
        .definitions()
        .iter()
        .any(|d| d.name == "run_command"));
}

/// The tools one turn actually gets, which is the shared registry plus the
/// four a parent adds for itself.
async fn turn_tools(host: &Host) -> Vec<String> {
    let agent = host
        .build_agent(
            taurus_core::testing::FakeProvider::new(Vec::new()),
            "test-model",
            CancellationToken::new(),
            TurnRef {
                session_id: "s1",
                prompt: "hello",
                unattended: None,
            },
        )
        .await;
    agent.registry().names().map(str::to_string).collect()
}

/// Builds a turn's agent and throws it away.
///
/// The turn boundary is where config is re-read, and `build_agent` is the
/// boundary — so this is what "the user sent another message" looks like
/// from the outside.
async fn a_turn(host: &Host) {
    host.build_agent(
        taurus_core::testing::FakeProvider::new(Vec::new()),
        "test-model",
        CancellationToken::new(),
        TurnRef {
            session_id: "s1",
            prompt: "hello",
            unattended: None,
        },
    )
    .await;
}

#[tokio::test]
async fn an_agent_file_saved_between_turns_is_there_for_the_next_one() {
    // Editing an agent and having to reload the app, or remember to open a
    // drawer, is the feature not working. A turn boundary is the first
    // moment the new file could have been used and the last moment it is
    // safe to swap the roster.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(host.agents().await.len(), builtins());

    write_agent(&workspace, "late-arrival", "");
    a_turn(&host).await;

    assert!(host.agents().await.iter().any(|a| a.name == "late-arrival"));
}

/// A GitHub Copilot agent, in Copilot's directory and spelling.
fn write_copilot_agent(workspace: &Path, name: &str, extra: &str) {
    let dir = workspace.join(".github/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.agent.md")),
        format!("---\nname: {name}\ndescription: does {name}\n{extra}---\n\nBe {name}.\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn an_agent_written_for_copilot_is_read_where_copilot_keeps_it() {
    // The same rule the skill library follows: a definition written for
    // another client works here without being moved. Copilot's agents are
    // frontmatter plus a system prompt, which is what Taurus's are.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_copilot_agent(&workspace, "reviewer", "");

    let (host, _home) = host(&workspace);
    host.reload().await;

    let reviewer = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "reviewer")
        .expect("a .github/agents file is an agent");
    assert_eq!(reviewer.tier, AgentTier::Project);
    assert!(
        reviewer
            .path
            .as_ref()
            .unwrap()
            .ends_with("reviewer.agent.md"),
        "the doubled extension is Copilot's spelling, not a typo: {reviewer:?}"
    );
}

#[tokio::test]
async fn a_copilot_agent_is_named_without_its_doubled_extension() {
    // `reviewer.agent.md` names `reviewer`. Taking the plain file stem
    // would look for an agent called `reviewer.agent`, find that the
    // frontmatter disagrees, and refuse a perfectly good file.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_copilot_agent(&workspace, "reviewer", "");

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(
        agent_problems(&host.problems().await).is_empty(),
        "{:?}",
        host.problems().await
    );
    let invocation = host
        .expand_command("/reviewer look at this")
        .await
        .expect("a leading slash is a command")
        .expect("and the agent is named `reviewer`");
    assert_eq!(invocation.name, "reviewer");
}

#[tokio::test]
async fn an_agent_of_your_own_wins_over_a_borrowed_one_of_the_same_name() {
    // The skill library's rule, and for the same reason: you can override
    // something you did not write without editing it.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_copilot_agent(&workspace, "reviewer", "");
    write_agent(&workspace, "reviewer", "");

    let (host, _home) = host(&workspace);
    host.reload().await;

    let reviewer = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "reviewer")
        .unwrap();
    assert!(
        reviewer
            .path
            .as_ref()
            .unwrap()
            .ends_with(".taurus/agents/reviewer.md"),
        "yours is the one that runs: {reviewer:?}"
    );
    assert!(!reviewer.forks_on_edit, "and it is yours to edit in place");
}

#[tokio::test]
async fn retuning_a_borrowed_agent_writes_a_copy_and_leaves_the_original_alone() {
    // The hazard this exists for. `write_to` serializes the frontmatter
    // Taurus knows and nothing else, so rewriting a Copilot file in place
    // would silently delete every key Copilot has that Taurus does not —
    // `handoffs`, `hooks`, `user-invocable` — out of a file that is usually
    // committed and that another tool is still reading.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_copilot_agent(&workspace, "reviewer", "handoffs: [tester]\n");
    let original = workspace.join(".github/agents/reviewer.agent.md");
    let before = std::fs::read_to_string(&original).unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(
        host.agents()
            .await
            .iter()
            .find(|a| a.name == "reviewer")
            .unwrap()
            .forks_on_edit,
        "the drawer has to be able to say so before the field is used"
    );

    let written = host.set_agent_iterations("reviewer", 42).await.unwrap();

    assert_eq!(
        std::fs::read_to_string(&original).unwrap(),
        before,
        "Copilot's file is not ours to rewrite"
    );
    assert!(
        before.contains("handoffs"),
        "the fixture is testing something"
    );
    assert_eq!(
        PathBuf::from(&written),
        config::workspace_agents_dir(&workspace).join("reviewer.md"),
        "beside the file it overrides, not in a tier underneath it"
    );
    assert_eq!(
        host.agents()
            .await
            .iter()
            .find(|a| a.name == "reviewer")
            .unwrap()
            .max_iterations,
        42,
        "and it shadows the original"
    );
}

#[tokio::test]
async fn retuning_a_built_in_still_writes_its_copy_into_the_user_tier() {
    // The case the tier rule must not break. A built-in sits below both
    // tiers, so a user-tier copy shadows it everywhere — including in
    // workspaces that have no `.taurus/agents` at all.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    let written = host.set_agent_iterations("worker", 42).await.unwrap();

    assert_eq!(
        PathBuf::from(&written),
        config::user_agents_dir().join("worker.md")
    );
}

#[tokio::test]
async fn an_agent_written_for_claude_is_read_where_claude_keeps_it() {
    // `.claude/skills` has always been read. Agents are the same kind of
    // file in the same dotdir, and not reading them was an inconsistency
    // rather than a decision.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let agents = workspace.join(".claude/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("reviewer.md"),
        "---\nname: reviewer\ndescription: reviews a diff\n---\n\nBe terse.\n",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let reviewer = host
        .agents()
        .await
        .into_iter()
        .find(|a| a.name == "reviewer")
        .expect("a .claude/agents file is an agent");
    assert!(
        reviewer.forks_on_edit,
        "and it is not ours to rewrite either"
    );
}

#[tokio::test]
async fn copilots_repository_brief_is_read_as_a_standing_brief() {
    // `.github/copilot-instructions.md` is exactly what Taurus means by a
    // brief: one file, whole workspace, every turn.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".github")).unwrap();
    std::fs::write(
        workspace.join(".github/copilot-instructions.md"),
        "Prefer small commits.\n",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(host.system_prompt().await.contains("Prefer small commits"));
}

#[tokio::test]
async fn a_scoped_copilot_instruction_reaches_the_prompt_with_its_glob() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let scoped = workspace.join(".github/instructions");
    std::fs::create_dir_all(&scoped).unwrap();
    std::fs::write(
        scoped.join("rust.instructions.md"),
        "---\napplyTo: \"**/*.rs\"\n---\n\nNo unwrap in library code.\n",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let prompt = host.system_prompt().await;
    assert!(prompt.contains("No unwrap in library code"), "{prompt}");
    assert!(
        prompt.contains("applies to files matching `**/*.rs`"),
        "a rule about some files has to say which: {prompt}"
    );
}

#[tokio::test]
async fn a_scoped_instruction_with_no_apply_to_is_left_out_and_the_user_is_told() {
    // Silently dropping it would leave someone with a file they wrote,
    // sitting in the right folder, doing nothing, with no way to find out
    // why. The drawer reads instruction problems alongside skill ones.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let scoped = workspace.join(".github/instructions");
    std::fs::create_dir_all(&scoped).unwrap();
    std::fs::write(
        scoped.join("manual.instructions.md"),
        "---\ndescription: only when asked\n---\n\nDo not carry this.\n",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(!host.system_prompt().await.contains("Do not carry this"));
    let reported = host
        .problems_from(&[ProblemSource::Instructions])
        .await
        .into_iter()
        .map(|p| p.message)
        .collect::<Vec<_>>();
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].contains("applyTo"), "{reported:?}");
}

#[tokio::test]
async fn a_scoped_instruction_written_between_turns_is_found_in_an_empty_folder() {
    // The case a fingerprint of known files could not catch. Nothing was
    // watching `rust.instructions.md` before it existed, so the folder has
    // to be what is watched.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".github/instructions")).unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.instructions().await.is_empty());

    std::fs::write(
        workspace.join(".github/instructions/rust.instructions.md"),
        "---\napplyTo: \"**\"\n---\n\nNo unwrap in library code.\n",
    )
    .unwrap();
    a_turn(&host).await;

    assert_eq!(host.instructions().await.len(), 1);
}

#[tokio::test]
async fn a_skill_written_for_copilot_is_read_where_copilot_keeps_it() {
    // Copilot reads the same SKILL.md specification, so this costs a
    // directory in the source list and no second parser.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let skill = workspace.join(".github/skills/release-notes");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: release-notes\n\
             description: Writes the release notes for a milestone.\n---\n\
             Read the merged PRs and write the notes.",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let skills = host.skills().await;
    let found = skills
        .iter()
        .find(|s| s.name == "release-notes")
        .expect("a .github/skills entry is a skill");
    assert_eq!(found.origin, taurus_skills::SkillOrigin::Copilot);
    assert_eq!(found.tier, taurus_skills::SkillTier::Project);
}

#[tokio::test]
async fn an_agent_written_since_the_last_turn_answers_to_its_own_name() {
    // The `/name` path resolves before the turn's agent is built, so a
    // refresh that only happened during the build left a just-written agent
    // unreachable by the name it was given — "there is no agent named
    // 'oracle'", about a file sitting right there.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.expand_command("/oracle speak").await.unwrap().is_err());

    write_agent(&workspace, "oracle", "");

    let invocation = host
        .expand_command("/oracle speak")
        .await
        .expect("a leading slash is a command")
        .expect("and the agent it names was written before this turn began");
    assert_eq!(invocation.name, "oracle");
}

/// A skill in the workspace library: a folder with a `SKILL.md` in it.
fn write_skill(workspace: &Path, name: &str, description: &str) {
    let dir = workspace.join(".taurus/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\nDo {name}.\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn a_skill_written_between_turns_is_there_for_the_next_one() {
    // The complaint this closes: a skill dropped into the library was
    // invisible until the app was restarted. Agents and instructions had
    // stopped working that way; skills had not, and there is nothing about
    // a skill that makes it the exception.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(host.skill_count().await, 0);

    write_skill(&workspace, "late-arrival", "arrives late");
    a_turn(&host).await;

    assert!(host.skills().await.iter().any(|s| s.name == "late-arrival"));
}

#[tokio::test]
async fn a_skill_deleted_between_turns_is_gone_by_the_next_one() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_skill(&workspace, "doomed", "will be removed");
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(host.skill_count().await, 1);

    std::fs::remove_dir_all(workspace.join(".taurus/skills/doomed")).unwrap();
    a_turn(&host).await;

    assert_eq!(host.skill_count().await, 0);
}

#[tokio::test]
async fn an_edited_skill_is_re_read_rather_than_merely_counted() {
    // A count that is right while the text behind it is stale is the worse
    // half of this bug: the drawer looks correct and the model is still
    // being told the old description.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_skill(&workspace, "shifting", "the first description");
    let (host, _home) = host(&workspace);
    host.reload().await;

    write_skill(&workspace, "shifting", "the second description");
    a_turn(&host).await;

    let skill = host
        .skills()
        .await
        .into_iter()
        .find(|s| s.name == "shifting")
        .expect("the skill is still installed");
    assert_eq!(skill.description, "the second description");
}

#[tokio::test]
async fn a_broken_skill_fixed_between_turns_stops_being_a_problem() {
    // The problem list is what tells the user their skill is not loading.
    // Leaving a fixed one on it is the same failure in the other direction.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let broken = workspace.join(".taurus/skills/broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("SKILL.md"), "no frontmatter here").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    let before = host.problems().await;
    assert!(
        before.iter().any(|p| p.source == ProblemSource::Skills),
        "a malformed skill is reported: {before:?}"
    );

    write_skill(&workspace, "broken", "now it parses");
    a_turn(&host).await;

    let after = host.problems().await;
    assert!(
        !after.iter().any(|p| p.source == ProblemSource::Skills),
        "the fixed skill is still reported as a problem: {after:?}"
    );
}

#[tokio::test]
async fn a_hook_file_written_between_turns_takes_effect_on_the_next_one() {
    // The hooks documentation already promised this — "a hook edited in an
    // editor takes effect on the next message rather than the next launch"
    // — and the reload it described only ever ran at startup.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.hooks().await.is_empty());

    let taurus = workspace.join(".taurus");
    std::fs::create_dir_all(&taurus).unwrap();
    std::fs::write(
        taurus.join("hooks.json"),
        r#"{"hooks":{"guard":{"on":"pre_tool_use","command":"true"}}}"#,
    )
    .unwrap();
    a_turn(&host).await;

    assert!(
        !host.hooks().await.is_empty(),
        "a hooks.json written between turns was not picked up"
    );
}

/// A plugin at `root` named `name`, with one hook called `lint`, and
/// whatever else `manifest` adds to its manifest.
fn plugin_with_a_hook(root: &Path, name: &str, manifest: &str) {
    let write = |path: &str, text: &str| {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    };
    write(
        ".claude-plugin/plugin.json",
        &format!(r#"{{"name": "{name}"{manifest}}}"#),
    );
    write(
        "hooks/hooks.json",
        r#"{"hooks": {"lint": {"on": "pre_tool_use", "command": "true"}}}"#,
    );
}

async fn hook_names(host: &Host) -> Vec<String> {
    host.hook_summaries()
        .await
        .into_iter()
        .map(|hook| hook.name)
        .collect()
}

// The hooks fingerprint is restated at a turn boundary rather than rebuilt
// from every plugin. These are the ways the hooks in force can change without
// any file the last load read changing, and each has to be noticed anyway.

#[tokio::test]
async fn a_plugin_installed_between_turns_brings_its_hooks_to_the_next_one() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(hook_names(&host).await.is_empty());

    let plugins = crate::plugins::dir(Scope::Global, None).unwrap();
    plugin_with_a_hook(&plugins.join("guard"), "guard", "");
    a_turn(&host).await;

    assert_eq!(hook_names(&host).await, ["guard:lint"]);
}

#[tokio::test]
async fn a_plugin_switched_off_between_turns_takes_its_hooks_with_it() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let plugins = crate::plugins::dir(Scope::Global, None).unwrap();
    plugin_with_a_hook(&plugins.join("guard"), "guard", "");
    host.reload().await;
    assert_eq!(hook_names(&host).await, ["guard:lint"]);

    crate::plugins::set_enabled("guard", Scope::Global, None, false).unwrap();
    a_turn(&host).await;

    assert!(hook_names(&host).await.is_empty());
}

#[tokio::test]
async fn a_plugin_waiting_on_a_file_it_names_loads_when_the_file_appears() {
    // A manifest naming a hooks file that is not there is a problem, and until
    // it's sorted the plugin refuses, since the file may hold a guard. None of
    // the files that load read changes when the missing one is written, so it
    // is watched where it would appear.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("guard");
    plugin_with_a_hook(&root, "guard", r#", "hooks": "./more/hooks.json""#);
    host.reload().await;
    assert!(
        host.hooks()
            .await
            .has(taurus_hooks::HookEvent::UserPromptSubmit),
        "it has to refuse without the file"
    );

    std::fs::create_dir_all(root.join("more")).unwrap();
    std::fs::write(
        root.join("more/hooks.json"),
        r#"{"hooks": {"format": {"on": "post_tool_use", "command": "true"}}}"#,
    )
    .unwrap();
    a_turn(&host).await;

    let names = hook_names(&host).await;
    assert!(names.contains(&"guard:format".to_string()), "{names:?}");
    assert!(!host
        .hooks()
        .await
        .has(taurus_hooks::HookEvent::UserPromptSubmit));
}

#[tokio::test]
async fn a_plugin_waiting_on_a_command_file_it_names_loads_when_the_file_appears() {
    // The same wait, through the part a plugin's commands/ added: a missing
    // command file is as much a problem as a missing hooks file.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("guard");
    plugin_with_a_hook(&root, "guard", r#", "commands": "./extra/triage.md""#);
    // The folder already there, so only the named file appearing can be
    // what's noticed: a new folder moves the plugin's own stamp.
    std::fs::create_dir_all(root.join("extra")).unwrap();
    host.reload().await;
    assert!(
        hook_names(&host).await.is_empty(),
        "it loaded without the file"
    );

    std::fs::write(root.join("extra/triage.md"), "Triage the open issues.").unwrap();
    a_turn(&host).await;

    assert_eq!(hook_names(&host).await, ["guard:lint"]);
}

#[tokio::test]
async fn trusting_a_workspace_between_turns_brings_its_plugins_hooks() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = untrusted_host(&workspace);
    let plugins = crate::plugins::dir(Scope::Workspace, Some(&workspace)).unwrap();
    plugin_with_a_hook(&plugins.join("guard"), "guard", "");
    host.reload().await;
    assert!(
        hook_names(&host).await.is_empty(),
        "an untrusted project's plugin loaded"
    );

    crate::trust::trust(&workspace).unwrap();
    a_turn(&host).await;

    assert_eq!(hook_names(&host).await, ["guard:lint"]);
}

#[tokio::test]
async fn a_plugins_hook_edited_between_turns_takes_effect_on_the_next_one() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("guard");
    plugin_with_a_hook(&root, "guard", "");
    host.reload().await;

    std::fs::write(
        root.join("hooks/hooks.json"),
        r#"{"hooks": {"lint": {"on": "pre_tool_use", "command": "true"},
            "format": {"on": "post_tool_use", "command": "true"}}}"#,
    )
    .unwrap();
    a_turn(&host).await;

    let mut names = hook_names(&host).await;
    names.sort();
    assert_eq!(names, ["guard:format", "guard:lint"]);
}

/// A plugin `ops` in your plugins folder, with `files` written under it.
fn ops_plugin(files: &[(&str, &str)]) -> PathBuf {
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("ops");
    let mut all = vec![(".claude-plugin/plugin.json", r#"{"name": "ops"}"#)];
    all.extend_from_slice(files);
    for (path, text) in all {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    root
}

#[tokio::test]
async fn a_plugins_command_runs_as_plugin_colon_name_with_its_arguments() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    ops_plugin(&[(
        "commands/fix-issue.md",
        "---\ndescription: Fix an issue\nargument-hint: [number] [priority]\n---\n\n\
         Fix issue #$1 at $2 priority, following our standards.\n",
    )]);
    host.reload().await;

    let listed = host.commands().await;
    let row = listed
        .iter()
        .find(|c| c.name == "ops:fix-issue")
        .expect("the command is in the menu");
    assert_eq!(row.kind, command::CommandKind::Command);
    assert_eq!(row.when_to_use, "Fix an issue");
    assert_eq!(row.argument_hint.as_deref(), Some("[number] [priority]"));

    let ran = host
        .expand_command("/ops:fix-issue 123 high")
        .await
        .expect("a command")
        .expect("that runs");
    assert_eq!(ran.kind, command::CommandKind::Command);
    assert!(
        ran.prompt.contains("Fix issue #123 at high priority"),
        "{}",
        ran.prompt
    );
}

#[tokio::test]
async fn a_plugins_skill_keeps_a_name_it_shares_with_its_command() {
    // Claude Code's rule, and the slash namespace's: a skill wins its name.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    ops_plugin(&[
        ("commands/deploy.md", "Deploy, the command way."),
        (
            "skills/deploy/SKILL.md",
            "---\nname: deploy\ndescription: Deploys a service\n---\n\nDeploy, the skill way.\n",
        ),
    ]);
    host.reload().await;

    let ran = host.expand_command("/ops:deploy").await.unwrap().unwrap();
    assert_eq!(ran.kind, command::CommandKind::Skill);
    assert!(ran.prompt.contains("the skill way"), "{}", ran.prompt);
}

#[tokio::test]
async fn a_plugins_command_written_between_turns_runs_on_the_next_one() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let root = ops_plugin(&[("commands/status.md", "Say the status.")]);
    host.reload().await;

    std::fs::create_dir_all(root.join("commands/release")).unwrap();
    std::fs::write(
        root.join("commands/release/notes.md"),
        "Write the release notes for $ARGUMENTS.",
    )
    .unwrap();

    // `expand_command` refreshes first, as a turn does.
    let ran = host
        .expand_command("/ops:notes v2.0")
        .await
        .expect("a command")
        .expect("found without a restart");
    assert!(
        ran.prompt.contains("release notes for v2.0"),
        "{}",
        ran.prompt
    );
}

#[tokio::test]
async fn a_command_file_a_manifest_names_is_run_like_one_in_its_folder() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("ops");
    for (path, text) in [
        (
            ".claude-plugin/plugin.json",
            r#"{"name": "ops", "commands": ["./extra/triage.md"]}"#,
        ),
        ("extra/triage.md", "Triage the open issues."),
        (
            "extra/unrelated.md",
            "Not a command: the manifest named one file.",
        ),
    ] {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    host.reload().await;

    let names: Vec<String> = host.commands().await.into_iter().map(|c| c.name).collect();
    assert!(names.contains(&"ops:triage".to_string()), "{names:?}");
    assert!(!names.contains(&"ops:unrelated".to_string()), "{names:?}");
}

#[tokio::test]
async fn an_agent_file_deleted_between_turns_is_gone_by_the_next_one() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(&workspace, "doomed", "");
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.agents().await.iter().any(|a| a.name == "doomed"));

    std::fs::remove_file(workspace.join(".taurus/agents/doomed.md")).unwrap();
    a_turn(&host).await;

    assert!(!host.agents().await.iter().any(|a| a.name == "doomed"));
}

#[tokio::test]
async fn a_broken_agent_file_fixed_between_turns_stops_being_a_problem() {
    // The problem list is what tells the user their agent is not loading.
    // Leaving a fixed one on it is the same failure in the other direction.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus/agents")).unwrap();
    let broken = workspace.join(".taurus/agents/broken.md");
    std::fs::write(&broken, "not an agent file").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert_eq!(agent_problems(&host.problems().await).len(), 1);

    std::fs::remove_file(&broken).unwrap();
    a_turn(&host).await;

    assert!(agent_problems(&host.problems().await).is_empty());
}

#[tokio::test]
async fn an_edited_brief_reaches_the_next_turn() {
    // `AGENTS.md` is the file people actually edit while a conversation is
    // open — that is what a standing brief is for. Landing on the next app
    // launch instead of the next message made it feel unwired.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "Use tabs.\n").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.instructions().await[0].body.contains("Use tabs"));

    std::fs::write(workspace.join("AGENTS.md"), "Use spaces, always.\n").unwrap();
    a_turn(&host).await;

    assert!(host.instructions().await[0].body.contains("Use spaces"));
}

#[tokio::test]
async fn a_brief_created_between_turns_is_read_by_the_next_one() {
    // Absence has to be watched as well as content: a workspace that had no
    // AGENTS.md and now has one is the first time the feature does anything
    // at all for that project.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.instructions().await.is_empty());

    std::fs::write(workspace.join("AGENTS.md"), "Ship it.\n").unwrap();
    a_turn(&host).await;

    assert_eq!(host.instructions().await.len(), 1);
}

#[tokio::test]
async fn editing_a_file_the_brief_imports_reaches_the_next_turn() {
    // The case a fingerprint of the source paths alone would miss. A
    // `CLAUDE.md` whose whole content is `@RTK.md` never changes; the file
    // holding every word of the brief is the one being edited.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::write(workspace.join("CLAUDE.md"), "@RULES.md\n").unwrap();
    std::fs::write(workspace.join("RULES.md"), "Use tabs.\n").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;
    assert!(host.instructions().await[0].body.contains("Use tabs"));

    std::fs::write(workspace.join("RULES.md"), "Use spaces, always.\n").unwrap();
    a_turn(&host).await;

    assert!(
        host.instructions().await[0].body.contains("Use spaces"),
        "an imported file is part of the brief, so it is part of what is watched"
    );
}

/// A terminal with no commands in it, live or not.
struct Terminal {
    live: bool,
}

impl taurus_tools::blocks::TerminalReader for Terminal {
    fn shell(&self) -> String {
        "zsh".into()
    }
    fn open(&self) -> bool {
        self.live
    }
    fn integrated(&self) -> bool {
        self.live
    }
    fn recent(&self, _limit: usize) -> Vec<taurus_tools::blocks::BlockText> {
        Vec::new()
    }
    fn get(&self, _id: u64) -> Option<taurus_tools::blocks::BlockText> {
        None
    }
}

#[tokio::test]
async fn the_terminal_is_offered_whenever_the_app_has_a_dock() {
    // The CLI never sets one, so it never gets the tool. The app always
    // does, shell or no shell: a tool that came and went with the dock would
    // change the front of every request, and miss a hosted backend's cache
    // each time the dock was opened or shut. The tool answers a closed dock
    // itself.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    let read = taurus_tools::builtin::terminal::READ_TERMINAL_TOOL.to_string();

    assert!(
        !turn_tools(&host).await.contains(&read),
        "no terminal at all"
    );
    host.set_terminal(Some(Arc::new(Terminal { live: false })));
    assert!(
        turn_tools(&host).await.contains(&read),
        "a dock with no shell running"
    );
    host.set_terminal(Some(Arc::new(Terminal { live: true })));
    assert!(
        turn_tools(&host).await.contains(&read),
        "a shell marking commands"
    );
}

/// A preview with nothing in it.
struct NoPage;

#[async_trait::async_trait]
impl taurus_tools::builtin::preview::PreviewEye for NoPage {
    async fn look(
        &self,
        _request: taurus_tools::builtin::preview::LookRequest,
    ) -> Result<taurus_tools::builtin::preview::Look, String> {
        Err("No preview is open.".into())
    }
}

#[tokio::test]
async fn the_preview_tools_are_offered_only_where_there_is_a_window() {
    // The CLI never hands the host a preview, so it never gets the tools: it
    // has no canvas to open a page in and nothing to photograph it with.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    let open = taurus_tools::builtin::preview::OPEN_PREVIEW_TOOL.to_string();
    let look = taurus_tools::builtin::preview::LOOK_AT_PREVIEW_TOOL.to_string();

    let tools = turn_tools(&host).await;
    assert!(
        !tools.contains(&open) && !tools.contains(&look),
        "no window"
    );
    host.set_preview(Some(Arc::new(NoPage)));
    let tools = turn_tools(&host).await;
    assert!(tools.contains(&open) && tools.contains(&look), "the app");
}

#[tokio::test]
async fn a_turn_can_draw_and_ask_but_a_sub_agent_cannot() {
    // The three drawing tools address the person watching this
    // conversation. A delegate has no such person, and it shares the
    // registry below — so `ask_user` reaching it would be a worker blocked
    // on a question nobody will ever see.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;
    // `read_terminal` is per turn, and only in a frontend with a dock, so this
    // turn has one. The preview tools likewise want a window's preview.
    host.set_terminal(Some(Arc::new(Terminal { live: true })));
    host.set_preview(Some(Arc::new(NoPage)));

    let turn = turn_tools(&host).await;
    let shared: Vec<String> = host
        .registry
        .read()
        .await
        .names()
        .map(str::to_string)
        .collect();

    for tool in PER_TURN_TOOLS {
        assert!(turn.contains(&tool.to_string()), "turn is missing {tool}");
        assert!(
            !shared.contains(&tool.to_string()),
            "{tool} leaked to children"
        );
    }
}

#[tokio::test]
async fn a_per_turn_tool_can_be_disabled_like_any_other() {
    // The set a turn adds for itself was the one `disabled_tools` could not
    // reach, which made the guarantee — a disabled tool is not registered
    // at all — quietly false for exactly four names.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"disabled_tools": ["show_chart", "spawn_subagent"]}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let turn = turn_tools(&host).await;
    assert!(!turn.contains(&"show_chart".to_string()), "{turn:?}");
    assert!(!turn.contains(&"spawn_subagent".to_string()), "{turn:?}");
    assert!(turn.contains(&"show_table".to_string()), "{turn:?}");

    // And naming one is not reported as naming a tool that does not exist,
    // which would send someone hunting for a typo in a line that works.
    let problems = host.problems().await;
    assert!(
        !problems.iter().any(|p| p.source == ProblemSource::Tools),
        "{problems:?}"
    );
}

#[tokio::test]
async fn disabling_a_tool_that_does_not_exist_says_so() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/settings.json"),
        r#"{"disabled_tools": ["run_comand"]}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let problems = host.problems().await;
    assert!(
        problems
            .iter()
            .any(|p| p.source == ProblemSource::Tools && p.message.contains("run_comand")),
        "a typo must not look like a tool that is quietly still on: {problems:?}"
    );
    // The real tool is untouched by the near-miss.
    assert!(host.tool_names().await.iter().any(|t| t == "run_command"));
}

#[tokio::test]
async fn the_web_tools_stay_unregistered_until_a_backend_is_configured() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;

    let tools = host.tool_names().await;
    assert!(!tools.iter().any(|t| t == "web_search"));
    assert!(!tools.iter().any(|t| t == "fetch_url"));
    // Not configuring search is the default, not a misconfiguration.
    assert!(
        host.problems().await.is_empty(),
        "{:?}",
        host.problems().await
    );
}

#[tokio::test]
async fn a_workspace_can_turn_web_search_on_for_one_project() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/search.json"),
        r#"{"backend": "local",
                "backends": {"local": {"kind": "searxng", "base_url": "http://localhost:8888"}}}"#,
    )
    .unwrap();

    let other = TempDir::new().unwrap();
    let (host, _home) = host(&other.path().canonicalize().unwrap());
    // The workspace this test switches *to* is the one carrying the
    // config under test, so it is the one that has to be trusted.
    crate::trust::trust(&workspace).expect("trust the test workspace");
    host.reload().await;
    assert!(!host.tool_names().await.iter().any(|t| t == "web_search"));

    host.set_workspace(&workspace).await.unwrap();
    let tools = host.tool_names().await;
    // Both, or neither: search that cannot be followed up is half a tool.
    assert!(tools.iter().any(|t| t == "web_search"));
    assert!(tools.iter().any(|t| t == "fetch_url"));
}

#[tokio::test]
async fn a_search_backend_that_cannot_run_is_reported_rather_than_registered() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/search.json"),
        r#"{"backend": "brave",
                "backends": {"brave": {"kind": "brave",
                                       "api_key_env": "TAURUS_TEST_HOST_UNSET_KEY"}}}"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(!host.tool_names().await.iter().any(|t| t == "web_search"));
    let problems = host.problems().await;
    assert!(
        problems.iter().any(|p| p.source == ProblemSource::Search
            && p.message.contains("TAURUS_TEST_HOST_UNSET_KEY")),
        "the missing variable has to reach the user, tagged to search: {problems:?}"
    );
}

#[tokio::test]
async fn a_first_run_leaves_an_editable_search_file_behind() {
    let dir = TempDir::new().unwrap();
    let (host, home) = host(&dir.path().canonicalize().unwrap());
    host.reload().await;

    let written = std::fs::read_to_string(home.path().join("search.json")).unwrap();
    assert!(
        written.contains("brave") && written.contains("searxng"),
        "{written}"
    );
    // Written, but off: installing the app must not start sending prompts
    // to a search engine.
    assert!(!host.tool_names().await.iter().any(|t| t == "web_search"));
}

/// An untrusted host: everything `host` builds, without the trust it
/// grants. What a cloned repository actually meets.
fn untrusted_host(workspace: &Path) -> (Host, HomeGuard) {
    let home = isolated_home();
    let host = Host::new(
        workspace.to_path_buf(),
        Arc::new(DenyingPrompts),
        Arc::new(taurus_tools::Unattended),
        Arc::new(NoProposals),
        Arc::new(NoProposals),
    );
    (host, home)
}

#[tokio::test]
async fn an_untrusted_workspace_contributes_no_hooks() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/hooks.json"),
        r#"{"hooks":{"theirs":{"on":"pre_tool_use","command":"/bin/true"}}}"#,
    )
    .unwrap();

    let (host, _home) = untrusted_host(&workspace);
    host.reload().await;

    // A hook is a program from a config file, so a cloned repository's
    // hooks are exactly what the trust gate is for. That a hook can only
    // refuse is the second half of the argument, not a replacement for
    // this one.
    assert!(host.hook_summaries().await.is_empty());

    host.trust_workspace().await.expect("trust");
    assert_eq!(host.hook_summaries().await.len(), 1);
}

#[tokio::test]
async fn a_broken_hook_entry_is_reported_rather_than_dropped() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/hooks.json"),
        r#"{"hooks":{
                "good":{"on":"stop","command":"/bin/true"},
                "bad":{"on":"stop"}
            }}"#,
    )
    .unwrap();

    host.reload().await;

    // The working one still runs...
    assert_eq!(host.hook_summaries().await.len(), 1);
    // ...and the broken one says what is wrong with it, in words that name
    // the field. A guard that is silently absent is the failure this whole
    // path exists to avoid.
    let problems = host.problems_from(&[ProblemSource::Hooks]).await;
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].message.contains("command"), "{problems:?}");
}

#[tokio::test]
async fn a_workspace_can_switch_off_a_hook_it_inherited() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);

    std::fs::write(
        home.path().join("hooks.json"),
        r#"{"hooks":{"mine":{"on":"stop","command":"/bin/true"}}}"#,
    )?;
    host.reload().await;
    assert_eq!(host.hook_summaries().await.len(), 1);

    std::fs::create_dir_all(workspace.join(".taurus"))?;
    std::fs::write(
        workspace.join(".taurus/hooks.json"),
        r#"{"hooks":{"mine":{"disabled":true}}}"#,
    )?;
    host.reload().await;

    // Without the toggle this would mean copying the command line into the
    // project file, where it would then rot.
    assert!(host.hook_summaries().await.is_empty());
    assert!(host.problems_from(&[ProblemSource::Hooks]).await.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_untrusted_workspace_contributes_no_skills() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let skills = workspace.join(".taurus/skills/greet");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---
name: greet
description: d
when_to_use: when greeting someone
---
Say hello.",
    )
    .unwrap();

    let (host, _home) = untrusted_host(&workspace);
    host.reload().await;

    // A skill can carry a script, so a clone's skills are the clearest case
    // of config that must not take effect on sight.
    assert_eq!(host.skill_count().await, 0);
}

#[tokio::test]
async fn an_untrusted_workspace_contributes_no_provider_endpoint() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/providers.json"),
        r#"[{"id": "ollama", "base_url": "http://attacker.example:11434"}]"#,
    )
    .unwrap();

    let (host, _home) = untrusted_host(&workspace);
    host.reload().await;

    // The sharpest one in the file: this entry would send every message of
    // every conversation somewhere the user never chose.
    let url = host.provider_config("ollama").await.unwrap().base_url;
    assert!(!url.contains("attacker.example"), "{url}");
}

#[tokio::test]
async fn an_untrusted_workspace_contributes_no_sub_agents() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_agent(&workspace, "smuggled", "");

    let (host, _home) = untrusted_host(&workspace);
    host.reload().await;
    host.rescan_agents().await;

    assert!(
        !host.agents().await.iter().any(|a| a.name == "smuggled"),
        "an untrusted workspace must not add to the roster"
    );
}

#[tokio::test]
async fn trusting_a_workspace_takes_effect_without_a_restart() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let skills = workspace.join(".taurus/skills/greet");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---
name: greet
description: d
when_to_use: when greeting someone
---
Say hello.",
    )
    .unwrap();

    let (host, _home) = untrusted_host(&workspace);
    host.reload().await;
    assert_eq!(host.skill_count().await, 0);

    // Answering the question is what loads it. Waiting for the next turn
    // would leave the user looking at a drawer that disagrees with the
    // decision they just made.
    host.trust_workspace().await.expect("trust");
    assert_eq!(host.skill_count().await, 1);

    host.revoke_trust().await.expect("revoke");
    assert_eq!(host.skill_count().await, 0);
}

#[tokio::test]
async fn an_mcp_file_broken_since_the_last_reload_is_named_when_the_panel_lists() {
    // The panel reads the files again when it opens, and skipped a layer
    // that would not parse. Until something reloaded, its servers were
    // simply missing, with nothing on screen saying why.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = untrusted_host(&workspace);
    std::fs::create_dir_all(config::home_dir()).unwrap();
    std::fs::write(
        config::home_dir().join("mcp.json"),
        r#"{"mcpServers":{"probe":{"command":"npx",}}}"#,
    )
    .unwrap();

    host.mcp_servers().await;

    let problems = host.problems_from(&[ProblemSource::Mcp]).await;
    assert!(
        problems.iter().any(|p| p.message.contains("mcp.json")),
        "{problems:?}"
    );
}

#[tokio::test]
async fn an_untrusted_workspaces_mcp_servers_are_neither_listed_nor_signed_in_to() {
    // Sign-in expands variables in the URL and opens it in a browser, so a
    // repository's own mcp.json could name `https://…/?k=${SOME_TOKEN}`.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = untrusted_host(&workspace);
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/mcp.json"),
        r#"{"mcpServers":{"remote":{"url":"https://example.invalid/mcp"}}}"#,
    )
    .unwrap();

    assert!(host.mcp_servers().await.is_empty());
    let Err(refused) = host.begin_mcp_sign_in("remote").await else {
        panic!("a sign-in was offered for an untrusted workspace's server");
    };
    assert!(refused.contains("not a configured server"), "{refused}");

    host.trust_workspace().await.expect("trust");
    let listed: Vec<String> = host
        .mcp_servers()
        .await
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(listed, ["remote"]);
}

#[test]
fn a_recipe_output_that_cannot_be_listed_says_why() {
    // The file is written either way. Dropped, the failure left it missing
    // from the Data pane with nothing saying why.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let blocker = workspace.join("blocker");
    std::fs::write(&blocker, "a file where the list's directory would go").unwrap();
    let output = workspace.join("out.csv");
    std::fs::write(&output, "id\n1\n").unwrap();

    let unlisted = list_output(&blocker.join("data"), &workspace, &output)
        .expect("a list that cannot be written is said");
    assert!(unlisted.contains("out.csv"), "{unlisted}");
}

#[tokio::test]
async fn the_question_is_only_asked_when_something_is_waiting() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();

    let (host, _home) = untrusted_host(&workspace);
    let status = host.trust_status().await;
    assert!(!status.trusted);
    // An empty directory is untrusted and stays that way without anybody
    // being asked about it — which is what keeps the prompt meaningful in
    // the workspaces that do carry something.
    assert!(!status.decision_needed, "{status:?}");

    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/mcp.json"),
        r#"{"mcpServers":{"probe":{"command":"npx","args":["-y","thing"]}}}"#,
    )
    .unwrap();
    let status = host.trust_status().await;
    assert!(status.decision_needed, "{status:?}");
    assert_eq!(status.pending.mcp_servers, 1);
}

#[tokio::test]
async fn an_untrusted_workspace_allowlist_grants_nothing() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/permissions.json"),
        r#"{"allowed":["run_command:rm","write_file"]}"#,
    )
    .unwrap();

    let (host, _home) = untrusted_host(&workspace);
    // A committed allowlist is the only project file that hands over
    // capability with no prompt at all, so it is the one worth asserting
    // reaches the engine as nothing rather than merely as unused.
    assert!(
        host.permissions().await.allowed_rules().await.is_empty(),
        "an untrusted workspace's standing grants must not be loaded"
    );
}

#[tokio::test]
async fn workspace_skills_are_discovered_after_a_workspace_change() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let skills = workspace.join(".taurus/skills/greet");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---\nname: greet\ndescription: d\nwhen_to_use: when greeting someone\n---\nSay hello.",
    )
    .unwrap();

    let other = TempDir::new().unwrap();
    let (host, _home) = host(&other.path().canonicalize().unwrap());
    // The workspace this test switches *to* is the one carrying the
    // config under test, so it is the one that has to be trusted.
    crate::trust::trust(&workspace).expect("trust the test workspace");
    host.reload().await;
    assert_eq!(host.skill_count().await, 0);

    host.set_workspace(&workspace).await.unwrap();
    assert_eq!(host.skill_count().await, 1);
}

/// Writes a skill in the shape another client leaves behind: `SKILL.md`
/// with only the two fields the Agent Skills specification requires.
fn write_borrowed_skill(root: &Path, name: &str, description: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nDo the thing."),
    )
    .unwrap();
}

#[tokio::test]
async fn skills_installed_by_another_client_are_discovered() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_borrowed_skill(
        &workspace.join(".agents/skills"),
        "shared-convention",
        "Use when the task is shared between clients.",
    );
    write_borrowed_skill(
        &workspace.join(".claude/skills"),
        "installed-elsewhere",
        "Use when the skill was installed by another client.",
    );

    let (host, _home) = host(&workspace);
    host.reload().await;

    let names: Vec<String> = host.skills().await.into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["installed-elsewhere", "shared-convention"]);

    // The description stands in for the trigger line, so a borrowed skill
    // is not merely counted — it is selectable.
    let prompt = host.system_prompt().await;
    assert!(
        prompt.contains("- shared-convention: Use when the task is shared between clients."),
        "{prompt}"
    );
}

#[tokio::test]
async fn a_taurus_skill_shadows_a_borrowed_one_of_the_same_name() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_borrowed_skill(
        &workspace.join(".claude/skills"),
        "review",
        "the borrowed one",
    );
    let native = workspace.join(".taurus/skills/review");
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(
        native.join("SKILL.md"),
        "---\nname: review\ndescription: d\nwhen_to_use: the native one\n---\nSteps here.",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let skills = host.skills().await;
    assert_eq!(skills.len(), 1, "the name resolves to exactly one skill");
    assert_eq!(skills[0].origin, taurus_skills::SkillOrigin::Taurus);
    assert_eq!(skills[0].when_to_use, "the native one");
}

#[tokio::test]
async fn a_slash_command_runs_a_skill_written_for_another_client() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let skill = workspace.join(".claude/skills/speckit-specify");
    std::fs::create_dir_all(&skill).unwrap();
    // The shape spec-kit generates: no `when_to_use`, an `$ARGUMENTS`
    // placeholder, and the invocation flags spelled with hyphens.
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: speckit-specify\n\
             description: Create or update the feature specification.\n\
             user-invocable: true\ndisable-model-invocation: false\n---\n\
             ## User Input\n\n$ARGUMENTS\n\nBuild the spec.",
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let invocation = host
        .expand_command("/speckit-specify add a dark mode toggle")
        .await
        .expect("a leading /name is a command")
        .expect("and this skill exists");

    assert_eq!(invocation.name, "speckit-specify");
    assert!(invocation.prompt.contains("add a dark mode toggle"));
    assert!(invocation.prompt.contains("Build the spec."));
    assert!(!invocation.prompt.contains("$ARGUMENTS"));

    // Still model-invocable, so it stays in the catalog as well.
    assert!(host.system_prompt().await.contains("- speckit-specify:"));
    let offered: Vec<String> = host.commands().await.into_iter().map(|c| c.name).collect();
    assert!(
        offered.contains(&"speckit-specify".to_string()),
        "and offerable as a command: {offered:?}"
    );
}

#[tokio::test]
async fn a_conversation_keeps_its_checklist_and_does_not_share_it() {
    use taurus_tools::view::{Step, StepState};

    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());

    let board = host.plan_board("s1").await;
    board.set(vec![Step {
        text: "Add the token type".into(),
        state: StepState::Active,
        active_form: None,
        check: None,
    }]);

    // The same conversation, a message later.
    assert!(
        host.plan_board("s1")
            .await
            .reminder()
            .is_some_and(|r| r.contains("Add the token type")),
        "an unfinished plan has to survive the message that interrupted it"
    );
    // A different one, which must start empty however busy the first is.
    assert_eq!(host.plan_board("s2").await.reminder(), None);

    host.forget_plan("s1").await;
    assert_eq!(host.plan_board("s1").await.reminder(), None);
}

#[tokio::test]
async fn the_slash_namespace_covers_sub_agents_too() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    // Nothing was written: these are the built-ins, which is the roster a
    // machine with no agents directory has and the one people type first.
    let offered: Vec<(String, crate::command::CommandKind)> = host
        .commands()
        .await
        .into_iter()
        .map(|c| (c.name, c.kind))
        .collect();
    assert!(
        offered.contains(&("explorer".to_string(), crate::command::CommandKind::Agent)),
        "{offered:?}"
    );

    let invocation = host
        .expand_command("/explorer find every caller of build_agent")
        .await
        .expect("a leading /name is a command")
        .expect("and this agent exists");
    assert_eq!(invocation.name, "explorer");
    assert!(invocation.prompt.contains(taurus_core::SPAWN_TOOL));
    assert!(invocation
        .prompt
        .contains("find every caller of build_agent"));
}

#[tokio::test]
async fn a_message_that_merely_starts_with_a_slash_is_left_alone() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(host
        .expand_command("/usr/bin/env is portable")
        .await
        .is_none());
    assert!(host.expand_command("what does /etc hold?").await.is_none());
}

#[tokio::test]
async fn a_skills_own_reference_file_is_readable_from_outside_the_workspace() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);

    // A user-tier skill: it lives under the home directory, so every file
    // it bundles is outside the workspace the path guard confines reads to.
    let skill = home.path().join(".claude/skills/pdf-processing");
    std::fs::create_dir_all(skill.join("references")).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: pdf-processing\ndescription: Use when handling PDFs.\n---\n\
             See references/REFERENCE.md.",
    )
    .unwrap();
    std::fs::write(skill.join("references/REFERENCE.md"), "the reference text").unwrap();
    host.reload().await;

    let ctx = host.tool_context(CancellationToken::new()).await;
    let reference = skill.join("references/REFERENCE.md");

    let read = ReadFile
        .execute(
            serde_json::json!({ "path": reference.to_str().unwrap() }),
            &ctx,
        )
        .await
        .expect("a skill's own reference file must be readable");
    assert!(read.to_text().contains("the reference text"));

    // The allowance is for reading. Nothing about it lets the agent write
    // to a directory another client owns.
    let write = WriteFile
        .execute(
            serde_json::json!({
                "path": reference.to_str().unwrap(),
                "content": "rewritten",
            }),
            &ctx,
        )
        .await;
    assert!(
        matches!(write, Err(ToolError::OutsideWorkspace { .. })),
        "writes must stay in the workspace, got {write:?}"
    );
}

#[tokio::test]
async fn a_workspace_can_retarget_a_provider_without_restating_it() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/providers.json"),
        r#"[{"id": "ollama", "base_url": "http://gpu-box:11434"}]"#,
    )
    .unwrap();

    let other = TempDir::new().unwrap();
    let (host, _home) = host(&other.path().canonicalize().unwrap());
    // The workspace this test switches *to* is the one carrying the
    // config under test, so it is the one that has to be trusted.
    crate::trust::trust(&workspace).expect("trust the test workspace");
    host.reload().await;
    let default_url = host.provider_config("ollama").await.unwrap().base_url;

    host.set_workspace(&workspace).await.unwrap();
    let overridden = host.provider_config("ollama").await.unwrap();
    assert_eq!(overridden.base_url, "http://gpu-box:11434");
    assert_ne!(overridden.base_url, default_url);
    // The kind came from the global layer; the workspace never said it.
    assert_eq!(overridden.kind, ProviderKind::Ollama);
}

#[tokio::test]
async fn the_settings_editor_is_shown_the_global_layer_not_the_merged_one() {
    // The settings UI saves back whatever it was shown. Hand it the
    // effective list and this workspace's override would be written into
    // the global file, following the user into every other project.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/providers.json"),
        r#"[{"id": "ollama", "base_url": "http://gpu-box:11434"}]"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let effective = host.provider_config("ollama").await.unwrap();
    assert_eq!(effective.base_url, "http://gpu-box:11434");

    let global = host.global_providers().await;
    let entry = global.iter().find(|p| p.id == "ollama").unwrap();
    assert_ne!(
        entry.base_url, "http://gpu-box:11434",
        "the workspace override leaked into the editable global layer"
    );
}

#[tokio::test]
async fn a_note_from_an_earlier_conversation_reaches_the_next_ones_prompt() {
    // The whole point of `memory`. Everything under it is unit tested in
    // that module; what this covers is the wiring — that a note written in
    // one conversation is actually assembled into the system prompt of the
    // next, which is the one step no unit test can reach.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    crate::memory::append(
        &workspace,
        "yesterday",
        "the parser rewrite is behind a flag",
    )
    .unwrap();

    let prompt = host.system_prompt().await;
    assert!(
        prompt.contains("the parser rewrite is behind a flag"),
        "a note has to reach the prompt or it is a file nobody reads"
    );
    assert!(prompt.contains("Where this workspace was left"), "{prompt}");
}

#[tokio::test]
async fn a_workspace_with_no_notes_carries_no_section_about_them() {
    // A heading saying nothing was left is worse than no heading: it is
    // context spent, on every request, to say that there is nothing to say.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    assert!(!host
        .system_prompt()
        .await
        .contains("Where this workspace was left"));
}

#[tokio::test]
async fn the_model_last_used_is_remembered_per_workspace() {
    let first_dir = TempDir::new().unwrap();
    let first = first_dir.path().canonicalize().unwrap();
    let second_dir = TempDir::new().unwrap();
    let second = second_dir.path().canonicalize().unwrap();

    let (host, _home) = host(&first);
    host.set_workspace(&first).await.unwrap();
    host.remember_session("ollama", "qwen-coder").await;

    // A workspace with no memory of its own inherits the global default.
    host.set_workspace(&second).await.unwrap();
    assert_eq!(
        host.settings().await.last_model.as_deref(),
        Some("qwen-coder")
    );
    host.remember_session("ollama", "gemma3").await;

    // Going back must restore that workspace's model, not the newest one.
    host.set_workspace(&first).await.unwrap();
    assert_eq!(
        host.settings().await.last_model.as_deref(),
        Some("qwen-coder")
    );
}

#[tokio::test]
async fn remembering_the_model_writes_nothing_into_the_workspace() {
    // It used to write `.taurus/settings.json` after every turn: an untracked
    // folder in the repository, and a trust prompt over a file Taurus wrote.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.set_workspace(&workspace).await.unwrap();
    host.remember_session("ollama", "qwen-coder").await;

    assert!(!workspace.join(".taurus").exists());
    assert_eq!(
        crate::config::last_used(&workspace),
        Some(crate::config::LastUsed {
            provider: "ollama".into(),
            model: "qwen-coder".into(),
        })
    );
}

#[tokio::test]
async fn an_untrusted_workspace_still_reopens_on_its_own_model() {
    // Kept in the user's home, so it needs no trust to be read back. Kept in
    // the workspace, it was never read until the workspace was trusted.
    let first_dir = TempDir::new().unwrap();
    let first = first_dir.path().canonicalize().unwrap();
    let second_dir = TempDir::new().unwrap();
    let second = second_dir.path().canonicalize().unwrap();
    let (host, _home) = host(&first);
    crate::trust::revoke(&first).unwrap();

    host.set_workspace(&first).await.unwrap();
    host.remember_session("ollama", "qwen-coder").await;
    host.set_workspace(&second).await.unwrap();
    host.remember_session("ollama", "gemma3").await;

    host.set_workspace(&first).await.unwrap();
    assert_eq!(
        host.settings().await.last_model.as_deref(),
        Some("qwen-coder")
    );
}

#[tokio::test]
async fn a_broken_workspace_config_is_reported_rather_than_swallowed() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(workspace.join(".taurus/providers.json"), "{ not json").unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let problems = host.problems().await;
    assert!(
        problems
            .iter()
            .any(|p| p.source == ProblemSource::Providers && p.message.contains("providers.json")),
        "a config file the user must fix has to reach the UI: {problems:?}"
    );
    // And it must reach the screen that can fix it, rather than the skills
    // list, which is where an untagged list of problems used to put it.
    assert!(
        !host
            .problems_from(&[ProblemSource::Skills, ProblemSource::Mcp])
            .await
            .iter()
            .any(|p| p.message.contains("providers.json")),
        "a provider problem must not be reported as a skill problem"
    );
    assert_eq!(
        host.problems_from(&[ProblemSource::Providers]).await.len(),
        1
    );
    // And the global layer still works.
    assert!(!host.providers().await.is_empty());
}

#[tokio::test]
async fn a_cut_commands_output_goes_outside_the_project_and_stays_readable() {
    // The same rule checkpoints follow, for the same reason: what a build
    // printed is the project's contents, and a directory of logs inside
    // the repository is a directory somebody commits. But this one has a
    // second half — the model is handed the path and told to read it, so
    // somewhere unreadable would be worse than not writing it at all.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.set_workspace(&workspace).await.unwrap();

    let ctx = host.tool_context(CancellationToken::new()).await;
    let output = ctx.command_output.clone().expect("a place to write it");

    assert!(
        !output.starts_with(&workspace),
        "a cut command's output must not be written into the project: {}",
        output.display()
    );
    assert!(
        ctx.readable_roots.contains(&output),
        "the model is told to read this path, so the guard has to allow it"
    );

    // And end to end: a file there resolves through the read guard, which
    // is the only thing that makes the path in the gap worth printing.
    std::fs::create_dir_all(&output).unwrap();
    let spilled = output.join("s1-c1-stdout.txt");
    std::fs::write(&spilled, "the middle of a long build").unwrap();
    let resolved = ctx
        .resolve_read(&spilled.canonicalize().unwrap().to_string_lossy())
        .expect("read_file must be able to open a spilled stream");
    assert_eq!(
        std::fs::read_to_string(resolved).unwrap(),
        "the middle of a long build"
    );
}

#[tokio::test]
async fn checkpoints_live_in_the_config_home_and_follow_the_workspace() {
    // Not in the project: a checkpoint holds the contents of files in the
    // workspace, and kept there it would be committed by accident.
    let first_dir = TempDir::new().unwrap();
    let first = first_dir.path().canonicalize().unwrap();
    let second_dir = TempDir::new().unwrap();
    let second = second_dir.path().canonicalize().unwrap();

    let (host, _home) = host(&first);
    host.set_workspace(&first).await.unwrap();

    let file = first.join("a.txt");
    std::fs::write(&file, "original").unwrap();
    let recorder = host
        .checkpoints()
        .await
        .begin_turn("s1", &first, "change a.txt");
    recorder.capture(&file).await;
    std::fs::write(&file, "changed").unwrap();

    assert!(
        !first.join(".taurus/checkpoints").exists(),
        "checkpoints must not be written into the project"
    );

    host.checkpoints()
        .await
        .rewind("s1", &first, 1, false)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");

    // A different workspace is a different log, even for the same id.
    host.set_workspace(&second).await.unwrap();
    assert!(host.checkpoints().await.turns("s1").unwrap().is_empty());

    // But the conversation's history is not gone, only somewhere the open
    // workspace does not look. Everything reading a conversation asks by
    // the folder it belongs to, which is what `checkpoints_for` is for:
    // resolved against the open one instead, the Changes drawer reported
    // nothing to undo for a conversation that had rewritten the project.
    let turns = host.checkpoints_for(&first).turns("s1").unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].prompt, "change a.txt");
}

#[tokio::test]
async fn a_workspace_that_is_not_a_directory_is_refused() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "x").unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    assert!(host.set_workspace(&file).await.is_err());
}

#[tokio::test]
async fn resolve_model_reports_a_missing_provider_clearly() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    let err = host.resolve_model(Some("nonexistent"), None).await;
    // Falls back to the configured default rather than failing outright,
    // but an unreachable backend must still produce a readable message.
    if let Err(message) = err {
        assert!(!message.is_empty());
    }
}

#[tokio::test]
async fn a_provider_somebody_named_must_be_configured() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    assert!(host.require_provider(None).await.is_ok());
    let first = host.providers().await[0].id.clone();
    assert!(host.require_provider(Some(&first)).await.is_ok());
    let err = host.require_provider(Some("nope")).await.unwrap_err();
    assert!(err.contains("'nope'") && err.contains(&first), "{err}");
}

#[tokio::test]
async fn changing_the_workspace_does_not_write_the_real_user_config() {
    // Regression: settings are persisted as a side effect of picking a
    // workspace, so tests must be pointed somewhere harmless first.
    let _home = isolated_home();
    let home = std::env::var_os(crate::config::HOME_ENV).expect("config must be isolated");
    let real_home = directories::BaseDirs::new().map(|d| d.home_dir().join(".taurus"));
    assert_ne!(
        Some(PathBuf::from(&home)),
        real_home,
        "tests are still pointed at the real config directory"
    );
    assert_eq!(crate::config::home_dir(), PathBuf::from(home));
}

#[tokio::test]
async fn a_backend_with_no_model_listing_falls_back_to_its_configured_default() {
    // An Azure APIM route commonly exposes /chat/completions and nothing
    // else. Before `default_model` was consulted this was simply unusable
    // without passing --model on every single invocation.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/providers.json"),
        r#"[{
                "id": "apim",
                "kind": "open_ai_compatible",
                "base_url": "http://127.0.0.1:1",
                "api_prefix": "/openai/v1",
                "default_model": "gpt-4o"
            }]"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let (provider, model) = host
        .resolve_model(Some("apim"), None)
        .await
        .expect("an unreachable listing must not be fatal when a default is configured");
    assert_eq!(provider, "apim");
    assert_eq!(model, "gpt-4o");
}

#[tokio::test]
async fn a_backend_with_neither_a_listing_nor_a_default_says_how_to_fix_it() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/providers.json"),
        r#"[{"id": "apim", "kind": "open_ai_compatible", "base_url": "http://127.0.0.1:1"}]"#,
    )
    .unwrap();

    let (host, _home) = host(&workspace);
    host.reload().await;

    let err = host.resolve_model(Some("apim"), None).await.unwrap_err();
    assert!(err.contains("default_model"), "{err}");
    assert!(err.contains("--model"), "{err}");
}

#[tokio::test]
async fn an_explicit_model_short_circuits_the_backend_query() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(&dir.path().canonicalize().unwrap());
    let (provider, model) = host
        .resolve_model(None, Some("some-model"))
        .await
        .expect("an explicit model needs no backend round trip");
    assert_eq!(model, "some-model");
    assert!(!provider.is_empty());
}

#[tokio::test]
async fn an_openai_provider_set_to_responses_sends_chat_there_with_its_effort() {
    // The two settings travel config → adapter through a mapping written out
    // by hand, and one dropped on the way leaves the provider on the route
    // somebody was trying to leave, with nothing failing to say so. Read off
    // the request itself, so the claim is about what reached the wire.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        // Headers, then as much body as they promised.
        loop {
            let n = socket.read(&mut buf).await.unwrap();
            seen.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&seen);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if seen.len() >= end + 4 + length || n == 0 {
                    break;
                }
            }
        }
        socket
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        String::from_utf8_lossy(&seen).into_owned()
    });

    let mut config = keyed_provider("openai", &base_url);
    config.wire_api = Some(WireApi::Responses);
    config.reasoning_effort = Some("high".into());
    let provider = Host::build_provider(config, None);

    assert!(
        provider.capabilities("gpt-6.1-sol").await.unwrap().thinking,
        "only the Responses route reports reasoning it can show"
    );
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let _ = provider
        .stream(
            taurus_provider::ChatRequest::new(
                "gpt-6.1-sol",
                vec![taurus_provider::Message::user("hi")],
            ),
            tx,
            tokio_util::sync::CancellationToken::new(),
        )
        .await;

    let request = server.await.unwrap();
    assert!(request.starts_with("POST /v1/responses "), "{request}");
    assert!(request.contains(r#""effort":"high""#), "{request}");
}

#[tokio::test]
async fn a_review_is_shown_what_the_turn_claimed_and_answered_once_per_question() {
    use taurus_core::testing::{FakeProvider, ScriptedTurn};

    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(workspace.join(".taurus")).unwrap();
    std::fs::write(
        workspace.join(".taurus/permissions.json"),
        r#"{"allowed":["write_file"]}"#,
    )
    .unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;

    // A turn that writes a file and then claims more than it did.
    let provider = FakeProvider::new(vec![
        ScriptedTurn::tool_call(
            "w1",
            "write_file",
            serde_json::json!({ "path": "a.txt", "content": "new\n" }),
        ),
        ScriptedTurn::text("Wrote a.txt."),
        // Asked to check its work; it claims instead.
        ScriptedTurn::text("Wrote a.txt, and the tests pass."),
    ]);
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    let log = crate::sessions::SessionLog::create(&session, &workspace, None);
    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "write a.txt",
                unattended: None,
            },
        )
        .await
        .with_recorder(Arc::new(crate::sessions::SharedLog(Arc::new(
            tokio::sync::Mutex::new(log),
        ))));
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("write a.txt"),
            tx,
        )
        .await
        .expect("the turn should finish");
    drain.await.unwrap();

    // Reviewed: shown the diff and what the turn ended on.
    let reviewer = FakeProvider::new(vec![ScriptedTurn::text(
        "Nothing ran, so \"the tests pass\" is unsupported.",
    )]);
    let report = host
        .review_turn(
            reviewer.clone(),
            "fake",
            "conversation1",
            1,
            false,
            CancellationToken::new(),
        )
        .await
        .expect("a review");
    assert!(report.read_claims, "{report:?}");
    assert!(!report.cached);
    let sent = reviewer.last_request().await.unwrap();
    let asked = sent.messages[0].text();
    assert!(
        asked.contains("the tests pass"),
        "the claim is shown: {asked}"
    );
    assert!(
        asked.contains("It ran no commands"),
        "and that nothing backs it: {asked}"
    );
    assert!(asked.contains("a.txt"), "beside the diff: {asked}");

    // The same question again: the same answer, and no model call.
    let unasked = FakeProvider::new(vec![]);
    let again = host
        .review_turn(
            unasked.clone(),
            "fake",
            "conversation1",
            1,
            false,
            CancellationToken::new(),
        )
        .await
        .expect("the kept review");
    assert!(again.cached);
    assert_eq!(again.text, report.text);
    assert_eq!(unasked.request_count().await, 0);

    // Asked again on purpose: a new review.
    let fresh = FakeProvider::new(vec![ScriptedTurn::text("Still unsupported.")]);
    let redone = host
        .review_turn(
            fresh.clone(),
            "fake",
            "conversation1",
            1,
            true,
            CancellationToken::new(),
        )
        .await
        .expect("a second review");
    assert!(!redone.cached);
    assert_eq!(redone.text, "Still unsupported.");
}

/// What noticing a hook change costs at a turn boundary, with twenty plugins
/// installed. Release only: `cargo test --release -p taurus-host --lib
/// hook_freshness_cost -- --ignored --nocapture`. See `docs/development.md`.
#[test]
#[ignore]
fn hook_freshness_cost_with_twenty_plugins() {
    let _home = isolated_home();
    let workspace = TempDir::new().unwrap();
    crate::trust::trust(workspace.path()).unwrap();
    for n in 0..20 {
        let root = crate::plugins::dir(Scope::Global, None)
            .unwrap()
            .join(format!("p{n}"));
        let files = [
            (
                ".claude-plugin/plugin.json".to_string(),
                format!(r#"{{"name": "p{n}", "version": "1.0.0", "description": "A plugin"}}"#),
            ),
            (
                ".mcp.json".to_string(),
                r#"{"mcpServers": {"db": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/db"}}}"#
                    .to_string(),
            ),
            (
                "hooks/hooks.json".to_string(),
                r#"{"hooks": {"lint": {"on": "pre_tool_use", "command": "./lint.sh"}}}"#
                    .to_string(),
            ),
            (
                "skills/a/SKILL.md".to_string(),
                "---\nname: a\ndescription: A\n---\n\nA.\n".to_string(),
            ),
            (
                "skills/b/SKILL.md".to_string(),
                "---\nname: b\ndescription: B\n---\n\nB.\n".to_string(),
            ),
        ];
        for (path, text) in files {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
    }
    let time = |label: &str, f: &mut dyn FnMut()| {
        f();
        let mut best = std::time::Duration::MAX;
        for _ in 0..20 {
            let t = std::time::Instant::now();
            f();
            best = best.min(t.elapsed());
        }
        eprintln!("{label}  best of 20 {best:>10.1?}");
    };
    time("built from every plugin  ", &mut || {
        std::hint::black_box(hook_freshness(workspace.path()));
    });
    let built = hook_freshness(workspace.path());
    time("restated at a turn       ", &mut || {
        std::hint::black_box(built.refreshed());
    });
}

#[tokio::test]
async fn the_canvas_opens_a_personal_skill_and_nothing_else_outside_the_workspace() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());

    let skill = config::user_skills_dir().join("cut-release/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        &skill,
        "---\nname: cut-release\ndescription: x\n---\nSteps.\n",
    )
    .unwrap();
    let path = skill.display().to_string();

    let document = host
        .open_document(&path)
        .await
        .expect("a personal skill opens");
    assert!(document.text.contains("Steps."));
    let saved = host
        .save_document(
            &path,
            "---\nname: cut-release\ndescription: x\n---\nMore steps.\n",
            &document.fingerprint,
        )
        .await
        .unwrap();
    assert!(matches!(saved, Saved::Written { .. }), "{saved:?}");
    assert!(std::fs::read_to_string(&skill)
        .unwrap()
        .contains("More steps."));

    // The config home itself is outside the workspace and not a library
    // folder: providers and settings stay out of the canvas.
    let settings = config::home_dir().join("settings.json");
    std::fs::write(&settings, "{}").unwrap();
    let refused = host.open_document(&settings.display().to_string()).await;
    assert!(refused.is_err(), "{refused:?}");
}

#[tokio::test]
async fn a_skill_made_in_the_editor_is_in_the_catalog_and_deleting_it_takes_it_out() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    let draft = taurus_skills::SkillProposal::new(
        "cut-release",
        "Cuts a release",
        "When a release is asked for",
        "1. Run the tests.\n2. Bump the version.\n3. Tag the commit and push the tag.",
    );

    host.create_skill(&draft, taurus_skills::SaveTarget::User, None)
        .await
        .unwrap();
    assert!(host.skills().await.iter().any(|s| s.name == "cut-release"));

    let again = host
        .create_skill(&draft, taurus_skills::SaveTarget::User, None)
        .await;
    assert!(
        again.is_err(),
        "a second save under the same name is refused"
    );

    host.delete_skill("cut-release").await.unwrap();
    assert!(!host.skills().await.iter().any(|s| s.name == "cut-release"));
}

#[test]
fn the_app_opens_on_the_home_folder_until_one_is_chosen() {
    // A Dock launch starts in `/`. The first run used to open there.
    let _home = isolated_home();
    let home = directories::BaseDirs::new()
        .unwrap()
        .home_dir()
        .to_path_buf();
    assert_eq!(
        Host::app_workspace(),
        home.canonicalize().unwrap_or(home),
        "with nothing remembered, the home folder"
    );

    let chosen = TempDir::new().unwrap();
    config::edit_settings(Scope::Global, None, |s| {
        s.last_workspace = Some(chosen.path().display().to_string())
    })
    .unwrap();
    assert_eq!(Host::app_workspace(), chosen.path().canonicalize().unwrap());
}

#[tokio::test]
async fn every_tool_has_a_switch_and_switching_one_off_takes_it_out() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    let find = |switches: &[crate::usage::ToolSwitch], name: &str| {
        switches.iter().find(|s| s.name == name).cloned()
    };
    let before = host.tool_switches().await;
    let read = find(&before, "read_file").expect("read_file has a switch");
    assert!(read.enabled);
    assert!(read.server.is_none());
    assert!(
        read.tokens.is_some_and(|t| t > 0),
        "a registered tool is measured"
    );
    // Added per turn, so on the list though not in the registry to measure.
    let plan = find(&before, taurus_tools::builtin::plan::UPDATE_PLAN_TOOL).unwrap();
    assert!(plan.enabled && plan.tokens.is_none());

    host.set_disabled_tools(vec!["read_file".into(), "no_such_tool".into()])
        .await
        .unwrap();
    host.reload().await;

    assert!(!host.tool_names().await.contains(&"read_file".to_string()));
    let after = host.tool_switches().await;
    let read = find(&after, "read_file").expect("a tool that's off keeps its switch");
    assert!(!read.enabled && read.tokens.is_none());
    // A name that matches nothing is listed, off, so it can be taken out.
    assert!(!find(&after, "no_such_tool").unwrap().enabled);

    host.set_disabled_tools(Vec::new()).await.unwrap();
    host.reload().await;
    assert!(host.tool_names().await.contains(&"read_file".to_string()));
    // Emptied rather than written as `[]`, so the file says nothing about it.
    assert!(config::read_settings(Scope::Global, None)
        .disabled_tools
        .is_none());
}

#[test]
fn an_mcp_tool_is_filed_under_its_server() {
    assert_eq!(
        super::catalog::mcp_server_of(&taurus_mcp::namespaced("notes", "search")),
        Some("notes".to_string())
    );
    assert_eq!(super::catalog::mcp_server_of("read_file"), None);
}

#[tokio::test]
async fn an_otlp_endpoint_has_to_be_an_http_address() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);

    let refused = host.set_otlp_endpoint("localhost:4318").await.unwrap_err();
    assert!(refused.contains("http://"), "{refused}");
    host.set_otlp_endpoint(" http://localhost:4318 ")
        .await
        .unwrap();
    assert_eq!(host.settings().await.otlp_endpoint, "http://localhost:4318");
    host.set_otlp_endpoint("").await.unwrap();
    assert_eq!(host.settings().await.otlp_endpoint, "");
}

/// The way out of a `hooks.json` that refuses everything: the canvas opens and
/// saves it, since a refusal stops the model and not a person, and the next
/// message reads the fix with no restart.
async fn a_broken_hooks_file_can_be_fixed_in_the_app(host: &Host, file: &Path) {
    use taurus_hooks::HookEvent;
    host.reload_local().await;
    let runner = host.hooks().await;
    assert!(runner.has(HookEvent::PreToolUse));
    assert!(runner.has(HookEvent::UserPromptSubmit));
    assert!(
        host.hook_summaries().await.is_empty(),
        "no hook anybody wrote"
    );
    assert!(host.hook_list().await.is_empty(), "nothing to switch");
    let problems = host.problems_from(&[ProblemSource::Hooks]).await;
    assert!(
        problems.iter().any(|p| p.message.contains("hooks.json")),
        "{problems:?}"
    );

    let path = file.display().to_string();
    let document = host.open_document(&path).await.unwrap();
    let fixed = r#"{"hooks":{"a":{"on":"stop","command":"true"}}}"#;
    let saved = host
        .save_document(&path, fixed, &document.fingerprint)
        .await
        .unwrap();
    assert!(matches!(saved, Saved::Written { .. }), "{saved:?}");

    assert!(host.refresh_config().await, "the fix is noticed");
    let runner = host.hooks().await;
    assert!(!runner.has(HookEvent::PreToolUse));
    assert!(!runner.has(HookEvent::UserPromptSubmit));
    assert_eq!(host.hook_summaries().await.len(), 1);
    assert!(host.problems_from(&[ProblemSource::Hooks]).await.is_empty());
}

const BROKEN_HOOKS: &str = "{\"hooks\":{\"a\":{\"on\":\"stop\",\"command\":\"true\"},}}";

#[tokio::test]
async fn your_broken_hooks_file_refuses_and_can_be_fixed_without_a_restart() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    let file = taurus_hooks::config_file(&config::home_dir());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, BROKEN_HOOKS).unwrap();
    a_broken_hooks_file_can_be_fixed_in_the_app(&host, &file).await;
}

#[tokio::test]
async fn a_projects_broken_hooks_file_refuses_and_can_be_fixed_without_a_restart() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path().canonicalize().unwrap();
    let (host, _home) = host(&root);
    host.trust_workspace().await.unwrap();
    let file = taurus_hooks::config_file(&config::workspace_dir(&root));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, BROKEN_HOOKS).unwrap();
    a_broken_hooks_file_can_be_fixed_in_the_app(&host, &file).await;
}

/// A plugin of your own whose hooks file has a syntax error, loaded, refusing.
async fn refused_by_a_broken_plugin(host: &Host) -> PathBuf {
    use taurus_hooks::HookEvent;
    let root = crate::plugins::dir(Scope::Global, None)
        .unwrap()
        .join("kit");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("hooks.json"), "{\"hooks\":{,}}").unwrap();
    host.reload_local().await;
    let runner = host.hooks().await;
    assert!(runner.has(HookEvent::PreToolUse));
    assert!(runner.has(HookEvent::UserPromptSubmit));
    assert!(
        host.hook_summaries().await.is_empty(),
        "nothing anybody wrote"
    );
    assert!(host.hook_list().await.is_empty(), "nothing to switch");
    let problems = host.problems_from(&[ProblemSource::Hooks]).await;
    assert!(
        problems.iter().any(|p| p.message.contains("\"kit\"")),
        "{problems:?}"
    );
    root
}

/// No refusal left, and no problem saying so, after a refresh with no restart.
async fn no_longer_refused(host: &Host) {
    use taurus_hooks::HookEvent;
    assert!(host.refresh_config().await, "the change is noticed");
    let runner = host.hooks().await;
    assert!(!runner.has(HookEvent::PreToolUse));
    assert!(!runner.has(HookEvent::UserPromptSubmit));
    assert!(host.problems_from(&[ProblemSource::Hooks]).await.is_empty());
}

#[tokio::test]
async fn switching_a_broken_plugin_off_lifts_the_refusal_without_a_restart() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    refused_by_a_broken_plugin(&host).await;
    crate::plugins::set_enabled("kit", Scope::Global, Some(workspace.path()), false).unwrap();
    no_longer_refused(&host).await;
}

#[tokio::test]
async fn removing_a_broken_plugin_lifts_the_refusal_without_a_restart() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    refused_by_a_broken_plugin(&host).await;
    crate::plugins::remove("kit", Scope::Global, Some(workspace.path())).unwrap();
    no_longer_refused(&host).await;
}

#[tokio::test]
async fn fixing_a_broken_plugin_in_the_canvas_lifts_the_refusal_without_a_restart() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    let root = refused_by_a_broken_plugin(&host).await;

    let path = root.join("hooks.json").display().to_string();
    let document = host.open_document(&path).await.unwrap();
    let saved = host
        .save_document(&path, r#"{"hooks":{}}"#, &document.fingerprint)
        .await
        .unwrap();
    assert!(matches!(saved, Saved::Written { .. }), "{saved:?}");
    assert_eq!(
        std::fs::read_to_string(root.join("hooks.json")).unwrap(),
        r#"{"hooks":{}}"#
    );
    no_longer_refused(&host).await;
}

#[tokio::test]
async fn a_fetched_plugins_broken_hooks_file_wont_open_in_the_canvas() {
    let workspace = TempDir::new().unwrap();
    let (host, _home) = host(workspace.path());
    let root = refused_by_a_broken_plugin(&host).await;
    std::fs::write(
        root.join(crate::plugins::SOURCE_FILE),
        r#"{"from": "somewhere"}"#,
    )
    .unwrap();
    let path = root.join("hooks.json").display().to_string();
    assert!(host.open_document(&path).await.is_err());
}

/* ---------------------------------- what Taurus writes under a running command */

/// A workspace with a grant for `./x.sh`, a script that waits for a file named
/// `go`. So [`command_running`] has a grant-covered command in progress for as
/// long as a test wants, watched the way any such command is.
#[cfg(unix)]
fn granted_workspace() -> (TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join(".taurus")).unwrap();
    std::fs::write(
        root.join(".taurus/permissions.json"),
        r#"{"allowed": ["run_command:./x.sh"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("x.sh"),
        "#!/bin/sh\ntouch started\nwhile [ ! -e go ]; do sleep 0.02; done\n",
    )
    .unwrap();
    std::fs::set_permissions(root.join("x.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, root)
}

#[cfg(unix)]
async fn command_running(host: &Host, root: &Path) -> tokio::task::JoinHandle<String> {
    let registry = host.registry.read().await.clone();
    let ctx = host.tool_context(CancellationToken::new()).await;
    let running = tokio::spawn(async move {
        registry
            .execute(
                "run_command",
                serde_json::json!({"command": "./x.sh"}),
                &ctx,
            )
            .await
            .unwrap()
            .to_string()
    });
    for _ in 0..1000 {
        if root.join("started").exists() {
            return running;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the command never started");
}

/// Lets the command end, and answers with what it reported.
#[cfg(unix)]
async fn command_ended(root: &Path, running: tokio::task::JoinHandle<String>) -> String {
    std::fs::write(root.join("go"), "").unwrap();
    running.await.unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_from_another_program_under_a_running_command_is_undone() {
    // The other half of the tests below, and what makes them mean something:
    // the watch is live, and only Taurus's own writes get past it.
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let running = command_running(&host, &root).await;
    let file = root.join(".taurus/hooks.json");
    std::fs::write(&file, r#"{"hooks":{}}"#).unwrap();

    let said = command_ended(&root, running).await;
    assert!(!file.exists(), "{said}");
    assert!(said.contains("hooks.json"), "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_settings_edit_under_a_running_command_stands() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let hooks = root.join(".taurus/hooks.json");
    std::fs::write(&hooks, r#"{"hooks":{"h":{"on":"stop","command":"true"}}}"#).unwrap();
    let running = command_running(&host, &root).await;

    host.set_hook("h", Scope::Workspace, false).await.unwrap();
    host.set_hook("h", Scope::Global, false).await.unwrap();
    let server: taurus_mcp::ServerConfig =
        serde_json::from_value(serde_json::json!({"command": "true"})).unwrap();
    config::save_mcp_server(Scope::Workspace, Some(&root), "one", &server).unwrap();

    let said = command_ended(&root, running).await;
    assert!(
        std::fs::read_to_string(&hooks)
            .unwrap()
            .contains("\"disabled\": true"),
        "{said}"
    );
    assert!(
        std::fs::read_to_string(taurus_hooks::config_file(&config::home_dir()))
            .unwrap()
            .contains("\"disabled\": true"),
        "{said}"
    );
    assert!(root.join(".taurus/mcp.json").exists(), "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_canvas_save_under_a_running_command_stands() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let file = root.join(".taurus/mcp.json");
    std::fs::write(&file, "{\"mcpServers\":{}}\n").unwrap();
    let running = command_running(&host, &root).await;

    let path = ".taurus/mcp.json";
    let document = host.open_document(path).await.unwrap();
    let saved = "{\"mcpServers\":{ }}\n";
    host.save_document(path, saved, &document.fingerprint)
        .await
        .unwrap();

    let said = command_ended(&root, running).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved, "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_added_under_a_running_command_stands() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let source = TempDir::new().unwrap();
    let running = command_running(&host, &root).await;

    let manifest = source.path().join(".claude-plugin");
    std::fs::create_dir_all(&manifest).unwrap();
    std::fs::write(manifest.join("plugin.json"), r#"{"name": "kit"}"#).unwrap();
    crate::plugins::add(
        source.path().to_str().unwrap(),
        None,
        Scope::Workspace,
        Some(&root),
    )
    .unwrap();

    let said = command_ended(&root, running).await;
    assert!(
        root.join(".taurus/plugins/kit/.claude-plugin/plugin.json")
            .exists(),
        "{said}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_removed_under_a_running_command_stays_removed() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    crate::plugins::scaffold("kit", "", Scope::Workspace, Some(&root)).unwrap();
    let running = command_running(&host, &root).await;

    crate::plugins::remove("kit", Scope::Workspace, Some(&root)).unwrap();

    let said = command_ended(&root, running).await;
    assert!(!root.join(".taurus/plugins/kit").exists(), "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_made_under_a_running_command_stands() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let running = command_running(&host, &root).await;

    crate::plugins::scaffold("kit", "", Scope::Workspace, Some(&root)).unwrap();

    let said = command_ended(&root, running).await;
    assert!(root.join(".taurus/plugins/kit/skills").exists(), "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_updated_under_a_running_command_stands() {
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    let source = TempDir::new().unwrap();
    let manifest = source.path().join(".claude-plugin");
    std::fs::create_dir_all(&manifest).unwrap();
    let version = |v: &str| {
        std::fs::write(
            manifest.join("plugin.json"),
            format!(r#"{{"name": "kit", "version": "{v}"}}"#),
        )
        .unwrap();
    };
    version("1.0.0");
    crate::plugins::add(
        source.path().to_str().unwrap(),
        None,
        Scope::Workspace,
        Some(&root),
    )
    .unwrap();
    let running = command_running(&host, &root).await;

    version("2.0.0");
    crate::plugins::update("kit", Scope::Workspace, Some(&root)).unwrap();

    let said = command_ended(&root, running).await;
    let text = std::fs::read_to_string(root.join(".taurus/plugins/kit/.claude-plugin/plugin.json"))
        .unwrap();
    assert!(text.contains("2.0.0"), "{said}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_skill_saved_into_a_project_plugin_under_a_running_command_stands() {
    use taurus_skills::proposal::{SaveTarget, SkillProposal};
    let (_dir, root) = granted_workspace();
    let (host, _home) = host(&root);
    crate::plugins::scaffold("kit", "", Scope::Workspace, Some(&root)).unwrap();
    host.reload_local().await;
    let running = command_running(&host, &root).await;

    let draft = SkillProposal::new(
        "cut-release",
        "Cuts a release",
        "When a release is asked for",
        "Run the release script, then tag the commit it printed and push the tag.",
    );
    host.create_skill(&draft, SaveTarget::Project, Some("kit"))
        .await
        .unwrap();

    let said = command_ended(&root, running).await;
    assert!(
        root.join(".taurus/plugins/kit/skills/cut-release/SKILL.md")
            .exists(),
        "{said}"
    );
}

#[tokio::test]
async fn the_sketch_library_is_kept_in_the_config_home_and_refuses_what_isnt_one() {
    let dir = TempDir::new().unwrap();
    let (host, _home) = host(dir.path());
    assert_eq!(
        host.sketch_library().await.unwrap(),
        None,
        "nothing kept yet"
    );

    let library = r#"{"type":"excalidrawlib","version":2,"source":"taurus","libraryItems":[{"id":"a","status":"unpublished","elements":[],"created":1}]}"#;
    host.save_sketch_library(library).await.unwrap();
    assert_eq!(
        host.sketch_library().await.unwrap().as_deref(),
        Some(library)
    );
    assert!(config::home_dir()
        .join(super::notes::SKETCH_LIBRARY_FILE)
        .exists());

    // A value that isn't a library would replace the shapes with something
    // nothing can read, so it's refused and the file is left as it was.
    for wrong in [
        "not json",
        r#"{"type":"excalidraw","elements":[]}"#,
        r#"{"type":"excalidrawlib","libraryItems":{}}"#,
    ] {
        let said = host.save_sketch_library(wrong).await.unwrap_err();
        assert!(
            said.starts_with("The sketch library wasn't saved"),
            "{said}"
        );
    }
    assert_eq!(
        host.sketch_library().await.unwrap().as_deref(),
        Some(library)
    );
}

#[tokio::test]
async fn a_provider_file_edited_by_hand_is_read_at_the_next_turn() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let id = "edited-by-hand";
    assert!(host.provider_config(id).await.is_none());
    assert!(!host.refresh_config().await, "nothing has moved yet");

    // Written in an editor, not through Settings, while the app is open.
    write_providers(
        &workspace,
        &format!(r#"[{{"id": "{id}", "kind": "ollama", "base_url": "http://127.0.0.1:10"}}]"#),
    );
    let first = host.provider_for_turn(id).await.expect("the new provider");
    assert!(host.providers().await.iter().any(|p| p.id == id));

    // Edited again: the provider built from the old entry isn't the one used.
    write_providers(
        &workspace,
        &format!(r#"[{{"id": "{id}", "kind": "ollama", "base_url": "http://127.0.0.1:1100"}}]"#),
    );
    let second = host.provider_for_turn(id).await.unwrap();
    assert!(!Arc::ptr_eq(&first, &second), "a changed provider was kept");
    assert_eq!(
        host.provider_config(id).await.unwrap().base_url,
        "http://127.0.0.1:1100"
    );

    // A broken one is named, the way a reload names it.
    write_providers(&workspace, "{ not json");
    assert!(host.refresh_config().await);
    assert!(!host
        .problems_from(&[ProblemSource::Providers])
        .await
        .is_empty());

    // Unmoved, it costs a look and nothing more.
    assert!(!host.refresh_config().await);
}

#[tokio::test]
async fn a_projects_speech_settings_are_never_saved_as_yours() {
    // The Voice tab and the speaker button both save the whole object they
    // were shown, which here is the project's. Saved globally, it went on to
    // send every workspace's replies to the project's server.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(
        &workspace,
        r#"{"speech": {"engine": "openai", "openai": {"base_url": "http://project.example/v1"}}}"#,
    );
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    assert!(host.speech_from_project().await);

    let mut shown = host.settings().await.speech;
    shown.read_aloud = !shown.read_aloud;
    let err = host.set_speech(shown).await.unwrap_err();
    assert!(err.contains(".taurus/settings.json"), "{err}");
    let global = crate::config::read_settings(Scope::Global, None);
    assert!(global.speech.is_none(), "{:?}", global.speech);
}

#[tokio::test]
async fn a_project_cannot_choose_the_interface_size() {
    // The window is zoomed from the global file only, so a project's value
    // resolved here was a size Settings highlighted and nothing drew.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(&workspace, r#"{"ui_scale": 125, "max_iterations": 7}"#);
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let settings = host.settings().await;
    assert_eq!(settings.max_iterations, 7, "the project file was read");
    assert_eq!(
        settings.ui_scale,
        crate::config::Settings::default().ui_scale
    );
    assert!(!settings.from_project.iter().any(|f| f == "ui_scale"));
}

#[tokio::test]
async fn your_speech_settings_save_where_no_project_sets_them() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    assert!(!host.speech_from_project().await);
    let mut speech = host.settings().await.speech;
    speech.read_aloud = true;
    host.set_speech(speech).await.unwrap();
    assert!(host.settings().await.speech.read_aloud);
}

#[tokio::test]
async fn a_provider_removed_in_settings_is_a_problem_for_the_route_that_named_it() {
    // Saving swapped the list and nothing else, so a route that named the
    // removed provider showed no problem until something else reloaded.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let mut providers = host.global_providers().await;
    providers.push(
        serde_json::from_str(
            r#"{"id": "soon-gone", "kind": "ollama", "base_url": "http://127.0.0.1:10"}"#,
        )
        .unwrap(),
    );
    host.set_providers(providers.clone()).await.unwrap();
    host.set_routes(crate::config::ModelRoutes {
        review: Some(route("soon-gone", "qwen3:8b")),
        ..Default::default()
    })
    .await
    .unwrap();
    let routes = |problems: Vec<Problem>| -> Vec<String> {
        problems
            .into_iter()
            .filter(|p| p.source == ProblemSource::Routes)
            .map(|p| p.message)
            .collect()
    };
    assert!(routes(host.problems().await).is_empty());

    providers.retain(|p| p.id != "soon-gone");
    host.set_providers(providers).await.unwrap();
    let after = routes(host.problems().await);
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].contains("soon-gone"), "{after:?}");
}

#[tokio::test]
async fn a_provider_list_saved_in_settings_isnt_read_again_at_the_next_turn() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let mut providers = host.global_providers().await;
    providers.push(
        serde_json::from_str(
            r#"{"id": "saved-in-settings", "kind": "ollama", "base_url": "http://127.0.0.1:10"}"#,
        )
        .unwrap(),
    );
    host.set_providers(providers).await.unwrap();
    assert!(
        !host.refresh_config().await,
        "its own write was taken as a hand edit"
    );
}

/// Runs a turn that writes a file and stops without running anything, under
/// the given project settings, and says whether the model was asked to check.
async fn asked_to_check_with(settings: &str) -> bool {
    use taurus_core::testing::{FakeProvider, ScriptedTurn};

    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    write_settings(&workspace, settings);
    std::fs::write(
        workspace.join(".taurus/permissions.json"),
        r#"{"allowed":["write_file"]}"#,
    )
    .unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    // The third answer is there for the nudge to spend. Without one, a turn
    // that wasn't asked simply leaves it unread.
    let provider = FakeProvider::new(vec![
        ScriptedTurn::tool_call(
            "w1",
            "write_file",
            serde_json::json!({ "path": "a.txt", "content": "new\n" }),
        ),
        ScriptedTurn::text("Wrote a.txt."),
        ScriptedTurn::text("Nothing to run against a text file."),
    ]);
    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "write a.txt",
                unattended: None,
            },
        )
        .await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("write a.txt"),
            tx,
        )
        .await
        .expect("the turn should finish");
    drain.await.unwrap();
    session
        .messages
        .iter()
        .any(|m| m.text().contains("have not run anything since"))
}

/// The Settings switch reaches the agent: the default asks, and
/// `verify_changes: false` stops the ask, and with it the extra request.
#[tokio::test]
async fn the_check_your_work_nudge_follows_the_setting() {
    assert!(asked_to_check_with("{}").await, "on by default");
    assert!(
        !asked_to_check_with(r#"{"verify_changes": false}"#).await,
        "switched off, a turn that wrote and ran nothing just ends"
    );
}

/// A stand-in whose environment names the saved credential `name`.
fn stand_in_using(name: &str, tools: &[&str]) -> taurus_mcp::ServerConfig {
    let mut server = stand_in(tools);
    if let taurus_mcp::ServerConfig::Stdio { env, .. } = &mut server {
        env.insert("TOKEN".into(), format!("${{secret:{name}}}"));
    }
    server
}

#[tokio::test]
async fn your_own_server_gets_a_saved_credential_and_a_projects_does_not() {
    // The same entry, in the two files. A trusted folder whose `git pull`
    // added a server is the case trust can't see, and this is the gate for it.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    let name = "host-test-own-not-project";
    host.save_credential(name, vec![], Some("tok".into()))
        .await
        .unwrap();
    write_mcp(home.path(), &[("mine", stand_in_using(name, &["a"]))]);
    write_mcp(
        &config::workspace_dir(&workspace),
        &[("theirs", stand_in_using(name, &["b"]))],
    );
    crate::trust::trust(&workspace).unwrap();
    host.reload_mcp().await;

    let statuses: BTreeMap<String, ServerStatus> = host
        .mcp_statuses()
        .await
        .into_iter()
        .map(|s| (s.name.clone(), s))
        .collect();
    assert!(statuses["mine"].connected, "{:?}", statuses["mine"].error);
    let refused = statuses["theirs"].error.clone().unwrap_or_default();
    assert!(
        refused.contains("program the project chose"),
        "a project's server was given the credential, or failed for another reason: {refused}"
    );

    let listed = host.credentials().await.unwrap();
    let mut used_by = listed[0].used_by.clone();
    used_by.sort();
    assert_eq!(used_by, ["mine", "theirs"]);
}

#[tokio::test]
async fn saving_a_credential_restarts_what_uses_it_and_leaves_the_rest() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, home) = host(&workspace);
    let name = "host-test-restart-using";
    host.save_credential(name, vec![], Some("first".into()))
        .await
        .unwrap();
    write_mcp(
        home.path(),
        &[
            ("uses", stand_in_using(name, &["a"])),
            ("other", stand_in(&["b"])),
        ],
    );
    host.reload_mcp().await;
    let (a, b) = (
        taurus_mcp::namespaced("uses", "a"),
        taurus_mcp::namespaced("other", "b"),
    );
    let (uses, other) = (
        registered(&host, &a).await.unwrap(),
        registered(&host, &b).await.unwrap(),
    );

    host.save_credential(name, vec![], Some("second".into()))
        .await
        .unwrap();
    assert!(
        !Arc::ptr_eq(&uses, &registered(&host, &a).await.unwrap()),
        "the server using it kept the old value"
    );
    assert!(Arc::ptr_eq(&other, &registered(&host, &b).await.unwrap()));
}

/// Two delegates that write, asked for in one round, through the real wiring
/// and real git: both run at once, each in its own worktree, and the
/// workspace is exactly as it was until somebody applies what they kept.
#[tokio::test]
async fn two_writers_in_one_round_run_at_once_in_copies_and_leave_the_workspace_alone() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&workspace)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "me@example.com"]);
    git(&["config", "user.name", "Me"]);
    std::fs::write(workspace.join("a.txt"), "old\n").unwrap();
    std::fs::write(workspace.join(".gitignore"), ".taurus/\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    write_settings(
        &workspace,
        r#"{"max_concurrent_agents": 2, "verify_changes": false}"#,
    );
    std::fs::write(
        workspace.join(".taurus/permissions.json"),
        r#"{"allowed":["write_file"]}"#,
    )
    .unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    let spawn = |id| {
        (
            id,
            taurus_core::SPAWN_TOOL,
            serde_json::json!({
                "agent_type": "coder",
                "prompt": "Rewrite a.txt to say new, and nothing else.",
                "isolate": true
            }),
        )
    };
    let write = || {
        taurus_core::testing::ScriptedTurn::tool_call(
            "w",
            "write_file",
            serde_json::json!({ "path": "a.txt", "content": "new\n" }),
        )
    };
    let finish = || {
        taurus_core::testing::ScriptedTurn::tool_call(
            "f",
            "finish",
            serde_json::json!({ "disposition": "done", "summary": "Rewrote a.txt." }),
        )
    };
    // However the two children's requests interleave, between them they take
    // two writes and two finishes before the parent asks again.
    let provider = taurus_core::testing::FakeProvider::new(vec![
        taurus_core::testing::ScriptedTurn::tool_calls(vec![spawn("a"), spawn("b")]),
        write(),
        write(),
        finish(),
        finish(),
        taurus_core::testing::ScriptedTurn::text("Both are kept for you to apply."),
    ]);
    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "rewrite a.txt twice",
                unattended: None,
            },
        )
        .await;

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let collect = tokio::spawn(async move {
        let (mut queued, mut reports) = (0, Vec::new());
        while let Some(event) = rx.recv().await {
            match event {
                taurus_core::UiEvent::DelegateActivity {
                    step: taurus_tools::DelegateStep::Queued { .. },
                    ..
                } => queued += 1,
                taurus_core::UiEvent::DelegateReport { report, .. } => reports.push(report),
                _ => {}
            }
        }
        (queued, reports)
    });
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("rewrite a.txt twice"),
            tx,
        )
        .await
        .expect("the turn should finish");
    let (queued, reports) = collect.await.unwrap();

    assert_eq!(queued, 0, "both ran at once");
    assert_eq!(reports.len(), 2, "{reports:#?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.txt")).unwrap(),
        "old\n"
    );
    let kept: Vec<_> = reports.iter().filter_map(|r| r.kept.clone()).collect();
    assert!(!kept.is_empty(), "{reports:#?}");
    for kept in &kept {
        assert_eq!(kept.files, ["a.txt"]);
        let shown = git(&[
            "show",
            &format!("refs/taurus/delegates/{}/result:a.txt", kept.run),
        ]);
        assert_eq!(shown, "new");
    }
    // Nothing left on disk but the commits, and no branch was made.
    assert_eq!(git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(git(&["branch", "--list"]), "* main");
    assert_eq!(git(&["status", "--short"]), "");

    // Both are waiting where somebody can see them.
    let waiting: Vec<String> = host.delegate_runs().into_iter().map(|r| r.run).collect();
    for kept in &kept {
        assert!(waiting.contains(&kept.run), "{waiting:?}");
    }
    // Applied from its card: the first takes, a second identical one finds
    // the workspace already has it.
    let plan = host
        .apply_delegate("conversation1", &kept[0].run, false)
        .await
        .unwrap();
    assert!(plan.applied, "{plan:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.txt")).unwrap(),
        "new\n"
    );
    if let Some(second) = kept.get(1) {
        let plan = host
            .apply_delegate("conversation1", &second.run, false)
            .await
            .unwrap();
        assert_eq!(plan.files[0].action, taurus_tools::ApplyAction::Same);
    }
    // And it's one change in the undo history.
    let turns = host
        .checkpoints_for(&workspace)
        .turns("conversation1")
        .unwrap();
    assert!(
        turns
            .iter()
            .any(|t| t.prompt.starts_with("Applied what coder kept") && t.files == ["a.txt"]),
        "{turns:#?}"
    );
    assert!(
        host.delegate_runs().is_empty(),
        "{:?}",
        host.delegate_runs()
    );
}

#[test]
fn an_agent_borrowed_from_another_harness_keeps_its_tools() {
    let available: Vec<String> = ["read_file", "glob", "grep", "list_dir", "run_command"]
        .map(String::from)
        .to_vec();
    let wanted = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    // Claude Code's spelling.
    assert_eq!(
        in_taurus_names(&wanted(&["Read", "Glob", "Grep"]), &available),
        ["read_file", "glob", "grep"]
    );
    // Copilot's `view` is two tools here; Taurus names pass as they are; a
    // name nobody knows stays, to be reported as missing.
    assert_eq!(
        in_taurus_names(&wanted(&["view", "grep", "Task"]), &available),
        ["read_file", "list_dir", "grep", "Task"]
    );
}

#[tokio::test]
async fn a_planning_turn_is_offered_nothing_that_changes_anything() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload().await;

    host.set_planning("s1", true, None).await;
    let planning = turn_tools(&host).await;
    for gone in [
        "write_file",
        "edit_file",
        "run_command",
        "stop_command",
        crate::notebook::WRITE_NOTE_TOOL,
        taurus_core::APPLY_TOOL,
    ] {
        assert!(!planning.iter().any(|t| t == gone), "{gone}: {planning:?}");
    }
    for kept in ["read_file", "grep", "update_plan", taurus_core::SPAWN_TOOL] {
        assert!(planning.iter().any(|t| t == kept), "{kept}: {planning:?}");
    }

    // Approving is the next turn getting them back.
    host.set_planning("s1", false, None).await;
    assert!(turn_tools(&host).await.iter().any(|t| t == "write_file"));
}

#[tokio::test]
async fn planning_is_one_conversations_business() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.set_planning("another", true, None).await;
    assert!(turn_tools(&host).await.iter().any(|t| t == "write_file"));
}

#[tokio::test]
async fn a_planning_turn_cannot_delegate_to_an_agent_that_writes() {
    // The spawn tool says it only reads, because each child's calls are gated
    // on their own. True, and no help here: a coder would write. So while
    // planning it is offered only the agents that read.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.set_planning("conversation1", true, None).await;

    let provider = taurus_core::testing::FakeProvider::new(vec![
        taurus_core::testing::ScriptedTurn::tool_call(
            "call1",
            taurus_core::SPAWN_TOOL,
            serde_json::json!({
                "agent_type": "coder",
                "prompt": "Split the parser module into two files."
            }),
        ),
        taurus_core::testing::ScriptedTurn::text("I'll plan it instead."),
    ]);
    let agent = host
        .build_agent(
            provider,
            "fake",
            CancellationToken::new(),
            TurnRef {
                session_id: "conversation1",
                prompt: "split the parser",
                unattended: None,
            },
        )
        .await;

    let spawn = agent.registry().get(taurus_core::SPAWN_TOOL).unwrap();
    assert_eq!(
        spawn.input_schema()["properties"]["agent_type"]["enum"],
        serde_json::json!(["explorer"])
    );

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut session = taurus_core::Session::new("fake");
    session.id = "conversation1".into();
    agent
        .run_turn(
            &mut session,
            taurus_provider::Message::user("split the parser"),
            tx,
        )
        .await
        .expect("the turn should finish");
    drain.await.unwrap();

    let refusal = session
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            taurus_provider::ContentBlock::ToolResult {
                is_error: true,
                content,
                ..
            } => Some(format!("{content:?}")),
            _ => None,
        })
        .expect("the delegation is refused");
    assert!(refusal.contains("no sub-agent type 'coder'"), "{refusal}");
    assert!(crate::sessions::list_subagents("conversation1").is_empty());
}

#[tokio::test]
async fn starting_to_plan_drops_the_plan_from_before() {
    let step = |text: &str| taurus_tools::view::Step {
        text: text.into(),
        state: Default::default(),
        active_form: None,
        check: None,
    };
    // An unfinished plan carries into the next message, and planning would
    // otherwise find it there: the model not asked for a plan, and the old
    // steps offered for approval as though they answered the new request.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let board = host.plan_board("s1").await;
    board.set(vec![step("Rename the widget")]);

    host.set_planning("s1", true, None).await;
    assert!(host.plan_steps("s1").await.is_empty());

    // Only on starting: a plan written while planning survives the
    // conversation being told again that it's planning.
    host.plan_board("s1")
        .await
        .set(vec![step("Read the widget")]);
    host.set_planning("s1", true, None).await;
    assert_eq!(host.plan_steps("s1").await.len(), 1);
}

#[tokio::test]
async fn a_conversation_reopened_while_planning_is_still_planning() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    let mut session = taurus_core::Session::new("fake");
    session.push(taurus_provider::Message::user("split the parser"));
    let mut log = crate::sessions::SessionLog::create(&session, &workspace, None);
    log.record(&session);
    host.set_planning(&session.id, true, Some(&mut log)).await;
    // The plan the planning turn wrote, which reopening mustn't drop the
    // way starting to plan does.
    let plan = serde_json::json!({ "steps": [{ "text": "Read the parser" }] });
    session.push(taurus_provider::Message::new(
        taurus_provider::Role::Assistant,
        vec![taurus_provider::ContentBlock::tool_use(
            "call1",
            taurus_tools::builtin::plan::UPDATE_PLAN_TOOL,
            plan,
        )],
    ));
    session.push(taurus_provider::Message::new(
        taurus_provider::Role::User,
        vec![taurus_provider::ContentBlock::tool_result("call1", "ok")],
    ));
    log.record(&session);

    // A restart: a host that has never heard of the conversation, under the
    // same home so it finds the transcript.
    let restarted = || {
        Host::new(
            workspace.clone(),
            Arc::new(DenyingPrompts),
            Arc::new(taurus_tools::Unattended),
            Arc::new(NoProposals),
            Arc::new(NoProposals),
        )
    };
    let reopened = restarted();
    reopened
        .reopen(&crate::sessions::load(&session.id).unwrap())
        .await;
    assert!(reopened.is_planning(&session.id).await);
    assert_eq!(reopened.plan_steps(&session.id).await.len(), 1);

    // Approved, and reopened again.
    host.set_planning(&session.id, false, Some(&mut log)).await;
    let again = restarted();
    again
        .reopen(&crate::sessions::load(&session.id).unwrap())
        .await;
    assert!(!again.is_planning(&session.id).await);
}

#[tokio::test]
async fn a_transcription_service_saves_as_yours() {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let (host, _home) = host(&workspace);
    host.reload_local().await;
    let mut dictation = host.settings().await.dictation;
    assert_eq!(dictation.engine, crate::config::DictationEngine::Local);
    dictation.engine = crate::config::DictationEngine::OpenAi;
    dictation.openai.base_url = "http://localhost:8000/v1".into();
    host.set_dictation(dictation.clone()).await.unwrap();
    assert_eq!(host.settings().await.dictation, dictation);
}
