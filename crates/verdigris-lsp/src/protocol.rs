//! Wire details: message framing, file URIs, and position encodings.

use std::fmt::Write as _;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// A server can't make us allocate more than this for one message.
const MAX_MESSAGE: usize = 256 << 20;

/// Write one `Content-Length`-framed JSON-RPC message.
pub fn write_message(w: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

/// Read one message; `Ok(None)` at end of stream.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let len = len
        .filter(|&n| n <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::other("bad or missing Content-Length"))?;
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(io::Error::other)
}

pub fn path_to_uri(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !s.starts_with('/') {
        uri.push('/'); // Windows: file:///C:/...
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            uri.push(b as char);
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri
}

/// `None` for anything but a local `file:` URI.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut it = rest.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let s = String::from_utf8(bytes).ok()?;
    // "/C:/x" is a Windows drive path.
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if d.is_ascii_alphabetic() => s[1..].to_string(),
        _ => s,
    };
    Some(PathBuf::from(s))
}

/// What a position's `character` counts, as agreed in `initialize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    Utf8,
    /// The protocol default.
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    pub fn from_name(name: &str) -> Self {
        match name {
            "utf-8" => Self::Utf8,
            "utf-32" => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    fn units(self, c: char) -> usize {
        match self {
            Self::Utf8 => c.len_utf8(),
            Self::Utf16 => c.len_utf16(),
            Self::Utf32 => 1,
        }
    }

    /// Char column → protocol column.
    pub fn to_protocol(self, line: &str, col: usize) -> usize {
        line.chars().take(col).map(|c| self.units(c)).sum()
    }

    /// Protocol column → char column; past the end clamps, inside a char rounds down.
    pub fn from_protocol(self, line: &str, units: usize) -> usize {
        let mut seen = 0;
        for (i, c) in line.chars().enumerate() {
            seen += self.units(c);
            if seen > units {
                return i;
            }
        }
        line.chars().count()
    }
}

/// Lines split as LSP counts them: `\n`, `\r\n` and `\r` (same as the buffer).
pub fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (bytes, mut start, mut i) = (text.as_bytes(), 0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            b'\r' => {
                out.push(&text[start..i]);
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&text[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn framing_round_trip() {
        let mut buf = Vec::new();
        let a = json!({"jsonrpc": "2.0", "id": 1, "result": "é"});
        write_message(&mut buf, &a).unwrap();
        write_message(&mut buf, &json!({"method": "x"})).unwrap();
        let mut r = io::Cursor::new(buf);
        assert_eq!(read_message(&mut r).unwrap(), Some(a));
        assert_eq!(read_message(&mut r).unwrap(), Some(json!({"method": "x"})));
        assert_eq!(read_message(&mut r).unwrap(), None);
        let mut bad = io::Cursor::new(b"Content-Type: x\r\n\r\n{}".to_vec());
        assert!(read_message(&mut bad).is_err());
    }

    #[test]
    fn uris() {
        let p = Path::new("/home/me/my dir/ü#1.rs");
        let uri = path_to_uri(p);
        assert_eq!(uri, "file:///home/me/my%20dir/%C3%BC%231.rs");
        assert_eq!(uri_to_path(&uri).as_deref(), Some(p));
        assert_eq!(
            uri_to_path("file:///c%3A/x/a.rs"),
            Some(PathBuf::from("c:/x/a.rs"))
        );
        assert_eq!(uri_to_path("untitled:1"), None);
        assert_eq!(uri_to_path("file:///bad%zz"), None);
    }

    #[test]
    fn position_encodings() {
        let line = "a😀b"; // the emoji is 4 UTF-8 bytes, 2 UTF-16 units, 1 char
        assert_eq!(Encoding::Utf16.to_protocol(line, 2), 3);
        assert_eq!(Encoding::Utf8.to_protocol(line, 2), 5);
        assert_eq!(Encoding::Utf32.to_protocol(line, 2), 2);
        assert_eq!(Encoding::Utf16.from_protocol(line, 3), 2);
        assert_eq!(Encoding::Utf16.from_protocol(line, 2), 1); // inside the emoji
        assert_eq!(Encoding::Utf8.from_protocol(line, 99), 3);
        assert_eq!(Encoding::from_name("utf-32"), Encoding::Utf32);
        assert_eq!(Encoding::from_name("whatever"), Encoding::Utf16);
    }

    #[test]
    fn line_splitting() {
        assert_eq!(lines("a\nb\r\nc\rd"), ["a", "b", "c", "d"]);
        assert_eq!(lines("a\n"), ["a", ""]);
        assert_eq!(lines(""), [""]);
    }
}
