//! The agent loop.
//!
//! One user message in, one completed assistant turn out, with as many
//! model/tool round trips in between as the task needs. The loop knows nothing
//! about Ollama, Tauri, or React: it drives [`Provider`] and [`ToolRegistry`]
//! and reports progress on a channel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use futures::stream::StreamExt;
use taurus_provider::prompted::MALFORMED_TOOL;
use taurus_provider::{
    with_unique_tool_ids, ChatRequest, ContentBlock, LeakGuard, Message, Provider, Role, Spend,
    StopReason, StreamAccumulator, StreamEvent, TokenUsage, ToolDef, ToolIds,
};
use taurus_tools::{
    Arrival, Effect, OutputBudget, Pending, PlanBoard, ToolContext, ToolError, ToolProgress,
    ToolRegistry,
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn, Instrument};

use crate::deferred::DeferTools;
use crate::event::{truncate_for_ui, ResultImage, UiEvent};
use crate::session::{split_for_compaction, Session, TrimRules};

/// How long consecutive deltas of one kind are gathered before being handed on.
///
/// Every token a model produces used to be its own `UiEvent`, which is its own
/// `serde_json` serialize, its own webview message and its own JS dispatch. A
/// small local model streams 200–500 tokens a second, so that was hundreds of
/// crossings a second competing for the same main thread the tokens are being
/// rendered on — jank on exactly the fastest setups.
///
/// Chosen against what the frontend does with them rather than by feel: it
/// coalesces events into one render per 30ms frame, so anything gathered inside
/// that window would have waited for the same frame anyway. The cost is that
/// the *first* token of a turn is handed on up to this late; a frame is the
/// smallest unit the screen can show it in either way.
const COALESCE: Duration = Duration::from_millis(16);

/// The longest a backend may ask the loop to wait before it stops retrying.
///
/// A rate limit that resets in twenty seconds is worth sitting out, with the
/// wait shown on screen. One that resets in an hour is a quota, and a turn
/// that sat through it would look hung for the whole hour. Past this the
/// failure surfaces with the backend's number in it, and the user decides.
const LONGEST_REQUESTED_WAIT: Duration = Duration::from_secs(120);

/// How long a turn that's ending some way other than finishing gives its
/// background work to stop. Work that honors its cancel stops in well under a
/// second; this is for a tool that doesn't.
const BACKGROUND_STOP_WAIT: Duration = Duration::from_secs(10);

/// The most of one round's side-by-side calls in flight at once. A model can
/// ask for forty files in one message, and forty reads, greps or MCP calls at
/// the same moment run a machine out of file handles or a server out of
/// patience; eight is past where waiting for one more stops paying.
const MAX_CONCURRENT_CALLS: usize = 8;

/// Deltas of one kind, gathered but not yet handed on.
struct Held {
    thinking: bool,
    text: String,
    /// When this has to go, whatever else has happened by then.
    due: std::time::Instant,
}

/// What one stream event does once it has arrived: renamed if its id is
/// taken, shown if it is text, and kept.
///
/// Its own function because events reach it from two places: the stream as it
/// arrives, and what the [`LeakGuard`] was still holding when it ended.
async fn forward(
    mut event: StreamEvent,
    ids: &mut ToolIds,
    acc: &mut StreamAccumulator,
    held: &mut Option<Held>,
    produced_output: &mut bool,
    ui: &mpsc::Sender<UiEvent>,
) {
    ids.apply(&mut event);
    let delta = match &event {
        StreamEvent::TextDelta { text } => Some((false, text)),
        StreamEvent::ThinkingDelta { text } => Some((true, text)),
        _ => None,
    };
    // An empty delta is not output: nothing reaches the screen. It still goes
    // to the accumulator below, because Anthropic opens every thinking block
    // with one so a signature has a block to land on. Counted, it would mark
    // the attempt unretryable before an in-stream overload could arrive, on
    // every model with thinking on.
    if let Some((thinking, text)) = delta.filter(|(_, text)| !text.is_empty()) {
        *produced_output = true;
        match held {
            // The two kinds are separate messages on screen, so a run of one
            // cannot absorb the other.
            Some(h) if h.thinking == thinking => h.text.push_str(text),
            Some(_) => {
                held.take().unwrap().send(ui).await;
                *held = Some(Held::new(thinking, text));
            }
            None => *held = Some(Held::new(thinking, text)),
        }
    }
    acc.push(event);
}

impl Held {
    fn new(thinking: bool, text: &str) -> Self {
        Self {
            thinking,
            text: text.to_string(),
            due: std::time::Instant::now() + COALESCE,
        }
    }

    async fn send(self, ui: &mpsc::Sender<UiEvent>) {
        let event = if self.thinking {
            UiEvent::ThinkingDelta { text: self.text }
        } else {
            UiEvent::TextDelta { text: self.text }
        };
        let _ = ui.send(event).await;
    }
}

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub system_prompt: String,
    /// Ceiling on tool round trips in a single turn. Stops a model that has
    /// gotten stuck in a call/retry cycle from running forever.
    pub max_iterations: u32,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Messages kept verbatim when compacting, per 32k of window: a larger
    /// window keeps proportionally more, always within half the budget.
    pub keep_recent_messages: usize,
    /// Tools the model may call. Empty means every registered tool.
    pub allowed_tools: Vec<String>,
    /// How many times a request that failed before producing any output is
    /// retried.
    ///
    /// A 429 or a 502 is the backend having a moment, not the turn being wrong,
    /// and losing a session's work to one is a poor trade for the seconds a
    /// retry costs. Only errors [`taurus_provider::ProviderError::is_transient`]
    /// vouches for are retried, and only when nothing has reached the user yet.
    pub max_transient_retries: u32,
    /// First backoff, doubled on each further attempt.
    ///
    /// Configurable rather than a constant so tests can set it to zero; three
    /// real backoffs would put seconds of sleeping into the suite to prove
    /// something that has nothing to do with wall-clock time.
    pub retry_backoff: Duration,
    /// How many times a round of tool calls may reach an outcome it has already
    /// reached, with nothing succeeding in between, before the turn is stopped.
    ///
    /// The system prompt already tells it not to. This is what makes that true:
    /// left alone, a model on a bad path spends the whole iteration budget
    /// rediscovering the same error, and the user waits for all of it to be
    /// told nothing happened.
    ///
    /// Counted across rounds rather than consecutively, so alternating between
    /// two dead ends is caught as readily as insisting on one. Anything that
    /// succeeds resets the count, which is what keeps a model working through
    /// genuinely different candidates from tripping it — as does a failure that
    /// says nothing about the call it came from, since a model told "the user
    /// denied that" three times has been told nothing about the three calls.
    /// See [`FailedCall::repeats`]. Zero turns it off, rather than stopping
    /// every round that failed at all.
    pub stall_limit: u32,
    /// Whether a trace may carry the conversation itself, not only its shape.
    ///
    /// [`Capture::MetadataOnly`] by default, and that default is the feature:
    /// turning telemetry on says how much a turn cost, not what was in it. See
    /// [`crate::telemetry::Capture`].
    pub capture: crate::telemetry::Capture,
    /// Whether a turn that changed files without running anything afterwards
    /// gets asked, once, to check its work before it is allowed to finish.
    ///
    /// On by default because the alternative does not work: the system prompt
    /// says to run the tests, and a small model edits a file and stops anyway.
    /// Configurable because it costs a round trip, and a turn that only ever
    /// edits prose has nothing to run.
    pub verify_changes: bool,
    /// Whether this agent's turns are the conversation's turns, for hooks.
    ///
    /// Off for a delegate. Its tool calls still go through the same
    /// `pre_tool_use` and `post_tool_use` hooks as the parent's, which is what
    /// stops it routing around a guard. But `user_prompt_submit` and `stop`
    /// mark the conversation's turns, and a delegation is one tool call inside
    /// one of those: firing `stop` once per child would break any hook that
    /// counts turns, and a prompt hook would be shown the parent's brief as if
    /// the user had typed it.
    pub turn_hooks: bool,
    /// How a turn makes room once trimming old tool output isn't enough:
    /// summarize the older history, or hand the task to a fresh context with a
    /// brief. See [`crate::relay`].
    pub context_strategy: crate::relay::ContextStrategy,
    /// The most of a model's window a turn fills before it makes room, in
    /// tokens. `None` uses the whole window.
    ///
    /// A model's window is a ceiling, not a target. Every request re-sends the
    /// whole history, so on a hosted model billed per token a conversation
    /// carried to 900k costs 900k a step, cache or not, where one compacted at
    /// 200k costs a fifth of that. It also sizes what one tool answer may take
    /// (see [`OutputBudget`]), for the same reason.
    pub context_limit: Option<u32>,
    /// When a tool that can wait to be loaded does. See [`crate::deferred`].
    pub defer_tools: DeferTools,
}

/// Asked once per turn, when the model stops having changed files it never
/// checked.
///
/// Phrased with a way out. A model that has genuinely nothing to run must be
/// able to say so and finish, or the nudge turns into a round trip spent
/// explaining itself on every documentation edit.
const VERIFY_NUDGE: &str = "\
You changed files and have not run anything since. Check that work now — run \
the project's tests, or build it, or run the thing you changed. If there is \
genuinely nothing to run against it, say so in one line and stop.";

/// [`VERIFY_NUDGE`], naming what the plan said would prove the work.
fn checks_nudge(checks: &[String]) -> String {
    let list = checks
        .iter()
        .map(|check| format!("- {check}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "You changed files, and your plan says how to check them. These haven't been run since \
         your last change:\n{list}\nRun them now. If one can't be run here, say why in one line \
         and stop."
    )
}

/// Asked once per turn, when the model stops having changed files and the
/// last check it ran since then failed.
///
/// The verify nudge asks whether anything ran after the last edit, and a test
/// run that failed is something that ran. Measured on the eval suite's paging
/// task: a 9B model edited, ran the tests, read two failures, and reported the
/// bug fixed. Same way out as the others — a failure that's expected, or in
/// code the turn didn't touch, is the model's to explain, not to chase.
fn failed_check_nudge(command: &str, code: i32) -> String {
    format!(
        "The last check you ran failed: `{command}` exited with code {code}, and nothing has \
         changed since. Work isn't finished while its check fails. Fix what it reports and run \
         it again. If the failure is expected, or has nothing to do with what you changed, say \
         so in one line and stop."
    )
}

/// Asked once per turn, when the model stops with steps still open on its plan.
///
/// The failure it exists for is not a model that gave up half way. It is a
/// model that did all the work, marked the last step `active`, ran it, and then
/// reported finishing *in prose* — leaving a checklist that says 2 of 3 and a
/// panel that will still say so tomorrow. Telling it in the prompt to close the
/// list does not fix this any more than telling it to run the tests fixes the
/// other one: the plan is restated at the end of every request, and it stops
/// anyway.
///
/// Phrased with the same way out as [`VERIFY_NUDGE`], for the same reason. A
/// turn that genuinely stopped early — a question to ask, work it cannot do —
/// has to be able to say so and finish, or the nudge becomes a round trip spent
/// re-explaining a plan the model already abandoned on purpose.
const PLAN_NUDGE: &str = "\
Your plan still has steps that are not marked done. If you finished them, call \
update_plan now with the whole list and every finished step marked 'done'. If \
you have stopped without finishing them, say why in one line and stop.";

/// Said at the end of every request while a conversation is planning.
///
/// At the tail, beside the plan, for the plan's own reason: the system prompt
/// leads every request and a line there that came and went with the mode would
/// cost the cached prefix twice per task. It is an instruction about this
/// request rather than about the agent, which is also where it belongs.
///
/// It says what is enforced rather than asking for restraint. The tools that
/// change things are not offered at all while planning — see
/// [`Agent::with_planning`] — so a model that tries anyway finds no such tool;
/// what this adds is the reason, so it plans instead of hunting for a way round.
pub const PLANNING_NOTE: &str = "\
You are planning, not doing. Read what you need, then write the plan with \
update_plan: concrete steps, each with a check command where one exists. Then \
stop and say in a line or two what you need decided, if anything. Nothing can \
be changed until the user approves the plan.";

/// Asked once, when a planning turn stops without having written a plan.
///
/// The planning turn's version of [`PLAN_NUDGE`]: the failure is a model that
/// describes its plan in prose, which leaves the person nothing to approve or
/// comment on step by step. Same way out, for the same reason — a request that
/// needs a question answered first has to be able to stop and ask it.
const PLANNING_NUDGE: &str = "\
You haven't written the plan yet. Call update_plan now with the steps, all \
'pending'. If you can't plan this without an answer from the user first, ask \
the question in one line and stop.";

/// How far below the budget a trim brings the conversation, as a share of it.
///
/// Every trim edits an old message and costs a backend's cached prefix from
/// there on, so stopping short of what age-only trimming cut means trimming
/// again sooner. Measured over 78 saved conversations with
/// `cargo run -p taurus-host --example trim_replay`, against cutting
/// everything old:
///
/// - at half, trims as often as before (454 to 453 at 16k, 8 to 8 at 200k),
///   and cuts 20% fewer still-used files at 64k and 38% fewer at 200k;
/// - at two thirds, 2–10% more trims for a few points more at 16k and 32k;
/// - at four fifths, up to 60% more trims.
///
/// Half buys the ranking's whole benefit where it is large without spending
/// any of the cache, which is the trade this file makes everywhere else.
const TRIM_LOW_WATER: f32 = 0.5;

/// Tokens held back for the answer when the caller names no `max_tokens`.
///
/// Sized for a turn that thinks before it replies, because the reserve has to
/// cover both: a model with thinking on can spend more tokens reasoning than
/// the reply itself comes to.
const DEFAULT_REPLY_RESERVE: u32 = 32_000;

/// The least of a window that is held back, whatever the reply is capped at.
///
/// The estimate the budget is kept in is four-characters-a-token, and the
/// difference between that and a real tokenizer grows with the conversation.
/// Most of it is corrected by [`Session::calibration`], which is derived from
/// what the provider actually counted — but "most" is not "all": a calibration
/// is one reading, taken on the conversation as it was an iteration ago, and on
/// a large window a few percent is tens of thousands of tokens.
const MIN_RESERVE_SHARE: f32 = 0.05;

/// The most of a window that is held back for the answer.
///
/// A small local model cannot give up 32,000 tokens to a reply — it does not
/// have them — and a reserve larger than the window would leave no budget at
/// all, so every turn would summarize and fail anyway. A quarter is the point
/// past which holding room back costs more history than the answer it protects
/// could be worth.
const MAX_RESERVE_SHARE: f32 = 0.25;

/// How much window each [`AgentConfig::keep_recent_messages`] is for: the
/// count holds as set below 64k, and grows with the window past it. See
/// `Agent::kept_messages`.
const KEPT_PER_WINDOW: u32 = 32_768;

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            max_iterations: 25,
            temperature: None,
            max_tokens: None,
            keep_recent_messages: 8,
            allowed_tools: Vec::new(),
            // 1, 2, 4 and 8 seconds: about fifteen in all. Three retries from
            // half a second gave up after three and a half, shorter than an
            // ordinary overload (a 529) lasts, and an errored turn can't be
            // continued.
            max_transient_retries: 4,
            retry_backoff: Duration::from_secs(1),
            stall_limit: 3,
            verify_changes: true,
            turn_hooks: true,
            capture: crate::telemetry::Capture::MetadataOnly,
            context_strategy: crate::relay::ContextStrategy::Compact,
            context_limit: None,
            defer_tools: DeferTools::Auto,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Provider(#[from] taurus_provider::ProviderError),
    #[error("reached the {0}-iteration limit for one turn")]
    IterationLimit(u32),
    #[error("the same tool failure came back {0} times with no progress in between")]
    Stalled(u32),
    /// A `user_prompt_submit` hook refused the message.
    ///
    /// Its own variant rather than a provider error because nothing went wrong:
    /// the user configured a check and the check said no, and the message the
    /// hook wrote is the whole of what there is to report.
    #[error("{0}")]
    Refused(String),
}

impl AgentError {
    /// A stable, low-cardinality name for this kind of failure, for
    /// `error.type` on the turn's span.
    ///
    /// A refused turn and a stalled one are the two worth charting: the first
    /// is a hook doing its job, the second is a model that could not make
    /// progress, and reading a rise in either as "errors are up" would send
    /// somebody looking in the wrong place.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Provider(error) => error.kind(),
            Self::IterationLimit(_) => "iteration_limit",
            Self::Stalled(_) => "stalled",
            Self::Refused(_) => "refused_by_hook",
        }
    }
}

/// The history with every image replaced by a line saying one was there.
///
/// For a conversation that has moved to a model which cannot see. The images
/// stay in the session and in the transcript — this is only what is sent — so
/// moving back to a vision model brings them back. Nothing else about the
/// conversation is lost, which is the whole reason a switch is allowed to
/// happen in a conversation that has pictures in it.
///
/// Replaced rather than dropped, because the text around an image usually
/// refers to it. A message reading "what is wrong with this?" with the picture
/// silently removed is a question about nothing; one that says an image was
/// omitted is a question the model can answer honestly. It also keeps every
/// message's content non-empty, which some providers require.
/// Adds `text` as the last block of a request, and answers how many blocks that
/// was, for [`ChatRequest::volatile_tail`].
///
/// Onto the last message rather than after it. Every request is built with a
/// user message last — the person's turn, a round of tool results, or a nudge
/// — and a second one beside it is a shape some of these APIs reject outright.
fn append_to_tail(messages: &mut Vec<Message>, text: String) -> usize {
    match messages.last_mut() {
        Some(last) if last.role == Role::User => last.content.push(ContentBlock::text(text)),
        _ => messages.push(Message::user(text)),
    }
    1
}

/// Empties a turn's spend collector. See [`ToolContext::spent`].
fn take_spent(spent: &std::sync::Mutex<Spend>) -> Spend {
    std::mem::take(&mut *spent.lock().unwrap_or_else(|e| e.into_inner()))
}

fn without_images(messages: &[Message]) -> Vec<Message> {
    // The common case by far: nothing to do, and no history copied twice.
    if !messages.iter().any(|m| {
        m.content.iter().any(|b| match b {
            ContentBlock::Image { .. } => true,
            ContentBlock::ToolResult { content, .. } => content.has_images(),
            _ => false,
        })
    }) {
        return messages.to_vec();
    }

    messages
        .iter()
        .map(|message| Message {
            role: message.role,
            content: message
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::Image { .. } => ContentBlock::text(IMAGE_OMITTED),
                    // A tool's picture too: a screenshot from an MCP server is
                    // as unreadable here as a pasted one.
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => ContentBlock::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        content: content.without_images(),
                        is_error: *is_error,
                    },
                    other => other.clone(),
                })
                .collect(),
        })
        .collect()
}

/// The history with every tool call and result written out as text, for a
/// request that offers no tools.
///
/// Anthropic refuses a history holding `tool_use` or `tool_result` blocks
/// when the request defines no tools, so the summary's fallback, sent without
/// them, failed on exactly the backend whose first attempt had sent it there.
/// What each call was and what it said survive as prose, which is all a
/// summary needs of them.
fn as_prose(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| Message {
            role: message.role,
            content: message
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::ToolUse { name, input, .. } => {
                        ContentBlock::text(format!("[called `{name}` with {input}]"))
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => ContentBlock::text(format!(
                        "[{}]\n{}",
                        if *is_error {
                            "the call failed"
                        } else {
                            "what it returned"
                        },
                        content.to_text()
                    )),
                    other => other.clone(),
                })
                .collect(),
        })
        .collect()
}

/// The part of `older` a summary request can carry within `room`, newest
/// kept, with a line in front saying how much was left out.
///
/// The summary is asked over the same window the conversation is too big
/// for, and it was asked over all of `older`, however large. A conversation
/// reopened after several compactions (the transcript keeps everything, and
/// the estimate starts uncalibrated) had more history than fit, so the
/// summary request overflowed, the turn's request overflowed after it, and
/// every turn after that did the same. Leaving the oldest part out of the
/// summary loses it; the alternative was losing the conversation.
///
/// Cut where a message starts a new exchange rather than at a tool result,
/// which would answer a call the request no longer carries.
fn fits_to_summarize(session: &Session, older: &[Message], room: u32) -> Vec<Message> {
    // A tenth held back for the ask itself and its answer.
    let room = room - room / 10;
    let mut spent = 0u32;
    let mut start = older.len();
    for (at, message) in older.iter().enumerate().rev() {
        let cost = session.calibrated(crate::session::estimate_message(message));
        if spent.saturating_add(cost) > room && start < older.len() {
            break;
        }
        spent = spent.saturating_add(cost);
        start = at;
    }
    while start < older.len()
        && older[start]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
    {
        start += 1;
    }
    if start == 0 {
        return older.to_vec();
    }
    warn!(
        left_out = start,
        "the history to summarize is bigger than the window; summarizing the newest part"
    );
    let mut kept = vec![Message::user(format!(
        "[The {start} oldest messages of this conversation are left out of what follows: \
         together they were more than one request could hold.]"
    ))];
    kept.extend_from_slice(&older[start..]);
    kept
}

/// What stands in for a picture the current model cannot read.
const IMAGE_OMITTED: &str = "[an image was attached here; this model cannot read images]";

/// What a model is told when its reply reached the output limit before it
/// called anything. See the loop in `Agent::run_turn`.
const CUT_OFF_PROSE: &str = "Your last reply reached its output limit and was cut off before you \
called a tool, so nothing happened. Don't write plans or file contents out in prose. Make the \
next tool call now, and change files with edit_file a small piece at a time.";

/// The least of a cut-off reply that is kept, in bytes: enough to show what
/// it was doing.
const MIN_CUT_OFF_KEPT: usize = 1_000;

/// Shortens the reply just pushed, if it was prose cut off at the output
/// limit and is more than the window can hold beside the prompt.
///
/// Left whole, it's the next request's problem: on an 8k window a 3,500-token
/// reply is more than the room compaction has, and the turn ended on that
/// instead. The start is kept, at most half of `room` like a tool result, and
/// any reasoning blocks go with the rest: they belong to a reply that did
/// nothing, and a signed one can't be cut.
fn shorten_cut_off_reply(session: &mut Session, room: u32) {
    let Some(last) = session.messages.last_mut() else {
        return;
    };
    if last.role != Role::Assistant {
        return;
    }
    let keep = ((room / 2) as usize * 4).max(MIN_CUT_OFF_KEPT);
    let text = last.text();
    let only_text = matches!(last.content.as_slice(), [ContentBlock::Text { .. }]);
    if only_text && text.len() <= keep {
        return;
    }
    let mut end = keep.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let shortened = if text.trim().is_empty() {
        // Cut off while reasoning: there's no answer to keep the start of,
        // and an empty text block is a request some APIs refuse.
        "[cut off at the output limit while reasoning]".to_string()
    } else if end < text.len() {
        format!(
            "{}\n\n[cut off at the output limit; {} more bytes not kept]",
            &text[..end],
            text.len() - end
        )
    } else {
        text
    };
    *last = Message::new(Role::Assistant, vec![ContentBlock::text(shortened)]);
}

/// The answer to a call the reply's output limit cut off. See
/// [`Agent::execute_one`].
const CUT_OFF_CALL: &str = "This call was cut off: your reply reached its output limit while you \
     were still writing it, so it did not run. Make it smaller: write a large file in parts \
     (write_file for the first part, then edit_file to add the rest), or split the work into \
     several calls.";

/// What a call that Stop arrived before is answered with.
const CANCELED_BEFORE_IT_RAN: &str =
    "Not run: the user pressed Stop before this call was carried out.";

/// Answers every call in an assistant message that Stop cut short.
///
/// Every hosted API refuses a history holding a tool call with no result after
/// it, so a canceled message that asked for tools cannot be written down and
/// left: the next request would be refused, and so would every one after it,
/// because the call is still there. Each call is answered as not run, which is
/// the truth, and which a resumed conversation can read.
///
/// A call cut off while its arguments were still streaming has none that
/// parse, and the accumulator leaves those as `null`. It becomes an empty object
/// here as well as on replay, so the transcript reads as what was sent.
fn settle_canceled_calls(assistant: &mut Message) -> Vec<ContentBlock> {
    let mut results = Vec::new();
    for block in &mut assistant.content {
        if let ContentBlock::ToolUse { id, input, .. } = block {
            if !input.is_object() {
                *input = serde_json::json!({});
            }
            results.push(ContentBlock::tool_error(id.clone(), CANCELED_BEFORE_IT_RAN));
        }
    }
    results
}

/// A request that failed, and whether any of it had already reached the user.
struct FailedAttempt {
    error: taurus_provider::ProviderError,
    produced_output: bool,
}

/// Where a turn's conversation is written down as it happens.
///
/// The agent drives this rather than owning it, because persistence is a
/// question about *where a session lives* — a directory, a format, a version —
/// and this crate is the one that must not know the answer. `taurus-host`
/// implements it over a transcript file.
///
/// Called once per tool round trip and once when the turn ends, however it
/// ends, each time with the whole session. Implementations append what is new
/// rather than rewriting, which is what makes the repetition cheap and the
/// crash-in-the-middle case survivable.
///
/// Recording must never fail a turn: an implementation that cannot write
/// swallows the error, exactly as the host's own transcript log does for the
/// conversation the user is having.
#[async_trait::async_trait]
pub trait TurnRecorder: Send + Sync {
    async fn record(&self, session: &Session);

    /// A turn is starting, under `id`. Before its first message is recorded.
    ///
    /// Together with [`Self::turn_ended`], this is how a transcript tells a
    /// turn that finished from one the process died in: a start with no end.
    /// `continues` marks a turn that continues an interrupted one, which is
    /// how the attempts spent on one request are counted from disk.
    ///
    /// Defaulted to nothing, for a recorder that has nowhere to say it.
    async fn turn_started(&self, id: &str, continues: bool) {
        let _ = (id, continues);
    }

    /// The turn `id` ended, however it ended: `finished`, `canceled`, or an
    /// error's kind. After its last message is recorded.
    async fn turn_ended(&self, id: &str, outcome: &str) {
        let _ = (id, outcome);
    }
}

pub struct Agent {
    provider: Arc<dyn Provider>,
    registry: ToolRegistry,
    tools: ToolContext,
    config: AgentConfig,
    /// The checklist this turn is working through, restated to the model on
    /// every iteration.
    ///
    /// `None` for anything with no `update_plan` tool — every sub-agent, the
    /// examples, most tests — which costs those exactly nothing: no board, no
    /// lock, and not a word added to the prompt. See [`taurus_tools::plan`].
    plan: Option<PlanBoard>,
    /// Where this turn is written down, when somebody is keeping it. `None` for
    /// the top-level agent, whose transcript its frontend records itself.
    recorder: Option<Arc<dyn TurnRecorder>>,
    /// What a request costs before any message is added to it, once computed.
    ///
    /// A `OnceLock` rather than a field set in [`Agent::new`] because it is
    /// worth nothing to an agent whose turns never fill a window, and
    /// answering it means rendering every tool schema to a string. See
    /// [`Agent::request_overhead`]. The system prompt's, and each offered
    /// tool's by name.
    overhead: std::sync::OnceLock<(u32, BTreeMap<String, u32>)>,
    /// The deferrable tools that wait to be loaded, decided once the window
    /// is known. See [`Agent::settle_deferral`].
    deferred: std::sync::OnceLock<BTreeSet<String>>,
    /// The conversation is planning: [`PLANNING_NOTE`] rides on every request,
    /// and the nudges about unverified writes and open steps give way to one
    /// about a missing plan. See [`Agent::with_planning`].
    planning: bool,
    /// What a reply that failed partway had already put on screen, held for
    /// the turn to write down. See [`Agent::keep_cut_off`].
    cut_off: std::sync::Mutex<Option<Message>>,
    /// The plan as this turn last wrote it into the history, when it had to.
    /// See [`Agent::keep_sent_plan`].
    written_plan: std::sync::Mutex<Option<String>>,
    /// What requests that failed part-way had already been billed for. Kept
    /// so the turn can count it: Anthropic reports a request's input when the
    /// stream opens, and a request that dies after that is paid for whether
    /// or not it answered.
    lost_usage: std::sync::Mutex<TokenUsage>,
}

/// The part of a model's window of `model_window` a turn works in, under
/// [`AgentConfig::context_limit`] `limit`.
///
/// Public because the usage report needs the same window the agent decides
/// deferral on, and the two must not work it out differently.
pub fn working_window(model_window: u32, limit: Option<u32>) -> u32 {
    match limit {
        Some(limit) if limit > 0 && model_window > 0 => model_window.min(limit),
        _ => model_window,
    }
}

/// What a completed turn produced.
#[derive(Debug)]
pub struct TurnOutcome {
    pub stop_reason: StopReason,
    pub usage: TokenUsage,
    pub iterations: u32,
}

impl Agent {
    pub fn new(
        provider: Arc<dyn Provider>,
        mut registry: ToolRegistry,
        tools: ToolContext,
        config: AgentConfig,
    ) -> Self {
        // Registered whenever there is something it could load, and offered
        // only once that is decided — see `Agent::settle_deferral`. Not for an
        // agent given a fixed set: what it was given is what it needs.
        if config.allowed_tools.is_empty() && config.defer_tools != DeferTools::Never {
            if let Some(load) = crate::deferred::LoadTools::for_registry(&registry) {
                registry.register(Arc::new(load));
            }
        }
        Self {
            provider,
            registry,
            tools,
            config,
            plan: None,
            recorder: None,
            overhead: std::sync::OnceLock::new(),
            deferred: std::sync::OnceLock::new(),
            planning: false,
            cut_off: std::sync::Mutex::new(None),
            written_plan: std::sync::Mutex::new(None),
            lost_usage: std::sync::Mutex::new(TokenUsage::default()),
        }
    }

    /// Gives this agent a checklist, and the prompt that restates it.
    ///
    /// A builder rather than an argument to [`Agent::new`]: the board belongs
    /// to the same caller that registered `update_plan`, and every caller that
    /// did not register it — sub-agents, examples, tests — should not have to
    /// pass a `None` to say so.
    pub fn with_plan(mut self, board: PlanBoard) -> Self {
        self.plan = Some(board);
        self
    }

    /// Runs this agent's turns as planning: it reads and writes a plan, and
    /// stops for the person to approve it.
    ///
    /// This changes what the model is told and nudged toward, and nothing it
    /// can do. What it can do is the registry's business, and the caller that
    /// sets this is the one that builds the registry: Taurus's host takes every
    /// tool that changes anything out of it first. Kept apart deliberately —
    /// a flag here that also filtered tools would be a second place deciding
    /// what an agent may do, and the two could disagree.
    pub fn with_planning(mut self, planning: bool) -> Self {
        self.planning = planning;
        self
    }

    /// Writes this agent's turns down as they happen.
    ///
    /// A builder for the same reason [`Agent::with_plan`] is: the caller that
    /// has somewhere to put a transcript is not every caller, and the ones
    /// without should not have to pass a `None` to say so.
    pub fn with_recorder(mut self, recorder: Arc<dyn TurnRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    /// Runs one turn to completion.
    ///
    /// `session` is mutated in place, so a canceled or failed turn still leaves
    /// the history consistent and resumable.
    pub async fn run_turn(
        &self,
        session: &mut Session,
        user_message: Message,
        ui: mpsc::Sender<UiEvent>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run(session, user_message, ui, false).await
    }

    /// Continues a turn that ended before its work did: one the process
    /// stopped in the middle of, or one that used every round trip it gets.
    ///
    /// Nothing is replayed. The model gets the history, where every call the
    /// process never answered now reads "outcome unknown", and
    /// [`Interrupted::prompt`](crate::Interrupted::prompt), and decides what is
    /// left. Refused when there's nothing to continue, and once the request has
    /// had [`crate::session::MAX_ATTEMPTS`] turns.
    pub async fn continue_turn(
        &self,
        session: &mut Session,
        ui: mpsc::Sender<UiEvent>,
    ) -> Result<TurnOutcome, AgentError> {
        let refusal = match &session.interrupted {
            None => {
                Some("There's no unfinished turn to continue in this conversation.".to_string())
            }
            Some(interrupted) if !interrupted.can_continue() => Some(format!(
                "This request has had {} turns, the most one gets, so it isn't continued \
                 again. Send a message to pick it up from here.",
                interrupted.attempts
            )),
            Some(_) => None,
        };
        if let Some(refusal) = refusal {
            let _ = ui
                .send(UiEvent::Error {
                    message: refusal.clone(),
                })
                .await;
            return Err(AgentError::Refused(refusal));
        }
        let prompt = session
            .interrupted
            .as_ref()
            .map_or(crate::session::CONTINUE_PROMPT, |i| i.prompt());
        self.run(session, Message::user(prompt), ui, true).await
    }

    async fn run(
        &self,
        session: &mut Session,
        user_message: Message,
        ui: mpsc::Sender<UiEvent>,
        continues: bool,
    ) -> Result<TurnOutcome, AgentError> {
        // Before the message is pushed, so a hook that refuses one leaves the
        // conversation exactly as it was rather than with a message in it that
        // was never answered.
        let mut user_message = user_message;
        match self.before_prompt(&user_message).await {
            Err(refusal) => {
                let _ = ui
                    .send(UiEvent::Error {
                        message: refusal.clone(),
                    })
                    .await;
                return Err(AgentError::Refused(refusal));
            }
            // Each its own block, after what was typed, marked as the
            // harness's the way a tool hook's note is.
            Ok(notes) => user_message.content.extend(
                notes
                    .into_iter()
                    .map(|note| ContentBlock::text(format!("[taurus] {note}"))),
            ),
        }

        // Parent to every model call and tool call the turn makes — and, for
        // free, to a delegate's, because a sub-agent runs inside the `spawn`
        // tool's span. A nine-step turn that delegated twice reads as a tree
        // rather than a flat list somebody reassembles by timestamp.
        let span = crate::telemetry::turn_span(self.provider.id(), &session.model, &session.id);
        let pending = Arc::new(Pending::new(&self.tools.cancel));
        let spent = Arc::new(std::sync::Mutex::new(Spend::default()));
        let turn_id = uuid::Uuid::new_v4().to_string();
        if let Some(recorder) = &self.recorder {
            recorder.turn_started(&turn_id, continues).await;
        }
        let _ = ui
            .send(UiEvent::TurnStarted {
                id: turn_id.clone(),
                continues,
            })
            .await;
        // The same id on the turn's checkpoint, so what the turn changed can
        // be found beside what it said about it. First name wins, so a
        // delegate's own turn doesn't rename its parent's.
        if let Some(checkpoints) = &self.tools.checkpoints {
            checkpoints.name(&turn_id).await;
        }
        // Counted the way the loader counts them from disk, so a turn out of
        // rounds offers the same Continue live as it does once reopened.
        let attempts = match (&session.interrupted, continues) {
            (Some(previous), true) => previous.attempts + 1,
            _ => 1,
        };
        // What the brief of a relay leg repeats as the request. A continued
        // turn's message is the harness's own prompt, not the user's ask.
        let request = (!continues).then(|| user_message.text());
        let outcome = self
            .turn(session, user_message, request, ui.clone(), &pending, &spent)
            .instrument(span.clone())
            .await;
        if matches!(outcome, Err(AgentError::IterationLimit(_))) {
            let out_of_rounds = crate::Interrupted {
                attempts,
                unanswered: 0,
                cause: crate::Cause::Ceiling,
            };
            let _ = ui
                .send(UiEvent::OutOfRounds {
                    attempts,
                    max_attempts: crate::session::MAX_ATTEMPTS,
                })
                .await;
            session.interrupted = Some(out_of_rounds);
        }
        // A turn that finished normally waited for its background work, so
        // there's nothing left here. Every other way out — Stop, an error, the
        // ceiling, a stall — leaves it running, sharing this turn's event
        // stream. Bounded, because a turn must end even if a tool ignores its
        // cancel.
        if pending.running() > 0 {
            info!(
                running = pending.running(),
                "stopping background work the turn left"
            );
            if tokio::time::timeout(BACKGROUND_STOP_WAIT, pending.stop_all())
                .await
                .is_err()
            {
                warn!("background work did not stop in time; ending it");
                pending.abort_all();
            }
        }
        // What the turn left behind, now that nothing it started is still
        // writing, so a rewind can tell a file somebody edited since from one
        // only the turn wrote. A delegate does this too, into its parent's
        // turn, and the parent's own end writes it again over the top.
        if let Some(checkpoints) = &self.tools.checkpoints {
            checkpoints.record_left().await;
        }
        // Whatever a delegate stopped above managed to spend before it went.
        session.add_spend(&take_spent(&spent));
        // And what requests that failed part-way were billed for.
        let lost = std::mem::take(&mut *self.lost_usage.lock().unwrap_or_else(|e| e.into_inner()));
        if lost != TokenUsage::default() {
            let model = session.model.clone();
            session.add_usage(self.provider.id(), &model, lost);
        }
        match &outcome {
            Ok(finished) => {
                crate::telemetry::record_usage(&span, &finished.usage);
                span.record(
                    "gen_ai.response.finish_reasons",
                    crate::telemetry::finish_reason(finished.stop_reason),
                );
            }
            Err(error) => crate::telemetry::record_error(&span, error.kind()),
        }
        // Here rather than at each `return` inside `turn`: it ends at half a
        // dozen of them — finished, canceled twice, out of iterations, stalled,
        // and any provider error — and the one that would eventually be
        // forgotten is the one that matters most. A turn that failed is a turn
        // somebody will want to read.
        self.persist(session).await;
        if let Some(recorder) = &self.recorder {
            let ended = match &outcome {
                Ok(done) if done.stop_reason == StopReason::Canceled => "canceled",
                Ok(_) => "finished",
                Err(error) => error.kind(),
            };
            recorder.turn_ended(&turn_id, ended).await;
        }
        // After the transcript is written, not before. A `stop` hook that reads
        // the session — which is most of the reason to write one — must see the
        // turn that just ended rather than the one before it.
        self.after_turn().await;
        outcome
    }

    /// Runs the `user_prompt_submit` hooks, and reports a refusal.
    ///
    /// A hook that refuses stops the turn before it starts. A hook that passes
    /// and prints something has that carried into the message the model reads,
    /// which is what makes "attach the current branch to every prompt" a
    /// three-line script rather than a feature.
    ///
    /// `Ok` carries what passing hooks printed; `Err`, the refusal.
    async fn before_prompt(&self, message: &Message) -> Result<Vec<String>, String> {
        if !self.config.turn_hooks {
            return Ok(Vec::new());
        }
        let Some(runner) = self.tools.hooks.as_ref() else {
            return Ok(Vec::new());
        };
        if !runner.has(taurus_hooks::HookEvent::UserPromptSubmit) {
            return Ok(Vec::new());
        }

        let mut payload = taurus_hooks::HookPayload::new(
            taurus_hooks::HookEvent::UserPromptSubmit,
            &self.tools.workspace,
        )
        .with_prompt(message.text());
        if let Some(session) = &self.tools.session_id {
            payload = payload.with_session(session.clone());
        }
        let outcome = runner.run(&payload, &self.tools.cancel).await;
        match outcome.denied {
            Some(refusal) => Err(refusal),
            None => Ok(outcome.notes),
        }
    }

    /// Runs the `stop` hooks. Nothing can be refused here — the turn is over —
    /// so anything they say goes to the log rather than into a conversation
    /// that has already been answered.
    async fn after_turn(&self) {
        if !self.config.turn_hooks {
            return;
        }
        let Some(runner) = self.tools.hooks.as_ref() else {
            return;
        };
        if !runner.has(taurus_hooks::HookEvent::Stop) {
            return;
        }

        let mut payload =
            taurus_hooks::HookPayload::new(taurus_hooks::HookEvent::Stop, &self.tools.workspace);
        if let Some(session) = &self.tools.session_id {
            payload = payload.with_session(session.clone());
        }
        // Not the turn's Stop. A stopped turn has still ended, which is the
        // one thing this event reports, and that token has already fired. Each
        // hook is still bounded by its own timeout.
        let unstoppable = tokio_util::sync::CancellationToken::new();
        for note in runner.run(&payload, &unstoppable).await.notes {
            info!(%note, "stop hook");
        }
    }

    async fn persist(&self, session: &Session) {
        if let Some(recorder) = &self.recorder {
            recorder.record(session).await;
        }
    }

    async fn turn(
        &self,
        session: &mut Session,
        user_message: Message,
        request: Option<String>,
        ui: mpsc::Sender<UiEvent>,
        pending: &Arc<Pending>,
        spent: &Arc<std::sync::Mutex<Spend>>,
    ) -> Result<TurnOutcome, AgentError> {
        // A new turn, typed or continued, is the end of the interrupted one.
        session.interrupted = None;
        // Results owed to calls a stopped process never answered go in front
        // of this message, straight after the calls they answer. See
        // `Session::owed`.
        let user_message = if session.owed.is_empty() {
            user_message
        } else {
            let mut content = std::mem::take(&mut session.owed);
            content.extend(user_message.content);
            Message::new(Role::User, content)
        };
        session.push(user_message);
        // Before the first request, not after the last one. Two things follow
        // from writing the question down at the moment it is asked rather than
        // when its answer is complete: a turn interrupted by a crash or a
        // kill leaves the question on disk instead of nothing, and the
        // conversation becomes listable — with a title — while it is being
        // answered rather than once it has been. A turn that takes two minutes
        // was previously absent from every listing for those two minutes.
        self.persist(session).await;

        let mut total = TokenUsage::default();
        let mut iteration = 0;
        // Every round since the last sign of progress where *everything*
        // failed, oldest first — each one as both what it asked and what it was
        // told, since either can be the thing that repeats; see `FailedCall`.
        // Only all-failed rounds are kept: a round where something succeeded is
        // progress, whatever else went wrong alongside it, and it empties this.
        //
        // A list rather than the previous round alone, because a model
        // alternating between two calls that both fail is as stuck as one
        // repeating a single call, and comparing only against the round before
        // would see every round differ from the one before it. Bounded by the
        // iteration ceiling, since anything succeeding clears it.
        let mut failures: Vec<Vec<FailedCall>> = Vec::new();
        // The other way to go round in circles: asking a question already
        // answered. Nothing fails, so `failures` never sees it.
        let mut rereads = Rereads::default();

        // Whether this turn has changed files without running anything since.
        // See `verify_nudge`.
        let recorder = self.tools.checkpoints.clone();
        let mut captured = match &recorder {
            Some(recorder) => recorder.changed_count().await,
            None => 0,
        };
        let mut unverified = false;
        // How many files the turn had changed when it started, so the plan's
        // checks are only asked for in a turn that changed some. A plan carried
        // over from an earlier turn has steps done long ago, checked then.
        let started_with = captured;
        // The commands run since the last write, which is what a plan step's
        // `check` is held against. See `PlanBoard::unrun_checks`.
        let mut ran: Vec<String> = Vec::new();
        // The last check run since the last write, when it exited non-zero:
        // the command and its code. See `failed_check_nudge`.
        let mut failed_check: Option<(String, i32)> = None;
        // A summarization that failed will fail again on the next iteration for
        // the same reason — the provider, the model, or the shape of the
        // request — and a session over budget asks on every one of them. One
        // broken request used to become `max_iterations` of them, which is what
        // made a single 404 look like a storm.
        let mut summarizing = Summarizing::Allowed;
        let mut nudged = false;
        // Tracked separately from `nudged`: they answer different questions and
        // a turn can earn both. See `PLAN_NUDGE`.
        let mut plan_nudged = false;
        // Whether a turn that could end through a tool — a delegate's
        // `finish` — has been asked to, having tried to stop in prose.
        let mut report_nudged = false;
        // Whether a reply that hit its output limit before calling anything
        // has been told so. See `CUT_OFF_PROSE`.
        let mut cut_off_nudged = false;
        // Only read under `ContextStrategy::Relay`; see `crate::relay`.
        let mut relay = crate::relay::Relay::new(request);

        loop {
            if self.tools.cancel.is_cancelled() {
                let _ = ui
                    .send(UiEvent::TurnFinished {
                        stop_reason: StopReason::Canceled,
                        usage: total,
                    })
                    .await;
                return Ok(TurnOutcome {
                    stop_reason: StopReason::Canceled,
                    usage: total,
                    iterations: iteration,
                });
            }

            iteration += 1;
            if iteration > self.config.max_iterations {
                // Tell the model why it is being cut off, in the transcript,
                // so a resumed session has the context.
                session.push(Message::user(format!(
                    "Stopped after {} tool round trips without finishing. Summarize what you \
                     learned and what remains, in text: no more tool calls.",
                    self.config.max_iterations
                )));
                // And asked once more, so the request is answered. It used to
                // be left for nobody, and the person saw only that the turn
                // had stopped. With the tools still offered, so the cached
                // prefix holds and a history of calls is one this request may
                // carry; a call made anyway is dropped and its text kept.
                let caps = self.provider.capabilities(&session.model).await.ok();
                let request = self.build_request(
                    session,
                    caps.as_ref().is_none_or(|caps| caps.vision),
                    caps.map(|caps| self.working_window(caps.context_length)),
                );
                let mut asked = TokenUsage::default();
                let wrapped = self.ask(request, &mut asked).await;
                total.add(&asked);
                session.add_usage(self.provider.id(), &session.model.clone(), asked);
                if let Ok(text) = wrapped.map(|t| t.trim().to_string()) {
                    if !text.is_empty() {
                        let _ = ui.send(UiEvent::TextDelta { text: text.clone() }).await;
                        session.push(Message::assistant(text));
                    }
                }
                let _ = ui
                    .send(UiEvent::Error {
                        message: format!(
                            "Stopped after {} tool round trips.",
                            self.config.max_iterations
                        ),
                    })
                    .await;
                return Err(AgentError::IterationLimit(self.config.max_iterations));
            }

            summarizing = self
                .compact_if_needed(session, &ui, summarizing, &mut relay, &mut total, 1.0)
                .await;
            let _ = ui.send(UiEvent::IterationStarted { iteration }).await;

            self.check_prefix(session).await;
            let answered = match self.stream_once(session, &ui).await {
                Ok(answer) => Ok(answer),
                // The estimate runs a request behind what the backend counts,
                // and on a reopened conversation it starts uncalibrated, so a
                // request can be sent that doesn't fit. Ending the turn there
                // left every later one sending the same request. Once per
                // round: told what it came to, compact to that, and ask again.
                Err(AgentError::Provider(error)) if error.is_context_overflow() => {
                    warn!(%error, "the request didn't fit the window; compacting and retrying");
                    let window = match self.provider.capabilities(&session.model).await {
                        Ok(caps) => self.working_window(caps.context_length),
                        Err(_) => return Err(error.into()),
                    };
                    // What it came to, or the whole window when it didn't
                    // say, against what it was estimated at: the budget
                    // shrinks by however far the estimate was out, so every
                    // check compaction makes is in the estimate's own units.
                    let counted = error.overflowing_tokens().unwrap_or(window).max(window);
                    let estimated = session
                        .calibrated(session.estimated_tokens())
                        .saturating_add(self.request_overhead(&session.messages));
                    let shrink = (estimated as f32 / counted as f32).clamp(0.05, 1.0);
                    summarizing = self
                        .compact_if_needed(
                            session,
                            &ui,
                            summarizing,
                            &mut relay,
                            &mut total,
                            shrink,
                        )
                        .await;
                    self.check_prefix(session).await;
                    self.stream_once(session, &ui).await
                }
                // Something before a signed thinking block changed since the
                // block was written, and Anthropic won't take it back: on Fable
                // 5.2 that is every account, on the 5.5 models it may be. The
                // same body fails on every retry. The history without its
                // signatures is accepted, so it is sent once more like that,
                // and the session keeps it that way. Unrecorded, the next
                // request would carry the refused blocks again. What's lost is
                // the earlier reasoning, not the turn.
                Err(AgentError::Provider(error)) if error.is_thinking_unbound() => {
                    let unbound = session.unbind_reasoning_from(0);
                    warn!(
                        %error,
                        unbound,
                        "a replayed thinking block was refused; retrying without signatures"
                    );
                    if unbound == 0 {
                        Err(error.into())
                    } else {
                        self.stream_once(session, &ui).await
                    }
                }
                Err(error) => Err(error),
            };
            let (mut assistant, usage, stop) = match answered {
                Ok(answer) => answer,
                Err(error) => {
                    self.keep_cut_off(session, &error).await;
                    return Err(error);
                }
            };
            // Before the estimate below, which is then of the plan that was
            // counted too.
            self.keep_sent_plan(session, &assistant).await;
            total.add(&usage);
            // Before the answer is pushed: what the provider counted is what
            // was sent, and the estimate it is paired with has to be of the
            // same messages. See `Session::record_request`.
            let room = self.room_tokens(session).await;
            session.record_request_within(
                usage.input_tokens,
                self.request_overhead(&session.messages),
                room,
            );
            session.add_usage(self.provider.id(), &session.model.clone(), usage);

            let has_tools = assistant.has_tool_use();
            let canceled_results = (stop == StopReason::Canceled && has_tools)
                .then(|| settle_canceled_calls(&mut assistant));
            if !assistant.content.is_empty() {
                session.push(assistant.clone());
            }

            if stop == StopReason::Canceled {
                // Straight after the calls they answer, which is the only place
                // an API accepts them. See `settle_canceled_calls`.
                if let Some(results) = canceled_results {
                    session.push(Message::new(Role::User, results));
                }
                let _ = ui
                    .send(UiEvent::TurnFinished {
                        stop_reason: stop,
                        usage: total,
                    })
                    .await;
                return Ok(TurnOutcome {
                    stop_reason: stop,
                    usage: total,
                    iterations: iteration,
                });
            }

            // The calls go on disk before they run, not with their results.
            // A process that dies mid-call then leaves a transcript that says
            // what was running, which the loader answers "outcome unknown";
            // written afterwards, the calls and whatever they did were lost
            // together.
            if has_tools {
                self.persist(session).await;
            }

            // A provider can report ToolUse without emitting a parseable call,
            // and a prompted model can emit one without the provider noticing.
            // The message itself is the authority.
            if !has_tools {
                // Background work is waited for before anything else: the
                // model is about to answer, and a report it hasn't read yet
                // is part of what it should be answering from.
                if pending.running() > 0 || pending.has_arrived() {
                    info!(
                        running = pending.running(),
                        "waiting for background work before finishing"
                    );
                    tokio::select! {
                        () = pending.wait() => {}
                        () = self.tools.cancel.cancelled() => {}
                    }
                    let arrived = pending.take();
                    let delegated = take_spent(spent);
                    total.add(&delegated.total());
                    session.add_spend(&delegated);
                    if !arrived.is_empty() {
                        let text = arrived
                            .iter()
                            .map(Arrival::render)
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        session.push(Message::user(text));
                        continue;
                    }
                    // Canceled is caught at the top of the loop, where every
                    // other Stop is. Anything else that ended the wait with
                    // nothing delivered — work that went away without a
                    // report — leaves the answer the model already gave, and
                    // the turn finishes on it.
                    if self.tools.cancel.is_cancelled() {
                        continue;
                    }
                }

                // Cut off, not finished. A small model that narrates a plan
                // or writes a file out in prose runs into its output limit
                // with nothing called, and that used to end the turn on half
                // a sentence. Measured on a 9B model at 8k: two compat-config
                // trials in five, each with 3,500 tokens of prose and no edit.
                // Once per turn it's told, with the prose cut back to what the
                // window can hold beside the prompt, and the turn goes on.
                if stop == StopReason::MaxTokens && !cut_off_nudged {
                    cut_off_nudged = true;
                    info!("the reply reached its output limit before calling anything");
                    if let Some(room) = self.room_tokens(session).await {
                        shorten_cut_off_reply(session, room);
                    }
                    session.push(Message::user(CUT_OFF_PROSE));
                    continue;
                }

                // The model thinks it is done. If it changed files and never
                // ran anything afterwards, it has not checked its own work —
                // and being told to in the system prompt demonstrably does not
                // make a small model do it. Once per turn, it is asked
                // directly, and the turn continues.
                if let Some(nudge) = self.owed_nudge(
                    unverified,
                    &ran,
                    captured > started_with,
                    failed_check.as_ref(),
                    &mut nudged,
                    &mut plan_nudged,
                ) {
                    session.push(Message::user(nudge));
                    continue;
                }

                // Last, because it asks for the thing the others would have
                // changed: a report written before the work was checked, or
                // with the plan still open, would be a report of the wrong
                // state. Measured on a 9B model, about one delegation in five
                // answered in prose instead; asked once, a report arrives
                // for the price of one round trip, and only on a miss.
                if !report_nudged {
                    if let Some(tool) = self.ending_tool() {
                        report_nudged = true;
                        info!(%tool, "asking the model to end through its report tool");
                        session.push(Message::user(format!(
                            "You stopped without calling `{tool}`. Call it now: it's how your \
                             result reaches whoever gave you this task, and what you just wrote \
                             doesn't. Put that in it."
                        )));
                        continue;
                    }
                }

                let _ = ui
                    .send(UiEvent::TurnFinished {
                        stop_reason: stop,
                        usage: total,
                    })
                    .await;
                return Ok(TurnOutcome {
                    stop_reason: stop,
                    usage: total,
                    iterations: iteration,
                });
            }

            let RoundResults {
                blocks: mut results,
                anonymous,
            } = self
                .run_tool_calls(
                    &assistant,
                    self.tool_budget(session).await,
                    stop == StopReason::MaxTokens,
                    &ui,
                    pending,
                    spent,
                )
                .await;
            let delegated = take_spent(spent);
            total.add(&delegated.total());
            session.add_spend(&delegated);
            // Reports from background work ride along with this round's
            // results rather than as a message of their own, which would put
            // two user messages in a row. Every provider's converter already
            // puts text that shares a message with tool results after them.
            results.extend(
                pending
                    .take()
                    .iter()
                    .map(|arrival| ContentBlock::text(arrival.render())),
            );

            // Did this round change anything, and did it check anything?
            //
            // A round that captured new pre-images did work, and work nothing
            // has been run against is the debt the nudge exists to collect.
            // Running something clears it — but only when nothing was written
            // afterwards, because the word the nudge uses is *since*.
            if let Some(recorder) = &recorder {
                let now = recorder.changed_count().await;
                let wrote = now > captured;
                captured = now;
                if wrote {
                    // Only when the count moved. The set is read off a lock the
                    // tools are also using, and a round that changed nothing
                    // has nothing to tell anybody.
                    let _ = ui
                        .send(UiEvent::FilesChanged {
                            paths: recorder.changed_paths().await,
                        })
                        .await;
                }
                // Order first, and the file count only as a fallback. This used
                // to read "wrote something, so the debt stands; otherwise, ran
                // something, so it is cleared" — which cannot see that the
                // thing that wrote *was* the check. A test runner leaves a
                // `.coverage` behind, and the sweep looks past a file an ignore
                // rule excludes on purpose, so the run counted as work and the
                // model was told it had not run anything since — one line after
                // it ran the tests and reported them passing.
                let checked = self.checked_with_nothing_written_after(&assistant);
                let (rewrote, commands) = self.commands_after_last_write(&assistant);
                // `wrote` is the count of files the log has seen, and a second
                // edit to a file the turn already changed doesn't move it — so
                // edit, test, edit the same file again, stop, was never asked
                // to check. A file tool's own write counts too, once the log
                // has seen the turn change something.
                if checked {
                    unverified = false;
                } else if wrote || (rewrote && now > started_with) {
                    unverified = true;
                }
                if rewrote || (wrote && !checked) {
                    ran.clear();
                }
                ran.extend(commands);
                if let Some(outcome) = self.last_check_outcome(&assistant, &results) {
                    failed_check = outcome;
                } else if wrote {
                    // A command that wrote, with no exit code to read: whatever
                    // failed before has been worked on since.
                    failed_check = None;
                }
            }

            // Checked before the results are pushed, so the transcript ends on
            // the failure the model kept repeating rather than on a stop notice
            // with no visible cause.
            // How many times this exact round has now failed with nothing
            // succeeding in between — not how many times it has arrived in a
            // row. What matters is that the model has been told this answer
            // before and has learned nothing since; whether it tried something
            // else and came back does not change that.
            let ended = self.ended_by_a_tool(&assistant, &results);

            let repeats = match all_failed(&assistant, &results, &anonymous) {
                Some(calls) => {
                    let seen = failures
                        .iter()
                        .filter(|round| same_round(round, &calls))
                        .count()
                        + 1;
                    failures.push(calls);
                    seen as u32
                }
                None => {
                    failures.clear();
                    0
                }
            };

            if self.config.context_strategy == crate::relay::ContextStrategy::Relay {
                relay.observe_round(&assistant, repeats, &|name| self.is_read(name));
            }

            // One short of the limit, the model hears what the next identical
            // failure will do. Stopping cold at the limit, as this used to,
            // left a model that would have changed course on being told no
            // chance to — and a turn that ends on the stall notice is one the
            // person has to restart by hand.
            if let Some(warning) = stall_warning(repeats, self.config.stall_limit) {
                results.push(ContentBlock::text(warning));
            }
            let asked_again = rereads.observe(&assistant, &results, &|name| self.is_read(name));
            if !asked_again.is_empty() {
                results.push(ContentBlock::text(reread_note(&asked_again)));
            }

            // "The same failure", not "the same call": what is counted is a
            // round arriving at an outcome it has already reached, which a
            // reworded retry of one call does as surely as sending it twice.
            // See `FailedCall::repeats`.
            let stalled =
                (self.config.stall_limit > 0 && repeats >= self.config.stall_limit).then(|| {
                    format!(
                        "Stopped after the same failure came back {repeats} times with nothing \
                         succeeding in between. Nothing about it will succeed on a further \
                         attempt; a different approach is needed, or the obstacle needs \
                         reporting."
                    )
                });
            // A tool that ends the turn — a delegate's `finish` — ends it
            // here, with its result on record. The nudges a plain answer would
            // have met still apply: a delegate that reports done on work it
            // never ran gets asked to check it, and reports again.
            let nudge = if ended && stalled.is_none() {
                self.owed_nudge(
                    unverified,
                    &ran,
                    captured > started_with,
                    failed_check.as_ref(),
                    &mut nudged,
                    &mut plan_nudged,
                )
            } else {
                None
            };
            // Both ride in the round's results rather than following them as a
            // message of their own: two user messages side by side is a shape
            // a strict chat template can refuse. Decided before the push,
            // because the transcript only appends, and a message changed after
            // it's written is changed in memory alone. The stop notice is
            // recorded so a resumed session can see why it stopped rather than
            // finding a turn that simply ends.
            if let Some(message) = &stalled {
                results.push(ContentBlock::text(message.clone()));
            }
            if let Some(nudge) = nudge.clone() {
                results.push(ContentBlock::text(nudge));
            }

            session.push(Message::new(Role::User, results));
            // Once a round, so a long delegation that dies half way through
            // leaves the rounds it did finish rather than nothing at all.
            self.persist(session).await;

            if let Some(message) = stalled {
                let _ = ui.send(UiEvent::Error { message }).await;
                info!(repeats, "stopping a stalled turn");
                return Err(AgentError::Stalled(repeats));
            }

            if ended {
                if nudge.is_some() {
                    continue;
                }
                let _ = ui
                    .send(UiEvent::TurnFinished {
                        stop_reason: StopReason::EndTurn,
                        usage: total,
                    })
                    .await;
                return Ok(TurnOutcome {
                    stop_reason: StopReason::EndTurn,
                    usage: total,
                    iterations: iteration,
                });
            }
        }
    }

    /// One model request, retried while the failure is both transient and
    /// invisible to the user.
    ///
    /// "Invisible" is the load-bearing half. A request that dies on connect can
    /// be sent again and nobody is any the wiser; one that dies half-way
    /// through an answer has already put that half on screen, and retrying it
    /// would write the same paragraph twice. So the moment any text reaches the
    /// UI the request stops being retryable, whatever the error says.
    async fn stream_once(
        &self,
        session: &Session,
        ui: &mpsc::Sender<UiEvent>,
    ) -> Result<(Message, TokenUsage, StopReason), AgentError> {
        let mut attempt = 1;
        loop {
            let failure = match self.stream_attempt(session, ui).await {
                Ok(outcome) => return Ok(outcome),
                Err(failure) => failure,
            };

            let retries_left = attempt <= self.config.max_transient_retries;
            let asked = failure.error.retry_after();
            if failure.produced_output
                || !failure.error.is_transient()
                || !retries_left
                || asked.is_some_and(|wait| wait > LONGEST_REQUESTED_WAIT)
                || self.tools.cancel.is_cancelled()
            {
                return Err(failure.error.into());
            }

            let _ = ui
                .send(UiEvent::Retrying {
                    attempt: attempt + 1,
                    of: self.config.max_transient_retries + 1,
                    reason: failure.error.to_string(),
                })
                .await;
            info!(attempt, error = %failure.error, "retrying transient provider failure");

            if !self.backoff(attempt, asked).await {
                return Err(failure.error.into());
            }
            attempt += 1;
        }
    }

    /// Sleeps before the next attempt, doubling each time, and never for less
    /// than the backend `asked` for. Returns false if the turn was canceled
    /// while waiting — a user who hits stop during a backoff should not have
    /// to sit through the rest of it.
    ///
    /// The backend's number wins when it is longer because it is the one that
    /// knows. A rate limit that resets in twenty seconds turns three retries at
    /// half a second, one, and two into three more refusals and a failed turn.
    async fn backoff(&self, attempt: u32, asked: Option<Duration>) -> bool {
        // Capped so a large `max_transient_retries` cannot turn into a wait
        // measured in hours.
        let computed = self.config.retry_backoff * 2u32.saturating_pow(attempt.min(6) - 1);
        // Up to a quarter longer, so conversations that failed together don't
        // all come back in the same instant. From the clock rather than a
        // random source: spread is all this needs.
        let spread = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
            % 1_000;
        let computed = computed + computed.mul_f64(f64::from(spread) / 4_000.0);
        let delay = asked.map_or(computed, |asked| asked.max(computed));
        if delay.is_zero() {
            return !self.tools.cancel.is_cancelled();
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => true,
            _ = self.tools.cancel.cancelled() => false,
        }
    }

    /// One model request, streamed to the UI and reassembled.
    async fn stream_attempt(
        &self,
        session: &Session,
        ui: &mpsc::Sender<UiEvent>,
    ) -> Result<(Message, TokenUsage, StopReason), FailedAttempt> {
        // Asked per attempt rather than held, because the model this session is
        // on can change between turns — see `Session::model`. Cached by every
        // adapter, so after the first turn this is a map lookup.
        //
        // `true` when the answer cannot be had: stripping images from a
        // conversation on the strength of a failed capability lookup would
        // quietly degrade a session that was working.
        let caps = self.provider.capabilities(&session.model).await.ok();
        let vision = caps.as_ref().is_none_or(|caps| caps.vision);
        let window = caps.map(|caps| self.working_window(caps.context_length));

        let request = self.build_request(session, vision, window);

        // Per attempt rather than per iteration: a request that 429'd and was
        // retried is two round trips against the backend and, on a metered
        // provider, potentially two bills. One span covering both would be
        // telling a story about the backend that did not happen.
        let span = crate::telemetry::chat_span(self.provider.id(), &session.model, &session.id);
        if self.config.capture.content() {
            // Serialized only when asked. The messages are the workspace — the
            // files read, the commands run, whatever was pasted in — and the
            // cost of building this string is the smaller reason not to.
            if let Ok(messages) = serde_json::to_string(&request.messages) {
                span.record("gen_ai.input.messages", messages.as_str());
            }
        }
        // Instrumented rather than entered. A guard held across the awaits
        // below stays entered on whichever worker thread polls next, and
        // another task's tool and chat spans would nest under this one there.
        self.stream_in(session, request, ui, &span)
            .instrument(span.clone())
            .await
    }

    /// The body of [`Self::stream_attempt`], run inside its span.
    async fn stream_in(
        &self,
        session: &Session,
        request: ChatRequest,
        ui: &mpsc::Sender<UiEvent>,
        span: &tracing::Span,
    ) -> Result<(Message, TokenUsage, StopReason), FailedAttempt> {
        let (tx, mut rx) = mpsc::channel(128);
        // A call written as text is a call. See `taurus_provider::leaked`.
        let mut guard = (!request.tools.is_empty())
            .then(|| LeakGuard::new(request.tools.iter().map(|t| t.name.clone())));
        let provider = self.provider.clone();
        let cancel = self.tools.cancel.clone();

        // In the same span, so what the adapter logs while it streams belongs
        // to the request it logs about rather than to nothing at all.
        let handle = tokio::spawn(
            async move { provider.stream(request, tx, cancel).await }.instrument(span.clone()),
        );

        // The one place a call's id enters the harness. Everything after this
        // reads it off the stored message: the result, every UI event, the
        // delegate's report and transcript, a spilled output's file name.
        let mut ids = ToolIds::new(
            session
                .messages
                .iter()
                .flat_map(Message::tool_uses)
                .map(|(id, _, _)| id.to_string())
                // Ids a compaction or relay dropped, this turn or an earlier
                // one. See `Session::retired_tool_ids`.
                .chain(session.retired_tool_ids.iter().cloned()),
        );
        let mut acc = StreamAccumulator::new();
        // Tool-use deltas do not count: they are accumulated, not displayed, so
        // a stream that dies part-way through a tool call can still be retried
        // without the user seeing anything twice.
        let mut produced_output = false;
        // What has arrived since the last thing was handed on. See `COALESCE`.
        let mut held: Option<Held> = None;

        loop {
            let arrived = match &held {
                // Something is being held back, so this cannot block until the
                // model happens to speak again: a model that stops mid-sentence
                // to think would leave the last few tokens of it unsent.
                Some(h) => match tokio::time::timeout_at(h.due.into(), rx.recv()).await {
                    Ok(arrived) => arrived,
                    Err(_) => {
                        held.take().unwrap().send(ui).await;
                        continue;
                    }
                },
                None => rx.recv().await,
            };
            let Some(event) = arrived else { break };
            let events = match &mut guard {
                Some(guard) => guard.push(event),
                None => vec![event],
            };
            for event in events {
                forward(
                    event,
                    &mut ids,
                    &mut acc,
                    &mut held,
                    &mut produced_output,
                    ui,
                )
                .await;
            }
        }

        let joined = handle.await.unwrap_or_else(|e| {
            Err(taurus_provider::ProviderError::Protocol(format!(
                "stream task failed: {e}"
            )))
        });

        // What the guard still holds, settled by how the stream ended: on a
        // clean end, calls if it was calls; on a failure, only the prose, so a
        // cut-off call is neither run nor shown.
        if let Some(guard) = &mut guard {
            let rest = if joined.is_ok() {
                guard.finish()
            } else {
                guard.abandon()
            };
            for event in rest {
                forward(
                    event,
                    &mut ids,
                    &mut acc,
                    &mut held,
                    &mut produced_output,
                    ui,
                )
                .await;
            }
            if guard.recovered() > 0 {
                info!(
                    calls = guard.recovered(),
                    "read tool calls the model wrote as text"
                );
            }
        }

        // Whatever the stream ended mid-window with. Before the error is
        // looked at, so a stream that failed part-way still shows what it did
        // manage to say — which is also what `produced_output` promises.
        if let Some(h) = held.take() {
            h.send(ui).await;
        }
        let stop = match joined {
            Ok(stop) => stop,
            Err(error) => {
                self.lost_usage
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .add(&acc.usage());
                // What reached the screen, held so the turn can write it down:
                // never retried, it was otherwise in nobody's history but the
                // person's. Text only, since a call that was being written
                // when the stream died is neither whole nor answered.
                if produced_output {
                    let (message, _, _) = acc.finish();
                    let text: Vec<ContentBlock> = message
                        .content
                        .into_iter()
                        .filter(
                            |b| matches!(b, ContentBlock::Text { text } if !text.trim().is_empty()),
                        )
                        .collect();
                    if !text.is_empty() {
                        *self.cut_off.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(Message::new(Role::Assistant, text));
                    }
                }
                // By type, not by message: `error.type` is meant to be
                // something a dashboard can group by, and the message is
                // already on the log event beside it.
                crate::telemetry::record_error(span, error.kind());
                return Err(FailedAttempt {
                    error,
                    produced_output,
                });
            }
        };

        let (message, usage, malformed) = acc.finish();
        if !malformed.is_empty() {
            warn!(?malformed, "model produced unparseable tool input");
        }
        span.record("gen_ai.response.model", session.model.as_str());
        span.record(
            "gen_ai.response.finish_reasons",
            crate::telemetry::finish_reason(stop),
        );
        crate::telemetry::record_usage(span, &usage);
        if self.config.capture.content() {
            if let Ok(output) = serde_json::to_string(&message) {
                span.record("gen_ai.output.messages", output.as_str());
            }
        }

        Ok((message, usage, stop))
    }

    /// The tools every request of this turn advertises.
    ///
    /// One definition, because two callers need the same answer: the request
    /// itself, and [`Agent::request_overhead`], which prices it. A budget
    /// computed over a different set than the one being sent is a budget for
    /// a request nobody made.
    ///
    /// Less the deferred tools `messages` hasn't loaded. See
    /// [`crate::deferred`].
    fn request_tools(&self, messages: &[Message]) -> Vec<ToolDef> {
        let withheld = self.withheld(messages);
        let mut tools = self.offered_tools();
        tools.retain(|def| !withheld.contains(&def.name));
        tools
    }

    /// Every tool this agent may call, deferred or not.
    fn offered_tools(&self) -> Vec<ToolDef> {
        if self.config.allowed_tools.is_empty() {
            self.registry.definitions()
        } else {
            self.registry.definitions_for(&self.config.allowed_tools)
        }
    }

    /// Assembles the request for one iteration.
    ///
    /// The plan is re-read here rather than captured when the turn started,
    /// which is the entire point of it: a model on iteration nine gets the plan
    /// as it stands on iteration nine, including the step it marked done on
    /// iteration eight.
    fn build_request(&self, session: &Session, vision: bool, window: Option<u32>) -> ChatRequest {
        if let Some(window) = window {
            self.settle_deferral(window);
        }
        let tools = self.request_tools(&session.messages);

        let mut messages = if vision {
            session.messages.clone()
        } else {
            without_images(&session.messages)
        };
        messages = with_unique_tool_ids(messages);
        let volatile_tail = self.append_plan(&mut messages);

        ChatRequest {
            model: session.model.clone(),
            system: Some(self.config.system_prompt.clone()).filter(|s| !s.trim().is_empty()),
            messages,
            tools,
            temperature: self.config.temperature,
            // No more than compaction left room for. The history is allowed to
            // grow to the window less `reply_reserve`, which is held to a
            // quarter of it, so a configured limit past that asked for a reply
            // the window couldn't hold beside a full history: a 400 from a
            // backend that checks, the front of the prompt silently dropped
            // by one (Ollama) that doesn't. Unset stays unset, and each
            // backend's own default applies.
            max_tokens: self.config.max_tokens.map(|wanted| match window {
                Some(window) if window > 0 => wanted.min(self.reply_reserve(window)),
                _ => wanted,
            }),
            stop_sequences: Vec::new(),
            // Free-form by construction: this turn may answer in prose, call
            // any tool, or both, and a schema over the whole response could
            // not describe that. The tool schemas are what shape it.
            response_schema: None,
            volatile_tail,
            cache_key: Some(session.id.clone()),
        }
    }

    /// Puts the live plan at the very end of the request.
    ///
    /// Written onto the copy being sent, never into the session. That is what
    /// keeps the two properties the plan needs: it is not part of the history,
    /// so compaction cannot summarize it away and it cannot drift; and it is
    /// rebuilt every iteration, so there is only ever one copy and it is always
    /// the live one.
    ///
    /// Position is the whole point. This used to hang off the end of the system
    /// prompt, which reads like the end of something and is in fact the very
    /// beginning of the request — ahead of the tool schemas and every message.
    /// A backend serving this reuses the longest identical prefix of a prompt
    /// it has already processed, and `update_plan` is called at the start and
    /// end of every step, so a plan sitting up there invalidated the tools and
    /// the whole conversation each time it moved. Measured on a local 30B, one
    /// 9,550-token prompt: 16ms to repeat unchanged, 10,933ms to repeat with
    /// one line of the plan edited. On Anthropic it is the same fact with a
    /// price on it — the cache breakpoint sits on the system field and covers
    /// the tools rendered before it, and a moved plan misses both.
    ///
    /// At the tail it invalidates only itself, and it is nearer the model's
    /// attention than it was before rather than further away — provided the
    /// backend is told where the tail starts. A backend that caches at a
    /// marked point would otherwise mark the plan itself, which no later
    /// request carries. So this answers how many blocks it added, for
    /// [`ChatRequest::volatile_tail`].
    ///
    /// Except when the history already holds this same plan, written there by
    /// [`Agent::keep_sent_plan`]: the model has it, and sending it again
    /// would be a second copy of it for nothing.
    fn append_plan(&self, messages: &mut Vec<Message>) -> usize {
        let Some(plan) = self.plan_tail() else {
            return 0;
        };
        if self.written_plan_is(&plan) {
            return 0;
        }
        // Onto the last message rather than after it. Every request is built
        // with a user message last — the person's turn, a round of tool
        // results, or a nudge — and a second one beside it is a shape some of
        // these APIs reject outright.
        append_to_tail(messages, plan)
    }

    /// What [`Agent::append_plan`] puts at the end of a request, if anything.
    fn plan_tail(&self) -> Option<String> {
        let reminder = self.plan.as_ref().and_then(|board| board.reminder());
        // One block rather than two, so the tail is still one block long.
        match (reminder, self.planning) {
            (None, false) => None,
            (Some(plan), false) => Some(plan),
            (None, true) => Some(PLANNING_NOTE.to_string()),
            (Some(plan), true) => Some(format!("{plan}\n\n{PLANNING_NOTE}")),
        }
    }

    fn written_plan_is(&self, plan: &str) -> bool {
        self.written_plan
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            == Some(plan)
    }

    /// Writes the plan the last request carried into the history, when the
    /// reply to it was reasoning Anthropic signed.
    ///
    /// The plan rides on a copy of the request and is never in the session,
    /// so the next request doesn't carry it where this one did. For most
    /// backends that costs one cached block. For Anthropic's newer models it
    /// is an edit: a signed thinking block is checked against everything that
    /// was sent before it, the plan included, and a later request without the
    /// plan there is a 400 on Fable 5.2, on every round that had a plan. So
    /// once a reply is bound to it, the plan goes into the session exactly
    /// where it was sent, and the history then matches what the API saw.
    ///
    /// Only then. A small local model never signs anything, and keeps the plan
    /// at the tail where it reads it best. Called before the reply is pushed,
    /// while the message the plan was sent on is still the last one.
    ///
    /// Kept out of the transcript. That message is written down first, as it
    /// was before the plan went onto it, because the window shows every text
    /// block of a reopened user message as something the person said. A
    /// conversation reopened from disk is refused once for the difference;
    /// see "A resumed Anthropic conversation is refused once" in
    /// docs/known-gaps.md.
    async fn keep_sent_plan(&self, session: &mut Session, reply: &Message) {
        if !reply.has_bound_reasoning() {
            return;
        }
        let Some(plan) = self.plan_tail() else {
            return;
        };
        if self.written_plan_is(&plan) {
            return;
        }
        self.persist(session).await;
        append_to_tail(&mut session.messages, plan.clone());
        *self.written_plan.lock().unwrap_or_else(|e| e.into_inner()) = Some(plan);
    }

    /// What every request in this conversation opens with, as one number: the
    /// system prompt and the tools the next request will carry. See
    /// [`Session::note_prefix`].
    ///
    /// The tools as a set, because Anthropic compares them that way and order
    /// alone changes nothing it checks.
    async fn prefix_fingerprint(&self, session: &Session) -> u64 {
        use std::hash::{Hash, Hasher};
        // As `build_request` decides it, so the tools are the ones it sends.
        if let Ok(caps) = self.provider.capabilities(&session.model).await {
            self.settle_deferral(self.working_window(caps.context_length));
        }
        let mut tools: Vec<String> = self
            .request_tools(&session.messages)
            .iter()
            .map(|tool| serde_json::to_string(tool).unwrap_or_else(|_| tool.name.clone()))
            .collect();
        tools.sort();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.config.system_prompt.hash(&mut hasher);
        tools.hash(&mut hasher);
        hasher.finish()
    }

    /// Lets go of the history's signatures when what the conversation opens
    /// with has changed since the last request. Before every request.
    async fn check_prefix(&self, session: &mut Session) {
        let fingerprint = self.prefix_fingerprint(session).await;
        let unbound = session.note_prefix(fingerprint);
        if unbound > 0 {
            info!(
                unbound,
                "the system prompt or tools changed; replaying no earlier signed reasoning"
            );
        }
    }

    /// Writes down what a failed reply had already shown, marked as cut off.
    ///
    /// The person read it, so the model should know it said it, and the
    /// transcript should hold what was on screen. And the history then ends
    /// on the model's turn rather than the person's, so the next message
    /// isn't a second user message in a row.
    async fn keep_cut_off(&self, session: &mut Session, error: &AgentError) {
        let Some(mut message) = self
            .cut_off
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        message.content.push(ContentBlock::text(format!(
            "[This answer was cut off here: {error}]"
        )));
        session.push(message);
        self.persist(session).await;
    }

    /// Executes every tool call in an assistant message and returns the results
    /// in call order.
    ///
    /// In the order the message gives them. A run of read-only calls side by
    /// side runs concurrently, since a model that asks for six files at once
    /// should not wait six round trips, up to [`MAX_CONCURRENT_CALLS`] at a
    /// time. Anything with a side effect runs alone, after everything listed
    /// before it and before everything listed after. So `edit_file a.rs` then
    /// `read_file a.rs` reads the edit, which is what a model that wrote them
    /// in that order meant; running every read first handed it the file as it
    /// was, and it took that as its edit having failed, or as proof of one
    /// that hadn't happened yet.
    async fn run_tool_calls(
        &self,
        assistant: &Message,
        budget: OutputBudget,
        cut_off: bool,
        ui: &mpsc::Sender<UiEvent>,
        background: &Arc<Pending>,
        spent: &Arc<std::sync::Mutex<Spend>>,
    ) -> RoundResults {
        let calls: Vec<ToolCall> = assistant
            .tool_uses()
            .map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone()))
            .collect();

        for (id, name, input) in &calls {
            let tool = self.registry.get(name);
            let preview = tool
                .as_ref()
                .map(|t| t.preview(input))
                .unwrap_or_else(|| format!("{name} {input}"));
            let view = tool.and_then(|t| t.view(id, input));
            let _ = ui
                .send(UiEvent::ToolCallStarted {
                    id: id.clone(),
                    name: name.clone(),
                    preview,
                    view,
                })
                .await;
        }

        let mut results: Vec<(String, ContentBlock)> = Vec::new();
        let mut anonymous = std::collections::HashSet::new();

        for wave in self.waves(calls) {
            let mut pending = futures::stream::iter(wave.into_iter().map(|(id, name, input)| {
                let ctx = self.context_for(&id, budget, ui, background, spent);
                async move {
                    let outcome = self.execute_one(&name, input, cut_off, &ctx).await;
                    (id, outcome)
                }
            }))
            .buffer_unordered(MAX_CONCURRENT_CALLS);
            while let Some((id, outcome)) = pending.next().await {
                let (block, describes_the_call) = self.report(&id, outcome, ui).await;
                if !describes_the_call {
                    anonymous.insert(id.clone());
                }
                results.push((id, block));
            }
        }

        // Restore the model's original call order: some providers reject
        // results that arrive out of sequence, and it reads better in the log.
        let order: Vec<&str> = assistant.tool_uses().map(|(id, _, _)| id).collect();
        let mut ordered = Vec::with_capacity(results.len());
        for id in order {
            if let Some(pos) = results.iter().position(|(rid, _)| rid == id) {
                ordered.push(results.remove(pos).1);
            }
        }
        ordered.extend(results.into_iter().map(|(_, block)| block));
        RoundResults {
            blocks: ordered,
            anonymous,
        }
    }

    /// The nudge a turn that is about to finish still owes, if any, marking it
    /// sent.
    ///
    /// Verify first, then the plan: checking the work can change what the
    /// plan should say, and a turn asked to close its list and then told to go
    /// and run something would have closed it one round too early.
    ///
    /// The verify nudge names the plan's own checks when it has some: "run
    /// `cargo test -p parser`" is something a small model does, where "run the
    /// project's tests" is something it has to work out first, and sometimes
    /// works out wrong. Owed when nothing has run since the last write, or when
    /// something has but not what the plan said would prove the step — and
    /// only in a turn that changed files, for the reason `started_with` gives.
    fn owed_nudge(
        &self,
        unverified: bool,
        ran: &[String],
        wrote_this_turn: bool,
        failed_check: Option<&(String, i32)>,
        nudged: &mut bool,
        plan_nudged: &mut bool,
    ) -> Option<String> {
        // A planning turn has written nothing to verify and has no steps to
        // close: the steps are the proposal. What it can owe is the plan.
        if self.planning {
            if !*plan_nudged && self.plan.as_ref().is_some_and(|b| b.steps().is_empty()) {
                *plan_nudged = true;
                info!("asking a planning turn for the plan it described");
                return Some(PLANNING_NUDGE.to_string());
            }
            return None;
        }
        if !*nudged && self.config.verify_changes {
            let unrun = match &self.plan {
                Some(board) if wrote_this_turn => board.unrun_checks(ran),
                _ => Vec::new(),
            };
            if unverified || !unrun.is_empty() {
                *nudged = true;
                info!(
                    checks = unrun.len(),
                    "asking the model to check work it has not verified"
                );
                return Some(if unrun.is_empty() {
                    VERIFY_NUDGE.to_string()
                } else {
                    checks_nudge(&unrun)
                });
            }
        }
        // Shares the verify nudge's once: both say the work isn't checked,
        // and a model told so twice in one turn is being argued with.
        if !*nudged && self.config.verify_changes && wrote_this_turn {
            if let Some((command, code)) = failed_check {
                *nudged = true;
                info!(%command, code, "asking the model about the check that failed");
                return Some(failed_check_nudge(command, *code));
            }
        }
        if !*plan_nudged && self.plan.as_ref().is_some_and(|b| b.unfinished()) {
            *plan_nudged = true;
            info!("asking the model to close the steps it left open");
            return Some(PLAN_NUDGE.to_string());
        }
        None
    }

    /// The tool this turn offers that ends it, if there is one. See
    /// [`taurus_tools::Tool::ends_turn`].
    fn ending_tool(&self) -> Option<String> {
        self.offered_tools()
            .into_iter()
            .map(|def| def.name)
            .find(|name| self.registry.get(name).is_some_and(|t| t.ends_turn()))
    }

    /// Whether this round made a successful call to a tool that ends the
    /// turn. See [`taurus_tools::Tool::ends_turn`].
    fn ended_by_a_tool(&self, assistant: &Message, results: &[ContentBlock]) -> bool {
        assistant.tool_uses().any(|(id, name, _)| {
            self.registry.get(name).is_some_and(|t| t.ends_turn())
                && results.iter().any(|block| {
                    matches!(
                        block,
                        ContentBlock::ToolResult { tool_use_id, is_error: false, .. }
                            if tool_use_id == id
                    )
                })
        })
    }

    /// Whether a call may run alongside the calls listed next to it. See
    /// [`Self::run_tool_calls`].
    fn runs_concurrently(&self, name: &str, input: &serde_json::Value) -> bool {
        self.registry
            .get(name)
            .is_some_and(|t| t.runs_concurrently(input))
    }

    /// A round's calls, in the order they run: each run of calls that may go
    /// side by side is one wave, and every other call is a wave of its own.
    fn waves(&self, calls: Vec<ToolCall>) -> Vec<Vec<ToolCall>> {
        let mut waves: Vec<Vec<ToolCall>> = Vec::new();
        let mut joining = false;
        for call in calls {
            let together = self.runs_concurrently(&call.1, &call.2);
            match waves.last_mut() {
                Some(wave) if together && joining => wave.push(call),
                _ => waves.push(vec![call]),
            }
            joining = together;
        }
        waves
    }

    /// Whether this round ran something that checks the project — a build, a
    /// test run, a script — and then wrote nothing after it.
    ///
    /// Keyed off a declaration on the tool rather than a list of names here,
    /// which would quietly fall behind the registry. `Tool::checks_work`
    /// follows the sweep's question by default and parts from it for
    /// `check_command`, where the run being read finished after the turn that
    /// started it.
    ///
    /// A walk rather than a pair of `any`s: a check is the model asking the
    /// project a question, and a tool that names the file it is about to write
    /// is the model changing its answer. The later of the two decides, exactly
    /// as it would across two rounds. Later means in the order the message
    /// gives them, which is the order they run: see [`Self::run_tool_calls`].
    ///
    /// Which leaves out one case on purpose. A command that both checks and
    /// works — a `make` that builds and formats, a test run that updates its
    /// own snapshots — clears the debt here, because there is nothing in a
    /// shell command to tell the two apart and the alternative is what this
    /// replaced: the harness telling a model that just ran the tests that it
    /// has not run anything. A wrong nudge costs a round trip and says
    /// something false; a missed one leaves a backstop unused, with the system
    /// prompt still asking for the same thing.
    /// Whether this round's calls wrote anything, and the commands it ran after
    /// its last write, in the order they would run.
    ///
    /// In the order the calls ran, for the reason
    /// `checked_with_nothing_written_after` gives: a check that ran before the
    /// edit it was meant to prove didn't prove it.
    fn commands_after_last_write(&self, assistant: &Message) -> (bool, Vec<String>) {
        let mut wrote = false;
        let mut commands = Vec::new();
        for (_, name, input) in assistant.tool_uses() {
            let Some(tool) = self.registry.get(name) else {
                continue;
            };
            if tool.checks_work() {
                if let Some(command) = input.get("command").and_then(|c| c.as_str()) {
                    commands.push(command.to_string());
                }
            } else if tool.changes_files(input) {
                wrote = true;
                commands.clear();
            }
        }
        (wrote, commands)
    }

    /// How this round leaves the last check: `Some(Some(..))` when the last
    /// thing it did was a check that exited non-zero, `Some(None)` when it was
    /// a check that passed or a write, and `None` when it did neither, so the
    /// state from earlier rounds stands.
    ///
    /// Only exit codes count. A command started in the background, or one that
    /// timed out, says nothing about whether the work is right yet.
    fn last_check_outcome(
        &self,
        assistant: &Message,
        results: &[ContentBlock],
    ) -> Option<Option<(String, i32)>> {
        let mut outcome = None;
        for (id, name, input) in assistant.tool_uses() {
            let Some(tool) = self.registry.get(name) else {
                continue;
            };
            if tool.checks_work() {
                let Some(command) = input.get("command").and_then(|c| c.as_str()) else {
                    continue;
                };
                let code = results.iter().find_map(|block| match block {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        is_error: false,
                        content,
                    } if tool_use_id == id => exit_code(&content.to_text()),
                    _ => None,
                });
                match code {
                    Some(0) => outcome = Some(None),
                    Some(code) => outcome = Some(Some((command.to_string(), code))),
                    None => {}
                }
            } else if tool.changes_files(input) {
                outcome = Some(None);
            }
        }
        outcome
    }

    fn checked_with_nothing_written_after(&self, assistant: &Message) -> bool {
        let mut checked = false;
        for (_, name, input) in assistant.tool_uses() {
            let Some(tool) = self.registry.get(name) else {
                continue;
            };
            if tool.checks_work() {
                checked = true;
            } else if tool.changes_files(input) {
                checked = false;
            }
        }
        checked
    }

    /// Tokens the conversation may hold once the reply reserve, the system
    /// prompt and the tools are paid for: the same `budget - overhead`
    /// compaction keeps the messages within. `None` when the window can't be
    /// had.
    async fn room_tokens(&self, session: &Session) -> Option<u32> {
        let caps = self.provider.capabilities(&session.model).await.ok()?;
        let window = self.working_window(caps.context_length);
        Some(
            window
                .saturating_sub(self.reply_reserve(window))
                .saturating_sub(self.request_overhead(&session.messages)),
        )
    }

    /// What each tool answer this round may come to. See [`OutputBudget`].
    ///
    /// Bounded by the room left as well as the window: without it a small
    /// window's read was sized against all of the window, when half of it
    /// was already spent before the first message.
    async fn tool_budget(&self, session: &Session) -> OutputBudget {
        // Once per round rather than per call, and cached by every adapter, so
        // after the first turn this is a map lookup. A window that cannot be
        // had leaves the budget unknown, where every cap is the constant it was
        // before any of this — a failed lookup must not silently shrink what
        // tools may answer with.
        let Ok(caps) = self.provider.capabilities(&session.model).await else {
            return OutputBudget::unknown();
        };
        let budget = OutputBudget::for_window(self.working_window(caps.context_length));
        match self.room_tokens(session).await {
            Some(room) => budget.with_room(room),
            None => budget,
        }
    }

    /// This turn's tool context, bound to one call so anything it reports lands
    /// on that call's card rather than loose in the transcript.
    fn context_for(
        &self,
        id: &str,
        budget: OutputBudget,
        ui: &mpsc::Sender<UiEvent>,
        pending: &Arc<Pending>,
        spent: &Arc<std::sync::Mutex<Spend>>,
    ) -> ToolContext {
        self.tools
            .clone()
            .with_pending(pending.clone())
            .with_spent(spent.clone())
            .with_progress(Arc::new(CallProgress {
                id: id.to_string(),
                ui: ui.clone(),
            }))
            .with_call_id(id)
            .with_budget(budget)
    }

    async fn execute_one(
        &self,
        name: &str,
        input: serde_json::Value,
        cut_off: bool,
        ctx: &ToolContext,
    ) -> taurus_tools::ToolResult {
        // A reply that hit its output limit while a call was being written
        // leaves that call's input unparsed, and nothing in it is the call the
        // model meant. Run, it failed on the schema, and the model, never told
        // why, wrote the same oversized call again until the stall detector
        // ended the turn.
        if cut_off && input.is_null() {
            return Err(ToolError::InvalidInput(CUT_OFF_CALL.into()));
        }
        // The prompted fallback surfaces syntax failures under this name. A
        // bare "no such tool" would send the model looking for a different
        // tool instead of fixing its formatting.
        if name == MALFORMED_TOOL {
            return Err(ToolError::InvalidInput(
                "That tool call could not be parsed. Emit exactly one JSON object between \
                 <tool_call> and </tool_call>, of the form {\"name\": ..., \"input\": {...}}."
                    .into(),
            ));
        }
        let span = crate::telemetry::tool_span(name, ctx.call_id.as_deref().unwrap_or("unknown"));
        let result = self
            .registry
            .execute(name, input, ctx)
            .instrument(span.clone())
            .await;
        if let Err(error) = &result {
            crate::telemetry::record_error(&span, error.kind());
        }
        result
    }

    /// Renders one call's outcome for the model, and says whether a failure
    /// named the call it came from — which is what lets the stall detector tell
    /// a repeated call from a repeated *kind* of failure. Always true for a
    /// call that succeeded, which the detector never looks at.
    async fn report(
        &self,
        id: &str,
        outcome: taurus_tools::ToolResult,
        ui: &mpsc::Sender<UiEvent>,
    ) -> (ContentBlock, bool) {
        match outcome {
            Ok(output) => {
                let _ = ui
                    .send(UiEvent::ToolCallFinished {
                        id: id.to_string(),
                        ok: true,
                        output: truncate_for_ui(&output.to_text()),
                        // Full size, not truncated: an image is not text with a
                        // tail to cut off, and half of a PNG is not half a
                        // picture. The size cap that keeps this bounded is
                        // applied where the result is produced — see
                        // `taurus_tools::registry`.
                        images: output
                            .images()
                            .map(|(mime_type, data)| ResultImage {
                                mime_type: mime_type.to_string(),
                                data: data.to_string(),
                            })
                            .collect(),
                    })
                    .await;
                (ContentBlock::tool_result(id, output), true)
            }
            Err(error) => {
                let message = error.to_model_message();
                let describes_the_call = error.describes_the_call();
                debug!(id, %error, "tool call failed");
                let _ = ui
                    .send(UiEvent::ToolCallFinished {
                        id: id.to_string(),
                        ok: false,
                        output: truncate_for_ui(&message),
                        images: Vec::new(),
                    })
                    .await;
                (ContentBlock::tool_error(id, message), describes_the_call)
            }
        }
    }

    /// What this turn holds back for the model's answer.
    ///
    /// A reserve rather than a fraction of the window used, because what has to
    /// fit beside the history is the reply, and the reply's size is a fact
    /// about the request rather than a fact about the window. A flat fraction
    /// gets this wrong at both ends: eighty percent of an 8k window leaves
    /// 1,600 tokens for a reply that is capped at 32,000, and eighty percent of
    /// a million leaves 200,000 tokens of history unusable to protect an answer
    /// that will not come close to needing them.
    /// The part of the model's window this turn works in. See
    /// [`AgentConfig::context_limit`].
    fn working_window(&self, model_window: u32) -> u32 {
        working_window(model_window, self.config.context_limit)
    }

    /// What the recent messages kept verbatim cost, calibrated: the part of
    /// the history summarizing cannot touch. `keep_tokens` is uncalibrated,
    /// like every bound [`split_for_compaction`] is given.
    fn tail_tokens(&self, session: &Session, window: u32, keep_tokens: u32) -> u32 {
        let (drop_count, _) =
            split_for_compaction(&session.messages, self.kept_messages(window), keep_tokens);
        session.calibrated(
            session.messages[drop_count..]
                .iter()
                .map(crate::session::estimate_message)
                .sum(),
        )
    }

    /// The most recent messages summarizing keeps verbatim, on `window`.
    ///
    /// [`AgentConfig::keep_recent_messages`] for every [`KEPT_PER_WINDOW`] of
    /// window. The tokens are the real bound (half the budget; see
    /// [`split_for_compaction`]), and the count is only a ceiling under them,
    /// but a fixed ceiling of eight bound first on every large window: a
    /// 262,144-token conversation summarized down to its last four exchanges,
    /// a few thousand tokens out of the 115,000 it was allowed to keep.
    fn kept_messages(&self, window: u32) -> usize {
        let units = (window / KEPT_PER_WINDOW).max(1) as usize;
        self.config.keep_recent_messages.saturating_mul(units)
    }

    fn reply_reserve(&self, window: u32) -> u32 {
        let wanted = self.config.max_tokens.unwrap_or(DEFAULT_REPLY_RESERVE);
        let floor = (window as f32 * MIN_RESERVE_SHARE) as u32;
        let ceiling = (window as f32 * MAX_RESERVE_SHARE) as u32;
        wanted.clamp(floor.min(ceiling), ceiling)
    }

    /// Makes room in the context window when it fills up.
    ///
    /// Local models often have 8k windows, so this is load-bearing rather than
    /// a long-session nicety. It works in two tiers, cheapest first:
    ///
    /// 1. Shorten old and superseded tool output. Free — no model call — and
    ///    it usually recovers the most, because tool output is most of what a
    ///    working session holds.
    /// 2. Summarize the older half of the conversation. Costs a request and
    ///    loses detail, so it only runs if step one did not get under budget.
    ///
    /// A failed summarization is not fatal: the turn proceeds uncompacted and
    /// the provider reports the overflow if there is one. That report comes
    /// back here once, with `shrink` set to how far the estimate was out.
    async fn compact_if_needed(
        &self,
        session: &mut Session,
        ui: &mpsc::Sender<UiEvent>,
        summarizing: Summarizing,
        relay: &mut crate::relay::Relay,
        spent: &mut TokenUsage,
        shrink: f32,
    ) -> Summarizing {
        let relaying = self.config.context_strategy == crate::relay::ContextStrategy::Relay;
        let Ok(caps) = self.provider.capabilities(&session.model).await else {
            return summarizing;
        };
        let window = self.working_window(caps.context_length);
        self.settle_deferral(window);
        // `shrink` is below one only when a request that was estimated to fit
        // didn't: the budget is cut by how far out the estimate was.
        let budget = (window.saturating_sub(self.reply_reserve(window)) as f32 * shrink) as u32;
        // The messages are the part of the prompt that can be shrunk, and they
        // used to be the whole of what was measured — so the system prompt, the
        // tool schemas, and the plan rode along uncounted, and the threshold
        // was quietly paying for them. It cannot: what they cost is a fact
        // about how much configuration a workspace has, and the headroom is a
        // fraction of a window.
        let overhead = self.request_overhead(&session.messages);
        let used = session
            .calibrated(session.estimated_tokens())
            .saturating_add(overhead);
        let _ = ui
            .send(UiEvent::ContextUsed {
                used,
                window,
                budget,
            })
            .await;
        if used < budget {
            // A leg can end before the window is full, when the model is
            // already showing what a full one does to it. See
            // `Relay::due_early`.
            if relaying && relay.due_early(used, budget) {
                info!(
                    used,
                    budget,
                    symptoms = relay.symptoms,
                    "handing over early"
                );
                self.persist(session).await;
                self.hand_over(session, ui, relay, spent, budget).await;
            }
            return summarizing;
        }

        // Written down before anything is taken out. A round that ended
        // without tool calls and went on (a delegate's report, a nudge) left
        // its messages unwritten, and a compaction that dropped them would
        // put the transcript's numbering and the session's out of step: the
        // next write started from the summary, as if it were the transcript.
        self.persist(session).await;

        // Before anything is trimmed or summarized, because neither touches
        // this: if what a request carries besides its messages already fills
        // the window, an empty conversation would not fit either. Nothing else
        // in the harness would ever have said so — the turn simply summarized
        // on every iteration and failed anyway.
        if overhead >= budget {
            if summarizing == Summarizing::Failed {
                return summarizing;
            }
            warn!(
                overhead,
                budget, "the prompt's fixed part does not fit the window"
            );
            let _ = ui
                .send(UiEvent::Error {
                    message: if window < caps.context_length {
                        format!(
                            "The system prompt and tool definitions come to about {overhead} \
                             tokens, which is already more than the {budget} usable of the \
                             {window}-token working context set in Settings → Behavior (this \
                             model holds {}). Summarizing cannot help — nothing here is a \
                             message. Raise the working context, or turn off some tools.",
                            caps.context_length
                        )
                    } else {
                        format!(
                            "The system prompt and tool definitions come to about {overhead} \
                             tokens, which is already more than this model's usable context \
                             ({budget} of a {window} window). Summarizing cannot help — nothing \
                             here is a message. Use a model with a larger window, give this \
                             provider's model its real `context_length` if it has one, or turn \
                             off some tools."
                        )
                    },
                })
                .await;
            return Summarizing::Failed;
        }

        // See `Agent::is_read`.
        let repeats_supersede = |name: &str| self.is_read(name);
        // The same boundary the summarizer will use, so the two passes cannot
        // disagree about which messages are the recent ones.
        // Half the budget, in the units `split_for_compaction` counts in: the
        // messages' own uncalibrated estimates, the same as the trim target
        // below. Handed the calibrated half, it kept a tail that much larger
        // than meant on a code-heavy session, which then failed the tail check
        // as too large on its own, or fit by a sliver and was summarized again
        // every round.
        //
        // Half of what the messages may hold, not half the budget: the system
        // prompt and the tools are paid for first. On a large window that's a
        // rounding error; at 8k they come to about half the budget, and a tail
        // of half the budget then could not fit beside them however well the
        // head was summarized — the turn ended saying so. By here `overhead`
        // is under `budget`, or the check above returned.
        let keep_tokens =
            ((budget.saturating_sub(overhead) / 2) as f32 / session.calibration()) as u32;
        let (_, kept) =
            split_for_compaction(&session.messages, self.kept_messages(window), keep_tokens);
        // Down to a low-water mark rather than to the budget: each cut edits
        // an old message and costs the cached prefix from there on, so a trim
        // that freed just enough would be followed by another next round.
        // In the messages' own uncalibrated units, since that is what the
        // estimate it stops on is kept in.
        let low_water = (budget as f32 * TRIM_LOW_WATER) as u32;
        let target =
            (low_water.saturating_sub(overhead) as f32 / session.calibration()).max(1.0) as u32;
        // In a block of its own: the rules borrow closures that aren't `Send`,
        // and this function goes on to await.
        let trimmed = {
            let writes_to = |name: &str, input: &serde_json::Value| {
                self.registry
                    .get(name)
                    .map(|tool| tool.touches(input))
                    .unwrap_or_default()
            };
            let rules = TrimRules {
                repeats_supersede: &repeats_supersede,
                writes_to: &writes_to,
            };
            let mut trimmed = session.trim_toward(kept, &rules, target);
            // The pass above leaves the recent tail alone, and summarizing
            // cannot reach it either — so a tail that is over budget on its own
            // was a dead end. It is also the ordinary shape of a first turn
            // that reads a lot: three reads of one large file are eight
            // messages, every one of them recent, and nothing in the turn was
            // old enough to cut. Here the tail gives way too, down to the one
            // exchange the model is in the middle of.
            if session
                .calibrated(session.estimated_tokens())
                .saturating_add(overhead)
                >= budget
                && self
                    .tail_tokens(session, window, keep_tokens)
                    .saturating_add(overhead)
                    >= budget
            {
                let deeper = session.trim_toward(crate::session::MIN_KEEP, &rules, target);
                trimmed.results += deeper.results;
                trimmed.tokens_saved += deeper.tokens_saved;
            }
            trimmed
        };
        if !trimmed.is_empty() {
            info!(
                results = trimmed.results,
                tokens_saved = trimmed.tokens_saved,
                "trimmed older tool output"
            );
            let _ = ui
                .send(UiEvent::ContextTrimmed {
                    results: trimmed.results,
                    tokens_saved: trimmed.tokens_saved,
                })
                .await;
        }
        // Free and cannot fail, so it runs however the summarizing went: what
        // one round trims is what the next round does not have to hold.
        if session
            .calibrated(session.estimated_tokens())
            .saturating_add(overhead)
            < budget
        {
            return summarizing;
        }

        // When the newest round's own results are what won't fit, cut them to
        // the room the rest leaves and tell the model to ask for less. Nothing
        // below can: summarizing and handing over both keep the latest round
        // whole, and with nothing older to work on they don't run at all — the
        // usual shape of this, one early read on a small window. Sent whole,
        // it's a request the backend refuses and the turn ends on. See
        // `Session::fit_latest_results`.
        let tail = self.tail_tokens(session, window, keep_tokens);
        if tail.saturating_add(overhead) >= budget {
            let latest = session.messages.last().map_or(0, |m| {
                session.calibrated(crate::session::estimate_message(m))
            });
            let rest = tail.saturating_sub(latest);
            // A twentieth short of the edge, for the estimate's own error.
            let room = budget.saturating_sub(overhead).saturating_sub(rest);
            let cut = session.fit_latest_results(room - room / 20);
            if !cut.is_empty() {
                info!(
                    results = cut.results,
                    tokens_saved = cut.tokens_saved,
                    "cut this round's results to fit the window"
                );
                let _ = ui
                    .send(UiEvent::ContextTrimmed {
                        results: cut.results,
                        tokens_saved: cut.tokens_saved,
                    })
                    .await;
                if session
                    .calibrated(session.estimated_tokens())
                    .saturating_add(overhead)
                    < budget
                {
                    return summarizing;
                }
            }
        }

        // A handover can't fail the way a summary can: the parts of the brief
        // the harness writes don't need a model, and the tail the size check
        // below protects is dropped rather than kept.
        if relaying {
            self.hand_over(session, ui, relay, spent, budget).await;
            return summarizing;
        }

        if summarizing == Summarizing::Failed {
            return summarizing;
        }

        let (drop_count, kept) =
            split_for_compaction(&session.messages, self.kept_messages(window), keep_tokens);
        if drop_count == 0 {
            return summarizing;
        }

        // Summarizing replaces the head with a paragraph; it cannot touch the
        // tail. If the tail alone will not fit, the request will not fit
        // however good the summary is — so say so once rather than spending a
        // request per iteration proving it. By here the tail's older tool
        // output has already been shortened, so what is left is the latest
        // exchange itself, or messages that are not tool output at all.
        let tail = self.tail_tokens(session, window, keep_tokens);
        if tail.saturating_add(overhead) >= budget {
            warn!(
                tail,
                overhead, budget, "what cannot be summarized is already over budget"
            );
            let _ = ui
                .send(UiEvent::Error {
                    message: format!(
                        "The {kept} most recent messages come to about {tail} tokens even with \
                         this turn's older tool output shortened, which with the system prompt \
                         and tools leaves no room in this model's window. Summarizing the \
                         earlier ones cannot make room — the latest result is very large on \
                         its own, a whole file or a long command's output. {way_out}",
                        way_out = if window < caps.context_length {
                            "A smaller read, or a larger working context in Settings → \
                             Behavior, is what gets past this."
                        } else {
                            "A smaller read, or a model with a bigger window, is what gets past \
                             this."
                        }
                    ),
                })
                .await;
            return Summarizing::Failed;
        }

        info!(drop_count, "compacting session history");
        // Gathered from everything being replaced, not only the part the
        // summarizer is shown: these cost no request, so nothing about the
        // window limits them.
        let replaced = &session.messages[..drop_count];
        let changed_by_turn = match &self.tools.checkpoints {
            Some(recorder) => recorder.changed_paths().await,
            None => Vec::new(),
        };
        let trail = crate::trail::FileTrail::gather(
            replaced,
            &crate::trail::Judge {
                reads: &|name| self.is_read(name),
                writes: &|name| {
                    self.registry
                        .get(name)
                        .is_some_and(|tool| tool.effect() == Effect::Write)
                },
                is_file: &|path| self.tools.workspace.join(path).is_file(),
            },
            &changed_by_turn,
        );
        let request = crate::trail::request_section(relay.request.as_deref(), replaced);
        let updating = crate::trail::updates_a_summary(replaced);
        let older = fits_to_summarize(session, replaced, budget.saturating_sub(overhead));
        let mut asked = TokenUsage::default();
        let summary = self
            .summarize(&session.model, &session.id, older, updating, &mut asked)
            .await;
        // Billed whether or not it worked, so counted either way. It used to be
        // counted never: the summary is not in the transcript, and neither was
        // what it cost.
        session.add_usage(self.provider.id(), &session.model.clone(), asked);
        spent.add(&asked);
        let summary = match summary {
            Ok(summary) => summary,
            // Stop is what the person asked for, not a failure to report. The
            // history is untouched and the turn ends at its next check.
            Err(_) if self.tools.cancel.is_cancelled() => return Summarizing::Failed,
            Err(reason) => {
                warn!(%reason, "compaction failed; continuing with full history");
                // Said out loud, and with the provider's own words in it. This
                // used to be a log line nobody reads, so a gateway answering
                // the summarizer with a 404 looked like the context quietly
                // filling up — the one symptom, and none of the cause.
                let _ = ui
                    .send(UiEvent::Error {
                        message: format!(
                            "The earlier conversation could not be summarized, so this turn \
                             carries its full history and may not fit: {reason}. Not tried again \
                             this turn."
                        ),
                    })
                    .await;
                return Summarizing::Failed;
            }
        };

        session.summarize_front(
            drop_count,
            Message::user(format!(
                "{}\n\n{request}{summary}{}",
                crate::trail::SUMMARY_PREFIX,
                trail.render()
            )),
        );

        let _ = ui
            .send(UiEvent::Compacted {
                messages_removed: drop_count,
            })
            .await;
        Summarizing::Allowed
    }

    /// What the next request will carry besides its messages.
    ///
    /// Estimated directly from the two things that make up nearly all of it,
    /// rather than taken as the leftover when the message estimate is
    /// subtracted from what the provider charged. That leftover is the more
    /// accurate number for the fixed part *plus* however wrong the estimator
    /// was about the messages, and those two cannot be separated again
    /// afterwards. Keeping them apart is what lets
    /// [`Session::calibration`] correct the half that is actually wrong. See
    /// [`crate::session::Measured`].
    ///
    /// Over the tools this request will really send, not every registered one:
    /// a sub-agent is given a handful, and charging it for the whole registry
    /// would have it summarizing against a window it was never spending.
    ///
    /// And over the tools `messages` has loaded: a deferred tool costs nothing
    /// until it is. See [`crate::deferred`].
    ///
    /// The prices are memoized, because they are asked on every iteration and
    /// nothing they read changes within a turn — the system prompt is fixed at
    /// construction and the registry is not edited while a turn runs — while
    /// `definitions()` clones every schema to answer. Which of them are summed
    /// is worked out per call, since a load changes that mid-turn.
    fn request_overhead(&self, messages: &[Message]) -> u32 {
        let (system, tools) = self.overhead.get_or_init(|| {
            let system = crate::session::estimate_tokens(&self.config.system_prompt);
            let tools = self
                .offered_tools()
                .iter()
                .map(|def| (def.name.clone(), crate::deferred::definition_cost(def)))
                .collect();
            (system, tools)
        });
        let withheld = self.withheld(messages);
        let tools: u32 = tools
            .iter()
            .filter(|(name, _)| !withheld.contains(*name))
            .map(|(_, cost)| cost)
            .sum();
        system.saturating_add(tools)
    }

    /// Decides, once, which deferrable tools wait to be loaded. Called with
    /// the window wherever one is first known, before anything is sent or
    /// priced. An agent that never learns its window defers nothing.
    fn settle_deferral(&self, window: u32) {
        self.deferred.get_or_init(|| {
            if self.registry.get(crate::deferred::LOAD_TOOLS).is_none() {
                return BTreeSet::new();
            }
            let tools = crate::deferred::decide(&self.registry, self.config.defer_tools, window);
            if tools.is_empty() {
                return BTreeSet::new();
            }
            let cost: u32 = tools.values().sum();
            info!(
                tools = tools.len(),
                tokens = cost,
                window,
                "offering tools by name until they're loaded"
            );
            tools.into_keys().collect()
        });
    }

    /// The tools left out of a request over `messages`: the deferred ones it
    /// hasn't loaded, or `load_tools` itself when nothing is deferred.
    fn withheld(&self, messages: &[Message]) -> BTreeSet<String> {
        match self.deferred.get().filter(|d| !d.is_empty()) {
            Some(deferred) => {
                let loaded = crate::deferred::loaded(messages, deferred);
                deferred.difference(&loaded).cloned().collect()
            }
            None => BTreeSet::from([crate::deferred::LOAD_TOOLS.to_string()]),
        }
    }

    /// Whether a repeat of this tool asks the same question twice.
    ///
    /// Only a read-only tool does: a repeat of anything else is the model
    /// watching the world change, and the two results are both worth keeping.
    /// An unregistered name — an MCP server that went away, a transcript from
    /// another build — reads as unsafe.
    fn is_read(&self, name: &str) -> bool {
        self.registry
            .get(name)
            .is_some_and(|tool| tool.effect() == Effect::Read)
    }

    /// Replaces the whole history with a brief, and starts the next leg.
    ///
    /// The notes are the only part that costs a request, and the only part
    /// that can fail. When they do, the brief says so and goes out anyway:
    /// everything else in it is exact.
    async fn hand_over(
        &self,
        session: &mut Session,
        ui: &mpsc::Sender<UiEvent>,
        relay: &mut crate::relay::Relay,
        spent: &mut TokenUsage,
        budget: u32,
    ) {
        let messages = session.messages.clone();
        // The leg this starts. The turn's first leg is leg 1.
        let leg = relay.handovers + 2;
        info!(
            leg,
            messages = messages.len(),
            "handing the turn to a fresh context"
        );
        // Asked over what fits, for the reason the summary is: a handover is
        // due exactly when the history no longer fits one request, and the
        // notes were asked over all of it. Failing, they cost two requests
        // and the leg went out without them.
        //
        // `budget` is the one compaction just measured against, so after a
        // request that overflowed it is already cut by how far the estimate
        // was out. Sized from the whole window instead, the notes were asked
        // over the history that had just failed to fit, and overflowed too.
        let room = budget.saturating_sub(self.request_overhead(&session.messages));
        let asked_over = fits_to_summarize(session, &messages, room);
        let mut asked = TokenUsage::default();
        let notes = self
            .ask_for_json(
                &session.model,
                &session.id,
                asked_over,
                Ask {
                    system: crate::relay::NOTES_SYSTEM,
                    instruction: "Write those notes now, as described above.",
                    schema: crate::relay::notes_schema(),
                },
                &mut asked,
            )
            .await
            .and_then(|text| {
                crate::relay::parse_notes(&text).ok_or_else(|| "the model returned nothing".into())
            });
        session.add_usage(self.provider.id(), &session.model.clone(), asked);
        spent.add(&asked);
        // Stop while the notes were being written: a handover swaps the whole
        // history for a brief, which nobody asked for any more.
        if self.tools.cancel.is_cancelled() {
            return;
        }
        if let Err(reason) = &notes {
            warn!(%reason, "handover notes could not be written; handing over without them");
        }
        let wrote_notes = notes.is_ok();

        relay.collect_commands(&messages);
        let files = match &self.tools.checkpoints {
            Some(recorder) => recorder.changed_paths().await,
            None => Vec::new(),
        };
        let brief = crate::relay::brief(&crate::relay::Baton {
            leg,
            request: relay.request.as_deref(),
            notes,
            files: &files,
            commands: &relay.commands,
            messages: &messages,
        });
        session.summarize_front(messages.len(), Message::user(brief));
        relay.start_leg();

        let _ = ui
            .send(UiEvent::Relayed {
                leg,
                messages_removed: messages.len(),
                notes: wrote_notes,
            })
            .await;
    }

    /// The older half of the conversation, in one paragraph, or why not.
    ///
    /// The reason comes back rather than being dropped because it is the only
    /// account of a request the user never sees listed: the summarizer's turn
    /// is not in the transcript, so a failure here has no other way to be read.
    async fn summarize(
        &self,
        model: &str,
        conversation: &str,
        messages: Vec<Message>,
        updating: bool,
        spent: &mut TokenUsage,
    ) -> Result<String, String> {
        let system = summary_instructions(updating);
        let text = self
            .ask_for_json(
                model,
                conversation,
                messages,
                Ask {
                    system: &system,
                    instruction: "Write that summary now, as described above.",
                    schema: summary_schema(),
                },
                spent,
            )
            .await?;
        if text.trim().is_empty() {
            return Err("the model returned an empty summary".into());
        }
        Ok(render_summary(&text))
    }

    /// One request outside the turn, over `messages`, with the answer shaped
    /// by `schema` where the backend can enforce one. What it cost, every
    /// attempt included, is added to `spent`.
    ///
    /// Asked first as a continuation of the turn: its own system prompt and
    /// tools, the history as the turn sent it, and the instructions in a user
    /// message at the end. That prefix is one the backend has already cached,
    /// so the history — nearly all of this request — is read back at about a
    /// tenth of the price rather than sent fresh. With a system prompt of its
    /// own and no tools, as this used to be asked, nothing matched and the
    /// whole history went at full price.
    ///
    /// Only for a model that calls tools natively. On the prompted path a
    /// schema cannot be enforced while tools ride along, and constrained
    /// decoding is what makes this answer parse on a small model at all.
    ///
    /// A model handed tools can answer with a call instead of the JSON, and a
    /// backend can refuse the shape of the request outright. Either way it is
    /// asked once more the old way, standalone and with no tools. Any other
    /// failure — a bad key, a gateway that is down — would fail the same way
    /// twice, and is passed on at once.
    async fn ask_for_json(
        &self,
        model: &str,
        conversation: &str,
        messages: Vec<Message>,
        ask: Ask<'_>,
        spent: &mut TokenUsage,
    ) -> Result<String, String> {
        let Ask {
            system,
            instruction,
            schema,
        } = ask;
        let messages = with_unique_tool_ids(messages);
        let caps = self.provider.capabilities(model).await.ok();
        if caps.is_some_and(|caps| caps.native_tools) {
            let mut history = if caps.is_some_and(|caps| caps.vision) {
                messages.clone()
            } else {
                without_images(&messages)
            };
            let volatile_tail = append_to_tail(
                &mut history,
                format!(
                    "{system}\n\n{instruction} Answer with the JSON object alone, and do not \
                     call any tools."
                ),
            );
            let request = ChatRequest {
                model: model.to_string(),
                system: Some(self.config.system_prompt.clone()).filter(|s| !s.trim().is_empty()),
                messages: history,
                tools: self.request_tools(&messages),
                temperature: self.config.temperature,
                response_schema: Some(schema.clone()),
                volatile_tail,
                cache_key: Some(conversation.to_string()),
                ..Default::default()
            };
            match self.ask(request, spent).await {
                Ok(text) if !text.trim().is_empty() => return Ok(text),
                Ok(_) => {
                    warn!("answered with a tool call instead of the JSON; asking without tools")
                }
                Err(Unanswered {
                    reason,
                    refused_shape: true,
                }) => {
                    warn!(%reason, "the request over the cached prefix was refused; asking without tools")
                }
                Err(Unanswered { reason, .. }) => return Err(reason),
            }
        }

        // No tools offered, so none in the history either, and no pictures
        // for a model that can't see them: this is the only path a
        // prompted-tools model has, and many of those are local and can't.
        let messages = if caps.is_none_or(|caps| caps.vision) {
            as_prose(&messages)
        } else {
            as_prose(&without_images(&messages))
        };
        let mut request = ChatRequest::new(model, messages).with_response_schema(schema);
        request.system = Some(system.into());
        request.messages.push(Message::user(instruction));
        self.ask(request, spent).await.map_err(|u| u.reason)
    }

    /// Runs one request to its end and answers its text.
    async fn ask(
        &self,
        request: ChatRequest,
        spent: &mut TokenUsage,
    ) -> Result<String, Unanswered> {
        // Retried on a transient failure, as a turn's own requests are. One
        // 429 or 529 here used to cost the turn its compaction outright: the
        // summary is "not tried again this turn", and the turn carried an
        // over-budget history for every round after. Nothing of this request
        // reaches the screen, so there is no half-shown answer to repeat.
        let mut attempt = 1;
        let (message, outcome) = loop {
            let (tx, mut rx) = mpsc::channel(64);
            let provider = self.provider.clone();
            let cancel = self.tools.cancel.clone();
            let sent = request.clone();
            let handle = tokio::spawn(async move { provider.stream(sent, tx, cancel).await });

            let mut acc = StreamAccumulator::new();
            while let Some(event) = rx.recv().await {
                acc.push(event);
            }
            let outcome = handle.await;
            let (message, usage, _) = acc.finish();
            spent.add(&usage);
            if let Ok(Err(error)) = &outcome {
                let asked = error.retry_after();
                if error.is_transient()
                    && attempt <= self.config.max_transient_retries
                    && asked.is_none_or(|wait| wait <= LONGEST_REQUESTED_WAIT)
                    && !self.tools.cancel.is_cancelled()
                {
                    info!(attempt, %error, "retrying a transient failure of a side request");
                    if self.backoff(attempt, asked).await {
                        attempt += 1;
                        continue;
                    }
                }
            }
            break (message, outcome);
        };
        match outcome {
            Err(e) => Err(Unanswered {
                reason: format!("the request could not be run: {e}"),
                refused_shape: false,
            }),
            Ok(Err(e)) => Err(Unanswered {
                refused_shape: matches!(e, taurus_provider::ProviderError::Api { status: 400, .. }),
                reason: e.to_string(),
            }),
            // Stop, and the partial text must not stand in for an answer: a
            // caller would replace history with it. The caller reads the token
            // to tell this from a failure worth reporting.
            Ok(Ok(StopReason::Canceled)) => Err(Unanswered {
                reason: "stopped before it finished".into(),
                refused_shape: false,
            }),
            // The same for half a JSON object, and asking again would only
            // reach the same limit.
            Ok(Ok(StopReason::MaxTokens)) => Err(Unanswered {
                reason: "the answer reached the model's token limit and was cut off".into(),
                refused_shape: false,
            }),
            // Not an answer however much it said before the call. Empty is what
            // `ask_for_json` already reads as "called a tool instead".
            Ok(Ok(_)) if message.has_tool_use() => Ok(String::new()),
            Ok(Ok(_)) => Ok(message.text()),
        }
    }
}

/// What a request outside the turn asks for: the instructions, which go in a
/// system prompt of their own when it is asked standalone, the line that asks
/// for the answer, and the shape the answer has to have.
struct Ask<'a> {
    system: &'a str,
    instruction: &'a str,
    schema: serde_json::Value,
}

/// Why a request outside the turn came back without an answer.
struct Unanswered {
    reason: String,
    /// The backend refused the request as sent, which a request of another
    /// shape may get past. Nothing else is worth asking twice.
    refused_shape: bool,
}

/// The shape a compaction summary has to have.
///
/// Four fields, all required, because the failure worth designing against is
/// not a summary that reads badly — it is one with a section missing.
/// `outstanding` is the section that matters and the first one a small model
/// drops, and a turn that resumes from a summary claiming nothing is left does
/// not ask again: it stops.
///
/// Flat and small on purpose. A schema is a constraint on sampling, so an
/// elaborate one spends the model's capacity on bookkeeping — which is the
/// capacity this exists to protect.
/// What the summarizer is told.
///
/// No `files` field, though there used to be one: which files were read and
/// changed is recorded exactly, by [`crate::trail`], and asking a model to
/// recall it was asking for the part every summarizer is measurably worst at.
///
/// Exact names are asked for because a paraphrased one is a dead end. "The
/// parse function" sends the next leg searching; `parse_header` in
/// `src/lex.rs` it can open.
///
/// A second summary summarizes the first along with what came after it, and
/// left to itself a model treats the old summary as one more message —
/// condensing it again, and dropping whichever outstanding item it read as
/// stale. Told it is updating, it carries forward what still holds.
fn summary_instructions(updating: bool) -> String {
    let mut text = String::from(
        "Summarize the conversation so far for your own future reference, as JSON matching the \
         schema. `goal` is what the user is trying to achieve, in one sentence. `decisions` is \
         what was settled and must not be reopened. `outstanding` is what is left to do — leave \
         it empty only if the work is genuinely finished. Keep file paths, function names, \
         commands and error messages exactly as written. The files read and changed are listed \
         separately, so don't list them. Drop pleasantries and superseded detail. Keep each \
         entry to a line.",
    );
    if updating {
        text.push_str(
            " The conversation opens with an earlier summary: carry forward everything in it \
             that still holds, especially what is outstanding, and let anything newer override \
             it.",
        );
    }
    text
}

fn summary_schema() -> serde_json::Value {
    let lines = serde_json::json!({ "type": "array", "items": { "type": "string" } });
    serde_json::json!({
        "type": "object",
        "properties": {
            "goal": { "type": "string" },
            "decisions": lines,
            "outstanding": lines,
        },
        "required": ["goal", "decisions", "outstanding"],
    })
}

/// Turns a structured summary back into the prose the next request carries.
///
/// The model reads a conversation, not a data structure, so the schema buys
/// the *completeness* and this buys back the readability.
///
/// Anything that is not the agreed shape is passed through untouched. A
/// backend that cannot enforce a schema answered in prose, and that prose is
/// the summary — the constraint is an improvement on this path and never a
/// requirement of it. See [`taurus_provider::ChatRequest::response_schema`].
fn render_summary(text: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(crate::relay::unfenced(text)) else {
        return text.to_string();
    };
    let Some(object) = parsed.as_object() else {
        return text.to_string();
    };
    let goal = object.get("goal").and_then(|v| v.as_str()).unwrap_or("");
    if goal.trim().is_empty() {
        // Whatever this is, it is not the shape that was asked for, and
        // rendering a half-filled one would put a confident empty summary in
        // front of the model. The raw text is at least what it meant to say.
        return text.to_string();
    }

    let section = |name: &str, heading: &str, empty: &str| {
        let items: Vec<&str> = object
            .get(name)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if items.is_empty() {
            return format!("\n\n{heading}\n{empty}");
        }
        let body = items
            .iter()
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("\n\n{heading}\n{body}")
    };

    let mut out = format!("Goal: {}", goal.trim());
    out.push_str(&section("decisions", "Settled:", "- Nothing recorded."));
    // Spelled out when empty rather than left out. An absent section reads as
    // "not mentioned", and this is the one section that must never be mistaken
    // for "nothing left to do".
    out.push_str(&section(
        "outstanding",
        "Still outstanding:",
        "- Nothing recorded — check the work before treating it as finished.",
    ));
    out
}

/// Whether summarizing the older history is still worth attempting this turn.
///
/// Trimming tool output is free and runs regardless; this governs only the half
/// that costs a request. See the note at its declaration in [`Agent::run`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Summarizing {
    Allowed,
    Failed,
}

/// One round's tool results, and which of the failures said nothing about the
/// call that produced them.
/// One call from an assistant message: its id, the tool's name, its input.
type ToolCall = (String, String, serde_json::Value);

struct RoundResults {
    blocks: Vec<ContentBlock>,
    /// Call ids whose error would have read the same whatever was asked for.
    /// See [`taurus_tools::ToolError::describes_the_call`].
    anonymous: std::collections::HashSet<String>,
}

/// One failed call, as both of the things that could identify it.
#[derive(Debug)]
struct FailedCall {
    name: String,
    /// What the model asked for.
    args: serde_json::Value,
    /// What it was told, or `None` when it was told something that would have
    /// read the same whatever it had asked for. See
    /// [`taurus_tools::ToolError::describes_the_call`].
    answer: Option<String>,
}

impl FailedCall {
    /// Whether this call is `prior` over again with nothing learned in between.
    ///
    /// Either half is enough, and both are needed:
    ///
    /// - The same arguments, because an identical call sent twice is a repeat
    ///   however the answer reads. Some errors carry a detail that moves on
    ///   every attempt — a request id, a retry-after, a timestamp from a
    ///   server's own error body — and comparing only answers would see a fresh
    ///   first offence each round while the model resent exactly one call.
    /// - The same answer, because a model retrying a refusal rarely sends
    ///   byte-identical JSON. It reorders a key, rewords a field the tool
    ///   ignores, adds a space. Comparing only arguments would see progress in
    ///   every one of those, which is the loop this detector was widened to
    ///   catch: `update_plan` refused for restating the plan already on the
    ///   board, retried with a reworded `active_form` until the turn hit the
    ///   iteration ceiling.
    fn repeats(&self, prior: &Self) -> bool {
        if self.name != prior.name {
            return false;
        }
        if self.args == prior.args {
            return true;
        }
        // Both sides must have said something about their own call. Two
        // anonymous answers matching means only that two calls failed the same
        // *kind* of way, which is not evidence about either one.
        matches!((&self.answer, &prior.answer), (Some(a), Some(b)) if a == b)
    }
}

/// The code a command's result opens with — `Exit code 3` — which is how
/// `run_command` reports every exit, zero included.
fn exit_code(text: &str) -> Option<i32> {
    text.lines()
        .next()?
        .strip_prefix("Exit code ")?
        .trim()
        .parse()
        .ok()
}

/// What the model is told one identical failure short of the stall limit.
///
/// Only from the second repeat on: with a limit of two, the round before the
/// limit is the first failure, and every first failure carrying a warning
/// would make the warning noise.
fn stall_warning(repeats: u32, limit: u32) -> Option<String> {
    (limit > 2 && repeats == limit - 1).then(|| {
        format!(
            "[taurus] That is the same failure {repeats} times now, with nothing succeeding in \
             between. Another identical failure ends this turn. Try a different approach, or \
             stop and say what is blocking you."
        )
    })
}

/// How many identical answers to one read make the next note fire.
///
/// Two reads of one file is routine — once to plan an edit, once to check a
/// line number. A third identical answer with nothing changed in between is
/// the model no longer finding what it already has.
const REREAD_LIMIT: u32 = 3;

/// Reads answered identically, counted while nothing but reads happens.
///
/// Only calls that name a file, a directory, a pattern or a query: those are
/// the questions whose answer can't change unless something writes. A call
/// that polls — `check_command` on a build still running — legitimately gets
/// the same answer until it doesn't, and is left alone.
#[derive(Default)]
struct Rereads {
    /// By tool and exact arguments: a hash of the last answer, and how many
    /// times running it has been given.
    seen: std::collections::HashMap<(String, String), (u64, u32)>,
}

impl Rereads {
    /// The tools in this round whose call has now been answered identically
    /// [`REREAD_LIMIT`] times. Each fires once; a fourth and fifth time say
    /// nothing new.
    fn observe(
        &mut self,
        assistant: &Message,
        results: &[ContentBlock],
        is_read: &dyn Fn(&str) -> bool,
    ) -> Vec<String> {
        // Anything that isn't a read may have changed what a read would say,
        // so every count starts over. Cheaper to clear than to work out what
        // a command touched.
        if assistant.tool_uses().any(|(_, name, _)| !is_read(name)) {
            self.seen.clear();
            return Vec::new();
        }
        let mut fired = Vec::new();
        for (id, name, input) in assistant.tool_uses() {
            if !["path", "pattern", "query", "file", "dir"]
                .iter()
                .any(|key| input.get(*key).is_some())
            {
                continue;
            }
            let Some(answer) = results.iter().find_map(|block| match block {
                ContentBlock::ToolResult {
                    tool_use_id,
                    is_error: false,
                    content,
                } if tool_use_id == id => Some(content.to_text()),
                _ => None,
            }) else {
                continue;
            };
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                answer.hash(&mut hasher);
                hasher.finish()
            };
            let entry = self
                .seen
                .entry((name.to_string(), input.to_string()))
                .or_insert((hash, 0));
            if entry.0 == hash {
                entry.1 += 1;
            } else {
                *entry = (hash, 1);
            }
            if entry.1 == REREAD_LIMIT {
                fired.push(name.to_string());
            }
        }
        fired
    }
}

/// The note for [`Rereads`], naming the tools.
fn reread_note(tools: &[String]) -> String {
    let named = tools
        .iter()
        .map(|t| format!("`{t}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[taurus] {named} just returned exactly what the same call returned twice before, and \
         nothing has changed since. The answer is already above: use it rather than asking \
         again."
    )
}

/// Whether `calls` is a round that has already happened.
fn same_round(prior: &[FailedCall], calls: &[FailedCall]) -> bool {
    prior.len() == calls.len()
        && calls
            .iter()
            .zip(prior)
            .all(|(call, prior)| call.repeats(prior))
}

/// This round's calls, as what identifies each one, if every one of them failed.
///
/// `None` when anything succeeded and when there were no calls at all: both are
/// progress, and neither should count toward a stall. Call ids are deliberately
/// not part of the identity — the model mints a fresh one each time, so two
/// genuinely identical calls never share one.
fn all_failed(
    assistant: &Message,
    results: &[ContentBlock],
    anonymous: &std::collections::HashSet<String>,
) -> Option<Vec<FailedCall>> {
    let mut failed: std::collections::HashMap<&str, std::borrow::Cow<'_, str>> = results
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error: true,
                content,
            } => Some((tool_use_id.as_str(), content.to_text())),
            _ => None,
        })
        .collect();

    // Moved out rather than copied, and only on the path that keeps them: a
    // round where anything succeeded leaves through the `?` below.
    let calls: Vec<FailedCall> = assistant
        .tool_uses()
        .map(|(id, name, input)| {
            let answer = failed.remove(id)?;
            Some(FailedCall {
                name: name.to_string(),
                args: input.clone(),
                answer: (!anonymous.contains(id)).then(|| answer.into_owned()),
            })
        })
        .collect::<Option<_>>()?;
    (!calls.is_empty()).then_some(calls)
}

/// Forwards a tool's progress reports to the UI, tagged with the call they
/// belong to.
struct CallProgress {
    id: String,
    ui: mpsc::Sender<UiEvent>,
}

#[async_trait::async_trait]
impl ToolProgress for CallProgress {
    async fn transcript(&self, session: String, agent: String) {
        let _ = self
            .ui
            .send(UiEvent::ToolTranscript {
                id: self.id.clone(),
                session,
                agent,
            })
            .await;
    }

    async fn detached(&self) {
        let _ = self
            .ui
            .send(UiEvent::ToolDetached {
                id: self.id.clone(),
            })
            .await;
    }

    async fn delegate_report(&self, report: taurus_tools::DelegateReport) {
        let _ = self
            .ui
            .send(UiEvent::DelegateReport {
                id: self.id.clone(),
                report,
            })
            .await;
    }

    async fn activity(&self, step: taurus_tools::DelegateStep) {
        let _ = self
            .ui
            .send(UiEvent::DelegateActivity {
                id: self.id.clone(),
                step,
            })
            .await;
    }

    async fn step(&self, label: String) {
        // Dropped rather than allowed to stall the tool if the UI is gone or
        // behind: progress is by definition the part that can be missed.
        let _ = self
            .ui
            .send(UiEvent::ToolProgress {
                id: self.id.clone(),
                label,
            })
            .await;
    }
}

#[cfg(test)]
mod without_images_tests {
    use super::*;

    #[test]
    fn a_tools_picture_is_taken_out_for_a_model_that_cannot_see() {
        let output = taurus_provider::ToolOutput::image("image/png", "aGk=");
        let messages = vec![Message::new(
            Role::User,
            vec![ContentBlock::tool_result("t1", output)],
        )];
        let sent = without_images(&messages);
        let ContentBlock::ToolResult { content, .. } = &sent[0].content[0] else {
            panic!("a result");
        };
        assert!(!content.has_images(), "{content}");
        // And it's only what is sent: the session keeps the picture.
        let ContentBlock::ToolResult { content, .. } = &messages[0].content[0] else {
            panic!("a result");
        };
        assert!(content.has_images());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_summary_reads_as_prose() {
        let rendered = render_summary(
            &serde_json::json!({
                "goal": "Make the parser accept trailing commas.",
                "decisions": ["Fix it in the lexer, not the grammar."],
                "outstanding": ["Run the test suite."],
            })
            .to_string(),
        );
        assert!(rendered.starts_with("Goal: Make the parser"), "{rendered}");
        assert!(rendered.contains("- Fix it in the lexer"), "{rendered}");
        assert!(rendered.contains("- Run the test suite."), "{rendered}");
    }

    #[test]
    fn nothing_outstanding_is_said_out_loud() {
        // An absent section reads as "not mentioned". This one must never be
        // read as "nothing left to do" unless that is what it means, because a
        // turn resuming from it stops rather than asking again.
        let rendered = render_summary(
            &serde_json::json!({
                "goal": "g",
                "decisions": [],
                "files": [],
                "outstanding": [],
            })
            .to_string(),
        );
        assert!(rendered.contains("Still outstanding:"), "{rendered}");
        assert!(rendered.contains("check the work"), "{rendered}");
    }

    #[test]
    fn a_history_too_big_to_summarize_keeps_its_newest_part() {
        let session = Session::new("m");
        let mut older = Vec::new();
        for i in 0..20 {
            older.push(Message::new(
                Role::Assistant,
                vec![ContentBlock::tool_use(
                    format!("c{i}"),
                    "read_file",
                    serde_json::json!({}),
                )],
            ));
            older.push(Message::new(
                Role::User,
                vec![ContentBlock::tool_result(
                    format!("c{i}"),
                    "x".repeat(4_000),
                )],
            ));
        }
        let kept = fits_to_summarize(&session, &older, 5_000);
        assert!(kept.len() < older.len());
        assert!(kept[0].text().contains("left out"), "{}", kept[0].text());
        // Never a result whose call was cut away.
        assert!(!kept[1]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. })));
        assert_eq!(kept.last(), older.last());

        // What fits is sent whole.
        assert_eq!(fits_to_summarize(&session, &older[..2], 5_000), older[..2]);
    }

    #[test]
    fn calls_and_results_become_prose_for_a_request_with_no_tools() {
        let history = vec![
            Message::new(
                Role::Assistant,
                vec![ContentBlock::tool_use(
                    "c1",
                    "run_command",
                    serde_json::json!({"command": "cargo test"}),
                )],
            ),
            Message::new(
                Role::User,
                vec![ContentBlock::tool_result("c1", "Exit code 101")],
            ),
        ];
        let prose = as_prose(&history);
        let text: String = prose.iter().map(Message::text).collect();
        assert!(
            text.contains("run_command") && text.contains("cargo test"),
            "{text}"
        );
        assert!(text.contains("Exit code 101"), "{text}");
        assert!(!prose.iter().flat_map(|m| &m.content).any(|b| matches!(
            b,
            ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
        )));
    }

    #[test]
    fn json_in_a_code_fence_is_still_read() {
        let fenced = "```json\n{\"goal\": \"ship it\", \"done\": [], \"outstanding\": []}\n```";
        assert!(render_summary(fenced).contains("ship it"));
        assert!(
            !render_summary(fenced).contains("```"),
            "{}",
            render_summary(fenced)
        );
        assert_eq!(crate::relay::unfenced("```\n{}\n```"), "{}");
        assert_eq!(crate::relay::unfenced("plain"), "plain");
    }

    #[test]
    fn a_backend_that_ignored_the_schema_still_summarizes() {
        // The whole fallback: a schema is an improvement on this path, never a
        // requirement of it. Plain prose is passed through as the summary it
        // is.
        let prose = "We were fixing the parser. Nothing else has happened yet.";
        assert_eq!(render_summary(prose), prose);
    }

    #[test]
    fn json_that_is_not_the_agreed_shape_is_left_alone() {
        // A summary that happens to be valid JSON but has no `goal` is not a
        // summary this can render. Filling the gaps would put a confident
        // empty account in front of the model; the raw text is at least what
        // it meant to say.
        for text in [
            r#"{"summary": "we did some things"}"#,
            r#"{"goal": "   ", "decisions": [], "files": [], "outstanding": []}"#,
            r#"["a", "b"]"#,
        ] {
            assert_eq!(render_summary(text), text, "{text}");
        }
    }

    #[test]
    fn blank_entries_do_not_become_empty_bullets() {
        let rendered = render_summary(
            &serde_json::json!({
                "goal": "g",
                "decisions": ["", "  ", "a real one"],
                "files": [],
                "outstanding": [],
            })
            .to_string(),
        );
        assert!(rendered.contains("- a real one"), "{rendered}");
        assert!(!rendered.contains("- \n"), "{rendered}");
    }

    #[test]
    fn the_schema_requires_the_section_a_small_model_drops() {
        let schema = summary_schema();
        let required: Vec<&str> = schema["required"]
            .as_array()
            .expect("a required list")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"outstanding"), "{schema}");
        assert!(required.contains(&"goal"), "{schema}");
    }
}
