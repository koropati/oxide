use std::fmt;
use std::ops::Range;

use ropey::Rope;

use crate::{DomainError, Edit, Result, Transaction};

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

    /// Previous cursor stop. Treats `\r\n` as one unit.
    // LIMIT: char-based, splits multi-codepoint graphemes (emoji ZWJ, combining marks);
    // switch to unicode-segmentation when the UI renders them (Fase 2).
    pub fn prev_boundary(&self, pos: usize) -> usize {
        let pos = pos.min(self.len_chars());
        if pos >= 2
            && self.rope.get_char(pos - 1) == Some('\n')
            && self.rope.get_char(pos - 2) == Some('\r')
        {
            pos - 2
        } else {
            pos.saturating_sub(1)
        }
    }

    /// Next cursor stop. Treats `\r\n` as one unit.
    pub fn next_boundary(&self, pos: usize) -> usize {
        let len = self.len_chars();
        if pos >= len {
            len
        } else if self.rope.get_char(pos) == Some('\r') && self.rope.get_char(pos + 1) == Some('\n')
        {
            pos + 2
        } else {
            pos + 1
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
    fn boundaries_skip_crlf() {
        let b = Buffer::from_text("a\r\nb");
        assert_eq!(b.prev_boundary(3), 1);
        assert_eq!(b.next_boundary(1), 3);
        assert_eq!(b.prev_boundary(0), 0);
        assert_eq!(b.next_boundary(4), 4);
        assert_eq!(b.prev_boundary(99), 3);
    }
}
