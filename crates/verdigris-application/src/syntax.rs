//! Syntax highlighting port (ADR-0004) and the per-line spans the renderer draws.

use std::ops::Range;
use std::path::Path;

use verdigris_domain::{Document, LineCol};

/// What a token is, at the granularity themes color (VS Code's token classes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Comment,
    String,
    Escape,
    Number,
    Keyword,
    Function,
    Type,
    Variable,
    Property,
    Constant,
    /// `true`, `null`, `self`, `this`: colored like keywords in VS Code.
    Builtin,
    Operator,
    Label,
}

/// A highlighted byte range of the whole text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteToken {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Port implemented by `verdigris-syntax` (tree-sitter).
pub trait SyntaxHighlighter {
    /// Language id for a file, or `None` when unsupported.
    fn language_for(&self, path: &Path) -> Option<&'static str>;
    /// Tokens of `text`, in order and non-overlapping, as byte ranges.
    fn highlight(&self, language: &str, text: &str) -> Vec<ByteToken>;
    /// The syntax nodes around the byte range `around` (expressions,
    /// statements, blocks...), innermost first, as byte ranges.
    fn enclosing(&self, _language: &str, _text: &str, _around: Range<usize>) -> Vec<Range<usize>> {
        Vec::new()
    }
}

/// The syntax nodes around each selection of `doc`, as char ranges: what
/// Expand Selection can grow to besides words, strings and brackets.
pub fn syntax_units(
    syntax: &impl SyntaxHighlighter,
    language: &str,
    doc: &Document,
) -> Vec<Range<usize>> {
    let text = doc.buffer().to_string();
    let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(b, _)| b);
    let char_of = |b: usize| text.get(..b).map_or(0, |s| s.chars().count());
    doc.selections()
        .iter()
        .flat_map(|s| syntax.enclosing(language, &text, byte(s.start())..byte(s.end())))
        .map(|r| char_of(r.start)..char_of(r.end))
        .collect()
}

/// Per line: (char columns, kind), in order.
pub type LineSpans = Vec<Vec<(Range<usize>, TokenKind)>>;

/// Lines parsed above the visible ones, so constructs that start earlier
/// (block comments, multi-line strings) usually color right.
pub const CONTEXT_ABOVE: usize = 150;
pub const CONTEXT_BELOW: usize = 50;
/// A window longer than this (e.g. a minified one-line file) stays plain.
pub const MAX_WINDOW_BYTES: usize = 512 * 1024;

/// Colors for a window of lines around the viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlighted {
    pub first_line: usize,
    pub lines: LineSpans,
}

impl Highlighted {
    pub fn line(&self, line: usize) -> &[(Range<usize>, TokenKind)] {
        line.checked_sub(self.first_line)
            .and_then(|i| self.lines.get(i))
            .map_or(&[], Vec::as_slice)
    }

    /// Does this window cover `visible` (line numbers)?
    pub fn covers(&self, visible: &Range<usize>) -> bool {
        self.first_line <= visible.start && visible.end <= self.first_line + self.lines.len()
    }
}

/// Highlight the lines around `visible`, or `None` (plain text) when the
/// language is unsupported. Cost depends on the window, not the file size.
// LIMIT: re-parses the window on each change, and a block comment or string that
// starts more than CONTEXT_ABOVE lines up can be mis-colored; incremental
// tree-sitter parsing of the whole file is the upgrade (ADR-0004).
pub fn highlight_window(
    h: &impl SyntaxHighlighter,
    path: &Path,
    doc: &Document,
    visible: Range<usize>,
) -> Option<Highlighted> {
    let language = h.language_for(path)?;
    let buffer = doc.buffer();
    let total = buffer.len_lines();
    let first = visible.start.min(total).saturating_sub(CONTEXT_ABOVE);
    let last = (visible.end + CONTEXT_BELOW).min(total);
    let start = buffer.char_at(LineCol {
        line: first,
        col: 0,
    });
    let end = if last >= total {
        buffer.len_chars()
    } else {
        buffer.char_at(LineCol { line: last, col: 0 })
    };
    let text = buffer.slice(start..end).ok()?;
    if text.len() > MAX_WINDOW_BYTES {
        return None;
    }
    let mut lines = line_spans(&text, &h.highlight(language, &text));
    lines.truncate(last - first); // a trailing line break adds an empty line past the window
    Some(Highlighted {
        first_line: first,
        lines,
    })
}

/// Byte offsets where each line's content starts and ends (line breaks are
/// `\n`, `\r\n` and `\r`, matching the buffer's line numbering).
fn line_bounds(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(start..i);
                start = i + 1;
            }
            b'\r' => {
                lines.push(start..i);
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    lines.push(start..bytes.len());
    lines
}

/// Split byte tokens at line breaks and convert them to char columns.
pub fn line_spans(text: &str, tokens: &[ByteToken]) -> LineSpans {
    let lines = line_bounds(text);
    let mut spans: LineSpans = vec![Vec::new(); lines.len()];
    let mut line = 0;
    for token in tokens {
        // Tokens are ordered, so the first line to look at only moves forward.
        while line < lines.len() && lines[line].end < token.range.start {
            line += 1;
        }
        let mut l = line;
        while l < lines.len() && lines[l].start < token.range.end.max(lines[l].start + 1) {
            let bounds = &lines[l];
            let (a, b) = (
                token.range.start.max(bounds.start),
                token.range.end.min(bounds.end),
            );
            if a < b && text.is_char_boundary(a) && text.is_char_boundary(b) {
                let col = |byte: usize| text[bounds.start..byte].chars().count();
                spans[l].push((col(a)..col(b), token.kind));
            }
            if token.range.end <= bounds.end {
                break;
            }
            l += 1;
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(range: Range<usize>, kind: TokenKind) -> ByteToken {
        ByteToken { range, kind }
    }

    #[test]
    fn splits_multiline_tokens_and_counts_chars() {
        // A block comment over two lines, then "é" before a number on line 2.
        let text = "/* a\nb */\né = 42";
        let tokens = [
            tok(0..9, TokenKind::Comment),
            tok(15..17, TokenKind::Number),
        ];
        let spans = line_spans(text, &tokens);
        assert_eq!(spans[0], [(0..4, TokenKind::Comment)]);
        assert_eq!(spans[1], [(0..4, TokenKind::Comment)]);
        assert_eq!(spans[2], [(4..6, TokenKind::Number)]); // "é" is 2 bytes, 1 char
    }

    #[test]
    fn line_breaks_match_the_buffer() {
        let text = "a\r\nb\rc\n";
        assert_eq!(line_bounds(text), [0..1, 3..4, 5..6, 7..7]);
        let spans = line_spans(text, &[tok(5..6, TokenKind::Keyword)]);
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[2], [(0..1, TokenKind::Keyword)]);
    }

    struct Fake;
    impl SyntaxHighlighter for Fake {
        fn language_for(&self, path: &Path) -> Option<&'static str> {
            (path.extension()? == "rs").then_some("rust")
        }
        fn highlight(&self, _language: &str, text: &str) -> Vec<ByteToken> {
            text.find("fn")
                .map(|i| tok(i..i + 2, TokenKind::Keyword))
                .into_iter()
                .collect()
        }
    }

    #[test]
    fn highlights_a_window_around_the_viewport() {
        let text: String = (0..1000).map(|i| format!("fn f{i}() {{}}\n")).collect();
        let doc = Document::new(&text);
        let hl = highlight_window(&Fake, Path::new("a.rs"), &doc, 500..520).unwrap();
        assert_eq!(hl.first_line, 500 - CONTEXT_ABOVE);
        assert_eq!(hl.lines.len(), CONTEXT_ABOVE + 20 + CONTEXT_BELOW);
        assert!(hl.covers(&(500..520)) && !hl.covers(&(0..10)));
        // The fake marks the first "fn" of its input: the window's first line.
        assert_eq!(hl.line(500 - CONTEXT_ABOVE), [(0..2, TokenKind::Keyword)]);
        assert!(hl.line(0).is_empty() && hl.line(5000).is_empty());
    }

    #[test]
    fn window_clamps_at_the_edges_and_skips_unsupported_files() {
        let doc = Document::new("fn main() {}");
        let hl = highlight_window(&Fake, Path::new("a.rs"), &doc, 0..40).unwrap();
        assert_eq!((hl.first_line, hl.lines.len()), (0, 1));
        assert_eq!(hl.line(0), [(0..2, TokenKind::Keyword)]);
        assert!(highlight_window(&Fake, Path::new("a.txt"), &doc, 0..40).is_none());
        let minified = Document::new(&"x".repeat(MAX_WINDOW_BYTES + 1));
        assert!(highlight_window(&Fake, Path::new("a.rs"), &minified, 0..1).is_none());
    }
}
