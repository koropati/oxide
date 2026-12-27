//! Verdigris core domain. Pure logic: no IO, no UI, no async runtime.
//!
//! All offsets are **char indices** (Unicode scalar values), matching `ropey`.

mod buffer;
mod document;
mod edit;
mod selection;

pub use buffer::{Buffer, LineCol};
pub use document::{Document, LineEnding, UndoGroup};
pub use edit::{Edit, Transaction};
pub use selection::{Selection, Selections};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("offset {offset} out of bounds (len {len})")]
    OutOfBounds { offset: usize, len: usize },
    #[error("invalid range {start}..{end}")]
    InvalidRange { start: usize, end: usize },
    #[error("edits overlap at offset {0}")]
    OverlappingEdits(usize),
    #[error("selection set must not be empty")]
    EmptySelections,
    #[error("not valid UTF-8 (invalid byte at {valid_up_to})")]
    NotUtf8 { valid_up_to: usize },
}

pub type Result<T> = std::result::Result<T, DomainError>;
