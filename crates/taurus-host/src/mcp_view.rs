//! What the MCP panel sees, and what it is allowed to send back.
//!
//! A server on disk is a small JSON object; a server on screen is that object
//! plus three things the file does not hold — which layer defines it, whether it
//! connected, and whether the program it names can be found at all. Assembling
//! those here rather than in the frontend keeps the panel from having to
//! reimplement layering, and keeps one answer to "is this working" rather than
//! two that can disagree.
//!
//! # Secrets never make the round trip
//!
//! An `env` or `headers` value is either a `${VAR}` reference, which is a
//! variable name and safe to show, or a literal, which is usually a token. The
//! literal is not sent: the panel is told the key is set and nothing more. A
//! save then sends back the same shape, and a value marked `secret` with nothing
//! typed into it means "leave what is there" — see [`merge_secrets`]. Round-
//! tripping the token instead would put it in the IPC payload, in the frontend's
//! memory, and in any devtools session open at the time, to no purpose: the
//! panel never needs to read a credential to edit the entry it sits in.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use taurus_mcp::{ServerConfig, ServerStatus};

use crate::config::Scope;

/// Which layer defined each server, by name.
pub type LayerOf = BTreeMap<String, Scope>;

/// How a server is reached. The tagged form of the untagged config enum, so the
/// frontend can switch on one field instead of guessing from which are present.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum McpTransport {
    Stdio,
    Http,
}

/// One `env` or `headers` entry, with the value withheld when it is a secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpValue {
    pub key: String,
    /// The `${VAR}` reference, or empty when [`Self::secret`] is set.
    pub value: String,
    /// A literal is being held back. The panel shows that the key is set; a save
    /// that leaves it untouched keeps it.
    pub secret: bool,
    /// Sent by the panel on a value just typed: save it to the keychain as a
    /// saved credential and write the reference instead. Never sent back out.
    /// See [`McpServerDraft::keep_in_keychain`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub keep: Option<bool>,
}

impl McpValue {
    /// Splits a stored value into what is safe to show and what is not.
    ///
    /// The test is whether it names a credential rather than holding one. A
    /// value made of `${…}` references is names, and showing them is the whole
    /// reason the syntax exists — someone has to be able to see *which*
    /// variable or saved credential a server wants. So is a reference behind
    /// an authorization scheme, `Bearer ${secret:linear}`, which is the shape
    /// almost every header takes. Anything else is treated as a credential.
    fn from_stored(key: &str, value: &str) -> Self {
        let is_reference = names_only(value);
        Self {
            key: key.to_string(),
            value: if is_reference {
                value.to_string()
            } else {
                String::new()
            },
            secret: !is_reference,
            keep: None,
        }
    }
}

/// The authorization schemes a header value may start with, which a saved
/// credential leaves in the file: `Bearer ${secret:linear}`.
const SCHEMES: [&str; 3] = ["Bearer ", "Token ", "Basic "];

/// `value` split into its authorization scheme, if it starts with one, and the
/// rest. The scheme keeps its spelling and its trailing space.
fn split_scheme(value: &str) -> (&str, &str) {
    let value = value.trim();
    for scheme in SCHEMES {
        if value
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
        {
            return (&value[..scheme.len()], value[scheme.len()..].trim_start());
        }
    }
    ("", value)
}

/// Whether `value` is one or more `${…}` references, optionally after an
/// authorization scheme, and nothing else that could be a secret.
fn names_only(value: &str) -> bool {
    let (_, mut rest) = split_scheme(value);
    if rest.is_empty() {
        return false;
    }
    while let Some(after) = rest.strip_prefix("${") {
        let Some(end) = after.find('}') else {
            return false;
        };
        rest = after[end + 1..].trim_start();
    }
    rest.is_empty()
}

/// One configured server, as the panel renders it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpServerView {
    pub name: String,
    /// The layer that defines it, and so the file a save writes to.
    pub scope: Scope,
    pub transport: McpTransport,
    /// Stdio only.
    pub command: String,
    /// Stdio only.
    pub args: Vec<String>,
    /// Stdio only.
    pub env: Vec<McpValue>,
    /// HTTP only.
    pub url: String,
    /// HTTP only.
    pub headers: Vec<McpValue>,
    pub disabled: bool,
    /// Where `command` resolves on this application's PATH.
    ///
    /// The question behind almost every stdio failure, answered before the
    /// server is started rather than after it fails. `None` on an entry that has
    /// no command, and on one whose command is not installed — which is the case
    /// worth showing.
    #[ts(optional)]
    pub program: Option<String>,
    /// Whether Taurus holds an OAuth sign-in for this server.
    ///
    /// Always false for a stdio server, which takes its credentials from the
    /// environment and has no browser flow — the MCP authorization
    /// specification says so explicitly. For an HTTP one it is the difference
    /// between the panel offering **Sign in** and offering **Sign out**.
    pub signed_in: bool,
    /// How the last connect went. `None` before the first reload has run.
    #[ts(optional)]
    pub status: Option<ServerStatus>,
    /// What this server's tool schemas add to every request, estimated.
    ///
    /// The number behind the switch beside it. A server is paid for on every
    /// iteration of every turn whether or not the model calls it, and on an 8k
    /// window that is the difference between a harness that works and one that
    /// runs out of room before the conversation starts — so the cost belongs
    /// where the decision to keep it is made, rather than only in the context
    /// account where you go to find out why.
    ///
    /// `None` for a server that is not connected — disabled, failed, or not
    /// yet reloaded. Its tools are not registered, so there is nothing here to
    /// measure, and a `0` would read as "this one is free" rather than "not
    /// known". Filled in by the caller for the same reason `signed_in` is: the
    /// view is built from config, and this needs the live registry.
    #[ts(optional)]
    pub schema_tokens: Option<u32>,
    /// What its tool schemas added to every request the last time it ran, for
    /// a server that isn't running now. Priced as the tools would be
    /// advertised today, compact schemas included.
    ///
    /// `None` for a running server, which has `schema_tokens`, and for one
    /// never seen running with the entry it has now. See `crate::mcp_seen`.
    #[ts(optional)]
    pub last_seen_tokens: Option<u32>,
    /// When that was, in seconds since the Unix epoch. The tools a server
    /// offers can change without its entry changing, so the figure is never
    /// shown without it.
    #[ts(optional, type = "number")]
    pub last_seen_at: Option<u64>,
    /// The plugin this server came with, when it did. The panel can switch
    /// it off, which writes a toggle to your own file, but doesn't edit or
    /// remove it: its definition is the plugin's. See `crate::plugins`.
    #[ts(optional)]
    pub plugin: Option<String>,
}

impl McpServerView {
    pub fn new(
        name: String,
        server: ServerConfig,
        defined_in: &LayerOf,
        status: Option<ServerStatus>,
    ) -> Self {
        // Falls back to the global layer for a server that exists only as a
        // toggle. Editing one writes a real definition, and the global file is
        // where a definition with nothing to override belongs.
        let scope = defined_in.get(&name).copied().unwrap_or(Scope::Global);
        let values = |map: &BTreeMap<String, String>| {
            map.iter()
                .map(|(k, v)| McpValue::from_stored(k, v))
                .collect()
        };

        match server {
            ServerConfig::Stdio {
                command,
                args,
                env,
                disabled,
            } => Self {
                program: resolve_program(&command),
                name,
                scope,
                transport: McpTransport::Stdio,
                command,
                args,
                env: values(&env),
                url: String::new(),
                headers: Vec::new(),
                signed_in: false,
                disabled,
                status,
                schema_tokens: None,
                last_seen_tokens: None,
                last_seen_at: None,
                plugin: None,
            },
            ServerConfig::Http {
                url,
                headers,
                disabled,
                ..
            } => Self {
                name,
                scope,
                transport: McpTransport::Http,
                command: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                url,
                headers: values(&headers),
                // Filled in by the caller, which is the only layer that can see
                // the keychain. See `Host::mcp_servers`.
                signed_in: false,
                disabled,
                program: None,
                status,
                schema_tokens: None,
                last_seen_tokens: None,
                last_seen_at: None,
                plugin: None,
            },
            // Merging resolves a toggle against the server it names, so one that
            // survives to here named nothing. Rendered as an empty stdio entry so
            // the panel can show it, say it is not defined, and let it be fixed
            // in place rather than only in the file.
            ServerConfig::Toggle(toggle) => Self {
                name,
                scope,
                transport: McpTransport::Stdio,
                command: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                url: String::new(),
                headers: Vec::new(),
                signed_in: false,
                disabled: toggle.disabled,
                program: None,
                status,
                schema_tokens: None,
                last_seen_tokens: None,
                last_seen_at: None,
                plugin: None,
            },
        }
    }
}

/// The entry a save or a test is working from, when that is not simply the one
/// being written.
///
/// A rename and a move between layers are the same operation from here: the
/// entry that has to be read for its held-back secrets, and then removed, is not
/// the one at the draft's own name and scope. Carrying both together rather than
/// as two optional fields is what stops one being passed without the other,
/// which would look up the right name in the wrong file.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct McpServerRef {
    pub scope: Scope,
    pub name: String,
}

/// What the panel sends when a server is saved.
///
/// Separate from [`McpServerView`] because it carries less: no status, no
/// resolved program, and values that may be the "unchanged" marker. A save is
/// not the inverse of a read here, and one type pretending to be both would make
/// the secret rule invisible.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct McpServerDraft {
    pub name: String,
    pub scope: Scope,
    pub transport: McpTransport,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<McpValue>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub headers: Vec<McpValue>,
    #[serde(default)]
    pub disabled: bool,
}

impl McpServerDraft {
    /// Where this draft would live if it were not replacing anything.
    ///
    /// The fallback when the panel sends no `previous`, which is what adding a
    /// server does.
    pub fn origin(&self) -> McpServerRef {
        McpServerRef {
            scope: self.scope,
            name: self.name.trim().to_string(),
        }
    }

    /// Moves every value marked [`McpValue::keep`] into the keychain as a saved
    /// credential, and writes the reference in its place.
    ///
    /// Called before a save, so the token never reaches the file. Each is named
    /// after the server and the key, `linear-authorization`, and is for the
    /// server's own host when it has one. An authorization scheme stays in the
    /// file, so `Bearer lin_123` becomes `Bearer ${secret:linear-authorization}`.
    ///
    /// Refused where a saved credential couldn't reach the server, rather than
    /// saved and then refused at connect time: a project's program never gets
    /// one, and an HTTP server needs a host to be pinned to.
    pub fn keep_in_keychain(&mut self, profile_id: &str) -> Result<Vec<String>, String> {
        let stdio = self.transport == McpTransport::Stdio;
        let server = self.name.trim().to_string();
        let values = if stdio {
            &mut self.env
        } else {
            &mut self.headers
        };
        let kept: Vec<&mut McpValue> = values
            .iter_mut()
            .filter(|v| v.keep == Some(true) && !v.value.trim().is_empty())
            .filter(|v| !names_only(&v.value))
            .collect();
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        if stdio && self.scope == Scope::Workspace {
            return Err(
                "A project's own program can't use a saved credential, so this token can't go \
                 in the keychain. Save the server for every project instead, or untick \
                 Keychain to write it into the file."
                    .into(),
            );
        }
        let hosts = if stdio {
            Vec::new()
        } else {
            let host = taurus_tools::expand_env(self.url.trim())
                .ok()
                .and_then(|url| url::Url::parse(&url).ok())
                .and_then(|url| url.host_str().map(str::to_string))
                .ok_or(
                    "Taurus needs the server's URL to know where the token may be sent. \
                     Fill the URL in first.",
                )?;
            vec![host]
        };

        let mut names = Vec::new();
        for value in kept {
            let name = credential_name(&server, &value.key);
            let (scheme, token) = split_scheme(&value.value);
            crate::credentials::save(profile_id, &name, &hosts, Some(token))?;
            value.value = format!("{scheme}${{secret:{name}}}");
            value.keep = None;
            value.secret = false;
            names.push(name);
        }
        Ok(names)
    }

    /// The entry to write, with held-back secrets taken from `existing`.
    pub fn to_config(&self, existing: Option<&ServerConfig>) -> ServerConfig {
        match self.transport {
            McpTransport::Stdio => ServerConfig::Stdio {
                command: self.command.trim().to_string(),
                args: self
                    .args
                    .iter()
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect(),
                env: merge_secrets(&self.env, stored_env(existing)),
                disabled: self.disabled,
            },
            McpTransport::Http => ServerConfig::Http {
                url: self.url.trim().to_string(),
                headers: merge_secrets(&self.headers, stored_headers(existing)),
                // The panel has no fields for it, so what the file says is kept.
                oauth: match existing {
                    Some(ServerConfig::Http { oauth, .. }) => oauth.clone(),
                    _ => None,
                },
                disabled: self.disabled,
            },
        }
    }
}

fn stored_env(existing: Option<&ServerConfig>) -> Option<&BTreeMap<String, String>> {
    match existing {
        Some(ServerConfig::Stdio { env, .. }) => Some(env),
        _ => None,
    }
}

fn stored_headers(existing: Option<&ServerConfig>) -> Option<&BTreeMap<String, String>> {
    match existing {
        Some(ServerConfig::Http { headers, .. }) => Some(headers),
        _ => None,
    }
}

/// Applies the incoming values, keeping the stored secret wherever one was held
/// back and nothing was typed in its place.
///
/// The failure this exists to prevent is a save that silently blanks a token
/// because the form never had it to send back. A key that is renamed loses its
/// held-back value, which is correct: it is a different key, and there is no
/// stored secret for it.
fn merge_secrets(
    incoming: &[McpValue],
    stored: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for entry in incoming {
        let key = entry.key.trim();
        if key.is_empty() {
            continue;
        }
        let value = if entry.secret && entry.value.is_empty() {
            match stored.and_then(|s| s.get(key)) {
                Some(kept) => kept.clone(),
                // Marked secret with nothing behind it: a new key whose value was
                // left blank. Dropped rather than written empty, because an empty
                // credential produces an authentication failure that reads like a
                // wrong one.
                None => continue,
            }
        } else {
            entry.value.clone()
        };
        out.insert(key.to_string(), value);
    }
    out
}

/// The saved credential a typed value becomes: the server and the key,
/// lowercase, with anything a credential's name can't hold made a `-`.
fn credential_name(server: &str, key: &str) -> String {
    let raw = format!("{server}-{key}").to_ascii_lowercase();
    let mut name = String::with_capacity(raw.len());
    for c in raw.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') {
            c
        } else {
            '-'
        };
        if !(c == '-' && name.ends_with('-')) {
            name.push(c);
        }
    }
    name.trim_matches('-').to_string()
}

/// Where `command` is on this application's PATH.
///
/// Skipped for a command that is already a path: the answer is either itself or
/// nothing, and `which` says so.
fn resolve_program(command: &str) -> Option<String> {
    if command.trim().is_empty() {
        return None;
    }
    taurus_tools::login_path::which(command.trim()).map(|p: PathBuf| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio(env: BTreeMap<String, String>) -> ServerConfig {
        ServerConfig::Stdio {
            command: "npx".into(),
            args: vec![],
            env,
            disabled: false,
        }
    }

    #[test]
    fn a_variable_reference_is_shown_and_a_literal_is_not() {
        // Which variable a server wants is the thing you need to see; what the
        // variable contains is the thing that must not travel.
        let reference = McpValue::from_stored("TOKEN", "${GITHUB_TOKEN}");
        assert_eq!(reference.value, "${GITHUB_TOKEN}");
        assert!(!reference.secret);

        let literal = McpValue::from_stored("TOKEN", "ghp_realtokenvalue");
        assert_eq!(literal.value, "");
        assert!(literal.secret);

        // A reference behind a scheme is still only a name, and it's the
        // shape nearly every header is written in.
        let header = McpValue::from_stored("Authorization", "Bearer ${secret:linear}");
        assert_eq!(header.value, "Bearer ${secret:linear}");
        assert!(!header.secret);

        // Anything else beside a reference could be a token.
        let mixed = McpValue::from_stored("Authorization", "sk-live-abc${TOKEN}");
        assert_eq!(mixed.value, "");
        assert!(mixed.secret);
        let literal_after_scheme = McpValue::from_stored("Authorization", "Bearer sk-live-abc");
        assert!(literal_after_scheme.secret);
    }

    #[test]
    fn saving_an_untouched_secret_keeps_it_rather_than_blanking_it() {
        // The bug this whole arrangement is built to avoid: the form never had
        // the token, so a naive save writes back the empty string it was shown
        // and the server starts failing to authenticate.
        let existing = stdio(BTreeMap::from([(
            "TOKEN".to_string(),
            "ghp_realtokenvalue".to_string(),
        )]));
        let draft = McpServerDraft {
            name: "github".into(),
            scope: Scope::Global,
            transport: McpTransport::Stdio,
            command: "npx".into(),
            args: vec![],
            env: vec![McpValue {
                key: "TOKEN".into(),
                value: String::new(),
                secret: true,
                keep: None,
            }],
            url: String::new(),
            headers: vec![],
            disabled: false,
        };

        let ServerConfig::Stdio { env, .. } = draft.to_config(Some(&existing)) else {
            panic!("a stdio draft must write a stdio server");
        };
        assert_eq!(env["TOKEN"], "ghp_realtokenvalue");
    }

    #[test]
    fn typing_a_new_value_over_a_held_back_one_replaces_it() {
        let existing = stdio(BTreeMap::from([(
            "TOKEN".to_string(),
            "old-secret".to_string(),
        )]));
        let draft = McpServerDraft {
            name: "github".into(),
            scope: Scope::Global,
            transport: McpTransport::Stdio,
            command: "npx".into(),
            args: vec![],
            env: vec![McpValue {
                key: "TOKEN".into(),
                value: "${GITHUB_TOKEN}".into(),
                secret: false,
                keep: None,
            }],
            url: String::new(),
            headers: vec![],
            disabled: false,
        };

        let ServerConfig::Stdio { env, .. } = draft.to_config(Some(&existing)) else {
            panic!("a stdio draft must write a stdio server");
        };
        assert_eq!(env["TOKEN"], "${GITHUB_TOKEN}");
    }

    #[test]
    fn saving_from_the_panel_keeps_the_entrys_oauth_client() {
        // The form has no fields for it, so a save that rebuilt the entry
        // from the form alone would drop it, and the next sign-in would
        // register a client the server refuses.
        let client = taurus_mcp::OAuthClient {
            client_id: Some("abc123".into()),
            client_secret: Some("${secret:tracker}".into()),
            callback_port: Some(8080),
            auth_server_metadata_url: Some("https://auth.tracker.example/metadata".into()),
            scopes: vec!["read".into()],
        };
        let existing = ServerConfig::Http {
            url: "https://mcp.tracker.example/mcp".into(),
            headers: BTreeMap::new(),
            oauth: Some(client.clone()),
            disabled: false,
        };
        let draft = McpServerDraft {
            name: "tracker".into(),
            scope: Scope::Global,
            transport: McpTransport::Http,
            command: String::new(),
            args: vec![],
            env: vec![],
            url: "https://mcp.tracker.example/v2/mcp".into(),
            headers: vec![],
            disabled: false,
        };

        let ServerConfig::Http { oauth, .. } = draft.to_config(Some(&existing)) else {
            panic!("an HTTP draft must write an HTTP server");
        };
        assert_eq!(oauth, Some(client));
    }

    #[test]
    fn a_draft_that_replaces_nothing_points_at_its_own_name_and_layer() {
        // What a save falls back to when the panel sends no `previous`, which is
        // what adding a server does. Trimmed, because the name it is looked up
        // by has to be the name it is written under.
        let draft = McpServerDraft {
            name: "  github  ".into(),
            scope: Scope::Workspace,
            transport: McpTransport::Stdio,
            command: "npx".into(),
            args: vec![],
            env: vec![],
            url: String::new(),
            headers: vec![],
            disabled: false,
        };
        let origin = draft.origin();
        assert_eq!(origin.name, "github");
        assert_eq!(origin.scope, Scope::Workspace);
    }

    #[test]
    fn a_new_key_left_blank_is_dropped_rather_than_written_empty() {
        // An empty credential produces an authentication failure that reads like
        // a wrong one, which is a worse half hour than a missing key.
        assert!(merge_secrets(
            &[McpValue {
                key: "TOKEN".into(),
                value: String::new(),
                secret: true,
                keep: None,
            }],
            None,
        )
        .is_empty());
    }

    #[test]
    fn blank_keys_and_blank_arguments_are_not_written() {
        // Both come from a form with a spare row in it, which is how a form with
        // an "add another" button always ends.
        let draft = McpServerDraft {
            name: "fs".into(),
            scope: Scope::Global,
            transport: McpTransport::Stdio,
            command: "  npx  ".into(),
            args: vec!["-y".into(), "   ".into(), "server-fs".into()],
            env: vec![McpValue {
                key: "   ".into(),
                value: "x".into(),
                secret: false,
                keep: None,
            }],
            url: String::new(),
            headers: vec![],
            disabled: false,
        };

        let ServerConfig::Stdio {
            command, args, env, ..
        } = draft.to_config(None)
        else {
            panic!("a stdio draft must write a stdio server");
        };
        assert_eq!(command, "npx");
        assert_eq!(args, vec!["-y", "server-fs"]);
        assert!(env.is_empty());
    }

    #[test]
    fn a_server_carries_the_layer_it_came_from_so_a_save_goes_back_to_it() {
        // Writing a workspace server into the global file would change every
        // other project, and the panel has no way to know that on its own.
        let defined_in = LayerOf::from([("fs".to_string(), Scope::Workspace)]);
        let view = McpServerView::new("fs".into(), stdio(BTreeMap::new()), &defined_in, None);
        assert_eq!(view.scope, Scope::Workspace);
        assert_eq!(view.transport, McpTransport::Stdio);

        // A server nobody claims — one that exists only as a toggle — defaults to
        // the layer where a definition with nothing to override belongs.
        let orphan = McpServerView::new(
            "ghost".into(),
            stdio(BTreeMap::new()),
            &LayerOf::new(),
            None,
        );
        assert_eq!(orphan.scope, Scope::Global);
    }

    #[test]
    fn a_command_that_exists_is_resolved_and_one_that_does_not_is_not() {
        // The line the panel shows under a stdio server. Its absence is the
        // answer to "why did this not start", which is otherwise only findable
        // after a reload.
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let found = McpServerView::new(
            "s".into(),
            ServerConfig::Stdio {
                command: shell.into(),
                args: vec![],
                env: BTreeMap::new(),
                disabled: false,
            },
            &LayerOf::new(),
            None,
        );
        assert!(
            found.program.is_some(),
            "PATH is {}",
            taurus_tools::login_path::current()
        );

        let missing = McpServerView::new(
            "s".into(),
            ServerConfig::Stdio {
                command: "definitely-not-a-real-program-xyz".into(),
                args: vec![],
                env: BTreeMap::new(),
                disabled: false,
            },
            &LayerOf::new(),
            None,
        );
        assert!(missing.program.is_none());
    }

    fn typed(key: &str, value: &str, keep: bool) -> McpValue {
        McpValue {
            key: key.into(),
            value: value.into(),
            secret: false,
            keep: Some(keep),
        }
    }

    fn remote(name: &str, headers: Vec<McpValue>, scope: Scope) -> McpServerDraft {
        McpServerDraft {
            name: name.into(),
            scope,
            transport: McpTransport::Http,
            command: String::new(),
            args: vec![],
            env: vec![],
            url: "https://MCP.Example.com/mcp".into(),
            headers,
            disabled: false,
        }
    }

    #[test]
    fn a_typed_token_goes_to_the_keychain_and_the_file_gets_its_name() {
        let _home = crate::testing::isolated_home();
        let mut draft = remote(
            "Keep Test",
            vec![typed("Authorization", "Bearer tok_123", true)],
            // A project's file is fine for an HTTP server: the credential is
            // pinned to its host.
            Scope::Workspace,
        );
        let names = draft.keep_in_keychain(crate::profile::DEFAULT_ID).unwrap();
        assert_eq!(names, ["keep-test-authorization"]);
        assert_eq!(
            draft.headers[0].value, "Bearer ${secret:keep-test-authorization}",
            "the scheme stays in the file and only the token moves"
        );
        assert_eq!(draft.headers[0].keep, None);

        let to = taurus_tools::Destination {
            layer: Scope::Workspace,
            host: Some("mcp.example.com"),
        };
        use taurus_tools::Credentials;
        assert_eq!(
            crate::credentials::ProfileCredentials
                .reveal("keep-test-authorization", &to)
                .unwrap(),
            "tok_123"
        );
        let elsewhere = taurus_tools::Destination {
            host: Some("other.example"),
            ..to
        };
        assert!(crate::credentials::ProfileCredentials
            .reveal("keep-test-authorization", &elsewhere)
            .is_err());
    }

    #[test]
    fn only_what_was_marked_and_is_a_literal_moves() {
        let _home = crate::testing::isolated_home();
        let mut draft = remote(
            "only-marked",
            vec![
                typed("X-Trace", "on", false),
                typed("Authorization", "Bearer ${secret:linear}", true),
            ],
            Scope::Global,
        );
        assert!(draft
            .keep_in_keychain(crate::profile::DEFAULT_ID)
            .unwrap()
            .is_empty());
        assert_eq!(draft.headers[0].value, "on");
        assert_eq!(draft.headers[1].value, "Bearer ${secret:linear}");
    }

    #[test]
    fn a_projects_program_is_refused_before_anything_is_stored() {
        let _home = crate::testing::isolated_home();
        let mut draft = McpServerDraft {
            name: "local".into(),
            scope: Scope::Workspace,
            transport: McpTransport::Stdio,
            command: "npx".into(),
            args: vec![],
            env: vec![typed("TOKEN", "tok", true)],
            url: String::new(),
            headers: vec![],
            disabled: false,
        };
        let err = draft
            .keep_in_keychain(crate::profile::DEFAULT_ID)
            .unwrap_err();
        assert!(err.contains("project's own program"), "{err}");
        assert_eq!(draft.env[0].value, "tok");
        assert!(crate::credentials::load(crate::profile::DEFAULT_ID)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn an_http_server_without_a_url_has_nowhere_to_pin_its_token() {
        let _home = crate::testing::isolated_home();
        let mut draft = remote(
            "nourl",
            vec![typed("Authorization", "tok", true)],
            Scope::Global,
        );
        draft.url = String::new();
        let err = draft
            .keep_in_keychain(crate::profile::DEFAULT_ID)
            .unwrap_err();
        assert!(err.contains("URL"), "{err}");
    }

    #[test]
    fn a_credential_name_is_made_from_the_server_and_the_key() {
        assert_eq!(
            credential_name("GitHub", "GITHUB_TOKEN"),
            "github-github_token"
        );
        assert_eq!(
            credential_name("my server", "X-Api-Key"),
            "my-server-x-api-key"
        );
        assert_eq!(credential_name("a//b", "--k"), "a-b-k");
    }
}
