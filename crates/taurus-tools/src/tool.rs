//! The tool trait, its error type, and the context handed to every call.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::budget::OutputBudget;
use crate::diff::FileDiff;
use crate::permission::{Asking, PermissionEngine};

/// What a tool does to the world. Drives the permission tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Effect {
    /// Observes without changing anything. Auto-allowed inside the workspace.
    Read,
    /// Creates, modifies, or deletes files.
    Write,
    /// Runs a program.
    Execute,
    /// Reaches outside the machine.
    Network,
}

impl Effect {
    /// Read-only tools are safe to run concurrently within one turn; anything
    /// else is serialized so ordering stays deterministic.
    pub fn is_concurrent_safe(self) -> bool {
        self == Effect::Read
    }
}

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("{path} is outside the workspace ({root})")]
    OutsideWorkspace { path: String, root: String },

    #[error("permission denied by the user")]
    Denied,

    #[error("no such tool: {0}")]
    NotFound(String),

    /// A call that was well formed and is refused on its merits.
    ///
    /// The distinction from [`ToolError::InvalidInput`] is entirely about the
    /// advice that follows it. "Check the tool's schema and retry" is the right
    /// thing to tell a model that sent a malformed call, and exactly the wrong
    /// thing to tell one whose call was perfectly formed and asked for
    /// something that will not happen — there, retrying *is* the failure. The
    /// reported case: `update_plan` refusing a plan identical to the one
    /// already on the board, and the model reading the appended "retry" as
    /// instructions and sending it again.
    #[error("{0}")]
    Rejected(String),

    #[error("{0}")]
    Failed(String),

    #[error("canceled")]
    Canceled,

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ToolError {
    /// A stable, low-cardinality name for this kind of failure, for
    /// `error.type` on a span. See [`taurus_provider::ProviderError::kind`].
    pub fn kind(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid_input",
            Self::Rejected(_) => "rejected",
            Self::OutsideWorkspace { .. } => "outside_workspace",
            Self::Denied => "denied",
            Self::NotFound(_) => "not_found",
            Self::Failed(_) => "failed",
            Self::Canceled => "canceled",
            Self::Io(_) => "io",
        }
    }

    /// Whether [`Self::to_model_message`] says anything about the call that
    /// produced it.
    ///
    /// The stall detector counts a repeated failure by the answer the model got
    /// rather than the arguments it sent, because a model retrying a refusal
    /// rarely sends byte-identical JSON. That only identifies a call when the
    /// answer was written about that call. These are the ones that are the same
    /// sentence whatever was asked for, and reading them as an identity would
    /// count three different calls the user turned down as one call made three
    /// times.
    pub fn describes_the_call(&self) -> bool {
        match self {
            // One fixed sentence apiece. `Denied` in particular tells the model
            // to go and try something else, so counting it as a repeat punishes
            // the model for doing as it was told.
            Self::Denied | Self::Canceled => false,
            // A tool that failed without saying why has said nothing about this
            // call either, and every other silent failure renders identically.
            Self::InvalidInput(m) | Self::Rejected(m) | Self::Failed(m) => !m.trim().is_empty(),
            _ => true,
        }
    }

    /// Rendered back to the model as an error tool result. Phrased so the model
    /// can act on it rather than just apologize.
    pub fn to_model_message(&self) -> String {
        match self {
            Self::InvalidInput(m) => {
                format!("Invalid input: {m}. Check the tool's schema and retry.")
            }
            // No "retry", and one sentence saying so. A refusal on the merits
            // is stable: the same call will be refused the same way for as long
            // as the thing it asked for stays impossible, and a model told to
            // try again is a model that will.
            Self::Rejected(m) => {
                format!("Refused: {m}. Sending this call again unchanged will fail the same way.")
            }
            Self::OutsideWorkspace { path, root } => format!(
                "Refused: {path} is outside the workspace ({root}). Only paths under the \
                 workspace root can be accessed."
            ),
            Self::Denied => {
                "The user denied this action. Do not retry it; choose another approach or ask \
                 what they would prefer."
                    .into()
            }
            Self::NotFound(name) => {
                format!("No tool named '{name}' exists. Use only the tools listed for you.")
            }
            // A tool can fail with nothing to say — an MCP server that sets
            // `isError` over an empty body is the case that turns up. Handing
            // the model a blank error to reason about is worse than admitting
            // there is no detail to give.
            other => match other.to_string() {
                m if m.trim().is_empty() => "The tool failed without reporting why.".into(),
                m => m,
            },
        }
    }
}

/// What a tool call produced, or why it did not.
///
/// The success side is a block list rather than a string because some answers
/// are not text: a screenshot, a rendered chart, a page of a PDF. `From<String>`
/// and `From<&str>` are implemented, so a tool with nothing but prose to return
/// still writes `Ok("...".into())` and never thinks about blocks.
pub type ToolResult = Result<taurus_provider::ToolOutput, ToolError>;

/// Something that checks a file the file tools just wrote: in practice the
/// workspace's language servers (`taurus-lsp`), wired in by the host.
///
/// A trait here rather than a dependency on that crate, for the reason
/// [`ToolProgress`] is one: the tools need to ask, not to know who answers.
#[async_trait]
pub trait Diagnostics: Send + Sync {
    /// Starts whatever checks `path`, without waiting for it.
    fn warm(&self, path: &Path);

    /// What there is to say about `path` now that it holds `text`, written for
    /// the model and named by `display`. `None` when there's nothing to say,
    /// or nothing could say it in time.
    async fn after_write(&self, path: &Path, display: &str, text: &str) -> Option<String>;
}

/// Where a tool reports what it is doing before it has a result.
///
/// Only worth implementing for calls long enough that silence is ambiguous. A
/// sub-agent can work for a minute, and a card that says "running" for that
/// long is indistinguishable from one that has hung.
///
/// Deliberately one method taking a rendered line, rather than the UI event
/// type: that lives in `taurus-core`, which depends on this crate, and a tool
/// reporting progress does not need to know how progress is drawn.
#[async_trait]
pub trait ToolProgress: Send + Sync {
    async fn step(&self, label: String);

    /// This call has a conversation of its own, kept under `session`.
    ///
    /// Delegation is the only caller: a sub-agent's transcript is written
    /// somewhere the parent's card can offer to open, and the id is how it
    /// finds it. Announced when the child *starts*, so a delegation that is
    /// still running or was canceled can be read too — those being the ones
    /// somebody most wants to read.
    ///
    /// Defaulted to nothing, because it is nothing for every other tool.
    async fn transcript(&self, session: String, agent: String) {
        let _ = (session, agent);
    }

    /// This call's delegate has stopped, and this is what it handed back.
    ///
    /// Delegation is the only caller, as with [`Self::transcript`]. Sent once,
    /// when the delegate stops, so the card can say how it stopped without
    /// reading the result's prose.
    async fn delegate_report(&self, report: crate::delegate::DelegateReport) {
        let _ = report;
    }

    /// This call has returned, and its work goes on in the background. Its
    /// report comes later, through [`Self::delegate_report`].
    async fn detached(&self) {}

    /// Something this call's delegate did while it runs. Delegation is the
    /// only caller. See [`crate::delegate::DelegateStep`].
    async fn activity(&self, step: crate::delegate::DelegateStep) {
        let _ = step;
    }
}

/// Everything a tool needs at call time.
#[derive(Clone)]
pub struct ToolContext {
    pub workspace: PathBuf,
    /// Directories read-only tools may reach into besides the workspace.
    ///
    /// In practice two things: the loaded skills' own directories, so a
    /// procedure that says "see references/REFERENCE.md" can be followed when
    /// the skill lives under the home directory, and [`Self::command_output`],
    /// so a stream this harness wrote out whole can be read back. Reads only —
    /// nothing here widens what may be written, and the workspace remains the
    /// only place this agent changes.
    pub readable_roots: Vec<PathBuf>,
    /// The workspace in canonical form, resolved on the first path check and
    /// shared by every clone. See [`crate::path_guard::HeldRoot`].
    root: crate::path_guard::HeldRoot,
    pub permissions: Arc<PermissionEngine>,
    pub cancel: CancellationToken,
    /// The open turn that file changes are checkpointed into.
    ///
    /// Optional because not every caller wants a rewindable turn — a piped run
    /// that only reads, an example, a test. Cloning the context shares the
    /// recorder, which is how a sub-agent's writes land in the turn that
    /// spawned it.
    pub checkpoints: Option<Arc<crate::checkpoint::TurnRecorder>>,
    /// What the last command read of the workspace, so the next one need not
    /// read it again. See [`crate::sweep::SweepCache`].
    ///
    /// The host hands every turn the one it holds for the workspace, so a
    /// turn's first command reuses what the last turn's commands read. Where
    /// nothing outlives the turn — an example, a test — `with_checkpoints`
    /// opens one for the turn alone, because a sweep only runs when there is a
    /// turn to record it into. Shared by a clone of this context for the same
    /// reason the recorder is — a
    /// sub-agent's commands sweep the same workspace, and reading it a second
    /// time on their behalf would answer the same question twice.
    pub sweeps: Option<Arc<crate::sweep::SweepCache>>,
    /// The commands running in the background, which belong to the workspace
    /// rather than to any one turn.
    ///
    /// `None` where nothing outlives the call — an example, a test, a tool run
    /// directly — and there `run_command` refuses to start one rather than
    /// starting something nobody can read or stop.
    pub jobs: Option<Arc<crate::jobs::Jobs>>,
    /// Where a command's output is written whole when what the model is shown
    /// had to be cut short.
    ///
    /// Outside the workspace, for the reason every other record is: a build log
    /// holds the project's contents, and keeping it in the project is how it
    /// gets committed. It is in [`Self::readable_roots`] instead, which is what
    /// lets `read_file` open it and nothing widen what may be written.
    ///
    /// `None` wherever nothing outlives the call — an example, a test, a tool
    /// run directly — and there a cut says only how much it dropped, which is
    /// what it said before this existed.
    pub command_output: Option<PathBuf>,
    /// Bound to one tool call by the agent loop, so a report lands on the right
    /// card. `None` outside a loop that draws anything — the CLI's piped mode,
    /// examples, tests.
    pub progress: Option<Arc<dyn ToolProgress>>,
    /// The user's configured hooks, if any.
    ///
    /// `None` outside a harness that loaded config — an example, a test, a
    /// caller running one tool directly. Shared by a clone of this context, so
    /// a sub-agent's calls go through the same hooks the parent's do: a guard
    /// that a delegate could route around is not a guard.
    pub hooks: Option<Arc<taurus_hooks::HookRunner>>,
    /// What checks a file after the file tools write it: the workspace's
    /// language servers, in the app and the CLI.
    ///
    /// `None` wherever none were started — an untrusted workspace, a test, a
    /// tool run directly — and there a write says only that it wrote. Shared
    /// by a clone, so a delegate's edits are checked too; one working in its
    /// own copy of the workspace writes outside the folder the servers were
    /// started in, and those are left unchecked rather than checked against
    /// the wrong project.
    pub diagnostics: Option<Arc<dyn Diagnostics>>,
    /// The conversation these calls belong to, passed to hooks so one can tell
    /// two sessions apart, and carried onto every permission request so a
    /// window can say which conversation is asking. `None` wherever there is no
    /// session.
    pub session_id: Option<String>,
    /// Whether a call that needs a decision is refused rather than left waiting
    /// for one. See [`Asking::unattended`].
    ///
    /// Shared rather than copied, so it can be turned on while the turn is
    /// already running — which is the whole point, since whoever sets it is
    /// about to walk away — and so a delegate answers to the same switch its
    /// parent does.
    pub unattended: Arc<AtomicBool>,
    /// The id of the call this context was built for.
    ///
    /// Only [`crate::builtin::present::AskUser`] reads it, and only because it
    /// has to: the question card the user is looking at was drawn from this id,
    /// so the wait for their answer has to be registered under the same one.
    /// `None` wherever the caller runs a tool outside the agent loop.
    pub call_id: Option<String>,
    /// How much of the model's context window one answer may take.
    ///
    /// Set by the agent loop from the window the provider reports for the model
    /// this turn is on, so a tool sizes its answer to the thing that has to
    /// hold it. [`OutputBudget::unknown`] everywhere the window is not
    /// knowable — a tool run directly, an example, a test — and there every cap
    /// is the constant it was before this existed.
    ///
    /// A plain value rather than something shared, because a sub-agent can be
    /// on a different model than the turn that spawned it: it inherits this by
    /// cloning the context and then its own loop replaces it with its own
    /// model's window on the first call it makes.
    pub budget: OutputBudget,
    /// Where a delegate's changed files are collected, when this context
    /// belongs to one. See [`crate::delegate::Touched`].
    ///
    /// Set by the delegation on the context it hands its child, and `None`
    /// everywhere else. Not shared with the parent: a clone the child makes
    /// shares the child's, which is the point.
    pub touched: Option<Arc<crate::delegate::Touched>>,
    /// The turn's outstanding background work. See [`crate::pending`].
    ///
    /// Set by the agent loop on the contexts it hands its tools, and `None`
    /// everywhere nothing waits for a report — a delegate, an example, a
    /// tool run directly — where background work is refused.
    pub pending: Option<Arc<crate::pending::Pending>>,
    /// Where tokens spent on this turn's behalf by something other than its
    /// own requests are added up: a delegate's whole conversation.
    ///
    /// Set by the agent loop, which folds it into the session's usage after
    /// every round; `None` wherever nothing reads it. Without it a delegation
    /// was free on every screen that reports cost, and a turn that handed its
    /// work to three children read as the cheapest one of the day.
    ///
    /// By model, because a delegate can run on a different one than the turn
    /// that spawned it.
    pub spent: Option<Arc<std::sync::Mutex<taurus_provider::Spend>>>,
    /// This call's place in the look after a command, for a tool that outlives
    /// the call to take with it. See [`crate::protected`].
    pub(crate) protected: Option<Arc<std::sync::Mutex<Option<crate::protected::Ticket>>>>,
    /// Whether a covered call runs under [`crate::sandbox`]. Off only for tests of
    /// the look afterwards, which need the writes to land.
    pub(crate) fencing: bool,
    /// The folder a context [`Self::rooted_at`] another came from, which its
    /// granted commands may not write to. See [`crate::sandbox::Fence::ask`].
    pub(crate) keep_out: Option<PathBuf>,
}

impl ToolContext {
    pub fn new(
        workspace: impl Into<PathBuf>,
        permissions: Arc<PermissionEngine>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            workspace: workspace.into(),
            readable_roots: Vec::new(),
            root: crate::path_guard::HeldRoot::default(),
            permissions,
            cancel,
            checkpoints: None,
            sweeps: None,
            jobs: None,
            command_output: None,
            progress: None,
            hooks: None,
            diagnostics: None,
            session_id: None,
            unattended: Arc::new(AtomicBool::new(false)),
            call_id: None,
            budget: OutputBudget::unknown(),
            touched: None,
            pending: None,
            spent: None,
            protected: None,
            fencing: true,
            keep_out: None,
        }
    }

    /// What a program this call starts has to run under, when anything: the
    /// write deny-list, for a call a standing grant let through. A tool that starts
    /// a program puts it under this with [`crate::sandbox::Fence::wrap`].
    pub fn fence(&self) -> Option<Arc<crate::sandbox::Fence>> {
        self.protected
            .as_ref()?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()?
            .fence()
    }

    /// This context, working in another folder: a delegate's worktree.
    ///
    /// Everything that is about *where* changes land starts again for `root`,
    /// and everything that is about *who decides* carries on. So the path
    /// checks, the undo record, the cache of what commands read, and the
    /// background commands are its own, and the permission engine, hooks,
    /// session and the unattended switch are the parent's. And the parent's
    /// folder is kept out of what its granted commands may write, where the
    /// sandbox runs: see [`crate::sandbox::Fence::ask`].
    ///
    /// Each of the first group would be wrong shared. A path check against the
    /// parent's folder lets an edit land there. The parent's undo record would
    /// list the worktree's files under paths no rewind can put back. The
    /// parent's cache holds the parent's files. And background commands are
    /// reaped into whichever turn calls next, so a worktree's build would be
    /// recorded into the parent's turn and the parent's into the worktree's.
    ///
    /// `recorder` is the undo record for `root`, `None` to have none. Without
    /// one a command's changes aren't swept, so a delegate's report wouldn't
    /// list what its builds and formatters wrote, which is most of what it
    /// changes. A fresh [`crate::jobs::Jobs`] is given only where the parent
    /// had one, and the caller has to stop it when the work is over: see
    /// [`crate::jobs::Jobs::stop_all`].
    #[must_use]
    pub fn rooted_at(
        mut self,
        root: impl Into<PathBuf>,
        recorder: Option<Arc<crate::checkpoint::TurnRecorder>>,
    ) -> Self {
        let parent = std::mem::replace(&mut self.workspace, root.into());
        // The first folder, whatever was rooted since: what's kept out is the
        // person's.
        self.keep_out = self.keep_out.take().or(Some(parent));
        self.root = crate::path_guard::HeldRoot::default();
        self.sweeps = recorder
            .as_ref()
            .map(|_| Arc::new(crate::sweep::SweepCache::new()));
        self.checkpoints = recorder;
        // Its own, since its commands run in `root`, and nested under this
        // one's, so stopping this workspace's commands stops these too.
        self.jobs = self.jobs.as_ref().map(|jobs| jobs.nested());
        self.protected = None;
        self.touched = None;
        self
    }

    /// Sizes this context's answers to a model's context window.
    #[must_use]
    pub fn with_budget(mut self, budget: OutputBudget) -> Self {
        self.budget = budget;
        self
    }

    /// Collects the files this context's calls change, for a delegate's
    /// report. See [`crate::delegate::Touched`].
    #[must_use]
    pub fn with_touched(mut self, touched: Arc<crate::delegate::Touched>) -> Self {
        self.touched = Some(touched);
        self
    }

    /// Gives this context's calls somewhere to report background work into.
    #[must_use]
    pub fn with_pending(mut self, pending: Arc<crate::pending::Pending>) -> Self {
        self.pending = Some(pending);
        self
    }

    /// Gives this context's calls somewhere to report tokens they spent. See
    /// [`Self::spent`].
    #[must_use]
    pub fn with_spent(mut self, spent: Arc<std::sync::Mutex<taurus_provider::Spend>>) -> Self {
        self.spent = Some(spent);
        self
    }

    /// Reports tokens spent on this turn's behalf. A no-op where nothing
    /// collects them.
    pub fn add_spent(&self, spend: &taurus_provider::Spend) {
        if let Some(spent) = &self.spent {
            spent.lock().unwrap_or_else(|e| e.into_inner()).merge(spend);
        }
    }

    /// Attaches the configured hooks.
    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<taurus_hooks::HookRunner>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    /// Names the conversation, for hooks that care which one they are in.
    #[must_use]
    pub fn with_session(mut self, id: impl Into<String>) -> Self {
        self.session_id = Some(id.into());
        self
    }

    /// Hands this turn the switch that says whether anybody is there.
    ///
    /// Taken by handle rather than by value: the caller keeps it and can turn
    /// it on mid-turn.
    #[must_use]
    pub fn with_unattended(mut self, switch: Arc<AtomicBool>) -> Self {
        self.unattended = switch;
        self
    }

    /// Whether this turn is running with nobody to answer it.
    pub fn unattended(&self) -> bool {
        self.unattended.load(Ordering::Relaxed)
    }

    /// The turn's half of a permission question: which conversation is asking,
    /// and whether anybody is there to answer. See [`Asking`].
    pub fn asking(&self) -> Asking {
        Asking {
            session: self.session_id.clone(),
            unattended: self.unattended(),
            root: Some(self.workspace.clone()),
        }
    }

    /// Checks what the file tools write. See [`Self::diagnostics`].
    #[must_use]
    pub fn with_diagnostics(mut self, diagnostics: Arc<dyn Diagnostics>) -> Self {
        self.diagnostics = Some(diagnostics);
        self
    }

    /// What [`Self::diagnostics`] has to say about `path` now that it holds
    /// `text`, as a paragraph to append to the tool's result.
    pub async fn diagnose(&self, path: &Path, text: &str) -> Option<String> {
        let diagnostics = self.diagnostics.as_ref()?;
        diagnostics
            .after_write(path, &self.display(path), text)
            .await
    }

    /// Starts whatever will check `path`, without waiting for it, so it's
    /// ready by the time the file is edited.
    pub fn warm_diagnostics(&self, path: &Path) {
        if let Some(diagnostics) = &self.diagnostics {
            diagnostics.warm(path);
        }
    }

    /// Widens what read-only tools may open, without widening what may change.
    pub fn with_readable_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.readable_roots = roots;
        self
    }

    /// Makes changes made through this context undoable.
    /// The background commands this context can start, read, and stop.
    ///
    /// Passed in rather than made here: a fresh one per turn would lose every
    /// command the turn before it started, which is the one thing a background
    /// command is for.
    #[must_use]
    pub fn with_jobs(mut self, jobs: Arc<crate::jobs::Jobs>) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Says where a cut command's whole output may be kept.
    ///
    /// The caller passes the directory rather than the harness deriving one,
    /// because where a workspace's records live is the host's arrangement and
    /// this crate knows nothing about config homes. See
    /// [`ToolContext::command_output`].
    #[must_use]
    pub fn with_command_output(mut self, dir: impl Into<PathBuf>) -> Self {
        self.command_output = Some(dir.into());
        self
    }

    pub fn with_checkpoints(mut self, recorder: Arc<crate::checkpoint::TurnRecorder>) -> Self {
        self.checkpoints = Some(recorder);
        // Together, always. Every caller that opens a turn wants both, and one
        // without the other is either a sweep with nowhere to record or a turn
        // that re-reads the workspace before every command it runs. A cache
        // the caller already handed over is kept — see `with_sweep_cache`.
        if self.sweeps.is_none() {
            self.sweeps = Some(Arc::new(crate::sweep::SweepCache::new()));
        }
        self
    }

    /// Shares a cache of what earlier commands read, held by the caller for
    /// longer than one turn.
    ///
    /// The host holds one per workspace, so a turn's first command costs what
    /// its second does. See [`crate::sweep::SweepCache`] for what that keeps
    /// resident.
    #[must_use]
    pub fn with_sweep_cache(mut self, cache: Arc<crate::sweep::SweepCache>) -> Self {
        self.sweeps = Some(cache);
        self
    }

    /// Binds this context to one tool call's progress reporting.
    pub fn with_progress(mut self, progress: Arc<dyn ToolProgress>) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Tells the call which call it is. See [`ToolContext::call_id`].
    pub fn with_call_id(mut self, id: impl Into<String>) -> Self {
        self.call_id = Some(id.into());
        self
    }

    /// Reports a step, if anyone is listening. Costs nothing when nobody is.
    pub async fn report(&self, label: impl Into<String>) {
        if let Some(progress) = &self.progress {
            progress.step(label.into()).await;
        }
    }

    /// Says where this call's own conversation is being kept. See
    /// [`ToolProgress::transcript`].
    pub async fn report_transcript(&self, session: impl Into<String>, agent: impl Into<String>) {
        if let Some(progress) = &self.progress {
            progress.transcript(session.into(), agent.into()).await;
        }
    }

    /// Hands this call's delegate report to whatever draws the call. See
    /// [`ToolProgress::delegate_report`].
    pub async fn report_delegate(&self, report: crate::delegate::DelegateReport) {
        if let Some(progress) = &self.progress {
            progress.delegate_report(report).await;
        }
    }

    /// Hands on something this call's delegate did. See
    /// [`ToolProgress::activity`].
    pub async fn report_activity(&self, step: crate::delegate::DelegateStep) {
        if let Some(progress) = &self.progress {
            progress.activity(step).await;
        }
    }

    /// Says this call's work goes on after it returns. See
    /// [`ToolProgress::detached`].
    pub async fn report_detached(&self) {
        if let Some(progress) = &self.progress {
            progress.detached().await;
        }
    }

    /// Resolves a path a tool is about to change. Workspace only.
    pub fn resolve(&self, candidate: &str) -> Result<PathBuf, ToolError> {
        let root = self.root.resolve(&self.workspace)?;
        crate::path_guard::resolve_under(&root, &[], candidate)
    }

    /// Resolves a path a tool is only going to read, which may also sit in one
    /// of the skill directories the session loaded.
    pub fn resolve_read(&self, candidate: &str) -> Result<PathBuf, ToolError> {
        let root = self.root.resolve(&self.workspace)?;
        crate::path_guard::resolve_under(&root, &self.readable_roots, candidate)
    }

    /// The workspace in the canonical form every path check compares against.
    ///
    /// For a caller that shows paths from where a context cannot follow — a
    /// search's worker threads — through [`crate::path_guard::display_under`].
    pub(crate) fn canonical_workspace(&self) -> Result<PathBuf, ToolError> {
        self.root.resolve(&self.workspace)
    }

    pub fn display(&self, path: &Path) -> String {
        match self.root.resolve(&self.workspace) {
            Ok(root) => crate::path_guard::display_under(&root, path),
            Err(_) => crate::path_guard::display(&self.workspace, path),
        }
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;

    /// Shown to the model. This is prompt text and the model's only guidance on
    /// when to reach for the tool, so it should read as instructions.
    fn description(&self) -> &str;

    /// JSON Schema for the input object.
    fn input_schema(&self) -> serde_json::Value;

    fn effect(&self) -> Effect;

    /// One line describing what this specific call will do, shown in the
    /// permission prompt. The user is approving *this* call, not the tool in
    /// general, so it must reflect the arguments.
    fn preview(&self, input: &serde_json::Value) -> String {
        format!("{} {}", self.name(), compact(input))
    }

    /// The change this call would make to a file, when the tool can work one out.
    ///
    /// The default is `None`, which is right for every tool whose effect is not
    /// a file rewrite. `write_file` and `edit_file` override it, because for
    /// those the one-line preview names a file and a byte count and stops
    /// exactly where the interesting part begins.
    ///
    /// Given the workspace rather than a [`ToolContext`] because this runs
    /// inside the permission gate, before a context exists for the call — and
    /// because the only thing it needs from one is the root to resolve against.
    /// Returning `None` on any failure is deliberate: a diff is evidence
    /// offered alongside the decision, never a precondition for making it, so a
    /// file that cannot be read still gets a prompt with the preview on it.
    async fn diff(&self, _input: &serde_json::Value, _workspace: &Path) -> Option<FileDiff> {
        None
    }

    /// Files this call may change, as the caller wrote them.
    ///
    /// Read just before the call so a rewind has something to put back. The
    /// default is empty, which means *this tool changes nothing, or nothing
    /// knowable in advance*. Tools of the second kind say so with
    /// [`Tool::touches_unpredictably`].
    fn touches(&self, _input: &serde_json::Value) -> Vec<String> {
        Vec::new()
    }

    /// What a standing grant for this call is pinned to, past the tool's name.
    ///
    /// `None`, the default, keys the grant by the name alone: "this tool may
    /// do its work here". A tool whose calls run very different programs
    /// says which one this is, so that allowing one doesn't allow the rest:
    /// `run_skill_script` names the skill, the script, and what the skill's
    /// files hold, and a script edited since it was allowed is asked about
    /// again. `Err` says why no grant can be pinned at all, and the call is
    /// then asked about every time, like a file that decides what runs.
    async fn grant_key(&self, _input: &serde_json::Value) -> Option<Result<String, &'static str>> {
        None
    }

    /// Whether this call writes files, named in advance or not. For the
    /// order of checks and writes in one round: a check that ran before a
    /// write didn't check it.
    ///
    /// [`Tool::touches`] by default. A tool that writes files it can only
    /// learn as it goes, and records them itself (`apply_delegate`), says yes
    /// here without naming any.
    fn changes_files(&self, input: &serde_json::Value) -> bool {
        !self.touches(input).is_empty()
    }

    /// Whether this tool can change files in the workspace without being able
    /// to name them first.
    ///
    /// `run_command` is the case: a command line does not say what it will
    /// rewrite, and a guess would be worse than no answer. Declaring this puts
    /// the call inside [`crate::sweep`], which looks at the workspace before
    /// and after instead of asking the tool to predict itself.
    ///
    /// Deliberately not inferred from [`Effect::Execute`]. That is a permission
    /// tier — MCP tools take it because an external program is doing arbitrary
    /// work, not because it is doing it to these files — and reading it as a
    /// statement about the filesystem would make every call to a remote API
    /// index the entire workspace twice.
    fn touches_unpredictably(&self) -> bool {
        false
    }

    /// Whether calling this can tell the model whether its own changes work.
    ///
    /// Running the project's tests is the case, which is why this follows
    /// [`Tool::touches_unpredictably`] by default — the tools that run a
    /// program are the tools that can answer a question about the project.
    /// `check_command` is the one that has to say so for itself: reading the
    /// test run it started two turns ago is the same verification arriving
    /// late, and the harness would otherwise tell a model that has just read
    /// the results that it has not run anything.
    ///
    /// Separate from the sweep's question rather than folded into it, because
    /// the answers differ: nothing here changes a file, and declaring that it
    /// might would index the workspace twice around a call that only reads a
    /// buffer.
    fn checks_work(&self) -> bool {
        self.touches_unpredictably()
    }

    /// Whether this call may run alongside the others in its round.
    ///
    /// Follows [`Tool::effect`] by default: a tool that only reads can't
    /// trip over another call. Separate from it because the two answer
    /// different questions for a tool whose effect is a statement about the
    /// call and not about what the call sets in motion. `spawn_subagent` is
    /// the case: spawning is a read, since the child's own calls are gated one
    /// by one, but a child that can write is a writer, and two of them in one
    /// working tree at once edit the same files blind.
    ///
    /// Given the input because that is where the answer lives for such a tool
    /// — which agent is being started.
    fn runs_concurrently(&self, _input: &serde_json::Value) -> bool {
        self.effect().is_concurrent_safe()
    }

    /// Whether a successful call to this tool ends the turn it was made in.
    ///
    /// Only a delegate's `finish` does. Without it, a small model that has
    /// handed its report back goes on to write a closing paragraph nobody
    /// reads, which is a round trip. The turn still ends on the loop's terms:
    /// once the round's results are recorded, and not while there's unchecked
    /// work the model would have been asked to check before stopping.
    fn ends_turn(&self) -> bool {
        false
    }

    /// Whether this tool's definition may be left out of requests until the
    /// model asks for it.
    ///
    /// Every tool's schema is sent with every request, called or not. For the
    /// tools the system prompt explains that is the point. For a tool nothing
    /// in the prompt mentions — an MCP server's, chiefly, which can add
    /// thousands of tokens a workspace may never use — a small window pays for
    /// it on every step. A deferrable tool is offered by name and one line
    /// until the model loads it. Whether that happens is the agent's decision,
    /// by how much of the window these tools would take. See
    /// `taurus_core::deferred`.
    fn deferrable(&self) -> bool {
        false
    }

    /// What this call wants drawn in the transcript, instead of a row saying it
    /// happened.
    ///
    /// `None` for every tool that does work, which is nearly all of them — a
    /// row is the right size for "read 459 lines". The three in
    /// [`crate::builtin::present`] answer with a table, a chart, or a question
    /// card, because none of those fits on a line.
    ///
    /// Called before the tool runs, from the raw input, so a view appears the
    /// moment the call is announced rather than after it finishes. `id` is the
    /// call's id, which a view that expects an answer back must carry.
    /// Unparseable input answers `None` and the call goes on to fail properly
    /// in `execute`, where the error message can say what was wrong with it.
    fn view(&self, _id: &str, _input: &serde_json::Value) -> Option<crate::view::TranscriptView> {
        None
    }

    async fn execute(&self, input: serde_json::Value, ctx: &ToolContext) -> ToolResult;
}

/// Single-line rendering of tool input for previews and logs.
pub fn compact(value: &serde_json::Value) -> String {
    const MAX: usize = 120;
    let s = value.to_string();
    if s.chars().count() <= MAX {
        return s;
    }
    let truncated: String = s.chars().take(MAX).collect();
    format!("{truncated}…")
}

/// Deserializes tool input, turning serde's message into something the model
/// can correct on the next attempt.
pub fn parse_input<T: serde::de::DeserializeOwned>(
    input: serde_json::Value,
) -> Result<T, ToolError> {
    serde_json::from_value(input).map_err(|e| ToolError::InvalidInput(e.to_string()))
}

/// JSON Schema for a tool's input struct, with every nested type written out
/// where it is used.
///
/// `schemars` factors a nested struct into `$defs` and points at it with a
/// `$ref`, which is correct and unreadable. A model does not dereference: shown
/// `"items": {"$ref": "#/$defs/Step"}` it sees an array of *something* and
/// invents field names for it, which is a tool call that fails on a schema the
/// model was never actually told. Inlining costs a few duplicated bytes in the
/// one case a type is used twice and buys the model the field names it is being
/// asked to produce.
///
/// A type that contains itself cannot be written out this way, and `schemars`
/// overflows the stack rather than declining. Nothing here is recursive, and
/// `every_tool_advertises_a_schema_with_no_refs_left` fails loudly if that
/// changes.
pub fn schema_for<T: schemars::JsonSchema>() -> serde_json::Value {
    let settings = schemars::generate::SchemaSettings::default().with(|s| {
        s.inline_subschemas = true;
    });
    let schema = settings.into_generator().into_root_schema_for::<T>();
    serde_json::to_value(schema).unwrap_or_else(|_| serde_json::json!({ "type": "object" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every position in `schema` where a `$ref` survived.
    fn refs(schema: &serde_json::Value) -> Vec<String> {
        match schema {
            serde_json::Value::Object(map) => map
                .iter()
                .flat_map(|(key, value)| match (key.as_str(), value.as_str()) {
                    ("$ref", Some(target)) => vec![target.to_string()],
                    _ => refs(value),
                })
                .collect(),
            serde_json::Value::Array(items) => items.iter().flat_map(refs).collect(),
            _ => Vec::new(),
        }
    }

    /// The four tools whose input holds a nested type, and so the only four
    /// that `schemars` would factor into `$defs` at all.
    ///
    /// A model does not resolve a `$ref`. When this failed, `update_plan` was
    /// advertising an array of `#/$defs/Step` and models were filling it with
    /// objects keyed on whatever they guessed a step was called.
    #[test]
    fn every_tool_advertises_a_schema_with_no_refs_left() {
        use crate::builtin::plan::UpdatePlanInput;
        use crate::builtin::present::{AskUserInput, ShowChartInput, ShowTableInput};

        for (name, schema) in [
            ("update_plan", schema_for::<UpdatePlanInput>()),
            ("show_table", schema_for::<ShowTableInput>()),
            ("show_chart", schema_for::<ShowChartInput>()),
            ("ask_user", schema_for::<AskUserInput>()),
        ] {
            assert!(
                refs(&schema).is_empty(),
                "{name} still points at {:?}; a model reads the schema it is sent and nothing else",
                refs(&schema)
            );
            assert!(
                schema.get("$defs").is_none(),
                "{name} carries a $defs nothing references"
            );
        }
    }

    #[test]
    fn an_inlined_schema_still_names_the_nested_fields() {
        // The specific thing the model was missing: `text` one level down.
        let schema = schema_for::<crate::builtin::plan::UpdatePlanInput>();
        let step = &schema["properties"]["steps"]["items"];
        assert_eq!(step["properties"]["text"]["type"], "string");
        assert_eq!(step["required"], serde_json::json!(["text"]));
    }

    #[test]
    fn an_error_that_would_read_the_same_for_any_call_says_so() {
        // What the stall detector may treat as a call's identity. A denial is
        // one sentence about the user's decision, and says nothing about which
        // call it turned down.
        assert!(!ToolError::Denied.describes_the_call());
        assert!(!ToolError::Canceled.describes_the_call());
        assert!(!ToolError::Failed(String::new()).describes_the_call());
        assert!(!ToolError::Rejected("  ".into()).describes_the_call());

        assert!(ToolError::Failed("connect timed out to db-1".into()).describes_the_call());
        assert!(
            ToolError::Rejected("that plan is already on the board".into()).describes_the_call()
        );
        assert!(ToolError::NotFound("nope".into()).describes_the_call());
    }

    #[test]
    fn a_tool_that_fails_silently_still_gets_a_sentence() {
        // An MCP server setting `isError` over an empty body. A blank error
        // leaves the model nothing to reason about.
        assert_eq!(
            ToolError::Failed(String::new()).to_model_message(),
            "The tool failed without reporting why."
        );
    }
}
