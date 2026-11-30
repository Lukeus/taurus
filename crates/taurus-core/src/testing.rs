//! A scripted provider for exercising the loop without a model.
//!
//! Every behavior the agent loop is responsible for — tool dispatch, ordering,
//! error recovery, cancellation, the iteration ceiling — is deterministic given
//! the model's output, so the tests script that output directly instead of
//! hoping a real model cooperates.

use std::sync::Arc;

use async_trait::async_trait;
use taurus_provider::{
    Capabilities, ChatRequest, ModelInfo, Provider, ProviderError, Result, StopReason, StreamEvent,
};
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;

/// One scripted assistant turn.
pub struct ScriptedTurn {
    pub events: Vec<StreamEvent>,
    pub stop: StopReason,
    /// When set, the request fails with this instead of completing.
    ///
    /// `events` are still emitted first, so a failure part-way through a stream
    /// is scriptable too — which is the case the loop must *not* retry, and so
    /// the one worth being able to write a test for.
    pub failure: Option<ProviderError>,
    /// When set, the user presses Stop once `events` have streamed, and the
    /// request ends the way every adapter ends a canceled one: `Canceled`,
    /// with no `ToolUseEnd` for a call that was still open.
    ///
    /// The one place the loop meets Stop half-way through a message rather
    /// than between two of them, which is where a call can be left without its
    /// result.
    pub stopped: bool,
}

impl ScriptedTurn {
    /// A turn that just says something and ends.
    pub fn text(text: &str) -> Self {
        Self {
            events: vec![StreamEvent::TextDelta { text: text.into() }],
            stop: StopReason::EndTurn,
            failure: None,
            stopped: false,
        }
    }

    /// A turn streamed a token at a time, the way a real one arrives.
    ///
    /// `ScriptedTurn::text` sends the whole answer as one delta, which is the
    /// shape almost every test wants and the one shape that cannot show what
    /// the loop does with a *run* of them.
    pub fn tokens(tokens: &[&str]) -> Self {
        Self {
            events: tokens
                .iter()
                .map(|text| StreamEvent::TextDelta {
                    text: (*text).into(),
                })
                .collect(),
            stop: StopReason::EndTurn,
            failure: None,
            stopped: false,
        }
    }

    /// A turn that thinks out loud before answering.
    pub fn thinks_then_says(thinking: &[&str], text: &[&str]) -> Self {
        let mut events: Vec<StreamEvent> = thinking
            .iter()
            .map(|t| StreamEvent::ThinkingDelta { text: (*t).into() })
            .collect();
        events.extend(
            text.iter()
                .map(|t| StreamEvent::TextDelta { text: (*t).into() }),
        );
        Self {
            events,
            stop: StopReason::EndTurn,
            failure: None,
            stopped: false,
        }
    }

    /// A request that dies transiently after `events`, none of them text: a
    /// tool call cut off partway, which nothing has shown and a retry can redo.
    pub fn transient_failure_after(events: Vec<StreamEvent>) -> Self {
        Self {
            events,
            ..Self::transient_failure()
        }
    }

    /// A request that fails before producing anything, with a status the
    /// provider layer classifies as worth retrying.
    pub fn transient_failure() -> Self {
        Self {
            events: Vec::new(),
            stop: StopReason::EndTurn,
            failure: Some(ProviderError::Api {
                provider: "fake".into(),
                status: 503,
                body: "upstream is briefly unavailable".into(),
                retry_after: None,
            }),
            stopped: false,
        }
    }

    /// A rate limit that asks for `wait` before the next attempt.
    pub fn rate_limited(wait: std::time::Duration) -> Self {
        Self {
            events: Vec::new(),
            stop: StopReason::EndTurn,
            failure: Some(ProviderError::Api {
                provider: "fake".into(),
                status: 429,
                body: "rate_limit_error: slow down".into(),
                retry_after: Some(wait),
            }),
            stopped: false,
        }
    }

    /// A request that streams some text and *then* fails. Retrying this would
    /// replay text the user has already read.
    pub fn transient_failure_after_text(text: &str) -> Self {
        Self {
            events: vec![StreamEvent::TextDelta { text: text.into() }],
            stop: StopReason::EndTurn,
            failure: Some(ProviderError::Api {
                provider: "fake".into(),
                status: 503,
                body: "died mid-answer".into(),
                retry_after: None,
            }),
            stopped: false,
        }
    }

    /// A request that fails in a way no retry can fix.
    pub fn permanent_failure() -> Self {
        Self {
            events: Vec::new(),
            stop: StopReason::EndTurn,
            failure: Some(ProviderError::Api {
                provider: "fake".into(),
                status: 401,
                body: "invalid api key".into(),
                retry_after: None,
            }),
            stopped: false,
        }
    }

    /// A turn that calls one tool.
    pub fn tool_call(id: &str, name: &str, input: serde_json::Value) -> Self {
        Self {
            events: vec![
                StreamEvent::ToolUseStart {
                    id: id.into(),
                    name: name.into(),
                },
                StreamEvent::ToolUseInputDelta {
                    id: id.into(),
                    json: input.to_string(),
                },
                StreamEvent::ToolUseEnd { id: id.into() },
            ],
            stop: StopReason::ToolUse,
            failure: None,
            stopped: false,
        }
    }

    /// A turn that calls several tools at once.
    pub fn tool_calls(calls: Vec<(&str, &str, serde_json::Value)>) -> Self {
        let mut events = Vec::new();
        for (id, name, input) in calls {
            events.push(StreamEvent::ToolUseStart {
                id: id.into(),
                name: name.into(),
            });
            events.push(StreamEvent::ToolUseInputDelta {
                id: id.into(),
                json: input.to_string(),
            });
            events.push(StreamEvent::ToolUseEnd { id: id.into() });
        }
        Self {
            events,
            stop: StopReason::ToolUse,
            failure: None,
            stopped: false,
        }
    }

    /// A turn the user stops once `events` have streamed.
    ///
    /// Ends without the `ToolUseEnd` a call still open would have got, the way
    /// every adapter ends a canceled request. See [`ScriptedTurn::stopped`].
    pub fn stopped_after(events: Vec<StreamEvent>) -> Self {
        Self {
            events,
            stop: StopReason::Canceled,
            failure: None,
            stopped: true,
        }
    }
}

pub struct FakeProvider {
    turns: Mutex<std::collections::VecDeque<ScriptedTurn>>,
    /// Requests the loop actually sent, for asserting on prompt construction.
    pub seen: Mutex<Vec<ChatRequest>>,
    context_length: u32,
    /// Turn used once the script runs out. Without it, a loop bug would hang
    /// the test rather than fail it.
    fallback_text: String,
    /// Fires the cancellation token when this many requests have been served.
    ///
    /// Cancellation is otherwise untestable here: a scripted provider answers
    /// in microseconds, so a timer race would decide the result rather than
    /// the loop's behavior.
    cancel_after_requests: Option<usize>,
    /// Whether this backend reads images.
    ///
    /// False by default, because that is the interesting side: it is what makes
    /// the loop strip pictures out of the history, and a fake that could always
    /// see would let that path go untested in every test but the one written
    /// for it.
    vision: bool,
    /// What this backend's tokenizer makes of the messages, against the
    /// harness's four-characters-a-token estimate of the same text.
    ///
    /// 1.0 — perfect agreement — everywhere it is not the thing under test,
    /// which is not what any real backend does: over code and JSON a real
    /// tokenizer runs nearer three characters a token, so the harness
    /// under-counts, and by more as the conversation grows. See
    /// [`FakeProvider::dense`].
    density: f32,
}

impl FakeProvider {
    pub fn new(turns: Vec<ScriptedTurn>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
            context_length: 128_000,
            fallback_text: "(script exhausted)".into(),
            cancel_after_requests: None,
            vision: false,
            density: 1.0,
        })
    }

    /// The same, on a backend that reads images.
    pub fn seeing(turns: Vec<ScriptedTurn>) -> Arc<Self> {
        let mut provider = Arc::into_inner(Self::new(turns)).expect("just built");
        provider.vision = true;
        Arc::new(provider)
    }

    /// A provider that cancels the turn once it has served `n` requests.
    pub fn cancelling_after(turns: Vec<ScriptedTurn>, n: usize) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
            context_length: 128_000,
            fallback_text: "(script exhausted)".into(),
            cancel_after_requests: Some(n),
            vision: false,
            density: 1.0,
        })
    }

    /// A provider with a small window, for exercising compaction.
    pub fn with_context_length(turns: Vec<ScriptedTurn>, context_length: u32) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            seen: Mutex::new(Vec::new()),
            context_length,
            fallback_text: "(script exhausted)".into(),
            cancel_after_requests: None,
            vision: false,
            density: 1.0,
        })
    }

    /// A provider whose tokenizer counts `density` times what the harness
    /// estimates for the same messages, on a window of `context_length`.
    ///
    /// For the budget tests, where the whole question is what happens when the
    /// estimate and the real count disagree — and disagree by more the longer
    /// the conversation runs, which is the case every other fake here cannot
    /// produce.
    pub fn dense(turns: Vec<ScriptedTurn>, context_length: u32, density: f32) -> Arc<Self> {
        let mut provider =
            Arc::into_inner(Self::with_context_length(turns, context_length)).expect("just built");
        provider.density = density;
        Arc::new(provider)
    }

    pub async fn request_count(&self) -> usize {
        self.seen.lock().await.len()
    }

    pub async fn last_request(&self) -> Option<ChatRequest> {
        self.seen.lock().await.last().cloned()
    }

    /// Every request served, oldest first.
    pub async fn requests(&self) -> Vec<ChatRequest> {
        self.seen.lock().await.clone()
    }
}

#[async_trait]
impl Provider for FakeProvider {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo {
            id: "fake".into(),
            display_name: "Fake".into(),
            context_length: Some(self.context_length),
        }])
    }

    async fn capabilities(&self, _model: &str) -> Result<Capabilities> {
        Ok(Capabilities {
            native_tools: true,
            vision: self.vision,
            thinking: false,
            context_length: self.context_length,
        })
    }

    async fn stream(
        &self,
        request: ChatRequest,
        tx: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> Result<StopReason> {
        // Counted before the request is filed, because what a backend charges
        // for is the whole thing it was sent — the system prompt and every
        // tool schema included, which is the half a session cannot see by
        // looking at its own messages.
        let counted = count_request(&request, self.density);
        let served = {
            let mut seen = self.seen.lock().await;
            seen.push(request);
            seen.len()
        };

        if self.cancel_after_requests == Some(served) {
            cancel.cancel();
        }
        if cancel.is_cancelled() {
            return Ok(StopReason::Canceled);
        }

        let turn = self.turns.lock().await.pop_front();
        let turn = turn.unwrap_or_else(|| ScriptedTurn::text(&self.fallback_text));

        // A turn may script the counts only a backend can know — cache reads,
        // reasoning — and they go out with the input count this fake makes
        // itself, which is the one the loop's own estimate is checked against.
        let mut scripted = taurus_provider::TokenUsage::default();
        for event in turn.events {
            if cancel.is_cancelled() {
                return Ok(StopReason::Canceled);
            }
            if let StreamEvent::Usage { usage } = &event {
                scripted = taurus_provider::TokenUsage { ..*usage };
            }
            if tx.send(event).await.is_err() {
                return Ok(StopReason::Canceled);
            }
        }
        // Before anything that would end the stream normally: this is Stop
        // arriving mid-message, and an adapter that sees it returns at once,
        // whatever block was open.
        if turn.stopped {
            cancel.cancel();
            return Ok(StopReason::Canceled);
        }
        // After the events, so a scripted failure can land either before the
        // stream produced anything or after it produced some of an answer.
        if let Some(error) = turn.failure {
            return Err(error);
        }
        let _ = tx
            .send(StreamEvent::Usage {
                usage: taurus_provider::TokenUsage {
                    input_tokens: counted,
                    output_tokens: 1,
                    ..scripted
                },
            })
            .await;
        Ok(turn.stop)
    }
}

/// What a real backend would charge for this request.
///
/// The same four-characters-a-token rule the harness estimates with, over
/// everything the request actually carries. A fake that reported only the
/// messages would agree with the estimate by construction, and the one thing
/// worth testing here is what happens when the two differ.
///
/// `density` is applied to the messages and not to the fixed part, because
/// that is where the two can drift apart without bound: the system prompt and
/// the schemas are the same text on every request, while the history grows.
fn count_request(request: &ChatRequest, density: f32) -> u32 {
    let system = request.system.as_deref().unwrap_or("").len();
    let tools: usize = request
        .tools
        .iter()
        .map(|t| t.name.len() + t.description.len() + t.input_schema.to_string().len())
        .sum();
    let messages: u32 = request
        .messages
        .iter()
        .map(crate::session::estimate_message)
        .sum();
    let messages = (messages as f32 * density) as u32;
    messages.saturating_add(((system + tools) / 4) as u32)
}
