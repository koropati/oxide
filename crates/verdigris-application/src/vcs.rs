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

    #[derive(Default)]
    struct FakeVcs(RefCell<Vec<String>>);

    impl VersionControl for FakeVcs {
        fn status(&self, _dir: &Path) -> io::Result<Option<RepoStatus>> {
            Ok(None)
        }
        fn stage(&self, _dir: &Path, _paths: &[PathBuf]) -> io::Result<()> {
            Ok(())
        }
        fn unstage(&self, _dir: &Path, _paths: &[PathBuf]) -> io::Result<()> {
            Ok(())
        }
        fn commit(&self, _dir: &Path, message: &str) -> io::Result<String> {
            self.0.borrow_mut().push(message.into());
            Ok("[main abc123] done".into())
        }
        fn original(&self, _file: &Path, _revision: Revision) -> io::Result<Option<String>> {
            Ok(None)
        }
        fn history(&self, _dir: &Path, _file: &Path, _limit: usize) -> io::Result<Vec<Commit>> {
            Ok(Vec::new())
        }
    }

    fn status() -> RepoStatus {
        RepoStatus {
            root: "/r".into(),
            branch: Some("main".into()),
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
