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
    line_ending: LineEnding,
    bom: bool,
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

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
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
    fn set_selections_bounds_checked() {
        let mut d = Document::new("ab");
        assert_eq!(
            d.set_selections(Selections::single(Selection::cursor(5))),
            Err(DomainError::OutOfBounds { offset: 5, len: 2 })
        );
    }
}
