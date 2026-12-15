//! Conversation state and the context-window budget.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use taurus_provider::{ContentBlock, Message, Role, Spend, TokenUsage};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub model: String,
    pub messages: Vec<Message>,
    /// Cumulative across the session, for the UI's token counter.
    pub usage: TokenUsage,
    /// The same spending, by the model that did it. See [`Spend`].
    ///
    /// Short of `usage` on a conversation recorded before this was kept: what
    /// those earlier turns spent is in the total and nowhere here.
    #[serde(default)]
    pub spend: Spend,
    /// What the last request really cost, beside what was estimated for it.
    ///
    /// Kept because it is the only exact number in this file. See
    /// [`Measured`].
    #[serde(default)]
    pub last_request: Option<Measured>,
    /// How far a transcript's numbering runs ahead of `messages`.
    ///
    /// Compaction takes messages off the front and puts one summary in their
    /// place, and the summary is never written down. So the transcript still
    /// holds everything that was dropped, and message `i` here is message
    /// `i + summarized_away` there, for every message a compaction kept. A
    /// writer that counted by position alone lost the round after each
    /// compaction: the list had shrunk under its offset, so it found nothing
    /// new, then moved its offset past the round it had skipped.
    ///
    /// Zero for a session loaded from disk, because what was loaded is the
    /// whole transcript.
    #[serde(default)]
    pub summarized_away: usize,
    /// Results owed to calls a stopped process never answered.
    ///
    /// A transcript whose last message is a call with no result is one the
    /// process died in the middle of. Sending it as it stands is a request
    /// every provider rejects, and replaying the call would repeat something
    /// that may already have happened. So the loader answers each call with
    /// "outcome unknown", and the answers ride in front of the next user
    /// message, whatever it is. A message of their own would put two user
    /// messages in a row. See [`owed_results`].
    #[serde(skip)]
    pub owed: Vec<ContentBlock>,
    /// The turn this conversation was in when the process running it stopped,
    /// as the transcript tells it. Cleared by the next turn to start.
    #[serde(skip)]
    pub interrupted: Option<Interrupted>,
    /// The ids of tool calls a compaction or a relay took out of `messages`.
    ///
    /// Gone from the conversation, still in the transcript, and still the
    /// name of a spill file. So a provider that hands one out again in a
    /// later turn has to get a fresh one, which needs the set to outlive the
    /// turn that dropped them: the agent lasts a turn, and this lasts as long
    /// as the conversation is open. Not saved, because a conversation loaded
    /// from disk has every message, and every id with it.
    #[serde(skip)]
    pub retired_tool_ids: HashSet<String>,
    /// A fingerprint of the system prompt and the tools the last request was
    /// sent with. See [`Self::note_prefix`].
    ///
    /// Not saved. A conversation opened from disk has its whole history back,
    /// trimmed results and all, so what it was last sent can't be known; the
    /// first request after a resume finds out, and the loop's recovery from a
    /// refused thinking block covers it.
    #[serde(skip)]
    pub sent_prefix: Option<u64>,
}

/// How many turns one request gets, counting the one that was interrupted and
/// every continuation of it.
///
/// A restart doesn't reset it, because it's counted from the transcript. A
/// message you type does, because that's a new request.
pub const MAX_ATTEMPTS: u32 = 3;

/// What a continuation says. Nothing is replayed: the model reads the history,
/// including which calls have unknown outcomes, and decides what's left.
pub const CONTINUE_PROMPT: &str =
    "Your previous run was interrupted. Continue from where you left off.";

/// What continuing a turn that ran out of round trips says.
///
/// It follows the harness's own request to summarize, and the summary the
/// model gave, so it says that request is withdrawn rather than leaving the
/// model to guess whether it is still meant to be wrapping up.
pub const CEILING_CONTINUE_PROMPT: &str = "You've been given more tool round trips, so don't \
     summarize yet. Continue the task from where you left off.";

/// A turn that ended before its work did, and can be continued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interrupted {
    /// Turns spent on this request so far: the original, and each
    /// continuation. Continuing is refused at [`MAX_ATTEMPTS`].
    pub attempts: u32,
    /// Calls that were running, whose outcome is unknown. Always zero for
    /// [`Cause::Ceiling`], which ends between rounds.
    pub unanswered: usize,
    pub cause: Cause,
}

/// Why a turn ended before its work did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The process running it stopped: a crash, a kill, a quit.
    Stopped,
    /// It used every tool round trip one turn gets (`max_iterations`).
    ///
    /// Continuable for the same reason a stopped turn is: the work isn't
    /// finished and nothing about it is broken. It shares the attempt count,
    /// so a model going in circles gets at most [`MAX_ATTEMPTS`] times the
    /// ceiling for one request, and only with a click each time.
    Ceiling,
}

impl Interrupted {
    pub fn can_continue(&self) -> bool {
        self.attempts < MAX_ATTEMPTS
    }

    /// What the continuation turn says to the model.
    pub fn prompt(&self) -> &'static str {
        match self.cause {
            Cause::Stopped => CONTINUE_PROMPT,
            Cause::Ceiling => CEILING_CONTINUE_PROMPT,
        }
    }
}

/// "Outcome unknown" answers for every call in `assistant`, which the process
/// stopped before answering.
///
/// Marked as errors, because the one thing known is that nothing reported
/// success. Each says what to check before trying again, from the call's own
/// input: the path a file tool named, the command a shell call ran.
pub fn owed_results(assistant: &Message) -> Vec<ContentBlock> {
    assistant
        .tool_uses()
        .map(|(id, name, input)| {
            let mut text = String::from(
                "Outcome unknown: Taurus stopped while this call was running, so it may or may not \
                 have taken effect.",
            );
            let path = input.get("path").and_then(|v| v.as_str());
            let command = input.get("command").and_then(|v| v.as_str());
            match (path, command) {
                (Some(path), _) => text.push_str(&format!(
                    " It named `{path}`. Read it before doing this again."
                )),
                (None, Some(command)) => text.push_str(&format!(
                    " It ran `{command}`, and what a command changes isn't known until it \
                     finishes. Check before running it again."
                )),
                _ => text.push_str(&format!(
                    " Check what `{name}` did before calling it again."
                )),
            }
            ContentBlock::ToolResult {
                tool_use_id: id.to_string(),
                content: text.into(),
                is_error: true,
            }
        })
        .collect()
}

/// A request's real size, beside the estimates that were made of it.
///
/// Three numbers rather than two, because the one thing a pair cannot do is
/// tell its two unknowns apart. `input_tokens - estimated_messages` folds
/// together the fixed part of a request — the system prompt, every tool's
/// schema, the plan appended to the end, the envelope the provider wraps it
/// all in — and the gap between four-characters-a-token and what the model's
/// own tokenizer makes of the *messages*. Those two behave nothing alike: the
/// fixed part is the same on every request of a session, and the gap grows
/// with the conversation.
///
/// Folded together they still answer "does the whole prompt fit", because the
/// gap is added back to a conversation of about the size it was measured on.
/// They are wrong for every question about a *part* of the history, and
/// [`crate::agent`] asks one: before summarizing, whether the recent messages
/// it cannot summarize would fit on their own. Charging a whole
/// conversation's worth of estimator error against eight messages made that
/// check fail on long code-heavy sessions where compaction would have worked
/// fine — and fail by reporting a window too small for the conversation,
/// which was not what had happened.
///
/// So the fixed part is estimated directly and kept, and what is left over is
/// attributed to the messages, where it belongs, as a ratio. See
/// [`Session::calibration`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Measured {
    /// The whole prompt as the provider counted it, cache hits included.
    pub input_tokens: u32,
    /// What [`Session::estimated_tokens`] said about the messages alone at the
    /// moment that request was sent.
    pub estimated_messages: u32,
    /// What the caller estimated the fixed part of that same request at.
    ///
    /// Defaulted for sessions written before it was recorded: zero reads as
    /// "no anchor", [`Session::calibration`] answers 1.0, and the next
    /// answered request replaces the whole reading.
    #[serde(default)]
    pub estimated_overhead: u32,
    /// An earlier request with the same fixed part, as `(input_tokens,
    /// estimated_messages)`: the second point [`Session::calibration`] draws
    /// its line through.
    ///
    /// The fixed part is the same on both, so whatever the anchor got wrong
    /// about it cancels in the difference, and what is left is the tokenizer.
    /// A lone reading can't do that: it charges the anchor's whole error to
    /// the messages, and early in a turn — a few short messages beside a
    /// workspace's worth of tool schemas — that error is most of the reading.
    /// It is how a first turn came to price its own reads at nearly twice
    /// their size and report a window it had not filled.
    #[serde(default)]
    pub before: Option<(u32, u32)>,
    /// How far apart two readings must be to calibrate from, in estimated
    /// message tokens. See [`calibration_span`]. `None` for a reading taken
    /// without a window, and for sessions written before this was recorded:
    /// both are [`MIN_CALIBRATION_SPAN`].
    #[serde(default)]
    pub span: Option<u32>,
}

impl Measured {
    /// Tokens counted per token estimated, from the difference between this
    /// request and [`Self::before`]. `None` where there is no earlier point,
    /// or the two are too close together to say anything.
    fn marginal(&self) -> Option<f32> {
        let (input, messages) = self.before?;
        let estimated = self.estimated_messages as f32 - messages as f32;
        if estimated.abs() < self.span.unwrap_or(MIN_CALIBRATION_SPAN) as f32 {
            return None;
        }
        let ratio = (self.input_tokens as f32 - input as f32) / estimated;
        (ratio > 0.0).then_some(ratio)
    }
}

/// The least estimated history a calibration may be drawn from.
///
/// [`Session::calibration`] divides by the message estimate, so on a
/// conversation of two short messages any error in the overhead anchor is
/// multiplied by a large number. Below this a reading says more about the
/// anchor than about the tokenizer, and 1.0 is the better answer. A working
/// session passes this within a turn or two.
const MIN_CALIBRATION_SAMPLE: u32 = 500;

/// How far apart, in estimated message tokens, two readings must be for the
/// difference between them to be a measurement.
///
/// The difference cancels the fixed part but not the small things that ride
/// along with each request — a reply's envelope, a block the estimate
/// rounds — and over a span this wide those are a few percent at most.
const MIN_CALIBRATION_SPAN: u32 = 2_000;

/// The least span a small window may calibrate from. Below it, what rides
/// along with each request is more than a few percent of the difference.
const MIN_SMALL_SPAN: u32 = 256;

/// How far apart two readings must be on a conversation with `room` tokens
/// for its messages: a quarter of that room, and never more than
/// [`MIN_CALIBRATION_SPAN`].
///
/// A fixed 2,000 was a span an 8k window could not reach. Its messages have
/// about 2,600 tokens of room in all, so no two readings were ever far enough
/// apart, calibration stayed at 1.0, and four-characters-a-token went
/// uncorrected. Measured on a 9B model reading a file of numbers, the backend
/// counted 2.3 tokens for each one estimated: compaction saw 5,455 of a
/// 6,144-token budget where the backend counted 8,170 of an 8,192 window, and
/// the reply was cut off after twenty tokens with nothing trimmed. A quarter
/// of the room is reached in a read or two.
pub fn calibration_span(room: u32) -> u32 {
    (room / 4).clamp(MIN_SMALL_SPAN, MIN_CALIBRATION_SPAN)
}

/// How far a calibration may correct an estimate, at each end.
///
/// These guard against a wrong anchor; they are not a belief about how
/// tokenizers work. The floor is 1.0 rather than something lower on purpose.
/// A ratio below one says the provider counted *fewer* tokens than
/// four-characters-a-token predicted, which over a history of code and JSON
/// nearly always means the fixed part was over-estimated rather than that the
/// model's tokenizer is unusually efficient — and the two ways of being wrong
/// do not cost the same. Correcting too far up compacts a turn earlier than it
/// had to and loses some history; too far down never compacts at all, and the
/// provider refuses the request outright.
const CALIBRATION_BOUNDS: (f32, f32) = (1.0, 3.0);

impl Session {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            model: model.into(),
            messages: Vec::new(),
            usage: TokenUsage::default(),
            spend: Spend::default(),
            last_request: None,
            summarized_away: 0,
            owed: Vec::new(),
            interrupted: None,
            retired_tool_ids: HashSet::new(),
            sent_prefix: None,
        }
    }

    pub fn push(&mut self, message: Message) {
        self.messages.push(message);
    }

    /// Replaces the first `drop` messages with `summary`, and keeps
    /// [`Self::summarized_away`] in step with it.
    ///
    /// One method rather than two edits at the call site, because the offset
    /// is only right if it moves in the same step as the list.
    pub fn summarize_front(&mut self, drop: usize, summary: Message) {
        let drop = drop.min(self.messages.len());
        let rest = self.messages.split_off(drop);
        self.retired_tool_ids.extend(
            self.messages
                .iter()
                .flat_map(Message::tool_uses)
                .map(|(id, _, _)| id.to_string()),
        );
        self.messages.clear();
        self.messages.push(summary);
        self.messages.extend(rest);
        // Every message the tail kept was written after the ones just
        // replaced, so its reasoning was bound to a history that is gone.
        self.unbind_reasoning_from(0);
        // `drop` messages left and one arrived that no transcript will hold.
        // A summary of an earlier summary drops that one too; it was never
        // written, so it was never counted.
        self.summarized_away = (self.summarized_away + drop).saturating_sub(1);
    }

    /// Lets go of the Anthropic signatures on the reasoning in every message
    /// from `from` on, and answers how many there were.
    ///
    /// For after an edit to the history. Anthropic's newer models check each
    /// signed thinking block against everything sent before it, so an edit at
    /// `from` invalidates every block after that point, and replaying one is a
    /// 400 on Fable 5.2 and possibly on Opus, Sonnet and Haiku 5.5. Blocks
    /// before `from` are still valid, and the API allows the trailing run to
    /// be left out, so what's dropped is exactly what the edit broke. The
    /// cost is that reasoning; the text stays for the screen and the
    /// transcript. See [`Message::unbind_reasoning`].
    pub fn unbind_reasoning_from(&mut self, from: usize) -> usize {
        self.messages
            .iter_mut()
            .skip(from)
            .map(Message::unbind_reasoning)
            .sum()
    }

    /// Records what the next request opens with, and lets go of every
    /// signature in the history when it differs from the last one.
    ///
    /// `fingerprint` covers the system prompt and the tool set. A change to
    /// either is a change to what every signed thinking block was written
    /// after: an instructions file edited between turns, memory saved, a tool
    /// loaded on demand, an MCP server connecting. Answers how many were let
    /// go.
    pub fn note_prefix(&mut self, fingerprint: u64) -> usize {
        let changed = self.sent_prefix.is_some_and(|before| before != fingerprint);
        self.sent_prefix = Some(fingerprint);
        if changed {
            self.unbind_reasoning_from(0)
        } else {
            0
        }
    }

    /// Adds one request's usage, against the model that served it.
    pub fn add_usage(&mut self, provider: &str, model: &str, usage: TokenUsage) {
        self.usage.add(&usage);
        self.spend.add(provider, model, &usage);
    }

    /// Adds what was spent on this session's behalf elsewhere: a delegate's
    /// whole conversation, model by model.
    pub fn add_spend(&mut self, spend: &Spend) {
        self.usage.add(&spend.total());
        self.spend.merge(spend);
    }

    /// Records what a request cost, against what was estimated for it.
    ///
    /// Called with the messages still exactly as they were sent — before the
    /// answer is pushed — because the estimate has to be of the same thing the
    /// provider counted. `estimated_overhead` is the caller's estimate of the
    /// fixed part of that same request, and it is the anchor that lets the two
    /// unknowns in [`Measured`] be told apart.
    ///
    /// A report of zero is not a measurement. Every backend here reports usage
    /// on a completed stream, but a cancelled one, a gateway that strips the
    /// field, and a prompted-tools fallback can all leave it empty, and taking
    /// that at face value would say the entire prompt cost nothing.
    pub fn record_request(&mut self, input_tokens: u32, estimated_overhead: u32) {
        self.record_request_within(input_tokens, estimated_overhead, None);
    }

    /// [`Self::record_request`], on a conversation whose messages have `room`
    /// tokens of the window: the span calibration needs is sized to it. See
    /// [`calibration_span`].
    pub fn record_request_within(
        &mut self,
        input_tokens: u32,
        estimated_overhead: u32,
        room: Option<u32>,
    ) {
        if input_tokens == 0 {
            return;
        }
        let span = room.map(calibration_span);
        let needed = span.unwrap_or(MIN_CALIBRATION_SPAN);
        let estimated_messages = self.estimated_tokens();
        // The earlier point is the last request, unless that one is too close
        // to this to measure from — two short rounds in a row — in which case
        // the point before it is kept, so the span keeps growing until it is
        // wide enough. A changed fixed part starts the line over.
        let before = self
            .last_request
            .filter(|last| last.estimated_overhead == estimated_overhead)
            .map(|last| {
                let span = last.estimated_messages.abs_diff(estimated_messages);
                match last.before {
                    Some(older) if span < needed => older,
                    _ => (last.input_tokens, last.estimated_messages),
                }
            });
        self.last_request = Some(Measured {
            input_tokens,
            estimated_messages,
            estimated_overhead,
            before,
            span,
        });
    }

    /// What to multiply an estimate of history by to get what the provider
    /// would count.
    ///
    /// Everything in the last answered request that was not its fixed part was
    /// messages, so the ratio of that to what those messages were estimated at
    /// is how wrong four-characters-a-token is on *this* conversation's
    /// particular mix of prose, code and JSON. Code and JSON run denser than
    /// four, so on a working session this is normally above one.
    ///
    /// 1.0 until there is a reading worth trusting, which is the honest answer
    /// rather than a cautious one: with no measurement, the estimate is all
    /// there is.
    pub fn calibration(&self) -> f32 {
        let Some(m) = self.last_request else {
            return 1.0;
        };
        if let Some(ratio) = m.marginal() {
            return ratio.clamp(CALIBRATION_BOUNDS.0, CALIBRATION_BOUNDS.1);
        }
        // No anchor, nothing to divide, or an anchor that claims the fixed
        // part was the whole request. The last is not arithmetic being
        // careful: it is what a stale reading looks like after the tool set
        // grew, and dividing through it would invert the correction. And
        // messages smaller than the fixed part: an anchor that is a fifth off
        // on thirty thousand tokens of tool schemas is six thousand tokens of
        // error, which beside a few thousand of messages is the reading.
        if m.estimated_overhead == 0
            || m.estimated_messages < MIN_CALIBRATION_SAMPLE.max(m.estimated_overhead)
            || m.input_tokens <= m.estimated_overhead
        {
            return 1.0;
        }
        let counted = (m.input_tokens - m.estimated_overhead) as f32;
        let ratio = counted / m.estimated_messages as f32;
        ratio.clamp(CALIBRATION_BOUNDS.0, CALIBRATION_BOUNDS.1)
    }

    /// An estimate of some or all of the history, corrected by
    /// [`Self::calibration`].
    pub fn calibrated(&self, estimate: u32) -> u32 {
        // Saturating: an `f32` past `u32::MAX` casts to `u32::MAX` rather than
        // wrapping, and the bounds keep it nowhere near either way.
        (estimate as f32 * self.calibration()) as u32
    }

    /// What the next request will cost, as closely as this can be known.
    ///
    /// `overhead` is the fixed part, which the caller estimates directly
    /// because it is holding the two things that make it up. Once a request
    /// has been answered the *messages* half of this is corrected against what
    /// the provider really counted, which is what makes it right on a backend
    /// whose tokenizer disagrees with four-characters-a-token.
    pub fn estimated_prompt_tokens(&self, overhead: u32) -> u32 {
        self.calibrated(self.estimated_tokens())
            .saturating_add(overhead)
    }

    /// Rough token count for the whole history.
    ///
    /// Deliberately an estimate: asking the provider to count costs a round
    /// trip per iteration, and the only decision this feeds is "compact now or
    /// later", which tolerates being wrong by a few percent.
    pub fn estimated_tokens(&self) -> u32 {
        self.messages.iter().map(estimate_message).sum()
    }

    /// Shrinks tool results that history no longer needs verbatim.
    ///
    /// Tool output is most of what a working session holds — a file read, a
    /// grep, a build log — and every byte of it is re-sent on every later
    /// iteration of the turn. Two things make a result safe to shorten:
    ///
    /// - The same question was asked again later and answered, so the earlier
    ///   answer has been superseded by one already in the transcript.
    /// - It is old enough to be outside the tail kept verbatim, in which case
    ///   the model is working from conclusions rather than from the bytes.
    ///
    /// Superseding is the strong claim of the two — it throws the output away
    /// rather than shortening it — so it is fenced in three ways, all of which
    /// have to hold. `repeats_supersede` decides whether asking a given tool
    /// twice means anything: a build log or an MCP call answers a moment, not a
    /// question, and two runs of `cargo test` around a fix are the two halves
    /// of the loop the model is in. No tool that changes the world may have
    /// run in between, or the later read answers a different question than the
    /// earlier one — read, edit, read is the shape that makes this matter. And
    /// the later call must have actually produced a result: a turn canceled
    /// between the model's call and the tool's answer leaves a dangling
    /// `tool_use` in history, and pointing at it would delete the only real
    /// output in favor of a note about a result that is not there.
    ///
    /// The block itself always stays: replacing its text keeps every tool call
    /// paired with a result, which is what providers actually validate. Errors
    /// are left alone — they are short, and they are usually the reason the
    /// next few messages look the way they do.
    ///
    /// Costs no model call, which is the point: this runs before summarizing.
    pub fn trim_tool_results(
        &mut self,
        keep_recent: usize,
        repeats_supersede: &dyn Fn(&str) -> bool,
    ) -> Trimmed {
        let rules = TrimRules {
            repeats_supersede,
            writes_to: &|_, _| Vec::new(),
        };
        self.trim_toward(keep_recent, &rules, 0)
    }

    /// [`Self::trim_tool_results`], cutting in order of how likely the model
    /// is to need a result again, and stopping once the estimate is down to
    /// `target`. A `target` of zero cuts everything there is to cut.
    ///
    /// Repeats are always collapsed: they are copies of an answer already
    /// further down, and keeping them buys nothing. What is merely old is cut
    /// in three ranks, oldest first within each:
    ///
    /// 1. A read of a file something has written since. Its contents are out
    ///    of date, so it is the safest thing to cut and the most misleading to
    ///    keep.
    /// 2. Everything else that isn't the next rank: a file or pattern looked at
    ///    once, a command's output, an MCP answer.
    /// 3. A file or pattern the model has read more than once.
    ///
    /// The order is measured, not assumed. Replaying every saved conversation
    /// through trimming (`cargo run -p taurus-host --example trim_replay`), a
    /// cut read the model had read before came back to it about 60% of the
    /// time; one it had read once, about 14%; and age alone predicted nothing.
    ///
    /// `target` should sit well below the budget rather than at it. Every cut
    /// edits an old message, and an edited message invalidates a backend's
    /// cached prefix from that point on — cutting just enough on every round
    /// would do that every round.
    pub fn trim_toward(&mut self, keep_recent: usize, rules: &TrimRules, target: u32) -> Trimmed {
        let cutoff = self.messages.len().saturating_sub(keep_recent);
        if cutoff == 0 {
            return Trimmed::default();
        }
        let repeats_supersede = rules.repeats_supersede;
        let (call_of, last_use) = index_calls(&self.messages);
        let mutations = mutations_before(&self.messages, repeats_supersede);
        let reads = read_counts(&self.messages);
        let written = written_after(&self.messages, rules.writes_to);

        let mut trimmed = Trimmed::default();
        // The earliest message cut, if any: every signed thinking block from
        // there on was written after the result it now reads differently.
        let mut first_edit: Option<usize> = None;
        // (rank, message, block, replacement, characters saved)
        let mut candidates: Vec<(u8, usize, usize, String, usize)> = Vec::new();
        for (index, message) in self.messages.iter_mut().enumerate().take(cutoff) {
            for (position, block) in message.content.iter_mut().enumerate() {
                let ContentBlock::ToolResult {
                    content, is_error, ..
                } = block
                else {
                    continue;
                };
                if *is_error {
                    continue;
                }
                let Some(call) = call_of.get(&(index, position)) else {
                    continue;
                };

                let superseded = repeats_supersede(&call.name)
                    && last_use.get(call.signature.as_str()).is_some_and(|&last| {
                        last > index && mutations[last + 1] == mutations[index]
                    });
                // Measured in the units the budget is kept in, not in bytes.
                // A result carrying a screenshot is a few hundred bytes of
                // text and the most expensive thing in the window; compared by
                // byte length it would look like the one result not worth
                // shortening, which is exactly backwards.
                let cost = output_chars(content);
                if superseded {
                    let note = superseded_note(&call.name);
                    // A note longer than what it replaces is not a saving.
                    if note.len() < cost {
                        trimmed.results += 1;
                        trimmed.tokens_saved += ((cost - note.len()) / 4) as u32;
                        // Replaces the images along with the text, which is
                        // the point: reclaiming the window means letting go of
                        // the most expensive block in it, not keeping the
                        // picture and shortening the caption.
                        content.replace_with_text(note);
                        first_edit = Some(first_edit.map_or(index, |at| at.min(index)));
                    }
                    continue;
                }
                if cost <= squeeze_floor(&call.name) {
                    continue;
                }
                let replacement = squeeze(&content.to_text(), &call.name);
                if replacement.len() >= cost {
                    continue;
                }
                let rank = match &call.target {
                    Some(target) if repeats_supersede(&call.name) => {
                        if written.get(target).is_some_and(|&at| at > index) {
                            0
                        } else if reads
                            .get(&(call.name.clone(), target.clone()))
                            .copied()
                            .unwrap_or(0)
                            > 1
                        {
                            2
                        } else {
                            1
                        }
                    }
                    _ => 1,
                };
                let saved = cost - replacement.len();
                candidates.push((rank, index, position, replacement, saved));
            }
        }

        candidates.sort_by_key(|&(rank, index, position, _, _)| (rank, index, position));
        let mut estimate = self.estimated_tokens();
        for (_, index, position, replacement, saved) in candidates {
            if target > 0 && estimate <= target {
                break;
            }
            if let ContentBlock::ToolResult { content, .. } =
                &mut self.messages[index].content[position]
            {
                content.replace_with_text(replacement);
            }
            first_edit = Some(first_edit.map_or(index, |at| at.min(index)));
            let tokens = (saved / 4) as u32;
            trimmed.results += 1;
            trimmed.tokens_saved += tokens;
            estimate = estimate.saturating_sub(tokens);
        }
        if let Some(from) = first_edit {
            self.unbind_reasoning_from(from);
        }
        trimmed
    }
}

impl Session {
    /// Cuts the newest round's largest results until that round's message is
    /// estimated at no more than `max_tokens`, keeping the start of each.
    ///
    /// Everything else that makes room works on older history, and the round
    /// just answered is the one part of it nothing else will touch — which is
    /// right almost always, since it's what the model is about to read. The
    /// exception is a round whose own answer doesn't fit beside the system
    /// prompt and the tools: on an 8k window, a 200-line read can be that on
    /// its own. Sending it anyway is a request the backend refuses, and the
    /// turn dies of it. Cut to fit, the model gets the start of what it asked
    /// for and a note saying to ask for less.
    ///
    /// Largest first, so one huge result is cut before several reasonable
    /// ones are each cut a little. A result already at its floor is left
    /// alone; if every one is and the round still doesn't fit, nothing more
    /// can be done here and the caller says so.
    pub fn fit_latest_results(&mut self, max_tokens: u32) -> Trimmed {
        let mut trimmed = Trimmed::default();
        let Some(last) = self.messages.len().checked_sub(1) else {
            return trimmed;
        };
        let names: HashMap<String, String> = self.messages[..last]
            .iter()
            .rev()
            .find(|m| m.role == taurus_provider::Role::Assistant)
            .map(|m| {
                m.tool_uses()
                    .map(|(id, name, _)| (id.to_string(), name.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        loop {
            let cost = self.calibrated(estimate_message(&self.messages[last]));
            if cost <= max_tokens {
                return trimmed;
            }
            // The largest result that can still give something up.
            let largest = self.messages[last]
                .content
                .iter()
                .enumerate()
                .filter_map(|(position, block)| match block {
                    ContentBlock::ToolResult {
                        content,
                        tool_use_id,
                        ..
                    } => {
                        let name = names.get(tool_use_id).map_or("tool", String::as_str);
                        let size = output_chars(content);
                        (size > FIT_FLOOR_BYTES + fit_note(name, size, size).len())
                            .then_some((position, size))
                    }
                    _ => None,
                })
                .max_by_key(|&(_, size)| size);
            let Some((position, size)) = largest else {
                return trimmed;
            };
            // Tokens over, back into characters at the rate this
            // conversation has been measured at, plus the note's own cost.
            let ratio =
                (cost as f32 / estimate_message(&self.messages[last]).max(1) as f32).max(1.0);
            let over_chars = (((cost - max_tokens) as f32 / ratio) * 4.0).ceil() as usize;
            let ContentBlock::ToolResult {
                content,
                tool_use_id,
                ..
            } = &mut self.messages[last].content[position]
            else {
                return trimmed;
            };
            let name = names
                .get(tool_use_id.as_str())
                .map_or("tool", String::as_str);
            let text = content.to_text();
            let note_len = fit_note(name, size, size).len();
            let keep = size
                .saturating_sub(over_chars + note_len + 1)
                .max(FIT_FLOOR_BYTES);
            let head = head_lines(&text, keep);
            let replacement = format!("{head}\n{}", fit_note(name, size - head.len(), size));
            if replacement.len() >= size {
                return trimmed;
            }
            trimmed.results += 1;
            trimmed.tokens_saved += ((size - replacement.len()) / 4) as u32;
            content.replace_with_text(replacement);
        }
    }
}

/// The least of a fresh result [`Session::fit_latest_results`] keeps: enough
/// for the model to see what it got the start of, and so what to ask next.
const FIT_FLOOR_BYTES: usize = 400;

fn fit_note(name: &str, dropped: usize, total: usize) -> String {
    format!(
        "[cut to fit: this `{name}` result was {total} characters, more than the context window \
         has room for, and the last {dropped} were dropped. Ask for less at once: a line range \
         (`offset` and `limit`), a narrower pattern or path, or a command that filters its \
         output.]"
    )
}

/// What [`Session::trim_toward`] needs to know about tools, which a session
/// can't know on its own.
pub struct TrimRules<'a> {
    /// Whether asking this tool the same thing twice means the second answer
    /// replaces the first. True for reads. See [`Session::trim_tool_results`].
    pub repeats_supersede: &'a dyn Fn(&str) -> bool,
    /// The files a call writes, as its tool declares them.
    pub writes_to: &'a dyn Fn(&str, &serde_json::Value) -> Vec<String>,
}

/// What one [`Session::trim_tool_results`] pass gave back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trimmed {
    /// Tool results collapsed or shortened.
    pub results: usize,
    /// Estimated tokens recovered, on the same ~4-characters-per-token basis
    /// the compaction trigger uses.
    pub tokens_saved: u32,
}

impl Trimmed {
    pub fn is_empty(&self) -> bool {
        self.results == 0
    }
}

/// How much of a shortened result survives. Enough to keep what the output was
/// *about* — the path, the header line, the first hits — without the body.
const SQUEEZE_HEAD_BYTES: usize = 400;

/// Results at or under this are left alone: the note that would replace one
/// costs most of what shortening it saves.
///
/// It is head-plus-note rather than a flat number because the note names the
/// tool twice, and `mcp__server__tool` names run long enough to push an
/// already-shortened result back over any fixed threshold — which would shorten
/// it again on the next pass, and let a long turn erode its own history a
/// little at a time while reporting the loss with a wrong character count.
/// Measuring the note instead of counting its characters by hand keeps that
/// true if the wording changes.
/// `trimming_twice_changes_nothing_the_second_time` holds it.
fn squeeze_floor(name: &str) -> usize {
    SQUEEZE_HEAD_BYTES + squeeze_note(name, usize::MAX, usize::MAX).len()
}

/// The call a tool result answers.
#[derive(Clone)]
struct Call {
    name: String,
    /// Tool name plus serialized input. Two calls with the same signature ask
    /// the same question, so the later answer is the one worth keeping.
    signature: String,
    /// The file or pattern it names, when it names one. See [`target_of`].
    target: Option<String>,
}

/// Maps every tool result, by message and block, to the call it answers, and
/// every call signature to the last message that made it *and got an answer*.
///
/// Which call a result answers is [`taurus_provider::pair_tool_results`], the
/// same rule the request is renamed by. An id isn't unique across every
/// transcript, and keyed by the id alone every result would resolve to the last
/// call of that name, dropping the read of one file as superseded by another.
///
/// Answered is the load-bearing part: a call with no result behind it cannot
/// supersede anything, because there is nothing to point the model at. That
/// covers the canceled turn, whose assistant message is in history while the
/// tool's answer never arrived, and the call that failed, where the earlier
/// result is the only one that ever worked.
fn index_calls(messages: &[Message]) -> (HashMap<(usize, usize), Call>, HashMap<String, usize>) {
    let mut call_of = HashMap::new();
    let mut last_use: HashMap<String, usize> = HashMap::new();
    for ((index, position), (made_at, block)) in taurus_provider::pair_tool_results(messages) {
        let ContentBlock::ToolUse { name, input, .. } = &messages[made_at].content[block] else {
            continue;
        };
        let call = Call {
            name: name.clone(),
            signature: format!("{name}\u{0}{input}"),
            target: target_of(input),
        };
        let answered = matches!(
            messages[index].content[position],
            ContentBlock::ToolResult {
                is_error: false,
                ..
            }
        );
        if answered {
            let last = last_use.entry(call.signature.clone()).or_insert(made_at);
            *last = (*last).max(made_at);
        }
        call_of.insert((index, position), call);
    }
    (call_of, last_use)
}

/// The file, pattern or directory a call names, from the field the builtins
/// put it in. Normalized enough that `./src/a.rs` and `src/a.rs` are one file.
fn target_of(input: &serde_json::Value) -> Option<String> {
    ["path", "file", "pattern", "query", "dir"]
        .iter()
        .find_map(|key| input.get(*key)?.as_str())
        .map(|value| value.trim().trim_start_matches("./").to_string())
}

/// How many times each tool was called on each target, across the whole
/// history: the "read more than once" that ranks a result last to cut.
fn read_counts(messages: &[Message]) -> HashMap<(String, String), usize> {
    let mut counts = HashMap::new();
    for (_, name, input) in messages.iter().flat_map(Message::tool_uses) {
        if let Some(target) = target_of(input) {
            *counts.entry((name.to_string(), target)).or_insert(0) += 1;
        }
    }
    counts
}

/// The last message each file was written in, by the tools' own account.
fn written_after(
    messages: &[Message],
    writes_to: &dyn Fn(&str, &serde_json::Value) -> Vec<String>,
) -> HashMap<String, usize> {
    let mut last = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        for (_, name, input) in message.tool_uses() {
            for path in writes_to(name, input) {
                last.insert(path.trim().trim_start_matches("./").to_string(), index);
            }
        }
    }
    last
}

/// A running count of world-changing tool calls, indexed so that
/// `counts[b] - counts[a]` is how many ran in messages `a..b`.
///
/// Two identical reads only ask the same question if nothing moved underneath
/// them. Anything whose repeat does not supersede — a write, a command, an MCP
/// call — is treated as having moved something, which is the conservative
/// reading and the correct one for `edit_file`.
fn mutations_before(messages: &[Message], repeats_supersede: &dyn Fn(&str) -> bool) -> Vec<usize> {
    let mut counts = Vec::with_capacity(messages.len() + 1);
    let mut running = 0;
    counts.push(0);
    for message in messages {
        running += message
            .tool_uses()
            .filter(|(_, name, _)| !repeats_supersede(name))
            .count();
        counts.push(running);
    }
    counts
}

fn superseded_note(name: &str) -> String {
    format!(
        "[dropped: `{name}` was called again later with the same input and nothing changed the \
         answer in between, so that result — further down — is this one.]"
    )
}

fn squeeze(content: &str, name: &str) -> String {
    let head = head_lines(content, SQUEEZE_HEAD_BYTES);
    let note = squeeze_note(name, content.len() - head.len(), content.len());
    format!("{head}\n{note}")
}

fn squeeze_note(name: &str, dropped: usize, total: usize) -> String {
    format!(
        "[shortened: {dropped} of {total} characters of this older `{name}` result were dropped \
         to fit the context window. Call `{name}` again if you need the rest.]"
    )
}

/// A prefix of `text` no longer than `max` bytes, cut at a line break where
/// there is one to cut at and a character boundary otherwise.
fn head_lines(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    // Cutting mid-line is legible but cutting at one is more so, as long as it
    // does not cost most of the excerpt.
    match text[..end].rfind('\n') {
        Some(newline) if newline > max / 2 => &text[..newline],
        _ => &text[..end],
    }
}

/// ~4 characters per token, the standard approximation for English and code.
///
/// Public so that anything reporting on a transcript — `taurus usage`, the
/// token counter — arrives at the same numbers the compaction trigger does. Two
/// estimators would disagree, and the one the user sees would be the wrong one.
pub fn estimate_tokens(text: &str) -> u32 {
    (text.len() / 4) as u32
}

/// How long `value` is as compact JSON, without building the string.
///
/// Exactly what `value.to_string().len()` says — serde_json's own formatter
/// writes it — but to a writer that only counts. The estimates below walk the
/// whole history two or three times an iteration, and every tool call's
/// arguments and every structured result were serialized into a string each
/// time only to be measured and thrown away.
fn json_len(value: &serde_json::Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // A writer that only counts cannot fail, and a `Value` always serializes.
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// What a tool's answer costs, in the character units everything here budgets
/// in.
///
/// An image inside a tool result is charged the same flat 4,000 characters an
/// attached one is, and for the same reason: its real cost has nothing to do
/// with the length of its base64. Counting the base64 instead would put a
/// small screenshot at ten times what the model is billed for it and a large
/// one at a hundred, and the compaction trigger reading those numbers would
/// summarize a conversation that had plenty of room left.
pub fn output_chars(output: &taurus_provider::ToolOutput) -> usize {
    use taurus_provider::ToolResultBlock;
    output
        .as_slice()
        .iter()
        .map(|block| match block {
            ToolResultBlock::Text { text } => text.len(),
            ToolResultBlock::Json { value } => json_len(value),
            ToolResultBlock::Image { .. } => 4000,
        })
        .sum()
}

/// What a single block costs, on the same basis.
pub fn estimate_block(block: &ContentBlock) -> u32 {
    match block {
        ContentBlock::Text { text } => estimate_tokens(text),
        // As in `estimate_message`: unsigned reasoning isn't resent.
        ContentBlock::Thinking { text, signature } => {
            if signature.is_some() {
                estimate_tokens(text)
            } else {
                0
            }
        }
        ContentBlock::ToolResult { content, .. } => (output_chars(content) / 4) as u32,
        ContentBlock::ToolUse { name, input, .. } => {
            estimate_tokens(name) + (json_len(input) / 4) as u32
        }
        // Images cost far more than their base64 length suggests; a flat
        // estimate is closer than counting characters.
        ContentBlock::Image { .. } => 1000,
    }
}

/// What a whole message costs, blocks plus the envelope around them.
///
/// Public for the same reason [`estimate_tokens`] is: `taurus usage` reports on
/// a transcript the compaction trigger is also measuring, and summing blocks
/// without the envelope would have the two disagree by four tokens a message —
/// small, and exactly the kind of small that makes a user distrust the number.
pub fn estimate_message(message: &Message) -> u32 {
    let chars: usize = message
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.len(),
            // Only signed thinking goes back on every request (Anthropic and
            // Gemini, which require it). Unsigned reasoning is never sent by
            // those, and the chat-completions and Ollama adapters replay it for
            // the turn in progress only, so counted forever it grew the
            // estimate by a local thinking model's whole reasoning: compaction
            // for context that was never in any request. The current turn's
            // replay is left to calibration, which corrects upward from what
            // the provider reports.
            ContentBlock::Thinking { text, signature } => {
                if signature.is_some() {
                    text.len()
                } else {
                    0
                }
            }
            ContentBlock::ToolResult { content, .. } => output_chars(content),
            ContentBlock::ToolUse { name, input, .. } => name.len() + json_len(input),
            ContentBlock::Image { .. } => 4000,
        })
        .sum();
    // Per-message envelope overhead (role tokens, delimiters).
    (chars / 4) as u32 + 4
}

/// Splits history into the part to summarize and the part to keep verbatim.
///
/// The tail is kept whole, and never split between an assistant's tool call
/// and the result that answers it: a dangling tool result confuses every
/// provider and a dangling tool call makes some of them error outright.
pub fn split_for_compaction(
    messages: &[Message],
    keep_recent: usize,
    keep_tokens: u32,
) -> (usize, usize) {
    let kept = tail_within(messages, keep_recent, keep_tokens);
    if messages.len() <= kept {
        return (0, messages.len());
    }
    let mut boundary = messages.len() - kept;

    // Walk forward off any tool result whose call would be left behind.
    while boundary < messages.len() && starts_with_tool_result(&messages[boundary]) {
        boundary += 1;
    }
    (boundary, messages.len() - boundary)
}

/// The fewest recent messages the model is left with, whatever they cost.
///
/// Below this the tail stops being context and starts being a fragment: one
/// exchange is the call the model just made and the answer it got, and taking
/// that away to save room would leave it summarizing its way around the thing
/// it is in the middle of.
pub(crate) const MIN_KEEP: usize = 2;

/// How many of the most recent messages to keep verbatim.
///
/// A count alone cannot promise progress. Eight recent messages can be eight
/// large tool results — a shape that got likelier when a search grew the
/// option to bring context back with it — and a tail bigger than the budget
/// means compaction summarizes the head, achieves nothing, and is asked for
/// again on the next iteration, and the one after that.
///
/// So the count is a ceiling and the tokens are the real bound, with a floor
/// under both: whichever of the three binds first wins.
fn tail_within(messages: &[Message], keep_recent: usize, keep_tokens: u32) -> usize {
    let mut kept = 0usize;
    let mut spent = 0u32;
    for message in messages.iter().rev().take(keep_recent) {
        let cost = estimate_message(message);
        if kept >= MIN_KEEP && spent.saturating_add(cost) > keep_tokens {
            break;
        }
        spent = spent.saturating_add(cost);
        kept += 1;
    }
    kept
}

fn starts_with_tool_result(message: &Message) -> bool {
    message.role == Role::User
        && message
            .content
            .first()
            .is_some_and(|b| matches!(b, ContentBlock::ToolResult { .. }))
}

#[cfg(test)]
mod repeated_id_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_index_and_the_request_pair_a_repeated_id_the_same_way() {
        // An old call left unanswered, its id reused, then a batch under one id
        // answered in order.
        let read = |path: &str| ContentBlock::tool_use("x", "read_file", json!({"path": path}));
        let messages = vec![
            Message::new(Role::Assistant, vec![read("old")]),
            Message::user("carry on"),
            Message::new(Role::Assistant, vec![read("a"), read("b")]),
            Message::new(
                Role::User,
                vec![
                    ContentBlock::tool_result("x", "of a"),
                    ContentBlock::tool_result("x", "of b"),
                ],
            ),
        ];
        let (call_of, _) = index_calls(&messages);
        let unique = taurus_provider::with_unique_tool_ids(messages.clone());
        let id_of_path = |path: &str| {
            unique
                .iter()
                .flat_map(Message::tool_uses)
                .find(|(_, _, input)| input["path"] == path)
                .map(|(id, _, _)| id.to_string())
                .unwrap()
        };
        for (position, path) in [(0, "a"), (1, "b")] {
            assert_eq!(call_of[&(3, position)].target.as_deref(), Some(path));
            let ContentBlock::ToolResult { tool_use_id, .. } = &unique[3].content[position] else {
                panic!("a result");
            };
            assert_eq!(*tool_use_id, id_of_path(path));
        }
    }

    #[test]
    fn a_result_answers_the_nearest_call_under_its_id() {
        // What an older prompted transcript holds: every round's call is
        // `ptc_1`. The read of `a` must not read as superseded by those of `b`.
        let round = |path: &str, body: String| {
            [
                Message::new(
                    Role::Assistant,
                    vec![ContentBlock::tool_use(
                        "ptc_1",
                        "read_file",
                        json!({"path": path}),
                    )],
                ),
                Message::new(Role::User, vec![ContentBlock::tool_result("ptc_1", body)]),
            ]
        };
        let mut session = Session::new("m");
        for (path, body) in [("a", "A"), ("b", "B"), ("b", "B")] {
            session.messages.extend(round(path, body.repeat(2_000)));
        }
        session.messages.push(Message::user("next"));

        // Every older result is in reach, and nothing but a repeat is cut below
        // the squeeze floor's concern: the first `a` keeps its head either way.
        session.trim_tool_results(1, &|_| true);

        let ContentBlock::ToolResult { content, .. } = &session.messages[1].content[0] else {
            panic!("a result");
        };
        let text = content.to_text();
        assert!(!text.contains("[dropped"), "{text}");
        assert!(text.starts_with('A'), "{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the context estimate costs over a long session: 300 messages, a
    /// hundred `write_file` calls with 1 KB of arguments and a 4 KB result
    /// each. The loop walks the whole history two or three times an iteration,
    /// so this grows with the session. Ignored, because only a release build's
    /// numbers mean anything. See `docs/development.md`.
    #[test]
    #[ignore]
    fn estimate_cost_on_a_long_session() {
        use taurus_provider::{Role, ToolOutput};
        let mut session = Session::new("m");
        let content = "fn main() { println!(\"hello\"); }\n".repeat(28);
        for turn in 0..100 {
            session.push(Message::user(format!(
                "turn {turn}: change the handler and run the tests"
            )));
            session.push(Message::new(
                Role::Assistant,
                vec![ContentBlock::tool_use(
                    format!("t{turn}"),
                    "write_file",
                    serde_json::json!({"path": format!("src/module_{turn}.rs"), "content": content}),
                )],
            ));
            let output = if turn % 2 == 0 {
                ToolOutput::text("x".repeat(4096))
            } else {
                ToolOutput::json(serde_json::json!({
                    "columns": ["name", "count", "share"],
                    "rows": (0..40)
                        .map(|i| serde_json::json!([format!("item {i}"), i * 7, i as f64 / 40.0]))
                        .collect::<Vec<_>>(),
                }))
            };
            session.push(Message::new(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: format!("t{turn}"),
                    content: output,
                    is_error: false,
                }],
            ));
        }
        let first = session.estimated_tokens();
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(session.estimated_tokens());
        }
        eprintln!(
            "1,000 walks over {} messages ({first} tokens): {:.1?}",
            session.messages.len(),
            t.elapsed()
        );
    }

    #[test]
    fn json_len_is_what_serializing_would_have_measured() {
        use serde_json::json;
        for value in [
            json!(null),
            json!(true),
            json!(0),
            json!(-12),
            json!(u64::MAX),
            json!(i64::MIN),
            json!(1.5),
            json!(1e-7),
            json!(f64::MAX),
            json!(""),
            json!("quote \" backslash \\ newline \n tab \t bell \u{7}"),
            json!("ünïcödé ✓ 🦀"),
            json!([]),
            json!({}),
            json!([1, "two", [3], {"four": 4}]),
            json!({"path": "src/lib.rs", "content": "fn main() {}\n", "nested": {"a": [null, false, 2.25]}}),
        ] {
            assert_eq!(json_len(&value), value.to_string().len(), "{value}");
        }
    }

    fn tool_call() -> Message {
        Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                "t1",
                "read_file",
                serde_json::json!({}),
            )],
        )
    }

    fn tool_result() -> Message {
        Message::new(Role::User, vec![ContentBlock::tool_result("t1", "body")])
    }

    fn call(id: &str, name: &str, path: &str) -> Message {
        Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                id,
                name,
                serde_json::json!({ "path": path }),
            )],
        )
    }

    fn result(id: &str, body: &str) -> Message {
        Message::new(Role::User, vec![ContentBlock::tool_result(id, body)])
    }

    /// Stands in for the registry: the read-only tools whose repeat asks the
    /// same question again. Everything else — `shell`, `edit_file`, an MCP
    /// call — answers a moment rather than a question.
    fn reads(name: &str) -> bool {
        matches!(name, "read_file" | "grep" | "list_dir")
    }

    fn body_of(message: &Message) -> String {
        match &message.content[0] {
            ContentBlock::ToolResult { content, .. } => content.to_text().into_owned(),
            other => panic!("expected a tool result, got {other:?}"),
        }
    }

    /// Long enough to be worth shortening.
    fn bulky() -> String {
        "some output line\n".repeat(200)
    }

    /// The three ranks, one result each, in age order opposite to the order
    /// they should go in: the file read twice is oldest, the stale one newest.
    fn ranked() -> Session {
        let mut session = Session::new("m");
        let again = Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                "c2",
                "read_file",
                // Another window on the same file: a second look, not a repeat.
                serde_json::json!({ "path": "c.rs", "offset": 40 }),
            )],
        );
        session.messages = vec![
            Message::user("work on it"),
            call("c1", "read_file", "c.rs"),
            result("c1", &bulky()),
            again,
            result("c2", "short"),
            call("b1", "read_file", "b.rs"),
            result("b1", &bulky()),
            call("a1", "read_file", "./a.rs"),
            result("a1", &bulky()),
            call("w1", "edit_file", "a.rs"),
            result("w1", "Edited a.rs"),
            Message::assistant("done"),
        ];
        session
    }

    fn rules_with_writes<R>(run: impl FnOnce(&TrimRules) -> R) -> R {
        let writes = |name: &str, input: &serde_json::Value| match name {
            "edit_file" => vec![input["path"].as_str().unwrap_or_default().to_string()],
            _ => Vec::new(),
        };
        run(&TrimRules {
            repeats_supersede: &reads,
            writes_to: &writes,
        })
    }

    fn cut(session: &Session, index: usize) -> bool {
        body_of(&session.messages[index]).contains("[shortened:")
    }

    #[test]
    fn a_stale_read_goes_first_and_a_file_read_twice_goes_last() {
        let mut session = ranked();
        // One result's worth at a time: each target is a token under where the
        // estimate stands, so exactly one cut reaches it.
        let one = |session: &mut Session| {
            let target = session.estimated_tokens() - 1;
            rules_with_writes(|rules| session.trim_toward(1, rules, target))
        };

        assert_eq!(one(&mut session).results, 1);
        assert!(
            cut(&session, 8),
            "a.rs, edited since it was read, goes first"
        );
        assert!(!cut(&session, 6) && !cut(&session, 2));

        one(&mut session);
        assert!(cut(&session, 6), "b.rs, read once, next");
        assert!(!cut(&session, 2), "c.rs, read twice, is still whole");

        one(&mut session);
        assert!(cut(&session, 2), "and c.rs last");
    }

    #[test]
    fn trimming_stops_at_its_target() {
        let mut session = ranked();
        let before = session.estimated_tokens();
        let trimmed = rules_with_writes(|rules| session.trim_toward(1, rules, before - 1));
        assert_eq!(trimmed.results, 1);
        assert!(session.estimated_tokens() < before);
        // Already under it: nothing to do.
        let now = session.estimated_tokens();
        let trimmed = rules_with_writes(|rules| session.trim_toward(1, rules, now + 10));
        assert!(trimmed.is_empty());
    }

    #[test]
    fn a_target_of_zero_cuts_everything_it_can() {
        let mut session = ranked();
        rules_with_writes(|rules| session.trim_toward(1, rules, 0));
        assert!(cut(&session, 2) && cut(&session, 6) && cut(&session, 8));
    }

    #[test]
    fn a_repeated_call_drops_the_earlier_answer() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "read_file", "a.rs"),
            result("t2", &bulky()),
            Message::assistant("done"),
        ];
        let trimmed = session.trim_tool_results(2, &reads);
        assert!(!trimmed.is_empty());
        assert!(body_of(&session.messages[1]).contains("called again later"));
        // The answer that is still current survives untouched.
        assert_eq!(body_of(&session.messages[3]), bulky());
    }

    /// A call that thought first, the way Anthropic's newer models reply.
    fn signed_call(id: &str, path: &str, signature: &str) -> Message {
        let mut message = call(id, "read_file", path);
        message.content.insert(
            0,
            ContentBlock::Thinking {
                text: "weighing it".into(),
                signature: Some(signature.into()),
            },
        );
        message
    }

    fn signatures(session: &Session) -> Vec<Option<&str>> {
        session
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|block| match block {
                ContentBlock::Thinking { signature, .. } => Some(signature.as_deref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_cut_lets_go_of_the_reasoning_written_after_it_and_only_that() {
        let mut session = Session::new("m");
        session.messages = vec![
            signed_call("t1", "a.rs", "sig-before"),
            result("t1", &bulky()),
            signed_call("t2", "a.rs", "sig-after"),
            result("t2", &bulky()),
            Message::assistant("done"),
        ];
        assert!(!session.trim_tool_results(2, &reads).is_empty());
        // Message 1 was cut. The block before it was written against what is
        // still there; the one after it, against a result that now reads
        // differently.
        assert_eq!(signatures(&session), vec![Some("sig-before"), None]);
    }

    #[test]
    fn nothing_cut_is_nothing_let_go() {
        let mut session = Session::new("m");
        session.messages = vec![
            signed_call("t1", "a.rs", "sig-1"),
            result("t1", "short"),
            signed_call("t2", "b.rs", "sig-2"),
            result("t2", "short"),
            Message::assistant("done"),
        ];
        assert!(session.trim_tool_results(2, &reads).is_empty());
        assert_eq!(signatures(&session), vec![Some("sig-1"), Some("sig-2")]);
    }

    #[test]
    fn a_summary_lets_go_of_the_reasoning_in_the_tail_it_keeps() {
        let mut session = Session::new("m");
        session.messages = vec![
            signed_call("t1", "a.rs", "sig-1"),
            result("t1", "short"),
            signed_call("t2", "b.rs", "sig-2"),
            result("t2", "short"),
        ];
        session.summarize_front(2, Message::user("what happened so far"));
        assert_eq!(signatures(&session), vec![None]);
        // The reasoning itself is still there to read.
        assert!(matches!(
            &session.messages[1].content[0],
            ContentBlock::Thinking { text, .. } if text == "weighing it"
        ));
    }

    #[test]
    fn a_changed_prefix_lets_go_of_every_signature() {
        let mut session = Session::new("m");
        session.messages = vec![signed_call("t1", "a.rs", "sig-1"), result("t1", "short")];
        // The first request sets it; the same one again changes nothing.
        assert_eq!(session.note_prefix(7), 0);
        assert_eq!(session.note_prefix(7), 0);
        assert_eq!(signatures(&session), vec![Some("sig-1")]);
        assert_eq!(session.note_prefix(8), 1);
        assert_eq!(signatures(&session), vec![None]);
    }

    #[test]
    fn a_different_input_is_not_a_repeat() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", "short"),
            call("t2", "read_file", "b.rs"),
            result("t2", "short"),
            Message::assistant("done"),
        ];
        session.trim_tool_results(2, &reads);
        assert_eq!(body_of(&session.messages[1]), "short");
    }

    #[test]
    fn an_old_bulky_result_keeps_its_head_and_says_what_went() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "shell", "x"),
            result("t1", &bulky()),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        let trimmed = session.trim_tool_results(2, &reads);
        assert_eq!(trimmed.results, 1);
        assert!(trimmed.tokens_saved > 0);

        let body = body_of(&session.messages[1]);
        assert!(body.starts_with("some output line"), "{body}");
        assert!(body.contains("shortened"), "{body}");
        assert!(body.len() < bulky().len() / 2, "{body}");
    }

    /// The trigger fires on every iteration once history is large, so this runs
    /// repeatedly over the same messages. A second pass that shortened them
    /// again would erode the conversation a little at a time until nothing of
    /// it was left.
    ///
    /// The long name is the case that matters: the note names its tool twice,
    /// so a fixed threshold that clears head-plus-note for `shell` does not
    /// clear it for anything namespaced, and those results would shrink a
    /// little on every pass while reporting a character count that was already
    /// wrong.
    #[test]
    fn trimming_twice_changes_nothing_the_second_time() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "read_file", "a.rs"),
            result("t2", &bulky()),
            call("t3", "shell", "cargo test"),
            result("t3", &bulky()),
            call(
                "t4",
                "mcp__documentation__search_reference_articles",
                "a.rs",
            ),
            result("t4", &bulky()),
            Message::assistant("a"),
            Message::assistant("b"),
        ];

        assert!(!session.trim_tool_results(2, &reads).is_empty());
        let after_one = session.messages.clone();

        assert!(session.trim_tool_results(2, &reads).is_empty());
        assert_eq!(session.messages, after_one);
    }

    /// The read → edit → read loop. The two reads have the same signature and
    /// different answers, and the first one is the only record of what the file
    /// held before the edit.
    #[test]
    fn a_repeat_across_an_edit_does_not_supersede() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "edit_file", "a.rs"),
            result("t2", "edited"),
            call("t3", "read_file", "a.rs"),
            result("t3", &bulky()),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        session.trim_tool_results(2, &reads);

        let body = body_of(&session.messages[1]);
        assert!(!body.contains("dropped:"), "{body}");
        // Shortened for age is still fine — the head of the pre-edit file
        // survives, which is what the note about it promises.
        assert!(body.starts_with("some output line"), "{body}");
    }

    /// Run a suite, fix, run it again: the first result is the failure the fix
    /// was for, and "this one said the same thing" is the one thing it did not.
    #[test]
    fn a_repeated_command_does_not_supersede() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "shell", "cargo test"),
            result("t1", &bulky()),
            call("t2", "shell", "cargo test"),
            result("t2", &bulky()),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        session.trim_tool_results(2, &reads);

        let body = body_of(&session.messages[1]);
        assert!(!body.contains("dropped:"), "{body}");
        assert!(body.starts_with("some output line"), "{body}");
    }

    /// A turn canceled between the model's call and the tool's answer leaves
    /// the call in history with nothing behind it. Superseding to it would
    /// delete the only real output and point at a result that is not there.
    #[test]
    fn an_unanswered_repeat_supersedes_nothing() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "read_file", "a.rs"),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        session.trim_tool_results(2, &reads);

        let body = body_of(&session.messages[1]);
        assert!(!body.contains("dropped:"), "{body}");
        assert!(body.starts_with("some output line"), "{body}");
    }

    /// A repeat that failed leaves the earlier result the only one that ever
    /// worked.
    #[test]
    fn a_failed_repeat_supersedes_nothing() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "read_file", "a.rs"),
            Message::new(Role::User, vec![ContentBlock::tool_error("t2", "gone")]),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        session.trim_tool_results(2, &reads);

        let body = body_of(&session.messages[1]);
        assert!(!body.contains("dropped:"), "{body}");
        assert!(body.starts_with("some output line"), "{body}");
    }

    #[test]
    fn recent_results_are_left_alone() {
        let mut session = Session::new("m");
        session.messages = vec![call("t1", "shell", "x"), result("t1", &bulky())];
        assert!(session.trim_tool_results(8, &reads).is_empty());
        assert_eq!(body_of(&session.messages[1]), bulky());
    }

    #[test]
    fn a_short_result_is_not_worth_shortening() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "shell", "x"),
            result("t1", "ok"),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        assert!(session.trim_tool_results(2, &reads).is_empty());
        assert_eq!(body_of(&session.messages[1]), "ok");
    }

    #[test]
    fn failures_survive_trimming() {
        let mut session = Session::new("m");
        let message = bulky();
        session.messages = vec![
            call("t1", "shell", "x"),
            Message::new(Role::User, vec![ContentBlock::tool_error("t1", &message)]),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        assert!(session.trim_tool_results(2, &reads).is_empty());
        assert_eq!(body_of(&session.messages[1]), message);
    }

    #[test]
    fn trimming_leaves_every_call_paired_with_a_result() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "read_file", "a.rs"),
            result("t1", &bulky()),
            call("t2", "read_file", "a.rs"),
            result("t2", &bulky()),
            Message::assistant("done"),
        ];
        let before = session.messages.len();
        session.trim_tool_results(1, &reads);

        assert_eq!(session.messages.len(), before);
        for id in ["t1", "t2"] {
            assert!(
                session.messages.iter().any(|m| m.content.iter().any(|b| {
                    matches!(b, ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == id)
                })),
                "the result for {id} must still be there"
            );
        }
    }

    #[test]
    fn trimming_lowers_the_estimate_it_reports_lowering() {
        let mut session = Session::new("m");
        session.messages = vec![
            call("t1", "shell", "x"),
            result("t1", &bulky()),
            Message::assistant("a"),
            Message::assistant("b"),
        ];
        let before = session.estimated_tokens();
        let trimmed = session.trim_tool_results(2, &reads);
        let after = session.estimated_tokens();

        assert!(after < before);
        // Both round chars down to tokens, just at different points, so they
        // agree to within the rounding rather than exactly.
        assert!(
            (before - after).abs_diff(trimmed.tokens_saved) <= 1,
            "reported {} saved, estimate fell by {}",
            trimmed.tokens_saved,
            before - after
        );
    }

    #[test]
    fn estimate_grows_with_content() {
        let mut session = Session::new("m");
        let small = session.estimated_tokens();
        session.push(Message::user("x".repeat(4000)));
        assert!(session.estimated_tokens() > small + 900);
    }

    #[test]
    fn usage_accumulates_across_turns() {
        let mut session = Session::new("m");
        session.add_usage(
            "p",
            "m",
            TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            },
        );
        session.add_usage(
            "p",
            "m",
            TokenUsage {
                input_tokens: 3,
                output_tokens: 2,
                ..Default::default()
            },
        );
        assert_eq!(session.usage.total(), 20);
    }

    #[test]
    fn usage_is_kept_by_model_as_well_as_in_total() {
        let mut session = Session::new("m");
        let one = TokenUsage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        };
        session.add_usage("anthropic", "big", one);
        session.add_usage("anthropic", "big", one);
        // A delegate on another backend, handed back as its own spend.
        let mut delegated = Spend::default();
        delegated.add("ollama", "small", &one);
        session.add_spend(&delegated);

        assert_eq!(session.usage.total(), 45);
        assert_eq!(session.spend.total(), session.usage);
        let by_model: Vec<(&str, u32)> = session
            .spend
            .0
            .iter()
            .map(|s| (s.model.as_str(), s.usage.total()))
            .collect();
        assert_eq!(by_model, [("big", 30), ("small", 15)]);
    }

    #[test]
    fn usage_keeps_the_cache_and_reasoning_counts() {
        // Summing only input and output told a cached Anthropic session it had
        // read nothing from the cache, however much it had.
        let mut session = Session::new("m");
        session.add_usage(
            "p",
            "m",
            TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_input_tokens: Some(700),
                cache_creation_input_tokens: Some(40),
                reasoning_tokens: Some(12),
            },
        );
        // A turn on a backend that reports none of them adds nothing to them.
        session.add_usage(
            "p",
            "m",
            TokenUsage {
                input_tokens: 3,
                output_tokens: 2,
                ..Default::default()
            },
        );
        assert_eq!(session.usage.cache_read_input_tokens, Some(700));
        assert_eq!(session.usage.cache_creation_input_tokens, Some(40));
        assert_eq!(session.usage.reasoning_tokens, Some(12));
        assert_eq!(session.usage.total(), 20);
    }

    #[test]
    fn a_tail_of_large_messages_is_cut_short_by_its_cost() {
        // Eight recent messages can be eight large tool results, and a tail
        // bigger than the budget means compaction summarizes the head,
        // achieves nothing, and is asked again on the next iteration.
        let messages: Vec<Message> = (0..8)
            .map(|i| Message::user(format!("{i}{}", "x".repeat(4_000))))
            .collect();

        // A thousand tokens buys one of these, and the floor buys the second.
        let (dropped, kept) = split_for_compaction(&messages, 8, 1_000);
        assert_eq!(kept, MIN_KEEP);
        assert_eq!(dropped, messages.len() - MIN_KEEP);

        // Given room, the count is what binds.
        let (_, roomy) = split_for_compaction(&messages, 8, u32::MAX);
        assert_eq!(roomy, 8);
    }

    #[test]
    fn the_tail_never_falls_below_one_exchange() {
        // Below this the tail stops being context and starts being a fragment.
        let messages = vec![
            Message::user("a"),
            Message::assistant("b"),
            Message::user(format!("huge {}", "x".repeat(100_000))),
        ];
        let (_, kept) = split_for_compaction(&messages, 8, 10);
        assert_eq!(kept, MIN_KEEP);
    }

    #[test]
    fn nothing_is_dropped_when_history_is_short() {
        let messages = vec![Message::user("a"), Message::assistant("b")];
        assert_eq!(split_for_compaction(&messages, 6, u32::MAX), (0, 2));
    }

    #[test]
    fn compaction_never_orphans_a_tool_result() {
        // Boundary would land on the tool result, separating it from the call.
        let messages = vec![
            Message::user("a"),
            tool_call(),
            tool_result(),
            Message::assistant("done"),
        ];
        let (dropped, kept) = split_for_compaction(&messages, 2, u32::MAX);
        assert_eq!(dropped + kept, messages.len());
        assert!(
            !starts_with_tool_result(&messages[dropped]),
            "kept history must not begin with an orphan tool result"
        );
    }

    #[test]
    fn consecutive_tool_results_are_all_skipped() {
        let messages = vec![
            Message::user("a"),
            tool_call(),
            tool_result(),
            tool_result(),
            Message::assistant("done"),
        ];
        let (dropped, _) = split_for_compaction(&messages, 3, u32::MAX);
        assert!(!starts_with_tool_result(&messages[dropped]));
    }

    /// A session whose history estimates to at least `tokens`.
    fn sized(tokens: u32) -> Session {
        let mut session = Session::new("m");
        session.push(Message::user("z".repeat(tokens as usize * 4)));
        session
    }

    #[test]
    fn an_unmeasured_session_corrects_nothing() {
        // The estimate is all there is, so it is the answer. Guessing a
        // correction would be guessing at a tokenizer nobody has met yet.
        let session = sized(2_000);
        assert_eq!(session.calibration(), 1.0);
        assert_eq!(session.calibrated(1_000), 1_000);
    }

    #[test]
    fn the_correction_is_what_the_provider_counted_over_what_was_estimated() {
        let mut session = sized(2_000);
        let estimated = session.estimated_tokens();
        // A backend that counted half again what four-characters-a-token
        // predicted for the messages, on top of a 300-token fixed part.
        session.record_request((estimated as f32 * 1.5) as u32 + 300, 300);

        assert!((session.calibration() - 1.5).abs() < 0.01);
        // And it applies to a slice of the history, not only to all of it.
        // That is the whole reason this is a ratio: the reading was taken on
        // the whole conversation, and the question asked of it is about eight
        // messages.
        assert_eq!(session.calibrated(1_000), 1_500);
    }

    #[test]
    fn a_reading_with_no_anchor_corrects_nothing() {
        // What a session stored before the anchor was recorded deserializes
        // to. Correcting by `input_tokens / estimated_messages` here would
        // charge the whole fixed part to the messages and compact a turn that
        // had room.
        let mut session = sized(2_000);
        let estimated = session.estimated_tokens();
        session.last_request = Some(Measured {
            input_tokens: estimated + 4_000,
            estimated_messages: estimated,
            estimated_overhead: 0,
            before: None,
            span: None,
        });
        assert_eq!(session.calibration(), 1.0);
    }

    #[test]
    fn too_little_history_to_read_anything_from_corrects_nothing() {
        // Two short messages against a large fixed part: the ratio here is
        // almost entirely a statement about the anchor's error, amplified by
        // dividing by a small number.
        let mut session = Session::new("m");
        session.push(Message::user("hello"));
        session.record_request(4_200, 4_000);
        assert_eq!(
            session.calibration(),
            1.0,
            "a reading this small is noise, not a measurement"
        );
    }

    #[test]
    fn an_anchor_larger_than_the_whole_request_corrects_nothing() {
        // What a stale reading looks like after the tool set grew. The
        // subtraction would go negative, and a ratio built on it would invert
        // the correction rather than merely get its size wrong.
        let mut session = sized(2_000);
        session.record_request(1_000, 4_000);
        assert_eq!(session.calibration(), 1.0);
    }

    #[test]
    fn a_wild_reading_is_held_inside_the_bounds() {
        let mut session = sized(2_000);
        let estimated = session.estimated_tokens();

        // Far denser than any tokenizer: the anchor must be wrong.
        session.record_request(estimated * 40, 300);
        assert_eq!(session.calibration(), CALIBRATION_BOUNDS.1);

        // And the other way. An estimate that already covers the count is not
        // evidence to spend history on — the floor keeps the budget honest
        // when the anchor is the thing that is off.
        session.record_request(estimated / 2 + 300, 300);
        assert_eq!(session.calibration(), CALIBRATION_BOUNDS.0);
    }

    #[test]
    fn a_small_window_calibrates_from_the_span_it_can_reach() {
        // The 8k shape the evals ended on: about 3,500 tokens of tool schemas
        // and system prompt, misestimated a little, a short request, then a
        // read of a file of numbers the backend counts at 2.3 tokens for each
        // one estimated. The messages have about 2,600 tokens of room, so the
        // step between the two readings is under the fixed 2,000 a large
        // window waits for, and the reading was thrown away.
        const DENSITY: f32 = 2.3;
        let (anchor, real) = (3_500, 3_900);
        let reading = |room: Option<u32>| {
            let mut session = sized(100);
            let early = session.estimated_tokens();
            session.record_request_within((early as f32 * DENSITY) as u32 + real, anchor, room);
            session.push(Message::user("7".repeat(1_400 * 4)));
            let later = session.estimated_tokens();
            session.record_request_within((later as f32 * DENSITY) as u32 + real, anchor, room);
            session.calibration()
        };

        assert_eq!(reading(None), 1.0, "a large window still waits for 2,000");
        let small = reading(Some(2_600));
        assert!((small - DENSITY).abs() < 0.05, "{small}");
    }

    #[test]
    fn the_span_scales_with_the_room_between_its_bounds() {
        assert_eq!(calibration_span(2_600), 650);
        assert_eq!(calibration_span(200), MIN_SMALL_SPAN);
        assert_eq!(calibration_span(150_000), MIN_CALIBRATION_SPAN);
    }

    #[test]
    fn two_readings_cancel_what_the_anchor_got_wrong() {
        // The first turn that reported a window it had not filled: a
        // workspace's tool schemas estimated at 30,000 tokens and really
        // 40,000, and a tokenizer 1.25 times denser than the estimate over the
        // messages. A lone reading early in the turn charges the missing
        // 10,000 to a few thousand tokens of messages.
        const DENSITY: f32 = 1.25;
        let (anchor, real) = (30_000, 40_000);
        let mut session = sized(3_000);
        let early = session.estimated_tokens();
        session.record_request((early as f32 * DENSITY) as u32 + real, anchor);
        assert_eq!(
            session.calibration(),
            1.0,
            "messages this small beside the fixed part are not a reading"
        );

        // A large read arrives, and the next request is measured too.
        session.push(Message::user("q".repeat(60_000 * 4)));
        let later = session.estimated_tokens();
        session.record_request((later as f32 * DENSITY) as u32 + real, anchor);

        let lone = ((later as f32 * DENSITY) as u32 + real - anchor) as f32 / later as f32;
        assert!(lone > 1.4, "the setup has to fool a lone reading: {lone}");
        assert!(
            (session.calibration() - DENSITY).abs() < 0.01,
            "{} is not the tokenizer",
            session.calibration()
        );
    }

    #[test]
    fn readings_too_close_together_keep_the_older_point() {
        // Two short rounds in a row are too near each other to measure from,
        // and dropping the earlier point for the nearer one would never let
        // the span grow wide enough.
        const DENSITY: f32 = 1.3;
        let overhead = 500;
        let mut session = sized(1_000);
        for _ in 0..4 {
            let estimated = session.estimated_tokens();
            session.record_request((estimated as f32 * DENSITY) as u32 + 2_000, overhead);
            session.push(Message::user("w".repeat(900 * 4)));
        }
        let estimated = session.estimated_tokens();
        session.record_request((estimated as f32 * DENSITY) as u32 + 2_000, overhead);
        assert!(
            (session.calibration() - DENSITY).abs() < 0.01,
            "{}",
            session.calibration()
        );
    }

    #[test]
    fn a_changed_fixed_part_starts_the_line_over() {
        // A tool set that grew between two requests: their difference would
        // charge the new schemas to the messages.
        let mut session = sized(10_000);
        let estimated = session.estimated_tokens();
        session.record_request(estimated + 300, 300);
        session.push(Message::user("v".repeat(10_000 * 4)));
        let estimated = session.estimated_tokens();
        session.record_request((estimated as f32 * 1.2) as u32 + 9_000, 9_000);
        let m = session.last_request.unwrap();
        assert_eq!(m.before, None);
        assert!((session.calibration() - 1.2).abs() < 0.01);
    }

    #[test]
    fn the_prompt_estimate_is_the_corrected_history_plus_the_fixed_part() {
        let mut session = sized(2_000);
        let estimated = session.estimated_tokens();
        session.record_request((estimated as f32 * 1.5) as u32 + 300, 300);

        let expected = (estimated as f32 * 1.5) as u32 + 300;
        let got = session.estimated_prompt_tokens(300);
        assert!(
            got.abs_diff(expected) <= 2,
            "the next request is the same size as the one measured: {got} vs {expected}"
        );
    }

    fn results_text(message: &Message) -> String {
        message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult { content, .. } => Some(content.to_text().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_newest_round_is_cut_to_fit_largest_first() {
        let mut session = Session::new("m");
        session.push(Message::new(
            Role::Assistant,
            vec![
                ContentBlock::tool_use("big", "read_file", serde_json::json!({ "path": "a.rs" })),
                ContentBlock::tool_use("small", "grep", serde_json::json!({ "pattern": "x" })),
            ],
        ));
        session.push(Message::new(
            Role::User,
            vec![
                ContentBlock::tool_result("big", "line\n".repeat(4_000)),
                ContentBlock::tool_result("small", "hit\n".repeat(100)),
            ],
        ));
        let trimmed = session.fit_latest_results(2_000);
        assert_eq!(trimmed.results, 1, "only the big one needed cutting");
        assert!(estimate_message(&session.messages[1]) <= 2_000);
        let text = results_text(&session.messages[1]);
        assert!(
            text.contains("cut to fit: this `read_file` result"),
            "{text}"
        );
        assert!(
            text.contains(&"hit\n".repeat(100)),
            "the small result is whole"
        );
    }

    #[test]
    fn a_round_that_fits_is_left_alone() {
        let mut session = Session::new("m");
        session.push(call("c1", "read_file", "a.rs"));
        session.push(result("c1", "short"));
        assert!(session.fit_latest_results(2_000).is_empty());
    }

    #[test]
    fn nothing_is_cut_below_its_floor() {
        // Too small a target for any result to meet: each is cut to its floor
        // and no further, and the caller is left to say it doesn't fit.
        let mut session = Session::new("m");
        session.push(call("c1", "read_file", "a.rs"));
        session.push(result("c1", &"x".repeat(5_000)));
        session.fit_latest_results(1);
        let again = session.fit_latest_results(1);
        assert!(again.is_empty(), "a second pass finds nothing left to cut");
        assert!(results_text(&session.messages[1]).len() < 1_000);
    }
}
