//! Driving turns from a terminal.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;

use taurus_agents::proposal::{
    save as save_agent, validate_proposal as validate_agent, AgentProposal,
};
use taurus_core::{Session, UiEvent};
use taurus_host::{sessions, PermissionPromptFactory, SessionLog, TurnRef};
use taurus_provider::Message;
use taurus_skills::proposal::{save, validate_proposal, SkillProposal};
use taurus_tools::PermissionPrompt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::permission::{Policy, TerminalPrompt};
use crate::render::{Format, Renderer};
use crate::{Runtime, SessionArgs};

/// Supplies terminal prompts as the host rebuilds its permission engine.
pub struct TerminalPrompts {
    policy: Policy,
}

impl TerminalPrompts {
    pub fn new(policy: Policy) -> Self {
        Self { policy }
    }
}

impl PermissionPromptFactory for TerminalPrompts {
    fn create(&self) -> Box<dyn PermissionPrompt> {
        Box::new(TerminalPrompt::new(self.policy.clone()))
    }
}

/// Picks up a saved conversation, or starts a fresh one.
///
/// `Some(None)` is a bare `--resume`, meaning this workspace's most recent
/// session. A named session that cannot be found is an error rather than a
/// silent new conversation: continuing somewhere else is not what was asked
/// for, and the mistake is invisible until the model answers without context.
/// A conversation to open: resumed from disk, or new on a model chosen once
/// the resumed one (if any) has said which it was on.
pub(crate) enum Opening {
    New,
    Resumed {
        // Boxed: a conversation is large and `New` is nothing.
        session: Box<Session>,
        log: Box<SessionLog>,
        /// The backend it was last on, when it has moved at least once.
        provider: Option<String>,
    },
}

impl Opening {
    /// The provider and model to resolve: what was asked for on the command
    /// line, then what a resumed conversation was on. Its model only goes with
    /// its own backend: `--provider other` alone means that backend's default.
    pub(crate) fn choice<'a>(
        &'a self,
        args: &'a SessionArgs,
    ) -> (Option<&'a str>, Option<&'a str>) {
        let Opening::Resumed {
            session, provider, ..
        } = self
        else {
            return (args.provider.as_deref(), args.model.as_deref());
        };
        let provider_arg = args.provider.as_deref();
        let same_backend = provider_arg.is_none() || provider_arg == provider.as_deref();
        (
            provider_arg.or(provider.as_deref()),
            args.model
                .as_deref()
                .or(same_backend.then_some(session.model.as_str())),
        )
    }

    pub(crate) fn open(
        self,
        runtime_branch: Option<String>,
        workspace: &std::path::Path,
        model: &str,
    ) -> (Session, SessionLog) {
        match self {
            Opening::Resumed { session, log, .. } => (*session, *log),
            Opening::New => {
                let session = Session::new(model);
                // The CLI records the branch too: a transcript is a transcript,
                // and one started from a terminal must list the same way as one
                // started from the app.
                let log = SessionLog::create(&session, workspace, runtime_branch);
                (session, log)
            }
        }
    }
}

/// Opens what `--resume` names, or the latest conversation for a bare one, and
/// a new one otherwise; see [`Opening`].
async fn open_session(
    runtime: &Runtime,
    resume: Option<&Option<String>>,
    args: &SessionArgs,
) -> Result<(Session, SessionLog, String, String), String> {
    runtime
        .host
        .require_provider(args.provider.as_deref())
        .await?;
    let opening = resumed(runtime, resume).await?;
    let (provider, model) = opening.choice(args);
    let (provider_id, model) = runtime.host.resolve_model(provider, model).await?;
    let workspace = runtime.host.workspace().await;
    let branch = runtime.host.branch().await;
    let (session, log) = opening.open(branch, &workspace, &model);
    Ok((session, log, provider_id, model))
}

/// The provider and model resuming the saved conversation `id` would ask for,
/// by the rule [`Opening::choice`] applies, or `None` if it can't be read.
///
/// For `taurus usage`, so a conversation's account is priced on the model its
/// next request would go to, not on whichever a new one would start on.
pub(crate) fn resumed_choice(
    id: &str,
    args: &SessionArgs,
) -> Option<(Option<String>, Option<String>)> {
    let loaded = sessions::load(id).ok()?;
    let opening = Opening::Resumed {
        session: Box::new(loaded.session),
        log: Box::new(SessionLog::disabled()),
        provider: loaded.provider,
    };
    let (provider, model) = opening.choice(args);
    Some((provider.map(str::to_string), model.map(str::to_string)))
}

async fn resumed(runtime: &Runtime, resume: Option<&Option<String>>) -> Result<Opening, String> {
    let workspace = runtime.host.workspace().await;

    let requested = match resume {
        None => None,
        Some(Some(id)) => Some(id.clone()),
        Some(None) => Some(
            sessions::latest(&workspace)
                .ok_or_else(|| {
                    format!(
                        "no saved sessions for {}. Start one with `taurus repl`.",
                        workspace.display()
                    )
                })?
                .id,
        ),
    };

    let Some(id) = requested else {
        return Ok(Opening::New);
    };

    let opening = reopen(&runtime.host, &id).await?;
    if let Opening::Resumed { session, .. } = &opening {
        eprintln!(
            "  resuming {} — {} messages, model {}",
            session.id,
            session.messages.len(),
            session.model
        );
        if let Some(interrupted) = &session.interrupted {
            eprintln!("  {}", interrupted_notice(interrupted));
        }
        if runtime.host.is_planning(&session.id).await {
            eprintln!(
                "  It's still planning: the next message is planned too, and nothing changes until a plan is approved."
            );
        }
    }
    Ok(opening)
}

/// Reads the saved conversation `id` back in and gets the host ready to go on
/// with it.
///
/// Shared by `--resume` and `taurus acp`'s `session/load`, so a conversation
/// picked up in an editor carries on exactly as one picked up in a terminal.
pub(crate) async fn reopen(host: &taurus_host::Host, id: &str) -> Result<Opening, String> {
    let loaded = sessions::load(id)?;
    // Built from the transcript it was read from, not from the folder this
    // command happens to have open: a session is found by id across every
    // workspace, and appending anywhere else would fork it.
    let log = SessionLog::resume(&loaded);
    // So an unfinished plan, and any edits made to it in the app, go on being
    // restated to the model rather than starting again from nothing, and a
    // conversation left waiting on a plan's approval is still waiting on it.
    host.reopen(&loaded).await;
    Ok(Opening::Resumed {
        session: Box::new(loaded.session),
        log: Box::new(log),
        provider: loaded.provider,
    })
}

/// What to say about a conversation whose last turn ended before its work did.
fn interrupted_notice(interrupted: &taurus_core::Interrupted) -> String {
    let what = match interrupted.cause {
        taurus_core::Cause::Stopped => "Its last turn was interrupted.",
        taurus_core::Cause::Ceiling => "Its last turn used every tool round trip one turn gets.",
    };
    let calls = match interrupted.unanswered {
        0 => String::new(),
        1 => " One call was running, and its outcome is unknown.".to_string(),
        n => format!(" {n} calls were running, and their outcome is unknown."),
    };
    if interrupted.can_continue() {
        format!("{what}{calls} Send {CONTINUE_COMMAND} to pick it up, or any message to go on.")
    } else {
        format!(
            "{what}{calls} It has had {} turns already, so it won't be continued again; send a \
             message to go on.",
            interrupted.attempts
        )
    }
}

/// Continues an interrupted turn instead of sending a message.
const CONTINUE_COMMAND: &str = "/continue";

/// Runs one task and exits.
#[allow(clippy::too_many_arguments)]
pub async fn run_once(
    runtime: &Runtime,
    args: &SessionArgs,
    resume: Option<&Option<String>>,
    task: &str,
    format: Format,
    quiet: bool,
    verbose: bool,
    plan: bool,
) -> Result<ExitCode, String> {
    let (mut session, mut log, provider_id, model) = open_session(runtime, resume, args).await?;
    let provider = runtime.host.provider(&provider_id).await?;

    // Asked only with somebody at a terminal to answer; see [`planned`].
    let asking = runtime.interactive && format == Format::Human;
    // A resumed conversation that was planning goes on planning, and goes
    // through the same question. Run as a plain turn, it would plan and exit
    // with nothing to approve and no way to: resuming it again plans again.
    let plan = plan || runtime.host.is_planning(&session.id).await;
    let ok = if plan {
        planned(
            runtime,
            &provider_id,
            provider,
            &model,
            &mut session,
            &mut log,
            task,
            format,
            quiet,
            verbose,
            asking,
        )
        .await?
    } else {
        let cancel = CancellationToken::new();
        let _interrupts = install_interrupt_handler(cancel.clone());
        turn(
            runtime,
            &provider_id,
            provider,
            &model,
            &mut session,
            &mut log,
            task,
            format,
            quiet,
            verbose,
            cancel,
        )
        .await?
    };
    // Nobody was asked, so the plan printed is the result, and the `--resume`
    // line beside it is meant to carry it out. Ended here, and written down,
    // so resuming does that rather than planning it again. A plan that was
    // asked about and not approved, or a turn that didn't finish, stays
    // planning: resumed, it's asked about again.
    if plan && !asking && ok && runtime.host.is_planning(&session.id).await {
        runtime
            .host
            .set_planning(&session.id, false, Some(&mut log))
            .await;
    }

    handle_proposals(runtime).await;
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Plans `task`, then asks whether to carry the plan out, revising it for as
/// long as the answer is feedback. Returns whether the last turn finished.
///
/// Shared by `run --plan` and the REPL's `/plan`, so the two ask the same
/// question and take the same answers. Without `asking` the plan is the
/// result: it's printed with the `--resume` line that carries it out.
///
/// The conversation is left planning unless the plan was approved. Whether
/// that matters is the caller's business: `run` exits, and the REPL goes on.
#[allow(clippy::too_many_arguments)]
async fn planned(
    runtime: &Runtime,
    provider_id: &str,
    provider: Arc<dyn taurus_provider::Provider>,
    model: &str,
    session: &mut Session,
    log: &mut SessionLog,
    task: &str,
    format: Format,
    quiet: bool,
    verbose: bool,
    asking: bool,
) -> Result<bool, String> {
    runtime
        .host
        .set_planning(&session.id, true, Some(&mut *log))
        .await;

    let mut ok = {
        let cancel = CancellationToken::new();
        let _interrupts = install_interrupt_handler(cancel.clone());
        turn(
            runtime,
            provider_id,
            provider.clone(),
            model,
            session,
            log,
            task,
            format,
            quiet,
            verbose,
            cancel,
        )
        .await?
    };

    // Asked only after a planning turn that finished. One that failed or was
    // interrupted has left a plan nobody should be asked to approve.
    while ok {
        let steps = runtime.host.plan_steps(&session.id).await;
        // No plan usually means a question: the planning nudge tells the model
        // to ask one rather than guess. With somebody here, they answer it and
        // the conversation goes on planning; without, there is nothing to do.
        if steps.is_empty() && !asking {
            eprintln!(
                "taurus: no plan was written, so there's nothing to approve. Nothing was changed."
            );
            ok = false;
            break;
        }
        if steps.is_empty() {
            let reply = ask_line("\nNo plan yet. Reply, or press Enter to stop: ").await?;
            if reply.trim().is_empty() {
                eprintln!("Stopped. Nothing was changed.");
                break;
            }
            let cancel = CancellationToken::new();
            let _interrupts = install_interrupt_handler(cancel.clone());
            ok = turn(
                runtime,
                provider_id,
                provider.clone(),
                model,
                session,
                log,
                reply.trim(),
                format,
                quiet,
                verbose,
                cancel,
            )
            .await?;
            continue;
        }
        if format == Format::Human {
            println!("\nPlan:");
            for (index, step) in steps.iter().enumerate() {
                let check = step
                    .check
                    .as_deref()
                    .map(|c| format!("  (check: {c})"))
                    .unwrap_or_default();
                println!("  {}. {}{check}", index + 1, step.text);
            }
        }
        // Nobody to ask: the plan is the result. Picking it up later is
        // resuming the conversation, which is no longer planning; `run_once`
        // ends it.
        if !asking {
            eprintln!(
                "Planned only; nothing was changed. To carry it out:\n  taurus run --resume {} \"{}\"",
                session.id,
                taurus_host::planning::APPROVED
            );
            break;
        }

        let next = match ask_about_plan().await? {
            PlanAnswer::Proceed => {
                runtime
                    .host
                    .set_planning(&session.id, false, Some(&mut *log))
                    .await;
                taurus_host::planning::APPROVED.to_string()
            }
            PlanAnswer::Stop => {
                eprintln!("Stopped. Nothing was changed.");
                break;
            }
            // Still planning: what they typed goes to the model, which
            // revises the plan and is asked again.
            PlanAnswer::Revise(text) => text,
        };
        let approved = !runtime.host.is_planning(&session.id).await;

        let cancel = CancellationToken::new();
        let _interrupts = install_interrupt_handler(cancel.clone());
        ok = turn(
            runtime,
            provider_id,
            provider.clone(),
            model,
            session,
            log,
            &next,
            format,
            quiet,
            verbose,
            cancel,
        )
        .await?;
        if approved {
            break;
        }
    }
    Ok(ok)
}

/// What the person said to a plan.
enum PlanAnswer {
    Proceed,
    Stop,
    /// Anything else they typed, which is feedback on the plan.
    Revise(String),
}

/// Asks whether to carry out the plan.
///
/// An empty answer stops, as `[y/N]` promises: carrying out a plan is the one
/// choice here that changes files, and it should never be what Enter does.
async fn ask_about_plan() -> Result<PlanAnswer, String> {
    let read = ask_line("\nCarry out this plan? [y] yes  [N] no, or type what to change: ").await?;
    Ok(read_plan_answer(&read))
}

/// Asks on stderr and reads one line from stdin, off the async runtime.
async fn ask_line(question: &'static str) -> Result<String, String> {
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    tokio::task::spawn_blocking(|| {
        let mut buf = String::new();
        std::io::stdin().read_line(&mut buf).map(|_| buf)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

fn read_plan_answer(line: &str) -> PlanAnswer {
    let line = line.trim();
    match line.to_ascii_lowercase().as_str() {
        "y" | "yes" => PlanAnswer::Proceed,
        "" | "n" | "no" => PlanAnswer::Stop,
        _ => PlanAnswer::Revise(line.to_string()),
    }
}

/// Interactive session over stdin.
pub async fn repl(
    runtime: &Runtime,
    args: &SessionArgs,
    resume: Option<&Option<String>>,
) -> Result<ExitCode, String> {
    let (mut session, mut log, provider_id, model) = open_session(runtime, resume, args).await?;
    let provider = runtime.host.provider(&provider_id).await?;

    let capabilities = provider
        .capabilities(&model)
        .await
        .map_err(|e| format!("could not reach provider '{provider_id}': {e}"))?;

    eprintln!(
        "taurus — {} in {}",
        model,
        runtime.host.workspace().await.display()
    );
    if !capabilities.native_tools {
        eprintln!("  {model} has no built-in tool calling; using prompted tool calls.");
    }
    eprintln!("  {PLAN_COMMAND} <request> to plan before doing. Ctrl-D to exit, Ctrl-C to interrupt a turn.\n");

    let ended = converse(
        runtime,
        &provider_id,
        provider,
        &model,
        &mut session,
        &mut log,
    )
    .await;

    // A command started with `background: true` is a child of this process and
    // nothing else. Leaving the shell would otherwise leave a dev server
    // running with no way left to reach it, however the shell came to be left.
    runtime.host.stop_background();

    ended
}

/// The prompt, until somebody leaves.
async fn converse(
    runtime: &Runtime,
    provider_id: &str,
    provider: Arc<dyn taurus_provider::Provider>,
    model: &str,
    session: &mut Session,
    log: &mut SessionLog,
) -> Result<ExitCode, String> {
    loop {
        eprint!("› ");
        let _ = std::io::stderr().flush();

        // Reading stdin blocks; keep it off the async runtime.
        let read = tokio::task::spawn_blocking(move || {
            let mut buf = String::new();
            std::io::stdin().read_line(&mut buf).map(|n| (n, buf))
        })
        .await
        .map_err(|e| e.to_string())?;

        let line = match read {
            Ok((0, _)) => break, // EOF
            Ok((_, buf)) => buf,
            Err(e) => return Err(e.to_string()),
        };

        let task = line.trim();
        if task.is_empty() {
            continue;
        }
        if matches!(task, "exit" | "quit" | ":q") {
            break;
        }
        // A conversation resumed while planning plans what's typed, the way
        // `/plan` would, and is asked about the plan afterwards. Without that
        // the REPL would have no way to approve it, and every message would
        // plan.
        let still_planning = runtime.host.is_planning(&session.id).await;
        if let Some(request) = plan_request(task).or(still_planning.then_some(task)) {
            if request.is_empty() {
                eprintln!("  {PLAN_COMMAND} needs something to plan: {PLAN_COMMAND} split the parser in two\n");
                continue;
            }
            plan_then_do(
                runtime,
                provider_id,
                provider.clone(),
                model,
                session,
                log,
                request,
                true,
            )
            .await?;
            handle_proposals(runtime).await;
            eprintln!();
            continue;
        }

        // A fresh token per turn so an interrupted turn does not kill the next.
        let cancel = CancellationToken::new();
        let _interrupts = install_interrupt_handler(cancel.clone());

        turn(
            runtime,
            provider_id,
            provider.clone(),
            model,
            session,
            log,
            task,
            Format::Human,
            false,
            false,
            cancel,
        )
        .await?;

        handle_proposals(runtime).await;
        eprintln!();
    }

    Ok(ExitCode::SUCCESS)
}

/// Plans one request in the REPL, the way `run --plan` does.
const PLAN_COMMAND: &str = "/plan";

/// The request after a leading `/plan`, empty when there's none, or `None`
/// when the line is something else.
///
/// Checked before skills and sub-agents are, the way `/continue` is, so a
/// skill called `plan` can't be reached from the REPL by its name. A word
/// that only starts with it, like `/planner`, is still theirs.
fn plan_request(task: &str) -> Option<&str> {
    let rest = task.strip_prefix(PLAN_COMMAND)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// A REPL's `/plan`: plans, asks, and leaves the conversation doing again
/// whatever the answer was.
///
/// `run --plan` can leave a conversation planning because the process ends
/// with it. A REPL goes on, and a `/plan` that was stopped or interrupted
/// shouldn't make every later message plan too. Its plan is dropped as well:
/// left on the board, a plan somebody said no to would be restated to the
/// model each turn as unfinished work to get on with.
#[allow(clippy::too_many_arguments)]
async fn plan_then_do(
    runtime: &Runtime,
    provider_id: &str,
    provider: Arc<dyn taurus_provider::Provider>,
    model: &str,
    session: &mut Session,
    log: &mut SessionLog,
    request: &str,
    asking: bool,
) -> Result<bool, String> {
    let ok = planned(
        runtime,
        provider_id,
        provider,
        model,
        session,
        log,
        request,
        Format::Human,
        false,
        false,
        asking,
    )
    .await?;
    // Written down as well as done: a REPL conversation resumed later would
    // otherwise come back planning, from a `/plan` that had finished.
    if runtime.host.is_planning(&session.id).await {
        runtime
            .host
            .set_planning(&session.id, false, Some(&mut *log))
            .await;
        runtime.host.forget_plan(&session.id).await;
    }
    Ok(ok)
}

/// One turn, streamed to the terminal. Returns whether it completed cleanly.
#[allow(clippy::too_many_arguments)]
async fn turn(
    runtime: &Runtime,
    provider_id: &str,
    provider: Arc<dyn taurus_provider::Provider>,
    model: &str,
    session: &mut Session,
    log: &mut SessionLog,
    task: &str,
    format: Format,
    quiet: bool,
    verbose: bool,
    cancel: CancellationToken,
) -> Result<bool, String> {
    runtime.host.remember_session(provider_id, model).await;
    // Before anything is spent: a forked conversation whose files are set
    // aside would have its model reading another branch's.
    runtime.host.ensure_on_disk(&session.id).await?;

    // A leading `/name` runs that skill, or hands the line to that sub-agent.
    // Resolved before the turn starts so a mistyped command costs nothing: the
    // user gets told, and no request is made. `task` stays what names the turn,
    // being what was actually asked.
    let continuing = task.trim() == CONTINUE_COMMAND;
    let prompt = if continuing {
        String::new()
    } else {
        match runtime.host.expand_command(task).await {
            Some(Ok(invocation)) => invocation.prompt,
            // A failed turn rather than an error, which would end a REPL over
            // a typo. `run` still exits non-zero.
            Some(Err(e)) => {
                eprintln!("taurus: {e}");
                return Ok(false);
            }
            None => task.to_string(),
        }
    };

    let agent = runtime
        .host
        .build_agent(
            provider,
            model,
            cancel,
            TurnRef {
                session_id: &session.id,
                prompt: task,
                unattended: None,
            },
        )
        .await;

    let (tx, mut rx) = mpsc::channel::<UiEvent>(256);
    let mut renderer = Renderer::new(format, quiet, verbose);
    let printer = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            renderer.handle(&event);
        }
        renderer.finish();
        renderer
    });

    // Lent to the loop for the turn, which records each round as it happens
    // rather than all of it at the end: a CLI turn killed half way used to
    // leave nothing of itself behind.
    let shared = Arc::new(tokio::sync::Mutex::new(std::mem::replace(
        log,
        SessionLog::disabled(),
    )));
    let agent = agent.with_recorder(Arc::new(sessions::SharedLog(shared.clone())));
    let outcome = if continuing {
        agent.continue_turn(session, tx).await
    } else {
        agent.run_turn(session, Message::user(prompt), tx).await
    };
    let mut renderer = printer.await.map_err(|e| e.to_string())?;
    if let Err(e) = &outcome {
        renderer.failed(&e.to_string());
    }
    drop(agent);
    *log = Arc::try_unwrap(shared)
        .map_err(|_| "the transcript was still in use after the turn".to_string())?
        .into_inner();

    match outcome {
        Ok(_) => Ok(true),
        Err(e) => {
            eprintln!("taurus: {e}");
            // Only a turn out of rounds leaves one behind live; a stopped
            // process has nobody left to tell.
            if let Some(interrupted) = &session.interrupted {
                eprintln!("  {}", interrupted_notice(interrupted));
            }
            Ok(false)
        }
    }
}

/// Reviews whatever the agent proposed during the turn.
///
/// With a terminal, asks. Without one, reports and discards — writing a skill
/// nobody reviewed would defeat the approval gate the whole design rests on.
async fn handle_proposals(runtime: &Runtime) {
    handle_skill_proposals(runtime).await;
    handle_agent_proposals(runtime).await;
}

async fn handle_skill_proposals(runtime: &Runtime) {
    let proposals: Vec<SkillProposal> = {
        let mut queued = runtime.proposals.proposals.lock().await;
        std::mem::take(&mut *queued)
    };
    if proposals.is_empty() {
        return;
    }

    for proposal in proposals {
        if let Err(e) = validate_proposal(&proposal, &*runtime.host.catalog().read().await) {
            eprintln!("  skill '{}' rejected: {e}", proposal.name);
            continue;
        }

        if !runtime.interactive {
            eprintln!(
                "  skill '{}' was proposed but not saved (no terminal to review it).\n    \
                 Run `taurus repl` or open the app to review it.",
                proposal.name
            );
            continue;
        }

        if !review(&proposal) {
            continue;
        }

        let root = taurus_host::config::workspace_skills_dir(&runtime.host.workspace().await);
        match save(&proposal, &root) {
            Ok(dir) => {
                eprintln!("  saved skill to {}", dir.display());
                // Reload so it is usable in the very next turn of a REPL.
                runtime.host.reload().await;
            }
            Err(e) => eprintln!("  could not save skill: {e}"),
        }
    }
}

/// The same review, for sub-agents the turn proposed.
///
/// Kept beside the skill flow rather than folded into it: the two carry
/// different fields and print differently, and a shared loop over an enum would
/// be longer than both.
async fn handle_agent_proposals(runtime: &Runtime) {
    let proposals: Vec<AgentProposal> = {
        let mut queued = runtime.agent_proposals.proposals.lock().await;
        std::mem::take(&mut *queued)
    };
    if proposals.is_empty() {
        return;
    }

    // Re-checked here rather than trusted from propose time: the roster and the
    // tool registry can both have moved since, and this is the last point
    // before a file is written.
    let available: Vec<String> = runtime
        .host
        .registry()
        .read()
        .await
        .names()
        .map(str::to_string)
        .collect();

    for proposal in proposals {
        let verdict = {
            let catalog = runtime.host.agent_catalog().read().await;
            validate_agent(&proposal, &catalog, &available)
        };
        if let Err(e) = verdict {
            eprintln!("  agent '{}' rejected: {e}", proposal.name);
            continue;
        }

        if !runtime.interactive {
            eprintln!(
                "  agent '{}' was proposed but not saved (no terminal to review it).\n    \
                 Run `taurus repl` or open the app to review it.",
                proposal.name
            );
            continue;
        }

        if !review_agent(&proposal) {
            continue;
        }

        let root = taurus_host::config::workspace_agents_dir(&runtime.host.workspace().await);
        match save_agent(&proposal, &root) {
            Ok(path) => {
                eprintln!("  saved agent to {}", path.display());
                // Narrower than a full reload, which would restart every MCP
                // server to pick up one markdown file.
                runtime.host.rescan_agents().await;
            }
            Err(e) => eprintln!("  could not save agent: {e}"),
        }
    }
}

/// Shows a proposed agent and asks whether to keep it.
fn review_agent(proposal: &AgentProposal) -> bool {
    let mut err = std::io::stderr();
    let _ = writeln!(
        err,
        "\n  Taurus wants to save a sub-agent: {}",
        proposal.name
    );
    let _ = writeln!(err, "    {}", proposal.description);
    let _ = writeln!(
        err,
        "    tools: {}",
        match &proposal.tools {
            Some(tools) => tools.join(", "),
            None => "inherits yours".to_string(),
        }
    );
    let _ = write!(err, "  [v] view prompt  [y] save  [n] discard: ");
    let _ = err.flush();

    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }

    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => true,
        "v" | "view" => {
            let _ = writeln!(err, "\n{}\n", proposal.prompt);
            let _ = write!(err, "  [y] save  [n] discard: ");
            let _ = err.flush();
            let mut second = String::new();
            let _ = std::io::stdin().read_line(&mut second);
            matches!(second.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        }
        _ => false,
    }
}

/// Shows a proposal and asks whether to keep it.
fn review(proposal: &SkillProposal) -> bool {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "\n  Taurus wants to save a skill: {}", proposal.name);
    let _ = writeln!(err, "    {}", proposal.description);
    let _ = writeln!(err, "    fires when: {}", proposal.when_to_use);
    for script in &proposal.scripts {
        let _ = writeln!(
            err,
            "    bundles script: {} ({})",
            script.path, script.interpreter
        );
    }
    for file in &proposal.files {
        let _ = writeln!(err, "    bundles file: {}", file.path);
    }
    let _ = write!(err, "  [v] view  [y] save  [n] discard: ");
    let _ = err.flush();

    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }

    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => true,
        "v" | "view" => {
            let _ = writeln!(err, "\n{}\n", proposal.body);
            for script in &proposal.scripts {
                let _ = writeln!(err, "--- {} ---\n{}\n", script.path, script.content);
            }
            for file in &proposal.files {
                let _ = writeln!(err, "--- {} ---\n{}\n", file.path, file.content);
            }
            let _ = write!(err, "  [y] save  [n] discard: ");
            let _ = err.flush();
            let mut second = String::new();
            let _ = std::io::stdin().read_line(&mut second);
            matches!(second.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        }
        _ => false,
    }
}

/// Makes Ctrl-C cancel the turn rather than kill the process, so a half-written
/// file gets its tool call cleaned up and the session ends consistently.
/// Cancels `cancel` on Ctrl-C, for as long as the returned guard is held.
///
/// Held for one turn. Left running, every turn of a REPL added a listener that
/// outlived it, and the next Ctrl-C woke them all: "interrupted" printed once
/// per turn so far, each cancelling a token nothing was using.
#[must_use = "the handler stops when this is dropped"]
fn install_interrupt_handler(cancel: CancellationToken) -> Interrupts {
    Interrupts(tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            if std::io::stderr().is_terminal() {
                eprintln!("\n  interrupted");
            }
            cancel.cancel();
        }
    }))
}

/// See [`install_interrupt_handler`].
struct Interrupts(tokio::task::JoinHandle<()>);

impl Drop for Interrupts {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_carries_out_a_plan() {
        assert!(matches!(read_plan_answer("y\n"), PlanAnswer::Proceed));
        assert!(matches!(read_plan_answer(" YES "), PlanAnswer::Proceed));
        // Enter is no: carrying it out is the choice that changes files.
        assert!(matches!(read_plan_answer("\n"), PlanAnswer::Stop));
        assert!(matches!(read_plan_answer("n"), PlanAnswer::Stop));
        match read_plan_answer("  keep the old constructor too\n") {
            PlanAnswer::Revise(text) => assert_eq!(text, "keep the old constructor too"),
            _ => panic!("feedback was not sent back to the planner"),
        }
    }

    #[test]
    fn a_resumed_conversation_goes_on_with_what_it_was_on_unless_told_otherwise() {
        let mut session = Session::new("qwen3:8b");
        session.id = "s1".into();
        let resumed = Opening::Resumed {
            session: Box::new(session),
            log: Box::new(SessionLog::disabled()),
            provider: Some("ollama".into()),
        };
        let args = |provider: Option<&str>, model: Option<&str>| SessionArgs {
            workspace: None,
            provider: provider.map(String::from),
            model: model.map(String::from),
        };
        assert_eq!(
            resumed.choice(&args(None, None)),
            (Some("ollama"), Some("qwen3:8b"))
        );
        assert_eq!(
            resumed.choice(&args(None, Some("llama3"))),
            (Some("ollama"), Some("llama3"))
        );
        // Another backend: its own default, not this conversation's model name.
        assert_eq!(
            resumed.choice(&args(Some("openai"), None)),
            (Some("openai"), None)
        );
        assert_eq!(Opening::New.choice(&args(None, None)), (None, None));
    }
    use taurus_core::testing::FakeProvider;

    /// `TAURUS_HOME` is one setting for the whole test process, so one folder
    /// for all of them, and nothing here reads or writes the real one.
    fn home() {
        static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = HOME.get_or_init(|| tempfile::TempDir::new().unwrap());
        std::env::set_var(taurus_host::config::HOME_ENV, dir.path());
    }

    fn runtime(workspace: &std::path::Path) -> Runtime {
        home();
        let policy = Policy::default();
        let proposals = Arc::new(taurus_skills::proposal::CollectingSink::default());
        let agent_proposals = Arc::new(taurus_agents::proposal::CollectingSink::default());
        let host = Arc::new(taurus_host::Host::new(
            workspace.to_path_buf(),
            Arc::new(TerminalPrompts::new(policy)),
            Arc::new(crate::ask::TerminalAsker::new()),
            proposals.clone(),
            agent_proposals.clone(),
        ));
        Runtime {
            host,
            proposals,
            agent_proposals,
            interactive: false,
        }
    }

    #[tokio::test]
    async fn a_proposed_agent_is_dealt_with_when_no_skill_was_proposed() {
        let workspace = tempfile::TempDir::new().unwrap();
        let runtime = runtime(workspace.path());
        runtime
            .agent_proposals
            .proposals
            .lock()
            .await
            .push(AgentProposal::new(
                "code-reviewer",
                "Reads a diff and reports what is wrong with it",
                "Read the diff you are given and report what is wrong with it, most severe first.",
            ));

        handle_proposals(&runtime).await;

        assert!(runtime.agent_proposals.proposals.lock().await.is_empty());
    }

    #[test]
    fn plan_takes_the_rest_of_the_line_as_its_request() {
        assert_eq!(
            plan_request("/plan split the parser in two"),
            Some("split the parser in two")
        );
        assert_eq!(plan_request("/plan   tidy up  "), Some("tidy up"));
        // Said alone, it's still the command, and the REPL asks what to plan.
        assert_eq!(plan_request("/plan"), Some(""));
        // Someone else's command that happens to start the same way.
        assert_eq!(plan_request("/planner go"), None);
        assert_eq!(plan_request("plan this"), None);
    }

    #[tokio::test]
    async fn a_plan_in_the_repl_leaves_the_conversation_doing_again() {
        let workspace = tempfile::TempDir::new().unwrap();
        let runtime = runtime(workspace.path());
        let mut session = Session::new("scripted");
        let mut log = SessionLog::disabled();
        let provider = FakeProvider::new(vec![
            taurus_core::testing::ScriptedTurn::tool_call(
                "t1",
                "update_plan",
                serde_json::json!({ "steps": [
                    { "text": "Read src/parser.rs", "state": "todo" },
                    { "text": "Move the tokenizer out", "state": "todo" },
                ] }),
            ),
            taurus_core::testing::ScriptedTurn::text("That's the plan."),
        ]);

        // Nobody asked, so the plan is written and goes unapproved, which is
        // the same place a REPL is left in by an answer of no.
        let ok = plan_then_do(
            &runtime,
            "fake",
            provider,
            "scripted",
            &mut session,
            &mut log,
            "split the parser in two",
            false,
        )
        .await;

        assert_eq!(ok, Ok(true));
        assert!(
            !runtime.host.is_planning(&session.id).await,
            "the next message would plan too"
        );
        assert!(
            runtime.host.plan_steps(&session.id).await.is_empty(),
            "a plan nobody approved would be restated as work to get on with"
        );
    }

    /// The scripted turns of a planning turn that writes a plan.
    fn writes_a_plan() -> Arc<FakeProvider> {
        FakeProvider::new(vec![
            taurus_core::testing::ScriptedTurn::tool_call(
                "t1",
                "update_plan",
                serde_json::json!({ "steps": [{ "text": "Read src/parser.rs", "state": "todo" }] }),
            ),
            taurus_core::testing::ScriptedTurn::text("That's the plan."),
        ])
    }

    #[tokio::test]
    async fn a_plan_in_the_repl_is_written_down_as_over() {
        // Doing again in memory isn't enough: resumed tomorrow, the REPL
        // conversation would come back planning from a `/plan` that finished.
        let workspace = tempfile::TempDir::new().unwrap();
        let runtime = runtime(workspace.path());
        let mut session = Session::new("scripted");
        let mut log = SessionLog::create(&session, workspace.path(), None);

        plan_then_do(
            &runtime,
            "fake",
            writes_a_plan(),
            "scripted",
            &mut session,
            &mut log,
            "split the parser in two",
            false,
        )
        .await
        .unwrap();

        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(text.contains(r#""type":"planning","on":true"#), "{text}");
        assert!(!sessions::load(&session.id).unwrap().planning);
    }

    #[tokio::test]
    async fn resuming_a_conversation_that_was_planning_plans() {
        let workspace = tempfile::TempDir::new().unwrap();
        home();
        let mut session = Session::new("scripted");
        session.push(Message::user("split the parser in two"));
        let mut log = SessionLog::create(&session, workspace.path(), None);
        log.record(&session);
        log.record_planning(true);

        // A process that has never heard of it.
        let runtime = runtime(workspace.path());
        resumed(&runtime, Some(&Some(session.id.clone())))
            .await
            .unwrap();
        assert!(runtime.host.is_planning(&session.id).await);
    }

    #[tokio::test]
    async fn a_plan_not_yet_approved_is_planning_on_disk_too() {
        // What a process that dies at the question leaves behind, so the
        // conversation resumes still waiting on the plan.
        let workspace = tempfile::TempDir::new().unwrap();
        let runtime = runtime(workspace.path());
        let mut session = Session::new("scripted");
        let mut log = SessionLog::create(&session, workspace.path(), None);

        planned(
            &runtime,
            "fake",
            writes_a_plan(),
            "scripted",
            &mut session,
            &mut log,
            "split the parser in two",
            Format::Human,
            true,
            false,
            false,
        )
        .await
        .unwrap();

        assert!(sessions::load(&session.id).unwrap().planning);
    }

    #[tokio::test]
    async fn a_mistyped_command_fails_the_turn_and_not_the_session() {
        let workspace = tempfile::TempDir::new().unwrap();
        let runtime = runtime(workspace.path());
        let mut session = Session::new("scripted");
        let mut log = SessionLog::disabled();

        let outcome = turn(
            &runtime,
            "fake",
            FakeProvider::new(vec![]),
            "scripted",
            &mut session,
            &mut log,
            "/no-such-command do something",
            Format::Human,
            true,
            false,
            CancellationToken::new(),
        )
        .await;

        assert_eq!(outcome, Ok(false));
        assert!(
            session.messages.is_empty(),
            "nothing was asked of the model"
        );
    }
}
