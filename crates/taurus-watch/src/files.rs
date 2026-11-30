//! A handful of named files, watched so somebody can be told when one changes.
//!
//! [`Watch`](crate::Watch) answers a question when asked: what moved since a
//! mark, complete or not at all. That is the sweep's need, and it costs a git
//! directory to put cookies in and a watch over the whole workspace. A file
//! open in the editor needs the opposite: nobody is going to ask, so the
//! watcher has to say, and a change it misses costs only a reload that waits
//! for the window's next focus, which is what happened before this existed.
//! So [`Files`] calls back rather than keeping a journal, and makes no promise
//! of completeness.
//!
//! # Why the folder is watched, not the file
//!
//! An editor that saves safely writes a temporary file beside the original and
//! renames it over the top. inotify watches an inode, so a watch on the file
//! itself follows the old inode into oblivion and hears nothing after the first
//! such save. A watch on the folder hears the rename, under the file's name.
//! The folder is watched non-recursively, so a file open in the workspace root
//! does not mean watching the workspace.
//!
//! # Why the callback waits
//!
//! One save is several events: a create, some writes, a rename, a metadata
//! change. Each would be a re-read. So paths are gathered until the folder has
//! been quiet for [`QUIET`], then each is reported once. A file written
//! continuously, a log, is still reported every [`MOST`], so it isn't silent
//! for as long as it keeps changing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::Unwatched;

/// How long a file's folder has to be quiet before the file is reported.
pub const QUIET: Duration = Duration::from_millis(150);

/// The longest a change waits to be reported while its folder stays busy.
pub const MOST: Duration = Duration::from_secs(1);

/// Some files, watched until dropped, with a callback for each that changes.
///
/// A path added twice must be removed twice. Two things holding the same file
/// open is ordinary, and the first to let go shouldn't deafen the other.
pub struct Files {
    shared: Arc<Mutex<Registry>>,
    watcher: Mutex<RecommendedWatcher>,
    tell: mpsc::Sender<Note>,
    reporter: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Registry {
    /// Each file as it was added, and how many times.
    files: HashMap<PathBuf, usize>,
    /// The spelling the operating system reports a file under, where it isn't
    /// the one it was added under: FSEvents reports `/private/var/…` for a file
    /// added as `/var/…`.
    spelled: HashMap<PathBuf, PathBuf>,
    /// Each folder watched, and how many of the files are in it.
    folders: HashMap<PathBuf, usize>,
}

impl Registry {
    /// The file this event path is, as it was added, if it is one.
    fn file(&self, reported: &Path) -> Option<PathBuf> {
        if self.files.contains_key(reported) {
            return Some(reported.to_path_buf());
        }
        self.spelled.get(reported).cloned()
    }
}

enum Note {
    Changed(PathBuf),
    Stop,
}

impl Files {
    /// Starts a watcher with nothing in it. `changed` is called with a file
    /// as it was added, on a thread of the watcher's own.
    pub fn new(changed: impl Fn(&Path) + Send + 'static) -> Result<Files, Unwatched> {
        let shared = Arc::new(Mutex::new(Registry::default()));
        let (tell, heard) = mpsc::channel();

        let handler = {
            let shared = Arc::clone(&shared);
            let tell = tell.clone();
            move |event: notify::Result<notify::Event>| {
                // An error or a dropped event has nothing to name. The window's
                // other reasons to look still stand.
                let Ok(event) = event else { return };
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let registry = lock(&shared);
                for path in &event.paths {
                    if let Some(file) = registry.file(path) {
                        let _ = tell.send(Note::Changed(file));
                    }
                }
            }
        };
        let watcher = notify::recommended_watcher(handler)
            .map_err(|e| Unwatched(format!("the file watcher could not start ({e})")))?;

        let reporter = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("taurus-watch-files".into())
                .spawn(move || report(heard, &shared, changed))
                .map_err(|e| Unwatched(format!("the file watcher could not start ({e})")))?
        };

        Ok(Files {
            shared,
            watcher: Mutex::new(watcher),
            tell,
            reporter: Some(reporter),
        })
    }

    /// Starts watching `file`, which should be absolute. It need not exist:
    /// its folder is what's watched, so its arrival is a change like any other.
    pub fn add(&self, file: &Path) -> Result<(), Unwatched> {
        let folder = folder_of(file)?;
        // Held throughout, so adds and removes happen one at a time. The
        // registry's lock is not: the watcher's own thread takes it for every
        // event, and adding a watch can wait on that thread, so holding both
        // here could wait on itself.
        let mut watcher = self.watcher();
        let new_folder = {
            let mut registry = lock(&self.shared);
            let count = registry.files.entry(file.to_path_buf()).or_insert(0);
            *count += 1;
            if *count > 1 {
                return Ok(());
            }
            !registry.folders.contains_key(&folder)
        };

        if new_folder {
            if let Err(e) = watcher.watch(&folder, RecursiveMode::NonRecursive) {
                lock(&self.shared).files.remove(file);
                return Err(Unwatched(format!(
                    "the file watcher could not watch {} ({e})",
                    folder.display()
                )));
            }
        }

        let spelled = match (folder.canonicalize(), file.file_name()) {
            (Ok(canonical), Some(name)) => Some(canonical.join(name)).filter(|s| s != file),
            _ => None,
        };
        let mut registry = lock(&self.shared);
        *registry.folders.entry(folder).or_insert(0) += 1;
        if let Some(spelled) = spelled {
            registry.spelled.insert(spelled, file.to_path_buf());
        }
        Ok(())
    }

    /// Stops watching `file`, once for each time it was added. A change already
    /// waiting out [`QUIET`] is not reported once the last hold is gone.
    pub fn remove(&self, file: &Path) {
        let Ok(folder) = folder_of(file) else { return };
        // In the order `add` takes them, for its reason.
        let mut watcher = self.watcher();
        {
            let mut registry = lock(&self.shared);
            let Some(count) = registry.files.get_mut(file) else {
                return;
            };
            *count -= 1;
            if *count > 0 {
                return;
            }
            registry.files.remove(file);
            registry.spelled.retain(|_, added| added != file);
            let Some(left) = registry.folders.get_mut(&folder) else {
                return;
            };
            *left -= 1;
            if *left > 0 {
                return;
            }
            registry.folders.remove(&folder);
        }
        // Fails for a folder that has gone, whose watch went with it.
        let _ = watcher.unwatch(&folder);
    }

    /// Every file being watched, as added.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = lock(&self.shared).files.keys().cloned().collect();
        files.sort();
        files
    }

    /// Every folder being watched, for a test that wants none left behind.
    pub fn folders(&self) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = lock(&self.shared).folders.keys().cloned().collect();
        folders.sort();
        folders
    }

    fn watcher(&self) -> MutexGuard<'_, RecommendedWatcher> {
        match self.watcher.lock() {
            Ok(watcher) => watcher,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = self.tell.send(Note::Stop);
        // Joined so a callback can't fire after its owner is gone: whatever it
        // tells has nobody left to hear it.
        if let Some(reporter) = self.reporter.take() {
            let _ = reporter.join();
        }
    }
}

/// The reporting thread: gathers what changed until things go quiet, then says.
fn report(heard: mpsc::Receiver<Note>, shared: &Mutex<Registry>, changed: impl Fn(&Path)) {
    loop {
        let first = match heard.recv() {
            Ok(Note::Changed(file)) => file,
            Ok(Note::Stop) | Err(_) => return,
        };
        let began = Instant::now();
        let mut waiting = HashSet::from([first]);
        loop {
            let left = MOST.saturating_sub(began.elapsed());
            if left.is_zero() {
                break;
            }
            match heard.recv_timeout(QUIET.min(left)) {
                Ok(Note::Changed(file)) => {
                    waiting.insert(file);
                }
                Ok(Note::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        let mut waiting: Vec<PathBuf> = waiting.into_iter().collect();
        waiting.sort();
        for file in waiting {
            // Asked again now: one closed while its change waited isn't
            // anybody's business any more.
            let still = lock(shared).files.contains_key(&file);
            if still {
                changed(&file);
            }
        }
    }
}

fn folder_of(file: &Path) -> Result<PathBuf, Unwatched> {
    match file.parent() {
        Some(folder) if file.is_absolute() && file.file_name().is_some() => {
            Ok(folder.to_path_buf())
        }
        _ => Err(Unwatched(format!(
            "{} is not an absolute path to a file",
            file.display()
        ))),
    }
}

fn lock(shared: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    // Nothing here panics while holding it, and a registry left mid-update is
    // still one that answers.
    match shared.lock() {
        Ok(registry) => registry,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A watcher that sends what it reports down a channel, to wait on.
    fn watching() -> (Files, mpsc::Receiver<PathBuf>) {
        let (tx, rx) = mpsc::channel();
        let files = Files::new(move |file| {
            let _ = tx.send(file.to_path_buf());
        })
        .unwrap();
        (files, rx)
    }

    /// Long enough for any platform's watcher to have delivered, plus the quiet.
    const DELIVERED: Duration = Duration::from_secs(3);

    /// FSEvents can deliver events from just before a watch started. Waiting
    /// them out, and draining what came, keeps a test about one write about
    /// that write.
    fn settle(rx: &mpsc::Receiver<PathBuf>) {
        std::thread::sleep(Duration::from_millis(400));
        while rx.try_recv().is_ok() {}
    }

    #[test]
    fn a_file_written_is_reported_once_under_the_path_it_was_added_as() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "one").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);

        std::fs::write(&file, "two").unwrap();
        std::fs::write(&file, "three").unwrap();

        assert_eq!(rx.recv_timeout(DELIVERED).unwrap(), file);
        // Both writes inside the quiet period, so one report.
        assert!(rx.recv_timeout(QUIET * 3).is_err(), "reported twice");
    }

    #[test]
    fn a_file_replaced_by_a_rename_is_reported() {
        // How a careful editor saves, and what a watch on the file itself would
        // miss on Linux.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.rs");
        std::fs::write(&file, "one").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);

        let temp = dir.path().join(".main.rs.swp");
        std::fs::write(&temp, "two").unwrap();
        std::fs::rename(&temp, &file).unwrap();
        assert_eq!(rx.recv_timeout(DELIVERED).unwrap(), file);

        // And again, which a watch on the replaced inode would not hear.
        settle(&rx);
        std::fs::write(&temp, "three").unwrap();
        std::fs::rename(&temp, &file).unwrap();
        assert_eq!(rx.recv_timeout(DELIVERED).unwrap(), file);
    }

    #[test]
    fn a_neighbour_changing_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("open.txt");
        std::fs::write(&file, "").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);

        std::fs::write(dir.path().join("other.txt"), "x").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn nothing_is_reported_once_the_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("closed.txt");
        std::fs::write(&file, "").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);
        files.remove(&file);
        assert!(files.files().is_empty());
        assert!(files.folders().is_empty(), "the folder is still watched");

        std::fs::write(&file, "after").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_change_waiting_to_be_reported_is_dropped_by_a_remove() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("brief.txt");
        std::fs::write(&file, "").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);

        // Written, then closed before the folder has been quiet long enough.
        // Platforms differ in how soon the event arrives, so this only holds
        // where it had arrived by the remove; either way nothing may follow.
        std::fs::write(&file, "x").unwrap();
        files.remove(&file);
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_file_added_twice_is_watched_until_removed_twice() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shared.txt");
        let neighbour = dir.path().join("neighbour.txt");
        std::fs::write(&file, "").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        files.add(&file).unwrap();
        files.add(&neighbour).unwrap();
        assert_eq!(files.folders(), [dir.path().to_path_buf()]);
        settle(&rx);

        files.remove(&file);
        assert_eq!(files.files(), [neighbour.clone(), file.clone()]);
        std::fs::write(&file, "still").unwrap();
        assert_eq!(rx.recv_timeout(DELIVERED).unwrap(), file);

        files.remove(&file);
        files.remove(&neighbour);
        assert!(files.files().is_empty());
        assert!(files.folders().is_empty());
        // A remove too many is nothing, not a panic.
        files.remove(&file);
    }

    #[test]
    fn a_relative_path_is_refused() {
        let (files, _rx) = watching();
        assert!(files.add(Path::new("relative.txt")).is_err());
        assert!(files.files().is_empty());
    }

    #[test]
    fn a_file_that_does_not_exist_yet_is_reported_when_it_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("later.txt");
        let (files, rx) = watching();
        files.add(&file).unwrap();
        settle(&rx);

        std::fs::write(&file, "here").unwrap();
        assert_eq!(rx.recv_timeout(DELIVERED).unwrap(), file);
    }

    #[test]
    fn dropping_it_stops_the_reports() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gone.txt");
        std::fs::write(&file, "").unwrap();
        let (files, rx) = watching();
        files.add(&file).unwrap();
        drop(files);

        std::fs::write(&file, "after").unwrap();
        // The callback, and the sender inside it, went with the reporting
        // thread, so the channel is closed rather than merely quiet.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
