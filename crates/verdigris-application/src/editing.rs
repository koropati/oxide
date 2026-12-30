//! VS Code's line and selection commands: move, copy and delete lines, indent,
//! toggle comments, bracket pairs, and adding occurrences to the selection.

use std::ops::Range;

use verdigris_domain::{
    Buffer, Document, Edit, LineCol, Result, Selection, Selections, Transaction, UndoGroup,
};

/// Brackets and quotes typed in pairs.
const PAIRS: [(char, char); 6] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];

/// Lines each selection covers as `(first, last)`, merging blocks that overlap
/// or touch. A selection that ends at column 0 of a later line doesn't cover it.
fn line_blocks(doc: &Document) -> Vec<(usize, usize)> {
    let b = doc.buffer();
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for s in doc.selections().iter() {
        let first = b.line_col(s.start()).line;
        let end = b.line_col(s.end());
        let last = if end.col == 0 && end.line > first {
            end.line - 1
        } else {
            end.line
        };
        match blocks.last_mut() {
            Some(prev) if first <= prev.1 + 1 => prev.1 = prev.1.max(last),
            _ => blocks.push((first, last)),
        }
    }
    blocks
}

fn line_start(b: &Buffer, line: usize) -> usize {
    b.char_at(LineCol { line, col: 0 })
}

/// Where line `line`'s text ends, before its line break.
fn content_end(b: &Buffer, line: usize) -> usize {
    line_start(b, line) + b.line_len(line)
}

/// Lines `first..=last` without their final line break.
fn lines_text(b: &Buffer, first: usize, last: usize, eol: &str) -> String {
    (first..=last)
        .map(|l| b.line_text(l))
        .collect::<Vec<_>>()
        .join(eol)
}

/// Apply `edits`; each selection then sits where `place` puts it, given the
/// index of its line block and each end's line/column before the edit.
fn apply_blocks(
    doc: &mut Document,
    blocks: &[(usize, usize)],
    edits: Vec<Edit>,
    place: impl Fn(usize, LineCol) -> LineCol,
) -> Result<()> {
    let tx = Transaction::new(edits)?;
    let mut after = doc.buffer().clone();
    after.apply(&tx)?;
    let b = doc.buffer();
    let at = |block, pos| {
        let lc = place(block, b.line_col(pos));
        if lc.line >= after.len_lines() {
            after.len_chars()
        } else {
            after.char_at(lc)
        }
    };
    let sels = doc.selections().iter().map(|s| {
        let first = b.line_col(s.start()).line;
        let block = blocks
            .iter()
            .position(|&(f, l)| (f..=l).contains(&first))
            .unwrap_or(0);
        Selection::new(at(block, s.anchor), at(block, s.head))
    });
    let sels = Selections::new(sels.collect())?;
    doc.apply_selecting(tx, None, sels)
}

/// Alt+Up/Down: swap the selected lines with the line above or below.
/// Nothing moves when a block is already at the document's edge.
// LIMIT: line breaks inside the moved region become the document's line ending.
pub(crate) fn move_lines(doc: &mut Document, down: bool) -> Result<()> {
    let b = doc.buffer();
    let eol = doc.line_ending().as_str();
    let blocks = line_blocks(doc);
    let at_edge = if down {
        blocks.last().is_some_and(|&(_, l)| l + 1 >= b.len_lines())
    } else {
        blocks.first().is_some_and(|&(f, _)| f == 0)
    };
    if at_edge {
        return Ok(());
    }
    let edits = blocks
        .iter()
        .map(|&(f, l)| {
            let block = lines_text(b, f, l, eol);
            if down {
                let next = b.line_text(l + 1);
                Edit::replace(
                    line_start(b, f)..content_end(b, l + 1),
                    format!("{next}{eol}{block}"),
                )
            } else {
                let prev = b.line_text(f - 1);
                Edit::replace(
                    line_start(b, f - 1)..content_end(b, l),
                    format!("{block}{eol}{prev}"),
                )
            }
        })
        .collect();
    apply_blocks(doc, &blocks, edits, |_, lc| LineCol {
        line: if down { lc.line + 1 } else { lc.line - 1 },
        col: lc.col,
    })
}

/// Shift+Alt+Up/Down: duplicate the selected lines above or below; the
/// cursors go to the copy below, or stay on the upper copy.
pub(crate) fn copy_lines(doc: &mut Document, down: bool) -> Result<()> {
    let b = doc.buffer();
    let eol = doc.line_ending().as_str();
    let blocks = line_blocks(doc);
    let edits = blocks
        .iter()
        .map(|&(f, l)| {
            let block = lines_text(b, f, l, eol);
            if down {
                Edit::insert(content_end(b, l), format!("{eol}{block}"))
            } else {
                Edit::insert(line_start(b, f), format!("{block}{eol}"))
            }
        })
        .collect();
    let size = |&(f, l): &(usize, usize)| l - f + 1;
    apply_blocks(doc, &blocks, edits, |i, lc| {
        let before: usize = blocks[..i].iter().map(size).sum();
        let own = if down { size(&blocks[i]) } else { 0 };
        LineCol {
            line: lc.line + before + own,
            col: lc.col,
        }
    })
}

/// Ctrl+Shift+K: delete the selected lines; each cursor lands on the line that
/// takes their place, in the same column.
pub(crate) fn delete_lines(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let blocks = line_blocks(doc);
    let edits = blocks
        .iter()
        .map(|&(f, l)| {
            let range = if l + 1 < b.len_lines() {
                line_start(b, f)..line_start(b, l + 1)
            } else if f > 0 {
                // The last line has no break of its own: take the one before it.
                content_end(b, f - 1)..b.len_chars()
            } else {
                0..b.len_chars()
            };
            Edit::delete(range)
        })
        .collect();
    let heads: Vec<usize> = doc.selections().iter().map(|s| s.head).collect();
    let head_col = |i: usize| {
        let (f, _) = blocks[i];
        heads
            .iter()
            .map(|&h| b.line_col(h))
            .find(|lc| lc.line >= f)
            .map_or(0, |lc| lc.col)
    };
    let cols: Vec<usize> = (0..blocks.len()).map(head_col).collect();
    apply_blocks(doc, &blocks, edits, |i, _| {
        let removed: usize = blocks[..i].iter().map(|&(f, l)| l - f + 1).sum();
        LineCol {
            line: blocks[i].0 - removed,
            col: cols[i],
        }
    })
}

/// Tab: with a selection over several lines, indent those lines by `unit`;
/// otherwise replace each selection with spaces to the next tab stop (or
/// `unit` itself when it isn't spaces).
pub(crate) fn tab(doc: &mut Document, unit: &str) -> Result<()> {
    let b = doc.buffer();
    let multi_line = doc
        .selections()
        .iter()
        .any(|s| b.line_col(s.start()).line != b.line_col(s.end()).line);
    if multi_line {
        let edits = line_blocks(doc)
            .into_iter()
            .flat_map(|(f, l)| f..=l)
            .filter(|&l| b.line_len(l) > 0)
            .map(|l| Edit::insert(line_start(b, l), unit))
            .collect();
        return doc.apply(Transaction::new(edits)?);
    }
    let width = unit.chars().count().max(1);
    let spaces = unit.chars().all(|c| c == ' ');
    let edits = doc
        .selections()
        .iter()
        .map(|s| {
            let text = if spaces {
                " ".repeat(width - b.line_col(s.start()).col % width)
            } else {
                unit.to_string()
            };
            Edit::replace(s.range(), text)
        })
        .collect();
    doc.apply_grouped(Transaction::new(edits)?, UndoGroup::Typing)
}

/// Shift+Tab: remove one level of indentation (a tab, or spaces back to the
/// previous multiple of `width`) from every selected line.
pub(crate) fn outdent(doc: &mut Document, width: usize) -> Result<()> {
    let b = doc.buffer();
    let width = width.max(1);
    let edits = line_blocks(doc)
        .into_iter()
        .flat_map(|(f, l)| f..=l)
        .filter_map(|l| {
            let text = b.line_text(l);
            let n = if text.starts_with('\t') {
                1
            } else {
                let spaces = text.chars().take_while(|c| *c == ' ').count();
                match spaces % width {
                    0 => spaces.min(width),
                    r => r,
                }
            };
            let start = line_start(b, l);
            (n > 0).then(|| Edit::delete(start..start + n))
        })
        .collect();
    doc.apply(Transaction::new(edits)?)
}

fn indent_of(text: &str) -> usize {
    text.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// Ctrl+/: comment the selected lines out with `line` (e.g. `//`), or back in
/// when every non-blank one already is. Languages without line comments wrap
/// the lines in `block` (e.g. `<!--`, `-->`) instead.
pub(crate) fn toggle_comment(
    doc: &mut Document,
    line: Option<&str>,
    block: Option<(&str, &str)>,
) -> Result<()> {
    match (line, block) {
        (Some(token), _) => toggle_line_comment(doc, token),
        (None, Some((open, close))) => toggle_block_comment(doc, open, close),
        (None, None) => Ok(()),
    }
}

fn toggle_line_comment(doc: &mut Document, token: &str) -> Result<()> {
    let b = doc.buffer();
    let mut edits = Vec::new();
    for (f, l) in line_blocks(doc) {
        let texts: Vec<(usize, String)> = (f..=l).map(|n| (n, b.line_text(n))).collect();
        let mut targets: Vec<&(usize, String)> =
            texts.iter().filter(|(_, t)| !t.trim().is_empty()).collect();
        if targets.is_empty() {
            targets = texts.iter().collect(); // only blank lines: comment them anyway
        }
        let commented = targets
            .iter()
            .all(|(_, t)| t.trim_start().starts_with(token));
        let indent = targets.iter().map(|(_, t)| indent_of(t)).min().unwrap_or(0);
        for (n, t) in targets {
            let start = line_start(b, *n);
            if commented {
                let at = start + indent_of(t);
                let rest = &t.trim_start()[token.len()..];
                let len = token.chars().count() + usize::from(rest.starts_with(' '));
                edits.push(Edit::delete(at..at + len));
            } else {
                edits.push(Edit::insert(start + indent, format!("{token} ")));
            }
        }
    }
    doc.apply(Transaction::new(edits)?)
}

fn toggle_block_comment(doc: &mut Document, open: &str, close: &str) -> Result<()> {
    let b = doc.buffer();
    let mut edits = Vec::new();
    for (f, l) in line_blocks(doc) {
        let first = b.line_text(f);
        let start = line_start(b, f) + indent_of(&first);
        let end = content_end(b, l);
        let text = b.slice(start..end)?;
        let inner = text
            .strip_prefix(open)
            .and_then(|t| t.trim_end().strip_suffix(close));
        if let Some(inner) = inner {
            let lead = usize::from(inner.starts_with(' '));
            let trail = usize::from(inner.len() > lead && inner.ends_with(' '));
            let open_len = open.chars().count() + lead;
            let close_at = start + text.trim_end().chars().count() - close.chars().count() - trail;
            edits.push(Edit::delete(start..start + open_len));
            edits.push(Edit::delete(close_at..end));
        } else {
            edits.push(Edit::insert(start, format!("{open} ")));
            edits.push(Edit::insert(end, format!(" {close}")));
        }
    }
    doc.apply(Transaction::new(edits)?)
}

/// Typing one char with VS Code's pairs: an opening bracket or quote also
/// inserts its closer (when followed by whitespace or a closer), wraps a
/// selection, and a closer typed before the same closer steps over it.
/// Returns `false` for text this doesn't handle, to be typed as is.
// LIMIT: steps over any matching closer, not only auto-inserted ones (VS Code's
// "auto" overtype); pairs aren't language-specific and ignore strings/comments.
pub(crate) fn type_paired(doc: &mut Document, text: &str) -> Result<bool> {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Ok(false);
    };
    let opener = PAIRS.iter().find(|(o, _)| *o == c).map(|&(_, close)| close);
    let is_closer = PAIRS.iter().any(|&(_, close)| close == c);
    if opener.is_none() && !is_closer {
        return Ok(false);
    }
    let b = doc.buffer();
    let char_at = |i: usize| b.slice(i..i + 1).ok().and_then(|s| s.chars().next());
    let mut edits = Vec::new();
    let mut sels = Vec::new();
    let mut delta: isize = 0;
    let shift = |pos: usize, delta: isize| pos.saturating_add_signed(delta);
    for s in doc.selections().iter() {
        let next = char_at(s.end());
        let prev = s.start().checked_sub(1).and_then(char_at);
        if s.is_empty() && is_closer && next == Some(c) {
            sels.push(Selection::cursor(shift(s.head + 1, delta)));
            continue;
        }
        let Some(close) = opener else {
            edits.push(Edit::replace(s.range(), c));
            sels.push(Selection::cursor(shift(s.start() + 1, delta)));
            delta += 1 - (s.end() - s.start()) as isize;
            continue;
        };
        if !s.is_empty() {
            let inner = b.slice(s.range())?;
            let len = inner.chars().count();
            edits.push(Edit::replace(s.range(), format!("{c}{inner}{close}")));
            let start = shift(s.start() + 1, delta);
            sels.push(if s.anchor <= s.head {
                Selection::new(start, start + len)
            } else {
                Selection::new(start + len, start)
            });
            delta += 2;
            continue;
        }
        let before_ok = next.is_none_or(|n| n.is_whitespace() || ";:.,=}])>".contains(n));
        let quote = c == close;
        let after_ok = !quote || prev.is_none_or(|p| p.is_whitespace() || "([{,=:;!".contains(p));
        let insert = if before_ok && after_ok {
            format!("{c}{close}")
        } else {
            c.to_string()
        };
        let added = insert.chars().count() as isize;
        edits.push(Edit::insert(s.head, insert));
        sels.push(Selection::cursor(shift(s.head + 1, delta)));
        delta += added;
    }
    doc.apply_selecting(
        Transaction::new(edits)?,
        Some(UndoGroup::Typing),
        Selections::new(sels)?,
    )?;
    Ok(true)
}

/// Backspace between an empty pair such as `(|)` deletes both halves.
pub(crate) fn pair_around(b: &Buffer, pos: usize) -> bool {
    pos > 0
        && b.slice(pos - 1..pos + 1).is_ok_and(|s| {
            let mut c = s.chars();
            matches!((c.next(), c.next()), (Some(o), Some(cl)) if PAIRS.contains(&(o, cl)))
        })
}

/// Remove spaces and tabs at the end of every line, as one undo step.
pub(crate) fn trim_trailing_whitespace(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let edits = (0..b.len_lines())
        .filter_map(|line| {
            let text = b.line_text(line);
            let kept = text.trim_end_matches([' ', '\t']).chars().count();
            let len = text.chars().count();
            let start = line_start(b, line);
            (kept < len).then(|| Edit::delete(start + kept..start + len))
        })
        .collect();
    doc.apply(Transaction::new(edits)?)
}

/// End a non-empty document with a line break, if it doesn't already.
pub(crate) fn insert_final_newline(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let len = b.len_chars();
    let ends_in_break = len > 0 && b.slice(len - 1..len)?.ends_with(['\n', '\r']);
    if len == 0 || ends_in_break {
        return Ok(());
    }
    let eol = doc.line_ending().as_str();
    // The cursors stay where they were, not after the new break.
    let after = doc.selections().clone();
    doc.apply_selecting(Transaction::new(vec![Edit::insert(len, eol)])?, None, after)
}

/// Char offset of the first `needle` at or after char `from`, wrapping around.
fn find_wrapping(text: &str, needle: &str, from: usize) -> Option<usize> {
    let from_byte = text.char_indices().nth(from).map_or(text.len(), |(i, _)| i);
    let byte = text[from_byte..]
        .find(needle)
        .map(|i| from_byte + i)
        .or_else(|| text.find(needle))?;
    Some(text[..byte].chars().count())
}

/// Ctrl+D: select the word at each cursor, or add the next occurrence of the
/// last selection's text (wrapping around the document).
// LIMIT: case-sensitive substring search over a copy of the text, like VS Code
// after a selection; VS Code also matches whole words when it started from a cursor.
pub(crate) fn add_next_occurrence(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    if doc.selections().iter().all(Selection::is_empty) {
        let words = doc.selections().iter().map(|s| {
            let w = b.word_range_at(s.head);
            Selection::new(w.start, w.end)
        });
        let words = Selections::new(words.collect())?;
        return doc.set_selections(words);
    }
    let Some(last) = doc.selections().as_slice().last().copied() else {
        return Ok(());
    };
    let needle = b.slice(last.range())?;
    if needle.is_empty() {
        return Ok(());
    }
    let text = b.to_string();
    let Some(start) = find_wrapping(&text, &needle, last.end()) else {
        return Ok(());
    };
    let found = start..start + needle.chars().count();
    if doc.selections().iter().any(|s| s.range() == found) {
        return Ok(()); // every occurrence is selected already
    }
    let mut all = doc.selections().as_slice().to_vec();
    all.push(Selection::new(found.start, found.end));
    doc.set_selections(Selections::new(all)?)
}

/// Ctrl+Shift+L: select every occurrence of the selection (or the word at the cursor).
pub(crate) fn select_all_occurrences(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let Some(last) = doc.selections().as_slice().last().copied() else {
        return Ok(());
    };
    let range = if last.is_empty() {
        b.word_range_at(last.head)
    } else {
        last.range()
    };
    let needle = b.slice(range)?;
    if needle.trim().is_empty() {
        return Ok(());
    }
    let found = char_matches(&b.to_string(), &needle);
    let sels = found.into_iter().map(|r| Selection::new(r.start, r.end));
    doc.set_selections(Selections::new(sels.collect())?)
}

/// Every non-overlapping `needle` in `text`, as char ranges.
fn char_matches(text: &str, needle: &str) -> Vec<Range<usize>> {
    let len = needle.chars().count();
    let (mut byte, mut ch) = (0, 0);
    text.match_indices(needle)
        .map(|(i, _)| {
            ch += text[byte..i].chars().count();
            byte = i;
            ch..ch + len
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, execute};

    fn doc(text: &str, sels: &[(usize, usize)]) -> Document {
        let mut d = Document::new(text);
        let sels = sels.iter().map(|&(a, h)| Selection::new(a, h)).collect();
        d.set_selections(Selections::new(sels).unwrap()).unwrap();
        d
    }

    fn text(d: &Document) -> String {
        d.buffer().to_string()
    }

    fn sels(d: &Document) -> Vec<(usize, usize)> {
        d.selections().iter().map(|s| (s.anchor, s.head)).collect()
    }

    #[test]
    fn move_lines_takes_the_cursor_and_stops_at_edges() {
        let mut d = doc("a\nbc\nd", &[(3, 3)]);
        execute(&mut d, Command::MoveLines { down: false }).unwrap();
        assert_eq!(text(&d), "bc\na\nd");
        assert_eq!(sels(&d), [(1, 1)]);
        execute(&mut d, Command::MoveLines { down: false }).unwrap(); // first line: no-op
        assert_eq!(text(&d), "bc\na\nd");
        execute(&mut d, Command::MoveLines { down: true }).unwrap();
        execute(&mut d, Command::MoveLines { down: true }).unwrap();
        assert_eq!(text(&d), "a\nd\nbc"); // past the last line, which had no break
        assert_eq!(sels(&d), [(5, 5)]);
        execute(&mut d, Command::Undo).unwrap();
        assert_eq!(text(&d), "a\nbc\nd");
    }

    #[test]
    fn move_lines_keeps_a_whole_line_selection() {
        // Lines 1-2 selected, ending at column 0 of line 3 (not part of it).
        let mut d = doc("0\n1\n2\n3\n", &[(2, 6)]);
        execute(&mut d, Command::MoveLines { down: false }).unwrap();
        assert_eq!(text(&d), "1\n2\n0\n3\n");
        assert_eq!(sels(&d), [(0, 4)]);
        execute(&mut d, Command::MoveLines { down: true }).unwrap();
        execute(&mut d, Command::MoveLines { down: true }).unwrap();
        assert_eq!(text(&d), "0\n3\n1\n2\n");
        assert_eq!(sels(&d), [(4, 8)]);
    }

    #[test]
    fn copy_lines_down_and_up_with_two_cursors() {
        let mut d = doc("ab\ncd\nef", &[(1, 1), (7, 7)]);
        execute(&mut d, Command::CopyLines { down: true }).unwrap();
        assert_eq!(text(&d), "ab\nab\ncd\nef\nef");
        assert_eq!(sels(&d), [(4, 4), (13, 13)]); // on the copies below
        let mut d = doc("ab\ncd", &[(4, 4)]);
        execute(&mut d, Command::CopyLines { down: false }).unwrap();
        assert_eq!(text(&d), "ab\ncd\ncd");
        assert_eq!(sels(&d), [(4, 4)]); // stays on the upper copy
    }

    #[test]
    fn delete_lines_including_the_last_one() {
        let mut d = doc("one\ntwo\nthree", &[(5, 5)]);
        execute(&mut d, Command::DeleteLines).unwrap();
        assert_eq!(text(&d), "one\nthree");
        assert_eq!(sels(&d), [(5, 5)]); // same column on the next line
        execute(&mut d, Command::DeleteLines).unwrap();
        assert_eq!(text(&d), "one");
        execute(&mut d, Command::DeleteLines).unwrap();
        assert_eq!(text(&d), "");
        let mut d = doc("a\nb\nc\nd", &[(0, 0), (4, 4)]);
        execute(&mut d, Command::DeleteLines).unwrap();
        assert_eq!(text(&d), "b\nd");
    }

    #[test]
    fn tab_inserts_to_the_next_stop_or_indents_lines() {
        let mut d = doc("ab", &[(1, 1)]);
        execute(&mut d, Command::Tab("    ".into())).unwrap();
        assert_eq!(text(&d), "a   b"); // to column 4
        let mut d = doc("a\n\nb\nc", &[(0, 5)]);
        execute(&mut d, Command::Tab("    ".into())).unwrap();
        assert_eq!(text(&d), "    a\n\n    b\nc"); // blank lines and line 3 (col 0) untouched
        execute(&mut d, Command::Outdent(4)).unwrap();
        assert_eq!(text(&d), "a\n\nb\nc");
        let mut d = doc("      x\n\ty", &[(0, 9)]);
        execute(&mut d, Command::Outdent(4)).unwrap();
        assert_eq!(text(&d), "    x\ny"); // back to the previous stop; one tab
    }

    #[test]
    fn line_comments_toggle_at_the_common_indent() {
        let mut d = doc("fn a() {\n    x;\n\n  y;\n}", &[(9, 20)]);
        let toggle = || Command::ToggleComment {
            line: Some("//".into()),
            block: None,
        };
        execute(&mut d, toggle()).unwrap();
        assert_eq!(text(&d), "fn a() {\n  //   x;\n\n  // y;\n}");
        execute(&mut d, toggle()).unwrap();
        assert_eq!(text(&d), "fn a() {\n    x;\n\n  y;\n}");
        // Mixed lines: comment all of them.
        let mut d = doc("// a\nb", &[(0, 6)]);
        execute(&mut d, toggle()).unwrap();
        assert_eq!(text(&d), "// // a\n// b");
    }

    #[test]
    fn block_comments_wrap_and_unwrap() {
        let mut d = doc("  <p>hi</p>", &[(4, 4)]);
        let toggle = || Command::ToggleComment {
            line: None,
            block: Some(("<!--".into(), "-->".into())),
        };
        execute(&mut d, toggle()).unwrap();
        assert_eq!(text(&d), "  <!-- <p>hi</p> -->");
        execute(&mut d, toggle()).unwrap();
        assert_eq!(text(&d), "  <p>hi</p>");
    }

    #[test]
    fn brackets_and_quotes_pair_up() {
        let ty = |d: &mut Document, t: &str| execute(d, Command::Type(t.into())).unwrap();
        let mut d = doc("", &[(0, 0)]);
        ty(&mut d, "f");
        ty(&mut d, "(");
        assert_eq!((text(&d), sels(&d)), ("f()".into(), vec![(2, 2)]));
        ty(&mut d, "\"");
        ty(&mut d, "x");
        ty(&mut d, "\"");
        ty(&mut d, ")");
        assert_eq!((text(&d), sels(&d)), ("f(\"x\")".into(), vec![(6, 6)]));
        execute(&mut d, Command::Undo).unwrap(); // the typing run is one step
        assert_eq!(text(&d), "");
        // Not before a word, and no quote pair after a word char or `&` (Rust lifetimes).
        let mut d = doc("x", &[(0, 0)]);
        ty(&mut d, "(");
        assert_eq!(text(&d), "(x");
        let mut d = doc("&", &[(1, 1)]);
        ty(&mut d, "'");
        assert_eq!(text(&d), "&'");
        // A selection gets wrapped and stays selected.
        let mut d = doc("a b", &[(2, 0)]);
        ty(&mut d, "[");
        assert_eq!((text(&d), sels(&d)), ("[a ]b".into(), vec![(3, 1)]));
    }

    #[test]
    fn save_cleanups_trim_and_end_with_a_newline() {
        let mut d = doc("a  \nb\t\n  \nc", &[(1, 1)]);
        execute(&mut d, Command::TrimTrailingWhitespace).unwrap();
        assert_eq!(text(&d), "a\nb\n\nc");
        assert_eq!(sels(&d), [(1, 1)]);
        execute(&mut d, Command::InsertFinalNewline).unwrap();
        assert_eq!(text(&d), "a\nb\n\nc\n");
        execute(&mut d, Command::InsertFinalNewline).unwrap();
        assert_eq!(text(&d), "a\nb\n\nc\n", "once");
        let mut empty = doc("", &[(0, 0)]);
        execute(&mut empty, Command::InsertFinalNewline).unwrap();
        assert_eq!(text(&empty), "", "an empty file stays empty");
        // Without pairs, `(` is just `(`.
        let mut d = doc("", &[(0, 0)]);
        execute(&mut d, Command::TypePlain("(".into())).unwrap();
        assert_eq!(text(&d), "(");
    }

    #[test]
    fn backspace_deletes_an_empty_pair() {
        let mut d = doc("()", &[(1, 1)]);
        execute(&mut d, Command::DeleteBackward).unwrap();
        assert_eq!(text(&d), "");
        let mut d = doc("(x)", &[(2, 2)]);
        execute(&mut d, Command::DeleteBackward).unwrap();
        assert_eq!(text(&d), "()");
    }

    #[test]
    fn ctrl_d_selects_the_word_then_adds_next_occurrences() {
        let mut d = doc("foo bar foo foo", &[(1, 1)]);
        execute(&mut d, Command::AddNextOccurrence).unwrap();
        assert_eq!(sels(&d), [(0, 3)]);
        execute(&mut d, Command::AddNextOccurrence).unwrap();
        execute(&mut d, Command::AddNextOccurrence).unwrap();
        assert_eq!(sels(&d), [(0, 3), (8, 11), (12, 15)]);
        execute(&mut d, Command::AddNextOccurrence).unwrap(); // all found: no-op
        assert_eq!(sels(&d).len(), 3);
        execute(&mut d, Command::Type("x".into())).unwrap();
        assert_eq!(text(&d), "x bar x x");
    }

    #[test]
    fn select_all_occurrences_of_the_word() {
        let mut d = doc("añb x añb", &[(1, 1)]);
        execute(&mut d, Command::SelectAllOccurrences).unwrap();
        assert_eq!(sels(&d), [(0, 3), (6, 9)]); // char offsets past a multi-byte char
    }
}
