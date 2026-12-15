//! On-disk configuration and the paths it lives at.
//!
//! Everything sits under `~/.taurus` on all three platforms rather than each
//! OS's idiomatic app-data directory. Users edit these files by hand and share
//! skill directories between machines, so one predictable path beats three
//! correct ones.
//!
//! Every config file exists in two scopes: the global `~/.taurus` and the
//! workspace's own `.taurus`. The workspace layer is read second and wins, the
//! same precedence skills already use — a project skill shadows a user skill of
//! the same name, and a project provider entry shadows a user one. Layering is
//! per-key rather than per-file, so a workspace overriding one provider's
//! `base_url` does not have to restate the rest of the list.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use taurus_agents::{AgentSource, AgentTier};
use taurus_skills::{SkillOrigin, SkillSource, SkillTier};
use ts_rs::TS;

pub const HOME_DIR_NAME: &str = ".taurus";
pub const WORKSPACE_DIR_NAME: &str = ".taurus";

/// The cross-client convention for shared skills, from the Agent Skills
/// specification. Anything installed here is visible to every client that
/// follows it, Taurus included.
pub const AGENTS_DIR_NAME: &str = ".agents";

/// Read for compatibility rather than convention: a large number of skills are
/// already installed here, and copying them into `.taurus` to use them would
/// leave the user maintaining two of everything.
pub const CLAUDE_DIR_NAME: &str = ".claude";

/// Where GitHub Copilot keeps a person's own customizations.
pub const COPILOT_DIR_NAME: &str = ".copilot";

/// Where GitHub Copilot keeps a repository's, which is not a dotdir of its own
/// but the folder the repository already has for everything GitHub reads.
pub const GITHUB_DIR_NAME: &str = ".github";

/// Overrides the config location. Set by tests so they cannot write to the
/// real `~/.taurus`, and usable to run an isolated instance.
pub const HOME_ENV: &str = "TAURUS_HOME";

/// Which of the two layers a value is read from or written to.
///
/// Re-exported from `taurus-tools`, which needs the same distinction for
/// persisted permission decisions. One enum and one TypeScript type: config
/// layering and permission layering are the same two places, and a second
/// identical type would only invite them to drift.
///
/// Ordering matters here: [`Scope::Workspace`] is applied after
/// [`Scope::Global`] and wins on conflict.
pub use taurus_tools::Scope;

/// `~/.taurus`, or whatever `TAURUS_HOME` points at.
///
/// The override exists because settings are written as a side effect of normal
/// operation — picking a workspace persists it — so any test touching that path
/// would otherwise reach into the user's live configuration.
pub fn home_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    directories::BaseDirs::new()
        .map(|d| d.home_dir().join(HOME_DIR_NAME))
        .unwrap_or_else(|| PathBuf::from(HOME_DIR_NAME))
}

pub fn workspace_dir(workspace: &Path) -> PathBuf {
    workspace.join(WORKSPACE_DIR_NAME)
}

/// The directory a scope's files live in.
///
/// Returns `None` for [`Scope::Workspace`] with no workspace, which is the
/// state the app is in before one has been chosen.
pub fn scope_dir(scope: Scope, workspace: Option<&Path>) -> Option<PathBuf> {
    match scope {
        Scope::Global => Some(home_dir()),
        Scope::Workspace => workspace.map(workspace_dir),
    }
}

/// Both config directories in precedence order, lowest first.
///
/// Trust-gated, like every other read here: an untrusted workspace yields the
/// global directory alone. See [`crate::trust`].
pub fn config_dirs(workspace: Option<&Path>) -> Vec<PathBuf> {
    all_config_dirs(crate::trust::for_reading(workspace))
}

/// The same, without the gate. For [`crate::trust::pending`], which has to
/// describe what trusting a workspace *would* read.
pub(crate) fn all_config_dirs(workspace: Option<&Path>) -> Vec<PathBuf> {
    [Scope::Global, Scope::Workspace]
        .into_iter()
        .filter_map(|scope| scope_dir(scope, workspace))
        .collect()
}

/// Every directory a sub-agent can be defined in, lowest precedence first.
///
/// Claude's and Copilot's as well as Taurus's own, because all three keep the
/// same thing there: frontmatter naming the agent and a markdown body that is
/// its system prompt.
///
/// The skill list's shape, and for the same reasons — read the locations other
/// clients already write to, so an agent written for one of them works here
/// without being moved, and read Taurus's own last so a name you wrote wins
/// over a borrowed one you did not.
///
/// Copilot's are marked borrowed: Taurus reads them and never writes back. See
/// [`taurus_agents::AgentDefinition::borrowed`].
pub fn agent_sources(workspace: Option<&Path>) -> Vec<AgentSource> {
    all_agent_sources(crate::trust::for_reading(workspace))
}

/// The same, without the trust gate. See [`all_config_dirs`].
pub(crate) fn all_agent_sources(workspace: Option<&Path>) -> Vec<AgentSource> {
    let borrowed = |tier, dir| AgentSource {
        tier,
        dir,
        borrowed: true,
        plugin: None,
    };
    let mut sources = vec![
        borrowed(
            AgentTier::User,
            home_root().join(CLAUDE_DIR_NAME).join("agents"),
        ),
        borrowed(
            AgentTier::User,
            home_root().join(COPILOT_DIR_NAME).join("agents"),
        ),
        AgentSource {
            tier: AgentTier::User,
            dir: user_agents_dir(),
            borrowed: false,
            plugin: None,
        },
    ];
    if let Some(workspace) = workspace {
        sources.push(borrowed(
            AgentTier::Project,
            workspace.join(CLAUDE_DIR_NAME).join("agents"),
        ));
        sources.push(borrowed(
            AgentTier::Project,
            // `.github/agents`, matching where Copilot reads a repository's —
            // the same tier split `skill_sources` has for the same origin.
            workspace.join(GITHUB_DIR_NAME).join("agents"),
        ));
        sources.push(AgentSource {
            tier: AgentTier::Project,
            dir: workspace_agents_dir(workspace),
            borrowed: false,
            plugin: None,
        });
    }
    // Plugins last. Their agents are named `plugin:agent`, so where they sit
    // in the order shadows nothing; borrowed, because their files are the
    // plugin's. See `crate::plugins`.
    for plugin in crate::plugins::active(workspace) {
        for dir in plugin.agent_dirs() {
            sources.push(AgentSource {
                tier: tier_of(plugin.scope()),
                dir: dir.clone(),
                borrowed: true,
                plugin: Some(plugin.name().to_string()),
            });
        }
    }
    sources
}

/// The agent tier a plugin's scope puts it in.
fn tier_of(scope: Scope) -> AgentTier {
    match scope {
        Scope::Global => AgentTier::User,
        Scope::Workspace => AgentTier::Project,
    }
}

pub fn user_skills_dir() -> PathBuf {
    home_dir().join("skills")
}

pub fn workspace_skills_dir(workspace: &Path) -> PathBuf {
    workspace_dir(workspace).join("skills")
}

/// The directory the shared skill conventions hang off.
///
/// Normally the user's home, so the conventions sit beside `~/.taurus` where
/// every other client writes them. Under `TAURUS_HOME` they move *inside* the
/// override instead of beside it: an override means "this instance keeps all
/// its config here", and reaching for a sibling of the override directory would
/// scan somewhere the user never pointed at — for the tests, which set that
/// variable specifically so they cannot touch real state, a shared system temp
/// directory.
pub(crate) fn home_root() -> PathBuf {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    directories::BaseDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Every directory a skill can come from, lowest precedence first.
///
/// Two axes decide the order. Tier: a project skill shadows a user one, which
/// is the convention every client shares and the one users already expect.
/// Origin within a tier: the shared locations are read first and `.taurus`
/// last, so a skill written for Taurus wins over a borrowed one of the same
/// name — you can override a skill you did not write without editing it.
///
/// Reading the shared locations is what lets a skill installed by another
/// client work here untouched. It also means a skill in a repository arrives
/// from a directory Taurus does not own — and a skill can carry a script, so
/// the project tier of this list is behind [`crate::trust`].
pub fn skill_sources(workspace: Option<&Path>) -> Vec<SkillSource> {
    all_skill_sources(crate::trust::for_reading(workspace))
}

/// The same, without the trust gate. See [`all_config_dirs`].
pub(crate) fn all_skill_sources(workspace: Option<&Path>) -> Vec<SkillSource> {
    let home = home_root();
    let mut sources = Vec::new();

    let mut push = |tier, origin, dir: PathBuf| {
        sources.push(SkillSource {
            tier,
            origin,
            dir,
            plugin: None,
        })
    };

    push(
        SkillTier::User,
        SkillOrigin::Agents,
        home.join(AGENTS_DIR_NAME).join("skills"),
    );
    push(
        SkillTier::User,
        SkillOrigin::Claude,
        home.join(CLAUDE_DIR_NAME).join("skills"),
    );
    push(
        SkillTier::User,
        SkillOrigin::Copilot,
        home.join(COPILOT_DIR_NAME).join("skills"),
    );
    push(SkillTier::User, SkillOrigin::Taurus, user_skills_dir());

    if let Some(workspace) = workspace {
        push(
            SkillTier::Project,
            SkillOrigin::Agents,
            workspace.join(AGENTS_DIR_NAME).join("skills"),
        );
        push(
            SkillTier::Project,
            SkillOrigin::Claude,
            workspace.join(CLAUDE_DIR_NAME).join("skills"),
        );
        // `.github/skills`, not `.copilot/skills`: a repository's Copilot
        // customizations live in the folder GitHub already reads, and a person's
        // live in a dotdir. The one origin whose two tiers do not share a name.
        push(
            SkillTier::Project,
            SkillOrigin::Copilot,
            workspace.join(GITHUB_DIR_NAME).join("skills"),
        );
        push(
            SkillTier::Project,
            SkillOrigin::Taurus,
            workspace_skills_dir(workspace),
        );
    }

    // Plugins last, named `plugin:skill`, so they shadow nothing of yours. See
    // `crate::plugins`.
    for plugin in crate::plugins::active(workspace) {
        let tier = match plugin.scope() {
            Scope::Global => SkillTier::User,
            Scope::Workspace => SkillTier::Project,
        };
        // Commands before skills, so a skill keeps a name it shares with a
        // command, as it does in Claude Code: a later source shadows an
        // earlier one.
        for dir in plugin.command_dirs() {
            sources.push(SkillSource {
                tier,
                origin: SkillOrigin::PluginCommand,
                dir: dir.clone(),
                plugin: Some(plugin.name().to_string()),
            });
        }
        for dir in plugin.skill_dirs() {
            sources.push(SkillSource {
                tier,
                origin: SkillOrigin::Plugin,
                dir: dir.clone(),
                plugin: Some(plugin.name().to_string()),
            });
        }
    }

    sources
}

pub fn user_agents_dir() -> PathBuf {
    home_dir().join("agents")
}

pub fn workspace_agents_dir(workspace: &Path) -> PathBuf {
    workspace_dir(workspace).join("agents")
}

pub fn providers_file(scope: Scope, workspace: Option<&Path>) -> Option<PathBuf> {
    scope_dir(scope, workspace).map(|d| d.join("providers.json"))
}

pub fn settings_file(scope: Scope, workspace: Option<&Path>) -> Option<PathBuf> {
    scope_dir(scope, workspace).map(|d| d.join("settings.json"))
}

pub fn search_file(scope: Scope, workspace: Option<&Path>) -> Option<PathBuf> {
    scope_dir(scope, workspace).map(|d| taurus_web::config::config_file(&d))
}

/// Where a hook came from, or which layer's say on it is in effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum HookLayer {
    /// A plugin's, which only a `hooks.json` can switch off.
    Plugin {
        name: String,
    },
    Global,
    Workspace,
}

/// One hook as Settings › Hooks lists it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HookView {
    pub hook: taurus_hooks::HookSummary,
    pub defined_in: HookLayer,
    /// Whose on/off is in effect: where switching it back on has to happen.
    pub decided_by: HookLayer,
    pub enabled: bool,
}

/// Every hook the layers define, on or off, lowest layer first in the same
/// order [`load_hooks`] reads them. A file that can't be used has nothing here to
/// switch: the hooks that refuse in its place aren't listed, and [`load_hooks`]
/// reports it.
pub fn hook_listing(workspace: Option<&Path>) -> Vec<HookView> {
    let readable = crate::trust::for_reading(workspace);
    let mut layers: Vec<(HookLayer, taurus_hooks::HookConfig)> =
        crate::plugins::installed(readable)
            .iter()
            .filter(|plugin| plugin.runs_hooks())
            .map(|plugin| {
                (
                    HookLayer::Plugin {
                        name: plugin.name().to_string(),
                    },
                    plugin.hooks().clone(),
                )
            })
            .collect();
    for (scope, label) in [
        (Scope::Global, HookLayer::Global),
        (Scope::Workspace, HookLayer::Workspace),
    ] {
        if scope == Scope::Workspace && readable.is_none() {
            continue;
        }
        if let Some(Ok(layer)) = scope_dir(scope, readable).map(|dir| taurus_hooks::load(&dir)) {
            layers.push((label, layer));
        }
    }
    taurus_hooks::layered(layers)
        .into_iter()
        .filter(|listed| !listed.hook.is_refusal())
        .map(|listed| HookView {
            hook: taurus_hooks::summarize(&listed.name, &listed.hook),
            defined_in: listed.defined_in,
            decided_by: listed.decided_by,
            enabled: listed.enabled,
        })
        .collect()
}

/// Switches a hook on or off in one layer's `hooks.json`.
///
/// A hook defined in that layer gets its own `disabled` flag; one from a layer
/// below gets a `{"disabled": true}` toggle, which is what the file format
/// gives a layer for switching off what it didn't write. Switching on removes
/// the toggle, and if a layer below still has it off — a plugin that ships it
/// off, or the global file under a project — this layer says on outright.
///
/// Edited as JSON rather than through [`taurus_hooks::HookConfig`], which
/// drops entries that don't parse: saving a switch must not delete the broken
/// hook beside it that somebody is halfway through fixing.
pub fn set_hook(
    workspace: Option<&Path>,
    name: &str,
    scope: Scope,
    enabled: bool,
) -> Result<(), String> {
    let readable = crate::trust::for_reading(workspace);
    if scope == Scope::Workspace && readable.is_none() {
        return Err(
            "this project isn't trusted, so its hooks.json isn't read. Trust it \
                    first, or switch the hook off everywhere."
                .into(),
        );
    }
    let listed = hook_listing(workspace);
    let Some(hook) = listed.iter().find(|h| h.hook.name == name) else {
        return Err(format!("no hook named \"{name}\" is configured here"));
    };
    let here = match scope {
        Scope::Global => HookLayer::Global,
        Scope::Workspace => HookLayer::Workspace,
    };
    let defined_here = hook.defined_in == here;

    edit_hooks_file(scope, readable, |hooks| {
        if defined_here {
            let Some(entry) = hooks.get_mut(name).and_then(|e| e.as_object_mut()) else {
                return Err(format!("\"{name}\" isn't an entry this file can switch"));
            };
            if enabled {
                entry.remove("disabled");
            } else {
                entry.insert("disabled".into(), true.into());
            }
        } else if enabled {
            hooks.remove(name);
        } else {
            hooks.insert(name.into(), serde_json::json!({ "disabled": true }));
        }
        Ok(())
    })?;

    let still_off = || {
        hook_listing(workspace)
            .iter()
            .any(|h| h.hook.name == name && !h.enabled)
    };
    if enabled && !defined_here && still_off() {
        edit_hooks_file(scope, readable, |hooks| {
            hooks.insert(name.into(), serde_json::json!({ "disabled": false }));
            Ok(())
        })?;
    }
    Ok(())
}

/// Read-modify-writes one layer's `hooks.json` as JSON, creating it if need be.
///
/// Refuses a file that exists and won't parse, for the reason
/// [`edit_settings`] does.
fn edit_hooks_file(
    scope: Scope,
    workspace: Option<&Path>,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>,
) -> Result<(), String> {
    let dir = scope_dir(scope, workspace).ok_or("there's no project open")?;
    let path = taurus_hooks::config_file(&dir);
    let mut doc: serde_json::Value = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            format!(
                "{} doesn't parse ({e}). Fix it first; nothing was written.",
                path.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    let not_object = || format!("{} has no `hooks` object to switch in", path.display());
    let hooks = doc
        .as_object_mut()
        .ok_or_else(not_object)?
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(not_object)?;
    edit(hooks)?;
    let json = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(&dir);
    replace_file(&path, &format!("{json}\n"))
        .map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

/// Both layers of `hooks.json`, merged, with anything unusable reported.
///
/// Trust-gated through [`config_dirs`], so a cloned repository's hooks do not
/// run until its config is being read at all. That gate is what makes honoring
/// a project's hook file reasonable in the first place — and the direction of
/// what a hook can do is the other half: it refuses calls, it never permits
/// them. See [`taurus_hooks`].
pub fn load_hooks(workspace: Option<&Path>) -> (taurus_hooks::HookRunner, Vec<String>) {
    let mut problems = Vec::new();
    // Plugins' hooks first, the lowest layer, so your own hooks.json can
    // switch one off by its `plugin:hook` name.
    //
    // Including one that refuses over a broken hooks file, which isn't active
    // and still has a say. Reported here too, so it reaches the Hooks tab and
    // `taurus hooks check` as well as the plugin's own row.
    let plugins = crate::plugins::installed(crate::trust::for_reading(workspace));
    problems.extend(
        plugins
            .iter()
            .filter(|plugin| plugin.refuses())
            .filter_map(|plugin| plugin.hook_refusal().map(str::to_string)),
    );
    let mut layers: Vec<taurus_hooks::HookConfig> = plugins
        .iter()
        .filter(|plugin| plugin.runs_hooks())
        .map(|plugin| plugin.hooks().clone())
        .collect();
    for dir in config_dirs(workspace) {
        match taurus_hooks::load(&dir) {
            // A file that can't be used comes back as a layer that refuses,
            // with the reason as a problem. Unlike every other layered file,
            // it isn't skipped: dropping it would turn off the guards in it.
            Ok(layer) => layers.push(layer),
            Err(e) => problems.push(e),
        }
    }
    let (hooks, merge_problems) = taurus_hooks::merge(layers);
    problems.extend(merge_problems);
    (taurus_hooks::HookRunner::new(hooks), problems)
}

pub fn mcp_file(scope: Scope, workspace: Option<&Path>) -> Option<PathBuf> {
    scope_dir(scope, workspace).map(|d| taurus_mcp::config::config_file(&d))
}

/// Ensures a layer's `mcp.json` exists, and returns it.
///
/// There is no UI for adding servers — the format is the one Claude Desktop
/// uses and people paste it between the two — so the app's job is to put the
/// file in front of them rather than to reimplement it as a form. Creating it
/// empty first is what makes that a working route on a machine that has never
/// had one, instead of an editor opening on nothing.
pub fn ensure_mcp_file(scope: Scope, workspace: Option<&Path>) -> Result<PathBuf, String> {
    let path = mcp_file(scope, workspace)
        .ok_or_else(|| "no workspace is open, so it has no config directory".to_string())?;
    if !path.exists() {
        write_config(&path, "{\n  \"mcpServers\": {}\n}\n");
    }
    // `write_config` swallows its failure by design, so the check is here: an
    // editor opening on a file that was never created is a worse outcome than
    // being told why.
    if !path.exists() {
        return Err(format!("could not create {}", path.display()));
    }
    Ok(path)
}

/// The global `search.json` alone, which is what an editor must edit.
///
/// The same rule `global_providers` follows: hand the editor the *merged* view
/// and saving it writes this workspace's overrides into every other workspace.
pub fn load_global_search() -> taurus_web::SearchFile {
    taurus_web::load(&home_dir()).unwrap_or_default()
}

/// The same, for a save built on top of it. A file that can't be read or parsed
/// is refused rather than read as empty, which would save over a hand edit.
pub fn global_search_to_edit() -> Result<taurus_web::SearchFile, String> {
    taurus_web::load(&home_dir()).map_err(|e| format!("{e}. Fix it first; nothing was written."))
}

/// Someone pressing Save, so a failure is reported. See [`write_mcp_text`].
pub fn save_search(file: &taurus_web::SearchFile) -> Result<(), String> {
    let path = search_file(Scope::Global, None).ok_or("there's no home folder to save it in")?;
    let json = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    write_mcp_text(&path, &json)
}

/// Reads both layers of `search.json` and resolves the selected backend.
///
/// Returns `None` when web search is off, which is the default and not a
/// problem — see [`taurus_web::merge`] for the distinction between "not turned
/// on" and "turned on but unusable".
///
/// Writes a starter global file when none exists, the same courtesy
/// `providers.json` gets: every backend spelled out, none of them selected, so
/// enabling search is a one-word edit rather than a trip to the documentation.
pub fn load_search(workspace: Option<&Path>) -> (Option<taurus_web::Backend>, Vec<String>) {
    let mut problems = Vec::new();
    let mut layers = Vec::new();

    let global_dir = home_dir();
    if !taurus_web::config::config_file(&global_dir).exists() {
        if let Ok(json) = serde_json::to_string_pretty(&taurus_web::starter_file()) {
            write_config(&taurus_web::config::config_file(&global_dir), &json);
        }
    }

    for dir in config_dirs(workspace) {
        match taurus_web::load(&dir) {
            Ok(layer) => layers.push(layer),
            // One unparseable layer must not cost the other, the same rule
            // every other layered file follows.
            Err(e) => problems.push(e),
        }
    }

    let (backend, merge_problems) = taurus_web::merge_with(layers, std::sync::Arc::new(SearchKeys));
    problems.extend(merge_problems);
    (backend, problems)
}

/// Search backend keys, from the environment and then the credential store.
///
/// The same precedence rule model providers follow, which is why both go
/// through [`crate::secrets`] rather than each reading the keychain its own
/// way.
struct SearchKeys;

impl taurus_web::KeySource for SearchKeys {
    fn present(&self, id: &str, variable: Option<&str>) -> bool {
        crate::secrets::present(&search_key_id(id), variable)
    }

    fn read(&self, id: &str, variable: Option<&str>) -> Option<String> {
        crate::secrets::resolve(&search_key_id(id), variable)
    }
}

/// Credential-store id for a search backend's key.
///
/// Namespaced, because backend ids and provider ids are user-chosen and land in
/// the same store: without this, a search backend called `brave` and a provider
/// called `brave` would be one entry, and saving either would overwrite the
/// other's key.
pub fn search_key_id(backend_id: &str) -> String {
    format!("search:{backend_id}")
}

/// Where a search backend's key is coming from, for the settings screen.
pub fn search_key_status(backend_id: &str, api_key_env: Option<&str>) -> crate::secrets::KeyStatus {
    crate::secrets::status(&search_key_id(backend_id), api_key_env)
}

/// Credential-store id for a speech engine's key. Namespaced for the same
/// reason [`search_key_id`] is.
pub fn speech_key_id(engine: SpeechEngine) -> String {
    format!("speech:{}", engine.id())
}

/// Credential-store id for the transcription service's key.
///
/// Not [`speech_key_id`]'s, even when both point at OpenAI. A key is only ever
/// sent to the address it was stored beside, and the two addresses are set
/// separately: reading aloud through a local Kokoro server while dictating to
/// OpenAI, or the other way round, would otherwise send one service's key to
/// the other.
pub fn dictation_key_id(engine: DictationEngine) -> String {
    format!("dictation:{}", engine.id())
}

/// How to reach one model backend.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub struct ProviderConfig {
    /// Stable id used in the UI and in session records.
    pub id: String,
    pub kind: ProviderKind,
    pub base_url: String,
    /// The models this backend serves, when it will not say so itself.
    ///
    /// Empty means ask the backend — right for Ollama and for anything that
    /// answers `/v1/models` usefully. A non-empty list *is* the menu: the
    /// listing endpoint is not called at all, so a gateway that advertises
    /// four hundred models nobody has quota for can be cut down to the three
    /// that work.
    #[serde(default)]
    pub models: Vec<ModelEntry>,
    /// Which of them to select first. Not a substitute for `models` — a
    /// provider can name a default without listing anything, and did so
    /// before `models` existed.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Name of the environment variable holding the API key.
    ///
    /// The key itself is never written here: a config file full of secrets is
    /// the thing users accidentally commit. Optional now that keys can live in
    /// the OS credential store — a provider with no variable named reads from
    /// there, and one that names a variable prefers it. See [`crate::secrets`].
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Header the key is sent in, for gateways that do not use bearer auth.
    ///
    /// Unset means `Authorization: Bearer <key>`, which is what OpenAI and
    /// everything imitating it expects. A name here sends the key raw in that
    /// header instead, with no scheme prefix — `api-key` for Azure OpenAI,
    /// `Ocp-Apim-Subscription-Key` for an Azure APIM gateway.
    #[serde(default)]
    pub api_key_header: Option<String>,
    /// Overrides for backends that cannot be probed. Ignored for Ollama, which
    /// reports its own capabilities per model.
    #[serde(default)]
    pub native_tools: Option<bool>,
    /// The context window, in tokens.
    ///
    /// For a backend that cannot be asked, this *is* the window. For Ollama it
    /// is a ceiling on one that can: a local model reports the window it was
    /// trained for, which is regularly larger than the machine running it can
    /// serve at any usable speed, and unset means
    /// [`taurus_provider_ollama::DEFAULT_CONTEXT_LIMIT`] rather than unbounded.
    /// A model trained for less keeps its own smaller number either way.
    #[serde(default)]
    pub context_length: Option<u32>,
    /// Whether the models here read images. Unset means the provider's own
    /// default, which for an OpenAI-compatible endpoint is yes — set it false
    /// for a self-hosted server fronting text-only weights, so a screenshot is
    /// refused here with an explanation rather than a round trip away with a
    /// wire error. Ignored by every other kind: Ollama probes, and Anthropic
    /// and Gemini take images on every model they serve.
    #[serde(default)]
    pub vision: Option<bool>,
    /// Path prefix the OpenAI-compatible routes live under. Defaults to `/v1`,
    /// which is right for OpenAI, vLLM, LM Studio, llama.cpp, and OpenVINO
    /// Model Server from 2026.3 on; earlier OVMS builds need `/v3`.
    #[serde(default)]
    pub api_prefix: Option<String>,
    /// How an Anthropic provider asks the model to reason: `adaptive`,
    /// `disabled`, or unset for the model's own default.
    ///
    /// Unset is not a missing setting but the only one valid on every model
    /// that API has served — newer ones reason by default, older ones do not,
    /// and neither rejects a request that says nothing. Naming a mode is an
    /// override, and the wrong one is a 400 rather than a preference. Ignored
    /// by every other kind.
    #[serde(default)]
    pub thinking: Option<String>,
    /// Which OpenAI route chat goes to: `chat_completions`, the default and
    /// the one every compatible server answers, or `responses`. OpenAI's
    /// reasoning models need `responses` to call tools while they reason.
    /// Ignored by every other kind.
    #[serde(default)]
    pub wire_api: Option<WireApi>,
    /// How hard an OpenAI-compatible model reasons: `none`, `minimal`, `low`,
    /// `medium`, `high`, or `xhigh`, as the model allows. Unset leaves it to
    /// the model. On `chat_completions`, `none` is how a reasoning model gets
    /// tools at all. Ignored by every other kind.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Whether an OpenAI-compatible provider sends each conversation's id as
    /// `prompt_cache_key`, which keeps one conversation on one cache.
    ///
    /// Unset means yes for OpenAI's own API and Azure OpenAI's hosts, which
    /// document the field, and no for anything else, which may refuse a field
    /// it doesn't know. Set it for a gateway in front of either. Ignored by
    /// every other kind.
    #[serde(default)]
    pub prompt_cache_key: Option<bool>,
    /// How long an Anthropic provider's prompt cache keeps what a request
    /// writes: `5m`, the API's default, or `1h`.
    ///
    /// An hour costs twice a fresh read to write, against 1.25 times, and
    /// survives the pause between turns that five minutes doesn't. Ignored by
    /// every other kind.
    #[serde(default)]
    pub cache_ttl: Option<PromptCacheTtl>,
}

/// How long a prompt cache entry lives. See [`ProviderConfig::cache_ttl`].
///
/// An enum rather than a string read leniently: a misspelling that quietly
/// meant five minutes would look like a setting that did nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum PromptCacheTtl {
    #[default]
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

/// The two OpenAI chat routes. See [`ProviderConfig::wire_api`].
///
/// An enum rather than a string read leniently, because a misspelled route
/// isn't a preference to fall back from: it would send every request to the
/// route somebody was trying to leave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WireApi {
    #[default]
    ChatCompletions,
    Responses,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProviderKind {
    Ollama,
    /// Anything speaking the OpenAI chat-completions API.
    OpenAiCompatible,
    /// Anthropic's Messages API. Not OpenAI-shaped: the key rides `x-api-key`,
    /// the system prompt is a top-level field, and tool input is an object
    /// rather than a string, so it is a kind of its own rather than a `base_url`
    /// pointed at a different host.
    Anthropic,
    /// Google's Gemini `generateContent` API.
    Gemini,
}

/// One model a provider serves.
///
/// Written either way round in `providers.json`, because most entries have
/// nothing to say beyond their own name:
///
/// ```jsonc
/// "models": [
///   "gpt-4o",
///   { "id": "llama-3.1-8b", "context_length": 8192, "native_tools": false }
/// ]
/// ```
///
/// The overrides exist because an OpenAI-compatible endpoint reports no
/// capabilities at all, and one gateway commonly fronts models that do not
/// share them. Left unset a model inherits the provider's own values, so the
/// shorthand above means exactly what a bare id meant before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct ModelEntry {
    pub id: String,
    /// What the picker shows. Defaults to the id, which is what a raw
    /// `/v1/models` listing gives and what most deployments want.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Overrides the provider's, for a model that does not share it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
}

impl ModelEntry {
    /// The bare-id form, which is what the shorthand and the UI both produce.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            display_name: None,
            context_length: None,
            native_tools: None,
            vision: None,
        }
    }

    /// What to show in a picker.
    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.id)
    }
}

/*
 * Accepts the string shorthand as well as the full object.
 *
 * Serialization deliberately does not mirror it: everything is written back as
 * an object, so the UI has one shape to edit and the file has one shape to
 * read. A hand-written `["gpt-4o"]` keeps working and becomes `[{"id": ...}]`
 * the first time Settings saves that provider.
 */
impl<'de> Deserialize<'de> for ModelEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Id(String),
            Full {
                id: String,
                #[serde(default)]
                display_name: Option<String>,
                #[serde(default)]
                context_length: Option<u32>,
                #[serde(default)]
                native_tools: Option<bool>,
                #[serde(default)]
                vision: Option<bool>,
            },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Id(id) => Self::new(id),
            Wire::Full {
                id,
                display_name,
                context_length,
                native_tools,
                vision,
            } => Self {
                id,
                display_name,
                context_length,
                native_tools,
                vision,
            },
        })
    }
}

impl ProviderConfig {
    /// The key to send, from the environment if a variable names one and the
    /// credential store otherwise.
    pub fn api_key(&self) -> Option<String> {
        crate::secrets::resolve(&self.id, self.api_key_env.as_deref())
    }

    /// Which of the two the key came from, for display.
    pub fn key_status(&self) -> crate::secrets::KeyStatus {
        crate::secrets::status(&self.id, self.api_key_env.as_deref())
    }
}

/// One entry of a `providers.json`, before layers are merged.
///
/// Only `id` is required. Every other field is optional so a workspace can
/// retarget one provider's `base_url` without restating its kind, key, and
/// capability overrides — the common case, and the one where restating invites
/// the two layers to drift.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProviderEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Replaces the inherited list wholesale rather than adding to it — a
    /// workspace that names models is stating which ones it wants, and an
    /// append could not express dropping one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ModelEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_api: Option<WireApi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ttl: Option<PromptCacheTtl>,
}

impl ProviderEntry {
    /// Applies whatever this entry sets on top of an inherited provider.
    fn apply_to(&self, base: &mut ProviderConfig) {
        if let Some(kind) = self.kind {
            base.kind = kind;
        }
        if let Some(url) = &self.base_url {
            base.base_url = url.clone();
        }
        // A set-to-null in the file parses as `None`, which reads as "inherit"
        // rather than "clear". Clearing an inherited value is not expressible,
        // and has not been worth the double-Option it would cost.
        if let Some(models) = &self.models {
            base.models = models.clone();
        }
        if self.default_model.is_some() {
            base.default_model = self.default_model.clone();
        }
        if self.api_key_env.is_some() {
            base.api_key_env = self.api_key_env.clone();
        }
        if self.api_key_header.is_some() {
            base.api_key_header = self.api_key_header.clone();
        }
        if self.native_tools.is_some() {
            base.native_tools = self.native_tools;
        }
        if self.context_length.is_some() {
            base.context_length = self.context_length;
        }
        if self.vision.is_some() {
            base.vision = self.vision;
        }
        if self.api_prefix.is_some() {
            base.api_prefix = self.api_prefix.clone();
        }
        if self.thinking.is_some() {
            base.thinking = self.thinking.clone();
        }
        if self.wire_api.is_some() {
            base.wire_api = self.wire_api;
        }
        if self.reasoning_effort.is_some() {
            base.reasoning_effort = self.reasoning_effort.clone();
        }
        if self.prompt_cache_key.is_some() {
            base.prompt_cache_key = self.prompt_cache_key;
        }
        if self.cache_ttl.is_some() {
            base.cache_ttl = self.cache_ttl;
        }
    }

    /// Turns a standalone entry into a provider, or explains what it is missing.
    fn into_config(self) -> Result<ProviderConfig, String> {
        let kind = self.kind.ok_or_else(|| {
            format!(
                "provider '{}' is new in this layer and needs a `kind`",
                self.id
            )
        })?;
        let base_url = self.base_url.ok_or_else(|| {
            format!(
                "provider '{}' is new in this layer and needs a `base_url`",
                self.id
            )
        })?;
        Ok(ProviderConfig {
            id: self.id,
            kind,
            base_url,
            models: self.models.unwrap_or_default(),
            default_model: self.default_model,
            api_key_env: self.api_key_env,
            api_key_header: self.api_key_header,
            native_tools: self.native_tools,
            context_length: self.context_length,
            vision: self.vision,
            api_prefix: self.api_prefix,
            thinking: self.thinking,
            wire_api: self.wire_api,
            reasoning_effort: self.reasoning_effort,
            prompt_cache_key: self.prompt_cache_key,
            cache_ttl: self.cache_ttl,
        })
    }
}

impl From<&ProviderConfig> for ProviderEntry {
    fn from(config: &ProviderConfig) -> Self {
        Self {
            id: config.id.clone(),
            kind: Some(config.kind),
            base_url: Some(config.base_url.clone()),
            // An empty list is "ask the backend", which is also what omitting
            // the field means — so it is omitted rather than written as `[]`.
            models: Some(config.models.clone()).filter(|m| !m.is_empty()),
            default_model: config.default_model.clone(),
            api_key_env: config.api_key_env.clone(),
            api_key_header: config.api_key_header.clone(),
            native_tools: config.native_tools,
            context_length: config.context_length,
            vision: config.vision,
            api_prefix: config.api_prefix.clone(),
            thinking: config.thinking.clone(),
            wire_api: config.wire_api,
            reasoning_effort: config.reasoning_effort.clone(),
            prompt_cache_key: config.prompt_cache_key,
            cache_ttl: config.cache_ttl,
        }
    }
}

fn default_providers() -> Vec<ProviderConfig> {
    vec![ProviderConfig {
        id: "ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: taurus_provider_ollama::DEFAULT_BASE_URL.into(),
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
    }]
}

/// Reads one layer's `providers.json`, distinguishing absent from unreadable.
fn read_provider_layer(path: &Path) -> Result<Option<Vec<ProviderEntry>>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // Not absent. Read as absent, the global layer would be written over
        // with the defaults.
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    parse_provider_layer(&text)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The shape of one `providers.json` layer. The trust scan reads it through
/// this too.
pub(crate) fn parse_provider_layer(text: &str) -> Result<Vec<ProviderEntry>, serde_json::Error> {
    serde_json::from_str::<Vec<ProviderEntry>>(text)
}

/// Reads both layers and merges them by provider id.
///
/// Writes the default global file if none exists, so a first run leaves
/// something editable behind. Returns any layer that failed to parse as a
/// problem rather than an error: one bad file must not cost the user the other
/// layer, and they need to see *why* in the UI.
pub fn load_providers(workspace: Option<&Path>) -> (Vec<ProviderConfig>, Vec<String>) {
    // Gated first, and for the sharpest reason in this file: a provider entry
    // names the base URL a whole conversation is sent to.
    let workspace = crate::trust::for_reading(workspace);
    let mut problems = Vec::new();

    let global_path =
        providers_file(Scope::Global, workspace).expect("global scope always resolves");
    let mut merged: Vec<ProviderConfig> = match read_provider_layer(&global_path) {
        Ok(Some(entries)) if !entries.is_empty() => {
            let mut configs = Vec::new();
            for entry in entries {
                let id = entry.id.clone();
                match entry.into_config() {
                    Ok(config) => configs.push(config),
                    // The global layer inherits from nothing, so a partial
                    // entry there is simply incomplete.
                    Err(e) => problems.push(format!("{}: {e}", id)),
                }
            }
            if configs.is_empty() {
                default_providers()
            } else {
                configs
            }
        }
        Ok(Some(_)) => default_providers(),
        Ok(None) => {
            let providers = default_providers();
            // Written so there's a file to edit, but the defaults work
            // without it: a read-only home costs the file, not the app.
            if let Err(e) = save_providers(&providers) {
                tracing::warn!(error = %e, "could not write the default providers.json");
            }
            providers
        }
        Err(e) => {
            // Do not overwrite a file the user is mid-edit on; fall back and
            // let them see the parse error.
            tracing::warn!(error = %e, "providers.json is invalid; using defaults");
            problems.push(e);
            default_providers()
        }
    };

    let Some(path) = providers_file(Scope::Workspace, workspace) else {
        return (merged, problems);
    };
    match read_provider_layer(&path) {
        Ok(Some(entries)) => {
            for entry in entries {
                match merged.iter_mut().find(|p| p.id == entry.id) {
                    Some(base) => entry.apply_to(base),
                    None => {
                        let id = entry.id.clone();
                        match entry.into_config() {
                            Ok(config) => merged.push(config),
                            Err(e) => problems.push(format!("{}: {e}", id)),
                        }
                    }
                }
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(error = %e, "workspace providers.json is invalid; ignoring it");
            problems.push(e);
        }
    }

    (merged, problems)
}

/// Writes the provider list to the global layer.
///
/// Edits from the UI always land globally: the workspace layer is a hand-written
/// override, and round-tripping the merged view into it would bake every
/// inherited value into the project file.
///
/// Unlike the settings writes, a failure here is returned. Saving providers is
/// the thing the person asked for, not a side effect of it, and swallowing the
/// error let Settings say "Saved" and then show the old list.
pub fn save_providers(providers: &[ProviderConfig]) -> Result<(), String> {
    let path = providers_file(Scope::Global, None)
        .ok_or("there's no home folder to keep providers.json in")?;
    let entries: Vec<ProviderEntry> = providers.iter().map(ProviderEntry::from).collect();
    let json = serde_json::to_string_pretty(&entries)
        .map_err(|e| format!("could not write the provider list: {e}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    replace_file(&path, &json).map_err(|e| format!("could not save {}: {e}", path.display()))
}

/// Which palette the window paints in.
///
/// `System` is not a third palette: it is the absence of a choice, deferring to
/// what the OS reports and following it when it changes at dusk. Storing the
/// deferral rather than the resolved value is what makes that keep working —
/// writing "light" the moment someone opens the app in daylight would pin it
/// there for the night.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// One kind of job sent to a model other than the conversation's.
///
/// A provider and a model together, because a model id means nothing without
/// the backend that serves it: `gemini-2.5-flash` on Gemini and on a gateway
/// are two different bills.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelRoute {
    /// A configured provider's id. Empty means the conversation's provider,
    /// which is how a different model on the same local server is named.
    #[serde(default)]
    pub provider: String,
    pub model: String,
}

impl ModelRoute {
    /// How a route is named on screen and in a problem: `gemini/flash`, or
    /// the model alone when it rides the conversation's provider.
    pub fn label(&self) -> String {
        if self.provider.is_empty() {
            self.model.clone()
        } else {
            format!("{}/{}", self.provider, self.model)
        }
    }
}

/// Which model each kind of job runs on, when it shouldn't be the
/// conversation's. Every route is optional, and an unset one is the
/// conversation's model.
///
/// Routed by job rather than by guessing how hard each message is. A job
/// that starts a fresh context — a delegate, a review, a draft — can go to
/// any backend without losing anything. Switching the conversation's own
/// model mid-turn would lose its prompt cache, which belongs to one model,
/// and the reasoning a backend hands back for its own eyes only.
///
/// Compaction isn't routable, on purpose. A summary reads the conversation's
/// cached history, and on a hosted model a cache read costs a tenth of a fresh
/// one, so a cheaper model reading it uncached is usually the dearer choice as
/// well as the worse one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelRoutes {
    /// One-off writing jobs with no tools: drafting an agent or a skill in its
    /// editor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub utility: Option<ModelRoute>,
    /// Reviewing a turn's changes. Often worth a *different* strong model
    /// rather than a cheaper one, so the work isn't marked by the model that
    /// did it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review: Option<ModelRoute>,
    /// Every sub-agent that doesn't name its own model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delegate: Option<ModelRoute>,
    /// One sub-agent by name, over [`Self::delegate`].
    ///
    /// An agent file's own `model:` wins over both while its provider is
    /// usable. The file is the more specific statement, and somebody wrote it
    /// for that agent. When it names a provider this machine doesn't have,
    /// the agent runs on its route instead of the conversation's model.
    ///
    /// Always written, even empty, so a frontend reading the routes never
    /// finds the field missing.
    #[serde(default)]
    pub agents: BTreeMap<String, ModelRoute>,
}

impl ModelRoutes {
    /// Every route that's set, by the name a problem or an error calls it:
    /// `utility`, `review`, `delegate`, or `agents.<name>`.
    pub fn named(&self) -> Vec<(String, &ModelRoute)> {
        let jobs = [
            ("utility", &self.utility),
            ("review", &self.review),
            ("delegate", &self.delegate),
        ];
        jobs.into_iter()
            .filter_map(|(job, route)| Some((job.to_string(), route.as_ref()?)))
            .chain(
                self.agents
                    .iter()
                    .map(|(name, route)| (format!("agents.{name}"), route)),
            )
            .collect()
    }

    /// Drops routes with no model, and trims what's left. An empty model is
    /// a cleared field in Settings, and the same thing as no route.
    pub fn normalized(mut self) -> Self {
        fn clean(route: ModelRoute) -> Option<ModelRoute> {
            let model = route.model.trim().to_string();
            (!model.is_empty()).then(|| ModelRoute {
                provider: route.provider.trim().to_string(),
                model,
            })
        }
        self.utility = self.utility.and_then(clean);
        self.review = self.review.and_then(clean);
        self.delegate = self.delegate.and_then(clean);
        self.agents = std::mem::take(&mut self.agents)
            .into_iter()
            .filter_map(|(name, route)| Some((name.trim().to_string(), clean(route)?)))
            .filter(|(name, _)| !name.is_empty())
            .collect();
        self
    }
}

/// Preferences that survive a restart, with both layers already resolved.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Settings {
    #[serde(default)]
    pub last_workspace: Option<String>,
    /// Folders opened before, most recent first, for switching back to one
    /// without the folder dialog. Written globally only, as `last_workspace`
    /// is, and for the same reason. See [`remember_workspace`].
    #[serde(default)]
    pub recent_workspaces: Vec<String>,
    #[serde(default)]
    pub last_provider: Option<String>,
    #[serde(default)]
    pub last_model: Option<String>,
    /// Whether the agent may propose skills on its own after a turn.
    #[serde(default = "default_true")]
    pub skill_synthesis_enabled: bool,
    /// Whether the agent may propose sub-agents on its own.
    ///
    /// Separate from skills because they are separate capabilities: a skill is
    /// a procedure the agent follows, an agent is a worker it hands a task to,
    /// and wanting one is no reason to want the other. Both default on, and
    /// both are gated by the same thing that makes that safe — nothing is
    /// written until the user approves the card.
    #[serde(default = "default_true")]
    pub agent_synthesis_enabled: bool,
    /// Whether MCP servers' tools are advertised with compacted schemas:
    /// every name and type kept, each argument's description cut to one
    /// sentence, and the prose below that dropped. See
    /// `taurus_tools::schema::compact`.
    ///
    /// Off by default, because it changes what the model is told about
    /// somebody else's tools, and a server whose nested fields need their
    /// explanation is one that gets called wrong without it. The MCP panel
    /// shows what each server costs, which is what deciding needs.
    #[serde(default)]
    pub compact_mcp_schemas: bool,
    /// Whether the terminal dock starts its shell with Taurus's integration:
    /// a few hooks that mark where each command starts and ends, which is
    /// what turns the scrollback into commands. Read when a shell starts, so
    /// changing it takes effect on the next one.
    ///
    /// On by default, and a switch at all because it runs inside someone's
    /// own shell. The hooks only print, but a startup file that fights them is
    /// the user's to keep, and this is how.
    #[serde(default = "default_true")]
    pub shell_integration: bool,
    /// Tools to leave out of the harness entirely, by the exact name
    /// `taurus tools` prints.
    ///
    /// Every registered tool's schema is sent with every request, so this is
    /// the only lever on the one part of the prompt that is fixed overhead —
    /// it is paid on each iteration whether or not the tool is ever called.
    /// It matters most with MCP servers attached, where a dozen tools nobody
    /// uses can outweigh the whole system prompt.
    ///
    /// A disabled tool is never registered, so it is not merely hidden from
    /// the model: skills and sub-agents cannot reach it either. Hiding a tool
    /// that could still be invoked would be a permission gap wearing a
    /// token-saving costume.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    /// Which palette the window paints in. Purely a UI preference, kept here so
    /// it is one more hand-editable line in the same file as the rest rather
    /// than state stranded in the webview's local storage.
    #[serde(default)]
    pub theme: Theme,
    /// The custom theme painting over that palette, by the name of its file
    /// under `themes/`. Empty is the built-in one.
    ///
    /// Separate from [`Settings::theme`] rather than a fourth variant of it,
    /// because the two answer different questions and are changed at very
    /// different rates. `theme` is light, dark, or follow the system — a
    /// choice somebody revisits at dusk. This is whose colours those are, and
    /// it is set once. Folding them together would mean picking a brand
    /// quietly throws away "follow the system", which is both the default and
    /// the only one of the three that can change on its own.
    #[serde(default)]
    pub theme_id: String,
    /// Model used to embed the workspace for `search_code`, on the same
    /// provider the conversation is using. Empty means no semantic search.
    ///
    /// Off by default, and deliberately so: it needs an embedding model pulled
    /// — `ollama pull nomic-embed-text` — and a tool the model can see is a
    /// tool it will try. One that cannot work costs it a turn to find that out,
    /// which is the same rule the web tools follow.
    ///
    /// Naming a *model* rather than a boolean because two indexes built by
    /// different models are not comparable, so the name is what the index is
    /// keyed on. Changing it discards the index rather than mixing vectors that
    /// mean different things.
    #[serde(default)]
    pub embedding_model: String,
    /// Which provider serves [`Settings::embedding_model`]. Empty means the one
    /// the conversation is on.
    ///
    /// Empty is right for a local setup, where the embedding model sits on the
    /// same server as the chat model and a second entry naming the same machine
    /// would be one more thing to keep in step. It stopped being right the
    /// moment a hosted backend was in play: Anthropic has no embedding endpoint
    /// at all and points at Voyage instead, so somebody chatting to Claude has
    /// to be able to index somewhere else without switching the conversation to
    /// get it.
    #[serde(default)]
    pub embedding_provider: String,
    /// How many threads the models Taurus runs itself (`builtin`) may embed
    /// on. Zero means half the cores.
    ///
    /// Half because a first index runs for many minutes, and the editor, the
    /// chat and a build should still have room while it does. It bounds
    /// candle's matrix multiplies on Windows and Linux; on macOS those go
    /// through Accelerate, which keeps about one core busy on its own and
    /// isn't reached by this. `taurus_embed::Local` has the detail.
    #[serde(default)]
    pub embedding_threads: u32,
    /// Reranking model that reorders `search_code`'s shortlist before the model
    /// reads it. Empty means the similarity order is the answer.
    ///
    /// A second retrieval stage, and optional in a way the embedding model is
    /// not: without an embedding model there is no index and no tool, whereas
    /// without this there is a search that already works and is merely less
    /// accurate. That is why every failure here falls back rather than
    /// surfacing — see `taurus_index::SearchCode::with_rerank`.
    ///
    /// Named separately from [`Settings::embedding_model`] because the two are
    /// different namespaces on every backend that serves both, and because the
    /// index is keyed on the embedding model alone: changing this one reorders
    /// results but does not invalidate a single vector, so it must not discard
    /// the index the way changing that one does.
    #[serde(default)]
    pub rerank_model: String,
    /// Which provider serves [`Settings::rerank_model`]. Empty means the same
    /// one the index embeds on.
    ///
    /// Needed as its own setting, unlike embedding, because the common local
    /// setup cannot serve both. Ollama has no reranking route at all, so a
    /// machine embedding on Ollama has to name an OpenAI-compatible provider
    /// here — llama.cpp started with `--reranking` is the usual second entry.
    /// Anyone already running everything on one such server leaves this empty
    /// and it resolves to that server.
    #[serde(default)]
    pub rerank_provider: String,
    /// Where to send traces, in OTLP over HTTP. Empty means nowhere.
    ///
    /// There is no default and localhost is not one. A harness that reads
    /// private repositories has no business having an opinion about where a
    /// description of that work should be sent, so an endpoint is a thing
    /// somebody types — `http://localhost:4318` for a collector on this
    /// machine, or whatever Langfuse, Phoenix, or Honeycomb gave you.
    ///
    /// What is sent is the shape of a turn: which model, how many tokens, how
    /// long, which tools ran, what failed. Not the conversation — that is
    /// [`Settings::otlp_capture_content`], and it is a separate decision.
    ///
    /// `OTEL_EXPORTER_OTLP_ENDPOINT` overrides this, because that is the
    /// variable every other instrumented program reads and tracing one run
    /// should not mean editing a file.
    #[serde(default)]
    pub otlp_endpoint: String,
    /// Whether exported traces may carry the messages themselves.
    ///
    /// Off, and it takes saying so to turn on. Token counts *describe* a
    /// conversation; messages *are* it — the files read, the commands run,
    /// whatever was pasted in — and a trace exporter is a network destination.
    /// Turning telemetry on should tell somebody how much a turn cost, never
    /// what was in it.
    ///
    /// Worth having anyway: debugging why a model went the wrong way is
    /// reading the prompt it actually got, and a collector you run yourself is
    /// a reasonable place to read it.
    #[serde(default)]
    pub otlp_capture_content: bool,
    /// Model turns one message may take before the turn is stopped.
    ///
    /// A ceiling on a loop that has no other one: a model that keeps calling
    /// tools without ever answering would otherwise run until the context
    /// window did. Twenty-five is enough for the work most turns are, and low
    /// enough that a model stuck in a loop is caught in seconds rather than
    /// minutes.
    ///
    /// Raise it for long refactors that legitimately need more rounds. It is
    /// bounded by [`taurus_agents::MAX_ITERATIONS_LIMIT`], the same ceiling a
    /// sub-agent's `max_iterations` is validated against — one limit for the
    /// two places iterations are counted, so a turn and the agent it delegates
    /// to cannot be governed by different rules.
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    /// How many sub-agents one turn may run at once, background and
    /// foreground together. One past it waits, and its card says it is
    /// queued, rather than being refused.
    ///
    /// Two by default because a local model serves every delegate from the
    /// same GPU, and a third stream mostly slows the other two down. A hosted
    /// model has no such limit, so raise it there. Bounded by
    /// [`crate::MAX_CONCURRENT_SUBAGENTS_LIMIT`], because a model that
    /// misreads a task can ask for many more delegates than it needs.
    #[serde(default = "default_max_concurrent_agents")]
    pub max_concurrent_agents: u32,
    /// How a turn makes room once trimming old tool output isn't enough.
    ///
    /// `compact` summarizes the older history and keeps the recent messages.
    /// `relay` replaces the whole history with a brief the harness writes
    /// itself (the request, the files changed, the commands run, the last
    /// call) plus the model's own notes, and carries on from it. A relay can
    /// also start before the window is full, when the model starts repeating
    /// itself. Built for small local models; see
    /// [`taurus_core::relay`].
    ///
    /// `compact` by default, and per-layer like the iteration ceiling, so one
    /// project can try it without changing every other.
    #[serde(default)]
    pub context_strategy: taurus_core::ContextStrategy,
    /// When an MCP server's tools wait to be loaded rather than being sent
    /// with every request.
    ///
    /// `auto` defers them when together they would take more than a tenth of
    /// the model's window: on a small local model they are offered by name in
    /// `load_tools`, and on a large hosted one nothing changes. `always` defers
    /// them on any window, `never` on none. See [`taurus_core::deferred`].
    #[serde(default)]
    pub defer_tools: taurus_core::DeferTools,
    /// The most of a model's context window a turn fills before it makes
    /// room, in tokens. Zero uses the model's whole window.
    ///
    /// Every request re-sends the conversation, so what a step costs on a
    /// hosted model grows with how full the window is allowed to get. A
    /// million-token model left to fill compacts at about 950k and bills that
    /// on every step; held at the default it compacts at about 170k. Models
    /// with smaller windows than this are unaffected. It also sizes how much
    /// one tool answer may take.
    ///
    /// Per-layer, so one project that needs the whole window can have it.
    #[serde(default = "default_context_limit")]
    pub context_limit: u32,
    /// Which model each kind of job runs on. See [`ModelRoutes`].
    ///
    /// Read from your own settings only, never a project's. A route decides
    /// which backend your code is sent to and whose bill it lands on, and a
    /// cloned repository has no business choosing either.
    #[serde(default)]
    pub routes: ModelRoutes,
    /// The speech model the composer's mic transcribes with, by the name
    /// Settings › Voice lists: `tiny.en`, `base.en`, `small.en`, `base`, or
    /// (on macOS) `large-v3-turbo`.
    ///
    /// Naming a model doesn't download it. The file is fetched the first time
    /// the mic is pressed, after asking, and kept under `~/.taurus/models/`.
    /// A name the app doesn't know is reported when the mic is pressed, with
    /// the list it does.
    #[serde(default = "default_voice_model")]
    pub voice_model: String,
    /// The language the multilingual speech models expect, as a code such as
    /// `en`, `de` or `ja`, or `auto` (the default) to work it out on every
    /// dictation. Naming it skips that pass, which is most of what the larger
    /// models spend on a short sentence. The `.en` models ignore it.
    ///
    /// Global, like the model. A code whisper.cpp doesn't know is refused
    /// when Settings saves it; a hand-edited one is logged and treated as
    /// `auto`.
    #[serde(default = "default_voice_language")]
    pub voice_language: String,
    /// Where the mic's recordings are turned into text: whisper.cpp on this
    /// machine, or a transcription service. See [`DictationSettings`].
    ///
    /// Read from your own settings only, never a project's. A service setting
    /// says where your voice and your key are sent, and a cloned repository
    /// has no business choosing that.
    #[serde(default)]
    pub dictation: DictationSettings,
    /// Reading replies aloud: whether to, and in whose voice. See
    /// [`SpeechSettings`].
    #[serde(default)]
    pub speech: SpeechSettings,
    /// Language servers that check what the file tools write. See
    /// [`LspSettings`].
    #[serde(default)]
    pub lsp: LspSettings,
    /// Plugins switched on or off, by name. A plugin not named here is on
    /// unless its manifest says `defaultEnabled: false`. See
    /// [`crate::plugins`].
    ///
    /// Merged name by name across the two layers, unlike the lists above: a
    /// project that switches one plugin off isn't stating every plugin it
    /// wants, and replacing the map would switch the user's others back to
    /// their defaults for that project.
    #[serde(default)]
    pub plugins: BTreeMap<String, bool>,
    /// Whether a turn that finishes while you're elsewhere says so with a
    /// system notification. Elsewhere is another app, or another conversation:
    /// a turn finishing on the screen you're looking at needs no telling.
    #[serde(default = "default_true")]
    pub notify_when_done: bool,
    /// Whether a turn that changed files and ran nothing afterwards is asked,
    /// once, to check its work. On by default. The ask is one more request
    /// with the whole conversation in it, which a project with a slow build or
    /// no tests may not want to pay for.
    #[serde(default = "default_true")]
    pub verify_changes: bool,
    /// How large the whole interface is drawn, in percent. The webview's own
    /// zoom, so text, spacing and the terminal scale together. Clamped to
    /// [`MIN_UI_SCALE`]..=[`MAX_UI_SCALE`].
    ///
    /// Read from your own settings only, never a project's. The window is
    /// zoomed from the global file, at startup and on every change, and a
    /// project's value was resolved here anyway, so Settings highlighted a
    /// size the window wasn't drawn at and picking the real one changed
    /// nothing on screen.
    #[serde(default = "default_ui_scale")]
    pub ui_scale: u32,
    /// The program the terminal dock starts, by name or path. Empty is the
    /// login shell: `$SHELL` on macOS and Linux, PowerShell on Windows.
    ///
    /// Read from your own settings only, never a project's. Which program
    /// runs in your terminal is yours to say, and a repository naming one
    /// would be a cloned file choosing what executes when you open a shell.
    #[serde(default)]
    pub terminal_shell: String,
    /// How much this workspace's kept clones may hold, in gigabytes: copies
    /// of files too large or not text for the checkpoint log, so a command
    /// that deleted or rewrote one can still be undone. 20 by default; `0`
    /// keeps none, and those files are reported rather than restored.
    ///
    /// Read from your own settings only, never a project's: it's a claim on
    /// your disk, and a cloned repository shouldn't get to raise it.
    #[serde(default = "default_checkpoint_clone_limit_gb")]
    pub checkpoint_clone_limit_gb: u32,
    /// The terminal's font family. Empty is the app's monospace stack, which
    /// carries the private-use glyphs prompts draw with.
    #[serde(default)]
    pub terminal_font: String,
    /// The terminal's font size in pixels, [`MIN_TERMINAL_FONT_SIZE`] to
    /// [`MAX_TERMINAL_FONT_SIZE`].
    #[serde(default = "default_terminal_font_size")]
    pub terminal_font_size: u32,
    /// The fields the open project's own `.taurus/settings.json` sets, by
    /// their names in that file. Empty when the project isn't trusted.
    ///
    /// What lets Settings say why a value it just wrote didn't take. The app
    /// writes the global layer, and a field the project sets wins over it, so
    /// without this a changed number snapped back to the project's with
    /// nothing on screen to say whose it was.
    #[serde(default)]
    pub from_project: Vec<String>,
}

/// Language servers that check what `write_file` and `edit_file` wrote, and
/// put what they find in the call's result. See `taurus_lsp`.
///
/// On by default, and each server is used only if its program is already on
/// the PATH. Never started in a workspace that isn't trusted: rust-analyzer
/// runs build scripts and proc macros, and other servers load the project's
/// own plugins, so starting one is running the project's code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LspSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The longest one write waits for an answer, a server's start included.
    /// A server that takes longer goes on starting, and checks the edits
    /// after.
    #[serde(default = "default_lsp_timeout_ms")]
    pub timeout_ms: u32,
    /// Servers by name. A built-in's name (`rust-analyzer`,
    /// `typescript-language-server`, `pyright`, `gopls`, `clangd`) changes
    /// or switches off that one; any other name adds a server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub servers: BTreeMap<String, LspServerSettings>,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_ms: default_lsp_timeout_ms(),
            servers: BTreeMap::new(),
        }
    }
}

/// One server in [`LspSettings::servers`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LspServerSettings {
    /// The program and its arguments. Empty keeps a built-in's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// File extensions it checks, without the dot. Empty keeps a built-in's
    /// own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// The protocol's name for the language, when it isn't the extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

fn default_lsp_timeout_ms() -> u32 {
    3_000
}

impl LspSettings {
    /// Brought into range rather than refused, like every number in this
    /// file. Under half a second no server answers; past thirty, a write
    /// would hold a turn longer than running the build does.
    fn clamped(mut self) -> Self {
        self.timeout_ms = self.timeout_ms.clamp(500, 30_000);
        self
    }

    /// The servers to look for: configured ones first, so one that covers an
    /// extension a built-in does takes it over, then the built-ins nothing
    /// switched off or replaced.
    pub fn specs(&self) -> Vec<taurus_lsp::ServerSpec> {
        let builtins = taurus_lsp::builtin_specs();
        let mut out = Vec::new();
        for (name, server) in &self.servers {
            if server.disabled {
                continue;
            }
            let builtin = builtins.iter().find(|b| &b.name == name);
            let spec = match builtin {
                Some(b) => {
                    let mut spec = b.clone();
                    if !server.command.is_empty() {
                        spec.commands = vec![server.command.clone()];
                    }
                    if !server.extensions.is_empty() {
                        spec.languages = taurus_lsp::ServerSpec::custom(
                            name,
                            Vec::new(),
                            server.extensions.clone(),
                            server.language_id.clone(),
                        )
                        .languages;
                    }
                    spec
                }
                // A new server needs both, and one with either missing is
                // left out rather than guessed at.
                None if server.command.is_empty() || server.extensions.is_empty() => continue,
                None => taurus_lsp::ServerSpec::custom(
                    name,
                    server.command.clone(),
                    server.extensions.clone(),
                    server.language_id.clone(),
                ),
            };
            out.push(spec);
        }
        out.extend(
            builtins
                .into_iter()
                .filter(|b| !self.servers.contains_key(&b.name)),
        );
        out
    }
}

fn default_true() -> bool {
    true
}

fn default_max_iterations() -> u32 {
    25
}

fn default_checkpoint_clone_limit_gb() -> u32 {
    20
}

fn default_max_concurrent_agents() -> u32 {
    crate::MAX_CONCURRENT_SUBAGENTS as u32
}

fn default_context_limit() -> u32 {
    DEFAULT_CONTEXT_LIMIT
}

fn default_voice_model() -> String {
    DEFAULT_VOICE_MODEL.to_string()
}

fn default_voice_language() -> String {
    "auto".to_string()
}

fn default_ui_scale() -> u32 {
    100
}

/// The smallest and largest interface sizes, in percent. Below three quarters
/// the micro-labels stop being legible; past half again the drawers outgrow a
/// laptop screen.
pub const MIN_UI_SCALE: u32 = 75;
pub const MAX_UI_SCALE: u32 = 150;

fn default_terminal_font_size() -> u32 {
    DEFAULT_TERMINAL_FONT_SIZE
}

/// The terminal's size as it shipped before this was a setting.
pub const DEFAULT_TERMINAL_FONT_SIZE: u32 = 13;
pub const MIN_TERMINAL_FONT_SIZE: u32 = 9;
pub const MAX_TERMINAL_FONT_SIZE: u32 = 24;

/// See [`Settings::voice_model`]. Kept in step with `taurus_voice::DEFAULT_MODEL`
/// by a test in the app, which is the crate that depends on both.
pub const DEFAULT_VOICE_MODEL: &str = "base.en";

/// Reading replies aloud. Off until somebody turns it on, and then in the
/// system's own voice until they pick another.
///
/// Every engine keeps its own settings, so switching from ElevenLabs to the
/// system voice and back doesn't lose the voice that was chosen there. Keys
/// aren't here: they're in the credential store, under [`speech_key_id`], or
/// in the environment variable each engine names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpeechSettings {
    /// Read each reply aloud as it arrives. Off, a reply is only read when its
    /// Read aloud button is pressed.
    #[serde(default)]
    pub read_aloud: bool,
    #[serde(default)]
    pub engine: SpeechEngine,
    #[serde(default)]
    pub system: SystemSpeech,
    #[serde(default)]
    pub elevenlabs: ElevenLabsSpeech,
    #[serde(default)]
    pub openai: OpenAiSpeech,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        Self {
            read_aloud: false,
            engine: SpeechEngine::System,
            system: SystemSpeech::default(),
            elevenlabs: ElevenLabsSpeech::default(),
            openai: OpenAiSpeech::default(),
        }
    }
}

/// Whose voice reads replies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SpeechEngine {
    /// The operating system's: `say` on macOS, the WinRT synthesizer on
    /// Windows, `espeak-ng` on Linux. Nothing leaves the machine.
    #[default]
    System,
    #[serde(rename = "elevenlabs")]
    #[ts(rename = "elevenlabs")]
    ElevenLabs,
    /// Anything that answers OpenAI's `/v1/audio/speech`: OpenAI itself, or a
    /// server of the same shape, local or not.
    #[serde(rename = "openai")]
    #[ts(rename = "openai")]
    OpenAi,
}

impl SpeechEngine {
    /// The name the key settings and messages use.
    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ElevenLabs => "elevenlabs",
            Self::OpenAi => "openai",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SystemSpeech {
    /// The voice's id as the system lists it, or `None` for the system's
    /// default voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub voice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ElevenLabsSpeech {
    /// A voice id from the account's voice list. There's no default: which
    /// voices an account has is the account's business, so Settings lists
    /// them once there's a key and picks the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub voice_id: Option<String>,
    #[serde(default = "default_elevenlabs_model")]
    pub model: String,
    #[serde(
        default = "default_elevenlabs_key_env",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub api_key_env: Option<String>,
}

impl Default for ElevenLabsSpeech {
    fn default() -> Self {
        Self {
            voice_id: None,
            model: default_elevenlabs_model(),
            api_key_env: default_elevenlabs_key_env(),
        }
    }
}

fn default_elevenlabs_model() -> String {
    "eleven_flash_v2_5".to_string()
}

fn default_elevenlabs_key_env() -> Option<String> {
    Some("ELEVENLABS_API_KEY".to_string())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OpenAiSpeech {
    /// Up to and including the version: `https://api.openai.com/v1`, or
    /// `http://localhost:8880/v1` for a local server.
    #[serde(default = "default_openai_speech_url")]
    pub base_url: String,
    #[serde(default = "default_openai_speech_model")]
    pub model: String,
    #[serde(default = "default_openai_speech_voice")]
    pub voice: String,
    /// No default, unlike ElevenLabs. `OPENAI_API_KEY` is usually exported
    /// for the model provider, and reading it here would send it to whatever
    /// address this is pointed at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_env: Option<String>,
    /// Sends the key bare in this header instead of as a bearer token, like a
    /// provider's `api_key_header`: `Ocp-Apim-Subscription-Key` for an Azure
    /// APIM gateway, `api-key` for Azure OpenAI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_header: Option<String>,
}

impl Default for OpenAiSpeech {
    fn default() -> Self {
        Self {
            base_url: default_openai_speech_url(),
            model: default_openai_speech_model(),
            voice: default_openai_speech_voice(),
            api_key_env: None,
            api_key_header: None,
        }
    }
}

fn default_openai_speech_url() -> String {
    "https://api.openai.com/v1".to_string()
}

fn default_openai_speech_model() -> String {
    "gpt-4o-mini-tts".to_string()
}

fn default_openai_speech_voice() -> String {
    "alloy".to_string()
}

/// Where dictation is transcribed. On this machine until somebody picks a
/// service.
///
/// The service keeps its fields while the local engine is chosen, so
/// switching back and forth doesn't lose an address. Its key isn't here: it's
/// in the credential store under [`dictation_key_id`], or in the environment
/// variable it names.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DictationSettings {
    #[serde(default)]
    pub engine: DictationEngine,
    #[serde(default)]
    pub openai: OpenAiDictation,
}

/// What turns a recording into text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DictationEngine {
    /// whisper.cpp, with the model [`Settings::voice_model`] names. Nothing
    /// leaves the machine.
    #[default]
    Local,
    /// Anything that answers OpenAI's `/v1/audio/transcriptions`: OpenAI
    /// itself, or a server of the same shape, local or not.
    #[serde(rename = "openai")]
    #[ts(rename = "openai")]
    OpenAi,
}

impl DictationEngine {
    /// The name the key id and messages use.
    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OpenAiDictation {
    /// Up to and including the version: `https://api.openai.com/v1`, or
    /// `http://localhost:8000/v1` for a local server.
    #[serde(default = "default_openai_speech_url")]
    pub base_url: String,
    #[serde(default = "default_openai_dictation_model")]
    pub model: String,
    /// No default, for the reason [`OpenAiSpeech::api_key_env`] has none:
    /// `OPENAI_API_KEY` is usually exported for the model provider, and
    /// reading it here would send it to whatever address this is pointed at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_env: Option<String>,
    /// Sends the key bare in this header instead of as a bearer token. See
    /// [`OpenAiSpeech::api_key_header`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_header: Option<String>,
}

impl Default for OpenAiDictation {
    fn default() -> Self {
        Self {
            base_url: default_openai_speech_url(),
            model: default_openai_dictation_model(),
            api_key_env: None,
            api_key_header: None,
        }
    }
}

/// `whisper-1` rather than OpenAI's newer transcription models, because it's
/// the name servers of the same shape most often answer to, and it takes the
/// prompt that spells a project's own words right.
fn default_openai_dictation_model() -> String {
    "whisper-1".to_string()
}

/// See [`Settings::context_limit`]. The window most current hosted models
/// were built around, so it holds a conversation those models were tuned for.
pub const DEFAULT_CONTEXT_LIMIT: u32 = 200_000;

/// The smallest working context that can be set, other than zero. Below this
/// a system prompt and its tool schemas leave no room for a conversation.
pub const MIN_CONTEXT_LIMIT: u32 = 16_000;

/// Brings a working context into range: zero stays zero, anything else is at
/// least [`MIN_CONTEXT_LIMIT`].
pub fn clamp_context_limit(limit: u32) -> u32 {
    if limit == 0 {
        0
    } else {
        limit.max(MIN_CONTEXT_LIMIT)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_workspace: None,
            recent_workspaces: Vec::new(),
            last_provider: None,
            last_model: None,
            skill_synthesis_enabled: true,
            agent_synthesis_enabled: true,
            compact_mcp_schemas: false,
            shell_integration: true,
            disabled_tools: Vec::new(),
            theme: Theme::System,
            theme_id: String::new(),
            embedding_model: String::new(),
            embedding_provider: String::new(),
            embedding_threads: 0,
            rerank_model: String::new(),
            rerank_provider: String::new(),
            otlp_endpoint: String::new(),
            otlp_capture_content: false,
            max_iterations: default_max_iterations(),
            max_concurrent_agents: default_max_concurrent_agents(),
            context_strategy: taurus_core::ContextStrategy::Compact,
            defer_tools: taurus_core::DeferTools::Auto,
            context_limit: default_context_limit(),
            routes: ModelRoutes::default(),
            voice_model: default_voice_model(),
            voice_language: default_voice_language(),
            dictation: DictationSettings::default(),
            speech: SpeechSettings::default(),
            lsp: LspSettings::default(),
            plugins: BTreeMap::new(),
            notify_when_done: true,
            verify_changes: true,
            ui_scale: default_ui_scale(),
            terminal_shell: String::new(),
            checkpoint_clone_limit_gb: default_checkpoint_clone_limit_gb(),
            terminal_font: String::new(),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            from_project: Vec::new(),
        }
    }
}

/// One layer's settings file. Every field is optional so an unset field means
/// "inherit" rather than "reset to the default" — without that, a workspace
/// file written to remember a model would also silently pin every other
/// preference to its default.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoredSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_workspace: Option<String>,
    /// See [`Settings::recent_workspaces`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_workspaces: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_synthesis_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_synthesis_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_mcp_schemas: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_integration: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// See [`Settings::theme_id`]. Per-layer like the rest, which is what lets
    /// a repository carry its own branding in `.taurus/settings.json` beside
    /// the theme file in `.taurus/themes/` that it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_id: Option<String>,
    /// See [`Settings::embedding_model`]. Per-layer like everything else here,
    /// so one project can index with a different model — or not at all —
    /// without touching the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
    /// See [`Settings::embedding_provider`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_provider: Option<String>,
    /// See [`Settings::embedding_threads`]. Per-layer like the rest, though
    /// it is the machine's to decide more than the project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_threads: Option<u32>,
    /// See [`Settings::rerank_model`]. Per-layer so a project whose codebase
    /// actually benefits from reranking can turn it on without paying the
    /// extra round trip on every other workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_model: Option<String>,
    /// See [`Settings::rerank_provider`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_provider: Option<String>,
    /// See [`Settings::otlp_endpoint`]. Per-layer so one project can be traced
    /// without every other workspace on the machine being traced too — which
    /// is the usual shape of wanting this at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otlp_endpoint: Option<String>,
    /// See [`Settings::otlp_capture_content`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otlp_capture_content: Option<bool>,
    /// See [`Settings::max_iterations`]. Per-layer so one project that needs
    /// long turns can raise it without loosening the ceiling everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
    /// See [`Settings::max_concurrent_agents`]. Per-layer so a project on a
    /// hosted model can run more at once than one on a local GPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_agents: Option<u32>,
    /// See [`Settings::context_strategy`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_strategy: Option<taurus_core::ContextStrategy>,
    /// See [`Settings::defer_tools`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer_tools: Option<taurus_core::DeferTools>,
    /// See [`Settings::context_limit`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    /// See [`Settings::routes`]. Ignored in a project's file; see
    /// [`load_settings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<ModelRoutes>,
    /// See [`Settings::voice_model`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_model: Option<String>,
    /// See [`Settings::voice_language`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_language: Option<String>,
    /// See [`Settings::dictation`]. Ignored in a project's file; see
    /// [`load_settings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictation: Option<DictationSettings>,
    /// See [`Settings::speech`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech: Option<SpeechSettings>,
    /// See [`Settings::lsp`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp: Option<LspSettings>,
    /// See [`Settings::plugins`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<BTreeMap<String, bool>>,
    /// See [`Settings::notify_when_done`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_when_done: Option<bool>,
    /// See [`Settings::verify_changes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_changes: Option<bool>,
    /// See [`Settings::ui_scale`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_scale: Option<u32>,
    /// See [`Settings::terminal_shell`]. Ignored in a project's file; see
    /// [`load_settings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_shell: Option<String>,
    /// See [`Settings::checkpoint_clone_limit_gb`]. Ignored in a project's
    /// file; see [`load_settings`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_clone_limit_gb: Option<u32>,
    /// See [`Settings::terminal_font`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_font: Option<String>,
    /// See [`Settings::terminal_font_size`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_font_size: Option<u32>,
}

impl StoredSettings {
    fn overlay(&mut self, other: StoredSettings) {
        self.last_workspace = other.last_workspace.or(self.last_workspace.take());
        self.recent_workspaces = other.recent_workspaces.or(self.recent_workspaces.take());
        self.last_provider = other.last_provider.or(self.last_provider.take());
        self.last_model = other.last_model.or(self.last_model.take());
        self.skill_synthesis_enabled = other
            .skill_synthesis_enabled
            .or(self.skill_synthesis_enabled);
        self.agent_synthesis_enabled = other
            .agent_synthesis_enabled
            .or(self.agent_synthesis_enabled);
        self.compact_mcp_schemas = other.compact_mcp_schemas.or(self.compact_mcp_schemas);
        self.shell_integration = other.shell_integration.or(self.shell_integration);
        // Replaced rather than merged, like every other field: a workspace that
        // sets this is stating the list it wants, and a merge would make a
        // global entry impossible to undo for one project.
        self.disabled_tools = other.disabled_tools.or(self.disabled_tools.take());
        self.theme = other.theme.or(self.theme);
        self.theme_id = other.theme_id.or(self.theme_id.take());
        self.embedding_model = other.embedding_model.or(self.embedding_model.take());
        self.embedding_provider = other.embedding_provider.or(self.embedding_provider.take());
        self.embedding_threads = other.embedding_threads.or(self.embedding_threads);
        self.rerank_model = other.rerank_model.or(self.rerank_model.take());
        self.rerank_provider = other.rerank_provider.or(self.rerank_provider.take());
        self.otlp_endpoint = other.otlp_endpoint.or(self.otlp_endpoint.take());
        self.otlp_capture_content = other.otlp_capture_content.or(self.otlp_capture_content);
        self.max_iterations = other.max_iterations.or(self.max_iterations);
        self.max_concurrent_agents = other.max_concurrent_agents.or(self.max_concurrent_agents);
        self.context_strategy = other.context_strategy.or(self.context_strategy);
        self.defer_tools = other.defer_tools.or(self.defer_tools);
        self.context_limit = other.context_limit.or(self.context_limit);
        // Whole, like the speech settings: the routes are one decision about
        // where work goes.
        self.routes = other.routes.or(self.routes.take());
        self.voice_model = other.voice_model.or(self.voice_model.take());
        self.voice_language = other.voice_language.or(self.voice_language.take());
        // Whole, like the speech settings: an address and the model it serves
        // are chosen together.
        self.dictation = other.dictation.or(self.dictation.take());
        // Whole, like the rest: a voice is chosen as a set of fields that
        // belong together, and half of one project's ElevenLabs settings over
        // the user's would be a voice nobody picked.
        self.speech = other.speech.or(self.speech.take());
        // Whole, for the reason the speech settings are: which servers run
        // and how long they're waited for is one decision.
        self.lsp = other.lsp.or(self.lsp.take());
        self.notify_when_done = other.notify_when_done.or(self.notify_when_done);
        self.verify_changes = other.verify_changes.or(self.verify_changes);
        self.ui_scale = other.ui_scale.or(self.ui_scale);
        self.terminal_shell = other.terminal_shell.or(self.terminal_shell.take());
        self.checkpoint_clone_limit_gb = other
            .checkpoint_clone_limit_gb
            .or(self.checkpoint_clone_limit_gb);
        self.terminal_font = other.terminal_font.or(self.terminal_font.take());
        self.terminal_font_size = other.terminal_font_size.or(self.terminal_font_size);
        // Name by name. See `Settings::plugins`.
        if let Some(theirs) = other.plugins {
            self.plugins
                .get_or_insert_with(BTreeMap::new)
                .extend(theirs);
        }
    }

    fn resolve(self) -> Settings {
        let defaults = Settings::default();
        Settings {
            last_workspace: self.last_workspace,
            recent_workspaces: self.recent_workspaces.unwrap_or_default(),
            last_provider: self.last_provider,
            last_model: self.last_model,
            skill_synthesis_enabled: self
                .skill_synthesis_enabled
                .unwrap_or(defaults.skill_synthesis_enabled),
            agent_synthesis_enabled: self
                .agent_synthesis_enabled
                .unwrap_or(defaults.agent_synthesis_enabled),
            compact_mcp_schemas: self
                .compact_mcp_schemas
                .unwrap_or(defaults.compact_mcp_schemas),
            shell_integration: self.shell_integration.unwrap_or(defaults.shell_integration),
            disabled_tools: self.disabled_tools.unwrap_or(defaults.disabled_tools),
            theme: self.theme.unwrap_or(defaults.theme),
            theme_id: self.theme_id.unwrap_or(defaults.theme_id),
            embedding_model: self.embedding_model.unwrap_or(defaults.embedding_model),
            embedding_provider: self
                .embedding_provider
                .unwrap_or(defaults.embedding_provider),
            embedding_threads: self.embedding_threads.unwrap_or(defaults.embedding_threads),
            rerank_model: self.rerank_model.unwrap_or(defaults.rerank_model),
            rerank_provider: self.rerank_provider.unwrap_or(defaults.rerank_provider),
            otlp_endpoint: self.otlp_endpoint.unwrap_or(defaults.otlp_endpoint),
            otlp_capture_content: self
                .otlp_capture_content
                .unwrap_or(defaults.otlp_capture_content),
            // Clamped rather than rejected: this file is hand-edited, and a
            // settings file that will not load is a worse answer to a typo'd
            // number than a number brought back into range. Zero would be a
            // turn that cannot take a single step, so the floor is one.
            max_iterations: self
                .max_iterations
                .unwrap_or(defaults.max_iterations)
                .clamp(1, taurus_agents::MAX_ITERATIONS_LIMIT),
            // Clamped for the same reason. Zero would queue every delegate
            // forever.
            max_concurrent_agents: self
                .max_concurrent_agents
                .unwrap_or(defaults.max_concurrent_agents)
                .clamp(1, crate::MAX_CONCURRENT_SUBAGENTS_LIMIT),
            context_strategy: self.context_strategy.unwrap_or(defaults.context_strategy),
            defer_tools: self.defer_tools.unwrap_or(defaults.defer_tools),
            // Clamped for the same reason the iteration ceiling is.
            context_limit: clamp_context_limit(
                self.context_limit.unwrap_or(defaults.context_limit),
            ),
            routes: self
                .routes
                .map(ModelRoutes::normalized)
                .unwrap_or(defaults.routes),
            // Empty is the default rather than "off": the mic is always
            // there, and a model it can't name would only fail when pressed.
            voice_model: self
                .voice_model
                .filter(|m| !m.trim().is_empty())
                .unwrap_or(defaults.voice_model),
            // Empty is "auto", for the same reason.
            voice_language: self
                .voice_language
                .filter(|l| !l.trim().is_empty())
                .unwrap_or(defaults.voice_language),
            dictation: self.dictation.unwrap_or(defaults.dictation),
            speech: self.speech.unwrap_or(defaults.speech),
            lsp: self.lsp.map(LspSettings::clamped).unwrap_or(defaults.lsp),
            plugins: self.plugins.unwrap_or(defaults.plugins),
            notify_when_done: self.notify_when_done.unwrap_or(defaults.notify_when_done),
            verify_changes: self.verify_changes.unwrap_or(defaults.verify_changes),
            // Clamped like the iteration ceiling: a typo'd number brought back
            // into range beats a window drawn at 5% or 900%.
            ui_scale: self
                .ui_scale
                .unwrap_or(defaults.ui_scale)
                .clamp(MIN_UI_SCALE, MAX_UI_SCALE),
            terminal_shell: self
                .terminal_shell
                .map(|s| s.trim().to_string())
                .unwrap_or(defaults.terminal_shell),
            checkpoint_clone_limit_gb: self
                .checkpoint_clone_limit_gb
                .unwrap_or(defaults.checkpoint_clone_limit_gb),
            terminal_font: self
                .terminal_font
                .map(|s| s.trim().to_string())
                .unwrap_or(defaults.terminal_font),
            terminal_font_size: self
                .terminal_font_size
                .unwrap_or(defaults.terminal_font_size)
                .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE),
            from_project: Vec::new(),
        }
    }

    /// The names of the fields this layer sets, as they're spelled in its file.
    fn keys(&self) -> Vec<String> {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(fields)) => fields.into_iter().map(|(k, _)| k).collect(),
            _ => Vec::new(),
        }
    }
}

/// One layer as it stands, for reading. A file that is missing or won't parse
/// reads as empty, so a typo costs that layer's preferences rather than the
/// app; [`settings_problems`] is what says so.
pub fn read_settings(scope: Scope, workspace: Option<&Path>) -> StoredSettings {
    read_layer(scope, workspace).unwrap_or_default()
}

/// One layer, or why it can't be read. A file that isn't there is an empty
/// layer, not an error.
fn read_layer(scope: Scope, workspace: Option<&Path>) -> Result<StoredSettings, String> {
    let Some(path) = settings_file(scope, workspace) else {
        return Ok(StoredSettings::default());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(StoredSettings::default()),
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "{} doesn't parse ({e}), so its settings aren't in use. Fix the file or delete it; \
             until then nothing in the app will write to it.",
            path.display()
        )
    })
}

/// Why either layer's settings file can't be read, if it can't.
///
/// Trust-gated like [`load_settings`]: an untrusted project's file isn't read,
/// so whatever is wrong with it isn't this app's to report yet.
pub fn settings_problems(workspace: Option<&Path>) -> Vec<String> {
    let workspace = crate::trust::for_reading(workspace);
    let mut problems = Vec::new();
    for scope in [Scope::Global, Scope::Workspace] {
        if scope == Scope::Workspace && workspace.is_none() {
            continue;
        }
        if let Err(e) = read_layer(scope, workspace) {
            problems.push(e);
        }
    }
    problems
}

/// Where the model each workspace was last worked on is kept: the user's own
/// home, keyed by folder, the way trust is.
///
/// Not the workspace's `.taurus/settings.json`, where it used to go. That file
/// is project config: writing it after every turn left an untracked `.taurus/`
/// in every repository Taurus touched, and made each of them ask to be trusted
/// over a file Taurus had written itself. Until it was trusted the workspace's
/// model was never read back either, so the memory did nothing where it was
/// most often written.
const LAST_USED_FILE: &str = "last-used.json";

/// One workspace's entry in [`LAST_USED_FILE`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastUsed {
    pub provider: String,
    pub model: String,
}

fn last_used_file() -> PathBuf {
    home_dir().join(LAST_USED_FILE)
}

fn read_last_used() -> std::collections::BTreeMap<String, LastUsed> {
    std::fs::read_to_string(last_used_file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The provider and model `workspace` was last worked on, if it has been.
///
/// Not trust-gated: the file is in the user's home and only Taurus writes it,
/// so a repository has no say in what it holds.
pub fn last_used(workspace: &Path) -> Option<LastUsed> {
    read_last_used().remove(&workspace.to_string_lossy().into_owned())
}

/// Records `provider` and `model` as what `workspace` was last worked on.
pub fn remember_last_used(workspace: &Path, provider: &str, model: &str) -> Result<(), String> {
    let mut all = read_last_used();
    all.insert(
        workspace.to_string_lossy().into_owned(),
        LastUsed {
            provider: provider.to_string(),
            model: model.to_string(),
        },
    );
    let json = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    let path = last_used_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    replace_file(&path, &json).map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

/// Whether a workspace settings file holds only what earlier versions of
/// Taurus wrote there themselves: the model it was last used with.
///
/// Such a file isn't the project's decision, so it isn't asked about: see
/// [`crate::trust::pending`]. A file that won't parse is not this; it is
/// somebody's, and it's reported.
pub(crate) fn only_bookkeeping(workspace: &Path) -> bool {
    match read_layer(Scope::Workspace, Some(workspace)) {
        Ok(stored) => stored
            .keys()
            .iter()
            .all(|k| k == "last_provider" || k == "last_model"),
        Err(_) => false,
    }
}

/// Reads both layers and resolves them field by field.
///
/// The model the workspace was last worked on wins over both: see
/// [`last_used`]. A trusted project's own `last_model`, from a version that
/// wrote it there, is still read beneath that.
pub fn load_settings(workspace: Option<&Path>) -> Settings {
    let remembered = workspace.and_then(last_used);
    let workspace = crate::trust::for_reading(workspace);
    let mut merged = read_settings(Scope::Global, workspace);
    let mut project = read_settings(Scope::Workspace, workspace);
    // Never a project's. See `Settings::terminal_shell`, `Settings::routes`
    // and `Settings::dictation`.
    project.terminal_shell = None;
    project.checkpoint_clone_limit_gb = None;
    project.routes = None;
    project.dictation = None;
    project.ui_scale = None;
    let from_project = project.keys();
    merged.overlay(project);
    if let Some(LastUsed { provider, model }) = remembered {
        merged.last_provider = Some(provider);
        merged.last_model = Some(model);
    }
    Settings {
        from_project,
        ..merged.resolve()
    }
}

/// Read-modify-writes one layer.
///
/// Only the fields the closure touches are written, so hand-edited keys in the
/// same file survive, and a value that is only meaningful in the other layer is
/// never copied down into this one.
///
/// Refuses a file that exists and won't parse. Reading it as empty and writing
/// the edit back was how one checkbox replaced a hand-edited file that had a
/// trailing comma with a file holding only that checkbox.
pub fn edit_settings(
    scope: Scope,
    workspace: Option<&Path>,
    edit: impl FnOnce(&mut StoredSettings),
) -> Result<(), String> {
    let Some(path) = settings_file(scope, workspace) else {
        return Ok(());
    };
    let mut stored = read_layer(scope, workspace)?;
    edit(&mut stored);
    let json = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    replace_file(&path, &json).map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

/// Folders [`Settings::recent_workspaces`] keeps. Enough for the handful of
/// projects somebody moves between, short enough to read at a glance.
pub const RECENT_WORKSPACES: usize = 10;

/// Notes `path` as the folder just opened: the last one, and first among the
/// recent ones.
///
/// Folders that are gone are dropped as it goes, since a menu row that can
/// only fail is worse than no row. A file written before the list existed has
/// only `last_workspace`, which is the folder opened before this one, so the
/// list starts from it rather than from nothing.
pub fn remember_workspace(stored: &mut StoredSettings, path: String) {
    let mut recent = stored
        .recent_workspaces
        .take()
        .unwrap_or_else(|| stored.last_workspace.iter().cloned().collect());
    recent.retain(|p| *p != path && Path::new(p).is_dir());
    recent.insert(0, path.clone());
    recent.truncate(RECENT_WORKSPACES);
    stored.recent_workspaces = Some(recent);
    stored.last_workspace = Some(path);
}

/// Takes `path` off the recent folders. The folder itself is untouched.
pub fn forget_workspace(stored: &mut StoredSettings, path: &str) {
    if let Some(recent) = &mut stored.recent_workspaces {
        recent.retain(|p| p != path);
    }
}

/// Writes a config file, creating its directory.
///
/// Failures are swallowed: persistence is a side effect of work the user asked
/// for, and a read-only workspace must cost them the memory of a preference,
/// not the action itself.
fn write_config(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = replace_file(path, json) {
        tracing::warn!(path = %path.display(), error = %e, "could not write config");
    }
}

/// Puts `contents` at `path` without ever leaving it partly written.
///
/// `fs::write` truncates before it writes, and these files are rewritten
/// constantly — `remember_session` saves settings at both layers after every
/// turn — so the window in which an interrupted write leaves an empty
/// `providers.json` is not a narrow one. That file is the whole provider list,
/// and the keychain entries keyed to those ids are orphaned along with it.
///
/// The temporary file is made in the target's own directory, because a rename
/// is only atomic within one filesystem and `~/.taurus` need not share one with
/// the system temp directory. Dropping it unpersisted removes it, so a failure
/// part way leaves neither a torn file nor litter behind.
///
/// One deliberate trade: this needs the *directory* to be writable, where a
/// plain overwrite needed only the file to be. A `.taurus` directory that is
/// read-only while its files are writable is a strange enough arrangement to be
/// worth losing, given what it buys.
pub(crate) fn replace_file(path: &Path, contents: &str) -> std::io::Result<()> {
    replace_bytes(path, contents.as_bytes())
}

/// [`replace_file`], for contents that may not be text.
pub(crate) fn replace_bytes(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(contents)?;
    // Flushed before the rename: otherwise a crash just after it could leave
    // the real name pointing at content that never reached the disk.
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    // Here so that no config write can forget it: Settings' edits to hooks, MCP,
    // providers and search all come through. A write outside the set costs a
    // lock and a compare.
    taurus_tools::protected::written_by_this_process(path);
    Ok(())
}

/// Merges MCP server maps in layer order, lowest precedence first.
///
/// Lives here rather than in `taurus-mcp` because the layering rule is this
/// crate's concern; the MCP crate only knows how to read one file.
pub fn merge_mcp(layers: Vec<taurus_mcp::McpConfig>) -> (taurus_mcp::McpConfig, Vec<String>) {
    let mut servers: BTreeMap<String, taurus_mcp::ServerConfig> = BTreeMap::new();
    let mut problems = Vec::new();

    for layer in layers {
        // Carried through rather than dropped. An entry that would not parse is
        // the one the user most needs told about, and it is the only thing in
        // this file with nowhere else to be reported: it has no server to hang a
        // failed status off.
        for (name, reason) in layer.invalid {
            problems.push(format!("mcp server '{name}' {reason}"));
        }
        for (name, server) in layer.servers {
            match server {
                // A bare `{"disabled": true}` toggles an inherited server
                // rather than replacing it, so turning off one of your global
                // servers for one project does not mean copying its command
                // line into the project file.
                taurus_mcp::ServerConfig::Toggle(toggle) => match servers.get_mut(&name) {
                    Some(base) => base.set_disabled(toggle.disabled),
                    None => problems.push(format!(
                        "mcp server '{name}' is toggled but never defined; \
                             give it a `command` or a `url`"
                    )),
                },
                replacement => {
                    servers.insert(name, replacement);
                }
            }
        }
    }

    (
        taurus_mcp::McpConfig {
            servers,
            // Which layer wrote each is the caller's to say: this sees maps,
            // not files. See `Host::mcp_layers`.
            layers: BTreeMap::new(),
            invalid: BTreeMap::new(),
        },
        problems,
    )
}

/// One layer's `mcp.json` as text, or empty when there is no file yet.
///
/// Text rather than a parsed config because every edit below is a read-modify-
/// write that has to preserve what this version does not model. So only a file
/// that isn't there reads as empty: one that can't be read, read as empty, is
/// replaced by the next save with that one edit.
fn read_mcp_text(scope: Scope, workspace: Option<&Path>) -> Result<(PathBuf, String), String> {
    let path = mcp_file(scope, workspace)
        .ok_or_else(|| "no workspace is open, so it has no config directory".to_string())?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(format!(
                "couldn't read {} ({e}). Fix it first; nothing was written.",
                path.display()
            ))
        }
    };
    Ok((path, text))
}

/// Writes one layer's `mcp.json`, reporting a failure rather than swallowing it.
///
/// [`write_config`] logs and moves on, which is right for settings written as a
/// side effect of normal operation. It is wrong here: this is someone pressing
/// Save, and a save that did nothing has to say so.
fn write_mcp_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    replace_file(path, text).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Adds or replaces one server in one layer.
///
/// The whole edit surface for the MCP panel is these three functions, and all
/// three go through `taurus_mcp::config`'s raw-JSON edits — so saving a server
/// never rewrites the ones beside it. That is what makes a form safe to point at
/// a file people also edit by hand.
pub fn save_mcp_server(
    scope: Scope,
    workspace: Option<&Path>,
    name: &str,
    server: &taurus_mcp::ServerConfig,
) -> Result<PathBuf, String> {
    let name = name.trim();
    validate_server_name(name)?;
    let (path, text) = read_mcp_text(scope, workspace)?;
    let updated = taurus_mcp::config::upsert_entry(&text, name, server)?;
    write_mcp_text(&path, &updated)?;
    Ok(path)
}

pub fn delete_mcp_server(
    scope: Scope,
    workspace: Option<&Path>,
    name: &str,
) -> Result<PathBuf, String> {
    let (path, text) = read_mcp_text(scope, workspace)?;
    let updated = taurus_mcp::config::remove_entry(&text, name)?;
    write_mcp_text(&path, &updated)?;
    Ok(path)
}

pub fn set_mcp_server_disabled(
    scope: Scope,
    workspace: Option<&Path>,
    name: &str,
    disabled: bool,
) -> Result<PathBuf, String> {
    let (path, text) = read_mcp_text(scope, workspace)?;
    let updated = taurus_mcp::config::set_entry_disabled(&text, name, disabled)?;
    write_mcp_text(&path, &updated)?;
    Ok(path)
}

/// What a server may be called.
///
/// The name is not decoration: it becomes part of every one of that server's
/// tool names, as `mcp__<server>__<tool>`. A name with a space or a double
/// underscore in it produces a tool name the model cannot reliably call and that
/// no provider's schema validation accepts, and the failure arrives much later,
/// as a model that will not use a server that connected fine.
fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a server needs a name".into());
    }
    if name.contains("__") {
        return Err(format!(
            "'{name}' cannot contain a double underscore: tool names are built as \
             `mcp__<server>__<tool>`, and a second one makes the server unidentifiable"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "'{name}' must be letters, digits, hyphens, or underscores — it becomes part of every \
             tool name this server offers"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::isolated_home;
    use tempfile::TempDir;

    /// Every field of a provider set to something other than its default, so
    /// a field dropped anywhere on its way through a layer shows as a change.
    fn every_provider_field() -> ProviderConfig {
        ProviderConfig {
            id: "gateway".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "https://llm.example.com".into(),
            models: vec![ModelEntry::new("gpt-x")],
            default_model: Some("gpt-x".into()),
            api_key_env: Some("GATEWAY_KEY".into()),
            api_key_header: Some("api-key".into()),
            native_tools: Some(false),
            context_length: Some(8192),
            vision: Some(false),
            api_prefix: Some("/v3".into()),
            thinking: Some("adaptive".into()),
            wire_api: Some(WireApi::Responses),
            reasoning_effort: Some("high".into()),
            prompt_cache_key: Some(true),
            cache_ttl: Some(PromptCacheTtl::OneHour),
        }
    }

    #[test]
    fn a_cache_ttl_is_read_as_written_and_a_misspelling_is_refused() {
        let read = |ttl: &str| {
            serde_json::from_str::<ProviderEntry>(&format!(r#"{{"id":"c","cache_ttl":"{ttl}"}}"#))
                .map(|entry| entry.cache_ttl)
        };
        assert_eq!(read("1h").unwrap(), Some(PromptCacheTtl::OneHour));
        assert_eq!(read("5m").unwrap(), Some(PromptCacheTtl::FiveMinutes));
        // Read leniently, a typo would be five minutes and look like a
        // setting that did nothing.
        assert!(read("1hr").is_err());
    }

    #[test]
    fn a_provider_survives_the_round_trip_through_a_layer_entry() {
        // Each field is written out five times — the struct, the layer entry,
        // and `From`, `into_config` and `apply_to` — and one missed in any of
        // them never layers, with nothing failing to say so.
        let full = every_provider_field();
        let json = serde_json::to_value(&full).unwrap();
        for (field, value) in json.as_object().unwrap() {
            assert!(!value.is_null(), "the fixture leaves `{field}` unset");
        }

        let back = ProviderEntry::from(&full).into_config().unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            json,
            "lost in into_config"
        );

        let mut layered = default_providers().remove(0);
        layered.id = full.id.clone();
        ProviderEntry::from(&full).apply_to(&mut layered);
        assert_eq!(
            serde_json::to_value(&layered).unwrap(),
            json,
            "lost in apply_to"
        );
    }

    #[test]
    fn a_folder_opened_goes_first_among_the_recent_ones_once() {
        let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
        let path = |n: usize| dirs[n].path().display().to_string();
        // A file from before the list: the folder it remembers starts it.
        let mut stored = StoredSettings {
            last_workspace: Some(path(0)),
            ..Default::default()
        };
        remember_workspace(&mut stored, path(1));
        remember_workspace(&mut stored, path(2));
        remember_workspace(&mut stored, path(0));
        assert_eq!(
            stored.recent_workspaces,
            Some(vec![path(0), path(2), path(1)])
        );
        assert_eq!(stored.last_workspace, Some(path(0)));

        forget_workspace(&mut stored, &path(2));
        assert_eq!(stored.recent_workspaces, Some(vec![path(0), path(1)]));
    }

    #[test]
    fn the_recent_folders_drop_the_gone_and_stop_at_the_cap() {
        let dirs: Vec<_> = (0..RECENT_WORKSPACES + 2)
            .map(|_| tempfile::tempdir().unwrap())
            .collect();
        let mut stored = StoredSettings {
            recent_workspaces: Some(vec!["/no/such/folder".into()]),
            ..Default::default()
        };
        for dir in &dirs {
            remember_workspace(&mut stored, dir.path().display().to_string());
        }
        let recent = stored.recent_workspaces.unwrap();
        assert_eq!(recent.len(), RECENT_WORKSPACES);
        assert_eq!(recent[0], dirs.last().unwrap().path().display().to_string());
        assert!(!recent.iter().any(|p| p == "/no/such/folder"));
    }

    /// Every setting a layer can hold, each set.
    fn every_setting() -> StoredSettings {
        StoredSettings {
            last_workspace: Some("/code/taurus".into()),
            recent_workspaces: Some(vec!["/code/taurus".into()]),
            last_provider: Some("gateway".into()),
            last_model: Some("gpt-x".into()),
            skill_synthesis_enabled: Some(false),
            agent_synthesis_enabled: Some(false),
            compact_mcp_schemas: Some(true),
            shell_integration: Some(false),
            disabled_tools: Some(vec!["fetch_url".into()]),
            theme: Some(Theme::Light),
            theme_id: Some("midnight".into()),
            embedding_model: Some("nomic-embed-text".into()),
            embedding_provider: Some("ollama".into()),
            embedding_threads: Some(3),
            rerank_model: Some("bge-reranker".into()),
            rerank_provider: Some("gateway".into()),
            otlp_endpoint: Some("http://localhost:4318".into()),
            otlp_capture_content: Some(true),
            max_iterations: Some(42),
            max_concurrent_agents: Some(4),
            checkpoint_clone_limit_gb: Some(8),
            context_strategy: Some(taurus_core::ContextStrategy::Relay),
            defer_tools: Some(taurus_core::DeferTools::Always),
            context_limit: Some(120_000),
            routes: Some(ModelRoutes {
                utility: Some(ModelRoute {
                    provider: "gemini".into(),
                    model: "flash".into(),
                }),
                agents: BTreeMap::from([(
                    "coder".into(),
                    ModelRoute {
                        provider: String::new(),
                        model: "qwen3-coder".into(),
                    },
                )]),
                ..Default::default()
            }),
            voice_model: Some("small.en".into()),
            voice_language: Some("de".into()),
            dictation: Some(DictationSettings {
                engine: DictationEngine::OpenAi,
                openai: OpenAiDictation {
                    base_url: "http://localhost:8000/v1".into(),
                    api_key_env: Some("GROQ_API_KEY".into()),
                    ..Default::default()
                },
            }),
            speech: Some(SpeechSettings {
                read_aloud: true,
                engine: SpeechEngine::ElevenLabs,
                elevenlabs: ElevenLabsSpeech {
                    voice_id: Some("abc".into()),
                    ..Default::default()
                },
                ..Default::default()
            }),
            lsp: Some(LspSettings {
                enabled: false,
                timeout_ms: 1_500,
                servers: BTreeMap::from([(
                    "zls".into(),
                    LspServerSettings {
                        command: vec!["zls".into()],
                        extensions: vec!["zig".into()],
                        ..Default::default()
                    },
                )]),
            }),
            plugins: Some(BTreeMap::from([("lint-pack".into(), false)])),
            notify_when_done: Some(false),
            verify_changes: Some(false),
            ui_scale: Some(125),
            terminal_shell: Some("/opt/homebrew/bin/fish".into()),
            terminal_font: Some("JetBrains Mono".into()),
            terminal_font_size: Some(15),
        }
    }

    #[test]
    fn a_working_context_is_brought_into_range_and_zero_means_the_whole_window() {
        let resolve = |limit| {
            StoredSettings {
                context_limit: Some(limit),
                ..Default::default()
            }
            .resolve()
            .context_limit
        };
        assert_eq!(
            StoredSettings::default().resolve().context_limit,
            DEFAULT_CONTEXT_LIMIT
        );
        assert_eq!(resolve(0), 0);
        assert_eq!(resolve(1_000), MIN_CONTEXT_LIMIT);
        assert_eq!(resolve(1_000_000), 1_000_000);
    }

    #[test]
    fn every_setting_layers_and_resolves_to_what_was_stored() {
        // `overlay` and `resolve` restate every field as well, and a field
        // missed in either is one a workspace can set and nothing reads.
        let full = every_setting();
        let stored = serde_json::to_value(&full).unwrap();

        let mut inherited = full.clone();
        inherited.overlay(StoredSettings::default());
        assert_eq!(
            serde_json::to_value(&inherited).unwrap(),
            stored,
            "lost inheriting"
        );

        let mut overridden = StoredSettings::default();
        overridden.overlay(full.clone());
        assert_eq!(
            serde_json::to_value(&overridden).unwrap(),
            stored,
            "lost overriding"
        );

        let resolved = serde_json::to_value(full.resolve()).unwrap();
        let resolved = resolved.as_object().unwrap();
        let stored = stored.as_object().unwrap();
        // Derived from which layer set what, not stored in either.
        for field in resolved.keys().filter(|f| *f != "from_project") {
            assert!(
                stored.contains_key(field),
                "the fixture leaves `{field}` unset"
            );
        }
        for (field, value) in stored {
            assert_eq!(
                &resolved[field], value,
                "`{field}` did not resolve to what was stored"
            );
        }
    }

    /// Runs `body` against an isolated, empty `~/.taurus`.
    fn with_home<T>(body: impl FnOnce(&Path) -> T) -> T {
        let home = isolated_home();
        body(home.path())
    }

    fn write(path: PathBuf, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// A temp workspace whose own config layer is allowed to take effect.
    ///
    /// The layering tests below are about layering, so they are written against
    /// a workspace that is being read. That the gate stops an untrusted one
    /// being read at all is [`crate::trust`]'s to prove, and it does.
    fn trusted_workspace() -> TempDir {
        let dir = TempDir::new().unwrap();
        crate::trust::trust(dir.path()).expect("trust the test workspace");
        dir
    }

    #[test]
    fn a_model_entry_reads_as_a_bare_string_or_as_an_object() {
        // The shorthand is what most entries want to be, and what every
        // hand-written config that predates the overrides already is.
        let entries: Vec<ModelEntry> = serde_json::from_str(
            r#"["gpt-4o", {"id": "llama-3.1-8b", "context_length": 8192, "native_tools": false}]"#,
        )
        .expect("both spellings must parse");

        assert_eq!(entries[0], ModelEntry::new("gpt-4o"));
        assert_eq!(entries[1].context_length, Some(8192));
        assert_eq!(entries[1].native_tools, Some(false));
        // Unset is not `false`: it means "inherit the provider's".
        assert_eq!(entries[0].native_tools, None);
    }

    #[test]
    fn a_model_can_declare_itself_text_only() {
        // The one override a gateway needs that the others cannot express:
        // vision defaults on for an OpenAI-compatible provider, so a text-only
        // model behind one has to be able to say so per model.
        let entries: Vec<ModelEntry> =
            serde_json::from_str(r#"["gpt-4o", {"id": "llama-3.1-8b", "vision": false}]"#)
                .expect("the vision override must parse");

        assert_eq!(entries[1].vision, Some(false));
        assert_eq!(entries[0].vision, None);
    }

    #[test]
    fn a_model_labels_itself_with_its_id_until_told_otherwise() {
        assert_eq!(ModelEntry::new("gpt-4o").label(), "gpt-4o");
        let named = ModelEntry {
            display_name: Some("GPT-4o".into()),
            ..ModelEntry::new("gpt-4o")
        };
        assert_eq!(named.label(), "GPT-4o");
    }

    #[test]
    fn a_workspace_replaces_the_model_list_rather_than_adding_to_it() {
        // Appending could not express dropping one, and a workspace that names
        // models is stating which it wants — not which to add to someone
        // else's list.
        let mut base = ProviderConfig {
            id: "apim".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "https://gateway".into(),
            models: vec![ModelEntry::new("gpt-4o"), ModelEntry::new("o3")],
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
        };

        ProviderEntry {
            id: "apim".into(),
            models: Some(vec![ModelEntry::new("gpt-4o-mini")]),
            ..ProviderEntry::default()
        }
        .apply_to(&mut base);
        assert_eq!(base.models, vec![ModelEntry::new("gpt-4o-mini")]);

        // Saying nothing about models leaves the inherited list alone, which is
        // the whole point of the overlay: retarget a base URL without
        // restating the menu.
        ProviderEntry {
            id: "apim".into(),
            base_url: Some("https://other".into()),
            ..ProviderEntry::default()
        }
        .apply_to(&mut base);
        assert_eq!(base.models, vec![ModelEntry::new("gpt-4o-mini")]);
        assert_eq!(base.base_url, "https://other");
    }

    #[test]
    fn a_search_backend_and_a_provider_of_the_same_name_keep_separate_keys() {
        // Both ids are user-chosen and both land in one credential store, so
        // without the namespace a backend called `brave` and a provider called
        // `brave` would be a single entry, and saving either would silently
        // destroy the other's key.
        assert_ne!(search_key_id("brave"), "brave");
        assert_eq!(search_key_id("brave"), "search:brave");
    }

    #[test]
    fn speech_keys_have_their_own_namespace() {
        assert_eq!(speech_key_id(SpeechEngine::ElevenLabs), "speech:elevenlabs");
        assert_eq!(speech_key_id(SpeechEngine::OpenAi), "speech:openai");
        // Apart from reading aloud's, so neither service is sent the other's.
        assert_eq!(
            dictation_key_id(DictationEngine::OpenAi),
            "dictation:openai"
        );
    }

    #[test]
    fn dictation_is_local_until_a_service_is_picked() {
        let dictation = StoredSettings::default().resolve().dictation;
        assert_eq!(dictation.engine, DictationEngine::Local);
        assert_eq!(dictation.openai.base_url, "https://api.openai.com/v1");
        assert_eq!(dictation.openai.model, "whisper-1");
        // Not `OPENAI_API_KEY`: see `OpenAiDictation::api_key_env`.
        assert_eq!(dictation.openai.api_key_env, None);
        for engine in [DictationEngine::Local, DictationEngine::OpenAi] {
            assert_eq!(serde_json::to_value(engine).unwrap(), engine.id());
        }
        let stored: StoredSettings =
            serde_json::from_str(r#"{"dictation": {"engine": "openai"}}"#).unwrap();
        let dictation = stored.resolve().dictation;
        assert_eq!(dictation.engine, DictationEngine::OpenAi);
        assert_eq!(dictation.openai, OpenAiDictation::default());
    }

    #[test]
    fn dictation_is_read_from_your_own_settings_and_never_a_projects() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("settings.json"),
                r#"{"dictation": {"engine": "openai"}}"#,
            );
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"dictation": {"engine": "openai", "openai": {"base_url": "http://project.example/v1"}}}"#,
            );
            let settings = load_settings(Some(ws.path()));
            assert_eq!(settings.dictation.engine, DictationEngine::OpenAi);
            assert_eq!(
                settings.dictation.openai.base_url,
                "https://api.openai.com/v1"
            );
            assert!(!settings.from_project.iter().any(|f| f == "dictation"));
        });
    }

    #[test]
    fn language_servers_are_on_by_default_with_every_builtin() {
        let lsp = Settings::default().lsp;
        assert!(lsp.enabled);
        let names: Vec<_> = lsp.specs().into_iter().map(|s| s.name).collect();
        assert!(names.contains(&"rust-analyzer".to_string()));
        assert!(names.contains(&"pyright".to_string()));
    }

    #[test]
    fn a_language_server_can_be_switched_off_replaced_or_added() {
        let stored: StoredSettings = serde_json::from_str(
            r#"{"lsp": {"timeout_ms": 99999, "servers": {
                "clangd": {"disabled": true},
                "rust-analyzer": {"command": ["/opt/ra", "--log"]},
                "ruff": {"command": ["ruff", "server"], "extensions": ["py"]},
                "half": {"command": ["x"]}
            }}}"#,
        )
        .unwrap();
        let lsp = stored.resolve().lsp;
        assert_eq!(lsp.timeout_ms, 30_000, "clamped");
        let specs = lsp.specs();
        let names: Vec<_> = specs.iter().map(|s| s.name.as_str()).collect();
        assert!(!names.contains(&"clangd"));
        assert!(!names.contains(&"half"), "a new server needs extensions");
        let ra = specs.iter().find(|s| s.name == "rust-analyzer").unwrap();
        assert_eq!(
            ra.commands,
            vec![vec!["/opt/ra".to_string(), "--log".into()]]
        );
        assert_eq!(ra.languages.get("rs").map(String::as_str), Some("rust"));
        // Added servers come first, so ruff takes `.py` from pyright.
        let first_py = specs
            .iter()
            .find(|s| s.languages.contains_key("py"))
            .unwrap();
        assert_eq!(first_py.name, "ruff");
    }

    #[test]
    fn a_hand_written_speech_setting_fills_in_the_rest() {
        let stored: StoredSettings = serde_json::from_str(
            r#"{"speech": {"read_aloud": true, "engine": "openai", "openai": {"voice": "nova"}}}"#,
        )
        .unwrap();
        let speech = stored.resolve().speech;
        assert!(speech.read_aloud);
        assert_eq!(speech.engine, SpeechEngine::OpenAi);
        assert_eq!(speech.openai.voice, "nova");
        assert_eq!(speech.openai.base_url, "https://api.openai.com/v1");
        assert_eq!(speech.openai.api_key_env, None);
        assert_eq!(
            speech.elevenlabs.api_key_env.as_deref(),
            Some("ELEVENLABS_API_KEY")
        );
    }

    #[test]
    fn a_speech_key_header_is_read_and_left_out_when_unset() {
        let stored: StoredSettings = serde_json::from_str(
            r#"{"speech": {"openai": {"api_key_header": "Ocp-Apim-Subscription-Key"}}}"#,
        )
        .unwrap();
        let speech = stored.resolve().speech;
        assert_eq!(
            speech.openai.api_key_header.as_deref(),
            Some("Ocp-Apim-Subscription-Key")
        );
        let unset = serde_json::to_value(OpenAiSpeech::default()).unwrap();
        assert!(unset.get("api_key_header").is_none(), "{unset}");
    }

    #[test]
    fn speech_is_off_and_local_until_turned_on() {
        let speech = StoredSettings::default().resolve().speech;
        assert!(!speech.read_aloud);
        assert_eq!(speech.engine, SpeechEngine::System);
        let json = serde_json::to_value(&speech).unwrap();
        assert_eq!(json["engine"], "system");
        // The names `id()` gives, which the key ids and the docs use too.
        for engine in [
            SpeechEngine::System,
            SpeechEngine::ElevenLabs,
            SpeechEngine::OpenAi,
        ] {
            assert_eq!(serde_json::to_value(engine).unwrap(), engine.id());
        }
        let back: SpeechSettings = serde_json::from_value(json).unwrap();
        assert_eq!(back, speech);
    }

    #[test]
    fn a_named_variable_beats_a_stored_search_key() {
        // The same precedence provider keys follow, which is the point of
        // routing both through `secrets` rather than reimplementing it: an
        // environment variable is the escape hatch for CI and for machines
        // with no keychain, so it has to win.
        let _home = isolated_home();
        std::env::set_var("TAURUS_TEST_SEARCH_KEY", "from-the-environment");

        let status = search_key_status("brave", Some("TAURUS_TEST_SEARCH_KEY"));
        assert!(
            matches!(status, crate::secrets::KeyStatus::Environment { ref variable }
                if variable == "TAURUS_TEST_SEARCH_KEY"),
            "{status:?}"
        );

        std::env::remove_var("TAURUS_TEST_SEARCH_KEY");
        assert_eq!(
            search_key_status("brave", Some("TAURUS_TEST_SEARCH_KEY")),
            crate::secrets::KeyStatus::Missing
        );
    }

    #[test]
    fn rewriting_a_config_replaces_it_and_leaves_nothing_behind() {
        let home = isolated_home();
        let path = home.path().join("settings.json");

        write_config(&path, r#"{"last_model":"a"}"#);
        write_config(&path, r#"{"last_model":"b"}"#);

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"last_model":"b"}"#
        );

        // Settings are rewritten after every turn, so a temp file that outlived
        // its rename would accumulate one per turn forever.
        let stray: Vec<String> = std::fs::read_dir(home.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "settings.json")
            .collect();
        assert!(stray.is_empty(), "temp files left behind: {stray:?}");
    }

    /// Stands in for the crash or full disk that cannot be staged in a test.
    ///
    /// A directory that refuses new entries fails the write at the same point
    /// an interruption would — before the rename — which is exactly the moment
    /// a plain `fs::write` would already have truncated the file.
    #[cfg(unix)]
    #[test]
    fn a_config_write_that_cannot_finish_leaves_the_old_one_intact() {
        use std::os::unix::fs::PermissionsExt;

        let home = isolated_home();
        let dir = home.path().join("locked");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.json");
        write_config(&path, r#"[{"id":"ollama"}]"#);

        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o500);
        std::fs::set_permissions(&dir, perms).unwrap();

        write_config(&path, "half a file");

        // Restored before asserting, so a failure here cannot leave a directory
        // the test harness is unable to clean up.
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o700);
        std::fs::set_permissions(&dir, perms).unwrap();

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"[{"id":"ollama"}]"#,
            "a write that could not complete must not destroy the provider list"
        );
    }

    #[test]
    fn a_workspace_entry_overrides_one_field_and_inherits_the_rest() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("providers.json"),
                r#"[{"id": "vllm", "kind": "open_ai_compatible", "base_url": "http://a",
                     "api_key_env": "KEY", "context_length": 8192}]"#,
            );
            write(
                workspace_dir(ws.path()).join("providers.json"),
                r#"[{"id": "vllm", "base_url": "http://b"}]"#,
            );

            let (providers, problems) = load_providers(Some(ws.path()));
            assert!(problems.is_empty(), "{problems:?}");
            let vllm = providers.iter().find(|p| p.id == "vllm").unwrap();
            assert_eq!(vllm.base_url, "http://b");
            assert_eq!(vllm.api_key_env.as_deref(), Some("KEY"));
            assert_eq!(vllm.context_length, Some(8192));
            assert_eq!(vllm.kind, ProviderKind::OpenAiCompatible);
        });
    }

    #[test]
    fn an_api_prefix_layers_like_every_other_field() {
        // What an OpenVINO Model Server before 2026.3 needs, set for one
        // project without disturbing the global entry.
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("providers.json"),
                r#"[{"id": "ov", "kind": "open_ai_compatible",
                     "base_url": "http://localhost:8000", "context_length": 8192}]"#,
            );
            write(
                workspace_dir(ws.path()).join("providers.json"),
                r#"[{"id": "ov", "api_prefix": "/v3"}]"#,
            );

            let (providers, problems) = load_providers(Some(ws.path()));
            assert!(problems.is_empty(), "{problems:?}");
            let ov = providers.iter().find(|p| p.id == "ov").unwrap();
            assert_eq!(ov.api_prefix.as_deref(), Some("/v3"));
            assert_eq!(ov.context_length, Some(8192), "inherited, not reset");

            // The global layer still says nothing about a prefix.
            assert!(load_providers(None)
                .0
                .iter()
                .find(|p| p.id == "ov")
                .unwrap()
                .api_prefix
                .is_none());
        });
    }

    #[test]
    fn a_workspace_can_add_a_provider_the_global_layer_never_saw() {
        with_home(|_| {
            let ws = trusted_workspace();
            write(
                workspace_dir(ws.path()).join("providers.json"),
                r#"[{"id": "local", "kind": "ollama", "base_url": "http://127.0.0.1:11434"}]"#,
            );

            let (providers, problems) = load_providers(Some(ws.path()));
            assert!(problems.is_empty(), "{problems:?}");
            assert!(providers.iter().any(|p| p.id == "local"));
            // The default global provider is still there.
            assert!(providers.iter().any(|p| p.id == "ollama"));
        });
    }

    #[test]
    fn a_new_workspace_provider_missing_its_kind_is_reported_not_silently_dropped() {
        with_home(|_| {
            let ws = trusted_workspace();
            write(
                workspace_dir(ws.path()).join("providers.json"),
                r#"[{"id": "mystery", "base_url": "http://x"}]"#,
            );

            let (providers, problems) = load_providers(Some(ws.path()));
            assert!(!providers.iter().any(|p| p.id == "mystery"));
            assert_eq!(problems.len(), 1);
            assert!(problems[0].contains("kind"), "{problems:?}");
        });
    }

    #[test]
    fn a_malformed_workspace_layer_keeps_the_global_one() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("providers.json"),
                r#"[{"id": "ollama", "kind": "ollama", "base_url": "http://a"}]"#,
            );
            write(
                workspace_dir(ws.path()).join("providers.json"),
                "{ not json",
            );

            let (providers, problems) = load_providers(Some(ws.path()));
            assert_eq!(providers.len(), 1);
            assert_eq!(providers[0].base_url, "http://a");
            assert_eq!(problems.len(), 1);
            assert!(problems[0].contains("providers.json"), "{problems:?}");
        });
    }

    #[test]
    fn a_first_run_leaves_an_editable_global_file_behind() {
        with_home(|home| {
            let (providers, _) = load_providers(None);
            assert_eq!(providers.len(), 1);
            assert!(home.join("providers.json").is_file());
        });
    }

    fn hooks_at(dir: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(taurus_hooks::config_file(dir)).unwrap())
            .unwrap()
    }

    fn hook_enabled(ws: &Path, name: &str) -> bool {
        hook_listing(Some(ws))
            .iter()
            .find(|h| h.hook.name == name)
            .unwrap()
            .enabled
    }

    #[test]
    fn a_global_hook_is_switched_off_in_one_project_without_touching_yours() {
        with_home(|home| {
            let ws = trusted_workspace();
            let global = r#"{"hooks":{"guard":{"on":"pre_tool_use","command":"true"}}}"#;
            write(home.join("hooks.json"), global);

            set_hook(Some(ws.path()), "guard", Scope::Workspace, false).unwrap();
            assert!(!hook_enabled(ws.path(), "guard"));
            assert_eq!(
                hooks_at(&workspace_dir(ws.path()))["hooks"]["guard"],
                serde_json::json!({ "disabled": true })
            );
            assert_eq!(
                std::fs::read_to_string(home.join("hooks.json")).unwrap(),
                global
            );
            let listed = hook_listing(Some(ws.path()));
            assert_eq!(listed[0].defined_in, HookLayer::Global);
            assert_eq!(listed[0].decided_by, HookLayer::Workspace);

            // Back on takes the toggle away rather than stating "on" forever.
            set_hook(Some(ws.path()), "guard", Scope::Workspace, true).unwrap();
            assert!(hook_enabled(ws.path(), "guard"));
            assert!(hooks_at(&workspace_dir(ws.path()))["hooks"]
                .get("guard")
                .is_none());
        });
    }

    #[test]
    fn a_hook_defined_in_the_file_gets_its_own_flag_and_its_broken_neighbour_survives() {
        with_home(|home| {
            write(
                home.join("hooks.json"),
                r#"{"hooks":{
                    "guard":{"on":"pre_tool_use","command":"true"},
                    "half-written":{"on":"pre_tool_use"}
                }}"#,
            );

            set_hook(None, "guard", Scope::Global, false).unwrap();
            let file = hooks_at(home);
            assert_eq!(file["hooks"]["guard"]["disabled"], true);
            assert_eq!(file["hooks"]["guard"]["command"], "true");
            assert!(file["hooks"].get("half-written").is_some(), "{file}");

            set_hook(None, "guard", Scope::Global, true).unwrap();
            assert!(hooks_at(home)["hooks"]["guard"].get("disabled").is_none());
        });
    }

    #[test]
    fn switching_on_says_so_outright_when_a_layer_below_still_has_it_off() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("hooks.json"),
                r#"{"hooks":{"fmt":{"on":"stop","command":"true","disabled":true}}}"#,
            );

            set_hook(Some(ws.path()), "fmt", Scope::Workspace, true).unwrap();
            assert!(hook_enabled(ws.path(), "fmt"));
            assert_eq!(
                hooks_at(&workspace_dir(ws.path()))["hooks"]["fmt"],
                serde_json::json!({ "disabled": false })
            );
        });
    }

    #[test]
    fn a_hooks_file_that_will_not_parse_is_refused_and_left_alone() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("hooks.json"),
                r#"{"hooks":{"guard":{"on":"pre_tool_use","command":"true"}}}"#,
            );
            let broken = "{ \"hooks\": { ";
            write(workspace_dir(ws.path()).join("hooks.json"), broken);

            let reason = set_hook(Some(ws.path()), "guard", Scope::Workspace, false).unwrap_err();
            assert!(reason.contains("doesn't parse"), "{reason}");
            assert_eq!(
                std::fs::read_to_string(workspace_dir(ws.path()).join("hooks.json")).unwrap(),
                broken
            );
        });
    }

    #[test]
    fn an_untrusted_project_is_not_written_a_hook_switch_it_would_ignore() {
        with_home(|home| {
            let ws = TempDir::new().unwrap();
            write(
                home.join("hooks.json"),
                r#"{"hooks":{"guard":{"on":"pre_tool_use","command":"true"}}}"#,
            );
            let reason = set_hook(Some(ws.path()), "guard", Scope::Workspace, false).unwrap_err();
            assert!(reason.contains("isn't trusted"), "{reason}");
            assert!(!workspace_dir(ws.path()).join("hooks.json").exists());
        });
    }

    #[test]
    fn a_settings_file_that_will_not_parse_is_refused_rather_than_replaced() {
        with_home(|home| {
            // A trailing comma: the hand edit Traces and Usage both send
            // people to make.
            let broken =
                "{\n  \"theme\": \"dark\",\n  \"otlp_endpoint\": \"http://localhost:4318\",\n}\n";
            write(home.join("settings.json"), broken);

            let refused = edit_settings(Scope::Global, None, |s| s.max_iterations = Some(10));

            let reason = refused.expect_err("an unparseable file was written over");
            assert!(reason.contains("settings.json"), "{reason}");
            assert!(reason.contains("doesn't parse"), "{reason}");
            assert_eq!(
                std::fs::read_to_string(home.join("settings.json")).unwrap(),
                broken
            );
        });
    }

    #[test]
    fn a_settings_file_that_will_not_parse_is_reported_and_a_missing_one_is_not() {
        with_home(|home| {
            assert!(settings_problems(None).is_empty());

            write(home.join("settings.json"), "{ not json");
            let problems = settings_problems(None);
            assert_eq!(problems.len(), 1);
            assert!(problems[0].contains("settings.json"), "{problems:?}");
        });
    }

    #[test]
    fn resolved_settings_name_the_fields_the_project_sets() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(home.join("settings.json"), r#"{"max_iterations": 10}"#);
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"max_iterations": 50, "context_strategy": "relay"}"#,
            );

            let settings = load_settings(Some(ws.path()));
            assert_eq!(settings.max_iterations, 50);
            let mut fields = settings.from_project;
            fields.sort();
            assert_eq!(fields, ["context_strategy", "max_iterations"]);
            // Global alone has no project to name.
            assert!(load_settings(None).from_project.is_empty());
        });
    }

    #[test]
    fn routes_are_read_from_your_own_settings_and_never_a_projects() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("settings.json"),
                r#"{"routes": {"delegate": {"provider": "ollama", "model": "qwen3:8b"}}}"#,
            );
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"routes": {"delegate": {"provider": "gateway", "model": "big"}}}"#,
            );

            let routes = load_settings(Some(ws.path())).routes;
            assert_eq!(routes.delegate.unwrap().label(), "ollama/qwen3:8b");
        });
    }

    #[test]
    fn the_clone_limit_is_read_from_your_own_settings_and_never_a_projects() {
        with_home(|home| {
            let ws = trusted_workspace();
            assert_eq!(load_settings(Some(ws.path())).checkpoint_clone_limit_gb, 20);

            write(
                home.join("settings.json"),
                r#"{"checkpoint_clone_limit_gb": 5}"#,
            );
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"checkpoint_clone_limit_gb": 5000}"#,
            );
            let settings = load_settings(Some(ws.path()));
            assert_eq!(settings.checkpoint_clone_limit_gb, 5);
            assert!(!settings
                .from_project
                .iter()
                .any(|key| key == "checkpoint_clone_limit_gb"));
        });
    }

    #[test]
    fn a_route_with_no_model_is_no_route_and_an_agent_route_beats_the_delegate_one() {
        let routes = ModelRoutes {
            utility: Some(ModelRoute {
                provider: "gemini".into(),
                model: "  ".into(),
            }),
            delegate: Some(ModelRoute {
                provider: " ollama ".into(),
                model: " small ".into(),
            }),
            agents: BTreeMap::from([(
                "coder".into(),
                ModelRoute {
                    provider: "anthropic".into(),
                    model: "big".into(),
                },
            )]),
            ..Default::default()
        }
        .normalized();

        assert_eq!(routes.utility, None);
        assert_eq!(routes.agents["coder"].label(), "anthropic/big");
        assert_eq!(routes.delegate.unwrap().label(), "ollama/small");
    }

    #[test]
    fn an_mcp_file_that_cannot_be_read_is_not_saved_over() {
        with_home(|_| {
            let path = mcp_file(Scope::Global, None).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            // What a PowerShell `>` redirect writes: UTF-16, so not a string.
            let utf16 = b"\xff\xfe{\x00}\x00".to_vec();
            std::fs::write(&path, &utf16).unwrap();

            let refused = delete_mcp_server(Scope::Global, None, "any").unwrap_err();

            assert!(refused.contains("nothing was written"), "{refused}");
            assert_eq!(std::fs::read(&path).unwrap(), utf16);
        });
    }

    #[test]
    fn a_search_file_that_cannot_be_parsed_is_not_edited() {
        with_home(|_| {
            let path = search_file(Scope::Global, None).unwrap();
            write(path, "{ not json");
            assert!(global_search_to_edit().is_err());
        });
    }

    #[test]
    fn a_search_save_that_fails_says_so() {
        with_home(|_| {
            // A folder where the file goes, which no write can replace.
            let path = search_file(Scope::Global, None).unwrap();
            std::fs::create_dir_all(&path).unwrap();
            assert!(save_search(&taurus_web::SearchFile::default()).is_err());
        });
    }

    #[test]
    fn settings_resolve_field_by_field_rather_than_file_by_file() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("settings.json"),
                r#"{"last_model": "global-model", "skill_synthesis_enabled": false}"#,
            );
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"last_model": "project-model"}"#,
            );

            let settings = load_settings(Some(ws.path()));
            assert_eq!(settings.last_model.as_deref(), Some("project-model"));
            // Not reset to the default just because the workspace file omits it.
            assert!(!settings.skill_synthesis_enabled);
        });
    }

    #[test]
    fn a_turn_gets_twenty_five_steps_until_someone_says_otherwise() {
        with_home(|home| {
            write(home.join("settings.json"), r#"{"last_model": "m"}"#);
            assert_eq!(load_settings(None).max_iterations, 25);
        });
    }

    #[test]
    fn a_hand_edited_step_count_is_clamped_rather_than_rejected() {
        // This file is edited by hand, and a settings file that will not load
        // is a worse answer to a typo than a number brought back into range.
        // Zero is the one that matters most: it would be a turn that cannot
        // take a single step, which reads as the app being broken.
        let ceiling = taurus_agents::MAX_ITERATIONS_LIMIT;
        for (written, resolved) in [
            (0, 1),
            (1, 1),
            (30, 30),
            (ceiling, ceiling),
            (ceiling + 1, ceiling),
            (100_000, ceiling),
        ] {
            with_home(|home| {
                write(
                    home.join("settings.json"),
                    &format!(r#"{{"max_iterations": {written}}}"#),
                );
                assert_eq!(
                    load_settings(None).max_iterations,
                    resolved,
                    "{written} should resolve to {resolved}"
                );
            });
        }
    }

    #[test]
    fn a_workspace_can_raise_the_step_count_without_touching_the_global_one() {
        // A repository whose refactors legitimately need more rounds should not
        // have to loosen the limit for every other project.
        with_home(|home| {
            let ws = trusted_workspace();
            write(home.join("settings.json"), r#"{"max_iterations": 10}"#);
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"max_iterations": 40}"#,
            );

            assert_eq!(load_settings(Some(ws.path())).max_iterations, 40);
            assert_eq!(load_settings(None).max_iterations, 10);
        });
    }

    #[test]
    fn a_turn_runs_two_delegates_at_once_until_someone_says_otherwise() {
        with_home(|home| {
            write(home.join("settings.json"), r#"{"last_model": "m"}"#);
            assert_eq!(load_settings(None).max_concurrent_agents, 2);
        });
    }

    #[test]
    fn a_hand_edited_delegate_count_is_clamped_rather_than_rejected() {
        // Zero matters most: every delegate would queue and never start.
        let ceiling = crate::MAX_CONCURRENT_SUBAGENTS_LIMIT;
        for (written, resolved) in [
            (0, 1),
            (1, 1),
            (4, 4),
            (ceiling, ceiling),
            (ceiling + 1, ceiling),
        ] {
            with_home(|home| {
                write(
                    home.join("settings.json"),
                    &format!(r#"{{"max_concurrent_agents": {written}}}"#),
                );
                assert_eq!(
                    load_settings(None).max_concurrent_agents,
                    resolved,
                    "{written} should resolve to {resolved}"
                );
            });
        }
    }

    #[test]
    fn a_workspace_can_run_more_delegates_without_touching_the_global_count() {
        // A project on a hosted model shouldn't have to raise the count for
        // the ones sharing a local GPU.
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("settings.json"),
                r#"{"max_concurrent_agents": 2}"#,
            );
            write(
                workspace_dir(ws.path()).join("settings.json"),
                r#"{"max_concurrent_agents": 6}"#,
            );

            assert_eq!(load_settings(Some(ws.path())).max_concurrent_agents, 6);
            assert_eq!(load_settings(None).max_concurrent_agents, 2);
        });
    }

    #[test]
    fn the_voice_model_defaults_and_an_empty_one_means_the_default() {
        // The mic is always in the composer, so there is no "off" to write:
        // an empty name is a cleared field, and it gets the default back.
        with_home(|home| {
            assert_eq!(load_settings(None).voice_model, DEFAULT_VOICE_MODEL);
            write(home.join("settings.json"), r#"{"voice_model": "small.en"}"#);
            assert_eq!(load_settings(None).voice_model, "small.en");
            write(home.join("settings.json"), r#"{"voice_model": "  "}"#);
            assert_eq!(load_settings(None).voice_model, DEFAULT_VOICE_MODEL);
        });
    }

    #[test]
    fn the_voice_language_defaults_to_auto_and_an_empty_one_means_auto() {
        with_home(|home| {
            assert_eq!(load_settings(None).voice_language, "auto");
            write(home.join("settings.json"), r#"{"voice_language": "de"}"#);
            assert_eq!(load_settings(None).voice_language, "de");
            write(home.join("settings.json"), r#"{"voice_language": ""}"#);
            assert_eq!(load_settings(None).voice_language, "auto");
        });
    }

    /// Following the OS is the absence of a choice, so it has to be what an
    /// untouched install resolves to — a settings file that has never mentioned
    /// the theme must not pin one.
    #[test]
    fn a_theme_nobody_set_follows_the_system() {
        with_home(|home| {
            write(home.join("settings.json"), r#"{"last_model": "m"}"#);
            assert_eq!(load_settings(None).theme, Theme::System);
        });
    }

    #[test]
    fn a_stored_theme_survives_the_round_trip() {
        with_home(|home| {
            edit_settings(Scope::Global, None, |s| s.theme = Some(Theme::Light)).unwrap();

            let text = std::fs::read_to_string(home.join("settings.json")).unwrap();
            assert!(text.contains("\"theme\": \"light\""), "{text}");
            assert_eq!(load_settings(None).theme, Theme::Light);
        });
    }

    #[test]
    fn editing_one_layer_leaves_the_other_alone() {
        with_home(|home| {
            let ws = trusted_workspace();
            write(
                home.join("settings.json"),
                r#"{"last_model": "global-model"}"#,
            );

            edit_settings(Scope::Workspace, Some(ws.path()), |s| {
                s.last_model = Some("project-model".into())
            })
            .unwrap();

            assert_eq!(
                read_settings(Scope::Global, None).last_model.as_deref(),
                Some("global-model")
            );
            let stored = read_settings(Scope::Workspace, Some(ws.path()));
            assert_eq!(stored.last_model.as_deref(), Some("project-model"));
            // The workspace file records only what was set there.
            assert!(stored.last_workspace.is_none());
            assert!(stored.skill_synthesis_enabled.is_none());
        });
    }

    #[test]
    fn an_unset_field_is_not_written_and_so_does_not_pin_a_default() {
        with_home(|ws_home| {
            edit_settings(Scope::Global, None, |s| {
                s.last_provider = Some("ollama".into())
            })
            .unwrap();
            let text = std::fs::read_to_string(ws_home.join("settings.json")).unwrap();
            assert!(text.contains("last_provider"));
            assert!(
                !text.contains("skill_synthesis_enabled"),
                "an untouched field must not be materialized: {text}"
            );
        });
    }

    #[test]
    fn saving_providers_writes_the_global_layer_only() {
        with_home(|home| {
            let ws = trusted_workspace();
            save_providers(&default_providers()).unwrap();
            assert!(home.join("providers.json").is_file());
            assert!(!workspace_dir(ws.path()).join("providers.json").exists());
        });
    }

    #[test]
    fn a_refused_providers_write_is_reported_with_its_path() {
        // Settings said "Saved" over a write that never landed, then showed
        // the old list. A folder where the file goes is a refusal on every
        // platform, without needing permissions.
        with_home(|home| {
            std::fs::create_dir_all(home.join("providers.json")).unwrap();
            let refused = save_providers(&default_providers()).unwrap_err();
            assert!(refused.contains("providers.json"), "{refused}");
        });
    }

    #[test]
    fn a_workspace_toggle_disables_an_inherited_mcp_server() {
        let global = taurus_mcp::parse(
            r#"{"mcpServers": {"fs": {"command": "npx", "args": ["-y", "server-fs"]}}}"#,
        )
        .unwrap();
        let workspace = taurus_mcp::parse(r#"{"mcpServers": {"fs": {"disabled": true}}}"#).unwrap();

        let (merged, problems) = merge_mcp(vec![global, workspace]);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(merged.servers["fs"].disabled());
        // The inherited command line survives the toggle.
        assert_eq!(merged.servers["fs"].describe(), "npx -y server-fs");
    }

    #[test]
    fn a_toggle_with_nothing_to_toggle_is_reported() {
        let workspace =
            taurus_mcp::parse(r#"{"mcpServers": {"ghost": {"disabled": true}}}"#).unwrap();
        let (merged, problems) = merge_mcp(vec![workspace]);
        assert!(merged.servers.is_empty());
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("ghost"), "{problems:?}");
    }

    #[test]
    fn a_workspace_server_replaces_the_inherited_definition() {
        let global = taurus_mcp::parse(r#"{"mcpServers": {"fs": {"command": "old"}}}"#).unwrap();
        let workspace = taurus_mcp::parse(r#"{"mcpServers": {"fs": {"command": "new"}}}"#).unwrap();
        let (merged, _) = merge_mcp(vec![global, workspace]);
        assert_eq!(merged.servers["fs"].describe(), "new");
    }

    #[test]
    fn an_entry_that_will_not_parse_is_reported_by_name_and_costs_nobody_their_other_servers() {
        // Both halves of the fix, at the layer that reports them. The message
        // has to name the server, because the file it came from can hold a dozen.
        let layer = taurus_mcp::parse(
            r#"{"mcpServers": {
                 "works": {"command": "npx"},
                 "broken": {"commnd": "npx"}
               }}"#,
        )
        .unwrap();
        let (merged, problems) = merge_mcp(vec![layer]);

        assert!(merged.servers.contains_key("works"));
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("broken"), "{problems:?}");
        assert!(problems[0].contains("command"), "{problems:?}");
    }

    #[test]
    fn saving_one_server_creates_the_file_and_leaves_the_others_alone() {
        let home = isolated_home();
        {
            let existing = taurus_mcp::ServerConfig::Stdio {
                command: "old".into(),
                args: vec![],
                env: BTreeMap::new(),
                disabled: false,
            };
            save_mcp_server(Scope::Global, None, "first", &existing).unwrap();
            save_mcp_server(
                Scope::Global,
                None,
                "second",
                &taurus_mcp::ServerConfig::Http {
                    url: "https://example.com/mcp".into(),
                    headers: BTreeMap::new(),
                    oauth: None,
                    disabled: false,
                },
            )
            .unwrap();

            let config = taurus_mcp::load(home.path()).unwrap();
            assert_eq!(config.servers.len(), 2, "{:?}", config.invalid);
            assert_eq!(config.servers["first"].describe(), "old");

            set_mcp_server_disabled(Scope::Global, None, "first", true).unwrap();
            let config = taurus_mcp::load(home.path()).unwrap();
            assert!(config.servers["first"].disabled());
            assert!(!config.servers["second"].disabled());

            delete_mcp_server(Scope::Global, None, "first").unwrap();
            let config = taurus_mcp::load(home.path()).unwrap();
            assert_eq!(config.servers.len(), 1);
            assert!(config.servers.contains_key("second"));
        }
    }

    #[test]
    fn a_name_that_would_break_its_own_tool_names_is_refused_at_the_save() {
        let _home = isolated_home();
        let server = taurus_mcp::ServerConfig::Stdio {
            command: "npx".into(),
            args: vec![],
            env: BTreeMap::new(),
            disabled: false,
        };
        // Every one of these produces `mcp__<name>__<tool>` that cannot be
        // parsed back, or that a provider's schema validation rejects — and
        // the symptom is a server that connects and is then never called.
        for name in ["", "my server", "a__b", "sérveur"] {
            assert!(
                save_mcp_server(Scope::Global, None, name, &server).is_err(),
                "{name:?} must not be savable"
            );
        }
        assert!(save_mcp_server(Scope::Global, None, "my-server_2", &server).is_ok());
    }

    #[test]
    fn a_providers_file_that_cant_be_read_is_not_replaced_with_the_defaults() {
        let _home = isolated_home();
        let path = providers_file(Scope::Global, None).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [b'[', 0xFF, b']']).unwrap();

        let (providers, problems) = load_providers(None);
        assert_eq!(providers, default_providers());
        assert!(
            problems.iter().any(|p| p.contains("couldn't read")),
            "{problems:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), [b'[', 0xFF, b']']);
    }
}
