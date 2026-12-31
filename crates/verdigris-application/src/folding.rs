//! Code folding: by the regions a language server gives
//! (`Document::fold_regions`), else by indentation, as VS Code folds languages
//! without a folding provider: a line opens a region when the lines after it
//! are indented deeper; the region ends at the last of them (blank lines after
//! it stay out). Folded regions live in the document (`Document::folds`) and
//! follow edits.

use std::ops::Range;

use verdigris_domain::{Buffer, Document, LineCol, Result, Selection, Selections};

/// Tabs count as this many cells when comparing indentation.
const TAB: usize = 4;

fn content_end(b: &Buffer, line: usize) -> usize {
    b.char_at(LineCol { line, col: 0 }) + b.line_len(line)
}

/// Every region, as `(first line, last line)`, sorted.
pub fn regions(doc: &Document) -> Vec<(usize, usize)> {
    let lines = doc.buffer().len_lines();
    match doc.fold_regions() {
        Some(given) => given.iter().copied().filter(|r| r.1 < lines).collect(),
        None => indent_regions(doc.buffer()),
    }
}

/// The region opening at `line`, if it opens one.
pub fn region_at(doc: &Document, line: usize) -> Option<(usize, usize)> {
    let lines = doc.buffer().len_lines();
    match doc.fold_regions() {
        Some(given) => given
            .iter()
            .copied()
            .find(|&(first, last)| first == line && last < lines),
        None => indent_region_at(doc.buffer(), line),
    }
}

/// Whether `line` opens a region, without finding where it ends: cheap
/// enough to ask for every visible line (the gutter's chevrons).
pub fn opens_region(doc: &Document, line: usize) -> bool {
    let b = doc.buffer();
    match doc.fold_regions() {
        Some(given) => given
            .binary_search_by_key(&line, |&(first, _)| first)
            .is_ok_and(|i| given[i].1 < b.len_lines()),
        None => {
            let Some(indent) = b.indent(line, TAB) else {
                return false;
            };
            // The next line with text, within reach (a long blank run ends it).
            (line + 1..b.len_lines().min(line + 1000))
                .find_map(|l| b.indent(l, TAB))
                .is_some_and(|next| next > indent)
        }
    }
}

/// Every indentation region in one pass over the lines.
fn indent_regions(b: &Buffer) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    // Open regions: (first line, its indentation); and the last non-blank line.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut last = None;
    let mut prev: Option<(usize, usize)> = None;
    for line in 0..b.len_lines() {
        let Some(indent) = b.indent(line, TAB) else {
            continue;
        };
        while let Some(&(start, at)) = open.last() {
            if indent > at {
                break;
            }
            open.pop();
            if let Some(end) = last.filter(|&end| end > start) {
                out.push((start, end));
            }
        }
        // The previous line opens a region when this one is deeper.
        if let Some((p, at)) = prev
            && indent > at
        {
            open.push((p, at));
        }
        prev = Some((line, indent));
        last = Some(line);
    }
    if let Some(end) = last {
        out.extend(
            open.into_iter()
                .filter(|&(s, _)| end > s)
                .map(|(s, _)| (s, end)),
        );
    }
    out.sort_unstable();
    out
}

fn indent_region_at(b: &Buffer, line: usize) -> Option<(usize, usize)> {
    let indent = b.indent(line, TAB)?;
    let mut end = None;
    for l in line + 1..b.len_lines() {
        match b.indent(l, TAB) {
            Some(i) if i > indent => end = Some(l),
            Some(_) => break,
            None => {}
        }
    }
    end.map(|end| (line, end))
}

/// A region's fold: from the end of its first line's text to the end of its last's.
fn fold_of(b: &Buffer, (first, last): (usize, usize)) -> Range<usize> {
    content_end(b, first)..content_end(b, last)
}

/// The lines a fold hides: those after its first, through its last.
pub fn hidden_lines(b: &Buffer, fold: &Range<usize>) -> Range<usize> {
    b.line_col(fold.start).line + 1..b.line_col(fold.end).line + 1
}

/// Fold (Ctrl+Shift+[): at each cursor, the innermost region around its line
/// that isn't folded yet; cursors it hides move to its first line's end.
pub(crate) fn fold(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let mut folds = doc.folds().to_vec();
    for s in doc.selections().iter() {
        let line = b.line_col(s.head).line;
        let around = (0..=line)
            .rev()
            .filter_map(|l| region_at(doc, l))
            .filter(|&(first, last)| first <= line && line <= last)
            .map(|r| fold_of(b, r))
            .find(|f| !folds.contains(f));
        folds.extend(around);
    }
    set_and_place(doc, folds)
}

/// Unfold (Ctrl+Shift+]): the innermost fold at each cursor's line.
pub(crate) fn unfold(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let mut folds = doc.folds().to_vec();
    for s in doc.selections().iter() {
        let line = b.line_col(s.head).line;
        let inner = folds
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                let first = b.line_col(f.start).line;
                first == line || hidden_lines(b, f).contains(&line)
            })
            .max_by_key(|(_, f)| f.start)
            .map(|(i, _)| i);
        if let Some(i) = inner {
            folds.remove(i);
        }
    }
    doc.set_folds(folds);
    Ok(())
}

/// A click on the fold control of `line`: unfold what starts there, or fold
/// the region it opens.
pub(crate) fn toggle(doc: &mut Document, line: usize) -> Result<()> {
    let b = doc.buffer();
    let mut folds = doc.folds().to_vec();
    let before = folds.len();
    folds.retain(|f| b.line_col(f.start).line != line);
    if folds.len() == before
        && let Some(r) = region_at(doc, line)
    {
        folds.push(fold_of(b, r));
    }
    set_and_place(doc, folds)
}

/// Fold All.
pub(crate) fn fold_all(doc: &mut Document) -> Result<()> {
    let b = doc.buffer();
    let folds = regions(doc).into_iter().map(|r| fold_of(b, r)).collect();
    set_and_place(doc, folds)
}

/// Set the folds, then move cursors they hide to the end of the fold's
/// first line, as VS Code does.
fn set_and_place(doc: &mut Document, folds: Vec<Range<usize>>) -> Result<()> {
    doc.set_folds(folds);
    let place = |p: usize| {
        doc.folds()
            .iter()
            .filter(|f| f.start < p && p <= f.end)
            .map(|f| f.start)
            .min()
            .unwrap_or(p)
    };
    let sels: Vec<Selection> = doc
        .selections()
        .iter()
        .map(|s| Selection::new(place(s.anchor), place(s.head)))
        .collect();
    doc.set_selections(Selections::new(sels)?)
}

/// After anything else: a fold hiding a cursor opens (VS Code reveals the
/// cursor, as after Go to Line or a search; Up/Down jump over folds instead).
pub(crate) fn reveal_cursors(doc: &mut Document) {
    let hides = |f: &Range<usize>| {
        doc.selections()
            .iter()
            .any(|s| f.start < s.head && s.head <= f.end)
    };
    if doc.folds().iter().any(hides) {
        let kept = doc.folds().iter().filter(|f| !hides(f)).cloned().collect();
        doc.set_folds(kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, execute};

    const CODE: &str = "fn a() {\n    if x {\n        y;\n\n    }\n    z;\n}\n\nfn b() {}\n";

    #[test]
    fn up_and_down_jump_over_folds() {
        let mut d = Document::new(CODE);
        let line = |d: &Document| d.buffer().line_col(d.selections().as_slice()[0].head).line;
        execute(&mut d, Command::ToggleFold(1)).unwrap(); // hides line 2
        let at = d.buffer().char_at(LineCol { line: 1, col: 4 });
        execute(&mut d, Command::SetCursor(at)).unwrap();
        let down = || Command::Move {
            motion: crate::Motion::Down,
            extend: false,
        };
        let up = || Command::Move {
            motion: crate::Motion::Up,
            extend: false,
        };
        execute(&mut d, down()).unwrap();
        assert_eq!(line(&d), 3, "over the folded line");
        assert_eq!(d.folds().len(), 1, "the fold stays closed");
        execute(&mut d, up()).unwrap();
        assert_eq!(line(&d), 1, "back onto the fold's first line");
        // A fold at the end of the text: Down stays on its first line.
        let mut d = Document::new("a\n  b\n  c");
        execute(&mut d, Command::FoldAll).unwrap();
        execute(&mut d, Command::SetCursor(0)).unwrap();
        execute(&mut d, down()).unwrap();
        assert_eq!((line(&d), d.folds().len()), (0, 1));
    }

    #[test]
    fn regions_by_indentation() {
        let b = Buffer::from_text(CODE);
        assert_eq!(indent_regions(&b), [(0, 5), (1, 2)]);
        assert_eq!(indent_region_at(&b, 0), Some((0, 5)));
        assert_eq!(
            indent_region_at(&b, 1),
            Some((1, 2)),
            "its closing brace stays out"
        );
        assert_eq!(indent_region_at(&b, 2), None);
        let d = Document::new(CODE);
        let opening: Vec<usize> = (0..9).filter(|&l| opens_region(&d, l)).collect();
        assert_eq!(opening, [0, 1], "as indent_regions has them");
        assert_eq!(indent_region_at(&b, 8), None);
        assert!(indent_regions(&Buffer::from_text("")).is_empty());
        // Tabs and a region running to the end of the text.
        assert_eq!(
            indent_regions(&Buffer::from_text("a\n\tb\n\t\tc")),
            [(0, 2), (1, 2)]
        );
    }

    #[test]
    fn fold_unfold_toggle_and_reveal() {
        let one = |r: Range<usize>| vec![r];
        let mut d = Document::new(CODE);
        let hidden = |d: &Document| -> Vec<Range<usize>> {
            d.folds()
                .iter()
                .map(|f| hidden_lines(d.buffer(), f))
                .collect()
        };
        // Cursor on `y;`: the innermost region is `if x {`.
        let y = d.buffer().char_at(LineCol { line: 2, col: 9 });
        d.set_selections(Selections::single(Selection::cursor(y)))
            .unwrap();
        execute(&mut d, Command::Fold).unwrap();
        assert_eq!(hidden(&d), one(2..3));
        let if_end = content_end(d.buffer(), 1);
        assert_eq!(
            d.selections().as_slice()[0].head,
            if_end,
            "moved out of the fold"
        );
        // Again: the region around it.
        execute(&mut d, Command::Fold).unwrap();
        assert_eq!(hidden(&d), [1..6, 2..3]);
        execute(&mut d, Command::Unfold).unwrap();
        assert_eq!(hidden(&d), one(2..3), "the innermost at the cursor's line");
        execute(&mut d, Command::ToggleFold(1)).unwrap();
        assert!(hidden(&d).is_empty());
        execute(&mut d, Command::ToggleFold(1)).unwrap();
        assert_eq!(hidden(&d), one(2..3));
        // Going to a hidden line opens what hides it.
        execute(&mut d, Command::SetCursor(y)).unwrap();
        assert!(hidden(&d).is_empty());
        execute(&mut d, Command::FoldAll).unwrap();
        assert_eq!(hidden(&d), [1..6, 2..3]);
        assert_eq!(
            d.selections().as_slice()[0].head,
            content_end(d.buffer(), 0)
        );
        execute(&mut d, Command::UnfoldAll).unwrap();
        assert!(d.folds().is_empty());
    }
    #[test]
    fn a_language_servers_regions_win_over_indentation() {
        // A comment block indentation can't fold, and a region past the end.
        let hidden = |d: &Document| -> Vec<Range<usize>> {
            d.folds()
                .iter()
                .map(|f| hidden_lines(d.buffer(), f))
                .collect()
        };
        let mut d = Document::new("// a\n// b\n// c\nfn x() {\n    y;\n}\n");
        assert_eq!(region_at(&d, 0), None);
        let given = vec![(0, 2), (3, 4), (5, 99)];
        execute(&mut d, Command::SetFoldRegions(Some(given))).unwrap();
        assert_eq!(regions(&d), [(0, 2), (3, 4)], "the one past the end is out");
        assert_eq!(region_at(&d, 0), Some((0, 2)));
        execute(&mut d, Command::ToggleFold(0)).unwrap();
        assert_eq!(hidden(&d), vec![(1..3)]);
        execute(&mut d, Command::FoldAll).unwrap();
        assert_eq!(hidden(&d), [1..3, 4..5]);
        assert!(opens_region(&d, 0) && !opens_region(&d, 1) && opens_region(&d, 3));
        // Without them, indentation decides again.
        execute(&mut d, Command::SetFoldRegions(None)).unwrap();
        assert_eq!(regions(&d), [(3, 4)]);
    }
}
