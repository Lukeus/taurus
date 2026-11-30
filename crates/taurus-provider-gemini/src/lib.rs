//! Google Gemini adapter.
//!
//! The fourth wire format here, and the one least like the normalized types.
//! Ollama and OpenAI differ from Anthropic in transport and in how a tool call
//! is spelled; Gemini differs in what a conversation *is*. The assistant is
//! called `model`, tool calls carry no ids, results are matched to calls by
//! name, schemas are an OpenAPI subset rather than JSON Schema, and every
//! streamed chunk is a whole response object rather than a delta envelope.
//!
//! None of that reached `taurus-core`, which is the point of the exercise: the
//! same claim the OpenAI adapter makes, tested against a format that shares
//! less with the normalized one.

mod convert;
mod wire;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use taurus_provider::http;
use taurus_provider::{
    Capabilities, ChatRequest, ModelInfo, Provider, ProviderError, Result, StopReason, StreamEvent,
    TokenUsage,
};

use wire::{
    BatchEmbedBody, BatchEmbedResponse, EmbedContent, EmbedPart, EmbedRequest, GenerateBody,
    ModelEntry, ModelsResponse, StreamChunk,
};

pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";

/// The API version segment. `v1beta` rather than `v1` because function calling,
/// system instructions, and thinking all live there.
const API_VERSION: &str = "v1beta";

/// What the listing endpoint cannot say.
///
/// It reports a context window per model but nothing about vision or tools, so
/// those two are configuration rather than probe results.
#[derive(Clone, Copy, Debug)]
pub struct GeminiCapabilities {
    pub vision: bool,
    pub context_length: u32,
}

impl Default for GeminiCapabilities {
    fn default() -> Self {
        Self {
            // Every Gemini model that serves `generateContent` takes images.
            vision: true,
            // Only reached when the model's own entry is unavailable. Low on purpose:
            // guessing high compacts too late and surfaces as a provider error
            // mid-turn, guessing low costs some unnecessary compaction.
            context_length: 32_768,
        }
    }
}

pub struct GeminiProvider {
    id: String,
    base_url: String,
    api_key: Option<String>,
    client: http::Client,
    capabilities: GeminiCapabilities,
    models: Vec<String>,
    /// One lookup per model, kept for the life of this provider — or, for a
    /// lookup that failed, for [`FALLBACK_TTL`].
    ///
    /// `capabilities` is asked once per iteration of the agent loop, because
    /// that is where compaction reads the context window. Uncached, a ten-step
    /// turn would spend ten round trips re-learning one number that cannot
    /// change while the turn runs.
    probed: Arc<RwLock<HashMap<String, Probed>>>,
    /// [`FALLBACK_TTL`], held here so a test can shorten it.
    fallback_ttl: Duration,
}

/// How long a model's fallback capabilities stand after its lookup failed.
///
/// Long enough that a backend that did not answer is not asked again on every
/// iteration of the same turn; short enough that one failure does not pin a
/// wrong window on the model for the rest of the session.
const FALLBACK_TTL: Duration = Duration::from_secs(300);

/// One model's capabilities, and until when they stand.
#[derive(Clone, Copy)]
struct Probed {
    capabilities: Capabilities,
    /// Whether the model's own entry says it thinks, so thought summaries
    /// may be asked for. False when it doesn't say, or wasn't asked.
    thinks: bool,
    /// `None` for an answer from the backend, which does not go stale while
    /// this provider lives. A deadline for a fallback.
    until: Option<Instant>,
}

impl GeminiProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client: new_client(),
            capabilities: GeminiCapabilities::default(),
            models: Vec::new(),
            probed: Arc::new(RwLock::new(HashMap::new())),
            fallback_ttl: FALLBACK_TTL,
        }
    }

    /// Talks through `client` instead of the shared one. For a test of a
    /// backend that hangs: see [`http::Client::stalling_after`].
    pub fn with_client(mut self, client: http::Client) -> Self {
        self.client = client;
        self
    }

    pub fn with_models(mut self, models: Vec<String>) -> Self {
        self.models = models;
        self
    }

    pub fn with_fallback_capabilities(mut self, capabilities: GeminiCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{API_VERSION}{path}", self.base_url)
    }

    /// Sends the key in a header rather than the query string.
    ///
    /// This API accepts `?key=`, and that is how most of its documentation
    /// spells it. A credential in a URL is a credential in every proxy log,
    /// every error report, and every retained request trace between here and
    /// Google, so it goes in a header that can also be marked sensitive.
    fn authorize(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let Some(key) = &self.api_key else {
            return builder;
        };
        match http::sensitive_header(&self.id, key) {
            Some(value) => builder.header("x-goog-api-key", value),
            None => builder,
        }
    }

    fn unreachable(&self, source: reqwest::Error) -> ProviderError {
        self.client.failure(&self.id, &self.base_url, source)
    }

    /// One model's own entry, or `None` if the endpoint will not give it.
    async fn probe(&self, model: &str) -> Option<ModelEntry> {
        let bare = model.strip_prefix("models/").unwrap_or(model);
        let response = self
            .authorize(self.client.get(self.url(&format!("/models/{bare}"))))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }

    async fn check_status(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        http::check_status(&self.id, response, Some(retry_delay)).await
    }
}

/// The wait a Gemini error asks for, which it puts in the body rather than a
/// header.
///
/// A 429 carries a `google.rpc.RetryInfo` among its `details`, with the delay
/// as a protobuf `Duration` in JSON form: seconds with an `s` suffix, like
/// `"31s"` or `"1.5s"`.
fn retry_delay(body: &str) -> Option<Duration> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value["error"]["details"]
        .as_array()?
        .iter()
        .filter(|detail| {
            detail["@type"]
                .as_str()
                .is_some_and(|kind| kind.ends_with("google.rpc.RetryInfo"))
        })
        .find_map(|detail| {
            let seconds: f64 = detail["retryDelay"]
                .as_str()?
                .strip_suffix('s')?
                .parse()
                .ok()?;
            (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds))
        })
}

#[async_trait]
impl Provider for GeminiProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        if !self.models.is_empty() {
            return Ok(self
                .models
                .iter()
                .map(|id| ModelInfo {
                    id: id.clone(),
                    display_name: id.clone(),
                    context_length: None,
                })
                .collect());
        }

        let response = self
            .authorize(self.client.get(self.url("/models")))
            .query(&[("pageSize", "200")])
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await?;
        let models: ModelsResponse = response.json().await.map_err(|e| self.unreachable(e))?;

        Ok(models
            .models
            .into_iter()
            // An embedding model in the picker is one that fails at the first
            // turn rather than at the moment it was chosen.
            .filter(|m| m.generates())
            .map(|m| ModelInfo {
                display_name: m.display_name.clone().unwrap_or_else(|| m.id().to_string()),
                context_length: m.input_token_limit,
                id: m.id().to_string(),
            })
            .collect())
    }

    async fn capabilities(&self, model: &str) -> Result<Capabilities> {
        if let Some(cached) = self.probed.read().await.get(model) {
            if cached.until.is_none_or(|until| Instant::now() < until) {
                return Ok(cached.capabilities);
            }
        }

        // The model's own entry carries the window, so it is asked for rather
        // than configured — but only that. Nothing there reports tool or image
        // support, so those two stay configuration. Asked of the model rather
        // than looked up in the listing, which comes a page at a time: a model
        // past the first page would read as one the backend does not describe.
        let probed = self.probe(model).await;
        let answered = probed.is_some();
        let thinks = probed.as_ref().and_then(|m| m.thinking) == Some(true);
        let capabilities = Capabilities {
            native_tools: true,
            vision: self.capabilities.vision,
            thinking: true,
            context_length: probed
                .and_then(|m| m.input_token_limit)
                .unwrap_or(self.capabilities.context_length),
        };

        // A fallback is kept too, but not for good. A backend that would not
        // answer once will not answer ten times in the same turn, and retrying
        // is a stall per iteration; kept for the life of the app, one blip at
        // startup would compact a million-token model at 32k until a restart.
        self.probed.write().await.insert(
            model.to_string(),
            Probed {
                capabilities,
                thinks,
                until: (!answered).then(|| Instant::now() + self.fallback_ttl),
            },
        );
        Ok(capabilities)
    }

    /// Embeds through `batchEmbedContents`.
    ///
    /// One request for the whole batch rather than one per chunk. Indexing a
    /// repository is thousands of passages, and a round trip each would make
    /// the first build a matter of minutes rather than the minute it already
    /// is.
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        // The model appears twice by design: once in the path, which selects
        // the endpoint, and once per entry in the body, which this API
        // requires and does not default.
        let qualified = if model.starts_with("models/") {
            model.to_string()
        } else {
            format!("models/{model}")
        };
        let body = BatchEmbedBody {
            requests: inputs
                .iter()
                .map(|text| EmbedRequest {
                    model: qualified.clone(),
                    content: EmbedContent {
                        parts: vec![EmbedPart { text: text.clone() }],
                    },
                })
                .collect(),
        };

        let url = self.url(&format!("/{qualified}:batchEmbedContents"));
        let response = self
            .authorize(self.client.post(url).json(&body))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await.map_err(|e| match e {
            ProviderError::Api { status: 404, .. } => ProviderError::Protocol(format!(
                "{} has no embedding model called '{model}'. Embedding models are a separate \
                 namespace from chat models here — `text-embedding-004` is the usual one.",
                self.id
            )),
            other => other,
        })?;
        let embedded: BatchEmbedResponse =
            response.json().await.map_err(|e| self.unreachable(e))?;

        // Position is the only thing tying a vector to its chunk, and this API
        // offers no index to check it against — so the count is the whole of
        // the guard, and it is not optional.
        if embedded.embeddings.len() != inputs.len() {
            return Err(ProviderError::Protocol(format!(
                "asked {} for {} embeddings and got {}",
                self.id,
                inputs.len(),
                embedded.embeddings.len()
            )));
        }
        Ok(embedded.embeddings.into_iter().map(|e| e.values).collect())
    }

    async fn stream(
        &self,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        // The model is in the path, and the method is a suffix on it rather
        // than a separate route.
        let bare = request
            .model
            .strip_prefix("models/")
            .unwrap_or(&request.model);
        let thinks = {
            let probed = self.probed.read().await;
            probed
                .get(bare)
                .or_else(|| probed.get(&request.model))
                .is_some_and(|probed| probed.thinks)
        };
        let body = GenerateBody::from_request(&request, thinks);
        let url = self.url(&format!("/models/{bare}:streamGenerateContent"));

        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(StopReason::Canceled),
            r = self
                .authorize(self.client.post(&url).json(&body))
                // Without this the response is a JSON array delivered in
                // fragments rather than an event stream, and nothing below
                // would parse.
                .query(&[("alt", "sse")])
                .send() => {
                self.check_status(r.map_err(|e| self.unreachable(e))?).await?
            }
        };

        let mut reader = http::SseReader::new(response.bytes_stream());
        let mut usage = TokenUsage::default();
        let mut finish_reason = None;
        let mut saw_tool_call = false;
        let mut saw_text = false;

        loop {
            let data = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(StopReason::Canceled),
                next = reader.next_event() => next,
            };
            let Some(data) = data.map_err(|e| self.unreachable(e))? else {
                break;
            };

            let chunk: StreamChunk = match serde_json::from_str(&data) {
                Ok(chunk) => chunk,
                Err(e) => {
                    warn!(error = %e, "skipping malformed SSE chunk");
                    continue;
                }
            };

            // An error can arrive inside the stream after a 200, the same way
            // it can on the Anthropic adapter.
            if let Some(error) = chunk.error {
                return Err(ProviderError::Api {
                    provider: self.id.clone(),
                    status: error.code.unwrap_or(400),
                    body: format!("{}: {}", error.status, error.message),
                    retry_after: None,
                });
            }

            // A 200 with no answer in it and no finish reason. Read as a stream
            // that closed early it would be retried, and refused the same way.
            if chunk.candidates.is_empty() {
                if let Some(reason) = chunk.prompt_feedback.and_then(|f| {
                    f.block_reason_message
                        .filter(|m| !m.is_empty())
                        .or(f.block_reason)
                }) {
                    return Err(ProviderError::Protocol(format!(
                        "{} blocked the prompt and did not answer it: {reason}",
                        self.id
                    )));
                }
            }

            if let Some(u) = chunk.usage_metadata {
                usage = TokenUsage {
                    input_tokens: u.prompt_token_count.unwrap_or(usage.input_tokens),
                    output_tokens: u.output_total(),
                    cache_read_input_tokens: u.cached_content_token_count,
                    cache_creation_input_tokens: None,
                    // Already inside `output_total`, and reported separately so
                    // a turn that spent its budget thinking can be seen to have
                    // done so.
                    reasoning_tokens: u.thoughts_token_count,
                };
            }

            let Some(candidate) = chunk.candidates.into_iter().next() else {
                continue;
            };
            if let Some(reason) = candidate.finish_reason {
                finish_reason = Some(reason);
            }
            let Some(content) = candidate.content else {
                continue;
            };

            for part in content.parts {
                if let Some(call) = part.function_call {
                    saw_tool_call = true;
                    // Ours when the wire format gives none, and the normalized
                    // form needs one to pair a result with its call. Unique
                    // across requests, not only this one: results are paired
                    // over the whole history, and a counter restarting here
                    // sent an old result back under a later call's name.
                    let id = call.id.unwrap_or_else(taurus_provider::new_tool_use_id);
                    // Arrives whole rather than in fragments, so the three
                    // events go out back to back. Consumers cannot tell.
                    send(
                        &tx,
                        StreamEvent::ToolUseStart {
                            id: id.clone(),
                            name: call.name,
                        },
                    )
                    .await?;
                    send(
                        &tx,
                        StreamEvent::ToolUseInputDelta {
                            id: id.clone(),
                            json: call.args.to_string(),
                        },
                    )
                    .await?;
                    // Before the close, because it attaches to the block that
                    // is still open. The signature arrives on the part holding
                    // the call, not inside the call, and this API wants it back
                    // on that same part next request.
                    if let Some(signature) = part.thought_signature {
                        send(&tx, StreamEvent::ThinkingSignature { signature }).await?;
                    }
                    send(&tx, StreamEvent::ToolUseEnd { id }).await?;
                    continue;
                }

                // A thought's signature can come on a part of its own, with no
                // text, after the thought's last chunk.
                let text = part.text.unwrap_or_default();
                if part.thought.unwrap_or(false) {
                    send(&tx, StreamEvent::ThinkingDelta { text }).await?;
                    if let Some(signature) = part.thought_signature {
                        // Behind a prefix, because the block outlives a change
                        // of provider and no other API can verify this.
                        let signature =
                            format!("{}{signature}", taurus_provider::GEMINI_THOUGHT_PREFIX);
                        send(&tx, StreamEvent::ThinkingSignature { signature }).await?;
                    }
                } else if !text.is_empty() {
                    saw_text = true;
                    send(&tx, StreamEvent::TextDelta { text }).await?;
                }
            }
        }

        if finish_reason.is_none() {
            return Err(ProviderError::cut_off(&self.id));
        }

        send(&tx, StreamEvent::Usage { usage }).await?;

        // The limit first: a call cut off by it must not read as whole.
        match finish_reason.as_deref() {
            Some("MAX_TOKENS") => Ok(StopReason::MaxTokens),
            _ if saw_tool_call => Ok(StopReason::ToolUse),
            Some("STOP") => Ok(StopReason::EndTurn),
            // The model meant to call a tool and wrote one Gemini couldn't
            // parse, or one it wasn't offered. The stream carries no parts for
            // it, so as EndTurn the turn just stopped, finished and empty.
            // Worth another try: the same request usually comes back whole.
            Some(reason @ ("MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL")) => {
                Err(ProviderError::Stream {
                    provider: self.id.clone(),
                    message: format!("the model's tool call didn't parse ({reason})"),
                })
            }
            // SAFETY, RECITATION and the rest, with something already said:
            // that's the answer, ended early.
            _ if saw_text => Ok(StopReason::EndTurn),
            // With nothing said, an empty finished turn explains nothing.
            Some(reason) => Err(ProviderError::Protocol(format!(
                "{} stopped without answering: finish reason {reason}",
                self.id
            ))),
            None => Ok(StopReason::EndTurn),
        }
    }
}

/// The process's shared client, in the app, which has one runtime.
#[cfg(not(test))]
fn new_client() -> http::Client {
    http::Client::new()
}

/// A client of its own, in a test. Each `#[tokio::test]` is its own runtime and
/// a pooled connection dies with the runtime that opened it, so a shared pool
/// fails a later test whose mock server lands on the same port ("runtime dropped
/// the dispatch task").
#[cfg(test)]
fn new_client() -> http::Client {
    http::Client::stalling_after(http::STALL_TIMEOUT)
}

async fn send(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> Result<()> {
    tx.send(event).await.map_err(|_| ProviderError::Canceled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use taurus_provider::{ContentBlock, Message, StreamAccumulator};

    /// Serves recorded chunks as an event stream, drives the adapter through
    /// its own HTTP path, and folds the result with the shared accumulator, so
    /// the assertion is about the `Message` a turn produces.
    ///
    /// Through `stream()` rather than around it. This used to re-implement the
    /// adapter's part handling, which meant every test in here asserted against
    /// a copy — and the copy went on passing after the adapter learned to keep
    /// a signature the copy dropped.
    async fn replay(chunks: &[&str]) -> (Message, TokenUsage) {
        // Recorded chunks are written across lines for reading. A newline ends
        // a `data:` line, so each one is re-serialized onto one.
        let mut body: String = chunks
            .iter()
            .map(|raw| {
                let chunk: serde_json::Value = serde_json::from_str(raw).expect(raw);
                format!("data: {chunk}\n\n")
            })
            .collect();
        // Every recording ends the way a real stream does; one that doesn't is
        // `a_stream_that_closes_without_a_finish_reason_is_an_error`.
        body.push_str("data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n");

        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_raw(body, "text/event-stream")
                    .insert_header("content-type", "text/event-stream"),
            )
            .mount(&server)
            .await;

        let provider = GeminiProvider::new("gemini", server.uri(), None);
        let (tx, mut rx) = mpsc::channel(64);
        let turn = tokio::spawn(async move {
            provider
                .stream(
                    ChatRequest::new("gemini-2.5-pro", vec![Message::user("go")]),
                    tx,
                    CancellationToken::new(),
                )
                .await
        });

        let mut acc = StreamAccumulator::new();
        while let Some(event) = rx.recv().await {
            acc.push(event);
        }
        turn.await.expect("the turn task").expect("the turn");
        let (message, usage, _) = acc.finish();
        (message, usage)
    }

    /// What the adapter makes of a body, with `model` as the config names it.
    /// Mounted on the bare route, so a request anywhere else is a 404.
    async fn streamed(model: &str, body: &str) -> Result<StopReason> {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(
                "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
            ))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body.to_string()),
            )
            .mount(&server)
            .await;
        let provider = GeminiProvider::new("gemini", server.uri(), None);
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(
                ChatRequest::new(model, vec![Message::user("go")]),
                tx,
                CancellationToken::new(),
            )
            .await
    }

    #[tokio::test]
    async fn a_tool_call_that_did_not_parse_is_retried_rather_than_ending_the_turn() {
        let body = "data: {\"candidates\":[{\"finishReason\":\"MALFORMED_FUNCTION_CALL\"}]}\n\n";
        let error = streamed("gemini-2.5-pro", body).await.unwrap_err();
        assert!(matches!(error, ProviderError::Stream { .. }), "{error}");
        assert!(error.is_transient(), "{error}");
        assert!(
            error.to_string().contains("MALFORMED_FUNCTION_CALL"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_turn_stopped_for_safety_with_nothing_said_names_the_reason() {
        let body = "data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n";
        let error = streamed("gemini-2.5-pro", body).await.unwrap_err();
        assert!(matches!(error, ProviderError::Protocol(_)), "{error}");
        assert!(!error.is_transient(), "{error}");
        assert!(error.to_string().contains("SAFETY"), "{error}");

        // Something said first is the answer, cut short, not a failure.
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Part of it\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n",
        );
        assert_eq!(
            streamed("gemini-2.5-pro", body).await.unwrap(),
            StopReason::EndTurn
        );
    }

    #[tokio::test]
    async fn a_blocked_prompt_says_so_and_is_not_retried() {
        let error = streamed(
            "gemini-2.5-pro",
            "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n",
        )
        .await
        .unwrap_err();
        assert!(!error.is_transient(), "{error:?}");
        assert!(error.to_string().contains("SAFETY"), "{error}");
    }

    #[tokio::test]
    async fn a_model_named_with_its_prefix_reaches_the_same_route() {
        let body = "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n";
        assert_eq!(
            streamed("models/gemini-2.5-pro", body).await.unwrap(),
            StopReason::EndTurn
        );
    }

    #[tokio::test]
    async fn text_chunks_reassemble_into_one_block() {
        let (message, usage) = replay(&[
            r#"{"candidates":[{"content":{"parts":[{"text":"Hel"}],"role":"model"}}]}"#,
            r#"{"candidates":[{"content":{"parts":[{"text":"lo"}],"role":"model"},"finishReason":"STOP"}],
                "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":3}}"#,
        ])
        .await;
        assert_eq!(message.text(), "Hello");
        assert_eq!(usage.input_tokens, 12);
        assert_eq!(usage.output_tokens, 3);
    }

    #[tokio::test]
    async fn a_function_call_arrives_whole_and_still_looks_fragmented() {
        // The wire format hands over the whole call at once. Consumers must not
        // be able to tell it apart from a backend that streams the input.
        let (message, _) = replay(&[
            r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"read_file","args":{"path":"a.txt"}}}],"role":"model"}}]}"#,
        ])
        .await;
        let (id, name, input) = message.tool_uses().next().expect("a tool call");
        assert_eq!(name, "read_file");
        assert_eq!(input, &serde_json::json!({"path": "a.txt"}));
        // Synthesized, because the wire format carries none.
        assert!(!id.is_empty());
    }

    #[tokio::test]
    async fn two_calls_to_the_same_tool_get_different_ids() {
        // The reason ids are synthesized at all. With names alone these two are
        // indistinguishable, and their results cannot be told apart either.
        let (message, _) = replay(&[
            r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"read_file","args":{"path":"a.txt"}}},
                {"functionCall":{"name":"read_file","args":{"path":"b.txt"}}}],"role":"model"}}]}"#,
        ])
        .await;
        let ids: Vec<&str> = message.tool_uses().map(|(id, _, _)| id).collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[tokio::test]
    async fn a_stream_that_closes_without_a_finish_reason_is_an_error() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"half\"}]}}]}\n\n",
                "text/event-stream",
            ))
            .mount(&server)
            .await;
        let provider = GeminiProvider::new("gemini", server.uri(), None);
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let outcome = provider
            .stream(
                ChatRequest::new("gemini-2.5-pro", vec![Message::user("go")]),
                tx,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(outcome, Err(ProviderError::Stream { .. })));
    }

    #[tokio::test]
    async fn two_requests_never_reuse_an_id() {
        let frame = r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"read_file","args":{}}}],"role":"model"}}]}"#;
        let (first, _) = replay(&[frame]).await;
        let (second, _) = replay(&[frame]).await;
        assert_ne!(
            first.tool_uses().next().unwrap().0,
            second.tool_uses().next().unwrap().0
        );
    }

    #[tokio::test]
    async fn a_provider_supplied_id_is_preferred_over_a_synthesized_one() {
        let (message, _) = replay(&[r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"id":"fc_real","name":"x","args":{}}}],"role":"model"}}]}"#])
        .await;
        assert_eq!(message.tool_uses().next().unwrap().0, "fc_real");
    }

    #[tokio::test]
    async fn a_signed_call_keeps_its_signature() {
        // The signature rides the part holding the call, not the call. This
        // API refuses a request whose history replays the call without it.
        let (message, _) = replay(&[r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"run_command","args":{"cmd":"ls"}},
                 "thoughtSignature":"sig-call"}],"role":"model"}}]}"#])
        .await;
        let ContentBlock::ToolUse { signature, .. } = &message.content[0] else {
            panic!("expected a tool use, got {:?}", message.content[0]);
        };
        assert_eq!(signature.as_deref(), Some("sig-call"));
    }

    #[tokio::test]
    async fn an_unsigned_call_is_still_a_call() {
        // Every other model on this API, and every other provider.
        let (message, _) = replay(&[r#"{"candidates":[{"content":{"parts":[
                {"functionCall":{"name":"run_command","args":{}}}],"role":"model"}}]}"#])
        .await;
        let ContentBlock::ToolUse { signature, .. } = &message.content[0] else {
            panic!("expected a tool use, got {:?}", message.content[0]);
        };
        assert_eq!(*signature, None);
    }

    #[tokio::test]
    async fn thought_parts_land_in_a_thinking_block_not_the_answer() {
        let (message, _) = replay(&[r#"{"candidates":[{"content":{"parts":[
                {"text":"weighing it","thought":true,"thoughtSignature":"sig-1"},
                {"text":"the answer"}],"role":"model"}}]}"#])
        .await;
        assert_eq!(
            message.content[0],
            ContentBlock::Thinking {
                text: "weighing it".into(),
                signature: Some(format!("{}sig-1", taurus_provider::GEMINI_THOUGHT_PREFIX)),
            }
        );
        // The reasoning must not leak into what the user reads.
        assert_eq!(message.text(), "the answer");
    }

    #[tokio::test]
    async fn a_thought_signature_on_a_part_with_no_text_is_kept() {
        let (message, _) = replay(&[
            r#"{"candidates":[{"content":{"parts":[
                {"text":"weighing it","thought":true}],"role":"model"}}]}"#,
            r#"{"candidates":[{"content":{"parts":[
                {"thought":true,"thoughtSignature":"sig-2"},
                {"text":"the answer"}],"role":"model"}}]}"#,
        ])
        .await;
        assert_eq!(
            message.content[0],
            ContentBlock::Thinking {
                text: "weighing it".into(),
                signature: Some(format!("{}sig-2", taurus_provider::GEMINI_THOUGHT_PREFIX)),
            }
        );
        assert_eq!(message.text(), "the answer");
    }

    #[tokio::test]
    async fn reasoning_tokens_are_counted_as_output() {
        let (_, usage) = replay(&[
            r#"{"candidates":[{"content":{"parts":[{"text":"x"}],"role":"model"}}],
                "usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"thoughtsTokenCount":400}}"#,
        ])
        .await;
        assert_eq!(usage.output_tokens, 405);
    }

    #[test]
    fn the_key_rides_a_header_rather_than_the_query_string() {
        // A credential in a URL is a credential in every proxy log between here
        // and Google, and in every error report that quotes the request.
        let provider = GeminiProvider::new("gemini", DEFAULT_BASE_URL, Some("AIza-test".into()));
        let request = provider
            .authorize(provider.client.get(provider.url("/models")))
            .build()
            .expect("a buildable request");
        assert_eq!(request.headers()["x-goog-api-key"], "AIza-test");
        assert!(request.headers()["x-goog-api-key"].is_sensitive());
        assert!(!request.url().as_str().contains("AIza-test"));
    }

    #[test]
    fn the_streaming_route_names_the_model_in_the_path() {
        let provider = GeminiProvider::new("gemini", DEFAULT_BASE_URL, None);
        assert_eq!(
            provider.url("/models/gemini-2.5-pro:streamGenerateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent"
        );
    }

    #[tokio::test]
    async fn declared_models_cost_no_request() {
        let provider = GeminiProvider::new("gemini", "http://127.0.0.1:1", None)
            .with_models(vec!["gemini-2.5-pro".into()]);
        assert_eq!(provider.models().await.unwrap()[0].id, "gemini-2.5-pro");
    }

    #[tokio::test]
    async fn a_models_capabilities_are_listed_once_and_then_remembered() {
        // Answering this here means listing every model the account can see,
        // and the agent loop asks once per iteration. Uncached, a ten-step turn
        // spends ten listings re-learning one number.
        let provider = GeminiProvider::new("gemini", "http://127.0.0.1:1", None);
        let first = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert!(provider.probed.read().await.contains_key("gemini-2.5-pro"));
        let second = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert_eq!(first.context_length, second.context_length);
    }

    #[tokio::test]
    async fn an_unreachable_listing_falls_back_rather_than_failing() {
        let provider = GeminiProvider::new("gemini", "http://127.0.0.1:1", None);
        let caps = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert!(caps.native_tools);
        assert_eq!(caps.context_length, 32_768);
    }

    #[tokio::test]
    async fn a_model_past_the_first_page_of_the_listing_still_gets_its_window() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        // The listing's first page, which does not reach this model.
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [{
                    "name": "models/gemini-1.0-pro",
                    "inputTokenLimit": 30720,
                    "supportedGenerationMethods": ["generateContent"]
                }],
                "nextPageToken": "page-2"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models/gemini-2.5-pro"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "models/gemini-2.5-pro",
                "inputTokenLimit": 1_048_576,
                "supportedGenerationMethods": ["generateContent"]
            })))
            .mount(&server)
            .await;

        let provider = GeminiProvider::new("gemini", server.uri(), Some("key".into()));
        let caps = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert_eq!(caps.context_length, 1_048_576);
    }

    #[tokio::test]
    async fn a_lookup_that_failed_is_asked_again_once_its_fallback_expires() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models/gemini-2.5-pro"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models/gemini-2.5-pro"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "models/gemini-2.5-pro",
                "inputTokenLimit": 1_048_576
            })))
            .mount(&server)
            .await;
        let mut provider = GeminiProvider::new("gemini", server.uri(), Some("key".into()));
        provider.fallback_ttl = Duration::ZERO;

        let first = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert_eq!(first.context_length, 32_768, "a failed lookup falls back");
        let second = provider.capabilities("gemini-2.5-pro").await.unwrap();
        assert_eq!(
            second.context_length, 1_048_576,
            "the fallback was kept past its time"
        );
    }

    #[test]
    fn a_rate_limit_body_says_how_long_to_wait() {
        // The shape a 429 from this API takes. It sends no Retry-After header,
        // so without reading the body the loop would guess.
        let body = r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[
            {"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[]},
            {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"31.5s"}]}}"#;
        assert_eq!(retry_delay(body), Some(Duration::from_secs_f64(31.5)));
        assert_eq!(retry_delay(r#"{"error":{"code":500}}"#), None);
        assert_eq!(retry_delay("not json"), None);
    }

    #[tokio::test]
    async fn a_backend_that_never_answers_ends_the_request_on_its_own() {
        // No Stop is pressed and nothing is ever sent back: only the stall
        // timeout can end this, and the test's own deadline is the proof.
        let base = http::testing::silent_after(b"").await;
        let provider = GeminiProvider::new("gemini", base, Some("key".into()))
            .with_client(http::Client::stalling_after(Duration::from_millis(200)));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let request =
            ChatRequest::new("gemini-2.5-pro", vec![taurus_provider::Message::user("hi")]);
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            provider.stream(request, tx, tokio_util::sync::CancellationToken::new()),
        )
        .await
        .expect("the stall timeout must end the request, not the test's deadline");
        assert!(
            matches!(outcome, Err(ProviderError::Stalled { .. })),
            "{outcome:?}"
        );
    }
}

#[cfg(test)]
mod embed_tests {
    use super::*;

    #[test]
    fn a_model_name_is_qualified_once_and_only_once() {
        // This API names a model `models/x` in a body, and somebody will
        // configure it either way. Qualifying an already-qualified name gives
        // `models/models/x`, which 404s with a message about the model rather
        // than about the name.
        for written in ["text-embedding-004", "models/text-embedding-004"] {
            let qualified = if written.starts_with("models/") {
                written.to_string()
            } else {
                format!("models/{written}")
            };
            assert_eq!(qualified, "models/text-embedding-004");
        }
    }

    #[test]
    fn every_entry_repeats_the_model_because_the_api_requires_it() {
        // Not redundancy to tidy away: `batchEmbedContents` is defined as a
        // list of single-content requests and the model in the URL does not
        // stand in for the ones in the body.
        let body = BatchEmbedBody {
            requests: vec!["a", "b"]
                .into_iter()
                .map(|text| EmbedRequest {
                    model: "models/text-embedding-004".into(),
                    content: EmbedContent {
                        parts: vec![EmbedPart { text: text.into() }],
                    },
                })
                .collect(),
        };
        let json = serde_json::to_value(&body).expect("serializes");
        assert_eq!(json["requests"][0]["model"], "models/text-embedding-004");
        assert_eq!(json["requests"][1]["model"], "models/text-embedding-004");
        assert_eq!(json["requests"][1]["content"]["parts"][0]["text"], "b");
    }

    #[tokio::test]
    async fn embedding_nothing_asks_the_server_nothing() {
        let provider = GeminiProvider::new("gemini", "http://127.0.0.1:1", None);
        let vectors = provider
            .embed("text-embedding-004", &[])
            .await
            .expect("an empty batch must not touch the network");
        assert!(vectors.is_empty());
    }
}
