use crate::{Buffer, DomainError, Result, Selection, Selections, Transaction};

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// What "Enter" inserts. Existing line breaks are never rewritten, so files with
/// mixed endings round-trip byte for byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    /// Used for files that contain no line break yet.
    pub const NATIVE: Self = if cfg!(windows) { Self::CrLf } else { Self::Lf };

    /// The first line break decides (VS Code behaviour).
    pub fn detect(text: &str) -> Option<Self> {
        let i = text.find('\n')?;
        Some(if text[..i].ends_with('\r') {
            Self::CrLf
        } else {
            Self::Lf
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// Edits of the same kind that coalesce into one undo step while the user keeps
/// going without moving the cursor (VS Code behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoGroup {
    Typing,
    Deleting,
}

/// One undo step (command pattern): `(forward, inverse)` pairs in applied order.
#[derive(Debug, Clone)]
struct Revision {
    steps: Vec<(Transaction, Transaction)>,
    before: Selections,
    after: Selections,
}

/// Aggregate root: buffer + cursors + history, kept consistent together.
#[derive(Debug, Clone)]
pub struct Document {
    buffer: Buffer,
    selections: Selections,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
    line_ending: LineEnding,
    bom: bool,
    /// Group the last revision belongs to, while it can still absorb more edits.
    open_group: Option<UndoGroup>,
    /// Bumped by every text change (edit, undo, redo); compare to detect unsaved work.
    version: u64,
    /// Folded regions (code folding), sorted by start; see [`Document::folds`].
    folds: Vec<std::ops::Range<usize>>,
    /// Foldable regions from a language server; see [`Document::fold_regions`].
    fold_regions: Option<Vec<(usize, usize)>>,
}

impl Document {
    pub fn new(text: &str) -> Self {
        Self {
            buffer: Buffer::from_text(text),
            selections: Selections::single(Selection::cursor(0)),
            undo: Vec::new(),
            redo: Vec::new(),
            line_ending: LineEnding::detect(text).unwrap_or(LineEnding::NATIVE),
            bom: false,
            open_group: None,
            version: 0,
            folds: Vec::new(),
            fold_regions: None,
        }
    }

    /// Decode file contents: UTF-8, with or without BOM.
    // LIMIT: UTF-8 only; UTF-16/legacy encodings are rejected. Add encoding_rs when users hit it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (bom, body) = match bytes.strip_prefix(UTF8_BOM) {
            Some(body) => (true, body),
            None => (false, bytes),
        };
        let text = std::str::from_utf8(body).map_err(|e| DomainError::NotUtf8 {
            valid_up_to: e.valid_up_to() + if bom { UTF8_BOM.len() } else { 0 },
        })?;
        Ok(Self {
            bom,
            ..Self::new(text)
        })
    }

    /// Encode for saving; restores the BOM if the file had one.
    // LIMIT: builds the whole file in memory (2x file size peak); stream rope chunks
    // to the writer if 100 MB+ saves show up in memory benchmarks.
    pub fn to_bytes(&self) -> Vec<u8> {
        let text = self.buffer.to_string();
        if self.bom {
            [UTF8_BOM, text.as_bytes()].concat()
        } else {
            text.into_bytes()
        }
    }

    /// Changes whenever the text changes. Equal versions mean equal text; the
    /// reverse doesn't hold (undoing back to a saved state still reads as changed).
    // LIMIT: undo-to-saved still looks dirty; track the saved revision instead if users mind.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// What Enter inserts and saves use from now on (the text's own line
    /// breaks are changed by the edit that goes with it).
    pub fn set_line_ending(&mut self, ending: LineEnding) {
        self.line_ending = ending;
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn selections(&self) -> &Selections {
        &self.selections
    }

    /// Folded regions, as char ranges that follow every edit, undo and redo.
    /// Each runs from the end of its first line's text to the end of its last
    /// line's, so what it covers (the line breaks and lines after the first)
    /// is what is hidden. Sorted by start; nested folds may overlap.
    pub fn folds(&self) -> &[std::ops::Range<usize>] {
        &self.folds
    }

    /// The regions that can fold, as (first line, last line), when a language
    /// server gave them; `None` folds by indentation. Sorted, one per first line.
    // LIMIT: line numbers stay as given until the next answer (asked for on
    // every change); mapping them through edits would keep them exact meanwhile.
    pub fn fold_regions(&self) -> Option<&[(usize, usize)]> {
        self.fold_regions.as_deref()
    }

    /// Replace the provided regions; empty ones are dropped, and of those
    /// sharing a first line the outermost stays, as in VS Code.
    pub fn set_fold_regions(&mut self, regions: Option<Vec<(usize, usize)>>) {
        self.fold_regions = regions.map(|mut r| {
            r.retain(|&(first, last)| first < last);
            r.sort_by_key(|&(first, last)| (first, std::cmp::Reverse(last)));
            r.dedup_by_key(|&mut (first, _)| first);
            r
        });
    }

    /// Replace the folded regions; empty or out-of-bounds ones are dropped.
    pub fn set_folds(&mut self, mut folds: Vec<std::ops::Range<usize>>) {
        let len = self.buffer.len_chars();
        folds.retain(|r| r.start < r.end && r.end <= len);
        folds.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
        folds.dedup();
        self.folds = folds;
    }

    /// Move the folds through edits applied in order (the text already holds
    /// them all); one that shrinks to nothing goes.
    fn map_folds<'t>(&mut self, edits: impl IntoIterator<Item = &'t Transaction>) {
        if self.folds.is_empty() {
            return;
        }
        let mut points: Vec<usize> = self.folds.iter().flat_map(|r| [r.start, r.end]).collect();
        for tx in edits {
            tx.map_many(&mut points);
        }
        let folds = points
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[a, b]| a..b)
            .collect();
        self.set_folds(folds);
    }

    pub fn set_selections(&mut self, selections: Selections) -> Result<()> {
        let (offset, len) = (selections.max_offset(), self.buffer.len_chars());
        if offset > len {
            return Err(DomainError::OutOfBounds { offset, len });
        }
        self.selections = selections;
        self.open_group = None; // moving the cursor ends a typing run
        Ok(())
    }

    /// Apply an edit, move cursors through it, and record it as its own undo step.
    pub fn apply(&mut self, tx: Transaction) -> Result<()> {
        self.record(tx, None)
    }

    /// Like [`Document::apply`], but merges into the previous undo step when that
    /// step is the same `group` and nothing else happened in between.
    // LIMIT: a run only ends on cursor moves, other edits or undo/redo, not on word
    // boundaries or pauses; add those if one undo step feels too coarse.
    pub fn apply_grouped(&mut self, tx: Transaction, group: UndoGroup) -> Result<()> {
        self.record(tx, Some(group))
    }

    /// Like [`Document::apply`], but the cursors end up at `after` (offsets in the
    /// edited text) instead of where the edit pushes them: moved or copied lines
    /// take their cursors along. `group` works as in [`Document::apply_grouped`].
    /// Nothing changes if `after` is out of bounds.
    pub fn apply_selecting(
        &mut self,
        tx: Transaction,
        group: Option<UndoGroup>,
        after: Selections,
    ) -> Result<()> {
        self.record_selecting(tx, group, Some(after))
    }

    fn record(&mut self, tx: Transaction, group: Option<UndoGroup>) -> Result<()> {
        self.record_selecting(tx, group, None)
    }

    fn record_selecting(
        &mut self,
        tx: Transaction,
        group: Option<UndoGroup>,
        after: Option<Selections>,
    ) -> Result<()> {
        if tx.is_empty() {
            return match after {
                Some(after) => self.set_selections(after),
                None => Ok(()),
            };
        }
        let inverse = self.buffer.apply(&tx)?;
        self.map_folds([&tx]);
        let after = match after {
            Some(after) if after.max_offset() > self.buffer.len_chars() => {
                let (offset, len) = (after.max_offset(), self.buffer.len_chars());
                self.buffer.apply(&inverse)?;
                return Err(DomainError::OutOfBounds { offset, len });
            }
            Some(after) => after,
            None => self.selections.map(&tx),
        };
        let before = std::mem::replace(&mut self.selections, after.clone());
        match self.undo.last_mut() {
            Some(rev) if group.is_some() && group == self.open_group => {
                rev.steps.push((tx, inverse));
                rev.after = after;
            }
            _ => self.undo.push(Revision {
                steps: vec![(tx, inverse)],
                before,
                after,
            }),
        }
        self.redo.clear();
        self.open_group = group;
        self.version += 1;
        Ok(())
    }

    /// Returns `false` when there is nothing to undo.
    pub fn undo(&mut self) -> Result<bool> {
        let Some(rev) = self.undo.last() else {
            return Ok(false);
        };
        // Steps go onto a copy (cheap: ropes share structure) so a failure leaves
        // the document untouched.
        let mut buffer = self.buffer.clone();
        for (_, inverse) in rev.steps.iter().rev() {
            buffer.apply(inverse)?;
        }
        self.buffer = buffer;
        let steps: Vec<Transaction> = rev.steps.iter().rev().map(|(_, i)| i.clone()).collect();
        self.selections = rev.before.clone();
        self.map_folds(&steps);
        self.open_group = None;
        self.redo.extend(self.undo.pop());
        self.version += 1;
        Ok(true)
    }

    /// Returns `false` when there is nothing to redo.
    pub fn redo(&mut self) -> Result<bool> {
        let Some(rev) = self.redo.last() else {
            return Ok(false);
        };
        let mut buffer = self.buffer.clone();
        for (forward, _) in &rev.steps {
            buffer.apply(forward)?;
        }
        self.buffer = buffer;
        let steps: Vec<Transaction> = rev.steps.iter().map(|(f, _)| f.clone()).collect();
        self.selections = rev.after.clone();
        self.map_folds(&steps);
        self.open_group = None;
        self.undo.extend(self.redo.pop());
        self.version += 1;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Edit;

    #[test]
    fn fold_regions_are_sorted_one_per_line() {
        let mut d = Document::new("a\nb\nc\nd\n");
        assert_eq!(d.fold_regions(), None);
        d.set_fold_regions(Some(vec![(2, 3), (0, 1), (0, 3), (1, 1)]));
        assert_eq!(d.fold_regions(), Some(&[(0, 3), (2, 3)][..]));
        d.set_fold_regions(None);
        assert_eq!(d.fold_regions(), None);
    }

    #[test]
    fn folds_follow_edits_undo_and_redo() {
        let one = |r: std::ops::Range<usize>| vec![r];
        let mut d = Document::new("a {\n  b\n}\nc");
        d.set_folds(vec![3..7, 9..9, 99..120]);
        assert_eq!(
            d.folds(),
            one(3..7),
            "empty and out-of-bounds folds are dropped"
        );
        // Typing above moves it.
        d.apply(Transaction::new(vec![Edit::insert(0, "x")]).unwrap())
            .unwrap();
        assert_eq!(d.folds(), one(4..8));
        // Grouped typing at the document's end, undone in one step: the fold stays.
        d.set_folds(vec![4..8, 10..12]);
        d.set_selections(Selections::single(Selection::cursor(12)))
            .unwrap();
        for c in ["1", "2", "3"] {
            let at = d.buffer().len_chars();
            let tx = Transaction::new(vec![Edit::insert(at, c)]).unwrap();
            d.apply_grouped(tx, UndoGroup::Typing).unwrap();
        }
        assert_eq!(d.folds(), [4..8, 10..15]);
        d.undo().unwrap();
        assert_eq!(d.folds(), [4..8, 10..12]);
        d.redo().unwrap();
        assert_eq!(d.folds(), [4..8, 10..15]);
        // Deleting what a fold covers removes it.
        let all = d.buffer().len_chars();
        d.apply(Transaction::new(vec![Edit::delete(3..all)]).unwrap())
            .unwrap();
        assert!(d.folds().is_empty());
    }

    #[test]
    fn undo_redo_restores_text_and_cursors() {
        let mut d = Document::new("abc");
        d.set_selections(Selections::single(Selection::cursor(3)))
            .unwrap();
        d.apply(Transaction::new(vec![Edit::insert(3, "d")]).unwrap())
            .unwrap();
        assert_eq!(
            (d.buffer().to_string(), d.selections().as_slice()),
            ("abcd".into(), &[Selection::cursor(4)][..])
        );

        assert!(d.undo().unwrap());
        assert_eq!(
            (d.buffer().to_string(), d.selections().as_slice()),
            ("abc".into(), &[Selection::cursor(3)][..])
        );
        assert!(!d.undo().unwrap());

        assert!(d.redo().unwrap());
        assert_eq!(
            (d.buffer().to_string(), d.selections().as_slice()),
            ("abcd".into(), &[Selection::cursor(4)][..])
        );
        assert!(!d.redo().unwrap());
    }

    #[test]
    fn grouped_edits_undo_together_until_interrupted() {
        let mut d = Document::new("");
        let ins = |at, t: &str| Transaction::new(vec![Edit::insert(at, t)]).unwrap();
        for (i, c) in ["a", "b", "c"].into_iter().enumerate() {
            d.apply_grouped(ins(i, c), UndoGroup::Typing).unwrap();
        }
        d.set_selections(Selections::single(Selection::cursor(0)))
            .unwrap(); // interrupts
        d.apply_grouped(ins(0, "x"), UndoGroup::Typing).unwrap();
        d.apply_grouped(ins(1, "y"), UndoGroup::Typing).unwrap();
        d.apply_grouped(
            Transaction::new(vec![Edit::delete(1..2)]).unwrap(),
            UndoGroup::Deleting,
        )
        .unwrap();
        assert_eq!(d.buffer().to_string(), "xabc");

        assert!(d.undo().unwrap()); // the delete
        assert_eq!(d.buffer().to_string(), "xyabc");
        assert!(d.undo().unwrap()); // "xy"
        assert_eq!(
            (d.buffer().to_string(), d.selections().as_slice()),
            ("abc".into(), &[Selection::cursor(0)][..])
        );
        assert!(d.undo().unwrap()); // "abc"
        assert_eq!(d.buffer().to_string(), "");

        assert!(d.redo().unwrap());
        assert_eq!(
            (d.buffer().to_string(), d.selections().as_slice()),
            ("abc".into(), &[Selection::cursor(3)][..])
        );
        // Typing right after redo starts a new step instead of joining the redone one.
        d.apply_grouped(ins(3, "d"), UndoGroup::Typing).unwrap();
        d.undo().unwrap();
        assert_eq!(d.buffer().to_string(), "abc");
    }

    #[test]
    fn ungrouped_edit_breaks_the_run() {
        let mut d = Document::new("");
        d.apply_grouped(
            Transaction::new(vec![Edit::insert(0, "a")]).unwrap(),
            UndoGroup::Typing,
        )
        .unwrap();
        d.apply(Transaction::new(vec![Edit::insert(1, "PASTE")]).unwrap())
            .unwrap();
        d.apply_grouped(
            Transaction::new(vec![Edit::insert(6, "b")]).unwrap(),
            UndoGroup::Typing,
        )
        .unwrap();
        d.undo().unwrap();
        assert_eq!(d.buffer().to_string(), "aPASTE");
        d.undo().unwrap();
        assert_eq!(d.buffer().to_string(), "a");
    }

    #[test]
    fn version_tracks_text_changes_only() {
        let mut d = Document::new("a");
        assert_eq!(d.version(), 0);
        d.set_selections(Selections::single(Selection::cursor(1)))
            .unwrap();
        d.apply(Transaction::new(vec![]).unwrap()).unwrap(); // no-op edit
        assert_eq!(d.version(), 0);
        d.apply(Transaction::new(vec![Edit::insert(1, "b")]).unwrap())
            .unwrap();
        d.undo().unwrap();
        d.redo().unwrap();
        assert_eq!(d.version(), 3);
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut d = Document::new("");
        d.apply(Transaction::new(vec![Edit::insert(0, "a")]).unwrap())
            .unwrap();
        d.undo().unwrap();
        d.apply(Transaction::new(vec![Edit::insert(0, "b")]).unwrap())
            .unwrap();
        assert!(!d.redo().unwrap());
        assert_eq!(d.buffer().to_string(), "b");
    }

    #[test]
    fn empty_transaction_not_recorded() {
        let mut d = Document::new("x");
        d.apply(Transaction::new(vec![]).unwrap()).unwrap();
        assert!(!d.undo().unwrap());
    }

    #[test]
    fn line_ending_detection() {
        assert_eq!(LineEnding::detect("a\r\nb\n"), Some(LineEnding::CrLf));
        assert_eq!(LineEnding::detect("a\nb\r\n"), Some(LineEnding::Lf));
        assert_eq!(LineEnding::detect("no break"), None);
        assert_eq!(Document::new("x").line_ending(), LineEnding::NATIVE);
        assert_eq!(Document::new("x\r\n").line_ending(), LineEnding::CrLf);
    }

    #[test]
    fn bytes_roundtrip_keeps_bom_and_mixed_endings() {
        for raw in [&b"\xEF\xBB\xBFa\r\nb\nc"[..], b"plain\n", b""] {
            assert_eq!(Document::from_bytes(raw).unwrap().to_bytes(), raw);
        }
        assert_eq!(
            Document::from_bytes(b"\xEF\xBB\xBFhi")
                .unwrap()
                .buffer()
                .to_string(),
            "hi"
        );
    }

    #[test]
    fn invalid_utf8_reports_file_offset() {
        assert_eq!(
            Document::from_bytes(b"ab\xFF").unwrap_err(),
            DomainError::NotUtf8 { valid_up_to: 2 }
        );
        assert_eq!(
            Document::from_bytes(b"\xEF\xBB\xBFab\xFF").unwrap_err(),
            DomainError::NotUtf8 { valid_up_to: 5 }
        );
        // UTF-16 LE BOM is not UTF-8.
        assert!(Document::from_bytes(b"\xFF\xFEa\x00").is_err());
    }

    #[test]
    fn apply_selecting_places_cursors_and_undoes_in_one_step() {
        let mut d = Document::new("ab");
        let tx = || Transaction::new(vec![Edit::insert(0, "xy")]).unwrap();
        d.apply_selecting(tx(), None, Selections::single(Selection::new(0, 2)))
            .unwrap();
        assert_eq!(d.buffer().to_string(), "xyab");
        assert_eq!(d.selections().as_slice(), &[Selection::new(0, 2)]);
        d.undo().unwrap();
        d.redo().unwrap();
        assert_eq!(d.selections().as_slice(), &[Selection::new(0, 2)]);
        // Out of bounds afterwards: the text is left as it was.
        assert_eq!(
            d.apply_selecting(tx(), None, Selections::single(Selection::cursor(99))),
            Err(DomainError::OutOfBounds { offset: 99, len: 6 })
        );
        assert_eq!(d.buffer().to_string(), "xyab");
    }

    #[test]
    fn set_selections_bounds_checked() {
        let mut d = Document::new("ab");
        assert_eq!(
            d.set_selections(Selections::single(Selection::cursor(5))),
            Err(DomainError::OutOfBounds { offset: 5, len: 2 })
        );
    }
}
