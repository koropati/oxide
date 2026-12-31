//! Line diffs against the version control copy: gutter markers (VS Code's
//! "dirty diff") and the inline diff view.

use std::ops::Range;

use verdigris_domain::Document;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineChangeKind {
    Added,
    Modified,
    /// Lines were removed just above `lines.start` (the range is empty).
    Deleted,
}

/// A run of changed lines, in the current document's line numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    pub kind: LineChangeKind,
    pub lines: Range<usize>,
}

/// Past this many differing lines the middle part is reported as one change.
const MAX_EDITS: usize = 1000;
/// Bigger documents get no markers: diffing copies the whole text.
// LIMIT: whole-text copy per edit; diff rope chunks directly if large files need markers.
const MAX_CHARS: usize = 4 << 20;

/// Changes of `doc` against `original` (the text a commit would contain).
pub fn quick_diff(doc: &Document, original: &str) -> Vec<LineChange> {
    if doc.buffer().len_chars() > MAX_CHARS {
        return Vec::new();
    }
    line_changes(original, &doc.buffer().to_string())
}

/// Matching (original, current) line pairs, ascending, over whole texts.
/// Myers on the part between the common prefix and suffix; when that part is
/// too different it gets no matches and becomes one change.
fn align<'t>(a: &[&'t str], b: &[&'t str]) -> Vec<(usize, usize)> {
    // Edits are usually local: strip the common ends so Myers only sees the middle.
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let middle = myers(am, bm).unwrap_or_default();
    (0..pre)
        .map(|i| (i, i))
        .chain(middle.into_iter().map(|(x, y)| (pre + x, pre + y)))
        .chain((0..suf).map(|k| (pre + am.len() + k, pre + bm.len() + k)))
        .collect()
}

/// Line-level diff, grouped into runs the way VS Code marks them:
/// only inserted lines = Added, only removed = Deleted, both = Modified.
pub fn line_changes(original: &str, current: &str) -> Vec<LineChange> {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = current.lines().collect();
    let mut out = Vec::new();
    let (mut ai, mut bi) = (0, 0);
    for (x, y) in align(&a, &b).into_iter().chain([(a.len(), b.len())]) {
        let kind = match (x - ai, y - bi) {
            (0, 0) => None,
            (_, 0) => Some(LineChangeKind::Deleted),
            (0, _) => Some(LineChangeKind::Added),
            _ => Some(LineChangeKind::Modified),
        };
        if let Some(kind) = kind {
            out.push(LineChange { kind, lines: bi..y });
        }
        (ai, bi) = (x + 1, y + 1);
    }
    out
}

/// `original` with only the changes of `current` that touch `selected`
/// (current line ranges) applied: what Stage Selected Ranges writes to the
/// index. A deletion counts as touching the lines around where it was.
/// Lines are compared without their line endings and copied with them.
pub fn with_changes_in(original: &str, current: &str, selected: &[Range<usize>]) -> String {
    mix(original, current, selected, false)
}

/// `current` with the changes that touch `selected` undone back to
/// `original`: Revert Selected Ranges.
pub fn with_changes_reverted(original: &str, current: &str, selected: &[Range<usize>]) -> String {
    mix(original, current, selected, true)
}

/// Each change from `original` to `current` taken from `current` when it
/// touches `selected`, else from `original`; `revert` swaps the two.
fn mix(original: &str, current: &str, selected: &[Range<usize>], revert: bool) -> String {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = current.lines().collect();
    let a_full: Vec<&str> = original.split_inclusive('\n').collect();
    let b_full: Vec<&str> = current.split_inclusive('\n').collect();
    let touches = |new: &Range<usize>| {
        let near = if new.is_empty() {
            new.start.saturating_sub(1)..new.start + 1
        } else {
            new.clone()
        };
        selected
            .iter()
            .any(|s| s.start < near.end && near.start < s.end.max(s.start + 1))
    };
    let mut out = String::with_capacity(original.len().max(current.len()));
    // A last line without its break gets one when lines follow it.
    let mut push = |line: &str| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
    };
    let (mut ai, mut bi) = (0, 0);
    for (x, y) in align(&a, &b).into_iter().chain([(a.len(), b.len())]) {
        let lines = if touches(&(bi..y)) != revert {
            &b_full[bi..y]
        } else {
            &a_full[ai..x]
        };
        lines.iter().for_each(|l| push(l));
        // Unchanged lines as the side being kept has them.
        let same = if revert { b_full.get(y) } else { a_full.get(x) };
        if let Some(same) = same {
            push(same);
        }
        (ai, bi) = (x + 1, y + 1);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Removed,
    Added,
}

/// One row of an inline diff; line numbers are 0-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
}

/// Inline (unified) diff: hunks of changed lines with `context` unchanged lines
/// around each; hunks closer than that are merged.
pub fn unified_diff(original: &str, current: &str, context: usize) -> Vec<Vec<DiffLine>> {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = current.lines().collect();
    let line = |kind, old: Option<usize>, new: Option<usize>| {
        let text = match (kind, old, new) {
            (DiffLineKind::Added, _, Some(j)) => b[j],
            (_, Some(i), _) => a[i],
            _ => "",
        };
        DiffLine {
            kind,
            old,
            new,
            text: text.to_string(),
        }
    };
    // Every row of the full diff, as (kind, old, new).
    let mut rows = Vec::new();
    let (mut ai, mut bi) = (0, 0);
    let end = (a.len(), b.len());
    for (x, y) in align(&a, &b).into_iter().chain([end]) {
        rows.extend((ai..x).map(|i| (DiffLineKind::Removed, Some(i), None)));
        rows.extend((bi..y).map(|j| (DiffLineKind::Added, None, Some(j))));
        if (x, y) != end {
            rows.push((DiffLineKind::Context, Some(x), Some(y)));
        }
        (ai, bi) = (x + 1, y + 1);
    }

    let mut hunks: Vec<Vec<DiffLine>> = Vec::new();
    // Row index range of the hunk being built.
    let mut current: Option<std::ops::Range<usize>> = None;
    let changed = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.0 != DiffLineKind::Context)
        .map(|(i, _)| i);
    for i in changed {
        let lo = i.saturating_sub(context);
        let hi = (i + context + 1).min(rows.len());
        current = match current {
            Some(r) if lo <= r.end => Some(r.start..hi.max(r.end)),
            Some(r) => {
                hunks.push(rows[r].iter().map(|&(k, o, n)| line(k, o, n)).collect());
                Some(lo..hi)
            }
            None => Some(lo..hi),
        };
    }
    if let Some(r) = current {
        hunks.push(rows[r].iter().map(|&(k, o, n)| line(k, o, n)).collect());
    }
    hunks
}

/// Matching line pairs (ascending) of a shortest edit script, or `None` when
/// more than `MAX_EDITS` edits are needed. Keeps one slice of the frontier per
/// step for the backtrack, so memory is O(D²).
fn myers(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let limit = (a.len() + b.len()).min(MAX_EDITS) as isize;
    let off = limit + 1;
    let mut v = vec![0isize; (2 * limit + 3) as usize];
    let at = |k: isize| (k + off) as usize;
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut done = false;
    for d in 0..=limit {
        trace.push(v[at(-d - 1)..=at(d + 1)].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else {
                v[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                (x, y) = (x + 1, y + 1);
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done {
        return None;
    }

    let mut matches = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let get = |k: isize| v[(k + d + 1) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            (x, y) = (x - 1, y - 1);
            matches.push((x as usize, y as usize));
        }
        (x, y) = (prev_x, prev_y);
    }
    matches.reverse();
    Some(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(r: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
        vec![r]
    }

    #[test]
    fn only_the_selected_changes_are_taken() {
        let original = "a\nb\nc\nd\ne\n";
        let current = "a\nB\nc\nd\nE\nf\n";
        let take = |sel: &[Range<usize>]| with_changes_in(original, current, sel);
        assert_eq!(take(&one(1..2)), "a\nB\nc\nd\ne\n", "the change at line 1");
        assert_eq!(take(&one(4..4)), "a\nb\nc\nd\nE\nf\n", "a cursor on line 4");
        assert_eq!(take(&one(0..6)), current);
        assert_eq!(take(&one(2..3)), original, "nothing changed there");
        // A deletion, picked by the line before or after it.
        assert_eq!(with_changes_in("a\nb\nc\n", "a\nc\n", &one(0..0)), "a\nc\n");
        assert_eq!(with_changes_in("a\nb\nc\n", "a\nc\n", &one(1..1)), "a\nc\n");
        // Line endings come from the side copied; a missing last break is added.
        assert_eq!(
            with_changes_in("a\r\nb\r\n", "a\r\nB\n", &one(1..1)),
            "a\r\nB\n"
        );
        assert_eq!(with_changes_in("a", "a\nb\n", &one(1..1)), "a\nb\n");
        assert_eq!(with_changes_in("", "x\n", &one(0..0)), "x\n");
    }

    #[test]
    fn only_the_selected_changes_are_reverted() {
        let original = "a\nb\nc\nd\ne\n";
        let current = "a\nB\nc\nd\nE\nf\n";
        let undo = |sel: &[Range<usize>]| with_changes_reverted(original, current, sel);
        assert_eq!(undo(&one(1..2)), "a\nb\nc\nd\nE\nf\n");
        assert_eq!(undo(&one(0..6)), original);
        assert_eq!(undo(&one(2..3)), current);
        assert_eq!(
            with_changes_reverted("a\nb\nc\n", "a\nc\n", &one(1..1)),
            "a\nb\nc\n"
        );
        assert_eq!(
            with_changes_reverted("a\n", "a\r\nX\r\n", &one(1..1)),
            "a\r\n"
        );
    }

    fn change(kind: LineChangeKind, lines: Range<usize>) -> LineChange {
        LineChange { kind, lines }
    }

    #[test]
    fn marks_added_modified_deleted() {
        use LineChangeKind::*;
        let original = "a\nb\nc\nd\ne\n";
        assert_eq!(line_changes(original, original), []);
        assert_eq!(
            line_changes(original, "a\nb\nNEW\nc\nd\ne\n"),
            [change(Added, 2..3)]
        );
        assert_eq!(
            line_changes(original, "a\nB\nc\nd\ne\n"),
            [change(Modified, 1..2)]
        );
        assert_eq!(line_changes(original, "a\nb\ne\n"), [change(Deleted, 2..2)]);
        // Several runs; CRLF compares equal to LF.
        assert_eq!(
            line_changes(original, "x\r\na\r\nc\r\nd\r\nE\r\nf\r\n"),
            [
                change(Added, 0..1),
                change(Deleted, 2..2),
                change(Modified, 4..6)
            ]
        );
        assert_eq!(line_changes("", "a\nb"), [change(Added, 0..2)]);
        assert_eq!(line_changes("a\nb", ""), [change(Deleted, 0..0)]);
    }

    #[test]
    fn unified_hunks_with_context() {
        use DiffLineKind::*;
        let original: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let current: String = (1..=20)
            .filter(|&i| i != 18)
            .map(|i| {
                if i == 3 {
                    "three\n".into()
                } else {
                    format!("{i}\n")
                }
            })
            .collect();
        let hunks = unified_diff(&original, &current, 2);
        assert_eq!(hunks.len(), 2); // far apart: not merged
        let rows: Vec<_> = hunks[0]
            .iter()
            .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (Context, Some(0), Some(0), "1"),
                (Context, Some(1), Some(1), "2"),
                (Removed, Some(2), None, "3"),
                (Added, None, Some(2), "three"),
                (Context, Some(3), Some(3), "4"),
                (Context, Some(4), Some(4), "5"),
            ]
        );
        assert_eq!(hunks[1][2].kind, Removed);
        assert_eq!(hunks[1][2].text, "18");
        assert_eq!(hunks[1].last().unwrap().old, Some(19));
        // Wide context merges both into one hunk; no changes gives none.
        assert_eq!(unified_diff(&original, &current, 10).len(), 1);
        assert!(unified_diff(&original, &original, 3).is_empty());
    }

    #[test]
    fn huge_rewrites_fall_back_to_one_change() {
        let original: String = (0..3000).map(|i| format!("{i}\n")).collect();
        let current: String = (0..3000).map(|i| format!("x{i}\n")).collect();
        assert_eq!(
            line_changes(&original, &current),
            [change(LineChangeKind::Modified, 0..3000)]
        );
    }

    #[test]
    fn myers_finds_a_shortest_script() {
        // Classic example: ABCABBA -> CBABAC has 5 edits, so 4 matches.
        let a: Vec<&str> = "ABCABBA".split("").filter(|s| !s.is_empty()).collect();
        let b: Vec<&str> = "CBABAC".split("").filter(|s| !s.is_empty()).collect();
        let m = myers(&a, &b).unwrap();
        assert_eq!(m.len(), 4);
        assert!(m.iter().all(|&(x, y)| a[x] == b[y]));
        assert!(m.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
    }
}
