//! Local disk implementation of [`verdigris_application::FileSystem`].

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use verdigris_application::{DirEntry, FileSystem};

mod trash;
mod watch;
pub use watch::DirWatcher;

/// Never listed: VS Code's default `files.exclude`.
const ALWAYS_HIDDEN: [&str; 6] = [".git", ".svn", ".hg", ".jj", ".DS_Store", "Thumbs.db"];

/// Folders the workspace walk (Quick Open, search) leaves out even when no
/// `.gitignore` says so: VS Code's default `search.exclude`.
const WALK_EXCLUDED: [&str; 2] = ["node_modules", "bower_components"];

/// How far past its limit the workspace walk reads before keeping the
/// shallowest files: a bound on the time a huge folder costs.
const WALK_READ_AHEAD: usize = 10;

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFs;

impl FileSystem for LocalFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn create_file(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        if fs::symlink_metadata(path).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::create_dir_all(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        // fs::rename would replace an existing file on Unix: never do that.
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::rename(from, to)
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        trash::trash(path)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        // A link to a folder is removed itself, never what it points to.
        if fs::symlink_metadata(path)?.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if to.starts_with(from) {
            return Err(io::Error::other("a folder can't be copied into itself"));
        }
        copy_tree(from, to)
    }

    fn list_dir(&self, dir: &Path) -> io::Result<Vec<DirEntry>> {
        // read_dir first: its io::Error keeps the real kind (NotFound, PermissionDenied).
        let children = fs::read_dir(dir)?;
        let kept = Self::not_ignored(dir)?;
        let mut entries = Vec::new();
        for entry in children {
            let path = entry?.path();
            if path
                .file_name()
                .is_some_and(|n| ALWAYS_HIDDEN.iter().any(|h| n == OsStr::new(h)))
            {
                continue;
            }
            // is_dir() follows symlinks, so a link to a folder expands like a folder.
            entries.push(DirEntry {
                is_dir: path.is_dir(),
                ignored: !kept.contains(&path),
                path,
            });
        }
        Ok(entries)
    }

    fn walk_files(&self, root: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
        fs::metadata(root)?; // a missing root is an error, not an empty workspace
        let walk = ignore::WalkBuilder::new(root)
            .hidden(false)
            // Prune VCS metadata and dependency folders whole instead of
            // listing then dropping their files.
            .filter_entry(|e| {
                let name = e.file_name().to_str();
                let dir = e.file_type().is_some_and(|t| t.is_dir());
                !name.is_some_and(|n| {
                    ALWAYS_HIDDEN.contains(&n) || dir && WALK_EXCLUDED.contains(&n)
                })
            })
            .build();
        let mut files = Vec::new();
        for entry in walk {
            // Unreadable subfolders are skipped, like in the explorer.
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_some_and(|t| t.is_file()) {
                files.push((entry.depth(), entry.into_path()));
                if files.len() >= limit.saturating_mul(WALK_READ_AHEAD) {
                    break;
                }
            }
        }
        // Over the limit, the shallowest files stay (the folder's own before
        // those deep in a big subfolder); in walk order otherwise.
        if files.len() > limit {
            files.sort_by_key(|(depth, _)| *depth);
            files.truncate(limit);
        }
        Ok(files.into_iter().map(|(_, path)| path).collect())
    }

    /// Write a sibling temp file, fsync it, then rename it over the target.
    /// A crash mid-save leaves the old file intact.
    // LIMIT: rename gives the file a new inode, so hard links split and owner/ACLs/xattrs
    // are not copied (permissions are); add an in-place fallback when that matters.
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        // Save through symlinks to their target instead of replacing the link.
        let target = match fs::canonicalize(path) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
            Err(e) => return Err(e),
        };
        let existing = match fs::metadata(&target) {
            Ok(m) => Some(m.permissions()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        // rename() would replace a read-only file on Unix; refuse like other editors do.
        if existing.as_ref().is_some_and(|p| p.readonly()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file is read-only",
            ));
        }

        let tmp = temp_sibling(&target)?;
        let result = (|| {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            file.write_all(contents)?;
            if let Some(perms) = existing {
                file.set_permissions(perms)?;
            }
            file.sync_all()?;
            drop(file); // Windows cannot rename an open file.
            fs::rename(&tmp, &target)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp); // Best effort; the original error matters more.
        }
        result
    }
}

impl LocalFs {
    /// Children of `dir` that survive `.gitignore`, `.ignore`, `.git/info/exclude`
    /// and the global git excludes (ripgrep's rules; gitignore only inside a repo).
    fn not_ignored(dir: &Path) -> io::Result<HashSet<PathBuf>> {
        let walk = ignore::WalkBuilder::new(dir)
            .max_depth(Some(1))
            .hidden(false)
            .build();
        let mut kept = HashSet::new();
        for entry in walk {
            let entry = entry.map_err(io::Error::other)?;
            if entry.depth() == 1 {
                kept.insert(entry.into_path());
            }
        }
        Ok(kept)
    }
}

/// `dir/.name.verdigris-tmp-<pid>-<n>`: same directory so rename never crosses filesystems.
fn temp_sibling(target: &Path) -> io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.verdigris-tmp-{}-{n}",
        name.to_string_lossy(),
        std::process::id()
    );
    Ok(target.with_file_name(tmp_name))
}

/// `from` (a file, or a folder and all inside it) copied to `to`; links are
/// followed, so the copy holds what they point to.
// LIMIT: symlinks are copied as their targets' contents; VS Code keeps them as links.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if !fs::metadata(from)?.is_dir() {
        return fs::copy(from, to).map(drop);
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh empty directory per test, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("verdigris-fs-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_rename_and_remove_never_clobber() {
        let t = TempDir::new("ops");
        let fs = LocalFs;
        let a = t.0.join("sub/a.rs");
        fs.create_file(&a).unwrap();
        assert_eq!(fs.read(&a).unwrap(), b"", "parents made, empty file");
        fs::write(&a, "keep").unwrap();
        assert!(
            fs.create_file(&a).is_err(),
            "an existing file is not emptied"
        );
        fs.create_dir(&t.0.join("d/e")).unwrap();
        assert!(fs.create_dir(&t.0.join("d")).is_err());
        let b = t.0.join("b.rs");
        fs::write(&b, "other").unwrap();
        assert!(fs.rename(&a, &b).is_err(), "never replaces the target");
        assert_eq!(fs::read_to_string(&b).unwrap(), "other");
        fs.rename(&a, &t.0.join("moved/c.rs")).unwrap();
        assert_eq!(fs::read_to_string(t.0.join("moved/c.rs")).unwrap(), "keep");
        fs.rename(&t.0.join("d"), &t.0.join("d2")).unwrap();
        fs.remove(&t.0.join("d2")).unwrap();
        fs.remove(&b).unwrap();
        assert!(fs.remove(&b).is_err(), "already gone");
        assert_eq!(t.entries(), ["moved", "sub"]);
    }

    #[test]
    fn copies_files_and_folders_without_clobbering() {
        let t = TempDir::new("copy");
        let fs = LocalFs;
        fs::create_dir_all(t.0.join("d/e")).unwrap();
        fs::write(t.0.join("d/e/x.rs"), "x").unwrap();
        fs::write(t.0.join("a.rs"), "a").unwrap();
        fs.copy(&t.0.join("d"), &t.0.join("d2")).unwrap();
        assert_eq!(fs::read_to_string(t.0.join("d2/e/x.rs")).unwrap(), "x");
        fs.copy(&t.0.join("a.rs"), &t.0.join("b.rs")).unwrap();
        assert!(
            fs.copy(&t.0.join("a.rs"), &t.0.join("b.rs")).is_err(),
            "never replaces"
        );
        assert!(
            fs.copy(&t.0.join("d"), &t.0.join("d/e/f")).is_err(),
            "not into itself"
        );
        assert_eq!(t.entries(), ["a.rs", "b.rs", "d", "d2"]);
    }

    #[test]
    fn creates_then_replaces_without_leftovers() {
        let dir = TempDir::new("replace");
        let path = dir.0.join("a.txt");
        LocalFs.write_atomic(&path, b"one").unwrap();
        LocalFs.write_atomic(&path, b"two").unwrap();
        assert_eq!(LocalFs.read(&path).unwrap(), b"two");
        assert_eq!(dir.entries(), ["a.txt"]);
    }

    #[test]
    fn refuses_read_only_file() {
        let dir = TempDir::new("readonly");
        let path = dir.0.join("ro.txt");
        fs::write(&path, b"keep").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms.clone()).unwrap();

        let err = LocalFs.write_atomic(&path, b"lost").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        assert_eq!(dir.entries(), ["ro.txt"]);

        #[allow(clippy::permissions_set_readonly_false)]
        // cleanup so TempDir can delete it on Windows
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
    }

    #[test]
    fn lists_children_flagging_gitignored_and_hiding_vcs() {
        let dir = TempDir::new("list");
        for d in [".git", "src", "target"] {
            fs::create_dir(dir.0.join(d)).unwrap();
        }
        for (f, body) in [
            (".gitignore", "target/\n*.log\n"),
            ("main.rs", ""),
            ("debug.log", ""),
            (".env", ""),
        ] {
            fs::write(dir.0.join(f), body).unwrap();
        }
        fs::write(dir.0.join("src/lib.rs"), "").unwrap();

        let mut got: Vec<(String, bool, bool)> = LocalFs
            .list_dir(&dir.0)
            .unwrap()
            .into_iter()
            .map(|e| (e.name().into_owned(), e.is_dir, e.ignored))
            .collect();
        got.sort();
        let expected = [
            (".env", false, false), // dotfiles are shown
            (".gitignore", false, false),
            ("debug.log", false, true),
            ("main.rs", false, false),
            ("src", true, false),
            ("target", true, true),
        ];
        assert_eq!(got, expected.map(|(n, d, i)| (n.to_string(), d, i)));
    }

    #[test]
    fn walk_files_skips_vcs_and_gitignored_and_respects_limit() {
        let dir = TempDir::new("walk");
        for d in [".git/objects", "src/deep", "target", "web/node_modules/pkg"] {
            fs::create_dir_all(dir.0.join(d)).unwrap();
        }
        for f in [
            ".gitignore",
            ".git/objects/x",
            "src/a.rs",
            "src/deep/b.rs",
            "target/out",
            ".env",
            "web/node_modules/pkg/index.js",
        ] {
            fs::write(
                dir.0.join(f),
                if f == ".gitignore" { "target/\n" } else { "" },
            )
            .unwrap();
        }
        let rel = |v: Vec<PathBuf>| {
            let mut v: Vec<String> = v
                .iter()
                .map(|p| {
                    p.strip_prefix(&dir.0)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(
            rel(LocalFs.walk_files(&dir.0, 100).unwrap()),
            [".env", ".gitignore", "src/a.rs", "src/deep/b.rs"]
        );
        // Over the limit: the shallowest files, not the first ones found.
        assert_eq!(
            rel(LocalFs.walk_files(&dir.0, 2).unwrap()),
            [".env", ".gitignore"]
        );
        assert_eq!(rel(LocalFs.walk_files(&dir.0, 3).unwrap()).len(), 3);
        assert_eq!(
            LocalFs
                .walk_files(&dir.0.join("nope"), 10)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn gitignore_needs_a_repo_and_missing_dir_errors() {
        let dir = TempDir::new("norepo");
        fs::write(dir.0.join(".gitignore"), "*.log\n").unwrap();
        fs::write(dir.0.join("a.log"), "").unwrap();
        let a_log = LocalFs
            .list_dir(&dir.0)
            .unwrap()
            .into_iter()
            .find(|e| e.name() == "a.log")
            .unwrap();
        assert!(!a_log.ignored); // like git: .gitignore outside a repository does nothing

        let err = LocalFs.list_dir(&dir.0.join("missing")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn missing_parent_dir_errors_cleanly() {
        let dir = TempDir::new("noparent");
        let err = LocalFs
            .write_atomic(&dir.0.join("nope/a.txt"), b"x")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_mode_and_writes_through_symlink() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = TempDir::new("unix");
        let real = dir.0.join("run.sh");
        fs::write(&real, b"old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.0.join("link.sh");
        symlink(&real, &link).unwrap();

        LocalFs.write_atomic(&link, b"new").unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}
