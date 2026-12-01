//! Signing in to an MCP server that wants OAuth.
//!
//! # Why this exists
//!
//! Taurus could send an HTTP server fixed headers and nothing else, which is
//! enough for a server that issues personal access tokens and enough for
//! nothing else. The ecosystem went the other way: Linear, Sentry, Stripe,
//! Notion, Cloudflare and Google's own Drive server are all hosted and all
//! secured with an OAuth consent flow, so "add an MCP server" meant "add one of
//! the few that still hand out tokens". This is the ceiling that lifts.
//!
//! # What is here and what is not
//!
//! Almost none of the protocol is. `rmcp`'s `auth` feature implements the parts
//! that are specification rather than judgement — protected-resource discovery
//! from the `WWW-Authenticate` challenge, authorization-server metadata, PKCE,
//! dynamic client registration, the RFC 8707 `resource` parameter, RFC 9207
//! issuer validation, and refresh. What is left is the four things it cannot
//! know:
//!
//! 1. **Where the browser comes back to.** A desktop application has no
//!    hosted redirect, so it listens on loopback for exactly one request. See
//!    [`Loopback`].
//! 2. **Where the tokens live.** A refresh token is a long-lived credential and
//!    belongs in the OS keychain, which this crate cannot reach on its own — it
//!    goes through [`taurus_tools::SecretVault`], which the application layer
//!    implements over the credential store.
//! 3. **When to start.** Never on its own. A connection that opened a browser
//!    window because a server returned 401 would be the application taking over
//!    the screen in response to something the user did not do. A server that
//!    needs signing in says so and waits to be asked.
//! 4. **How the token reaches the transport.** See [`Authorized`], which mints
//!    one per request rather than once per connection.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::auth::{
    AuthError, AuthorizationCallback, AuthorizationManager, AuthorizationMetadata, CredentialStore,
    OAuthClientConfig, StoredCredentials,
};
use rmcp::transport::common::client_side_sse::BoxedSseResponse;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
};
use taurus_tools::SecretVault;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::OAuthClient;

/// How long the browser has to come back before the listener gives up.
///
/// Long enough to find a password manager, create an account, and read a
/// consent screen properly; short enough that a window abandoned an hour ago is
/// not still holding a port open.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// How long one connection to the callback port gets to say what it wants.
const REQUEST_WITHIN: Duration = Duration::from_secs(30);

/// The longest request line read from the callback port.
const MAX_REQUEST_LINE: u64 = 16 * 1024;

/// The field in a stored blob that says which server the tokens were issued
/// for. Beside `rmcp`'s own fields, which ignore it.
const RESOURCE_FIELD: &str = "taurus_resource";

/// The field in a stored blob that says whose client the tokens were issued
/// to: [`CONFIGURED`] for one the entry named, anything else for one Taurus
/// registered. Tokens only refresh under the client they were issued to, so a
/// sign-in made under one isn't handed to the other.
const CLIENT_FIELD: &str = "taurus_client";
const CONFIGURED: &str = "configured";
const REGISTERED: &str = "registered";

/// What Taurus calls itself when registering with an authorization server.
///
/// Shown on the consent screen, so it has to be the name the user recognises
/// rather than a crate name.
const CLIENT_NAME: &str = "Taurus";

/// The vault entry one server's credentials live under.
///
/// Namespaced, because [`SecretVault`] is one flat namespace shared with the
/// provider API keys — which are stored under bare provider ids — and an MCP
/// server called `anthropic` must not be able to overwrite one.
pub fn vault_key(server: &str) -> String {
    format!("mcp-oauth:{server}")
}

/// An `rmcp` credential store backed by a [`SecretVault`].
///
/// Everything `rmcp` wants to persist — the access token, the refresh token,
/// the client id it registered, the issuer — travels as one JSON blob under one
/// key. Storing the fields separately would mean a partial write leaving a
/// client id without the refresh token that goes with it, which fails at the
/// next launch rather than at the moment it happened.
///
/// The blob also says which server it's for. The vault key is only the name in
/// `mcp.json`, and an entry can be pointed somewhere else, or shadowed by another
/// layer, under the same name: without this the tokens go wherever the entry
/// points now.
struct VaultStore {
    vault: Arc<dyn SecretVault>,
    key: String,
    /// The server this store hands tokens to.
    resource: String,
    /// Whether the client is one the entry named, rather than one Taurus
    /// registered. Written into the blob; see [`CLIENT_FIELD`].
    configured: bool,
}

/// What a stored blob says about the server it's for.
#[derive(Debug, PartialEq, Eq)]
enum Binding {
    Matches,
    /// Issued for this other server.
    Other(String),
    /// Doesn't say, or can't be read. An entry written before the field
    /// existed reads this way, and there's no telling where its tokens are from.
    Unknown,
}

fn binding(raw: &str, url: &str) -> Binding {
    let stored = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|blob| Some(blob.get(RESOURCE_FIELD)?.as_str()?.to_string()));
    match stored {
        Some(stored) if same_server(&stored, url) => Binding::Matches,
        Some(stored) => Binding::Other(stored),
        None => Binding::Unknown,
    }
}

/// Whether two URLs name one server, however they're spelled: the case of the
/// host, a default port, a trailing slash.
fn same_server(a: &str, b: &str) -> bool {
    let normal = |url: &str| {
        reqwest::Url::parse(url.trim())
            .map(|parsed| parsed.to_string())
            .unwrap_or_else(|_| url.trim().to_string())
            .trim_end_matches('/')
            .to_string()
    };
    normal(a) == normal(b)
}

/// Whether a stored blob was made with the client the entry names now: the
/// same configured client id, or, when the entry names none, a client Taurus
/// registered. A refresh token only works for the client it was issued to, and
/// a configured client's secret mustn't go out beside another client's id.
///
/// A blob without [`CLIENT_FIELD`] predates configured clients, so Taurus
/// registered its client.
fn same_client(raw: &str, client: Option<&str>) -> bool {
    let Ok(blob) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    let configured = blob.get(CLIENT_FIELD).and_then(|c| c.as_str()) == Some(CONFIGURED);
    let stored_id = blob.get("client_id").and_then(|c| c.as_str());
    match client {
        Some(id) => configured && stored_id == Some(id),
        None => !configured,
    }
}

/// The client id an entry names, if it names one that isn't blank.
fn configured_id(client: Option<&OAuthClient>) -> Option<&str> {
    client
        .and_then(|c| c.client_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// A URL for a message: no query, which is where a URL carries a secret.
fn shown(url: &str) -> String {
    match reqwest::Url::parse(url.trim()) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            let _ = parsed.set_password(None);
            parsed.to_string()
        }
        Err(_) => "another address".to_string(),
    }
}

#[async_trait::async_trait]
impl CredentialStore for VaultStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let Some(raw) = self.vault.read(&self.key) else {
            return Ok(None);
        };
        // Checked on every read, since this is what stands between a token and
        // the request `Authorized` puts it on.
        if binding(&raw, &self.resource) != Binding::Matches {
            return Ok(None);
        }
        // A blob that will not parse is treated as absent rather than fatal:
        // the format can change between versions, and the recovery — sign in
        // again — is one the user can perform and an error message is not.
        Ok(serde_json::from_str(&raw).ok())
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let mut blob = serde_json::to_value(&credentials)
            .map_err(|e| AuthError::InternalError(e.to_string()))?;
        if let Some(fields) = blob.as_object_mut() {
            fields.insert(RESOURCE_FIELD.into(), self.resource.clone().into());
            let client = if self.configured {
                CONFIGURED
            } else {
                REGISTERED
            };
            fields.insert(CLIENT_FIELD.into(), client.into());
        }
        let raw = blob.to_string();
        self.vault
            .write(&self.key, &raw)
            .map_err(AuthError::InternalError)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        self.vault
            .erase(&self.key)
            .map_err(AuthError::InternalError)
    }
}

/// Whether this server has credentials stored.
pub fn signed_in(vault: &Arc<dyn SecretVault>, server: &str) -> bool {
    vault.read(&vault_key(server)).is_some()
}

/// Forgets one server's credentials.
///
/// Local only, and the distinction is worth stating where somebody reads it:
/// this removes Taurus's copy, it does not revoke the grant. The authorization
/// server still lists the application until the user removes it there, which is
/// what the panel says when it offers this.
pub fn sign_out(vault: &Arc<dyn SecretVault>, server: &str) -> Result<(), String> {
    vault.erase(&vault_key(server))
}

/// A one-shot HTTP listener on loopback, for the redirect to come back to.
///
/// A desktop application has nowhere hosted to send a browser, and loopback is
/// what OAuth 2.1 permits a native client instead. Bound before the
/// authorization URL is built, because the port is part of the redirect URI and
/// the redirect URI is registered with the authorization server.
///
/// Port zero: the OS picks. A fixed port would collide with a second window, and
/// worse, would let anything else on the machine claim it first and receive an
/// authorization code meant for this process. It's used only when an entry's
/// `oauth.callbackPort` names one, because a client registered ahead of time
/// may have been registered with exactly one redirect URI.
struct Loopback {
    listener: TcpListener,
    port: u16,
    /// The host the redirect URI names. The listener is on 127.0.0.1 either
    /// way; see [`Loopback::bind`].
    host: &'static str,
}

impl Loopback {
    /// `localhost` is for a client the entry names. Claude Code sends
    /// `http://localhost:<port>/callback`, so that's what a plugin's client was
    /// registered with, and an authorization server may compare the host as
    /// text. A client Taurus registers itself is registered with 127.0.0.1,
    /// which can't resolve anywhere else.
    async fn bind(port: Option<u16>, localhost: bool) -> Result<Self, String> {
        // 127.0.0.1 rather than 0.0.0.0. The difference is whether the rest of
        // the network can reach the socket the authorization code arrives on.
        let listener = TcpListener::bind(("127.0.0.1", port.unwrap_or(0)))
            .await
            .map_err(|e| match port {
                Some(port) => format!(
                    "could not listen on port {port}, which the server's OAuth settings name \
                     for the browser to come back to: {e}. Close whatever holds it and try again."
                ),
                None => format!("could not listen for the browser to come back: {e}"),
            })?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("could not read the callback port: {e}"))?
            .port();
        let host = if localhost { "localhost" } else { "127.0.0.1" };
        Ok(Self {
            listener,
            port,
            host,
        })
    }

    fn redirect_uri(&self) -> String {
        format!("http://{}:{}/callback", self.host, self.port)
    }

    /// Waits for the browser, and answers it with something readable.
    ///
    /// Returns the full callback URL, which is what `rmcp` parses the code,
    /// state and issuer out of. Only the request line is read: everything
    /// needed is in it, and reading headers would mean deciding what to do
    /// about a client that sends none.
    ///
    /// Anything can connect to a port on loopback, and something usually does:
    /// a browser opens a spare connection and says nothing on it, or asks for
    /// `/favicon.ico`. So every connection is read at once and on its own, none
    /// can hold up another, and only a request for the callback carrying this
    /// sign-in's `state` ends the wait. `expected_state` is `None` only when the
    /// authorization URL had none to compare with.
    async fn wait(self, expected_state: Option<String>) -> Result<String, String> {
        let port = self.port;
        let waiting = async {
            let mut reading = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = self.listener.accept() => {
                        let (stream, _) = accepted
                            .map_err(|e| format!("the browser could not be answered: {e}"))?;
                        reading.spawn(read_callback(stream, port, expected_state.clone()));
                    }
                    Some(read) = reading.join_next(), if !reading.is_empty() => {
                        if let Ok(Some(url)) = read {
                            return Ok(url);
                        }
                    }
                }
            }
        };
        tokio::time::timeout(CALLBACK_TIMEOUT, waiting)
            .await
            .map_err(|_| "the browser did not come back within five minutes".to_string())?
    }
}

/// Reads one connection, and answers it. The callback URL when that's what it
/// was, and `None` for anything else on the port.
async fn read_callback(
    stream: tokio::net::TcpStream,
    port: u16,
    expected_state: Option<String>,
) -> Option<String> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut limited = (&mut reader).take(MAX_REQUEST_LINE);
    tokio::time::timeout(REQUEST_WITHIN, limited.read_line(&mut line))
        .await
        .ok()?
        .ok()?;

    // `GET /callback?code=…&state=… HTTP/1.1`
    let target = line.split_whitespace().nth(1)?;
    let url = format!("http://127.0.0.1:{port}{target}");
    let parsed = reqwest::Url::parse(&url).ok()?;
    let state = query_value(&parsed, "state");
    let ours = parsed.path() == "/callback"
        && expected_state
            .as_deref()
            .is_none_or(|expected| state.as_deref() == Some(expected));

    // Answered before the token exchange rather than after it, so the tab
    // stops spinning while the exchange happens. So it can't say the sign-in
    // worked: what the exchange does with the code is reported in the window
    // that started this, which is where the user is going next.
    let (status, heading, text) = if !ours {
        (
            "404 Not Found",
            "Not found",
            "This isn't a page Taurus serves.",
        )
    } else if callback_error(&url).is_some() {
        (
            "200 OK",
            "Not signed in",
            "The sign-in didn't go through. Go back to Taurus to see why.",
        )
    } else {
        (
            "200 OK",
            "Back to Taurus",
            "You can close this tab. Taurus is finishing the sign-in.",
        )
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8>\
         <title>{heading}</title>\
         <body style=\"font:16px system-ui;padding:3rem;max-width:32rem\">\
         <h1>{heading}</h1>\
         <p>{text}</p>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let mut stream = reader.into_inner();
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.flush().await;

    ours.then_some(url)
}

fn query_value(url: &reqwest::Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

/// What the authorization server said went wrong, when a callback carries an
/// error rather than a code. Refusing consent is the common one.
fn callback_error(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let error = query_value(&parsed, "error")?;
    Some(query_value(&parsed, "error_description").unwrap_or(error))
}

/// A sign-in part way through: the URL to send the browser to, and the wait.
///
/// Split in two because the middle of it belongs to a layer that can reach the
/// desktop. This crate knows how to talk to an authorization server and has no
/// way to open a browser window; the application layer has the opposite pair.
pub struct SignIn {
    pub authorization_url: String,
    manager: AuthorizationManager,
    loopback: Loopback,
}

impl SignIn {
    /// Discovers, registers, and works out where to send the browser.
    ///
    /// `challenge` is the `WWW-Authenticate` header from the 401 that started
    /// this, when there was one. It carries the protected-resource metadata URL
    /// and the scopes this particular resource wants, both of which are better
    /// than anything that can be guessed from the server's URL alone — see the
    /// scope selection strategy in the MCP authorization specification.
    ///
    /// `client` is the entry's `oauth` block, with its variables filled in.
    /// When it names a client id, that client signs in and nothing is
    /// registered. When it names an authorization server's metadata, that's
    /// used instead of what discovery finds, and when it names scopes, those
    /// are the ones asked for.
    pub async fn begin(
        url: &str,
        server: &str,
        challenge: Option<&str>,
        vault: Arc<dyn SecretVault>,
        client: Option<&OAuthClient>,
    ) -> Result<Self, String> {
        let configured = configured_id(client);
        let secret = client
            .and_then(|c| c.client_secret.as_deref())
            .filter(|s| !s.is_empty());
        if configured.is_none() && secret.is_some() {
            return Err("`oauth.clientSecret` needs the `clientId` it belongs to".into());
        }
        let port = client.and_then(|c| c.callback_port);
        let loopback = Loopback::bind(port, configured.is_some()).await?;
        let redirect_uri = loopback.redirect_uri();

        let mut manager = AuthorizationManager::new(url)
            .await
            .map_err(|e| describe(e, url))?;

        // The challenge first, because it names the resource metadata document
        // directly. Falling back to discovery from the base URL covers a server
        // that is reachable but has not been asked for anything yet.
        // `None` falls through to discovery from the base URL, which covers a
        // server reachable but not yet asked for anything.
        let named = client.and_then(|c| c.auth_server_metadata_url.as_deref());
        let metadata = if let Some(named) = named {
            // Told rather than discovered. Discovery still runs, for the
            // resource it names, which the authorization request carries; a
            // server that relies on being told may answer it with nothing, and
            // that's not a reason to stop.
            if let Err(e) = manager.resolve_metadata_from_challenge(challenge).await {
                tracing::debug!(%url, "discovery alongside a named authorization server: {e}");
            }
            metadata_from(named).await?
        } else {
            let resolution = manager
                .resolve_metadata_from_challenge(challenge)
                .await
                .map_err(|e| describe(e, url))?;
            // Refused where the metadata was synthesized rather than published.
            // `rmcp` keeps a legacy fallback that guesses endpoints from the base
            // URL, and guessing where to send somebody's credentials is not a thing
            // to do quietly.
            if !resolution.source.is_discovered() {
                return Err(format!(
                    "{url} does not advertise an authorization server, so there is \
                     nothing to sign in to. If it takes a token instead, add it as a header, \
                     and if its authorization server is published elsewhere, name it as \
                     `oauth.authServerMetadataUrl`."
                ));
            }
            resolution.metadata
        };
        // Resolving only reports what it found. Registering or configuring a
        // client reads the endpoints from the manager, and without this finds
        // none and says the server doesn't support authorization.
        manager.set_metadata(metadata);

        let scopes = match client.map(|c| c.scopes.clone()).filter(|s| !s.is_empty()) {
            Some(named) => named,
            None => manager.get_current_scopes().await,
        };
        let borrowed: Vec<&str> = scopes.iter().map(String::as_str).collect();

        if let Some(id) = configured {
            // A client registered ahead of time, which some servers require
            // and which is the only one they'll accept. PKCE still applies:
            // `get_authorization_url` adds the challenge whatever the client,
            // and refuses a server that can't take an S256 one.
            let mut config = OAuthClientConfig::new(id, &redirect_uri).with_scopes(scopes.clone());
            if let Some(secret) = secret {
                config = config.with_client_secret(secret);
            }
            manager
                .configure_client(config)
                .map_err(|e| describe(e, url))?;
        } else {
            // Dynamic registration, which is the only route open to a desktop
            // application without a client of its own. The specification now
            // prefers a Client ID Metadata Document — an https URL the
            // authorization server fetches — and Taurus has nowhere to host
            // one, so this is the fallback the specification keeps for exactly
            // that case.
            manager
                .register_client(CLIENT_NAME, &redirect_uri, &borrowed)
                .await
                .map_err(|e| match e {
                    AuthError::RegistrationFailed(_) => format!(
                        "{url} does not offer dynamic client registration, so Taurus \
                         cannot register itself. A server that issues personal access \
                         tokens can be added with an Authorization header instead, and \
                         one that gave you an OAuth client id can be given it as \
                         `oauth.clientId`."
                    ),
                    other => describe(other, url),
                })?;
        }

        let authorization_url = manager
            .get_authorization_url(&borrowed)
            .await
            .map_err(|e| describe(e, url))?;

        // Attached only now: everything above can fail, and a store wired in
        // earlier would have nothing to write but would exist.
        manager.set_credential_store(VaultStore {
            vault,
            key: vault_key(server),
            resource: url.to_string(),
            configured: configured.is_some(),
        });

        Ok(Self {
            authorization_url,
            manager,
            loopback,
        })
    }

    /// Waits for the browser, exchanges the code, and stores what comes back.
    ///
    /// The issuer check, the state check and PKCE are all `rmcp`'s, applied
    /// inside `handle_callback_url`. What this adds is the reason a failure is
    /// readable: an authorization server's own `error_description` is the most
    /// useful thing available and is passed through rather than flattened.
    pub async fn finish(self) -> Result<(), String> {
        let expected_state = reqwest::Url::parse(&self.authorization_url)
            .ok()
            .and_then(|url| query_value(&url, "state"));
        let url = self.loopback.wait(expected_state).await?;
        // Before `rmcp` sees it, which looks for a code and reports only that
        // there isn't one.
        if let Some(why) = callback_error(&url) {
            return Err(format!("the authorization server refused: {why}"));
        }
        let callback = AuthorizationCallback::from_redirect_url(&url).map_err(|e| match e {
            AuthError::AuthorizationFailed(why) => {
                format!("the authorization server refused: {why}")
            }
            other => other.to_string(),
        })?;

        self.manager
            .exchange_code_for_token_with_issuer(
                &callback.code,
                &callback.csrf_token,
                callback.issuer.as_deref(),
            )
            .await
            .map(|_| ())
            .map_err(|e| match e {
                AuthError::AuthorizationFailed(why) => {
                    format!("the authorization server refused: {why}")
                }
                other => other.to_string(),
            })
    }
}

/// Turns an `rmcp` auth error into something worth reading in a panel.
fn describe(error: AuthError, url: &str) -> String {
    match error {
        AuthError::NoAuthorizationSupport | AuthError::MetadataError(_) => format!(
            "{url} does not advertise an authorization server, so there is nothing \
             to sign in to. If it takes a token instead, add it as a header."
        ),
        AuthError::PkceUnsupported => format!(
            "{url}'s authorization server does not support PKCE, which OAuth 2.1 \
             requires and Taurus will not go without."
        ),
        other => other.to_string(),
    }
}

/// An HTTP client that puts a fresh access token on every request.
///
/// Per request rather than per connection, and that is the whole reason this
/// exists rather than a header set once at connect time. An access token
/// commonly lives an hour and a server connection lives as long as the window
/// does, so a token minted at connect is one that expires mid-session — and the
/// failure it produces is a tool call that returns 401 in the middle of a turn.
/// `get_access_token` refreshes when it needs to, so asking it on every request
/// makes that impossible rather than unlikely.
///
/// The `auth_header` the transport passes in is discarded. It carries whatever
/// was configured statically, and for an OAuth server that is nothing.
#[derive(Clone)]
pub struct Authorized<C> {
    inner: C,
    manager: Arc<tokio::sync::Mutex<AuthorizationManager>>,
}

impl<C> Authorized<C> {
    pub fn new(inner: C, manager: AuthorizationManager) -> Self {
        Self {
            inner,
            manager: Arc::new(tokio::sync::Mutex::new(manager)),
        }
    }

    async fn bearer(&self) -> Option<String> {
        self.manager
            .lock()
            .await
            .get_access_token()
            .await
            .ok()
            .map(|token| format!("Bearer {token}"))
    }
}

impl<C: StreamableHttpClient + Clone + Send + Sync + 'static> StreamableHttpClient
    for Authorized<C>
{
    type Error = C::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        let auth = self.bearer().await;
        self.inner
            .post_message(uri, message, session_id, auth, custom_headers)
            .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        let auth = self.bearer().await;
        self.inner
            .delete_session(uri, session_id, auth, custom_headers)
            .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxedSseResponse, StreamableHttpError<Self::Error>> {
        let auth = self.bearer().await;
        self.inner
            .get_stream(uri, session_id, last_event_id, auth, custom_headers)
            .await
    }
}

/// The manager a connection uses, rebuilt from what is in the vault.
///
/// `Ok(None)` when nothing is stored, which is the ordinary state of a server
/// that has never been signed in to and is what makes the panel say so rather
/// than fail the connection with a 401 nobody can act on.
///
/// An error when something is stored and can't be used here, and the connection
/// stops there with nothing sent to the server. That covers a sign-in made for
/// another URL under this name, and one saved before sign-ins recorded their
/// URL: those can't be told apart from each other, so neither is trusted, and
/// signing in again once is the way forward. It also covers a sign-in made with
/// another OAuth client than the one `client` names, or made with a configured
/// client the entry no longer names: its refresh token belongs to that client.
pub async fn manager_for(
    url: &str,
    server: &str,
    vault: Arc<dyn SecretVault>,
    client: Option<&OAuthClient>,
) -> Result<Option<AuthorizationManager>, String> {
    let Some(raw) = vault.read(&vault_key(server)) else {
        return Ok(None);
    };
    let configured = configured_id(client);
    let secret = client
        .and_then(|c| c.client_secret.as_deref())
        .filter(|s| !s.is_empty());
    match binding(&raw, url) {
        Binding::Matches => {}
        Binding::Other(stored) => {
            return Err(format!(
                "the stored sign-in for '{server}' was made for {}, and this entry points at {}, \
                 so Taurus won't send it there. Press Sign out, then Sign in again, or point the entry back.",
                shown(&stored),
                shown(url)
            ))
        }
        Binding::Unknown => {
            return Err(format!(
                "the stored sign-in for '{server}' doesn't say which server it was made for, so \
                 Taurus won't send it anywhere. Press Sign out, then Sign in again."
            ))
        }
    }
    if !same_client(&raw, configured) {
        return Err(format!(
            "the stored sign-in for '{server}' was made with a different OAuth client than the \
             entry names now, and its tokens only work for that client. Press Sign out, then \
             Sign in again."
        ));
    }

    let unusable = |e: AuthError| {
        format!("the stored sign-in for '{server}' couldn't be prepared: {e}. If this keeps happening, press Sign out, then Sign in again.")
    };
    let mut manager = AuthorizationManager::new(url).await.map_err(unusable)?;
    // Before the store is read, which otherwise discovers the authorization
    // server to check the tokens against, and finds nothing for a server that
    // has to be told.
    if let Some(named) = client.and_then(|c| c.auth_server_metadata_url.as_deref()) {
        let metadata = metadata_from(named)
            .await
            .map_err(|e| format!("the stored sign-in for '{server}' couldn't be prepared: {e}"))?;
        manager.set_metadata(metadata);
    }
    manager.set_credential_store(VaultStore {
        vault,
        key: vault_key(server),
        resource: url.to_string(),
        configured: configured.is_some(),
    });
    // Loads the stored client id and tokens. False means they're gone: the
    // server's authorization server has changed, so they no longer apply.
    if !manager.initialize_from_store().await.map_err(unusable)? {
        return Err(format!(
            "the stored sign-in for '{server}' no longer applies: its authorization server has \
             changed. Press Sign out, then Sign in again."
        ));
    }
    // `initialize_from_store` sets up the stored client id alone. A configured
    // client's secret lives in the entry, not the blob, and a refresh for a
    // confidential client fails without it.
    if let (Some(id), Some(secret)) = (configured, secret) {
        let config = OAuthClientConfig::new(id, url).with_client_secret(secret);
        manager.configure_client(config).map_err(unusable)?;
    }
    Ok(Some(manager))
}

/// How long fetching a named metadata document may take.
const METADATA_WITHIN: Duration = Duration::from_secs(30);

/// The authorization server metadata at `named`, an entry's
/// `oauth.authServerMetadataUrl`.
///
/// Fetched without following redirects, since the point of naming it is that
/// this is the document, and only from `https` or loopback. Its `issuer`, when
/// it has one, has to be the URL's own origin or a prefix of it, the same
/// relation RFC 8414 sets between an issuer and where its metadata lives, so a
/// document can't claim to speak for an authorization server elsewhere.
async fn metadata_from(named: &str) -> Result<AuthorizationMetadata, String> {
    if !crate::config::metadata_url_allowed(named) {
        return Err(format!(
            "oauth.authServerMetadataUrl has to be an https URL (or http on loopback), not {named}"
        ));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(METADATA_WITHIN)
        .build()
        .map_err(|e| format!("couldn't prepare to fetch {named}: {e}"))?;
    let response = client
        .get(named)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("couldn't fetch the authorization server metadata at {named}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "the authorization server metadata at {named} answered {}",
            response.status()
        ));
    }
    let metadata: AuthorizationMetadata = response
        .json()
        .await
        .map_err(|e| format!("the document at {named} isn't authorization server metadata: {e}"))?;
    if let Some(issuer) = metadata.issuer.as_deref() {
        if !issuer_covers(issuer, named) {
            return Err(format!(
                "the authorization server metadata at {named} names {issuer} as its issuer, \
                 which isn't where it was fetched from"
            ));
        }
    }
    Ok(metadata)
}

/// Whether `issuer` is the origin of `fetched_from`, or that origin and a path
/// the fetched URL's path starts with or ends with (the RFC 8414 inserted form
/// and the OpenID Connect appended form).
fn issuer_covers(issuer: &str, fetched_from: &str) -> bool {
    let (Ok(issuer), Ok(fetched)) = (
        reqwest::Url::parse(issuer),
        reqwest::Url::parse(fetched_from),
    ) else {
        return false;
    };
    if issuer.origin() != fetched.origin() {
        return false;
    }
    let path = issuer.path().trim_end_matches('/');
    path.is_empty()
        || fetched.path().starts_with(&format!("{path}/"))
        || fetched.path().ends_with(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use taurus_tools::vault::InMemoryVault;

    #[test]
    fn one_servers_credentials_cannot_overwrite_another_secret() {
        // The vault is shared with provider API keys, so an MCP server called
        // `anthropic` must not land on the key for the Anthropic provider.
        assert_eq!(vault_key("anthropic"), "mcp-oauth:anthropic");
        assert_ne!(vault_key("anthropic"), "anthropic");
    }

    #[test]
    fn signing_out_forgets_the_server_and_nothing_else() {
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        vault.write(&vault_key("linear"), "{}").unwrap();
        vault.write(&vault_key("sentry"), "{}").unwrap();

        sign_out(&vault, "linear").unwrap();
        assert!(!signed_in(&vault, "linear"));
        assert!(signed_in(&vault, "sentry"));
    }

    #[test]
    fn signing_out_of_something_never_signed_in_to_succeeds() {
        // The caller asked for it to be gone, and it is.
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        assert!(sign_out(&vault, "linear").is_ok());
    }

    #[tokio::test]
    async fn a_blob_that_will_not_parse_reads_as_nothing_stored() {
        // The format can change between versions, and the recovery — sign in
        // again — is one the user can perform where an error message is not.
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        vault.write(&vault_key("linear"), "not json").unwrap();
        let store = store_for(&vault, "https://linear.example/mcp");
        assert!(store.load().await.unwrap().is_none());
    }

    fn store_for(vault: &Arc<dyn SecretVault>, url: &str) -> VaultStore {
        VaultStore {
            vault: vault.clone(),
            key: vault_key("linear"),
            resource: url.to_string(),
            configured: false,
        }
    }

    fn credentials() -> StoredCredentials {
        serde_json::from_value(serde_json::json!({
            "client_id": "taurus",
            "token_response": null,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_saved_sign_in_is_read_back_only_for_the_server_it_was_for() {
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let store = store_for(&vault, "https://linear.example/mcp");
        store.save(credentials()).await.unwrap();

        assert!(store.load().await.unwrap().is_some());
        // Spelled differently, the same server.
        let respelled = store_for(&vault, "HTTPS://Linear.example:443/mcp/");
        assert!(respelled.load().await.unwrap().is_some());
        // The same name, pointed somewhere else.
        let elsewhere = store_for(&vault, "https://staging.example/mcp");
        assert!(elsewhere.load().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_connection_to_another_url_stops_before_anything_is_sent() {
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        store_for(&vault, "https://linear.example/mcp?key=secret")
            .save(credentials())
            .await
            .unwrap();

        let refused = manager_for("https://staging.example/mcp", "linear", vault, None)
            .await
            .err()
            .expect("the token isn't this server's");

        assert!(refused.contains("Sign in again"), "{refused}");
        assert!(refused.contains("staging.example"), "{refused}");
        assert!(!refused.contains("secret"), "{refused}");
    }

    #[tokio::test]
    async fn a_sign_in_saved_before_urls_were_recorded_asks_to_sign_in_again() {
        // What's in the keychain of everybody who signed in before this: no
        // telling which server it's for, so it goes to none of them.
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let old = serde_json::to_string(&credentials()).unwrap();
        vault.write(&vault_key("linear"), &old).unwrap();

        let store = store_for(&vault, "https://linear.example/mcp");
        assert!(store.load().await.unwrap().is_none());

        let refused = manager_for("https://linear.example/mcp", "linear", vault, None)
            .await
            .err()
            .expect("an unbound sign-in isn't used");
        assert!(refused.contains("Sign in again"), "{refused}");
    }

    #[tokio::test]
    async fn nothing_stored_is_not_an_error() {
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let found = manager_for("https://linear.example/mcp", "linear", vault, None).await;
        assert!(matches!(found, Ok(None)));
    }

    async fn answer_to(port: u16, request: &str) -> String {
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        client.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let _ = client.read_to_string(&mut answer).await;
        answer
    }

    async fn soon<T>(waiting: tokio::task::JoinHandle<T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the wait ended")
            .unwrap()
    }

    #[tokio::test]
    async fn a_connection_that_says_nothing_does_not_hold_up_the_browser() {
        let loopback = Loopback::bind(None, false).await.unwrap();
        let port = loopback.port;
        let waiting = tokio::spawn(loopback.wait(Some("xyz".into())));

        // Connected first and left open, as a browser's spare connection is.
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Bounded, because a connection held up behind the silent one would
        // only be answered once that one's own read gave up.
        tokio::time::timeout(
            Duration::from_secs(5),
            answer_to(port, "GET /callback?code=abc&state=xyz HTTP/1.1\r\n\r\n"),
        )
        .await
        .expect("the browser was answered");

        assert!(soon(waiting).await.unwrap().contains("code=abc"));
    }

    #[tokio::test]
    async fn other_requests_on_the_port_do_not_end_the_sign_in() {
        let loopback = Loopback::bind(None, false).await.unwrap();
        let port = loopback.port;
        let waiting = tokio::spawn(loopback.wait(Some("xyz".into())));

        let favicon = answer_to(port, "GET /favicon.ico HTTP/1.1\r\n\r\n").await;
        assert!(favicon.starts_with("HTTP/1.1 404"), "{favicon}");
        let forged = answer_to(port, "GET /callback?code=evil&state=nope HTTP/1.1\r\n\r\n").await;
        assert!(forged.starts_with("HTTP/1.1 404"), "{forged}");
        answer_to(port, "GET /callback?code=abc&state=xyz HTTP/1.1\r\n\r\n").await;

        assert!(soon(waiting).await.unwrap().contains("code=abc"));
    }

    #[tokio::test]
    async fn refusing_consent_is_not_called_signed_in() {
        let loopback = Loopback::bind(None, false).await.unwrap();
        let port = loopback.port;
        let waiting = tokio::spawn(loopback.wait(Some("xyz".into())));

        let page = answer_to(
            port,
            "GET /callback?error=access_denied&error_description=You%20said%20no&state=xyz \
             HTTP/1.1\r\n\r\n",
        )
        .await;
        let url = soon(waiting).await.unwrap();

        assert!(page.contains("Not signed in"), "{page}");
        assert_eq!(callback_error(&url).as_deref(), Some("You said no"));
    }

    #[test]
    fn a_callback_with_only_an_error_code_still_says_something() {
        assert_eq!(
            callback_error("http://127.0.0.1:1/callback?error=access_denied").as_deref(),
            Some("access_denied")
        );
        assert_eq!(callback_error("http://127.0.0.1:1/callback?code=abc"), None);
    }

    #[tokio::test]
    async fn the_callback_listens_only_on_loopback() {
        // The difference between this and 0.0.0.0 is whether the rest of the
        // network can reach the socket an authorization code arrives on.
        let loopback = Loopback::bind(None, false).await.unwrap();
        let addr = loopback.listener.local_addr().unwrap();
        assert!(addr.ip().is_loopback(), "{addr}");
        assert_ne!(addr.port(), 0, "the OS picks a real port");
        assert!(loopback.redirect_uri().starts_with("http://127.0.0.1:"));
    }

    #[tokio::test]
    async fn the_callback_url_is_rebuilt_from_the_request_line() {
        let loopback = Loopback::bind(None, false).await.unwrap();
        let port = loopback.port;
        let waiting = tokio::spawn(loopback.wait(Some("xyz".into())));

        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        client
            .write_all(b"GET /callback?code=abc&state=xyz&iss=https%3A%2F%2Fa HTTP/1.1\r\n\r\n")
            .await
            .unwrap();

        let url = waiting.await.unwrap().unwrap();
        assert_eq!(
            url,
            format!("http://127.0.0.1:{port}/callback?code=abc&state=xyz&iss=https%3A%2F%2Fa")
        );
    }

    /// One request the stand-in authorization server was sent.
    #[derive(Clone, Debug)]
    struct Seen {
        method: String,
        path: String,
        authorization: Option<String>,
        body: String,
    }

    /// A protected resource and its authorization server on one loopback
    /// port, recording every request, so a test can say what was and wasn't
    /// asked for. It serves what a sign-in needs and nothing more: discovery,
    /// `/register`, and `/token`.
    struct AuthServer {
        base: String,
        seen: Arc<std::sync::Mutex<Vec<Seen>>>,
    }

    impl AuthServer {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (serving, record) = (base.clone(), seen.clone());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(answer(stream, serving.clone(), record.clone()));
                }
            });
            Self { base, seen }
        }

        fn mcp_url(&self) -> String {
            format!("{}/mcp", self.base)
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }

        fn asked_for(&self, path: &str) -> bool {
            self.seen().iter().any(|seen| seen.path == path)
        }
    }

    async fn answer(
        stream: tokio::net::TcpStream,
        base: String,
        seen: Arc<std::sync::Mutex<Vec<Seen>>>,
    ) {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let target = parts.next().unwrap_or_default().to_string();
        let path = target.split('?').next().unwrap_or_default().to_string();
        let (mut length, mut authorization) = (0usize, None);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).await.unwrap();
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                match name.trim().to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse().unwrap_or(0),
                    "authorization" => authorization = Some(value.trim().to_string()),
                    _ => {}
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        let body = String::from_utf8_lossy(&body).into_owned();
        // A registration is answered with the redirect URIs it asked for.
        let redirect_uris = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|asked| asked.get("redirect_uris").cloned())
            .unwrap_or_default();
        seen.lock().unwrap().push(Seen {
            method,
            path: path.clone(),
            authorization,
            body,
        });

        let (status, json) = if path.starts_with("/.well-known/oauth-protected-resource") {
            (
                "200 OK",
                serde_json::json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                }),
            )
        } else if path.starts_with("/.well-known/oauth-authorization-server") {
            (
                "200 OK",
                serde_json::json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": format!("{base}/register"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                }),
            )
        } else if path == "/elsewhere/metadata" {
            // Published where discovery wouldn't look, with endpoints of its
            // own, so a test can tell it was the one used.
            (
                "200 OK",
                serde_json::json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/elsewhere/authorize"),
                    "token_endpoint": format!("{base}/elsewhere/token"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                }),
            )
        } else if path == "/elsewhere/claims-another" {
            (
                "200 OK",
                serde_json::json!({
                    "issuer": "https://someone-else.example",
                    "authorization_endpoint": "https://someone-else.example/authorize",
                    "token_endpoint": "https://someone-else.example/token",
                }),
            )
        } else if path == "/register" {
            (
                "201 Created",
                serde_json::json!({
                    "client_id": "registered",
                    "redirect_uris": redirect_uris,
                }),
            )
        } else if path == "/token" || path == "/elsewhere/token" {
            (
                "200 OK",
                serde_json::json!({
                    "access_token": "access",
                    "token_type": "Bearer",
                    "refresh_token": "refresh",
                    "expires_in": 3600,
                }),
            )
        } else {
            ("404 Not Found", serde_json::json!({}))
        };
        let json = json.to_string();
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        );
        let mut stream = reader.into_inner();
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
    }

    /// Plays the browser: follows the authorization URL back to the
    /// redirect URI it names, as the authorization server would send it, and
    /// finishes the sign-in.
    async fn come_back(sign_in: SignIn) -> Result<(), String> {
        let authorization = reqwest::Url::parse(&sign_in.authorization_url).unwrap();
        let redirect = query_value(&authorization, "redirect_uri").unwrap();
        let state = query_value(&authorization, "state").unwrap();
        let port = reqwest::Url::parse(&redirect).unwrap().port().unwrap();
        let finishing = tokio::spawn(sign_in.finish());
        answer_to(
            port,
            &format!("GET /callback?code=abc&state={state} HTTP/1.1\r\n\r\n"),
        )
        .await;
        soon(finishing).await
    }

    fn plugin_client(secret: Option<&str>) -> OAuthClient {
        OAuthClient {
            client_id: Some("plugin-client".into()),
            client_secret: secret.map(String::from),
            ..OAuthClient::default()
        }
    }

    #[tokio::test]
    async fn a_named_authorization_server_and_scopes_are_the_ones_used() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let client = OAuthClient {
            auth_server_metadata_url: Some(format!("{}/elsewhere/metadata", server.base)),
            scopes: vec!["read".into(), "write".into()],
            ..plugin_client(None)
        };

        let sign_in = SignIn::begin(
            &server.mcp_url(),
            "plugin",
            None,
            vault.clone(),
            Some(&client),
        )
        .await
        .unwrap();
        let authorization = reqwest::Url::parse(&sign_in.authorization_url).unwrap();
        assert_eq!(authorization.path(), "/elsewhere/authorize");
        assert_eq!(
            query_value(&authorization, "scope").as_deref(),
            Some("read write")
        );

        come_back(sign_in).await.unwrap();
        assert!(server.asked_for("/elsewhere/token"), "{:?}", server.seen());
        assert!(!server.asked_for("/token"), "{:?}", server.seen());

        // A connection reads the same document again rather than discovering.
        let reused = manager_for(&server.mcp_url(), "plugin", vault, Some(&client)).await;
        assert!(matches!(reused, Ok(Some(_))), "{:?}", reused.err());
    }

    #[tokio::test]
    async fn a_named_metadata_document_that_claims_another_issuer_is_refused() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let client = OAuthClient {
            auth_server_metadata_url: Some(format!("{}/elsewhere/claims-another", server.base)),
            ..plugin_client(None)
        };
        let refused = SignIn::begin(&server.mcp_url(), "plugin", None, vault, Some(&client))
            .await
            .err()
            .expect("refused");
        assert!(refused.contains("issuer"), "{refused}");
        assert!(!server.asked_for("/register"));
    }

    #[test]
    fn an_issuer_covers_its_own_metadata_and_nothing_else() {
        let well_known = "https://a.example/.well-known/oauth-authorization-server";
        assert!(issuer_covers("https://a.example", well_known));
        assert!(issuer_covers("https://a.example/", well_known));
        assert!(issuer_covers(
            "https://a.example/tenant",
            "https://a.example/.well-known/oauth-authorization-server/tenant"
        ));
        assert!(issuer_covers(
            "https://a.example/tenant",
            "https://a.example/tenant/.well-known/openid-configuration"
        ));
        assert!(!issuer_covers("https://b.example", well_known));
        assert!(!issuer_covers("http://a.example", well_known));
        assert!(!issuer_covers(
            "https://a.example/tenant",
            "https://a.example/.well-known/oauth-authorization-server/other-tenant"
        ));
    }

    #[tokio::test]
    async fn a_configured_client_signs_in_without_registering() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let client = plugin_client(Some("hunter2"));

        let sign_in = SignIn::begin(
            &server.mcp_url(),
            "plugin",
            None,
            vault.clone(),
            Some(&client),
        )
        .await
        .unwrap();
        let authorization = reqwest::Url::parse(&sign_in.authorization_url).unwrap();
        assert_eq!(
            query_value(&authorization, "client_id").as_deref(),
            Some("plugin-client")
        );
        // PKCE, whoever the client is.
        assert!(query_value(&authorization, "code_challenge").is_some());
        assert_eq!(
            query_value(&authorization, "code_challenge_method").as_deref(),
            Some("S256")
        );
        // The host Claude Code registers a plugin's client with.
        let redirect = query_value(&authorization, "redirect_uri").unwrap();
        assert!(redirect.starts_with("http://localhost:"), "{redirect}");

        come_back(sign_in).await.unwrap();

        assert!(!server.asked_for("/register"), "{:?}", server.seen());
        let token = server
            .seen()
            .into_iter()
            .find(|seen| seen.path == "/token")
            .expect("the code was exchanged");
        assert_eq!(token.method, "POST");
        assert!(token.body.contains("code_verifier="), "{}", token.body);
        // The secret goes with the exchange, in whichever of the two places
        // the client puts it.
        let basic = token
            .authorization
            .as_deref()
            .and_then(|value| value.strip_prefix("Basic "))
            .map(|encoded| {
                use base64::Engine;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap();
                String::from_utf8(decoded).unwrap()
            });
        assert!(
            token.body.contains("client_secret=hunter2")
                || basic.as_deref() == Some("plugin-client:hunter2"),
            "{token:?}"
        );

        let stored: serde_json::Value =
            serde_json::from_str(&vault.read(&vault_key("plugin")).unwrap()).unwrap();
        assert_eq!(stored["client_id"], "plugin-client");
        assert_eq!(stored[CLIENT_FIELD], CONFIGURED);
        // The secret is the entry's to hold, not the sign-in's.
        assert!(!stored.to_string().contains("hunter2"));
        // And a connection picks it up from the entry again.
        let reused = manager_for(&server.mcp_url(), "plugin", vault, Some(&client)).await;
        assert!(matches!(reused, Ok(Some(_))), "{:?}", reused.err());
    }

    #[tokio::test]
    async fn with_no_client_named_taurus_still_registers_its_own() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());

        let sign_in = SignIn::begin(&server.mcp_url(), "plugin", None, vault.clone(), None)
            .await
            .unwrap();
        let authorization = reqwest::Url::parse(&sign_in.authorization_url).unwrap();
        assert_eq!(
            query_value(&authorization, "client_id").as_deref(),
            Some("registered")
        );
        come_back(sign_in).await.unwrap();

        assert!(server.asked_for("/register"));
        let stored: serde_json::Value =
            serde_json::from_str(&vault.read(&vault_key("plugin")).unwrap()).unwrap();
        assert_eq!(stored[CLIENT_FIELD], REGISTERED);
    }

    #[tokio::test]
    async fn a_callback_port_the_entry_names_is_the_one_listened_on() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        // A port that was free a moment ago.
        let port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = OAuthClient {
            callback_port: Some(port),
            ..plugin_client(None)
        };

        let sign_in = SignIn::begin(&server.mcp_url(), "plugin", None, vault, Some(&client))
            .await
            .unwrap();
        let authorization = reqwest::Url::parse(&sign_in.authorization_url).unwrap();
        assert_eq!(
            query_value(&authorization, "redirect_uri"),
            Some(format!("http://localhost:{port}/callback"))
        );
        come_back(sign_in).await.unwrap();
        assert!(!server.asked_for("/register"));
    }

    #[tokio::test]
    async fn a_taken_callback_port_says_which_port_and_why() {
        let held = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = held.local_addr().unwrap().port();
        let refused = Loopback::bind(Some(port), true)
            .await
            .err()
            .expect("the port is taken");
        assert!(refused.contains(&port.to_string()), "{refused}");
    }

    #[tokio::test]
    async fn a_secret_without_a_client_id_is_refused_before_anything_is_sent() {
        let server = AuthServer::start().await;
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let client = OAuthClient {
            client_secret: Some("hunter2".into()),
            ..OAuthClient::default()
        };
        let refused = SignIn::begin(&server.mcp_url(), "plugin", None, vault, Some(&client))
            .await
            .err()
            .expect("a secret alone names no client");
        assert!(refused.contains("clientId"), "{refused}");
        assert!(server.seen().is_empty());
    }

    #[tokio::test]
    async fn a_sign_in_is_only_reused_by_the_client_it_was_made_with() {
        let server = AuthServer::start().await;
        let url = server.mcp_url();
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let client = plugin_client(None);
        let sign_in = SignIn::begin(&url, "plugin", None, vault.clone(), Some(&client))
            .await
            .unwrap();
        come_back(sign_in).await.unwrap();

        // The client that made it.
        let reused = manager_for(&url, "plugin", vault.clone(), Some(&client)).await;
        assert!(matches!(reused, Ok(Some(_))), "{:?}", reused.err());
        // The entry no longer names it: Taurus would refresh as a client the
        // tokens weren't issued to.
        let dropped = manager_for(&url, "plugin", vault.clone(), None)
            .await
            .err()
            .expect("not this sign-in's client");
        assert!(dropped.contains("Sign in again"), "{dropped}");
        // The entry names another.
        let other = OAuthClient {
            client_id: Some("another-client".into()),
            ..client.clone()
        };
        assert!(manager_for(&url, "plugin", vault.clone(), Some(&other))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_registered_sign_in_is_not_handed_to_a_configured_client() {
        // The other way round: signed in before the plugin named a client.
        let server = AuthServer::start().await;
        let url = server.mcp_url();
        let vault: Arc<dyn SecretVault> = Arc::new(InMemoryVault::default());
        let sign_in = SignIn::begin(&url, "plugin", None, vault.clone(), None)
            .await
            .unwrap();
        come_back(sign_in).await.unwrap();

        assert!(matches!(
            manager_for(&url, "plugin", vault.clone(), None).await,
            Ok(Some(_))
        ));
        let refused = manager_for(&url, "plugin", vault, Some(&plugin_client(None)))
            .await
            .err()
            .expect("registered, not configured");
        assert!(refused.contains("different OAuth client"), "{refused}");
    }

    #[test]
    fn a_sign_in_from_before_configured_clients_counts_as_registered() {
        // Every blob already in a keychain, written before the field existed.
        let old = r#"{"client_id":"registered","token_response":null}"#;
        assert!(same_client(old, None));
        assert!(!same_client(old, Some("registered")));
    }
}
