//! Pre-images of files the agent is about to change, so a turn can be undone.
//!
//! Taurus has no other undo. A model that rewrites the wrong file, or gets an
//! `edit_file` subtly wrong across a dozen call sites, has destroyed work that
//! nothing else in the harness records — the transcript remembers the *call*,
//! not the bytes that were there first.
//!
//! So the bytes are kept. Before a tool changes a file, its current contents go
//! into an append-only log under `~/.taurus/checkpoints/<workspace>/<id>.jsonl`,
//! the same shape and for the same reasons as a session transcript: one JSON
//! object per line, nothing rewritten, a torn final line dropped on load rather
//! than poisoning the file.
//!
//! **A turn owns the records that follow it.** Numbers are assigned when the
//! log is read, and order is what associates a pre-image with the turn that
//! took it. That is what lets a sub-agent's writes land in the turn that
//! spawned it without anyone passing an identifier down. The single exception
//! is [`Record::Committed`], which is written long after its turn closed and
//! so has to name it; see there for why a number is safe to write down.
//!
//! **A rewind says what it cannot put back.** Restoring files is the whole of
//! what this can do, and three things routinely make that not enough: the turn
//! moved `HEAD`, the turn was kept as a commit, or the workspace has since
//! moved to another branch. None are recoverable here and all are knowable, so
//! the log records them and [`CheckpointStore::rewind`] reports them beside the
//! plan — before the button, not after it.
//!
//! Pre-images arrive two ways. A tool that can name what it will change
//! declares it through [`crate::Tool::touches`], and [`TurnRecorder::capture`]
//! reads the file just before the call — that is `write_file` and `edit_file`.
//! A tool that cannot name anything is covered by [`crate::sweep`], which
//! indexes the workspace around the call and hands back the pre-images it
//! already holds through [`TurnRecorder::capture_state`] — that is
//! `run_command`, whose reach is only knowable by looking afterwards.
//!
//! Both land in the same log, and a rewind cannot tell them apart. What it can
//! tell is when a pre-image is missing: a file too large to hold, or one that
//! was never text, is recorded as [`State::Opaque`] and reported as skipped
//! rather than quietly left out. A checkpoint that covered less than it
//! appeared to would be worse than none.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use ts_rs::TS;

use crate::diff::FileDiff;

/// Bumped when a record shape changes incompatibly. A log written by a newer
/// Taurus is refused rather than half-understood — a partial rewind is the one
/// outcome worse than no rewind.
///
/// Format 2 added the three facts a rewind needs in order to warn: the branch a
/// turn ran on, whether it moved git's own state, and whether it was later
/// committed. An older build skips records it does not know, which here would
/// mean rewinding past a committed turn without a word — precisely the
/// half-understanding this guard exists for. So a log that gains a format-2
/// record gains a format-2 header with it, and older builds refuse it rather
/// than under-report it. See [`ensure_header`].
const FORMAT_VERSION: u32 = 2;

/// The format a log moves to when it gains a [`Record::SetAside`].
///
/// A set-aside changes what the log means: the files on disk are no longer
/// this conversation's, and a build that skipped the record would rewind one
/// branch's pre-images over another branch's files without knowing it had. So
/// a log that gains one gains a format-3 header, and older builds refuse it.
/// Only that log: an ordinary turn still writes format 2, so a conversation
/// that was never forked stays readable by every build that could read it
/// before. See [`ensure_header_at`].
const SET_ASIDE_FORMAT: u32 = 3;

/// The newest format this build reads.
const NEWEST_FORMAT: u32 = SET_ASIDE_FORMAT;

const EXTENSION: &str = "jsonl";

/// How much of the prompt is kept to label a turn in a listing.
const LABEL_MAX_CHARS: usize = 80;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// One line of a checkpoint log.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Header(Header),
    /// Opens a turn. Every `Before` after it belongs to it.
    Turn {
        prompt: String,
        at: u64,
        /// The branch checked out when the turn began, so a rewind can say
        /// that these pre-images came out of a tree that is no longer checked
        /// out. `None` outside a repository, on a detached `HEAD`, and in
        /// every format-1 log — all three of which mean the same thing here,
        /// which is that there is nothing to compare and so nothing to say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// The conversation turn this is, as the transcript's own `turn`
        /// record names it. How a turn's diff is found beside what the turn
        /// said about it. `None` in a log written before turns had ids.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    Before {
        path: String,
        state: State,
    },
    /// The turn this follows also moved `HEAD` or the ref it names.
    ///
    /// Written once per turn by [`crate::sweep`], which is the only thing that
    /// looks. Position is the association, the same as `Before`: the sweep
    /// notices while the turn is open, so there is nothing to name.
    MovedGit,
    /// What each file the turn this follows recorded held when the turn ended.
    ///
    /// The log otherwise holds only pre-images, so it knows what a turn found
    /// and not what it left. Without this, a rewind couldn't tell a file the
    /// turn last wrote from one somebody edited afterwards in the canvas or
    /// another editor, and wrote over both without a word. A mark rather than
    /// the contents: it only has to say whether the file is still what the turn
    /// left, and a second copy of every file per turn is what post-images
    /// would cost.
    ///
    /// Positional, like `MovedGit`. Written again if the turn carries on after
    /// a delegate's own run ended or after a delegate's work was applied, and
    /// the last mark for a path is the one that counts. An older build skips it,
    /// which costs only the warning, so it needs no newer header.
    Left {
        files: Vec<Left>,
    },
    /// A turn was kept as a commit.
    ///
    /// The one record carrying a turn number rather than relying on position.
    /// A commit is made from the drawer long after the turn closed, so it
    /// lands at the end of the log instead of inside the turn it describes.
    /// The number is safe to write down because the log is append-only and
    /// turns only ever arrive at the end: turn 3 is turn 3 for the life of the
    /// conversation, and a rewind does not renumber what it undoes.
    Committed {
        turn: u32,
        sha: String,
    },
    /// This conversation's files left the workspace, because another branch of
    /// it was put there. `files` is what each path held at that moment, which
    /// is what putting this branch back writes.
    ///
    /// `for` is written first so a listing can read it without reading the
    /// files. See [`away_up_front`].
    SetAside {
        #[serde(rename = "for")]
        for_session: String,
        at: u64,
        files: Vec<Held>,
    },
    /// The files came back: a switch put this branch on disk again.
    Entered {
        at: u64,
    },
}

/// A path and what it held, as a set-aside keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Held {
    pub path: String,
    #[serde(flatten)]
    pub state: State,
}

/// A path and what it held when the turn that wrote it ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Left {
    path: String,
    #[serde(flatten)]
    mark: Mark,
}

/// What a file held, in a form small enough to write down at the end of every
/// turn and only good for asking whether it still holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mark", rename_all = "snake_case")]
enum Mark {
    Absent,
    /// A hash of the bytes, for a file no larger than a sweep holds in memory.
    /// Reading one of those at the end of a turn is the cost of the read a
    /// sweep already makes before a command.
    Hash {
        len: u64,
        hash: String,
    },
    /// Length and modified time, for a larger file: the comparison the sweep
    /// and the canvas's save already make, and a `stat` rather than reading a
    /// file that can be gigabytes at the end of every turn that touched it.
    Stamp {
        len: u64,
        modified: u64,
    },
    /// It couldn't be looked at: not a file, or unreadable. Never reported as
    /// a change, because there's no telling whether it is one.
    Unknown,
}

impl Mark {
    /// What `path` holds now. Reads through a link, as the after-side of a
    /// turn's diff does.
    fn of(path: &Path) -> Self {
        let meta = match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Self::Unknown,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::Absent,
            Err(_) => return Self::Unknown,
        };
        if meta.len() > crate::sweep::MAX_FILE_BYTES {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as u64);
            return Self::Stamp {
                len: meta.len(),
                modified,
            };
        }
        match std::fs::read(path) {
            Ok(bytes) => Self::of_bytes(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::Absent,
            Err(_) => Self::Unknown,
        }
    }

    /// What a workspace-relative file holds now, through the guard a rewind
    /// writes through.
    fn now(workspace: &Path, file: &str) -> Self {
        match crate::path_guard::resolve(workspace, file) {
            Ok(path) => Self::of(&path),
            Err(_) => Self::Unknown,
        }
    }

    /// The mark of a pre-image, for comparing what one turn left with what
    /// the next turn to touch the file found. `None` where the pre-image
    /// doesn't hold the bytes, or the mark would be a timestamp it never had.
    fn of_state(state: &State) -> Option<Self> {
        match state {
            State::Absent => Some(Self::Absent),
            State::Text { content } if content.len() as u64 <= crate::sweep::MAX_FILE_BYTES => {
                Some(Self::of_bytes(content.as_bytes()))
            }
            _ => None,
        }
    }

    /// FNV-1a, as a review's fingerprint is: stable across Rust releases, which
    /// a mark kept on disk needs and `DefaultHasher` doesn't promise. Nothing
    /// here is adversarial, and a collision costs one warning not given.
    fn of_bytes(bytes: &[u8]) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        Self::Hash {
            len: bytes.len() as u64,
            hash: format!("{hash:016x}"),
        }
    }

    /// Whether a file that was `self` is now something else. Unknown on either
    /// side is not a difference.
    fn differs(&self, now: &Self) -> bool {
        !matches!(self, Self::Unknown) && !matches!(now, Self::Unknown) && self != now
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Header {
    version: u32,
    session: String,
    workspace: String,
}

/// What a file looked like before the turn touched it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export)]
pub enum State {
    /// It did not exist. Undoing means deleting it again.
    Absent,
    /// Its contents. Every path the file tools take is UTF-8 — `write_file`
    /// receives a string and `edit_file` reads one — so the text goes inline
    /// rather than into a blob store that would need its own garbage
    /// collection.
    Text { content: String },
    /// Its contents, held as a copy-on-write clone beside the log rather than
    /// inline in it: a file too large for a sweep to hold, or not text. `blob`
    /// is `<session>.blobs/<name>`, relative to the store, and `len` is how
    /// long the file was. See [`crate::clones`].
    Clone { blob: String, len: u64 },
    /// It existed, but its contents are not here to put back — it was not
    /// text, could not be read, or was too large for [`crate::sweep`] to hold.
    /// Recorded anyway: a rewind has to be able to say which files it could not
    /// restore, rather than leaving the user to notice.
    ///
    /// `reason` is a complete phrase following the file's name, because that is
    /// how a rewind reports it: "config.db was not text when it was recorded".
    Opaque { reason: String },
}

/// Reads what a file holds right now, as a pre-image.
///
/// Shared with [`crate::sweep`], so a file that is missing, unreadable, or not
/// text is classified the same way whichever side captured it.
pub(crate) fn read_state(path: &Path) -> State {
    match std::fs::read_to_string(path) {
        Ok(content) => State::Text { content },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::Absent,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => State::Opaque {
            reason: "was not text when it was recorded".into(),
        },
        Err(e) => State::Opaque {
            reason: format!("could not be read when it was recorded ({e})"),
        },
    }
}

/// A turn that changed files, as a listing shows it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Checkpoint {
    /// Position in the log, oldest first, starting at 1.
    pub turn: u32,
    /// The request that led to these changes, shortened.
    pub prompt: String,
    /// Unix seconds. Formatting is the frontend's business.
    #[ts(type = "number")]
    pub at: u64,
    /// Workspace-relative paths this turn was the first to touch.
    pub files: Vec<String>,
    /// The branch it ran on. `None` outside a repository, on a detached
    /// `HEAD`, and for any turn recorded before format 2.
    pub branch: Option<String>,
    /// It moved `HEAD` or a branch ref as well as files, so undoing it puts
    /// back less than it appears to.
    pub moved_git: bool,
    /// The commit it was kept as, if it was kept. What makes the drawer able
    /// to say which turns are already in `HEAD` — and so which ones a commit
    /// made now would sit on top of.
    pub commit: Option<String>,
}

/// What one turn did to one file.
///
/// The log already holds both halves of this. A turn records what a file held
/// before it touched it, so the pre-image the *next* turn to touch that file
/// recorded is, by construction, what this turn left behind — and for the last
/// turn to touch it, what it left behind is what is on disk now. No second
/// store, no post-images, and nothing extra written per turn.
///
/// The seam is a hand edit between two turns, which lands in the later turn's
/// diff rather than being attributed to nobody. That is the same assumption
/// [`CheckpointStore::rewind`] already makes when it says a rewind will
/// overwrite "anything you changed by hand since", and it fails the same way:
/// visibly, in a direction the user can reason about.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum TurnChange {
    /// The before and after, ready to draw.
    Diff { diff: FileDiff },
    /// The file changed, and one side of it is not here to show. A rewind
    /// reports the same files as skipped, for the same reason.
    ///
    /// `reason` is a complete phrase following the file's name.
    Opaque { path: String, reason: String },
}

impl TurnChange {
    pub fn path(&self) -> &str {
        match self {
            Self::Diff { diff } => &diff.path,
            Self::Opaque { path, .. } => path,
        }
    }
}

/// What a rewind did to one file.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case")]
#[ts(export)]
pub enum Restored {
    /// Put back to its earlier contents.
    Reverted { path: String },
    /// Removed, because the turn created it.
    Deleted { path: String },
    /// Left alone, and why.
    Skipped { path: String, reason: String },
}

impl Restored {
    pub fn path(&self) -> &str {
        match self {
            Self::Reverted { path } | Self::Deleted { path } | Self::Skipped { path, .. } => path,
        }
    }
}

/// What a rewind did, and what it could not do.
///
/// The warnings are the reason this is a struct rather than the list of files
/// it used to be. Every one of them names something a rewind is structurally
/// unable to put back — git's own state, a commit already made, a branch that
/// has since changed underneath the pre-images — and each was previously either
/// said at the wrong moment or not said at all. They are produced identically
/// for a dry run and a real one, because the moment they are worth reading is
/// the moment before the button.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Rewind {
    /// One entry per file the rewind touched or declined to touch.
    pub restored: Vec<Restored>,
    /// Complete sentences, in the order the turns they describe ran. Empty is
    /// the ordinary case: a rewind of turns that only changed files has
    /// nothing to add.
    pub warnings: Vec<String>,
}

/// The checkpoint logs for one workspace.
///
/// Holds a directory and nothing else: which session is being written is
/// decided per turn by [`Self::begin_turn`], because one workspace outlives
/// many conversations.
#[derive(Clone)]
pub struct CheckpointStore {
    dir: PathBuf,
    /// What this workspace's kept clones may hold. See [`crate::clones`].
    clone_limit: u64,
}

impl CheckpointStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            clone_limit: crate::clones::DEFAULT_LIMIT_BYTES,
        }
    }

    /// Caps what this store's kept clones may hold, in bytes. `0` keeps no
    /// clones at all, which is today's behavior for large and binary files.
    pub fn with_clone_limit(mut self, bytes: u64) -> Self {
        self.clone_limit = bytes;
        self
    }

    fn log_path(&self, session_id: &str) -> Option<PathBuf> {
        // An id becomes a filename, so one carrying separators would resolve
        // outside the checkpoint tree.
        if session_id.is_empty() || session_id.contains(['/', '\\', '.']) {
            return None;
        }
        Some(self.dir.join(format!("{session_id}.{EXTENSION}")))
    }

    /// Opens a turn and returns the recorder the tools write through.
    ///
    /// Nothing is written here. The turn's header goes down with the first file
    /// captured, so a log holds only turns there is something to undo — which
    /// is what makes a listing worth reading.
    pub fn begin_turn(
        &self,
        session_id: &str,
        workspace: &Path,
        prompt: &str,
    ) -> Arc<TurnRecorder> {
        self.recorder(session_id, workspace, prompt, TurnState::default())
    }

    fn recorder(
        &self,
        session_id: &str,
        workspace: &Path,
        prompt: &str,
        state: TurnState,
    ) -> Arc<TurnRecorder> {
        Arc::new(TurnRecorder {
            path: self.log_path(session_id),
            session: session_id.to_string(),
            // Read now rather than when the first file lands, because a turn
            // that checks out another branch and then edits a file would
            // otherwise record the branch it moved to as the one it started on
            // — and that is the exact case the warning exists for.
            branch: crate::sweep::branch(workspace),
            workspace: workspace.to_path_buf(),
            prompt: shorten(prompt),
            state: Mutex::new(state),
            store: self.dir.clone(),
            clone_limit: self.clone_limit,
            cloner: std::sync::OnceLock::new(),
        })
    }

    /// Opens a turn filed under conversation turn `id`, carrying on the log's
    /// last turn when that is already `id`'s.
    ///
    /// For a change made between turns (a person applying a delegate's work)
    /// that belongs to the turn before it. A second checkpoint under the same
    /// id would make the log name one conversation turn twice, and a fork at
    /// the second would cut before the first. Carried on, the change joins
    /// that turn's checkpoint: a file it already recorded keeps its earlier,
    /// older pre-image, so rewinding the turn undoes both.
    pub fn begin_turn_under(
        &self,
        session_id: &str,
        workspace: &Path,
        prompt: &str,
        id: &str,
    ) -> Arc<TurnRecorder> {
        let last = self
            .log_path(session_id)
            .and_then(|path| read_log::<()>(&path).ok())
            .and_then(|log| log.turns.into_iter().last());
        let mut state = TurnState {
            id: Some(id.to_string()),
            ..TurnState::default()
        };
        if let Some(turn) = last.filter(|turn| turn.id.as_deref() == Some(id)) {
            state.opened = true;
            state.moved_git = turn.moved_git;
            state.seen = turn
                .changes
                .into_iter()
                .map(|(path, ())| workspace.join(path))
                .collect();
        }
        self.recorder(session_id, workspace, prompt, state)
    }

    /// Every turn in a session that changed a file, oldest first.
    ///
    /// Read without the pre-images, which a listing has no use for — see
    /// [`Preimage`].
    pub fn turns(&self, session_id: &str) -> Result<Vec<Checkpoint>, String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        let mut log = read_log::<()>(&path)?;
        // Taken out so the turns can be consumed while the commits they are
        // matched against stay borrowable.
        let turns = std::mem::take(&mut log.turns);
        Ok(turns
            .into_iter()
            .enumerate()
            .map(|(index, turn)| {
                let number = index as u32 + 1;
                Checkpoint {
                    turn: number,
                    prompt: turn.prompt,
                    at: turn.at,
                    files: turn.changes.into_iter().map(|(path, _)| path).collect(),
                    branch: turn.branch,
                    moved_git: turn.moved_git,
                    commit: log.commit_for(number),
                }
            })
            .collect())
    }

    /// What the whole conversation changed, file by file, as one diff each.
    ///
    /// Not the sum of [`Self::changes`] over every turn, and the difference is
    /// the point. A file edited in three turns has three per-turn diffs, none
    /// of which answers the question somebody asks before committing: what is
    /// different about this file now, against what it held when the
    /// conversation started. That is the *earliest* pre-image recorded for it
    /// against what is on disk, and every intermediate state is noise.
    ///
    /// Ordered by when each file was first touched, so the list reads in the
    /// order the conversation arrived at it rather than alphabetically.
    ///
    /// A file changed and then changed back produces an empty diff rather than
    /// disappearing. It is still a file the conversation wrote, and a listing
    /// that silently dropped it would be describing a workspace the checkpoint
    /// log does not agree with.
    pub fn changes_all(
        &self,
        session_id: &str,
        workspace: &Path,
    ) -> Result<Vec<TurnChange>, String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        let turns = read_log::<State>(&path)?.turns;
        let tip = self.tip(session_id, workspace)?;

        // A `Vec` rather than a map, because insertion order *is* the output
        // order and the lists this walks are one turn's worth of paths — a
        // linear scan over something that never gets long.
        let mut first: Vec<(&str, &State)> = Vec::new();
        for turn in &turns {
            for (file, before) in &turn.changes {
                if !first.iter().any(|(seen, _)| *seen == file.as_str()) {
                    first.push((file.as_str(), before));
                }
            }
        }

        Ok(first
            .into_iter()
            .map(|(file, before)| describe(file, before, &tip(file)))
            .collect())
    }

    /// What one turn changed, file by file, as a diff.
    ///
    /// The turn numbers are the ones [`Self::turns`] hands out, and the files
    /// are that turn's own — the ones it was the first to touch. See
    /// [`TurnChange`] for where the after-image comes from.
    /// The conversation turn checkpoint `turn` was recorded under, when the
    /// log says. `None` for a log written before turns had ids.
    pub fn conversation_turn(&self, session_id: &str, turn: u32) -> Result<Option<String>, String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        // Without the pre-images: an id is all this answers, and parsing every
        // file's contents to find it read megabytes for a few bytes.
        let turns = read_log::<()>(&path)?.turns;
        let index = check_turn(session_id, turn, turns.len())?;
        Ok(turns[index].id.clone())
    }

    pub fn changes(
        &self,
        session_id: &str,
        workspace: &Path,
        turn: u32,
    ) -> Result<Vec<TurnChange>, String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        let turns = read_log::<State>(&path)?.turns;
        let index = check_turn(session_id, turn, turns.len())?;
        let tip = self.tip(session_id, workspace)?;

        // Split rather than indexed twice, so the "what came after" search
        // cannot accidentally include the turn being described.
        let (through, later) = turns.split_at(index + 1);
        let entry = through.last().expect("check_turn bounded the index");

        Ok(entry
            .changes
            .iter()
            .map(|(file, before)| {
                // The earliest later pre-image of this same file is what this
                // turn left behind. Iterating turns in order and taking the
                // first match is exactly that; nothing later can be closer.
                let after = later
                    .iter()
                    .flat_map(|turn| turn.changes.iter())
                    .find(|(seen, _)| seen == file)
                    .map(|(_, state)| state.clone())
                    .unwrap_or_else(|| tip(file));
                describe(file, before, &after)
            })
            .collect())
    }

    /// Discards a session's log, and with it every turn it could have undone.
    ///
    /// For a conversation being deleted: the log is keyed by session id and
    /// reachable only through it, so one left behind is a copy of the user's
    /// files that nothing can read, list, or ever restore.
    ///
    /// A missing log is success, unlike everything else that takes an id here.
    /// A conversation that only read files never writes one, so "no log" is the
    /// ordinary outcome rather than a sign that something went wrong.
    pub fn forget(&self, session_id: &str) -> Result<(), String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        // Its kept clones go with it: nothing else can name them.
        crate::clones::forget(&self.dir, session_id)
            .map_err(|e| format!("{}: {e}", self.dir.display()))
    }

    /// Puts `workspace` back the way it was before `turn` ran.
    ///
    /// Every turn from `turn` onward is undone, not just that one: the log
    /// records what a file looked like before a turn, and skipping a later turn
    /// would restore a file to a state that never coexisted with the rest of
    /// the tree.
    ///
    /// Where two turns touched the same file, the earliest pre-image wins —
    /// that is the one that predates all of them.
    ///
    /// A dry run produces the same warnings as a real one, which is the point
    /// of having them: the drawer and the CLI both show the plan first, and a
    /// warning that only arrived afterwards would be a report rather than a
    /// chance to stop.
    pub fn rewind(
        &self,
        session_id: &str,
        workspace: &Path,
        turn: u32,
        dry_run: bool,
    ) -> Result<Rewind, String> {
        let Some(path) = self.log_path(session_id) else {
            return Err(format!("'{session_id}' is not a usable session id"));
        };
        let log = read_log::<State>(&path)?;
        // Set aside, this conversation's files aren't the ones on disk: the
        // workspace holds another branch's. Its pre-images would be written
        // over that branch's work. A dry run is refused too, so a plan is
        // never shown for a rewind that can't be made.
        if let Some(other) = &log.away {
            return Err(set_aside(
                session_id,
                other,
                "rewinding it would write its old files over that branch's work",
            ));
        }
        let index = check_turn(session_id, turn, log.turns.len())?;
        let undoing = &log.turns[index..];

        // First writer wins, so iterating forward from the target turn leaves
        // each path holding the oldest pre-image at or after it.
        let mut earliest: Vec<(String, State)> = Vec::new();
        for entry in undoing {
            for (file, state) in &entry.changes {
                if !earliest.iter().any(|(seen, _)| seen == file) {
                    earliest.push((file.clone(), state.clone()));
                }
            }
        }
        earliest.sort_by(|a, b| a.0.cmp(&b.0));

        // Before anything is written: a warning about files changed since
        // their turn ended reads them, and after the restore it would be
        // reading the rewind's own writes.
        let warnings = warnings(&log, workspace, turn, undoing);
        Ok(Rewind {
            restored: earliest
                .into_iter()
                .map(|(file, state)| restore(&self.dir, workspace, &file, &state, dry_run))
                .collect(),
            warnings,
        })
    }

    /// Records that `turn` was kept as `sha`.
    ///
    /// Written after the commit rather than before it: a commit that failed
    /// halfway is not one a rewind should warn about, and the sha does not
    /// exist to write down until git has made it.
    ///
    /// Best-effort, like every other write here. Losing it costs the warning
    /// and the drawer's knowledge that this turn is already in `HEAD`; it
    /// cannot cost the commit, which is already made, or the undo, which does
    /// not depend on it.
    pub fn record_commit(&self, session_id: &str, workspace: &Path, turn: u32, sha: &str) {
        let Some(log) = self.log_path(session_id) else {
            return;
        };
        // A log being committed from has always been written to, so the header
        // is there. Asked for anyway, because what this appends is a format-2
        // record and a log still carrying a format-1 header would let an older
        // build skip it silently.
        if !ensure_header(&log, session_id, workspace) {
            return;
        }
        let _ = append(
            &log,
            &Record::Committed {
                turn,
                sha: sha.to_string(),
            },
        );
    }

    /// Every file this conversation's log has touched, with the first
    /// pre-image recorded for it, in the order it first touched them.
    ///
    /// What a file held before this conversation's first change to it. A
    /// switch between branches uses it for a path the branch being entered
    /// never set aside: that path is one only the branch being left changed,
    /// so its value on the other branch is whatever came before that change.
    pub fn first_preimages(&self, session_id: &str) -> Result<Vec<(String, State)>, String> {
        let path = self.usable(session_id)?;
        let mut first: Vec<(String, State)> = Vec::new();
        for turn in read_log::<State>(&path)?.turns {
            for (file, before) in turn.changes {
                if !first.iter().any(|(seen, _)| *seen == file) {
                    first.push((file, before));
                }
            }
        }
        Ok(first)
    }

    /// The conversation turn each checkpointed turn was recorded under, in
    /// order. `None` for a turn recorded before turns had ids.
    pub fn turn_ids(&self, session_id: &str) -> Result<Vec<Option<String>>, String> {
        let path = self.usable(session_id)?;
        Ok(read_log::<()>(&path)?
            .turns
            .into_iter()
            .map(|turn| turn.id)
            .collect())
    }

    /// What each file this conversation touched holds at its tip: what's on
    /// disk, or for a conversation whose files are set aside, the copy its
    /// set-aside kept. Disk is another branch's files then, and a diff against
    /// it would show that branch's work as this one's.
    ///
    /// A set-aside holds every path its branch touched, because leaving a
    /// branch keeps all of them, so disk is only reached for a path the branch
    /// never wrote.
    pub fn tip(
        &self,
        session_id: &str,
        workspace: &Path,
    ) -> Result<impl Fn(&str) -> State, String> {
        let aside = self.aside(session_id)?.unwrap_or_default();
        let workspace = workspace.to_path_buf();
        Ok(move |file: &str| {
            aside
                .iter()
                .find(|held| held.path == file)
                .map(|held| held.state.clone())
                .unwrap_or_else(|| state_now(&workspace, file))
        })
    }

    /// Two states of one file, as a diff, or why there isn't one. The same
    /// pairing a turn's diff uses.
    pub fn compare(file: &str, before: &State, after: &State) -> TurnChange {
        describe(file, before, after)
    }

    /// Whom this conversation's files are set aside for, if they are. `None`
    /// means its files are the ones on disk, which is every conversation that
    /// was never forked.
    pub fn away(&self, session_id: &str) -> Result<Option<String>, String> {
        let path = self.usable(session_id)?;
        Ok(read_log::<()>(&path)?.away)
    }

    /// The files this conversation's latest set-aside kept, when its files
    /// are set aside. `None` when they're on disk.
    pub fn aside(&self, session_id: &str) -> Result<Option<Vec<Held>>, String> {
        let path = self.usable(session_id)?;
        if read_log::<()>(&path)?.away.is_none() {
            return Ok(None);
        }
        let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut latest = None;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if !line.starts_with(SET_ASIDE_PREFIX) {
                continue;
            }
            if let Ok(Record::SetAside { files, .. }) = serde_json::from_slice::<Record>(&line) {
                latest = Some(files);
            }
        }
        // Said rather than answered with nothing: the log says the files were
        // set aside, so a set-aside that can't be read is a damaged log, and
        // carrying on would put this branch back without its files.
        latest.map(Some).ok_or_else(|| {
            format!(
                "{} says its files were set aside, but the record of them can't be read",
                path.display()
            )
        })
    }

    /// Keeps what `paths` hold now in this conversation's log, because another
    /// branch of it is about to be written over them. Returns what was kept.
    ///
    /// A file that can't be kept (not text, unreadable) is kept as
    /// [`State::Opaque`], and the caller must leave it alone: writing over a
    /// file that couldn't be set aside would lose it.
    pub fn set_aside(
        &self,
        session_id: &str,
        workspace: &Path,
        paths: &[String],
        for_session: &str,
    ) -> Result<Vec<Held>, String> {
        let log = self.usable(session_id)?;
        let files: Vec<Held> = paths
            .iter()
            .map(|path| Held {
                path: path.clone(),
                state: match crate::path_guard::resolve(workspace, path) {
                    Ok(full) => read_state(&full),
                    Err(e) => State::Opaque {
                        reason: e.to_string(),
                    },
                },
            })
            .collect();
        let written = ensure_header_at(&log, session_id, workspace, SET_ASIDE_FORMAT)
            && append(
                &log,
                &Record::SetAside {
                    for_session: for_session.to_string(),
                    at: now(),
                    files: files.clone(),
                },
            );
        // Unlike a turn's checkpoint, this one is load-bearing: the files are
        // about to be overwritten, and a set-aside that didn't land is the
        // only copy of them that would have existed.
        if !written {
            return Err(format!(
                "couldn't keep this conversation's files in {}, so nothing was changed",
                log.display()
            ));
        }
        Ok(files)
    }

    /// Records that this conversation's files are on disk again.
    pub fn mark_entered(&self, session_id: &str, workspace: &Path) -> Result<(), String> {
        let log = self.usable(session_id)?;
        if ensure_header_at(&log, session_id, workspace, SET_ASIDE_FORMAT)
            && append(&log, &Record::Entered { at: now() })
        {
            Ok(())
        } else {
            Err(format!("couldn't write to {}", log.display()))
        }
    }

    /// Starts `to`'s log as a copy of `from`'s first `keep` turns, with the
    /// commits recorded against them.
    ///
    /// A copy rather than a reference: a fork's log is then an ordinary log,
    /// so its turns are numbered, listed, diffed and rewound exactly as the
    /// original's were, across the point where the two part. The pre-images
    /// are valid for both, because up to that point both conversations did
    /// the same things to the same files.
    pub fn copy_prefix(
        &self,
        from: &str,
        to: &str,
        keep: usize,
        workspace: &Path,
    ) -> Result<(), String> {
        let source = self.usable(from)?;
        let target = self.usable(to)?;
        if keep == 0 {
            return Ok(());
        }
        let log = read_log::<State>(&source)?;
        let mut records = vec![Record::Header(Header {
            version: FORMAT_VERSION,
            session: to.to_string(),
            workspace: workspace.display().to_string(),
        })];
        for turn in log.turns.into_iter().take(keep) {
            records.push(Record::Turn {
                prompt: turn.prompt,
                at: turn.at,
                branch: turn.branch,
                id: turn.id,
            });
            for (path, state) in turn.changes {
                // A fork owns its own copies, so forgetting the conversation
                // it came from can't take its undo with it.
                let state = match state {
                    State::Clone { blob, len } => {
                        match crate::clones::copy_blob(&self.dir, &blob, to) {
                            Some(blob) => State::Clone { blob, len },
                            None => State::Opaque {
                                reason: "was kept as a copy that couldn't be carried into this \
                                         fork"
                                    .into(),
                            },
                        }
                    }
                    state => state,
                };
                records.push(Record::Before { path, state });
            }
            if turn.moved_git {
                records.push(Record::MovedGit);
            }
            if !turn.left.is_empty() {
                records.push(Record::Left { files: turn.left });
            }
        }
        for (turn, sha) in log.commits {
            if turn as usize <= keep {
                records.push(Record::Committed { turn, sha });
            }
        }
        if append_all(&target, &records) {
            Ok(())
        } else {
            Err(format!("couldn't write {}", target.display()))
        }
    }

    /// What a rewind to before `turn` would write, without writing it: the
    /// earliest pre-image of each file touched from `turn` on.
    pub fn rewind_plan(&self, session_id: &str, turn: u32) -> Result<Vec<Held>, String> {
        let path = self.usable(session_id)?;
        let log = read_log::<State>(&path)?;
        let index = check_turn(session_id, turn, log.turns.len())?;
        let mut earliest: Vec<Held> = Vec::new();
        for entry in &log.turns[index..] {
            for (file, state) in &entry.changes {
                if !earliest.iter().any(|held| held.path == *file) {
                    earliest.push(Held {
                        path: file.clone(),
                        state: state.clone(),
                    });
                }
            }
        }
        Ok(earliest)
    }

    /// The log's path, or why `session_id` can't name one.
    fn usable(&self, session_id: &str) -> Result<PathBuf, String> {
        self.log_path(session_id)
            .ok_or_else(|| format!("'{session_id}' is not a usable session id"))
    }
}

/// Writes each file in `files`, through the same path guard a rewind uses.
///
/// `store` is where any kept clone among them lives. See [`crate::clones`].
pub fn apply(
    store: &CheckpointStore,
    workspace: &Path,
    files: &[Held],
    dry_run: bool,
) -> Vec<Restored> {
    files
        .iter()
        .map(|held| restore(&store.dir, workspace, &held.path, &held.state, dry_run))
        .collect()
}

/// What this rewind cannot put back, as complete sentences.
///
/// Ordered the way the turns ran, because that is how the two per-turn
/// warnings read as a sequence of events. The branch warning and the one about
/// files changed since are one line each for the whole rewind rather than one
/// per turn: each is a fact about where the files are being written, not about
/// any turn, and repeating it per turn would bury the two that are.
fn warnings(log: &ReadLog, workspace: &Path, first: u32, undoing: &[ReadTurn]) -> Vec<String> {
    let mut warnings = Vec::new();

    for (offset, entry) in undoing.iter().enumerate() {
        let number = first + offset as u32;
        if entry.moved_git {
            warnings.push(format!(
                "Turn {number} moved git's own state. Its files come back; HEAD and the \
                 index stay where the command left them, so the result will match neither \
                 commit. `git reflog` is the way back to where HEAD was."
            ));
        }
        if let Some(sha) = log.commit_for(number) {
            warnings.push(format!(
                "Turn {number} was committed as {sha}. Undoing it leaves that commit in \
                 place, so the tree will no longer match it — `git revert {sha}` undoes it \
                 as a new commit, `git reset` moves the branch off it."
            ));
        }
    }

    // Distinct, and only the ones that disagree with the workspace: a
    // conversation that never left its branch has nothing to warn about, and
    // one that moved back and forth should say each name once.
    let now = crate::sweep::branch(workspace);
    let mut elsewhere: Vec<&str> = Vec::new();
    for entry in undoing {
        if let Some(branch) = entry.branch.as_deref() {
            if Some(branch) != now.as_deref() && !elsewhere.contains(&branch) {
                elsewhere.push(branch);
            }
        }
    }
    if !elsewhere.is_empty() {
        let ran_on = joined(&elsewhere);
        warnings.push(match now.as_deref() {
            Some(now) => format!(
                "These turns ran on {ran_on}, and the workspace is on {now}. Their \
                 pre-images came out of a tree that is no longer checked out, so a rewind \
                 writes them over {now} as it stands."
            ),
            // Detached, or the repository is gone. Naming what it is not is
            // more useful than naming what it is, which is a bare sha at best.
            None => format!(
                "These turns ran on {ran_on}, and that branch is not checked out now. \
                 Their pre-images came out of a different tree than the one a rewind \
                 would write them into."
            ),
        });
    }

    let edited = changed_since(workspace, undoing);
    if !edited.is_empty() {
        warnings.push(changed_since_warning(&edited));
    }

    warnings
}

/// The files a rewind would write over a change nobody recorded: what's there
/// now, or what the next turn found, isn't what the turn before it left.
///
/// A file the turn left that a hand edit has since changed, in the canvas or
/// in any editor, isn't in the log at all. The rewind puts back the pre-image
/// over it, and the edit is gone with nothing to bring it back. Checked for
/// every turn being undone that left a mark, against the next undone turn to
/// touch the same file or, for the last one, the disk. A turn written before
/// marks existed has none, and says nothing.
fn changed_since<'a>(workspace: &Path, undoing: &'a [ReadTurn]) -> Vec<&'a str> {
    use std::collections::HashMap;

    // Per turn, so a long run of turns over thousands of files is a lookup per
    // file rather than a scan. Collected in order, so a later mark wins.
    let left: Vec<HashMap<&str, &Mark>> = undoing
        .iter()
        .map(|turn| {
            turn.left
                .iter()
                .map(|left| (left.path.as_str(), &left.mark))
                .collect()
        })
        .collect();
    let before: Vec<HashMap<&str, &State>> = undoing
        .iter()
        .map(|turn| {
            turn.changes
                .iter()
                .map(|(path, state)| (path.as_str(), state))
                .collect()
        })
        .collect();

    let mut edited: Vec<&str> = Vec::new();
    for (index, turn) in undoing.iter().enumerate() {
        for (file, _) in &turn.changes {
            let file = file.as_str();
            let Some(mark) = left[index].get(file) else {
                continue;
            };
            let next = before[index + 1..]
                .iter()
                .find_map(|later| later.get(file).copied());
            let after = match next {
                Some(state) => match Mark::of_state(state) {
                    Some(mark) => mark,
                    None => continue,
                },
                None => Mark::now(workspace, file),
            };
            if mark.differs(&after) && !edited.contains(&file) {
                edited.push(file);
            }
        }
    }
    edited.sort_unstable();
    edited
}

/// How many changed files a warning names before it counts the rest.
const CHANGED_NAMED: usize = 5;

fn changed_since_warning(files: &[&str]) -> String {
    let named = if files.len() > CHANGED_NAMED {
        let more = format!("{} more files", files.len() - CHANGED_NAMED + 1);
        let mut shown: Vec<&str> = files[..CHANGED_NAMED - 1].to_vec();
        shown.push(&more);
        joined(&shown)
    } else {
        joined(files)
    };
    let (was, them, change) = match files.len() {
        1 => ("was", "it", "that change"),
        _ => ("were", "them", "those changes"),
    };
    format!(
        "{named} {was} changed after the turn that wrote {them} ended: by hand, in the \
         canvas or another editor, or by another program. Rewinding writes the older \
         version over {change}, so copy {them} somewhere first if you want to keep {them}."
    )
}

/// `a`, `a and b`, `a, b, and c` — for a warning that is read as a sentence.
fn joined(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first, last] => format!("{first} and {last}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// Refuses a write to a conversation whose files are set aside, naming the
/// branch that has the workspace and the way back to this one.
///
/// `would` finishes the sentence "while that branch has the workspace, …":
/// what the refused write would have done to the other branch's files.
pub fn set_aside(session_id: &str, other: &str, would: &str) -> String {
    format!(
        "this conversation's files are set aside while another branch of it ({other}) has the \
         workspace, so {would}. Switch to this conversation first: Switch in the app, or \
         `taurus fork --switch --id {session_id}`."
    )
}

/// Turns a 1-based turn number into an index, or says why it is not one.
///
/// Shared so that asking to *see* turn 9 of a five-turn session and asking to
/// *rewind* to it fail with the same sentence. Two spellings of one refusal is
/// how a user concludes the two features disagree about what exists.
fn check_turn(session_id: &str, turn: u32, len: usize) -> Result<usize, String> {
    if turn == 0 || turn as usize > len {
        return Err(format!(
            "session '{session_id}' has {len} checkpointed turn{}; {turn} is not one of them",
            if len == 1 { "" } else { "s" }
        ));
    }
    Ok(turn as usize - 1)
}

/// What a file holds right now, for the after-side of the last turn to touch it.
///
/// Deliberately not [`read_state`], whose `Opaque` reasons are written in the
/// past tense because it always describes a capture. Here the read is happening
/// now, and a reason that says "when it was recorded" would point the user at
/// the wrong moment to go looking.
fn state_now(workspace: &Path, file: &str) -> State {
    let path = match crate::path_guard::resolve(workspace, file) {
        Ok(path) => path,
        Err(e) => {
            return State::Opaque {
                reason: e.to_string(),
            }
        }
    };
    match std::fs::read_to_string(&path) {
        Ok(content) => State::Text { content },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::Absent,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => State::Opaque {
            reason: "is not text, so there is nothing to diff against".into(),
        },
        Err(e) => State::Opaque {
            reason: format!("cannot be read now ({e})"),
        },
    }
}

/// Pairs two states into something the drawer can draw.
fn describe(file: &str, before: &State, after: &State) -> TurnChange {
    /// `Ok(None)` for a file that was not there, which is a side of the diff
    /// rather than a failure to produce one.
    fn text(state: &State) -> Result<Option<&str>, String> {
        match state {
            State::Absent => Ok(None),
            State::Text { content } => Ok(Some(content.as_str())),
            State::Clone { len, .. } => Err(format!(
                "was {} and too large or not text to show as a diff, but a rewind puts it back",
                crate::clones::size(*len)
            )),
            State::Opaque { reason } => Err(reason.clone()),
        }
    }

    match (text(before), text(after)) {
        (Ok(before), Ok(after)) => TurnChange::Diff {
            diff: crate::diff::of_change(file.to_string(), before, after),
        },
        // Either side missing costs the whole diff — half of one would show a
        // file being created out of nothing or emptied to nothing, neither of
        // which happened.
        (Err(reason), _) | (Ok(_), Err(reason)) => TurnChange::Opaque {
            path: file.to_string(),
            reason,
        },
    }
}

/// Applies one pre-image, re-validating the path against the workspace.
///
/// The log is a file on disk like any other, and a rewind writes wherever it
/// says. Resolving through the same guard the tools use means a hand-edited or
/// corrupted log cannot reach outside the workspace it belongs to.
///
/// The folder is resolved, and the name is put back on unresolved. What a
/// rewind puts back is the entry itself, and a link the turn left there is
/// part of what it changed: resolved through, a link to another file had that
/// file overwritten and the link kept, and one out of the workspace was
/// refused and kept.
fn restore(store: &Path, workspace: &Path, file: &str, state: &State, dry_run: bool) -> Restored {
    let skipped = |reason: String| Restored::Skipped {
        path: file.to_string(),
        reason,
    };
    let raw = Path::new(file);
    let Some(name) = raw.file_name() else {
        return skipped(format!("{file} doesn't name a file"));
    };
    let folder = raw
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| ".".to_string(), |p| p.to_string_lossy().into_owned());
    let path = match crate::path_guard::resolve(workspace, &folder) {
        Ok(folder) => folder.join(name),
        Err(e) => return skipped(e.to_string()),
    };

    let outcome = match state {
        // The reason is already a complete phrase; the file it belongs to is
        // carried alongside it, so wrapping it here would say the name twice.
        State::Opaque { reason } => {
            return Restored::Skipped {
                path: file.to_string(),
                reason: reason.clone(),
            }
        }
        // Asked of the entry, not through it: a link the turn made whose
        // target is gone `exists()` as nothing, and would be left behind.
        State::Absent => match std::fs::symlink_metadata(&path) {
            Ok(_) if !dry_run => std::fs::remove_file(&path),
            _ => Ok(()),
        },
        State::Clone { blob, .. } => match crate::clones::blob_path(store, blob) {
            None => {
                return Restored::Skipped {
                    path: file.to_string(),
                    reason: format!("names a kept copy outside the checkpoint folder ({blob})"),
                }
            }
            // A plan has to say now that the copy is gone, not after the button.
            Some(kept) if dry_run => match kept.is_file() {
                true => Ok(()),
                false => Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("its kept copy is gone from {}", store.display()),
                )),
            },
            Some(kept) => crate::clones::restore(&kept, &path),
        },
        State::Text { content } => {
            if dry_run {
                Ok(())
            } else {
                // A link the turn put where the file was goes first. Written
                // through, the pre-image would land wherever the link points,
                // outside the workspace as easily as in it.
                let unlinked = match std::fs::symlink_metadata(&path) {
                    Ok(meta) if meta.file_type().is_symlink() => std::fs::remove_file(&path),
                    _ => Ok(()),
                };
                // A turn can have created the directory too, so a plain write
                // to a path whose parent is gone would fail.
                unlinked.and_then(|()| match path.parent() {
                    Some(parent) => std::fs::create_dir_all(parent)
                        .and_then(|()| std::fs::write(&path, content)),
                    None => std::fs::write(&path, content),
                })
            }
        }
    };

    match outcome {
        Err(e) => Restored::Skipped {
            path: file.to_string(),
            reason: e.to_string(),
        },
        Ok(()) => match state {
            State::Absent => Restored::Deleted {
                path: file.to_string(),
            },
            _ => Restored::Reverted {
                path: file.to_string(),
            },
        },
    }
}

/// One turn as read back off disk.
///
/// `S` is what is kept of each file's pre-image: the [`State`] itself, for
/// anything that restores or diffs, or nothing, for a listing. See
/// [`Preimage`].
struct ReadTurn<S = State> {
    prompt: String,
    at: u64,
    changes: Vec<(String, S)>,
    branch: Option<String>,
    moved_git: bool,
    id: Option<String>,
    /// What the turn left, in the order it was written down, so a later mark
    /// for a path overrides an earlier one. See [`Record::Left`].
    left: Vec<Left>,
}

/// A whole log as read back off disk.
///
/// Commits sit beside the turns rather than inside them because that is how
/// they are written: a commit record lands at the end of the log naming a turn
/// that closed long before it. Resolving it into the turn happens here, once,
/// so nothing downstream has to know that.
struct ReadLog<S = State> {
    turns: Vec<ReadTurn<S>>,
    commits: Vec<(u32, String)>,
    /// Whom this conversation's files are set aside for, when they are. See
    /// [`Record::SetAside`].
    away: Option<String>,
}

/// The first bytes of a `before` line, as [`append`] writes one. See
/// [`HEADER_PREFIX`] for why a line can be told apart by these.
const BEFORE_PREFIX: &[u8] = br#"{"type":"before""#;

/// The first bytes of a set-aside line, as [`append`] writes one.
const SET_ASIDE_PREFIX: &[u8] = br#"{"type":"set_aside""#;

/// Whom a set-aside line was written for, without reading the files it holds.
/// `None` for a line in any other shape, which is then read in full.
fn away_up_front(line: &[u8]) -> Option<String> {
    if !line.ends_with(b"\n") {
        return None;
    }
    let rest = line
        .strip_prefix(SET_ASIDE_PREFIX)?
        .strip_prefix(br#","for":"#)?;
    serde_json::Deserializer::from_slice(rest)
        .into_iter::<String>()
        .next()?
        .ok()
}

/// What a read keeps of each `before` line.
///
/// A listing wants a file's name and nothing else, and a `before` line is
/// mostly the file: its whole pre-image, inline. Parsed as a [`Record`], each
/// was copied out in full — twice, since an internally tagged enum is buffered
/// before it is read — only to be dropped, so drawing the Changes pane cost as
/// much as every byte the session had ever changed.
trait Preimage: Sized {
    /// The path and what is kept, from a line that starts as a `before`.
    fn from_line(line: &[u8]) -> Option<(String, Self)>;
    /// What is kept, from a `before` that arrived as a whole record.
    fn from_state(state: State) -> Self;
}

impl Preimage for State {
    fn from_line(line: &[u8]) -> Option<(String, Self)> {
        match serde_json::from_slice::<Record>(line) {
            Ok(Record::Before { path, state }) => Some((path, state)),
            _ => None,
        }
    }

    fn from_state(state: State) -> Self {
        state
    }
}

/// The name only.
impl Preimage for () {
    fn from_line(line: &[u8]) -> Option<(String, Self)> {
        // Anything not in the shape `append` writes — the last line, cut short
        // by a crash, or one written some other way — is read in full like any
        // record, so a listing keeps and drops exactly what a rewind does.
        name_up_front(line)
            .or_else(|| State::from_line(line).map(|(path, _)| path))
            .map(|path| (path, ()))
    }

    fn from_state(_: State) -> Self {}
}

/// The path of a whole `before` line in the shape [`append`] writes.
///
/// That shape puts the path ahead of the pre-image, so the name is decoded
/// where it starts and the rest of the line — the file itself — is never looked
/// at. Parsing the line as a whole, even into a struct that ignores the
/// pre-image, still scans every byte of it to find where it ends. `None` for a
/// line with no newline, which is one a crash cut short.
fn name_up_front(line: &[u8]) -> Option<String> {
    if !line.ends_with(b"\n") {
        return None;
    }
    let rest = line
        .strip_prefix(BEFORE_PREFIX)?
        .strip_prefix(br#","path":"#)?;
    serde_json::Deserializer::from_slice(rest)
        .into_iter::<String>()
        .next()?
        .ok()
}

impl<S> ReadLog<S> {
    /// The commit a turn was kept as.
    ///
    /// Last writer wins: a turn committed, rewound, and committed again has two
    /// records, and the live one is the one written most recently.
    fn commit_for(&self, turn: u32) -> Option<String> {
        self.commits
            .iter()
            .rev()
            .find(|(number, _)| *number == turn)
            .map(|(_, sha)| sha.clone())
    }
}

/// Rebuilds a log's turns, assigning numbers from their order.
///
/// A trailing line that will not parse is dropped rather than failing the
/// read: it is the turn that was in flight when the process died, and refusing
/// the file would lose every earlier checkpoint over it.
fn read_log<S: Preimage>(path: &Path) -> Result<ReadLog<S>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        // No log is not an error: it is a session that never changed a file.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadLog {
                turns: Vec::new(),
                commits: Vec::new(),
                away: None,
            })
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };

    let mut turns: Vec<ReadTurn<S>> = Vec::new();
    let mut commits: Vec<(u32, String)> = Vec::new();
    let mut away: Option<String> = None;
    let mut header_seen = false;

    // Bytes rather than `lines()`: one buffer for every line instead of a new
    // string each, no check that a pre-image is UTF-8 before it is known to be
    // wanted, and a line that is not UTF-8 skipped like any other unreadable
    // line rather than ending the read there.
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        // A set-aside carries every file it kept, which a read of turns has
        // no use for: only whom the files were set aside *for* is taken.
        if line.starts_with(SET_ASIDE_PREFIX) {
            if let Some(for_session) = away_up_front(&line) {
                away = Some(for_session);
                continue;
            }
        }
        if line.starts_with(BEFORE_PREFIX) {
            match S::from_line(&line) {
                // A `before` with no open turn is a torn log; there is nothing
                // to attach it to, and inventing a turn for it would produce a
                // checkpoint the user never made.
                Some((path, kept)) => {
                    if let Some(turn) = turns.last_mut() {
                        turn.changes.push((path, kept));
                    }
                }
                None => tracing::debug!("skipping an unreadable checkpoint line"),
            }
            continue;
        }
        match serde_json::from_slice::<Record>(&line) {
            Ok(Record::Header(header)) => {
                if header.version > NEWEST_FORMAT {
                    return Err(format!(
                        "{} was written by a newer version of Taurus (format {} > \
                         {NEWEST_FORMAT}); refusing to restore from it",
                        path.display(),
                        header.version
                    ));
                }
                header_seen = true;
            }
            Ok(Record::Turn {
                prompt,
                at,
                branch,
                id,
            }) => turns.push(ReadTurn {
                prompt,
                at,
                changes: Vec::new(),
                branch,
                moved_git: false,
                id,
                left: Vec::new(),
            }),
            // Written some other way than `append` writes it, so not caught by
            // its first bytes above. The same rule applies.
            Ok(Record::Before { path, state }) => {
                if let Some(turn) = turns.last_mut() {
                    turn.changes.push((path, S::from_state(state)));
                }
            }
            // Same rule, same reason: it belongs to the turn it follows, and a
            // torn log with no turn to follow has nothing to say it about.
            Ok(Record::MovedGit) => {
                if let Some(turn) = turns.last_mut() {
                    turn.moved_git = true;
                }
            }
            Ok(Record::Left { files }) => {
                if let Some(turn) = turns.last_mut() {
                    turn.left.extend(files);
                }
            }
            // Position-independent, so it is collected wherever it lands and
            // matched to its turn by number afterwards.
            Ok(Record::Committed { turn, sha }) => commits.push((turn, sha)),
            // Reached only for a set-aside written some other way than
            // `append` writes it; the usual shape is caught by its prefix.
            Ok(Record::SetAside { for_session, .. }) => away = Some(for_session),
            Ok(Record::Entered { .. }) => away = None,
            Err(e) => {
                tracing::debug!(error = %e, "skipping an unreadable checkpoint line");
            }
        }
    }

    // A missing header is a damaged log, not a suspicious one, so it costs a
    // warning rather than the file. The version guard above only ever applied
    // to logs that *have* a header — a newer Taurus writes one too — so
    // refusing a header-less file protects nothing, while every turn in it is
    // sitting right there, already parsed as the current format.
    if !header_seen && !turns.is_empty() {
        tracing::warn!(
            path = %path.display(),
            "checkpoint log has no header; reading it as the current format"
        );
    }
    Ok(ReadLog {
        turns,
        commits,
        away,
    })
}

#[derive(Default)]
struct TurnState {
    /// Paths already captured this turn. The first capture is the pre-image;
    /// later ones would record what an earlier call in the same turn wrote.
    seen: HashSet<PathBuf>,
    /// Paths this recorder was asked about, whether or not it took their
    /// pre-image: what [`TurnRecorder::record_left`] marks. Not `seen`, which a
    /// turn carried on by [`CheckpointStore::begin_turn_under`] starts with
    /// every path the turn recorded earlier. Marking those again would take a
    /// hand edit made since as what the turn left, and hide it.
    touched: HashSet<PathBuf>,
    opened: bool,
    /// Set after a write fails, so one broken log does not narrate every call.
    disabled: bool,
    /// Whether this turn has already said it moved git. Several commands in
    /// one turn can each move it, and the warning reads the same once as
    /// three times.
    moved_git: bool,
    /// The conversation turn this is. See [`TurnRecorder::name`].
    id: Option<String>,
}

/// The open turn that tools record into.
///
/// Shared by clone through [`crate::ToolContext`], so a sub-agent records into
/// the turn that spawned it rather than one of its own.
pub struct TurnRecorder {
    /// `None` for a session id that cannot be a filename.
    path: Option<PathBuf>,
    session: String,
    workspace: PathBuf,
    prompt: String,
    /// The branch the turn began on, written into its `Turn` record.
    branch: Option<String>,
    state: Mutex<TurnState>,
    /// The store's folder, where kept clones go.
    store: PathBuf,
    clone_limit: u64,
    /// Asked for the first time a file needs one. See [`Self::cloner`].
    cloner: std::sync::OnceLock<Option<Arc<crate::clones::Cloner>>>,
}

impl TurnRecorder {
    /// Names the conversation turn this is, for its `Turn` record.
    ///
    /// The first name wins. A delegate records into its parent's turn and runs
    /// a turn of its own, and the one being recorded is the parent's, which
    /// names it before any tool runs.
    pub async fn name(&self, id: &str) {
        let mut state = self.state.lock().await;
        if state.id.is_none() {
            state.id = Some(id.to_string());
        }
    }

    /// How many distinct files this turn has recorded a pre-image for.
    ///
    /// The authority on "did this turn change anything", because it counts what
    /// was actually captured rather than what a tool was asked to do — a denied
    /// call, a failed write, and a command that touched nothing all leave it
    /// where it was.
    pub async fn changed_count(&self) -> usize {
        self.state.lock().await.seen.len()
    }

    /// The same set, as the workspace-relative strings a listing shows.
    ///
    /// Sorted rather than in capture order: this is read repeatedly during a
    /// turn to redraw a list, and ordering it by when each file happened to be
    /// touched would reshuffle the rows under whoever is reading them.
    ///
    /// Rendered through [`crate::path_guard::display`], the same call
    /// [`Self::record`] writes the log with, so a path reported here and the
    /// one a rewind later names are the same string.
    pub async fn changed_paths(&self) -> Vec<String> {
        let state = self.state.lock().await;
        let mut paths: Vec<String> = state
            .seen
            .iter()
            .map(|path| crate::path_guard::display(&self.workspace, path))
            .collect();
        paths.sort();
        paths
    }

    /// Records that this turn moved `HEAD` or the ref it names.
    ///
    /// Only ever called by [`crate::sweep`], and only when the same pass also
    /// recorded a file — a `git commit` that left the working tree alone gives
    /// a rewind nothing to be wrong about. That ordering is what lets this skip
    /// a turn that is not open: with no pre-image recorded there is nothing to
    /// undo, and a record written here would attach itself to whichever turn
    /// last opened the log.
    pub async fn moved_git(&self) {
        let Some(log) = self.path.clone() else {
            return;
        };
        let mut state = self.state.lock().await;
        if state.disabled || !state.opened || state.moved_git {
            return;
        }
        state.moved_git = true;
        if !append(&log, &Record::MovedGit) {
            state.disabled = true;
        }
    }

    /// Writes down what each file this turn recorded holds now, as the turn
    /// ends. See [`Record::Left`].
    ///
    /// Called by the agent loop once a turn's background work has stopped,
    /// and again by anything that carries a turn on afterwards. A turn that
    /// recorded nothing writes nothing. Under the turn's lock, so the record
    /// lands after the last pre-image the turn took and before any it takes
    /// next.
    pub async fn record_left(&self) {
        let Some(log) = self.path.clone() else {
            return;
        };
        let mut state = self.state.lock().await;
        if state.disabled || !state.opened || state.touched.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = state.touched.iter().cloned().collect();
        let workspace = self.workspace.clone();
        let landed = tokio::task::spawn_blocking(move || {
            let mut files: Vec<Left> = paths
                .iter()
                .map(|path| Left {
                    path: crate::path_guard::display(&workspace, path),
                    mark: Mark::of(path),
                })
                .collect();
            files.sort_by(|a, b| a.path.cmp(&b.path));
            append(&log, &Record::Left { files })
        })
        .await
        .unwrap_or(false);
        if !landed {
            state.disabled = true;
        }
    }

    /// Records what `path` holds right now, the first time this turn asks.
    ///
    /// For a tool that named the file before touching it, which is the only
    /// moment its previous contents are still on disk to be read.
    pub async fn capture(&self, path: &Path) {
        self.record(path, None).await;
    }

    /// Records a pre-image the caller is already holding.
    ///
    /// For [`crate::sweep`], which learns that a file changed only after the
    /// command that changed it has finished — by which time reading the path
    /// would capture the new contents as though they were the old ones. The
    /// bytes it passes here were read before the command ran.
    pub async fn capture_state(&self, path: &Path, before: State) {
        self.record(path, Some(before)).await;
    }

    /// Records many pre-images the caller is already holding, in one write.
    ///
    /// What [`crate::sweep`] hands over after a command: every file it changed,
    /// which after a formatter or a code generator is thousands. Recorded one at
    /// a time, each was a directory check, an open, a permission check, a write
    /// and a close, made on the async runtime under this turn's lock. Here the
    /// log is opened once and written through one buffer, on a blocking thread.
    ///
    /// The rules are the ones [`Self::record`] keeps: a path this turn already
    /// recorded keeps its earlier, older pre-image; the turn's header goes down
    /// with its first file; and a write that fails turns recording off for the
    /// rest of the turn rather than failing the command.
    ///
    /// Returns how many staged clones could not be kept — past the store's
    /// limit, or a clone that failed — which the caller reports alongside the
    /// files that were never restorable.
    pub(crate) async fn capture_many(&self, held: Vec<(PathBuf, Taken)>) -> usize {
        let Some(log) = self.path.clone() else {
            return 0;
        };

        let mut state = self.state.lock().await;
        if state.disabled {
            return 0;
        }
        let fresh: Vec<(String, Taken)> = held
            .into_iter()
            .filter(|(path, _)| {
                state.touched.insert(path.clone());
                state.seen.insert(path.clone())
            })
            .map(|(path, before)| (crate::path_guard::display(&self.workspace, &path), before))
            .collect();
        if fresh.is_empty() {
            return 0;
        }

        // Kept only now, after the first-capture-wins filter above, so a file
        // an earlier tool already recorded leaves no orphaned blob behind.
        let cloner = self.cloner().await;
        let session = self.session.clone();
        let (fresh, refused) = tokio::task::spawn_blocking(move || {
            let mut refused = 0;
            let records: Vec<Record> = fresh
                .into_iter()
                .map(|(path, before)| {
                    let state = match before {
                        Taken::State(state) => state,
                        Taken::Staged(staged) => {
                            let kept = match &cloner {
                                Some(cloner) => cloner.keep(staged.path(), staged.len(), &session),
                                None => State::Opaque {
                                    reason: "could not be kept when it was recorded".into(),
                                },
                            };
                            if matches!(kept, State::Opaque { .. }) {
                                refused += 1;
                            }
                            kept
                        }
                    };
                    Record::Before { path, state }
                })
                .collect();
            (records, refused)
        })
        .await
        .unwrap_or_default();
        if fresh.is_empty() {
            return refused;
        }

        let opening = !state.opened;
        let mut records = Vec::with_capacity(fresh.len() + 1);
        if opening {
            records.push(Record::Turn {
                prompt: self.prompt.clone(),
                at: now(),
                branch: self.branch.clone(),
                id: state.id.clone(),
            });
        }
        records.extend(fresh);

        let (session, workspace) = (self.session.clone(), self.workspace.clone());
        let landed = tokio::task::spawn_blocking(move || {
            // Asked of the file rather than assumed, for the reason `record`
            // gives where it does the same.
            (!opening || ensure_header(&log, &session, &workspace)) && append_all(&log, &records)
        })
        .await
        .unwrap_or(false);
        if landed {
            state.opened = true;
        } else {
            state.disabled = true;
        }
        refused
    }

    /// What clones this turn's files into its store, or `None` where cloning
    /// can't work. See [`crate::clones`].
    ///
    /// Asked the first time a file needs one, off the runtime: the first ask in
    /// a process tries a clone on the store's filesystem.
    pub(crate) async fn cloner(&self) -> Option<Arc<crate::clones::Cloner>> {
        if let Some(cloner) = self.cloner.get() {
            return cloner.clone();
        }
        let (store, workspace, limit, usable) = (
            self.store.clone(),
            self.workspace.clone(),
            self.clone_limit,
            self.path.is_some(),
        );
        let made =
            tokio::task::spawn_blocking(move || make_cloner(&store, &workspace, limit, usable))
                .await
                .ok()
                .flatten();
        self.cloner.get_or_init(|| made).clone()
    }

    /// The same, for a caller already off the runtime.
    pub(crate) fn cloner_blocking(&self) -> Option<Arc<crate::clones::Cloner>> {
        self.cloner
            .get_or_init(|| {
                make_cloner(
                    &self.store,
                    &self.workspace,
                    self.clone_limit,
                    self.path.is_some(),
                )
            })
            .clone()
    }

    /// The one path into the log.
    ///
    /// Failing to write a checkpoint never fails the tool call. Persistence is
    /// a side effect of work the user asked for, and a full disk has to cost
    /// them the undo, not the edit — the same bargain the session transcript
    /// makes. It is logged once and then goes quiet.
    async fn record(&self, path: &Path, held: Option<State>) {
        let Some(log) = self.path.clone() else {
            return;
        };

        let mut state = self.state.lock().await;
        state.touched.insert(path.to_path_buf());
        if state.disabled || !state.seen.insert(path.to_path_buf()) {
            return;
        }

        let relative = crate::path_guard::display(&self.workspace, path);
        let opening = !state.opened;
        let header = opening.then(|| Record::Turn {
            prompt: self.prompt.clone(),
            at: now(),
            branch: self.branch.clone(),
            id: state.id.clone(),
        });

        // Off the runtime, like `capture_many`: the read is the whole file and
        // the append is an open, a permission check, a write and a close, and
        // every `write_file` and `edit_file` in a turn waits on this lock.
        let (target, session, workspace) = (
            path.to_path_buf(),
            self.session.clone(),
            self.workspace.clone(),
        );
        let cloner = match held {
            Some(_) => None,
            None => self.cloner().await,
        };
        let landed = tokio::task::spawn_blocking(move || {
            // First capture wins, and a held pre-image is by definition older
            // than anything a read here could produce, so it is preferred when
            // present.
            let before = held.unwrap_or_else(|| capture_now(&target, cloner.as_deref(), &session));

            // The turn's header goes down with its first file, so a log holds
            // only turns that changed something.
            //
            // Asks the file what header it has rather than whether it exists.
            // `append` creates the file before it writes, so a write that fails
            // leaves an empty one behind — and "it exists" would then be true
            // forever, so every later turn skipped the header and left a log
            // that `read_log` could not accept. Checking for the record itself
            // also repairs a log already in that state, on its next turn.
            if opening && !ensure_header(&log, &session, &workspace) {
                return (false, false);
            }
            if let Some(header) = &header {
                if !append(&log, header) {
                    return (false, false);
                }
            }
            let recorded = append(
                &log,
                &Record::Before {
                    path: relative,
                    state: before,
                },
            );
            (true, recorded)
        })
        .await
        .unwrap_or((false, false));

        match landed {
            (true, recorded) => {
                state.opened = true;
                state.disabled = !recorded;
            }
            (false, _) => state.disabled = true,
        }
    }
}

fn make_cloner(
    store: &Path,
    workspace: &Path,
    limit: u64,
    usable: bool,
) -> Option<Arc<crate::clones::Cloner>> {
    (usable && limit > 0)
        .then(|| crate::clones::Cloner::new(store, workspace, limit))
        .flatten()
}

/// A pre-image as the sweep hands it over: what goes in the log, or a staged
/// clone still to be kept. See [`crate::clones`].
pub(crate) enum Taken {
    State(State),
    Staged(Arc<crate::clones::Staged>),
}

/// What a tool that named its file is about to overwrite, read now.
///
/// Text under the size a sweep holds goes inline, as it always has. A larger
/// file, or one that isn't text, is cloned straight into the conversation's
/// blobs where a clone can be made, rather than read into memory whole.
fn capture_now(target: &Path, cloner: Option<&crate::clones::Cloner>, session: &str) -> State {
    let Some(cloner) = cloner else {
        return read_state(target);
    };
    let len = match std::fs::symlink_metadata(target) {
        Ok(meta) if meta.is_file() => meta.len(),
        _ => return read_state(target),
    };
    if len > crate::sweep::MAX_FILE_BYTES {
        return cloner.keep(target, len, session);
    }
    match read_state(target) {
        State::Opaque { .. } => cloner.keep(target, len, session),
        state => state,
    }
}

/// The first bytes of a header line, as [`append`] writes one.
///
/// Every record goes through `serde_json`, which writes an internally tagged
/// enum's tag first — so a header line starts with exactly this, and a
/// `before` line, which carries the whole pre-image of a file, starts with
/// something else and can be passed over without being parsed.
const HEADER_PREFIX: &[u8] = br#"{"type":"header""#;

/// Whether a log carries a header at the current format. See [`has_header_at`].
#[cfg(test)]
fn has_current_header(path: &Path) -> bool {
    has_header_at(path, FORMAT_VERSION)
}

/// Whether a log carries a header at `version` or newer.
///
/// Reads past line one when it has to, because a log repaired after a failed
/// first write carries its header after the turns it was missing from, and a
/// log upgraded in place carries an older header first. But it stops at the
/// first current header, which is ordinarily line one, and it parses header
/// lines only. This runs before the first write of every turn that changes a
/// file, and parsing every pre-image in the log to learn that it was not a
/// header made that wait grow with the length of the session.
fn has_header_at(path: &Path, version: u32) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {}
        }
        if !line.starts_with(HEADER_PREFIX) {
            continue;
        }
        if let Ok(Record::Header(header)) = serde_json::from_slice::<Record>(&line) {
            if header.version >= version {
                return true;
            }
        }
    }
}

/// Gives a log a header at the current format if it does not have one.
///
/// Covers two cases with one check. A log that has never been written needs its
/// first header; a log written by an older Taurus needs a second one, because
/// it is about to gain a record that older build would skip rather than
/// understand, and [`read_log`]'s version guard is the only thing that can stop
/// it. Appending rather than rewriting keeps the file append-only, and
/// [`has_header_at`] looks past an older header to find the current one.
///
/// Returns whether the log is safe to append to.
fn ensure_header(path: &Path, session: &str, workspace: &Path) -> bool {
    ensure_header_at(path, session, workspace, FORMAT_VERSION)
}

/// [`ensure_header`], for a record that needs at least `version`.
fn ensure_header_at(path: &Path, session: &str, workspace: &Path, version: u32) -> bool {
    if has_header_at(path, version) {
        return true;
    }
    append(
        path,
        &Record::Header(Header {
            version,
            session: session.to_string(),
            workspace: workspace.display().to_string(),
        }),
    )
}

/// Appends one record. Returns whether it landed.
fn append(path: &Path, record: &Record) -> bool {
    append_all(path, std::slice::from_ref(record))
}

/// Appends records in order through one open file and one buffer. Returns
/// whether every one of them landed.
///
/// One open for the lot rather than one each: the sweep can hand over
/// thousands, and each open is a directory check, a permission check and a
/// close besides the write.
fn append_all(path: &Path, records: &[Record]) -> bool {
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Read as well as append: a lock needs a handle opened for one or the
        // other on every platform, and the tail check reads through it.
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)?;
        restrict(&file);
        // Held for the batch. The turn's own appends are serialised by its
        // state lock, but `record_commit`, `set_aside` and `mark_entered`
        // write outside it, and the CLI can write the same log as the app:
        // two writers interleaving partial lines lost both records on load.
        // Best effort, as the transcript's is: a file system that can't lock
        // still gets the write. Unix only: there the lock is advisory and a
        // reader never notices it, but on Windows it is mandatory, and a read
        // of the log mid-batch failed partway and was taken as its end.
        #[cfg(unix)]
        if let Err(error) = file.lock() {
            tracing::debug!(path = %path.display(), %error, "could not lock a checkpoint log");
        }
        // A line a crash or a full disk cut short would otherwise have the
        // next record glued onto it, and the reader drops the pair: a turn's
        // pre-images could then be read as the previous turn's.
        let mut record_bytes = Vec::new();
        if ends_mid_line(&mut file) {
            record_bytes.push(b'\n');
        }
        // One write per record, each a whole line, rather than a buffer
        // flushed whenever it filled: a 1 MB pre-image went out as a hundred
        // writes with a line boundary nowhere among them.
        for record in records {
            serde_json::to_writer(&mut record_bytes, record)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            record_bytes.push(b'\n');
            file.write_all(&record_bytes)?;
            record_bytes.clear();
        }
        Ok(())
    };

    match write() {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "could not write a checkpoint; this turn will not be rewindable"
            );
            false
        }
    }
}

/// Whether the file's last byte is something other than a newline.
fn ends_mid_line(file: &mut std::fs::File) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut last = [0u8];
    file.seek(SeekFrom::End(-1)).is_ok() && file.read_exact(&mut last).is_ok() && last[0] != b'\n'
}

/// Narrows a log to its owner, if it is readable by anyone else.
///
/// These files hold the contents of whatever a turn changed, and since
/// [`crate::sweep`] began covering files an ignore rule excludes by name, that
/// includes `.env`. A file kept out of version control on purpose must not
/// become world-readable by being made recoverable.
///
/// Applied on every append rather than only at creation, so a log written
/// before this existed is narrowed the next time it is touched. The check is
/// what keeps that to one `chmod` per file rather than one per record.
#[cfg(unix)]
fn restrict(file: &std::fs::File) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = file.metadata() else {
        return;
    };
    let mut permissions = metadata.permissions();
    if permissions.mode() & 0o077 == 0 {
        return;
    }
    permissions.set_mode(0o600);
    // Best-effort: a log that could not be narrowed is still a log worth
    // writing, and failing the append would cost the undo as well.
    let _ = file.set_permissions(permissions);
}

/// Windows has no comparable mode to set; the file inherits the directory's
/// ACL, and `~/.taurus` is under the user's own profile.
#[cfg(not(unix))]
fn restrict(_file: &std::fs::File) {}

fn shorten(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > LABEL_MAX_CHARS {
        format!(
            "{}…",
            line.chars().take(LABEL_MAX_CHARS - 1).collect::<String>()
        )
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_append_after_a_torn_line_starts_a_line_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.jsonl");
        // A record a crash cut short.
        std::fs::write(&log, b"{\"kind\":\"turn\",\"prom").unwrap();
        let record = Record::Turn {
            prompt: "next".into(),
            at: 1,
            branch: None,
            id: None,
        };
        assert!(append_all(&log, &[record]));
        let text = std::fs::read_to_string(&log).unwrap();
        let last = text.lines().last().unwrap();
        assert!(
            matches!(serde_json::from_str::<Record>(last), Ok(Record::Turn { prompt, .. }) if prompt == "next"),
            "{text}"
        );
        assert!(text.ends_with('\n'));
    }
    use tempfile::TempDir;

    /// A store and a workspace, both temporary.
    ///
    /// The root is canonicalized because that is what a real capture receives:
    /// tools resolve through [`crate::path_guard`] first. On macOS the temp
    /// directory lives behind `/var -> /private/var`, so skipping this would
    /// record absolute paths and quietly stop testing the relative ones.
    struct Fixture {
        store: CheckpointStore,
        root: PathBuf,
        logs: TempDir,
        _workspace: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let logs = TempDir::new().unwrap();
            let workspace = TempDir::new().unwrap();
            Self {
                store: CheckpointStore::new(logs.path()),
                root: workspace.path().canonicalize().unwrap(),
                logs,
                _workspace: workspace,
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }

        fn log(&self, session: &str) -> PathBuf {
            self.logs.path().join(format!("{session}.jsonl"))
        }
    }

    impl Fixture {
        /// A repository, as far as anything here reads one: `HEAD` naming a
        /// branch. The same shape the sweep's fixture builds, and for the same
        /// reason — nothing in this crate shells out to git, so a branch is a
        /// line in a file.
        fn on_branch(&self, name: &str) {
            let head = self.root.join(".git/HEAD");
            std::fs::create_dir_all(head.parent().unwrap()).unwrap();
            std::fs::write(head, format!("ref: refs/heads/{name}\n")).unwrap();
        }

        /// A turn that changes one file, which is enough to be rewindable.
        async fn turn(&self, prompt: &str, content: &str) -> Arc<TurnRecorder> {
            let file = self.path("a.txt");
            let recorder = self.store.begin_turn("s1", &self.root, prompt);
            recorder.capture(&file).await;
            std::fs::write(&file, content).unwrap();
            recorder
        }

        fn rewind_plan(&self, turn: u32) -> Rewind {
            self.store.rewind("s1", &self.root, turn, true).unwrap()
        }
    }

    #[tokio::test]
    async fn a_turn_that_only_changed_files_warns_about_nothing() {
        // The common case, and the one that decides whether the warnings are
        // worth having: a list that fires on every rewind is one nobody reads.
        let f = Fixture::new();
        f.turn("edit it", "after\n").await;

        assert!(f.rewind_plan(1).warnings.is_empty());
    }

    #[tokio::test]
    async fn a_file_edited_after_its_turn_ended_is_named_before_the_rewind() {
        // The canvas, or any editor, writes nothing to the log. Without the
        // turn's mark the rewind would put the pre-image over this edit
        // without a word.
        let f = Fixture::new();
        f.turn("edit it", "the turn's version\n")
            .await
            .record_left()
            .await;
        std::fs::write(f.path("a.txt"), "typed in the canvas\n").unwrap();

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("a.txt was changed after"),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn a_file_left_as_its_turn_left_it_is_not_warned_about() {
        // A real rewind as well as a plan: the check reads the files, and
        // made after the restore it would be reading the rewind's own writes.
        let f = Fixture::new();
        f.turn("edit it", "the turn's version\n")
            .await
            .record_left()
            .await;

        assert!(f.rewind_plan(1).warnings.is_empty());
        let done = f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert!(done.warnings.is_empty(), "{:?}", done.warnings);
    }

    #[tokio::test]
    async fn a_file_deleted_after_its_turn_ended_is_named_and_still_restored() {
        let f = Fixture::new();
        std::fs::write(f.path("a.txt"), "before\n").unwrap();
        f.turn("edit it", "after\n").await.record_left().await;
        std::fs::remove_file(f.path("a.txt")).unwrap();

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("a.txt was changed"), "{warnings:?}");
        f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.path("a.txt")).unwrap(),
            "before\n"
        );
    }

    #[tokio::test]
    async fn an_edit_between_two_turns_is_named_when_both_are_undone() {
        // The second turn's pre-image is what was there when it started, so
        // an edit made in between is that pre-image, and gone once the first
        // turn's older one is put back.
        let f = Fixture::new();
        f.turn("first", "one\n").await.record_left().await;
        std::fs::write(f.path("a.txt"), "typed in between\n").unwrap();
        f.turn("second", "two\n").await.record_left().await;

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("a.txt"), "{warnings:?}");
        // Undoing only the second turn writes back exactly that edit.
        assert!(f.rewind_plan(2).warnings.is_empty());
    }

    #[tokio::test]
    async fn a_turn_with_no_mark_says_nothing_about_edits() {
        // Every log written before marks existed: there's no telling what the
        // turn left, so nothing is claimed.
        let f = Fixture::new();
        f.turn("edit it", "after\n").await;
        std::fs::write(f.path("a.txt"), "typed\n").unwrap();

        assert!(f.rewind_plan(1).warnings.is_empty());
    }

    #[tokio::test]
    async fn a_turn_carried_on_marks_what_it_wrote_and_not_an_earlier_edit() {
        let f = Fixture::new();
        std::fs::write(f.path("b.txt"), "before the apply").unwrap();
        let turn = f.store.begin_turn("s1", &f.root, "edit a");
        turn.name("t1").await;
        turn.capture(&f.path("a.txt")).await;
        std::fs::write(f.path("a.txt"), "the turn's edit").unwrap();
        turn.record_left().await;
        std::fs::write(f.path("a.txt"), "typed by hand").unwrap();

        // Applied afterwards and filed under the same turn. It writes b.txt
        // only, so a.txt's mark is still the turn's, and the hand edit shows.
        let later = f.store.begin_turn_under("s1", &f.root, "applied", "t1");
        later.capture(&f.path("b.txt")).await;
        std::fs::write(f.path("b.txt"), "applied").unwrap();
        later.record_left().await;

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("a.txt was"), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_large_file_is_marked_by_length_and_time_not_read() {
        let f = Fixture::new();
        let big = "x".repeat(crate::sweep::MAX_FILE_BYTES as usize + 1);
        f.turn("write a big file", &big).await.record_left().await;
        let log = std::fs::read_to_string(f.log("s1")).unwrap();
        assert!(log.contains(r#""mark":"stamp""#));
        assert!(f.rewind_plan(1).warnings.is_empty());

        std::fs::write(f.path("a.txt"), format!("{big}y")).unwrap();
        assert_eq!(f.rewind_plan(1).warnings.len(), 1);
    }

    #[tokio::test]
    async fn a_fork_carries_the_marks_with_its_pre_images() {
        let f = Fixture::new();
        f.turn("first", "one").await.record_left().await;
        f.store.copy_prefix("s1", "fork", 1, &f.root).unwrap();
        std::fs::write(f.path("a.txt"), "typed").unwrap();

        let plan = f.store.rewind("fork", &f.root, 1, true).unwrap();
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
    }

    #[test]
    fn a_long_list_of_changed_files_is_counted_past_the_first_few() {
        let files = ["a", "b", "c", "d", "e", "f", "g"];
        let warning = changed_since_warning(&files);
        assert!(
            warning.starts_with("a, b, c, d, and 3 more files were changed"),
            "{warning}"
        );
        assert!(changed_since_warning(&["a", "b"]).starts_with("a and b were"));
    }

    #[tokio::test]
    async fn a_turn_that_moved_git_says_so_at_the_moment_of_the_rewind() {
        // The sweep already says this when the command runs. The person who
        // needs it is reading a rewind plan, which can be days later.
        let f = Fixture::new();
        let recorder = f.turn("check out another branch", "after\n").await;
        recorder.moved_git().await;

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("Turn 1"), "{warnings:?}");
        assert!(warnings[0].contains("git reflog"), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_turn_that_moved_git_twice_says_it_once() {
        // Several commands in one turn can each move it. The warning reads the
        // same once as three times, and three copies would bury the others.
        let f = Fixture::new();
        let recorder = f.turn("move it about", "after\n").await;
        recorder.moved_git().await;
        recorder.moved_git().await;

        assert_eq!(f.rewind_plan(1).warnings.len(), 1);
    }

    #[tokio::test]
    async fn a_turn_that_recorded_nothing_cannot_claim_to_have_moved_git() {
        // A `git commit` that left the working tree alone gives a rewind
        // nothing to be wrong about. Written down anyway, the record would
        // attach itself to whichever turn last opened the log — turn 1's
        // warning appearing on turn 2's plan.
        let f = Fixture::new();
        f.turn("edit it", "after\n").await;

        let empty = f.store.begin_turn("s1", &f.root, "git commit");
        empty.moved_git().await;

        assert!(f.rewind_plan(1).warnings.is_empty());
        assert_eq!(f.store.turns("s1").unwrap().len(), 1, "no turn was opened");
    }

    #[tokio::test]
    async fn a_committed_turn_says_the_commit_will_be_left_behind() {
        // The two features did not know about each other: rewinding past a
        // committed turn restored the files and left the commit pointing at a
        // tree that no longer exists.
        let f = Fixture::new();
        f.turn("get it right", "after\n").await;
        f.store.record_commit("s1", &f.root, 1, "abc1234");

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("abc1234"), "{warnings:?}");
        assert!(warnings[0].contains("git revert"), "{warnings:?}");
    }

    #[tokio::test]
    async fn only_the_turns_being_undone_are_warned_about() {
        // Rewinding to turn 2 undoes 2 and 3. Turn 1's commit stays exactly
        // where it is, so naming it would be describing something that is not
        // happening.
        let f = Fixture::new();
        f.turn("one", "one\n").await;
        f.turn("two", "two\n").await;
        f.turn("three", "three\n").await;
        f.store.record_commit("s1", &f.root, 1, "aaaaaaa");
        f.store.record_commit("s1", &f.root, 3, "ccccccc");

        let warnings = f.rewind_plan(2).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("ccccccc"), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_turn_carries_the_commit_it_was_kept_as_into_the_listing() {
        // What lets the drawer say which turns are already in HEAD, and so
        // which ones a commit made now would sit on top of.
        let f = Fixture::new();
        f.turn("one", "one\n").await;
        f.turn("two", "two\n").await;
        f.store.record_commit("s1", &f.root, 1, "aaaaaaa");

        let turns = f.store.turns("s1").unwrap();
        assert_eq!(turns[0].commit.as_deref(), Some("aaaaaaa"));
        assert_eq!(turns[1].commit, None, "turn 2 is not in HEAD");
    }

    #[tokio::test]
    async fn a_turn_committed_twice_reports_the_commit_it_is_actually_in() {
        // Committed, rewound, committed again. The log keeps both records
        // because it is append-only; the live one is the newer.
        let f = Fixture::new();
        f.turn("one", "one\n").await;
        f.store.record_commit("s1", &f.root, 1, "aaaaaaa");
        f.store.record_commit("s1", &f.root, 1, "bbbbbbb");

        assert_eq!(
            f.store.turns("s1").unwrap()[0].commit.as_deref(),
            Some("bbbbbbb")
        );
    }

    #[tokio::test]
    async fn a_rewind_onto_a_branch_the_turn_did_not_run_on_says_so() {
        // The gap this closes: the branch was recorded in the transcript header
        // and nothing acted on it, so a conversation started on feat/x and
        // resumed on main restored feat/x's files over main without a word.
        let f = Fixture::new();
        f.on_branch("feat-x");
        f.turn("work on the feature", "after\n").await;
        f.on_branch("main");

        let warnings = f.rewind_plan(1).warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("feat-x"), "{warnings:?}");
        assert!(warnings[0].contains("main"), "{warnings:?}");
    }

    #[tokio::test]
    async fn a_conversation_that_stayed_on_its_branch_says_nothing_about_it() {
        let f = Fixture::new();
        f.on_branch("main");
        f.turn("work", "after\n").await;

        assert!(f.rewind_plan(1).warnings.is_empty());
        assert_eq!(
            f.store.turns("s1").unwrap()[0].branch.as_deref(),
            Some("main")
        );
    }

    #[tokio::test]
    async fn a_turn_records_the_branch_it_began_on_not_the_one_it_moved_to() {
        // A turn that checks out another branch and then edits a file is
        // exactly the case the warning exists for, and recording the branch
        // lazily — when the first file lands — would record the destination.
        let f = Fixture::new();
        f.on_branch("main");
        let file = f.path("a.txt");
        let recorder = f.store.begin_turn("s1", &f.root, "switch and edit");
        f.on_branch("elsewhere");
        recorder.capture(&file).await;
        std::fs::write(&file, "after\n").unwrap();

        assert_eq!(
            f.store.turns("s1").unwrap()[0].branch.as_deref(),
            Some("main")
        );
    }

    #[tokio::test]
    async fn a_detached_head_is_no_branch_rather_than_a_branch_called_head() {
        let f = Fixture::new();
        std::fs::create_dir_all(f.path(".git")).unwrap();
        std::fs::write(f.path(".git/HEAD"), "aaaaaaabbbbbbbccccccc\n").unwrap();
        f.turn("work", "after\n").await;

        assert_eq!(f.store.turns("s1").unwrap()[0].branch, None);
        assert!(f.rewind_plan(1).warnings.is_empty());
    }

    #[tokio::test]
    async fn a_format_1_log_gains_a_current_header_before_it_gains_a_format_2_record() {
        // An older build skips records it does not know, which here would mean
        // rewinding past a committed turn without a word. The version guard is
        // the only thing that can stop it, and it only fires on a header.
        let f = Fixture::new();
        std::fs::create_dir_all(f.logs.path()).unwrap();
        std::fs::write(
            f.log("s1"),
            "{\"type\":\"header\",\"version\":1,\"session\":\"s1\",\"workspace\":\"/w\"}\n\
             {\"type\":\"turn\",\"prompt\":\"an older turn\",\"at\":1}\n\
             {\"type\":\"before\",\"path\":\"old.txt\",\"state\":\"absent\"}\n",
        )
        .unwrap();

        f.turn("a newer turn", "after\n").await;

        assert!(has_current_header(&f.log("s1")));
        let turns = f.store.turns("s1").unwrap();
        assert_eq!(turns.len(), 2, "the format-1 turn is still readable");
        assert_eq!(turns[0].prompt, "an older turn");
        assert_eq!(turns[0].branch, None, "format 1 recorded no branch");
    }

    #[test]
    fn a_list_of_branches_reads_as_a_sentence() {
        assert_eq!(joined(&["a"]), "a");
        assert_eq!(joined(&["a", "b"]), "a and b");
        assert_eq!(joined(&["a", "b", "c"]), "a, b, and c");
    }

    /// The diff for one file of one turn, or a panic naming what came back
    /// instead. Every `changes` test wants this and nothing else.
    fn only_diff(changes: Vec<TurnChange>) -> FileDiff {
        match changes.as_slice() {
            [TurnChange::Diff { diff }] => diff.clone(),
            other => panic!("expected one diff, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_turns_diff_ends_where_the_next_turn_to_touch_the_file_begins() {
        // The point of the whole design: no post-images are written, because
        // the next turn's pre-image already is one. A turn in the middle of a
        // session must show what *it* did, not everything since.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "one\n").unwrap();

        let first = f.store.begin_turn("s1", &f.root, "make it two");
        first.capture(&file).await;
        std::fs::write(&file, "two\n").unwrap();

        let second = f.store.begin_turn("s1", &f.root, "make it three");
        second.capture(&file).await;
        std::fs::write(&file, "three\n").unwrap();

        let diff = only_diff(f.store.changes("s1", &f.root, 1).unwrap());
        let lines: Vec<_> = diff.hunks.iter().flat_map(|h| h.lines.iter()).collect();
        assert!(
            lines.iter().any(|l| l.text == "two"),
            "turn 1 ended at 'two', not at what is on disk now: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.text == "three"),
            "turn 2's work leaked into turn 1: {lines:?}"
        );
    }

    #[tokio::test]
    async fn the_conversations_diff_spans_every_turn_that_touched_the_file() {
        // The exact contrast with the test above, and the reason `changes_all`
        // is not `changes` called in a loop: three turns on one file are three
        // diffs there and one here, from where the conversation found the file
        // to where it left it.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "one\n").unwrap();

        for content in ["two\n", "three\n"] {
            let turn = f.store.begin_turn("s1", &f.root, "change it");
            turn.capture(&file).await;
            std::fs::write(&file, content).unwrap();
        }

        let diff = only_diff(f.store.changes_all("s1", &f.root).unwrap());
        let lines: Vec<_> = diff.hunks.iter().flat_map(|h| h.lines.iter()).collect();
        assert!(
            lines.iter().any(|l| l.text == "one") && lines.iter().any(|l| l.text == "three"),
            "the whole conversation is 'one' becoming 'three': {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.text == "two"),
            "'two' is a state the conversation passed through, not one it left: {lines:?}"
        );
    }

    #[tokio::test]
    async fn the_conversations_files_read_in_the_order_it_first_touched_them() {
        // Alphabetical would be easier and would describe a different thing.
        // This list is read next to the transcript that produced it.
        let f = Fixture::new();
        for name in ["z.txt", "a.txt"] {
            let file = f.path(name);
            let turn = f.store.begin_turn("s1", &f.root, "write it");
            turn.capture(&file).await;
            std::fs::write(&file, "x\n").unwrap();
        }

        let paths: Vec<_> = f
            .store
            .changes_all("s1", &f.root)
            .unwrap()
            .into_iter()
            .map(|change| match change {
                TurnChange::Diff { diff } => diff.path,
                TurnChange::Opaque { path, .. } => path,
            })
            .collect();
        assert_eq!(paths, ["z.txt", "a.txt"]);
    }

    #[tokio::test]
    async fn a_file_put_back_the_way_it_was_is_still_listed() {
        // With an empty diff, which is the honest answer. Dropping it would
        // describe a conversation that never opened the file, and the count in
        // the header — which counts files touched — would disagree with the
        // list under it.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original\n").unwrap();

        for content in ["edited\n", "original\n"] {
            let turn = f.store.begin_turn("s1", &f.root, "change it");
            turn.capture(&file).await;
            std::fs::write(&file, content).unwrap();
        }

        let diff = only_diff(f.store.changes_all("s1", &f.root).unwrap());
        assert_eq!((diff.added, diff.removed), (0, 0), "{diff:?}");
    }

    #[tokio::test]
    async fn a_conversation_that_changed_nothing_has_nothing_to_show() {
        // No log at all, which is the ordinary case for a conversation that
        // only read and answered. An error here would put a failure in the
        // panel for the commonest thing the app does.
        let f = Fixture::new();
        assert!(f.store.changes_all("s1", &f.root).unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_last_turn_to_touch_a_file_is_diffed_against_the_disk() {
        // Nothing recorded an after-image for it, and there is no need: what it
        // left behind is still sitting there.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "before\n").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "rewrite it");
        recorder.capture(&file).await;
        std::fs::write(&file, "after\n").unwrap();

        let diff = only_diff(f.store.changes("s1", &f.root, 1).unwrap());
        assert_eq!((diff.added, diff.removed), (1, 1));
        assert!(!diff.created && !diff.deleted);
        assert_eq!(diff.path, "a.txt");
    }

    #[tokio::test]
    async fn a_file_the_turn_created_reads_as_a_creation() {
        let f = Fixture::new();
        let file = f.path("new.txt");

        let recorder = f.store.begin_turn("s1", &f.root, "add a file");
        // Captured before it exists, which is how `write_file` records one.
        recorder.capture(&file).await;
        std::fs::write(&file, "hello\n").unwrap();

        let diff = only_diff(f.store.changes("s1", &f.root, 1).unwrap());
        assert!(diff.created, "{diff:?}");
        assert_eq!((diff.added, diff.removed), (1, 0));
    }

    #[tokio::test]
    async fn a_file_the_turn_deleted_reads_as_a_deletion() {
        // A `run_command` that removed it. Rendering this as a file truncated
        // to nothing would describe a different act.
        let f = Fixture::new();
        let file = f.path("doomed.txt");
        std::fs::write(&file, "a\nb\n").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "remove it");
        recorder.capture(&file).await;
        std::fs::remove_file(&file).unwrap();

        let diff = only_diff(f.store.changes("s1", &f.root, 1).unwrap());
        assert!(diff.deleted && !diff.created, "{diff:?}");
        assert_eq!((diff.added, diff.removed), (0, 2));
    }

    #[tokio::test]
    async fn a_file_with_no_pre_image_is_named_rather_than_shown() {
        // The same files a rewind reports as skipped. Leaving them out of the
        // list entirely would make the turn look smaller than it was.
        let f = Fixture::new();
        let file = f.path("blob.bin");

        let recorder = f.store.begin_turn("s1", &f.root, "write a blob");
        recorder
            .capture_state(
                &file,
                State::Opaque {
                    reason: "was too large to copy when it was recorded".into(),
                },
            )
            .await;

        match f.store.changes("s1", &f.root, 1).unwrap().as_slice() {
            [TurnChange::Opaque { path, reason }] => {
                assert_eq!(path, "blob.bin");
                assert!(reason.contains("too large"), "{reason}");
            }
            other => panic!("expected an opaque change, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn asking_for_a_turn_that_is_not_there_fails_the_way_a_rewind_does() {
        // Two spellings of one refusal is how a user concludes the two
        // features disagree about what exists.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "x").unwrap();
        f.store
            .begin_turn("s1", &f.root, "touch it")
            .capture(&file)
            .await;

        let shown = f.store.changes("s1", &f.root, 9).unwrap_err();
        let rewound = f.store.rewind("s1", &f.root, 9, true).unwrap_err();
        assert_eq!(shown, rewound);
        assert!(shown.contains("has 1 checkpointed turn;"), "{shown}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_log_is_readable_by_its_owner_and_nobody_else() {
        // These hold the contents of whatever a turn changed, and since
        // `sweep` began covering files an ignore rule excludes by name, that
        // includes `.env`. Default permissions would publish it to every
        // account on the machine.
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "before").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "change a.txt");
        recorder.capture(&file).await;

        let mode = std::fs::metadata(f.log("s1")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "log mode was {:o}", mode & 0o777);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_log_written_before_this_existed_is_narrowed_when_it_is_next_used() {
        // The mode is set on append rather than on creation, so an existing
        // log does not stay wide open for the rest of its life.
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        let log = f.log("s1");
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();

        let file = f.path("a.txt");
        std::fs::write(&file, "before").unwrap();
        let recorder = f.store.begin_turn("s1", &f.root, "change a.txt");
        recorder.capture(&file).await;

        let mode = std::fs::metadata(&log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "log mode was {:o}", mode & 0o777);
    }

    #[tokio::test]
    async fn a_turn_that_changed_nothing_is_not_listed() {
        let f = Fixture::new();
        f.store.begin_turn("s1", &f.root, "just have a look around");
        assert!(f.store.turns("s1").unwrap().is_empty());
    }

    #[tokio::test]
    async fn forgetting_a_session_takes_its_log_and_leaves_the_others() {
        let f = Fixture::new();
        for session in ["s1", "s2"] {
            let file = f.path(&format!("{session}.txt"));
            let recorder = f.store.begin_turn(session, &f.root, "write a file");
            recorder.capture(&file).await;
            std::fs::write(&file, "content").unwrap();
        }

        f.store.forget("s1").unwrap();

        assert!(!f.log("s1").exists(), "the log outlived its conversation");
        assert!(f.store.turns("s1").unwrap().is_empty());
        assert_eq!(f.store.turns("s2").unwrap().len(), 1, "the wrong log went");
    }

    #[tokio::test]
    async fn forgetting_a_session_that_changed_nothing_is_not_a_failure() {
        // A read-only conversation never writes a log, and that is the ordinary
        // case rather than a sign that something went wrong.
        let f = Fixture::new();
        f.store.forget("never-wrote-anything").unwrap();
    }

    #[tokio::test]
    async fn forgetting_will_not_take_an_id_that_escapes_the_checkpoint_tree() {
        let f = Fixture::new();
        for id in ["../secrets", "..", "", "a/b"] {
            assert!(f.store.forget(id).is_err(), "'{id}' was accepted");
        }
    }

    #[tokio::test]
    async fn an_edited_file_goes_back_to_what_it_was() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "change a.txt");
        recorder.capture(&file).await;
        std::fs::write(&file, "the model's version").unwrap();

        let restored = f.store.rewind("s1", &f.root, 1, false).unwrap().restored;
        assert!(matches!(restored[0], Restored::Reverted { .. }));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
    }

    #[tokio::test]
    async fn a_file_the_turn_created_is_deleted_again() {
        let f = Fixture::new();
        let file = f.path("new.txt");

        let recorder = f.store.begin_turn("s1", &f.root, "add new.txt");
        recorder.capture(&file).await;
        std::fs::write(&file, "brand new").unwrap();

        let restored = f.store.rewind("s1", &f.root, 1, false).unwrap().restored;
        assert!(matches!(restored[0], Restored::Deleted { .. }));
        assert!(!file.exists(), "a created file must not survive the rewind");
    }

    #[tokio::test]
    async fn only_the_first_capture_in_a_turn_is_the_pre_image() {
        // Two edits to one file in a single turn: undoing has to reach past
        // the intermediate state to what the user last saw.
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "edit twice");
        recorder.capture(&file).await;
        std::fs::write(&file, "halfway").unwrap();
        recorder.capture(&file).await;
        std::fs::write(&file, "finished").unwrap();

        f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_rewind_takes_out_a_link_the_turn_left_rather_than_acting_through_it() {
        let f = Fixture::new();
        let outside = tempfile::TempDir::new().unwrap();
        let elsewhere = outside.path().join("target");
        std::fs::write(&elsewhere, "not the workspace's").unwrap();
        std::fs::write(f.path("a.txt"), "before").unwrap();

        let turn = f.store.begin_turn("s1", &f.root, "relink");
        turn.capture(&f.path("a.txt")).await;
        turn.capture(&f.path("gone")).await;
        // The turn swaps a.txt for a link out of the workspace, and leaves a
        // link to nothing where no file was.
        std::fs::remove_file(f.path("a.txt")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, f.path("a.txt")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("nothing"), f.path("gone")).unwrap();

        f.store.rewind("s1", &f.root, 1, false).unwrap();
        let a = std::fs::symlink_metadata(f.path("a.txt")).unwrap();
        assert!(a.file_type().is_file());
        assert_eq!(std::fs::read_to_string(f.path("a.txt")).unwrap(), "before");
        assert_eq!(
            std::fs::read_to_string(&elsewhere).unwrap(),
            "not the workspace's"
        );
        assert!(std::fs::symlink_metadata(f.path("gone")).is_err());
    }

    #[tokio::test]
    async fn rewinding_to_a_turn_undoes_every_turn_after_it_too() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "v1").unwrap();

        for (turn, content) in [("first change", "v2"), ("second change", "v3")] {
            let recorder = f.store.begin_turn("s1", &f.root, turn);
            recorder.capture(&file).await;
            std::fs::write(&file, content).unwrap();
        }

        assert_eq!(f.store.turns("s1").unwrap().len(), 2);
        f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "v1",
            "the oldest pre-image is the one that predates both turns"
        );
    }

    #[tokio::test]
    async fn rewinding_to_the_later_of_two_turns_keeps_the_earlier_one() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "v1").unwrap();

        for (turn, content) in [("first change", "v2"), ("second change", "v3")] {
            let recorder = f.store.begin_turn("s1", &f.root, turn);
            recorder.capture(&file).await;
            std::fs::write(&file, content).unwrap();
        }

        f.store.rewind("s1", &f.root, 2, false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "v2");
    }

    #[tokio::test]
    async fn a_dry_run_reports_without_touching_anything() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "change it");
        recorder.capture(&file).await;
        std::fs::write(&file, "changed").unwrap();

        let planned = f.store.rewind("s1", &f.root, 1, true).unwrap().restored;
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].path(), "a.txt");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "changed",
            "a dry run must not write"
        );
    }

    #[tokio::test]
    async fn a_listing_names_the_turn_and_the_files_it_changed() {
        let f = Fixture::new();
        let recorder = f
            .store
            .begin_turn("s1", &f.root, "rename the widget\nand tidy up");
        recorder.capture(&f.path("a.txt")).await;
        recorder.capture(&f.path("b.txt")).await;

        let turns = f.store.turns("s1").unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].turn, 1);
        assert_eq!(turns[0].prompt, "rename the widget");
        assert_eq!(turns[0].files, vec!["a.txt", "b.txt"]);
        assert!(turns[0].at > 0);
    }

    #[tokio::test]
    async fn a_change_filed_under_the_last_turn_joins_its_checkpoint() {
        let f = Fixture::new();
        std::fs::write(f.path("a.txt"), "before the turn").unwrap();
        std::fs::write(f.path("b.txt"), "before the apply").unwrap();
        let turn = f.store.begin_turn("s1", &f.root, "edit a");
        turn.name("t1").await;
        turn.capture(&f.path("a.txt")).await;
        std::fs::write(f.path("a.txt"), "the turn's edit").unwrap();

        // Applied between turns, filed under the one before it.
        let later = f.store.begin_turn_under("s1", &f.root, "applied", "t1");
        later.capture(&f.path("a.txt")).await;
        later.capture(&f.path("b.txt")).await;
        std::fs::write(f.path("a.txt"), "applied").unwrap();
        std::fs::write(f.path("b.txt"), "applied").unwrap();

        // One checkpoint per conversation turn, or a fork at the second cuts
        // before the first.
        assert_eq!(f.store.turn_ids("s1").unwrap(), [Some("t1".to_string())]);
        assert_eq!(f.store.turns("s1").unwrap()[0].files, ["a.txt", "b.txt"]);
        // a.txt keeps the turn's older pre-image, so the rewind undoes both.
        f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.path("a.txt")).unwrap(),
            "before the turn"
        );
        assert_eq!(
            std::fs::read_to_string(f.path("b.txt")).unwrap(),
            "before the apply"
        );

        // A turn that changed nothing gets a checkpoint of its own.
        let other = f.store.begin_turn_under("s1", &f.root, "applied", "t2");
        other.capture(&f.path("b.txt")).await;
        assert_eq!(f.store.turn_ids("s1").unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_sub_agents_writes_land_in_the_turn_that_spawned_it() {
        // The recorder is shared by clone, so the parent's open turn is the one
        // a delegated write records into.
        let f = Fixture::new();
        let parent_file = f.path("a.txt");
        let child_file = f.path("b.txt");
        std::fs::write(&parent_file, "a").unwrap();
        std::fs::write(&child_file, "b").unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "delegate some work");
        recorder.capture(&parent_file).await;
        let child = recorder.clone();
        child.capture(&child_file).await;

        let turns = f.store.turns("s1").unwrap();
        assert_eq!(turns.len(), 1, "the child must not open a turn of its own");
        assert_eq!(turns[0].files, vec!["a.txt", "b.txt"]);
    }

    #[tokio::test]
    async fn a_file_that_is_not_text_is_reported_rather_than_silently_lost() {
        // Where clones can't be kept, which is another volume or a filesystem
        // that can't make one. See the clone tests below for where they can.
        let f = Fixture::new();
        let store = f.store.clone().with_clone_limit(0);
        let file = f.path("blob.bin");
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();

        let recorder = store.begin_turn("s1", &f.root, "overwrite a binary");
        recorder.capture(&file).await;
        std::fs::write(&file, "clobbered").unwrap();

        let restored = store.rewind("s1", &f.root, 1, false).unwrap().restored;
        assert!(matches!(restored[0], Restored::Skipped { .. }));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "clobbered",
            "there was nothing to put back, and pretending otherwise would be worse"
        );
    }

    #[tokio::test]
    async fn a_binary_file_a_tool_overwrites_is_cloned_and_restored() {
        let f = Fixture::new();
        let recorder = f.store.begin_turn("s1", &f.root, "overwrite a binary");
        if recorder.cloner().await.is_none() {
            return;
        }
        let file = f.path("blob.bin");
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        recorder.capture(&file).await;
        std::fs::write(&file, "clobbered").unwrap();

        let restored = f.store.rewind("s1", &f.root, 1, false).unwrap().restored;
        assert!(
            matches!(restored[0], Restored::Reverted { .. }),
            "{restored:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), [0xff, 0xfe, 0x00]);
    }

    #[tokio::test]
    async fn forgetting_a_conversation_takes_its_kept_clones() {
        let f = Fixture::new();
        let recorder = f.store.begin_turn("s1", &f.root, "overwrite a binary");
        if recorder.cloner().await.is_none() {
            return;
        }
        let file = f.path("blob.bin");
        std::fs::write(&file, [0xff, 0x00]).unwrap();
        recorder.capture(&file).await;
        assert!(f.logs.path().join("s1.blobs").is_dir());

        f.store.forget("s1").unwrap();
        assert!(!f.logs.path().join("s1.blobs").exists());
    }

    #[tokio::test]
    async fn a_fork_keeps_its_own_clone_after_the_original_is_forgotten() {
        let f = Fixture::new();
        let recorder = f.store.begin_turn("s1", &f.root, "overwrite a binary");
        if recorder.cloner().await.is_none() {
            return;
        }
        let file = f.path("blob.bin");
        std::fs::write(&file, [0xff, 0x01]).unwrap();
        recorder.capture(&file).await;
        std::fs::write(&file, "clobbered").unwrap();

        f.store.copy_prefix("s1", "s2", 1, &f.root).unwrap();
        f.store.forget("s1").unwrap();

        let restored = f.store.rewind("s2", &f.root, 1, false).unwrap().restored;
        assert!(
            matches!(restored[0], Restored::Reverted { .. }),
            "{restored:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), [0xff, 0x01]);
    }

    #[tokio::test]
    async fn a_dry_run_says_when_a_kept_clone_is_gone() {
        let f = Fixture::new();
        let recorder = f.store.begin_turn("s1", &f.root, "overwrite a binary");
        if recorder.cloner().await.is_none() {
            return;
        }
        let file = f.path("blob.bin");
        std::fs::write(&file, [0xff, 0x02]).unwrap();
        recorder.capture(&file).await;
        std::fs::remove_dir_all(f.logs.path().join("s1.blobs")).unwrap();

        let plan = f.store.rewind("s1", &f.root, 1, true).unwrap().restored;
        let Restored::Skipped { reason, .. } = &plan[0] else {
            panic!("a plan promised a file it can't restore: {plan:?}");
        };
        assert!(reason.contains("kept copy is gone"), "{reason}");
    }

    #[tokio::test]
    async fn a_turn_number_nobody_recorded_is_refused() {
        let f = Fixture::new();
        let recorder = f.store.begin_turn("s1", &f.root, "one turn");
        recorder.capture(&f.path("a.txt")).await;

        for bad in [0, 2, 99] {
            let err = f.store.rewind("s1", &f.root, bad, false).unwrap_err();
            assert!(err.contains("checkpointed turn"), "{err}");
        }
    }

    #[test]
    fn a_listing_reads_each_name_as_a_rewind_would() {
        // A listing takes the name off the front of each `before` line and
        // never reads the pre-image behind it. It has to agree with a rewind,
        // which reads the whole record, about a name that needed escaping and
        // about a last line a crash cut short.
        let f = Fixture::new();
        std::fs::create_dir_all(f.logs.path()).unwrap();
        let line = |record: &Record| serde_json::to_string(record).unwrap();
        let odd = "dir/a \"quoted\" name\\é.txt";
        let whole = line(&Record::Before {
            path: odd.into(),
            state: State::Text {
                content: "x".repeat(4096),
            },
        });
        let cut = line(&Record::Before {
            path: "cut.txt".into(),
            state: State::Text {
                content: "y".repeat(4096),
            },
        });
        std::fs::write(
            f.log("s1"),
            format!(
                "{}\n{}\n{whole}\n{}",
                line(&Record::Header(Header {
                    version: FORMAT_VERSION,
                    session: "s1".into(),
                    workspace: "/w".into(),
                })),
                line(&Record::Turn {
                    prompt: "one".into(),
                    at: 1,
                    branch: None,
                    id: None,
                }),
                &cut[..cut.len() / 2],
            ),
        )
        .unwrap();

        let turns = f.store.turns("s1").unwrap();
        assert_eq!(turns[0].files, vec![odd.to_string()]);
    }

    #[tokio::test]
    async fn a_torn_final_line_costs_the_last_capture_and_nothing_else() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();
        let recorder = f.store.begin_turn("s1", &f.root, "change it");
        recorder.capture(&file).await;

        let log = f.log("s1");
        let mut handle = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        handle
            .write_all(br#"{"type":"before","path":"b.txt","sta"#)
            .unwrap();
        drop(handle);

        let turns = f
            .store
            .turns("s1")
            .expect("a torn tail must not fail the read");
        assert_eq!(turns[0].files, vec!["a.txt"]);
    }

    #[test]
    fn a_pre_image_that_looks_like_a_header_is_not_one() {
        // Only a line that starts as a header is parsed, which is what keeps
        // the check from reading every pre-image in the log. A file whose
        // contents happen to be a header line is still a `before` record.
        let f = Fixture::new();
        std::fs::create_dir_all(f.logs.path()).unwrap();
        let lookalike = Record::Before {
            path: "log.jsonl".into(),
            state: State::Text {
                content: format!(
                    "{{\"type\":\"header\",\"version\":{FORMAT_VERSION},\"session\":\"s1\",\"workspace\":\"/w\"}}\n"
                ),
            },
        };
        std::fs::write(
            f.log("s1"),
            format!("{}\n", serde_json::to_string(&lookalike).unwrap()),
        )
        .unwrap();

        assert!(!has_current_header(&f.log("s1")));
    }

    #[tokio::test]
    async fn an_empty_log_left_by_a_failed_write_still_gets_its_header() {
        // `append` creates the file before it writes, so a write that fails
        // leaves a zero-byte log. Keying the header off "does the file exist"
        // meant every later turn skipped it, and the session's checkpoints
        // became permanently unreadable while the pre-images sat on disk.
        let f = Fixture::new();
        std::fs::create_dir_all(f.log("s1").parent().unwrap()).unwrap();
        std::fs::write(f.log("s1"), "").unwrap();

        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();
        let recorder = f.store.begin_turn("s1", &f.root, "change a.txt");
        recorder.capture(&file).await;
        std::fs::write(&file, "changed").unwrap();

        let turns = f
            .store
            .turns("s1")
            .expect("a log that started empty must still be readable");
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].files, vec!["a.txt"]);
    }

    #[tokio::test]
    async fn a_log_that_lost_its_header_is_repaired_by_the_next_turn() {
        let f = Fixture::new();
        let file = f.path("a.txt");
        std::fs::write(&file, "original").unwrap();

        // A turn's worth of records with no header, which is what the old
        // condition produced once a zero-byte log existed.
        std::fs::create_dir_all(f.log("s1").parent().unwrap()).unwrap();
        let headerless = [
            Record::Turn {
                branch: None,
                id: None,
                prompt: "earlier turn".into(),
                at: 1,
            },
            Record::Before {
                path: "a.txt".into(),
                state: State::Text {
                    content: "original".into(),
                },
            },
        ]
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
        std::fs::write(f.log("s1"), format!("{headerless}\n")).unwrap();

        let recorder = f.store.begin_turn("s1", &f.root, "a later turn");
        recorder.capture(&file).await;

        assert!(
            has_current_header(&f.log("s1")),
            "the next turn must repair it"
        );
        // And repairing it once is enough — a second turn must not stack
        // another header on top.
        let before = std::fs::read_to_string(f.log("s1")).unwrap();
        let again = f.store.begin_turn("s1", &f.root, "a third turn");
        std::fs::write(&file, "changed twice").unwrap();
        again.capture(&file).await;
        let after = std::fs::read_to_string(f.log("s1")).unwrap();
        assert_eq!(
            before.matches("\"header\"").count(),
            after.matches("\"header\"").count(),
        );
    }

    #[tokio::test]
    async fn a_header_less_log_is_read_rather_than_refused() {
        // Every record in it parsed as the current format, and a newer Taurus
        // would have written a header of its own — so refusing this file
        // guards nothing and loses turns that are sitting right there.
        let f = Fixture::new();
        std::fs::create_dir_all(f.log("s1").parent().unwrap()).unwrap();
        let records = [
            Record::Turn {
                branch: None,
                id: None,
                prompt: "a turn".into(),
                at: 1,
            },
            Record::Before {
                path: "a.txt".into(),
                state: State::Text {
                    content: "original".into(),
                },
            },
        ]
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
        std::fs::write(f.log("s1"), format!("{records}\n")).unwrap();

        let turns = f
            .store
            .turns("s1")
            .expect("a header-less log must still be readable");
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].files, vec!["a.txt"]);

        // And it can actually be rewound, which is the point of reading it.
        let file = f.path("a.txt");
        std::fs::write(&file, "the model's version").unwrap();
        f.store.rewind("s1", &f.root, 1, false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
    }

    fn header_versions(path: &Path) -> Vec<u32> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|line| match serde_json::from_str::<Record>(line) {
                Ok(Record::Header(h)) => Some(h.version),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_set_aside_keeps_the_files_and_says_whom_it_was_for() {
        let f = Fixture::new();
        f.turn("first", "one").await;
        assert_eq!(
            f.store.away("s1").unwrap(),
            None,
            "never forked, so on disk"
        );

        let kept = f
            .store
            .set_aside("s1", &f.root, &["a.txt".into(), "gone.txt".into()], "s2")
            .unwrap();
        assert_eq!(
            kept[0].state,
            State::Text {
                content: "one".into()
            }
        );
        assert_eq!(kept[1].state, State::Absent);
        assert_eq!(f.store.away("s1").unwrap().as_deref(), Some("s2"));
        assert_eq!(f.store.aside("s1").unwrap(), Some(kept));
        // The listing still reads, and still lists the turn.
        assert_eq!(f.store.turns("s1").unwrap().len(), 1);

        f.store.mark_entered("s1", &f.root).unwrap();
        assert_eq!(f.store.away("s1").unwrap(), None);
        assert_eq!(f.store.aside("s1").unwrap(), None);
    }

    #[tokio::test]
    async fn only_a_log_that_gains_a_set_aside_moves_to_format_3() {
        // An older build refuses a format-3 log. A conversation that was never
        // forked has nothing it would misread, so it must stay at format 2.
        let f = Fixture::new();
        f.turn("first", "one").await;
        f.turn("second", "two").await;
        assert_eq!(header_versions(&f.log("s1")), vec![FORMAT_VERSION]);

        f.store
            .set_aside("s1", &f.root, &["a.txt".into()], "s2")
            .unwrap();
        assert_eq!(
            header_versions(&f.log("s1")),
            vec![FORMAT_VERSION, SET_ASIDE_FORMAT]
        );
        // And it doesn't gain another for every turn after.
        f.store.mark_entered("s1", &f.root).unwrap();
        f.turn("third", "three").await;
        assert_eq!(header_versions(&f.log("s1")).len(), 2);
    }

    #[tokio::test]
    async fn a_copied_prefix_is_an_ordinary_log_that_rewinds_across_the_copy() {
        let f = Fixture::new();
        f.turn("first", "one").await;
        f.turn("second", "two").await;
        f.turn("third", "three").await;
        f.store.record_commit("s1", &f.root, 1, "abc1234");
        f.store.record_commit("s1", &f.root, 3, "def5678");

        f.store.copy_prefix("s1", "fork", 2, &f.root).unwrap();
        let turns = f.store.turns("fork").unwrap();
        assert_eq!(
            turns.iter().map(|t| t.prompt.as_str()).collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(turns[0].commit.as_deref(), Some("abc1234"));
        assert_eq!(turns.len(), 2, "turn 3's commit didn't come with it");
        assert!(f.store.copy_prefix("s1", "empty", 0, &f.root).is_ok());
        assert!(f.store.turns("empty").unwrap().is_empty());

        // Rewinding the fork to its first turn uses the copied pre-image.
        let plan = f.store.rewind_plan("fork", 1).unwrap();
        assert_eq!(
            plan,
            vec![Held {
                path: "a.txt".into(),
                state: State::Absent
            }]
        );
    }

    #[tokio::test]
    async fn a_plan_names_the_oldest_pre_image_from_the_turn_on() {
        let f = Fixture::new();
        f.turn("first", "one").await;
        f.turn("second", "two").await;
        f.turn("third", "three").await;
        assert_eq!(
            f.store.rewind_plan("s1", 2).unwrap(),
            vec![Held {
                path: "a.txt".into(),
                state: State::Text {
                    content: "one".into()
                }
            }]
        );
        assert_eq!(
            f.store.first_preimages("s1").unwrap(),
            vec![("a.txt".to_string(), State::Absent)]
        );
    }

    #[tokio::test]
    async fn a_set_aside_that_cannot_be_written_changes_nothing() {
        let f = Fixture::new();
        let err = f
            .store
            .set_aside("../escape", &f.root, &["a.txt".into()], "s2")
            .unwrap_err();
        assert!(err.contains("not a usable session id"), "{err}");
    }

    #[tokio::test]
    async fn a_log_from_a_newer_taurus_is_refused_rather_than_half_applied() {
        let f = Fixture::new();
        std::fs::write(
            f.log("s1"),
            "{\"type\":\"header\",\"version\":99,\"session\":\"s1\",\"workspace\":\"/w\"}\n",
        )
        .unwrap();

        let err = f.store.rewind("s1", &f.root, 1, false).unwrap_err();
        assert!(err.contains("newer version"), "{err}");
    }

    #[tokio::test]
    async fn a_log_naming_a_path_outside_the_workspace_cannot_write_there() {
        // The log is an ordinary file. A rewind that trusted it could be
        // pointed anywhere on the machine.
        let f = Fixture::new();
        // Written through the real serializer rather than by hand, so the test
        // exercises the path guard instead of accidentally testing that
        // malformed JSON is skipped.
        let hostile = [
            Record::Header(Header {
                version: FORMAT_VERSION,
                session: "s1".into(),
                workspace: f.root.display().to_string(),
            }),
            Record::Turn {
                branch: None,
                id: None,
                prompt: "hostile".into(),
                at: 1,
            },
            Record::Before {
                path: "../escaped.txt".into(),
                state: State::Text {
                    content: "owned".into(),
                },
            },
        ];
        for record in &hostile {
            assert!(append(&f.log("s1"), record));
        }

        let restored = f.store.rewind("s1", &f.root, 1, false).unwrap().restored;
        assert!(matches!(restored[0], Restored::Skipped { .. }));
        assert!(!&f.root.parent().unwrap().join("escaped.txt").exists());
    }

    #[tokio::test]
    async fn a_session_id_that_would_escape_the_checkpoint_tree_records_nothing() {
        let f = Fixture::new();
        for hostile in ["../../etc/passwd", "a/b", ""] {
            let recorder = f.store.begin_turn(hostile, &f.root, "hostile");
            recorder.capture(&f.path("a.txt")).await;
            assert!(f.store.turns(hostile).is_err(), "{hostile} was accepted");
        }
    }
}
