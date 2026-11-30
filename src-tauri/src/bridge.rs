//! Connects the harness's decision points to the user interface.
//!
//! Three things need a human: a permission prompt, which blocks the tool call
//! until answered; a skill proposal, which blocks nothing; and `ask_user`,
//! which blocks like the first and is delivered like neither.
//!
//! The odd one out is `ask_user`, and deliberately so. The other two emit a
//! Tauri event because the frontend has no other way to hear about them. Its
//! question card arrives on the turn's own event stream, as part of the tool
//! call being announced, which is what puts it in the transcript in the order
//! it was asked. So there is nothing to emit here — only somewhere for the call
//! to wait while the card is on screen.
//!
//! Alongside those decision points, this is also where the backend tells the
//! frontend that something it is showing has moved: [`EVENT_STATUS`] and
//! [`EVENT_SESSION`]. Those carry no question and block nothing. They exist
//! because the frontend used to find out by asking — after a turn, after a
//! click — which meant everything on screen was as old as the last thing the
//! user happened to do.

use std::sync::Arc;

use async_trait::async_trait;
use dashmap::DashMap;
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;
use tracing::warn;

use taurus_agents::proposal::{AgentProposal, AgentProposalSink};
use taurus_core::{Session, TurnRecorder};
use taurus_host::{sessions, SessionLog};
use taurus_skills::proposal::{ProposalSink, SkillProposal};
use taurus_tools::{
    Answer, Asker, PermissionDecision, PermissionPrompt, PermissionRequest, Question,
};

pub const EVENT_PERMISSION_REQUEST: &str = "taurus://permission-request";
pub const EVENT_SKILL_PROPOSAL: &str = "taurus://skill-proposal";
pub const EVENT_AGENT_PROPOSAL: &str = "taurus://agent-proposal";

/// The whole of [`crate::commands::AppStatus`], whenever any of it moves.
///
/// The state carried rather than a nudge to go and fetch it: a "something
/// changed" ping costs a round trip to learn what, and the sender already has
/// the answer in hand.
pub const EVENT_STATUS: &str = "taurus://status";

/// One conversation's listing entry, when it appears or changes.
///
/// Singular on purpose. The frontend merges it into the list it already has,
/// so a turn ending costs one file read rather than a scan of every transcript
/// in the workspace.
pub const EVENT_SESSION: &str = "taurus://session";

/// Whether a conversation is mid-turn, when that changes.
///
/// A turn is no longer something the window can infer from a call it is
/// waiting on: it can reload, or move to another conversation, and the turn
/// carries on either way. So the backend says. Sent when a turn starts and
/// again when it ends, carrying the conversation it belongs to — the frontend
/// merges by id, exactly as it does for [`EVENT_SESSION`].
pub const EVENT_TURN: &str = "taurus://turn";

/// The whole set of files one conversation has changed, when it is cut back.
///
/// A turn reports what it changes on the turn's own event stream, as it changes
/// them, so this exists for the one thing that moves the set the other way: a
/// rewind, which puts files back and drops the turns that touched them.
pub const EVENT_CHANGED: &str = "taurus://changed";

/// Permission prompt backed by the UI.
///
/// A request is parked here keyed by its id, the UI is notified, and the tool
/// call awaits the answer. `respond_permission` completes it.
pub struct UiPermissionPrompt {
    app: AppHandle,
    pending: Arc<DashMap<String, ParkedPrompt>>,
}

/// A permission request waiting for its answer, and what it asked.
///
/// The request is kept so it can be offered again. An event reaches whoever is
/// listening when it's sent, and a page that's still starting up isn't, so a
/// prompt raised in that gap would otherwise wait on a dialog nobody ever drew.
/// See [`outstanding`].
pub struct ParkedPrompt {
    pub request: PermissionRequest,
    pub answer: oneshot::Sender<PermissionDecision>,
    /// When it was asked, because the map has no order and the oldest is the
    /// one to show.
    pub asked: std::time::Instant,
}

/// Every prompt still waiting for an answer, oldest first.
pub fn outstanding(pending: &DashMap<String, ParkedPrompt>) -> Vec<PermissionRequest> {
    let mut parked: Vec<(std::time::Instant, PermissionRequest)> = pending
        .iter()
        .map(|entry| (entry.asked, entry.request.clone()))
        .collect();
    parked.sort_by_key(|(asked, _)| *asked);
    parked.into_iter().map(|(_, request)| request).collect()
}

impl UiPermissionPrompt {
    pub fn new(app: AppHandle, pending: Arc<DashMap<String, ParkedPrompt>>) -> Self {
        Self { app, pending }
    }
}

/// A request parked in one of the pending maps, taken out again however the
/// wait for it ends.
///
/// An answer takes it out, and so does a failed delivery. What neither covers is
/// the wait being dropped — Stop winning the race against the prompt, a turn
/// torn down — and an entry left behind then is a request that can still be
/// answered into nothing, in a map that only grows.
struct Parked<'a, T> {
    pending: &'a DashMap<String, T>,
    id: String,
}

impl<T> Drop for Parked<'_, T> {
    fn drop(&mut self) {
        self.pending.remove(&self.id);
    }
}

#[async_trait]
impl PermissionPrompt for UiPermissionPrompt {
    async fn request(&self, request: PermissionRequest) -> PermissionDecision {
        let id = request.id.clone();
        let (tx, rx) = oneshot::channel();
        self.pending.insert(
            id.clone(),
            ParkedPrompt {
                request: request.clone(),
                answer: tx,
                asked: std::time::Instant::now(),
            },
        );
        let _parked = Parked {
            pending: &self.pending,
            id,
        };

        if let Err(e) = self.app.emit(EVENT_PERMISSION_REQUEST, &request) {
            // With no UI listening the call can never be approved, so deny
            // rather than block the turn forever.
            warn!(error = %e, "could not deliver permission request; denying");
            return PermissionDecision::Deny;
        }

        // Sender dropped: the window closed or the session was torn down.
        rx.await.unwrap_or(PermissionDecision::Deny)
    }
}

/// Where a blocked `ask_user` call waits for the card to be answered.
///
/// Keyed by the tool call's id, which is the same id the card in the transcript
/// was drawn from — so a click on it can find the call it belongs to.
/// `answer_questions` completes it.
pub struct UiAsker {
    pending: Arc<DashMap<String, oneshot::Sender<Vec<Answer>>>>,
}

impl UiAsker {
    pub fn new(pending: Arc<DashMap<String, oneshot::Sender<Vec<Answer>>>>) -> Self {
        Self { pending }
    }
}

#[async_trait]
impl Asker for UiAsker {
    async fn ask(&self, id: &str, _questions: &[Question]) -> Option<Vec<Answer>> {
        let (tx, rx) = oneshot::channel();
        self.pending.insert(id.to_string(), tx);
        let _parked = Parked {
            pending: &self.pending,
            id: id.to_string(),
        };

        // Sender dropped: the window closed, or the session was torn down with a
        // card still on screen. Answering nothing lets the turn finish on its
        // own judgement instead of holding the loop open on a card nobody can
        // reach.
        rx.await.ok()
    }
}

/// Skill proposals surfaced as review cards.
///
/// Submission returns immediately: the agent keeps working while the proposal
/// waits for a human. Approval is handled by `respond_skill_proposal`.
pub struct UiProposalSink {
    app: AppHandle,
    pending: Arc<DashMap<String, SkillProposal>>,
}

impl UiProposalSink {
    pub fn new(app: AppHandle, pending: Arc<DashMap<String, SkillProposal>>) -> Self {
        Self { app, pending }
    }
}

#[async_trait]
impl ProposalSink for UiProposalSink {
    async fn submit(&self, proposal: SkillProposal) {
        self.pending.insert(proposal.id.clone(), proposal.clone());
        if let Err(e) = self.app.emit(EVENT_SKILL_PROPOSAL, &proposal) {
            warn!(error = %e, "could not deliver skill proposal");
        }
    }
}

/// The same, for proposed sub-agents. Approval is handled by
/// `respond_agent_proposal`.
pub struct UiAgentProposalSink {
    app: AppHandle,
    pending: Arc<DashMap<String, AgentProposal>>,
}

impl UiAgentProposalSink {
    pub fn new(app: AppHandle, pending: Arc<DashMap<String, AgentProposal>>) -> Self {
        Self { app, pending }
    }
}

#[async_trait]
impl AgentProposalSink for UiAgentProposalSink {
    async fn submit(&self, proposal: AgentProposal) {
        self.pending.insert(proposal.id.clone(), proposal.clone());
        if let Err(e) = self.app.emit(EVENT_AGENT_PROPOSAL, &proposal) {
            warn!(error = %e, "could not deliver agent proposal");
        }
    }
}

/// Writes the conversation on screen down as it happens, and says when it first
/// lands.
///
/// The agent loop records a turn once per tool round trip and once when it
/// ends, so wiring this in is most of what makes the app's state live: the
/// transcript exists from the moment the question is asked rather than from the
/// moment it is answered.
///
/// The announcement is made exactly once per transcript — when the header is
/// written — because that is the only round that changes what a listing would
/// show. Every later round appends messages nobody is reading off disk; the
/// view of them is the event stream the turn is already sending.
pub struct UiSessionLog {
    app: AppHandle,
    /// Shared with the command that owns the session, which still records the
    /// finished turn under it. One lock, so the two cannot interleave halfway
    /// through a write.
    log: Arc<tokio::sync::Mutex<SessionLog>>,
    id: String,
}

impl UiSessionLog {
    pub fn new(app: AppHandle, log: Arc<tokio::sync::Mutex<SessionLog>>, id: String) -> Self {
        Self { app, log, id }
    }
}

/// A listing entry in the form the window compares it in.
///
/// The window drops a pushed conversation whose workspace is not the one it has
/// open, and it knows that one from the status, which is `plain`. A transcript's
/// header holds the canonical path, which on Windows is `\\?\C:\...`. The
/// two never matched, so on Windows no pushed conversation reached the rail and
/// each one waited for the next full listing.
///
/// Here and not in the listing itself, because the CLI reads a checkpoint store
/// by `SessionMeta::workspace`, and that store is keyed on the canonical path.
pub fn for_the_window(mut meta: sessions::SessionMeta) -> sessions::SessionMeta {
    let plain = taurus_tools::path_guard::plain(std::path::Path::new(&meta.workspace));
    meta.workspace = plain.display().to_string();
    meta
}

#[async_trait]
impl TurnRecorder for UiSessionLog {
    async fn record(&self, session: &Session) {
        // Held by an owned guard so it can go with the write to a blocking
        // thread. The write is disk I/O once per tool round, and the runtime it
        // would otherwise run on is the one carrying the stream.
        let mut log = self.log.clone().lock_owned().await;
        let pending = log.unrecorded(session);
        let id = self.id.clone();
        let announced = tokio::task::spawn_blocking(move || {
            // Read back rather than assembled here, so what the rail shows is
            // what a later listing will show — including how the title was
            // derived and shortened, which is the transcript layer's rule and
            // not this one's.
            log.record_unrecorded(pending)
                .then(|| sessions::meta(&id))
                .flatten()
        })
        .await
        .ok()
        .flatten();
        let Some(meta) = announced else {
            return;
        };
        if let Err(e) = self.app.emit(EVENT_SESSION, &for_the_window(meta)) {
            // The conversation is on disk regardless; the rail catches up on
            // the next thing that lists it.
            warn!(error = %e, "could not announce a new conversation");
        }
    }

    // Off the runtime like `record`. One line each, but each is an open, a
    // blocking file lock (which waits out the CLI writing the same
    // transcript), a check of the tail and a write; and a turn's end also
    // waits for the disk. The runtime they would block is the stream's.
    async fn turn_started(&self, id: &str, continues: bool) {
        let mut log = self.log.clone().lock_owned().await;
        let id = id.to_string();
        let _ = tokio::task::spawn_blocking(move || log.start_turn(&id, continues)).await;
    }

    async fn turn_ended(&self, id: &str, outcome: &str) {
        let mut log = self.log.clone().lock_owned().await;
        let (id, outcome) = (id.to_string(), outcome.to_string());
        let _ = tokio::task::spawn_blocking(move || log.end_turn(&id, &outcome)).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_frontend_listens_for_the_names_this_emits() {
        // Each name is spelled twice, here and in `src/lib/api.ts`. A rename on
        // one side compiles on both and fails only when the app runs: the
        // listener waits for an event nothing sends.
        let api = include_str!("../../src/lib/api.ts");
        for (name, value) in [
            ("EVENT_PERMISSION_REQUEST", EVENT_PERMISSION_REQUEST),
            ("EVENT_SKILL_PROPOSAL", EVENT_SKILL_PROPOSAL),
            ("EVENT_AGENT_PROPOSAL", EVENT_AGENT_PROPOSAL),
            ("EVENT_STATUS", EVENT_STATUS),
            ("EVENT_SESSION", EVENT_SESSION),
            ("EVENT_TURN", EVENT_TURN),
            ("EVENT_CHANGED", EVENT_CHANGED),
            ("EVENT_SPEECH", crate::commands::EVENT_SPEECH),
            ("EVENT_PREVIEW_LOOK", crate::preview::EVENT_PREVIEW_LOOK),
            (
                "EVENT_DOCUMENT_CHANGED",
                crate::canvas_watch::EVENT_DOCUMENT_CHANGED,
            ),
        ] {
            let line = format!("export const {name} = \"{value}\";");
            assert!(api.contains(&line), "src/lib/api.ts has no `{line}`");
        }
        // The menu's is listened for where its commands are.
        let commands = include_str!("../../src/lib/commands.ts");
        let listened = format!("listen<string>(\"{}\"", crate::menu::EVENT);
        assert!(
            commands.contains(&listened),
            "src/lib/commands.ts has no `{listened}`"
        );
    }

    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_pushed_conversation_names_its_workspace_as_the_status_does() {
        let meta: sessions::SessionMeta = serde_json::from_value(serde_json::json!({
            "id": "s1",
            "workspace": r"\\?\C:\Users\me\repo",
            "model": "m",
            "started": 0,
            "updated": 0,
            "title": "",
        }))
        .unwrap();
        assert_eq!(for_the_window(meta).workspace, r"C:\Users\me\repo");
    }

    #[test]
    fn prompts_still_waiting_are_offered_again_oldest_first() {
        let request = |id: &str| -> PermissionRequest {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "tool": "write_file",
                "effect": "write",
                "preview": "",
                "always_scope": "",
                "offer_always": true,
                "input": null,
            }))
            .unwrap()
        };
        let pending = DashMap::new();
        let start = std::time::Instant::now();
        for (id, after) in [("second", 2), ("first", 1), ("third", 3)] {
            pending.insert(
                id.to_string(),
                ParkedPrompt {
                    request: request(id),
                    answer: oneshot::channel().0,
                    asked: start + std::time::Duration::from_secs(after),
                },
            );
        }

        let ids = |pending: &DashMap<String, ParkedPrompt>| -> Vec<String> {
            outstanding(pending).into_iter().map(|r| r.id).collect()
        };
        assert_eq!(ids(&pending), ["first", "second", "third"]);

        // An answered one takes itself out, so it's never offered twice.
        pending.remove("first");
        assert_eq!(ids(&pending), ["second", "third"]);
    }

    #[tokio::test]
    async fn a_question_whose_wait_is_dropped_leaves_nothing_parked() {
        // Stop races the wait and wins, so the wait is dropped rather than
        // answered. An entry left behind is a card that can still be answered
        // into nothing, in a map that only grows. The permission prompt parks
        // its requests through the same guard.
        let pending: Arc<DashMap<String, oneshot::Sender<Vec<Answer>>>> = Arc::new(DashMap::new());
        let asker = Arc::new(UiAsker::new(pending.clone()));
        let waiting = {
            let asker = asker.clone();
            tokio::spawn(async move { asker.ask("call-1", &[]).await })
        };
        for _ in 0..100 {
            if !pending.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            pending.contains_key("call-1"),
            "the question was never parked"
        );

        waiting.abort();
        let _ = waiting.await;
        assert!(
            pending.is_empty(),
            "a dropped wait left its question parked"
        );
    }
}
