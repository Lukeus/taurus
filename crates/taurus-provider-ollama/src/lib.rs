//! Ollama adapter.
//!
//! Handles the two things that make local models awkward: capabilities vary
//! per model on the same server (`qwen3.6` has native tools, `gemma3` does
//! not), and the transport is newline-delimited JSON rather than SSE. Callers
//! see neither — just [`Provider`].

mod convert;
mod wire;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use taurus_provider::http;
use taurus_provider::prompted::{PromptedScanner, PromptedTools};
use taurus_provider::{
    Capabilities, ChatRequest, ModelInfo, Provider, ProviderError, Result, StopReason, StreamEvent,
    TokenUsage,
};

use wire::{ChatBody, ChatChunk, EmbedResponse, Options, ShowResponse, TagsResponse};

pub const DEFAULT_BASE_URL: &str = "http://localhost:11434";
const PROVIDER_ID: &str = "ollama";

/// The largest window this asks Ollama to allocate, unless configured otherwise.
///
/// A model reports the window it was *trained* for, and Ollama allocates that
/// much when nothing says otherwise. Those are not the same question. On a
/// machine that has to hold the weights and the KV cache at once, the trained
/// window is often far past the point where the model still runs well, and the
/// symptom is not an error — it is a model that answers so slowly it reads as
/// broken.
///
/// Measured on `qwen3-coder:30b` (trained window 262,144) with an ordinary
/// 9,019-token agent prompt, warm, on one machine:
///
/// | allocated | prompt eval | total  | VRAM    |
/// |-----------|-------------|--------|---------|
/// | 262,144   | 202.8s      | 233.3s | 29.0 GB |
/// | 32,768    | 10.7s       | 10.8s  | 21.7 GB |
///
/// A turn is a dozen of those. The difference is between a local model that
/// works and one nobody waits for.
///
/// Not sized per request, deliberately: changing this value makes Ollama
/// reallocate the cache and reload the model — measured at five seconds a time
/// against six milliseconds for a request that leaves it alone. It has to be
/// one stable number per model, which is what makes it configuration rather
/// than something computed from the prompt in hand.
///
/// 32,768 because the harness compacts at a fraction of the window, so this is
/// a working history of roughly 26,000 tokens — more than a coding turn spends
/// — while staying inside what a machine that can run the weights can also
/// hold. A model trained for less than this keeps its own smaller number; a
/// machine with room for more says so with `context_length` in `providers.json`.
pub const DEFAULT_CONTEXT_LIMIT: u32 = 32_768;

/// What a model reports when `/api/show` will not answer at all.
const UNKNOWN_CONTEXT: u32 = 8192;

/// The slowest prompt evaluation worth waiting for, in tokens a second.
///
/// Ollama sends nothing at all while it evaluates a prompt, so a long one
/// reads to the HTTP client as silence. [`http::STALL_TIMEOUT`] covers that
/// at the default window, but not a large one evaluated cold — after the model
/// was unloaded, or once a relay has rewritten the prefix. Measured on
/// `qwen3.8:27b` under MLX on a 48 GB Apple Silicon machine: 625 tokens a
/// second at 16k, 479 at 65k, falling as the prompt grows. A full 262,144-token
/// window at that rate is past ten minutes of silence on a backend that is
/// working perfectly well.
///
/// So the wait scales with the ceiling, at a rate a slower machine can still
/// meet: at the default it changes nothing, and at 262,144 it is about 44
/// minutes. A server that has really hung is still caught, just later; one
/// that has vanished is caught by TCP keepalive in about two minutes anyway.
const SLOWEST_PREFILL_TOKENS_PER_SEC: u64 = 100;

pub struct OllamaProvider {
    /// The configured provider's id, which is what errors, traces and usage
    /// name it by. `ollama` until told otherwise.
    id: String,
    base_url: String,
    client: http::Client,
    /// Ceiling on the window, whatever the model says it was trained for.
    context_limit: u32,
    /// `/api/show` costs a round trip and the answer never changes for a given
    /// model tag, so resolve it once per process.
    caps: Arc<Mutex<HashMap<String, Capabilities>>>,
    /// Sent as `Authorization: Bearer` when set: an Ollama behind an
    /// authenticating proxy, or ollama.com's own API. A local server needs
    /// none and is sent none.
    api_key: Option<String>,
    /// Declared models. Non-empty means `/api/tags` is never asked, and the
    /// menu is this list, as it is for the other adapters.
    models: Vec<ModelInfo>,
}

impl OllamaProvider {
    pub fn new(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            id: PROVIDER_ID.to_string(),
            base_url,
            client: new_client(),
            context_limit: DEFAULT_CONTEXT_LIMIT,
            caps: Arc::new(Mutex::new(HashMap::new())),
            api_key: None,
            models: Vec::new(),
        }
    }

    /// Sends `key` as a bearer token on every request. Blank is no key.
    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key.filter(|k| !k.trim().is_empty());
        self
    }

    /// Declares the models this server offers, instead of asking it.
    ///
    /// Capabilities are still probed per model, from `/api/show`: what a
    /// model can do is something the server knows and a config can only get
    /// wrong.
    pub fn with_models(mut self, models: Vec<ModelInfo>) -> Self {
        self.models = models;
        self
    }

    fn authorize(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => builder.bearer_auth(key),
            None => builder,
        }
    }

    /// Answers to `id` rather than `ollama`, as the other adapters answer to
    /// theirs. Two Ollama servers configured side by side, a laptop's and a
    /// GPU box's, are otherwise the same name on every screen that counts.
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Talks through `client` instead of the shared one. For a test of a
    /// backend that hangs: see [`http::Client::stalling_after`].
    pub fn with_client(mut self, client: http::Client) -> Self {
        self.client = client;
        self
    }

    /// Raises or lowers the ceiling from [`DEFAULT_CONTEXT_LIMIT`].
    ///
    /// `None` keeps the default. The value is a ceiling rather than a setting:
    /// a model trained for less than this is still served its own smaller
    /// window, because asking for more than a model has is not a window, it is
    /// an error.
    ///
    /// A ceiling large enough that filling it cold takes longer than
    /// [`http::STALL_TIMEOUT`] also lengthens how long a request may go
    /// silent: see [`SLOWEST_PREFILL_TOKENS_PER_SEC`]. A client given through
    /// [`Self::with_client`] with a stall of its own is left as it is.
    pub fn with_context_limit(mut self, limit: Option<u32>) -> Self {
        if let Some(limit) = limit.filter(|l| *l > 0) {
            self.context_limit = limit;
        }
        let stall = prefill_stall(self.context_limit);
        if stall > self.client.stall() && self.client.stall() == http::STALL_TIMEOUT {
            self.client = http::Client::stalling_after(stall);
        }
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn unreachable(&self, source: reqwest::Error) -> ProviderError {
        self.client.failure(&self.id, &self.base_url, source)
    }

    async fn post_json<B: serde::Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<reqwest::Response> {
        let response = self
            .authorize(self.client.post(self.url(path)).json(body))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        self.check_status(response).await
    }

    async fn check_status(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let retry_after = http::retry_after(response.headers());
        let body = response.text().await.unwrap_or_default();
        // Ollama reports an unpulled model as a 404 with a "not found" body;
        // surfacing that as a plain HTTP error would send the user hunting for
        // a network problem they do not have.
        if status.as_u16() == 404 && body.contains("not found") {
            return Err(ProviderError::ModelNotFound {
                provider: self.id.clone(),
                model: missing_model(&body),
            });
        }
        Err(ProviderError::Api {
            provider: self.id.clone(),
            status: status.as_u16(),
            body,
            retry_after,
        })
    }
}

#[async_trait]
impl Provider for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        if !self.models.is_empty() {
            return Ok(self.models.clone());
        }
        let response = self
            .authorize(self.client.get(self.url("/api/tags")))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await?;
        let tags: TagsResponse = response.json().await.map_err(|e| self.unreachable(e))?;
        Ok(tags
            .models
            .into_iter()
            .map(|m| {
                // Ollama reports an empty parameter_size for some builds; an
                // empty "()" suffix reads as a bug to the user.
                let size = m
                    .details
                    .and_then(|d| d.parameter_size)
                    .filter(|s| !s.trim().is_empty());
                let display_name = match size {
                    Some(s) => format!("{} ({s})", m.name),
                    None => m.name.clone(),
                };
                ModelInfo {
                    id: m.name,
                    display_name,
                    context_length: None,
                }
            })
            .collect())
    }

    async fn capabilities(&self, model: &str) -> Result<Capabilities> {
        if let Some(cached) = self.caps.lock().await.get(model) {
            return Ok(*cached);
        }

        let response = self
            .post_json("/api/show", &serde_json::json!({ "model": model }))
            .await?;
        let show: ShowResponse = response.json().await.map_err(|e| self.unreachable(e))?;

        let has = |c: &str| show.capabilities.iter().any(|x| x == c);
        let caps = Capabilities {
            native_tools: has("tools"),
            vision: has("vision"),
            thinking: has("thinking"),
            // Capped rather than reported. This one number is both what
            // compaction plans against and what the request asks Ollama to
            // allocate, so the two cannot come to disagree — and a harness that
            // planned for a window the server was not serving would fill a
            // prompt the server then silently truncated from the front, taking
            // the system prompt and the tools with it.
            context_length: show
                .context_length()
                .unwrap_or(UNKNOWN_CONTEXT)
                .min(self.context_limit),
        };

        debug!(model, ?caps, "resolved ollama capabilities");
        self.caps.lock().await.insert(model.to_string(), caps);
        Ok(caps)
    }

    /// `/api/embed`, which takes a batch and answers in the order it was given.
    ///
    /// Batched by the caller rather than here: the index knows how many chunks
    /// it is willing to hold in memory at once and this does not, and a request
    /// split behind the caller's back would make the progress it reports a
    /// fiction.
    ///
    /// Two failures are worth recognising by hand, because both are ordinary
    /// setup states that arrive looking like faults. An embedding model that
    /// was never pulled comes back the same way any missing model does, which
    /// `check_status` already turns into `ModelNotFound` — the message just has
    /// to name the pull. A server built without embedding support answers 400
    /// with prose, and passing that through as a raw API error would send
    /// someone looking for a bad request they did not make.
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let response = self
            .post_json(
                "/api/embed",
                &serde_json::json!({ "model": model, "input": inputs }),
            )
            .await
            .map_err(|e| match e {
                ProviderError::ModelNotFound { provider, model } => ProviderError::Protocol(
                    format!("'{model}' is not pulled on {provider}. Run `ollama pull {model}`."),
                ),
                ProviderError::Api { body, .. } if body.contains("does not support embeddings") => {
                    ProviderError::Protocol(
                        "this Ollama server was started without embedding support. Restart it \
                         with `--embeddings`, or point the index at one that has them."
                            .into(),
                    )
                }
                other => other,
            })?;

        let embedded: EmbedResponse = response.json().await.map_err(|e| self.unreachable(e))?;

        // A backend that answered with a different number of vectors than it
        // was given texts has broken the only contract that makes the result
        // usable: position is the only thing tying a vector to its chunk.
        if embedded.embeddings.len() != inputs.len() {
            return Err(ProviderError::Protocol(format!(
                "asked {} for {} embeddings and got {}",
                self.id,
                inputs.len(),
                embedded.embeddings.len()
            )));
        }
        Ok(embedded.embeddings)
    }

    async fn stream(
        &self,
        mut request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        let caps = self.capabilities(&request.model).await?;

        // The decision that keeps tool-less models usable. Everything after
        // this point is identical for both paths except how text is parsed.
        let prompted = !caps.native_tools && !request.tools.is_empty();
        if prompted {
            warn!(
                model = %request.model,
                "model has no native tool support; using prompted tool calling"
            );
            PromptedTools::rewrite(&mut request);
        }

        let options = Options {
            temperature: request.temperature,
            num_predict: request.max_tokens,
            // The same number compaction is planning against, by construction.
            num_ctx: Some(caps.context_length),
            stop: request.stop_sequences.clone(),
        };
        let body = ChatBody {
            model: request.model.clone(),
            messages: convert::messages_to_wire(&request),
            stream: true,
            tools: convert::tools_to_wire(&request.tools),
            think: caps.thinking.then_some(true),
            // Never on the prompted path: the answer there is text with
            // `<tool_call>` blocks in it, and forcing that whole response to
            // be one JSON document would make every tool call unparseable.
            // Nothing asks for both today; this is what keeps that true.
            format: (!prompted)
                .then(|| request.response_schema.clone())
                .flatten(),
            options: (!options.is_empty()).then_some(options),
        };

        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(StopReason::Canceled),
            r = self.post_json("/api/chat", &body) => r?,
        };

        let mut reader = http::LineReader::new(response.bytes_stream());
        let mut scanner = prompted.then(PromptedScanner::new);
        let mut saw_tool_call = false;
        let mut usage = TokenUsage::default();
        let mut done_reason = None;
        let mut done = false;

        loop {
            let line = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(StopReason::Canceled),
                next = reader.next_line() => next,
            };
            let Some(line) = line.map_err(|e| self.unreachable(e))? else {
                break;
            };

            let chunk: ChatChunk = match serde_json::from_str(&line) {
                Ok(c) => c,
                // A single unparseable line is not worth failing the turn over;
                // the stream is otherwise well formed and self-terminating.
                Err(e) => {
                    warn!(error = %e, line = %line, "skipping malformed ollama chunk");
                    continue;
                }
            };

            if let Some(error) = chunk.error {
                return Err(ProviderError::Stream {
                    provider: self.id.clone(),
                    message: error,
                });
            }

            if let Some(message) = chunk.message {
                if let Some(thinking) = message.thinking.filter(|t| !t.is_empty()) {
                    send(&tx, StreamEvent::ThinkingDelta { text: thinking }).await?;
                }

                if !message.content.is_empty() {
                    match scanner.as_mut() {
                        Some(scanner) => {
                            for event in scanner.feed(&message.content) {
                                send(&tx, event).await?;
                            }
                        }
                        None => {
                            send(
                                &tx,
                                StreamEvent::TextDelta {
                                    text: message.content,
                                },
                            )
                            .await?;
                        }
                    }
                }

                for call in message.tool_calls {
                    saw_tool_call = true;
                    let id = call.id.unwrap_or_else(taurus_provider::new_tool_use_id);
                    send(
                        &tx,
                        StreamEvent::ToolUseStart {
                            id: id.clone(),
                            name: call.function.name,
                        },
                    )
                    .await?;
                    send(
                        &tx,
                        StreamEvent::ToolUseInputDelta {
                            id: id.clone(),
                            json: call.function.arguments.to_string(),
                        },
                    )
                    .await?;
                    send(&tx, StreamEvent::ToolUseEnd { id }).await?;
                }
            }

            if chunk.done {
                usage = TokenUsage {
                    input_tokens: chunk.prompt_eval_count.unwrap_or(0),
                    output_tokens: chunk.eval_count.unwrap_or(0),
                    // Within `input_tokens`, as every other adapter counts
                    // it. Absent from an older server, and recorded as
                    // absent rather than zero: see
                    // `TokenUsage::cache_read_input_tokens`. Reasoning is
                    // folded into `eval_count` and not reported apart.
                    cache_read_input_tokens: chunk.prompt_eval_cached_count,
                    ..Default::default()
                };
                done_reason = chunk.done_reason;
                done = true;
                break;
            }
        }

        if !done {
            return Err(ProviderError::cut_off(&self.id));
        }

        if let Some(scanner) = scanner.as_mut() {
            for event in scanner.finish() {
                send(&tx, event).await?;
            }
            saw_tool_call |= scanner.saw_tool_call();
        }

        send(&tx, StreamEvent::Usage { usage }).await?;

        // The limit first: a call cut off by it must not read as whole.
        Ok(match done_reason.as_deref() {
            Some("length") => StopReason::MaxTokens,
            _ if saw_tool_call => StopReason::ToolUse,
            _ => StopReason::EndTurn,
        })
    }
}

/// The process's shared client, in the app, which has one runtime.
#[cfg(not(test))]
fn new_client() -> http::Client {
    http::Client::new()
}

/// The model a "not found" answer names. Ollama says
/// `{"error":"model 'x:latest' not found"}`, and the whole body read as a
/// model name made "Run `ollama pull {"error":…}`" out of it.
fn missing_model(body: &str) -> String {
    let said = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string());
    match said.split('\'').nth(1) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => said,
    }
}

/// How long a request may go silent with a window of `context` tokens: never
/// less than [`http::STALL_TIMEOUT`], and long enough to evaluate the whole
/// window at [`SLOWEST_PREFILL_TOKENS_PER_SEC`].
fn prefill_stall(context: u32) -> std::time::Duration {
    let prefill = std::time::Duration::from_secs(context as u64 / SLOWEST_PREFILL_TOKENS_PER_SEC);
    prefill.max(http::STALL_TIMEOUT)
}

/// A client of its own, in a test. Each `#[tokio::test]` is its own runtime and
/// a pooled connection dies with the runtime that opened it, so a shared pool
/// fails a later test whose mock server lands on the same port ("runtime dropped
/// the dispatch task").
#[cfg(test)]
fn new_client() -> http::Client {
    http::Client::stalling_after(http::STALL_TIMEOUT)
}

/// A dropped receiver means the session went away; treat it as cancellation
/// rather than an error so the caller does not report a failure to the user.
async fn send(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> Result<()> {
    tx.send(event).await.map_err(|_| ProviderError::Canceled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use taurus_provider::Message;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// What the adapter makes of this stream body.
    async fn streamed(body: &str) -> Result<StopReason> {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/api/show"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body.to_string()),
            )
            .mount(&server)
            .await;
        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let request = ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
        provider
            .stream(request, tx, tokio_util::sync::CancellationToken::new())
            .await
    }

    /// The usage a stream ending in `last` reports.
    async fn usage_of(last: &str) -> TokenUsage {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/api/show"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(format!("{last}\n")))
            .mount(&server)
            .await;
        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let request = ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
        provider
            .stream(request, tx, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        let mut usage = TokenUsage::default();
        while let Some(event) = rx.recv().await {
            if let StreamEvent::Usage { usage: u } = event {
                usage = u;
            }
        }
        usage
    }

    #[tokio::test]
    async fn a_prompt_served_from_the_cache_is_counted_as_cached() {
        // Measured against Ollama 0.40: the same prompt twice reports the
        // whole prompt, and the part of it reused, as part of that count.
        let warm = usage_of(
            r#"{"done":true,"prompt_eval_count":44,"prompt_eval_cached_count":39,"eval_count":2}"#,
        )
        .await;
        assert_eq!(warm.input_tokens, 44);
        assert_eq!(warm.cache_read_input_tokens, Some(39));

        // An older server says nothing, which is recorded as nothing.
        let old = usage_of(r#"{"done":true,"prompt_eval_count":44,"eval_count":2}"#).await;
        assert_eq!(old.cache_read_input_tokens, None);
    }

    #[tokio::test]
    async fn a_stream_that_closes_before_done_is_an_error() {
        let cut = "{\"message\":{\"role\":\"assistant\",\"content\":\"half\"},\"done\":false}\n";
        assert!(matches!(
            streamed(cut).await,
            Err(ProviderError::Stream { .. })
        ));

        let whole = format!("{cut}{{\"done\":true}}\n");
        assert_eq!(streamed(&whole).await.unwrap(), StopReason::EndTurn);
    }

    /// A server that answers `/api/show` for a model with the given trained
    /// window, and `/api/chat` with an empty final chunk.
    async fn server_reporting(trained: u32) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "capabilities": ["completion", "tools"],
                "model_info": { "qwen3moe.context_length": trained },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"message\":{\"role\":\"assistant\",\"content\":\"ok\"},\"done\":true,\"done_reason\":\"stop\"}\n",
                "application/x-ndjson",
            ))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_window_past_what_a_machine_can_serve_is_capped() {
        // The reported number is what the model was trained for, not what the
        // machine in front of it can hold.
        let server = server_reporting(262_144).await;
        let provider = OllamaProvider::new(server.uri());
        let caps = provider.capabilities("qwen3-coder").await.unwrap();
        assert_eq!(caps.context_length, DEFAULT_CONTEXT_LIMIT);
    }

    #[tokio::test]
    async fn a_model_trained_for_less_keeps_its_own_window() {
        // A ceiling, not a setting. Asking for more window than a model has is
        // not a larger window, it is an error.
        let server = server_reporting(8_192).await;
        let provider = OllamaProvider::new(server.uri());
        let caps = provider.capabilities("small").await.unwrap();
        assert_eq!(caps.context_length, 8_192);
    }

    #[tokio::test]
    async fn a_configured_limit_replaces_the_default() {
        let server = server_reporting(262_144).await;
        let provider = OllamaProvider::new(server.uri()).with_context_limit(Some(131_072));
        let caps = provider.capabilities("qwen3-coder").await.unwrap();
        assert_eq!(caps.context_length, 131_072);

        // And is still a ceiling rather than a demand.
        let server = server_reporting(4_096).await;
        let provider = OllamaProvider::new(server.uri()).with_context_limit(Some(131_072));
        let caps = provider.capabilities("small").await.unwrap();
        assert_eq!(caps.context_length, 4_096);
    }

    #[tokio::test]
    async fn a_quarter_million_token_window_is_served_whole() {
        // The setup this exists for: a model trained for 262,144 tokens, on a
        // machine told it can hold all of them. Both what compaction plans
        // against and what Ollama is asked to allocate are the whole window.
        let server = server_reporting(262_144).await;
        let provider = OllamaProvider::new(server.uri()).with_context_limit(Some(262_144));
        let caps = provider.capabilities("qwen3-coder").await.unwrap();
        assert_eq!(caps.context_length, 262_144);
    }

    #[tokio::test]
    async fn a_configured_key_is_sent_as_a_bearer_token() {
        use wiremock::matchers::{header, method, path};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/api/tags"))
            .and(header("authorization", "Bearer sekrit"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "models": [{ "name": "remote:1b" }]
                })),
            )
            .mount(&server)
            .await;
        let keyed = OllamaProvider::new(server.uri()).with_api_key(Some("sekrit".into()));
        assert_eq!(keyed.models().await.unwrap()[0].id, "remote:1b");

        // And none without one, which the mock above refuses.
        let bare = OllamaProvider::new(server.uri()).with_api_key(Some("  ".into()));
        assert!(bare.models().await.is_err());
    }

    #[tokio::test]
    async fn declared_models_are_the_menu_and_cost_no_request() {
        // Nothing mounted: a request would be a 404.
        let server = wiremock::MockServer::start().await;
        let provider = OllamaProvider::new(server.uri()).with_models(vec![ModelInfo {
            id: "qwen3:8b".into(),
            display_name: "Qwen 3 8B".into(),
            context_length: None,
        }]);
        let models = provider.models().await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].display_name, "Qwen 3 8B");
    }

    #[test]
    fn a_missing_model_is_named_by_its_tag() {
        assert_eq!(
            missing_model(r#"{"error":"model 'x:latest' not found"}"#),
            "x:latest"
        );
        assert_eq!(missing_model("not found"), "not found");
    }

    #[test]
    fn a_large_window_waits_long_enough_to_be_evaluated_cold() {
        // At the default nothing changes: ten minutes covers 32k on anything.
        let default = OllamaProvider::new("http://localhost:11434");
        assert_eq!(default.client.stall(), http::STALL_TIMEOUT);
        let unset = OllamaProvider::new("http://localhost:11434").with_context_limit(None);
        assert_eq!(unset.client.stall(), http::STALL_TIMEOUT);

        // At 262,144 the whole window is given time to be read at the slowest
        // rate worth waiting for, which is well past ten minutes.
        let large = OllamaProvider::new("http://localhost:11434").with_context_limit(Some(262_144));
        assert_eq!(
            large.client.stall(),
            std::time::Duration::from_secs(262_144 / SLOWEST_PREFILL_TOKENS_PER_SEC)
        );
        assert!(large.client.stall() > http::STALL_TIMEOUT);

        // A client a test chose for its own stall is left alone.
        let short = std::time::Duration::from_millis(200);
        let chosen = OllamaProvider::new("http://localhost:11434")
            .with_client(http::Client::stalling_after(short))
            .with_context_limit(Some(262_144));
        assert_eq!(chosen.client.stall(), short);
    }

    #[tokio::test]
    async fn an_unset_limit_keeps_the_default() {
        let server = server_reporting(262_144).await;
        let provider = OllamaProvider::new(server.uri()).with_context_limit(None);
        let caps = provider.capabilities("qwen3-coder").await.unwrap();
        assert_eq!(caps.context_length, DEFAULT_CONTEXT_LIMIT);
    }

    #[tokio::test]
    async fn the_request_allocates_exactly_the_window_compaction_plans_against() {
        // The failure this rules out is the two disagreeing: a harness filling
        // a prompt for a window the server was never asked to allocate, and a
        // server quietly dropping the front of it.
        let server = server_reporting(262_144).await;
        let provider = OllamaProvider::new(server.uri());
        let planned = provider.capabilities("qwen3-coder").await.unwrap();

        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(
                ChatRequest::new("qwen3-coder", vec![Message::user("go")]),
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let chat = requests
            .iter()
            .find(|r| r.url.path() == "/api/chat")
            .expect("a chat request");
        let body: serde_json::Value = serde_json::from_slice(&chat.body).unwrap();
        assert_eq!(body["options"]["num_ctx"], planned.context_length);
    }

    #[tokio::test]
    async fn a_response_schema_is_sent_as_the_format_to_sample_against() {
        let server = server_reporting(8192).await;
        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });

        let schema = serde_json::json!({ "type": "object", "required": ["goal"] });
        provider
            .stream(
                ChatRequest::new("qwen3-coder", vec![Message::user("go")])
                    .with_response_schema(schema.clone()),
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let chat = requests
            .iter()
            .find(|r| r.url.path() == "/api/chat")
            .expect("a chat request");
        let body: serde_json::Value = serde_json::from_slice(&chat.body).unwrap();
        assert_eq!(body["format"], schema);
    }

    #[tokio::test]
    async fn a_request_with_no_schema_sends_no_format_at_all() {
        // Ollama reads a `format` of `null` as a request to be unconstrained,
        // but an omitted field is the only thing every gateway in front of it
        // agrees about.
        let server = server_reporting(8192).await;
        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(
                ChatRequest::new("qwen3-coder", vec![Message::user("go")]),
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let chat = requests
            .iter()
            .find(|r| r.url.path() == "/api/chat")
            .expect("a chat request");
        let body: serde_json::Value = serde_json::from_slice(&chat.body).unwrap();
        assert!(body.get("format").is_none(), "{body}");
    }

    #[tokio::test]
    async fn a_prompted_turn_is_never_forced_into_one_json_document() {
        // The two mechanisms cannot both hold: prompted tool calling answers
        // with text carrying `<tool_call>` blocks, and a whole-response schema
        // would make every one of them unparseable. Nothing asks for both
        // today, and this is what keeps that from becoming a silent break.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "capabilities": ["completion"],
                "model_info": { "gemma3.context_length": 8192 },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"message\":{\"role\":\"assistant\",\"content\":\"ok\"},\"done\":true,\"done_reason\":\"stop\"}\n",
                "application/x-ndjson",
            ))
            .mount(&server)
            .await;

        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(
                ChatRequest::new("gemma3", vec![Message::user("go")])
                    .with_tools(vec![taurus_provider::ToolDef {
                        name: "read_file".into(),
                        description: "Read a file".into(),
                        input_schema: serde_json::json!({"type": "object"}),
                    }])
                    .with_response_schema(serde_json::json!({ "type": "object" })),
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let chat = requests
            .iter()
            .find(|r| r.url.path() == "/api/chat")
            .expect("a chat request");
        let body: serde_json::Value = serde_json::from_slice(&chat.body).unwrap();
        assert!(body.get("format").is_none(), "{body}");
    }

    #[tokio::test]
    async fn a_prompted_model_is_stopped_at_a_result_it_starts_writing() {
        // A model with no `tools` capability is taught the protocol through
        // the system prompt, and the one thing it does wrong is write the
        // result of its own call and carry on as though the call had run. The
        // instruction not to is in the prompt and gets ignored; the stop
        // sequence is what actually ends the turn there.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "capabilities": ["completion"],
                "model_info": { "gemma3.context_length": 8192 },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"message\":{\"role\":\"assistant\",\"content\":\"ok\"},\"done\":true,\"done_reason\":\"stop\"}\n",
                "application/x-ndjson",
            ))
            .mount(&server)
            .await;

        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(
                ChatRequest::new("gemma3", vec![Message::user("go")]).with_tools(vec![
                    taurus_provider::ToolDef {
                        name: "read_file".into(),
                        description: "Read a file".into(),
                        input_schema: serde_json::json!({"type": "object"}),
                    },
                ]),
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let chat = requests
            .iter()
            .find(|r| r.url.path() == "/api/chat")
            .expect("a chat request");
        let body: serde_json::Value = serde_json::from_slice(&chat.body).unwrap();
        let stop = body["options"]["stop"]
            .as_array()
            .expect("stop sequences on a prompted request");
        assert!(
            stop.iter().any(|s| s == "<tool_result>") && stop.iter().any(|s| s == "<tool_error>"),
            "{stop:?}"
        );
        // And the tools went into the prompt rather than the `tools` field,
        // which is the path these sequences belong to.
        assert!(body.get("tools").is_none(), "{body}");
    }

    #[tokio::test]
    async fn a_backend_that_never_answers_ends_the_request_on_its_own() {
        // No Stop is pressed and nothing is ever sent back: only the stall
        // timeout can end this, and the test's own deadline is the proof.
        let base = http::testing::silent_after(b"").await;
        let provider = OllamaProvider::new(base).with_client(http::Client::stalling_after(
            std::time::Duration::from_millis(200),
        ));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let request = ChatRequest::new("qwen3-coder", vec![taurus_provider::Message::user("hi")]);
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.stream(request, tx, tokio_util::sync::CancellationToken::new()),
        )
        .await
        .expect("the stall timeout must end the request, not the test's deadline");
        assert!(
            matches!(outcome, Err(ProviderError::Stalled { .. })),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn an_error_inside_the_stream_is_not_filed_as_a_client_error() {
        // Ollama answers 200 and then reports the failure in the body. Filed
        // as an API error with that status, it read as a 4xx and was never
        // retried.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "capabilities": ["completion", "tools"],
                "model_info": { "qwen3moe.context_length": 32768 },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"error\":\"model runner has unexpectedly stopped\"}\n",
                "application/x-ndjson",
            ))
            .mount(&server)
            .await;

        let provider = OllamaProvider::new(server.uri());
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let error = provider
            .stream(
                ChatRequest::new("qwen3-coder", vec![Message::user("go")]),
                tx,
                CancellationToken::new(),
            )
            .await
            .expect_err("the stream reported a failure");

        assert!(matches!(error, ProviderError::Stream { .. }), "{error:?}");
        assert!(error.is_transient());
        assert_eq!(error.kind(), "stream");
    }
}
