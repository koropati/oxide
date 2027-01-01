//! Open/save and folder-listing use cases, and the filesystem port they need.

use std::io;
use std::path::{Path, PathBuf};

use verdigris_domain::{Document, DomainError};

/// Port implemented by infrastructure (e.g. `verdigris-fs`). Synchronous by design
/// (ADR-0002): presentation runs these off the UI thread.
pub trait FileSystem {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Replace the file so readers see either the old or the new contents, never a mix.
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
    /// Direct children of `dir`, unsorted. Version-control metadata (`.git`, ...)
    /// is left out; gitignored entries are included and flagged.
    fn list_dir(&self, dir: &Path) -> io::Result<Vec<DirEntry>>;
    /// Every file under `root`, recursively, skipping the same entries `list_dir`
    /// hides, anything gitignored, and dependency folders (`node_modules`).
    /// At most `limit` files, the shallowest kept when there are more.
    fn walk_files(&self, root: &Path, limit: usize) -> io::Result<Vec<PathBuf>>;
    /// A new empty file (and its missing parent folders); fails if something
    /// is already there.
    fn create_file(&self, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// A new folder, with any missing parents; fails if something is already there.
    fn create_dir(&self, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Move or rename a file or folder; fails if `to` exists.
    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Move a file or folder to the OS trash, where it can be restored.
    fn trash(&self, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Delete a file, or a folder with everything in it.
    fn remove(&self, _path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Copy a file, or a folder with everything in it; fails if `to` exists.
    fn copy(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// The Explorer's Paste: `from` copied (or moved, for a cut) into `dir`
/// under a name not taken there yet (`a copy.rs`, `a copy 2.rs`, as VS Code
/// names them); returns where it went.
pub fn paste(fs: &impl FileSystem, from: &Path, dir: &Path, cut: bool) -> io::Result<PathBuf> {
    if dir.starts_with(from) {
        return Err(io::Error::other("a folder can't go inside itself"));
    }
    if cut && from.parent() == Some(dir) {
        return Ok(from.to_path_buf());
    }
    let name = from
        .file_name()
        .ok_or_else(|| io::Error::other("nothing to paste"))?;
    let taken: std::collections::HashSet<std::ffi::OsString> = fs
        .list_dir(dir)?
        .into_iter()
        .filter_map(|e| e.path.file_name().map(ToOwned::to_owned))
        .collect();
    let to = dir.join(
        free_name(name, |n| taken.contains(n))
            .ok_or_else(|| io::Error::other("no free name left for the copy"))?,
    );
    if cut {
        fs.rename(from, &to)?;
    } else {
        fs.copy(from, &to)?;
    }
    Ok(to)
}

/// `name`, or `stem copy.ext`, `stem copy 2.ext`... whichever isn't taken.
fn free_name(
    name: &std::ffi::OsStr,
    taken: impl Fn(&std::ffi::OsStr) -> bool,
) -> Option<std::ffi::OsString> {
    if !taken(name) {
        return Some(name.to_owned());
    }
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or(name);
    (1..10_000).find_map(|n| {
        let mut candidate = stem.to_os_string();
        candidate.push(" copy");
        if n > 1 {
            candidate.push(format!(" {n}"));
        }
        if let Some(ext) = path.extension() {
            candidate.push(".");
            candidate.push(ext);
        }
        (!taken(&candidate)).then_some(candidate)
    })
}

/// A name typed for a new or renamed entry, as a path under `dir`. Empty
/// names, absolute paths and `..` are refused, so it never leaves `dir`;
/// `a/b.rs` names `b.rs` in a new folder `a`.
pub fn child_path(dir: &Path, name: &str) -> Option<PathBuf> {
    use std::path::Component;
    let name = Path::new(name.trim());
    let mut parts = name.components().peekable();
    parts.peek()?;
    let ok = parts.all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    (ok && name.file_name().is_some()).then(|| dir.join(name))
}

/// One child in the project tree. Paths may be non-UTF-8; only display is lossy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Matched by `.gitignore` (or `.ignore` / git exclude): shown dimmed, never auto-expanded.
    pub ignored: bool,
}

impl DirEntry {
    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", .path.display())]
    Decode { path: PathBuf, source: DomainError },
    /// Not saved: the file changed on disk since it was opened or last saved.
    #[error("{}: the file on disk is newer than your changes", .path.display())]
    Conflict { path: PathBuf },
}

/// Identifies file contents, to notice a file changed by someone else.
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

pub fn open(fs: &impl FileSystem, path: &Path) -> Result<Document, FileError> {
    open_fingerprinted(fs, path).map(|(doc, _)| doc)
}

/// `open`, with the fingerprint of the bytes read.
pub(crate) fn open_fingerprinted(
    fs: &impl FileSystem,
    path: &Path,
) -> Result<(Document, u64), FileError> {
    let bytes = fs.read(path).map_err(|source| FileError::Io {
        path: path.into(),
        source,
    })?;
    let doc = Document::from_bytes(&bytes).map_err(|source| FileError::Decode {
        path: path.into(),
        source,
    })?;
    Ok((doc, fingerprint(&bytes)))
}

/// One folder level for the project tree (expanded lazily, one call per folder),
/// sorted like VS Code's explorer: folders first, then case-insensitive by name.
// LIMIT: plain case-insensitive order, so `file10` sorts before `file2`; add natural
// (numeric-aware) comparison if users notice.
pub fn list_dir(fs: &impl FileSystem, dir: &Path) -> Result<Vec<DirEntry>, FileError> {
    let mut entries = fs.list_dir(dir).map_err(|source| FileError::Io {
        path: dir.into(),
        source,
    })?;
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name().to_lowercase(), e.name().into_owned()));
    Ok(entries)
}

/// Files for Quick Open and Search, sorted.
// LIMIT: walks synchronously and caps at `limit`; index in the background and watch
// for changes once workspaces get large.
pub fn workspace_files(
    fs: &impl FileSystem,
    root: &Path,
    limit: usize,
) -> Result<Vec<PathBuf>, FileError> {
    let mut files = fs.walk_files(root, limit).map_err(|source| FileError::Io {
        path: root.into(),
        source,
    })?;
    files.sort();
    Ok(files)
}

pub fn save(fs: &impl FileSystem, path: &Path, doc: &Document) -> Result<(), FileError> {
    fs.write_atomic(path, &doc.to_bytes())
        .map_err(|source| FileError::Io {
            path: path.into(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;
    use crate::{Command, execute};

    #[test]
    fn paste_finds_a_free_name_and_moves_on_cut() {
        #[derive(Default)]
        struct Fs(RefCell<Vec<String>>);
        impl FileSystem for Fs {
            fn read(&self, _: &Path) -> io::Result<Vec<u8>> {
                Ok(Vec::new())
            }
            fn write_atomic(&self, _: &Path, _: &[u8]) -> io::Result<()> {
                Ok(())
            }
            fn walk_files(&self, _: &Path, _: usize) -> io::Result<Vec<PathBuf>> {
                Ok(Vec::new())
            }
            fn list_dir(&self, dir: &Path) -> io::Result<Vec<DirEntry>> {
                let entry = |n: &str| DirEntry {
                    path: dir.join(n),
                    is_dir: false,
                    ignored: false,
                };
                Ok(vec![entry("a.rs"), entry("a copy.rs"), entry(".env")])
            }
            fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
                let call = format!("copy {} {}", from.display(), to.display());
                self.0.borrow_mut().push(call);
                Ok(())
            }
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                let call = format!("move {} {}", from.display(), to.display());
                self.0.borrow_mut().push(call);
                Ok(())
            }
        }
        let fs = Fs::default();
        let dir = Path::new("/p");
        let to = |from: &str, cut| paste(&fs, Path::new(from), dir, cut).unwrap();
        assert_eq!(to("/p/a.rs", false), Path::new("/p/a copy 2.rs"));
        assert_eq!(to("/q/b.rs", false), Path::new("/p/b.rs"));
        assert_eq!(to("/q/.env", true), Path::new("/p/.env copy"));
        assert_eq!(to("/p/a.rs", true), Path::new("/p/a.rs"), "already there");
        assert_eq!(
            *fs.0.borrow(),
            [
                "copy /p/a.rs /p/a copy 2.rs",
                "copy /q/b.rs /p/b.rs",
                "move /q/.env /p/.env copy"
            ]
        );
        assert!(paste(&fs, Path::new("/p"), Path::new("/p/sub"), false).is_err());
    }

    #[derive(Default)]
    struct MemFs(RefCell<HashMap<PathBuf, Vec<u8>>>, Vec<DirEntry>);

    impl FileSystem for MemFs {
        fn list_dir(&self, _dir: &Path) -> io::Result<Vec<DirEntry>> {
            Ok(self.1.clone())
        }

        fn walk_files(&self, _root: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
            Ok(self.0.borrow().keys().take(limit).cloned().collect())
        }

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
    }

    #[test]
    fn open_edit_save_preserves_bom_and_crlf() {
        let fs = MemFs::default();
        let path = Path::new("a.txt");
        fs.write_atomic(path, b"\xEF\xBB\xBFone\r\n").unwrap();

        let mut doc = open(&fs, path).unwrap();
        execute(&mut doc, Command::SetCursor(5)).unwrap();
        execute(&mut doc, Command::InsertText("two".into())).unwrap();
        execute(&mut doc, Command::InsertNewline).unwrap();
        save(&fs, path, &doc).unwrap();

        assert_eq!(fs.read(path).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\n");
    }

    #[test]
    fn list_dir_sorts_folders_first_case_insensitive() {
        let entry = |name: &str, is_dir| DirEntry {
            path: PathBuf::from("p").join(name),
            is_dir,
            ignored: false,
        };
        let fs = MemFs(
            RefCell::default(),
            vec![
                entry("b.rs", false),
                entry("Zeta", true),
                entry("A.md", false),
                entry("alpha", true),
                entry("a.md", false),
            ],
        );
        let names: Vec<_> = list_dir(&fs, Path::new("p"))
            .unwrap()
            .iter()
            .map(|e| e.name().into_owned())
            .collect();
        assert_eq!(names, ["alpha", "Zeta", "A.md", "a.md", "b.rs"]);
    }

    #[test]
    fn typed_names_stay_inside_their_folder() {
        let dir = Path::new("/w/src");
        assert_eq!(child_path(dir, " a.rs "), Some(dir.join("a.rs")));
        assert_eq!(child_path(dir, "sub/b.rs"), Some(dir.join("sub/b.rs")));
        assert_eq!(child_path(dir, "./c"), Some(dir.join("./c")));
        for bad in ["", "  ", "..", "../x", "a/../../x", "/etc/passwd", "."] {
            assert_eq!(child_path(dir, bad), None, "{bad:?}");
        }
    }

    #[test]
    fn errors_name_the_path() {
        let fs = MemFs::default();
        let err = open(&fs, Path::new("missing.rs")).unwrap_err();
        assert!(
            matches!(&err, FileError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
        );
        assert!(err.to_string().starts_with("missing.rs: "));

        fs.write_atomic(Path::new("bin.dat"), b"\xFF\xFE").unwrap();
        let err = open(&fs, Path::new("bin.dat")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "bin.dat: not valid UTF-8 (invalid byte at 0)"
        );
    }
}
