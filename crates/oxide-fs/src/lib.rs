//! Local disk implementation of [`oxide_application::FileSystem`].

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use oxide_application::FileSystem;

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFs;

impl FileSystem for LocalFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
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

/// `dir/.name.oxide-tmp-<pid>-<n>`: same directory so rename never crosses filesystems.
fn temp_sibling(target: &Path) -> io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.oxide-tmp-{}-{n}",
        name.to_string_lossy(),
        std::process::id()
    );
    Ok(target.with_file_name(tmp_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh empty directory per test, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("oxide-fs-{}-{name}", std::process::id()));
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
