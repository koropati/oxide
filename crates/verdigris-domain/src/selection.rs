use std::ops::Range;

use crate::{DomainError, Result, Transaction};

/// `anchor` is where the selection started, `head` is where the cursor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// Column that vertical movement aims for, so moving through a short line
    /// and back returns to the original column. Any other change clears it.
    pub goal: Option<usize>,
}

impl Selection {
    pub fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal: None,
        }
    }

    pub fn cursor(pos: usize) -> Self {
        Self::new(pos, pos)
    }

    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    fn is_forward(&self) -> bool {
        self.anchor <= self.head
    }
}

/// Multi-cursor set: never empty, sorted by start, no overlaps
/// (overlapping or touching-cursor selections are merged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selections {
    ranges: Vec<Selection>,
}

impl Selections {
    pub fn single(sel: Selection) -> Self {
        Self { ranges: vec![sel] }
    }

    pub fn new(ranges: Vec<Selection>) -> Result<Self> {
        if ranges.is_empty() {
            return Err(DomainError::EmptySelections);
        }
        Ok(Self {
            ranges: normalize(ranges),
        })
    }

    pub fn as_slice(&self) -> &[Selection] {
        &self.ranges
    }

    pub fn iter(&self) -> impl Iterator<Item = &Selection> {
        self.ranges.iter()
    }

    /// Largest offset touched, for bounds checks.
    pub fn max_offset(&self) -> usize {
        self.ranges.iter().map(Selection::end).max().unwrap_or(0)
    }

    pub fn map(&self, tx: &Transaction) -> Self {
        let mut points: Vec<usize> = self
            .ranges
            .iter()
            .flat_map(|s| [s.anchor, s.head])
            .collect();
        tx.map_many(&mut points);
        let mapped = points
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[anchor, head]| Selection::new(anchor, head))
            .collect();
        Self {
            ranges: normalize(mapped),
        }
    }
}

fn normalize(mut ranges: Vec<Selection>) -> Vec<Selection> {
    ranges.sort_by_key(Selection::start);
    let mut out: Vec<Selection> = Vec::with_capacity(ranges.len());
    for s in ranges {
        if let Some(last) = out.last_mut() {
            let touching = s.start() == last.end() && (s.is_empty() || last.is_empty());
            if s.start() < last.end() || touching {
                let (start, end) = (last.start(), last.end().max(s.end()));
                *last = if last.is_forward() {
                    Selection::new(start, end)
                } else {
                    Selection::new(end, start)
                };
                continue;
            }
        }
        out.push(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Edit;

    #[test]
    fn empty_set_rejected() {
        assert_eq!(Selections::new(vec![]), Err(DomainError::EmptySelections));
    }

    #[test]
    fn normalize_sorts_and_merges() {
        let s = Selections::new(vec![
            Selection::cursor(9),
            Selection::new(4, 1), // backward 1..4
            Selection::new(3, 6), // overlaps -> merged, keeps backward direction
            Selection::cursor(9), // duplicate cursor
            Selection::new(10, 12),
            Selection::new(12, 14), // touching non-empty selections stay separate
        ])
        .unwrap();
        assert_eq!(
            s.as_slice(),
            &[
                Selection::new(6, 1),
                Selection::cursor(9),
                Selection::new(10, 12),
                Selection::new(12, 14)
            ]
        );
    }

    #[test]
    fn map_through_transaction() {
        let s = Selections::new(vec![Selection::cursor(1), Selection::new(3, 5)]).unwrap();
        let tx = Transaction::new(vec![Edit::insert(1, "ab"), Edit::replace(3..5, "Z")]).unwrap();
        assert_eq!(
            s.map(&tx).as_slice(),
            &[Selection::cursor(3), Selection::cursor(6)]
        );
    }
}
