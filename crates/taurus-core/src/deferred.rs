//! Tools offered by name until the model asks for them.
//!
//! Every request carries every tool's schema, whether or not the model calls
//! it. Measured on a workspace with four MCP servers, the CLI sent 42 schemas
//! at about 8,800 tokens with each request — more than five times the system
//! prompt, and more than an 8k local window holds — and over half of that was
//! MCP tools nothing in the prompt mentions. A tool that says it is
//! [`Tool::deferrable`] can instead be listed in [`LOAD_TOOLS`]'s description
//! by name and one line, and its whole definition sent only once the model has
//! called `load_tools` for it, or called it outright.
//!
//! Whether to defer at all is decided once per agent, by size: by default, only
//! when the deferrable tools would take more than a tenth of the window, the
//! threshold Claude Code uses for the same thing. The trade is the cached
//! prefix. Tools lead every request, so loading one changes what every request
//! after it starts with, and a hosted backend's cache is spent once per load. On
//! a large window that costs more than the schemas do, and nothing is deferred.
//! On a small one the schemas are the larger cost by far.
//!
//! What has been loaded is read from the conversation rather than kept beside
//! it: a `load_tools` call, or any call to a deferred tool, in the history.
//! That holds across turns, restarts and rewinds with no state of its own, and
//! a history compacted past the call simply offers the tool by name again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use taurus_provider::{Message, ToolDef};
use taurus_tools::tool::schema_for;
use taurus_tools::{Effect, Tool, ToolContext, ToolError, ToolRegistry, ToolResult};

pub const LOAD_TOOLS: &str = "load_tools";

/// The share of the window past which deferrable tools are deferred, under
/// [`DeferTools::Auto`].
const AUTO_SHARE: f32 = 0.10;

/// The longest one-line summary a deferred tool gets in the list.
const SUMMARY_CHARS: usize = 110;

/// When a deferrable tool waits to be loaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DeferTools {
    /// When the deferrable tools would take more than a tenth of the window.
    #[default]
    Auto,
    /// Whenever there are any.
    Always,
    /// Never: every tool is sent with every request, as before.
    Never,
}

impl DeferTools {
    /// Whether tools costing `cost` tokens together are deferred on a window
    /// of `window`.
    pub(crate) fn defers(self, cost: u32, window: u32) -> bool {
        match self {
            Self::Never => false,
            Self::Always => cost > 0,
            Self::Auto => cost > 0 && cost as f32 > window as f32 * AUTO_SHARE,
        }
    }
}

/// What one tool's definition costs on a request, estimated.
pub(crate) fn definition_cost(def: &ToolDef) -> u32 {
    crate::session::estimate_tokens(&def.name)
        + crate::session::estimate_tokens(&def.description)
        + crate::session::estimate_tokens(&def.input_schema.to_string())
}

/// The deferrable tools in `registry`, by name, with what each would cost.
pub(crate) fn deferrable(registry: &ToolRegistry) -> BTreeMap<String, u32> {
    registry
        .definitions()
        .iter()
        .filter(|def| def.name != LOAD_TOOLS)
        .filter(|def| registry.get(&def.name).is_some_and(|t| t.deferrable()))
        .map(|def| (def.name.clone(), definition_cost(def)))
        .collect()
}

/// The deferrable tools in `registry` that wait to be loaded on a window of
/// `window` under `policy`, by name, with what each would cost. Empty when
/// nothing is deferred.
///
/// The one place the rule is applied. The agent asks it once it learns its
/// window, and the usage report asks it to price the next request the way
/// that request will really be sent: a report that counted every schema would
/// overstate the fixed cost by exactly the tools deferral exists to leave out.
pub fn decide(registry: &ToolRegistry, policy: DeferTools, window: u32) -> BTreeMap<String, u32> {
    let tools = deferrable(registry);
    let cost: u32 = tools.values().sum();
    if policy.defers(cost, window) {
        tools
    } else {
        BTreeMap::new()
    }
}

/// What a fresh conversation's requests carry, split by whether a schema goes
/// out whole or waits to be loaded.
#[derive(Clone, Debug, Default)]
pub struct Offer {
    /// Sent whole with every request: everything not deferred, and
    /// `load_tools` itself once anything is.
    pub sent: Vec<ToolDef>,
    /// Offered by name in `load_tools`'s description, and sent whole only
    /// once the conversation loads them. See [`loaded`].
    pub deferred: Vec<ToolDef>,
}

/// How a top-level agent given `registry` would offer its tools on a window of
/// `window`, before anything is loaded. `None` for a window not known, which
/// defers nothing, as an agent that never learns its window does.
///
/// Built from what [`crate::Agent::new`] and the agent's own deferral do rather
/// than beside them: `load_tools` is registered on the same condition, and the
/// split is [`decide`]'s.
pub fn offer(registry: &ToolRegistry, policy: DeferTools, window: Option<u32>) -> Offer {
    let deferred = match window {
        Some(window) if policy != DeferTools::Never => decide(registry, policy, window),
        _ => BTreeMap::new(),
    };
    let mut registry = registry.clone();
    if !deferred.is_empty() {
        if let Some(load) = LoadTools::for_registry(&registry) {
            registry.register(Arc::new(load));
        }
    }
    let (deferred, sent) = registry
        .definitions()
        .into_iter()
        .partition(|def| deferred.contains_key(&def.name));
    Offer { sent, deferred }
}

/// The deferred tools this history has loaded: named in a `load_tools` call,
/// or called directly. A call that failed still counts — a model that guessed
/// a schema wrong is exactly the one that needs the real one next.
pub fn loaded(messages: &[Message], deferred: &BTreeSet<String>) -> BTreeSet<String> {
    let mut loaded = BTreeSet::new();
    for message in messages {
        for (_, name, input) in message.tool_uses() {
            if name == LOAD_TOOLS {
                for wanted in requested(input) {
                    if deferred.contains(&wanted) {
                        loaded.insert(wanted);
                    }
                }
            } else if deferred.contains(name) {
                loaded.insert(name.to_string());
            }
        }
    }
    loaded
}

/// The names a `load_tools` input asks for. A list, as the schema says, or the
/// string a small model writes instead: "a, b" or "a b".
fn requested(input: &serde_json::Value) -> Vec<String> {
    let names = input.get("names").unwrap_or(input);
    let mut out = Vec::new();
    let mut add = |text: &str| {
        out.extend(
            text.split(|c: char| c == ',' || c.is_whitespace())
                .map(|n| n.trim().trim_matches('`'))
                .filter(|n| !n.is_empty())
                .map(String::from),
        )
    };
    match names {
        serde_json::Value::Array(items) => items.iter().filter_map(|i| i.as_str()).for_each(add),
        serde_json::Value::String(text) => add(text),
        _ => {}
    }
    out
}

/// A tool's first sentence, on one line, cut to [`SUMMARY_CHARS`].
fn summary(description: &str) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let sentence = match line.find(". ") {
        Some(end) => &line[..=end],
        None => line,
    };
    if sentence.chars().count() <= SUMMARY_CHARS {
        return sentence.to_string();
    }
    let cut: String = sentence.chars().take(SUMMARY_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The schema only. Input is read by [`requested`], which also takes the
/// string a small model writes where a list belongs.
#[derive(Deserialize, JsonSchema)]
#[allow(dead_code)]
struct LoadToolsInput {
    /// The exact names of the tools to load, from the list in this tool's
    /// description.
    names: Vec<String>,
}

/// `load_tools`: puts a deferred tool's whole definition on every request
/// from the next one on.
///
/// The tool does nothing itself. Its call, in the history, is what the agent
/// reads to decide what to send — see [`loaded`] — so all it checks here is
/// that the names are real, and says what to do when they are not.
pub struct LoadTools {
    /// Name to one-line summary, for every deferrable tool.
    catalog: BTreeMap<String, String>,
    description: String,
    schema: serde_json::Value,
}

impl LoadTools {
    /// For the deferrable tools in `registry`, or `None` when it has none.
    pub fn for_registry(registry: &ToolRegistry) -> Option<Self> {
        let names = deferrable(registry);
        if names.is_empty() {
            return None;
        }
        let catalog: BTreeMap<String, String> = registry
            .definitions()
            .into_iter()
            .filter(|def| names.contains_key(&def.name))
            .map(|def| (def.name, summary(&def.description)))
            .collect();
        let mut description = String::from(
            "Some tools aren't loaded until they're needed, to keep every request small. They're \
             listed below. To use one, call load_tools with its name: its full definition is \
             yours from your next step, for the rest of the conversation. Load all you need in \
             one call.\n",
        );
        for (name, line) in &catalog {
            description.push_str(&format!("\n- {name}: {line}"));
        }
        Some(Self {
            catalog,
            description,
            schema: schema_for::<LoadToolsInput>(),
        })
    }
}

#[async_trait]
impl Tool for LoadTools {
    fn name(&self) -> &str {
        LOAD_TOOLS
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    fn effect(&self) -> Effect {
        Effect::Read
    }

    fn preview(&self, input: &serde_json::Value) -> String {
        format!("Load {}", requested(input).join(", "))
    }

    async fn execute(&self, input: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        let (known, unknown): (Vec<String>, Vec<String>) = requested(&input)
            .into_iter()
            .partition(|name| self.catalog.contains_key(name));
        if known.is_empty() {
            let wanted = if unknown.is_empty() {
                "No tool names were given.".to_string()
            } else {
                format!(
                    "Nothing waiting to be loaded is called {}.",
                    quoted(&unknown)
                )
            };
            return Err(ToolError::InvalidInput(format!(
                "{wanted} Pass `names`, a list of exact names from: {}.",
                quoted(&self.catalog.keys().cloned().collect::<Vec<_>>())
            )));
        }
        let mut out = format!(
            "Loaded {}. Call {} as you would any other tool.",
            quoted(&known),
            if known.len() == 1 { "it" } else { "them" }
        );
        if !unknown.is_empty() {
            out.push_str(&format!(
                " Nothing waiting to be loaded is called {}.",
                quoted(&unknown)
            ));
        }
        Ok(out.into())
    }
}

fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use taurus_provider::{ContentBlock, Role};
    use taurus_tools::{AllowAll, PermissionEngine};
    use tokio_util::sync::CancellationToken;

    struct Remote(&'static str, &'static str);

    #[async_trait]
    impl Tool for Remote {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            self.1
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }
        fn effect(&self) -> Effect {
            Effect::Execute
        }
        fn deferrable(&self) -> bool {
            true
        }
        async fn execute(&self, _: serde_json::Value, _: &ToolContext) -> ToolResult {
            Ok("ok".into())
        }
    }

    fn registry() -> ToolRegistry {
        let mut registry = ToolRegistry::with_builtins();
        registry.register(Arc::new(Remote(
            "mcp__web__search",
            "Search the web. Returns titles and links.\nMore detail here.",
        )));
        registry.register(Arc::new(Remote("mcp__git__log", "Show the commit log")));
        registry
    }

    fn call(name: &str, input: serde_json::Value) -> Message {
        Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use("id", name, input)],
        )
    }

    async fn run(input: serde_json::Value) -> Result<String, ToolError> {
        let dir = tempfile::TempDir::new().unwrap();
        let permissions = Arc::new(PermissionEngine::new(
            dir.path(),
            dir.path().join(".taurus"),
            Box::new(AllowAll),
        ));
        let ctx = ToolContext::new(dir.path(), permissions, CancellationToken::new());
        LoadTools::for_registry(&registry())
            .unwrap()
            .execute(input, &ctx)
            .await
            .map(|o| o.to_text().into_owned())
    }

    #[test]
    fn only_tools_that_say_so_are_deferrable() {
        let names: Vec<String> = deferrable(&registry()).into_keys().collect();
        assert_eq!(names, ["mcp__git__log", "mcp__web__search"]);
        assert!(LoadTools::for_registry(&ToolRegistry::with_builtins()).is_none());
    }

    #[test]
    fn the_list_gives_each_tool_one_line() {
        let tool = LoadTools::for_registry(&registry()).unwrap();
        let description = tool.description();
        assert!(
            description.contains("\n- mcp__web__search: Search the web."),
            "{description}"
        );
        assert!(!description.contains("More detail"), "{description}");
        assert!(
            description.contains("\n- mcp__git__log: Show the commit log"),
            "{description}"
        );
    }

    #[test]
    fn a_long_first_sentence_is_cut() {
        let long = "word ".repeat(60);
        let line = summary(&long);
        assert!(line.chars().count() <= SUMMARY_CHARS, "{line}");
        assert!(line.ends_with('…'), "{line}");
    }

    #[test]
    fn auto_defers_only_what_would_crowd_the_window() {
        assert!(!DeferTools::Auto.defers(4_600, 200_000));
        assert!(DeferTools::Auto.defers(4_600, 32_768));
        assert!(!DeferTools::Auto.defers(0, 8_192));
        assert!(DeferTools::Always.defers(10, 200_000));
        assert!(!DeferTools::Never.defers(4_600, 8_192));
    }

    #[test]
    fn an_offer_on_a_small_window_holds_back_what_can_wait() {
        let offer = offer(&registry(), DeferTools::Always, Some(8_192));
        let names = |defs: &[ToolDef]| -> Vec<String> {
            let mut names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
            names.sort();
            names
        };
        assert_eq!(
            names(&offer.deferred),
            ["mcp__git__log", "mcp__web__search"]
        );
        let sent = names(&offer.sent);
        assert!(sent.iter().any(|n| n == LOAD_TOOLS), "{sent:?}");
        assert!(sent.iter().any(|n| n == "read_file"), "{sent:?}");
    }

    #[test]
    fn an_offer_with_nothing_deferred_sends_everything_but_load_tools() {
        for (policy, window) in [
            (DeferTools::Auto, Some(1_000_000)),
            (DeferTools::Never, Some(8_192)),
            (DeferTools::Always, None),
        ] {
            let offer = offer(&registry(), policy, window);
            assert!(offer.deferred.is_empty(), "{policy:?} {window:?}");
            assert!(
                !offer.sent.iter().any(|d| d.name == LOAD_TOOLS),
                "{policy:?} {window:?}"
            );
            assert_eq!(offer.sent.len(), registry().definitions().len());
        }
    }

    #[test]
    fn a_load_call_or_a_direct_call_loads_a_tool() {
        let deferred: BTreeSet<String> = ["mcp__web__search", "mcp__git__log", "mcp__x__y"]
            .map(String::from)
            .into();
        let history = [
            call(
                LOAD_TOOLS,
                serde_json::json!({ "names": ["mcp__web__search", "made_up"] }),
            ),
            call("mcp__git__log", serde_json::json!({})),
            call("read_file", serde_json::json!({ "path": "a" })),
        ];
        let got: Vec<String> = loaded(&history, &deferred).into_iter().collect();
        assert_eq!(got, ["mcp__git__log", "mcp__web__search"]);
    }

    #[test]
    fn names_written_as_one_string_are_read() {
        assert_eq!(
            requested(&serde_json::json!({ "names": "`a`, b  c" })),
            ["a", "b", "c"]
        );
    }

    #[tokio::test]
    async fn loading_says_what_loaded_and_what_did_not() {
        let out = run(serde_json::json!({ "names": ["mcp__git__log", "nope"] }))
            .await
            .unwrap();
        assert!(out.starts_with("Loaded `mcp__git__log`."), "{out}");
        assert!(out.contains("`nope`"), "{out}");
    }

    #[tokio::test]
    async fn loading_nothing_real_fails_with_the_list() {
        let err = run(serde_json::json!({ "names": ["read_file"] }))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("`mcp__web__search`"), "{err}");
        assert!(err.contains("`read_file`"), "{err}");
    }
}
