//! Conversations: starting, resuming, sending, and the questions a turn asks.

use super::*;

#[tauri::command]
pub async fn list_models(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
) -> CmdResult<Vec<ModelInfo>> {
    let provider = state.host.provider(&provider_id).await?;
    provider.models().await.map_err(|e| e.to_string())
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct CreatedSession {
    pub id: String,
    pub model: String,
    pub provider_id: String,
    /// False when the model has no native tool support and the prompted
    /// fallback will be used. Shown in the UI because it changes reliability.
    pub native_tools: bool,
    /// Whether this model reads images. Decides whether the composer offers to
    /// attach one at all — an attach button on a model that cannot see is an
    /// invitation to a refusal.
    pub vision: bool,
    pub context_length: u32,
}

#[tauri::command]
pub async fn create_session(
    state: State<'_, Arc<AppState>>,
    provider_id: String,
    model: String,
) -> CmdResult<CreatedSession> {
    let provider = state.host.provider(&provider_id).await?;
    let capabilities = provider
        .capabilities(&model)
        .await
        .map_err(|e| e.to_string())?;

    let session = Session::new(&model);
    // Stamped at creation rather than looked up later: which branch the work
    // was done on is only knowable while it is happening. The same is true of
    // the workspace, which is why the entry carries it from here on.
    let workspace = state.host.workspace().await;
    let branch = state.host.branch().await;
    let log = SessionLog::create(&session, &workspace, branch);
    let id = session.id.clone();
    state.sessions.insert(
        id.clone(),
        Arc::new(SessionEntry {
            session: Arc::new(Mutex::new(session)),
            provider_id: Mutex::new(provider_id.clone()),
            model: Mutex::new(model.clone()),
            workspace,
            cancel: Arc::new(Mutex::new(CancellationToken::new())),
            log: Arc::new(Mutex::new(log)),
            live: Mutex::new(None),
            unattended: Arc::new(AtomicBool::new(false)),
            released: AtomicBool::new(false),
            starting: AtomicUsize::new(0),
            left: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            // A conversation starts where it starts; a switch is what puts
            // anything in here.
            switches: Mutex::new(Vec::new()),
            plan_edits: Mutex::new(Vec::new()),
            unattended_marks: Mutex::new(Vec::new()),
        }),
    );

    state.host.remember_session(&provider_id, &model).await;

    info!(session = %id, %model, native_tools = capabilities.native_tools, "session created");
    Ok(CreatedSession {
        id,
        model,
        provider_id,
        native_tools: capabilities.native_tools,
        vision: capabilities.vision,
        context_length: capabilities.context_length,
    })
}

/// Saved conversations, newest first — this workspace's, or every one.
#[tauri::command]
pub async fn list_sessions(
    state: State<'_, Arc<AppState>>,
    all: bool,
) -> CmdResult<Vec<SessionMeta>> {
    // Every transcript in the workspace is opened and partly parsed to build
    // this, and with `all` every transcript on the machine is — so it is one of
    // the two reads that most needs to be off the runtime.
    let workspace = state.host.workspace().await;
    off_runtime(move || Ok(sessions::list(if all { None } else { Some(&workspace) }))).await
}

/// What a resumed conversation needs to be redrawn and continued.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct ResumedSession {
    pub id: String,
    pub model: String,
    pub provider_id: String,
    pub native_tools: bool,
    /// Whether this model reads images. See [`CreatedSession::vision`].
    pub vision: bool,
    pub context_length: u32,
    /// The whole transcript, for the frontend to rebuild the view from.
    pub messages: Vec<Message>,
    /// Where this conversation changed model, each positioned by how much of
    /// the transcript came before it — so a reopened conversation shows the
    /// change where it happened rather than only what it ended on.
    pub switches: Vec<Switch>,
    /// Where each request starts, positioned the way `switches` are, so each
    /// question on screen knows the turn a fork made from it names.
    pub turns: Vec<taurus_host::TurnMark>,
    /// Where the person edited the plan, positioned the way `switches` are.
    /// The panel draws the newest plan, whichever of the model and the person
    /// wrote it.
    pub plan_edits: Vec<PlanEditMark>,
    /// Where it was set to run unattended or set back, positioned the way
    /// `switches` are, so a reopened conversation says why a turn refused its
    /// tools.
    pub unattended: Vec<taurus_host::UnattendedMark>,
    /// The turn that ended before its work did — the process died in it, or
    /// it ran out of round trips — when this conversation's transcript ends in
    /// one. `None` for one that finished, and for one whose turn is running
    /// right now, which has an open turn on disk too.
    #[ts(optional)]
    pub interrupted: Option<InterruptedTurn>,
    /// This conversation's delegates that know which call started them, so
    /// each delegation card can offer its transcript again. A delegate
    /// recorded before that was kept isn't here; `taurus sessions --agents`
    /// still lists it.
    pub delegates: Vec<SessionMeta>,
    /// The branch of this conversation that took the workspace, when this
    /// one's files are set aside. The window offers to switch, and won't
    /// send a message until it has. See [`taurus_host::fork`].
    #[ts(optional)]
    pub away: Option<String>,
    /// Where this conversation was forked from, if it was.
    #[ts(optional)]
    pub forked_from: Option<taurus_host::ForkedFrom>,
    /// It's planning: the next turn reads and writes a plan and changes
    /// nothing. Carried here rather than asked for after, so the composer
    /// says so from the moment the conversation is on screen.
    pub planning: bool,
}

/// A turn that ended before its work did, as the window offers to continue
/// it.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct InterruptedTurn {
    /// Calls that were running, whose outcome is unknown.
    pub unanswered: u32,
    /// Turns spent on this request already, counting the interrupted one.
    pub attempts: u32,
    /// The most one request gets. See `taurus_core::MAX_ATTEMPTS`.
    pub max_attempts: u32,
    pub cause: InterruptedCause,
}

/// Why it ended early. See `taurus_core::Cause`.
#[derive(Debug, Clone, Copy, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum InterruptedCause {
    /// The process running it stopped.
    Stopped,
    /// It used every tool round trip one turn gets.
    Ceiling,
}

impl From<&taurus_core::Interrupted> for InterruptedTurn {
    fn from(interrupted: &taurus_core::Interrupted) -> Self {
        Self {
            unanswered: interrupted.unanswered as u32,
            attempts: interrupted.attempts,
            max_attempts: taurus_core::MAX_ATTEMPTS,
            cause: match interrupted.cause {
                taurus_core::Cause::Stopped => InterruptedCause::Stopped,
                taurus_core::Cause::Ceiling => InterruptedCause::Ceiling,
            },
        }
    }
}

/// The conversation one delegate had, for reading.
///
/// Deliberately not a resume. A delegate's transcript is a record of work that
/// happened inside a turn, not a conversation to be carried on: it has no
/// provider bound to it, no workspace of its own, and continuing it would mean
/// a second live session nobody asked for. The frontend gets the messages and
/// draws them read-only.
///
/// Scoped to the parent, because that is what a delegate's id is unique
/// *within*. Both ids are validated against the sessions tree before either
/// touches the filesystem — see `taurus_host::sessions`.
#[tauri::command]
pub async fn read_subagent_transcript(
    session_id: String,
    subagent_id: String,
) -> CmdResult<Vec<Message>> {
    off_runtime(move || {
        sessions::load_subagent(&session_id, &subagent_id).map(|loaded| loaded.session.messages)
    })
    .await
}

/// Reopens a saved conversation as a live session.
///
/// Already-open sessions are returned as they stand rather than reloaded: the
/// in-memory one is the newer of the two mid-turn, and replacing it would drop
/// whatever the running turn has produced.
#[tauri::command]
pub async fn resume_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider_id: Option<String>,
) -> CmdResult<ResumedSession> {
    // `loaded` is carried alongside so the log below can be opened on the
    // transcript this was actually read from — see `SessionLog::resume`.
    let (session, provider_id, switches, plan_edits, unattended_marks, turns, loaded) =
        // Cloned out of the map first, or the guard would keep the shard locked
        // through every await in the arm below, the transcript load included.
        match state.sessions.get(&session_id).map(|open| open.clone()) {
            Some(entry) => {
                // Reopening is the opposite of letting go: a conversation released
                // while its turn ran must not be reaped out from under the window
                // that has just come back to it. See `reap_released`.
                entry.keep();
                let provider_id = entry.provider_id.lock().await.clone();
                let switches = entry.switches.lock().await.clone();
                let plan_edits = entry.plan_edits.lock().await.clone();
                let unattended_marks = entry.unattended_marks.lock().await.clone();
                // Never waited for. A turn holds this lock for its whole run, which
                // is minutes for a long one, and awaiting it here hung the window
                // on the click that reopens the conversation that is *already*
                // streaming — the one case where the frontend does not close the
                // previous session first, so the one case that could reach it.
                //
                // `delete` and `rewind` meet the same lock and refuse; this does
                // not, because reopening a conversation has to work. What it falls
                // back to is what a cold open would have read: the transcript on
                // disk, complete to the end of the last round. The turn's own
                // stream carries on appending from there.
                let live = entry.session.try_lock().ok().map(|s| s.clone());
                match live {
                    Some(session) => {
                        // The log's lock is held a line at a time, never for a turn.
                        let turns = entry.log.lock().await.marks().to_vec();
                        (
                            session,
                            provider_id,
                            switches,
                            plan_edits,
                            unattended_marks,
                            turns,
                            None,
                        )
                    }
                    None => {
                        let id = session_id.clone();
                        let loaded = off_runtime(move || sessions::load(&id)).await?;
                        // Deliberately not `Some(loaded)`: that is what opens a log
                        // and installs a session entry, and this conversation
                        // already has both — with a turn running through them.
                        // Which is also why its open turn on disk is not an
                        // interrupted one.
                        let mut session = loaded.session;
                        session.interrupted = None;
                        (
                            session,
                            provider_id,
                            switches,
                            plan_edits,
                            unattended_marks,
                            loaded.turns,
                            None,
                        )
                    }
                }
            }
            None => {
                // The whole `.jsonl` — file contents, shell output, MCP results
                // and all — parsed a line at a time. Several megabytes is ordinary
                // for a long coding conversation, and this is the click that used
                // to stutter an unrelated live stream.
                let id = session_id.clone();
                let loaded = off_runtime(move || sessions::load(&id)).await?;
                // Whichever provider the caller is on; failing that the one this
                // conversation was last worked on, which is known only for one that
                // has moved at least once; failing that whatever the host resolves.
                // A header records the model but deliberately not the backend that
                // served it, and that backend may not even be configured now.
                let (resolved, _) = state
                    .host
                    .resolve_model(
                        provider_id.as_deref().or(loaded.provider.as_deref()),
                        Some(&loaded.session.model),
                    )
                    .await?;
                let switches = loaded.switches.clone();
                let plan_edits = loaded.plan_edits.clone();
                let unattended_marks = loaded.unattended.clone();
                let turns = loaded.turns.clone();
                (
                    loaded.session.clone(),
                    resolved,
                    switches,
                    plan_edits,
                    unattended_marks,
                    turns,
                    Some(loaded),
                )
            }
        };

    let provider = state.host.provider(&provider_id).await?;
    let capabilities = provider
        .capabilities(&session.model)
        .await
        .map_err(|e| e.to_string())?;
    // One header read per delegate, off the runtime like the transcript was.
    let parent = session.id.clone();
    let delegates = off_runtime(move || {
        Ok::<_, String>(
            sessions::list_subagents(&parent)
                .into_iter()
                .filter(|meta| meta.call.is_some())
                .collect::<Vec<_>>(),
        )
    })
    .await?;

    // Both read off disk: whose files are in the workspace, from this
    // conversation's checkpoint log, and where it came from, from its header.
    let (away, forked_from) = {
        let id = session.id.clone();
        let store = state
            .host
            .checkpoints_for(&session_workspace(&state, &session.id).await);
        off_runtime(move || {
            Ok::<_, String>((
                store.away(&id).unwrap_or(None),
                sessions::meta(&id).and_then(|meta| meta.forked_from),
            ))
        })
        .await?
    };

    // The window's copy, built off the runtime and moved there and back
    // rather than cloned: a long conversation is megabytes of tool output, and
    // the window only ever shows each result as far as the live stream does.
    let (session, messages) = off_runtime(move || {
        let messages = for_display(&session.messages);
        Ok((session, messages))
    })
    .await?;

    // From the transcript when this is what reads it, since the host only
    // hears of it below; otherwise the host's own answer, which is newer.
    let planning = loaded.as_ref().is_some_and(|loaded| loaded.planning)
        || state.host.is_planning(&session.id).await;

    let resumed = ResumedSession {
        planning,
        away,
        forked_from,
        id: session.id.clone(),
        model: session.model.clone(),
        provider_id: provider_id.clone(),
        native_tools: capabilities.native_tools,
        vision: capabilities.vision,
        context_length: capabilities.context_length,
        messages,
        switches: switches.clone(),
        plan_edits: plan_edits.clone(),
        unattended: unattended_marks.clone(),
        turns,
        interrupted: session.interrupted.as_ref().map(InterruptedTurn::from),
        delegates,
    };

    // Only if it is still absent. The awaits above are where a second resume of
    // the same conversation would arrive, and the entry it had already made is
    // the newer of the two — an insert here would drop the log it is appending
    // through and its in-flight turn's cancellation token with it.
    if let Some(loaded) = loaded {
        // Into a board this process hasn't touched, so the model's reminder
        // carries the plan the panel is about to draw, and planning as the
        // composer is about to say.
        state.host.reopen(&loaded).await;
        let log = SessionLog::resume(&loaded);
        if let Entry::Vacant(slot) = state.sessions.entry(session_id.clone()) {
            slot.insert(Arc::new(SessionEntry {
                session: Arc::new(Mutex::new(session)),
                provider_id: Mutex::new(provider_id),
                model: Mutex::new(resumed.model.clone()),
                // The conversation's own folder, out of its header — not the
                // one open now. They are the same in the ordinary case and
                // must not be assumed to be.
                workspace: loaded.workspace,
                cancel: Arc::new(Mutex::new(CancellationToken::new())),
                log: Arc::new(Mutex::new(log)),
                live: Mutex::new(None),
                unattended: Arc::new(AtomicBool::new(false)),
                released: AtomicBool::new(false),
                starting: AtomicUsize::new(0),
                left: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                switches: Mutex::new(switches),
                plan_edits: Mutex::new(plan_edits),
                unattended_marks: Mutex::new(unattended_marks.clone()),
            }));
            info!(session = %session_id, "session resumed");
        }
    }

    Ok(resumed)
}

/// A conversation's messages as the window draws them.
///
/// Each tool result held to what a live turn shows of it (see
/// `taurus_core::event::truncate_for_ui`): a reopened conversation used to
/// carry every result whole, so it crossed IPC as megabytes and held far more
/// in the window than the same conversation watched live. Pictures are kept,
/// as the live stream keeps them. A delegate's result is kept whole, because
/// the window reads its report out of the text.
fn for_display(messages: &[Message]) -> Vec<Message> {
    use taurus_core::event::truncate_for_ui;
    use taurus_provider::{ContentBlock, ToolOutput, ToolResultBlock};

    let whole: std::collections::HashSet<&str> = messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, .. } if name == "spawn_subagent" => Some(id.as_str()),
            _ => None,
        })
        .collect();
    // As the live stream does it: the whole result as one text, shortened
    // once, with its pictures kept beside it. Shortened block by block, a
    // result of several blocks showed a head and a note for each.
    let shorten = |output: &ToolOutput| -> ToolOutput {
        let text = output.to_text();
        let shortened = truncate_for_ui(&text);
        if shortened.len() == text.len() {
            return output.clone();
        }
        let blocks = std::iter::once(ToolResultBlock::text(shortened))
            .chain(
                output
                    .as_slice()
                    .iter()
                    .filter(|block| matches!(block, ToolResultBlock::Image { .. }))
                    .cloned(),
            )
            .collect();
        ToolOutput::blocks(blocks).unwrap_or_else(|_| output.clone())
    };
    messages
        .iter()
        .map(|message| Message {
            role: message.role,
            content: message
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } if !whole.contains(tool_use_id.as_str()) => ContentBlock::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        content: shorten(content),
                        is_error: *is_error,
                    },
                    other => other.clone(),
                })
                .collect(),
        })
        .collect()
}

/// The message a set of comments makes: what was typed, then the comments.
///
/// Its own command, run before `send_message` rather than inside it, because
/// the composed text is what the transcript keeps — and the window shows the
/// message the moment it is sent, so it has to be holding the same text the
/// transcript will replay. See `taurus_host::remarks`.
#[tauri::command]
pub fn compose_message(text: String, remarks: Vec<taurus_host::Remark>) -> CmdResult<String> {
    taurus_host::remarks::compose(&text, &remarks)
}

/// Runs one turn, streaming events to `on_event`.
///
/// A `Channel` rather than a global event: delivery is ordered and scoped to
/// this call, so two sessions streaming at once cannot interleave in the UI.
// Each argument is a named field of the call the window makes, which is why
// there are as many as the call has options rather than a struct of them.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_message(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    text: String,
    images: Option<Vec<Attachment>>,
    // What the Data pane was showing, when the message was sent from it. It
    // reaches the model and not the transcript — see `taurus_host::onscreen`,
    // which explains the split and what it costs.
    on_screen: Option<OnScreen>,
    // Continue the turn this conversation was interrupted in, instead of
    // sending `text`. See `taurus_core::Agent::continue_turn`, which refuses
    // when there's nothing to continue or the request is out of turns.
    continue_interrupted: Option<bool>,
    // This message approves the conversation's plan: planning ends as this
    // turn is built, and not before. Done here rather than by a call ahead of
    // the send so that a send that never starts a turn — refused, or overtaken
    // — leaves the conversation planning, rather than handing the next message
    // every tool with nothing approved.
    approve_plan: Option<bool>,
    on_event: Channel<UiEvent>,
) -> CmdResult<()> {
    let entry = state.session(&session_id)?;
    // Counted as on its way from here, so a close before the turn is marked
    // running waits for it rather than dropping the entry under it.
    let mut starting =
        Starting::new(state.inner().clone(), session_id.clone(), entry.clone()).await?;
    let continuing = continue_interrupted.unwrap_or(false);

    check_workspace(&entry.workspace, &state.host.workspace().await)?;

    // Read once, here, so a turn is sent to the backend this conversation was
    // on when it began even if somebody moves it while the answer streams.
    let provider_id = entry.provider_id.lock().await.clone();
    let provider = state.host.provider_for_turn(&provider_id).await?;

    // `/name args` becomes the skill's procedure — or the instruction to
    // delegate to that sub-agent — before the model sees it. The user's own
    // line stays what the transcript shows and what names the turn: an
    // expansion is how the request is carried out, not what was asked.
    let expanded = if continuing {
        None
    } else {
        state.host.expand_command(&text).await
    };
    let prompt = match expanded {
        Some(Ok(invocation)) => {
            info!(
                session = %session_id,
                command = %invocation.name,
                kind = ?invocation.kind,
                "ran a command",
            );
            invocation.prompt
        }
        // Returned rather than sent. A mistyped command is a message to the
        // user, and passing it to the model would answer a question about a
        // skill instead of running one.
        Some(Err(e)) => return Err(e.to_string()),
        None => text.clone(),
    };
    // After the command expansion rather than before it: a `/skill` invocation
    // is still being sent from a pane, and the procedure it expands to wants
    // the same subject the user had on screen.
    let prompt = taurus_host::onscreen::with_context(&prompt, on_screen.as_ref());

    // Checked before anything is started, and against this model rather than
    // this provider: on Ollama one model on a server reads images and the next
    // one does not. Refusing here costs the user a retry with the same text;
    // letting it through costs a round trip and comes back as a wire error
    // naming a field in the request body.
    //
    // Out of the session itself rather than off the entry, which mirrors it:
    // what this message is checked against has to be what it will be sent to.
    // The lock is taken and let go, so a turn already running is waited out
    // here as well as at the queue point below — this one only reads.
    let model = entry.session.lock().await.model.clone();
    let images = images.unwrap_or_default();
    let blocks = if images.is_empty() {
        Vec::new()
    } else {
        let capabilities = provider
            .capabilities(&model)
            .await
            .map_err(|e| e.to_string())?;
        taurus_host::attach::to_blocks(&images, &capabilities)?
    };

    // The queue point. A message sent while a turn is running waits here for
    // that turn to end, rather than building an agent underneath it — and
    // everything below this line belongs to *this* turn, which is why the lock
    // is taken before any of it. Held until the turn is over.
    //
    // A second message used to install its cancellation token while the first
    // turn still ran, so Stop cancelled a turn that had not started; it would
    // now do the same to the turn's stream. Both are the same mistake: a turn
    // has not begun until it owns the conversation.
    let mut session = entry.session.lock().await;

    // Refused before the conversation reads as running: a fork whose files
    // are set aside would have its model reading another branch's.
    state.host.ensure_on_disk(&session_id).await?;

    // The turn's stream belongs to the conversation rather than to this call,
    // and this call's channel is its first view — see `crate::live`.
    //
    // From here to the end of the turn this conversation reads as running, so
    // a window closing it in that time marks it released rather than
    // cancelling the token the turn is about to be built with.
    let live = Arc::new(Live::new());
    live.attach(on_event).await;
    {
        let mut slot = entry.live.lock().await;
        *slot = Some(live.clone());
        // Under the same lock, so a close sees one or the other.
        starting.started();
    }
    emit_turn(state.inner(), &session_id, Some(live.as_ref().into()));

    // A fresh token per turn: reusing a canceled one would abort the next turn
    // before it started.
    let cancel = CancellationToken::new();
    *entry.cancel.lock().await = cancel.clone();

    if approve_plan.unwrap_or(false) {
        let mut log = entry.log.lock().await;
        state
            .host
            .set_planning(&session_id, false, Some(&mut *log))
            .await;
        info!(session = %session_id, "plan approved");
    }

    let agent = state
        .host
        .build_agent(
            provider,
            &model,
            cancel,
            TurnRef {
                session_id: &session_id,
                prompt: &text,
                // The conversation's own switch, not a copy of it: turning it
                // on is something somebody does on their way out, while the
                // turn it applies to is already running.
                unattended: Some(entry.unattended.clone()),
            },
        )
        .await
        // Persistence moves into the loop, which records once per tool round
        // trip and once when the turn ends however it ends. Two things follow.
        // The question reaches disk before the model is asked it, so a turn
        // killed half way leaves what was asked rather than nothing. And the
        // conversation becomes listable while it is being answered — with its
        // title — where before it appeared in the rail only once the turn was
        // over, which for a long turn is minutes of the app disagreeing with
        // itself about which conversations exist.
        .with_recorder(Arc::new(crate::bridge::UiSessionLog::new(
            state.app.clone(),
            entry.log.clone(),
            session_id.clone(),
        )));

    // The loop still reports on an `mpsc` and still waits when nobody is
    // draining it, which is the backpressure it has always had. What changed is
    // what drains: a task that only clones and hands on, so a view that has
    // stopped reading cannot slow the turn down.
    let (tx, mut rx) = mpsc::channel::<UiEvent>(256);
    let fan = tokio::spawn({
        let live = live.clone();
        async move {
            while let Some(event) = rx.recv().await {
                live.publish(event).await;
            }
        }
    });

    // Images first, then the text. A model answers "what is wrong with this?"
    // better having already seen the thing, and every adapter here preserves
    // block order.
    let message = if blocks.is_empty() {
        Message::user(prompt)
    } else {
        let mut content = blocks;
        content.push(taurus_provider::ContentBlock::text(prompt));
        Message::new(taurus_provider::Role::User, content)
    };

    // The transcript is written from inside this call, by the recorder attached
    // above — once per round and once at the end, whatever the outcome. An
    // interrupted turn still produced the messages that led there, and they are
    // already on disk in the order they happened.
    //
    // A panic inside the turn is caught here rather than left to end this
    // call. Uncaught, it skipped everything below: the conversation read as
    // running for the life of the process, so a workspace switch was refused
    // until restart, and the window's send never answered.
    let turn = async {
        if continuing {
            agent.continue_turn(&mut session, tx).await
        } else {
            agent.run_turn(&mut session, message, tx).await
        }
    };
    let outcome: Result<_, String> =
        match futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(turn)).await {
            Ok(outcome) => outcome.map_err(|e| e.to_string()),
            Err(panic) => {
                let why = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "no message".into());
                error!(session = %session_id, panic = %why, "turn panicked");
                Err(format!("The turn stopped on an internal error: {why}"))
            }
        };
    drop(session);
    // Ends on its own once the loop's sender goes with the turn, so awaiting it
    // is what makes sure the last events reached every view before the
    // conversation is declared idle.
    let _ = fan.await;
    *entry.live.lock().await = None;
    emit_turn(state.inner(), &session_id, None);
    // Before the release below, which is half of how it decides whether
    // anybody saw this end.
    notify_done(
        state.inner(),
        &session_id,
        &entry,
        live.started(),
        outcome
            .as_ref()
            .map(|o| o.stop_reason)
            .map_err(Clone::clone),
    )
    .await;
    // A conversation the window let go of mid-turn is released here: this is
    // the moment it stops being in use. See `close_session`.
    reap_released(state.inner(), &session_id, &entry).await;

    // The conversation's listing entry has moved: its timestamp, and its title
    // if this was its first turn. The status has too — a turn can leave a note
    // behind, and can be the thing that moved the branch.
    //
    // Pushed from a task of its own rather than awaited. The window learns the
    // turn is over from this call returning, and awaiting a transcript read and
    // a whole status first kept the Stop button lit after the answer had ended.
    {
        let state = state.inner().clone();
        let session_id = session_id.clone();
        tauri::async_runtime::spawn(async move {
            emit_session(&state, &session_id).await;
            emit_status(&state).await;
        });
    }

    match outcome {
        Ok(outcome) => {
            info!(
                session = %session_id,
                iterations = outcome.iterations,
                "turn finished"
            );
            Ok(())
        }
        Err(e) => {
            error!(session = %session_id, error = %e, "turn failed");
            Err(e)
        }
    }
}

/// A send on its way to starting a turn, counted on its entry until it marks
/// the conversation running. See [`SessionEntry::starting`].
///
/// Dropped without [`Starting::started`] — the send refused, or failed before
/// its turn began — it reaps the entry if the window let go of it meanwhile,
/// as the end of a turn would have.
struct Starting {
    state: Arc<AppState>,
    session_id: String,
    entry: Arc<SessionEntry>,
    counted: bool,
}

impl Starting {
    /// Counted under the live lock, where [`SessionEntry::release`] decides:
    /// a close either sees this send and waits for its turn, or let go first
    /// and the send is refused, as it would have been a moment later.
    async fn new(
        state: Arc<AppState>,
        session_id: String,
        entry: Arc<SessionEntry>,
    ) -> Result<Self, String> {
        {
            let _live = entry.live.lock().await;
            if entry.closed.load(Ordering::SeqCst) {
                return Err(format!("no session '{session_id}'"));
            }
            entry.starting.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Self {
            state,
            session_id,
            entry,
            counted: true,
        })
    }

    /// The turn is marked running; from here its end does the reaping.
    fn started(&mut self) {
        if std::mem::replace(&mut self.counted, false) {
            self.entry.starting.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if !std::mem::replace(&mut self.counted, false) {
            return;
        }
        let left = self.entry.starting.fetch_sub(1, Ordering::SeqCst) - 1;
        if left > 0 || !self.entry.was_released() {
            return;
        }
        let (state, session_id, entry) = (
            self.state.clone(),
            self.session_id.clone(),
            self.entry.clone(),
        );
        tauri::async_runtime::spawn(async move {
            if entry.live.lock().await.is_none() {
                reap_released(&state, &session_id, &entry).await;
            }
        });
    }
}

/// Which conversations have a turn running in them, right now.
///
/// Asked once, when the window starts and whenever it re-reads the rail. Every
/// change after that is pushed on [`crate::bridge::EVENT_TURN`]. The two
/// together are what let a window that has just been opened — or reloaded —
/// draw work it never started: without this, a conversation left running would
/// look idle in the rail until the moment it finished.
///
/// Ids only. What a turn is doing belongs to the conversation it is in, and a
/// rail that carried it would be a second transcript.
#[tauri::command]
pub async fn running_sessions(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<String>> {
    Ok(running_ids(&state).await)
}

/// The conversations with a turn in them, for the command above and for the
/// one thing a turn anywhere has to be able to refuse — see `set_workspace`.
pub(super) async fn running_ids(state: &AppState) -> Vec<String> {
    // Cloned out of the map first: holding a `DashMap` reference across the
    // `await` below would keep a shard locked for as long as the read takes.
    let entries: Vec<_> = state
        .sessions
        .iter()
        .map(|entry| (entry.key().clone(), entry.value().clone()))
        .collect();

    let mut running = Vec::new();
    for (id, entry) in entries {
        if entry.live.lock().await.is_some() {
            running.push(id);
        }
    }
    running
}

/// What a window learns by attaching to a conversation.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct Attached {
    /// `None` when no turn is running — and then nothing was attached, because
    /// there is nothing to wait for and the transcript already holds all of it.
    #[ts(optional)]
    pub turn: Option<RunningTurn>,
    /// How much of the round in progress is no longer held, for a window that
    /// arrived after a long round overran the replay buffer. Zero everywhere
    /// else. What it costs is the start of that round on screen; the transcript
    /// has it as soon as the round is recorded.
    pub dropped: usize,
    /// Whether this conversation is running with nobody to answer it.
    ///
    /// A fact about the conversation rather than about the turn, answered here
    /// because this is what every open asks. It is not persisted, so it is
    /// false for anything opened in a new process. See
    /// [`crate::state::SessionEntry::unattended`].
    pub unattended: bool,
}

/// Watches the turn running in a conversation, from a window that did not start
/// it.
///
/// Called after every `resume_session`, unconditionally, rather than only when
/// the window thinks something is running — the window is the one thing that
/// cannot know. The two together are both the cold open and the rejoin: the
/// resume hands back the transcript, complete to the end of the last recorded
/// round, and this replays the round in progress and streams the rest of it.
///
/// A conversation with no turn in it answers `turn: None` and attaches nothing,
/// which is what the rail's every-day click gets.
#[tauri::command]
pub async fn attach_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    on_event: Channel<UiEvent>,
) -> CmdResult<Attached> {
    // Deliberately not an error. A conversation with no live entry is one with
    // no turn, which is the ordinary answer for anything opened from the rail,
    // and the frontend asks about every conversation it opens.
    let Ok(entry) = state.session(&session_id) else {
        return Ok(Attached {
            turn: None,
            dropped: 0,
            // A conversation with no live entry has no switch either, and a
            // process that has just started has not been told to leave.
            unattended: false,
        });
    };
    let unattended = entry.unattended.load(Ordering::Relaxed);
    // Cloned out rather than held: `attach` takes the fan's own lock, and
    // holding this one across it would put every attach behind every publish.
    let live = entry.live.lock().await.clone();
    let Some(live) = live else {
        return Ok(Attached {
            turn: None,
            dropped: 0,
            unattended,
        });
    };

    let dropped = live.replace_views(on_event).await;
    info!(session = %session_id, dropped, "attached to a running turn");
    Ok(Attached {
        turn: Some(live.as_ref().into()),
        dropped,
        unattended,
    })
}

/// Starts or stops planning in a conversation, from its next turn. See
/// `taurus_host::planning`.
///
/// Held by the host rather than on the window's session entry, because the
/// host is what builds the turn and has to take the tools away. The host also
/// writes it into the conversation's transcript, so one reopened later is
/// still planning; see `resume_session`.
#[tauri::command]
pub async fn set_planning(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    planning: bool,
) -> CmdResult<()> {
    // Cloned out of the map, so the shard isn't held across the awaits.
    let entry = state.sessions.get(&session_id).map(|open| open.clone());
    match entry {
        Some(entry) => {
            // Held a line at a time, never for a turn, so this doesn't wait
            // on one.
            let mut log = entry.log.lock().await;
            state
                .host
                .set_planning(&session_id, planning, Some(&mut *log))
                .await;
        }
        None => state.host.set_planning(&session_id, planning, None).await,
    }
    info!(session = %session_id, planning, "planning set");
    Ok(())
}

/// Whether a conversation is planning, as the host holds it.
///
/// Asked by the window after a turn that was meant to approve a plan, because
/// whether planning ended depends on how far that turn got — see
/// `send_message`'s `approve_plan`.
#[tauri::command]
pub async fn is_planning(state: State<'_, Arc<AppState>>, session_id: String) -> CmdResult<bool> {
    Ok(state.host.is_planning(&session_id).await)
}

/// The message that approves a plan, for the window to send as the person's
/// own with `approve_plan` set.
///
/// The words are the host's, so a plan approved here and one approved with
/// `taurus run --plan` read the same in a transcript.
#[tauri::command]
pub fn plan_approval() -> String {
    taurus_host::planning::APPROVED.to_string()
}

/// Sets whether a conversation runs with nobody to answer it.
///
/// Held on the conversation rather than passed with a message, because it is
/// set in the middle of the turn it applies to: the moment somebody decides to
/// leave is a moment when something is already running.
///
/// It widens nothing — see [`SessionEntry::unattended`] — so there is no
/// standing decision to keep. A conversation reopened tomorrow asks again. What
/// is written down is that it happened: a change of setting goes into the
/// transcript, and comes back as the line the window draws for it.
#[tauri::command]
pub async fn set_unattended(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    unattended: bool,
) -> CmdResult<Option<taurus_host::UnattendedMark>> {
    let entry = state.session(&session_id)?;
    let was = entry.unattended.swap(unattended, Ordering::Relaxed);
    info!(session = %session_id, unattended, "unattended set");
    if was == unattended {
        return Ok(None);
    }
    // On the record, so a transcript read back later says why a turn refused
    // its own tools. The switch is still not saved: reopening asks again.
    let mark = entry.log.lock().await.record_unattended(unattended);
    if let Some(mark) = &mark {
        entry.unattended_marks.lock().await.push(mark.clone());
    }
    Ok(mark)
}

/// Lets go of a conversation whose release was waiting for its turn.
///
/// The other half of `close_session`: the turn has ended, so the session, the
/// transcript and the plan board have stopped being in use, and the entry goes
/// the way it would have gone at the click.
async fn reap_released(state: &AppState, session_id: &str, entry: &Arc<SessionEntry>) {
    // A send queued behind the turn that just ended is still on its way, and
    // reaps when it is done.
    if !entry.was_released() || entry.starting.load(Ordering::SeqCst) > 0 {
        return;
    }
    state.sessions.remove(session_id);
    state.host.forget_plan(session_id).await;
    info!(session = %session_id, "released a conversation the window had left");
}

#[tauri::command]
pub async fn cancel_session(state: State<'_, Arc<AppState>>, session_id: String) -> CmdResult<()> {
    state.session(&session_id)?.cancel.lock().await.cancel();
    info!(session = %session_id, "cancel requested");
    Ok(())
}

/// Lets go of the live copy of a conversation the window has moved on from.
///
/// Not a stop. A conversation mid-turn keeps everything — the session, the
/// transcript, the plan board, the turn itself — and is released by
/// [`reap_released`] the moment the turn ends. `cancel_session` is what the
/// Stop button calls, and it is the only thing that ends a turn early.
///
/// Until this split, closing cancelled. Closing is what happens on every switch
/// between conversations, so a long task ended the moment you looked at
/// anything else — with no warning and nothing in the transcript saying a
/// person had done it.
#[tauri::command]
pub async fn close_session(state: State<'_, Arc<AppState>>, session_id: String) -> CmdResult<()> {
    let Some(entry) = state.sessions.get(&session_id).map(|entry| entry.clone()) else {
        return Ok(());
    };

    if entry.release().await == Release::WhenTheTurnEnds {
        // Nobody is looking at it now. Left attached, every event of the rest
        // of the turn was serialised into the webview and thrown away there,
        // competing with the conversation actually on screen. Coming back
        // re-attaches, and the replay covers the round in progress.
        let live = entry.live.lock().await.clone();
        if let Some(live) = live {
            live.forget_views().await;
        }
        info!(session = %session_id, "left a conversation mid-turn; the turn carries on");
        return Ok(());
    }

    state.sessions.remove(&session_id);
    entry.cancel.lock().await.cancel();
    // The board goes with the conversation it belongs to. `delete_session` and
    // `rewind_to` already did this; closing did not, and closing is the one
    // that happens on every switch between conversations — so the map grew by
    // one for each and never shrank. Nothing can reach a board whose session
    // entry is gone, which is what made it a leak rather than a cache.
    state.host.forget_plan(&session_id).await;
    Ok(())
}

/// Deletes a saved conversation: the transcript, and the checkpoints that made
/// its turns undoable.
///
/// Both halves go, because half of the record is worse than none — a checkpoint
/// log outliving its conversation is a copy of the user's files under an id
/// nothing can reach. Nothing in the workspace itself is touched: this forgets
/// what was said and how to undo it, not the work.
#[tauri::command]
pub async fn delete_session(state: State<'_, Arc<AppState>>, session_id: String) -> CmdResult<()> {
    // The same rule `rewind_to` applies, for the same reason: a turn holds this
    // lock for its whole run, and deleting underneath one would leave it
    // appending to a file that is no longer anywhere.
    // Held to the end, not dropped at once: a turn starting in the middle of
    // this would run beside it.
    let entry = state.session(&session_id).ok();
    let _idle = entry
        .as_ref()
        .map(|e| e.idle("stop it before deleting"))
        .transpose()?;

    // The conversation's own folder, read while its entry is still there to
    // say: its checkpoints are kept under that workspace, not the open one.
    let workspace = session_workspace(&state, &session_id).await;

    // Dropped from memory before the file goes, not after. An open session's log
    // recreates the transcript on its next write, so the other order can leave a
    // deleted conversation back on disk.
    if let Some((_, entry)) = state.sessions.remove(&session_id) {
        entry.cancel.lock().await.cancel();
    }

    // Both off the runtime: a transcript can be megabytes, and the checkpoint
    // log beside it more.
    let checkpoints = state.host.checkpoints_for(&workspace);
    let id = session_id.clone();
    off_runtime(move || {
        sessions::delete(&id)?;
        checkpoints.forget(&id)
    })
    .await?;
    state.host.forget_plan(&session_id).await;
    // Here and not in `close_session`, which runs on every switch between
    // conversations: planning outlives looking away, and the window's copy of
    // it would otherwise say a conversation was planning when it wasn't.
    state.host.set_planning(&session_id, false, None).await;
    info!(session = %session_id, "session deleted");
    Ok(())
}

/// Moves a conversation to another model, or another backend, keeping
/// everything said in it.
///
/// The alternative — which is what both pickers used to do — is a new
/// conversation, and that is a poor trade for a question you wanted a second
/// opinion on. Nothing about the history is provider-shaped: it is stored as
/// blocks, and each adapter renders those into its own wire format on the way
/// out, drops the reasoning it cannot replay, and rewrites tool calls as text
/// for a model with no native tool support. So carrying a conversation across
/// is a matter of saying so, not of translating it.
///
/// What does change is the model's capabilities, which is why this answers with
/// them. A smaller context window compacts on the next turn, because the budget
/// is recomputed per turn from whatever model the session is on. A model that
/// cannot read images is sent the conversation with its pictures replaced by a
/// line saying one was there — see `taurus_core`'s `without_images`; the images
/// stay in the session and come back if the conversation moves to a model that
/// can see.
///
/// Reuses [`CreatedSession`] rather than declaring a near-copy: it is not the
/// creating that the shape describes, it is what the frontend has to know about
/// the live conversation, and after this call all of that has moved.
#[tauri::command]
pub async fn switch_model(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider_id: String,
    model: String,
) -> CmdResult<CreatedSession> {
    let entry = state.session(&session_id)?;

    // Asked before the lock is taken, and it is what makes this fail cleanly: a
    // model the backend will not serve leaves the conversation where it was
    // rather than moved to something that cannot answer it.
    let provider = state.host.provider(&provider_id).await?;
    let capabilities = provider
        .capabilities(&model)
        .await
        .map_err(|e| e.to_string())?;

    let after = {
        // The same rule a rewind and a delete follow, and for a sharper reason
        // than either: a turn reads the model out of the session on every
        // attempt, so moving it underneath one would send half an answer to one
        // backend and half to another.
        let mut session = entry.idle("stop it before changing model")?;
        session.model = model.clone();
        *entry.model.lock().await = model.clone();
        // Counted now, while no turn can be running. Asked for again below, the
        // lock would wait out a turn started in between.
        session.messages.len()
    };
    *entry.provider_id.lock().await = provider_id.clone();

    // Written down, so reopening the conversation continues it here rather than
    // on the model in its header. Nothing is appended for a conversation with
    // no transcript yet — the first turn writes a header naming this model
    // instead. See `SessionLog::record_model`.
    if entry.log.lock().await.record_model(&provider_id, &model) {
        entry.switches.lock().await.push(Switch {
            after,
            provider: provider_id.clone(),
            model: model.clone(),
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
        });
    }

    state.host.remember_session(&provider_id, &model).await;
    info!(session = %session_id, %provider_id, %model, "conversation moved to another model");
    emit_status(&state).await;

    Ok(CreatedSession {
        id: session_id,
        model,
        provider_id,
        native_tools: capabilities.native_tools,
        vision: capabilities.vision,
        context_length: capabilities.context_length,
    })
}

/// What became of an edit to the plan.
#[derive(Serialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export)]
pub enum PlanEdited {
    /// On the board, and written down where the transcript has a place for it.
    Saved { mark: PlanEditMark },
    /// The list was the plan already there.
    Unchanged,
    /// The plan moved while it was being edited. The panel goes back to it.
    Stale { message: String },
    /// The list breaks a rule the plan holds. The panel stays open on it.
    Invalid { message: String },
}

/// Replaces a conversation's plan with one the person edited.
///
/// Allowed while a turn runs, which is most of the point: the model reads the
/// board at the top of every round, so the edit reaches it at the next one
/// without anything being interrupted. See [`taurus_tools::PlanBoard::edit`]
/// for the rules that keep the model's next list from undoing it.
#[tauri::command]
pub async fn edit_plan(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    seen: Vec<Step>,
    steps: Vec<Step>,
) -> CmdResult<PlanEdited> {
    let entry = state.session(&session_id)?;
    let (steps, edit) = match state.host.edit_plan(&session_id, &seen, steps).await {
        Ok(Some(edited)) => edited,
        Ok(None) => return Ok(PlanEdited::Unchanged),
        Err(refused @ EditRefused::Stale) => {
            return Ok(PlanEdited::Stale {
                message: refused.to_string(),
            })
        }
        Err(EditRefused::Invalid(message)) => return Ok(PlanEdited::Invalid { message }),
    };

    // The log's lock is held a line at a time, never for a turn, so this
    // doesn't wait on one. An edit the log couldn't place is still on the
    // board; it just won't survive a reopen.
    let recorded = entry.log.lock().await.record_plan(&steps, &edit);
    let mark = match recorded {
        Some(mark) => {
            entry.plan_edits.lock().await.push(mark.clone());
            mark
        }
        None => PlanEditMark {
            after: 0,
            steps,
            edit,
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or_default(),
        },
    };
    info!(session = %session_id, "plan edited");
    Ok(PlanEdited::Saved { mark })
}

/// Gives a conversation a title of its own, or takes one away.
///
/// An empty title is a clear rather than an error: the box the user typed in
/// starts out holding the derived title, and emptying it is how you say "go
/// back to that" — see [`sessions::rename`].
///
/// Allowed mid-turn, unlike deleting. A rename touches the transcript's header
/// and nothing a running turn is appending to, and stopping the turn to retitle
/// the conversation it is running in would be a strange thing to have to do.
#[tauri::command]
pub async fn rename_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    title: String,
) -> CmdResult<SessionMeta> {
    // The write is serialized against the log for this conversation when there
    // is one, so a rewrite cannot land between a turn's append and the next.
    // A conversation that is only on disk has nothing to serialize against.
    //
    // Off the runtime either way: a rename rewrites the whole transcript and
    // syncs it, and it is allowed mid-turn — so it must hold neither a worker
    // nor the lock the turn's next record waits on any longer than the write.
    let log = state
        .session(&session_id)
        .ok()
        .map(|entry| entry.log.clone());
    let held = match log {
        Some(log) => Some(log.lock_owned().await),
        None => None,
    };
    let (id, name) = (session_id.clone(), title.clone());
    let meta = off_runtime(move || {
        let _held = held;
        sessions::rename(&id, Some(&name))
    })
    .await?;

    info!(session = %session_id, title = %meta.title, "conversation renamed");
    emit_session(&state, &session_id).await;
    Ok(meta)
}

#[derive(Deserialize, TS)]
#[ts(export)]
pub struct PermissionResponse {
    pub id: String,
    pub decision: PermissionDecision,
}

#[tauri::command]
pub async fn respond_permission(
    state: State<'_, Arc<AppState>>,
    response: PermissionResponse,
) -> CmdResult<()> {
    match state.pending_permissions.remove(&response.id) {
        Some((_, parked)) => {
            // Send failure means the waiting call already gave up; nothing to do.
            let _ = parked.answer.send(response.decision);
            Ok(())
        }
        // Not an error: a turn that was canceled removes its own pending
        // requests, and the UI may answer a moment later.
        None => Ok(()),
    }
}

/// Every permission prompt still waiting for an answer, oldest first.
///
/// What a page asks once it's listening, and again when the one on screen is
/// dealt with. A prompt raised while a page was loading has nobody to hear its
/// event, and the window only shows one at a time.
#[tauri::command]
pub async fn pending_permissions(
    state: State<'_, Arc<AppState>>,
) -> CmdResult<Vec<taurus_tools::PermissionRequest>> {
    Ok(crate::bridge::outstanding(&state.pending_permissions))
}

/// Answers a question card, releasing the tool call parked behind it.
///
/// One answer per question, in the order they were asked, and every one of them
/// may be empty — skipping is a first-class outcome, not a failure to respond.
/// See [`taurus_tools::view::Answer`].
#[tauri::command]
pub async fn answer_questions(
    state: State<'_, Arc<AppState>>,
    id: String,
    answers: Vec<Answer>,
) -> CmdResult<()> {
    match state.pending_questions.remove(&id) {
        Some((_, sender)) => {
            // Send failure means the call gave up first — a cancelled turn, or
            // a closed window. Nothing left to release.
            let _ = sender.send(answers);
            Ok(())
        }
        // Not an error, for the same reason `respond_permission` is not: a card
        // can still be on screen after the turn behind it was cancelled, and a
        // click on it should do nothing rather than raise a banner.
        None => Ok(()),
    }
}

/// Says a turn has ended, when nobody was watching it end.
///
/// Nobody watching is the window not being the app in front, or the window
/// having moved on to another conversation, which is what a release records.
/// A turn ending on the screen somebody is looking at needs no telling, and a
/// turn somebody stopped was ended by them.
async fn notify_done(
    state: &AppState,
    session_id: &str,
    entry: &SessionEntry,
    started: u64,
    outcome: Result<taurus_provider::StopReason, String>,
) {
    if !state.host.settings().await.notify_when_done
        || entry.cancel.lock().await.is_cancelled()
        || outcome == Ok(taurus_provider::StopReason::Canceled)
    {
        return;
    }
    let focused = tauri::Manager::get_webview_window(&state.app, "main")
        .and_then(|window| window.is_focused().ok())
        .unwrap_or(false);
    if focused && !entry.was_released() {
        return;
    }

    let id = session_id.to_string();
    let title = off_runtime(move || Ok(sessions::meta(&id)))
        .await
        .ok()
        .flatten()
        .map(|meta| meta.title)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| "A conversation".into());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(started);
    let body = done_message(now.saturating_sub(started), outcome.err().as_deref());

    use tauri_plugin_notification::NotificationExt;
    if let Err(e) = state
        .app
        .notification()
        .builder()
        .title(title)
        .body(body)
        .show()
    {
        tracing::warn!(error = %e, "could not show the notification for a finished turn");
    }
}

/// The notification's body: how long the turn took, or what stopped it.
fn done_message(seconds: u64, failed: Option<&str>) -> String {
    let took = match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    };
    match failed {
        // Cut, because a provider's error can be a page of JSON and a
        // notification shows two lines of it.
        Some(reason) => {
            let reason: String = reason.chars().take(140).collect();
            format!("Stopped after {took}: {reason}")
        }
        None => format!("Finished after {took}."),
    }
}

#[cfg(test)]
mod notify_tests {
    use super::done_message;

    #[test]
    fn says_how_long_or_what_stopped_it() {
        assert_eq!(done_message(42, None), "Finished after 42s.");
        assert_eq!(done_message(252, None), "Finished after 4m 12s.");
        assert_eq!(done_message(3_900, None), "Finished after 1h 5m.");
        let failed = done_message(10, Some(&"x".repeat(500)));
        assert!(failed.starts_with("Stopped after 10s: xxx"));
        assert!(failed.len() < 200, "{}", failed.len());
    }
}
