//! What a command changed, for tools that cannot say in advance.
//!
//! [`crate::Tool::touches`] is a declaration, and for the file tools it is
//! enough: `write_file` names its path before it writes, so the checkpoint
//! store can read what is there first. A shell command names nothing. It can
//! `sed -i` a hundred files, delete a directory, or run a script the model
//! wrote a moment earlier, and asking it what it will do is not a question the
//! harness can put.
//!
//! So this asks afterwards, by looking. The workspace is indexed before the
//! command runs and walked again when it finishes; anything whose length or
//! modification time moved, appeared, or vanished is a change, and the contents
//! held from the first pass become its pre-image in the checkpoint log. From
//! there a rewind treats it exactly like an `edit_file` — same records, same
//! restore, same first-capture-wins rule when an earlier tool in the same turn
//! already recorded the file.
//!
//! # What it covers
//!
//! The files the search tools walk, plus the ones an ignore rule excludes by
//! name.
//!
//! Those are not the same bound, and the difference is the point. Indexing
//! `target/` and `node_modules/` would cost gigabytes on every command, and a
//! rewind that deleted build output would be a worse surprise than one that
//! leaves it alone — so a directory an ignore rule excludes is not entered.
//! But a rule that excludes a *file* costs nothing to look past, and the file
//! it usually excludes is `.env`. A command that rewrites that one is exactly
//! the command a user reaches for undo on.
//!
//! The split falls out of the walk rather than being imposed on it. Every
//! directory the walk enters is also read flat, which surfaces the entries the
//! walk itself would skip; a directory the walk never enters is never read
//! here either, because it never arrives to be read. So `.env` beside a
//! `Cargo.toml` is covered and `target/` beside it is not, with no list of
//! special names deciding which is which.
//!
//! # What it costs
//!
//! One read of every covered file before each command, bounded by the
//! constants below, and one metadata-only walk after. For a source repository
//! that is a few megabytes; the caps are what keep a workspace full of large
//! assets from turning every command into a copy of itself. A file past a cap
//! is still *detected* — detection only needs length and modification time —
//! it just has no pre-image, so a rewind reports it instead of restoring it.
//!
//! The reading is spread over a few threads, because it is nearly all of the
//! cost and a command pays it before it starts. Measured with the `sweep`
//! example: this repository 21ms to 9ms, 500 files holding 63 MB 25ms to 10ms,
//! 10,000 files holding 78 MB 210ms to 157ms. The gap between those last two is
//! the shape of the work — a sweep spends its time opening files rather than
//! reading them, which is also why only a handful of threads help. See
//! [`READ_THREADS`], which is a ceiling arrived at by measurement rather than a
//! core count.
//!
//! A turn is also rarely one command, and the commands after the first no
//! longer re-read what has not changed: [`SweepCache`] carries the pre-images
//! forward, validated against the same length and modification time the sweep
//! detects changes with. On the 10,000-file workspace above that takes a
//! command's indexing from 100ms to 36ms, and what is left is the walk rather
//! than the reading.
//!
//! So the walk is spread over threads too, and stats each file where it finds
//! it. On a large repository it is most of what a warm command pays: measured
//! with the `sweep` example on shallow clones, a second command's sweep (index
//! plus compare) went from 481ms to 226ms on vscode (21,000 files) and from
//! 702ms to 324ms on kubernetes (32,000 files). See [`WALK_THREADS`].
//!
//! Because `.env` is now held, the checkpoint log holds it too. That is why
//! [`crate::checkpoint`] keeps its logs readable by their owner and nobody
//! else: a file kept out of version control on purpose should not become
//! world-readable by being recoverable.
//!
//! # Where it is blind
//!
//! A change that moves neither length nor modification time is invisible. On a
//! filesystem with nanosecond timestamps this needs a deliberate effort; on one
//! with coarse timestamps a command that rewrites a file to the same length
//! within the same tick would slip through. Length and mtime is the comparison
//! `make` and `rsync` have always used, and reading every file twice to close
//! it would cost more than the gap is worth.
//!
//! Git's own state is not restored either, and here the sweep at least knows
//! it. `.git` is excluded from the walk, so a turn that ran `git checkout` or
//! `git reset --hard` has its files put back while `HEAD` and the index stay
//! where the command moved them — a tree matching neither commit. Snapshotting
//! the object store to fix that properly is a feature rather than a field, but
//! *noticing* costs two small reads: see [`GitState`]. A turn that moved git
//! and recorded files carries a caveat saying so, which is the difference
//! between a wrong tree and a wrong tree you were told about.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ignore::WalkState;
use std::time::SystemTime;

use crate::checkpoint::{read_state, State, Taken, TurnRecorder};
use crate::clones::{Cloner, Staged};

mod watched;
pub use watched::Watching;

/// Largest file whose contents a sweep holds.
///
/// A source file is kilobytes. Something past this is a database, a bundled
/// asset, or a checked-in binary — none of which a text pre-image could put
/// back correctly even if it were held.
pub(crate) const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Ceiling on everything one sweep holds at once, so a workspace of large text
/// files cannot turn a single command into a 2 GB allocation.
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Most files a workspace may hold and still be swept. Past this the walk
/// itself is the cost, and it would be paid before and after every command.
const MAX_FILES: usize = 50_000;

/// One file as it stood before the command ran.
struct Indexed {
    len: u64,
    /// `None` on a filesystem that will not report one, which degrades this
    /// file to a length comparison rather than failing the sweep.
    modified: Option<SystemTime>,
    /// Shared rather than owned so that [`SweepCache`] can hand the same
    /// pre-image to the next command without copying the file again. Only the
    /// handful of files that actually changed are ever cloned out of it, in
    /// [`Sweep::after`].
    before: Arc<State>,
    /// A clone of the file, for one too large or not text for `before` to
    /// hold. See [`crate::clones`].
    staged: Option<Arc<Staged>>,
}

impl Indexed {
    fn moved(&self, len: u64, modified: Option<SystemTime>) -> bool {
        self.len != len || self.modified != modified
    }
}

/// The workspace as it stood before a command, waiting to be compared with how
/// it stands after.
pub struct Sweep {
    files: HashMap<PathBuf, Indexed>,
    /// Length and mtime of every `.gitignore` and `.ignore` found, so the
    /// second pass can tell whether the rules it is walking under are the ones
    /// the first pass walked under. See [`Sweep::after`].
    ignores: HashMap<PathBuf, (u64, Option<SystemTime>)>,
    /// Where git stood, so a command that moved it can say so. See
    /// [`GitState`].
    git: Option<GitState>,
    /// Set when nothing was indexed, carrying the reason to report.
    abandoned: Option<String>,
    /// Where the second pass asks, so a watched workspace is not walked
    /// again. See [`watched`].
    cache: Option<Arc<SweepCache>>,
}

/// What a sweep found, for the caller to report.
pub struct Change {
    /// Workspace-relative paths, sorted, in the order they were recorded.
    /// Empty when nothing changed.
    pub files: Vec<String>,
    /// How many of those have no pre-image, so a rewind can only name them.
    pub unrestorable: usize,
    /// Why this sweep saw less than it should have, when that happened.
    pub caveat: Option<String>,
}

impl Change {
    fn nothing() -> Self {
        Self {
            files: Vec::new(),
            unrestorable: 0,
            caveat: None,
        }
    }

    /// What the user has to be told, or `None` when the sweep covered the call
    /// and there is nothing to say.
    ///
    /// Only ever the bad news. What was recorded successfully needs no
    /// announcement — the changed-file count and the Changes drawer are read
    /// straight off the log, and a note on every build and test run would be
    /// noise drowning the few that matter. What could *not* be recorded has
    /// nowhere else to appear, and a turn that looks undoable and is not is the
    /// failure worth interrupting for.
    pub fn warning(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.unrestorable > 0 {
            parts.push(format!(
                "{} too large to copy, so a rewind will report {} rather than restore {}.",
                count(self.unrestorable, "changed file"),
                if self.unrestorable == 1 { "it" } else { "them" },
                if self.unrestorable == 1 { "it" } else { "them" },
            ));
        }
        if let Some(caveat) = &self.caveat {
            parts.push(caveat.clone());
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// The whole picture, for a human reading a report rather than a model
    /// reading a tool result. Used by the `sweep` example.
    pub fn summary(&self) -> Option<String> {
        match (self.files.is_empty(), self.warning()) {
            (true, warning) => warning,
            (false, warning) => {
                let mut line = format!(
                    "{} changed, recorded so this turn can be undone.",
                    count(self.files.len(), "file")
                );
                if let Some(warning) = warning {
                    line.push(' ');
                    line.push_str(&warning);
                }
                Some(line)
            }
        }
    }
}

impl Sweep {
    /// Indexes the workspace as it stands, before the command runs.
    ///
    /// `cache` is what the previous command in this turn read, or `None` to
    /// read everything afresh. See [`SweepCache`].
    ///
    /// `recorder` is the turn the command records into. Where its store can
    /// clone this workspace's files, a file too large or not text to hold is
    /// cloned instead of noted. See [`crate::clones`].
    pub async fn before(
        root: &Path,
        cache: Option<Arc<SweepCache>>,
        recorder: Option<Arc<TurnRecorder>>,
    ) -> Self {
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let cloner = recorder.and_then(|recorder| recorder.cloner_blocking());
            let mut sweep = index(&root, cache.as_deref(), cloner.as_deref());
            sweep.cache = cache;
            sweep
        })
        .await
        .unwrap_or_else(|e| {
            Sweep::abandoned(format!(
                "The workspace could not be read before this command ({e}), so whatever it \
                     changes cannot be undone."
            ))
        })
    }

    fn abandoned(reason: String) -> Self {
        Self {
            files: HashMap::new(),
            ignores: HashMap::new(),
            git: None,
            abandoned: Some(reason),
            cache: None,
        }
    }

    /// Walks again, records every difference, and reports what it found.
    ///
    /// Called whether the command succeeded, failed, timed out, or was
    /// canceled. A command killed halfway through has still written whatever it
    /// wrote, and that is exactly the turn a user reaches for undo on.
    pub async fn after(self, root: &Path, recorder: &TurnRecorder) -> Change {
        self.diff(root).await.record(recorder).await
    }

    /// Walks again and works out what changed, without writing any of it down.
    ///
    /// Apart from [`Diffed::record`] for a background command, whose changes
    /// are read the moment it exits and can only be written down at the next
    /// tool call. Read then instead, they would take in whatever else changed
    /// in between and record it with this command's pre-image.
    pub async fn diff(mut self, root: &Path) -> Diffed {
        if let Some(reason) = self.abandoned.take() {
            return Diffed::abandoned(reason);
        }
        // The walk and the comparison both off the runtime. The comparison is
        // up to 50,000 lookups and a stat for every file the walk no longer
        // sees, after every command, and it ran on the worker carrying the
        // stream.
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || self.diff_now(&root))
            .await
            .unwrap_or_else(|e| {
                Diffed::abandoned(format!(
                    "Comparing the workspace after this command failed ({e}), so whatever it \
                     changed was not recorded and cannot be undone."
                ))
            })
    }

    /// [`Sweep::diff`]'s work, on a blocking thread.
    fn diff_now(self, root: &Path) -> Diffed {
        let scan = (current(root, self.cache.as_deref()), git_state(root));
        let (Some(now), git_now) = scan else {
            return Diffed::abandoned(
                "The workspace could not be read after this command, so whatever it changed was \
                 not recorded and cannot be undone."
                    .into(),
            );
        };

        // Whether the ignore rules still say what they said. A command that
        // edits `.gitignore` changes which files the second walk can even see,
        // and an entry that stops being ignored looks exactly like an entry the
        // command created. Recording those as created would let a later rewind
        // delete files that were sitting there all along, so when the rules
        // move, creations are left out and the caller is told why.
        let rules_held = self.ignores.iter().all(|(path, &stamp)| {
            now.get(path).map(|&(len, modified)| (len, modified)) == Some(stamp)
        }) && !now
            .keys()
            .any(|path| is_ignore_file(path) && !self.ignores.contains_key(path));

        let mut changed: Vec<(PathBuf, Arc<State>, Option<Arc<Staged>>)> = Vec::new();

        // Modified and deleted, both identified against the first pass's index.
        for (path, pre) in &self.files {
            let moved = match now.get(path) {
                Some(&(len, modified)) => pre.moved(len, modified),
                // Missing from the second walk is not the same as deleted. A
                // command that *adds* an ignore rule filters matching files out
                // of the walk while leaving them untouched on disk, and reading
                // absence as deletion would report them changed and copy their
                // contents into the log — which, for the file this happens to
                // most, is somebody's secrets written somewhere they never
                // asked for. So the filesystem is asked directly, and it is
                // still a real change if the file moved as well as vanished.
                None => match std::fs::metadata(path) {
                    Ok(meta) => pre.moved(meta.len(), meta.modified().ok()),
                    Err(_) => true,
                },
            };
            if moved {
                changed.push((path.clone(), pre.before.clone(), pre.staged.clone()));
            }
        }

        if rules_held {
            for path in now.keys() {
                if !self.files.contains_key(path) {
                    changed.push((path.clone(), Arc::new(State::Absent), None));
                }
            }
        }

        // Before anything is written down. Both halves above walk hash maps, so
        // without this the log — and the changed-file list the user reads out
        // of it — would come back in a different order every run.
        changed.sort_by(|(a, ..), (b, ..)| a.cmp(b));

        // Copied here and only here. The pre-image is shared with the cache and
        // with whatever the last command held, so the copy is paid for the
        // files that changed rather than for the whole workspace.
        let changed = changed
            .into_iter()
            .map(|(path, before, staged)| {
                let shown = crate::path_guard::display(root, &path);
                let before = match staged {
                    Some(staged) => Taken::Staged(staged),
                    None => {
                        Taken::State(Arc::try_unwrap(before).unwrap_or_else(|held| (*held).clone()))
                    }
                };
                (path, shown, before)
            })
            .collect();

        Diffed {
            changed,
            abandoned: None,
            rules_moved: !rules_held,
            git_moved: self.git != git_now,
        }
    }
}

/// What a sweep found changed, not yet written down. See [`Sweep::diff`].
pub struct Diffed {
    /// Each changed file: where it is, the name it is shown under, and what it
    /// held before.
    changed: Vec<(PathBuf, String, Taken)>,
    /// Why nothing could be compared at all, when that happened.
    abandoned: Option<String>,
    /// Whether an ignore rule changed between the two walks.
    rules_moved: bool,
    /// Whether git's own state moved between the two walks.
    git_moved: bool,
}

impl Diffed {
    fn abandoned(reason: String) -> Self {
        Self {
            changed: Vec::new(),
            abandoned: Some(reason),
            rules_moved: false,
            git_moved: false,
        }
    }

    /// Leaves out files something else has recorded since the first walk, by
    /// the name they are shown under. See [`crate::jobs::Jobs::claim`].
    pub fn without(mut self, claimed: &HashSet<String>) -> Self {
        if !claimed.is_empty() {
            self.changed
                .retain(|(_, shown, _)| !claimed.contains(shown));
        }
        self
    }

    /// Writes the pre-images down, and reports what was recorded.
    pub async fn record(self, recorder: &TurnRecorder) -> Change {
        if let Some(reason) = self.abandoned {
            return Change {
                caveat: Some(reason),
                ..Change::nothing()
            };
        }

        let mut unrestorable = self
            .changed
            .iter()
            .filter(|(_, _, before)| matches!(before, Taken::State(State::Opaque { .. })))
            .count();
        let mut files = Vec::with_capacity(self.changed.len());
        let mut held = Vec::with_capacity(self.changed.len());
        for (path, shown, before) in self.changed {
            files.push(shown);
            held.push((path, before));
        }
        // In one write however many there are — a formatter run changes
        // thousands. A path an earlier tool in this turn already recorded is
        // dropped silently, which is the behavior that wants keeping: the
        // earlier pre-image is the older one.
        unrestorable += recorder.capture_many(held).await;

        let mut caveats = Vec::new();
        // Narrower than the others on purpose: what was recorded is still
        // sound, and saying otherwise would be its own kind of wrong.
        if self.rules_moved {
            caveats.push(
                "An ignore rule changed while this command ran, so files it created were left \
                 out and a rewind will not delete them. What it modified or deleted was recorded \
                 as usual."
                    .to_string(),
            );
        }
        // Only when something was recorded, which is what makes this a warning
        // rather than a running commentary on git. A `git commit` that touched
        // no working-tree file leaves nothing to undo, so nothing here looks
        // undoable and there is nothing to correct. A `git checkout` that
        // rewrote half the tree is the opposite: the files come back, `HEAD`
        // does not, and the result matches neither commit.
        if !files.is_empty() && self.git_moved {
            caveats.push(
                "This command moved git's own state as well. A rewind puts the files back but \
                 leaves HEAD and the index where the command left them, so the result would match \
                 neither commit; `git reflog` is the way back to where HEAD was."
                    .to_string(),
            );
            // The same fact, written down. The caveat above reaches the model
            // at the moment the command runs, which is the wrong moment for it
            // — the person who needs it is reading a rewind plan, possibly
            // days later. See `CheckpointStore::rewind`.
            recorder.moved_git().await;
        }

        Change {
            files,
            unrestorable,
            caveat: (!caveats.is_empty()).then(|| caveats.join(" ")),
        }
    }
}

/// One file as a pass found it: where it is, its length, and its
/// modification time.
type Stamped = (PathBuf, u64, Option<SystemTime>);

/// Every file one pass covers, with the length and modification time both
/// passes compare.
///
/// The walk, plus a flat read of each directory it enters. The second half is
/// what brings in a file an ignore rule excludes by name; see the module
/// header for why a directory it excludes stays out.
///
/// Only the flat reads produce files. Every file the walk itself would yield
/// sits in a directory the walk entered, and so arrives from that directory's
/// flat read too — taking it from both would record it twice, and taking it
/// from the walk alone would miss what the flat read is there for. So each
/// file is found exactly once, by the one thread that read its directory, and
/// no thread has to ask another what it has seen.
///
/// Spread over [`WALK_THREADS`], and statted where it is found. Opening
/// directories and asking for metadata is the whole cost of a pass, and none of
/// it depends on any other directory. The order files come back in is
/// whatever the threads made of it, so a caller that needs one sorts.
///
/// `None` when the workspace holds more than [`MAX_FILES`], which is a
/// different answer from holding none.
fn sweepable(root: &Path) -> Option<Vec<Stamped>> {
    walk(root).map(|walked| walked.files)
}

/// What one walk found: the files a pass covers, and every directory it
/// entered to find them. The directories are what a watched workspace keeps
/// so that a later change can be placed without walking; see [`watched`].
struct Walked {
    files: Vec<Stamped>,
    dirs: Vec<PathBuf>,
}

/// The walk behind [`sweepable`], keeping the directories too.
fn walk(root: &Path) -> Option<Walked> {
    let found: Mutex<Vec<Stamped>> = Mutex::new(Vec::new());
    let entered: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let count = AtomicUsize::new(0);
    let over = AtomicBool::new(false);

    parallel_walker(root).run(|| {
        let (found, entered, count, over) = (&found, &entered, &count, &over);
        Box::new(move |entry| {
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_dir()) {
                return WalkState::Continue;
            }
            let Ok(listing) = std::fs::read_dir(entry.path()) else {
                return WalkState::Continue;
            };

            let mut here: Vec<Stamped> = Vec::new();
            for entry in listing.flatten() {
                // Regular files only, and never a descent: an ignored directory
                // shows up here as an entry and is passed over exactly like the
                // walk passes over it. A symlink belongs to whatever it points
                // at, and restoring one as text would replace the link with a
                // file.
                if !entry.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                // The walk excludes these by name and prunes them as
                // directories, which is how they usually appear. In a git
                // worktree `.git` is a regular *file* pointing elsewhere, and a
                // flat read would hand it over as ordinary content.
                if skipped(&entry.file_name()) {
                    continue;
                }
                // Read through the entry rather than the path, which on unix
                // asks relative to the directory already open. A file is not a
                // symlink here, so this is the same answer `Path::metadata`
                // gives.
                let Ok(meta) = entry.metadata() else { continue };
                here.push((entry.path(), meta.len(), meta.modified().ok()));
            }

            if count.fetch_add(here.len(), Ordering::Relaxed) + here.len() > MAX_FILES {
                over.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            if !here.is_empty() {
                match found.lock() {
                    Ok(mut found) => found.append(&mut here),
                    Err(poisoned) => poisoned.into_inner().append(&mut here),
                }
            }
            let dir = entry.into_path();
            match entered.lock() {
                Ok(mut entered) => entered.push(dir),
                Err(poisoned) => poisoned.into_inner().push(dir),
            }
            WalkState::Continue
        })
    });

    if over.load(Ordering::Relaxed) {
        return None;
    }
    Some(Walked {
        files: found
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        dirs: entered
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    })
}

/// Threads one pass walks on.
///
/// Measured on shallow clones of two large repositories, walking and statting
/// everything a pass covers: vscode (21,000 files) went from 255ms on one
/// thread to 82ms on four and 91ms on eight; kubernetes (32,000 files) from
/// 325ms to 113ms on four and 123ms on eight. As with [`READ_THREADS`], more
/// is not better past four — the threads end up waiting on the same filesystem.
const WALK_THREADS: usize = 4;

/// The first pass: everything, with contents where they fit.
///
/// The reading is spread across threads because it is the whole cost of a
/// sweep and every command pays it: on a 10,000-file workspace the walk is
/// about 30ms and reading what it found was about 170ms, done one file after
/// another on a machine with cores sitting idle. Nothing here needs to be
/// sequential — the files are independent, and the one decision that is not
/// (which of them fit under the byte cap) is made before any read starts.
fn index(root: &Path, cache: Option<&SweepCache>, cloner: Option<&Cloner>) -> Sweep {
    let found = match cache {
        Some(cache) => cache.watched.files(root),
        None => sweepable(root),
    };
    let Some(mut stamped) = found else {
        return Sweep::abandoned(format!(
            "This workspace holds more than {MAX_FILES} files, too many to record a command's \
             changes against, so this one cannot be undone."
        ));
    };

    // The byte cap decides which files are held and which are only noted, so
    // the order it walks them in decides what a rewind can put back. A
    // directory walk does not promise an order, and a parallel one changes it
    // every run; sorting means the same workspace makes the same choice twice,
    // and that a caveat about a file is reproducible rather than a coin toss.
    // The lengths the cap needs came with the walk.
    stamped.sort_by(|(a, ..), (b, ..)| a.cmp(b));

    // What each file gets, decided in order and in one thread: everything
    // below either reads a file or does not, and none of it can change what
    // another file was allowed.
    let mut held: u64 = 0;
    let mut states: Vec<Option<Arc<State>>> = Vec::with_capacity(stamped.len());
    for (_, len, _) in &stamped {
        states.push(if *len > MAX_FILE_BYTES {
            Some(Arc::new(State::Opaque {
                reason: format!(
                    "was {} when it was recorded, above the {} a checkpoint holds",
                    bytes(*len),
                    bytes(MAX_FILE_BYTES)
                ),
            }))
        } else if held + len > MAX_TOTAL_BYTES {
            Some(Arc::new(State::Opaque {
                reason: format!(
                    "was not held: this workspace has more than {} of files to record before a \
                     command runs",
                    bytes(MAX_TOTAL_BYTES)
                ),
            }))
        } else {
            held += len;
            // Filled in by the read below. `None` is "this one is wanted",
            // which is what the pass reads to know what to do.
            None
        });
    }

    // Whatever the last command in this turn already read and can vouch for,
    // before anything is opened. What is left `None` after this is the part of
    // the workspace that genuinely has to be read.
    if let Some(cache) = cache {
        cache.fill(&stamped, &mut states);
    }

    read_held(&stamped, &mut states);

    // What couldn't be held is cloned, where it can be: a file past the caps,
    // or one that isn't text. A clone the last command made of the same
    // version is used again, so each version is cloned once.
    let mut staged: Vec<Option<Arc<Staged>>> = vec![None; stamped.len()];
    if let Some(cloner) = cloner {
        if let Some(cache) = cache {
            cache.fill_staged(&stamped, &states, &mut staged);
        }
        stage(cloner, &stamped, &states, &mut staged);
    }

    if let Some(cache) = cache {
        cache.keep(&stamped, &states, &staged);
    }

    let mut files = HashMap::with_capacity(stamped.len());
    let mut ignores = HashMap::new();

    for (((path, len, modified), before), staged) in stamped.into_iter().zip(states).zip(staged) {
        if is_ignore_file(&path) {
            ignores.insert(path.clone(), (len, modified));
        }
        files.insert(
            path,
            Indexed {
                len,
                modified,
                // Every `None` was filled by `read_held`. Treating a leftover
                // as unreadable rather than unwrapping keeps a bug here to a
                // file a rewind reports instead of a panic mid-turn.
                before: before.unwrap_or_else(|| {
                    Arc::new(State::Opaque {
                        reason: "was not read when it was recorded".into(),
                    })
                }),
                staged,
            },
        );
    }

    Sweep {
        files,
        ignores,
        git: git_state(root),
        abandoned: None,
        cache: None,
    }
}

/// What the last command in this turn read, so the next one need not read it
/// again.
///
/// A turn is rarely one command. A model builds, reads the failure, edits,
/// builds again, runs the tests — and every one of those used to re-read the
/// whole workspace before it started, because a sweep has to hold a pre-image
/// of a file *before* something writes to it. Fifteen commands, fifteen reads
/// of the same unchanged tree.
///
/// The second pass of every sweep already computes the thing that makes this
/// unnecessary: it stats the whole workspace after the command to find what
/// moved. So a file whose length and modification time are what they were when
/// it was last read has not changed, and the copy already in hand is still its
/// pre-image. The next command stats, matches, and opens nothing.
///
/// # What it is validated on
///
/// Length and modification time — the same comparison the sweep itself uses to
/// decide what a command changed, and the same one `make` and `rsync` have
/// always used. That is deliberate: a cache trusted on a *weaker* signal than
/// the detection around it would be a new way to be wrong, and this one can
/// only be stale where the sweep was already blind.
///
/// It does widen that blind spot, and the widening is worth stating plainly.
/// A change that moves neither length nor timestamp is invisible to a sweep
/// either way — but without this cache the *next* command would still read the
/// file and hold its true contents, so a later, visible change to it would be
/// recorded against a correct pre-image. With the cache that pre-image is the
/// older one. It takes a same-length, same-timestamp rewrite between two
/// commands to reach, which needs deliberate effort on a filesystem with
/// fine-grained timestamps. See `docs/known-gaps.md`.
///
/// # What it costs
///
/// The pre-images it holds, which one sweep already bounds to
/// [`MAX_TOTAL_BYTES`]. They are shared rather than copied — this holds the
/// same [`Arc`]s the live sweep does — so the cache is a map of pointers, and
/// the memory is the one copy of the workspace a sweep was going to make
/// anyway. What changes is that it stays held rather than being dropped and
/// rebuilt between commands — and where the host holds it, for as long as the
/// workspace is open. So up to [`MAX_TOTAL_BYTES`] of pre-images stays resident
/// between turns, which is the price of a turn's first command reading only
/// what changed since the last one instead of the whole workspace again.
#[derive(Default)]
pub struct SweepCache {
    held: Mutex<HashMap<PathBuf, Cached>>,
    /// Clones of the files `held` couldn't take, on the same terms: used again
    /// while the file's length and modification time are what they were. Each
    /// is a file in the checkpoint store's stage, removed when nothing holds it.
    staged: Mutex<HashMap<PathBuf, StagedCopy>>,
    /// The workspace's watcher, once a sweep has started one. See [`watched`].
    watched: watched::Slot,
}

/// One file's staged clone, and what has to still be true for it to be usable.
struct StagedCopy {
    len: u64,
    modified: Option<SystemTime>,
    staged: Arc<Staged>,
}

/// One file's pre-image, and what has to still be true for it to be usable.
struct Cached {
    len: u64,
    modified: Option<SystemTime>,
    state: Arc<State>,
}

impl SweepCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets go of everything held, for a workspace being left.
    ///
    /// Its paths are absolute, so nothing here could match the next
    /// workspace's files; holding them would only keep the last one's
    /// contents in memory.
    pub fn clear(&self) {
        match self.held.lock() {
            Ok(mut held) => held.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        match self.staged.lock() {
            Ok(mut staged) => staged.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        self.watched.clear();
    }

    /// Whether sweeps in `root` are answered from a file watcher, and if not,
    /// why. The first sweep in a workspace starts one on a thread of its own;
    /// sweeps walk until it is ready.
    pub fn watching(&self, root: &Path) -> Watching {
        self.watched.watching(root)
    }

    /// Fills in every wanted slot the cache can still vouch for.
    ///
    /// A slot is wanted when it is `None` — the plan decided this file should
    /// be held and has not read it yet. Slots already carrying a reason the
    /// file was *not* held are left alone: they were decided under this
    /// sweep's byte cap, and a cached copy would smuggle a file past it.
    fn fill(
        &self,
        stamped: &[(PathBuf, u64, Option<SystemTime>)],
        states: &mut [Option<Arc<State>>],
    ) {
        // A poisoned lock means a previous holder panicked mid-update. The
        // entries are independent and each is validated before use, so reading
        // through it is safe; refusing would cost the turn its cache for the
        // life of the process over a fault that touched one entry.
        let held = match self.held.lock() {
            Ok(held) => held,
            Err(poisoned) => poisoned.into_inner(),
        };

        for ((path, len, modified), state) in stamped.iter().zip(states) {
            if state.is_some() {
                continue;
            }
            if let Some(cached) = held.get(path) {
                if cached.len == *len && cached.modified == *modified {
                    *state = Some(Arc::clone(&cached.state));
                }
            }
        }
    }

    /// Fills in a staged clone for every file that couldn't be held and still
    /// has the length and modification time its cached clone was made at.
    fn fill_staged(
        &self,
        stamped: &[(PathBuf, u64, Option<SystemTime>)],
        states: &[Option<Arc<State>>],
        staged: &mut [Option<Arc<Staged>>],
    ) {
        let held = match self.staged.lock() {
            Ok(held) => held,
            Err(poisoned) => poisoned.into_inner(),
        };
        for (((path, len, modified), state), slot) in stamped.iter().zip(states).zip(staged) {
            if !matches!(state.as_deref(), Some(State::Opaque { .. })) {
                continue;
            }
            if let Some(copy) = held.get(path) {
                if copy.len == *len && copy.modified == *modified {
                    *slot = Some(Arc::clone(&copy.staged));
                }
            }
        }
    }

    /// Holds on to what this sweep read, for the next command.
    ///
    /// Replaces the whole map rather than merging into it, so a file that has
    /// been deleted or has fallen outside the walk stops being held the moment
    /// it stops being swept. A cache that only ever grew would keep a
    /// workspace's worth of deleted files alive for the length of a turn.
    fn keep(
        &self,
        stamped: &[(PathBuf, u64, Option<SystemTime>)],
        states: &[Option<Arc<State>>],
        staged: &[Option<Arc<Staged>>],
    ) {
        // Replaced whole, like the map below and for the same reason: a clone
        // of a file that changed or went is a file in the stage nothing needs,
        // and dropping its last holder removes it.
        let clones: HashMap<PathBuf, StagedCopy> = stamped
            .iter()
            .zip(staged)
            .filter_map(|((path, len, modified), staged)| {
                let staged = staged.as_ref()?;
                Some((
                    path.clone(),
                    StagedCopy {
                        len: *len,
                        modified: *modified,
                        staged: Arc::clone(staged),
                    },
                ))
            })
            .collect();
        match self.staged.lock() {
            Ok(mut held) => *held = clones,
            Err(poisoned) => *poisoned.into_inner() = clones,
        }

        let mut next = HashMap::with_capacity(stamped.len());
        for ((path, len, modified), state) in stamped.iter().zip(states) {
            let Some(state) = state else { continue };
            // Only real contents are worth carrying. The rest are a sentence
            // saying why a file was not held, which the next sweep composes for
            // itself and which would otherwise pin a stale reason to a file
            // that has since shrunk under the cap.
            if matches!(**state, State::Text { .. }) {
                next.insert(
                    path.clone(),
                    Cached {
                        len: *len,
                        modified: *modified,
                        state: Arc::clone(state),
                    },
                );
            }
        }

        match self.held.lock() {
            Ok(mut held) => *held = next,
            Err(poisoned) => *poisoned.into_inner() = next,
        }
    }
}

/// How many threads read a workspace at once.
///
/// A small number, and deliberately not `available_parallelism`. What a sweep
/// spends its time on is opening files rather than reading them — 63 MB in 500
/// files reads in 10ms, and 78 MB in 10,000 files takes 143ms — so the limit is
/// the filesystem, and past a handful of readers contending for it costs more
/// than it buys. Measured on a 14-core machine, one sweep of a 10,000-file
/// workspace:
///
/// ```text
/// threads   1     2     3     4     6     8
///         210ms 144ms 143ms 155ms 217ms 335ms
/// ```
///
/// It does not plateau past four — it gets worse, and by eight it is slower
/// than doing the whole thing on one thread. So this is a ceiling rather than a
/// starting point, and raising it wants the numbers above regenerated on the
/// machine doing the raising: `cargo run -p taurus-tools --example sweep`.
///
/// Four rather than three because the shape of the workspace moves the
/// optimum — few large files peak at four, many small ones at two or three —
/// and four is within a tenth of the best on both. The cliff is well clear of
/// it either way.
const READ_THREADS: usize = 4;

/// Below this a sweep reads on the calling thread. Spawning costs more than it
/// saves on the small workspaces most sessions run in.
const PARALLEL_FROM: usize = 128;

/// Clones every file that couldn't be held and has no clone yet.
///
/// Only files whose pre-image is a reason rather than contents: past the
/// caps, not text, or unreadable (which fails to clone too, and stays a
/// reason). On a large repository that is most of it — vscode and kubernetes
/// each hold about 250 MB of files under the 1 MB cap, against the 64 MB a
/// sweep reads — so the first command in a workspace clones tens of thousands.
/// Measured on APFS: 20,000 clones took 1.8s on one thread and 0.74s on four;
/// eight, or spreading them across folders, was slower. After the first
/// command the cache hands them back and almost nothing is cloned.
fn stage(
    cloner: &Cloner,
    stamped: &[(PathBuf, u64, Option<SystemTime>)],
    states: &[Option<Arc<State>>],
    staged: &mut [Option<Arc<Staged>>],
) {
    let fill = |input: &[(PathBuf, u64, Option<SystemTime>)],
                states: &[Option<Arc<State>>],
                out: &mut [Option<Arc<Staged>>]| {
        for (((path, len, _), state), slot) in input.iter().zip(states).zip(out) {
            if slot.is_none() && matches!(state.as_deref(), Some(State::Opaque { .. })) {
                *slot = cloner.stage(path, *len).map(Arc::new);
            }
        }
    };

    let wanted = staged
        .iter()
        .zip(states)
        .filter(|(slot, state)| {
            slot.is_none() && matches!(state.as_deref(), Some(State::Opaque { .. }))
        })
        .count();
    if wanted < PARALLEL_FROM {
        fill(stamped, states, staged);
        return;
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, READ_THREADS);
    let chunk = stamped.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for ((input, states), out) in stamped
            .chunks(chunk)
            .zip(states.chunks(chunk))
            .zip(staged.chunks_mut(chunk))
        {
            scope.spawn(move || fill(input, states, out));
        }
    });
}

/// Reads every file whose slot is still `None`, leaving the rest alone.
///
/// The slots are decided before this runs and only ever written by the thread
/// holding that piece of the slice, so the work divides with no coordination:
/// no locking, no channel, and the result is the same whichever thread finishes
/// first.
fn read_held(stamped: &[(PathBuf, u64, Option<SystemTime>)], states: &mut [Option<Arc<State>>]) {
    let fill = |input: &[(PathBuf, u64, Option<SystemTime>)], out: &mut [Option<Arc<State>>]| {
        for ((path, _, _), state) in input.iter().zip(out) {
            if state.is_none() {
                *state = Some(Arc::new(read_state(path)));
            }
        }
    };

    if stamped.len() < PARALLEL_FROM {
        fill(stamped, states);
        return;
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, READ_THREADS);
    let chunk = stamped.len().div_ceil(threads).max(1);

    std::thread::scope(|scope| {
        for (input, out) in stamped.chunks(chunk).zip(states.chunks_mut(chunk)) {
            scope.spawn(move || fill(input, out));
        }
    });
}

/// The second pass: lengths and timestamps, no contents.
///
/// `None` when the workspace grew past [`MAX_FILES`] while the command ran,
/// which makes the comparison meaningless rather than merely incomplete.
fn current(
    root: &Path,
    cache: Option<&SweepCache>,
) -> Option<HashMap<PathBuf, (u64, Option<SystemTime>)>> {
    let found = match cache {
        Some(cache) => cache.watched.files(root),
        None => sweepable(root),
    };
    Some(
        found?
            .into_iter()
            .map(|(path, len, modified)| (path, (len, modified)))
            .collect(),
    )
}

/// Where git stood, in the three places a command usually moves it.
///
/// Not enough to put anything back — that would mean snapshotting the object
/// store, which is a feature rather than a field. Enough to *notice*, which is
/// what separates a rewind that leaves a tree matching neither commit from one
/// that leaves it that way and says so.
///
/// `.git` is excluded from the sweep and stays excluded: this reads it, and
/// nothing here records or restores it.
#[derive(PartialEq, Eq)]
struct GitState {
    /// `.git/HEAD`: which branch is checked out, or which commit when
    /// detached. Moved by `git checkout` and `git switch`.
    head: String,
    /// The ref `HEAD` names, read through. `git commit` and `git reset` leave
    /// `HEAD` pointing at the same branch and move the branch instead, so
    /// without this the two most common cases look like nothing happened.
    reference: Option<String>,
}

// `.git/index` is deliberately not here, though a rewind does not carry staging
// either. `git status` refreshes the index's stat cache and writes it back, and
// a model runs `git status` constantly — so watching the index would attach a
// warning to most turns that ran one alongside an edit. A caveat that appears
// on ordinary turns is one nobody reads by the time it matters. The cost is
// that a bare `git add` goes unremarked; every case that moves the working tree
// moves `HEAD` or a branch, and those are watched.

/// Reads that state, or `None` where there is no repository to read.
fn git_state(root: &Path) -> Option<GitState> {
    let dir = git_dir(root)?;
    let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;

    let reference = head
        .strip_prefix("ref:")
        .map(str::trim)
        // `HEAD` is a file in the workspace being worked on, so joining
        // whatever it holds would follow `../` wherever it liked. A ref name is
        // the only thing worth following, and it is easy to insist on.
        .filter(|name| name.starts_with("refs/") && !name.contains(".."))
        // Absent when the ref is packed rather than loose. That reads as `None`
        // both times and so reports nothing, which is the right way for this to
        // fail: git writes a loose ref whenever it moves one, so the update
        // itself is still seen.
        .and_then(|name| std::fs::read_to_string(dir.join(name)).ok());

    Some(GitState { head, reference })
}

/// The directory git keeps its state in, which is not always `.git` itself.
///
/// In a worktree `.git` is a regular file naming the real directory, and
/// reading `HEAD` from the file would find nothing at all.
/// Which branch `root` has checked out, by the name a person would recognise.
///
/// `None` outside a repository and on a detached `HEAD`, which are different
/// situations with the same answer here: neither gives a name that would still
/// mean something when a rewind quotes it back weeks later.
///
/// Reads `.git/HEAD` for the same reason [`git_state`] does — the question is
/// one line of one file, and this runs at the top of every turn. `refs/heads/`
/// comes off because the warning is prose: a sentence that said
/// `refs/heads/main` would be quoting plumbing at someone who typed `main`.
pub(crate) fn branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(root)?.join("HEAD")).ok()?;
    let name = head
        .strip_prefix("ref:")?
        .trim()
        .strip_prefix("refs/heads/")?
        .to_string();
    (!name.is_empty()).then_some(name)
}

fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = crate::protected::dot_git(root)?;
    if std::fs::metadata(&dot_git).ok()?.is_dir() {
        return Some(dot_git);
    }

    let pointer = std::fs::read_to_string(&dot_git).ok()?;
    let target = Path::new(pointer.strip_prefix("gitdir:")?.trim());
    Some(match target.is_absolute() {
        true => target.to_path_buf(),
        false => dot_git.parent().unwrap_or(root).join(target),
    })
}

/// Never swept, whatever the ignore rules say about them.
///
/// `.git` is the object store: a rewind that restored it would put `HEAD` and
/// the index back without the commits they name. `.taurus/` is the harness's
/// own state — this project's permission grants and settings — and a rewind
/// that put that back would revoke permissions the user granted, which is not
/// a file change they asked to undo. The agent may still read either; they
/// just do not travel with the turn.
const SKIP: &[&str] = &[".git", ".taurus"];

fn skipped(name: &std::ffi::OsStr) -> bool {
    SKIP.iter().any(|skip| name == *skip)
}

/// The traversal, shared with the search tools so that "the workspace" means
/// one set of directories whether the agent is grepping it or changing it.
///
/// Which *files* come back differs, and deliberately: search skips what an
/// ignore rule excludes, and [`sweepable`] looks once more inside every
/// directory this enters. The asymmetry only runs one way — a file the agent
/// cannot grep may still be recorded, never the reverse — so nothing the agent
/// can destroy goes unrecorded.
fn parallel_walker(root: &Path) -> ignore::WalkParallel {
    crate::builtin::search::walk_builder(root, SKIP)
        .threads(WALK_THREADS)
        .build_parallel()
}

fn is_ignore_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == ".gitignore" || name == ".ignore")
}

/// Sizes as a person reads them, for a message a person reads.
fn bytes(n: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const KB: u64 = 1024;
    if n >= MB {
        format!("{:.1} MB", n as f64 / MB as f64)
    } else if n >= KB {
        format!("{} KB", n / KB)
    } else {
        format!("{n} bytes")
    }
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{CheckpointStore, Restored};
    use std::sync::Arc;
    use tempfile::TempDir;

    /// A workspace, and a checkpoint log to record against.
    struct Fixture {
        store: CheckpointStore,
        recorder: Arc<TurnRecorder>,
        root: PathBuf,
        /// Shared by every sweep this fixture runs, as one turn's commands
        /// share one. So every test in this module runs the cached path, and a
        /// cache that ever handed back a wrong pre-image would break them
        /// rather than only the few written for it below.
        cache: Arc<SweepCache>,
        logs: TempDir,
        _workspace: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let logs = TempDir::new().unwrap();
            let workspace = TempDir::new().unwrap();
            // Canonicalized for the same reason the checkpoint tests do it: on
            // macOS the temp dir sits behind /var -> /private/var, and a root
            // that disagrees with the walker's paths would record absolutes.
            let root = workspace.path().canonicalize().unwrap();
            let store = CheckpointStore::new(logs.path());
            let recorder = store.begin_turn("s1", &root, "run something");
            Self {
                store,
                recorder,
                root,
                cache: Arc::new(SweepCache::new()),
                logs,
                _workspace: workspace,
            }
        }

        /// Writes a file into the workspace.
        ///
        /// Every test here rewrites a file to a *different length*, and that is
        /// a requirement rather than a habit. A sweep detects a change by
        /// length or modification time, and only the first of those is reliable
        /// everywhere — a same-length rewrite within one filesystem tick is
        /// invisible by design, which is written down in the module note above
        /// and in `docs/known-gaps.md`. Content of equal length turns a test of
        /// something else into a test of the host's timestamp resolution: it
        /// passes on a filesystem with nanosecond stamps and fails on CI.
        fn write(&self, name: &str, content: &str) {
            let path = self.root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, content).unwrap();
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.root.join(name)).unwrap()
        }

        /// The same workspace, recording into a store that keeps no clones —
        /// what a workspace on another volume, or a filesystem that can't
        /// clone, gets.
        fn without_clones(mut self) -> Self {
            self.store = self.store.clone().with_clone_limit(0);
            self.recorder = self.store.begin_turn("s1", &self.root, "run something");
            self
        }

        /// Whether this machine can clone between the fixture's two folders.
        /// The clone tests below skip where it can't — ext4 on CI, for one —
        /// because there the fallback tests above are the ones that apply.
        async fn clones(&self) -> bool {
            self.recorder.cloner().await.is_some()
        }

        /// Files in the store's stage, ignoring the probe.
        fn staged(&self) -> usize {
            crate::clones::settle();
            std::fs::read_dir(self.logs.path().join("stage"))
                .map(|dir| dir.count())
                .unwrap_or(0)
        }

        fn exists(&self, name: &str) -> bool {
            self.root.join(name).exists()
        }

        /// Indexes, runs `act`, then records what it did.
        async fn around(&self, act: impl FnOnce()) -> Change {
            let sweep = Sweep::before(
                &self.root,
                Some(Arc::clone(&self.cache)),
                Some(Arc::clone(&self.recorder)),
            )
            .await;
            act();
            sweep.after(&self.root, &self.recorder).await
        }

        /// The same, for a caller that keeps no cache between commands.
        async fn around_uncached(&self, act: impl FnOnce()) -> Change {
            let sweep = Sweep::before(&self.root, None, Some(Arc::clone(&self.recorder))).await;
            act();
            sweep.after(&self.root, &self.recorder).await
        }

        fn rewind(&self) -> Vec<Restored> {
            self.store
                .rewind("s1", &self.root, 1, false)
                .unwrap()
                .restored
        }

        fn log_path(&self) -> PathBuf {
            self.logs.path().join("s1.jsonl")
        }

        /// Asserts there was nothing to undo, then proves the file survived it.
        fn rewind_expecting_nothing(&self) {
            assert!(
                self.store.turns("s1").unwrap().is_empty(),
                "nothing should have been recorded"
            );
        }
    }

    #[tokio::test]
    async fn a_file_a_command_rewrote_goes_back() {
        let f = Fixture::new();
        f.write("a.txt", "original");

        let change = f
            .around(|| f.write("a.txt", "what the command wrote"))
            .await;

        assert_eq!(change.files, vec!["a.txt"]);
        f.rewind();
        assert_eq!(f.read("a.txt"), "original");
    }

    #[tokio::test]
    async fn a_file_a_command_created_is_deleted_again() {
        let f = Fixture::new();

        let change = f.around(|| f.write("built.txt", "output")).await;

        assert_eq!(change.files, vec!["built.txt"]);
        f.rewind();
        assert!(!f.exists("built.txt"), "a created file must not survive");
    }

    #[tokio::test]
    async fn a_file_a_command_deleted_comes_back() {
        // The case the old gap was worst for: nothing else in the harness
        // remembers the bytes, so without this they are simply gone.
        let f = Fixture::new();
        f.write("doomed.txt", "please keep me");

        let change = f
            .around(|| std::fs::remove_file(f.root.join("doomed.txt")).unwrap())
            .await;

        assert_eq!(change.files, vec!["doomed.txt"]);
        f.rewind();
        assert_eq!(f.read("doomed.txt"), "please keep me");
    }

    #[tokio::test]
    async fn a_command_that_changed_nothing_records_nothing() {
        // Most commands build, test, or list. None of them should put a turn in
        // the log, or the changed-file list stops being worth reading.
        let f = Fixture::new();
        f.write("a.txt", "untouched");

        let change = f.around(|| {}).await;

        assert!(change.files.is_empty());
        assert!(change.summary().is_none(), "silence is the common case");
        assert!(f.store.turns("s1").unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_directory_a_command_wrote_into_is_recorded_file_by_file() {
        let f = Fixture::new();

        let change = f
            .around(|| {
                f.write("out/one.txt", "1");
                f.write("out/two.txt", "2");
            })
            .await;

        assert_eq!(change.files, vec!["out/one.txt", "out/two.txt"]);
        f.rewind();
        assert!(!f.exists("out/one.txt"));
        assert!(!f.exists("out/two.txt"));
    }

    #[tokio::test]
    async fn what_was_recorded_reads_back_in_a_stable_order() {
        // Creations and modifications are found by walking two hash maps, so
        // the order they are written down in is only stable if it is made so.
        // The user reads this list off the log; it must not reshuffle itself
        // between one look and the next.
        let f = Fixture::new();
        f.write("b.txt", "before");
        f.write("d.txt", "before");

        let change = f
            .around(|| {
                f.write("a.txt", "created");
                f.write("b.txt", "modified");
                std::fs::remove_file(f.root.join("d.txt")).unwrap();
                f.write("c.txt", "created");
            })
            .await;

        assert_eq!(change.files, vec!["a.txt", "b.txt", "c.txt", "d.txt"]);
        assert_eq!(
            f.store.turns("s1").unwrap()[0].files,
            vec!["a.txt", "b.txt", "c.txt", "d.txt"],
            "the log has to agree with what was reported"
        );
    }

    #[tokio::test]
    async fn an_earlier_capture_in_the_same_turn_stays_the_pre_image() {
        // A turn that edits a file and then runs a command over it has two
        // pre-images available. The older one is the one the user last saw.
        let f = Fixture::new();
        f.write("a.txt", "what the user had");

        f.recorder.capture(&f.root.join("a.txt")).await;
        f.write("a.txt", "what edit_file left");
        f.around(|| f.write("a.txt", "what the command left")).await;

        f.rewind();
        assert_eq!(f.read("a.txt"), "what the user had");
    }

    #[tokio::test]
    async fn a_file_ignored_by_name_still_goes_back() {
        // The case this exists for. `.env` is ignored precisely because it
        // matters, and a command that clobbers it is the one a user reaches
        // for undo on. Looking past a rule that names a file costs one flat
        // read of a directory already being walked.
        let f = Fixture::new();
        f.write(".gitignore", ".env\n");
        f.write(".env", "SECRET_KEY=hunter2");

        let change = f.around(|| f.write(".env", "clobbered")).await;

        assert_eq!(change.files, vec![".env"]);
        f.rewind();
        assert_eq!(f.read(".env"), "SECRET_KEY=hunter2");
    }

    #[tokio::test]
    async fn a_file_inside_an_ignored_directory_is_left_alone() {
        // The other half of the same rule, and the reason it is drawn at
        // directories. Indexing `target/` and `node_modules/` would cost
        // gigabytes on every command, and a rewind that deleted build output
        // would be a worse surprise than one that leaves it be.
        let f = Fixture::new();
        f.write(".gitignore", "build/\n");
        f.write("build/out.o", "before");

        let change = f.around(|| f.write("build/out.o", "rebuilt")).await;

        assert!(change.files.is_empty(), "{:?}", change.files);
        assert_eq!(f.read("build/out.o"), "rebuilt");
    }

    #[tokio::test]
    async fn a_worktrees_git_file_does_not_travel_with_the_turn() {
        // `.git` is normally a directory and the walk prunes it by name. In a
        // git worktree it is a regular *file* pointing elsewhere, and the flat
        // read that finds `.env` would hand it over as ordinary content —
        // leaving a rewind able to detach the worktree from its repository.
        let f = Fixture::new();
        f.write(".git", "gitdir: /elsewhere/.git/worktrees/w\n");

        let change = f
            .around(|| f.write(".git", "gitdir: /somewhere/else\n"))
            .await;

        assert!(change.files.is_empty(), "{:?}", change.files);
        f.rewind_expecting_nothing();
    }

    #[tokio::test]
    async fn an_ignored_file_a_command_created_is_deleted_again() {
        // Creation has to follow the same rule as modification, or a rewind
        // leaves behind exactly the file it was asked to remove.
        let f = Fixture::new();
        f.write(".gitignore", ".env\n");

        let change = f.around(|| f.write(".env", "written by the command")).await;

        assert_eq!(change.files, vec![".env"]);
        f.rewind();
        assert!(!f.exists(".env"), "a created file must not survive");
    }

    #[tokio::test]
    async fn a_rule_that_moved_cannot_let_a_rewind_delete_what_it_reveals() {
        // The sharp edge. `dist/` was ignored and full of files that predate
        // the turn; the command un-ignores it. Those files look exactly like
        // ones the command created, and treating them that way would have a
        // rewind delete work nobody asked it to touch.
        let f = Fixture::new();
        f.write(".gitignore", "dist/\n");
        f.write("dist/keep.txt", "older than this turn");

        let change = f
            .around(|| f.write(".gitignore", "# nothing ignored\n"))
            .await;

        assert_eq!(
            change.files,
            vec![".gitignore"],
            "only the rule file itself changed"
        );
        assert!(change.caveat.is_some(), "the user has to be told why");

        f.rewind();
        assert!(
            f.exists("dist/keep.txt"),
            "a rewind deleted a file the turn never created"
        );
    }

    #[tokio::test]
    async fn a_rule_that_started_ignoring_a_file_does_not_report_it_deleted() {
        // The other direction of the same sharp edge, and the worse one. A
        // command that *adds* an ignore rule makes matching files vanish from
        // the second walk, which looks exactly like deletion — so the file gets
        // reported as changed and its contents copied into the checkpoint log.
        // For the file this usually happens to, that is somebody's secrets
        // written somewhere they never asked for.
        let f = Fixture::new();
        f.write(".gitignore", "nothing\n");
        f.write(".env", "SECRET_KEY=hunter2");

        let change = f.around(|| f.write(".gitignore", "nothing\n.env\n")).await;

        assert_eq!(
            change.files,
            vec![".gitignore"],
            "only the rule file itself changed"
        );
        let log = std::fs::read_to_string(f.log_path()).unwrap_or_default();
        assert!(
            !log.contains("hunter2"),
            "the contents of a newly ignored file were copied into the log"
        );
    }

    #[tokio::test]
    async fn a_file_that_became_ignored_but_also_changed_is_still_recorded() {
        // The case the existence check must not swallow: the command edited the
        // file *and* started ignoring it. It is a real change, and the rule
        // moving underneath is no reason to lose it.
        let f = Fixture::new();
        f.write(".gitignore", "nothing\n");
        f.write("notes.txt", "before");

        let change = f
            .around(|| {
                f.write("notes.txt", "after");
                f.write(".gitignore", "nothing\nnotes.txt\n");
            })
            .await;

        assert_eq!(change.files, vec![".gitignore", "notes.txt"]);
        f.rewind();
        assert_eq!(f.read("notes.txt"), "before");
    }

    #[tokio::test]
    async fn a_file_too_large_to_hold_is_reported_rather_than_restored() {
        let f = Fixture::new().without_clones();
        let big = "x".repeat(MAX_FILE_BYTES as usize + 1);
        f.write("big.bin", &big);

        let change = f.around(|| f.write("big.bin", "truncated")).await;

        assert_eq!(change.files, vec!["big.bin"]);
        assert_eq!(change.unrestorable, 1);
        // And it reaches the user on the tool result, not only at rewind time:
        // learning a file was never recoverable when you go to recover it is
        // learning it too late.
        let warning = change.warning().expect("an uncopyable file must be said");
        assert!(warning.contains("too large to copy"), "{warning}");
        assert!(warning.contains("1 changed file"), "{warning}");

        let restored = f.rewind();
        assert!(matches!(restored[0], Restored::Skipped { .. }));
        assert_eq!(
            f.read("big.bin"),
            "truncated",
            "there was nothing to put back, and pretending otherwise would be worse"
        );
    }

    #[tokio::test]
    async fn a_file_too_large_to_hold_is_cloned_and_restored() {
        let f = Fixture::new();
        if !f.clones().await {
            return;
        }
        let big = "x".repeat(MAX_FILE_BYTES as usize + 1);
        f.write("big.bin", &big);

        let change = f.around(|| f.write("big.bin", "truncated")).await;
        assert_eq!(change.files, vec!["big.bin"]);
        assert_eq!(change.unrestorable, 0, "{:?}", change.warning());

        assert!(matches!(f.rewind()[0], Restored::Reverted { .. }));
        assert_eq!(f.read("big.bin"), big);
    }

    #[tokio::test]
    async fn a_binary_file_a_command_deleted_comes_back() {
        let f = Fixture::new();
        if !f.clones().await {
            return;
        }
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00];
        std::fs::write(f.root.join("logo.png"), png).unwrap();

        let change = f
            .around(|| std::fs::remove_file(f.root.join("logo.png")).unwrap())
            .await;
        assert_eq!(change.files, vec!["logo.png"]);
        assert_eq!(change.unrestorable, 0);

        f.rewind();
        assert_eq!(std::fs::read(f.root.join("logo.png")).unwrap(), png);
    }

    #[tokio::test]
    async fn a_restored_clone_keeps_its_permissions() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let f = Fixture::new();
            if !f.clones().await {
                return;
            }
            let tool = f.root.join("tool");
            std::fs::write(&tool, [0x7f, b'E', b'L', b'F', 0xff]).unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

            f.around(|| std::fs::remove_file(&tool).unwrap()).await;
            f.rewind();
            let mode = std::fs::metadata(&tool).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
    }

    #[tokio::test]
    async fn a_clone_past_the_limit_is_reported_with_the_setting_to_raise() {
        let f = Fixture::new();
        if !f.clones().await {
            return;
        }
        let mut f = f;
        f.store = f.store.clone().with_clone_limit(4);
        f.recorder = f.store.begin_turn("s1", &f.root, "run something");
        std::fs::write(f.root.join("db.sqlite"), [0u8, 1, 2, 3, 4, 5, 6, 7, 0xff]).unwrap();

        let change = f
            .around(|| std::fs::write(f.root.join("db.sqlite"), [9u8]).unwrap())
            .await;
        assert_eq!(change.unrestorable, 1);
        let Restored::Skipped { reason, .. } = &f.rewind()[0] else {
            panic!("restored a file the limit refused");
        };
        assert!(reason.contains("checkpoint_clone_limit_gb"), "{reason}");
    }

    #[tokio::test]
    async fn an_unchanged_file_is_cloned_once_across_commands() {
        let f = Fixture::new();
        if !f.clones().await {
            return;
        }
        std::fs::write(f.root.join("asset.bin"), [0xffu8; 16]).unwrap();
        f.around(|| f.write("a.txt", "one")).await;
        let after_first = f.staged();
        f.around(|| f.write("a.txt", "one two")).await;
        assert_eq!(
            f.staged(),
            after_first,
            "the second command cloned it again"
        );
        assert_eq!(after_first, 1);
    }

    #[tokio::test]
    async fn a_staged_clone_goes_when_nothing_holds_it() {
        let f = Fixture::new();
        if !f.clones().await {
            return;
        }
        std::fs::write(f.root.join("asset.bin"), [0xffu8; 16]).unwrap();
        f.around(|| f.write("a.txt", "one")).await;
        assert_eq!(f.staged(), 1);
        f.cache.clear();
        assert_eq!(f.staged(), 0);
    }

    #[tokio::test]
    async fn a_workspace_large_enough_to_be_read_in_parallel_is_read_correctly() {
        // Every other test here runs in a workspace of a handful of files,
        // which is below `PARALLEL_FROM` — so without this one the threaded
        // read has no coverage at all, and a chunking mistake that gave a file
        // its neighbour's contents would restore the wrong text with every
        // existing test still green.
        let f = Fixture::new();
        let count = PARALLEL_FROM * 2;
        for i in 0..count {
            f.write(&format!("src/f{i}.txt"), &format!("original {i}"));
        }

        let change = f
            .around(|| {
                for i in 0..count {
                    f.write(&format!("src/f{i}.txt"), &format!("rewritten {i}"));
                }
            })
            .await;

        assert_eq!(change.files.len(), count);
        assert_eq!(change.unrestorable, 0);

        f.rewind();
        for i in 0..count {
            // The contents, not just the count: a chunk boundary off by one
            // puts a real file back with the wrong text, and a test that only
            // counted would pass.
            assert_eq!(
                f.read(&format!("src/f{i}.txt")),
                format!("original {i}"),
                "f{i} came back as something else"
            );
        }
    }

    /// The cache exists so a turn's second command need not re-read what its
    /// first one already read. What these check is the other half of that
    /// bargain: that it never hands back a pre-image which is no longer true.
    mod carrying_a_read_between_commands {
        use super::*;

        fn stamp(path: &str, len: u64, tick: u64) -> (PathBuf, u64, Option<SystemTime>) {
            (
                PathBuf::from(path),
                len,
                Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(tick)),
            )
        }

        fn text(content: &str) -> Option<Arc<State>> {
            Some(Arc::new(State::Text {
                content: content.into(),
            }))
        }

        #[test]
        fn a_file_that_did_not_move_is_answered_without_opening_it() {
            let cache = SweepCache::new();
            let held = vec![stamp("a.txt", 3, 100)];
            cache.keep(&held, &[text("one")], &[]);

            let mut wanted = vec![None];
            cache.fill(&held, &mut wanted);

            assert!(
                matches!(wanted[0].as_deref(), Some(State::Text { content }) if content == "one"),
                "an unchanged file is what the cache is for"
            );
        }

        #[test]
        fn a_cleared_cache_vouches_for_nothing() {
            // What leaving a workspace does to it. The last workspace's reads
            // are keyed by its paths, and carrying them on would only keep its
            // contents in memory.
            let cache = SweepCache::new();
            let held = vec![stamp("a.txt", 3, 100)];
            cache.keep(&held, &[text("one")], &[]);
            cache.clear();

            let mut wanted = vec![None];
            cache.fill(&held, &mut wanted);
            assert!(wanted[0].is_none());
        }

        #[test]
        fn a_file_whose_length_moved_is_read_again() {
            let cache = SweepCache::new();
            cache.keep(&[stamp("a.txt", 3, 100)], &[text("one")], &[]);

            let mut wanted = vec![None];
            cache.fill(&[stamp("a.txt", 5, 100)], &mut wanted);

            assert!(
                wanted[0].is_none(),
                "a file a command wrote to must be read again, or its pre-image is the one \
                 from before the command that already changed it"
            );
        }

        #[test]
        fn a_file_whose_timestamp_moved_is_read_again() {
            // The half a rewrite of the same length turns on. Without it, `sed`
            // swapping one word for another of equal length would be answered
            // from the cache.
            let cache = SweepCache::new();
            cache.keep(&[stamp("a.txt", 3, 100)], &[text("one")], &[]);

            let mut wanted = vec![None];
            cache.fill(&[stamp("a.txt", 3, 101)], &mut wanted);

            assert!(wanted[0].is_none());
        }

        #[test]
        fn a_slot_the_caps_already_decided_is_left_alone() {
            // A file over the size cap is recorded as a reason rather than as
            // contents. If the cache filled that slot it would smuggle a file
            // past a limit the sweep had already applied to it.
            let cache = SweepCache::new();
            cache.keep(&[stamp("big.bin", 3, 100)], &[text("small once")], &[]);

            let mut decided = vec![Some(Arc::new(State::Opaque {
                reason: "was too large".into(),
            }))];
            cache.fill(&[stamp("big.bin", 3, 100)], &mut decided);

            assert!(matches!(decided[0].as_deref(), Some(State::Opaque { .. })));
        }

        #[test]
        fn a_reason_a_file_was_not_held_is_not_carried_forward() {
            // Only contents are worth keeping. A held reason would outlive the
            // condition that produced it — a file that has since shrunk under
            // the cap would keep reading as one that was too large.
            let cache = SweepCache::new();
            cache.keep(
                &[stamp("big.bin", 3, 100)],
                &[Some(Arc::new(State::Opaque {
                    reason: "was too large".into(),
                }))],
                &[],
            );

            let mut wanted = vec![None];
            cache.fill(&[stamp("big.bin", 3, 100)], &mut wanted);

            assert!(
                wanted[0].is_none(),
                "the next sweep decides this for itself"
            );
        }

        #[test]
        fn a_file_that_left_the_workspace_stops_being_held() {
            // `keep` replaces rather than merges, so a deleted file is not kept
            // alive in memory for the rest of the turn.
            let cache = SweepCache::new();
            cache.keep(&[stamp("gone.txt", 3, 100)], &[text("one")], &[]);
            cache.keep(&[stamp("here.txt", 3, 100)], &[text("two")], &[]);

            let mut wanted = vec![None];
            cache.fill(&[stamp("gone.txt", 3, 100)], &mut wanted);

            assert!(wanted[0].is_none());
        }

        #[tokio::test]
        async fn a_second_command_records_against_what_the_first_one_left() {
            // End to end, through the real sweep: the pre-image the cache hands
            // the second command has to be the file as the first command left
            // it, not as it was before the first command ran.
            let f = Fixture::new();
            f.write("a.txt", "as it started");
            f.write("b.txt", "left alone by the first command");

            let first = f
                .around(|| f.write("a.txt", "what the first command wrote"))
                .await;
            assert_eq!(first.files, vec!["a.txt"]);

            // Nothing touched `b.txt`, so the second sweep answers it from the
            // cache — and `a.txt` moved, so the second sweep reads it again.
            let second = f
                .around(|| f.write("b.txt", "what the second command wrote"))
                .await;
            assert_eq!(second.files, vec!["b.txt"]);

            f.rewind();
            assert_eq!(f.read("a.txt"), "as it started");
            assert_eq!(
                f.read("b.txt"),
                "left alone by the first command",
                "the cached pre-image has to be the real one"
            );
        }

        #[tokio::test]
        async fn a_turn_that_keeps_no_cache_reads_the_same_answer() {
            // The cache is an optimization and has to be invisible in what it
            // records. Same two commands, no cache, same restore.
            let f = Fixture::new();
            f.write("a.txt", "as it started");
            f.write("b.txt", "left alone by the first command");

            f.around_uncached(|| f.write("a.txt", "what the first command wrote"))
                .await;
            f.around_uncached(|| f.write("b.txt", "what the second command wrote"))
                .await;

            f.rewind();
            assert_eq!(f.read("a.txt"), "as it started");
            assert_eq!(f.read("b.txt"), "left alone by the first command");
        }
    }

    #[tokio::test]
    async fn the_harnesss_own_state_does_not_travel_with_the_turn() {
        // `.taurus/` holds this project's permission grants. Undoing a turn
        // must not quietly revoke a permission the user chose to grant.
        let f = Fixture::new();
        f.write(".taurus/permissions.json", "{\"allowed\":[]}");

        let change = f
            .around(|| {
                f.write(
                    ".taurus/permissions.json",
                    "{\"allowed\":[\"run_command\"]}",
                )
            })
            .await;

        assert!(change.files.is_empty());
        f.rewind_expecting_nothing();
        assert!(f.read(".taurus/permissions.json").contains("run_command"));
    }

    impl Fixture {
        /// A repository, as far as anything here reads one: `HEAD` naming a
        /// branch, that branch naming a commit, and an index.
        fn repo(&self, branch: &str, commit: &str) {
            self.write(".git/HEAD", &format!("ref: refs/heads/{branch}\n"));
            self.write(&format!(".git/refs/heads/{branch}"), &format!("{commit}\n"));
            self.write(".git/index", "an index");
        }
    }

    #[tokio::test]
    async fn a_command_that_checked_out_a_branch_says_a_rewind_will_not_undo_it() {
        // The turn undo looks equal to and is not. The files come back; `HEAD`
        // stays where the checkout left it, and the result is a tree matching
        // neither commit.
        let f = Fixture::new();
        f.repo("main", "aaaaaaa");
        f.write("a.txt", "on main");

        let change = f
            .around(|| {
                f.write("a.txt", "on the other branch");
                f.write(".git/HEAD", "ref: refs/heads/other\n");
            })
            .await;

        assert_eq!(change.files, vec!["a.txt"], "the file is still recorded");
        let caveat = change.caveat.expect("moving HEAD has to be said");
        assert!(caveat.contains("git reflog"), "{caveat}");

        // And written down, not only said. The caveat above reaches the model
        // while the command is running; the person who needs it is reading a
        // rewind plan, which can be days later and in another process.
        let warnings = f.store.rewind("s1", &f.root, 1, true).unwrap().warnings;
        assert!(
            warnings.iter().any(|w| w.contains("git reflog")),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn a_branch_that_moved_under_a_still_head_is_noticed() {
        // `git reset --hard` and `git commit` both leave `HEAD` pointing at the
        // same branch and move the branch instead. Reading only `HEAD` would
        // call the two most common cases uneventful.
        let f = Fixture::new();
        f.repo("main", "aaaaaaa");
        f.write("a.txt", "before");

        let change = f
            .around(|| {
                f.write("a.txt", "after");
                f.write(".git/refs/heads/main", "bbbbbbb\n");
            })
            .await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(change.caveat.is_some(), "a moved branch has to be said");
    }

    #[tokio::test]
    async fn a_command_that_left_git_alone_says_nothing_about_it() {
        // Every ordinary edit happens inside a repository. If this spoke up for
        // those, it would be noise on almost every turn and read as nothing.
        let f = Fixture::new();
        f.repo("main", "aaaaaaa");
        f.write("a.txt", "before");

        let change = f.around(|| f.write("a.txt", "after")).await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(change.caveat.is_none(), "{:?}", change.caveat);
    }

    #[tokio::test]
    async fn git_moving_with_nothing_to_undo_is_not_worth_saying() {
        // `git commit` moves the branch and touches no working-tree file. There
        // is no turn in the log, so nothing looks undoable, so there is nothing
        // to correct — and a note on every commit would drown the ones that
        // matter.
        let f = Fixture::new();
        f.repo("main", "aaaaaaa");

        let change = f
            .around(|| f.write(".git/refs/heads/main", "bbbbbbb\n"))
            .await;

        assert!(change.files.is_empty());
        assert!(change.caveat.is_none(), "{:?}", change.caveat);
    }

    #[tokio::test]
    async fn a_refreshed_index_is_not_mistaken_for_a_command_that_moved_git() {
        // `git status` rewrites the index to refresh its stat cache, and a
        // model runs `git status` constantly. Watching the index would put a
        // warning on most turns that ran one next to an edit, and a caveat that
        // shows up on ordinary turns is one nobody reads by the time it counts.
        let f = Fixture::new();
        f.repo("main", "aaaaaaa");
        f.write("a.txt", "before");

        let change = f
            .around(|| {
                f.write("a.txt", "after");
                f.write(".git/index", "a refreshed index");
            })
            .await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(change.caveat.is_none(), "{:?}", change.caveat);
    }

    #[tokio::test]
    async fn a_workspace_that_is_not_a_repository_has_nothing_to_say() {
        let f = Fixture::new();
        f.write("a.txt", "before");

        let change = f.around(|| f.write("a.txt", "after")).await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(change.caveat.is_none(), "{:?}", change.caveat);
    }

    #[tokio::test]
    async fn a_worktree_keeps_its_state_somewhere_else_and_is_still_read() {
        // In a worktree `.git` is a regular file naming the real directory.
        // Reading `HEAD` from beside it finds nothing, and a checkout would go
        // unremarked in exactly the setup where branches move most.
        let f = Fixture::new();
        let elsewhere = TempDir::new().unwrap();
        let git = elsewhere.path().canonicalize().unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        f.write(".git", &format!("gitdir: {}\n", git.display()));
        f.write("a.txt", "before");

        let change = f
            .around(|| {
                f.write("a.txt", "after");
                std::fs::write(git.join("HEAD"), "ref: refs/heads/other\n").unwrap();
            })
            .await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(
            change.caveat.is_some(),
            "a worktree's HEAD moved unremarked"
        );
    }

    #[tokio::test]
    async fn a_head_pointing_outside_the_repository_is_not_followed() {
        // `HEAD` is a file in the workspace being worked on. Joining whatever
        // it holds would read wherever it pointed, so only a ref name is
        // followed and anything else reads as no ref at all.
        let f = Fixture::new();
        f.write(".git/HEAD", "ref: ../../../../etc/passwd\n");
        f.write("a.txt", "before");

        let change = f.around(|| f.write("a.txt", "after")).await;

        assert_eq!(change.files, vec!["a.txt"]);
        assert!(change.caveat.is_none(), "{:?}", change.caveat);
    }

    #[tokio::test]
    async fn a_workspace_too_large_to_index_says_so_instead_of_going_quiet() {
        let f = Fixture::new();
        let sweep = Sweep::abandoned("this workspace has too many files".into());
        let change = sweep.after(&f.root, &f.recorder).await;

        assert!(change.files.is_empty());
        assert_eq!(
            change.summary().as_deref(),
            Some("this workspace has too many files"),
            "an unwatched command must not look like an uneventful one"
        );
    }

    #[test]
    fn sizes_are_written_the_way_they_are_read() {
        assert_eq!(bytes(512), "512 bytes");
        assert_eq!(bytes(2048), "2 KB");
        assert_eq!(bytes(3 * 1024 * 1024), "3.0 MB");
    }
}
