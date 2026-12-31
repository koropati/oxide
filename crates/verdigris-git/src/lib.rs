//! `VersionControl` over the `git` command line (ADR-0005). No shell is involved:
//! arguments go straight to the process and paths come after `--`.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use verdigris_application::{
    Branch, ChangeKind, Commit, FileChange, RepoStatus, Revision, Stash, StashOp, SyncOp,
    VersionControl,
};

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

/// `run`, with `input` written to the command's stdin.
fn run_with_input(mut cmd: Command, input: &str) -> io::Result<Vec<u8>> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no stdin"))?
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(out.stdout)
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
                } else if let Some(up) = record.strip_prefix("# branch.upstream ") {
                    status.upstream = Some(up.to_string());
                } else if let Some(ab) = record.strip_prefix("# branch.ab ") {
                    // "+2 -1": ahead 2, behind 1.
                    let mut n = ab
                        .split(' ')
                        .map(|v| v.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                    status.ahead = n.next().unwrap_or(0);
                    status.behind = n.next().unwrap_or(0);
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

/// The last line git printed, for the status bar ("Already up to date.").
fn last_line(out: &std::process::Output) -> String {
    let text = [&out.stderr[..], &out.stdout[..]]
        .map(String::from_utf8_lossy)
        .join("\n");
    // Progress lines end in \r; keep what follows the last one.
    text.lines()
        .map(|l| l.rsplit('\r').next().unwrap_or(l).trim())
        .rfind(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Parse `git for-each-ref --format=%(refname)%1f%(HEAD) refs/heads refs/remotes`.
pub fn parse_branches(out: &[u8]) -> Vec<Branch> {
    let mut branches: Vec<Branch> = String::from_utf8_lossy(out)
        .lines()
        .filter_map(|line| {
            let (refname, head) = line.split_once(FIELD)?;
            let (name, remote) = match refname.strip_prefix("refs/heads/") {
                Some(local) => (local, false),
                None => (refname.strip_prefix("refs/remotes/")?, true),
            };
            // origin/HEAD only points at another remote branch.
            (!(remote && name.ends_with("/HEAD"))).then(|| Branch {
                name: name.to_string(),
                remote,
                current: head == "*",
            })
        })
        .collect();
    branches.sort_by_key(|b| b.remote); // stable: git's order within each group
    branches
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
        cmd.args(["commit", "-F", "-"]);
        let out = run_with_input(cmd, message)?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string())
    }

    fn stage_text(&self, file: &Path, text: &str) -> io::Result<()> {
        let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
            return Err(io::Error::other(format!(
                "{} is not a file",
                file.display()
            )));
        };
        // `<mode> <object> <stage>\t<path from the top>`, NUL-ended and unquoted.
        let mut cmd = git(dir);
        cmd.args(["ls-files", "-s", "-z", "--full-name", "--"])
            .arg(name);
        let listed = run(cmd)?;
        let listed = String::from_utf8_lossy(&listed);
        let (meta, path) = listed
            .split('\0')
            .next()
            .and_then(|entry| entry.split_once('\t'))
            .ok_or_else(|| io::Error::other(format!("{} is not tracked", name.display())))?;
        let mode = meta.split(' ').next().unwrap_or("100644");
        // `--path` applies the file's clean filters (line endings), as `git add` would.
        let mut cmd = git(dir);
        cmd.args(["hash-object", "-w", "--stdin"])
            .arg(format!("--path={}", name.to_string_lossy()));
        let object = run_with_input(cmd, text)?;
        let object = String::from_utf8_lossy(&object);
        let mut cmd = git(dir);
        cmd.args(["update-index", "--cacheinfo"])
            .arg(format!("{mode},{},{path}", object.trim()));
        run(cmd).map(drop)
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

    fn branches(&self, dir: &Path) -> io::Result<Vec<Branch>> {
        let mut cmd = git(dir);
        cmd.args([
            "for-each-ref",
            "--format=%(refname)%1f%(HEAD)",
            "refs/heads",
            "refs/remotes",
        ]);
        Ok(parse_branches(&run(cmd)?))
    }

    fn checkout(&self, dir: &Path, branch: &Branch) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.arg("switch");
        if branch.remote {
            cmd.arg("--track");
        }
        cmd.arg(&branch.name);
        run(cmd).map(drop)
    }

    fn create_branch(&self, dir: &Path, name: &str) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.args(["switch", "-c", name]);
        run(cmd).map(drop)
    }

    fn sync(&self, dir: &Path, op: SyncOp) -> io::Result<String> {
        let mut cmd = git(dir);
        match op {
            // A merge pull must not wait for a commit message nobody can type.
            SyncOp::Pull => cmd.arg("pull").env("GIT_MERGE_AUTOEDIT", "no"),
            SyncOp::Push => cmd.arg("push"),
            SyncOp::Fetch => cmd.arg("fetch"),
            SyncOp::Publish => {
                let mut remotes = git(dir);
                remotes.arg("remote");
                let names = String::from_utf8_lossy(&run(remotes)?).into_owned();
                let remote = names
                    .lines()
                    .find(|r| *r == "origin")
                    .or_else(|| names.lines().next())
                    .ok_or_else(|| io::Error::other("This repository has no remote to publish to"))?
                    .to_string();
                cmd.args(["push", "-u", &remote, "HEAD"])
            }
        };
        let out = cmd.output()?;
        if out.status.success() {
            Ok(last_line(&out))
        } else {
            Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }

    fn restore(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.args(["restore", "--worktree", "--"]).args(paths);
        run(cmd).map(drop)
    }

    fn clean(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
        let mut cmd = git(dir);
        cmd.args(["clean", "-f", "-q", "--"]).args(paths);
        run(cmd).map(drop)
    }

    fn stashes(&self, dir: &Path) -> io::Result<Vec<Stash>> {
        let mut cmd = git(dir);
        cmd.args(["stash", "list", "-z", "--format=%gd%x1f%gs"]);
        Ok(parse_stashes(&run(cmd)?))
    }

    fn stash(&self, dir: &Path, op: StashOp) -> io::Result<String> {
        let mut cmd = git(dir);
        match op {
            StashOp::Push { untracked, message } => {
                cmd.args(["stash", "push"]);
                if untracked {
                    cmd.arg("--include-untracked");
                }
                if let Some(message) = message {
                    cmd.arg("-m").arg(message);
                }
                &mut cmd
            }
            StashOp::Pop(i) => cmd.args(["stash", "pop", &format!("stash@{{{i}}}")]),
            StashOp::Apply(i) => cmd.args(["stash", "apply", &format!("stash@{{{i}}}")]),
            StashOp::Drop(i) => cmd.args(["stash", "drop", &format!("stash@{{{i}}}")]),
        };
        let out = run(cmd)?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or_default()
            .trim()
            .to_string())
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

/// `git stash list -z --format=%gd%x1f%gs`: `stash@{N}` and the subject per entry.
pub fn parse_stashes(out: &[u8]) -> Vec<Stash> {
    String::from_utf8_lossy(out)
        .split('\0')
        .filter_map(|entry| {
            let (name, message) = entry.split_once('\x1f')?;
            let index = name
                .strip_prefix("stash@{")?
                .strip_suffix('}')?
                .parse()
                .ok()?;
            Some(Stash {
                index,
                message: message.trim().to_string(),
            })
        })
        .collect()
}

/// The name and email git commits as (`user.name`, `user.email`), if set.
pub fn identity(dir: &Path) -> Option<(String, String)> {
    let get = |key: &str| {
        let mut cmd = git(dir);
        cmd.args(["config", "--get", key]);
        let out = run(cmd).ok()?;
        let value = String::from_utf8_lossy(&out).trim().to_string();
        (!value.is_empty()).then_some(value)
    };
    Some((get("user.name")?, get("user.email")?))
}

/// The GitHub CLI's signed-in accounts on github.com, with the active one
/// marked; `None` when `gh` isn't installed.
pub fn github_accounts() -> Option<Vec<(String, bool)>> {
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "status", "--hostname", "github.com"])
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null());
    let out = cmd.output().ok()?;
    // gh writes the status to stderr in older versions, stdout in newer ones.
    let text = [&out.stdout[..], &out.stderr[..]]
        .map(String::from_utf8_lossy)
        .join("\n");
    Some(parse_gh_status(&text))
}

/// Accounts from `gh auth status`: "Logged in to github.com account NAME",
/// then "Active account: true|false".
pub fn parse_gh_status(text: &str) -> Vec<(String, bool)> {
    let mut accounts: Vec<(String, bool)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.split("Logged in to github.com account ").nth(1) {
            let name = rest.split_whitespace().next().unwrap_or_default();
            accounts.push((name.to_string(), false));
        } else if let Some(active) = line.strip_prefix("- Active account: ")
            && let Some(last) = accounts.last_mut()
        {
            last.1 = active.trim() == "true";
        }
    }
    accounts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(r: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
        vec![r]
    }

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
    fn parses_gh_auth_status() {
        let text = "github.com\n  ✓ Logged in to github.com account koropati (keyring)\n  - Active account: true\n  - Token: gho_***\n\n  ✓ Logged in to github.com account other (keyring)\n  - Active account: false\n";
        assert_eq!(
            parse_gh_status(text),
            [("koropati".to_string(), true), ("other".to_string(), false)]
        );
        assert!(parse_gh_status("You are not logged into any GitHub hosts.").is_empty());
    }

    #[test]
    fn parses_branches_and_tracking() {
        let out = "refs/heads/main\u{1f}*\nrefs/remotes/origin/HEAD\u{1f} \nrefs/remotes/origin/main\u{1f} \nrefs/heads/feat/x\u{1f} \n";
        let b = parse_branches(out.as_bytes());
        let names: Vec<_> = b
            .iter()
            .map(|b| (b.name.as_str(), b.remote, b.current))
            .collect();
        assert_eq!(
            names,
            [
                ("main", false, true),
                ("feat/x", false, false),
                ("origin/main", true, false)
            ]
        );
        let s = parse_status(
            b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0",
            Path::new("/r"),
        );
        assert_eq!(
            (s.upstream.as_deref(), s.ahead, s.behind),
            (Some("origin/main"), 2, 1)
        );
    }

    /// Stage Selected Ranges against the real `git`: one change of two staged.
    #[test]
    fn stages_part_of_a_file() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let base =
            std::env::temp_dir().join(format!("verdigris-git-ranges-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("sub");
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| {
            let out = git(&base).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        sh(&["init", "-q"]);
        let file = dir.join("f.txt");
        std::fs::write(&file, "a\nb\nc\n").unwrap();
        sh(&["add", "."]);
        let current = "A\nb\nC\n";
        std::fs::write(&file, current).unwrap();
        let vcs = GitCli;
        verdigris_application::stage_ranges(&vcs, &dir, &file, current, &one(2..3)).unwrap();
        let staged = vcs.original(&file, Revision::Index).unwrap();
        assert_eq!(staged.as_deref(), Some("a\nb\nC\n"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            current,
            "file untouched"
        );
        assert!(
            sh(&["diff", "--name-only"]).contains("sub/f.txt"),
            "A still unstaged"
        );
        // Not tracked yet: staged whole.
        let new = dir.join("new.txt");
        std::fs::write(&new, "x\n").unwrap();
        verdigris_application::stage_ranges(&vcs, &dir, &new, "x\n", &one(0..1)).unwrap();
        assert_eq!(
            vcs.original(&new, Revision::Index).unwrap().as_deref(),
            Some("x\n")
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// Branches, publish, push, fetch, pull and discard against a real bare remote.
    #[test]
    fn branches_sync_and_discard_with_a_remote() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let base = std::env::temp_dir().join(format!("verdigris-git-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (remote, a, b) = (base.join("remote.git"), base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        let sh = |dir: &Path, args: &[&str]| {
            let out = git(dir).args(args).output().unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        sh(&base, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        let setup = |dir: &Path| {
            sh(dir, &["config", "user.name", "Test"]);
            sh(dir, &["config", "user.email", "test@example.com"]);
            sh(dir, &["config", "commit.gpgsign", "false"]);
        };
        sh(&a, &["init", "-q", "-b", "main"]);
        setup(&a);
        sh(&a, &["remote", "add", "origin", &remote.to_string_lossy()]);
        std::fs::write(a.join("f.txt"), "one\n").unwrap();
        sh(&a, &["add", "f.txt"]);
        sh(&a, &["commit", "-q", "-m", "first"]);

        let vcs = GitCli;
        let s = vcs.status(&a).unwrap().unwrap();
        assert_eq!(s.upstream, None);
        verdigris_application::push(&vcs, &a, &s).unwrap(); // publishes
        let s = vcs.status(&a).unwrap().unwrap();
        assert_eq!((s.upstream.as_deref(), s.ahead), (Some("origin/main"), 0));

        // Another clone moves main on; a fetch shows it, a pull brings it.
        sh(&base, &["clone", "-q", &remote.to_string_lossy(), "b"]);
        setup(&b);
        std::fs::write(b.join("f.txt"), "two\n").unwrap();
        sh(&b, &["commit", "-q", "-am", "second"]);
        sh(&b, &["push", "-q"]);
        vcs.sync(&a, SyncOp::Fetch).unwrap();
        assert_eq!(vcs.status(&a).unwrap().unwrap().behind, 1);
        vcs.sync(&a, SyncOp::Pull).unwrap();
        assert_eq!(std::fs::read_to_string(a.join("f.txt")).unwrap(), "two\n");
        // A local commit is ahead until pushed.
        std::fs::write(a.join("f.txt"), "three\n").unwrap();
        sh(&a, &["commit", "-q", "-am", "third"]);
        assert_eq!(vcs.status(&a).unwrap().unwrap().ahead, 1);
        vcs.sync(&a, SyncOp::Push).unwrap();
        assert_eq!(vcs.status(&a).unwrap().unwrap().ahead, 0);

        // Branches: create, list (current marked, remote ones after), switch back.
        verdigris_application::create_branch(&vcs, &a, "feat/x").unwrap();
        let branches = vcs.branches(&a).unwrap();
        let current: Vec<_> = branches
            .iter()
            .filter(|b| b.current)
            .map(|b| b.name.as_str())
            .collect();
        assert_eq!(current, ["feat/x"]);
        assert!(branches.iter().any(|b| b.remote && b.name == "origin/main"));
        let main = branches
            .iter()
            .find(|b| b.name == "main" && !b.remote)
            .unwrap();
        vcs.checkout(&a, main).unwrap();
        assert_eq!(
            vcs.status(&a).unwrap().unwrap().branch.as_deref(),
            Some("main")
        );
        assert!(
            vcs.create_branch(&a, "main").is_err(),
            "git's own refusal comes back"
        );

        // Discard: an edit is reverted, an untracked file deleted.
        let top = std::fs::canonicalize(&a).unwrap();
        std::fs::write(a.join("f.txt"), "edited\n").unwrap();
        std::fs::write(a.join("new.txt"), "new\n").unwrap();
        let s = vcs.status(&a).unwrap().unwrap();
        let paths = [top.join("f.txt"), top.join("new.txt")];
        verdigris_application::discard_changes(&vcs, &a, &s, &paths).unwrap();
        assert_eq!(std::fs::read_to_string(a.join("f.txt")).unwrap(), "three\n");
        assert!(!a.join("new.txt").exists());
        assert!(vcs.status(&a).unwrap().unwrap().changes.is_empty());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn stashes_parse_and_round_trip_in_a_real_repository() {
        assert_eq!(
            parse_stashes(b"stash@{0}\x1fOn main: two\0stash@{1}\x1fWIP on main: 1a2b one\0junk\0"),
            [
                Stash {
                    index: 0,
                    message: "On main: two".into()
                },
                Stash {
                    index: 1,
                    message: "WIP on main: 1a2b one".into()
                },
            ]
        );
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("verdigris-git-stash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| assert!(git(&dir).args(args).output().unwrap().status.success());
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.name", "Test"]);
        sh(&["config", "user.email", "test@example.com"]);
        sh(&["config", "commit.gpgsign", "false"]);
        let file = dir.join("a.txt");
        std::fs::write(&file, "one\n").unwrap();
        sh(&["add", "."]);
        sh(&["commit", "-q", "-m", "init"]);
        let vcs = GitCli;
        assert!(vcs.stashes(&dir).unwrap().is_empty());
        std::fs::write(&file, "two\n").unwrap();
        std::fs::write(dir.join("new.txt"), "n").unwrap();
        let push = |untracked, message: Option<&str>| StashOp::Push {
            untracked,
            message: message.map(Into::into),
        };
        vcs.stash(&dir, push(false, None)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
        assert!(dir.join("new.txt").exists(), "untracked stays");
        vcs.stash(&dir, push(true, Some("keep me"))).unwrap();
        assert!(!dir.join("new.txt").exists());
        let list = vcs.stashes(&dir).unwrap();
        assert_eq!(list.iter().map(|s| s.index).collect::<Vec<_>>(), [0, 1]);
        assert!(list[0].message.contains("keep me"), "{list:?}");
        assert!(list[1].message.contains("init"), "{list:?}");
        vcs.stash(&dir, StashOp::Apply(1)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");
        assert_eq!(vcs.stashes(&dir).unwrap().len(), 2, "apply keeps it");
        vcs.stash(&dir, StashOp::Drop(1)).unwrap();
        sh(&["checkout", "--", "a.txt"]);
        vcs.stash(&dir, StashOp::Pop(0)).unwrap();
        assert!(dir.join("new.txt").exists());
        assert!(vcs.stashes(&dir).unwrap().is_empty());
        assert!(vcs.stash(&dir, StashOp::Pop(0)).is_err(), "nothing to pop");
        let _ = std::fs::remove_dir_all(dir);
    }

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
