use crate::{Buffer, DomainError, Result, Selection, Selections, Transaction};

/// One undoable step (command pattern: `forward` redoes, `inverse` undoes).
#[derive(Debug, Clone)]
struct Revision {
    forward: Transaction,
    inverse: Transaction,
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
}

impl Document {
    pub fn new(text: &str) -> Self {
        Self {
            buffer: Buffer::from_text(text),
            selections: Selections::single(Selection::cursor(0)),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn selections(&self) -> &Selections {
        &self.selections
    }

    pub fn set_selections(&mut self, selections: Selections) -> Result<()> {
        let (offset, len) = (selections.max_offset(), self.buffer.len_chars());
        if offset > len {
            return Err(DomainError::OutOfBounds { offset, len });
        }
        self.selections = selections;
        Ok(())
    }

    /// Apply an edit, move cursors through it, and record it for undo.
    // LIMIT: one revision per call, no coalescing of typed chars; group by time/word
    // when undo granularity matters in the UI (Fase 2).
    pub fn apply(&mut self, tx: Transaction) -> Result<()> {
        if tx.is_empty() {
            return Ok(());
        }
        let inverse = self.buffer.apply(&tx)?;
        let after = self.selections.map(&tx);
        let before = std::mem::replace(&mut self.selections, after.clone());
        self.undo.push(Revision {
            forward: tx,
            inverse,
            before,
            after,
        });
        self.redo.clear();
        Ok(())
    }

    /// Returns `false` when there is nothing to undo.
    pub fn undo(&mut self) -> Result<bool> {
        let Some(rev) = self.undo.last() else {
            return Ok(false);
        };
        self.buffer.apply(&rev.inverse)?;
        self.selections = rev.before.clone();
        self.redo.extend(self.undo.pop());
        Ok(true)
    }

    /// Returns `false` when there is nothing to redo.
    pub fn redo(&mut self) -> Result<bool> {
        let Some(rev) = self.redo.last() else {
            return Ok(false);
        };
        self.buffer.apply(&rev.forward)?;
        self.selections = rev.after.clone();
        self.undo.extend(self.redo.pop());
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Edit;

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
    fn set_selections_bounds_checked() {
        let mut d = Document::new("ab");
        assert_eq!(
            d.set_selections(Selections::single(Selection::cursor(5))),
            Err(DomainError::OutOfBounds { offset: 5, len: 2 })
        );
    }
}
