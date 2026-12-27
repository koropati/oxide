//! Open/save use cases and the filesystem port they need.

use std::io;
use std::path::{Path, PathBuf};

use oxide_domain::{Document, DomainError};

/// Port implemented by infrastructure (e.g. `oxide-fs`). Synchronous by design
/// (ADR-0002): presentation runs these off the UI thread.
pub trait FileSystem {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Replace the file so readers see either the old or the new contents, never a mix.
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()>;
}

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", .path.display())]
    Decode { path: PathBuf, source: DomainError },
}

pub fn open(fs: &impl FileSystem, path: &Path) -> Result<Document, FileError> {
    let bytes = fs.read(path).map_err(|source| FileError::Io {
        path: path.into(),
        source,
    })?;
    Document::from_bytes(&bytes).map_err(|source| FileError::Decode {
        path: path.into(),
        source,
    })
}

pub fn save(fs: &impl FileSystem, path: &Path, doc: &Document) -> Result<(), FileError> {
    fs.write_atomic(path, &doc.to_bytes())
        .map_err(|source| FileError::Io {
            path: path.into(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;
    use crate::{Command, execute};

    #[derive(Default)]
    struct MemFs(RefCell<HashMap<PathBuf, Vec<u8>>>);

    impl FileSystem for MemFs {
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.0
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }

        fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().insert(path.into(), contents.to_vec());
            Ok(())
        }
    }

    #[test]
    fn open_edit_save_preserves_bom_and_crlf() {
        let fs = MemFs::default();
        let path = Path::new("a.txt");
        fs.write_atomic(path, b"\xEF\xBB\xBFone\r\n").unwrap();

        let mut doc = open(&fs, path).unwrap();
        execute(&mut doc, Command::SetCursor(5)).unwrap();
        execute(&mut doc, Command::InsertText("two".into())).unwrap();
        execute(&mut doc, Command::InsertNewline).unwrap();
        save(&fs, path, &doc).unwrap();

        assert_eq!(fs.read(path).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\n");
    }

    #[test]
    fn errors_name_the_path() {
        let fs = MemFs::default();
        let err = open(&fs, Path::new("missing.rs")).unwrap_err();
        assert!(
            matches!(&err, FileError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
        );
        assert!(err.to_string().starts_with("missing.rs: "));

        fs.write_atomic(Path::new("bin.dat"), b"\xFF\xFE").unwrap();
        let err = open(&fs, Path::new("bin.dat")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "bin.dat: not valid UTF-8 (invalid byte at 0)"
        );
    }
}
