//! Moving files to the OS trash, as VS Code's Explorer deletes: the
//! freedesktop.org trash on Linux and the BSDs, Finder on macOS, the Recycle
//! Bin on Windows. No crate: each is a few lines or the system's own tool.

use std::io;
use std::path::Path;

#[cfg(not(any(target_os = "macos", windows)))]
pub fn trash(path: &Path) -> io::Result<()> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".local/share")))
        .ok_or_else(|| io::Error::other("no home folder for the trash"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    freedesktop::trash(path, &data.join("Trash"), now)
}

#[cfg(target_os = "macos")]
pub fn trash(path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    // The path goes in as an argument, never spliced into the script.
    let out = std::process::Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)",
            "-e",
            "end run",
        ])
        .arg(&path)
        .output()?;
    checked(out)
}

#[cfg(windows)]
pub fn trash(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let path = std::path::absolute(path)?;
    let method = if path.is_dir() {
        "DeleteDirectory"
    } else {
        "DeleteFile"
    };
    // The path goes in through the environment, never spliced into the script.
    let script = format!(
        "Add-Type -AssemblyName Microsoft.VisualBasic; \
         [Microsoft.VisualBasic.FileIO.FileSystem]::{method}($env:VERDIGRIS_TRASH, 'OnlyErrorDialogs', 'SendToRecycleBin')"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("VERDIGRIS_TRASH", &path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    checked(out)
}

#[cfg(any(target_os = "macos", windows))]
fn checked(out: std::process::Output) -> io::Result<()> {
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

/// The freedesktop.org Trash specification, home trash only.
#[cfg(not(any(target_os = "macos", windows)))]
mod freedesktop {
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// Move `path` into `trash/files`, with its `.trashinfo` written first
    /// (created exclusively, which claims the name) so file managers can
    /// restore it.
    // LIMIT: the home trash only; a file on another device fails (the spec's
    // $topdir/.Trash-$uid would take it), and the date is UTC, not local time.
    pub fn trash(path: &Path, trash: &Path, now: u64) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("nothing to trash"))?;
        let (files, info) = (trash.join("files"), trash.join("info"));
        fs::create_dir_all(&files)?;
        fs::create_dir_all(&info)?;
        for n in 1..10_000 {
            let mut stem = name.to_os_string();
            if n > 1 {
                stem.push(format!(".{n}"));
            }
            let mut info_name = stem.clone();
            info_name.push(".trashinfo");
            let info_path = info.join(info_name);
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&info_path)
            {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let target = files.join(&stem);
            if fs::symlink_metadata(&target).is_ok() {
                let _ = fs::remove_file(&info_path);
                continue;
            }
            let written = write!(
                file,
                "[Trash Info]\nPath={}\nDeletionDate={}\n",
                encode(path.as_os_str().as_bytes()),
                date(now)
            );
            let moved = written.and_then(|()| fs::rename(&path, &target));
            if moved.is_err() {
                let _ = fs::remove_file(&info_path);
            }
            return moved;
        }
        Err(io::Error::other(
            "the trash has too many files of this name",
        ))
    }

    /// Percent-encode a path as the spec asks (RFC 2396), keeping `/`.
    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            if b.is_ascii_alphanumeric() || b"-_.!~*'()/".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// `YYYY-MM-DDThh:mm:ss` for seconds since 1970 (UTC).
    pub fn date(secs: u64) -> String {
        let (days, rest) = (secs / 86_400, secs % 86_400);
        // Days to a civil date (Howard Hinnant's algorithm).
        let z = days as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
            rest / 3600,
            rest / 60 % 60,
            rest % 60
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn trashinfo_fields() {
            assert_eq!(
                encode(b"/home/a b/caf\xC3\xA9#1.rs"),
                "/home/a%20b/caf%C3%A9%231.rs"
            );
            assert_eq!(date(0), "1970-01-01T00:00:00");
            assert_eq!(date(951_782_400), "2000-02-29T00:00:00");
            assert_eq!(date(1_798_761_599), "2026-12-31T23:59:59");
        }

        #[test]
        fn moves_into_the_trash_with_restorable_info() {
            let base = std::env::temp_dir().join(format!("verdigris-trash-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let trash_dir = base.join("Trash");
            fs::create_dir_all(base.join("w/sub")).unwrap();
            for _ in 0..2 {
                fs::write(base.join("w/a.rs"), "a").unwrap();
                trash(&base.join("w/a.rs"), &trash_dir, 0).unwrap();
            }
            trash(&base.join("w/sub"), &trash_dir, 0).unwrap();
            assert!(!base.join("w/a.rs").exists() && !base.join("w/sub").exists());
            assert_eq!(
                fs::read_to_string(trash_dir.join("files/a.rs")).unwrap(),
                "a"
            );
            assert!(
                trash_dir.join("files/a.rs.2").exists(),
                "a second one beside it"
            );
            assert!(trash_dir.join("files/sub").is_dir());
            let info = fs::read_to_string(trash_dir.join("info/a.rs.2.trashinfo")).unwrap();
            assert!(info.starts_with("[Trash Info]\nPath=/"), "{info}");
            assert!(info.contains("/w/a.rs\nDeletionDate=1970-01-01T00:00:00\n"));
            assert!(trash(&base.join("w/missing"), &trash_dir, 0).is_err());
            assert!(
                !trash_dir.join("info/missing.trashinfo").exists(),
                "no stray info"
            );
            let _ = fs::remove_dir_all(base);
        }
    }
}
