use std::ops::Range;

use crate::{DomainError, Result};

/// Replace the chars in `range` with `text`. Insert = empty range, delete = empty text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Edit {
    pub fn replace(range: Range<usize>, text: impl Into<String>) -> Self {
        Self {
            range,
            text: text.into(),
        }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self::replace(at..at, text)
    }

    pub fn delete(range: Range<usize>) -> Self {
        Self::replace(range, String::new())
    }

    pub(crate) fn inserted_len(&self) -> usize {
        self.text.chars().count()
    }

    fn is_noop(&self) -> bool {
        self.range.start == self.range.end && self.text.is_empty()
    }
}

/// An atomic change: edits sorted by start, non-overlapping, all expressed in the
/// coordinates of the document *before* the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    edits: Vec<Edit>,
}

impl Transaction {
    pub fn new(mut edits: Vec<Edit>) -> Result<Self> {
        edits.retain(|e| !e.is_noop());
        // Stable sort: inserts at the same offset keep their given order.
        edits.sort_by_key(|e| e.range.start);
        let mut prev_end = 0;
        for e in &edits {
            if e.range.start > e.range.end {
                return Err(DomainError::InvalidRange {
                    start: e.range.start,
                    end: e.range.end,
                });
            }
            if e.range.start < prev_end {
                return Err(DomainError::OverlappingEdits(e.range.start));
            }
            prev_end = e.range.end;
        }
        Ok(Self { edits })
    }

    /// Caller guarantees the invariants of [`Transaction::new`].
    pub(crate) fn from_sorted(edits: Vec<Edit>) -> Self {
        Self { edits }
    }

    pub fn edits(&self) -> &[Edit] {
        &self.edits
    }

    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    /// Map an offset from before this transaction to after it.
    /// Text inserted exactly at `pos` lands before it; a `pos` inside a replaced
    /// range collapses to the end of the replacement.
    pub fn map(&self, pos: usize) -> usize {
        let (mut added, mut removed) = (0, 0);
        for e in &self.edits {
            if e.range.start > pos {
                break;
            }
            if e.range.end > pos {
                return e.range.start + added - removed + e.inserted_len();
            }
            added += e.inserted_len();
            removed += e.range.len();
        }
        pos + added - removed
    }

    /// [`Transaction::map`] for many offsets in one sorted sweep:
    /// O((n + edits) log n) instead of O(n * edits), which matters with 10k cursors.
    pub fn map_many(&self, positions: &mut [usize]) {
        let mut order: Vec<usize> = (0..positions.len()).collect();
        order.sort_unstable_by_key(|&i| positions[i]);
        let (mut next, mut added, mut removed) = (0, 0, 0);
        for i in order {
            let pos = positions[i];
            // Edits wholly before `pos` stay wholly before every larger offset too.
            while let Some(e) = self.edits.get(next).filter(|e| e.range.end <= pos) {
                added += e.inserted_len();
                removed += e.range.len();
                next += 1;
            }
            positions[i] = match self.edits.get(next) {
                Some(e) if e.range.start <= pos => {
                    e.range.start + added - removed + e.inserted_len()
                }
                _ => pos + added - removed,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_sorts_and_drops_noops() {
        let tx = Transaction::new(vec![
            Edit::insert(5, "b"),
            Edit::insert(1, ""),
            Edit::insert(2, "a"),
        ])
        .unwrap();
        assert_eq!(tx.edits(), &[Edit::insert(2, "a"), Edit::insert(5, "b")]);
    }

    #[test]
    fn new_rejects_overlap_and_inverted_range() {
        assert_eq!(
            Transaction::new(vec![Edit::delete(0..3), Edit::delete(2..4)]),
            Err(DomainError::OverlappingEdits(2))
        );
        #[allow(clippy::reversed_empty_ranges)]
        let inverted = Edit::delete(3..1);
        assert_eq!(
            Transaction::new(vec![inverted]),
            Err(DomainError::InvalidRange { start: 3, end: 1 })
        );
    }

    #[test]
    fn new_allows_touching_edits() {
        assert!(Transaction::new(vec![Edit::delete(0..1), Edit::delete(1..2)]).is_ok());
    }

    #[test]
    fn map_many_matches_map() {
        let txs = [
            vec![Edit::replace(1..3, "XYZ"), Edit::insert(5, "!")],
            vec![
                Edit::insert(0, "ab"),
                Edit::insert(0, "c"),
                Edit::delete(0..2),
                Edit::insert(4, ""),
            ],
            vec![
                Edit::delete(2..6),
                Edit::replace(6..6, "é🦀"),
                Edit::delete(8..10),
            ],
            vec![],
        ];
        for edits in txs {
            let tx = Transaction::new(edits).unwrap();
            // Every offset, shuffled and with duplicates, to exercise the sort.
            let mut many: Vec<usize> = (0..12).rev().chain([3, 7, 0, 11]).collect();
            let expected: Vec<usize> = many.iter().map(|&p| tx.map(p)).collect();
            tx.map_many(&mut many);
            assert_eq!(many, expected, "{tx:?}");
        }
    }

    #[test]
    fn map_offsets() {
        // "hello" -> replace 1..3 with "XYZ", insert "!" at 5
        let tx = Transaction::new(vec![Edit::replace(1..3, "XYZ"), Edit::insert(5, "!")]).unwrap();
        assert_eq!(tx.map(0), 0); // before everything
        assert_eq!(tx.map(2), 4); // inside replaced range -> end of replacement
        assert_eq!(tx.map(3), 4); // right after replaced range
        assert_eq!(tx.map(5), 7); // insert at pos lands before it
    }
}
