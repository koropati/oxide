//! Language server port: diagnostics and navigation, in char-based positions.
//! The adapter (`verdigris-lsp`) converts to and from the protocol's encoding.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use verdigris_domain::LineCol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: Range<LineCol>,
    pub severity: Severity,
    pub message: String,
    /// Which tool reported it, e.g. "rustc" or "clippy".
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub pos: LineCol,
}

/// What a language server reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageEvent {
    /// Replaces all diagnostics of `path`.
    Diagnostics(PathBuf, Vec<Diagnostic>),
    /// Answer to `definition` request `id`; empty when nothing was found.
    Definition(u64, Vec<Location>),
    /// A message for the Output panel.
    Log(String),
    /// The server stopped; carries the reason.
    Exited(String),
}

/// One running language server. Calls never block on the server: requests
/// return an id and their answer arrives later as a `LanguageEvent`.
pub trait LanguageClient {
    fn did_open(&mut self, path: &Path, version: u64, text: String);
    fn did_change(&mut self, path: &Path, version: u64, text: String);
    fn did_save(&mut self, path: &Path);
    fn did_close(&mut self, path: &Path);
    fn definition(&mut self, path: &Path, pos: LineCol) -> u64;
}

/// Error and warning counts over all files, for the status bar.
pub fn problem_counts(all: &HashMap<PathBuf, Vec<Diagnostic>>) -> (usize, usize) {
    all.values()
        .flatten()
        .fold((0, 0), |(e, w), d| match d.severity {
            Severity::Error => (e + 1, w),
            Severity::Warning => (e, w + 1),
            _ => (e, w),
        })
}

/// Diagnostics as the Problems panel lists them: by file, then position.
pub fn problems(all: &HashMap<PathBuf, Vec<Diagnostic>>) -> Vec<(&Path, &Diagnostic)> {
    let mut list: Vec<(&Path, &Diagnostic)> = all
        .iter()
        .flat_map(|(p, ds)| ds.iter().map(move |d| (p.as_path(), d)))
        .collect();
    list.sort_by(|a, b| {
        (a.0, a.1.range.start.line, a.1.range.start.col).cmp(&(
            b.0,
            b.1.range.start.line,
            b.1.range.start.col,
        ))
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diag(line: usize, severity: Severity) -> Diagnostic {
        let at = LineCol { line, col: 0 };
        Diagnostic {
            range: at..at,
            severity,
            message: String::new(),
            source: None,
        }
    }

    #[test]
    fn counts_and_order() {
        let mut all = HashMap::new();
        all.insert(
            PathBuf::from("/b.rs"),
            vec![diag(3, Severity::Warning), diag(1, Severity::Error)],
        );
        all.insert(
            PathBuf::from("/a.rs"),
            vec![diag(9, Severity::Hint), diag(2, Severity::Error)],
        );
        assert_eq!(problem_counts(&all), (2, 1));
        let order: Vec<_> = problems(&all)
            .iter()
            .map(|(p, d)| (p.to_string_lossy().into_owned(), d.range.start.line))
            .collect();
        assert_eq!(
            order,
            [
                ("/a.rs".into(), 2),
                ("/a.rs".into(), 9),
                ("/b.rs".into(), 1),
                ("/b.rs".into(), 3)
            ]
        );
    }
}
