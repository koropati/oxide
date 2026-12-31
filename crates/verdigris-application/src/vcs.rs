//! Version control port (ADR-0005) and the use cases the Source Control view
//! and Timeline need.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    /// The letter VS Code shows next to the file.
    pub fn letter(self) -> char {
        match self {
            ChangeKind::Modified => 'M',
            ChangeKind::Added => 'A',
            ChangeKind::Deleted => 'D',
            ChangeKind::Renamed => 'R',
            ChangeKind::Untracked => 'U',
            ChangeKind::Conflicted => '!',
        }
    }
}

/// One changed path. A file can be both staged and changed again after staging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// Absolute path.
    pub path: PathBuf,
    pub staged: Option<ChangeKind>,
    pub unstaged: Option<ChangeKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoStatus {
    /// Repository root (absolute); change paths are under it.
    pub root: PathBuf,
    /// Branch name, or `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The branch it tracks (e.g. "origin/main"), if any.
    pub upstream: Option<String>,
    /// Commits not yet pushed, and not yet pulled.
    pub ahead: usize,
    pub behind: usize,
    pub changes: Vec<FileChange>,
}

impl RepoStatus {
    pub fn staged(&self) -> impl Iterator<Item = (&Path, ChangeKind)> {
        self.changes
            .iter()
            .filter_map(|c| Some((c.path.as_path(), c.staged?)))
    }

    pub fn unstaged(&self) -> impl Iterator<Item = (&Path, ChangeKind)> {
        self.changes
            .iter()
            .filter_map(|c| Some((c.path.as_path(), c.unstaged?)))
    }

    /// What the Explorer and tabs show for a file: the worktree state if any, else the staged one.
    pub fn decoration(&self, path: &Path) -> Option<ChangeKind> {
        self.changes
            .iter()
            .find(|c| c.path == path)
            .and_then(|c| c.unstaged.or(c.staged))
    }
}

/// Stored versions a working file is compared against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    /// Staged (what the next commit would contain).
    Index,
    /// Last commit.
    Head,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    /// As the VCS prints it, e.g. "3 days ago".
    pub when: String,
    pub subject: String,
}

/// A branch for Checkout to...
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// "main", or "origin/main" for a remote-tracking one.
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

/// Port implemented by `verdigris-git`.
pub trait VersionControl {
    /// `Ok(None)` when `dir` is not inside a repository.
    fn status(&self, dir: &Path) -> io::Result<Option<RepoStatus>>;
    fn stage(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()>;
    fn unstage(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()>;
    /// Commit what is staged; returns the VCS's one-line summary.
    fn commit(&self, dir: &Path, message: &str) -> io::Result<String>;
    /// The file as stored in `revision`; `None` if it isn't there (untracked, new).
    fn original(&self, file: &Path, revision: Revision) -> io::Result<Option<String>>;
    /// Newest first, following renames.
    fn history(&self, dir: &Path, file: &Path, limit: usize) -> io::Result<Vec<Commit>>;
    /// Local branches, then remote-tracking ones.
    fn branches(&self, dir: &Path) -> io::Result<Vec<Branch>>;
    /// Switch to a branch; a remote one gets a local branch tracking it.
    fn checkout(&self, dir: &Path, branch: &Branch) -> io::Result<()>;
    /// Create `name` from HEAD and switch to it.
    fn create_branch(&self, dir: &Path, name: &str) -> io::Result<()>;
    /// Pull, push or fetch; returns the VCS's last line of output.
    fn sync(&self, dir: &Path, op: SyncOp) -> io::Result<String>;
    /// Make `text` the staged (index) content of the tracked `file`,
    /// leaving the file itself alone.
    fn stage_text(&self, file: &Path, text: &str) -> io::Result<()>;
    /// Throw away unstaged changes to these tracked files.
    fn restore(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()>;
    /// Delete these untracked files.
    fn clean(&self, dir: &Path, paths: &[PathBuf]) -> io::Result<()>;
    /// The stashes, newest first.
    fn stashes(&self, dir: &Path) -> io::Result<Vec<Stash>>;
    /// Stash, or pop, apply or drop a stash; returns the VCS's last line of output.
    fn stash(&self, dir: &Path, op: StashOp) -> io::Result<String>;
}

/// One stash (`stash@{index}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    pub index: usize,
    /// E.g. "WIP on main: 1a2b3c4 Fix the parser".
    pub message: String,
}

/// What `VersionControl::stash` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StashOp {
    /// Stash the working tree's changes; untracked files too when asked.
    Push {
        untracked: bool,
        /// The stash's message; git writes "WIP on <branch>: ..." without one.
        message: Option<String>,
    },
    Pop(usize),
    Apply(usize),
    Drop(usize),
}

/// What `VersionControl::sync` does with the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOp {
    Pull,
    Push,
    /// Push a branch without an upstream yet, and track it (VS Code's Publish Branch).
    Publish,
    Fetch,
}

/// Push, publishing the branch first when it has no upstream yet.
pub fn push(vcs: &impl VersionControl, dir: &Path, status: &RepoStatus) -> io::Result<String> {
    let op = if status.upstream.is_some() {
        SyncOp::Push
    } else {
        SyncOp::Publish
    };
    vcs.sync(dir, op)
}

/// A new branch name the VCS won't read as an option or reject outright.
pub fn create_branch(vcs: &impl VersionControl, dir: &Path, name: &str) -> io::Result<()> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
        return Err(io::Error::other(format!(
            "'{name}' is not a valid branch name"
        )));
    }
    vcs.create_branch(dir, name)
}

/// Discard Changes: unstaged edits to tracked files are thrown away and
/// untracked files deleted, as VS Code does (after asking).
pub fn discard_changes(
    vcs: &impl VersionControl,
    dir: &Path,
    status: &RepoStatus,
    paths: &[PathBuf],
) -> io::Result<()> {
    let untracked = |p: &PathBuf| {
        status
            .changes
            .iter()
            .any(|c| c.path == *p && c.unstaged == Some(ChangeKind::Untracked))
    };
    let (new, tracked): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(untracked);
    if !tracked.is_empty() {
        vcs.restore(dir, &tracked)?;
    }
    if !new.is_empty() {
        vcs.clean(dir, &new)?;
    }
    Ok(())
}

/// Stage Selected Ranges: stage only the changes of `current` (the file's
/// text in the editor) on `lines`; a file not in the index yet is staged whole.
pub fn stage_ranges(
    vcs: &impl VersionControl,
    dir: &Path,
    file: &Path,
    current: &str,
    lines: &[std::ops::Range<usize>],
) -> io::Result<()> {
    match vcs.original(file, Revision::Index)? {
        Some(index) => vcs.stage_text(
            file,
            &crate::line_diff::with_changes_in(&index, current, lines),
        ),
        None => vcs.stage(dir, &[file.to_path_buf()]),
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CommitError {
    #[error("Type a commit message first")]
    EmptyMessage,
    #[error("Nothing is staged: stage changes with + first")]
    NothingStaged,
    #[error("{0}")]
    Vcs(String),
}

/// Commit the staged changes. Refuses an empty message or an empty commit
/// before calling the VCS, so the user gets a plain reason instead of git's.
pub fn commit_staged(
    vcs: &impl VersionControl,
    dir: &Path,
    status: &RepoStatus,
    message: &str,
) -> Result<String, CommitError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(CommitError::EmptyMessage);
    }
    if status.staged().next().is_none() {
        return Err(CommitError::NothingStaged);
    }
    vcs.commit(dir, message)
        .map_err(|e| CommitError::Vcs(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn one(r: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
        vec![r]
    }

    #[derive(Default)]
    struct FakeVcs(RefCell<Vec<String>>);

    impl FakeVcs {
        fn calls(&self) -> Vec<String> {
            self.0.borrow().clone()
        }
    }

    impl VersionControl for FakeVcs {
        fn status(&self, _dir: &Path) -> io::Result<Option<RepoStatus>> {
            Ok(None)
        }
        fn stage(&self, _dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
            self.0.borrow_mut().push(format!("stage {paths:?}"));
            Ok(())
        }
        fn unstage(&self, _dir: &Path, _paths: &[PathBuf]) -> io::Result<()> {
            Ok(())
        }
        fn commit(&self, _dir: &Path, message: &str) -> io::Result<String> {
            self.0.borrow_mut().push(message.into());
            Ok("[main abc123] done".into())
        }
        fn original(&self, file: &Path, _revision: Revision) -> io::Result<Option<String>> {
            Ok((file == Path::new("/r/old.txt")).then(|| "a\nb\nc\n".into()))
        }
        fn stage_text(&self, file: &Path, text: &str) -> io::Result<()> {
            self.0
                .borrow_mut()
                .push(format!("stage_text {} {text:?}", file.display()));
            Ok(())
        }
        fn history(&self, _dir: &Path, _file: &Path, _limit: usize) -> io::Result<Vec<Commit>> {
            Ok(Vec::new())
        }
        fn branches(&self, _dir: &Path) -> io::Result<Vec<Branch>> {
            Ok(Vec::new())
        }
        fn checkout(&self, _dir: &Path, branch: &Branch) -> io::Result<()> {
            self.0
                .borrow_mut()
                .push(format!("checkout {}", branch.name));
            Ok(())
        }
        fn create_branch(&self, _dir: &Path, name: &str) -> io::Result<()> {
            self.0.borrow_mut().push(format!("branch {name}"));
            Ok(())
        }
        fn stashes(&self, _dir: &Path) -> io::Result<Vec<Stash>> {
            Ok(Vec::new())
        }
        fn stash(&self, _dir: &Path, op: StashOp) -> io::Result<String> {
            self.0.borrow_mut().push(format!("{op:?}"));
            Ok(String::new())
        }
        fn sync(&self, _dir: &Path, op: SyncOp) -> io::Result<String> {
            self.0.borrow_mut().push(format!("{op:?}"));
            Ok(String::new())
        }
        fn restore(&self, _dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
            self.0.borrow_mut().push(format!("restore {paths:?}"));
            Ok(())
        }
        fn clean(&self, _dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
            self.0.borrow_mut().push(format!("clean {paths:?}"));
            Ok(())
        }
    }

    #[test]
    fn stage_ranges_writes_the_index_or_stages_a_new_file() {
        let vcs = FakeVcs::default();
        let dir = Path::new("/r");
        let current = "A\nb\nC\n";
        stage_ranges(&vcs, dir, Path::new("/r/old.txt"), current, &one(2..3)).unwrap();
        stage_ranges(&vcs, dir, Path::new("/r/new.txt"), current, &one(0..1)).unwrap();
        assert_eq!(
            vcs.calls(),
            [
                "stage_text /r/old.txt \"a\\nb\\nC\\n\"",
                "stage [\"/r/new.txt\"]"
            ]
        );
    }

    fn status() -> RepoStatus {
        RepoStatus {
            root: "/r".into(),
            branch: Some("main".into()),
            upstream: None,
            ahead: 0,
            behind: 0,
            changes: vec![
                FileChange {
                    path: "/r/a.rs".into(),
                    staged: Some(ChangeKind::Modified),
                    unstaged: Some(ChangeKind::Modified),
                },
                FileChange {
                    path: "/r/new.rs".into(),
                    staged: None,
                    unstaged: Some(ChangeKind::Untracked),
                },
                FileChange {
                    path: "/r/gone.rs".into(),
                    staged: Some(ChangeKind::Deleted),
                    unstaged: None,
                },
            ],
        }
    }

    #[test]
    fn groups_and_decorations() {
        let s = status();
        let staged: Vec<_> = s.staged().map(|(p, k)| (p.to_path_buf(), k)).collect();
        assert_eq!(
            staged,
            [
                ("/r/a.rs".into(), ChangeKind::Modified),
                ("/r/gone.rs".into(), ChangeKind::Deleted)
            ]
        );
        assert_eq!(s.unstaged().count(), 2);
        assert_eq!(
            s.decoration(Path::new("/r/new.rs")),
            Some(ChangeKind::Untracked)
        );
        assert_eq!(
            s.decoration(Path::new("/r/gone.rs")),
            Some(ChangeKind::Deleted)
        ); // staged only
        assert_eq!(s.decoration(Path::new("/r/clean.rs")), None);
        assert_eq!(ChangeKind::Untracked.letter(), 'U');
    }

    #[test]
    fn discard_restores_tracked_files_and_cleans_untracked_ones() {
        let vcs = FakeVcs::default();
        let paths = [PathBuf::from("/r/a.rs"), PathBuf::from("/r/new.rs")];
        discard_changes(&vcs, Path::new("/r"), &status(), &paths).unwrap();
        assert_eq!(
            vcs.calls(),
            [r#"restore ["/r/a.rs"]"#, r#"clean ["/r/new.rs"]"#]
        );
        let vcs = FakeVcs::default();
        discard_changes(&vcs, Path::new("/r"), &status(), &paths[..1]).unwrap();
        assert_eq!(vcs.calls().len(), 1, "no clean without untracked files");
    }

    #[test]
    fn push_publishes_a_branch_without_upstream_and_names_are_checked() {
        let vcs = FakeVcs::default();
        push(&vcs, Path::new("/r"), &status()).unwrap();
        let tracked = RepoStatus {
            upstream: Some("origin/main".into()),
            ..status()
        };
        push(&vcs, Path::new("/r"), &tracked).unwrap();
        assert_eq!(vcs.calls(), ["Publish", "Push"]);
        for bad in ["", "  ", "-f", "a b"] {
            assert!(
                create_branch(&vcs, Path::new("/r"), bad).is_err(),
                "{bad:?}"
            );
        }
        create_branch(&vcs, Path::new("/r"), " feat/x ").unwrap();
        assert_eq!(
            vcs.calls().last().map(String::as_str),
            Some("branch feat/x")
        );
    }

    #[test]
    fn commit_validates_before_calling_the_vcs() {
        let vcs = FakeVcs::default();
        let dir = Path::new("/r");
        assert_eq!(
            commit_staged(&vcs, dir, &status(), "  \n"),
            Err(CommitError::EmptyMessage)
        );
        let nothing = RepoStatus::default();
        assert_eq!(
            commit_staged(&vcs, dir, &nothing, "msg"),
            Err(CommitError::NothingStaged)
        );
        assert!(vcs.0.borrow().is_empty());
        assert_eq!(
            commit_staged(&vcs, dir, &status(), "  fix: thing \n").unwrap(),
            "[main abc123] done"
        );
        assert_eq!(vcs.0.borrow().as_slice(), ["fix: thing"]); // trimmed
    }
}
