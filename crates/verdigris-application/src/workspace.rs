//! Open editors (tabs) and the use cases around them.

use std::path::{Path, PathBuf};

use verdigris_domain::{Document, Edit, Transaction};

use crate::files::{FileError, FileSystem, fingerprint, open_fingerprinted};

/// One open editor: a document, where it lives, and what was last saved.
#[derive(Debug, Clone)]
pub struct Tab {
    /// Stable while the tab is open (indexes shift as tabs close).
    id: u64,
    path: Option<PathBuf>,
    doc: Document,
    saved_version: u64,
    /// Shows a file it can't edit (an image, a binary): no text, never saved.
    viewer: bool,
    /// Fingerprint of the file as last read or written here; a save finding
    /// something else on disk is a conflict.
    disk: Option<u64>,
    /// The file was gone (or unreadable) when last looked for; VS Code's "(deleted)".
    deleted: bool,
}

impl Tab {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn doc(&self) -> &Document {
        &self.doc
    }

    pub fn is_viewer(&self) -> bool {
        self.viewer
    }

    /// Its file was deleted on disk; saving writes it again.
    pub fn is_deleted(&self) -> bool {
        self.deleted
    }

    pub fn doc_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    /// Has text changed since it was opened or last saved?
    pub fn is_dirty(&self) -> bool {
        self.doc.version() != self.saved_version
    }

    pub fn title(&self) -> String {
        match self.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".into(),
        }
    }
}

/// Outcome of [`Workspace::close`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    Closed,
    /// Not closed: it has unsaved changes. Ask, then close again with `discard`.
    Unsaved,
}

/// What [`Workspace::reload`] did with a file that changed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    /// Not open in a text tab, or the disk already has the tab's text.
    Unchanged,
    /// The tab now has the file's text, as one undo step.
    Reloaded,
    /// The tab has unsaved changes, so it was left alone.
    Conflict,
    /// The file is gone or can't be read as text any more.
    Missing,
}

/// Write the tab's text to `path`; it is then saved and that is the disk's content.
fn write(fs: &impl FileSystem, path: &Path, tab: &mut Tab) -> Result<(), FileError> {
    let bytes = tab.doc.to_bytes();
    fs.write_atomic(path, &bytes)
        .map_err(|source| FileError::Io {
            path: path.into(),
            source,
        })?;
    tab.saved_version = tab.doc.version();
    tab.disk = Some(fingerprint(&bytes));
    tab.deleted = false;
    Ok(())
}

/// Bring `tab` to its file's text; with unsaved changes only when `force`d.
fn reload_tab(tab: &mut Tab, fs: &impl FileSystem, force: bool) -> Reload {
    let Some(path) = tab.path.clone() else {
        return Reload::Unchanged;
    };
    let Ok((disk, print)) = open_fingerprinted(fs, &path) else {
        tab.deleted = true;
        return Reload::Missing;
    };
    tab.deleted = false;
    let (old, new) = (tab.doc.buffer().to_string(), disk.buffer().to_string());
    if old == new {
        // The disk caught up with the tab (or someone wrote the same text).
        tab.disk = Some(print);
        if force {
            tab.saved_version = tab.doc.version();
        }
        return Reload::Unchanged;
    }
    if tab.is_dirty() && !force {
        return Reload::Conflict;
    }
    let applied = Transaction::new(vec![minimal_edit(&old, &new)]).and_then(|tx| tab.doc.apply(tx));
    if applied.is_err() {
        return Reload::Unchanged;
    }
    tab.saved_version = tab.doc.version();
    tab.disk = Some(print);
    Reload::Reloaded
}

/// The one edit that turns `old` into `new`: everything between their common
/// start and end, so cursors outside the change stay put.
fn minimal_edit(old: &str, new: &str) -> Edit {
    let same = |a: &(char, char)| a.0 == a.1;
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let start = old[..prefix].chars().count();
    let removed = old[prefix..old.len() - suffix].chars().count();
    Edit::replace(start..start + removed, &new[prefix..new.len() - suffix])
}

#[derive(Debug, Default)]
pub struct Workspace {
    tabs: Vec<Tab>,
    active: Option<usize>,
    next_id: u64,
}

impl Workspace {
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active?)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active?)
    }

    /// Where the tab with `id` is now, if still open.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Open `path` in a new tab, or focus it if it is already open.
    // LIMIT: compares paths as given, so `a/../b.rs` and `b.rs` open twice; normalise
    // through the FileSystem port when symlinked or relative workspaces show up.
    pub fn open(&mut self, fs: &impl FileSystem, path: &Path) -> Result<(), FileError> {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path.as_deref() == Some(path))
        {
            self.active = Some(i);
            return Ok(());
        }
        let (doc, disk) = open_fingerprinted(fs, path)?;
        self.push(Tab {
            id: 0,
            path: Some(path.to_path_buf()),
            doc,
            saved_version: 0,
            viewer: false,
            disk: Some(disk),
            deleted: false,
        });
        Ok(())
    }

    /// Open `path` in a view-only tab (images, binaries), or focus it.
    pub fn open_viewer(&mut self, path: &Path) {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path.as_deref() == Some(path))
        {
            self.active = Some(i);
            return;
        }
        self.push(Tab {
            id: 0,
            path: Some(path.to_path_buf()),
            doc: Document::new(""),
            saved_version: 0,
            viewer: true,
            disk: None,
            deleted: false,
        });
    }

    pub fn new_untitled(&mut self) {
        self.push(Tab {
            id: 0,
            path: None,
            doc: Document::new(""),
            saved_version: 0,
            viewer: false,
            disk: None,
            deleted: false,
        });
    }

    fn push(&mut self, mut tab: Tab) {
        self.next_id += 1;
        tab.id = self.next_id;
        self.tabs.push(tab);
        self.active = Some(self.tabs.len() - 1);
    }

    /// Out-of-range indexes are ignored.
    pub fn activate(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = Some(index);
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab, wrapping around.
    pub fn cycle(&mut self, forward: bool) {
        let (Some(i), n) = (self.active, self.tabs.len()) else {
            return;
        };
        self.active = Some(if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        });
    }

    /// Close a tab; refuses tabs with unsaved changes unless `discard`.
    /// Like VS Code, focus moves to the tab that takes the closed one's place.
    pub fn close(&mut self, index: usize, discard: bool) -> Close {
        let Some(tab) = self.tabs.get(index) else {
            return Close::Closed;
        };
        if tab.is_dirty() && !discard {
            return Close::Unsaved;
        }
        self.tabs.remove(index);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(a) if a > index => Some(a - 1),
            Some(a) => Some(a.min(self.tabs.len() - 1)),
            None => None,
        };
        Close::Closed
    }

    /// Save As: write the active tab to `path` and make that its file.
    /// Callers check for an existing file first (see `FileSystem::read`).
    // LIMIT: another tab already showing `path` keeps its own copy.
    pub fn save_active_as(&mut self, fs: &impl FileSystem, path: &Path) -> Result<(), FileError> {
        let Some(tab) = self.active_mut() else {
            return Ok(());
        };
        // A viewer's empty text must never overwrite the file it shows.
        if tab.viewer {
            return Ok(());
        }
        write(fs, path, tab)?;
        tab.path = Some(path.to_path_buf());
        Ok(())
    }

    /// `from` was renamed or moved to `to`: tabs of it, or of files inside it,
    /// follow. Returns how many did.
    pub fn moved(&mut self, from: &Path, to: &Path) -> usize {
        let mut n = 0;
        for tab in &mut self.tabs {
            let Some(rest) = tab.path.as_deref().and_then(|p| p.strip_prefix(from).ok()) else {
                continue;
            };
            let new = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            tab.path = Some(new);
            n += 1;
        }
        n
    }

    /// `path` changed on disk: bring its tab up to date, unless the tab has
    /// unsaved changes (VS Code asks on save then; here the tab keeps its text).
    // LIMIT: keeps the tab's line ending and BOM setting from when it was opened.
    pub fn reload(&mut self, fs: &impl FileSystem, path: &Path) -> Reload {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.path.as_deref() == Some(path) && !t.viewer)
        else {
            return Reload::Unchanged;
        };
        reload_tab(tab, fs, false)
    }

    /// File: Revert File: the active tab takes the file's text from disk,
    /// unsaved changes or not (one undo step brings them back).
    pub fn revert_active(&mut self, fs: &impl FileSystem) -> Reload {
        match self.active_mut().filter(|t| !t.viewer && t.path.is_some()) {
            Some(tab) => reload_tab(tab, fs, true),
            None => Reload::Unchanged,
        }
    }

    /// Save the active tab. `Ok(None)` when there is nothing to save to
    /// (no tab, or an untitled one).
    // LIMIT: no "Save As" yet, so untitled tabs cannot be saved; needs a file dialog.
    /// A file changed on disk since it was opened or last saved is not
    /// overwritten: that is `FileError::Conflict` (see `overwrite_active`).
    pub fn save_active(&mut self, fs: &impl FileSystem) -> Result<Option<PathBuf>, FileError> {
        self.save_active_checked(fs, false)
    }

    /// Save over whatever is on disk now (the conflict's "Overwrite").
    pub fn overwrite_active(&mut self, fs: &impl FileSystem) -> Result<Option<PathBuf>, FileError> {
        self.save_active_checked(fs, true)
    }

    fn save_active_checked(
        &mut self,
        fs: &impl FileSystem,
        overwrite: bool,
    ) -> Result<Option<PathBuf>, FileError> {
        match self.active.and_then(|i| self.tabs.get(i)).map(Tab::id) {
            Some(id) => self.save_tab(fs, id, overwrite),
            None => Ok(None),
        }
    }

    /// Save tab `id` (auto save does every dirty one), with the same conflict
    /// check as `save_active`. `Ok(None)`: gone, untitled or a viewer.
    pub fn save_tab(
        &mut self,
        fs: &impl FileSystem,
        id: u64,
        overwrite: bool,
    ) -> Result<Option<PathBuf>, FileError> {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return Ok(None);
        };
        let Some(path) = tab.path.clone().filter(|_| !tab.viewer) else {
            return Ok(None);
        };
        // A file that is gone or unreadable now is simply written again.
        if !overwrite && let (Some(known), Ok(now)) = (tab.disk, fs.read(&path)) {
            let now = fingerprint(&now);
            if now != known && now != fingerprint(&tab.doc.to_bytes()) {
                return Err(FileError::Conflict { path });
            }
        }
        write(fs, &path, tab)?;
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io;

    use super::*;
    use crate::{Command, DirEntry, execute};

    #[derive(Default)]
    struct MemFs(RefCell<HashMap<PathBuf, Vec<u8>>>);

    impl FileSystem for MemFs {
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.0
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().insert(path.into(), contents.to_vec());
            Ok(())
        }
        fn list_dir(&self, _dir: &Path) -> io::Result<Vec<DirEntry>> {
            Ok(Vec::new())
        }
        fn walk_files(&self, _root: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
            Ok(self.0.borrow().keys().take(limit).cloned().collect())
        }
    }

    fn fs_with(files: &[(&str, &str)]) -> MemFs {
        let fs = MemFs::default();
        for (p, text) in files {
            fs.write_atomic(Path::new(p), text.as_bytes()).unwrap();
        }
        fs
    }

    fn titles(w: &Workspace) -> Vec<String> {
        w.tabs().iter().map(Tab::title).collect()
    }

    #[test]
    fn tabs_follow_a_renamed_file_or_folder() {
        let fs = fs_with(&[("d/a.rs", "a"), ("d/sub/b.rs", "b"), ("dd.rs", "c")]);
        let mut w = Workspace::default();
        for p in ["d/a.rs", "d/sub/b.rs", "dd.rs"] {
            w.open(&fs, Path::new(p)).unwrap();
        }
        assert_eq!(w.moved(Path::new("d"), Path::new("e")), 2, "not dd.rs");
        let paths: Vec<_> = w
            .tabs()
            .iter()
            .map(|t| t.path().unwrap().to_path_buf())
            .collect();
        assert_eq!(
            paths,
            [PathBuf::from("e/a.rs"), "e/sub/b.rs".into(), "dd.rs".into()]
        );
        assert_eq!(w.moved(Path::new("dd.rs"), Path::new("x.rs")), 1);
        assert_eq!(w.tabs()[2].title(), "x.rs");
    }

    #[test]
    fn a_deleted_file_marks_its_tab_until_it_is_back_or_saved() {
        let fs = fs_with(&[("a.rs", "a")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        let deleted = |w: &Workspace| w.tabs()[0].is_deleted();
        assert!(!deleted(&w));
        fs.0.borrow_mut().remove(Path::new("a.rs"));
        assert_eq!(w.reload(&fs, Path::new("a.rs")), Reload::Missing);
        assert!(deleted(&w) && !w.tabs()[0].is_dirty(), "kept, not dirty");
        // It comes back (git checkout): the mark goes.
        fs.write_atomic(Path::new("a.rs"), b"a").unwrap();
        w.reload(&fs, Path::new("a.rs"));
        assert!(!deleted(&w));
        // Deleted again, then saved: the file is written anew.
        fs.0.borrow_mut().remove(Path::new("a.rs"));
        w.reload(&fs, Path::new("a.rs"));
        assert!(deleted(&w));
        w.save_active(&fs).unwrap();
        assert!(!deleted(&w));
        assert_eq!(fs.read(Path::new("a.rs")).unwrap(), b"a");
    }

    #[test]
    fn reload_follows_the_disk_unless_the_tab_has_unsaved_changes() {
        let fs = fs_with(&[("a.rs", "fn a() {}\nfn b() {}\n"), ("b.rs", "b")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        let doc = |w: &Workspace| w.tabs()[0].doc().buffer().to_string();
        execute(w.active_mut().unwrap().doc_mut(), Command::SetCursor(15)).unwrap();
        assert_eq!(
            w.reload(&fs, Path::new("a.rs")),
            Reload::Unchanged,
            "same text"
        );

        fs.write_atomic(Path::new("a.rs"), b"fn a() { 1 }\nfn b() {}\n")
            .unwrap();
        assert_eq!(w.reload(&fs, Path::new("a.rs")), Reload::Reloaded);
        assert_eq!(doc(&w), "fn a() { 1 }\nfn b() {}\n");
        let tab = &w.tabs()[0];
        assert!(!tab.is_dirty());
        assert_eq!(
            tab.doc().selections().as_slice()[0].head,
            18, // 15 + the 3 chars of " 1 " inserted before it
            "the cursor after the change moved with its text"
        );
        execute(w.active_mut().unwrap().doc_mut(), Command::Undo).unwrap();
        assert_eq!(
            doc(&w),
            "fn a() {}\nfn b() {}\n",
            "a reload is one undo step"
        );

        // Unsaved changes win; a vanished file leaves the tab as it is.
        fs.write_atomic(Path::new("a.rs"), b"other").unwrap();
        assert_eq!(w.reload(&fs, Path::new("a.rs")), Reload::Conflict);
        fs.0.borrow_mut().remove(Path::new("a.rs"));
        assert_eq!(w.reload(&fs, Path::new("a.rs")), Reload::Missing);
        assert_eq!(
            w.reload(&fs, Path::new("b.rs")),
            Reload::Unchanged,
            "not open"
        );
    }

    #[test]
    fn saving_over_a_file_changed_elsewhere_is_a_conflict() {
        let fs = fs_with(&[("a.rs", "one")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        let edit = |w: &mut Workspace, text: &str| {
            let doc = w.active_mut().unwrap().doc_mut();
            execute(doc, Command::SelectAll).unwrap();
            execute(doc, Command::InsertText(text.into())).unwrap();
        };
        edit(&mut w, "mine");
        // Someone else writes the file while it has unsaved changes.
        fs.write_atomic(Path::new("a.rs"), b"theirs").unwrap();
        assert_eq!(w.reload(&fs, Path::new("a.rs")), Reload::Conflict);
        assert!(matches!(
            w.save_active(&fs),
            Err(FileError::Conflict { .. })
        ));
        assert_eq!(
            fs.read(Path::new("a.rs")).unwrap(),
            b"theirs",
            "not overwritten"
        );
        // Overwrite takes ours; later saves are plain again.
        assert_eq!(w.overwrite_active(&fs).unwrap(), Some("a.rs".into()));
        assert_eq!(fs.read(Path::new("a.rs")).unwrap(), b"mine");
        edit(&mut w, "mine 2");
        assert!(w.save_active(&fs).is_ok());

        // Revert takes theirs, undoably; the disk is then what the tab knows.
        fs.write_atomic(Path::new("a.rs"), b"theirs again").unwrap();
        edit(&mut w, "mine 3");
        assert_eq!(w.revert_active(&fs), Reload::Reloaded);
        let tab = w.active().unwrap();
        assert_eq!(tab.doc().buffer().to_string(), "theirs again");
        assert!(!tab.is_dirty());
        edit(&mut w, "after revert");
        assert!(w.save_active(&fs).is_ok());

        // The same text arriving on disk is no conflict; a deleted file is written again.
        edit(&mut w, "same");
        fs.write_atomic(Path::new("a.rs"), b"same").unwrap();
        assert!(w.save_active(&fs).is_ok());
        fs.0.borrow_mut().remove(Path::new("a.rs"));
        assert!(w.save_active(&fs).is_ok());
        assert_eq!(fs.read(Path::new("a.rs")).unwrap(), b"same");
    }

    #[test]
    fn save_tab_saves_a_tab_that_is_not_active() {
        let fs = fs_with(&[("a.rs", "a"), ("b.rs", "b")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        let a = w.active().unwrap().id();
        execute(
            w.active_mut().unwrap().doc_mut(),
            Command::InsertText("x".into()),
        )
        .unwrap();
        w.open(&fs, Path::new("b.rs")).unwrap();
        assert_eq!(w.save_tab(&fs, a, false).unwrap(), Some("a.rs".into()));
        assert_eq!(fs.read(Path::new("a.rs")).unwrap(), b"xa");
        assert!(!w.tabs()[0].is_dirty());
        assert_eq!(w.save_tab(&fs, 999, false).unwrap(), None, "no such tab");
    }

    #[test]
    fn minimal_edit_keeps_common_ends() {
        let e = minimal_edit("añb xyz", "añb Xyz");
        assert_eq!((e.range, e.text.as_str()), (4..5, "X"));
        let e = minimal_edit("aaa", "aaaa");
        assert_eq!((e.range, e.text.as_str()), (3..3, "a"));
        let e = minimal_edit("abc", "");
        assert_eq!((e.range, e.text.as_str()), (0..3, ""));
    }

    #[test]
    fn tab_ids_stay_put_when_others_close() {
        let fs = fs_with(&[("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c")]);
        let mut w = Workspace::default();
        for f in ["a.rs", "b.rs", "c.rs"] {
            w.open(&fs, Path::new(f)).unwrap();
        }
        let ids: Vec<u64> = w.tabs().iter().map(Tab::id).collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.windows(2).all(|p| p[0] != p[1]), "unique");
        assert_eq!(w.close(0, false), Close::Closed);
        assert_eq!(
            w.index_of(ids[2]),
            Some(1),
            "c moved down, its id didn't change"
        );
        assert_eq!(w.index_of(ids[0]), None);
        w.new_untitled();
        assert!(
            !ids.contains(&w.active().unwrap().id()),
            "ids are never reused"
        );
    }

    #[test]
    fn viewer_tabs_show_files_and_never_save_over_them() {
        let fs = MemFs::default();
        fs.write_atomic(Path::new("logo.png"), &[0x89, b'P', b'N', b'G'])
            .unwrap();
        fs.write_atomic(Path::new("a.rs"), b"a").unwrap();
        let mut w = Workspace::default();
        w.open_viewer(Path::new("logo.png"));
        w.open(&fs, Path::new("a.rs")).unwrap();
        w.open_viewer(Path::new("logo.png"));
        assert_eq!(titles(&w), ["logo.png", "a.rs"], "opening again focuses it");
        assert_eq!(w.active_index(), Some(0));
        let tab = w.active().unwrap();
        assert!(tab.is_viewer() && !tab.is_dirty());
        assert!(!w.tabs()[1].is_viewer());
        // Neither save nor save-as writes the viewer's (empty) text.
        assert_eq!(w.save_active(&fs).unwrap(), None);
        w.save_active_as(&fs, Path::new("copy.png")).unwrap();
        assert_eq!(
            fs.read(Path::new("logo.png")).unwrap(),
            [0x89, b'P', b'N', b'G']
        );
        assert!(fs.read(Path::new("copy.png")).is_err());
        assert_eq!(w.close(0, false), Close::Closed);
    }

    #[test]
    fn opening_twice_focuses_the_existing_tab() {
        let fs = fs_with(&[("src/a.rs", "a"), ("b.rs", "b")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("src/a.rs")).unwrap();
        w.open(&fs, Path::new("b.rs")).unwrap();
        w.open(&fs, Path::new("src/a.rs")).unwrap();
        assert_eq!(titles(&w), ["a.rs", "b.rs"]);
        assert_eq!(w.active_index(), Some(0));
        assert!(w.open(&fs, Path::new("missing.rs")).is_err());
        assert_eq!(w.tabs().len(), 2);
    }

    #[test]
    fn dirty_tab_is_not_closed_without_discard() {
        let fs = fs_with(&[("a.rs", "a")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        let tab = w.active_mut().unwrap();
        execute(tab.doc_mut(), Command::Type("x".into())).unwrap();
        assert!(w.active().unwrap().is_dirty());

        assert_eq!(w.close(0, false), Close::Unsaved);
        assert_eq!(w.tabs().len(), 1);
        assert_eq!(w.close(0, true), Close::Closed);
        assert!(w.active().is_none());
    }

    #[test]
    fn save_clears_dirty_and_writes_file() {
        let fs = fs_with(&[("a.rs", "a")]);
        let mut w = Workspace::default();
        w.open(&fs, Path::new("a.rs")).unwrap();
        execute(w.active_mut().unwrap().doc_mut(), Command::Type("x".into())).unwrap();
        assert_eq!(w.save_active(&fs).unwrap(), Some(PathBuf::from("a.rs")));
        assert!(!w.active().unwrap().is_dirty());
        assert_eq!(fs.read(Path::new("a.rs")).unwrap(), b"xa");
        assert_eq!(w.close(0, false), Close::Closed);
    }

    #[test]
    fn untitled_tabs_have_nothing_to_save_to() {
        let fs = MemFs::default();
        let mut w = Workspace::default();
        assert_eq!(w.save_active(&fs).unwrap(), None);
        w.new_untitled();
        assert_eq!(titles(&w), ["Untitled"]);
        assert_eq!(w.save_active(&fs).unwrap(), None);
    }

    #[test]
    fn save_as_gives_an_untitled_tab_its_file() {
        let fs = MemFs::default();
        let mut w = Workspace::default();
        w.new_untitled();
        execute(
            w.active_mut().unwrap().doc_mut(),
            Command::Type("hi".into()),
        )
        .unwrap();
        w.save_active_as(&fs, Path::new("notes.txt")).unwrap();
        let tab = w.active().unwrap();
        assert_eq!(
            (tab.title(), tab.is_dirty()),
            ("notes.txt".to_string(), false)
        );
        assert_eq!(fs.read(Path::new("notes.txt")).unwrap(), b"hi");
        assert_eq!(
            w.save_active(&fs).unwrap(),
            Some(PathBuf::from("notes.txt"))
        ); // plain Save now works
    }

    #[test]
    fn closing_moves_focus_like_vs_code() {
        let fs = fs_with(&[("a", ""), ("b", ""), ("c", "")]);
        let mut w = Workspace::default();
        for p in ["a", "b", "c"] {
            w.open(&fs, Path::new(p)).unwrap();
        }
        w.activate(1);
        w.close(1, false); // active closed: the right neighbour takes its place
        assert_eq!(w.active().map(Tab::title).as_deref(), Some("c"));
        w.close(0, false); // closing a tab left of the active one keeps focus on it
        assert_eq!(w.active().map(Tab::title).as_deref(), Some("c"));
        w.close(0, false);
        assert_eq!(w.active_index(), None);
    }

    #[test]
    fn cycle_wraps_and_activate_ignores_bad_index() {
        let fs = fs_with(&[("a", ""), ("b", "")]);
        let mut w = Workspace::default();
        w.cycle(true); // no tabs: nothing happens
        w.open(&fs, Path::new("a")).unwrap();
        w.open(&fs, Path::new("b")).unwrap();
        w.cycle(true);
        assert_eq!(w.active_index(), Some(0));
        w.cycle(false);
        assert_eq!(w.active_index(), Some(1));
        w.activate(9);
        assert_eq!(w.active_index(), Some(1));
    }
}
