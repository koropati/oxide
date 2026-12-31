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

/// Change End of Line Sequence: every line break becomes `ending`, as one undo
/// step, and new ones use it too.
// LIMIT: undoing brings the old breaks back but keeps the new sequence for
// lines typed afterwards; VS Code undoes both.
pub(crate) fn set_line_ending(
    doc: &mut Document,
    ending: verdigris_domain::LineEnding,
) -> Result<()> {
    let b = doc.buffer();
    let edits = (0..b.len_lines().saturating_sub(1))
        .filter_map(|line| {
            let br = content_end(b, line)..line_start(b, line + 1);
            let text = b.slice(br.clone()).ok()?;
            (text != ending.as_str()).then(|| Edit::replace(br, ending.as_str()))
        })
        .collect();
    doc.apply(Transaction::new(edits)?)?;
    doc.set_line_ending(ending);
    Ok(())
}

/// The indentation a file uses, as VS Code's `editor.detectIndentation`
/// guesses it from its first 10k lines: `(spaces, size)`; `None` when the
/// file has no indented lines.
pub fn detect_indentation(b: &Buffer) -> Option<(bool, usize)> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9]; // how often the indent grows by 1..=8 spaces
    let mut prev = 0usize;
    for line in 0..b.len_lines().min(10_000) {
        let text = b.line_text(line);
        if text.trim().is_empty() {
            continue;
        }
        let lead: String = text
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if lead.starts_with('\t') {
            tabs += 1;
        } else if !lead.is_empty() {
            spaces += 1;
        }
        let width = lead.chars().filter(|c| *c == ' ').count();
        if !lead.contains('\t') && width > prev && width - prev <= 8 {
            steps[width - prev] += 1;
        }
        if !lead.contains('\t') {
            prev = width;
        }
    }
    if tabs == 0 && spaces == 0 {
        return None;
    }
    if tabs > spaces {
        return Some((false, 4));
    }
    // The most common step; ties go to the smaller one (2 over 4 over 8).
    let size = (1..=8)
        .rev()
        .max_by_key(|&n| (steps[n], usize::MAX - n))
        .unwrap_or(4);
    Some((true, if steps[size] == 0 { 4 } else { size }))
}

/// Convert Indentation to Spaces / Tabs: every line's leading whitespace
/// re-written with the same width (`tab` cells per tab).
pub(crate) fn convert_indentation(doc: &mut Document, spaces: bool, tab: usize) -> Result<()> {
    let b = doc.buffer();
    let tab = tab.max(1);
    let edits = (0..b.len_lines())
        .filter_map(|line| {
            let text = b.line_text(line);
            let lead: Vec<char> = text
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let width: usize = lead.iter().map(|&c| if c == '\t' { tab } else { 1 }).sum();
            let new = if spaces {
                " ".repeat(width)
            } else {
                format!("{}{}", "\t".repeat(width / tab), " ".repeat(width % tab))
            };
            let old: String = lead.iter().collect();
            let start = line_start(b, line);
            (new != old).then(|| Edit::replace(start..start + lead.len(), new))
        })
        .collect();
    doc.apply(Transaction::new(edits)?)
}

/// After typing a closing bracket that is the first thing on its line: the
/// line takes its opener's indentation, as VS Code's decrease-indent rule.
pub(crate) fn outdent_closer(doc: &mut Document, typed: &str) -> Result<()> {
    if typed == ":" {
        return outdent_clause(doc);
    }
    if !matches!(typed, "}" | "]" | ")") {
        return Ok(());
    }
    let b = doc.buffer();
    let mut edits = Vec::new();
    for s in doc.selections().iter() {
        let Some(at) = s.head.checked_sub(1) else {
            continue;
        };
        let start = line_start(b, b.line_col(at).line);
        let before = b.slice(start..at)?;
        if before.is_empty() || !before.chars().all(|c| c == ' ' || c == '\t') {
            continue;
        }
        let Some((open, close)) = b.matching_bracket(s.head).filter(|&(_, c)| c == at) else {
            continue;
        };
        debug_assert_eq!(close, at);
        let opener_line = b.line_text(b.line_col(open).line);
        let indent: String = opener_line.chars().take(indent_of(&opener_line)).collect();
        if indent != before {
            edits.push(Edit::replace(start..at, indent));
        }
    }
    if edits.is_empty() {
        return Ok(());
    }
    doc.apply_grouped(Transaction::new(edits)?, UndoGroup::Typing)
}

/// After the `:` of an `else:`, `elif ...:`, `except ...:` or `finally:`
/// line still indented as its block: it moves out to the line that opened
/// the block, as VS Code's Python decrease-indent rule.
// LIMIT: for every language (the keywords with a trailing `:` are Python's).
fn outdent_clause(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let mut edits = Vec::new();
    for s in doc.selections().iter() {
        let line = b.line_col(s.head).line;
        let start = line_start(b, line);
        let text = b.line_text(line);
        let lead = text.trim();
        let keyword = lead.split(|c: char| !c.is_alphanumeric()).next();
        if !matches!(keyword, Some("else" | "elif" | "except" | "finally")) || !lead.ends_with(':')
        {
            continue;
        }
        let indent = indent_of(&text);
        // The nearest line above that is less indented opened the block.
        let Some(opener) = (0..line)
            .rev()
            .map(|l| b.line_text(l))
            .filter(|t| !t.trim().is_empty())
            .find(|t| indent_of(t) < indent)
        else {
            continue;
        };
        let target: String = opener.chars().take(indent_of(&opener)).collect();
        edits.push(Edit::replace(start..start + indent, target));
    }
    if edits.is_empty() {
        return Ok(());
    }
    doc.apply_grouped(Transaction::new(edits)?, UndoGroup::Typing)
}

/// Enter in the editor, as VS Code's indentation rules: the new line keeps
/// the current one's indentation, one `unit` deeper after an opening bracket
/// or a trailing `:`; between a bracket pair (`{|}`) the closer moves to its
/// own line and the cursor sits on an indented line between them.
// LIMIT: bracket, colon and comment rules for every language; VS Code reads
// each language's own indentation and onEnter rules (e.g. outdenting `else`).
pub(crate) fn enter(doc: &mut Document, unit: &str) -> Result<()> {
    let b = doc.buffer();
    let eol = doc.line_ending().as_str();
    let mut edits = Vec::new();
    let mut cursors = Vec::new();
    let mut shift: isize = 0;
    for s in doc.selections().iter() {
        let (start, end) = (s.start(), s.end());
        let line = b.line_col(start).line;
        let line_start = line_start(b, line);
        let text = b.line_text(line);
        let before: String = text.chars().take(start - line_start).collect();
        let indent: String = before
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let after_line = b.line_col(end).line;
        let after: String = b
            .line_text(after_line)
            .chars()
            .skip(end - self::line_start(b, after_line))
            .collect();
        let last = before.trim_end().chars().last();
        let next = after.trim_start().chars().next();
        let opens = matches!(last, Some('{' | '[' | '(' | ':'));
        let pair = matches!(
            (last, next),
            (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
        );
        // Comments go on, as VS Code's onEnter rules: `///` and `//!` doc
        // comments, and ` * ` lines in a `/** */` block.
        let lead = before.trim_start();
        let comment = if lead.starts_with("///") || lead.starts_with("//!") {
            Some(format!("{indent}{} ", &lead[..3]))
        } else if lead.starts_with("/**") && !lead.contains("*/") {
            Some(format!("{indent} * "))
        } else if (lead == "*" || lead.starts_with("* ")) && !lead.contains("*/") {
            Some(format!("{indent}* "))
        } else {
            None
        };
        // `/**|*/`: the closer goes on its own line under the new ` * ` one.
        let closes_doc = comment.is_some() && after.trim_start().starts_with("*/");
        let inner = match &comment {
            Some(prefix) => prefix.clone(),
            None if opens => format!("{indent}{unit}"),
            None => indent.clone(),
        };
        let insert = if closes_doc {
            format!("{eol}{inner}{eol}{indent} ")
        } else if pair && comment.is_none() {
            format!("{eol}{inner}{eol}{indent}")
        } else {
            format!("{eol}{inner}")
        };
        // The spaces before that closer go, so it lines up.
        let end = if closes_doc {
            end + after
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .count()
        } else {
            end
        };
        let cursor =
            start as isize + shift + (eol.chars().count() + inner.chars().count()) as isize;
        cursors.push(Selection::cursor(cursor.max(0) as usize));
        shift += insert.chars().count() as isize - (end - start) as isize;
        edits.push(Edit::replace(start..end, insert));
    }
    doc.apply_selecting(Transaction::new(edits)?, None, Selections::new(cursors)?)
}

/// Indent Line (Ctrl+]): `unit` at the start of every selected line, with or
/// without a selection (Tab with an empty selection inserts spaces instead).
pub(crate) fn indent_lines(doc: &mut Document, unit: &str) -> Result<()> {
    let b = doc.buffer();
    let edits = line_blocks(doc)
        .into_iter()
        .flat_map(|(f, l)| f..=l)
        .filter(|&l| b.line_len(l) > 0)
        .map(|l| Edit::insert(line_start(b, l), unit))
        .collect();
    doc.apply(Transaction::new(edits)?)
}

/// Expand Selection (Shift+Alt+Right): each selection grows to the smallest
/// enclosing unit: the word, a string's contents then the string, a bracket
/// pair's contents then the pair, a syntax node from `nodes` (expression,
/// statement, item...), the line's text then the line, the document.
// LIMIT: no LSP selectionRange; tree-sitter nodes cover the supported languages.
pub(crate) fn expand_selection(doc: &mut Document, nodes: &[Range<usize>]) -> Result<()> {
    let b = doc.buffer();
    let sels: Vec<Selection> = doc
        .selections()
        .iter()
        .map(|s| {
            let r = grow(b, s.range(), nodes);
            Selection::new(r.start, r.end)
        })
        .collect();
    doc.set_selections(Selections::new(sels)?)
}

/// The smallest unit strictly around `r` (see `expand_selection`).
fn grow(b: &Buffer, r: Range<usize>, nodes: &[Range<usize>]) -> Range<usize> {
    let mut found: Vec<Range<usize>> = nodes.to_vec();
    let word = b
        .word_at(r.start)
        .or_else(|| r.start.checked_sub(1).and_then(|p| b.word_at(p)));
    found.extend(word);
    found.extend(quoted(b, &r));
    let mut probe = r.clone();
    for _ in 0..64 {
        let Some((o, c)) = b.enclosing_pair(probe.clone()) else {
            break;
        };
        found.push(o + 1..c);
        found.push(o..c + 1);
        if o < r.start || c + 1 > r.end {
            break;
        }
        probe = o..c + 1;
    }
    let (first, last) = (b.line_col(r.start).line, b.line_col(r.end).line);
    let text_start = line_start(b, first) + indent_of(&b.line_text(first));
    found.push(text_start..content_end(b, last));
    found.push(line_start(b, first)..b.next_line_start(content_end(b, last)));
    found.push(0..b.len_chars());
    found
        .into_iter()
        .filter(|c| c.start <= r.start && r.end <= c.end && *c != r)
        .min_by_key(|c| c.len())
        .unwrap_or(r)
}

/// The strings on `r`'s line around it: (contents, with quotes) per pair of
/// the same quote char, a backslash escaping the next char.
fn quoted(b: &Buffer, r: &Range<usize>) -> Vec<Range<usize>> {
    let line = b.line_col(r.start).line;
    if b.line_col(r.end).line != line {
        return Vec::new();
    }
    let start = line_start(b, line);
    let mut out = Vec::new();
    let mut open: Option<(char, usize)> = None;
    let mut escaped = false;
    for (i, c) in b.line_text(line).chars().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match (c, open) {
            ('\\', _) => escaped = true,
            ('"' | '\'' | '`', None) => open = Some((c, start + i)),
            (c, Some((q, at))) if c == q => {
                let end = start + i;
                if at < r.start + 1 && r.end <= end {
                    out.push(at + 1..end);
                    out.push(at..end + 1);
                }
                open = None;
            }
            _ => {}
        }
    }
    out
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

/// Add Cursor Above/Below: a cursor on the line above or below each cursor,
/// in the same column or at that line's end when it is shorter.
pub(crate) fn add_cursor_vertical(doc: &mut Document, down: bool) -> Result<()> {
    let b = doc.buffer();
    let mut all = doc.selections().as_slice().to_vec();
    for s in doc.selections().iter() {
        let lc = b.line_col(s.head);
        let line = if down {
            lc.line + 1
        } else {
            let Some(line) = lc.line.checked_sub(1) else {
                continue;
            };
            line
        };
        if line < b.len_lines() {
            let col = lc.col.min(b.line_len(line));
            all.push(Selection::cursor(b.char_at(LineCol { line, col })));
        }
    }
    doc.set_selections(Selections::new(all)?)
}

/// Ctrl+Enter / Ctrl+Shift+Enter: an empty line below or above each cursor's
/// line, indented like it, with the cursor on it.
pub(crate) fn insert_line(doc: &mut Document, below: bool) -> Result<()> {
    let b = doc.buffer();
    let eol = doc.line_ending().as_str();
    let mut lines: Vec<usize> = doc
        .selections()
        .iter()
        .map(|s| b.line_col(s.head).line)
        .collect();
    lines.dedup();
    let (mut edits, mut cursors, mut shift) = (Vec::new(), Vec::new(), 0);
    for l in lines {
        let text = b.line_text(l);
        let indent: String = text.chars().take(indent_of(&text)).collect();
        let (at, insert) = if below {
            (content_end(b, l), format!("{eol}{indent}"))
        } else {
            (line_start(b, l), format!("{indent}{eol}"))
        };
        let len = insert.chars().count();
        let cursor = if below { len } else { indent.chars().count() };
        cursors.push(Selection::cursor(at + shift + cursor));
        shift += len;
        edits.push(Edit::insert(at, insert));
    }
    doc.apply_selecting(Transaction::new(edits)?, None, Selections::new(cursors)?)
}

/// Shift+Alt+I: a cursor at the end of every line each selection covers (the
/// last at the selection's end).
pub(crate) fn cursors_at_line_ends(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let mut cursors = Vec::new();
    for s in doc.selections().iter() {
        let (first, last) = (b.line_col(s.start()), b.line_col(s.end()));
        for line in first.line..last.line {
            cursors.push(Selection::cursor(content_end(b, line)));
        }
        if last.line == first.line || last.col > 0 {
            cursors.push(Selection::cursor(s.end()));
        }
    }
    doc.set_selections(Selections::new(cursors)?)
}

/// Transform to Uppercase / Lowercase / Title Case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    /// The first letter of each word up; the rest as it is (as VS Code does).
    Title,
}

fn transform(text: &str, case: Case) -> String {
    match case {
        Case::Upper => text.to_uppercase(),
        Case::Lower => text.to_lowercase(),
        Case::Title => {
            let mut prev: Option<char> = None;
            let mut out = String::with_capacity(text.len());
            for c in text.chars() {
                let starts_word = prev.is_none_or(|p| !p.is_alphanumeric() && p != '\'');
                if starts_word && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                prev = Some(c);
            }
            out
        }
    }
}

/// Each selection's text (the word at an empty cursor) in `case`; selections
/// keep covering their text, cursors stay where they were in it.
pub(crate) fn transform_case(doc: &mut Document, case: Case) -> Result<()> {
    let b = doc.buffer();
    let mut ranges: Vec<Range<usize>> = doc
        .selections()
        .iter()
        .filter_map(|s| {
            if s.is_empty() {
                b.word_at(s.head)
            } else {
                Some(s.range())
            }
        })
        .collect();
    ranges.dedup();
    let mut edits = Vec::new();
    let mut changes: Vec<(Range<usize>, usize)> = Vec::new();
    for r in ranges {
        let new = transform(&b.slice(r.clone())?, case);
        changes.push((r.clone(), new.chars().count()));
        edits.push(Edit::replace(r, new));
    }
    // Where `p` lands: after earlier changes, and clamped inside its own.
    let map = |p: usize| {
        let mut delta: isize = 0;
        for (r, len) in &changes {
            if r.end <= p {
                delta += *len as isize - r.len() as isize;
            } else if r.start < p {
                return (r.start as isize + delta) as usize + (p - r.start).min(*len);
            }
        }
        (p as isize + delta) as usize
    };
    let after = doc
        .selections()
        .iter()
        .map(|s| Selection::new(map(s.anchor), map(s.head)))
        .collect();
    doc.apply_selecting(Transaction::new(edits)?, None, Selections::new(after)?)
}

/// Sort Lines Ascending/Descending: the selected lines, or the whole
/// document when nothing is selected, as VS Code does.
// LIMIT: plain string order; VS Code compares with the locale's collator.
pub(crate) fn sort_lines(doc: &mut Document, descending: bool) -> Result<()> {
    let b = doc.buffer();
    let eol = doc.line_ending().as_str();
    let blocks = if doc.selections().iter().all(Selection::is_empty) {
        // The empty line after a final line break stays last.
        let last = b.len_lines().saturating_sub(1);
        let last = if last > 0 && b.line_len(last) == 0 {
            last - 1
        } else {
            last
        };
        vec![(0, last)]
    } else {
        line_blocks(doc)
    };
    let edits = blocks
        .iter()
        .filter(|(f, l)| f < l)
        .map(|&(f, l)| {
            let mut lines: Vec<String> = (f..=l).map(|i| b.line_text(i)).collect();
            lines.sort();
            if descending {
                lines.reverse();
            }
            Edit::replace(line_start(b, f)..content_end(b, l), lines.join(eol))
        })
        .collect();
    apply_blocks(doc, &blocks, edits, |_, lc| lc)
}

/// Join Lines: each selection's lines become one, or a cursor's line joins the
/// next. Line breaks and the next line's indentation become one space (none
/// next to an empty side).
pub(crate) fn join_lines(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let last_line = b.len_lines().saturating_sub(1);
    let mut joins: Vec<usize> = Vec::new();
    for (f, l) in line_blocks(doc) {
        let l = if f == l { (f + 1).min(last_line) } else { l };
        joins.extend(f..l);
    }
    joins.dedup(); // blocks are sorted; one ending where the next starts shares a line
    let edits = joins
        .into_iter()
        .map(|i| {
            let next = b.line_text(i + 1);
            let indent = indent_of(&next);
            let range = content_end(b, i)..line_start(b, i + 1) + indent;
            let blank = b.line_len(i) == 0 || next.chars().count() == indent;
            Edit::replace(range, if blank { "" } else { " " })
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

    fn heads(d: &Document) -> Vec<usize> {
        d.selections().iter().map(|s| s.head).collect()
    }

    #[test]
    fn line_endings_and_indentation_conversions() {
        use verdigris_domain::LineEnding;
        let mut d = doc("a\r\nb\nc", &[(0, 0)]);
        execute(&mut d, Command::SetLineEnding(LineEnding::Lf)).unwrap();
        assert_eq!(text(&d), "a\nb\nc");
        assert_eq!(d.line_ending(), LineEnding::Lf);
        execute(&mut d, Command::SetLineEnding(LineEnding::CrLf)).unwrap();
        assert_eq!(text(&d), "a\r\nb\r\nc");
        d.undo().unwrap();
        assert_eq!(text(&d), "a\nb\nc", "one undo step");

        let mut d = doc("\tx\n  \ty\nz", &[(0, 0)]);
        execute(
            &mut d,
            Command::ConvertIndentation {
                spaces: true,
                tab: 4,
            },
        )
        .unwrap();
        assert_eq!(text(&d), "    x\n      y\nz");
        execute(
            &mut d,
            Command::ConvertIndentation {
                spaces: false,
                tab: 4,
            },
        )
        .unwrap();
        assert_eq!(text(&d), "\tx\n\t  y\nz");
    }

    #[test]
    fn indentation_is_detected_like_vs_code() {
        let detect = |t: &str| detect_indentation(&Buffer::from_text(t));
        assert_eq!(detect("a\n  b\n    c\n  d\n"), Some((true, 2)));
        assert_eq!(detect("a {\n    b\n        c\n}\n"), Some((true, 4)));
        assert_eq!(detect("a\n\tb\n\t\tc\n  d\n"), Some((false, 4)));
        assert_eq!(detect("a\nb\n"), None);
    }

    #[test]
    fn a_typed_closer_takes_its_openers_indentation() {
        let typed = |text: &str, at: usize, c: &str| {
            let mut d = doc(text, &[(at, at)]);
            execute(&mut d, Command::TypePlain(c.into())).unwrap();
            super::tests::text(&d)
        };
        assert_eq!(
            typed("fn a() {\n    x;\n    ", 20, "}"),
            "fn a() {\n    x;\n}"
        );
        assert_eq!(
            typed("  f(\n      ", 11, ")"),
            "  f(\n  )",
            "deeper opener lines too"
        );
        assert_eq!(
            typed("{\n  x }", 7, "}"),
            "{\n  x }}",
            "not first on its line: left alone"
        );
        assert_eq!(
            typed("x\n    ", 6, "}"),
            "x\n    }",
            "no opener: left alone"
        );
        // One undo takes back the closer and the outdent together.
        let mut d = doc("{\n    ", &[(6, 6)]);
        execute(&mut d, Command::TypePlain("}".into())).unwrap();
        d.undo().unwrap();
        assert_eq!(text(&d), "{\n    ");
    }

    #[test]
    fn else_and_friends_move_out_of_their_block() {
        let typed = |text: &str| {
            let mut d = Document::new(text);
            execute(&mut d, Command::SetCursor(text.chars().count())).unwrap();
            execute(&mut d, Command::Type(":".into())).unwrap();
            d.buffer().to_string()
        };
        assert_eq!(typed("if x:\n    y\n    else"), "if x:\n    y\nelse:");
        assert_eq!(
            typed("def f():\n    try:\n        g()\n        except ValueError"),
            "def f():\n    try:\n        g()\n    except ValueError:"
        );
        // Already out, or not a clause: left alone.
        assert_eq!(typed("if x:\n    y\nelse"), "if x:\n    y\nelse:");
        assert_eq!(typed("if x:\n    elsewhere"), "if x:\n    elsewhere:");
    }

    #[test]
    fn enter_continues_comments() {
        let enter_at = |text: &str, at: &str| {
            let mut d = Document::new(text);
            let pos = text.find(at).unwrap() + at.len();
            execute(&mut d, Command::SetCursor(pos)).unwrap();
            execute(&mut d, Command::Enter("    ".into())).unwrap();
            (d.buffer().to_string(), d.selections().as_slice()[0].head)
        };
        assert_eq!(enter_at("    /// Docs", "Docs").0, "    /// Docs\n    /// ");
        assert_eq!(enter_at("//! Crate", "Crate").0, "//! Crate\n//! ");
        assert_eq!(enter_at("/**", "/**").0, "/**\n * ");
        assert_eq!(enter_at(" * more", "more").0, " * more\n * ");
        let (text, head) = enter_at("/** */", "/**");
        assert_eq!(text, "/**\n * \n */");
        assert_eq!(head, "/**\n * ".chars().count(), "on the new * line");
        // Plain comments and closed blocks don't go on.
        assert_eq!(enter_at("// note", "note").0, "// note\n");
        assert_eq!(enter_at(" */", "*/").0, " */\n ");
    }

    #[test]
    fn enter_keeps_and_adds_indentation() {
        let enter = |text: &str, at: usize| {
            let mut d = doc(text, &[(at, at)]);
            execute(&mut d, Command::Enter("    ".into())).unwrap();
            (super::tests::text(&d), heads(&d)[0])
        };
        assert_eq!(
            enter("    x", 5),
            ("    x\n    ".into(), 10),
            "keeps the indentation"
        );
        assert_eq!(
            enter("fn a() {", 8),
            ("fn a() {\n    ".into(), 13),
            "deeper after an opening brace"
        );
        assert_eq!(
            enter("if x:", 5),
            ("if x:\n    ".into(), 10),
            "deeper after :"
        );
        assert_eq!(
            enter("  f({})", 5),
            ("  f({\n      \n  })".into(), 12),
            "between a pair: the closer on its own line"
        );
        assert_eq!(
            enter("ab", 1),
            ("a\nb".into(), 2),
            "in the middle of a word"
        );
        // A selection is replaced; several cursors each get their own line.
        let mut d = doc("  a\n  b", &[(2, 3), (7, 7)]);
        execute(&mut d, Command::Enter("  ".into())).unwrap();
        assert_eq!(text(&d), "  \n  \n  b\n  ");
        assert_eq!(heads(&d), [5, 12]);
        d.undo().unwrap();
        assert_eq!(text(&d), "  a\n  b", "one undo step");
    }

    #[test]
    fn indent_lines_with_or_without_a_selection() {
        let mut d = doc("a\n\nb", &[(1, 1)]);
        execute(&mut d, Command::IndentLines("  ".into())).unwrap();
        assert_eq!(text(&d), "  a\n\nb");
        assert_eq!(heads(&d), [3], "the cursor moves with its text");
        let mut d = doc("a\n\nb", &[(0, 4)]);
        execute(&mut d, Command::IndentLines("\t".into())).unwrap();
        assert_eq!(text(&d), "\ta\n\n\tb", "empty lines stay empty");
    }

    #[test]
    fn expand_selection_takes_syntax_nodes_too() {
        // `let x = a + b;` with the nodes `a + b` and the whole statement.
        let mut d = Document::new("fn f() {\n    let x = a + b;\n}\n");
        let at = |s: &str| d.buffer().to_string().find(s).unwrap();
        let (sum, stmt) = (at("a + b"), at("let"));
        let nodes = vec![sum..sum + 5, stmt..stmt + 14];
        execute(&mut d, Command::SetCursor(sum)).unwrap();
        let grow = |d: &mut Document| {
            execute(d, Command::ExpandSelection(nodes.clone())).unwrap();
            d.selections().as_slice()[0].range()
        };
        assert_eq!(grow(&mut d), sum..sum + 1, "the word a");
        assert_eq!(grow(&mut d), sum..sum + 5, "the expression");
        assert_eq!(grow(&mut d), stmt..stmt + 14, "the statement");
    }

    #[test]
    fn expand_selection_grows_by_units() {
        let text = "    let s = f(\"hello world\", [a, b]);\nnext";
        let mut d = doc(text, &[(22, 22)]); // in "world"
        let mut steps = Vec::new();
        for _ in 0..8 {
            execute(&mut d, Command::ExpandSelection(Vec::new())).unwrap();
            let r = d.selections().as_slice()[0].range();
            steps.push(d.buffer().slice(r).unwrap());
        }
        assert_eq!(
            steps,
            [
                "world",
                "hello world",
                "\"hello world\"",
                "\"hello world\", [a, b]",
                "(\"hello world\", [a, b])",
                "let s = f(\"hello world\", [a, b]);",
                "    let s = f(\"hello world\", [a, b]);\n",
                text,
            ]
        );
        // From inside brackets with no word at the cursor.
        let mut d = doc("[ a ]", &[(1, 1)]);
        execute(&mut d, Command::ExpandSelection(Vec::new())).unwrap();
        assert_eq!(d.selections().as_slice()[0].range(), 1..4);
    }

    #[test]
    fn add_cursor_above_and_below_keeps_the_column() {
        let mut d = doc("abcd\nab\nabcd", &[(3, 3)]);
        execute(&mut d, Command::AddCursorVertical { down: true }).unwrap();
        assert_eq!(heads(&d), [3, 7], "clamped to the shorter line's end");
        execute(&mut d, Command::AddCursorVertical { down: true }).unwrap();
        assert_eq!(heads(&d), [3, 7, 10]);
        execute(&mut d, Command::AddCursorVertical { down: true }).unwrap();
        assert_eq!(heads(&d), [3, 7, 10], "no line below the last");
        let mut d = doc("abcd\nabcd", &[(6, 6)]);
        execute(&mut d, Command::AddCursorVertical { down: false }).unwrap();
        assert_eq!(heads(&d), [1, 6]);
    }

    #[test]
    fn insert_line_below_and_above_keep_indentation() {
        let mut d = doc("  a\nb", &[(1, 1), (5, 5)]);
        execute(&mut d, Command::InsertLine { below: true }).unwrap();
        assert_eq!(text(&d), "  a\n  \nb\n");
        assert_eq!(heads(&d), [6, 9]);
        let mut d = doc("x\n\tfoo", &[(4, 4)]);
        execute(&mut d, Command::InsertLine { below: false }).unwrap();
        assert_eq!(text(&d), "x\n\t\n\tfoo");
        assert_eq!(heads(&d), [3]);
        d.undo().unwrap();
        assert_eq!(text(&d), "x\n\tfoo", "one undo step");
    }

    #[test]
    fn cursors_go_to_the_ends_of_selected_lines() {
        let mut d = doc("ab\ncd\nef", &[(1, 7)]);
        execute(&mut d, Command::CursorsAtLineEnds).unwrap();
        assert_eq!(heads(&d), [2, 5, 7]);
        let mut d = doc("ab\ncd\n", &[(0, 3)]); // ends at the start of line 2
        execute(&mut d, Command::CursorsAtLineEnds).unwrap();
        assert_eq!(heads(&d), [2]);
    }

    #[test]
    fn transform_case_of_selections_and_words() {
        let mut d = doc("hello wörld it's ok", &[(0, 5), (8, 8)]);
        execute(&mut d, Command::TransformCase(Case::Upper)).unwrap();
        assert_eq!(text(&d), "HELLO WÖRLD it's ok");
        assert_eq!(d.selections().as_slice()[0].range(), 0..5, "still selected");
        assert_eq!(heads(&d)[1], 8, "the cursor stays in its word");
        let mut d = doc("hello wörld it's ok", &[(0, 19)]);
        execute(&mut d, Command::TransformCase(Case::Title)).unwrap();
        assert_eq!(text(&d), "Hello Wörld It's Ok");
        execute(&mut d, Command::TransformCase(Case::Lower)).unwrap();
        assert_eq!(text(&d), "hello wörld it's ok");
        // A length change (ß -> SS) keeps later selections on their text.
        let mut d = doc("ß a", &[(0, 1), (2, 3)]);
        execute(&mut d, Command::TransformCase(Case::Upper)).unwrap();
        assert_eq!(text(&d), "SS A");
        let ranges: Vec<_> = d.selections().iter().map(|s| s.range()).collect();
        assert_eq!(ranges, [0..2, 3..4]);
    }

    #[test]
    fn sort_and_join_lines() {
        let mut d = doc("c\na\nb", &[(0, 0)]);
        execute(&mut d, Command::SortLines { descending: false }).unwrap();
        assert_eq!(text(&d), "a\nb\nc", "no selection: the whole document");
        let mut e = doc("c\na\n", &[(0, 0)]);
        execute(&mut e, Command::SortLines { descending: false }).unwrap();
        assert_eq!(text(&e), "a\nc\n", "the final line break stays at the end");
        execute(&mut d, Command::SortLines { descending: true }).unwrap();
        assert_eq!(text(&d), "c\nb\na");
        let mut d = doc("z\nc\na\nb", &[(2, 6)]); // lines 1..=2 only
        execute(&mut d, Command::SortLines { descending: false }).unwrap();
        assert_eq!(text(&d), "z\na\nc\nb");

        let mut d = doc("a\n    b\n\nc", &[(0, 0)]);
        execute(&mut d, Command::JoinLines).unwrap();
        assert_eq!(text(&d), "a b\n\nc", "indentation becomes one space");
        let mut d = doc("a\n\nc\nd", &[(0, 5)]);
        execute(&mut d, Command::JoinLines).unwrap();
        assert_eq!(text(&d), "ac\nd", "no space next to an empty line");
        let mut d = doc("only", &[(0, 0)]);
        execute(&mut d, Command::JoinLines).unwrap();
        assert_eq!(text(&d), "only");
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
