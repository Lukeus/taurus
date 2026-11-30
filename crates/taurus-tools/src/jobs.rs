//! Commands that outlive the call that started them.
//!
//! [`crate::builtin::shell::RunCommand`] waits for what it starts, which is
//! right for almost everything: the model asked a question and the answer is
//! the output. It is wrong for the three things a long task actually needs — a
//! build from cold, a full test run, a server to develop against — because the
//! wait is capped at ten minutes and a turn spent waiting is a turn spending
//! nothing else.
//!
//! So a background command is started, left alone, and read later. What that
//! costs is the two guarantees the foreground path gets for free.
//!
//! # Its output
//!
//! Nobody is holding the pipes open on the model's behalf, so the output is
//! drained into a buffer as it arrives. The buffer keeps the newest
//! [`MAX_PENDING_BYTES`], and past that the oldest is dropped. Both streams go into the one buffer in
//! the order they arrived: a background command is watched rather than parsed,
//! and that is the order a terminal would have shown.
//!
//! What a reader gets out of it is decided by a cursor rather than by emptying
//! it. The buffer counts every byte that ever went in, so a place in the
//! stream is a single number: [`Jobs::check`] keeps the model's, and the
//! window keeps its own. That is the difference between two readers and two
//! readers taking lines from each other — this used to drain on read, and a
//! pane drawing a build would have emptied the buffer the next
//! `check_command` was going to read, losing output the model would never
//! learn had existed. A cursor older than the buffer is told how many bytes
//! are gone between it and the oldest still held, which is what the drop count
//! used to say and now says it per reader.
//!
//! # What it changed
//!
//! The sweep that makes a command rewindable reads the workspace before it
//! runs and again when it finishes ([`crate::sweep`]). Here those are minutes
//! apart and in different turns, so the job carries its own pre-image from the
//! moment it started and reads the workspace again the moment the process
//! exits. [`Jobs::reap`] is called after every tool call and writes that
//! difference down, so the changes land in the turn running when the command
//! finished — not the one that started it, which by then is history. A command
//! still running when a turn ends is in no turn's changed-file list yet, which
//! is the honest answer: it has not finished changing them.
//!
//! The difference is between two moments rather than two authors, so it holds
//! every file anything changed while the command ran. What other calls record
//! in that time is theirs to undo, and [`Jobs::claim`] takes it out of the
//! command's list. Left in, a dev server started in the first turn and stopped
//! in the twentieth would record every edit of the nineteen between, each with
//! its content from before the first, and rewinding its turn would undo them
//! all.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use taurus_process::Tree;
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::capture::Utf8Carry;
use crate::checkpoint::TurnRecorder;
use crate::sweep::{Diffed, Sweep};

/// How many commands may be running in the background at once.
///
/// Not a resource limit — eight `cargo build`s would be one machine's problem
/// either way. It is a limit on how much a model can lose track of: every one
/// of these is a process the user did not start and cannot see, and a roster
/// that needs scrolling is one nobody stops.
pub const MAX_JOBS: usize = 8;

/// How many finished commands are kept.
///
/// [`MAX_JOBS`] bounds only the ones running. A finished command stays for its
/// output and the line that says how it ended, and without a bound a day of
/// test runs in the background kept every one of them — each with its buffer,
/// and all of them in a roster the model is handed whole. Past this the oldest
/// go, once what they changed has been written down.
pub const MAX_FINISHED: usize = 16;

/// How much of one command's output is kept.
///
/// The whole record the window has: a job's tab is drawn from this and from
/// nothing else, so what falls off the front is gone from the pane as well as
/// from the next check. A shell's scrollback lives in its own emulator and can
/// afford to be long; this is held in the host for every job at once, so the
/// worst case is [`TRIM_AT`] times [`MAX_JOBS`] running and [`MAX_FINISHED`]
/// finished.
const MAX_PENDING_BYTES: usize = 256 * 1024;

/// How far past [`MAX_PENDING_BYTES`] a buffer runs before its front is
/// trimmed back to it. See [`Tail::push`]. Every reader is still handed at
/// most the newest [`MAX_PENDING_BYTES`].
const TRIM_AT: usize = MAX_PENDING_BYTES + MAX_PENDING_BYTES / 4;

/// The most one `check_command` will hand back.
///
/// A different number from [`MAX_PENDING_BYTES`] because the readers are
/// different. What the window shows costs a scrollbar; what the model reads
/// costs context, and a check that has not run for a while should not answer
/// with a quarter of a megabyte of build log. Past this it gets the newest and
/// is told how much it skipped — the same sentence a cursor that fell off the
/// buffer gets, because it is the same fact.
const MAX_CHECK_BYTES: usize = 64 * 1024;

/// The longest `check_command` will wait for a command to finish.
pub const MAX_WAIT_SECS: u64 = 120;

/// How long a finished command's output is waited for before it is called
/// finished anyway.
///
/// A child's own children inherit its pipes, so the write end stays open until
/// the last of them exits — a shell killed while its command runs on, or one
/// that started something and returned. Waiting for the read to end would mean
/// a command reported as running for as long as whatever it left behind, which
/// is not what a stop looks like. Late output is not lost: the drains go on
/// filling the buffer, and the next check reads it.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// One background command, as a surface that draws it needs it.
///
/// `status` is the sentence; the flags beside it are for a row that wants to
/// colour a failure differently from a stop. Nothing here is derived twice —
/// see [`say`].
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BackgroundJob {
    pub id: u32,
    /// The command line as it was given, which is the only name a job has.
    pub command: String,
    pub running: bool,
    /// Ended by a stop rather than by finishing. A stopped command has no
    /// meaningful code, and reading one as a failure is the mistake this
    /// prevents.
    pub stopped: bool,
    /// `None` while it runs, and after a signal killed it.
    #[ts(optional)]
    pub code: Option<i32>,
    /// Seconds so far, or seconds it took.
    ///
    /// `u32` rather than `u64` because it crosses to the window, where a
    /// 64-bit integer arrives as a `bigint` that no arithmetic beside it can
    /// use. A command running for longer than a hundred and thirty years is
    /// not the case this loses.
    pub ran_for: u32,
    pub status: String,
    /// The first address on this machine the command said it was serving,
    /// like Vite's `Local: http://localhost:5173/`, while it runs. What the
    /// window offers to preview. See [`served_url`].
    #[ts(optional)]
    pub url: Option<String>,
}

/// A reader's next helping of one command's output.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct JobOutput {
    pub id: u32,
    pub text: String,
    /// Bytes between the cursor asked for and the oldest still here. Said
    /// rather than skipped over, so a pane that fell behind does not read a
    /// suffix as though it were the whole run.
    pub missed: usize,
    /// The cursor to ask with next time.
    pub cursor: usize,
}

/// Every background command of one workspace.
///
/// Held by the host rather than by a turn, because outliving the turn is the
/// whole point.
#[derive(Default)]
pub struct Jobs {
    /// Ordinary locks rather than the runtime's, and never held across an
    /// await: what is under them is a map lookup and a small enum, and a
    /// window closing has to be able to stop everything without an async
    /// context to do it in.
    jobs: Mutex<BTreeMap<u32, Arc<Job>>>,
    next: AtomicU32,
    /// The rosters of delegates working in copies of this workspace. Each
    /// has its own, since its commands run somewhere else, and stopping this
    /// one stops theirs: a window closing has no other way to reach them.
    nested: Mutex<Vec<std::sync::Weak<Jobs>>>,
}

struct Job {
    id: u32,
    command: String,
    started: Instant,
    output: Mutex<Output>,
    /// `None` while it is running.
    outcome: Mutex<Option<Outcome>>,
    finished: Notify,
    /// Fired once, when the command first prints an address it serves. See
    /// [`Output::hear`].
    served: Notify,
    stop: CancellationToken,
    /// How to end its whole tree at once, from outside the task that owns it:
    /// the process group on Unix, the Job Object on Windows. See
    /// [`Jobs::stop_all`].
    ender: taurus_process::Ender,
    /// The workspace as it stood when this started, until it exits.
    ///
    /// `None` when the caller keeps no checkpoints — a piped run, an example,
    /// a test — where there is no turn for a change to be recorded into.
    sweep: Mutex<Option<Before>>,
    /// What it changed, read the moment it exited and written down at the
    /// next tool call. See [`Jobs::reap`].
    diffed: Mutex<Option<Diffed>>,
    /// Files something else recorded while this ran. See [`Jobs::claim`].
    claimed: Mutex<HashSet<String>>,
    /// What the look at the protected files found when this exited. See
    /// [`crate::protected`].
    repaired: Mutex<Option<String>>,
    /// Whether the model has been told, by a check or by the next tool call.
    repair_told: std::sync::atomic::AtomicBool,
}

/// What makes a background command undoable: the workspace as it stood when
/// the command started, and where that workspace is, so the command's own
/// task can look again the moment it exits.
pub struct Before {
    pub sweep: Sweep,
    pub workspace: PathBuf,
}

struct Outcome {
    code: Option<i32>,
    /// Ended by [`Jobs::stop`] rather than by finishing.
    stopped: bool,
    ran_for: Duration,
}

/// What a command has said, and where each reader has got to.
#[derive(Default)]
struct Output {
    tail: Tail,
    /// How far `check_command` has read.
    ///
    /// The window keeps its own, passed in and handed back, because neither
    /// reader may move the other's. See the module note.
    read: usize,
    /// The first local address it printed. See [`served_url`].
    serves: Option<String>,
    /// The end of the last chunk, back to its last newline, while nothing has
    /// been found: a pipe hands over whatever has been written, and a URL cut
    /// in two by a chunk boundary is in neither half.
    partial: String,
}

impl Output {
    /// Takes a chunk in, and looks through it for a served address until one
    /// is found. After that it's one comparison per chunk.
    ///
    /// `true` for the chunk that found it, so whoever is waiting on a server
    /// to come up can be woken then rather than when it exits, which a server
    /// doesn't.
    fn hear(&mut self, chunk: &str) -> bool {
        self.tail.push(chunk);
        if self.serves.is_some() {
            return false;
        }
        self.partial.push_str(chunk);
        // Whole lines only. The end of a chunk can be the middle of an
        // address (`http://localhost:51` of `:5173`), and what's there so far
        // is an address too, just the wrong one.
        let found = match self.partial.rfind('\n') {
            Some(end) => {
                let found = served_url(&self.partial[..end]);
                self.partial.drain(..=end);
                found
            }
            None => None,
        };
        if let Some(url) = found {
            self.serves = Some(url);
            self.partial = String::new();
            return true;
        }
        // What's left is the unfinished line, and not much of that is kept:
        // an address is short, and a progress bar that never prints a newline
        // is not.
        let keep_from = self.partial.len().saturating_sub(MAX_PARTIAL);
        let keep_from = ceil_boundary(&self.partial, keep_from);
        self.partial.drain(..keep_from);
        false
    }
}

/// How much of an unfinished line is kept for [`Output::hear`].
const MAX_PARTIAL: usize = 1024;

/// The first address on this machine `text` says something is being served
/// at, as an address a browser here can open.
///
/// Loopback only, and that is the point rather than a limit: this is what the
/// window offers to open in a preview, and an address on the network a dev
/// server also prints (`Network: http://192.168.1.5:5173/`) is the same page
/// reached a way that needn't work. `0.0.0.0` and `[::]` mean "every
/// interface", which a browser can't open, so they become `localhost`.
///
/// Read from what servers actually print: Vite and Astro (`Local:
/// http://localhost:5173/`), Next (`- Local: http://localhost:3000`), Python's
/// `http.server` (`(http://127.0.0.1:8000/)`), Django, Rails, Storybook.
/// Colour codes are taken off first, because Vite colours the port.
pub fn served_url(text: &str) -> Option<String> {
    // The address is group 1. What follows it is matched too, so that a host
    // that only starts with `localhost` (`localhost.example.com`) isn't read
    // as `localhost`: after the address comes something that can't continue a
    // hostname, a dot that ends a sentence, or the end.
    static URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\])",
            r"(?::\d{1,5})?(?:/[^\s'\x22<>()\[\]]*)?)",
            r"(?:[^A-Za-z0-9.\-]|\.(?:[^A-Za-z0-9]|$)|$)",
        ))
        .expect("a fixed pattern")
    });
    let plain = crate::builtin::pty::strip_ansi(text);
    let found = URL.captures(&plain)?.get(1)?.as_str();
    let found = found.trim_end_matches(['.', ',', ';', ':']);
    Some(
        found
            .replacen("://0.0.0.0", "://localhost", 1)
            .replacen("://[::]", "://localhost", 1)
            .replacen("://[::1]", "://localhost", 1),
    )
}

/// The end of a command's output, and a count of all of it.
///
/// A ring in effect rather than in structure: at least the last
/// [`MAX_PENDING_BYTES`] are kept, and up to [`TRIM_AT`] between trims, and
/// `written` counts every byte that ever arrived — so `text` holds the stream
/// from `written - text.len()` onwards, and a reader is one number in that
/// space.
#[derive(Default)]
struct Tail {
    text: String,
    /// Every byte ever pushed, including the ones no longer here.
    written: usize,
}

impl Tail {
    /// Adds a chunk, and trims the front once there is enough to be worth it.
    ///
    /// Trimmed in steps rather than on every push. Cutting back to the cap
    /// each time moved the whole quarter megabyte forward for every line a
    /// verbose build printed, under the lock the dock's polling waits on. Let
    /// run a quarter past the cap first, a trim moves the same bytes once per
    /// 64 KB of output instead of once per line.
    fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.written += chunk.len();
        if self.text.len() > TRIM_AT {
            let over = self.text.len() - MAX_PENDING_BYTES;
            let cut = ceil_boundary(&self.text, over);
            self.text.drain(..cut);
        }
    }

    /// The oldest byte still here.
    fn held_from(&self) -> usize {
        self.written - self.text.len()
    }

    /// The bytes after `cursor` — at most `limit` of them — and how many
    /// between the two are gone.
    ///
    /// Output goes missing two ways and this counts both as one number,
    /// because they are the same fact to whoever asked: it fell off the front
    /// before this reader got to it, or there is more of it than this reader
    /// is willing to be handed at once.
    fn since(&self, cursor: usize, limit: usize) -> (&str, usize) {
        let held_from = self.held_from();
        let dropped = held_from.saturating_sub(cursor);
        // A cursor is handed out and handed back, so the clamp and the
        // rounding are for a caller that made one up — and an invented offset
        // slicing a string is the one way this answers with a panic.
        let from = ceil_boundary(
            &self.text,
            cursor.saturating_sub(held_from).min(self.text.len()),
        );
        let text = &self.text[from..];
        if text.len() <= limit {
            return (text, dropped);
        }
        let cut = ceil_boundary(text, text.len() - limit);
        (&text[cut..], dropped + cut)
    }
}

/// How long [`Jobs::stop`] waits for a killed command to be gone.
///
/// Ending a tree is a signal to a process group or the close of a Job Object,
/// and either lands in milliseconds. Ten seconds is for a machine under load;
/// past it the command is reported as still running rather than as stopped.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Rounds an index up to a character boundary, so a drained buffer stays valid
/// UTF-8 when the cut lands inside a multi-byte character.
fn ceil_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

impl Jobs {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many are still running, for the caller that has to refuse a ninth.
    pub fn running(&self) -> usize {
        self.all()
            .iter()
            .filter(|job| {
                job.outcome
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_none()
            })
            .count()
    }

    /// Every job, out from under the lock.
    fn all(&self) -> Vec<Arc<Job>> {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Takes over a started child, and returns the number the model will use.
    ///
    /// The child is moved rather than shared: one owner may wait on it, and
    /// stopping goes through [`Job::stop`] so that owner is the only one that
    /// ever reaps it.
    pub fn adopt(&self, command: String, child: Tree, before: Option<Before>) -> u32 {
        self.adopt_watched(command, child, before, None)
    }

    /// [`Self::adopt`], with the call's place in the look at the protected files,
    /// which is spent when the command exits.
    pub(crate) fn adopt_watched(
        &self,
        command: String,
        mut child: Tree,
        before: Option<Before>,
        ticket: Option<crate::protected::Ticket>,
    ) -> u32 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let job = Arc::new(Job {
            id,
            command,
            started: Instant::now(),
            output: Mutex::new(Output::default()),
            served: Notify::new(),
            outcome: Mutex::new(None),
            finished: Notify::new(),
            stop: CancellationToken::new(),
            ender: child.ender(),
            sweep: Mutex::new(before),
            diffed: Mutex::new(None),
            claimed: Mutex::new(HashSet::new()),
            repaired: Mutex::new(None),
            repair_told: std::sync::atomic::AtomicBool::new(false),
        });
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, job.clone());
        self.forget_finished();

        let drains = vec![
            drain(child.take_stdout(), job.clone()),
            drain(child.take_stderr(), job.clone()),
        ];
        let stop = job.stop.clone();
        tokio::spawn(async move {
            let status = tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    // The whole tree, and not only the shell. A background
                    // command is a shell, and ending the shell alone leaves
                    // whatever it ran — the build, the watcher — still going,
                    // while this reports the command as stopped. See
                    // `taurus_process::Tree`.
                    if let Err(trouble) = child.end().await {
                        // A tree kill that quietly fails looks exactly like
                        // one that had nothing to do.
                        tracing::warn!("{trouble}");
                    }
                    child.wait().await
                }
                status = child.wait() => status,
            };
            // Before the outcome is published, so "it exited" also means "its
            // output is all here". A check that raced the exit would otherwise
            // report a finished command and lose its last lines — but bounded,
            // for the pipes nobody is going to close. See [`DRAIN_GRACE`].
            let _ = tokio::time::timeout(DRAIN_GRACE, async {
                for drain in drains {
                    let _ = drain.await;
                }
            })
            .await;
            // Read now and written down at the next tool call. Read then
            // instead, it would take in whatever changed in between and record
            // it with this command's pre-image. Before the outcome is
            // published, so a reap that sees the command finished also finds
            // what it changed.
            if let Some(ticket) = ticket {
                let printed = job
                    .output
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tail
                    .text
                    .clone();
                let about = ticket.about_output(&printed);
                let found = ticket.finish().await;
                let notes: Vec<String> = about.into_iter().chain(found).collect();
                if !notes.is_empty() {
                    *job.repaired.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(notes.join(" "));
                }
            }
            let before = job
                .sweep
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(Before { sweep, workspace }) = before {
                let diffed = sweep.diff(&workspace).await;
                *job.diffed.lock().unwrap_or_else(PoisonError::into_inner) = Some(diffed);
            }
            *job.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(Outcome {
                code: status.ok().and_then(|s| s.code()),
                stopped: stop.is_cancelled(),
                ran_for: job.started.elapsed(),
            });
            job.finished.notify_waiters();
        });
        id
    }

    /// What one command has said since the last check, or a line about each of
    /// them when `id` is `None`.
    pub async fn check(&self, id: Option<u32>, wait: Duration) -> Result<String, String> {
        let Some(id) = id else {
            return Ok(self.roster());
        };
        let job = self.get(id)?;

        if !wait.is_zero() {
            // The future is created before the state is read: a command that
            // finishes in between has already notified, and waiting on a
            // notification that has been and gone is how a poll becomes a
            // two-minute stall.
            let finished = job.finished.notified();
            // A server never finishes, so a wait on one ends when it says
            // where it's serving, which is what anybody waiting on it is
            // waiting for. Created before the check for the same reason.
            let served = job.served.notified();
            let serving = job
                .output
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .serves
                .is_some();
            if job
                .outcome
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
            {
                let _ = tokio::time::timeout(wait, async {
                    if serving {
                        finished.await;
                    } else {
                        tokio::select! {
                            () = finished => {}
                            () = served => {}
                        }
                    }
                })
                .await;
            }
        }

        // The model's cursor moves; the window's is its own and untouched.
        let (text, missed) = {
            let mut output = job.output.lock().unwrap_or_else(PoisonError::into_inner);
            let read = {
                let (text, missed) = output.tail.since(output.read, MAX_CHECK_BYTES);
                (text.to_string(), missed)
            };
            output.read = output.tail.written;
            read
        };
        let mut report = format!("#{} {} — {}", job.id, job.command, job.status());
        if let Some(url) = job.serving() {
            report.push_str(&format!("\n[taurus] serving {url}"));
        }
        if missed > 0 {
            report.push_str(&format!(
                "\n[{missed} bytes of earlier output dropped; check more often to keep up]"
            ));
        }
        if let Some(note) = job
            .repaired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            job.repair_told.store(true, Ordering::Relaxed);
            report.push_str(&format!("\n[taurus] {note}"));
        }
        report.push('\n');
        if text.trim().is_empty() {
            report.push_str("(no new output)");
        } else {
            report.push_str(text.trim_end());
        }
        Ok(report)
    }

    /// Ends a command, and waits for it to actually be gone.
    pub async fn stop(&self, id: u32) -> Result<String, String> {
        self.stop_within(id, STOP_WAIT).await
    }

    async fn stop_within(&self, id: u32, wait: Duration) -> Result<String, String> {
        let job = self.get(id)?;
        if job
            .outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            return Ok(format!(
                "#{} {} had already {}",
                job.id,
                job.command,
                job.status()
            ));
        }
        let finished = job.finished.notified();
        job.stop.cancel();
        // A kill the OS has not carried out yet is not a stopped command, and
        // the next call would sweep a workspace something is still writing to.
        let _ = tokio::time::timeout(wait, finished).await;
        // So the answer is read off the job rather than assumed from having
        // waited: a wait that ran out is a command that is still running.
        if job
            .outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
        {
            return Err(format!(
                "#{} {} is still running {} seconds after it was sent a kill, so it may still be \
                 changing files. check_command says when it has ended.",
                job.id,
                job.command,
                wait.as_secs()
            ));
        }
        Ok(format!("Stopped #{} {}", job.id, job.command))
    }

    /// Records what the commands that have finished since the last call
    /// changed, and returns anything the user needs told about it.
    ///
    /// Called after every tool call rather than only from `check_command`,
    /// because a model that never checks is exactly the case where the changes
    /// would otherwise go unrecorded.
    pub async fn reap(&self, recorder: &TurnRecorder) -> Vec<String> {
        let mut warnings = Vec::new();
        for job in self.all() {
            if job
                .outcome
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
            {
                continue;
            }
            // Taken, so a job is recorded once however often this runs.
            let Some(diffed) = job
                .diffed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            else {
                continue;
            };
            let claimed =
                std::mem::take(&mut *job.claimed.lock().unwrap_or_else(PoisonError::into_inner));
            let change = diffed.without(&claimed).record(recorder).await;
            // A command still running saw these change too, and they are
            // recorded now.
            self.claim(change.files.iter().map(String::as_str));
            if let Some(warning) = change.warning() {
                warnings.push(warning);
            }
        }
        warnings
    }

    /// What finished commands' looks found that the model hasn't been told yet.
    pub(crate) fn repairs(&self) -> Vec<String> {
        self.all()
            .iter()
            .filter(|job| {
                job.outcome
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some()
            })
            .filter_map(|job| {
                let note = job
                    .repaired
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()?;
                (!job.repair_told.swap(true, Ordering::Relaxed)).then_some(note)
            })
            .collect()
    }

    /// Tells every command still running that `files` have been recorded by
    /// something else, so it leaves them out of what it records.
    ///
    /// A command's sweep compares the workspace at its exit with the workspace
    /// at its start, and whatever else changed in between is in that
    /// comparison too. Left in, a dev server started in the first turn and
    /// stopped in the twentieth would record every edit of the nineteen
    /// between, each with its content from before the first, and rewinding its
    /// turn would undo them all. `files` are named the way a change names them.
    pub fn claim<'a>(&self, files: impl IntoIterator<Item = &'a str>) {
        let running: Vec<Arc<Job>> = self
            .all()
            .into_iter()
            .filter(|job| {
                job.sweep
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some()
            })
            .collect();
        if running.is_empty() {
            return;
        }
        let files: Vec<&str> = files.into_iter().collect();
        for job in running {
            job.claimed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(files.iter().map(|file| (*file).to_string()));
        }
    }

    /// Ends everything, for a window closing or a workspace being left.
    ///
    /// A background command belongs to the workspace it was started in, and
    /// nothing in the OS will tidy one up on the way out.
    ///
    /// Each running command's whole tree is ended here and now, not only
    /// asked to end: the task that would end it runs on the runtime, and a
    /// process exiting right after this (every caller but one) drops that
    /// task unrun. So did a delegate's commands, in a roster nothing here
    /// could reach. See [`Self::nested`].
    pub fn stop_all(&self) {
        for job in self.all() {
            job.stop.cancel();
            if job
                .outcome
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
            {
                continue;
            }
            if let Err(trouble) = job.ender.end_now() {
                tracing::debug!("{trouble}");
            }
        }
        let nested: Vec<Arc<Jobs>> = {
            let mut nested = self.nested.lock().unwrap_or_else(PoisonError::into_inner);
            nested.retain(|jobs| jobs.strong_count() > 0);
            nested.iter().filter_map(std::sync::Weak::upgrade).collect()
        };
        for jobs in nested {
            jobs.stop_all();
        }
    }

    /// A roster for a delegate working in a copy, stopped with this one.
    pub fn nested(&self) -> Arc<Jobs> {
        let jobs = Arc::new(Jobs::new());
        self.nested
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::downgrade(&jobs));
        jobs
    }

    /// [`Self::stop_all`], and then waits up to `wait` for every command to
    /// have exited and been read, for a caller about to take the folder away.
    pub async fn stop_all_within(&self, wait: Duration) {
        let running: Vec<Arc<Job>> = self
            .all()
            .into_iter()
            .filter(|job| {
                job.outcome
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_none()
            })
            .collect();
        let mut waits: Vec<_> = running
            .iter()
            .map(|job| Box::pin(job.finished.notified()))
            .collect();
        // Registered before anything is signaled, so an exit in between
        // isn't missed.
        for wait in &mut waits {
            wait.as_mut().enable();
        }
        self.stop_all();
        let _ = tokio::time::timeout(wait, async {
            for (job, finished) in running.iter().zip(waits) {
                if job
                    .outcome
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_none()
                {
                    finished.await;
                }
            }
        })
        .await;
    }

    /// Ends everything and forgets it, for a workspace being left.
    ///
    /// [`stop_all`](Self::stop_all) on its own leaves the roster standing,
    /// which is right for a window on its way out and wrong for a window that
    /// is staying and looking somewhere else. Two things go with the folder:
    /// the roster the model and the dock read, which would otherwise name
    /// commands that ran somewhere the window is no longer pointed, and the
    /// pre-image each job is holding — [`reap`](Self::reap) sweeps against
    /// *this* workspace, so a leftover job would compare a folder against a
    /// picture of a different one.
    ///
    /// The children still die: the task that reaps each one holds its own
    /// handle, so dropping the map here does not orphan a process.
    pub fn forget_all(&self) {
        self.stop_all();
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Forgets the oldest finished commands past [`MAX_FINISHED`].
    ///
    /// Only ones whose changes are already written down. A command that has
    /// finished and not been reaped still owes a turn its record, and
    /// forgetting it would lose that without a word.
    fn forget_finished(&self) {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let done: Vec<u32> = jobs
            .values()
            .filter(|job| {
                job.outcome
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some()
                    && job
                        .diffed
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .is_none()
            })
            .map(|job| job.id)
            .collect();
        // Numbers rise with age and the map keeps them in order, so the front
        // of the list is the oldest.
        for id in done.iter().take(done.len().saturating_sub(MAX_FINISHED)) {
            jobs.remove(id);
        }
    }

    /// A line per command, for a model that has lost track of the numbers.
    pub fn roster(&self) -> String {
        let jobs = self.all();
        if jobs.is_empty() {
            return "No commands have been started in the background.".into();
        }
        jobs.iter()
            .map(|job| match job.serving() {
                Some(url) => format!(
                    "#{} {} — {}, serving {url}",
                    job.id,
                    job.command,
                    job.status()
                ),
                None => format!("#{} {} — {}", job.id, job.command, job.status()),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Every background command, for a surface that draws them.
    ///
    /// The window's half of [`roster`](Self::roster), which says the same
    /// things in a sentence for a model that has lost track of the numbers.
    pub fn list(&self) -> Vec<BackgroundJob> {
        self.all().iter().map(|job| job.view()).collect()
    }

    /// What one command has said after `cursor`, leaving the model's place in
    /// it where it was.
    ///
    /// `0` asks for everything still held, which is what a pane opened onto a
    /// command already running wants. The cursor to ask with next time comes
    /// back with the text.
    pub fn read(&self, id: u32, cursor: usize) -> Result<JobOutput, String> {
        let job = self.get(id)?;
        let output = job.output.lock().unwrap_or_else(PoisonError::into_inner);
        let (text, missed) = output.tail.since(cursor, MAX_PENDING_BYTES);
        Ok(JobOutput {
            id,
            // The pane is a log, not a screen: a background command has no
            // pty, so almost nothing colours its output, and what does would
            // arrive as literal escape bytes in a block of text. Stripped for
            // this reader only — `check_command` gets what the command
            // actually wrote, which is what it has always got. A progress bar
            // that redrew its own line becomes one line per redraw, which is
            // the right shape for something scrolled rather than watched.
            text: crate::builtin::pty::strip_ansi(text),
            missed,
            cursor: output.tail.written,
        })
    }

    fn get(&self, id: u32) -> Result<Arc<Job>, String> {
        if let Some(job) = self
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
        {
            return Ok(job.clone());
        }
        // A number that was handed out and is gone was forgotten, and saying
        // so is the difference between "you mistyped it" and "it ended a while
        // ago" — the second is what a model checking on an old build needs.
        let why = if id >= 1 && id <= self.next.load(Ordering::Relaxed) {
            format!(
                " It finished and was forgotten: only the newest {MAX_FINISHED} finished \
                 commands are kept, and none from a workspace that was left."
            )
        } else {
            String::new()
        };
        Err(format!(
            "There is no background command #{id}.{why}\n{}",
            self.roster()
        ))
    }
}

impl Job {
    /// The address it's serving, while it runs. A stopped server serves
    /// nothing, and an address that opens onto a refused connection would be
    /// a claim this made that isn't true.
    fn serving(&self) -> Option<String> {
        let url = self
            .output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .serves
            .clone()?;
        self.outcome
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
            .then_some(url)
    }

    fn status(&self) -> String {
        say(
            &self.outcome.lock().unwrap_or_else(PoisonError::into_inner),
            self.started,
        )
    }

    fn view(&self) -> BackgroundJob {
        // Before the outcome's lock, not under it: the drain holds this one
        // and never the other, and nothing here needs the two to agree.
        let url = self
            .output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .serves
            .clone();
        // One lock for all of it: a job read field by field could report
        // itself running with an exit code, which is a state it never was in.
        let outcome = self.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        BackgroundJob {
            id: self.id,
            command: self.command.clone(),
            running: outcome.is_none(),
            stopped: outcome.as_ref().is_some_and(|o| o.stopped),
            code: outcome.as_ref().and_then(|o| o.code),
            ran_for: outcome
                .as_ref()
                .map_or_else(|| self.started.elapsed(), |o| o.ran_for)
                .as_secs()
                .min(u32::MAX as u64) as u32,
            // Said in the sentence the dock draws, for as long as the row is there.
            status: match self
                .repaired
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
            {
                Some(note) => format!("{} — {note}", say(&outcome, self.started)),
                None => say(&outcome, self.started),
            },
            // Only while it runs, as `serving` says.
            url: outcome.is_none().then_some(url).flatten(),
        }
    }
}

/// How a command is doing, in the one sentence both surfaces are given.
///
/// Said once so the window and `check_command` cannot describe the same
/// command differently — the flags beside it on [`BackgroundJob`] are for
/// styling a row, not for rewording this.
fn say(outcome: &Option<Outcome>, started: Instant) -> String {
    match outcome {
        None => format!("still running after {}", took(started.elapsed())),
        Some(outcome) if outcome.stopped => {
            format!("stopped after {}", took(outcome.ran_for))
        }
        Some(Outcome {
            code: Some(0),
            ran_for,
            ..
        }) => format!("finished after {}", took(*ran_for)),
        Some(Outcome {
            code: Some(code),
            ran_for,
            ..
        }) => format!("exited with code {code} after {}", took(*ran_for)),
        Some(Outcome { ran_for, .. }) => {
            format!("killed by a signal after {}", took(*ran_for))
        }
    }
}

/// How much of a pipe is read at a time.
const DRAIN_CHUNK: usize = 8 * 1024;

/// Reads one of a child's pipes to end, into the job's buffer.
///
/// In pieces rather than a line at a time, for the reason
/// [`crate::builtin::shell`] gives: a line has no length a command must respect.
/// Read to the next newline, `yes | tr -d '\n'` held all of it in memory where
/// [`MAX_PENDING_BYTES`] couldn't reach, and a progress bar redrawing with `\r`
/// showed nothing until it finished. Bytes, because a build log should not end
/// at the first byte that is not UTF-8.
fn drain<R>(pipe: Option<R>, job: Arc<Job>) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else {
            return;
        };
        let mut chunk = vec![0u8; DRAIN_CHUNK];
        let mut carry = Utf8Carry::default();
        loop {
            let n = match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let text = carry.text(&chunk[..n]);
            let found = job
                .output
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .hear(&text);
            if found {
                job.served.notify_waiters();
            }
        }
    })
}

/// A duration as somebody would say it out loud.
fn took(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    format!("{}m{}s", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(command: &str) -> Tree {
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/C".to_string(), command.to_string()])
        } else {
            ("sh", vec!["-c".to_string(), command.to_string()])
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .stdin(std::process::Stdio::null());
        // Started the way the real background path starts a command, so what
        // is exercised here is what actually runs. See `shell::piped`.
        Tree::spawn(command).unwrap()
    }

    /// A command that leaves a grandchild behind, as one shell line.
    ///
    /// The grandchild says when it has started, waits, and then says it is
    /// still alive. Both halves matter. Without the first, a test can stop the
    /// job before the shell has even spawned the grandchild — and then nothing
    /// survives whatever the code does, so the test passes against the bug it
    /// was written for. That is exactly how the first version of this passed.
    ///
    /// Two spellings because the shells have nothing in common here, and this
    /// is the one test that has to run on both: ending a tree is a process
    /// group on Unix and a Job Object on Windows, and neither code path is
    /// exercised by the other platform's. Detected by files rather than by
    /// listing processes — `pgrep` is not on Windows, `tasklist` cannot filter
    /// on a command line, and a marker that never appears is the same evidence
    /// either way.
    fn leaves_a_grandchild(
        dir: &std::path::Path,
        started: &std::path::Path,
        alive: &std::path::Path,
        orphaned: bool,
    ) -> String {
        if cfg!(windows) {
            /*
             * Two files, and the line is nothing but a path to one of them.
             *
             * Everything here was once a single `cmd /C` one-liner, and it
             * never started a grandchild at all: `start ""` needs its empty
             * title quoted, the whole line is one argument that Rust quotes
             * again on the way to `cmd`, and cmd's own unquoting rules are not
             * the ones Rust escaped for. The `start` silently did not run, so
             * the test failed for having proved nothing rather than for the
             * bug it watches. A batch file takes the quoting out of the
             * argument, which is what the sibling test in `taurus_hooks`
             * already does.
             */
            let inner = dir.join("inner.bat");
            std::fs::write(
                &inner,
                format!(
                    // `&&`, not a new line, so the marker means exactly "ran
                    // its full eight seconds": a killed `ping` exits 1 and
                    // never gets as far as the write. See the sibling fixture
                    // in `taurus_hooks`.
                    "@echo off\r\necho x> \"{}\"\r\nping -n 9 127.0.0.1 >NUL && echo alive> \"{}\"\r\n",
                    started.display(),
                    alive.display()
                ),
            )
            .unwrap();
            let starts_it = format!("start \"\" /B cmd /C \"{}\"", inner.display());
            // Through a `cmd` of its own that exits once `start` returns, so
            // the grandchild's parent is gone before anything looks for it.
            let first = if orphaned {
                let middle = dir.join("middle.bat");
                std::fs::write(&middle, format!("@echo off\r\n{starts_it}\r\n")).unwrap();
                format!("cmd /C \"{}\"", middle.display())
            } else {
                starts_it
            };
            let outer = dir.join("outer.bat");
            std::fs::write(
                &outer,
                format!("@echo off\r\n{first}\r\nping -n 31 127.0.0.1 >NUL\r\n"),
            )
            .unwrap();
            outer.display().to_string()
        } else {
            let grandchild = format!(
                "sh -c 'echo x > \"{}\"; sleep 8; echo alive > \"{}\"' &",
                started.display(),
                alive.display()
            );
            // A subshell that exits as soon as it has started the grandchild,
            // so its parent is gone before anything looks for it.
            if orphaned {
                format!("({grandchild}); sleep 30")
            } else {
                format!("{grandchild} sleep 30")
            }
        }
    }

    /// Waits for `path` to appear, and says whether it did.
    async fn appears(path: &std::path::Path) -> bool {
        for _ in 0..100 {
            if path.exists() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn stopping_a_command_ends_what_it_started_and_not_only_the_shell() {
        stopping_ends_the_tree(false).await;
    }

    /// The same, where the process between the shell and the grandchild has
    /// already exited. See the sibling test in `taurus_hooks`.
    #[tokio::test]
    async fn stopping_a_command_reaches_a_grandchild_whose_parent_already_exited() {
        stopping_ends_the_tree(true).await;
    }

    async fn stopping_ends_the_tree(orphaned: bool) {
        /*
         * A background command is a shell, so the child is `sh` or `cmd` and
         * the work is its child. `start_kill` reaches the shell alone — which
         * meant Stop ended the shell, left the build running, and reported the
         * command as stopped. This method's own doc says it waits for it to
         * actually be gone, and it did not.
         *
         * Asserted by a marker the grandchild writes after Stop has already
         * returned. If the tree was ended it never appears; if only the shell
         * was, it does.
         */
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let alive = dir.path().join("alive");
        let line = leaves_a_grandchild(dir.path(), &started, &alive, orphaned);

        let jobs = Jobs::new();
        let id = jobs.adopt(line.clone(), sh(&line), None);

        // Not before the grandchild exists. Stopping first kills the shell
        // before it has spawned anything, and then nothing survives however
        // broken the code is — which is how the first version of this test
        // passed against the bug it was written for.
        assert!(
            appears(&started).await,
            // With the command's own output, because the way this fails is a
            // shell that never ran what it was given — a quoting mistake on a
            // platform none of this is written on — and the shell says so.
            "the grandchild never started; the command said: {:?}",
            jobs.check(Some(id), Duration::ZERO).await
        );

        jobs.stop(id).await.unwrap();

        // Comfortably past when the grandchild would have written, had it
        // lived. Polled rather than slept in one go so a failure is quick.
        //
        // Eight seconds of grandchild against twelve of watching, for the
        // reason the sibling test in `taurus_hooks` carries the same numbers.
        for _ in 0..240 {
            assert!(
                !alive.exists(),
                "the command's own child outlived Stop and kept working"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Leaving a window or a shell stops everything and then the process
    /// goes, runtime and all, with no chance for the task that would have
    /// ended each tree to run. And a delegate's commands are in a roster of
    /// their own, which stopping the workspace's has to reach.
    ///
    /// On every platform. On Windows it is the job that has to be ended here,
    /// since the process going doesn't end one.
    #[test]
    fn leaving_ends_what_a_delegate_left_running_as_the_runtime_goes() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let alive = dir.path().join("alive");
        let line = leaves_a_grandchild(dir.path(), &started, &alive, false);

        // One thread, so nothing runs outside `block_on`: the shape of a
        // process whose last act is to stop everything and return, where no
        // worker is left to pick up the task that would end each tree.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let jobs = Arc::new(Jobs::new());
        let delegates = jobs.nested();
        runtime.block_on(async {
            delegates.adopt(line.clone(), sh(&line), None);
            assert!(appears(&started).await, "the grandchild never started");
        });

        jobs.stop_all();
        drop(runtime);

        for _ in 0..240 {
            assert!(
                !alive.exists(),
                "what the command started outlived the process leaving"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[tokio::test]
    async fn a_finished_command_reports_its_output_and_its_code() {
        let jobs = Jobs::new();
        let id = jobs.adopt("echo hi".into(), sh("echo hi"), None);
        let report = jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
        assert!(report.contains("finished after"), "{report}");
        assert!(report.contains("hi"), "{report}");
    }

    #[tokio::test]
    async fn a_server_says_where_it_serves_through_the_listing() {
        // Printed by a real process through the real pipes, so the drain is
        // what's tested and not only the parser beside it.
        let line = "echo Network: http://192.168.1.5:5173/ && echo Local: http://localhost:5173/ && sleep 30";
        let jobs = Jobs::new();
        let id = jobs.adopt(line.into(), sh(line), None);
        let _ = jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
        let listed = jobs.list();
        assert_eq!(listed[0].url.as_deref(), Some("http://localhost:5173/"));

        // A stopped server serves nothing, and the listing stops saying so.
        jobs.stop(id).await.unwrap();
        assert_eq!(jobs.list()[0].url, None);
    }

    /// Unix for the shape of the command: print, then keep running.
    #[cfg(unix)]
    #[tokio::test]
    async fn waiting_on_a_server_ends_when_it_says_where_it_serves() {
        let line = "sleep 0.3; echo 'Local: http://localhost:5173/'; sleep 30";
        let jobs = Jobs::new();
        let id = jobs.adopt(line.into(), sh(line), None);
        let started = Instant::now();
        let report = jobs.check(Some(id), Duration::from_secs(25)).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "waited for an exit a server never makes"
        );
        assert!(
            report.contains("[taurus] serving http://localhost:5173/"),
            "{report}"
        );
        assert!(jobs.roster().contains("serving http://localhost:5173/"));

        jobs.stop(id).await.unwrap();
        // Stopped, it serves nothing, and says nothing about serving.
        assert!(!jobs.roster().contains("serving"), "{}", jobs.roster());
    }

    #[tokio::test]
    async fn output_is_read_once() {
        let jobs = Jobs::new();
        let id = jobs.adopt("echo hi".into(), sh("echo hi"), None);
        let _ = jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
        let second = jobs.check(Some(id), Duration::ZERO).await.unwrap();
        assert!(second.contains("(no new output)"), "{second}");
    }

    #[tokio::test]
    async fn a_failing_command_reports_its_code() {
        let jobs = Jobs::new();
        let id = jobs.adopt("exit 3".into(), sh("exit 3"), None);
        let report = jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
        assert!(report.contains("exited with code 3"), "{report}");
    }

    /// Long enough that nothing here can outrun it, and bounded so a stop that
    /// failed to reach it would not leave it running for long. `cmd` has no
    /// `sleep`, which is why this is not one string.
    #[cfg(windows)]
    const KEEPS_RUNNING: &str = "ping -n 31 127.0.0.1 > nul";
    #[cfg(not(windows))]
    const KEEPS_RUNNING: &str = "sleep 30";

    #[tokio::test]
    async fn a_command_still_running_says_so_and_stops_on_request() {
        let jobs = Jobs::new();
        let id = jobs.adopt(KEEPS_RUNNING.into(), sh(KEEPS_RUNNING), None);
        let report = jobs.check(Some(id), Duration::ZERO).await.unwrap();
        assert!(report.contains("still running"), "{report}");
        assert_eq!(jobs.running(), 1);

        let stopped = jobs.stop(id).await.unwrap();
        assert!(stopped.starts_with("Stopped #"), "{stopped}");
        assert_eq!(jobs.running(), 0);
        let after = jobs.check(Some(id), Duration::ZERO).await.unwrap();
        assert!(after.contains("stopped after"), "{after}");
    }

    /// A job with nothing behind it. Stop is sent to nobody and it never ends,
    /// which is what a kill that has not landed looks like from here.
    fn unending(jobs: &Jobs) -> u32 {
        let id = jobs.next.fetch_add(1, Ordering::Relaxed) + 1;
        let job = Arc::new(Job {
            id,
            command: "npm run dev".into(),
            started: Instant::now(),
            output: Mutex::new(Output::default()),
            served: Notify::new(),
            outcome: Mutex::new(None),
            finished: Notify::new(),
            stop: CancellationToken::new(),
            ender: taurus_process::Ender::default(),
            sweep: Mutex::new(None),
            diffed: Mutex::new(None),
            claimed: Mutex::new(HashSet::new()),
            repaired: Mutex::new(None),
            repair_told: std::sync::atomic::AtomicBool::new(false),
        });
        jobs.jobs.lock().unwrap().insert(id, job);
        id
    }

    #[tokio::test]
    async fn a_kill_that_has_not_landed_is_not_reported_as_a_stop() {
        // The next sweep would read a workspace the command is still writing
        // to, which is the case the wait in `stop` exists to prevent.
        let jobs = Jobs::new();
        let id = unending(&jobs);

        let answer = jobs.stop_within(id, Duration::from_millis(100)).await;

        let refusal = answer.expect_err("a command still running was reported as stopped");
        assert!(refusal.contains("still running"), "{refusal}");
        assert_eq!(jobs.running(), 1);
    }

    #[tokio::test]
    async fn waiting_returns_as_soon_as_it_finishes() {
        let jobs = Jobs::new();
        let id = jobs.adopt("echo done".into(), sh("echo done"), None);
        let started = Instant::now();
        let report = jobs.check(Some(id), Duration::from_secs(30)).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited too long"
        );
        assert!(report.contains("done"), "{report}");
    }

    /// Unix only for the shape of the command: a shell that starts something
    /// in the background and returns leaves that child holding the pipes, and
    /// `cmd` has no equivalent one-liner. What it guards is not
    /// platform-specific at all — killing a shell on Windows leaves its own
    /// command holding them the same way.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pipe_nobody_will_close_does_not_hold_the_command_open() {
        let jobs = Jobs::new();
        let id = jobs.adopt("leaves one behind".into(), sh("sleep 30 &"), None);

        // The shell is gone in an instant; what it started holds the write end
        // of both pipes for half a minute.
        let waited = Instant::now();
        let report = jobs.check(Some(id), Duration::from_secs(20)).await.unwrap();
        assert!(
            waited.elapsed() < Duration::from_secs(10),
            "waited {:?} for a command that had already exited",
            waited.elapsed()
        );
        assert!(report.contains("finished after"), "{report}");
        assert_eq!(jobs.running(), 0);
    }

    #[tokio::test]
    async fn an_unknown_number_lists_the_ones_that_exist() {
        let jobs = Jobs::new();
        let id = jobs.adopt("echo hi".into(), sh("echo hi"), None);
        let err = jobs.check(Some(id + 7), Duration::ZERO).await.unwrap_err();
        assert!(err.contains("no background command"), "{err}");
        assert!(err.contains("echo hi"), "{err}");
    }

    #[tokio::test]
    async fn the_roster_is_empty_before_anything_starts() {
        let jobs = Jobs::new();
        assert!(jobs
            .check(None, Duration::ZERO)
            .await
            .unwrap()
            .contains("No commands"));
    }

    #[tokio::test]
    async fn the_window_reads_a_command_without_taking_it_from_the_model() {
        // The whole reason this file has cursors. A pane drawing a build used
        // to be a pane emptying the buffer `check_command` was going to read.
        let jobs = Jobs::new();
        let id = jobs.adopt("echo hi".into(), sh("echo hi"), None);
        let _ = jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();

        let seen = jobs.read(id, 0).unwrap();
        assert!(seen.text.contains("hi"), "{seen:?}");
        assert_eq!(seen.missed, 0);

        // And the reverse: the window having read it does not make the next
        // check say there was nothing.
        let again = jobs.read(id, 0).unwrap();
        assert_eq!(again.text, seen.text);
    }

    #[tokio::test]
    async fn a_window_cursor_only_asks_for_what_it_has_not_seen() {
        let jobs = Jobs::new();
        let id = jobs.adopt("echo one; echo two".into(), sh("echo one; echo two"), None);
        jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();

        let first = jobs.read(id, 0).unwrap();
        assert!(first.text.contains("one"), "{first:?}");
        let next = jobs.read(id, first.cursor).unwrap();
        assert_eq!(next.text, "");
        assert_eq!(next.cursor, first.cursor);
    }

    #[tokio::test]
    async fn a_job_lists_itself_as_running_and_then_as_finished() {
        let jobs = Jobs::new();
        let id = jobs.adopt("exit 3".into(), sh("exit 3"), None);
        jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();

        let listed = jobs.list();
        assert_eq!(listed.len(), 1);
        let job = &listed[0];
        assert_eq!(job.id, id);
        assert_eq!(job.command, "exit 3");
        assert!(!job.running);
        assert!(!job.stopped);
        assert_eq!(job.code, Some(3));
        // The sentence is the one `check_command` was given, not a second
        // wording of it.
        assert!(job.status.contains("exited with code 3"), "{job:?}");
    }

    #[tokio::test]
    async fn reading_a_number_that_is_not_there_says_which_ones_are() {
        let jobs = Jobs::new();
        jobs.adopt("echo hi".into(), sh("echo hi"), None);
        let err = jobs.read(99, 0).unwrap_err();
        assert!(err.contains("no background command"), "{err}");
    }

    #[tokio::test]
    async fn the_window_is_given_text_rather_than_escape_bytes() {
        // No pty means most commands do not colour at all, but the ones told
        // to anyway would otherwise draw their escapes into the pane. The
        // model's copy is untouched.
        let jobs = Jobs::new();
        let coloured = "printf '\\033[32mgreen\\033[0m\\n'";
        let id = jobs.adopt(coloured.into(), sh(coloured), None);
        jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
        let seen = jobs.read(id, 0).unwrap();
        assert_eq!(seen.text.trim(), "green", "{seen:?}");
    }

    #[test]
    fn output_past_the_buffer_drops_the_oldest() {
        let mut tail = Tail::default();
        tail.push(&"a".repeat(MAX_PENDING_BYTES));
        tail.push("bbbb");
        let (text, missed) = tail.since(0, MAX_PENDING_BYTES);
        assert_eq!(missed, 4);
        assert_eq!(text.len(), MAX_PENDING_BYTES);
        assert!(text.ends_with("bbbb"));
    }

    #[test]
    fn dropping_output_does_not_split_a_character() {
        let mut tail = Tail::default();
        tail.push(&"é".repeat(MAX_PENDING_BYTES));
        tail.push("x");
        let (text, _) = tail.since(0, MAX_PENDING_BYTES);
        assert!(text.ends_with('x'));
    }

    #[test]
    fn a_reader_that_asks_for_less_is_given_the_newest_of_it() {
        // What keeps a check from answering with a quarter megabyte of build
        // log: the model gets the end, and is told what it skipped.
        let mut tail = Tail::default();
        tail.push(&"a".repeat(100));
        tail.push("end");
        let (text, missed) = tail.since(0, 3);
        assert_eq!(text, "end");
        assert_eq!(missed, 100);
    }

    #[test]
    fn a_cursor_from_nowhere_is_answered_rather_than_panicked_on() {
        // Nothing hands one out, but it crosses a process boundary to get
        // here, and slicing a string at an invented offset is the one way this
        // could answer with a crash.
        let mut tail = Tail::default();
        tail.push("héllo");
        assert_eq!(tail.since(9_000, MAX_PENDING_BYTES).0, "");
        // Inside a multi-byte character: rounded up rather than split.
        assert_eq!(tail.since(2, MAX_PENDING_BYTES).0, "llo");
    }

    #[test]
    fn a_full_buffer_is_trimmed_in_steps_rather_than_on_every_line() {
        // What keeps a verbose build from moving a quarter megabyte forward
        // for every line it prints: once full, the front is cut only after a
        // quarter more has arrived, and then back to the cap, so the lines
        // after that cost nothing to keep.
        let mut tail = Tail::default();
        tail.push(&"a".repeat(TRIM_AT));
        assert_eq!(tail.text.len(), TRIM_AT);
        tail.push("b");
        assert_eq!(tail.text.len(), MAX_PENDING_BYTES);
        tail.push("c");
        assert_eq!(tail.text.len(), MAX_PENDING_BYTES + 1);
        // A reader is still handed the cap at most, and the newest of it.
        let (text, _) = tail.since(0, MAX_PENDING_BYTES);
        assert_eq!(text.len(), MAX_PENDING_BYTES);
        assert!(text.ends_with("bc"));
    }

    #[tokio::test]
    async fn only_the_newest_finished_commands_are_kept() {
        // `MAX_JOBS` bounds the ones running. Without this every finished one
        // stayed, buffer and all, until the workspace was left.
        let jobs = Jobs::new();
        let mut ids = Vec::new();
        for _ in 0..MAX_FINISHED + 3 {
            let id = jobs.adopt("true".into(), sh("true"), None);
            jobs.check(Some(id), Duration::from_secs(10)).await.unwrap();
            ids.push(id);
        }
        let listed: Vec<u32> = jobs.list().iter().map(|job| job.id).collect();
        // The newest has finished since it was adopted, so it is one over
        // until the next command starts.
        assert!(listed.len() <= MAX_FINISHED + 1, "{listed:?}");
        assert!(!listed.contains(&ids[0]), "{listed:?}");
        assert!(listed.contains(ids.last().unwrap()), "{listed:?}");
        let asked = jobs.check(Some(ids[0]), Duration::ZERO).await.unwrap_err();
        assert!(asked.contains("forgotten"), "{asked}");
        // A number that was never handed out is not called forgotten.
        let made_up = jobs.check(Some(9_999), Duration::ZERO).await.unwrap_err();
        assert!(!made_up.contains("forgotten"), "{made_up}");
    }

    fn bare_job() -> Arc<Job> {
        Arc::new(Job {
            id: 1,
            command: "x".into(),
            started: Instant::now(),
            output: Mutex::new(Output::default()),
            served: Notify::new(),
            outcome: Mutex::new(None),
            finished: Notify::new(),
            stop: CancellationToken::new(),
            ender: taurus_process::Ender::default(),
            sweep: Mutex::new(None),
            diffed: Mutex::new(None),
            claimed: Mutex::new(HashSet::new()),
            repaired: Mutex::new(None),
            repair_told: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// A stream with no newlines still arrives, and stays inside the bound.
    #[tokio::test]
    async fn output_with_no_newline_is_read_as_it_arrives() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(64 * 1024);
        let job = bare_job();
        let draining = drain(Some(reader), job.clone());

        writer.write_all(b"50%\r").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !job.output.lock().unwrap().tail.text.contains("50%") {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a progress line with no newline never reached the buffer");

        let megabyte = vec![b'x'; 1024 * 1024];
        for _ in 0..4 {
            writer.write_all(&megabyte).await.unwrap();
        }
        drop(writer);
        draining.await.unwrap();
        let output = job.output.lock().unwrap();
        assert!(output.tail.text.len() <= TRIM_AT);
        assert_eq!(output.tail.written, 4 + 4 * 1024 * 1024);
    }

    #[tokio::test]
    async fn a_character_split_across_two_reads_stays_whole() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(16);
        let job = bare_job();
        let draining = drain(Some(reader), job.clone());
        let bytes = "é".as_bytes();
        writer.write_all(&bytes[..1]).await.unwrap();
        writer.flush().await.unwrap();
        tokio::task::yield_now().await;
        writer.write_all(&bytes[1..]).await.unwrap();
        drop(writer);
        draining.await.unwrap();
        assert_eq!(job.output.lock().unwrap().tail.text, "é");
    }

    #[test]
    fn served_urls_are_read_from_what_dev_servers_print() {
        let cases = [
            // Vite, coloured: the port is bold inside the address.
            (
                "  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m\n",
                "http://localhost:5173/",
            ),
            ("   - Local:        http://localhost:3000\n", "http://localhost:3000"),
            (
                "Serving HTTP on 127.0.0.1 port 8000 (http://127.0.0.1:8000/) ...\n",
                "http://127.0.0.1:8000/",
            ),
            (
                "Starting development server at http://127.0.0.1:8000/\n",
                "http://127.0.0.1:8000/",
            ),
            ("Listening on http://0.0.0.0:4000.\n", "http://localhost:4000"),
            ("ready on http://[::]:8080\n", "http://localhost:8080"),
            ("ready on http://[::1]:8080/app\n", "http://localhost:8080/app"),
        ];
        for (printed, expected) in cases {
            assert_eq!(
                served_url(printed).as_deref(),
                Some(expected),
                "{printed:?}"
            );
        }
    }

    #[test]
    fn addresses_off_this_machine_are_not_served_urls() {
        for printed in [
            "  ➜  Network: http://192.168.1.5:5173/\n",
            "See https://vitejs.dev/config for more\n",
            "http://localhost.example.com:5173/\n",
            "Compiling... 40%\n",
        ] {
            assert_eq!(served_url(printed), None, "{printed:?}");
        }
    }

    #[test]
    fn the_first_local_address_wins_over_the_network_one() {
        let printed =
            "  ➜  Network: http://192.168.1.5:5173/\n  ➜  Local:   http://localhost:5173/\n";
        assert_eq!(
            served_url(printed).as_deref(),
            Some("http://localhost:5173/")
        );
    }

    #[test]
    fn a_url_cut_across_chunks_is_still_heard() {
        let mut output = Output::default();
        output.hear("compiled in 300ms\n  Local:   http://local");
        assert_eq!(output.serves, None);
        output.hear("host:5173/\n");
        assert_eq!(output.serves.as_deref(), Some("http://localhost:5173/"));
        // Later addresses don't replace it.
        output.hear("Local: http://localhost:9999/\n");
        assert_eq!(output.serves.as_deref(), Some("http://localhost:5173/"));
        assert!(output.partial.is_empty());
    }

    #[test]
    fn a_url_cut_inside_its_port_is_not_heard_short() {
        let mut output = Output::default();
        output.hear("  Local:   http://localhost:51");
        assert_eq!(output.serves, None);
        output.hear("73/\n");
        assert_eq!(output.serves.as_deref(), Some("http://localhost:5173/"));

        let mut output = Output::default();
        output.hear("  Local:   http://localhost");
        output.hear(":5173/\n");
        assert_eq!(output.serves.as_deref(), Some("http://localhost:5173/"));
    }

    #[test]
    fn a_line_with_no_end_is_not_kept_forever() {
        let mut output = Output::default();
        output.hear(&"=".repeat(10 * MAX_PARTIAL));
        assert!(output.partial.len() <= MAX_PARTIAL);
        output.hear("\nLocal: http://localhost:5173/\n");
        assert_eq!(output.serves.as_deref(), Some("http://localhost:5173/"));
    }
}
