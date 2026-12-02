//! Running one turn, for every frontend.
//!
//! [`Host::build_agent`] is where a turn's agent is assembled. This is where
//! the turn around it is driven: the provider looked up, a `/command`
//! expanded, images checked against the model, a plan approved, the
//! transcript attached, the turn started or continued, and a panic caught.
//! Before this existed each frontend did those steps itself, and the copies
//! had drifted: only the app re-read a hand-edited provider config before a
//! turn, only the app caught a panic, and one mistyped `/command` had three
//! different outcomes.
//!
//! What stays in a frontend is what really differs between them: who owns the
//! session and how a second message waits for the first, what reads the
//! events, and what the [`TurnEnd`] becomes there (an exit code, a stop
//! reason, a result to the window).
//!
//! Two halves, because the app needs a gap between them. It refuses a
//! mistyped command or an image the model can't read *before* it queues
//! behind a running turn, and only then takes the conversation's lock. So
//! [`Host::prepare_turn`] needs no session, and [`Host::run_prepared`] takes
//! one. [`Host::run_turn`] is both, for a frontend with no such gap.

use std::sync::atomic::AtomicBool;

use taurus_core::{AgentError, Session, TurnOutcome, TurnRecorder, UiEvent};
use taurus_provider::{ContentBlock, Message, Role};
use tokio::sync::{mpsc, Mutex};
use tracing::error;

use super::*;
use crate::attach::Attachment;
use crate::onscreen::OnScreen;
use crate::sessions::{SessionLog, SharedLog};

/// What a frontend asks for when it starts a turn.
pub struct TurnRequest {
    /// The provider's id in `providers.json`.
    pub provider_id: String,
    pub model: String,
    /// What the person typed. Names the turn and labels its checkpoint, even
    /// when a `/command` expands it into something else on the way to the
    /// model.
    pub text: String,
    /// Sent ahead of the text. Ignored when continuing.
    pub images: Vec<Attachment>,
    /// What the person had open, appended to the prompt. Ignored when
    /// continuing.
    pub on_screen: Option<OnScreen>,
    /// Pick up a turn that ended before its work did, instead of sending
    /// `text` as a new message.
    pub continuing: bool,
    /// This message approves the conversation's plan. Planning ends as the
    /// turn is built, and not before: a request refused on the way leaves the
    /// conversation planning, rather than handing the next message every tool
    /// with nothing approved.
    pub approve_plan: bool,
    /// The conversation's "nobody is here" switch, where it has one. Held by
    /// the frontend because it belongs to the conversation, and is often set
    /// while the turn is already running. `None` for a frontend that answers
    /// its own prompts.
    pub unattended: Option<Arc<AtomicBool>>,
}

impl TurnRequest {
    /// What a person types to continue an interrupted turn, in a frontend
    /// with no button for it.
    ///
    /// Checked before skills and sub-agents, so one named `continue` can't be
    /// reached by typing its name.
    pub const CONTINUE: &'static str = "/continue";

    /// A plain message, with nothing attached.
    pub fn message(
        provider_id: impl Into<String>,
        model: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            model: model.into(),
            text: text.into(),
            images: Vec::new(),
            on_screen: None,
            continuing: false,
            approve_plan: false,
            unattended: None,
        }
    }

    /// A line typed at a prompt: [`Self::CONTINUE`] continues the
    /// conversation's interrupted turn, and anything else is a message.
    ///
    /// For a frontend whose only input is text. One with a button for
    /// continuing builds [`Self::continuing`] instead.
    pub fn typed(
        provider_id: impl Into<String>,
        model: impl Into<String>,
        line: impl Into<String>,
    ) -> Self {
        let line = line.into();
        if line.trim() == Self::CONTINUE {
            Self::continuing(provider_id, model, line)
        } else {
            Self::message(provider_id, model, line)
        }
    }

    /// Continue the conversation's interrupted turn. `text` is what names it.
    pub fn continuing(
        provider_id: impl Into<String>,
        model: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            continuing: true,
            ..Self::message(provider_id, model, text)
        }
    }
}

/// A turn that passed every check that needs no session.
pub struct PreparedTurn {
    provider: Arc<dyn Provider>,
    model: String,
    text: String,
    /// `None` when continuing.
    message: Option<Message>,
    approve_plan: bool,
    unattended: Option<Arc<AtomicBool>>,
    /// The conversation [`Host::check_on_disk`] already checked, so the run
    /// doesn't read its checkpoint log a second time.
    on_disk: Option<String>,
}

impl PreparedTurn {
    /// What the turn is named by: the person's own words.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// How a turn ended.
#[derive(Debug)]
pub enum TurnEnd {
    /// Nothing was sent to the model, and the conversation is as it was. The
    /// sentence is for the person: a mistyped `/command`, an image this model
    /// can't read, a provider that isn't configured, or a conversation whose
    /// files another branch has.
    Refused(String),
    /// The loop ran to an end of its own: an answer, Stop, or the model's
    /// token limit.
    Finished(TurnOutcome),
    /// The loop ended on an error. The session holds whatever was said before
    /// it, and may be marked interrupted.
    Failed(AgentError),
    /// Something inside the turn panicked. Caught here, so a frontend is not
    /// left thinking the conversation is still running. The message is the
    /// panic's.
    Panicked(String),
}

impl Host {
    /// The checks a turn can fail before it needs the session: the provider,
    /// the `/command`, the images. Refusing here costs the person a retry,
    /// where a refusal from the model costs a round trip and arrives as a
    /// wire error.
    pub async fn prepare_turn(&self, request: TurnRequest) -> Result<PreparedTurn, String> {
        let TurnRequest {
            provider_id,
            model,
            text,
            images,
            on_screen,
            continuing,
            approve_plan,
            unattended,
        } = request;

        // Re-reads hand-edited config first, so a `providers.json` changed in
        // an editor reaches the very next message from any frontend.
        let provider = self.provider_for_turn(&provider_id).await?;

        let message = if continuing {
            None
        } else {
            // The person's own line stays what names the turn. An expansion
            // is how the request is carried out, not what was asked.
            let prompt = match self.expand_command(&text).await {
                Some(Ok(invocation)) => {
                    tracing::info!(
                        command = %invocation.name,
                        kind = ?invocation.kind,
                        "ran a command",
                    );
                    invocation.prompt
                }
                Some(Err(e)) => return Err(e.to_string()),
                None => text.clone(),
            };
            // After the expansion: a `/skill` sent from a pane wants the same
            // subject the person had on screen.
            let prompt = crate::onscreen::with_context(&prompt, on_screen.as_ref());

            // Against this model rather than this provider: on Ollama one
            // model on a server reads images and the next does not.
            let pictures = if images.is_empty() {
                Vec::new()
            } else {
                let capabilities = provider
                    .capabilities(&model)
                    .await
                    .map_err(|e| e.to_string())?;
                crate::attach::to_blocks(&images, &capabilities)?
            };

            // Pictures first, then the words: a model answers "what is wrong
            // with this?" better having already seen the thing, and every
            // adapter here keeps block order.
            Some(if pictures.is_empty() {
                Message::user(prompt)
            } else {
                let mut content = pictures;
                content.push(ContentBlock::text(prompt));
                Message::new(Role::User, content)
            })
        };

        Ok(PreparedTurn {
            provider,
            model,
            text,
            message,
            approve_plan,
            unattended,
            on_disk: None,
        })
    }

    /// Refuses a turn in a conversation whose files another branch has, ahead
    /// of [`Self::run_prepared`], which then doesn't check again.
    ///
    /// For a frontend that has something to do between taking the
    /// conversation and starting the turn. The app marks the conversation
    /// running there, and a refusal after that would show a turn that never
    /// started, then notify that it had ended.
    pub async fn check_on_disk(
        &self,
        turn: &mut PreparedTurn,
        session_id: &str,
    ) -> Result<(), String> {
        self.ensure_on_disk(session_id).await?;
        turn.on_disk = Some(session_id.to_string());
        Ok(())
    }

    /// Runs a prepared turn in `session`.
    ///
    /// `log` is the conversation's transcript. Plan approval is written into
    /// it, and unless `recorder` is given, the turn is recorded into it round
    /// by round. A frontend that does more when a round is recorded (the app
    /// updates its window) passes its own `recorder` over the same log.
    ///
    /// `cancel` comes from the frontend, which makes a fresh one per turn and
    /// installs it only once the turn owns the conversation, so Stop can
    /// never cancel a turn that hasn't begun.
    pub async fn run_prepared(
        &self,
        turn: PreparedTurn,
        session: &mut Session,
        log: Arc<Mutex<SessionLog>>,
        recorder: Option<Arc<dyn TurnRecorder>>,
        cancel: CancellationToken,
        events: mpsc::Sender<UiEvent>,
    ) -> TurnEnd {
        let PreparedTurn {
            provider,
            model,
            text,
            message,
            approve_plan,
            unattended,
            on_disk,
        } = turn;
        let session_id = session.id.clone();

        // A fork whose files are set aside would have its model reading
        // another branch's. Checked here unless it was for this conversation
        // already, by `check_on_disk`.
        if on_disk.as_deref() != Some(session_id.as_str()) {
            if let Err(why) = self.ensure_on_disk(&session_id).await {
                return TurnEnd::Refused(why);
            }
        }

        if approve_plan {
            let mut log = log.lock().await;
            self.set_planning(&session_id, false, Some(&mut *log)).await;
            tracing::info!(session = %session_id, "plan approved");
        }

        let recorder = recorder.unwrap_or_else(|| Arc::new(SharedLog(log)));
        let agent = self
            .build_agent(
                provider,
                &model,
                cancel,
                TurnRef {
                    session_id: &session_id,
                    prompt: &text,
                    unattended,
                },
            )
            .await
            .with_recorder(recorder);

        let run = async {
            match message {
                Some(message) => agent.run_turn(session, message, events).await,
                None => agent.continue_turn(session, events).await,
            }
        };
        // Uncaught, a panic skipped everything a frontend does after a turn:
        // the app's conversation read as running until restart.
        let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run)).await;
        // Before returning, so the recorder's hold on the log goes with it and
        // a frontend that lent the log can take it back.
        drop(agent);

        match outcome {
            Ok(Ok(outcome)) => TurnEnd::Finished(outcome),
            Ok(Err(e)) => TurnEnd::Failed(e),
            Err(panic) => {
                let why = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "no message".into());
                error!(session = %session_id, panic = %why, "turn panicked");
                TurnEnd::Panicked(why)
            }
        }
    }

    /// [`Self::prepare_turn`] then [`Self::run_prepared`], for a frontend
    /// that holds the session already.
    pub async fn run_turn(
        &self,
        request: TurnRequest,
        session: &mut Session,
        log: Arc<Mutex<SessionLog>>,
        recorder: Option<Arc<dyn TurnRecorder>>,
        cancel: CancellationToken,
        events: mpsc::Sender<UiEvent>,
    ) -> TurnEnd {
        match self.prepare_turn(request).await {
            Ok(turn) => {
                self.run_prepared(turn, session, log, recorder, cancel, events)
                    .await
            }
            Err(why) => TurnEnd::Refused(why),
        }
    }
}
