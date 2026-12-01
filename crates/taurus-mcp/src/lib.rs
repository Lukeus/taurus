//! MCP client: external tool servers, exposed to the agent as ordinary tools.
//!
//! Everything an MCP server offers is wrapped in the same [`Tool`] trait the
//! built-ins implement and registered in the same registry, so the agent loop
//! and the permission gate treat them identically. The model sees one flat
//! namespace.

pub mod catalog;
pub mod config;
pub mod draft;
pub mod oauth;
pub mod prompts;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CancelledNotification, CancelledNotificationParam,
    ClientRequest, ContentBlock, ServerResult,
};
use rmcp::service::{
    Peer, PeerRequestOptions, RoleClient, RunningService, ServiceError, ServiceExt,
};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{ConfigureCommandExt, StreamableHttpClientTransport};
use tokio::sync::RwLock;
use tracing::{info, warn};

use taurus_tools::{
    expand, Credentials, Destination, Effect, Scope, SecretVault, Secrets, Tool, ToolContext,
    ToolError, ToolRegistry, ToolResult,
};

pub use catalog::{catalog, Catalog};
pub use config::{load, parse, McpConfig, OAuthClient, ServerConfig};
pub use draft::{DraftMcpServer, DRAFT_MCP_TOOL};
pub use prompts::{McpPrompt, McpPromptArgument};

/// Prefix that keeps MCP tools from colliding with built-ins or each other.
pub const NAMESPACE: &str = "mcp__";

/// How long one server gets to start up, hand shake, and list its tools.
///
/// There has to be a limit, and it has to be here rather than left to the
/// caller: connecting happens inside `Host::reload`, which the Rescan button
/// awaits, so a server that never answers is a window that never comes back.
/// Generous enough for the common worst case, which is `npx` downloading a
/// package it has not cached yet.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a tool call may go without a word before it is given up on.
///
/// An *idle* deadline rather than a total one, and the difference is the whole
/// of the design. `rmcp` restarts the clock whenever the server sends a
/// progress notification, so a server doing an hour of honest work and saying
/// so is never cut off, while one that has wedged is. There is deliberately no
/// ceiling above it: "no tool may take more than N minutes" is a guess about
/// somebody else's build, and **Stop** is always there for the case where the
/// guess would have been right.
///
/// Longer than [`CONNECT_TIMEOUT`] because the two measure different things. A
/// handshake is a round trip and should be quick; a call is the work.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// What one MCP result may take of the model's context.
///
/// The same three numbers the shell tool uses, for the same reason and against
/// the same window. A server is a program nobody here reviewed, returning as
/// much text as it likes into the context every later turn has to carry; that
/// it was written by somebody else is an argument for bounding it, not an
/// exemption from being bounded.
const OUTPUT_SHARE: f32 = 0.08;
const MIN_OUTPUT_BYTES: usize = 4 * 1024;
const MAX_OUTPUT_BYTES: usize = 512 * 1024;

pub fn namespaced(server: &str, tool: &str) -> String {
    format!("{NAMESPACE}{server}__{tool}")
}

/// Whether a tool name belongs to an MCP server.
///
/// Used to lift the MCP tools out of the registry and put a fresh set back
/// without rebuilding everything else — see `Host::reload_mcp`.
pub fn is_mcp_tool(name: &str) -> bool {
    name.starts_with(NAMESPACE)
}

/// A live connection to one server.
///
/// Owns the `RunningService`: dropping it shuts the child process down, so the
/// manager must hold one per server for as long as its tools are registered.
struct Connection {
    _service: RunningService<RoleClient, ()>,
    /// A stdio server's process tree, which ends when this is dropped, and
    /// after the service so its pipes close first. `None` for an HTTP server,
    /// which has no process here to end. See [`ServerProcess`].
    _child: Option<ServerProcess>,
    /// What it was started from, with every variable filled in. What a reload
    /// compares against to decide whether starting it again would start
    /// anything different. `None` if the entry would not resolve a second
    /// time, which never matches, so the server is restarted rather than
    /// trusted.
    resolved: Option<Resolved>,
    /// What it offered when it connected, as it said it. Kept so a reload
    /// that leaves the server running can hand its tools back without asking
    /// it again, and kept raw rather than wrapped so they can be wrapped
    /// differently: switching compact schemas on rebuilds them from this. See
    /// [`McpManager::set_compact`].
    listed: Vec<rmcp::model::Tool>,
    /// What its tools and prompts are called through.
    peer: Peer<RoleClient>,
    /// `listed`, wrapped, and whether compactly. Handed back as they are while
    /// the setting stays the same, so a kept server's tools are the very ones
    /// already in the registry, and rebuilt when it changes.
    wrapped: std::sync::Mutex<(bool, Vec<Arc<dyn Tool>>)>,
    /// Its prompts, when it offers any. See [`prompts`].
    prompts: Vec<McpPrompt>,
    /// What its tools hold a weak reference to, so a tool can tell whether it
    /// still belongs to the server's current connection. See
    /// [`McpTool::connection`].
    alive: Arc<()>,
}

/// A stdio server's process, and everything it started, ended when this is
/// dropped.
///
/// A tree rather than a plain child because a server is so often started
/// through something else: `npx`, `uvx`, a `.cmd` shim. The child Taurus has
/// is that launcher, and the server is *its* child, so ending the launcher
/// alone left the server running after a disconnect or a quit, under its own
/// name in the process list. Ended from a destructor, so with
/// [`taurus_process::Tree::end_now`], which waits for nothing async.
///
/// Its own process group on Unix also keeps a terminal's Ctrl-C, which the CLI
/// turns into canceling the turn, from reaching every server as well.
struct ServerProcess(taurus_process::Tree);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        // A server that has already exited answers with an error, and that is
        // the ordinary way for one to be gone.
        if let Err(error) = self.0.end_now() {
            tracing::debug!(%error, "ending an MCP server's process tree");
        }
    }
}

/// One server entry as it would actually be started: every `${VAR}` replaced.
///
/// The comparison a reload makes is on this rather than on the entry as
/// written, because the entry is not what runs. `"${GITHUB_TOKEN}"` is the same
/// text before and after the token changes, and a server started with the old
/// one would go on using it.
///
/// Nothing about the open folder is in here, because nothing about the open
/// folder reaches a server except through its entry. A stdio server is started
/// in the application's own working directory, which a folder switch does not
/// change. Variables come from the process environment, not the workspace. The
/// client declares no `roots`, so a server has no way to ask where the
/// workspace is. And sign-in is keyed by the server's name and bound to its
/// URL, both of which are in the entry. So two
/// folders whose layers merge to the same entry get the same server, and it
/// can be left running across the switch. A folder whose layers merge to a
/// different one resolves differently, and that is a restart.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Resolved {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
        oauth: Option<OAuthClient>,
    },
}

/// What [`resolve`] is resolving for.
#[derive(Clone, Copy)]
enum Fill<'a> {
    /// The comparison a reload makes. Variables are filled in and saved
    /// credentials are left as written, so a folder switch never reads the
    /// keychain. Changing a credential's value restarts what uses it instead;
    /// see [`Restart::Using`].
    Compare,
    /// Starting the server, with what it may be given.
    Start {
        credentials: Option<&'a dyn Credentials>,
        /// The layer that wrote the entry. See [`McpConfig::layers`].
        layer: Scope,
    },
}

impl<'a> Fill<'a> {
    /// What a saved credential in a field bound for `host` becomes. `None` is
    /// a program's environment.
    fn secrets(self, host: Option<&'a str>) -> Secrets<'a> {
        match self {
            Self::Compare => Secrets::Keep,
            Self::Start {
                credentials: Some(credentials),
                layer,
            } => Secrets::Reveal(credentials, Destination { layer, host }),
            Self::Start {
                credentials: None, ..
            } => Secrets::Refuse(
                "there's no credential store here to read it from; set an environment \
                 variable and write `${VAR}` instead",
            ),
        }
    }
}

/// Where a saved credential may never go, because it would end up on a
/// command line or in a URL, both of which get logged and shown.
const NOT_HERE: Secrets<'static> = Secrets::Refuse(
    "a saved credential can only go in `env` or `headers`, where it isn't logged or shown",
);

/// Fills in an entry's variables, naming the field that could not be.
///
/// One function for the handshake and for the comparison a reload makes, so
/// the two cannot come to disagree about what a server is started from.
fn resolve(name: &str, server: &ServerConfig, fill: Fill<'_>) -> Result<Resolved, String> {
    match server {
        ServerConfig::Stdio {
            command, args, env, ..
        } => {
            // Expanded for the same reason HTTP headers are: the workspace
            // layer of `mcp.json` is meant to be committed, and a server that
            // needs a token would otherwise need that token written into the
            // repository. An unset variable names itself here rather than
            // handing the server an empty string it will report as a bad
            // credential.
            let command = expand(command, &NOT_HERE).map_err(|e| format!("command: {e}"))?;
            let mut expanded_args = Vec::with_capacity(args.len());
            for (i, arg) in args.iter().enumerate() {
                expanded_args.push(expand(arg, &NOT_HERE).map_err(|e| format!("args[{i}]: {e}"))?);
            }
            let secrets = fill.secrets(None);
            let mut expanded_env = Vec::with_capacity(env.len());
            for (key, value) in env {
                expanded_env.push((
                    key.clone(),
                    expand(value, &secrets).map_err(|e| format!("env {key}: {e}"))?,
                ));
            }
            Ok(Resolved::Stdio {
                command,
                args: expanded_args,
                env: expanded_env,
            })
        }
        ServerConfig::Http {
            url,
            headers,
            oauth,
            ..
        } => {
            let url = expand(url, &NOT_HERE).map_err(|e| format!("url: {e}"))?;
            // Checked against the host the request actually goes to, after
            // the URL's own variables are filled in.
            let parsed = reqwest::Url::parse(&url).ok();
            let host = parsed.as_ref().and_then(|u| u.host_str());
            let secrets = match host {
                Some(host) => fill.secrets(Some(host)),
                None => Secrets::Refuse("the url has no host to check the credential against"),
            };
            let mut expanded = BTreeMap::new();
            for (header, value) in headers {
                expanded.insert(
                    header.clone(),
                    expand(value, &secrets).map_err(|e| format!("header '{header}': {e}"))?,
                );
            }
            // The secret goes to the server's authorization server, which isn't
            // known until sign-in discovers it. The server's own host is what a
            // saved credential is checked against, as for a header: it's the
            // server that names its authorization server.
            let oauth = match oauth {
                Some(client) => Some(OAuthClient {
                    client_id: client
                        .client_id
                        .as_deref()
                        .map(|id| expand(id, &NOT_HERE))
                        .transpose()
                        .map_err(|e| format!("oauth.clientId: {e}"))?,
                    client_secret: client
                        .client_secret
                        .as_deref()
                        .map(|secret| expand(secret, &secrets))
                        .transpose()
                        .map_err(|e| format!("oauth.clientSecret: {e}"))?,
                    callback_port: client.callback_port,
                    auth_server_metadata_url: client
                        .auth_server_metadata_url
                        .as_deref()
                        .map(|url| expand(url, &NOT_HERE))
                        .transpose()
                        .map_err(|e| format!("oauth.authServerMetadataUrl: {e}"))?,
                    scopes: client.scopes.clone(),
                }),
                None => None,
            };
            Ok(Resolved::Http {
                url,
                headers: expanded,
                oauth,
            })
        }
        // Layer merging resolves toggles against the server they name, so
        // one reaching this far means it named nothing.
        ServerConfig::Toggle(_) => Err(format!(
            "'{name}' only sets `disabled`; it needs a `command` or a `url`"
        )),
    }
}

/// Which servers a reload restarts even though nothing about them changed.
///
/// A reload on its own leaves a server running when its entry resolves to what
/// it was started from. That is right for a folder switch, which would
/// otherwise stop and start every global server for nothing, and wrong for
/// the times someone is asking for a restart: pressing Reconnect on a server
/// that hung, or signing in to one whose credentials only take effect on a
/// new connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart<'a> {
    /// Only what changed, and anything not running.
    Changed,
    /// That, and this server whatever its state.
    Server(&'a str),
    /// Every server.
    All,
    /// Every server whose entry uses this saved credential: what saving or
    /// removing one restarts, since the entry's text doesn't change when the
    /// value behind it does.
    Using(&'a str),
}

impl Restart<'_> {
    fn includes(&self, name: &str, server: &ServerConfig) -> bool {
        match self {
            Self::Changed => false,
            Self::Server(only) => *only == name,
            Self::All => true,
            Self::Using(secret) => server.uses_secret(secret),
        }
    }
}

/// Which running servers a reload leaves alone, and what they offer.
///
/// Worked out before anything is stopped, so the layer holding the tool
/// registry can take out the tools of every server about to go down while
/// those servers are still up. See [`McpManager::plan`].
#[derive(Default)]
pub struct Plan {
    keep: BTreeMap<String, Vec<Arc<dyn Tool>>>,
}

impl Plan {
    /// The servers that stay running.
    pub fn kept(&self) -> impl Iterator<Item = &str> {
        self.keep.keys().map(String::as_str)
    }

    /// Whether this tool belongs to a server that stays running.
    pub fn keeps_tool(&self, name: &str) -> bool {
        self.keep.values().flatten().any(|tool| tool.name() == name)
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct ServerStatus {
    pub name: String,
    pub description: String,
    pub connected: bool,
    pub tool_count: usize,
    pub error: Option<String>,
    /// Switched off in config, so never attempted.
    ///
    /// Recorded rather than skipped: a disabled server used to vanish from the
    /// list entirely, which is indistinguishable from one that was never
    /// configured — so the fix for "why is this not here" was to go and read the
    /// file the panel exists to save you from reading.
    pub disabled: bool,
    /// The remote names of what it offers, unprefixed. What the panel lists
    /// under a connected server, and what a test reports back.
    pub tools: Vec<String>,
    /// The names of its prompts, as it gives them. Empty for a server that
    /// offers none, which is most of them. See [`prompts`].
    #[serde(default)]
    pub prompts: Vec<String>,
}

impl ServerStatus {
    fn failed(name: &str, server: &ServerConfig, error: String) -> Self {
        Self {
            name: name.to_string(),
            description: server.describe(),
            connected: false,
            tool_count: 0,
            error: Some(error),
            disabled: server.disabled(),
            tools: Vec::new(),
            prompts: Vec::new(),
        }
    }

    fn switched_off(name: &str, server: &ServerConfig) -> Self {
        Self {
            name: name.to_string(),
            description: server.describe(),
            connected: false,
            tool_count: 0,
            error: None,
            disabled: true,
            tools: Vec::new(),
            prompts: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct McpManager {
    connections: RwLock<BTreeMap<String, Arc<Connection>>>,
    /// Shared with the tools themselves, not merely owned.
    ///
    /// A tool call is the only thing that finds out a server has died — the
    /// manager is not in the loop once the tools are registered — so the tools
    /// need a way to say so. See [`McpTool::note_it_is_gone`].
    status: Arc<RwLock<BTreeMap<String, ServerStatus>>>,
    /// The registry the tools are handed to, when the layer above said which.
    ///
    /// Shared with the tools for the reason the status map is: the call that
    /// finds a server dead is the one that has to take its tools back out, or
    /// the model goes on being offered them. `None` for a caller that keeps no
    /// registry of its own, such as a probe, where there is nothing to revoke.
    registry: Option<Arc<RwLock<ToolRegistry>>>,
    /// Where OAuth credentials are kept, when the layer above supplied one.
    ///
    /// Injected rather than reached for, because the keychain's platform matrix
    /// is written down once in `taurus_host::secrets` and this crate sits below
    /// that one. `None` leaves every HTTP server unauthenticated, which is what
    /// the CLI and the tests want and is the behaviour that existed before.
    vault: Option<Arc<dyn SecretVault>>,
    /// Where `${secret:NAME}` is read from, and the rule for where each may
    /// go. Injected for the reason the vault is. `None` refuses every one,
    /// saying to use a variable instead.
    credentials: Option<Arc<dyn Credentials>>,
    /// Whether tools are advertised with their schemas cut down to the shape
    /// of a call. See [`Self::set_compact`].
    compact: AtomicBool,
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, able to sign in to servers that want OAuth.
    pub fn with_vault(vault: Arc<dyn SecretVault>) -> Self {
        Self {
            vault: Some(vault),
            ..Self::default()
        }
    }

    /// The same, able to take a dead server's tools out of `registry`.
    ///
    /// The registry the caller registers these tools into. A tool that finds
    /// its server gone removes that server's tools from it, as a disconnect
    /// would, and a reconnect registers them again. See
    /// [`McpTool::note_it_is_gone`].
    pub fn with_registry(mut self, registry: Arc<RwLock<ToolRegistry>>) -> Self {
        self.registry = Some(registry);
        self
    }

    /// The same, able to fill in saved credentials.
    pub fn with_credentials(mut self, credentials: Arc<dyn Credentials>) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Advertises every server's tools with compacted schemas, or with the
    /// schemas as the server wrote them.
    ///
    /// Read whenever tools are handed out, which is every [`Self::plan`] and
    /// [`Self::reconnect`], so the next reload applies it, to a server left
    /// running as well: its tools are rebuilt from what it listed rather than
    /// asked for again. See [`taurus_tools::schema::compact`] for what goes.
    pub fn set_compact(&self, on: bool) {
        self.compact.store(on, Ordering::Relaxed);
    }

    /// Every prompt a connected server offers, in the order of `mcp.json` and
    /// then the server's own.
    pub async fn prompts(&self) -> Vec<McpPrompt> {
        let up: Vec<String> = self
            .status
            .read()
            .await
            .values()
            .filter(|status| status.connected)
            .map(|status| status.name.clone())
            .collect();
        self.connections
            .read()
            .await
            .iter()
            .filter(|(name, _)| up.contains(name))
            .flat_map(|(_, connection)| connection.prompts.iter().cloned())
            .collect()
    }

    /// What each connected server offers, as it wrote it: names namespaced,
    /// schemas neither slimmed nor compacted.
    ///
    /// For pricing a server again later without starting it. See
    /// `taurus_host::mcp_seen`.
    pub async fn catalogs(&self) -> BTreeMap<String, Vec<taurus_provider::ToolDef>> {
        let up: Vec<String> = self
            .status
            .read()
            .await
            .values()
            .filter(|status| status.connected)
            .map(|status| status.name.clone())
            .collect();
        self.connections
            .read()
            .await
            .iter()
            .filter(|(name, _)| up.contains(name))
            .map(|(name, connection)| {
                let defs = connection
                    .listed
                    .iter()
                    .map(|tool| taurus_provider::ToolDef {
                        name: namespaced(name, &tool.name),
                        description: description_of(name, tool),
                        input_schema: serde_json::Value::Object((*tool.input_schema).clone()),
                    })
                    .collect();
                (name.clone(), defs)
            })
            .collect()
    }

    /// Renders one prompt with these arguments, as the text of a message.
    pub async fn get_prompt(
        &self,
        server: &str,
        name: &str,
        arguments: BTreeMap<String, String>,
    ) -> Result<String, String> {
        // Cloned out so no lock is held across the call, which can take as
        // long as a tool call can.
        let peer = self
            .connections
            .read()
            .await
            .get(server)
            .map(|connection| connection.peer.clone())
            .ok_or_else(|| format!("the '{server}' server isn't running"))?;
        prompts::get(&peer, server, name, arguments).await
    }

    /// A running server's tools, wrapped for the setting as it is now.
    fn tools_of(&self, server: &str, connection: &Connection) -> Vec<Arc<dyn Tool>> {
        let compact = self.compact.load(Ordering::Relaxed);
        let mut wrapped = connection
            .wrapped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if wrapped.0 != compact {
            *wrapped = (
                compact,
                self.wrap(
                    server,
                    &connection.listed,
                    &connection.peer,
                    &connection.alive,
                    compact,
                ),
            );
        }
        wrapped.1.clone()
    }

    /// Wraps what a server listed as tools the registry can hold.
    ///
    /// `compact` is passed in rather than read here, so the caller records
    /// the very value the tools were built with. Read twice, a toggle landing
    /// in between would leave tools tagged with a setting they weren't built
    /// for, and never rebuilt.
    fn wrap(
        &self,
        server: &str,
        listed: &[rmcp::model::Tool],
        peer: &Peer<RoleClient>,
        alive: &Arc<()>,
        compact: bool,
    ) -> Vec<Arc<dyn Tool>> {
        listed
            .iter()
            .map(|tool| {
                let schema = serde_json::Value::Object((*tool.input_schema).clone());
                Arc::new(McpTool {
                    name: namespaced(server, &tool.name),
                    remote_name: tool.name.to_string(),
                    server: server.to_string(),
                    description: description_of(server, tool),
                    // Only what the model is shown. A compacted schema keeps
                    // every type, so checking a call against it is the same
                    // check.
                    schema: if compact {
                        taurus_tools::schema::compact(&schema)
                    } else {
                        schema
                    },
                    peer: peer.clone(),
                    status: self.status.clone(),
                    registry: self.registry.clone(),
                    connection: Arc::downgrade(alive),
                }) as Arc<dyn Tool>
            })
            .collect()
    }

    /// Whether this server has OAuth credentials stored.
    pub fn signed_in(&self, name: &str) -> bool {
        self.vault
            .as_ref()
            .is_some_and(|vault| oauth::signed_in(vault, name))
    }

    /// Begins a sign-in, returning the URL a browser has to be sent to.
    ///
    /// Two halves, because the middle belongs to whoever can open a window.
    /// See [`oauth::SignIn`].
    ///
    /// Takes the whole entry rather than its URL, because its `oauth` block
    /// decides which client signs in, and is resolved the way a connection
    /// resolves it, so a `${secret:NAME}` in it is held to the same rule.
    /// `layer` is the layer that wrote the entry; see [`McpConfig::layers`].
    pub async fn begin_sign_in(
        &self,
        name: &str,
        server: &ServerConfig,
        layer: Scope,
    ) -> Result<oauth::SignIn, String> {
        let vault = self
            .vault
            .clone()
            .ok_or_else(|| "no credential store on this system to keep a sign-in in".to_string())?;
        let fill = Fill::Start {
            credentials: self.credentials.as_deref(),
            layer,
        };
        let Resolved::Http { url, oauth, .. } = resolve(name, server, fill)? else {
            return Err(format!(
                "'{name}' talks over stdio, which takes its credentials from the \
                 environment rather than from a browser."
            ));
        };
        oauth::SignIn::begin(&url, name, None, vault, oauth.as_ref()).await
    }

    /// Forgets one server's credentials. Local only — see [`oauth::sign_out`].
    pub fn sign_out(&self, name: &str) -> Result<(), String> {
        let vault = self
            .vault
            .as_ref()
            .ok_or_else(|| "no credential store on this system".to_string())?;
        oauth::sign_out(vault, name)
    }

    /// Restarts every server, and returns the tools they expose.
    ///
    /// [`Self::reconnect`] with nothing kept. For a caller that has no running
    /// servers to compare against, or wants none of them trusted.
    pub async fn connect_all(&self, config: &McpConfig) -> Vec<Arc<dyn Tool>> {
        self.reconnect(config, &Plan::default()).await
    }

    /// Works out which running servers `config` can leave alone.
    ///
    /// A server is kept when it is up, is not switched off, is not named by
    /// `restart`, and its entry resolves to exactly what it was started from.
    /// Everything else is restarted. "Up" is the status map's word rather than
    /// the connection map's: a server a tool call found dead still holds its
    /// connection, and a reload is how somebody retries it. A server that never
    /// started holds no connection at all, so it is retried by the same rule.
    ///
    /// Nothing is stopped here. See [`Plan`] for why that is a second step.
    pub async fn plan(&self, config: &McpConfig, restart: Restart<'_>) -> Plan {
        // Copied out before the connections are read, so this never holds both
        // locks at once.
        let up: Vec<String> = self
            .status
            .read()
            .await
            .values()
            .filter(|status| status.connected)
            .map(|status| status.name.clone())
            .collect();

        let connections = self.connections.read().await;
        let keep = config
            .servers
            .iter()
            .filter(|(name, server)| {
                !server.disabled() && !restart.includes(name, server) && up.contains(name)
            })
            .filter_map(|(name, server)| {
                let connection = connections.get(name)?;
                let now = resolve(name, server, Fill::Compare).ok()?;
                (connection.resolved.as_ref() == Some(&now))
                    .then(|| (name.clone(), self.tools_of(name, connection)))
            })
            .collect();
        Plan { keep }
    }

    /// Stops every server `plan` does not keep, starts every enabled one in
    /// `config` it does not keep, and returns the tools of both.
    ///
    /// A server that fails to start is recorded and skipped rather than
    /// failing the whole load: one broken entry in `mcp.json` must not cost
    /// the user their other servers.
    ///
    /// Stopped before anything starts, as a restart has always been. A server
    /// whose entry changed is often holding something its replacement wants —
    /// a port, a lock file, a database — and the two overlapping would be a
    /// failure that only happens on a reload.
    ///
    /// All the starts at once. A connection is almost entirely waiting — spawn
    /// `npx`, wait for it to be ready, then a round trip for `tools/list` — so
    /// serially this cost the *sum* of every server's startup, each with its
    /// own timeout, and that sum sat in front of the first thing the window
    /// asks for. Nothing here contends: each connection touches only its own
    /// entry in the status map.
    ///
    /// The order of the returned tools is still the file's, not the order the
    /// servers happened to answer in — `join_all` yields results in the order
    /// the futures were given. A tool list that reshuffles between launches
    /// would be a prompt that changes for no reason anyone could see.
    pub async fn reconnect(&self, config: &McpConfig, plan: &Plan) -> Vec<Arc<dyn Tool>> {
        // Dropping a connection is what ends its process.
        self.connections
            .write()
            .await
            .retain(|name, _| plan.keep.contains_key(name));
        {
            let mut status = self.status.write().await;
            status.retain(|name, _| plan.keep.contains_key(name));
            // The entry as written can differ from the one the server was
            // started from while resolving to the same thing, and the panel
            // shows the one in the file.
            for (name, entry) in status.iter_mut() {
                if let Some(server) = config.servers.get(name) {
                    entry.description = server.describe();
                }
            }
        }

        let connecting = config.servers.iter().map(|(name, server)| async move {
            if let Some(kept) = plan.keep.get(name) {
                return kept.clone();
            }
            if server.disabled() {
                // Listed but not started. A server that vanished from the status
                // list when switched off looked exactly like one that was never
                // configured at all.
                self.status
                    .write()
                    .await
                    .insert(name.clone(), ServerStatus::switched_off(name, server));
                return Vec::new();
            }
            match self.connect(name, server, config.layer_of(name)).await {
                Ok(connected) => {
                    info!(server = %name, tools = connected.len(), "mcp server connected");
                    connected
                }
                Err(e) => {
                    warn!(server = %name, error = %e, "mcp server failed to start");
                    self.status
                        .write()
                        .await
                        .insert(name.clone(), ServerStatus::failed(name, server, e));
                    Vec::new()
                }
            }
        });

        futures::future::join_all(connecting)
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    async fn connect(
        &self,
        name: &str,
        server: &ServerConfig,
        layer: Scope,
    ) -> Result<Vec<Arc<dyn Tool>>, String> {
        let (service, listed, child) = handshake(
            name,
            server,
            self.vault.clone(),
            self.credentials.as_deref(),
            layer,
        )
        .await?;
        let peer = service.peer().clone();
        let compact = self.compact.load(Ordering::Relaxed);
        let alive = Arc::new(());
        let tools = self.wrap(name, &listed, &peer, &alive, compact);
        let prompts = list_prompts(name, &peer).await;

        self.status.write().await.insert(
            name.to_string(),
            ServerStatus {
                name: name.to_string(),
                description: server.describe(),
                connected: true,
                tool_count: tools.len(),
                error: None,
                disabled: false,
                tools: listed.iter().map(|t| t.name.to_string()).collect(),
                prompts: prompts.iter().map(|p| p.name.clone()).collect(),
            },
        );
        self.connections.write().await.insert(
            name.to_string(),
            Arc::new(Connection {
                _service: service,
                _child: child,
                // Resolved again rather than handed back by the handshake, which
                // would have failed already if this could. Nothing it reads
                // changes in between.
                resolved: resolve(name, server, Fill::Compare).ok(),
                listed,
                peer,
                prompts,
                wrapped: std::sync::Mutex::new((compact, tools.clone())),
                alive,
            }),
        );

        Ok(tools)
    }

    pub async fn statuses(&self) -> Vec<ServerStatus> {
        self.status.read().await.values().cloned().collect()
    }

    /// Ends every stdio server's process tree now, without waiting on
    /// anything async.
    ///
    /// For a window closing. A tree is ended when its connection is dropped,
    /// and at exit nothing drops the manager: each server is in a process
    /// group of its own, so its leader saw stdin close and went, and whatever
    /// it had started (`npx`'s node, `uvx`'s python, a `docker run`) could be
    /// left running. The connections themselves are left for `shutdown` or the
    /// process's end.
    pub fn end_all_now(&self) {
        let Ok(connections) = self.connections.try_read() else {
            // A reload is changing the set. It is replacing what it ends, and
            // the trees it holds end with their connections when it drops them.
            tracing::debug!("MCP servers are being reloaded; leaving them to it");
            return;
        };
        for (name, connection) in connections.iter() {
            if let Some(process) = &connection._child {
                if let Err(error) = process.0.ender().end_now() {
                    tracing::debug!(server = %name, %error, "ending an MCP server's process tree");
                }
            }
        }
    }

    /// Drops every connection, shutting down child processes.
    pub async fn shutdown(&self) {
        self.connections.write().await.clear();
        self.status.write().await.clear();
    }
}

/// What a tool is described to the model as: its own description, or a line
/// naming it and its server for one that came without.
fn description_of(server: &str, tool: &rmcp::model::Tool) -> String {
    tool.description
        .as_ref()
        .map(|d| d.to_string())
        .unwrap_or_else(|| format!("Tool `{}` from the {server} server", tool.name))
}

/// A server's prompts, or none.
///
/// Asked only of a server that says it has some, and never fatal: a server
/// whose prompts can't be listed still has its tools, and those are what it
/// was connected for. Bounded by its own deadline for the same reason.
async fn list_prompts(server: &str, peer: &Peer<RoleClient>) -> Vec<McpPrompt> {
    let offers = peer
        .peer_info()
        .is_some_and(|info| info.capabilities.prompts.is_some());
    if !offers {
        return Vec::new();
    }
    match tokio::time::timeout(CONNECT_TIMEOUT, peer.list_all_prompts()).await {
        Ok(Ok(listed)) => listed
            .iter()
            .map(|prompt| McpPrompt::from_listed(server, prompt))
            .collect(),
        Ok(Err(e)) => {
            warn!(server = %server, error = %e, "mcp server's prompts could not be listed");
            Vec::new()
        }
        Err(_) => {
            warn!(server = %server, "mcp server did not list its prompts in time");
            Vec::new()
        }
    }
}

/// Starts a server and asks it what it offers, under one deadline.
///
/// The deadline covers the whole exchange rather than each step: a stdio server
/// that starts instantly and then never answers `tools/list` is the same
/// unusable server as one that never starts, and only one of those two was
/// bounded before.
async fn handshake(
    name: &str,
    server: &ServerConfig,
    // Where OAuth credentials live, when there is anywhere. `None` connects
    // every HTTP server unauthenticated, which is what the CLI and the probe
    // example do.
    vault: Option<Arc<dyn SecretVault>>,
    credentials: Option<&dyn Credentials>,
    // The layer that wrote the entry. See `McpConfig::layers`.
    layer: Scope,
) -> Result<
    (
        RunningService<RoleClient, ()>,
        Vec<rmcp::model::Tool>,
        Option<ServerProcess>,
    ),
    String,
> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        let mut child = None;
        // Resolved through the same function a reload compares with, so what
        // is started here is what that comparison describes.
        let service = match resolve(name, server, Fill::Start { credentials, layer })? {
            Resolved::Stdio {
                command,
                args: expanded_args,
                env: expanded_env,
            } => {
                let mut process = spawn_command(&command).configure(|c| {
                    c.args(&expanded_args);
                    for (key, value) in &expanded_env {
                        c.env(key, value);
                    }
                });
                process
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    // Piped rather than inherited: launched from the Dock the
                    // app has nowhere for an inherited stderr to go, and that
                    // is where a server says why it will not start. See
                    // `StderrTail`.
                    .stderr(std::process::Stdio::piped());
                // A tree, held by the connection and ended with it, launcher
                // and all. See [`ServerProcess`].
                let mut spawned = ServerProcess(
                    taurus_process::Tree::spawn(process)
                        .map_err(|e| start_failure(&command, &e))?,
                );
                let (Some(stdout), Some(stdin)) = (spawned.0.take_stdout(), spawned.0.take_stdin())
                else {
                    return Err("the server started without the pipes it was given".into());
                };
                let heard = spawned.0.take_stderr().map(StderrTail::drain);
                child = Some(spawned);
                // Spoken to through its pipes rather than rmcp's own child
                // transport, so every line is capped on the way in. See
                // `LineCap`.
                match ().serve((LineCap::new(stdout, MAX_LINE_BYTES), stdin)).await {
                    Ok(service) => service,
                    Err(e) => {
                        let said = match heard {
                            Some(heard) => heard.said(STDERR_SETTLE).await,
                            None => String::new(),
                        };
                        return Err(if said.is_empty() {
                            format!("handshake failed: {e}")
                        } else {
                            format!("handshake failed: {e}. The server said: {said}")
                        });
                    }
                }
            }
            Resolved::Http {
                url,
                headers,
                oauth,
            } => {
                let config = StreamableHttpClientTransportConfig::with_uri(url.clone())
                    .custom_headers(http_headers(&headers)?);

                /*
                 * Signed in, so every request carries a token that is refreshed
                 * when it needs to be — see `oauth::Authorized`. Nothing here
                 * starts a sign-in: a connection that opened a browser window
                 * because a server answered 401 would be the application taking
                 * over the screen in response to something nobody asked for. A
                 * server that needs signing in fails, says so, and waits.
                 */
                let manager = match vault.clone() {
                    Some(vault) => oauth::manager_for(&url, name, vault, oauth.as_ref()).await?,
                    None => None,
                };

                match manager {
                    Some(manager) => {
                        let client = oauth::Authorized::new(reqwest::Client::default(), manager);
                        let transport = StreamableHttpClientTransport::with_client(client, config);
                        ().serve(transport)
                            .await
                            .map_err(|e| handshake_failure(e, false))?
                    }
                    None => {
                        let transport =
                            StreamableHttpClientTransport::<reqwest::Client>::from_config(config);
                        ().serve(transport)
                            .await
                            .map_err(|e| handshake_failure(e, true))?
                    }
                }
            }
        };

        let listed = service
            .peer()
            .list_all_tools()
            .await
            .map_err(|e| format!("could not list tools: {e}"))?;
        Ok((service, listed, child))
    })
    .await
    .map_err(|_| {
        format!(
            "did not finish starting within {}s",
            CONNECT_TIMEOUT.as_secs()
        )
    })?
}

/// Why the program would not start, said in terms of what to do about it.
///
/// `NotFound` is the single most common MCP failure and the least self-
/// explanatory: the command is spelled correctly and works in a terminal, and
/// the app cannot see it because a process started from the Dock inherits the
/// launcher's PATH rather than the shell's. Saying which PATH was searched turns
/// that from a mystery into a fact.
fn start_failure(command: &str, error: &std::io::Error) -> String {
    if error.kind() != std::io::ErrorKind::NotFound {
        return format!("could not start `{command}`: {error}");
    }
    format!(
        "`{command}` is not on this application's PATH. It searched: {}. If it is installed by \
         nvm, pyenv, or Homebrew, press Reconnect in the MCP panel so Taurus reads your shell's \
         PATH again, or give the full path to the program as `command`.",
        taurus_tools::login_path::current()
    )
}

/// Why a handshake failed, said in terms of what to do about it.
///
/// The one case worth translating is a server that wants somebody signed in.
/// Its raw form is a 401 somewhere inside a transport error, which reads as a
/// misconfiguration and is not one — the entry is correct and the account is
/// missing. `offer_sign_in` is false where credentials were already used, so a
/// 401 there means the grant has been revoked or has expired beyond refresh,
/// which needs signing in *again* rather than for the first time.
fn handshake_failure(error: impl std::fmt::Display, offer_sign_in: bool) -> String {
    let text = error.to_string();
    // Matched on the text because the status is several error types down inside
    // a service error, and the cost of a miss is the raw message rather than a
    // wrong one. Sign in is offered on every unauthenticated HTTP server
    // regardless, so nothing is unreachable if this fails to spot one.
    let unauthorized = names_status(&text, "401")
        || text.contains("Auth required")
        || text.to_lowercase().contains("unauthorized");
    if !unauthorized {
        return format!("handshake failed: {text}");
    }
    if offer_sign_in {
        "this server wants an account. Sign in below, or add a token as an \
         Authorization header if it issues one."
            .to_string()
    } else {
        "the stored sign-in is no longer accepted — it has expired or been \
         revoked. Sign in again."
            .to_string()
    }
}

/// The longest line a stdio server may send.
///
/// A line is one JSON-RPC message, and rmcp reads a line whole, with no limit
/// of its own, before it parses it. A server that floods one line — a bug, or a
/// package that means harm — would be held in memory in full before [`fit`]
/// ever saw it. Past this the connection is closed instead: an answer that
/// large is one no model could read anyway.
const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// A reader that fails once a line runs past `limit` bytes. See
/// [`MAX_LINE_BYTES`].
struct LineCap<R> {
    inner: R,
    since_newline: usize,
    limit: usize,
}

impl<R> LineCap<R> {
    fn new(inner: R, limit: usize) -> Self {
        Self {
            inner,
            since_newline: 0,
            limit,
        }
    }
}

impl<R: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for LineCap<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        std::task::ready!(std::pin::Pin::new(&mut this.inner).poll_read(cx, buf))?;
        for &byte in &buf.filled()[before..] {
            this.since_newline = if byte == b'\n' {
                0
            } else {
                this.since_newline + 1
            };
        }
        if this.since_newline > this.limit {
            // Handed back as nothing read: a reader told of an error has read
            // none of the call, and the line past the cap is what is refused.
            buf.set_filled(before);
            return std::task::Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "the server sent a message longer than {} MB, so the connection was closed",
                    this.limit / (1024 * 1024)
                ),
            )));
        }
        std::task::Poll::Ready(Ok(()))
    }
}

/// How much of a stdio server's stderr is kept.
const STDERR_TAIL_BYTES: usize = 4 * 1024;

/// How long a failed handshake waits for the server's last words.
///
/// A server that gives up usually exits a moment before its stderr has been
/// read to the end, and the reason is in that last moment.
const STDERR_SETTLE: Duration = Duration::from_millis(500);

/// The end of what a stdio server has said on stderr.
///
/// Launched from the Dock, the app has nowhere for an inherited stderr to go,
/// so "GITHUB_TOKEN not set" became "handshake failed". The pipe is drained for
/// the life of the process, so a server that talks there never blocks on a
/// full pipe, and only the last [`STDERR_TAIL_BYTES`] are kept.
struct StderrTail {
    text: Arc<std::sync::Mutex<String>>,
    done: tokio::task::JoinHandle<()>,
}

impl StderrTail {
    fn drain(mut pipe: tokio::process::ChildStderr) -> Self {
        use tokio::io::AsyncReadExt;
        let text = Arc::new(std::sync::Mutex::new(String::new()));
        let done = tokio::spawn({
            let text = text.clone();
            async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = pipe.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut text = text
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    text.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if text.len() > STDERR_TAIL_BYTES {
                        let mut cut = text.len() - STDERR_TAIL_BYTES;
                        while !text.is_char_boundary(cut) {
                            cut += 1;
                        }
                        text.drain(..cut);
                    }
                }
            }
        });
        Self { text, done }
    }

    /// What it has said, once the pipe closes or `wait` has passed.
    async fn said(self, wait: Duration) -> String {
        let _ = tokio::time::timeout(wait, self.done).await;
        let text = self
            .text
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        text.trim().to_string()
    }
}

/// Whether `text` names HTTP status `code` on its own, rather than as part of
/// something longer.
///
/// The error text includes the server's URL, so a bare substring test reads
/// `http://localhost:4010/mcp` as a sign-in request and shows a server that is
/// simply down as one that wants an account. A status is a number with no
/// digit on either side, and not the port after a colon.
fn names_status(text: &str, code: &str) -> bool {
    text.match_indices(code).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + code.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_digit() || c == ':')
            && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// Connects to one server, reports what it offers, and disconnects.
///
/// Separate from [`McpManager`] on purpose: this is the Test button, and testing
/// an entry must not register its tools, replace a working connection, or leave
/// a child process behind. The service is dropped at the end of this function,
/// which is what stops the one it started.
pub async fn probe(
    name: &str,
    server: &ServerConfig,
    // So that testing a server you are signed in to tests the thing that
    // actually runs, rather than the unauthenticated half of it.
    vault: Option<Arc<dyn SecretVault>>,
    // The same for saved credentials, checked against the layer the entry
    // would be written to.
    credentials: Option<&dyn Credentials>,
    layer: Scope,
) -> Result<Vec<String>, String> {
    if server.disabled() {
        // Worth testing anyway — this is how you check an entry before switching
        // it on — so this is a note rather than a refusal.
        info!(server = %name, "probing a disabled server");
    }
    let (service, listed, child) = handshake(name, server, vault, credentials, layer).await?;
    let tools = listed.iter().map(|t| t.name.to_string()).collect();
    // Explicit rather than left to the drop glue, so the child is gone before
    // this returns and a run of tests cannot pile them up.
    let _ = service.cancel().await;
    drop(child);
    Ok(tools)
}

/// Headers as HTTP carries them, from values [`resolve`] has already filled in.
fn http_headers(
    expanded: &BTreeMap<String, String>,
) -> Result<HashMap<HeaderName, HeaderValue>, String> {
    let mut headers = HashMap::with_capacity(expanded.len());
    for (name, value) in expanded {
        let header = HeaderName::try_from(name.as_str())
            .map_err(|_| format!("'{name}' is not a valid HTTP header name"))?;
        let mut value = HeaderValue::try_from(value.as_str())
            .map_err(|_| format!("header '{name}' has a value HTTP does not allow"))?;
        // These carry credentials. Marking them keeps the value out of the
        // `{:?}` rendering that reqwest and rmcp use when tracing a request.
        value.set_sensitive(true);
        headers.insert(header, value);
    }
    Ok(headers)
}

/// On Windows, `npx` and friends are batch scripts that `CreateProcess` cannot
/// execute directly; they have to go through the command interpreter. This is
/// the single most common reason an MCP config that works on macOS fails on
/// Windows.
/// A stdio server is a long-lived child, so the console window it would
/// otherwise get is not a flicker — it sits on screen for the whole session,
/// one per configured server.
#[cfg(windows)]
fn spawn_command(command: &str) -> tokio::process::Command {
    let needs_shell = matches!(
        std::path::Path::new(command)
            .extension()
            .and_then(|e| e.to_str()),
        Some("cmd") | Some("bat")
    ) || !command.contains('.');
    let mut c = if needs_shell {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        tokio::process::Command::new(command)
    };
    taurus_tools::no_console(&mut c);
    taurus_tools::login_path::apply(&mut c);
    c
}

#[cfg(not(windows))]
fn spawn_command(command: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(command);
    taurus_tools::no_console(&mut c);
    // The PATH read again on Reconnect, so a server installed after launch
    // starts without a restart. See `taurus_tools::login_path::rescan`.
    taurus_tools::login_path::apply(&mut c);
    c
}

/// One remote tool, wearing the local [`Tool`] interface.
struct McpTool {
    name: String,
    remote_name: String,
    server: String,
    description: String,
    schema: serde_json::Value,
    peer: Peer<RoleClient>,
    /// The manager's status map, so a call that discovers the server is gone
    /// can correct what the panel is claiming. See [`Self::note_it_is_gone`].
    status: Arc<RwLock<BTreeMap<String, ServerStatus>>>,
    /// The registry this tool was handed to, so the same call can take the
    /// server's tools back out. See [`McpManager::registry`].
    registry: Option<Arc<RwLock<ToolRegistry>>>,
    /// Whether the connection this tool was made for is still the server's.
    ///
    /// A reload drops the old connection before it starts the new one, and a
    /// turn that began earlier still holds the old tools. One of those called
    /// now finds its pipe closed, which is true, and would say so about a
    /// server that has just been started again under the same name: listing
    /// the new one as dead and taking its fresh tools away. Gone, this means
    /// the death is old news that a reload has already dealt with.
    connection: Weak<()>,
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    /// An MCP server is an external program doing arbitrary work, so its tools
    /// sit in the highest permission tier regardless of what they claim to do.
    fn effect(&self) -> Effect {
        Effect::Execute
    }

    /// Nothing in the system prompt says when to reach for a server's tools,
    /// and a server can bring dozens of them. Offered by name until needed,
    /// when they would crowd the window.
    fn deferrable(&self) -> bool {
        true
    }

    fn preview(&self, input: &serde_json::Value) -> String {
        format!(
            "{} via {} {}",
            self.remote_name,
            self.server,
            taurus_tools::tool::compact(input)
        )
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult {
        let arguments = match input {
            serde_json::Value::Object(map) => Some(map),
            serde_json::Value::Null => None,
            other => {
                return Err(ToolError::InvalidInput(format!(
                    "expected an object of arguments, got {other}"
                )))
            }
        };

        let mut params = CallToolRequestParams::default();
        params.name = self.remote_name.clone().into();
        params.arguments = arguments;

        // Sent the long way round rather than through `peer.call_tool`, which
        // takes the default options and so has no deadline at all. Everything
        // below is what the default leaves out.
        let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
        let options = PeerRequestOptions::with_timeout(CALL_TIMEOUT).reset_timeout_on_progress();
        let handle = match self.peer.send_request_with_option(request, options).await {
            Ok(handle) => handle,
            Err(e) => return Err(self.explain(e).await),
        };

        // Kept before the handle is consumed by the await, because cancelling
        // needs it and `await_response` takes the handle by value.
        let id = handle.id.clone();
        let waiting = handle.await_response();
        tokio::pin!(waiting);
        let answered = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => None,
            answer = &mut waiting => Some(answer),
        };

        let Some(answer) = answered else {
            // Told to stop rather than merely dropped. Dropping the future ends
            // this side's interest in the answer and nothing else: the server
            // goes on computing one nobody will read, which for a child process
            // is a core spinning behind a window that looks idle. The timeout
            // path above sends the same notification, so this is the one case
            // that would otherwise leak.
            let stop = CancelledNotification::new(CancelledNotificationParam::new(
                Some(id),
                Some("the turn was stopped".into()),
            ));
            let _ = self.peer.send_notification(stop.into()).await;
            return Err(ToolError::Canceled);
        };

        let result = match answer {
            Ok(ServerResult::CallToolResult(result)) => result,
            Ok(_) => {
                return Err(ToolError::Failed(format!(
                    "the '{}' server answered {} with something that was not a tool result",
                    self.server, self.remote_name
                )))
            }
            Err(e) => return Err(self.explain(e).await),
        };

        let blocks = fit(&self.name, render(&result), ctx);
        // MCP reports tool-level failure in-band; surface it as an error result
        // so the model can react rather than treating it as success. An error
        // is flattened to text on the way out: what a failed call has to say is
        // something to read.
        if result.is_error.unwrap_or(false) {
            return Err(ToolError::Failed(blocks.to_text().into_owned()));
        }
        Ok(blocks)
    }
}

impl McpTool {
    /// Turns a failed call into something worth reading, and — where the
    /// failure means the server is gone — stops the panel claiming otherwise.
    async fn explain(&self, error: ServiceError) -> ToolError {
        match &error {
            // The transport is the child process's pipe, or the HTTP
            // connection. Either being gone is not a call that failed, it is a
            // server that is no longer there, and every later call will fail
            // the same way until something restarts it.
            ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
                self.note_it_is_gone(&error).await;
                ToolError::Failed(format!(
                    "the '{}' server is no longer running, so {} could not be called. \
                     Press Reconnect in the MCP panel to start it again.",
                    self.server, self.remote_name
                ))
            }
            // Deliberately *not* marked gone. A server that ignored one request
            // for two minutes may well answer the next; saying it is dead on
            // that evidence would be a panel that lies in the other direction,
            // and the recovery — press Reconnect — is one the user can reach
            // for anyway.
            ServiceError::Timeout { timeout } => ToolError::Failed(format!(
                "{} on the '{}' server said nothing for {} seconds and was given up on. \
                 A server that reports progress is not cut off while it works, so this \
                 one has either hung or does not report any.",
                self.remote_name,
                self.server,
                timeout.as_secs()
            )),
            other => ToolError::Failed(format!(
                "{} on server '{}': {other}",
                self.remote_name, self.server
            )),
        }
    }

    /// Corrects the status this server is listed under, and takes its tools
    /// out of the registry.
    ///
    /// The status map is written once, at connect, and nothing else revises it
    /// — so a server that died half an hour ago went on being listed as
    /// connected, with a tool count, while every call against it failed. The
    /// panel was the one place a person would go to find out why, and it was
    /// the one place saying nothing was wrong.
    ///
    /// The tools go for the same reason. Left registered, every later turn
    /// offered the model tools that could only fail, and the model, having no
    /// way to know, called them. Removed, they are gone the way a disconnect
    /// takes them, and a reconnect registers them again. A turn already under
    /// way keeps the copy of the registry it started with, so it can still
    /// call one, and gets the sentence above naming the server; only the turns
    /// after it stop being offered them.
    ///
    /// Nothing restarts the server. One that dies on startup would restart in
    /// a loop, and Reconnect is a button rather than something to do behind
    /// somebody's back.
    async fn note_it_is_gone(&self, why: &ServiceError) {
        let offered = {
            let mut status = self.status.write().await;
            // Checked under the status lock, so a reload cannot swap the
            // connection between this check and the write.
            if self.connection.strong_count() == 0 {
                return;
            }
            let offered = status
                .get(&self.server)
                .map(|entry| entry.tools.clone())
                .unwrap_or_default();
            if !note_gone(&mut status, &self.server, why) {
                return;
            }
            offered
        };
        warn!(server = %self.server, error = %why, "mcp server stopped answering");

        let Some(registry) = &self.registry else {
            return;
        };
        let mut registry = registry.write().await;
        // Again, under the registry's lock this time. A reload that replaced
        // the connection since may already have registered the new one's
        // tools, under the same names, and those are not this call's to take.
        if self.connection.strong_count() == 0 {
            return;
        }
        // By name from what the server listed, rather than every tool under
        // its prefix: `mcp__a__` is also the start of every tool of a server
        // called `a__b`.
        for remote in &offered {
            registry.remove(&namespaced(&self.server, remote));
        }
    }
}

/// Writes the death into the status map, and says whether it was news.
///
/// Only over a server currently listed as connected. A server that never
/// started already carries the reason it did not, and that reason — the program
/// is not on the PATH, the command is misspelled — is far more useful than
/// "the transport closed", which is only what happens next.
fn note_gone(
    status: &mut BTreeMap<String, ServerStatus>,
    server: &str,
    why: &impl std::fmt::Display,
) -> bool {
    let Some(entry) = status.get_mut(server) else {
        return false;
    };
    if !entry.connected {
        return false;
    }
    entry.connected = false;
    entry.tool_count = 0;
    entry.tools.clear();
    entry.error = Some(format!(
        "stopped answering part way through the session ({why}). Press Reconnect."
    ));
    true
}

/// Bounds what one result may take of the window.
///
/// Text only. An image is already bounded by the provider's own size check on
/// the way in, and cutting one in half produces a broken image rather than a
/// shorter one.
///
/// The full text is written out first where there is anywhere to write it, so
/// the middle of a long answer is a `read_file` away rather than gone — the same
/// bargain the shell tool strikes, and the reason a cut here is worth making at
/// all. `label` names the spill file, and is the namespaced tool name.
///
/// Free rather than a method so a test can reach it: the tool it belongs to
/// carries a live connection to a server, which is not a thing to conjure to
/// check that a long string comes back shorter.
fn fit(
    label: &str,
    blocks: taurus_provider::ToolOutput,
    ctx: &ToolContext,
) -> taurus_provider::ToolOutput {
    use taurus_provider::ToolResultBlock;

    let cap = ctx
        .budget
        .bytes(OUTPUT_SHARE, MIN_OUTPUT_BYTES, MAX_OUTPUT_BYTES);
    let sizes: Vec<usize> = blocks
        .as_slice()
        .iter()
        .filter_map(|block| match block {
            ToolResultBlock::Text { text } => Some(text.len()),
            _ => None,
        })
        .collect();
    if sizes.iter().sum::<usize>() <= cap {
        return blocks;
    }

    let whole = blocks.to_text();
    let spilled = taurus_tools::overflow::spill(&whole, label, ctx);
    let gap = |omitted: usize| match &spilled {
        // `read_file` windows around an offset rather than reading a
        // prefix, so the middle of a large answer is one call away.
        Some(path) => format!(
            "{omitted} bytes omitted; the whole answer was written to {} — read_file it",
            path.display()
        ),
        None => format!("{omitted} bytes omitted"),
    };

    let mut allowances = shares(&sizes, cap).into_iter();
    let kept: Vec<ToolResultBlock> = blocks
        .as_slice()
        .iter()
        .map(|block| match block {
            ToolResultBlock::Text { text } => {
                let allowance = allowances.next().unwrap_or(0);
                ToolResultBlock::text(taurus_tools::overflow::cut(text, allowance, gap))
            }
            other => other.clone(),
        })
        .collect();

    // `blocks` only fails on an empty vector, and this rewrites one block for
    // one block.
    taurus_provider::ToolOutput::blocks(kept).unwrap_or(blocks)
}

/// Divides `cap` between blocks so that only the big ones are cut.
///
/// An even split would take the knife to a two-line block sitting beside a
/// megabyte one, which shortens nothing worth shortening and puts a "bytes
/// omitted" note in the middle of a sentence. So the allowance is filled the
/// other way about: anything already smaller than an equal share keeps all of
/// itself and hands back what it did not need, and the round repeats until only
/// blocks larger than their share are left. Those split what remains.
///
/// Nearly every MCP result is a single text block, where this returns `[cap]`
/// and the whole thing collapses to one `cut`.
fn shares(sizes: &[usize], cap: usize) -> Vec<usize> {
    let mut allowance = vec![0usize; sizes.len()];
    let mut settled = vec![false; sizes.len()];
    let mut left = cap;
    loop {
        let open: Vec<usize> = (0..sizes.len()).filter(|i| !settled[*i]).collect();
        if open.is_empty() {
            break;
        }
        let share = left / open.len();
        let small: Vec<usize> = open
            .iter()
            .copied()
            .filter(|i| sizes[*i] <= share)
            .collect();
        if small.is_empty() {
            // Everything left is over its share, so they divide what remains.
            for i in open {
                allowance[i] = share;
            }
            break;
        }
        for i in small {
            allowance[i] = sizes[i];
            settled[i] = true;
            left -= sizes[i];
        }
    }
    allowance
}

/// MCP's content blocks as this harness's own.
///
/// An image crosses as an image. It used to become the literal words
/// `[image: image/png]`, which is what a server that screenshots a page, renders
/// a diagram, or rasterizes a PDF page had its whole answer reduced to — the
/// normalized types could not express a picture inside a tool result, so there
/// was nowhere for it to go.
///
/// The rest still become text, and each says what it was rather than vanishing.
/// A model told `[audio: audio/wav]` knows the tool worked and that it cannot
/// listen to the answer; one told nothing concludes the tool is broken.
fn render(result: &rmcp::model::CallToolResult) -> taurus_provider::ToolOutput {
    use taurus_provider::ToolResultBlock;

    let mut out: Vec<ToolResultBlock> = Vec::new();
    for item in &result.content {
        match item {
            ContentBlock::Text(text) => out.push(ToolResultBlock::text(text.text.clone())),
            ContentBlock::Image(image) => {
                // Checked rather than trusted. A server's declared mime type is
                // as good a guess as a file extension, and an image rejected
                // here costs a sentence while one rejected by the provider
                // costs a round trip and comes back naming a field.
                match taurus_provider::image::check(&image.mime_type, &image.data) {
                    Ok(_) => out.push(ToolResultBlock::image(
                        image.mime_type.clone(),
                        image.data.clone(),
                    )),
                    Err(rejected) => out.push(ToolResultBlock::text(format!(
                        "[an image this harness cannot pass on: {}]",
                        describe(rejected)
                    ))),
                }
            }
            ContentBlock::Audio(audio) => {
                out.push(ToolResultBlock::text(format!(
                    "[audio: {}, which no model here can listen to]",
                    audio.mime_type
                )));
            }
            // Resources and links carry a URI the model can ask about; the
            // payload itself is usually too large to inline.
            ContentBlock::Resource(_) => out.push(ToolResultBlock::text("[embedded resource]")),
            ContentBlock::ResourceLink(link) => {
                out.push(ToolResultBlock::text(format!("[resource: {}]", link.uri)));
            }
            // The content set grows with the protocol; an unknown block is
            // reported rather than dropped so the model is not left guessing
            // why a tool returned nothing.
            _ => out.push(ToolResultBlock::text("[unsupported content block]")),
        }
    }

    // A server that answered with no content at all said something — that the
    // call worked and produced nothing — and the model has to be able to tell
    // that apart from a tool that hung.
    taurus_provider::ToolOutput::blocks(out)
        .unwrap_or_else(|_| taurus_provider::ToolOutput::text("(no output)"))
}

/// Why an image from a server could not be passed on, in words a model can act
/// on: it is the one that has to decide whether to call the tool differently.
fn describe(rejected: taurus_provider::image::Rejected) -> String {
    use taurus_provider::image::Rejected;
    match rejected {
        Rejected::UnknownFormat => "the format is not one of PNG, JPEG, WebP, or GIF".to_string(),
        Rejected::NotBase64 => "the data is not valid base64".to_string(),
        Rejected::Empty => "it is empty".to_string(),
        Rejected::TooLarge { bytes } => format!(
            "it is {:.1} MB, past the {} MB limit",
            bytes as f64 / (1024.0 * 1024.0),
            taurus_provider::image::MAX_IMAGE_BYTES / (1024 * 1024)
        ),
        Rejected::Mismatch { actual } => {
            format!("it is declared as one type but the bytes are {actual}")
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_line_past_the_cap_ends_the_read_instead_of_filling_memory() {
        use tokio::io::AsyncReadExt;
        let flood = [b'x'; 100];
        let error = LineCap::new(&flood[..], 10)
            .read_to_end(&mut Vec::new())
            .await
            .expect_err("a line past the cap");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        // Lines under it pass through untouched, however many there are.
        let lines = b"short\nlines\nonly\n".to_vec();
        let mut read = Vec::new();
        LineCap::new(&lines[..], 10)
            .read_to_end(&mut read)
            .await
            .unwrap();
        assert_eq!(read, lines);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_will_not_start_is_heard_saying_why() {
        // Launched from the Dock, its stderr went nowhere, and the one line
        // that said what to fix became "handshake failed".
        let server = ServerConfig::Stdio {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "echo 'GITHUB_TOKEN not set' >&2; exit 1".into(),
            ],
            env: BTreeMap::new(),
            disabled: false,
        };
        let error = probe("t", &server, None, None, Scope::Global)
            .await
            .unwrap_err();
        assert!(error.contains("GITHUB_TOKEN not set"), "{error}");
    }

    #[test]
    fn a_port_with_401_in_it_is_not_a_sign_in_request() {
        // A server that is simply down, on a port that happens to contain
        // the digits, read as one that wanted an account.
        let down = handshake_failure(
            "error sending request for url (http://localhost:4010/mcp): connection refused",
            true,
        );
        assert!(down.starts_with("handshake failed"), "{down}");

        let wants_account = handshake_failure("Unexpected server response: 401", true);
        assert!(wants_account.contains("Sign in"), "{wants_account}");
        // Both sign-in messages were reflowed without a line continuation, and
        // read with ten spaces in the middle of a sentence.
        let expired = handshake_failure("Unexpected server response: 401", false);
        assert!(!wants_account.contains("  "), "{wants_account:?}");
        assert!(!expired.contains("  "), "{expired:?}");
        assert!(names_status("status 401 from the server", "401"));
        assert!(!names_status("http://localhost:401/mcp", "401"));
        assert!(!names_status("request 44017 failed", "401"));
    }

    use super::*;
    use taurus_provider::{ToolOutput, ToolResultBlock};

    /// A context with a real budget and somewhere to spill to.
    fn ctx_in(dir: &std::path::Path) -> ToolContext {
        let engine = Arc::new(taurus_tools::PermissionEngine::new(
            dir,
            dir.join(".taurus"),
            Box::new(taurus_tools::AllowAll),
        ));
        ToolContext::new(dir, engine, tokio_util::sync::CancellationToken::new())
            .with_budget(taurus_tools::OutputBudget::for_window(200_000))
            .with_command_output(dir.join("output"))
    }

    fn cap_of(ctx: &ToolContext) -> usize {
        ctx.budget
            .bytes(OUTPUT_SHARE, MIN_OUTPUT_BYTES, MAX_OUTPUT_BYTES)
    }

    #[test]
    fn one_block_is_given_the_whole_allowance() {
        assert_eq!(shares(&[10_000], 500), vec![500]);
    }

    #[test]
    fn a_short_block_beside_a_long_one_is_not_cut() {
        // The reason this is not an even split: halving a 20-byte block to make
        // room in a budget a megabyte block is blowing shortens nothing and
        // puts "bytes omitted" in the middle of a sentence.
        let out = shares(&[20, 1_000_000], 1000);
        assert_eq!(out[0], 20, "the short one keeps all of itself");
        assert_eq!(out[1], 980, "and hands the rest to the long one");
    }

    #[test]
    fn blocks_all_over_their_share_divide_what_is_there() {
        assert_eq!(shares(&[10_000, 10_000], 1000), vec![500, 500]);
    }

    #[test]
    fn everything_fitting_leaves_the_allowance_unspent() {
        // Nothing is cut, so nothing needs an allowance larger than itself.
        assert_eq!(shares(&[10, 20, 30], 1000), vec![10, 20, 30]);
    }

    #[test]
    fn a_result_that_fits_is_passed_through_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_in(dir.path());
        let out = fit("mcp__x__y", ToolOutput::text("small enough"), &ctx);
        assert_eq!(out.as_text(), Some("small enough"));
    }

    #[test]
    fn a_result_far_too_large_comes_back_bounded() {
        // The finding this closes: a server returning a large page went into
        // the context whole, while every built-in tool beside it was capped.
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_in(dir.path());
        let cap = cap_of(&ctx);
        let huge = "x".repeat(cap * 4);

        let out = fit("mcp__fetch__get", ToolOutput::text(huge), &ctx);
        let text = out.to_text();
        assert!(text.len() < cap * 2, "{} bytes came back", text.len());
        assert!(text.contains("bytes omitted"), "it says how much went");
    }

    #[test]
    fn the_whole_answer_is_written_out_and_the_gap_names_it() {
        // A cut with no file behind it turns "the middle is elsewhere" into
        // "the middle is gone".
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_in(dir.path());
        let cap = cap_of(&ctx);
        let huge = format!("HEAD{}TAIL", "x".repeat(cap * 4));

        let out = fit("mcp__fetch__get", ToolOutput::text(huge.clone()), &ctx);
        let text = out.to_text();
        assert!(text.starts_with("HEAD"), "the head survives");
        assert!(text.ends_with("TAIL"), "and so does the tail");

        let path = text
            .split_once("written to ")
            .and_then(|(_, rest)| rest.split_once(" —"))
            .map(|(path, _)| std::path::PathBuf::from(path))
            .expect("the gap names a file");
        assert_eq!(std::fs::read_to_string(path).unwrap(), huge);
    }

    #[test]
    fn a_picture_beside_too_much_text_is_not_cut_in_half() {
        // Half an image is a broken image, not a smaller one.
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_in(dir.path());
        let cap = cap_of(&ctx);
        let blocks = ToolOutput::blocks(vec![
            ToolResultBlock::text("x".repeat(cap * 4)),
            ToolResultBlock::image("image/png", "AAAA"),
        ])
        .unwrap();

        let out = fit("mcp__shot__take", blocks, &ctx);
        assert!(
            matches!(
                out.as_slice(),
                [ToolResultBlock::Text { .. }, ToolResultBlock::Image { data, .. }] if data == "AAAA"
            ),
            "the image crosses whole and stays where it was: {:?}",
            out.as_slice()
        );
    }

    #[test]
    fn with_nowhere_to_spill_the_cut_still_happens() {
        // The context a CLI run hands over has no command-output directory.
        // Losing the copy is not a reason to hand the model the whole thing.
        let dir = tempfile::TempDir::new().unwrap();
        let engine = Arc::new(taurus_tools::PermissionEngine::new(
            dir.path(),
            dir.path().join(".taurus"),
            Box::new(taurus_tools::AllowAll),
        ));
        let ctx = ToolContext::new(
            dir.path(),
            engine,
            tokio_util::sync::CancellationToken::new(),
        )
        .with_budget(taurus_tools::OutputBudget::for_window(200_000));
        let cap = cap_of(&ctx);

        let out = fit("mcp__x__y", ToolOutput::text("x".repeat(cap * 4)), &ctx);
        let text = out.to_text();
        assert!(text.len() < cap * 2);
        assert!(text.contains("bytes omitted"));
        assert!(!text.contains("read_file"), "there is no file to name");
    }

    fn connected_status(name: &str) -> ServerStatus {
        ServerStatus {
            name: name.into(),
            description: "a server".into(),
            connected: true,
            tool_count: 3,
            error: None,
            disabled: false,
            tools: vec!["one".into(), "two".into(), "three".into()],
            prompts: Vec::new(),
        }
    }

    #[test]
    fn a_server_that_dies_stops_being_listed_as_connected() {
        // The finding this closes: the status map was written once, at connect,
        // so a server that died half an hour ago was still shown green with a
        // tool count while every call against it failed.
        let mut status = BTreeMap::new();
        status.insert("git".to_string(), connected_status("git"));

        assert!(note_gone(&mut status, "git", &"transport closed"));
        let entry = &status["git"];
        assert!(!entry.connected);
        assert_eq!(entry.tool_count, 0);
        assert!(entry.tools.is_empty(), "and stops listing what it offered");
        let said = entry.error.as_deref().unwrap();
        assert!(said.contains("transport closed"), "{said}");
        assert!(said.contains("Reconnect"), "it says what to do: {said}");
    }

    #[test]
    fn a_server_that_never_started_keeps_the_reason_it_did_not() {
        // "uvx is not on the PATH" is the useful sentence. "the transport
        // closed" is only what happened next, and would overwrite it.
        let mut status = BTreeMap::new();
        status.insert(
            "git".to_string(),
            ServerStatus {
                error: Some("uvx is not on the PATH".into()),
                connected: false,
                ..connected_status("git")
            },
        );

        assert!(!note_gone(&mut status, "git", &"transport closed"));
        assert_eq!(
            status["git"].error.as_deref(),
            Some("uvx is not on the PATH")
        );
    }

    #[test]
    fn a_death_reported_twice_is_news_once() {
        // Two tool calls in one turn against the same dead server should not
        // put the same line in the log twice.
        let mut status = BTreeMap::new();
        status.insert("git".to_string(), connected_status("git"));
        assert!(note_gone(&mut status, "git", &"transport closed"));
        assert!(!note_gone(&mut status, "git", &"transport closed"));
    }

    #[test]
    fn a_call_gets_longer_to_answer_than_a_connection_gets_to_open() {
        // They measure different things: a handshake is a round trip, a call is
        // the work. A call deadline at the connect deadline would cut off every
        // tool that does anything.
        assert!(CALL_TIMEOUT > CONNECT_TIMEOUT);
    }

    #[test]
    fn tool_names_are_namespaced_by_server() {
        assert_eq!(
            namespaced("github", "create_issue"),
            "mcp__github__create_issue"
        );
    }

    #[tokio::test]
    async fn a_spawned_server_command_runs_and_pipes_its_output() {
        // `spawn_command` carries two pieces of platform-specific behavior: the
        // `cmd /C` shim for batch-script launchers, and the flag that stops a
        // console window opening. Both are easy to get wrong in a way that only
        // shows up as a server that will not start on somebody else's machine,
        // so the assertion is simply that what comes back still works.
        let program = if cfg!(windows) { "cmd" } else { "echo" };
        let output = spawn_command(program)
            .configure(|c| {
                if cfg!(windows) {
                    c.args(["/C", "echo hello"]);
                } else {
                    c.arg("hello");
                }
            })
            .output()
            .await
            .expect("a configured server command must still be runnable");

        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("hello"));
    }

    #[tokio::test]
    async fn an_empty_config_connects_to_nothing() {
        let manager = McpManager::new();
        assert!(manager.connect_all(&McpConfig::default()).await.is_empty());
    }

    #[tokio::test]
    async fn a_server_that_cannot_start_is_recorded_and_skipped() {
        let manager = McpManager::new();
        let mut config = McpConfig::default();
        config.servers.insert(
            "broken".into(),
            ServerConfig::Stdio {
                command: "definitely-not-a-real-program-xyz".into(),
                args: vec![],
                env: Default::default(),
                disabled: false,
            },
        );

        let tools = manager.connect_all(&config).await;
        assert!(tools.is_empty());

        let statuses = manager.statuses().await;
        assert_eq!(statuses.len(), 1);
        assert!(!statuses[0].connected);
        assert!(statuses[0].error.is_some());
    }

    /// Headers the way a handshake builds them: resolved, then made HTTP.
    fn headers_of(
        raw: &BTreeMap<String, String>,
    ) -> Result<HashMap<HeaderName, HeaderValue>, String> {
        let server = ServerConfig::Http {
            url: "https://example.com/mcp".into(),
            headers: raw.clone(),
            oauth: None,
            disabled: false,
        };
        match resolve("remote", &server, STARTED)? {
            Resolved::Http { headers, .. } => http_headers(&headers),
            other => panic!("an HTTP entry resolved to {other:?}"),
        }
    }

    /// Hands out `<name>-value` to anybody, recording where each went.
    #[derive(Default)]
    struct Recorded(std::sync::Mutex<Vec<(String, Scope, Option<String>)>>);

    impl Credentials for Recorded {
        fn reveal(&self, name: &str, to: &Destination<'_>) -> Result<String, String> {
            self.0
                .lock()
                .unwrap()
                .push((name.into(), to.layer, to.host.map(str::to_string)));
            Ok(format!("{name}-value"))
        }
    }

    fn remote_with(header: &str) -> ServerConfig {
        ServerConfig::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([("Authorization".to_string(), header.to_string())]),
            oauth: None,
            disabled: false,
        }
    }

    fn local_with(env: &str) -> ServerConfig {
        ServerConfig::Stdio {
            command: "npx".into(),
            args: vec![],
            env: BTreeMap::from([("TOKEN".to_string(), env.to_string())]),
            disabled: false,
        }
    }

    #[test]
    fn a_saved_credential_is_asked_for_with_the_host_and_layer_it_would_go_to() {
        let recorded = Recorded::default();
        let start = Fill::Start {
            credentials: Some(&recorded),
            layer: Scope::Workspace,
        };

        let Resolved::Http { headers, .. } =
            resolve("remote", &remote_with("Bearer ${secret:linear}"), start).unwrap()
        else {
            panic!("an HTTP entry resolved to something else");
        };
        assert_eq!(headers["Authorization"], "Bearer linear-value");

        let Resolved::Stdio { env, .. } =
            resolve("local", &local_with("${secret:github}"), start).unwrap()
        else {
            panic!("a stdio entry resolved to something else");
        };
        assert_eq!(env, vec![("TOKEN".to_string(), "github-value".to_string())]);

        assert_eq!(
            *recorded.0.lock().unwrap(),
            vec![
                (
                    "linear".to_string(),
                    Scope::Workspace,
                    Some("mcp.example.com".to_string())
                ),
                ("github".to_string(), Scope::Workspace, None),
            ]
        );
    }

    #[test]
    fn an_oauth_client_secret_is_filled_in_like_a_header() {
        let recorded = Recorded::default();
        let start = Fill::Start {
            credentials: Some(&recorded),
            layer: Scope::Global,
        };
        let server = ServerConfig::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::new(),
            oauth: Some(OAuthClient {
                client_id: Some("abc123".into()),
                client_secret: Some("${secret:tracker}".into()),
                callback_port: Some(8080),
                scopes: vec!["read".into()],
                ..OAuthClient::default()
            }),
            disabled: false,
        };

        let Resolved::Http { oauth, .. } = resolve("remote", &server, start).unwrap() else {
            panic!("an HTTP entry resolved to something else");
        };
        assert_eq!(
            oauth,
            Some(OAuthClient {
                client_id: Some("abc123".into()),
                client_secret: Some("tracker-value".into()),
                callback_port: Some(8080),
                scopes: vec!["read".into()],
                ..OAuthClient::default()
            })
        );
        assert_eq!(
            *recorded.0.lock().unwrap(),
            vec![(
                "tracker".to_string(),
                Scope::Global,
                Some("mcp.example.com".to_string())
            )]
        );

        // Compared as written, so a reload doesn't read the keychain, and a
        // changed client id restarts the server.
        let Resolved::Http { oauth, .. } = resolve("remote", &server, Fill::Compare).unwrap()
        else {
            panic!("an HTTP entry resolved to something else");
        };
        assert_eq!(
            oauth.and_then(|o| o.client_secret).as_deref(),
            Some("${secret:tracker}")
        );
    }

    #[test]
    fn a_comparison_never_asks_for_a_saved_credential() {
        // Asking is a keychain read, and a reload compares every server on
        // every folder switch.
        let Resolved::Http { headers, .. } = resolve(
            "remote",
            &remote_with("Bearer ${secret:linear}"),
            Fill::Compare,
        )
        .unwrap() else {
            panic!("an HTTP entry resolved to something else");
        };
        assert_eq!(headers["Authorization"], "Bearer ${secret:linear}");
    }

    #[test]
    fn a_saved_credential_is_refused_on_a_command_line_or_in_a_url() {
        let recorded = Recorded::default();
        let start = Fill::Start {
            credentials: Some(&recorded),
            layer: Scope::Global,
        };
        let in_args = ServerConfig::Stdio {
            command: "npx".into(),
            args: vec!["--token".into(), "${secret:github}".into()],
            env: BTreeMap::new(),
            disabled: false,
        };
        let err = resolve("local", &in_args, start).unwrap_err();
        assert!(err.starts_with("args[1]"), "{err}");

        let in_url = ServerConfig::Http {
            url: "https://mcp.example.com/?key=${secret:linear}".into(),
            headers: BTreeMap::new(),
            oauth: None,
            disabled: false,
        };
        assert!(resolve("remote", &in_url, start)
            .unwrap_err()
            .starts_with("url"));
        assert!(recorded.0.lock().unwrap().is_empty());
    }

    #[test]
    fn without_a_credential_store_a_saved_credential_says_what_to_use_instead() {
        let err = resolve("local", &local_with("${secret:github}"), STARTED).unwrap_err();
        assert!(err.contains("env TOKEN"), "{err}");
        assert!(err.contains("${VAR}"), "{err}");
    }

    #[test]
    fn saving_a_credential_restarts_the_servers_that_use_it_and_no_others() {
        let using = remote_with("Bearer ${secret:linear}");
        let other = remote_with("Bearer ${secret:linear-work}");
        assert!(Restart::Using("linear").includes("a", &using));
        assert!(!Restart::Using("linear").includes("b", &other));
    }

    #[test]
    fn a_server_nobody_placed_in_a_layer_counts_as_a_projects() {
        assert_eq!(McpConfig::default().layer_of("anything"), Scope::Workspace);
    }

    #[test]
    fn a_header_can_name_an_environment_variable_instead_of_holding_the_secret() {
        // Unique per test: these mutate process-wide state, and the suite runs
        // its tests in parallel threads.
        std::env::set_var("TAURUS_TEST_MCP_TOKEN", "s3cret");
        let headers = headers_of(&BTreeMap::from([(
            "Authorization".to_string(),
            "Bearer ${TAURUS_TEST_MCP_TOKEN}".to_string(),
        )]))
        .unwrap();

        let value = &headers[&HeaderName::from_static("authorization")];
        assert_eq!(value.to_str().unwrap(), "Bearer s3cret");
        assert!(
            value.is_sensitive(),
            "a credential header must not be printable by a stray {{:?}}"
        );
    }

    #[test]
    fn a_literal_header_still_passes_through_unchanged() {
        // The format's whole point is that someone else's config pastes in.
        let headers = headers_of(&BTreeMap::from([(
            "X-Api-Key".to_string(),
            "literal-value".to_string(),
        )]))
        .unwrap();
        assert_eq!(
            headers[&HeaderName::from_static("x-api-key")]
                .to_str()
                .unwrap(),
            "literal-value"
        );
    }

    #[test]
    fn an_unset_variable_names_itself_rather_than_sending_an_empty_credential() {
        let err = headers_of(&BTreeMap::from([(
            "Authorization".to_string(),
            "Bearer ${TAURUS_TEST_MCP_DEFINITELY_UNSET}".to_string(),
        )]))
        .unwrap_err();
        assert!(err.contains("TAURUS_TEST_MCP_DEFINITELY_UNSET"), "{err}");
        assert!(err.contains("Authorization"), "{err}");
    }

    #[tokio::test]
    async fn an_unreachable_http_server_is_recorded_and_skipped() {
        let manager = McpManager::new();
        let mut config = McpConfig::default();
        config.servers.insert(
            "remote".into(),
            ServerConfig::Http {
                // Reserved by RFC 2606, so this cannot accidentally resolve.
                url: "http://mcp.invalid/mcp".into(),
                headers: Default::default(),
                oauth: None,
                disabled: false,
            },
        );

        assert!(manager.connect_all(&config).await.is_empty());
        let statuses = manager.statuses().await;
        assert_eq!(statuses.len(), 1);
        assert!(!statuses[0].connected);
        assert!(
            statuses[0].error.is_some(),
            "the reason has to reach the user, not just the log"
        );
    }

    #[tokio::test]
    async fn a_disabled_server_is_listed_but_never_started() {
        // Both halves matter. Starting it would defeat the switch; leaving it
        // out of the list made a server someone had turned off indistinguishable
        // from one that was never configured, and the only way to tell was to go
        // and read the file.
        let manager = McpManager::new();
        let mut config = McpConfig::default();
        config.servers.insert(
            "off".into(),
            ServerConfig::Stdio {
                command: "definitely-not-a-real-program-xyz".into(),
                args: vec![],
                env: Default::default(),
                disabled: true,
            },
        );
        assert!(manager.connect_all(&config).await.is_empty());

        let statuses = manager.statuses().await;
        assert_eq!(statuses.len(), 1);
        assert!(statuses[0].disabled);
        assert!(!statuses[0].connected);
        assert!(
            statuses[0].error.is_none(),
            "switched off is not a failure: {:?}",
            statuses[0].error
        );
    }

    #[tokio::test]
    // Unix only, because on Windows a bare command goes through the `cmd /C`
    // shim that `spawn_command` applies for batch-script launchers. `cmd` starts
    // perfectly well and *it* reports the missing program, so the spawn does not
    // fail with `NotFound` and there is nothing here to recognise. Windows also
    // does not have the problem this message is for: a GUI process there
    // inherits the full user PATH from the registry.
    #[cfg(unix)]
    async fn a_missing_program_is_reported_against_the_path_that_was_searched() {
        // The failure this whole feature keeps tripping over. `npx` is spelled
        // correctly and works in a terminal; an app started from the Dock cannot
        // see it. "No such file or directory (os error 2)" sends people to check
        // the spelling, which was never wrong.
        let manager = McpManager::new();
        let mut config = McpConfig::default();
        config.servers.insert(
            "fs".into(),
            ServerConfig::Stdio {
                command: "definitely-not-a-real-program-xyz".into(),
                args: vec![],
                env: Default::default(),
                disabled: false,
            },
        );

        manager.connect_all(&config).await;
        let error = manager.statuses().await[0].error.clone().unwrap();
        assert!(error.contains("not on this application's PATH"), "{error}");
        assert!(error.contains("It searched:"), "{error}");
        assert!(error.contains("full path"), "{error}");
    }

    #[tokio::test]
    async fn a_stdio_server_can_name_an_environment_variable_instead_of_holding_the_secret() {
        // The documented bargain for HTTP headers, which stdio `env` did not
        // keep: the value was passed through literally, so a committed
        // `"${GITHUB_TOKEN}"` reached the server as those fifteen characters and
        // came back as an authentication failure.
        std::env::set_var("TAURUS_TEST_MCP_STDIO_TOKEN", "s3cret");
        let server = ServerConfig::Stdio {
            command: "definitely-not-a-real-program-xyz".into(),
            args: vec!["${TAURUS_TEST_MCP_STDIO_TOKEN}".into()],
            env: BTreeMap::from([(
                "TOKEN".to_string(),
                "${TAURUS_TEST_MCP_STDIO_TOKEN}".to_string(),
            )]),
            disabled: false,
        };
        // A set variable expands and gets out of the way: what comes back is a
        // complaint about the program, never about the variable. Asserted as the
        // absence of the variable's name rather than the presence of any
        // particular message, because how a missing program fails differs by
        // platform — see the test above.
        let error = probe("t", &server, None, None, Scope::Global)
            .await
            .unwrap_err();
        assert!(
            !error.contains("TAURUS_TEST_MCP_STDIO_TOKEN"),
            "a variable that is set must not be reported as a problem: {error}"
        );

        let unset = ServerConfig::Stdio {
            command: "echo".into(),
            args: vec![],
            env: BTreeMap::from([(
                "TOKEN".to_string(),
                "${TAURUS_TEST_MCP_STDIO_DEFINITELY_UNSET}".to_string(),
            )]),
            disabled: false,
        };
        let error = probe("t", &unset, None, None, Scope::Global)
            .await
            .unwrap_err();
        assert!(
            error.contains("TAURUS_TEST_MCP_STDIO_DEFINITELY_UNSET"),
            "{error}"
        );
        assert!(
            error.contains("TOKEN"),
            "the key has to be named too: {error}"
        );
    }

    /// What this binary does when a test below starts it as a server. See
    /// [`testing`].
    #[test]
    #[ignore = "started as a server by the reload tests, not run on its own"]
    fn stand_in_server() {
        testing::serve();
    }

    fn stand_in(tools: &[&str]) -> ServerConfig {
        testing::stand_in("tests::stand_in_server", tools)
    }

    fn config_of(entries: impl IntoIterator<Item = (&'static str, ServerConfig)>) -> McpConfig {
        McpConfig {
            servers: entries
                .into_iter()
                .map(|(name, server)| (name.to_string(), server))
                .collect(),
            layers: BTreeMap::new(),
            invalid: BTreeMap::new(),
        }
    }

    /// Starting a server with no saved credentials to give it.
    const STARTED: Fill<'static> = Fill::Start {
        credentials: None,
        layer: Scope::Global,
    };

    /// The process id behind a tool, which the stand-in answers every call
    /// with.
    async fn pid_behind(tools: &[Arc<dyn Tool>], name: &str) -> Result<String, ToolError> {
        let dir = tempfile::TempDir::new().unwrap();
        let tool = tools
            .iter()
            .find(|tool| tool.name() == name)
            .unwrap_or_else(|| panic!("no tool called {name}"));
        let out = tool
            .execute(serde_json::json!({}), &ctx_in(dir.path()))
            .await?;
        Ok(out.to_text().into_owned())
    }

    fn kept(plan: &Plan) -> Vec<&str> {
        plan.kept().collect()
    }

    #[tokio::test]
    async fn a_servers_prompts_are_listed_and_rendered() {
        let manager = McpManager::new();
        let config = config_of([("hi", stand_in(&["search", "prompt:greet"]))]);
        manager.connect_all(&config).await;

        let prompts = manager.prompts().await;
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].server, "hi");
        assert_eq!(prompts[0].name, "greet");
        assert!(prompts[0].arguments[0].required);
        assert_eq!(manager.statuses().await[0].prompts, ["greet"]);

        let text = manager
            .get_prompt(
                "hi",
                "greet",
                BTreeMap::from([("who".to_string(), "Ada".to_string())]),
            )
            .await
            .unwrap();
        assert_eq!(text, "Hello, Ada");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disconnecting_ends_what_a_launcher_started_and_not_only_the_launcher() {
        /*
         * `npx` and `uvx` are the launcher, and the server is their child.
         * Ending the launcher alone left the server running. Played here by a
         * shell that starts the stand-in and, beside it, something that writes
         * a marker unless the whole tree is ended. The stand-in itself exits
         * once its stdin closes, so the marker is what tells the two apart.
         */
        let dir = tempfile::TempDir::new().unwrap();
        let alive = dir.path().join("alive");
        let ServerConfig::Stdio {
            command, args, env, ..
        } = stand_in(&["search"])
        else {
            unreachable!("the stand-in is a stdio server");
        };
        let quoted: Vec<String> = std::iter::once(&command)
            .chain(&args)
            .map(|word| format!("'{word}'"))
            .collect();
        // `; wait` keeps the shell from exec-ing into the server, so the
        // server is the launcher's child the way it is under `npx`.
        let line = format!(
            "(sleep 3 && touch '{}') </dev/null >/dev/null 2>&1 & {}; wait",
            alive.display(),
            quoted.join(" ")
        );
        let launcher = ServerConfig::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), line],
            env,
            disabled: false,
        };

        let manager = McpManager::new();
        manager
            .connect_all(&config_of([("npx-like", launcher)]))
            .await;
        let statuses = manager.statuses().await;
        assert!(statuses[0].connected, "{:?}", statuses[0].error);

        manager.shutdown().await;
        for _ in 0..100 {
            assert!(
                !alive.exists(),
                "something the launcher started outlived the disconnect"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn a_server_without_prompts_is_not_asked_for_them() {
        // The stand-in answers an unknown method with an error, so asking
        // would be a warning in the log for every server that has none.
        let manager = McpManager::new();
        manager
            .connect_all(&config_of([("plain", stand_in(&["search"]))]))
            .await;
        assert!(manager.prompts().await.is_empty());
    }

    #[tokio::test]
    async fn compacting_rewraps_a_kept_server_without_restarting_it() {
        let manager = McpManager::new();
        let config = config_of([("notes", stand_in(&["search"]))]);
        let tools = manager.connect_all(&config).await;
        let tool = namespaced("notes", "search");
        let before = pid_behind(&tools, &tool).await.unwrap();
        assert_eq!(
            tools[0].input_schema()["properties"]["q"]["description"],
            "What to ask. Any text."
        );

        manager.set_compact(true);
        let plan = manager.plan(&config, Restart::Changed).await;
        assert_eq!(kept(&plan), ["notes"]);
        let after = manager.reconnect(&config, &plan).await;

        assert_eq!(pid_behind(&after, &tool).await.unwrap(), before);
        assert!(
            !Arc::ptr_eq(&tools[0], &after[0]),
            "rebuilt for the new setting"
        );
        assert_eq!(
            after[0].input_schema()["properties"]["q"]["description"],
            "What to ask."
        );

        // And left alone on the next reload, the setting unchanged.
        let plan = manager.plan(&config, Restart::Changed).await;
        let again = manager.reconnect(&config, &plan).await;
        assert!(Arc::ptr_eq(&after[0], &again[0]));
    }

    #[tokio::test]
    async fn catalogs_report_raw_schemas_whatever_the_setting() {
        let manager = McpManager::new();
        manager.set_compact(true);
        manager
            .connect_all(&config_of([("notes", stand_in(&["search"]))]))
            .await;
        let catalogs = manager.catalogs().await;
        assert_eq!(
            catalogs["notes"][0].input_schema["properties"]["q"]["description"],
            "What to ask. Any text."
        );
        assert_eq!(catalogs["notes"][0].name, namespaced("notes", "search"));
    }

    #[tokio::test]
    async fn a_reload_leaves_a_server_whose_entry_did_not_change_running() {
        // The reason a reload is not a restart. A folder switch reloads every
        // server, and four global ones took 1.7 seconds to come back while
        // nothing about them had changed.
        let manager = McpManager::new();
        let config = config_of([("notes", stand_in(&["search"]))]);
        let tools = manager.connect_all(&config).await;
        let tool = namespaced("notes", "search");
        let before = pid_behind(&tools, &tool).await.unwrap();

        let plan = manager.plan(&config, Restart::Changed).await;
        assert_eq!(kept(&plan), ["notes"]);
        assert!(plan.keeps_tool(&tool));
        let after = manager.reconnect(&config, &plan).await;

        assert_eq!(pid_behind(&after, &tool).await.unwrap(), before);
        assert!(
            Arc::ptr_eq(&tools[0], &after[0]),
            "a kept server hands back the tools it already registered"
        );
        let statuses = manager.statuses().await;
        assert!(statuses[0].connected);
        assert_eq!(statuses[0].tools, ["search"]);
    }

    #[tokio::test]
    async fn a_server_whose_entry_changed_is_stopped_and_started_again() {
        let manager = McpManager::new();
        let config = config_of([
            ("notes", stand_in(&["search"])),
            ("git", stand_in(&["log"])),
        ]);
        let tools = manager.connect_all(&config).await;
        let log = namespaced("git", "log");
        let before = pid_behind(&tools, &log).await.unwrap();

        // One variable more is a different process environment, and so a
        // different server, though the command line reads the same.
        let mut changed = stand_in(&["log"]);
        if let ServerConfig::Stdio { env, .. } = &mut changed {
            env.insert("GIT_DIR".into(), "elsewhere".into());
        }
        let edited = config_of([("notes", stand_in(&["search"])), ("git", changed)]);
        let plan = manager.plan(&edited, Restart::Changed).await;
        assert_eq!(kept(&plan), ["notes"]);
        assert!(!plan.keeps_tool(&log));
        let after = manager.reconnect(&edited, &plan).await;

        assert_ne!(pid_behind(&after, &log).await.unwrap(), before);
        assert!(
            pid_behind(&tools, &log).await.is_err(),
            "the old process is still answering"
        );
        assert_eq!(after.len(), 2);
    }

    #[tokio::test]
    async fn a_variable_an_entry_names_is_compared_by_its_value() {
        // `${TOKEN}` reads the same before and after the token changes, and a
        // server started with the old one goes on using it.
        std::env::set_var("TAURUS_TEST_MCP_RELOAD_TOKEN", "first");
        let manager = McpManager::new();
        let mut server = stand_in(&["search"]);
        if let ServerConfig::Stdio { env, .. } = &mut server {
            env.insert("TOKEN".into(), "${TAURUS_TEST_MCP_RELOAD_TOKEN}".into());
        }
        let config = config_of([("notes", server)]);
        manager.connect_all(&config).await;
        assert_eq!(
            kept(&manager.plan(&config, Restart::Changed).await),
            ["notes"]
        );

        std::env::set_var("TAURUS_TEST_MCP_RELOAD_TOKEN", "second");
        assert!(kept(&manager.plan(&config, Restart::Changed).await).is_empty());
    }

    #[tokio::test]
    async fn a_removed_server_is_stopped_and_an_added_one_started() {
        let manager = McpManager::new();
        let tools = manager
            .connect_all(&config_of([("old", stand_in(&["gone"]))]))
            .await;

        let config = config_of([("new", stand_in(&["here"]))]);
        let plan = manager.plan(&config, Restart::Changed).await;
        assert!(kept(&plan).is_empty());
        let after = manager.reconnect(&config, &plan).await;

        assert!(pid_behind(&after, &namespaced("new", "here")).await.is_ok());
        assert!(
            pid_behind(&tools, &namespaced("old", "gone"))
                .await
                .is_err(),
            "a server taken out of the file is still running"
        );
        let names: Vec<String> = manager
            .statuses()
            .await
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["new"], "and still listed");
    }

    /// A manager whose tools go into a registry it can reach, with `config`
    /// connected and registered as the host would.
    async fn registered(config: &McpConfig) -> (McpManager, Arc<RwLock<ToolRegistry>>) {
        let registry = Arc::new(RwLock::new(ToolRegistry::new()));
        let manager = McpManager::new().with_registry(registry.clone());
        let tools = manager.connect_all(config).await;
        let mut live = registry.write().await;
        for tool in tools {
            live.register(tool);
        }
        drop(live);
        (manager, registry)
    }

    #[tokio::test]
    async fn a_server_found_dead_takes_its_tools_out_of_the_registry() {
        // The finding this closes: the panel learned of the death, but the
        // tools stayed registered, so every later turn offered the model tools
        // that could only fail. A server beside it is no business of the call.
        let config = config_of([
            ("notes", stand_in(&["search", "write"])),
            ("git", stand_in(&["log"])),
        ]);
        let (manager, registry) = registered(&config).await;
        let tools: Vec<Arc<dyn Tool>> = {
            let live = registry.read().await;
            live.names().filter_map(|name| live.get(name)).collect()
        };
        let notes = manager.connections.read().await["notes"].clone();
        notes._child.as_ref().unwrap().0.ender().end_now().unwrap();

        // The call that finds out still names the server and the way back.
        let error = pid_behind(&tools, &namespaced("notes", "search"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("'notes' server"), "{error}");
        assert!(error.contains("Reconnect"), "{error}");

        let names: Vec<String> = registry.read().await.names().map(String::from).collect();
        assert_eq!(names, [namespaced("git", "log")]);
        assert!(pid_behind(&tools, &namespaced("git", "log")).await.is_ok());
    }

    #[tokio::test]
    async fn a_tool_from_a_replaced_connection_does_not_report_the_new_one_dead() {
        // A turn that started before a reload holds the old connection's
        // tools. Calling one finds its pipe closed, and that is old news: the
        // server under that name now is the new one, and it is fine.
        let config = config_of([("notes", stand_in(&["search"]))]);
        let (manager, registry) = registered(&config).await;
        let search = namespaced("notes", "search");
        let old = registry.read().await.get(&search).unwrap();

        let plan = manager.plan(&config, Restart::All).await;
        let fresh = manager.reconnect(&config, &plan).await;
        {
            let mut live = registry.write().await;
            live.remove(&search);
            for tool in fresh {
                live.register(tool);
            }
        }

        assert!(pid_behind(std::slice::from_ref(&old), &search)
            .await
            .is_err());
        assert!(manager.statuses().await[0].connected);
        let current = registry
            .read()
            .await
            .get(&search)
            .expect("the new tool stayed");
        assert!(pid_behind(&[current], &search).await.is_ok());
    }

    #[tokio::test]
    async fn a_server_that_died_or_never_started_is_retried_rather_than_kept() {
        // A reload is how somebody retries a broken server. Keeping one because
        // its entry had not changed would make Reconnect a button that leaves
        // the thing it is pressed for exactly as it was.
        let manager = McpManager::new();
        let config = config_of([
            ("notes", stand_in(&["search"])),
            (
                "broken",
                ServerConfig::Stdio {
                    command: "definitely-not-a-real-program-xyz".into(),
                    args: vec![],
                    env: BTreeMap::new(),
                    disabled: false,
                },
            ),
        ]);
        let tools = manager.connect_all(&config).await;
        let search = namespaced("notes", "search");
        let before = pid_behind(&tools, &search).await.unwrap();
        // What a tool call that found the pipe closed writes.
        note_gone(
            &mut *manager.status.write().await,
            "notes",
            &"transport closed",
        );

        let plan = manager.plan(&config, Restart::Changed).await;
        assert!(kept(&plan).is_empty(), "kept {:?}", kept(&plan));
        let after = manager.reconnect(&config, &plan).await;

        assert_ne!(pid_behind(&after, &search).await.unwrap(), before);
        let notes = manager
            .statuses()
            .await
            .into_iter()
            .find(|s| s.name == "notes")
            .unwrap();
        assert!(notes.connected);
        assert!(notes.error.is_none(), "{:?}", notes.error);
    }

    #[tokio::test]
    async fn a_restart_that_was_asked_for_happens_whatever_changed() {
        // Reconnect on a server that hung, and a sign-in whose credentials only
        // a new connection reads. Neither changes the entry.
        let manager = McpManager::new();
        let config = config_of([
            ("notes", stand_in(&["search"])),
            ("git", stand_in(&["log"])),
        ]);
        manager.connect_all(&config).await;

        assert_eq!(
            kept(&manager.plan(&config, Restart::Server("git")).await),
            ["notes"]
        );
        assert!(kept(&manager.plan(&config, Restart::All).await).is_empty());
    }

    #[tokio::test]
    async fn a_server_switched_off_is_stopped_and_listed_as_off() {
        let manager = McpManager::new();
        let tools = manager
            .connect_all(&config_of([("notes", stand_in(&["search"]))]))
            .await;

        let mut off = stand_in(&["search"]);
        off.set_disabled(true);
        let config = config_of([("notes", off)]);
        let plan = manager.plan(&config, Restart::Changed).await;
        assert!(kept(&plan).is_empty());
        assert!(manager.reconnect(&config, &plan).await.is_empty());

        assert!(pid_behind(&tools, &namespaced("notes", "search"))
            .await
            .is_err());
        let statuses = manager.statuses().await;
        assert!(statuses[0].disabled);
        assert!(!statuses[0].connected);
    }

    #[tokio::test]
    async fn a_probe_reports_without_registering_anything() {
        // What the Test button is allowed to do. A test that replaced the live
        // connection would mean checking an edit could take a working server
        // down.
        let manager = McpManager::new();
        let server = ServerConfig::Http {
            // Reserved by RFC 2606, so this cannot accidentally resolve.
            url: "http://mcp.invalid/mcp".into(),
            headers: Default::default(),
            oauth: None,
            disabled: false,
        };
        assert!(probe("remote", &server, None, None, Scope::Global)
            .await
            .is_err());
        assert!(
            manager.statuses().await.is_empty(),
            "a probe must leave the manager untouched"
        );
    }

    #[test]
    fn mcp_tools_are_recognisable_by_name_alone() {
        // What lets `reload_mcp` swap the MCP tools out of a registry without
        // rebuilding the built-ins, the skill tools, and the web tools with them.
        assert!(is_mcp_tool(&namespaced("github", "create_issue")));
        assert!(!is_mcp_tool("read_file"));
        assert!(!is_mcp_tool(DRAFT_MCP_TOOL));
    }

    /// Builds a `CallToolResult` the way a server would.
    fn result(content: Vec<ContentBlock>) -> rmcp::model::CallToolResult {
        let mut result = rmcp::model::CallToolResult::success(content);
        result.is_error = Some(false);
        result
    }

    fn png() -> String {
        use base64::Engine;
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(b"and then some pixels");
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn a_screenshot_from_a_server_crosses_as_a_picture() {
        // The gap this whole change exists to close. A server that screenshots
        // a page used to have its entire answer reduced to the eight characters
        // `[image: image/png]`, because there was nowhere for a picture to go.
        let data = png();
        let out = render(&result(vec![
            ContentBlock::text("here is the page"),
            ContentBlock::image(data.clone(), "image/png"),
        ]));

        assert_eq!(out.as_slice().len(), 2);
        assert_eq!(
            out.images().collect::<Vec<_>>(),
            vec![("image/png", data.as_str())]
        );
    }

    #[test]
    fn an_image_the_harness_cannot_send_says_why_instead_of_vanishing() {
        // A server's declared type is as good a guess as a file extension. The
        // block is replaced rather than dropped: a tool whose only answer
        // disappeared reads as a tool that did not work.
        let out = render(&result(vec![ContentBlock::image(
            "not base64 at all!",
            "image/png",
        )]));

        assert!(!out.has_images());
        let text = out.to_text();
        assert!(text.contains("cannot pass on"), "{text}");
        assert!(text.contains("base64"), "{text}");
    }

    #[test]
    fn what_cannot_be_carried_still_says_what_it_was() {
        // A model told `[audio: audio/wav]` knows the call worked and that it
        // cannot listen to the answer. One told nothing concludes it is broken.
        let out = render(&result(vec![ContentBlock::audio("AAAA", "audio/wav")]));
        let text = out.to_text();
        assert!(text.contains("audio/wav"), "{text}");
    }

    #[test]
    fn a_server_that_answered_with_nothing_says_so() {
        // Distinguishable from a call that hung, which is the point.
        let out = render(&result(Vec::new()));
        assert_eq!(out.as_text(), Some("(no output)"));
    }
}
