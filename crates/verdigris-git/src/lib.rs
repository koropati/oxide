//! `VersionControl` over the `git` command line (ADR-0005). No shell is involved:
//! arguments go straight to the process and paths come after `--`.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use verdigris_application::{ChangeKind, Commit, FileChange, RepoStatus, Revision, VersionControl};

#[derive(Debug, Clone, Copy, Default)]
pub struct GitCli;

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(["-c", "core.quotepath=off"])
        // Status checks must not take locks other git commands need (VS Code does the same).
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Never block on a credential or passphrase prompt nobody can answer.
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Run and return stdout; a failed command becomes an error carrying git's message.
fn run(mut cmd: Command) -> io::Result<Vec<u8>> {
    let out = cmd.output()?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(io::Error::other(if msg.is_empty() {
            format!("git exited with {}", out.status)
        } else {
            msg
        }))
    }
}

fn toplevel(dir: &Path) -> io::Result<Option<PathBuf>> {
    let mut cmd = git(dir);
    cmd.args(["rev-parse", "--show-toplevel"]);
    match cmd.output() {
        // No git installed: same as "not a repository" for the UI.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(out) if !out.status.success() => Ok(None),
        Ok(out) => Ok(Some(PathBuf::from(
            String::from_utf8_lossy(&out.stdout).trim(),
        ))),
    }
}

fn kind(c: char) -> Option<ChangeKind> {
    match c {
        'M' | 'T' => Some(ChangeKind::Modified),
        'A' => Some(ChangeKind::Added),
        'D' => Some(ChangeKind::Deleted),
        'R' | 'C' => Some(ChangeKind::Renamed),
        'U' => Some(ChangeKind::Conflicted),
        _ => None, // '.' = unmodified
    }
}

/// Parse `git status --porcelain=v2 -z --branch --untracked-files=all`.
/// Paths in the output are relative to `top` (the repository root).
// LIMIT: non-UTF-8 paths are decoded lossily.
pub fn parse_status(out: &[u8], top: &Path) -> RepoStatus {
    let text = String::from_utf8_lossy(out);
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    let mut status = RepoStatus {
        root: top.to_path_buf(),
        ..RepoStatus::default()
    };
    while let Some(record) = records.next() {
        let xy = |r: &str| {
            let mut c = r.chars().skip(2);
            (c.next().and_then(kind), c.next().and_then(kind))
        };
        let (path, staged, unstaged) = match record.as_bytes().first() {
            Some(b'#') => {
                if let Some(head) = record.strip_prefix("# branch.head ") {
                    status.branch = (head != "(detached)").then(|| head.to_string());
                }
                continue;
            }
            Some(b'1') => {
                let Some(path) = record.splitn(9, ' ').nth(8) else {
                    continue;
                };
                let (s, u) = xy(record);
                (path, s, u)
            }
            Some(b'2') => {
                let Some(path) = record.splitn(10, ' ').nth(9) else {
                    continue;
                };
                records.next(); // the original path of the rename
                let (s, u) = xy(record);
                (path, s, u)
            }
            Some(b'u') => {
                let Some(path) = record.splitn(11, ' ').nth(10) else {
                    continue;
                };
                (
                    path,
                    Some(ChangeKind::Conflicted),
                    Some(ChangeKind::Conflicted),
                )
            }
            Some(b'?') => (&record[2..], None, Some(ChangeKind::Untracked)),
            _ => continue,
        };
        status.changes.push(FileChange {
            path: top.join(path),
            staged,
            unstaged,
        });
    }
    status
}

const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// Parse `git log --format=%H%x1f%an%x1f%ar%x1f%s%x1e`.
pub fn parse_log(out: &[u8]) -> Vec<Commit> {
    String::from_utf8_lossy(out)
        .split(RECORD)
        .filter_map(|r| {
            let mut f = r.trim_start_matches('\n').split(FIELD);
            Some(Commit {
                hash: f.next().filter(|h| !h.is_empty())?.to_string(),
                author: f.next()?.to_string(),
                when: f.next()?.to_string(),
                subject: f.next()?.to_string(),
            })
        })
        .collect()
}

impl VersionControl for GitCli {
    fn status(&self, dir: &Path) -> io::Result<Option<RepoStatus>> {
        let Some(top) = toplevel(dir)? else {
            return Ok(None);
        };
        let mut cmd = git(&top);
        cmd.args([
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ]);
        Ok(Some(parse_status(&run(cmd)?, &top)))
    }

    fn stage(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.args(["add", "--"]).args(paths);
        run(cmd).map(drop)
    }

    // LIMIT: `restore --staged` needs a first commit (HEAD); unstaging in a brand-new repo fails.
    fn unstage(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.args(["restore", "--staged", "--"]).args(paths);
        run(cmd).map(drop)
    }

    fn commit(&self, dir: &Path, message: &str) -> io::Result<String> {
        // The message goes through stdin, never through the command line.
        let mut cmd = git(dir);
        cmd.args(["commit", "-F", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?
            .write_all(message.as_bytes())?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string())
    }

    // LIMIT: the raw blob, without clean/smudge filters (an LFS file shows its pointer).
    fn original(&self, file: &Path, revision: Revision) -> io::Result<Option<String>> {
        let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
            return Ok(None);
        };
        // `:./name` is the index entry relative to the working directory.
        let rev = match revision {
            Revision::Index => "",
            Revision::Head => "HEAD",
        };
        let mut cmd = git(dir);
        cmd.args(["cat-file", "blob"])
            .arg(format!("{rev}:./{}", name.to_string_lossy()));
        let out = cmd.output()?;
        // Untracked, outside a repository, or not UTF-8 text: nothing to compare.
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8(out.stdout).ok())
            .flatten())
    }

    fn history(&self, dir: &Path, file: &Path, limit: usize) -> io::Result<Vec<Commit>> {
        let mut cmd = git(dir);
        cmd.args([
            "log",
            "--follow",
            &format!("-n{limit}"),
            "--format=%H%x1f%an%x1f%ar%x1f%s%x1e",
            "--",
        ])
        .arg(file);
        Ok(parse_log(&run(cmd)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2() {
        // Real output (see ADR-0005) with an added unmerged entry.
        let out = b"# branch.oid 28def303\0# branch.head main\0\
1 .M N... 100644 100644 100644 7898192 7898192 keep.txt\0\
2 R. N... 100644 100644 100644 6178079 6178079 R100 dir/re named.txt\0ren.txt\0\
u UU N... 100644 100644 100644 100644 a b c both.txt\0\
? new file.txt\0";
        let s = parse_status(out, Path::new("/repo"));
        assert_eq!(s.branch.as_deref(), Some("main"));
        let got: Vec<_> = s
            .changes
            .iter()
            .map(|c| (c.path.display().to_string(), c.staged, c.unstaged))
            .collect();
        assert_eq!(
            got,
            [
                ("/repo/keep.txt".into(), None, Some(ChangeKind::Modified)),
                (
                    "/repo/dir/re named.txt".into(),
                    Some(ChangeKind::Renamed),
                    None
                ), // spaces kept
                (
                    "/repo/both.txt".into(),
                    Some(ChangeKind::Conflicted),
                    Some(ChangeKind::Conflicted)
                ),
                (
                    "/repo/new file.txt".into(),
                    None,
                    Some(ChangeKind::Untracked)
                ),
            ]
        );
        assert_eq!(
            parse_status(b"# branch.head (detached)\0", Path::new("/r")).branch,
            None
        );
    }

    #[test]
    fn parses_log() {
        let out = "abc\u{1f}Ann\u{1f}2 days ago\u{1f}fix: x\u{1e}\ndef\u{1f}Bob\u{1f}3 weeks ago\u{1f}feat: y\u{1e}\n";
        let log = parse_log(out.as_bytes());
        assert_eq!(log.len(), 2);
        assert_eq!(
            (
                log[1].hash.as_str(),
                log[1].author.as_str(),
                log[1].when.as_str()
            ),
            ("def", "Bob", "3 weeks ago")
        );
        assert_eq!(log[0].subject, "fix: x");
        assert!(parse_log(b"").is_empty());
    }

    /// End to end against the real `git`; skipped when git isn't installed.
    #[test]
    fn real_repository_round_trip() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("verdigris-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| {
            assert!(
                git(&dir).args(args).output().unwrap().status.success(),
                "{args:?}"
            )
        };
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.name", "Test"]);
        sh(&["config", "user.email", "test@example.com"]);
        sh(&["config", "commit.gpgsign", "false"]);
        let file = dir.join("a.txt");
        std::fs::write(&file, "one\n").unwrap();

        let vcs = GitCli;
        // Canonical paths: temp dirs can sit behind symlinks (macOS /var -> /private/var).
        let top = std::fs::canonicalize(&dir).unwrap();
        let s = vcs.status(&dir).unwrap().unwrap();
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(
            s.decoration(&top.join("a.txt")),
            Some(ChangeKind::Untracked)
        );

        vcs.stage(&dir, std::slice::from_ref(&file)).unwrap();
        let s = vcs.status(&dir).unwrap().unwrap();
        assert_eq!(s.staged().count(), 1);
        assert!(
            vcs.commit(&dir, "first; with \"quotes\" && $(not a shell)")
                .unwrap()
                .contains("first")
        );
        assert!(vcs.status(&dir).unwrap().unwrap().changes.is_empty());

        std::fs::write(&file, "two\n").unwrap();
        vcs.stage(&dir, std::slice::from_ref(&file)).unwrap();
        vcs.unstage(&dir, std::slice::from_ref(&file)).unwrap();
        let s = vcs.status(&dir).unwrap().unwrap();
        assert_eq!(s.decoration(&top.join("a.txt")), Some(ChangeKind::Modified));
        assert_eq!(s.staged().count(), 0);
        // The staged copy, not the working tree.
        assert_eq!(
            vcs.original(&file, Revision::Index).unwrap().as_deref(),
            Some("one\n")
        );
        std::fs::write(&file, "three\n").unwrap();
        vcs.stage(&dir, std::slice::from_ref(&file)).unwrap();
        assert_eq!(
            vcs.original(&file, Revision::Index).unwrap().as_deref(),
            Some("three\n")
        );
        assert_eq!(
            vcs.original(&file, Revision::Head).unwrap().as_deref(),
            Some("one\n")
        );
        std::fs::write(dir.join("new.txt"), "x").unwrap();
        assert_eq!(
            vcs.original(&dir.join("new.txt"), Revision::Index).unwrap(),
            None
        );

        let log = vcs.history(&dir, &file, 10).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].subject, "first; with \"quotes\" && $(not a shell)");

        let outside = std::env::temp_dir().join(format!("verdigris-nogit-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        // temp_dir itself may be inside a repo on some machines; only assert when it isn't.
        if toplevel(&outside).unwrap().is_none() {
            assert!(vcs.status(&outside).unwrap().is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
