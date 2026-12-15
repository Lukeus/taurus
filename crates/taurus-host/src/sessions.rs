//! Transcripts that outlive the process.
//!
//! Sessions live under `~/.taurus/sessions/<workspace-key>/<id>.jsonl`, in the
//! global config home rather than in the workspace they belong to. A transcript
//! holds file contents, shell output, and whatever MCP servers returned; kept
//! inside the project it would be committed by accident. Keying the directory
//! by workspace gives back the only thing the location cost — "show me this
//! project's sessions" — without putting any of it in the repository.
//!
//! The file is append-only JSONL: a header line, then one line per message as
//! it is produced. Nothing is rewritten, so a crash mid-turn costs the turn in
//! progress rather than the whole conversation, and a half-written final line
//! is dropped on load instead of poisoning the file.
//!
//! There is deliberately no index file. Everything a listing needs is in the
//! transcript itself — normally in its opening lines — and an index is a second
//! copy of the truth that can disagree with it.
//!
//! A conversation's delegates are written the same way, one level down:
//!
//! ```text
//! <workspace-key>/<id>.jsonl                        the conversation
//! <workspace-key>/<id>/subagents/agent-<id>.jsonl   what it delegated
//! ```
//!
//! Which keeps the parent's transcript the record of one delegation — a call
//! and the answer it returned — while the child's own reading, dead ends and
//! reasoning stay somewhere they can still be found afterwards.
//!
//! Reading and listing apply the same rule about what a valid transcript is. A
//! listing stricter than the loader would hide conversations that open fine
//! when asked for by id, and the listing is the only way anybody reaches them.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use ts_rs::TS;

use taurus_core::{Session, SubagentRecorder, TurnRecorder};
use taurus_provider::{ContentBlock, Message, Role, Spend, TokenUsage};
use taurus_tools::view::Step;
use taurus_tools::PlanEdit;

/// Bumped when a record shape changes incompatibly. Transcripts written by a
/// newer version are skipped rather than misread.
const FORMAT_VERSION: u32 = 1;

const EXTENSION: &str = "jsonl";

/// Where a conversation's delegates live: a directory beside its transcript,
/// named for it.
///
/// Nested rather than flat because [`list`] reads one level down and keeps only
/// `.jsonl` files, so a directory can never turn up in a listing as a session
/// of its own. A delegate is part of the conversation that spawned it, not a
/// conversation somebody had.
const SUBAGENT_DIR: &str = "subagents";

/// Prefixed so a delegate's file is recognizable as one from its name alone,
/// wherever it is opened — a listing, an editor, `ls`.
const SUBAGENT_PREFIX: &str = "agent-";

/// How far into a transcript to look for the line that titles it. A session
/// whose first user message is somehow past this is listed by its id.
const TITLE_SCAN_LINES: usize = 64;

const TITLE_MAX_CHARS: usize = 80;

pub fn sessions_dir() -> PathBuf {
    crate::config::home_dir().join("sessions")
}

/// Where one workspace's checkpoint logs live.
///
/// Alongside transcripts and keyed the same way, for the same reason: a
/// checkpoint holds the contents of files in the project, so keeping it in the
/// project would commit them. It shares [`workspace_key`] so that both halves
/// of a conversation's record — what was said and what was changed — land in
/// directories a person can pair up by eye.
pub fn checkpoints_dir(workspace: &Path) -> PathBuf {
    crate::config::home_dir()
        .join("checkpoints")
        .join(workspace_key(workspace))
}

/// Where one workspace's spilled command output lives.
///
/// Beside transcripts and checkpoints, keyed the same way and for the same
/// reason: what a command printed is as much the contents of the project as a
/// file read is, and a directory of build logs kept inside the repository is a
/// directory somebody commits by accident.
///
/// Separate from checkpoints rather than under them because the lifetimes do
/// not match. A checkpoint is kept so a turn can be undone months later; a
/// spilled stream is kept so the next few turns can read the middle of a build
/// they were shown the ends of, and it is pruned on that scale.
pub fn output_dir(workspace: &Path) -> PathBuf {
    crate::config::home_dir()
        .join("output")
        .join(workspace_key(workspace))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// A filesystem-safe directory name for a workspace.
///
/// The basename keeps the directory browsable; the hash is what actually
/// distinguishes two checkouts of the same project. FNV-1a rather than
/// `DefaultHasher` because the standard hasher's algorithm is explicitly
/// unspecified across Rust releases — a toolchain upgrade would silently
/// re-key every directory and orphan the sessions in them.
pub fn workspace_key(workspace: &Path) -> String {
    let path = workspace.to_string_lossy();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }

    let name: String = workspace
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "root".into())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(32)
        .collect();

    format!("{}-{hash:016x}", name.trim_matches('-'))
}

/// One line of a transcript.
///
/// Internally tagged so an unrecognized record from a future version can be
/// skipped by name, and so a line reads as what it is when someone opens the
/// file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Header(Header),
    Message(Message),
    /// A running total rather than a per-turn delta: the last one wins, so a
    /// dropped tail line costs accuracy in the token counter and nothing else.
    Usage(TokenUsage),
    /// The same running total, by the model that spent it. See [`Spend`].
    ///
    /// Written after every [`Record::Usage`], and a record of its own rather
    /// than a field on that one so a build that predates it skips the line and
    /// still reads the total. Last one wins, like the total.
    Spend {
        models: Spend,
    },
    /// The conversation moved to another model, or another backend, from here
    /// on.
    ///
    /// Appended where it happened rather than written into the header, which
    /// goes on meaning what the conversation *started* on. Both facts are worth
    /// having and they are different facts: the header says where the work
    /// began, and these say where it went. The last one wins on load, so
    /// reopening a conversation continues it on the model it was last worked
    /// in rather than the one it was opened with weeks ago.
    ///
    /// A build that predates this record skips the line — [`read_transcript`]
    /// drops what it cannot parse and [`read_meta`] ignores it — so a
    /// conversation written here still opens there, on the model in its header.
    /// That is a downgrade losing a fact, not a transcript it cannot read,
    /// which is why this does not need a format bump.
    Model {
        provider: String,
        model: String,
        /// Unix seconds. Not used for anything yet; recorded because the one
        /// question anybody asks of a switch afterwards is when it happened.
        at: u64,
    },
    /// A turn started. With no [`Record::TurnEnd`] for the same `id` after
    /// it, the process died during it.
    ///
    /// Skipped by a build that predates it, as [`Record::Model`] is, so no
    /// format bump: an older build just can't tell an interrupted turn from a
    /// finished one, which is what it couldn't do before either.
    Turn {
        id: String,
        at: u64,
        /// It continues an interrupted turn. How attempts are counted.
        #[serde(default)]
        continues: bool,
    },
    /// A turn ended: `finished`, `canceled`, or an error's kind.
    TurnEnd {
        id: String,
        outcome: String,
    },
    /// The person edited the plan, and this is the list it left. See
    /// [`taurus_tools::PlanBoard::edit`].
    ///
    /// Written down because the plan otherwise lives only in the model's
    /// `update_plan` calls, and an edit is the one change to it that isn't one.
    /// Without this a reopened conversation would draw the model's last list
    /// and lose what the person did to it. Skipped by an older build, like
    /// [`Record::Model`].
    Plan {
        steps: Vec<Step>,
        #[serde(flatten)]
        edit: PlanEdit,
        at: u64,
    },
    /// The conversation was set to run unattended, or set back.
    ///
    /// The switch itself is held in memory and asked again on reopen, so this
    /// grants nothing. It's here so a transcript read back later says why a
    /// turn refused its own tools. Skipped by an older build, like
    /// [`Record::Model`].
    Unattended {
        on: bool,
        at: u64,
    },
    /// The conversation started planning, or stopped. See
    /// [`crate::planning`].
    ///
    /// Unlike [`Record::Unattended`], this one is read back: the last one
    /// wins, so a conversation reopened while it was waiting on a plan's
    /// approval is still waiting on it rather than back with every tool.
    /// Nothing is granted by it, only taken away, so a stale or forged line
    /// can cost a conversation its tools and never give it any. Skipped by an
    /// older build, which reopens it doing, as it always has.
    Planning {
        on: bool,
        at: u64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Header {
    version: u32,
    id: String,
    workspace: String,
    model: String,
    started: u64,
    /// The branch checked out when the conversation began.
    ///
    /// Recorded for the same reason `workspace` is: it is part of what the
    /// conversation is *about*. Every file path in the transcript, and every
    /// pre-image in the matching checkpoint log, describes the tree as it stood
    /// on this branch, so resuming somewhere else is a thing worth being told
    /// about rather than discovering through a rewind.
    ///
    /// `None` for a workspace with no repository, a detached HEAD, and every
    /// transcript written before this field existed — which is why it defaults
    /// rather than being required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// A title somebody gave this conversation, in place of the one derived
    /// from its first question.
    ///
    /// In the header rather than appended as a record of its own, because
    /// [`read_meta`] reads the top of a transcript and stops — a rename written
    /// at the end of a long file would be invisible to every listing. Setting
    /// it is the one operation that rewrites a transcript, and it does so
    /// atomically; see [`rename`].
    ///
    /// `None` is not the same as an empty string: it means nobody has named
    /// this conversation, so the first question still titles it. Clearing a
    /// title restores that rather than leaving a blank row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// The conversation this one was delegated from, for a sub-agent's
    /// transcript. `None` for a conversation somebody had themselves.
    ///
    /// Recorded even though the file's own directory already says it: a
    /// transcript that is moved, copied out for a bug report, or read on its
    /// own has to still be able to say what it was a delegate *of*.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    /// Which kind of sub-agent this was, by the name in its definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    /// The parent's tool call that started this delegate.
    ///
    /// The parent's own record says a delegation happened, not where its
    /// child was written, so without this a reopened conversation's cards
    /// couldn't offer to open their transcripts. `None` for an ordinary
    /// conversation, and for a delegate recorded before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call: Option<String>,
    /// The conversation this one was forked from, and where.
    ///
    /// An older build ignores the field and opens a fork as an ordinary
    /// conversation, which is what it is: everything before the fork point is
    /// a copy, not a reference, so nothing about reading it depends on knowing
    /// where it came from.
    ///
    /// Boxed so the header record doesn't make every message record as large
    /// as itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forked_from: Option<Box<ForkedFrom>>,
    /// How many lines after this header a fork copied from the conversation
    /// it came from.
    ///
    /// For its title. A fork starts as a copy, so its first question is its
    /// parent's, and two rows in the rail read the same. [`read_meta`] skips
    /// this many lines and titles the fork by the first question asked in it,
    /// falling back to the shared one until there is one. `None` on anything
    /// that isn't a fork, and on a fork written before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copied: Option<usize>,
}

/// Where a fork came from: the conversation, and the turn it was forked before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ForkedFrom {
    pub session: String,
    /// The transcript's own id for the turn, which is what the fork stops
    /// short of.
    pub turn: String,
    /// The checkpointed turn the fork's files went back to before, numbered
    /// the way `taurus rewind` and the Changes panel number them, for saying
    /// "turn 3" to a person. One past the last when no turn from the fork
    /// point on changed files.
    pub checkpoint: u32,
    /// The turn it was forked at changed no files, so `checkpoint` is the
    /// next one that did rather than the turn itself. An older build ignores
    /// it and says "turn N" for both, which is still where the files are
    /// from.
    /// `Some(true)` or absent, never `Some(false)`, so a fork at a turn that
    /// changed files writes the same header it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_only: Option<bool>,
}

impl ForkedFrom {
    /// Where it was forked, for a person: "at turn 3", or for a turn that
    /// changed nothing, where it falls between the ones that did.
    pub fn place(&self) -> String {
        match (self.read_only.unwrap_or(false), self.checkpoint) {
            (false, n) => format!("at turn {n}"),
            (true, 1) => "before any changes".to_string(),
            (true, n) => format!("after turn {}", n - 1),
        }
    }
}

/// Where a request starts in a transcript, for a window that has to say which
/// question a fork is made before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct TurnMark {
    /// The turn's own id. See [`Record::Turn`].
    pub id: String,
    /// How many messages preceded it: its question is the message at this
    /// position.
    pub after: usize,
}

/// A fork point, resolved against the transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkPoint {
    /// The turn the fork stops short of. The one asked for, or the turn that
    /// began its request when it continued an interrupted one.
    pub turn: String,
    /// Every turn before it, oldest first.
    pub before: Vec<String>,
    /// What it asked.
    pub prompt: String,
}

/// What a listing shows, read from a transcript's own opening lines.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionMeta {
    pub id: String,
    pub workspace: String,
    pub model: String,
    /// Unix seconds. Formatting is the frontend's business.
    ///
    /// Declared to TypeScript as `number` rather than the `bigint` a `u64`
    /// would otherwise become: seconds since 1970 stay exact in a double until
    /// the year 285-million-odd, and `bigint` would cost every consumer a
    /// conversion for precision no timestamp will ever use.
    #[ts(type = "number")]
    pub started: u64,
    /// Unix seconds, from the file's own mtime — the last turn recorded.
    #[ts(type = "number")]
    pub updated: u64,
    /// The first thing asked, shortened. Empty for a session with no turns.
    pub title: String,
    /// The branch this conversation was started on, when there was one. See
    /// [`Header::branch`].
    #[ts(optional)]
    pub branch: Option<String>,
    /// The kind of sub-agent this transcript belongs to, for one listed by
    /// [`list_subagents`]. `None` for an ordinary conversation.
    #[ts(optional)]
    pub agent: Option<String>,
    /// The parent's tool call that started this delegate. See
    /// [`Header::call`].
    #[ts(optional)]
    pub call: Option<String>,
    /// Where this conversation was forked from, if it was. See
    /// [`ForkedFrom`].
    #[ts(optional)]
    pub forked_from: Option<ForkedFrom>,
}

/// What a transcript has not yet written of a session: the messages past what
/// is on disk, and the usage to record after them. See
/// [`SessionLog::unrecorded`].
pub struct Unrecorded {
    from: usize,
    messages: Vec<Message>,
    usage: TokenUsage,
    spend: Spend,
}

/// An open transcript, appended to as turns complete.
///
/// Writes never fail a turn: persistence is a side effect of work the user
/// asked for, and a full disk or a read-only home must cost them the record of
/// the conversation, not the conversation. A failure is reported once and then
/// retried quietly on the next turn — a disk that frees up must not leave the
/// rest of the conversation unrecorded because one early write missed.
pub struct SessionLog {
    path: PathBuf,
    /// The header this transcript must carry, held until the file is known to
    /// have one. Kept rather than written once and forgotten, so a log whose
    /// header write failed can still be repaired on a later turn.
    header: Option<Header>,
    /// How many of the session's messages are already on disk. Advanced per
    /// message that actually landed, never past one that did not.
    persisted: usize,
    /// A log that must never write anything. Distinct from a write that failed,
    /// which is retried.
    off: bool,
    /// Set after a failure, so one broken log does not narrate every turn.
    warned: bool,
    /// A turn's start, held until the transcript has a header to put it
    /// under. A new conversation's first turn starts before anything is
    /// written, and the header goes down with its first message.
    held_turn: Option<Record>,
    /// Where each request starts, as [`Loaded::turns`] reads them back, kept
    /// up as turns start so a conversation that's already open can say so
    /// without reading its transcript again.
    marks: Vec<TurnMark>,
    /// The file may end partway through a line, so look before the next write.
    /// True until the first write has looked, and again after a write fails,
    /// since a failed `write_all` can leave part of its line behind.
    tail_unchecked: bool,
    /// The file's length and line count as this log last left it, or found it
    /// when it was resumed. See [`Self::still_ours`].
    seen: Option<Shape>,
    /// Whether a failed lock has been reported. See [`Self::lock`].
    unlocked_warned: bool,
    /// Whether the conversation is planning, as this transcript says or will
    /// say once it has a header. See [`Self::record_planning`].
    planning: bool,
    /// Planning started before there was a header to write it under, so it
    /// goes down with the first message. Doing needs no line: it's what a
    /// transcript without one reads as.
    held_planning: bool,
}

impl SessionLog {
    /// Starts a transcript for a new session.
    ///
    /// Nothing is written until there is something to record. A session is
    /// created by every model switch and every press of **New conversation**,
    /// and writing the header here made a file for each — which listed, so the
    /// rail filled with untitled rows for conversations that never happened,
    /// and reopening "the most recent" reopened one of them. The header is
    /// written by the first [`Self::record`], which had to be able to write it
    /// anyway.
    ///
    /// `branch` is passed in rather than looked up, because asking git is an
    /// async round trip and this crate's transcript layer has no business
    /// knowing that git exists. `None` covers a workspace with no repository, a
    /// detached HEAD, and every caller that does not care.
    pub fn create(session: &Session, workspace: &Path, branch: Option<String>) -> Self {
        // `persisted` is zero because nothing is on disk yet, so every message
        // the session already holds still has to be written. Adopting an
        // existing transcript is `resume`'s job, not this one's.
        Self {
            path: transcript_path(session, workspace),
            header: Some(header_for(session, workspace, branch)),
            persisted: 0,
            off: false,
            warned: false,
            held_turn: None,
            marks: Vec::new(),
            tail_unchecked: true,
            seen: None,
            unlocked_warned: false,
            planning: false,
            held_planning: false,
        }
    }

    /// Reopens the transcript a session was loaded from, to append to it.
    ///
    /// Takes the whole [`Loaded`] rather than a session and a workspace,
    /// because the file to append to is the one it was read from — not one
    /// derived from wherever the app happens to be pointing now. Derived, it
    /// forked the conversation: [`load`] finds a transcript by id across every
    /// workspace, so resuming one from anywhere but its own folder wrote the
    /// rest of it into a second file under a second key, and both halves then
    /// listed as separate conversations with the same id.
    pub fn resume(loaded: &Loaded) -> Self {
        Self {
            path: loaded.path.clone(),
            // Carried but almost never written: a transcript that loaded has a
            // header by definition, so this is only reached if the file lost
            // one. `started` and `branch` are unrecoverable in that case — the
            // branch this is resuming on is not the one it began on, and
            // writing today's would be a worse record than none.
            header: Some(header_for(&loaded.session, &loaded.workspace, None)),
            persisted: loaded.session.messages.len(),
            off: false,
            warned: false,
            held_turn: None,
            marks: loaded.turns.clone(),
            tail_unchecked: true,
            seen: Shape::of(&loaded.path),
            unlocked_warned: false,
            planning: loaded.planning,
            held_planning: false,
        }
    }

    /// Where each request in this conversation starts. See [`Loaded::turns`].
    pub fn marks(&self) -> &[TurnMark] {
        &self.marks
    }

    /// Starts a delegate's transcript, in its parent's own directory.
    ///
    /// Takes the parent's *id* rather than its log, because a delegation
    /// starts while the parent's turn is still running and its log is held by
    /// whoever is driving that turn. Nothing about writing this file needs to
    /// wait for that lock, and taking it would mean a child could stall a
    /// parent's turn to write a line.
    ///
    /// No branch: a delegate runs inside its parent's turn, on whatever the
    /// parent recorded, and a second copy of that answer is one more thing that
    /// can disagree.
    pub fn for_subagent(
        child: &Session,
        workspace: &Path,
        parent: &str,
        agent: &str,
        call: Option<&str>,
    ) -> Self {
        let mut header = header_for(child, workspace, None);
        header.parent = Some(parent.to_string());
        header.agent = Some(agent.to_string());
        header.call = call.map(str::to_string);
        Self {
            path: subagent_path(workspace, parent, &child.id),
            header: Some(header),
            persisted: 0,
            off: false,
            warned: false,
            held_turn: None,
            marks: Vec::new(),
            tail_unchecked: true,
            seen: None,
            unlocked_warned: false,
            planning: false,
            held_planning: false,
        }
    }

    /// A log that writes nowhere. For runs that must leave no trace, and tests.
    pub fn disabled() -> Self {
        Self {
            path: PathBuf::new(),
            header: None,
            persisted: 0,
            off: true,
            warned: false,
            held_turn: None,
            marks: Vec::new(),
            tail_unchecked: true,
            seen: None,
            unlocked_warned: false,
            planning: false,
            held_planning: false,
        }
    }

    /// Writes the header unless the transcript already carries one.
    ///
    /// Asks the file for the record rather than for its own existence:
    /// `try_write` creates the file before it writes to it, so a write that
    /// failed leaves an empty transcript behind, and "the file is there" would
    /// be true from then on. Asking for the record also repairs a transcript
    /// that is already missing one.
    ///
    /// Answers whether *this call* is what created the transcript, which is the
    /// moment the conversation becomes something a listing can show. A caller
    /// with a UI to keep in step uses it to say so once rather than asking
    /// after every turn.
    fn ensure_header(&mut self) -> bool {
        if self.off || self.header.is_none() {
            return false;
        }
        if has_header(&self.path) {
            self.header = None;
            return false;
        }
        if let Some(header) = self.header.clone() {
            if self.write(&Record::Header(header)) {
                self.header = None;
                return true;
            }
        }
        false
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends whatever the session gained since the last call.
    ///
    /// Returns whether this call created the transcript — see
    /// [`Self::ensure_header`]. Every other outcome is `false`, including the
    /// ordinary one where messages were appended to a file that already
    /// existed: the question being answered is "is this conversation new to
    /// disk", not "did anything get written".
    pub fn record(&mut self, session: &Session) -> bool {
        let pending = self.unrecorded(session);
        self.record_unrecorded(pending)
    }

    /// What [`Self::record`] would write for `session`, taken out of it.
    ///
    /// The messages past what is already on disk — this round's, ordinarily a
    /// reply and its tool results — cloned, which writing them did one at a
    /// time anyway. Taken out so the write can happen where the session cannot
    /// follow: a blocking thread, while the turn that owns it goes on. See
    /// [`Self::record_unrecorded`].
    pub fn unrecorded(&self, session: &Session) -> Unrecorded {
        if self.off {
            return Unrecorded {
                from: self.persisted,
                messages: Vec::new(),
                usage: session.usage,
                spend: session.spend.clone(),
            };
        }
        // `persisted` counts the transcript, which still holds what a
        // compaction took out of the session; `summarized_away` is how far the
        // two numberings have drifted apart. The `min` guards a resumed or
        // replaced session whose history is shorter than what has been
        // written; appending from a stale offset would duplicate.
        let start = self
            .persisted
            .saturating_sub(session.summarized_away)
            .min(session.messages.len());
        Unrecorded {
            from: start + session.summarized_away,
            messages: session.messages[start..].to_vec(),
            usage: session.usage,
            spend: session.spend.clone(),
        }
    }

    /// Writes what [`Self::unrecorded`] took out. Answers as [`Self::record`]
    /// does.
    pub fn record_unrecorded(&mut self, pending: Unrecorded) -> bool {
        if self.off {
            return false;
        }

        // Retried every turn rather than attempted once at creation: a
        // transient failure must cost the turn that hit it, not the record of
        // the whole conversation.
        let created = self.ensure_header();
        if self.header.is_some() {
            // Still no header on disk. Messages appended under one would make a
            // transcript `load` cannot identify, so leave them for the turn
            // that manages to write it.
            return false;
        }

        self.persisted = pending.from;
        // One open for the round rather than one per record: a reply and each
        // of its tool results were a directory check, an open and a close
        // apiece.
        let Some(mut file) = self.open() else {
            return created;
        };
        // Held for the round, for the reason `write` holds it for one record.
        self.lock(&file);
        if !self.still_ours(&mut file) {
            return created;
        }
        // Straight after the header, before the turn's first message.
        if let Some(turn) = self.held_turn.take() {
            if !self.append(&mut file, &turn) {
                self.held_turn = Some(turn);
            }
        }
        if self.held_planning {
            let record = Record::Planning {
                on: true,
                at: now(),
            };
            self.held_planning = !self.append(&mut file, &record);
        }
        for message in pending.messages {
            if !self.append(&mut file, &Record::Message(message)) {
                // Left pointing at the message that did not land, so the next
                // turn writes it rather than skipping past it.
                return created;
            }
            self.persisted += 1;
        }
        self.append(&mut file, &Record::Usage(pending.usage));
        if !pending.spend.is_empty() {
            self.append(
                &mut file,
                &Record::Spend {
                    models: pending.spend,
                },
            );
        }
        created
    }

    /// Records that this conversation has moved to another model or backend.
    ///
    /// Answers whether a line was written. `false` covers a log that writes
    /// nowhere and, more usefully, a conversation with no transcript yet: a
    /// session is created by every press of **New conversation**, and writing a
    /// header here would put a row in the rail for a conversation nobody has
    /// asked anything in. The held header is retuned instead, so the first turn
    /// writes one naming the model the conversation is actually on.
    pub fn record_model(&mut self, provider: &str, model: &str) -> bool {
        if self.off {
            return false;
        }
        if !has_header(&self.path) {
            if let Some(header) = &mut self.header {
                header.model = model.to_string();
            }
            return false;
        }
        self.write(&Record::Model {
            provider: provider.to_string(),
            model: model.to_string(),
            at: now(),
        })
    }

    /// Records that a turn is starting. See [`Record::Turn`].
    pub fn start_turn(&mut self, id: &str, continues: bool) {
        if self.off {
            return;
        }
        let record = Record::Turn {
            id: id.to_string(),
            at: now(),
            continues,
        };
        // Its question is the next message to be written.
        if !continues {
            self.marks.push(TurnMark {
                id: id.to_string(),
                after: self.persisted,
            });
        }
        if has_header(&self.path) {
            self.write(&record);
        } else {
            self.held_turn = Some(record);
        }
    }

    /// Records that a turn ended. See [`Record::TurnEnd`].
    pub fn end_turn(&mut self, id: &str, outcome: &str) {
        if self.off {
            return;
        }
        // A turn whose start never got written has nothing to close: its
        // start is still held because nothing about it reached disk.
        if self.held_turn.take().is_some() {
            return;
        }
        let written = self.write(&Record::TurnEnd {
            id: id.to_string(),
            outcome: outcome.to_string(),
        });
        // Down to the disk once a turn, not once a line. A process that
        // crashes loses nothing either way, since every line is already the
        // kernel's; a power cut or a kernel panic lost the last rounds of a
        // turn that had read as finished. Opened for writing because Windows
        // flushes only through a handle that can write.
        if written {
            if let Ok(file) = std::fs::OpenOptions::new().append(true).open(&self.path) {
                let _ = file.sync_data();
            }
        }
    }

    /// Records an edit the person made to the plan, and where it falls.
    ///
    /// Positioned by what is on disk, which mid-turn is everything up to the
    /// last round recorded: an edit made during a round reads back just before
    /// that round's messages. `None` when nothing was written, which leaves the
    /// edit on the board for the model and off the record.
    pub fn record_plan(&mut self, steps: &[Step], edit: &PlanEdit) -> Option<PlanEditMark> {
        if self.off || !has_header(&self.path) {
            return None;
        }
        let mark = PlanEditMark {
            after: self.persisted,
            steps: steps.to_vec(),
            edit: edit.clone(),
            at: now(),
        };
        self.write(&Record::Plan {
            steps: mark.steps.clone(),
            edit: mark.edit.clone(),
            at: mark.at,
        })
        .then_some(mark)
    }

    /// Records that the conversation was set to run unattended, or set back,
    /// and where it falls. `None` when nothing was written, as for
    /// [`Self::record_plan`]: the switch still applies, it just isn't on the
    /// record.
    pub fn record_unattended(&mut self, on: bool) -> Option<UnattendedMark> {
        if self.off || !has_header(&self.path) {
            return None;
        }
        let mark = UnattendedMark {
            after: self.persisted,
            on,
            at: now(),
        };
        self.write(&Record::Unattended { on, at: mark.at })
            .then_some(mark)
    }

    /// Records that the conversation started planning, or stopped, if the
    /// transcript doesn't already say so. See [`Record::Planning`].
    ///
    /// Compared with what this log last wrote rather than written every time,
    /// so a caller can hand over the host's answer whenever it likes and only
    /// a change costs a line. A write that fails leaves the old answer, and
    /// the next call tries again.
    ///
    /// A conversation with no transcript yet holds it for the header: a new
    /// conversation's `/plan` comes before its first message, and the plan it
    /// asks for is what gets interrupted.
    pub fn record_planning(&mut self, on: bool) {
        if self.off || on == self.planning {
            return;
        }
        if !has_header(&self.path) {
            self.planning = on;
            self.held_planning = on;
            return;
        }
        if self.write(&Record::Planning { on, at: now() }) {
            self.planning = on;
        }
    }

    /// Appends one record. Returns whether it landed.
    ///
    /// Under a lock on the file for the length of the write, so the look
    /// [`Self::still_ours`] takes and the append it clears can't have another
    /// process's write land between them.
    fn write(&mut self, record: &Record) -> bool {
        let Some(mut file) = self.open() else {
            return false;
        };
        self.lock(&file);
        if !self.still_ours(&mut file) {
            return false;
        }
        self.append(&mut file, record)
    }

    /// Takes the lock on an open transcript, or says once why it couldn't.
    ///
    /// A lock that can't be taken is written through rather than obeyed. It
    /// guards against a rare splice, two processes appending to one
    /// conversation at once, and refusing to write without it lost every
    /// conversation outright wherever locking fails: on Windows, before the
    /// transcript was opened for reading too, and on a filesystem with no
    /// locks at all. Released when `file` closes.
    fn lock(&mut self, file: &std::fs::File) {
        if let Err(e) = file.lock() {
            if !self.unlocked_warned {
                tracing::warn!(
                    path = %self.path.display(),
                    error = %e,
                    "could not lock the session transcript; writing it without the lock"
                );
                self.unlocked_warned = true;
            }
        }
    }

    /// Whether the transcript is as this log last left it.
    ///
    /// `persisted` counts what this log wrote, and the next write goes on
    /// after it. Another process appending to the same conversation (the CLI
    /// resuming one the app has open) moves the end out from under that
    /// count, and writing on would splice two continuations into one history
    /// that loads as neither. So a transcript with lines this log didn't write
    /// is left to whoever wrote them, and this log stops: told once, and
    /// reopening the conversation picks up both.
    ///
    /// Lines, not bytes, decide. A rename rewrites the header in place, which
    /// changes the length and keeps every line, and a write that failed
    /// partway leaves a fragment with no end, which isn't a line.
    ///
    /// Read through `file`, the handle holding the lock, and never by opening
    /// the path again: a Windows lock is mandatory, so a second handle can't
    /// read what the first has locked, even in the same process.
    fn still_ours(&mut self, file: &mut std::fs::File) -> bool {
        let Some(seen) = self.seen else {
            return true;
        };
        let Ok(len) = file.metadata().map(|m| m.len()) else {
            return true;
        };
        if len == seen.len {
            return true;
        }
        match Shape::of_file(file) {
            Some(now) if now.lines == seen.lines => {
                self.seen = Some(now);
                true
            }
            Some(_) => {
                tracing::warn!(
                    path = %self.path.display(),
                    "the transcript was added to by another window or process since it was opened \
                     here; not writing to it from here, so the two don't splice. Reopen the \
                     conversation to carry on with both."
                );
                self.off = true;
                false
            }
            None => true,
        }
    }

    /// The transcript, open for appending, or `None` once it has said why not.
    fn open(&mut self) -> Option<std::fs::File> {
        if self.off {
            return None;
        }
        let opened = (|| {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Read as well as append. Windows locks only a handle opened for
            // reading or writing, and append alone is neither, so every lock
            // failed there and, until a failed lock stopped refusing the write,
            // no conversation was ever saved. It also lets the checks below
            // read through the handle that holds the lock.
            std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(&self.path)
        })();
        opened.map_err(|e| self.warn(&e)).ok()
    }

    /// Writes one record to an open transcript: the line and its newline in
    /// one write, so a record never lands without the end that makes the next
    /// one a line of its own. Returns whether it landed.
    ///
    /// Keeps [`Self::seen`] up as it goes rather than reading the file back,
    /// which would be the whole transcript on every message.
    fn append(&mut self, file: &mut std::fs::File, record: &Record) -> bool {
        let before = self.seen.take();
        let mut ended = false;
        let written = self
            .end_torn_line(file)
            .and_then(|torn| {
                ended = torn;
                serde_json::to_vec(record)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })
            .and_then(|mut line| {
                line.push(b'\n');
                file.write_all(&line)
            });
        match written {
            Ok(()) => {
                self.seen = match (before, file.metadata()) {
                    (Some(before), Ok(meta)) => Some(Shape {
                        len: meta.len(),
                        lines: before.lines + 1 + u64::from(ended),
                    }),
                    _ => Shape::of_file(file),
                };
                true
            }
            Err(e) => {
                self.tail_unchecked = true;
                self.warn(&e);
                false
            }
        }
    }

    /// Ends a line a killed process or a full disk left unfinished, so the next
    /// record gets a line of its own. Glued onto the fragment, that record would
    /// be unreadable too. The fragment stays what it was, a line `load` drops.
    /// Says whether it had to.
    fn end_torn_line(&mut self, file: &mut std::fs::File) -> std::io::Result<bool> {
        let mut ended = false;
        if self.tail_unchecked {
            if ends_mid_line_in(file) {
                file.write_all(b"\n")?;
                ended = true;
            }
            self.tail_unchecked = false;
        }
        Ok(ended)
    }

    fn warn(&mut self, error: &std::io::Error) {
        if !self.warned {
            tracing::warn!(
                path = %self.path.display(),
                error = %error,
                "could not write the session transcript; retrying on the next turn"
            );
            self.warned = true;
        }
    }
}

/// A transcript's length and how many lines it has, for telling a file this
/// log wrote from one somebody else wrote to as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    len: u64,
    lines: u64,
}

impl Shape {
    fn of(path: &Path) -> Option<Self> {
        Some(Self::of_bytes(&std::fs::read(path).ok()?))
    }

    /// The same, read through a handle that's already open, and perhaps
    /// locked. See [`SessionLog::still_ours`].
    fn of_file(file: &mut std::fs::File) -> Option<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0)).ok()?;
        file.read_to_end(&mut bytes).ok()?;
        Some(Self::of_bytes(&bytes))
    }

    fn of_bytes(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            lines: bytes.iter().filter(|b| **b == b'\n').count() as u64,
        }
    }
}

fn transcript_path(session: &Session, workspace: &Path) -> PathBuf {
    sessions_dir()
        .join(workspace_key(workspace))
        .join(format!("{}.{EXTENSION}", session.id))
}

/// Where one conversation's delegates are written.
fn subagents_dir_in(workspace: &Path, parent: &str) -> PathBuf {
    sessions_dir()
        .join(workspace_key(workspace))
        .join(parent)
        .join(SUBAGENT_DIR)
}

fn subagent_path(workspace: &Path, parent: &str, child: &str) -> PathBuf {
    subagents_dir_in(workspace, parent).join(format!("{SUBAGENT_PREFIX}{child}.{EXTENSION}"))
}

fn header_for(session: &Session, workspace: &Path, branch: Option<String>) -> Header {
    Header {
        version: FORMAT_VERSION,
        id: session.id.clone(),
        workspace: workspace.display().to_string(),
        model: session.model.clone(),
        started: now(),
        branch,
        title: None,
        parent: None,
        agent: None,
        call: None,
        forked_from: None,
        copied: None,
    }
}

/// A JSONL file's lines, whatever bytes they hold.
///
/// [`BufRead::lines`] answers `Err` for a line that isn't UTF-8, and stopping at
/// that error would hide every line after it. A tear can land inside a
/// multi-byte character, so one line is decoded lossily here, fails to parse in
/// the caller, and costs only itself.
pub(crate) fn lines_of(mut reader: impl BufRead) -> impl Iterator<Item = String> {
    std::iter::from_fn(move || {
        let mut raw = Vec::new();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => None,
            Ok(_) => {
                if raw.last() == Some(&b'\n') {
                    raw.pop();
                    if raw.last() == Some(&b'\r') {
                        raw.pop();
                    }
                }
                Some(String::from_utf8_lossy(&raw).into_owned())
            }
        }
    })
}

/// Whether a file has something in it and doesn't end with a newline.
pub(crate) fn ends_mid_line(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut last = [0u8];
    file.seek(SeekFrom::End(-1)).is_ok() && file.read_exact(&mut last).is_ok() && last[0] != b'\n'
}

/// [`ends_mid_line`], through a handle that's already open. Appending writes
/// at the end wherever the handle was left, so reading here moves nothing.
fn ends_mid_line_in(file: &mut std::fs::File) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut last = [0u8];
    file.seek(SeekFrom::End(-1)).is_ok() && file.read_exact(&mut last).is_ok() && last[0] != b'\n'
}

/// Whether a transcript already carries a header record.
///
/// Scans for the record rather than reading the first line, so that this agrees
/// with [`load`], which accepts a header wherever it appears. `any` stops at the
/// first match, so the ordinary case reads one line and no more.
fn has_header(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    lines_of(BufReader::new(file))
        .any(|line| matches!(serde_json::from_str::<Record>(&line), Ok(Record::Header(_))))
}

/// A conversation read back off disk, with the two facts about *where* it lives
/// that the session alone cannot answer.
///
/// Both matter because [`load`] finds a transcript by id across every
/// workspace, so what comes back is not necessarily from the folder that is
/// open. `path` is the file to go on appending to, and `workspace` is the
/// project the conversation is about — the tree its file paths describe, and
/// the one its checkpoints are keyed by.
/// One point where a conversation changed model or backend.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Switch {
    /// How many messages preceded it, so a redrawn transcript can put it back
    /// where it happened rather than at the end.
    #[ts(type = "number")]
    pub after: usize,
    pub provider: String,
    pub model: String,
    /// Unix seconds.
    #[ts(type = "number")]
    pub at: u64,
}

/// One edit the person made to the plan, positioned the way a [`Switch`] is.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanEditMark {
    /// How many messages preceded it.
    #[ts(type = "number")]
    pub after: usize,
    /// The plan as the edit left it.
    pub steps: Vec<Step>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub edit: PlanEdit,
    /// Unix seconds.
    #[ts(type = "number")]
    pub at: u64,
}

/// Where the conversation was set to run unattended, or set back, positioned
/// the way a [`Switch`] is.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UnattendedMark {
    /// How many messages preceded it.
    #[ts(type = "number")]
    pub after: usize,
    /// Set to run unattended, rather than set back.
    pub on: bool,
    /// Unix seconds.
    #[ts(type = "number")]
    pub at: u64,
}

pub struct Loaded {
    pub session: Session,
    /// The backend this conversation was last worked on, when it has moved at
    /// least once. `None` leaves the choice to whoever is resuming it.
    pub provider: Option<String>,
    /// Where it changed model, oldest first. Empty for one that never did.
    pub switches: Vec<Switch>,
    /// Where the person edited the plan, oldest first.
    pub plan_edits: Vec<PlanEditMark>,
    /// Where it was set to run unattended or set back, oldest first.
    pub unattended: Vec<UnattendedMark>,
    /// It was planning when it was last written to. `false` for a transcript
    /// written before planning was recorded, which reopens doing.
    pub planning: bool,
    /// Where each request starts, oldest first. A turn that continued an
    /// interrupted one isn't here, and neither is any turn of a transcript
    /// written before turns had ids.
    pub turns: Vec<TurnMark>,
    /// The transcript this was read from.
    pub path: PathBuf,
    /// The workspace it was started in, from its own header.
    pub workspace: PathBuf,
}

/// Rebuilds a session from its transcript.
///
/// A line that will not parse is dropped rather than failing the load: it is
/// the turn that was in flight when the process died, and refusing to open the
/// file would lose the rest of the conversation over it. That holds wherever
/// the line sits, since an earlier build could go on appending after one.
pub fn load(id: &str) -> Result<Loaded, String> {
    read_transcript(find(id).ok_or_else(|| format!("no saved session '{id}'"))?)
}

/// [`load`], for a transcript whose file is already known. See [`listed`].
pub(crate) fn load_at(path: &Path) -> Result<Loaded, String> {
    read_transcript(path.to_path_buf())
}

/// Reads one transcript file, whoever it belongs to.
///
/// Shared by [`load`] and [`load_subagent`] rather than copied, so a delegate's
/// transcript is as tolerant of a half-written tail as its parent's — which
/// matters more for a delegate, not less: a turn interrupted mid-delegation is
/// exactly the case its transcript exists for.
fn read_transcript(path: PathBuf) -> Result<Loaded, String> {
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    let mut header: Option<Header> = None;
    let mut messages = Vec::new();
    let mut usage = TokenUsage::default();
    let mut spend = Spend::default();
    let mut switches: Vec<Switch> = Vec::new();
    let mut plan_edits: Vec<PlanEditMark> = Vec::new();
    let mut unattended: Vec<UnattendedMark> = Vec::new();
    let mut planning = false;
    let mut turns: Vec<TurnMark> = Vec::new();
    // Turns spent on the current request, the turn with no end yet, and
    // whether the last turn to end ran out of round trips.
    let mut attempts = 0u32;
    let mut open_turn: Option<String> = None;
    let mut out_of_rounds = false;

    for line in lines_of(BufReader::new(file)) {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Record>(&line) {
            Ok(Record::Header(h)) => header = Some(h),
            Ok(Record::Message(m)) => messages.push(m),
            Ok(Record::Usage(u)) => usage = u,
            Ok(Record::Spend { models }) => spend = models,
            // Positioned by how much of the conversation came before it, so a
            // reopened conversation can show where it changed model rather than
            // only what it ended on.
            Ok(Record::Model {
                provider,
                model,
                at,
            }) => switches.push(Switch {
                after: messages.len(),
                provider,
                model,
                at,
            }),
            Ok(Record::Turn { id, continues, .. }) => {
                if !continues {
                    turns.push(TurnMark {
                        id: id.clone(),
                        after: messages.len(),
                    });
                }
                attempts = if continues { attempts + 1 } else { 1 };
                open_turn = Some(id);
                out_of_rounds = false;
            }
            Ok(Record::Plan { steps, edit, at }) => plan_edits.push(PlanEditMark {
                after: messages.len(),
                steps,
                edit,
                at,
            }),
            Ok(Record::Unattended { on, at }) => unattended.push(UnattendedMark {
                after: messages.len(),
                on,
                at,
            }),
            Ok(Record::Planning { on, .. }) => planning = on,
            Ok(Record::TurnEnd { id, outcome }) => {
                if open_turn.as_deref() == Some(id.as_str()) {
                    open_turn = None;
                    // The kind `AgentError::IterationLimit` records itself as.
                    out_of_rounds = outcome == "iteration_limit";
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "skipping an unreadable transcript line");
            }
        }
    }

    // Calls written down before they ran and never answered: the process
    // died while they were running. Answered here, not replayed. See
    // `Session::owed`.
    let owed = messages
        .last()
        .filter(|m| m.role == taurus_provider::Role::Assistant && m.has_tool_use())
        .map(taurus_core::owed_results)
        .unwrap_or_default();
    let interrupted = if open_turn.is_some() {
        Some(taurus_core::Interrupted {
            attempts,
            unanswered: owed.len(),
            cause: taurus_core::Cause::Stopped,
        })
    } else if out_of_rounds {
        Some(taurus_core::Interrupted {
            attempts,
            unanswered: 0,
            cause: taurus_core::Cause::Ceiling,
        })
    } else {
        None
    };

    let header = header.ok_or_else(|| format!("{} has no header", path.display()))?;
    if header.version > FORMAT_VERSION {
        return Err(format!(
            "{} was written by a newer version of Taurus (format {} > {FORMAT_VERSION})",
            path.display(),
            header.version
        ));
    }

    Ok(Loaded {
        workspace: PathBuf::from(header.workspace),
        // The backend the conversation was last worked on. `None` for one that
        // never moved, where the header records the model but deliberately not
        // the backend that served it — see `resume_session`.
        provider: switches.last().map(|s| s.provider.clone()),
        session: Session {
            id: header.id,
            // The last switch wins. Reopening a conversation continues it on
            // the model it was last worked in, not the one it was opened with.
            model: switches
                .last()
                .map(|s| s.model.clone())
                .unwrap_or(header.model),
            messages,
            usage,
            spend,
            // Not carried across a reopen. The transcript keeps a running
            // total rather than what any one request cost, so there is nothing
            // here to restore it from — and the first request of the resumed
            // conversation measures it again anyway.
            last_request: None,
            // What was loaded is the whole transcript.
            summarized_away: 0,
            owed,
            interrupted,
            retired_tool_ids: Default::default(),
            sent_prefix: None,
        },
        switches,
        plan_edits,
        unattended,
        planning,
        turns,
        path,
    })
}

/// The messages of one turn of a saved conversation, by the id its `turn`
/// record carries: everything after that record, up to the next turn's.
///
/// `None` when the transcript has no such turn, which covers one written
/// before turns had ids.
pub fn turn_messages(session_id: &str, turn_id: &str) -> Option<Vec<Message>> {
    let file = std::fs::File::open(find(session_id)?).ok()?;
    let mut messages = Vec::new();
    let mut inside = false;
    let mut found = false;
    for line in lines_of(BufReader::new(file)) {
        match serde_json::from_str::<Record>(&line) {
            Ok(Record::Turn { id, .. }) => {
                if inside {
                    break;
                }
                inside = id == turn_id;
                found |= inside;
            }
            Ok(Record::Message(message)) if inside => messages.push(message),
            _ => {}
        }
    }
    found.then_some(messages)
}

/// Starts a new conversation as a copy of `source`'s, up to the turn named in
/// `from`, and returns what that turn asked.
///
/// Everything before the turn is copied line for line under a new header:
/// the messages, the token totals, the model switches, and the turn records.
/// Nothing at or after it is. A turn that continued an interrupted one isn't
/// a place a request starts, so the cut moves back to the turn that began it.
///
/// The delegates that ran in the copied part come too, so their cards still
/// open. The source is only read.
pub fn fork_transcript(new_id: &str, from: &ForkedFrom) -> Result<String, String> {
    if !usable_as_filename(new_id) {
        return Err(format!("'{new_id}' is not a usable session id"));
    }
    let source =
        find(&from.session).ok_or_else(|| format!("no saved session '{}'", from.session))?;
    // Lossy, like every other reader: a torn line is no reason to refuse.
    let contents = std::fs::read(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    let contents = String::from_utf8_lossy(&contents);
    let lines: Vec<&str> = contents.lines().collect();

    let (header, turns) = turn_records(&lines);
    let mut header = header.ok_or_else(|| format!("{} has no header", source.display()))?;
    let cut = turns[cut_at(&turns, &from.session, &from.turn)?].0;
    let prompt = asked(&lines[cut..]);

    let workspace = PathBuf::from(&header.workspace);
    header.id = new_id.to_string();
    header.started = now();
    header.title = None;
    header.forked_from = Some(Box::new(from.clone()));
    header.copied = Some(
        lines[..cut]
            .iter()
            .filter(|line| !matches!(serde_json::from_str::<Record>(line), Ok(Record::Header(_))))
            .count(),
    );
    let mut out = serde_json::to_string(&Record::Header(header))
        .map_err(|e| format!("could not write the fork's header: {e}"))?;
    out.push('\n');
    let mut calls: Vec<String> = Vec::new();
    for line in &lines[..cut] {
        match serde_json::from_str::<Record>(line) {
            Ok(Record::Header(_)) => continue,
            Ok(Record::Message(m)) => {
                calls.extend(m.tool_uses().map(|(id, _, _)| id.to_string()));
            }
            _ => {}
        }
        out.push_str(line);
        out.push('\n');
    }

    let target = sessions_dir()
        .join(workspace_key(&workspace))
        .join(format!("{new_id}.{EXTENSION}"));
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    crate::config::replace_file(&target, &out).map_err(|e| format!("{}: {e}", target.display()))?;

    // The delegates that ran before the cut, so a copied card still opens its
    // transcript. Best-effort: a card whose delegate didn't copy says so when
    // it's opened, and that's no reason to fail the fork.
    if let Some(dir) = subagents_dir(&from.session) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(meta) = read_meta(&path) else {
                continue;
            };
            if !meta.call.as_ref().is_some_and(|call| calls.contains(call)) {
                continue;
            }
            let Ok(text) = std::fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&text);
            let rewritten: String = text
                .split_inclusive('\n')
                .map(
                    |line| match serde_json::from_str::<Record>(line.trim_end()) {
                        Ok(Record::Header(mut child)) => {
                            child.parent = Some(new_id.to_string());
                            serde_json::to_string(&Record::Header(child))
                                .map(|mut l| {
                                    l.push('\n');
                                    l
                                })
                                .unwrap_or_else(|_| line.to_string())
                        }
                        _ => line.to_string(),
                    },
                )
                .collect();
            let copy = subagent_path(&workspace, new_id, &meta.id);
            if let Some(parent) = copy.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::config::replace_file(&copy, &rewritten);
        }
    }

    Ok(prompt)
}

/// Where a fork before `turn` would cut `session_id`'s transcript, without
/// cutting it: what [`fork_transcript`] would keep, for matching the
/// checkpoint log against before anything is written.
pub fn fork_point(session_id: &str, turn: &str) -> Result<ForkPoint, String> {
    let source = find(session_id).ok_or_else(|| format!("no saved session '{session_id}'"))?;
    // Lossy, like every other reader: a torn line is no reason to refuse.
    let contents = std::fs::read(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    let contents = String::from_utf8_lossy(&contents);
    let lines: Vec<&str> = contents.lines().collect();
    let (_, turns) = turn_records(&lines);
    let at = cut_at(&turns, session_id, turn)?;
    Ok(ForkPoint {
        turn: turns[at].1.clone(),
        before: turns[..at].iter().map(|(_, id, _)| id.clone()).collect(),
        prompt: asked(&lines[turns[at].0..]),
    })
}

/// The id of the last turn a conversation's transcript records, if it has one.
///
/// What a change made outside any turn is filed under in the checkpoint log, so
/// the log's turns stay in the transcript's order: see `Host::apply_delegate`.
pub fn last_turn_id(session_id: &str) -> Option<String> {
    let source = find(session_id)?;
    let contents = std::fs::read(&source).ok()?;
    let contents = String::from_utf8_lossy(&contents);
    let lines: Vec<&str> = contents.lines().collect();
    let (_, turns) = turn_records(&lines);
    turns.last().map(|(_, id, _)| id.clone())
}

/// A transcript's header, and each turn record's line, id, and whether it
/// continued the one before.
fn turn_records(lines: &[&str]) -> (Option<Header>, Vec<(usize, String, bool)>) {
    let mut header: Option<Header> = None;
    let mut turns = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        match serde_json::from_str::<Record>(line) {
            Ok(Record::Header(found)) if header.is_none() => header = Some(found),
            Ok(Record::Turn { id, continues, .. }) => turns.push((index, id, continues)),
            _ => {}
        }
    }
    (header, turns)
}

/// Which of `turns` a fork before `turn` stops short of. A turn that continued
/// an interrupted one isn't a place a request starts, so the cut moves back to
/// the turn that began it.
fn cut_at(turns: &[(usize, String, bool)], session: &str, turn: &str) -> Result<usize, String> {
    let mut at = turns
        .iter()
        .position(|(_, id, _)| id == turn)
        .ok_or_else(|| {
            format!(
                "the transcript of '{session}' has no turn '{turn}', so there's nowhere to fork it"
            )
        })?;
    while turns[at].2 && at > 0 {
        at -= 1;
    }
    Ok(at)
}

/// What a turn asked: the words of the first user message from its record on.
fn asked(lines: &[&str]) -> String {
    lines
        .iter()
        .find_map(|line| match serde_json::from_str::<Record>(line) {
            Ok(Record::Message(m)) if m.role == Role::User && !m.text().trim().is_empty() => {
                Some(m.text())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// A conversation's turns in order, with what each asked and what the
/// conversation had spent before it. What comparing two branches reads: their
/// turn ids say where they parted, because a fork copies its source's turn
/// records line for line, and the running usage at that point is what both
/// had spent before either went its own way.
#[derive(Clone, Debug, Default)]
pub struct Outline {
    pub turns: Vec<OutlineTurn>,
    /// The running total at the end.
    pub usage: TokenUsage,
}

/// One turn of an [`Outline`].
#[derive(Clone, Debug)]
pub struct OutlineTurn {
    pub id: String,
    /// It continued an interrupted turn rather than asking something new.
    pub continues: bool,
    /// Its question: the first user message's words. Empty for a
    /// continuation, which asks nothing of its own.
    pub asked: String,
    /// The running total as the turn began.
    pub usage_before: TokenUsage,
}

/// Reads `session_id`'s [`Outline`], without the messages.
pub fn outline(session_id: &str) -> Result<Outline, String> {
    let path = find(session_id).ok_or_else(|| format!("no saved session '{session_id}'"))?;
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut outline = Outline::default();
    for line in lines_of(BufReader::new(file)) {
        match serde_json::from_str::<Record>(&line) {
            Ok(Record::Usage(usage)) => outline.usage = usage,
            Ok(Record::Turn { id, continues, .. }) => outline.turns.push(OutlineTurn {
                id,
                continues,
                asked: String::new(),
                usage_before: outline.usage,
            }),
            Ok(Record::Message(m)) if m.role == Role::User => {
                if let Some(turn) = outline.turns.last_mut() {
                    if turn.asked.is_empty() && !turn.continues {
                        turn.asked = m.text().trim().to_string();
                    }
                }
            }
            _ => {}
        }
    }
    Ok(outline)
}

/// One thing the person asked, as the window shows it with **Edit in a fork**
/// beside it. What `taurus fork --question` numbers, so a question that only
/// read or answered can be forked from the command line as well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// Counted from 1 over the conversation's questions, oldest first.
    pub number: u32,
    /// The turn it started, which is what a fork before it names.
    pub turn: String,
    /// That turn, then each turn that continued it, in order: every id the
    /// checkpoint log could have filed its changes under.
    pub turns: Vec<String>,
    /// What was typed.
    pub asked: String,
}

/// `session_id`'s questions, oldest first.
///
/// The rule the window follows when it puts a fork button on a message: a
/// question is the first text of the user message a request starts with.
/// Everything else on the user's side of a transcript is the harness's —
/// tool results, the prompt that continues an interrupted turn, a report a
/// background delegate sent back, a hook's `[taurus]` note — and forking
/// before one of those would be forking in the middle of a request. A
/// transcript written before turns had ids has none, because there'd be no
/// telling where to cut it.
pub fn questions(session_id: &str) -> Result<Vec<Question>, String> {
    let path = find(session_id).ok_or_else(|| format!("no saved session '{session_id}'"))?;
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut questions: Vec<Question> = Vec::new();
    // A request whose question hasn't been read yet: the next message is it.
    let mut opened: Option<String> = None;
    // Whether the latest request had a question, so its continuations go
    // with it. One that had none keeps them, rather than handing them to the
    // question before it.
    let mut owned = false;
    for line in lines_of(BufReader::new(file)) {
        match serde_json::from_str::<Record>(&line) {
            Ok(Record::Turn { id, continues, .. }) if continues => {
                opened = None;
                if let (true, Some(last)) = (owned, questions.last_mut()) {
                    last.turns.push(id);
                }
            }
            Ok(Record::Turn { id, .. }) => {
                opened = Some(id);
                owned = false;
            }
            Ok(Record::Message(m)) => {
                let Some(turn) = opened.take() else {
                    continue;
                };
                if m.role != Role::User {
                    continue;
                }
                let Some(asked) = typed(&m) else {
                    continue;
                };
                owned = true;
                questions.push(Question {
                    number: questions.len() as u32 + 1,
                    turns: vec![turn.clone()],
                    turn,
                    asked: asked.to_string(),
                });
            }
            _ => {}
        }
    }
    Ok(questions)
}

/// The words a person typed into a request's first message, if any: its first
/// text block that the harness didn't write. Results owed to calls a stopped
/// process never answered ride in front of it, and a hook's notes after it.
fn typed(message: &Message) -> Option<&str> {
    message.content.iter().find_map(|block| match block {
        ContentBlock::Text { text } => {
            let text = text.trim();
            let harness = text.is_empty()
                || text.starts_with("[taurus] ")
                || text.starts_with("<background-report ")
                || text == taurus_core::CONTINUE_PROMPT
                || text == taurus_core::CEILING_CONTINUE_PROMPT;
            (!harness).then_some(text)
        }
        _ => None,
    })
}

/// The workspace a saved conversation belongs to, read from its header alone.
///
/// A cheap answer to the one question [`load`] is otherwise the only way to
/// ask. Anything reading a conversation's checkpoints has to know which project
/// they are keyed by, and reading a whole transcript — which holds every file
/// this conversation ever read — to learn one path would make listing the
/// changed files of an open conversation cost more than the turn that changed
/// them.
pub fn workspace_of(id: &str) -> Option<PathBuf> {
    meta(id).map(|meta| PathBuf::from(meta.workspace))
}

/// One conversation's listing entry, without listing the rest.
///
/// For telling a UI that this conversation has changed. The alternative is
/// re-listing the workspace, which reads the top of every transcript in it to
/// learn something about one of them.
pub fn meta(id: &str) -> Option<SessionMeta> {
    read_meta(&find(id)?)
}

/// Sessions for one workspace, or for every workspace, newest first.
pub fn list(workspace: Option<&Path>) -> Vec<SessionMeta> {
    listed(workspace)
        .into_iter()
        .map(|(meta, _)| meta)
        .collect()
}

/// [`list`], with where each transcript is.
///
/// For a caller about to read what it lists — search, and the usage report
/// across a workspace — which otherwise found each transcript again by its id,
/// a scan of every workspace's folder per conversation, and a second one for
/// `load` after the prefilter said yes.
pub(crate) fn listed(workspace: Option<&Path>) -> Vec<(SessionMeta, PathBuf)> {
    let dirs: Vec<PathBuf> = match workspace {
        Some(workspace) => vec![sessions_dir().join(workspace_key(workspace))],
        None => std::fs::read_dir(sessions_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
    };

    let mut sessions: Vec<(SessionMeta, PathBuf)> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|path| read_meta(&path).map(|meta| (meta, path)))
        .collect();

    // Descending, so the newest is first and `latest` is just the head.
    sessions.sort_by(|(a, _), (b, _)| newest_first(a, b));
    sessions
}

/// Newest first, in the same order every time for two updated in one second.
///
/// `updated` is whole seconds, so a turn that ends as another begins puts two
/// conversations in the same one. Left to the directory's order, those two
/// swap places in the rail from one listing to the next, for no reason anybody
/// looking at it could see.
fn newest_first(a: &SessionMeta, b: &SessionMeta) -> std::cmp::Ordering {
    b.updated.cmp(&a.updated).then_with(|| b.id.cmp(&a.id))
}

/// One conversation's delegates, newest first.
///
/// Empty for a conversation that delegated nothing, and for one whose delegates
/// were recorded by a build that did not keep them — both of which are the same
/// answer to the caller: there is nothing to show.
pub fn list_subagents(parent: &str) -> Vec<SessionMeta> {
    let Some(dir) = subagents_dir(parent) else {
        return Vec::new();
    };
    let mut listed: Vec<SessionMeta> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|path| read_meta(&path))
        .collect();
    listed.sort_by(newest_first);
    listed
}

/// Reads one delegate's conversation.
///
/// Scoped to its parent rather than found by id alone, because that is what a
/// delegate's id *is*: unique inside the conversation that spawned it, and not
/// something the rest of the tree indexes.
pub fn load_subagent(parent: &str, child: &str) -> Result<Loaded, String> {
    if !usable_as_filename(child) {
        return Err(format!("'{child}' is not a sub-agent id"));
    }
    let dir = subagents_dir(parent)
        .ok_or_else(|| format!("session '{parent}' has no recorded sub-agents"))?;
    let path = dir.join(format!("{SUBAGENT_PREFIX}{child}.{EXTENSION}"));
    if !path.is_file() {
        return Err(format!("no sub-agent '{child}' under session '{parent}'"));
    }
    read_transcript(path)
}

/// Locates a conversation's delegates across every workspace.
///
/// Looks for the directory rather than deriving it from the parent's
/// transcript, so delegates are still readable from a conversation whose own
/// first turn never made it to disk — the delegation runs *during* that turn,
/// and writes before it.
///
/// Public because pointing somebody at the files is a useful answer on its own:
/// there is no viewer for one of these yet, and `taurus sessions --agents`
/// prints this so the transcripts can be read with whatever is to hand.
pub fn subagents_dir(parent: &str) -> Option<PathBuf> {
    if !usable_as_filename(parent) {
        return None;
    }
    std::fs::read_dir(sessions_dir())
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(parent).join(SUBAGENT_DIR))
        .find(|path| path.is_dir())
}

/// The most recently updated session for a workspace.
pub fn latest(workspace: &Path) -> Option<SessionMeta> {
    list(Some(workspace)).into_iter().next()
}

/// Reads a listing entry without reading the whole transcript.
///
/// Bounded on purpose: a session that read a large file has a transcript to
/// match, and a listing that parses all of them for every entry would make
/// `taurus sessions` slower than the turns it is listing.
///
/// The header is looked for rather than demanded on line one, because [`load`]
/// accepts it anywhere. A listing stricter than the loader hides sessions that
/// open perfectly well when asked for by id, which is worse than either rule on
/// its own — the conversation is there, and only the one screen that would let
/// somebody reach it disagrees.
fn read_meta(path: &Path) -> Option<SessionMeta> {
    let updated = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or_default();

    let file = std::fs::File::open(path).ok()?;

    let mut header: Option<Header> = None;
    let mut title: Option<String> = None;
    // A fork's parent's first question: its title until it has one of its own.
    let mut inherited: Option<String> = None;
    // The header's line. Usually 0, but a listing reads one wherever it sits,
    // as `load` does.
    let mut header_at = 0;

    // One pass for both, stopping as soon as nothing worth finding is left. A
    // transcript normally opens with its header and reaches the first question
    // a line or two later, so this reads the top of the file and returns.
    for (index, line) in lines_of(BufReader::new(file)).enumerate() {
        // What a fork copied, the lines after its header. Read for the
        // inherited title and then passed over unparsed.
        let copied = header.as_ref().and_then(|found| found.copied).unwrap_or(0);
        let in_copy = header.is_some() && index > header_at && index <= header_at + copied;
        if in_copy && inherited.is_some() {
            continue;
        }
        match serde_json::from_str::<Record>(&line) {
            Ok(Record::Header(found)) => {
                header = Some(found);
                header_at = index;
            }
            // Tool results are skipped: a resumed turn can begin with one, and
            // titling a session with the contents of a file it happened to read
            // tells the user nothing about what they asked for. `first_text`
            // returns `None` for those, which leaves the search running.
            Ok(Record::Message(message)) if in_copy && message.role == Role::User => {
                inherited = first_text(&message);
            }
            Ok(Record::Message(message)) if title.is_none() && message.role == Role::User => {
                title = first_text(&message);
            }
            _ => {}
        }
        // A conversation somebody named needs nothing past its header, so a
        // renamed one lists off line one however long its transcript is.
        let named = header
            .as_ref()
            .is_some_and(|found| found.title.as_ref().is_some_and(|t| !t.trim().is_empty()));
        if header.is_some()
            && (named || title.is_some() || index + 1 >= header_at + TITLE_SCAN_LINES + copied)
        {
            break;
        }
    }

    let header = header?;
    if header.version > FORMAT_VERSION {
        return None;
    }

    Some(SessionMeta {
        id: header.id,
        workspace: header.workspace,
        model: header.model,
        started: header.started,
        updated,
        // A given title wins over the derived one, which is the whole point of
        // giving one. A blank one is treated as absent rather than honoured:
        // it would leave a row with nothing on it, and the first question is a
        // better answer than no answer.
        title: header
            .title
            .filter(|given| !given.trim().is_empty())
            .or(title)
            .or(inherited)
            .unwrap_or_default(),
        branch: header.branch,
        agent: header.agent,
        call: header.call,
        forked_from: header.forked_from.map(|from| *from),
    })
}

/// The first line of a message's text, shortened for a listing.
///
/// Tool results are skipped: a resumed turn can begin with one, and titling a
/// session with the contents of a file it happened to read tells the user
/// nothing about what they asked for.
fn first_text(message: &Message) -> Option<String> {
    let text = message.content.iter().find_map(|block| match block {
        ContentBlock::Text { text } => Some(text.trim()),
        _ => None,
    })?;

    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.chars().count() > TITLE_MAX_CHARS {
        Some(format!(
            "{}…",
            line.chars().take(TITLE_MAX_CHARS - 1).collect::<String>()
        ))
    } else {
        Some(line.to_string())
    }
}

/// Gives a conversation a title of its own, or takes one away.
///
/// `title` is what to call it; `None`, or anything blank, clears the override
/// so the first question titles it again. The result is the listing entry as it
/// now reads, so a caller never has to guess how the text was normalized.
///
/// # Why this rewrites a file nothing else rewrites
///
/// A transcript is append-only, and everything else here respects that. A title
/// cannot be: [`read_meta`] reads the top of the file and stops, so a rename
/// appended to the end of a long conversation would be invisible to every
/// listing that could show it. Putting it in the header is what makes a renamed
/// conversation cost a listing one line to read.
///
/// The append-only guarantee — that a crash costs the turn in progress rather
/// than the conversation — is kept by writing a complete new file beside the
/// old one and renaming it over. Until that rename the original is untouched,
/// and the rename itself either happens or does not. What a crash can leave
/// behind is a stray temporary file, which nothing reads.
///
/// Every line but the header is copied through byte for byte, terminators and
/// all. A record this version does not recognize survives being renamed by it,
/// and a torn final line — the turn that was in flight when the process died —
/// stays exactly as torn as it was, so [`load`] goes on dropping it rather than
/// finding it repaired into something it will now accept. Bytes rather than
/// text, because a tear can land inside a multi-byte character. The next record
/// appended gets a newline in front of it, which ends the torn line and changes
/// nothing in it.
pub fn rename(id: &str, title: Option<&str>) -> Result<SessionMeta, String> {
    let path = find(id).ok_or_else(|| format!("no saved session '{id}'"))?;
    let title = title.and_then(normalize_title);

    let contents = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    // `split_inclusive` keeps each line's terminator attached, so what is
    // written back differs from what was read only where it has to.
    let mut out: Vec<u8> = Vec::with_capacity(contents.len() + 128);
    let mut renamed = false;
    for line in contents.split_inclusive(|byte| *byte == b'\n') {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        match serde_json::from_slice::<Record>(text) {
            // The first header only. A transcript has one; a file that somehow
            // has two would otherwise get a title on each and disagree with
            // itself depending on which a reader stopped at.
            Ok(Record::Header(mut header)) if !renamed => {
                header.title = title.clone();
                let encoded = serde_json::to_string(&Record::Header(header))
                    .map_err(|e| format!("could not write the title: {e}"))?;
                out.extend_from_slice(encoded.as_bytes());
                out.extend_from_slice(&line[text.len()..]);
                renamed = true;
            }
            _ => out.extend_from_slice(line),
        }
    }

    if !renamed {
        return Err(format!(
            "the transcript for '{id}' has no header, so there is nothing to title"
        ));
    }

    // Through the atomic replace: a temporary file beside this one, so the
    // rename stays within one filesystem, flushed before it is renamed over it,
    // so a power loss leaves the old transcript rather than an empty one. The
    // temporary's name starts with a dot and does not end in `.jsonl`, so
    // `list`, which scans for `.jsonl`, never mistakes a stray one for a
    // conversation.
    crate::config::replace_bytes(&path, &out).map_err(|e| format!("{}: {e}", path.display()))?;

    read_meta(&path).ok_or_else(|| format!("{} could not be read back", path.display()))
}

/// What a given title is stored as, or `None` for one that says nothing.
///
/// Held to the same shape a derived title has — one line, [`TITLE_MAX_CHARS`]
/// of it — because the two appear in the same column and a listing that let one
/// of them run three lines long would be laid out by whichever conversation had
/// the longest name.
fn normalize_title(title: &str) -> Option<String> {
    let line = title.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.is_empty() {
        return None;
    }
    if line.chars().count() > TITLE_MAX_CHARS {
        // Truncated rather than refused. The field is a text box, and a name a
        // character over the limit is not a mistake worth an error message.
        return Some(format!(
            "{}…",
            line.chars().take(TITLE_MAX_CHARS - 1).collect::<String>()
        ));
    }
    Some(line.to_string())
}

/// Erases a saved conversation.
///
/// The transcript is the conversation — there is no index to keep in step and
/// nothing else on disk refers to it — so removing the file is the whole
/// operation. Its checkpoint log is a separate tree with a separate owner, and
/// deleting that is the caller's to decide.
///
/// A session that is not there is an error rather than a quiet success: the
/// only way to ask for one is from a listing that just showed it, so a missing
/// transcript means something else removed it and the user should be told
/// rather than shown a confirmation for work that did not happen.
pub fn delete(id: &str) -> Result<(), String> {
    let path = find(id).ok_or_else(|| format!("no saved session '{id}'"))?;

    // The delegates go with it. They are part of this conversation — recorded
    // under its id, unreachable once it is gone — and leaving them would turn
    // every deleted session into a directory nothing lists and nothing can
    // open. Best effort, and before the transcript rather than after: a
    // conversation whose delegates could not be removed is still deleted, but
    // one that reported success while its own transcript survived would not be.
    if let Some(dir) = path.parent().map(|parent| parent.join(id)) {
        if dir.is_dir() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                tracing::warn!(
                    path = %dir.display(),
                    error = %e,
                    "could not remove a session's sub-agent transcripts"
                );
            }
        }
    }

    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Whether an id can be put in a path at all.
///
/// Checked before it reaches the filesystem: an id is used as a filename, and
/// one carrying separators or a `..` would resolve outside the sessions tree.
/// Applied to a delegate's id as well as a conversation's — a sub-agent id
/// comes from the same generator, but it now also arrives from a frontend
/// asking to read one back.
fn usable_as_filename(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', '.'])
}

/// Whether a transcript's bytes hold `needle` anywhere at all.
///
/// The prefilter in front of [`load`], and the reason searching a workspace is
/// cheap: a conversation that does not mention the query is one file read and
/// nothing else — no records parsed, no messages built. Only a file that
/// answers yes is worth rebuilding to find out *where*.
///
/// `needle` must already be lowercase, and must be a string JSON writes
/// unchanged. Both are the caller's business — see [`crate::search`], which is
/// where the reasoning about escaping lives. This is here rather than there
/// because it reads a transcript file, and this module is the one that knows
/// where transcripts are and what they are called.
///
/// A file that cannot be read answers `true`, so an unreadable transcript is
/// passed on to `load` to fail there rather than being silently reported as
/// not matching.
pub(crate) fn mentions_at(path: &Path, needle: &str) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => bytes
            .split(|&byte| byte == b'\n')
            .any(|line| line_mentions(line, needle)),
        Err(_) => true,
    }
}

/// Whether one line of a transcript holds `needle`, as lowercasing the line
/// would find it.
///
/// A line at a time, because a query cannot span two: a transcript line is one
/// JSON record, and JSON writes a newline inside a string as `\n`, which a
/// query that survives JSON unchanged cannot contain. Lowercasing the whole
/// file made a second copy of every transcript on every keystroke. An all-ASCII
/// line — most of them — is compared ignoring ASCII case, which for ASCII is
/// exactly what lowercasing gives; any other line is lowercased, lossily, as
/// the file was, since a corrupt byte in one transcript is not a reason to stop
/// searching the rest.
fn line_mentions(line: &[u8], needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if line.is_ascii() {
        let needle = needle.as_bytes();
        return line
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    String::from_utf8_lossy(line)
        .to_lowercase()
        .contains(needle)
}

/// Locates a transcript by id across every workspace.
fn find(id: &str) -> Option<PathBuf> {
    if !usable_as_filename(id) {
        return None;
    }
    let filename = format!("{id}.{EXTENSION}");
    std::fs::read_dir(sessions_dir())
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&filename))
        .find(|path| path.is_file())
}

/// A transcript the agent loop records into while its owner holds onto it.
///
/// For a caller that keeps its [`SessionLog`] between turns and wants the
/// loop to write as it goes, rather than once the turn is over: the CLI. The
/// app has its own, which also tells the window about a new conversation.
pub struct SharedLog(pub Arc<Mutex<SessionLog>>);

#[async_trait]
impl TurnRecorder for SharedLog {
    async fn record(&self, session: &Session) {
        let mut log = self.0.clone().lock_owned().await;
        let pending = log.unrecorded(session);
        // A round is many lines, so off the runtime carrying the stream.
        let _ = tokio::task::spawn_blocking(move || log.record_unrecorded(pending)).await;
    }

    // Off the runtime, as the app's are: a turn's end syncs the file to disk,
    // and on a slow disk that held a worker the stream shares.
    async fn turn_started(&self, id: &str, continues: bool) {
        let mut log = self.0.clone().lock_owned().await;
        let id = id.to_string();
        let _ = tokio::task::spawn_blocking(move || log.start_turn(&id, continues)).await;
    }

    async fn turn_ended(&self, id: &str, outcome: &str) {
        let mut log = self.0.clone().lock_owned().await;
        let (id, outcome) = (id.to_string(), outcome.to_string());
        let _ = tokio::task::spawn_blocking(move || log.end_turn(&id, &outcome)).await;
    }
}

/// Keeps a conversation's delegates, under the conversation that spawned them.
///
/// Built per turn by `Host::build_agent`, so the CLI and the desktop
/// app cannot disagree about whether delegation is recorded — the same reason
/// the rest of a turn's wiring is built there.
///
/// A no-trace mode, when there is one, turns this off with [`Self::disabled`]:
/// a session the user asked not to record must not leave its delegates behind,
/// which is precisely the kind of thing that gets missed when two layers each
/// decide separately what to write.
pub struct SubagentLogs {
    workspace: PathBuf,
    parent: String,
    off: bool,
}

impl SubagentLogs {
    pub fn new(workspace: PathBuf, parent: impl Into<String>) -> Self {
        Self {
            workspace,
            parent: parent.into(),
            off: false,
        }
    }

    /// A recorder that writes nowhere.
    pub fn disabled() -> Self {
        Self {
            workspace: PathBuf::new(),
            parent: String::new(),
            off: true,
        }
    }
}

#[async_trait]
impl SubagentRecorder for SubagentLogs {
    async fn open(
        &self,
        agent_type: &str,
        child: &Session,
        call: Option<&str>,
    ) -> Option<Arc<dyn TurnRecorder>> {
        if self.off {
            return None;
        }
        Some(Arc::new(SubagentLog {
            log: Arc::new(Mutex::new(SessionLog::for_subagent(
                child,
                &self.workspace,
                &self.parent,
                agent_type,
                call,
            ))),
        }))
    }
}

/// One delegate's transcript.
///
/// A lock per child rather than one across all of them: delegates run
/// concurrently, they write to separate files, and a shared lock would make
/// each one wait on the others' disks for nothing.
struct SubagentLog {
    log: Arc<Mutex<SessionLog>>,
}

#[async_trait]
impl TurnRecorder for SubagentLog {
    async fn record(&self, session: &Session) {
        // Nothing watches a delegate's transcript while it is being written, so
        // there is nobody to tell that it now exists. Written on a blocking
        // thread, as the conversation's own is: a delegate runs inside a turn,
        // on the runtime that turn's stream shares.
        let mut log = self.log.clone().lock_owned().await;
        let pending = log.unrecorded(session);
        let _ = tokio::task::spawn_blocking(move || log.record_unrecorded(pending)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_matched_as_lowercasing_it_would_match_it() {
        assert!(line_mentions(b"Fix The TRUST banner", "trust banner"));
        assert!(!line_mentions(b"fix the trust bar", "trust banner"));
        assert!(line_mentions("École normale".as_bytes(), "école"));
        // A character outside ASCII that lowercases into it.
        assert!(line_mentions("300 \u{212A}elvin".as_bytes(), "kelvin"));
        // An ASCII line cannot hold a needle that is not.
        assert!(!line_mentions(b"ecole", "école"));
    }

    #[test]
    fn a_transcript_it_cannot_read_is_passed_on_rather_than_ruled_out() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, "{\"text\":\"trust\"}\n{\"text\":\"Banner\"}\n").unwrap();
        assert!(mentions_at(&path, "banner"));
        assert!(!mentions_at(&path, "rail"));
        assert!(mentions_at(&dir.path().join("missing.jsonl"), "anything"));
    }

    #[test]
    fn conversations_updated_in_the_same_second_keep_their_places() {
        let meta = |id: &str, updated| SessionMeta {
            id: id.to_string(),
            workspace: String::new(),
            model: String::new(),
            started: 0,
            updated,
            title: String::new(),
            branch: None,
            agent: None,
            call: None,
            forked_from: None,
        };
        let ids = |listed: &[SessionMeta]| listed.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        // The same three, found in two different directory orders.
        let mut one = vec![meta("a", 5), meta("b", 5), meta("c", 9)];
        let mut other = vec![meta("b", 5), meta("c", 9), meta("a", 5)];
        one.sort_by(newest_first);
        other.sort_by(newest_first);
        assert_eq!(ids(&one), ["c", "b", "a"]);
        assert_eq!(ids(&one), ids(&other));
    }
    use crate::testing::isolated_home;

    fn session_with(id: &str, turns: &[&str]) -> Session {
        let mut session = Session::new("test-model");
        session.id = id.to_string();
        for text in turns {
            session.push(Message::user(*text));
            session.push(Message::assistant("ok"));
        }
        session
    }

    #[test]
    fn a_new_conversation_is_listed_after_its_first_turn() {
        // What the app does with a new conversation: create its log, write the
        // first round, and list the workspace. On Windows every write here was
        // skipped, because the lock it took first always failed, so a new
        // conversation never reached the rail and was gone after a restart.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("fresh1", &["hello"]);
        let mut log = SessionLog::create(&session, workspace, None);
        assert!(
            log.record(&session),
            "the first round creates the transcript"
        );
        let listed = list(Some(workspace));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "fresh1");
        assert_eq!(load("fresh1").unwrap().session.messages.len(), 2);
    }

    #[test]
    fn the_transcript_is_opened_so_it_can_be_locked_and_read() {
        // Windows' LockFileEx refuses a handle opened for appending alone; it
        // needs read or write access. Reading through it is the portable proof
        // of the read access the lock depends on there, and the in-lock checks
        // read through this same handle, since Windows locks are mandatory.
        let _home = isolated_home();
        let session = session_with("readable1", &["hello"]);
        let mut log = SessionLog::create(&session, Path::new("/tmp/project"), None);
        assert!(log.record(&session));
        let mut file = log.open().expect("opens");
        file.lock().expect("locks");
        let shape = Shape::of_file(&mut file).expect("reads through the locked handle");
        assert!(shape.lines >= 3, "{shape:?}");
        assert!(!ends_mid_line_in(&mut file));
    }

    #[test]
    fn a_session_survives_the_process_that_wrote_it() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        let mut session = session_with("abc123", &["first question"]);
        session.add_usage(
            "ollama",
            "test-model",
            TokenUsage {
                input_tokens: 10,
                output_tokens: 4,
                ..Default::default()
            },
        );
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        let loaded = load("abc123")
            .expect("the transcript should reload")
            .session;
        assert_eq!(loaded.id, "abc123");
        assert_eq!(loaded.model, "test-model");
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.usage.total(), 14);
        assert_eq!(loaded.spend, session.spend, "by model, as well as in total");
    }

    #[test]
    fn a_delegate_keeps_its_own_transcript_under_its_parent() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/delegating");

        let parent = session_with("parent1", &["find the bug"]);
        SessionLog::create(&parent, workspace, None).record(&parent);

        let child = session_with("child1", &["search everything"]);
        let mut log = SessionLog::for_subagent(&child, workspace, "parent1", "explorer", None);
        log.record(&child);

        let loaded = load_subagent("parent1", "child1").expect("the delegate should reload");
        assert_eq!(loaded.session.id, "child1");
        assert_eq!(loaded.session.messages.len(), 2);
        // Its own file, in its parent's directory, named for what it was.
        assert!(loaded
            .path
            .ends_with("parent1/subagents/agent-child1.jsonl"));
    }

    #[test]
    fn a_delegate_does_not_list_as_a_conversation() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/notaconversation");

        let parent = session_with("parent2", &["do the thing"]);
        SessionLog::create(&parent, workspace, None).record(&parent);

        let child = session_with("child2", &["the delegated part"]);
        SessionLog::for_subagent(&child, workspace, "parent2", "explorer", None).record(&child);

        // The rail shows conversations somebody had. A delegate is part of one.
        let listed = list(Some(workspace));
        assert_eq!(listed.len(), 1, "{listed:#?}");
        assert_eq!(listed[0].id, "parent2");

        let delegates = list_subagents("parent2");
        assert_eq!(delegates.len(), 1);
        assert_eq!(delegates[0].id, "child2");
        assert_eq!(delegates[0].agent.as_deref(), Some("explorer"));
        assert_eq!(delegates[0].title, "the delegated part");
        assert_eq!(delegates[0].call, None, "recorded without one");
    }

    #[test]
    fn a_delegate_remembers_the_call_that_started_it() {
        // What lets a reopened conversation put each transcript back on its
        // card: the parent's own record never says where the child went.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/linked");
        let child = session_with("child9", &["look around"]);
        SessionLog::for_subagent(&child, workspace, "parent9", "explorer", Some("toolu_7"))
            .record(&child);

        let delegates = list_subagents("parent9");
        assert_eq!(delegates[0].call.as_deref(), Some("toolu_7"));
    }

    #[test]
    fn deleting_a_conversation_takes_its_delegates_with_it() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/deleteme");

        let parent = session_with("parent3", &["delegate this"]);
        SessionLog::create(&parent, workspace, None).record(&parent);
        let child = session_with("child3", &["work"]);
        SessionLog::for_subagent(&child, workspace, "parent3", "explorer", None).record(&child);

        delete("parent3").expect("the conversation should delete");

        assert!(load("parent3").is_err());
        assert!(load_subagent("parent3", "child3").is_err());
        // Not merely unreadable — gone. A directory nothing lists and nothing
        // can open is the thing this test exists to prevent.
        assert!(subagents_dir("parent3").is_none());
    }

    #[test]
    fn a_delegate_is_recorded_as_it_runs_not_at_the_end() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/midflight");

        // What a child looks like part-way through: one round done, more to
        // come. The process dying here must still leave the round that landed.
        let mut child = session_with("child4", &["first round"]);
        let mut log = SessionLog::for_subagent(&child, workspace, "parent4", "explorer", None);
        log.record(&child);

        let midflight = load_subagent("parent4", "child4").expect("the first round is on disk");
        assert_eq!(midflight.session.messages.len(), 2);

        child.push(Message::user("second round"));
        child.push(Message::assistant("done"));
        log.record(&child);

        let finished = load_subagent("parent4", "child4").unwrap();
        assert_eq!(
            finished.session.messages.len(),
            4,
            "appended, not rewritten"
        );
    }

    #[tokio::test]
    async fn a_disabled_recorder_declines_to_open_anything() {
        let _home = isolated_home();
        let child = session_with("child5", &["work"]);

        let off = SubagentLogs::disabled();
        assert!(off.open("explorer", &child, None).await.is_none());

        let on = SubagentLogs::new(PathBuf::from("/tmp/recording"), "parent5");
        assert!(on.open("explorer", &child, None).await.is_some());
    }

    #[test]
    fn a_delegate_id_that_would_escape_the_sessions_tree_is_refused() {
        let _home = isolated_home();

        // Both halves are used as path segments, and one of them now arrives
        // from a frontend asking to read a transcript back.
        assert!(load_subagent("../../etc", "child").is_err());
        assert!(load_subagent("parent", "../../../etc/passwd").is_err());
        assert!(subagents_dir("..").is_none());
    }

    #[test]
    fn a_listing_remembers_the_branch_the_conversation_started_on() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/branchy");

        let session = session_with("onbranch", &["do a thing"]);
        let mut log = SessionLog::create(&session, workspace, Some("feat/widgets".into()));
        log.record(&session);

        let listed = list(Some(workspace));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].branch.as_deref(), Some("feat/widgets"));
    }

    #[test]
    fn a_transcript_written_before_branches_were_recorded_still_lists() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/nobranch");

        // The literal shape of an older header: no `branch` key at all. A
        // required field here would have made every existing conversation
        // unlistable on upgrade, which is why it defaults.
        let dir = sessions_dir().join(workspace_key(workspace));
        std::fs::create_dir_all(&dir).unwrap();
        let header = serde_json::json!({
            "type": "header",
            "version": FORMAT_VERSION,
            "id": "old1",
            "workspace": workspace.display().to_string(),
            "model": "test-model",
            "started": 1,
        });
        std::fs::write(dir.join("old1.jsonl"), format!("{header}\n")).unwrap();

        let listed = list(Some(workspace));
        assert_eq!(listed.len(), 1, "an older transcript must still be listed");
        assert_eq!(listed[0].branch, None);
        load("old1").expect("and must still open");
    }

    #[test]
    fn a_session_with_no_branch_writes_no_branch_key() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/plainrepo");

        // A workspace with no repository is the common case, and its header
        // should read the same as one written before the field existed rather
        // than carrying `"branch": null` on every line.
        let session = session_with("plain1", &["hello"]);
        SessionLog::create(&session, workspace, None).record(&session);

        let path = sessions_dir()
            .join(workspace_key(workspace))
            .join("plain1.jsonl");
        let written = std::fs::read_to_string(path).unwrap();
        assert!(!written.contains("branch"), "{written}");
    }

    #[test]
    fn recording_twice_appends_only_what_is_new() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        let mut session = session_with("append1", &["one"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        session.push(Message::user("two"));
        session.push(Message::assistant("ok"));
        log.record(&session);

        let loaded = load("append1").unwrap().session;
        assert_eq!(loaded.messages.len(), 4, "a message was duplicated or lost");
    }

    #[test]
    fn a_turn_with_no_end_is_one_the_process_died_in() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = Session::new("test-model");
        session.id = "turns1".into();
        let mut log = SessionLog::create(&session, workspace, None);

        // Started before anything is on disk: held until the header is.
        log.start_turn("t1", false);
        session.push(Message::user("look"));
        log.record(&session);
        session.push(Message::assistant("done"));
        log.record(&session);
        log.end_turn("t1", "finished");
        assert!(load("turns1").unwrap().session.interrupted.is_none());

        log.start_turn("t2", false);
        session.push(Message::user("write it"));
        log.record(&session);
        // The process dies here.
        let interrupted = load("turns1").unwrap().session.interrupted;
        assert_eq!(
            interrupted,
            Some(taurus_core::Interrupted {
                attempts: 1,
                unanswered: 0,
                cause: taurus_core::Cause::Stopped,
            })
        );
    }

    #[test]
    fn each_request_is_marked_at_its_question_and_a_continuation_is_not() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = Session::new("test-model");
        session.id = "marks1".into();
        let mut log = SessionLog::create(&session, workspace, None);

        log.start_turn("t1", false);
        session.push(Message::user("look"));
        session.push(Message::assistant("done"));
        log.record(&session);
        log.end_turn("t1", "finished");
        log.start_turn("t2", false);
        session.push(Message::user("write it"));
        log.record(&session);
        log.end_turn("t2", "iteration_limit");
        log.start_turn("t3", true);
        session.push(Message::user(taurus_core::CONTINUE_PROMPT));
        log.record(&session);
        log.end_turn("t3", "finished");

        let loaded = load("marks1").unwrap();
        assert_eq!(
            loaded.turns,
            [
                TurnMark {
                    id: "t1".into(),
                    after: 0
                },
                TurnMark {
                    id: "t2".into(),
                    after: 2
                },
            ]
        );
        assert_eq!(loaded.session.messages[2].text(), "write it");

        // And where a fork at the continuation would cut: back at its request.
        let point = fork_point("marks1", "t3").unwrap();
        assert_eq!(point.turn, "t2");
        assert_eq!(point.before, ["t1"]);
        assert_eq!(point.prompt, "write it");
    }

    #[test]
    fn only_what_the_person_typed_is_numbered_as_a_question() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = Session::new("test-model");
        session.id = "questions1".into();
        let mut log = SessionLog::create(&session, workspace, None);
        let user = |blocks: Vec<ContentBlock>| Message::new(Role::User, blocks);

        // A question, then a tool call and its result: the result is the
        // user's side of the transcript, but nobody typed it.
        log.start_turn("t1", false);
        session.push(Message::user("look at main.rs"));
        session.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                "c1",
                "read_file",
                serde_json::json!({}),
            )],
        ));
        session.push(user(vec![ContentBlock::tool_result("c1", "fn main() {}")]));
        // A background delegate's report, delivered into the same turn.
        session.push(user(vec![ContentBlock::text(
            "<background-report call=\"bg1\" agent=\"explorer\">\nStatus: done.\n</background-report>",
        )]));
        session.push(Message::assistant("it's empty"));
        log.record(&session);
        log.end_turn("t1", "iteration_limit");

        // Continued: the harness's prompt, not a question.
        log.start_turn("t2", true);
        session.push(Message::user(taurus_core::CONTINUE_PROMPT));
        session.push(Message::assistant("still empty"));
        log.record(&session);
        log.end_turn("t2", "finished");

        // A question with an owed result in front and a hook's note after.
        log.start_turn("t3", false);
        session.push(user(vec![
            ContentBlock::tool_result("c0", "Outcome unknown"),
            ContentBlock::text("write a test\nfor it"),
            ContentBlock::text("[taurus] the formatter ran"),
        ]));
        session.push(Message::assistant("done"));
        log.record(&session);
        log.end_turn("t3", "finished");

        let asked = questions("questions1").unwrap();
        assert_eq!(
            asked,
            [
                Question {
                    number: 1,
                    turn: "t1".into(),
                    turns: vec!["t1".into(), "t2".into()],
                    asked: "look at main.rs".into(),
                },
                Question {
                    number: 2,
                    turn: "t3".into(),
                    turns: vec!["t3".into()],
                    asked: "write a test\nfor it".into(),
                },
            ]
        );
    }

    #[test]
    fn a_transcript_from_before_turns_had_ids_has_no_questions_to_number() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("questions2", &["go", "and again"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        assert!(questions("questions2").unwrap().is_empty());
    }

    #[test]
    fn a_turn_that_ran_out_of_rounds_reopens_as_one_to_continue() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = Session::new("test-model");
        session.id = "rounds1".into();
        let mut log = SessionLog::create(&session, workspace, None);

        log.start_turn("t1", false);
        session.push(Message::user("refactor it"));
        log.record(&session);
        log.end_turn("t1", "iteration_limit");
        let first = load("rounds1").unwrap().session.interrupted;
        assert_eq!(
            first,
            Some(taurus_core::Interrupted {
                attempts: 1,
                unanswered: 0,
                cause: taurus_core::Cause::Ceiling,
            })
        );

        // Continued, and out of rounds again: the second of three.
        log.start_turn("t2", true);
        log.end_turn("t2", "iteration_limit");
        assert_eq!(
            load("rounds1")
                .unwrap()
                .session
                .interrupted
                .unwrap()
                .attempts,
            2
        );

        // Any other ending leaves nothing to continue: a stall is a model
        // going in circles, which more rounds don't fix.
        log.start_turn("t3", true);
        log.end_turn("t3", "stalled");
        assert!(load("rounds1").unwrap().session.interrupted.is_none());
    }

    #[test]
    fn attempts_are_counted_across_continuations_from_disk() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = session_with("turns2", &["go"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        log.start_turn("a", false);
        session.push(Message::user("do the thing"));
        log.record(&session);
        // Died; continued; died again.
        log.start_turn("b", true);
        session.push(Message::user(taurus_core::CONTINUE_PROMPT));
        log.record(&session);
        let first = load("turns2").unwrap().session.interrupted.unwrap();
        assert_eq!(first.attempts, 2);
        assert!(first.can_continue());

        log.start_turn("c", true);
        let spent = load("turns2").unwrap().session.interrupted.unwrap();
        assert_eq!(spent.attempts, 3);
        assert!(!spent.can_continue(), "three turns is all one request gets");

        // A message you type is a new request.
        log.end_turn("c", "finished");
        log.start_turn("d", false);
        assert_eq!(
            load("turns2")
                .unwrap()
                .session
                .interrupted
                .unwrap()
                .attempts,
            1
        );
    }

    #[test]
    fn calls_written_down_before_they_ran_are_owed_results() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = session_with("turns3", &["go"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.start_turn("t", false);
        session.push(Message::new(
            Role::Assistant,
            vec![
                ContentBlock::ToolUse {
                    id: "c1".into(),
                    name: "run_command".into(),
                    input: serde_json::json!({ "command": "make install" }),
                    signature: None,
                },
                ContentBlock::ToolUse {
                    id: "c2".into(),
                    name: "edit_file".into(),
                    input: serde_json::json!({ "path": "a.rs" }),
                    signature: None,
                },
            ],
        ));
        log.record(&session);

        let loaded = load("turns3").unwrap().session;
        assert_eq!(loaded.interrupted.as_ref().unwrap().unanswered, 2);
        let owed: Vec<String> = loaded
            .owed
            .iter()
            .map(|b| match b {
                ContentBlock::ToolResult { content, .. } => content.to_text().into_owned(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(owed[0].contains("`make install`"), "{}", owed[0]);
        assert!(owed[1].contains("`a.rs`"), "{}", owed[1]);
    }

    #[test]
    fn the_round_after_a_compaction_is_written_down() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        // one, ok, two, ok
        let mut session = session_with("compact1", &["one", "two"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        // The first two become a summary.
        session.summarize_front(2, Message::user("Summary: one, two."));
        session.push(Message::user("five"));
        session.push(Message::assistant("ok"));
        log.record(&session);

        // And a second compaction, which drops the first summary with the rest.
        session.summarize_front(3, Message::user("Summary: up to four."));
        session.push(Message::user("six"));
        log.record(&session);

        let loaded = load("compact1").unwrap().session;
        let texts: Vec<String> = loaded.messages.iter().map(|m| m.text()).collect();
        assert_eq!(
            texts,
            ["one", "ok", "two", "ok", "five", "ok", "six"],
            "the transcript keeps what was summarized, never the summary, and \
             loses nothing written after it"
        );
    }

    #[test]
    fn a_resumed_session_does_not_rewrite_the_history_it_loaded() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        let session = session_with("resume1", &["one", "two"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        let loaded = load("resume1").unwrap();
        let mut resumed = SessionLog::resume(&loaded);
        let mut session = loaded.session;
        session.push(Message::user("three"));
        resumed.record(&session);

        assert_eq!(load("resume1").unwrap().session.messages.len(), 5);
    }

    #[test]
    fn two_writers_on_one_conversation_do_not_splice_it() {
        // The app has a conversation open and the CLI resumes it: both start
        // from the same transcript, and each appends from where it loaded.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("both1", &["one"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        let loaded = load("both1").unwrap();
        let mut app = SessionLog::resume(&loaded);
        let mut cli = SessionLog::resume(&loaded);
        let (mut in_app, mut in_cli) = (loaded.session.clone(), loaded.session);

        in_cli.push(Message::user("from the cli"));
        cli.record(&in_cli);
        // The app's next round finds lines it didn't write, and leaves them.
        in_app.push(Message::user("from the app"));
        app.record(&in_app);
        in_app.push(Message::user("and again"));
        app.record(&in_app);

        let texts: Vec<String> = load("both1")
            .unwrap()
            .session
            .messages
            .iter()
            .map(|m| m.text())
            .collect();
        assert_eq!(
            texts.last().map(String::as_str),
            Some("from the cli"),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("from the app")),
            "{texts:?}"
        );

        // The writer that got there first carries on.
        in_cli.push(Message::user("still the cli"));
        cli.record(&in_cli);
        let last = load("both1")
            .unwrap()
            .session
            .messages
            .last()
            .unwrap()
            .text();
        assert_eq!(last, "still the cli");
    }

    #[test]
    fn a_rename_between_rounds_is_not_another_writer() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let mut session = session_with("named1", &["one"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        rename("named1", Some("A much longer title than before")).unwrap();
        session.push(Message::user("two"));
        log.record(&session);
        let loaded = load("named1").unwrap();
        assert_eq!(loaded.session.messages.last().unwrap().text(), "two");
    }

    #[test]
    fn a_deleted_session_is_gone_from_the_listing_and_from_disk() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        for id in ["keep1", "drop1"] {
            let session = session_with(id, &["a question"]);
            let mut log = SessionLog::create(&session, workspace, None);
            log.record(&session);
        }

        delete("drop1").expect("a listed session should delete");

        assert!(load("drop1").is_err(), "the transcript is still readable");
        let ids: Vec<String> = list(Some(workspace)).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["keep1"], "the listing still offers a deleted session");
    }

    #[test]
    fn deleting_a_session_that_is_not_there_says_so() {
        // The only way to ask is from a listing that just showed it, so a
        // missing transcript means something else took it — and reporting
        // success would confirm work that did not happen.
        let _home = isolated_home();
        assert!(delete("never-existed").is_err());
    }

    #[test]
    fn an_id_that_would_escape_the_sessions_tree_deletes_nothing() {
        let _home = isolated_home();
        for id in ["../../etc/passwd", "..", "", "a/b"] {
            assert!(delete(id).is_err(), "'{id}' was accepted as a session id");
        }
    }

    #[test]
    fn a_torn_final_line_costs_the_last_turn_and_nothing_else() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");

        let session = session_with("torn1", &["a question"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        // What a process killed mid-write leaves behind.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(log.path())
            .unwrap();
        file.write_all(br#"{"type":"message","role":"user","cont"#)
            .unwrap();
        drop(file);

        let loaded = load("torn1")
            .expect("a torn tail must not fail the load")
            .session;
        assert_eq!(loaded.messages.len(), 2);
    }

    #[test]
    fn listing_is_scoped_to_a_workspace_and_titled_by_the_first_question() {
        let _home = isolated_home();
        let mine = Path::new("/tmp/mine");
        let theirs = Path::new("/tmp/theirs");

        for (id, workspace, question) in [
            ("s1", mine, "summarize the readme"),
            ("s2", theirs, "fix the build"),
        ] {
            let session = session_with(id, &[question]);
            let mut log = SessionLog::create(&session, workspace, None);
            log.record(&session);
        }

        let listed = list(Some(mine));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "s1");
        assert_eq!(listed[0].title, "summarize the readme");
        assert_eq!(listed[0].model, "test-model");

        assert_eq!(list(None).len(), 2, "every workspace, unscoped");
    }

    #[test]
    fn a_given_title_replaces_the_one_derived_from_the_first_question() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/named");
        let session = session_with("n1", &["fix the flaky test"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        assert_eq!(list(Some(workspace))[0].title, "fix the flaky test");

        let renamed = rename("n1", Some("Flaky CI investigation")).unwrap();
        assert_eq!(renamed.title, "Flaky CI investigation");
        assert_eq!(list(Some(workspace))[0].title, "Flaky CI investigation");

        // And the conversation still opens, with everything that was said in
        // it — the rewrite touched one line.
        let loaded = load("n1").expect("a renamed transcript still loads");
        assert_eq!(loaded.session.messages.len(), session.messages.len());
        assert_eq!(loaded.session.messages[0].text(), "fix the flaky test");
    }

    #[test]
    fn clearing_a_title_goes_back_to_the_first_question() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/cleared");
        let session = session_with("c1", &["what does the parser do"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        rename("c1", Some("Parser tour")).unwrap();
        assert_eq!(list(Some(workspace))[0].title, "Parser tour");

        // Blank is a clear, not a blank row: the question is a better answer
        // than no answer.
        for blank in ["", "   ", "\n"] {
            let back = rename("c1", Some(blank)).unwrap();
            assert_eq!(back.title, "what does the parser do", "for {blank:?}");
        }
    }

    #[test]
    fn a_rename_keeps_every_line_it_does_not_own() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/preserved");
        let session = session_with("p1", &["one", "two"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        let path = find("p1").unwrap();
        // A record from a version that does not exist yet, and a torn final
        // line — the turn that was in flight when the process died.
        let mut raw = std::fs::read_to_string(&path).unwrap();
        raw.push_str("{\"type\":\"from_the_future\",\"whatever\":1}\n");
        raw.push_str("{\"type\":\"message\",\"role\":\"assi");
        std::fs::write(&path, &raw).unwrap();

        rename("p1", Some("Renamed")).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();

        assert!(
            after.contains("from_the_future"),
            "a record this version cannot read must survive being renamed by it"
        );
        assert!(
            after.ends_with("{\"type\":\"message\",\"role\":\"assi"),
            "a torn line must stay as torn as it was, and unterminated: {after:?}"
        );
        assert_eq!(
            after.lines().count(),
            raw.lines().count(),
            "no line was added or lost"
        );
        // `load` goes on dropping the torn tail rather than finding it repaired.
        let loaded = load("p1").expect("still loads");
        assert_eq!(loaded.session.messages.len(), 4);
    }

    #[test]
    fn a_long_title_is_shortened_rather_than_refused() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/long");
        let session = session_with("l1", &["hi"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        let long = "x".repeat(TITLE_MAX_CHARS * 2);
        let meta = rename("l1", Some(&long)).unwrap();
        assert_eq!(meta.title.chars().count(), TITLE_MAX_CHARS);
        assert!(meta.title.ends_with('…'));

        // A multi-line paste keeps its first line, the same rule a derived
        // title follows.
        let meta = rename("l1", Some("\n  the first line  \nthe second")).unwrap();
        assert_eq!(meta.title, "the first line");
    }

    #[test]
    fn renaming_something_that_is_not_there_says_so() {
        let _home = isolated_home();
        assert!(rename("nope", Some("anything")).is_err());
        // An id that could escape the sessions tree never reaches the disk.
        assert!(rename("../../etc/passwd", Some("x")).is_err());
    }

    #[test]
    fn a_conversation_reopens_on_the_model_it_was_last_worked_in() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/moved");
        let session = session_with("m1", &["start here"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        assert!(log.record_model("anthropic", "claude-opus-5"));
        let loaded = load("m1").unwrap();
        assert_eq!(loaded.session.model, "claude-opus-5");
        assert_eq!(loaded.provider.as_deref(), Some("anthropic"));

        // The last one wins, not the first.
        assert!(log.record_model("ollama", "qwen3.6:27b"));
        let loaded = load("m1").unwrap();
        assert_eq!(loaded.session.model, "qwen3.6:27b");
        assert_eq!(loaded.provider.as_deref(), Some("ollama"));

        // And the header still says where the work began, which is a different
        // fact and the one a listing shows.
        assert_eq!(list(Some(workspace))[0].model, "test-model");
    }

    #[test]
    fn a_switch_records_how_much_came_before_it() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/positioned");
        let mut session = session_with("p2", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        log.record_model("anthropic", "claude-opus-5");

        session.push(Message::user("second"));
        session.push(Message::assistant("ok"));
        log.record(&session);
        log.record_model("ollama", "qwen3.6:27b");

        let switches = load("p2").unwrap().switches;
        assert_eq!(switches.len(), 2);
        // Two messages for the first turn, four by the time of the second
        // switch — so a redrawn transcript puts each line where it happened
        // rather than both at the end.
        assert_eq!(switches[0].after, 2);
        assert_eq!(switches[0].model, "claude-opus-5");
        assert_eq!(switches[1].after, 4);
        assert_eq!(switches[1].model, "qwen3.6:27b");
    }

    #[test]
    fn a_plan_edit_reads_back_where_it_happened() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/plan-edit");
        let session = session_with("pe", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        let steps = vec![Step {
            text: "Add a test".into(),
            state: taurus_tools::view::StepState::Todo,
            active_form: None,
            check: None,
        }];
        let edit = PlanEdit {
            added: vec!["Add a test".into()],
            removed: vec![],
            reordered: false,
        };
        // Nothing on disk yet, so nothing to position it against.
        assert!(log.record_plan(&steps, &edit).is_none());

        log.record(&session);
        let mark = log.record_plan(&steps, &edit).expect("written");
        assert_eq!(mark.after, 2);

        let edits = load("pe").unwrap().plan_edits;
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].after, 2);
        assert_eq!(edits[0].steps, steps);
        assert_eq!(edits[0].edit, edit);
    }

    #[test]
    fn leaving_a_conversation_unattended_reads_back_where_it_happened() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/unattended");
        let mut session = session_with("ua", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        // Before anything is on disk there is no row to put it beside, and a
        // transcript of nothing but this would be a conversation in the rail
        // that never happened.
        assert!(log.record_unattended(true).is_none());

        log.record(&session);
        assert_eq!(log.record_unattended(true).expect("written").after, 2);
        session.push(Message::user("second"));
        session.push(Message::assistant("refused"));
        log.record(&session);
        log.record_unattended(false).expect("written");

        let marks = load("ua").unwrap().unattended;
        assert_eq!(marks.len(), 2);
        assert!(marks[0].on && marks[0].after == 2);
        assert!(!marks[1].on && marks[1].after == 4);
    }

    #[test]
    fn planning_reads_back_as_the_last_word_on_it() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/planning");
        let mut session = session_with("pl", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);

        log.record_planning(true);
        assert!(load("pl").unwrap().planning, "reopened doing");

        // Reopened, approved, and reopened again: doing.
        let mut log = SessionLog::resume(&load("pl").unwrap());
        session.push(Message::user("Approved."));
        log.record(&session);
        log.record_planning(false);
        assert!(!load("pl").unwrap().planning);
    }

    #[test]
    fn telling_a_transcript_what_it_already_says_writes_nothing() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/planning-same");
        let session = session_with("ps", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        let path = log.path().to_path_buf();
        let lines = || std::fs::read_to_string(&path).unwrap().lines().count();
        let before = lines();

        // Doing, which a transcript with no line already reads as.
        log.record_planning(false);
        assert_eq!(lines(), before);
        log.record_planning(true);
        log.record_planning(true);
        assert_eq!(lines(), before + 1);

        // And after a reopen, which starts from what the file said.
        let mut log = SessionLog::resume(&load("ps").unwrap());
        log.record_planning(true);
        assert_eq!(lines(), before + 1);
    }

    #[test]
    fn planning_before_the_first_message_goes_down_with_it() {
        // A new conversation's `/plan` comes before anything is on disk, and
        // the planning turn it starts is the one that gets interrupted.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/planning-first");
        let session = session_with("pf", &["plan it"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record_planning(true);
        assert!(!log.path().exists(), "a row in the rail nobody asked for");

        log.record(&session);
        assert!(load("pf").unwrap().planning);
    }

    #[test]
    fn a_transcript_from_before_planning_was_recorded_reopens_doing() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/planning-old");
        let session = session_with("po", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("\"planning\""), "{text}");

        assert!(!load("po").unwrap().planning);
    }

    #[test]
    fn switching_before_the_first_turn_writes_no_transcript() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/untouched");
        let session = session_with("u1", &[]);
        let mut log = SessionLog::create(&session, workspace, None);

        // Nothing has been asked yet. A line here would put a row in the rail
        // for a conversation that never happened — the same reason the header
        // is not written at creation.
        assert!(!log.record_model("anthropic", "claude-opus-5"));
        assert!(list(Some(workspace)).is_empty());

        // Instead the header the first turn writes names the model the
        // conversation is actually on.
        let session = session_with("u1", &["now ask something"]);
        log.record(&session);
        assert_eq!(list(Some(workspace))[0].model, "claude-opus-5");
    }

    #[test]
    fn a_transcript_that_changed_model_still_opens_on_a_build_that_cannot_read_the_record() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/forward");
        let session = session_with("f1", &["a question"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        log.record_model("anthropic", "claude-opus-5");

        // What an older build sees: a record it has no variant for. It skips
        // the line rather than failing the load, so the conversation opens on
        // the model in its header — a downgrade losing a fact, not a transcript
        // it cannot read. That is why this needs no format bump.
        let path = find("f1").unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let without: String = raw
            .lines()
            .filter(|line| !line.contains("\"type\":\"model\""))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_ne!(without, raw, "the switch was written as its own record");
        std::fs::write(&path, without).unwrap();

        let loaded = load("f1").unwrap();
        assert_eq!(loaded.session.model, "test-model");
        assert_eq!(loaded.session.messages.len(), 2);
        assert!(loaded.switches.is_empty());
    }

    #[test]
    fn recording_says_when_a_conversation_first_reaches_disk() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/announced");
        let session = session_with("a1", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);

        assert!(log.record(&session), "this call created the transcript");
        assert!(
            !log.record(&session),
            "a second call appended to one that already existed"
        );
    }

    #[test]
    fn two_checkouts_of_the_same_project_do_not_share_a_directory() {
        let a = workspace_key(Path::new("/home/me/src/taurus"));
        let b = workspace_key(Path::new("/home/me/work/taurus"));
        assert_ne!(a, b);
        // Still recognizable to someone browsing the directory.
        assert!(a.starts_with("taurus-"), "{a}");
        assert_eq!(a, workspace_key(Path::new("/home/me/src/taurus")));
    }

    #[test]
    fn an_id_that_would_escape_the_sessions_tree_finds_nothing() {
        let _home = isolated_home();
        for hostile in ["../../etc/passwd", "a/b", "", "..'"] {
            assert!(load(hostile).is_err(), "{hostile} was accepted");
        }
    }

    #[test]
    fn a_session_with_no_turns_writes_nothing_and_lists_as_nothing() {
        // Every model switch and every press of New conversation makes one of
        // these. Written eagerly, each left a file that listed, so the rail
        // filled with untitled rows for conversations that never happened and
        // "reopen the most recent" reopened one of them.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/empty");
        let session = session_with("empty1", &[]);
        let log = SessionLog::create(&session, workspace, None);

        assert!(
            !log.path().exists(),
            "an unused session is not a transcript"
        );
        assert!(list(Some(workspace)).is_empty());
    }

    #[test]
    fn a_session_starts_being_recorded_the_moment_it_has_a_turn() {
        // The other half of the rule above: deferring the header must not cost
        // the conversation its record, only the empty file.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/firstturn");
        let session = session_with("first1", &["a real question"]);
        SessionLog::create(&session, workspace, None).record(&session);

        let listed = list(Some(workspace));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "a real question");
        assert_eq!(load("first1").unwrap().session.messages.len(), 2);
    }

    #[test]
    fn a_resumed_conversation_appends_to_its_own_transcript_from_anywhere() {
        // `load` finds a transcript by id across every workspace, so a resume
        // that derived the path from the open folder wrote the rest of the
        // conversation into a second file under a second key — two halves
        // listing as two conversations sharing one id.
        let _home = isolated_home();
        let home_workspace = Path::new("/tmp/its-own-folder");

        let mut session = session_with("travelled1", &["started here"]);
        SessionLog::create(&session, home_workspace, None).record(&session);

        let loaded = load("travelled1").unwrap();
        assert_eq!(loaded.workspace, home_workspace);

        let mut log = SessionLog::resume(&loaded);
        session.push(Message::user("continued from elsewhere"));
        session.push(Message::assistant("ok"));
        log.record(&session);

        assert_eq!(
            list(Some(home_workspace)).len(),
            1,
            "the conversation must not have been forked into a second file"
        );
        assert_eq!(load("travelled1").unwrap().session.messages.len(), 4);
    }

    #[test]
    fn a_disabled_log_writes_nothing() {
        let _home = isolated_home();
        let mut log = SessionLog::disabled();
        log.record(&session_with("nope", &["secret"]));
        assert!(list(None).is_empty());
    }

    /// Puts a file where a workspace's transcript directory belongs, so
    /// `create_dir_all` fails and every write to it fails with it.
    ///
    /// Portable, unlike permission bits, and it models the case that matters:
    /// writes failing from the very first one, before any header exists.
    fn block_writes(workspace: &Path) -> PathBuf {
        let dir = sessions_dir().join(workspace_key(workspace));
        std::fs::create_dir_all(dir.parent().expect("sessions dir has a parent")).unwrap();
        std::fs::write(&dir, "in the way").unwrap();
        dir
    }

    #[test]
    fn a_failed_first_write_does_not_cost_the_whole_conversation() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/blocked");
        let obstruction = block_writes(workspace);

        let mut session = session_with("blocked1", &["first question"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        assert!(
            load("blocked1").is_err(),
            "the write failed, so there is nothing to load yet"
        );

        // Whatever it was clears: a full disk with room again, a home that is
        // no longer read-only.
        std::fs::remove_file(&obstruction).unwrap();

        session.push(Message::user("second question"));
        session.push(Message::assistant("ok"));
        log.record(&session);

        let loaded = load("blocked1")
            .expect("the next turn must write the header it could not write before")
            .session;
        assert_eq!(
            loaded.messages.len(),
            4,
            "the turn that failed must be written too, not skipped past"
        );
        assert_eq!(loaded.model, "test-model");
        assert_eq!(
            list(Some(workspace)).len(),
            1,
            "a repaired transcript has to reach the listing, not just the loader"
        );
    }

    #[test]
    fn a_transcript_carries_exactly_one_header_however_many_turns_land() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/onceonly");

        let mut session = session_with("once1", &["one"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        session.push(Message::user("two"));
        session.push(Message::assistant("ok"));
        log.record(&session);

        let text = std::fs::read_to_string(log.path()).unwrap();
        let headers = text
            .lines()
            .filter(|line| matches!(serde_json::from_str::<Record>(line), Ok(Record::Header(_))))
            .count();
        assert_eq!(headers, 1, "the header must not be rewritten every turn");
    }

    #[test]
    fn a_listing_accepts_a_header_that_is_not_on_the_first_line() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/outoforder");

        let dir = sessions_dir().join(workspace_key(workspace));
        std::fs::create_dir_all(&dir).unwrap();

        let message =
            serde_json::to_string(&Record::Message(Message::user("the question"))).unwrap();
        let header = serde_json::to_string(&Record::Header(Header {
            version: FORMAT_VERSION,
            id: "ooo1".into(),
            workspace: workspace.display().to_string(),
            model: "test-model".into(),
            started: 1,
            branch: None,
            title: None,
            parent: None,
            agent: None,
            call: None,
            forked_from: None,
            copied: None,
        }))
        .unwrap();
        std::fs::write(dir.join("ooo1.jsonl"), format!("{message}\n{header}\n")).unwrap();

        // `load` reads a header wherever it sits, so the listing must agree. A
        // listing that is stricter hides a conversation that opens fine.
        let loaded = load("ooo1")
            .expect("load accepts a header anywhere")
            .session;
        assert_eq!(loaded.model, "test-model");

        let listed = list(Some(workspace));
        assert_eq!(
            listed.len(),
            1,
            "a session `load` can open must be listable"
        );
        assert_eq!(listed[0].title, "the question");
    }

    /// Cuts the transcript off partway through a record, as a killed process
    /// does.
    fn tear(path: &Path, fragment: &[u8]) {
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(fragment).unwrap();
    }

    #[test]
    fn a_turn_after_a_torn_line_is_still_there_on_the_next_load() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("torn2", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        tear(log.path(), br#"{"type":"message","role":"user","cont"#);

        let loaded = load("torn2").unwrap();
        let mut session = loaded.session.clone();
        let mut log = SessionLog::resume(&loaded);
        session.push(Message::user("second"));
        log.record(&session);

        let again = load("torn2").unwrap().session;
        assert_eq!(again.messages.len(), 3, "the new message must survive");
        assert_eq!(again.messages[2].text(), "second");
    }

    #[test]
    fn a_tear_inside_a_character_hides_nothing_written_after_it() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("torn3", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        // The first byte of a two-byte character, and no more of it.
        tear(log.path(), b"{\"type\":\"message\",\"text\":\"caf\xC3");

        let loaded = load("torn3").unwrap();
        let mut session = loaded.session.clone();
        let mut log = SessionLog::resume(&loaded);
        session.push(Message::user("second"));
        log.record(&session);

        let again = load("torn3").unwrap().session;
        assert_eq!(again.messages.last().unwrap().text(), "second");
        assert_eq!(meta("torn3").unwrap().title, "first");
    }

    #[test]
    fn a_bad_line_already_in_the_middle_of_a_transcript_costs_only_itself() {
        // What an older build left: a torn line with more written after it.
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("torn4", &["first", "second"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.record(&session);
        let path = log.path().to_path_buf();

        let raw = std::fs::read(&path).unwrap();
        let cut = raw.iter().position(|b| *b == b'\n').unwrap() + 1;
        let mut with_bad_line = raw[..cut].to_vec();
        with_bad_line.extend_from_slice(b"{\"torn\":\"\xC3\n");
        with_bad_line.extend_from_slice(&raw[cut..]);
        std::fs::write(&path, &with_bad_line).unwrap();

        assert_eq!(load("torn4").unwrap().session.messages.len(), 4);
        assert_eq!(outline("torn4").unwrap().usage, session.usage);

        // Renaming keeps every byte but the header, including that line's.
        rename("torn4", Some("named")).unwrap();
        let after = std::fs::read(&path).unwrap();
        let first = after.iter().position(|b| *b == b'\n').unwrap() + 1;
        assert_eq!(&after[first..], &with_bad_line[cut..]);
        assert_eq!(meta("torn4").unwrap().title, "named");
    }

    #[test]
    fn a_transcript_with_a_bad_line_can_still_be_forked() {
        let _home = isolated_home();
        let workspace = Path::new("/tmp/project");
        let session = session_with("torn5", &["first"]);
        let mut log = SessionLog::create(&session, workspace, None);
        log.start_turn("t1", false);
        log.record(&session);
        log.end_turn("t1", "finished");
        log.start_turn("t2", false);
        tear(log.path(), b"{\"torn\":\"\xC3\n");

        let point = fork_point("torn5", "t2").unwrap();
        assert_eq!(point.before, ["t1"]);
    }
}
