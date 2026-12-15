//! OpenAI-compatible adapter.
//!
//! Covers OpenAI itself plus the many servers that speak its API: vLLM, LM
//! Studio, llama.cpp's server, OpenRouter, Groq, Together. The differences from
//! Ollama are structural rather than cosmetic — SSE instead of NDJSON, tool
//! arguments as a *string* assembled across deltas instead of an object, and
//! index-keyed tool calls with no id on continuation frames.
//!
//! This crate is the load-bearing proof that [`taurus_provider::Provider`] is
//! not Ollama-shaped: adding it required no change to `taurus-core`.
//!
//! Two routes. Chat completions is the one every imitator serves. The
//! Responses API is OpenAI's newer one, and on its reasoning models the only
//! one that takes function tools and reasoning in the same request — see
//! [`OpenAiApi`].

mod convert;
mod responses;
mod wire;

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use taurus_provider::http;
use taurus_provider::prompted::{PromptedScanner, PromptedTools};
use taurus_provider::{
    Capabilities, ChatRequest, ModelInfo, Provider, ProviderError, RerankScore, Result, StopReason,
    StreamEvent, TokenUsage,
};

use responses::{Decoder, Ending, Piece, Reasoning, Stopper};
use wire::{
    ChatBody, EmbedBody, EmbedResponse, ModelsResponse, RerankBody, RerankResponse, StreamChunk,
};

/// Path the OpenAI routes live under on almost every server.
pub const DEFAULT_API_PREFIX: &str = "/v1";

/// How a model's capabilities are determined.
///
/// OpenAI-compatible servers have no capability endpoint — `/v1/models`
/// returns ids and nothing else — so unlike Ollama this cannot be probed and
/// must be configured.
#[derive(Clone, Copy, Debug)]
pub struct OpenAiCapabilities {
    pub native_tools: bool,
    pub vision: bool,
    pub context_length: u32,
}

impl Default for OpenAiCapabilities {
    fn default() -> Self {
        // Hosted OpenAI-compatible endpoints support tools and take images; a
        // self-hosted server serving a base model may do neither, which is what
        // the config overrides are for. Vision defaults on because every model
        // the hosted API has shipped since gpt-4o reads images, and defaulting
        // it off refused screenshots on the provider most people point at.
        Self {
            native_tools: true,
            vision: true,
            context_length: 128_000,
        }
    }
}

/// Which of the two OpenAI routes a provider's chat goes to.
///
/// Chat completions by default, because it's the one every OpenAI-compatible
/// server answers. The Responses API is OpenAI's newer route, which Azure
/// OpenAI and some self-hosted servers also serve. OpenAI's reasoning models
/// need it to use tools while they reason: chat completions refuses function
/// tools on those models unless reasoning is turned off.
///
/// Models, embeddings and reranking are unaffected. Only chat moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenAiApi {
    #[default]
    ChatCompletions,
    Responses,
}

/// A model the config named, rather than one the server offered.
///
/// The overrides are per model because a single gateway routinely fronts
/// models that do not share a context window, tool support, or vision, and
/// `/v1/models` reports none of them. Unset means "whatever the provider says".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: String,
    pub display_name: Option<String>,
    pub context_length: Option<u32>,
    pub native_tools: Option<bool>,
    pub vision: Option<bool>,
}

impl ModelSpec {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }
}

pub struct OpenAiProvider {
    id: String,
    base_url: String,
    /// Already normalized: leading slash, no trailing one, possibly empty.
    api_prefix: String,
    api_key: Option<String>,
    /// Header the key goes in. `None` means bearer auth.
    api_key_header: Option<String>,
    client: http::Client,
    capabilities: OpenAiCapabilities,
    /// Declared models. Non-empty means `/v1/models` is never called.
    models: Vec<ModelSpec>,
    api: OpenAiApi,
    /// Sent as the reasoning effort when set. Unset leaves it to the model.
    reasoning_effort: Option<String>,
    /// Models that refused the reasoning parameters on the Responses route,
    /// because they don't reason.
    ///
    /// Learned rather than declared: which models reason isn't something the
    /// listing says, and asking someone to mark every non-reasoning model in a
    /// config is asking them to know the API's model table. One refused
    /// request per model per launch costs less, and it's retried without them
    /// at once, so nobody sees it.
    unreasoned: Mutex<HashSet<String>>,
    /// Whether requests carry `prompt_cache_key`. See
    /// [`Self::with_prompt_cache_key`].
    prompt_cache_key: bool,
}

impl OpenAiProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
        capabilities: OpenAiCapabilities,
    ) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            id: id.into(),
            prompt_cache_key: caches_by_key(&base_url),
            base_url,
            api_prefix: DEFAULT_API_PREFIX.to_string(),
            api_key,
            api_key_header: None,
            client: new_client(),
            capabilities,
            models: Vec::new(),
            api: OpenAiApi::default(),
            reasoning_effort: None,
            unreasoned: Mutex::new(HashSet::new()),
        }
    }

    /// Sends chat to the Responses API instead of chat completions.
    pub fn with_api(mut self, api: OpenAiApi) -> Self {
        self.api = api;
        self
    }

    /// Names the reasoning effort every request asks for.
    ///
    /// Passed through as written, lowercased: which values a model takes
    /// (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`) depends on the
    /// model, and the API's own refusal names the ones it accepts better than
    /// a list here would stay current. `None`, or a blank value, leaves the
    /// effort to the model.
    ///
    /// On chat completions this is `reasoning_effort`, which is how a
    /// reasoning model there gets tools at all: `none` turns reasoning off.
    /// On the Responses route it's `reasoning.effort`.
    pub fn with_reasoning_effort(mut self, effort: Option<impl AsRef<str>>) -> Self {
        self.reasoning_effort = effort
            .map(|e| e.as_ref().trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty());
        self
    }

    /// Sends each request's conversation id as `prompt_cache_key`.
    ///
    /// OpenAI routes a request to a cache by a hash of its first tokens, and
    /// a busy prefix — every conversation in a workspace starts with the same
    /// system prompt and tools — overflows onto machines that have never seen
    /// the rest of it. The key keeps one conversation on one place. On by
    /// default for OpenAI's own API and Azure OpenAI's, which both document
    /// the field (see [`caches_by_key`]). Off for anything else: a compatible
    /// server may refuse a field it doesn't know, and one that caches does it
    /// by prefix anyway. A gateway in front of either can turn it on.
    pub fn with_prompt_cache_key(mut self, on: bool) -> Self {
        self.prompt_cache_key = on;
        self
    }

    /// The key to send, when this provider sends one.
    fn cache_key(&self, request: &ChatRequest) -> Option<String> {
        self.prompt_cache_key
            .then(|| request.cache_key.clone())
            .flatten()
    }

    /// Talks through `client` instead of the shared one. For a test of a
    /// backend that hangs: see [`http::Client::stalling_after`].
    pub fn with_client(mut self, client: http::Client) -> Self {
        self.client = client;
        self
    }

    /// Declares the models this endpoint serves, instead of asking it.
    ///
    /// A gateway need not expose `/v1/models` at all, and plenty of the ones
    /// that do answer with an inventory rather than an entitlement — every
    /// model the vendor sells, including the ones this key cannot call. Naming
    /// them here replaces the listing outright: what is declared is what the
    /// picker offers, and no request is made to find out.
    ///
    /// An empty list changes nothing, so a config that says nothing still asks.
    pub fn with_models(mut self, models: Vec<ModelSpec>) -> Self {
        self.models = models;
        self
    }

    /// What the config said about one model, if it said anything.
    fn declared(&self, model: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|m| m.id == model)
    }

    /// Sends the key in a named header instead of as a bearer token.
    ///
    /// OpenAI and everything imitating it want `Authorization: Bearer <key>`,
    /// which is the default and what `None` preserves. Azure does not: Azure
    /// OpenAI reads `api-key`, and an Azure APIM gateway reads
    /// `Ocp-Apim-Subscription-Key` — both bare, with no scheme prefix.
    ///
    /// So a named header carries the key raw. That one rule covers every
    /// gateway worth naming, including one that wants a bare `Authorization`
    /// with no `Bearer`, which is why there is no separate prefix setting.
    pub fn with_api_key_header(mut self, header: Option<impl Into<String>>) -> Self {
        self.api_key_header = header
            .map(Into::into)
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        self
    }

    /// Moves the OpenAI routes to a different path prefix.
    ///
    /// `/v1` covers OpenAI itself and nearly every server that imitates it.
    /// The exception worth naming is OpenVINO Model Server, which served these
    /// routes under `/v3` until 2026.3 added `/v1` as an alias. A server behind
    /// a reverse proxy that mounts the API somewhere else needs this too.
    ///
    /// `None` keeps the default, so a config that says nothing changes nothing.
    pub fn with_api_prefix(mut self, prefix: Option<impl AsRef<str>>) -> Self {
        if let Some(prefix) = prefix {
            self.api_prefix = normalize_prefix(prefix.as_ref());
        }
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}{}", self.base_url, self.api_prefix, path)
    }

    // The routes, named rather than spelled out at the call sites, so a
    // test asserts the same string the request uses. Written inline they were
    // passed to `url` still carrying the `/v1` the prefix now supplies, and
    // every test still passed.
    fn models_url(&self) -> String {
        self.url("/models")
    }

    fn chat_url(&self) -> String {
        self.url("/chat/completions")
    }

    fn responses_url(&self) -> String {
        self.url("/responses")
    }

    fn rerank_url(&self) -> String {
        self.url("/rerank")
    }

    fn embeddings_url(&self) -> String {
        self.url("/embeddings")
    }

    fn authorize(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let Some(key) = &self.api_key else {
            return builder;
        };
        match &self.api_key_header {
            None => builder.bearer_auth(key),
            Some(name) => match http::sensitive_header(&self.id, key) {
                Some(value) => builder.header(name, value),
                None => builder,
            },
        }
    }

    fn unreachable(&self, source: reqwest::Error) -> ProviderError {
        self.client.failure(&self.id, &self.base_url, source)
    }

    async fn check_status(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        http::check_status(&self.id, response, None).await
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        // Declared beats discovered, and skips the round trip entirely. This
        // is also the only path that works on a gateway with no listing route.
        if !self.models.is_empty() {
            return Ok(self
                .models
                .iter()
                .map(|m| ModelInfo {
                    id: m.id.clone(),
                    display_name: m.display_name.clone().unwrap_or_else(|| m.id.clone()),
                    context_length: m.context_length,
                })
                .collect());
        }

        let response = self
            .authorize(self.client.get(self.models_url()))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await?;
        let models: ModelsResponse = response.json().await.map_err(|e| self.unreachable(e))?;
        Ok(models
            .data
            .into_iter()
            .map(|m| ModelInfo {
                display_name: m.id.clone(),
                id: m.id,
                context_length: None,
            })
            .collect())
    }

    async fn capabilities(&self, model: &str) -> Result<Capabilities> {
        // Per model where the config bothered to say, per provider otherwise.
        // The difference matters most for context length: one gateway fronting
        // gpt-4o and an 8k local model compacts far too late for the second if
        // both are told they have 128k.
        let declared = self.declared(model);
        Ok(Capabilities {
            native_tools: declared
                .and_then(|m| m.native_tools)
                .unwrap_or(self.capabilities.native_tools),
            vision: declared
                .and_then(|m| m.vision)
                .unwrap_or(self.capabilities.vision),
            // Chat completions has no standard field for reasoning; some
            // servers send it anyway and it's shown, but nothing can be asked
            // of it. The Responses route has one, on every model that hasn't
            // refused it.
            thinking: self.api == OpenAiApi::Responses && !self.refused_reasoning(model),
            context_length: declared
                .and_then(|m| m.context_length)
                .unwrap_or(self.capabilities.context_length),
        })
    }

    /// Embeds against `/v1/embeddings`.
    ///
    /// The one OpenAI route this adapter had not implemented, which meant
    /// `search_code` was unavailable to everybody not running Ollama — on a
    /// backend that has served embeddings the whole time. llama.cpp,
    /// LM Studio, vLLM, text-embeddings-inference, Together and OpenAI itself
    /// all answer here.
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let response = self
            .authorize(self.client.post(self.embeddings_url()).json(&EmbedBody {
                model,
                input: inputs,
            }))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await.map_err(|e| match e {
            // The common misconfiguration is naming a *chat* model here. The
            // API says "not found" for that, which reads as a typo rather than
            // as the two namespaces being separate.
            ProviderError::Api { status: 404, .. } => ProviderError::Protocol(format!(
                "{} has no embedding model called '{model}'. Embedding models are a separate \
                 namespace from chat models — `text-embedding-3-small` on OpenAI, or whatever \
                 your server loaded with `--embedding`.",
                self.id
            )),
            other => other,
        })?;
        let embedded: EmbedResponse = response.json().await.map_err(|e| self.unreachable(e))?;

        // A backend that answered with a different number of vectors than it
        // was given texts has broken the only contract that makes the result
        // usable: position is the only thing tying a vector to its chunk.
        if embedded.data.len() != inputs.len() {
            return Err(ProviderError::Protocol(format!(
                "asked {} for {} embeddings and got {}",
                self.id,
                inputs.len(),
                embedded.data.len()
            )));
        }

        // Placed by the index the server reported rather than by arrival order.
        // The order is documented, and a server that got it wrong would attach
        // every vector to the wrong chunk — a search that confidently returns
        // the wrong file, which is far harder to notice than one that fails.
        let mut vectors: Vec<Option<Vec<f32>>> = vec![None; inputs.len()];
        for item in embedded.data {
            let Some(slot) = vectors.get_mut(item.index) else {
                return Err(ProviderError::Protocol(format!(
                    "{} returned an embedding for input {} of {}",
                    self.id,
                    item.index,
                    inputs.len()
                )));
            };
            *slot = Some(item.embedding);
        }
        vectors
            .into_iter()
            .enumerate()
            .map(|(n, vector)| {
                vector.ok_or_else(|| {
                    ProviderError::Protocol(format!(
                        "{} returned no embedding for input {n}",
                        self.id
                    ))
                })
            })
            .collect()
    }

    /// Reranks against the Cohere-shaped `/rerank` route.
    ///
    /// On this adapter rather than Ollama's because this is where the servers
    /// that serve it are reached: llama.cpp started with `--reranking`,
    /// text-embeddings-inference, and the hosted rerankers all sit behind an
    /// OpenAI-compatible base URL, and Ollama has no reranking route at all.
    async fn rerank(
        &self,
        model: &str,
        query: &str,
        documents: &[String],
    ) -> Result<Vec<RerankScore>> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }

        let body = RerankBody {
            model,
            query,
            documents,
            top_n: documents.len(),
            return_documents: false,
        };
        let response = self
            .authorize(self.client.post(self.rerank_url()).json(&body))
            .send()
            .await
            .map_err(|e| self.unreachable(e))?;
        let response = self.check_status(response).await.map_err(|e| match e {
            // A 404 here is the common misconfiguration and it is worth naming,
            // because the generic form of it — "returned 404" against a URL the
            // user never typed — reads as a broken Taurus rather than a server
            // that was started without the flag that serves this route.
            ProviderError::Api { status: 404, .. } => ProviderError::Protocol(format!(
                "{} has no reranking route at {}. A llama.cpp server serves one only when \
                 started with `--reranking`; most other backends serve none at all.",
                self.id,
                self.rerank_url()
            )),
            other => other,
        })?;
        let scored: RerankResponse = response.json().await.map_err(|e| self.unreachable(e))?;

        // Position is the only thing tying a score back to a document, so an
        // index outside the slice is not a score that can be used — and taking
        // it on trust would panic in the caller's indexing rather than fail
        // here, where the provider that produced it can be named.
        if let Some(bad) = scored.results.iter().find(|r| r.index >= documents.len()) {
            return Err(ProviderError::Protocol(format!(
                "{} scored document {} of {}, which was not sent",
                self.id,
                bad.index,
                documents.len()
            )));
        }

        Ok(scored
            .results
            .into_iter()
            .map(|r| RerankScore {
                index: r.index,
                score: r.relevance_score,
            })
            .collect())
    }

    async fn stream(
        &self,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        match self.api {
            OpenAiApi::ChatCompletions => self.stream_chat(request, tx, cancel).await,
            OpenAiApi::Responses => self.stream_responses(request, tx, cancel).await,
        }
    }
}

impl OpenAiProvider {
    async fn stream_chat(
        &self,
        mut request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        // Per model, the way `capabilities` answers it. One gateway fronting a
        // large hosted model and a small local one declares the difference on
        // the model, and the provider-wide flag alone would send the small one
        // a `tools` field it cannot read.
        let native = self.capabilities(&request.model).await?.native_tools;
        let prompted = !native && !request.tools.is_empty();
        if prompted {
            PromptedTools::rewrite(&mut request);
        }

        // Not to OpenAI itself, which shows no reasoning on this route and
        // validates the messages it is sent.
        let mut body = ChatBody::from_request(&request, !is_openai_itself(&self.base_url));
        if is_openai_itself(&self.base_url) {
            body = body.for_openai_itself();
        }
        body.reasoning_effort = self.reasoning_effort.clone();
        body.prompt_cache_key = self.cache_key(&request);
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(StopReason::Canceled),
            r = self.authorize(self.client.post(self.chat_url()).json(&body)).send() => {
                self.check_status(r.map_err(|e| self.unreachable(e))?).await?
            }
        };

        let mut reader = http::SseReader::new(response.bytes_stream());
        let mut scanner = prompted.then(PromptedScanner::new);
        // Tool calls arrive as fragments keyed by index; the id and name only
        // appear on the first fragment.
        let mut open_calls: HashMap<u32, String> = HashMap::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = None;
        let mut saw_done = false;

        loop {
            let data = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(StopReason::Canceled),
                next = reader.next_event() => next,
            };
            let Some(data) = data.map_err(|e| self.unreachable(e))? else {
                break;
            };
            if data == "[DONE]" {
                saw_done = true;
                break;
            }

            let chunk: StreamChunk = match serde_json::from_str(&data) {
                Ok(chunk) => chunk,
                Err(e) => {
                    warn!(error = %e, "skipping malformed SSE chunk");
                    continue;
                }
            };

            if let Some(error) = chunk.error {
                return Err(ProviderError::Stream {
                    provider: self.id.clone(),
                    message: error
                        .get("message")
                        .and_then(|m| m.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| error.to_string()),
                });
            }

            if let Some(u) = chunk.usage {
                usage = TokenUsage {
                    input_tokens: u.prompt_tokens.unwrap_or(0),
                    output_tokens: u.completion_tokens.unwrap_or(0),
                    cache_read_input_tokens: u.prompt_tokens_details.and_then(|d| d.cached_tokens),
                    // No compatible server bills cache *writes* separately;
                    // the ones with a cache populate it as a side effect of an
                    // ordinary request.
                    cache_creation_input_tokens: None,
                    reasoning_tokens: u.completion_tokens_details.and_then(|d| d.reasoning_tokens),
                };
            }

            let Some(choice) = chunk.choices.into_iter().next() else {
                continue;
            };
            if let Some(reason) = choice.finish_reason {
                if reason == "error" {
                    return Err(ProviderError::Stream {
                        provider: self.id.clone(),
                        message: "the backend ended the answer with an error".into(),
                    });
                }
                finish_reason = Some(reason);
            }

            let Some(mut delta) = choice.delta else {
                continue;
            };

            if let Some(content) = delta.content.take().filter(|c| !c.is_empty()) {
                match scanner.as_mut() {
                    Some(scanner) => {
                        for event in scanner.feed(&content) {
                            send(&tx, event).await?;
                        }
                    }
                    None => send(&tx, StreamEvent::TextDelta { text: content }).await?,
                }
            }

            // Some servers expose reasoning models' scratchpad here.
            if let Some(reasoning) = delta.reasoning() {
                send(&tx, StreamEvent::ThinkingDelta { text: reasoning }).await?;
            }

            for call in delta.tool_calls {
                let index = call.index.unwrap_or(0);
                let name = call
                    .function
                    .as_ref()
                    .and_then(|f| f.name.clone())
                    .filter(|name| !name.is_empty());
                // A new id at this index opens a call. The same id again doesn't:
                // some servers repeat it on every fragment. A server that sends
                // no id names the call on its first frame, and gets one of ours,
                // as the Responses, Ollama and Gemini adapters give.
                let opening = match call.id.filter(|id| !id.is_empty()) {
                    Some(id) => (open_calls.get(&index) != Some(&id)).then_some(id),
                    None if name.is_some() && !open_calls.contains_key(&index) => {
                        Some(taurus_provider::new_tool_use_id())
                    }
                    None => None,
                };
                if let Some(id) = opening {
                    // A server that leaves `index` out puts every call at 0, so
                    // a new id there closes the one before it rather than
                    // leaving it unfinished.
                    if let Some(previous) = open_calls.insert(index, id.clone()) {
                        send(&tx, StreamEvent::ToolUseEnd { id: previous }).await?;
                    }
                    let name = name.unwrap_or_default();
                    send(&tx, StreamEvent::ToolUseStart { id, name }).await?;
                }
                let Some(id) = open_calls.get(&index).cloned() else {
                    warn!(index, "tool call fragment with no opening frame");
                    continue;
                };
                if let Some(args) = call.function.and_then(|f| f.arguments) {
                    if !args.is_empty() {
                        send(&tx, StreamEvent::ToolUseInputDelta { id, json: args }).await?;
                    }
                }
            }
        }

        // Either will do: compatible servers don't all send both.
        if !saw_done && finish_reason.is_none() {
            return Err(ProviderError::cut_off(&self.id));
        }

        let mut saw_tool_call = !open_calls.is_empty();
        for id in open_calls.into_values() {
            send(&tx, StreamEvent::ToolUseEnd { id }).await?;
        }
        if let Some(scanner) = scanner.as_mut() {
            for event in scanner.finish() {
                send(&tx, event).await?;
            }
            saw_tool_call |= scanner.saw_tool_call();
        }

        send(&tx, StreamEvent::Usage { usage }).await?;

        // The limit first: a call that was being written when it hit is cut
        // off, and saying `ToolUse` for it would have it run as if whole.
        Ok(match finish_reason.as_deref() {
            Some("length") => StopReason::MaxTokens,
            _ if saw_tool_call => StopReason::ToolUse,
            Some("tool_calls") => StopReason::ToolUse,
            _ => StopReason::EndTurn,
        })
    }

    /// Whether this model has refused the reasoning parameters this launch.
    fn refused_reasoning(&self, model: &str) -> bool {
        self.unreasoned
            .lock()
            .map(|set| set.contains(model))
            .unwrap_or(false)
    }

    /// What to ask of a model's reasoning on the Responses route.
    fn reasoning_for(&self, model: &str) -> Reasoning {
        match &self.reasoning_effort {
            // Named in the config, so it's sent whatever happened last time.
            // A model that refuses it gets the API's own refusal, which says
            // what to change; quietly dropping a setting somebody wrote down
            // would be worse.
            Some(effort) => Reasoning::Effort(effort.clone()),
            None if self.refused_reasoning(model) => Reasoning::Omit,
            None => Reasoning::Default,
        }
    }

    /// Posts to the Responses route. `None` when canceled first.
    async fn post_responses(
        &self,
        body: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> Result<Option<reqwest::Response>> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(None),
            r = self.authorize(self.client.post(self.responses_url()).json(body)).send() => {
                self.check_status(r.map_err(|e| self.unreachable(e))?).await.map(Some)
            }
        }
    }

    async fn stream_responses(
        &self,
        mut request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        let native = self.capabilities(&request.model).await?.native_tools;
        let prompted = !native && !request.tools.is_empty();
        if prompted {
            PromptedTools::rewrite(&mut request);
        }

        let reasoning = self.reasoning_for(&request.model);
        let key = self.cache_key(&request);
        let body = |reasoning: &Reasoning| {
            let mut body = responses::body(&request, reasoning);
            if let Some(key) = &key {
                body["prompt_cache_key"] = serde_json::json!(key);
            }
            body
        };
        let sent = self.post_responses(&body(&reasoning), &cancel).await;
        let response = match sent {
            // A model that doesn't reason refuses to be asked how. Only when
            // the config didn't name an effort: then the parameters were this
            // adapter's idea, and it can take them back.
            Err(e) if reasoning == Reasoning::Default && refuses_reasoning(&e) => {
                warn!(model = %request.model, error = %e, "model refused reasoning; asking again without it");
                if let Ok(mut set) = self.unreasoned.lock() {
                    set.insert(request.model.clone());
                }
                self.post_responses(&body(&Reasoning::Omit), &cancel)
                    .await?
            }
            other => other?,
        };
        let Some(response) = response else {
            return Ok(StopReason::Canceled);
        };

        let mut reader = http::SseReader::new(response.bytes_stream());
        let mut scanner = prompted.then(PromptedScanner::new);
        let mut stopper = Stopper::new(&request.stop_sequences);
        let mut decoder = Decoder::new();
        let mut stopped = false;

        'read: loop {
            let data = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(StopReason::Canceled),
                next = reader.next_event() => next,
            };
            let Some(data) = data.map_err(|e| self.unreachable(e))? else {
                break;
            };
            if data == "[DONE]" {
                break;
            }
            let event: serde_json::Value = match serde_json::from_str(&data) {
                Ok(event) => event,
                Err(e) => {
                    warn!(error = %e, "skipping malformed SSE event");
                    continue;
                }
            };

            for piece in decoder.feed(&event) {
                match piece {
                    Piece::Event(event) => send(&tx, event).await?,
                    Piece::Text(text) => {
                        let (text, hit) = stopper.feed(&text);
                        emit_text(&tx, scanner.as_mut(), text).await?;
                        if hit {
                            // What the server would have done with `stop`:
                            // the answer ends here and the rest isn't read.
                            stopped = true;
                            break 'read;
                        }
                    }
                }
            }
            if decoder.ending().is_some() {
                break;
            }
        }

        if !stopped {
            emit_text(&tx, scanner.as_mut(), stopper.finish()).await?;
        }
        for event in decoder.unclosed() {
            send(&tx, event).await?;
        }
        let mut saw_tool_call = decoder.saw_call();
        if let Some(scanner) = scanner.as_mut() {
            for event in scanner.finish() {
                send(&tx, event).await?;
            }
            saw_tool_call |= scanner.saw_tool_call();
        }
        send(
            &tx,
            StreamEvent::Usage {
                usage: decoder.usage(),
            },
        )
        .await?;

        match decoder.ending() {
            Some(Ending::Failed(message)) => Err(ProviderError::Stream {
                provider: self.id.clone(),
                message: message.clone(),
            }),
            // Before the calls, for the reason the chat route gives.
            Some(Ending::Incomplete(Some(reason))) if reason == "max_output_tokens" => {
                Ok(StopReason::MaxTokens)
            }
            _ if saw_tool_call => Ok(StopReason::ToolUse),
            Some(_) => Ok(StopReason::EndTurn),
            // Ended by a stop sequence on purpose.
            None if stopped => Ok(StopReason::EndTurn),
            // The route always says how a response ended. A stream that closed
            // without saying was cut off, and what arrived may be half an
            // answer: retried, not kept.
            None => Err(ProviderError::cut_off(&self.id)),
        }
    }
}

/// Whether a refusal is about the reasoning parameters.
///
/// The message is all there is to go on: it names the parameter (`Unsupported
/// parameter: 'reasoning.summary' is not supported with this model`). The bare
/// word isn't enough, because the history carries reasoning items too, and a
/// refusal of one of those (`Item 'rs_1' of type 'reasoning' was provided
/// without its required following item`) says nothing about the model. Taking
/// the parameters back wouldn't help it either.
fn refuses_reasoning(error: &ProviderError) -> bool {
    let ProviderError::Api {
        status: 400, body, ..
    } = error
    else {
        return false;
    };
    !body.contains("type 'reasoning'")
        && (body.contains("reasoning.") || body.contains("'reasoning'"))
}

/// Answer text, through the prompted-tool scanner when there is one.
async fn emit_text(
    tx: &mpsc::Sender<StreamEvent>,
    scanner: Option<&mut PromptedScanner>,
    text: String,
) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    match scanner {
        Some(scanner) => {
            for event in scanner.feed(&text) {
                send(tx, event).await?;
            }
            Ok(())
        }
        None => send(tx, StreamEvent::TextDelta { text }).await,
    }
}

/// Accepts the prefix however a person wrote it in a config file.
///
/// `v3`, `/v3`, and `/v3/` all mean the same thing, and an empty value means
/// the routes sit directly on the base URL. Being lenient here costs nothing
/// and saves a class of "why does it 404" that is invisible in a JSON file.
fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

/// Whether a base URL is OpenAI's own API rather than something speaking its
/// shape.
pub fn is_openai_itself(base_url: &str) -> bool {
    host_of(base_url).eq_ignore_ascii_case("api.openai.com")
}

/// Whether a base URL is Azure OpenAI, directly or through Foundry.
///
/// The three hosts Azure serves its OpenAI routes from: the classic resource
/// endpoint, the Foundry one, and the Cognitive Services one older resources
/// still answer on. A gateway in front of them (an APIM `azure-api.net` route)
/// is not one of these, and is configured like any other gateway.
pub fn is_azure_openai(base_url: &str) -> bool {
    let host = host_of(base_url).to_ascii_lowercase();
    [
        ".openai.azure.com",
        ".services.ai.azure.com",
        ".cognitiveservices.azure.com",
    ]
    .iter()
    .any(|suffix| host.ends_with(suffix))
}

/// Whether requests here carry `prompt_cache_key` unless config says
/// otherwise.
///
/// Azure documents the field and needs no API version for it. Without it, a
/// workspace's conversations all start with the same system prompt and tools,
/// so they hash to the same place and overflow onto machines that have never
/// seen the rest of any one of them: measured on one Windows workspace, 57%
/// of input came from cache where an agent loop should see most of it.
pub fn caches_by_key(base_url: &str) -> bool {
    is_openai_itself(base_url) || is_azure_openai(base_url)
}

fn host_of(base_url: &str) -> &str {
    base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .unwrap_or("")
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
    use taurus_provider::{Message, StreamAccumulator};

    /// What the adapter makes of this stream body.
    async fn streamed(body: &str) -> Result<StopReason> {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body.to_string()),
            )
            .mount(&server)
            .await;
        let provider =
            OpenAiProvider::new("gateway", server.uri(), None, OpenAiCapabilities::default());
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let request = ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
        provider
            .stream(request, tx, tokio_util::sync::CancellationToken::new())
            .await
    }

    /// The `Message` a chat stream folds into, with whatever came up malformed.
    async fn folded(body: &str) -> (Message, Vec<String>) {
        let (message, bad, _) = folded_with_stop(body).await;
        (message, bad)
    }

    /// [`folded`], with how the stream said it ended.
    async fn folded_with_stop(body: &str) -> (Message, Vec<String>, StopReason) {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body.to_string()),
            )
            .mount(&server)
            .await;
        let provider =
            OpenAiProvider::new("openai", server.uri(), None, OpenAiCapabilities::default());
        let (tx, mut rx) = mpsc::channel(64);
        let turn = tokio::spawn(async move {
            provider
                .stream(
                    ChatRequest::new("m", vec![Message::user("go")]),
                    tx,
                    CancellationToken::new(),
                )
                .await
        });
        let mut acc = StreamAccumulator::new();
        while let Some(event) = rx.recv().await {
            acc.push(event);
        }
        let stop = turn.await.expect("the task").expect("the turn");
        let (message, _, bad) = acc.finish();
        (message, bad, stop)
    }

    #[tokio::test]
    async fn a_chunk_naming_its_reasoning_both_ways_is_still_read() {
        let (message, _) = folded(concat!(
            r#"data: {"choices":[{"delta":{"reasoning":null,"reasoning_content":"hmm","content":null}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"reasoning":"so","reasoning_content":null,"content":"ok"},"finish_reason":"stop"}]}"#,
            "\n\ndata: [DONE]\n\n",
        ))
        .await;
        assert_eq!(message.text(), "ok");
        let thought: String = message
            .content
            .iter()
            .filter_map(|b| match b {
                taurus_provider::ContentBlock::Thinking { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thought, "hmmso");
    }

    #[tokio::test]
    async fn a_call_the_output_limit_cut_off_ends_on_the_limit() {
        let (message, bad, stop) = folded_with_stop(concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"write_file","arguments":"{\"content\": \"aaa"}}]},"finish_reason":"length"}]}"#,
            "\n\ndata: [DONE]\n\n",
        ))
        .await;
        assert_eq!(stop, StopReason::MaxTokens);
        assert_eq!(bad, ["c1"]);
        assert!(message.has_tool_use());
    }

    #[tokio::test]
    async fn an_id_repeated_on_every_fragment_is_still_one_call() {
        let (message, bad) = folded(concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"p\":"}}]}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}"#,
            "\n\ndata: [DONE]\n\n",
        ))
        .await;
        assert!(bad.is_empty(), "{bad:?}");
        let calls: Vec<_> = message.tool_uses().collect();
        assert_eq!(calls.len(), 1, "{message:?}");
        assert_eq!(calls[0].2, &serde_json::json!({"p": 1}));
    }

    #[tokio::test]
    async fn interleaved_parallel_calls_keep_their_own_arguments() {
        let frame = |index: u32, id: Option<&str>, args: &str| {
            let mut call = serde_json::json!({"index": index, "function": {"arguments": args}});
            if let Some(id) = id {
                call["id"] = id.into();
                call["function"]["name"] = format!("t{index}").into();
            }
            let chunk = serde_json::json!({"choices": [{"delta": {"tool_calls": [call]}}]});
            format!("data: {chunk}\n\n")
        };
        let body = [
            frame(0, Some("a"), ""),
            frame(1, Some("b"), ""),
            frame(0, None, r#"{"p":"#),
            frame(1, None, r#"{"q":"#),
            frame(0, None, "1}"),
            frame(1, None, "2}"),
            "data: [DONE]\n\n".to_string(),
        ]
        .concat();
        let (message, bad) = folded(&body).await;
        assert!(bad.is_empty(), "{bad:?}");
        let inputs: Vec<_> = message
            .tool_uses()
            .map(|(_, _, input)| input.clone())
            .collect();
        assert_eq!(
            inputs,
            vec![serde_json::json!({"p": 1}), serde_json::json!({"q": 2})]
        );
    }

    #[tokio::test]
    async fn calls_with_no_index_each_finish_and_a_call_with_no_id_is_kept() {
        // No `index`: both calls read as index 0, and the first must still
        // close. No `id`: the call is named, and its arguments must not drop.
        let body = concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"c1","function":{"name":"read","arguments":"{\"p\":1}"}}]}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"c2","function":{"name":"read","arguments":"{\"p\":2}"}}]}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"grep","arguments":"{\"q\":"}}]}}]}"#,
            "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"3}"}}]},"finish_reason":"tool_calls"}]}"#,
            "\n\n",
            "data: [DONE]\n\n",
        );
        let (message, bad) = folded(body).await;
        assert!(bad.is_empty(), "{bad:?}");
        let calls: Vec<_> = message
            .tool_uses()
            .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()))
            .collect();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[0].2, serde_json::json!({"p": 1}));
        assert_eq!(calls[1].2, serde_json::json!({"p": 2}));
        assert_eq!(calls[2].1, "grep");
        assert_eq!(calls[2].2, serde_json::json!({"q": 3}));
        assert!(!calls[2].0.is_empty());
    }

    #[tokio::test]
    async fn a_chunk_with_null_tool_calls_keeps_its_text() {
        let (message, _) = folded(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\",\"tool_calls\":null}}]}\n\ndata: [DONE]\n\n",
        )
        .await;
        assert_eq!(message.text(), "hi");
    }

    #[test]
    fn a_refused_reasoning_item_is_not_a_refused_parameter() {
        let refused = |body: &str| {
            refuses_reasoning(&ProviderError::Api {
                provider: "openai".into(),
                status: 400,
                body: body.into(),
                retry_after: None,
            })
        };
        assert!(refused(
            "Unsupported parameter: 'reasoning.summary' is not supported"
        ));
        assert!(refused("Unsupported parameter: 'reasoning'"));
        assert!(!refused(
            "Item 'rs_1' of type 'reasoning' was provided without its required following item."
        ));
    }

    #[tokio::test]
    async fn an_error_inside_the_stream_is_not_a_finished_turn() {
        for body in [
            "data: {\"error\":{\"message\":\"upstream died\"}}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"error\"}]}\n\n",
        ] {
            assert!(
                matches!(streamed(body).await, Err(ProviderError::Stream { .. })),
                "{body}"
            );
        }
    }

    #[tokio::test]
    async fn a_chat_stream_that_closes_without_ending_is_an_error() {
        let cut = "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n";
        assert!(matches!(
            streamed(cut).await,
            Err(ProviderError::Stream { .. })
        ));

        // Either marker is enough: compatible servers don't all send both.
        let done = format!("{cut}data: [DONE]\n\n");
        assert_eq!(streamed(&done).await.unwrap(), StopReason::EndTurn);
        let reason = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
        assert_eq!(streamed(reason).await.unwrap(), StopReason::EndTurn);
    }

    fn provider(base_url: &str, prefix: Option<&str>) -> OpenAiProvider {
        OpenAiProvider::new("test", base_url, None, OpenAiCapabilities::default())
            .with_api_prefix(prefix)
    }

    /// The headers `authorize` actually puts on a request.
    ///
    /// Built through `reqwest` rather than by reading the struct back, so the
    /// assertion is about the bytes on the wire.
    fn auth_headers(key: Option<&str>, header: Option<&str>) -> reqwest::header::HeaderMap {
        let provider = OpenAiProvider::new(
            "test",
            "http://x",
            key.map(str::to_string),
            OpenAiCapabilities::default(),
        )
        .with_api_key_header(header);

        provider
            .authorize(provider.client.get("http://x"))
            .build()
            .expect("the request must be constructible")
            .headers()
            .clone()
    }

    #[tokio::test]
    async fn a_declared_list_is_the_model_list() {
        // The base URL is deliberately unroutable: if `models()` reached for
        // `/v1/models` at all this would fail rather than answer, which is the
        // whole claim being made — declared models cost no request, so a
        // gateway with no listing route can still offer more than one model.
        let provider = OpenAiProvider::new(
            "apim",
            "http://127.0.0.1:1",
            None,
            OpenAiCapabilities::default(),
        )
        .with_models(vec![
            ModelSpec::new("gpt-4o"),
            ModelSpec {
                id: "llama-3.1-8b".into(),
                display_name: Some("Llama 3.1 8B".into()),
                ..ModelSpec::default()
            },
        ]);

        let models = provider
            .models()
            .await
            .expect("declared models cannot fail");
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-4o", "llama-3.1-8b"]
        );
        // An id is its own label unless the config gave it a better one.
        assert_eq!(models[0].display_name, "gpt-4o");
        assert_eq!(models[1].display_name, "Llama 3.1 8B");
    }

    #[tokio::test]
    async fn a_model_can_override_the_provider_it_is_served_by() {
        // One gateway, two models that share nothing. Told the provider-wide
        // 128k, the 8k model compacts tens of thousands of tokens too late —
        // which is a context-overflow error, not a formatting nicety.
        let provider = OpenAiProvider::new(
            "apim",
            "http://127.0.0.1:1",
            None,
            OpenAiCapabilities {
                native_tools: true,
                vision: true,
                context_length: 128_000,
            },
        )
        .with_models(vec![
            ModelSpec::new("gpt-4o"),
            ModelSpec {
                id: "llama-3.1-8b".into(),
                context_length: Some(8192),
                native_tools: Some(false),
                vision: Some(false),
                ..ModelSpec::default()
            },
        ]);

        let inherited = provider.capabilities("gpt-4o").await.unwrap();
        assert_eq!(inherited.context_length, 128_000);
        assert!(inherited.native_tools);
        assert!(inherited.vision);

        let overridden = provider.capabilities("llama-3.1-8b").await.unwrap();
        assert_eq!(overridden.context_length, 8192);
        assert!(!overridden.native_tools);
        assert!(!overridden.vision);
    }

    #[tokio::test]
    async fn an_openai_model_reads_images_unless_told_otherwise() {
        // The hosted API has not served a text-only chat model since gpt-4o.
        // Defaulting this off refused every screenshot sent to the provider
        // most people configure first, and no config could turn it back on.
        let provider = OpenAiProvider::new(
            "openai",
            "http://127.0.0.1:1",
            None,
            OpenAiCapabilities::default(),
        );

        assert!(provider.capabilities("gpt-5.6-sol").await.unwrap().vision);
    }

    #[tokio::test]
    async fn a_model_nobody_declared_still_gets_the_provider_defaults() {
        // Resuming a conversation started before the list was trimmed, or a
        // model named by `default_model` alone. Neither is a reason to fail.
        let provider = OpenAiProvider::new(
            "apim",
            "http://127.0.0.1:1",
            None,
            OpenAiCapabilities {
                native_tools: false,
                vision: false,
                context_length: 32_000,
            },
        )
        .with_models(vec![ModelSpec::new("gpt-4o")]);

        let caps = provider.capabilities("something-else").await.unwrap();
        assert_eq!(caps.context_length, 32_000);
        assert!(!caps.native_tools);
    }

    #[tokio::test]
    async fn a_model_declared_without_native_tools_is_prompted_for_them() {
        // The provider says native tools; the small model behind the same
        // gateway says not. Its request must describe the tools in the prompt,
        // or it answers as though it had none.
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream"),
            )
            .mount(&server)
            .await;
        let provider =
            OpenAiProvider::new("gateway", server.uri(), None, OpenAiCapabilities::default())
                .with_models(vec![ModelSpec {
                    id: "llama-3.1-8b".into(),
                    native_tools: Some(false),
                    ..ModelSpec::default()
                }]);
        let request = ChatRequest::new("llama-3.1-8b", vec![taurus_provider::Message::user("go")])
            .with_tools(vec![taurus_provider::ToolDef {
                name: "read_file".into(),
                description: "Reads a file.".into(),
                input_schema: serde_json::json!({"type": "object"}),
            }]);
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        provider
            .stream(request, tx, tokio_util::sync::CancellationToken::new())
            .await
            .expect("the stream ends cleanly");

        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(
            body["tools"]
                .as_array()
                .is_none_or(|tools| tools.is_empty()),
            "a model declared without native tools was sent them natively: {body}"
        );
        assert!(
            body.to_string().contains("read_file"),
            "the tools must be described in the prompt instead: {body}"
        );
    }

    #[test]
    fn a_key_with_no_header_named_is_still_a_bearer_token() {
        // The default has to stay byte-identical: every existing config relies
        // on it, and a silent change here reads as "my API key stopped working".
        let headers = auth_headers(Some("sk-abc"), None);
        assert_eq!(headers["authorization"], "Bearer sk-abc");
    }

    #[test]
    fn a_named_header_carries_the_key_with_no_scheme_prefix() {
        // Azure APIM: `Ocp-Apim-Subscription-Key: <key>`, bare. A `Bearer `
        // in front of it is a 401 that looks like a wrong key.
        let headers = auth_headers(Some("sub-key"), Some("Ocp-Apim-Subscription-Key"));
        assert_eq!(headers["ocp-apim-subscription-key"], "sub-key");
        assert!(
            !headers.contains_key("authorization"),
            "the bearer header must not also be sent"
        );
    }

    #[test]
    fn azure_openais_own_header_works_the_same_way() {
        let headers = auth_headers(Some("azure-key"), Some("api-key"));
        assert_eq!(headers["api-key"], "azure-key");
    }

    #[test]
    fn naming_authorization_sends_the_key_without_bearer() {
        // The reason there is no separate prefix setting: a gateway wanting a
        // bare Authorization is expressible with the one knob.
        let headers = auth_headers(Some("raw-token"), Some("Authorization"));
        assert_eq!(headers["authorization"], "raw-token");
    }

    #[test]
    fn the_key_is_marked_sensitive_so_it_stays_out_of_debug_output() {
        // reqwest renders headers with `{:?}` when tracing a request.
        let headers = auth_headers(Some("sub-key"), Some("Ocp-Apim-Subscription-Key"));
        assert!(headers["ocp-apim-subscription-key"].is_sensitive());
        assert!(!format!("{headers:?}").contains("sub-key"));
    }

    #[test]
    fn a_header_name_is_accepted_however_it_was_written() {
        for written in [" api-key ", "api-key"] {
            assert_eq!(auth_headers(Some("k"), Some(written))["api-key"], "k");
        }
        // Blank means "not set", not "a header with no name", which would be
        // an unbuildable request rather than a config error the user can see.
        for written in ["", "   "] {
            assert_eq!(
                auth_headers(Some("k"), Some(written))["authorization"],
                "Bearer k",
                "{written:?} should fall back to bearer auth"
            );
        }
    }

    #[test]
    fn no_key_configured_sends_no_credential_either_way() {
        assert!(auth_headers(None, None).get("authorization").is_none());
        let named = auth_headers(None, Some("api-key"));
        assert!(named.get("api-key").is_none());
    }

    #[test]
    fn a_key_that_cannot_be_a_header_value_is_dropped_rather_than_panicking() {
        // A pasted key with a trailing newline in the env var. Sending nothing
        // yields a 401 the user can act on; unwrapping would take down the app.
        let headers = auth_headers(Some("bad\nkey"), Some("api-key"));
        assert!(headers.get("api-key").is_none());
    }

    #[test]
    fn the_default_prefix_is_what_almost_every_server_uses() {
        let p = provider("http://localhost:8000", None);
        assert_eq!(
            p.chat_url(),
            "http://localhost:8000/v1/chat/completions",
            "the default must stay byte-identical to the old hardcoded route"
        );
        assert_eq!(p.models_url(), "http://localhost:8000/v1/models");
    }

    #[test]
    fn an_openvino_model_server_can_be_moved_to_its_own_prefix() {
        // OVMS before 2026.3 serves the OpenAI routes under /v3 only.
        let p = provider("http://localhost:8000", Some("/v3"));
        assert_eq!(p.chat_url(), "http://localhost:8000/v3/chat/completions");
        assert_eq!(p.models_url(), "http://localhost:8000/v3/models");
    }

    #[test]
    fn the_prefix_is_never_applied_twice() {
        // Regression: the routes were once written as `url("/v1/models")`,
        // which silently became `/v1/v1/models` once a prefix existed.
        for prefix in [None, Some("/v1"), Some("/v3")] {
            let p = provider("http://x", prefix);
            assert_eq!(
                p.models_url().matches("/v1/").count() + p.models_url().matches("/v3/").count(),
                1
            );
            assert!(!p.chat_url().contains("/v1/v1/"), "{}", p.chat_url());
        }
    }

    #[test]
    fn the_prefix_is_accepted_however_it_was_written() {
        for written in ["/v3", "v3", "/v3/", " v3 "] {
            assert_eq!(
                provider("http://x", Some(written)).models_url(),
                "http://x/v3/models",
                "{written:?} should mean the same thing"
            );
        }
    }

    #[test]
    fn the_rerank_route_follows_the_configured_prefix() {
        // Same trap the other two routes already have a test for: written
        // inline as `url("/v1/rerank")` this becomes `/v1/v1/rerank` on a
        // default config and nothing catches it.
        assert_eq!(
            provider("http://x", None).rerank_url(),
            "http://x/v1/rerank"
        );
        assert_eq!(
            provider("http://x", Some("/v3")).rerank_url(),
            "http://x/v3/rerank"
        );
    }

    #[test]
    fn a_rerank_body_asks_for_ranks_rather_than_the_documents_back() {
        let documents = vec!["alpha".to_string(), "beta".to_string()];
        let body = serde_json::to_value(RerankBody {
            model: "bge-reranker-v2-m3",
            query: "where the retry backoff is",
            documents: &documents,
            top_n: documents.len(),
            return_documents: false,
        })
        .expect("serializes");

        assert_eq!(body["top_n"], 2);
        assert_eq!(
            body["return_documents"], false,
            "the caller still holds the documents; echoing them back doubles \
             the response for nothing"
        );
        assert_eq!(body["documents"][1], "beta");
    }

    #[test]
    fn a_reranked_response_is_read_whichever_name_the_server_gives_the_score() {
        // Cohere, Jina, Voyage and llama.cpp say `relevance_score`; TEI says
        // `score`. Both are the same field and neither is wrong.
        for field in ["relevance_score", "score"] {
            let raw = format!(r#"{{"results":[{{"index":1,"{field}":-4.75}}]}}"#);
            let parsed: RerankResponse = serde_json::from_str(&raw).expect("{field} should parse");
            assert_eq!(parsed.results[0].index, 1);
            assert_eq!(parsed.results[0].relevance_score, -4.75);
        }
    }

    #[tokio::test]
    async fn reranking_nothing_asks_the_server_nothing() {
        // The empty shortlist is reachable: a search that matched no passages
        // still runs the tool to the end. A round trip to score zero documents
        // is a round trip that can fail, so it is not made.
        let scores = provider("http://127.0.0.1:1", None)
            .rerank("any-model", "any query", &[])
            .await
            .expect("an empty rerank must not touch the network");
        assert!(scores.is_empty());
    }

    #[tokio::test]
    async fn a_backend_with_no_reranking_route_says_so_by_name() {
        // The default on the trait, exercised through a provider that never
        // implemented it. The message has to name the provider, because the
        // user's next move is to point the setting at a different one.
        struct Chatty;

        #[async_trait]
        impl Provider for Chatty {
            fn id(&self) -> &str {
                "ollama"
            }
            async fn models(&self) -> Result<Vec<ModelInfo>> {
                Ok(Vec::new())
            }
            async fn capabilities(&self, _: &str) -> Result<Capabilities> {
                Ok(Capabilities::default())
            }
            async fn stream(
                &self,
                _: ChatRequest,
                _: mpsc::Sender<StreamEvent>,
                _: CancellationToken,
            ) -> Result<StopReason> {
                Ok(StopReason::EndTurn)
            }
        }

        let error = Chatty
            .rerank("m", "q", &["doc".to_string()])
            .await
            .expect_err("the default refuses");
        let message = error.to_string();
        assert!(message.contains("ollama"), "{message}");
        assert!(message.contains("--reranking"), "{message}");
    }

    #[test]
    fn an_empty_prefix_puts_the_routes_on_the_base_url() {
        // What a reverse proxy that already strips the version segment needs.
        for written in ["", "/", "  "] {
            assert_eq!(
                provider("http://x", Some(written)).models_url(),
                "http://x/models",
                "{written:?} should mean no prefix"
            );
        }
    }

    #[test]
    fn a_prefix_may_have_more_than_one_segment() {
        let p = provider("https://gateway.example", Some("/openai/v1"));
        assert_eq!(
            p.chat_url(),
            "https://gateway.example/openai/v1/chat/completions"
        );
    }

    #[test]
    fn a_trailing_slash_on_the_base_url_does_not_double_up() {
        let p = provider("http://localhost:8000/", Some("/v3"));
        assert_eq!(p.models_url(), "http://localhost:8000/v3/models");
    }

    #[test]
    fn the_embeddings_route_follows_the_configured_prefix() {
        assert_eq!(
            provider("http://x", None).embeddings_url(),
            "http://x/v1/embeddings"
        );
        assert_eq!(
            provider("http://x", Some("/v3")).embeddings_url(),
            "http://x/v3/embeddings"
        );
    }

    #[test]
    fn an_embedding_body_sends_an_array_even_for_one_string() {
        // The API takes a bare string too. Always sending the array means one
        // code path rather than two that have to agree about the response.
        let inputs = vec!["one chunk".to_string()];
        let body = serde_json::to_value(EmbedBody {
            model: "text-embedding-3-small",
            input: &inputs,
        })
        .expect("serializes");
        assert!(body["input"].is_array());
        assert_eq!(body["input"][0], "one chunk");
    }

    #[tokio::test]
    async fn embedding_nothing_asks_the_server_nothing() {
        let vectors = provider("http://127.0.0.1:1", None)
            .embed("any-model", &[])
            .await
            .expect("an empty batch must not touch the network");
        assert!(vectors.is_empty());
    }

    #[test]
    fn embeddings_are_placed_by_the_index_the_server_reported() {
        // Out of order on the wire, in order in the result. A vector attached
        // to the wrong chunk is a search that confidently returns the wrong
        // file, which is far harder to notice than one that fails.
        let raw = r#"{"data":[
            {"index":2,"embedding":[3.0]},
            {"index":0,"embedding":[1.0]},
            {"index":1,"embedding":[2.0]}
        ]}"#;
        let parsed: EmbedResponse = serde_json::from_str(raw).expect("parses");
        let mut placed = vec![None; 3];
        for item in parsed.data {
            placed[item.index] = Some(item.embedding);
        }
        assert_eq!(
            placed,
            vec![Some(vec![1.0]), Some(vec![2.0]), Some(vec![3.0])]
        );
    }

    #[tokio::test]
    async fn a_backend_that_never_answers_ends_the_request_on_its_own() {
        // No Stop is pressed and nothing is ever sent back: only the stall
        // timeout can end this, and the test's own deadline is the proof.
        let base = http::testing::silent_after(b"").await;
        let provider = OpenAiProvider::new(
            "openai",
            base,
            Some("sk-test".into()),
            OpenAiCapabilities::default(),
        )
        .with_client(http::Client::stalling_after(
            std::time::Duration::from_millis(200),
        ));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let request = ChatRequest::new("gpt-5", vec![taurus_provider::Message::user("hi")]);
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
    async fn a_refused_key_and_a_refused_model_say_different_things() {
        // Both used to read "missing credentials", so somebody with no access
        // to one model was told to fix a key that was fine.
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(401).set_body_json(
                serde_json::json!({"error": {"message": "Incorrect API key provided"}}),
            ))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(403).set_body_json(
                serde_json::json!({"error": {"message": "You do not have access to this model"}}),
            ))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new(
            "openai",
            server.uri(),
            Some("sk-test".into()),
            OpenAiCapabilities::default(),
        );

        let refused = provider.models().await.expect_err("a 401");
        assert!(
            matches!(refused, ProviderError::MissingCredentials { .. }),
            "{refused:?}"
        );
        assert!(
            refused.to_string().contains("Incorrect API key provided"),
            "{refused}"
        );

        let forbidden = provider.models().await.expect_err("a 403");
        assert_eq!(forbidden.kind(), "api_4xx");
        assert!(
            forbidden.to_string().contains("do not have access"),
            "{forbidden}"
        );
    }

    /// An SSE body in the Responses route's shape: a named event per frame.
    fn sse(events: &[serde_json::Value]) -> String {
        events
            .iter()
            .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
            .collect()
    }

    fn completed(usage: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"type": "response.completed", "response": {"status": "completed", "usage": usage}})
    }

    /// Runs one request through `provider` and keeps what it streamed.
    async fn run(
        provider: &OpenAiProvider,
        request: ChatRequest,
    ) -> (Result<StopReason>, taurus_provider::Message, TokenUsage) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(256);
        let collect = tokio::spawn(async move {
            let mut acc = taurus_provider::StreamAccumulator::new();
            while let Some(event) = rx.recv().await {
                acc.push(event);
            }
            acc.finish()
        });
        let stop = provider
            .stream(request, tx, tokio_util::sync::CancellationToken::new())
            .await;
        let (message, usage, _) = collect.await.unwrap();
        (stop, message, usage)
    }

    fn responses_provider(uri: String) -> OpenAiProvider {
        OpenAiProvider::new("openai", uri, None, OpenAiCapabilities::default())
            .with_api(OpenAiApi::Responses)
    }

    fn read_file_tool() -> taurus_provider::ToolDef {
        taurus_provider::ToolDef {
            name: "read_file".into(),
            description: "Reads a file.".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    async fn bodies(server: &wiremock::MockServer) -> Vec<serde_json::Value> {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn the_responses_route_carries_reasoning_and_a_call_together() {
        // The request chat completions refuses on a reasoning model: tools and
        // reasoning at once. Here it's a summary, a sealed copy of the
        // reasoning for the next request, and the call it led to.
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = sse(&[
            json!({"type": "response.created", "response": {"status": "in_progress"}}),
            json!({"type": "response.output_item.added", "output_index": 0,
                   "item": {"type": "reasoning", "id": "rs_1", "summary": []}}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0,
                   "summary_index": 0, "delta": "Need the "}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0,
                   "summary_index": 0, "delta": "file."}),
            json!({"type": "response.output_item.done", "output_index": 0,
                   "item": {"type": "reasoning", "id": "rs_1", "encrypted_content": "gAAA-sealed"}}),
            json!({"type": "response.output_item.added", "output_index": 1,
                   "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1",
                            "name": "read_file", "arguments": ""}}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 1,
                   "delta": "{\"path\":"}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 1,
                   "delta": "\"a.rs\"}"}),
            json!({"type": "response.output_item.done", "output_index": 1,
                   "item": {"type": "function_call", "call_id": "call_1",
                            "arguments": "{\"path\":\"a.rs\"}"}}),
            completed(json!({"input_tokens": 120, "output_tokens": 40,
                             "input_tokens_details": {"cached_tokens": 100},
                             "output_tokens_details": {"reasoning_tokens": 30}})),
        ]);
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
            .mount(&server)
            .await;

        let provider = responses_provider(server.uri());
        let request = ChatRequest::new("gpt-6.1-sol", vec![taurus_provider::Message::user("go")])
            .with_system("Be brief.")
            .with_tools(vec![read_file_tool()]);
        let (stop, message, usage) = run(&provider, request).await;

        assert_eq!(stop.unwrap(), StopReason::ToolUse);
        assert_eq!(
            message.content[0],
            taurus_provider::ContentBlock::Thinking {
                text: "Need the file.".into(),
                signature: Some(format!(
                    "{}gAAA-sealed",
                    taurus_provider::OPENAI_REASONING_PREFIX
                )),
            }
        );
        let calls = message.tool_uses().collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "call_1");
        assert_eq!(calls[0].2, &json!({"path": "a.rs"}));
        assert_eq!(usage.input_tokens, 120);
        assert_eq!(usage.cache_read_input_tokens, Some(100));
        assert_eq!(usage.reasoning_tokens, Some(30));

        let sent = &bodies(&server).await[0];
        assert_eq!(sent["instructions"], "Be brief.");
        assert_eq!(sent["store"], false);
        assert_eq!(sent["reasoning"]["summary"], "auto");
        assert_eq!(sent["tools"][0]["name"], "read_file");
        assert!(provider.capabilities("gpt-6.1-sol").await.unwrap().thinking);

        // And the turn goes back the way it came: reasoning, then the call.
        let mut history = vec![taurus_provider::Message::user("go"), message];
        history.push(taurus_provider::Message::new(
            taurus_provider::Role::User,
            vec![taurus_provider::ContentBlock::tool_result(
                "call_1",
                "fn main() {}",
            )],
        ));
        let items = responses::input_items(&ChatRequest::new("gpt-6.1-sol", history));
        let kinds = items
            .iter()
            .map(|i| i["type"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "message",
                "reasoning",
                "function_call",
                "function_call_output"
            ]
        );
        assert_eq!(items[1]["encrypted_content"], "gAAA-sealed");
    }

    #[tokio::test]
    async fn a_model_that_refuses_reasoning_is_asked_again_without_it_and_remembered() {
        // A model with no reasoning on this route, and a 400 for asking. The turn
        // must not see that, and the next turn must not pay for it again.
        use serde_json::json;
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .and(body_partial_json(json!({"reasoning": {"summary": "auto"}})))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": {
                "message": "Unsupported parameter: 'reasoning.summary' is not supported with this model.",
                "type": "invalid_request_error", "param": "reasoning.summary"}})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                sse(&[
                    json!({"type": "response.output_text.delta", "output_index": 0, "delta": "hi"}),
                    completed(json!({"input_tokens": 3, "output_tokens": 1})),
                ]),
                "text/event-stream",
            ))
            .mount(&server)
            .await;

        let provider = responses_provider(server.uri());
        let ask = || ChatRequest::new("gpt-4.1", vec![taurus_provider::Message::user("hi")]);
        let (stop, message, _) = run(&provider, ask()).await;
        assert_eq!(stop.unwrap(), StopReason::EndTurn);
        assert_eq!(message.text(), "hi");
        let (stop, _, _) = run(&provider, ask()).await;
        assert_eq!(stop.unwrap(), StopReason::EndTurn);

        let sent = bodies(&server).await;
        assert_eq!(
            sent.len(),
            3,
            "one refusal, then two plain requests: {sent:#?}"
        );
        assert!(sent[1].get("reasoning").is_none() && sent[1].get("include").is_none());
        assert!(sent[2].get("reasoning").is_none());
        assert!(!provider.capabilities("gpt-4.1").await.unwrap().thinking);
    }

    #[tokio::test]
    async fn a_configured_effort_is_never_dropped_quietly() {
        // Somebody wrote it down. The API's refusal says which values the
        // model takes, which is the useful thing to show them.
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": {
                "message": "Unsupported value: 'reasoning.effort' does not support 'xhigh' with this model."}})))
            .mount(&server)
            .await;

        let provider = responses_provider(server.uri()).with_reasoning_effort(Some(" XHigh "));
        let (stop, _, _) = run(
            &provider,
            ChatRequest::new("gpt-6.1-sol", vec![taurus_provider::Message::user("hi")]),
        )
        .await;
        let error = stop.expect_err("the refusal surfaces");
        assert!(
            error.to_string().contains("does not support 'xhigh'"),
            "{error}"
        );
        let sent = bodies(&server).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["reasoning"]["effort"], "xhigh");
    }

    #[tokio::test]
    async fn chat_completions_sends_the_effort_when_one_is_named() {
        // The other way to give a reasoning model tools: on this route,
        // `none` is the only effort that takes them.
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream"),
            )
            .mount(&server)
            .await;
        let named =
            OpenAiProvider::new("openai", server.uri(), None, OpenAiCapabilities::default())
                .with_reasoning_effort(Some("none"));
        let silent =
            OpenAiProvider::new("openai", server.uri(), None, OpenAiCapabilities::default());
        let ask = || ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
        run(&named, ask()).await.0.unwrap();
        run(&silent, ask()).await.0.unwrap();

        let sent = bodies(&server).await;
        assert_eq!(sent[0]["reasoning_effort"], "none");
        assert!(sent[1].get("reasoning_effort").is_none(), "{}", sent[1]);
    }

    #[test]
    fn only_openai_itself_and_azure_are_sent_a_cache_key_by_default() {
        assert!(is_openai_itself("https://api.openai.com"));
        assert!(is_openai_itself("https://API.openai.com:443"));
        assert!(!is_openai_itself("https://gateway.example.com/openai"));
        assert!(!is_openai_itself("http://localhost:8080"));
        assert!(!is_openai_itself("https://api.openai.com.evil.example"));

        assert!(caches_by_key("https://api.openai.com"));
        assert!(caches_by_key("https://my-res.openai.azure.com/openai"));
        assert!(caches_by_key(
            "https://My-Res.services.ai.azure.com/openai/v1"
        ));
        assert!(caches_by_key("https://my-res.cognitiveservices.azure.com"));
        // A gateway in front of Azure is configured, not guessed.
        assert!(!caches_by_key("https://gw.azure-api.net/openai"));
        assert!(!caches_by_key("https://openai.azure.com.evil.example"));
        assert!(!caches_by_key("http://localhost:8080"));
    }

    #[test]
    fn an_azure_provider_sends_the_key_unless_told_not_to() {
        let azure = || {
            OpenAiProvider::new(
                "azure",
                "https://my-res.openai.azure.com/openai",
                None,
                OpenAiCapabilities::default(),
            )
        };
        let mut request = ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
        request.cache_key = Some("conversation-1".into());
        assert_eq!(
            azure().cache_key(&request).as_deref(),
            Some("conversation-1")
        );
        assert_eq!(
            azure().with_prompt_cache_key(false).cache_key(&request),
            None
        );
    }

    #[tokio::test]
    async fn both_routes_send_the_conversation_as_the_cache_key_when_on() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream"),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                sse(&[completed(
                    serde_json::json!({"input_tokens": 1, "output_tokens": 1}),
                )]),
                "text/event-stream",
            ))
            .mount(&server)
            .await;
        let ask = || {
            let mut request = ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]);
            request.cache_key = Some("conversation-1".into());
            request
        };
        let chat = OpenAiProvider::new("openai", server.uri(), None, OpenAiCapabilities::default())
            .with_prompt_cache_key(true);
        let responses = responses_provider(server.uri()).with_prompt_cache_key(true);
        let compatible =
            OpenAiProvider::new("local", server.uri(), None, OpenAiCapabilities::default());
        run(&chat, ask()).await.0.unwrap();
        run(&responses, ask()).await.0.unwrap();
        run(&compatible, ask()).await.0.unwrap();

        let sent = bodies(&server).await;
        assert_eq!(sent[0]["prompt_cache_key"], "conversation-1");
        assert_eq!(sent[1]["prompt_cache_key"], "conversation-1");
        assert!(sent[2].get("prompt_cache_key").is_none(), "{}", sent[2]);
    }

    #[tokio::test]
    async fn a_prompted_model_on_this_route_still_stops_at_a_fabricated_result() {
        // The route takes no `stop`, and the prompted fallback relies on one.
        // The adapter enforces it on the text instead.
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                sse(&[
                    json!({"type": "response.output_text.delta", "output_index": 0,
                           "delta": "<tool_call>{\"name\":\"read_file\",\"input\":{}}</tool_call><tool_"}),
                    json!({"type": "response.output_text.delta", "output_index": 0,
                           "delta": "result>made up</tool_result> so the answer is 42"}),
                    completed(json!({"input_tokens": 3, "output_tokens": 30})),
                ]),
                "text/event-stream",
            ))
            .mount(&server)
            .await;

        let provider = OpenAiProvider::new(
            "local",
            server.uri(),
            None,
            OpenAiCapabilities {
                native_tools: false,
                ..OpenAiCapabilities::default()
            },
        )
        .with_api(OpenAiApi::Responses);
        let request = ChatRequest::new("m", vec![taurus_provider::Message::user("go")])
            .with_tools(vec![read_file_tool()]);
        let (stop, message, _) = run(&provider, request).await;

        assert_eq!(stop.unwrap(), StopReason::ToolUse);
        assert_eq!(message.tool_uses().count(), 1);
        assert!(!message.text().contains("42"), "{}", message.text());
        let sent = &bodies(&server).await[0];
        assert!(sent.get("tools").is_none(), "{sent}");
        assert!(sent.get("stop").is_none(), "{sent}");
    }

    #[tokio::test]
    async fn how_a_response_ends_decides_the_stop_reason() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        async fn ending(events: Vec<serde_json::Value>) -> Result<StopReason> {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/responses"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_raw(sse(&events), "text/event-stream"),
                )
                .mount(&server)
                .await;
            let provider = responses_provider(server.uri());
            run(
                &provider,
                ChatRequest::new("m", vec![taurus_provider::Message::user("hi")]),
            )
            .await
            .0
        }
        let text =
            json!({"type": "response.output_text.delta", "output_index": 0, "delta": "partial"});

        let cut = ending(vec![
            text.clone(),
            json!({"type": "response.incomplete", "response": {
                "incomplete_details": {"reason": "max_output_tokens"}}}),
        ])
        .await;
        assert_eq!(cut.unwrap(), StopReason::MaxTokens);

        let failed = ending(vec![
            text.clone(),
            json!({"type": "response.failed", "response": {
                "error": {"code": "server_error", "message": "The model had a problem."}}}),
        ])
        .await
        .expect_err("a failed response is an error");
        assert!(failed.is_transient(), "{failed:?}");
        assert!(
            failed
                .to_string()
                .contains("The model had a problem. (server_error)"),
            "{failed}"
        );

        // Closed with no ending at all: half an answer, which is retried
        // rather than kept as though it were the whole one.
        let dropped = ending(vec![text])
            .await
            .expect_err("a cut-off stream is an error");
        assert!(dropped.is_transient(), "{dropped:?}");
    }
}
