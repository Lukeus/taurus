//! The files open in the canvas, watched so the window hears when one changes.
//!
//! Before this the canvas looked again when something gave it a reason to: a
//! turn writing the file, its tab coming forward, the window regaining focus,
//! a command in the dock finishing. A build watcher or a sync client rewriting
//! the file while you stayed in the window gave it none. Now each open file has
//! a watch, and a change sends [`EVENT_DOCUMENT_CHANGED`] naming the path the
//! canvas opened it by. The canvas then does exactly what it does on focus,
//! fingerprint check and unsaved-typing rule included. That is also why the
//! canvas's own saves need nothing here: the fingerprint a save brings back is
//! the one the re-read finds, and an unchanged fingerprint is a no-op.
//!
//! Each watch is held under an id the window picks, not under the path. One
//! file can be held twice, briefly, as a tab moves from one folder to another,
//! and letting go of the old hold must not drop the new one.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use taurus_watch::Files;

/// One open file changed on disk. Carries the path as the canvas asked for it.
pub const EVENT_DOCUMENT_CHANGED: &str = "taurus://document-changed";

type Tell = Arc<dyn Fn(&str) + Send + Sync>;

/// What the window holds open, and the watcher on it while anything is.
pub struct CanvasWatch {
    tell: Tell,
    /// Started at the first hold and dropped at the last, so a window with no
    /// file open runs no watcher at all.
    files: Mutex<Option<Files>>,
    /// Each hold: the path the canvas named and the file it resolved to.
    held: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
}

impl CanvasWatch {
    /// `tell` is called with the canvas's own name for a file that changed,
    /// on the watcher's thread.
    pub fn new(tell: impl Fn(&str) + Send + Sync + 'static) -> Self {
        CanvasWatch {
            tell: Arc::new(tell),
            files: Mutex::new(None),
            held: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Holds `file`, which the canvas calls `name`, under `id`. An id already
    /// held lets go of what it held first.
    pub fn watch(&self, id: String, name: String, file: PathBuf) -> Result<(), String> {
        let mut files = lock(&self.files);
        if files.is_none() {
            *files = Some(self.start().map_err(|e| e.to_string())?);
        }
        let Some(watcher) = files.as_ref() else {
            return Ok(());
        };
        let before = lock(&self.held).remove(&id);
        if let Some((_, old)) = before {
            watcher.remove(&old);
        }
        watcher.add(&file).map_err(|e| e.to_string())?;
        lock(&self.held).insert(id, (name, file));
        Ok(())
    }

    /// Lets go of whatever `id` held. Nothing is told about it afterwards,
    /// even a change that happened just before.
    pub fn unwatch(&self, id: &str) {
        let mut files = lock(&self.files);
        let Some((_, file)) = lock(&self.held).remove(id) else {
            return;
        };
        if let Some(watcher) = files.as_ref() {
            watcher.remove(&file);
        }
        if lock(&self.held).is_empty() {
            // Dropping it waits for its thread, which only ever takes `held`,
            // and that isn't locked here.
            files.take();
        }
    }

    /// Lets go of everything: the page that held these is gone, and the one
    /// replacing it opens its files again.
    pub fn close_all(&self) {
        let mut files = lock(&self.files);
        lock(&self.held).clear();
        files.take();
    }

    /// The canvas's names for what is held, for a test.
    #[cfg(test)]
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = lock(&self.held).values().map(|(n, _)| n.clone()).collect();
        names.sort();
        names
    }

    /// Whether a watcher is running, for a test.
    #[cfg(test)]
    fn running(&self) -> bool {
        lock(&self.files).is_some()
    }

    fn start(&self) -> Result<Files, taurus_watch::Unwatched> {
        let held = Arc::clone(&self.held);
        let tell = Arc::clone(&self.tell);
        Files::new(move |changed: &Path| {
            // A set, so a file held twice under one name is told once.
            let names: BTreeSet<String> = lock(&held)
                .values()
                .filter(|(_, file)| file == changed)
                .map(|(name, _)| name.clone())
                .collect();
            for name in names {
                tell(&name);
            }
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while holding either, and what one holds is still a
    // usable map if something did.
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn watching() -> (CanvasWatch, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let watch = CanvasWatch::new(move |name| {
            let _ = lock(&tx).send(name.to_string());
        });
        (watch, rx)
    }

    /// FSEvents can hand over events from just before a watch began.
    fn settle(rx: &mpsc::Receiver<String>) {
        std::thread::sleep(Duration::from_millis(400));
        while rx.try_recv().is_ok() {}
    }

    #[test]
    fn a_change_is_told_by_the_name_the_canvas_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.rs");
        std::fs::write(&file, "one").unwrap();
        let (watch, rx) = watching();
        watch
            .watch("1".into(), "src/main.rs".into(), file.clone())
            .unwrap();
        settle(&rx);

        std::fs::write(&file, "two").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            "src/main.rs"
        );
    }

    #[test]
    fn letting_go_of_the_last_hold_stops_the_watcher_and_the_telling() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "").unwrap();
        let (watch, rx) = watching();
        watch
            .watch("1".into(), "a.txt".into(), file.clone())
            .unwrap();
        assert!(watch.running());
        watch.unwatch("1");
        assert!(watch.names().is_empty());
        assert!(
            !watch.running(),
            "a watcher is left running with nothing open"
        );

        std::fs::write(&file, "after").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
        // Twice is nothing.
        watch.unwatch("1");
    }

    #[test]
    fn an_old_hold_let_go_leaves_a_newer_one_on_the_same_file() {
        // A tab moving between folders: the new hold arrives, then the old one
        // is let go of.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shared.txt");
        std::fs::write(&file, "").unwrap();
        let (watch, rx) = watching();
        watch
            .watch("old".into(), "shared.txt".into(), file.clone())
            .unwrap();
        watch
            .watch("new".into(), "shared.txt".into(), file.clone())
            .unwrap();
        watch.unwatch("old");
        assert_eq!(watch.names(), ["shared.txt"]);
        settle(&rx);

        std::fs::write(&file, "x").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            "shared.txt"
        );
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }

    #[test]
    fn closing_everything_drops_every_hold() {
        let dir = tempfile::tempdir().unwrap();
        let (watch, rx) = watching();
        for name in ["a", "b"] {
            let file = dir.path().join(name);
            std::fs::write(&file, "").unwrap();
            watch.watch(name.into(), name.into(), file).unwrap();
        }
        watch.close_all();
        assert!(watch.names().is_empty());
        assert!(!watch.running());

        std::fs::write(dir.path().join("a"), "after").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }
}
