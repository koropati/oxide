//! Language server port: diagnostics and navigation, in char-based positions.
//! The adapter (`verdigris-lsp`) converts to and from the protocol's encoding.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use verdigris_domain::{Document, DomainError, Edit, LineCol, Transaction};

use crate::fuzzy_match;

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

/// Coarse completion kinds, enough to pick an icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Field,
    Variable,
    Type,
    Interface,
    Enum,
    Constant,
    Module,
    Keyword,
    Snippet,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    /// E.g. a function's signature.
    pub detail: Option<String>,
    /// Text to insert.
    pub insert: String,
    /// Where the server wants it to go; the word before the cursor otherwise.
    pub replace: Option<Range<LineCol>>,
    /// Order among equally good matches.
    pub sort: String,
    /// What typed text is matched against.
    pub filter: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completions {
    /// More typing should ask the server again instead of only filtering.
    pub incomplete: bool,
    pub items: Vec<CompletionItem>,
}

/// Replace `range` with `text` (LSP's TextEdit, in char positions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<LineCol>,
    pub text: String,
}

/// The signature around the cursor while typing a call's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelp {
    pub label: String,
    /// Char range of the active parameter within `label`.
    pub active: Option<Range<usize>>,
    pub documentation: Option<String>,
}

/// One entry of a document's outline (Go to Symbol), in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    /// E.g. a function's signature.
    pub detail: Option<String>,
    pub kind: CompletionKind,
    /// Where its name is.
    pub pos: LineCol,
    /// All of it (e.g. a function from its doc comment to its closing brace).
    pub range: Range<LineCol>,
    /// Nesting: 0 for top-level items, 1 for their members...
    pub depth: usize,
}

/// A fix or refactoring offered for a place in a document (Quick Fix, Ctrl+.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    /// LSP's kind, e.g. "quickfix" or "refactor.extract".
    pub kind: Option<String>,
    /// The server's pick for the problem (VS Code's auto fix).
    pub preferred: bool,
    /// Edits per file, applied together.
    pub edits: Vec<(PathBuf, Vec<TextEdit>)>,
}

/// A match of Go to Symbol in Workspace (Ctrl+T).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    pub name: String,
    /// The module, type or namespace it is declared in.
    pub container: Option<String>,
    pub kind: CompletionKind,
    pub location: Location,
}

/// What a language server reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageEvent {
    /// Replaces all diagnostics of `path`.
    Diagnostics(PathBuf, Vec<Diagnostic>),
    /// Answer to `definition` request `id`; empty when nothing was found.
    Definition(u64, Vec<Location>),
    /// Answer to `references`, sorted by file and position.
    References(u64, Vec<Location>),
    Symbols(u64, Vec<DocumentSymbol>),
    /// Answer to `folding_ranges`: (first line, last line), as the server sent them.
    FoldingRanges(u64, Vec<(usize, usize)>),
    /// Answer to `selection_ranges`: every range around the positions asked
    /// about (each position's chain, innermost first), for Expand Selection.
    SelectionRanges(u64, Vec<Range<LineCol>>),
    /// Answer to `code_actions`: those that come with their edits, preferred first.
    CodeActions(u64, Vec<CodeAction>),
    /// Answer to `workspace_symbols`, in the server's order (best first).
    WorkspaceSymbols(u64, Vec<WorkspaceSymbol>),
    Completion(u64, Completions),
    /// Markdown (or plain text); `None` when there is nothing to show.
    Hover(u64, Option<String>),
    /// Edits per file, answering formatting or rename.
    Edits(u64, Vec<(PathBuf, Vec<TextEdit>)>),
    Signature(u64, Option<SignatureHelp>),
    /// A request failed with a message worth showing (e.g. "cannot rename").
    Failed(u64, String),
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
    /// Where the type of the symbol at `pos` is declared; answered as `Definition`.
    fn type_definition(&mut self, path: &Path, pos: LineCol) -> u64;
    /// The implementations of the symbol at `pos`; answered as `References`.
    fn implementation(&mut self, path: &Path, pos: LineCol) -> u64;
    /// Every use of the symbol at `pos`, its declaration included.
    fn references(&mut self, path: &Path, pos: LineCol) -> u64;
    fn document_symbols(&mut self, path: &Path) -> u64;
    /// The regions that can fold, whole lines each.
    fn folding_ranges(&mut self, path: &Path) -> u64;
    /// The syntactic ranges around each position (smart select).
    fn selection_ranges(&mut self, path: &Path, positions: &[LineCol]) -> u64;
    /// Fixes and refactorings for `range`, given the problems reported there.
    fn code_actions(&mut self, path: &Path, range: Range<LineCol>, problems: &[Diagnostic]) -> u64;
    /// Symbols across the project whose names match `query`.
    fn workspace_symbols(&mut self, query: &str) -> u64;
    fn completion(&mut self, path: &Path, pos: LineCol) -> u64;
    fn hover(&mut self, path: &Path, pos: LineCol) -> u64;
    fn signature_help(&mut self, path: &Path, pos: LineCol) -> u64;
    /// Format the whole document with this indentation.
    fn format(&mut self, path: &Path, tab_size: usize, spaces: bool) -> u64;
    fn rename(&mut self, path: &Path, pos: LineCol, new_name: &str) -> u64;
}

/// Apply a server's edits (all relative to the current text) as one undo
/// step. A position past the last line means the end of the document.
pub fn apply_text_edits(doc: &mut Document, edits: &[TextEdit]) -> Result<(), DomainError> {
    let buffer = doc.buffer();
    let offset = |lc: LineCol| {
        if lc.line >= buffer.len_lines() {
            buffer.len_chars()
        } else {
            buffer.char_at(lc)
        }
    };
    let edits = edits
        .iter()
        .map(|e| Edit::replace(offset(e.range.start)..offset(e.range.end), e.text.as_str()))
        .collect();
    doc.apply(Transaction::new(edits)?)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier being typed: its start offset and the text from there to
/// the primary cursor.
pub fn word_before_cursor(doc: &Document) -> (usize, String) {
    let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
    let buffer = doc.buffer();
    let line_start = buffer.line_start(head);
    let before: Vec<char> = buffer
        .slice(line_start..head)
        .unwrap_or_default()
        .chars()
        .collect();
    let n = before.iter().rev().take_while(|&&c| is_word(c)).count();
    (head - n, before[before.len() - n..].iter().collect())
}

/// Whether typing `text` should ask for completions: a word char, or a
/// member access (`.`, `::`) right before the cursor.
pub fn triggers_completion(doc: &Document, text: &str) -> bool {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    if is_word(c) {
        return true;
    }
    let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
    let before = doc
        .buffer()
        .slice(head.saturating_sub(2)..head)
        .unwrap_or_default();
    c == '.' || before == "::"
}

/// VS Code's word-based suggestions, for a file no language server knows:
/// every distinct word of the document (two chars or more) but the one being
/// typed at `anchor`, nearest first.
// LIMIT: words within 100k chars of the cursor (about 0.8 ms on a 10k-line
// file, once per word typed); VS Code reads the whole document.
pub fn word_completions(doc: &Document, anchor: usize) -> Vec<CompletionItem> {
    const AROUND: usize = 100_000;
    let b = doc.buffer();
    let head = doc
        .selections()
        .as_slice()
        .last()
        .map_or(anchor, |s| s.head);
    let (from, to) = (
        anchor.saturating_sub(AROUND),
        (head + AROUND).min(b.len_chars()),
    );
    let Ok(text) = b.slice(from..to) else {
        return Vec::new();
    };
    let mut words: Vec<(usize, &str)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let (mut start, mut at) = (None, from);
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (is_word(c), start) {
            (true, None) => start = Some((i, at)),
            (false, Some((byte, offset))) => {
                start = None;
                let word = &text[byte..i];
                if word.chars().nth(1).is_some() && offset != anchor && seen.insert(word) {
                    words.push((offset.abs_diff(anchor), word));
                }
            }
            _ => {}
        }
        at += 1;
    }
    words.sort_by_key(|&(distance, _)| distance);
    words
        .into_iter()
        .enumerate()
        .map(|(rank, (_, word))| CompletionItem {
            label: word.to_string(),
            kind: CompletionKind::Other,
            detail: None,
            insert: word.to_string(),
            replace: None,
            sort: format!("{rank:08}"),
            filter: word.to_string(),
        })
        .collect()
}

/// Indices of the items matching `typed`, best first (fuzzy score, then the
/// server's sort order).
pub fn rank_completions(items: &[CompletionItem], typed: &str) -> Vec<usize> {
    let mut ranked: Vec<(i32, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            if typed.is_empty() {
                return Some((0, i));
            }
            fuzzy_match(typed, &item.filter).map(|(score, _)| (score, i))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| items[a.1].sort.cmp(&items[b.1].sort))
    });
    ranked.into_iter().map(|(_, i)| i).collect()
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

/// The symbols around `at`, outermost first: what the breadcrumbs show
/// after the file name (`impl Palette › items`), as indices into `symbols`.
pub fn symbol_path(symbols: &[DocumentSymbol], at: LineCol) -> Vec<usize> {
    let key = |p: LineCol| (p.line, p.col);
    let mut path: Vec<usize> = symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| key(s.range.start) <= key(at) && key(at) <= key(s.range.end))
        .map(|(i, _)| i)
        .collect();
    // Parents come first in a depth-first outline; a flat list nests by range.
    path.sort_by_key(|&i| {
        let s = &symbols[i];
        (
            s.depth,
            std::cmp::Reverse(key(s.range.end)),
            key(s.range.start),
        )
    });
    path.dedup_by_key(|&mut i| (symbols[i].depth, key(symbols[i].range.start)));
    path
}

/// Go to Next/Previous Problem: the problem after (or before) `at` in `file`,
/// in Problems panel order, wrapping around; only `file`'s unless `in_files`
/// (F8), where the next file's first problem follows the last of this one.
/// Hints are skipped, as VS Code does.
pub fn next_problem<'a>(
    all: &'a HashMap<PathBuf, Vec<Diagnostic>>,
    file: &Path,
    at: LineCol,
    forward: bool,
    in_files: bool,
) -> Option<(&'a Path, &'a Diagnostic)> {
    let list: Vec<(&Path, &Diagnostic)> = problems(all)
        .into_iter()
        .filter(|(p, d)| d.severity != Severity::Hint && (in_files || *p == file))
        .collect();
    let key = |p: &Path, lc: LineCol| (p.to_path_buf(), lc.line, lc.col);
    let here = key(file, at);
    let found = if forward {
        list.iter().find(|(p, d)| key(p, d.range.start) > here)
    } else {
        list.iter()
            .rev()
            .find(|(p, d)| key(p, d.range.start) < here)
    };
    let wrapped = if forward { list.first() } else { list.last() };
    found.or(wrapped).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_path_is_the_nesting_at_a_position() {
        let at = |line, col| LineCol { line, col };
        let sym = |name: &str, depth, from: usize, to: usize| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: at(from, 4),
            range: at(from, 0)..at(to, 1),
            depth,
        };
        let outline = [
            sym("impl S", 0, 0, 9),
            sym("a", 1, 1, 3),
            sym("b", 1, 5, 8),
            sym("free", 0, 11, 12),
        ];
        let names = |p: Vec<usize>| {
            p.into_iter()
                .map(|i| outline[i].name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(symbol_path(&outline, at(6, 2))), ["impl S", "b"]);
        assert_eq!(
            names(symbol_path(&outline, at(4, 0))),
            ["impl S"],
            "between methods"
        );
        assert!(symbol_path(&outline, at(10, 0)).is_empty());
        // A flat list (all depth 0) nests by range.
        let flat = [sym("b", 0, 5, 8), sym("impl S", 0, 0, 9)];
        let names = |p: Vec<usize>| {
            p.into_iter()
                .map(|i| flat[i].name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(symbol_path(&flat, at(6, 0))), ["impl S", "b"]);
    }

    #[test]
    fn next_problem_in_file_and_across_files() {
        let d = |line, severity| {
            let at = LineCol { line, col: 0 };
            Diagnostic {
                range: at..at,
                severity,
                message: format!("{line}"),
                source: None,
            }
        };
        let mut all = HashMap::new();
        all.insert(
            PathBuf::from("a.rs"),
            vec![
                d(5, Severity::Error),
                d(1, Severity::Warning),
                d(3, Severity::Hint),
            ],
        );
        all.insert(PathBuf::from("b.rs"), vec![d(2, Severity::Error)]);
        let at = |line| LineCol { line, col: 0 };
        let go = |file: &str, line, forward, in_files| {
            next_problem(&all, Path::new(file), at(line), forward, in_files)
                .map(|(p, d)| (p.to_string_lossy().into_owned(), d.range.start.line))
        };
        assert_eq!(go("a.rs", 0, true, false), Some(("a.rs".into(), 1)));
        assert_eq!(
            go("a.rs", 1, true, false),
            Some(("a.rs".into(), 5)),
            "the hint is skipped"
        );
        assert_eq!(
            go("a.rs", 5, true, false),
            Some(("a.rs".into(), 1)),
            "wraps in the file"
        );
        assert_eq!(
            go("a.rs", 5, true, true),
            Some(("b.rs".into(), 2)),
            "on to the next file"
        );
        assert_eq!(
            go("b.rs", 2, true, true),
            Some(("a.rs".into(), 1)),
            "and around"
        );
        assert_eq!(
            go("a.rs", 1, false, true),
            Some(("b.rs".into(), 2)),
            "backwards wraps too"
        );
        assert_eq!(go("c.rs", 0, true, false), None, "no problems here");
        assert_eq!(go("c.rs", 0, true, true), Some(("a.rs".into(), 1)));
    }

    #[test]
    fn word_suggestions_from_the_document() {
        let mut d = Document::new("alpha beta alphabet x é_word\nal");
        let end = d.buffer().len_chars();
        d.set_selections(verdigris_domain::Selections::single(
            verdigris_domain::Selection::cursor(end),
        ))
        .unwrap();
        let (anchor, typed) = word_before_cursor(&d);
        assert_eq!(typed, "al");
        let items = word_completions(&d, anchor);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            ["é_word", "alphabet", "beta", "alpha"],
            "nearest first, no `x`, not `al`"
        );
        let ranked: Vec<&str> = rank_completions(&items, &typed)
            .into_iter()
            .map(|i| items[i].label.as_str())
            .collect();
        assert_eq!(
            ranked,
            ["alphabet", "alpha"],
            "equal matches: the nearer first"
        );
    }

    fn diag(line: usize, severity: Severity) -> Diagnostic {
        let at = LineCol { line, col: 0 };
        Diagnostic {
            range: at..at,
            severity,
            message: String::new(),
            source: None,
        }
    }

    fn item(label: &str, sort: &str) -> CompletionItem {
        CompletionItem {
            label: label.into(),
            kind: CompletionKind::Function,
            detail: None,
            insert: label.into(),
            replace: None,
            sort: sort.into(),
            filter: label.into(),
        }
    }

    #[test]
    fn ranking() {
        let items = [item("to_string", "b"), item("trim", "a"), item("len", "c")];
        assert_eq!(rank_completions(&items, ""), [1, 0, 2]); // server order
        assert_eq!(rank_completions(&items, "ts"), [0]);
        assert_eq!(rank_completions(&items, "tr"), [1, 0]); // "tr" is a run in trim
        assert!(rank_completions(&items, "zz").is_empty());
    }

    #[test]
    fn word_and_triggers() {
        let mut doc = Document::new("let v = self.va");
        crate::execute(
            &mut doc,
            crate::Command::Move {
                motion: crate::Motion::DocEnd,
                extend: false,
            },
        )
        .unwrap();
        assert_eq!(word_before_cursor(&doc), (13, "va".into()));
        assert!(triggers_completion(&doc, "a"));
        assert!(!triggers_completion(&doc, " "));
        assert!(!triggers_completion(&doc, "ab")); // a paste, not typing
        let doc = Document::new("x");
        assert_eq!(word_before_cursor(&doc), (0, String::new()));
        assert!(triggers_completion(&doc, "."));
        let mut doc = Document::new("std::");
        crate::execute(
            &mut doc,
            crate::Command::Move {
                motion: crate::Motion::DocEnd,
                extend: false,
            },
        )
        .unwrap();
        assert!(triggers_completion(&doc, ":"));
        assert!(!triggers_completion(&Document::new("a"), ":"));
    }

    #[test]
    fn server_edits_apply_as_one_step() {
        let lc = |line, col| LineCol { line, col };
        let mut doc = Document::new("fn  main( ){\nlet x=1;}\n");
        let edits = [
            TextEdit {
                range: lc(0, 2)..lc(0, 4),
                text: " ".into(),
            },
            TextEdit {
                range: lc(0, 8)..lc(0, 11),
                text: "() ".into(),
            },
            TextEdit {
                range: lc(0, 11)..lc(1, 0),
                text: "{\n    ".into(),
            },
            // Past the last line: the end of the document.
            TextEdit {
                range: lc(1, 8)..lc(9, 0),
                text: "\n}\n".into(),
            },
        ];
        apply_text_edits(&mut doc, &edits).unwrap();
        assert_eq!(doc.buffer().to_string(), "fn main() {\n    let x=1;\n}\n");
        crate::execute(&mut doc, crate::Command::Undo).unwrap();
        assert_eq!(doc.buffer().to_string(), "fn  main( ){\nlet x=1;}\n");
        let overlapping = [
            TextEdit {
                range: lc(0, 0)..lc(0, 5),
                text: String::new(),
            },
            TextEdit {
                range: lc(0, 3)..lc(0, 6),
                text: String::new(),
            },
        ];
        assert!(apply_text_edits(&mut doc, &overlapping).is_err());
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
