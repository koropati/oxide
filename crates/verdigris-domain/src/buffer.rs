use std::fmt;
use std::ops::Range;

use ropey::Rope;
use ropey::str_utils::byte_to_char_idx;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};

use crate::{DomainError, Edit, Result, Transaction};

/// 0-based line and column; the column counts chars, not bytes or display cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

/// VS Code's default `editor.wordSeparators`; everything else that is not
/// whitespace (letters, digits, `_`, combining marks, CJK, emoji) is a word char.
const WORD_SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// Pairs that bracket matching and jumping follow.
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
/// How far a bracket scan reads before giving up, bounding the cost per frame.
const BRACKET_SCAN: usize = 50_000;

fn class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Space
    } else if WORD_SEPARATORS.contains(c) {
        CharClass::Punct
    } else {
        CharClass::Word
    }
}

/// Text storage. Rope-backed, so edits are O(log n) regardless of file size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buffer {
    rope: Rope,
}

impl Buffer {
    pub fn from_text(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
        }
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn slice(&self, range: Range<usize>) -> Result<String> {
        if range.start > range.end {
            return Err(DomainError::InvalidRange {
                start: range.start,
                end: range.end,
            });
        }
        self.rope
            .get_slice(range.clone())
            .map(|s| s.to_string())
            .ok_or(DomainError::OutOfBounds {
                offset: range.end,
                len: self.len_chars(),
            })
    }

    /// Previous cursor stop: one extended grapheme cluster back, so `\r\n`, emoji
    /// ZWJ sequences, flags and combining marks move as one unit (UAX #29).
    pub fn prev_boundary(&self, pos: usize) -> usize {
        let pos = pos.min(self.len_chars());
        let byte = self.rope.char_to_byte(pos);
        let (mut chunk, mut chunk_byte, mut chunk_char, _) = self.rope.chunk_at_byte(byte);
        let mut gc = GraphemeCursor::new(byte, self.rope.len_bytes(), true);
        loop {
            match gc.prev_boundary(chunk, chunk_byte) {
                Ok(None) => return 0,
                Ok(Some(b)) => return chunk_char + byte_to_char_idx(chunk, b - chunk_byte),
                // Only returned when chunk_byte > 0.
                Err(GraphemeIncomplete::PrevChunk) => {
                    (chunk, chunk_byte, chunk_char, _) = self.rope.chunk_at_byte(chunk_byte - 1);
                }
                Err(GraphemeIncomplete::PreContext(n)) => {
                    let ctx = self.rope.chunk_at_byte(n - 1).0;
                    gc.provide_context(ctx, n - ctx.len());
                }
                // Not produced for in-bounds offsets; step one char instead of panicking.
                Err(_) => return pos.saturating_sub(1),
            }
        }
    }

    /// Next cursor stop: one extended grapheme cluster forward.
    pub fn next_boundary(&self, pos: usize) -> usize {
        let len = self.len_chars();
        let pos = pos.min(len);
        let byte = self.rope.char_to_byte(pos);
        let (mut chunk, mut chunk_byte, mut chunk_char, _) = self.rope.chunk_at_byte(byte);
        let mut gc = GraphemeCursor::new(byte, self.rope.len_bytes(), true);
        loop {
            match gc.next_boundary(chunk, chunk_byte) {
                Ok(None) => return len,
                Ok(Some(b)) => return chunk_char + byte_to_char_idx(chunk, b - chunk_byte),
                Err(GraphemeIncomplete::NextChunk) => {
                    chunk_byte += chunk.len();
                    (chunk, _, chunk_char, _) = self.rope.chunk_at_byte(chunk_byte);
                }
                Err(GraphemeIncomplete::PreContext(n)) => {
                    let ctx = self.rope.chunk_at_byte(n - 1).0;
                    gc.provide_context(ctx, n - ctx.len());
                }
                Err(_) => return (pos + 1).min(len),
            }
        }
    }

    /// Line breaks are exactly `\n`, `\r\n` and `\r` (the LSP definition).
    /// A trailing break starts one more, empty, line.
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn line_col(&self, pos: usize) -> LineCol {
        let pos = pos.min(self.len_chars());
        let line = self.rope.char_to_line(pos);
        LineCol {
            line,
            col: pos - self.rope.line_to_char(line),
        }
    }

    /// Clamps like editors do: past the last line means the last line,
    /// past the line end means the line end.
    pub fn char_at(&self, lc: LineCol) -> usize {
        let line = lc.line.min(self.len_lines().saturating_sub(1));
        self.rope.line_to_char(line) + lc.col.min(self.line_len(line))
    }

    /// Chars on the line, excluding its line break.
    pub fn line_len(&self, line: usize) -> usize {
        let Some(s) = self.rope.get_line(line) else {
            return 0;
        };
        let mut n = s.len_chars();
        if n > 0 && s.char(n - 1) == '\n' {
            n -= 1;
        }
        if n > 0 && s.char(n - 1) == '\r' {
            n -= 1;
        }
        n
    }

    /// Text of one line without its line break; empty past the last line.
    pub fn line_text(&self, line: usize) -> String {
        match self.rope.get_line(line) {
            Some(s) => s.slice(..self.line_len(line)).to_string(),
            None => String::new(),
        }
    }

    /// One line up or down, aiming for column `goal`. Up on the first line goes to
    /// the document start, down on the last line to the document end.
    // LIMIT: goal is a char column, so tabs and wide (CJK) chars drift; switch to
    // display columns once the UI measures text (Fase 2).
    pub fn vertical(&self, pos: usize, goal: usize, down: bool) -> usize {
        let line = self.line_col(pos).line;
        match (down, line) {
            (false, 0) => 0,
            (true, l) if l + 1 >= self.len_lines() => self.len_chars(),
            (false, l) => self.char_at(LineCol {
                line: l - 1,
                col: goal,
            }),
            (true, l) => self.char_at(LineCol {
                line: l + 1,
                col: goal,
            }),
        }
    }

    /// Ctrl+Right: skip whitespace, then one run of word chars or of punctuation.
    pub fn next_word_end(&self, pos: usize) -> usize {
        let class_at = |i| self.rope.get_char(i).map(class);
        let mut pos = pos.min(self.len_chars());
        while class_at(pos) == Some(CharClass::Space) {
            pos += 1;
        }
        if let Some(k) = class_at(pos) {
            while class_at(pos) == Some(k) {
                pos += 1;
            }
        }
        pos
    }

    /// Double-click: the run of same-class chars (word, punctuation or
    /// whitespace) at `pos`, using the char after it, or before it at a line end.
    pub fn word_range_at(&self, pos: usize) -> Range<usize> {
        let pos = pos.min(self.len_chars());
        let class_at = |i: usize| {
            self.rope
                .get_char(i)
                .filter(|c| *c != '\n' && *c != '\r')
                .map(class)
        };
        let (anchor, k) = match (class_at(pos), pos.checked_sub(1).and_then(class_at)) {
            (Some(k), _) => (pos, k),
            (None, Some(k)) => (pos - 1, k),
            (None, None) => return pos..pos,
        };
        let (mut start, mut end) = (anchor, anchor + 1);
        while start > 0 && class_at(start - 1) == Some(k) {
            start -= 1;
        }
        while class_at(end) == Some(k) {
            end += 1;
        }
        start..end
    }

    /// The word (not punctuation or whitespace) at `pos`, as [`Buffer::word_range_at`] finds it.
    pub fn word_at(&self, pos: usize) -> Option<Range<usize>> {
        let r = self.word_range_at(pos);
        self.rope
            .get_char(r.start)
            .filter(|c| !r.is_empty() && class(*c) == CharClass::Word)
            .map(|_| r)
    }

    /// The bracket just before `pos` (else just after it) and its partner, as
    /// `(open, close)` char offsets: what VS Code's bracket match highlights.
    // LIMIT: brackets in strings and comments count, and the scan gives up after
    // BRACKET_SCAN chars; skip string/comment tokens from the highlighter for exactness.
    pub fn matching_bracket(&self, pos: usize) -> Option<(usize, usize)> {
        [pos.checked_sub(1), Some(pos)]
            .into_iter()
            .flatten()
            .find_map(|i| {
                let c = self.rope.get_char(i)?;
                if let Some(&(open, close)) = BRACKETS.iter().find(|p| p.0 == c) {
                    Some((i, self.scan_close(i + 1, open, close)?))
                } else {
                    let &(open, close) = BRACKETS.iter().find(|p| p.1 == c)?;
                    Some((self.scan_open(i, open, close)?, i))
                }
            })
    }

    /// Ctrl+Shift+\: from next to a bracket, the same side of its partner;
    /// elsewhere, the closing bracket of the block around `pos`.
    pub fn bracket_jump(&self, pos: usize) -> Option<usize> {
        if let Some((open, close)) = self.matching_bracket(pos) {
            return Some(if pos <= open + 1 {
                close + (pos - open)
            } else {
                open + (pos - close)
            });
        }
        BRACKETS
            .iter()
            .filter_map(|&(open, close)| {
                let o = self.scan_open(pos, open, close)?;
                self.scan_close(o + 1, open, close)
            })
            .min()
    }

    /// Every line's width in cells (`tab` per tab, one per other char), in
    /// one pass over the text's bytes: what word wrap measures lines with.
    // LIMIT: wide (CJK) and combining chars count as one cell, as the renderer's grid.
    pub fn line_widths(&self, tab: usize) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.len_lines());
        let (mut width, mut after_cr) = (0usize, false);
        for chunk in self.rope.chunks() {
            for &byte in chunk.as_bytes() {
                match byte {
                    b'\n' if after_cr => {}
                    b'\n' | b'\r' => {
                        out.push(width);
                        width = 0;
                    }
                    b'\t' => width += tab,
                    0x80..=0xBF => {} // the rest of a multi-byte char
                    _ => width += 1,
                }
                after_cr = byte == b'\r';
            }
        }
        out.push(width);
        out
    }

    /// The chars of `line` without its line break, without copying it.
    pub fn line_chars(&self, line: usize) -> impl Iterator<Item = char> + '_ {
        self.rope
            .get_line(line)
            .into_iter()
            .flat_map(|l| l.chars())
            .filter(|c| *c != '\n' && *c != '\r')
    }

    /// The width of `line`'s indentation in cells (a tab is `tab` cells);
    /// `None` for a blank line or one past the end. Allocates nothing.
    pub fn indent(&self, line: usize, tab: usize) -> Option<usize> {
        let mut cells = 0;
        for c in self.rope.get_line(line)?.chars() {
            match c {
                ' ' => cells += 1,
                '\t' => cells += tab,
                '\n' | '\r' => return None,
                _ => return Some(cells),
            }
        }
        None
    }

    /// Bracket nesting depth at the start of lines `from..to`, given `depth` at
    /// the start of `from`: what bracket pair colorization colors by. A closing
    /// bracket with nothing open doesn't go below 0.
    // LIMIT: brackets in strings and comments count.
    pub fn line_bracket_depths(&self, from: usize, depth: u32, to: usize) -> Vec<u32> {
        let to = to.min(self.len_lines());
        if from >= to {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(to - from);
        let mut depth = depth;
        out.push(depth);
        let (Ok(start), Ok(end)) = (
            self.rope.try_line_to_byte(from),
            self.rope.try_line_to_byte(to - 1),
        ) else {
            return out;
        };
        let Some((chunks, mut at, _, _)) = self.rope.get_chunks_at_byte(start) else {
            return out;
        };
        // One pass over the bytes, counting line breaks as ropey's `cr_lines`
        // does (\n, \r\n, \r). Brackets are ASCII, and ASCII bytes never occur
        // inside a multi-byte UTF-8 char.
        let mut after_cr = false;
        for chunk in chunks {
            let bytes = chunk.as_bytes();
            let lo = start.saturating_sub(at).min(bytes.len());
            let hi = end.saturating_sub(at).min(bytes.len());
            for &byte in &bytes[lo..hi] {
                match byte {
                    b'\n' if after_cr => {}
                    b'\n' | b'\r' => out.push(depth),
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                after_cr = byte == b'\r';
            }
            at += bytes.len();
            if at >= end {
                break;
            }
        }
        out
    }

    /// The innermost bracket pair around `range` (any of `()[]{}`), as its
    /// opening and closing offsets: `range` lies within `open + 1..close`.
    pub fn enclosing_pair(&self, range: Range<usize>) -> Option<(usize, usize)> {
        BRACKETS
            .iter()
            .filter_map(|&(open, close)| {
                let mut from = range.start;
                loop {
                    let o = self.scan_open(from, open, close)?;
                    let c = self.scan_close(o + 1, open, close)?;
                    if c >= range.end {
                        return Some((o, c));
                    }
                    from = o; // that pair ends inside the range: look further out
                }
            })
            .max_by_key(|&(o, _)| o)
    }

    /// The unmatched `close` at or after `from`.
    fn scan_close(&self, from: usize, open: char, close: char) -> Option<usize> {
        if from > self.len_chars() {
            return None;
        }
        let mut depth = 0usize;
        for (k, c) in self.rope.chars_at(from).take(BRACKET_SCAN).enumerate() {
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    return Some(from + k);
                }
                depth -= 1;
            }
        }
        None
    }

    /// The unmatched `open` before `to`.
    fn scan_open(&self, to: usize, open: char, close: char) -> Option<usize> {
        if to > self.len_chars() {
            return None;
        }
        let mut chars = self.rope.chars_at(to);
        let mut depth = 0usize;
        for k in 1..=BRACKET_SCAN.min(to) {
            let c = chars.prev()?;
            if c == close {
                depth += 1;
            } else if c == open {
                if depth == 0 {
                    return Some(to - k);
                }
                depth -= 1;
            }
        }
        None
    }

    /// Ctrl+Left: mirror of [`Buffer::next_word_end`].
    pub fn prev_word_start(&self, pos: usize) -> usize {
        let class_before = |i: usize| {
            i.checked_sub(1)
                .and_then(|j| self.rope.get_char(j))
                .map(class)
        };
        let mut pos = pos.min(self.len_chars());
        while class_before(pos) == Some(CharClass::Space) {
            pos -= 1;
        }
        if let Some(k) = class_before(pos) {
            while class_before(pos) == Some(k) {
                pos -= 1;
            }
        }
        pos
    }

    pub fn line_start(&self, pos: usize) -> usize {
        self.rope.line_to_char(self.line_col(pos).line)
    }

    pub fn line_end(&self, pos: usize) -> usize {
        let line = self.line_col(pos).line;
        self.rope.line_to_char(line) + self.line_len(line)
    }

    /// Home: first non-blank char of the line, or column 0 when already there.
    pub fn smart_home(&self, pos: usize) -> usize {
        let start = self.line_start(pos);
        let blanks = self
            .rope
            .chars_at(start)
            .take_while(|c| *c == ' ' || *c == '\t')
            .count();
        let first = start + blanks;
        if pos.min(self.len_chars()) == first {
            start
        } else {
            first
        }
    }

    /// Start of the line after the one containing `pos` (document end on the last line).
    pub fn next_line_start(&self, pos: usize) -> usize {
        let line = self.line_col(pos).line + 1;
        if line >= self.len_lines() {
            self.len_chars()
        } else {
            self.rope.line_to_char(line)
        }
    }

    /// Apply atomically: either every edit lands or the buffer is untouched.
    /// Returns the inverse transaction (for undo).
    pub fn apply(&mut self, tx: &Transaction) -> Result<Transaction> {
        let len = self.len_chars();
        // Edits are sorted and non-overlapping, so the last one has the largest end.
        if let Some(last) = tx.edits().last()
            && last.range.end > len
        {
            return Err(DomainError::OutOfBounds {
                offset: last.range.end,
                len,
            });
        }

        let mut inverse = Vec::with_capacity(tx.edits().len());
        let (mut added, mut removed) = (0, 0);
        for e in tx.edits() {
            let start = e.range.start + added - removed;
            let old = self.rope.slice(e.range.clone()).to_string();
            inverse.push(Edit::replace(start..start + e.inserted_len(), old));
            added += e.inserted_len();
            removed += e.range.len();
        }

        // Back to front so earlier offsets stay valid.
        let oob = |_| DomainError::OutOfBounds { offset: len, len };
        for e in tx.edits().iter().rev() {
            self.rope.try_remove(e.range.clone()).map_err(oob)?;
            self.rope.try_insert(e.range.start, &e.text).map_err(oob)?;
        }
        Ok(Transaction::from_sorted(inverse))
    }
}

impl fmt::Display for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.rope.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(edits: Vec<Edit>) -> Transaction {
        Transaction::new(edits).unwrap()
    }

    #[test]
    fn apply_multi_edit_and_inverse_roundtrip() {
        let mut b = Buffer::from_text("hello world");
        let inv = b
            .apply(&tx(vec![
                Edit::replace(0..5, "goodbye"),
                Edit::insert(11, "!"),
            ]))
            .unwrap();
        assert_eq!(b.to_string(), "goodbye world!");
        b.apply(&inv).unwrap();
        assert_eq!(b.to_string(), "hello world");
    }

    #[test]
    fn apply_is_atomic_on_out_of_bounds() {
        let mut b = Buffer::from_text("abc");
        let err = b
            .apply(&tx(vec![Edit::insert(0, "x"), Edit::delete(2..9)]))
            .unwrap_err();
        assert_eq!(err, DomainError::OutOfBounds { offset: 9, len: 3 });
        assert_eq!(b.to_string(), "abc");
    }

    #[test]
    fn offsets_are_chars_not_bytes() {
        let mut b = Buffer::from_text("héllo🦀");
        assert_eq!(b.len_chars(), 6);
        b.apply(&tx(vec![Edit::delete(5..6)])).unwrap();
        assert_eq!(b.to_string(), "héllo");
        assert_eq!(b.slice(1..2).unwrap(), "é");
    }

    #[test]
    fn slice_errors() {
        let b = Buffer::from_text("abc");
        assert_eq!(
            b.slice(1..9),
            Err(DomainError::OutOfBounds { offset: 9, len: 3 })
        );
    }

    #[test]
    fn lines_follow_lsp_line_breaks() {
        let b = Buffer::from_text("a\r\nb\rc\nd\x0Ce\u{2028}f");
        assert_eq!(b.len_lines(), 4); // form feed and U+2028 are not line breaks
        assert_eq!(
            (0..4).map(|l| b.line_len(l)).collect::<Vec<_>>(),
            [1, 1, 1, 5]
        );
        assert_eq!(b.line_col(3), LineCol { line: 1, col: 0 });
        assert_eq!(b.line_col(99), LineCol { line: 3, col: 5 });
        assert_eq!(Buffer::from_text("x\n").len_lines(), 2);
        assert_eq!(Buffer::default().len_lines(), 1);
    }

    #[test]
    fn line_text_strips_line_breaks() {
        let b = Buffer::from_text("a\r\nbé\rc\n");
        let lines: Vec<String> = (0..5).map(|l| b.line_text(l)).collect();
        assert_eq!(lines, ["a", "bé", "c", "", ""]);
    }

    #[test]
    fn char_at_clamps() {
        let b = Buffer::from_text("ab\r\ncdef");
        assert_eq!(b.char_at(LineCol { line: 1, col: 2 }), 6);
        assert_eq!(b.char_at(LineCol { line: 0, col: 9 }), 2); // before \r\n, not inside it
        assert_eq!(b.char_at(LineCol { line: 9, col: 0 }), 4);
    }

    #[test]
    fn vertical_aims_for_goal_column() {
        let b = Buffer::from_text("abcdef\nxy\nabcdef");
        assert_eq!(b.vertical(5, 5, true), 9); // short line: clamp to its end
        assert_eq!(b.vertical(9, 5, true), 15); // goal restored on the long line
        assert_eq!(b.vertical(2, 2, false), 0);
        assert_eq!(b.vertical(12, 2, true), 16); // last line: document end
    }

    #[test]
    fn word_boundaries() {
        let b = Buffer::from_text("let foo_bar = a.b;  ");
        assert_eq!(b.next_word_end(0), 3);
        assert_eq!(b.next_word_end(3), 11); // underscore is a word char
        assert_eq!(b.next_word_end(11), 13); // punctuation run
        assert_eq!(b.next_word_end(17), 18);
        assert_eq!(b.next_word_end(18), 20); // trailing blanks reach the end
        assert_eq!(b.prev_word_start(11), 4);
        assert_eq!(b.prev_word_start(4), 0);
        assert_eq!(b.prev_word_start(0), 0);
        assert_eq!(Buffer::from_text("héllo wörld").next_word_end(0), 5); // Unicode letters
        assert_eq!(Buffer::from_text("cafe\u{301} x").next_word_end(0), 5); // combining mark stays in the word
        assert_eq!(Buffer::from_text("a-b").next_word_end(0), 1); // `-` separates, as in VS Code
    }

    #[test]
    fn graphemes_move_as_one_unit() {
        let family = "\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}"; // 5 chars, 1 grapheme
        let b = Buffer::from_text(&format!("a{family}e\u{301}\u{1F1EE}\u{1F1E9}\r\n"));
        let stops: Vec<usize> = std::iter::successors(Some(0), |&p| {
            (p < b.len_chars()).then(|| b.next_boundary(p))
        })
        .collect();
        assert_eq!(stops, [0, 1, 6, 8, 10, 12]);
        let back: Vec<usize> =
            std::iter::successors(Some(12), |&p| (p > 0).then(|| b.prev_boundary(p))).collect();
        assert_eq!(back, [12, 10, 8, 6, 1, 0]);
        assert_eq!(Buffer::default().next_boundary(0), 0);
        assert_eq!(Buffer::default().prev_boundary(0), 0);
    }

    #[test]
    fn graphemes_across_rope_chunks() {
        // Large enough for many rope chunks, with clusters straddling chunk edges.
        let text = "ab e\u{301}\u{1F44D}\u{1F3FD}\r\n\u{1F1EF}\u{1F1F5}".repeat(800);
        let b = Buffer::from_text(&text);
        let expected: Vec<usize> =
            unicode_segmentation::UnicodeSegmentation::grapheme_indices(text.as_str(), true)
                .map(|(byte, _)| text[..byte].chars().count())
                .chain([b.len_chars()])
                .collect();
        let forward: Vec<usize> = std::iter::successors(Some(0), |&p| {
            (p < b.len_chars()).then(|| b.next_boundary(p))
        })
        .collect();
        assert_eq!(forward, expected);
        let mut backward: Vec<usize> = std::iter::successors(Some(b.len_chars()), |&p| {
            (p > 0).then(|| b.prev_boundary(p))
        })
        .collect();
        backward.reverse();
        assert_eq!(backward, expected);
    }

    #[test]
    fn word_range_at_picks_the_run_under_the_click() {
        let b = Buffer::from_text("let foo_bar = a.b;\nx");
        assert_eq!(b.word_range_at(5), 4..11); // inside foo_bar
        assert_eq!(b.word_range_at(4), 4..11); // at its start
        assert_eq!(b.word_range_at(11), 11..12); // the space after it
        assert_eq!(b.word_range_at(18), 17..18); // line end: the char before (";")
        assert_eq!(b.word_range_at(19), 19..20); // next line
        assert_eq!(Buffer::from_text("").word_range_at(0), 0..0);
        assert_eq!(Buffer::from_text("\n\n").word_range_at(1), 1..1); // empty line
    }

    #[test]
    fn brackets_match_and_jump() {
        let b = Buffer::from_text("f(a[1], {b}) )");
        assert_eq!(b.matching_bracket(1), Some((1, 11))); // before "(": the one after
        assert_eq!(b.matching_bracket(2), Some((1, 11))); // after "(": the one before
        assert_eq!(b.matching_bracket(12), Some((1, 11))); // after ")"
        assert_eq!(b.matching_bracket(4), Some((3, 5))); // nested "[1]"
        assert_eq!(b.matching_bracket(14), None); // unmatched ")" at 13
        assert_eq!(b.matching_bracket(7), None); // between "," and " "
        assert_eq!(b.matching_bracket(99), None);
        // Jumps keep the side: before "(" to before ")", after it to after.
        assert_eq!(b.bracket_jump(1), Some(11));
        assert_eq!(b.bracket_jump(2), Some(12));
        assert_eq!(b.bracket_jump(12), Some(2));
        // Inside a block, not next to a bracket: its closing bracket.
        assert_eq!(b.bracket_jump(7), Some(11));
        assert_eq!(b.bracket_jump(0), None);
        assert_eq!(b.bracket_jump(99), None);
        // "{}": the jump toggles between after "{" and after "}".
        let e = Buffer::from_text("{}");
        assert_eq!(e.bracket_jump(1), Some(2));
        assert_eq!(e.bracket_jump(2), Some(1));
    }

    #[test]
    fn line_widths_in_one_pass() {
        let b = Buffer::from_text("ab\r\n\té\rx\n");
        assert_eq!(b.line_widths(4), [2, 5, 1, 0]);
        assert_eq!(b.line_widths(4).len(), b.len_lines());
        assert_eq!(Buffer::from_text("").line_widths(4), [0]);
    }

    #[test]
    fn line_chars_without_the_break() {
        let b = Buffer::from_text("ab\r\ncd\n");
        assert_eq!(b.line_chars(0).collect::<String>(), "ab");
        assert_eq!(b.line_chars(1).collect::<String>(), "cd");
        assert_eq!(b.line_chars(9).count(), 0);
    }

    #[test]
    fn indentation_in_cells() {
        let b = Buffer::from_text("a\n    b\n\t c\n   \n\n");
        assert_eq!(b.indent(0, 4), Some(0));
        assert_eq!(b.indent(1, 4), Some(4));
        assert_eq!(b.indent(2, 4), Some(5));
        assert_eq!(b.indent(3, 4), None, "blank");
        assert_eq!(b.indent(4, 4), None, "empty");
        assert_eq!(b.indent(99, 4), None);
    }

    #[test]
    fn bracket_depths_at_line_starts() {
        let b = Buffer::from_text("fn a() {\n    x[0];\n    {\n}\n}\n)\n");
        assert_eq!(b.line_bracket_depths(0, 0, 99), [0, 1, 1, 2, 1, 0, 0]);
        // Resuming from a known line gives the same tail.
        assert_eq!(b.line_bracket_depths(3, 2, 99), [2, 1, 0, 0]);
        assert_eq!(b.line_bracket_depths(2, 1, 3), [1]);
        assert!(b.line_bracket_depths(9, 0, 99).is_empty());
        assert!(b.line_bracket_depths(2, 0, 2).is_empty());
        // \r\n and a lone \r break lines as ropey counts them; multi-byte text is skipped.
        let b = Buffer::from_text("é{\r\n(\rß\n)}");
        assert_eq!(b.len_lines(), 4);
        assert_eq!(b.line_bracket_depths(0, 0, 9), [0, 1, 2, 2]);
        assert_eq!(b.line_bracket_depths(1, 1, 9), [1, 2, 2]);
        // Long text spans several rope chunks.
        let long = "{\n".repeat(5000);
        let b = Buffer::from_text(&long);
        let depths = b.line_bracket_depths(0, 0, 5001);
        assert_eq!(depths.len(), 5001);
        assert!(depths.iter().enumerate().all(|(i, &d)| d as usize == i));
    }

    #[test]
    fn enclosing_pairs_innermost_first() {
        let b = Buffer::from_text("f(a, [b + c], {d})");
        assert_eq!(b.enclosing_pair(7..8), Some((5, 11)), "[b + c]");
        assert_eq!(b.enclosing_pair(6..11), Some((5, 11)), "its whole content");
        assert_eq!(
            b.enclosing_pair(5..12),
            Some((1, 17)),
            "the pair itself: the (...) around"
        );
        assert_eq!(b.enclosing_pair(3..15), Some((1, 17)), "across pairs");
        assert_eq!(b.enclosing_pair(0..1), None);
    }

    #[test]
    fn word_at_skips_punctuation_and_space() {
        let b = Buffer::from_text("let foo_bar = a;");
        assert_eq!(b.word_at(5), Some(4..11));
        assert_eq!(b.word_at(11), None); // the space after it
        assert_eq!(b.word_at(15), None); // ";"
        assert_eq!(Buffer::from_text("").word_at(0), None);
    }

    #[test]
    fn home_end_and_line_starts() {
        let b = Buffer::from_text("x\n\t  foo\r\n");
        assert_eq!(b.smart_home(8), 5); // first non-blank
        assert_eq!(b.smart_home(5), 2); // already there: column 0
        assert_eq!(b.line_end(3), 8); // stops before \r\n
        assert_eq!(b.line_start(8), 2);
        assert_eq!(b.next_line_start(0), 2);
        assert_eq!(b.next_line_start(5), 10); // last line is the empty one after \r\n
        assert_eq!(b.next_line_start(10), 10);
    }

    #[test]
    fn boundaries_skip_crlf() {
        let b = Buffer::from_text("a\r\nb");
        assert_eq!(b.prev_boundary(3), 1);
        assert_eq!(b.next_boundary(1), 3);
        assert_eq!(b.prev_boundary(0), 0);
        assert_eq!(b.next_boundary(4), 4);
        assert_eq!(b.prev_boundary(99), 3);
    }
}
