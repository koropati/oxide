//! Oxide core domain. Pure logic: no IO, no UI, no async runtime.
//!
//! All offsets are **char indices** (Unicode scalar values), matching `ropey`.

mod buffer;
mod document;
mod edit;
mod selection;

pub use buffer::Buffer;
pub use document::Document;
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
}

pub type Result<T> = std::result::Result<T, DomainError>;
