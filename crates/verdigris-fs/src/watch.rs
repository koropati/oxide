//! File watching for the editor (ADR-0012): a set of directories, each watched
//! on its own (not recursively), reported in debounced batches.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// Changes closer together than this arrive as one batch: a save (write to a
/// temp file, rename) or `git checkout` touches many paths at once.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// Watches exactly the directories it is given; their direct children's
/// changes reach `on_change` from a background thread.
pub struct DirWatcher {
    watcher: RecommendedWatcher,
    dirs: HashSet<PathBuf>,
}

impl DirWatcher {
    /// `on_change` gets each batch of changed paths (files or directories,
    /// sorted, no duplicates). It stops being called once it returns `false`.
    pub fn new(
        mut on_change: impl FnMut(Vec<PathBuf>) -> bool + Send + 'static,
    ) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            // Reads and opens change nothing; errors (a removed watch) carry no path.
            if let Ok(event) = event
                && !matches!(event.kind, EventKind::Access(_))
            {
                let _ = tx.send(event.paths);
            }
        })?;
        std::thread::Builder::new()
            .name("file-watcher".into())
            .spawn(move || {
                // Ends when the watcher (and with it the sender) is dropped.
                while let Ok(first) = rx.recv() {
                    let mut batch: HashSet<PathBuf> = first.into_iter().collect();
                    while let Ok(more) = rx.recv_timeout(DEBOUNCE) {
                        batch.extend(more);
                    }
                    let mut batch: Vec<PathBuf> = batch.into_iter().collect();
                    batch.sort();
                    if !on_change(batch) {
                        return;
                    }
                }
            })
            .map_err(notify::Error::io)?;
        Ok(Self {
            watcher,
            dirs: HashSet::new(),
        })
    }

    /// Watch `dirs` and nothing else. Directories that can't be watched (gone,
    /// no permission) are skipped and tried again on the next call.
    pub fn watch_dirs(&mut self, dirs: HashSet<PathBuf>) {
        for gone in self.dirs.difference(&dirs) {
            let _ = self.watcher.unwatch(gone);
        }
        let mut watched = HashSet::with_capacity(dirs.len());
        for dir in dirs {
            if self.dirs.contains(&dir)
                || self
                    .watcher
                    .watch(&dir, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                watched.insert(dir);
            }
        }
        self.dirs = watched;
    }

    pub fn dirs(&self) -> &HashSet<PathBuf> {
        &self.dirs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("verdigris-watch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Batches until one mentions `path`, or a timeout.
    fn wait_for(rx: &mpsc::Receiver<Vec<PathBuf>>, path: &std::path::Path) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(batch) if batch.iter().any(|p| p == path) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn reports_changes_in_watched_directories_only() {
        let dir = temp_dir("dirs");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = DirWatcher::new(move |batch| tx.send(batch).is_ok()).unwrap();
        watcher.watch_dirs(HashSet::from([dir.clone(), dir.join("missing")]));
        assert_eq!(
            watcher.dirs(),
            &HashSet::from([dir.clone()]),
            "missing dirs are skipped"
        );

        let file = dir.join("a.txt");
        std::fs::write(&file, "one").unwrap();
        assert!(wait_for(&rx, &file), "a new file in a watched dir");

        // Not recursive: a file in a subdirectory isn't reported...
        std::fs::write(sub.join("b.txt"), "two").unwrap();
        std::fs::write(&file, "three").unwrap(); // a later change that is
        let mut seen = Vec::new();
        while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
            seen.extend(batch);
        }
        assert!(!seen.contains(&sub.join("b.txt")), "{seen:?}");
        // ...until its directory is watched too; the old set is replaced.
        watcher.watch_dirs(HashSet::from([sub.clone()]));
        std::fs::write(sub.join("b.txt"), "four").unwrap();
        assert!(wait_for(&rx, &sub.join("b.txt")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
