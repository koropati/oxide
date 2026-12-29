//! The integrated terminal (ADR-0008): the user's shell on an OS
//! pseudo-terminal (ConPTY on Windows), its output parsed as xterm by `vt100`.
//! Output is read on a thread and handed to the caller's callback; the caller
//! feeds it back into `Terminal::feed` on its own thread, so the screen state
//! has a single owner.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("terminal: {0}")]
    Pty(String),
    #[error("terminal: {0}")]
    Io(#[from] std::io::Error),
}

/// What the reader thread reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Output(Vec<u8>),
    /// The shell closed its side (it exited).
    Exited,
}

/// Lines kept above the screen (VS Code's default scrollback is 1000).
pub const SCROLLBACK: usize = 1000;

pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    parser: vt100::Parser,
    exited: bool,
    /// (anchor, head) as (row, column) boundaries on the visible screen.
    selection: Option<(Cell, Cell)>,
}

/// A (row, column) position on the visible screen.
pub type Cell = (u16, u16);

fn dims(rows: u16, cols: u16) -> (NonZeroU16, NonZeroU16) {
    (
        NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN),
        NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN),
    )
}

impl Terminal {
    /// Starts `shell`, or the user's login shell (`%COMSPEC%` on Windows), in
    /// `cwd`. `on_event` runs on a reader thread for each chunk of output;
    /// returning `false` stops reading.
    pub fn spawn(
        shell: Option<&Path>,
        cwd: &Path,
        rows: u16,
        cols: u16,
        mut on_event: impl FnMut(Event) -> bool + Send + 'static,
    ) -> Result<Self, Error> {
        let pair = native_pty_system().openpty(size(rows, cols)).map_err(pty)?;
        let mut cmd = match shell {
            Some(program) => CommandBuilder::new(program),
            None => CommandBuilder::new_default_prog(),
        };
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "verdigris");
        let child = pair.slave.spawn_command(cmd).map_err(pty)?;
        // The shell holds its own copy; ours would keep the reader from ever seeing EOF.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(pty)?;
        let writer = pair.master.take_writer().map_err(pty)?;
        std::thread::Builder::new()
            .name("terminal-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            on_event(Event::Exited);
                            break;
                        }
                        Ok(n) => {
                            if !on_event(Event::Output(buf[..n].to_vec())) {
                                break;
                            }
                        }
                    }
                }
            })?;
        let (r, c) = dims(rows, cols);
        Ok(Self {
            master: pair.master,
            writer,
            child,
            parser: vt100::Parser::new(r, c, SCROLLBACK),
            exited: false,
            selection: None,
        })
    }

    /// Output from the reader thread, applied to the screen.
    pub fn feed(&mut self, event: &Event) {
        match event {
            Event::Output(bytes) => self.parser.process(bytes),
            Event::Exited => self.exited = true,
        }
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    /// Keyboard input or a paste, to the shell.
    pub fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
        // Typing snaps the view back to the live screen and ends a selection, like VS Code.
        self.parser.screen_mut().set_scrollback(0);
        self.selection = None;
        self.writer.write_all(bytes)?;
        Ok(self.writer.flush()?)
    }

    /// Text pasted from the clipboard, bracketed when the program asked for it
    /// (so a shell doesn't run each pasted line as it arrives).
    pub fn paste(&mut self, text: &str) -> Result<(), Error> {
        if self.parser.screen().bracketed_paste() {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend(text.replace('\x1b', "").as_bytes());
            bytes.extend(b"\x1b[201~");
            self.write(&bytes)
        } else {
            self.write(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes())
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<(), Error> {
        let (r, c) = dims(rows, cols);
        if self.parser.screen().size() == (r, c) {
            return Ok(());
        }
        self.parser.screen_mut().set_size(r, c);
        self.master.resize(size(rows, cols)).map_err(pty)
    }

    pub fn size(&self) -> (u16, u16) {
        let (r, c) = self.parser.screen().size();
        (r.get(), c.get())
    }

    /// Scrolls the view into the scrollback by `lines` (positive = older).
    // LIMIT: a selection is in screen positions, so scrolling ends it; keep it in
    // scrollback rows if users select across a scroll.
    pub fn scroll(&mut self, lines: i32) {
        self.selection = None;
        let screen = self.parser.screen_mut();
        let to = (screen.scrollback() as i64 + i64::from(lines)).max(0) as usize;
        screen.set_scrollback(to);
    }

    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// The visible rows as runs of equally styled text; with `show_cursor`,
    /// the cursor cell is a run of its own with `style.cursor` set. Selected
    /// cells have `style.selected`.
    pub fn lines(&self, show_cursor: bool) -> Vec<Vec<Run>> {
        let cursor = self.cursor().filter(|_| show_cursor);
        lines(self.parser.screen(), cursor, self.selected())
    }

    /// Select from `anchor` to `head` (mouse press, then drag). Output that
    /// arrives meanwhile doesn't end it.
    // LIMIT: positions are on the screen, so text scrolled by new output moves
    // under the selection; VS Code anchors it to the buffer.
    pub fn select(&mut self, anchor: Cell, head: Cell) {
        self.selection = Some((anchor, head));
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// The selection as (start, end), start first; `None` when empty.
    pub fn selected(&self) -> Option<(Cell, Cell)> {
        let (a, h) = self.selection?;
        let (start, end) = if a <= h { (a, h) } else { (h, a) };
        (start != end).then_some((start, end))
    }

    /// The selected text, rows joined by line breaks (wrapped rows by none).
    pub fn selection_text(&self) -> Option<String> {
        let ((sr, sc), (er, ec)) = self.selected()?;
        Some(self.parser.screen().contents_between(sr, sc, er, ec))
    }

    /// Double-click: select the run of non-blank cells around `cell`.
    pub fn select_word(&mut self, (row, col): Cell) {
        let screen = self.parser.screen();
        let (_, cols) = screen.size();
        let blank = |c: u16| {
            screen
                .cell(row, c)
                .is_none_or(|cell| cell.contents().trim().is_empty())
        };
        if col >= cols.get() || blank(col) {
            self.selection = None;
            return;
        }
        let mut start = col;
        while start > 0 && !blank(start - 1) {
            start -= 1;
        }
        let mut end = col + 1;
        while end < cols.get() && !blank(end) {
            end += 1;
        }
        self.selection = Some(((row, start), (row, end)));
    }

    /// The cursor cell, unless hidden or scrolled out of view.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        let screen = self.parser.screen();
        (!screen.hide_cursor() && screen.scrollback() == 0 && !self.exited)
            .then(|| screen.cursor_position())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.child.kill();
        }
        let _ = self.child.try_wait();
    }
}

fn pty(e: impl std::fmt::Display) -> Error {
    Error::Pty(e.to_string())
}

fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// `name` found on `path` (a PATH-style list), as a shell would run it; on
/// Windows also `name.exe`, `.cmd` and `.bat` (npm installs `claude.cmd`).
pub fn find_program(name: &str, path: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(path?)
        .flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// A terminal color: the theme's default, one of the 256 palette entries, or RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for Color {
    fn from(c: vt100::Color) -> Self {
        match c {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(i) => Self::Indexed(i),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    /// The cell under the cursor.
    pub cursor: bool,
    /// Inside the mouse selection.
    pub selected: bool,
}

/// Text in one style, starting at column `col`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub col: u16,
    pub text: String,
    pub style: Style,
}

fn lines(
    screen: &vt100::Screen,
    cursor: Option<(u16, u16)>,
    selection: Option<(Cell, Cell)>,
) -> Vec<Vec<Run>> {
    let (rows, cols) = screen.size();
    (0..rows.get())
        .map(|row| {
            let mut runs: Vec<Run> = Vec::new();
            for col in 0..cols.get() {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let style = Style {
                    fg: cell.fgcolor().into(),
                    bg: cell.bgcolor().into(),
                    bold: cell.bold(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    inverse: cell.inverse(),
                    cursor: cursor == Some((row, col)),
                    selected: selection.is_some_and(|(s, e)| s <= (row, col) && (row, col) < e),
                };
                let text = match cell.contents() {
                    "" => " ",
                    t => t,
                };
                match runs.last_mut() {
                    Some(run) if run.style == style => run.text.push_str(text),
                    _ => runs.push(Run {
                        col,
                        text: text.to_string(),
                        style,
                    }),
                }
            }
            // Trailing default-styled blanks carry nothing.
            if let Some(last) = runs.last_mut()
                && last.style == Style::default()
            {
                last.text.truncate(last.text.trim_end_matches(' ').len());
                if last.text.is_empty() {
                    runs.pop();
                }
            }
            runs
        })
        .collect()
}

/// A key the terminal turns into bytes (independent of any UI toolkit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Text(String),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1..F12.
    F(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// The bytes an xterm sends for `key`; `app_cursor` is DECCKM (vim, less).
pub fn key_bytes(key: &Key, mods: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    // xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let csi = |letter: char| -> Vec<u8> {
        match (modifier, app_cursor) {
            (1, true) => format!("\x1bO{letter}").into_bytes(),
            (1, false) => format!("\x1b[{letter}").into_bytes(),
            (m, _) => format!("\x1b[1;{m}{letter}").into_bytes(),
        }
    };
    let tilde = |code: u8| -> Vec<u8> {
        match modifier {
            1 => format!("\x1b[{code}~").into_bytes(),
            m => format!("\x1b[{code};{m}~").into_bytes(),
        }
    };
    let alt = |mut bytes: Vec<u8>| {
        if mods.alt {
            bytes.insert(0, 0x1b);
        }
        bytes
    };
    Some(match key {
        Key::Text(text) if mods.ctrl => {
            let mut chars = text.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            let code = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 - b'a' + 1,
                '@' | ' ' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '-' | '/' | '7' => 0x1f,
                '?' | '8' => 0x7f,
                _ => return None,
            };
            alt(vec![code])
        }
        Key::Text(text) => alt(text.as_bytes().to_vec()),
        Key::Enter => alt(b"\r".to_vec()),
        Key::Backspace if mods.ctrl => alt(vec![0x08]),
        Key::Backspace => alt(vec![0x7f]),
        Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        Key::Tab => alt(b"\t".to_vec()),
        Key::Escape => alt(b"\x1b".to_vec()),
        Key::Up => csi('A'),
        Key::Down => csi('B'),
        Key::Right => csi('C'),
        Key::Left => csi('D'),
        Key::Home => csi('H'),
        Key::End => csi('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => {
            let letter = (b'P' + n - 1) as char;
            match modifier {
                1 => format!("\x1bO{letter}").into_bytes(),
                m => format!("\x1b[1;{m}{letter}").into_bytes(),
            }
        }
        Key::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(*n - 5)]),
        Key::F(_) => return None,
    })
}

/// The xterm 256-color palette for indices 16..=255 (0..=15 come from the theme).
pub fn xterm_color(index: u8) -> (u8, u8, u8) {
    match index {
        16..=231 => {
            let i = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        232..=255 => {
            let v = 8 + (index - 232) * 10;
            (v, v, v)
        }
        // The 16 ANSI colors; callers use the theme's instead.
        _ => (0, 0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(key: Key, mods: Mods) -> Vec<u8> {
        key_bytes(&key, mods, false).unwrap()
    }

    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
    };

    #[cfg(unix)]
    #[test]
    fn programs_are_found_on_the_path_when_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("verdigris-path-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("tool"), "").unwrap(); // not executable
        std::fs::write(b.join("tool"), "").unwrap();
        std::fs::set_permissions(b.join("tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        assert_eq!(find_program("tool", Some(&path)), Some(b.join("tool")));
        assert_eq!(find_program("missing", Some(&path)), None);
        assert_eq!(find_program("tool", None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_encode_like_xterm() {
        let none = Mods::default();
        assert_eq!(bytes(Key::Text("é".into()), none), "é".as_bytes());
        assert_eq!(bytes(Key::Enter, none), b"\r");
        assert_eq!(bytes(Key::Backspace, none), b"\x7f");
        assert_eq!(bytes(Key::Up, none), b"\x1b[A");
        assert_eq!(
            key_bytes(&Key::Up, none, true).unwrap(),
            b"\x1bOA",
            "app cursor"
        );
        assert_eq!(bytes(Key::Right, CTRL), b"\x1b[1;5C", "ctrl+arrow");
        assert_eq!(bytes(Key::Delete, none), b"\x1b[3~");
        assert_eq!(
            bytes(
                Key::PageDown,
                Mods {
                    shift: true,
                    ..none
                }
            ),
            b"\x1b[6;2~"
        );
        assert_eq!(bytes(Key::F(1), none), b"\x1bOP");
        assert_eq!(bytes(Key::F(5), none), b"\x1b[15~");
        assert_eq!(bytes(Key::F(12), none), b"\x1b[24~");
        assert_eq!(key_bytes(&Key::F(13), none, false), None);
        assert_eq!(
            bytes(
                Key::Tab,
                Mods {
                    shift: true,
                    ..none
                }
            ),
            b"\x1b[Z"
        );
        assert_eq!(
            bytes(Key::Text("b".into()), Mods { alt: true, ..none }),
            b"\x1bb"
        );
    }

    #[test]
    fn ctrl_letters_are_control_codes() {
        assert_eq!(bytes(Key::Text("c".into()), CTRL), [3], "SIGINT");
        assert_eq!(bytes(Key::Text("D".into()), CTRL), [4], "EOF, shifted too");
        assert_eq!(bytes(Key::Text("[".into()), CTRL), [0x1b]);
        assert_eq!(bytes(Key::Text(" ".into()), CTRL), [0]);
        assert_eq!(key_bytes(&Key::Text("ab".into()), CTRL, false), None);
        assert_eq!(key_bytes(&Key::Text("é".into()), CTRL, false), None);
    }

    #[test]
    fn the_256_color_palette_matches_xterm() {
        assert_eq!(xterm_color(16), (0, 0, 0));
        assert_eq!(xterm_color(21), (0, 0, 255));
        assert_eq!(xterm_color(196), (255, 0, 0));
        assert_eq!(xterm_color(231), (255, 255, 255));
        assert_eq!(xterm_color(232), (8, 8, 8));
        assert_eq!(xterm_color(255), (238, 238, 238));
    }

    #[test]
    fn screens_become_styled_runs() {
        let mut parser = vt100::Parser::new(dims(3, 20).0, dims(3, 20).1, 0);
        parser.process(b"ab\x1b[1;31mred\x1b[0m c\r\n\x1b[44m  \x1b[0m");
        let rows = lines(parser.screen(), None, None);
        assert_eq!(rows.len(), 3);
        let first: Vec<_> = rows[0].iter().map(|r| (r.col, r.text.as_str())).collect();
        assert_eq!(first, [(0, "ab"), (2, "red"), (5, " c")]);
        assert_eq!(rows[0][1].style.fg, Color::Indexed(1));
        assert!(rows[0][1].style.bold);
        // Colored blanks are kept (a background shows), trailing plain ones are not.
        assert_eq!(rows[1].len(), 1);
        assert_eq!(rows[1][0].style.bg, Color::Indexed(4));
        assert!(rows[2].is_empty());
    }

    #[test]
    fn wide_characters_take_one_run_slot() {
        let mut parser = vt100::Parser::new(dims(1, 10).0, dims(1, 10).1, 0);
        parser.process("a漢b".as_bytes());
        let rows = lines(parser.screen(), None, None);
        assert_eq!(rows[0][0].text, "a漢b");
        // The cursor after a wide character sits on the right cell.
        let rows = lines(parser.screen(), Some((0, 4)), None);
        let texts: Vec<_> = rows[0]
            .iter()
            .map(|r| (r.text.as_str(), r.style.cursor))
            .collect();
        assert_eq!(texts, [("a漢b", false), (" ", true)]);
        let rows = lines(parser.screen(), Some((0, 1)), None);
        let texts: Vec<_> = rows[0]
            .iter()
            .map(|r| (r.text.as_str(), r.style.cursor))
            .collect();
        assert_eq!(texts, [("a", false), ("漢", true), ("b", false)]);
    }

    /// Selecting on a real shell's screen: dragged ranges, words, the text
    /// they hold, and typing ending them.
    #[cfg(unix)]
    #[test]
    fn selections_mark_cells_and_copy_their_text() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let (tx, rx) = mpsc::channel();
        let sh = Path::new("/bin/sh");
        let mut term = Terminal::spawn(Some(sh), &std::env::temp_dir(), 10, 40, move |e| {
            tx.send(e).is_ok()
        })
        .unwrap();
        term.write(b"printf 'alpha beta\\ngamma\\n'\r").unwrap();
        let row_of = |term: &Terminal, word: &str| {
            term.lines(false).iter().position(|runs| {
                runs.iter()
                    .map(|r| r.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    == word
            })
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && row_of(&term, "gamma").is_none() {
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
                term.feed(&e);
            }
        }
        let row = row_of(&term, "alpha beta").unwrap() as u16;
        assert_eq!(term.selection_text(), None);
        // Dragged backwards over two rows: the text runs from the earlier end.
        term.select((row + 1, 3), (row, 6));
        assert_eq!(term.selection_text().as_deref(), Some("beta\ngam"));
        let marked: String = term.lines(false)[usize::from(row)]
            .iter()
            .filter(|r| r.style.selected)
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(marked.trim_end(), "beta");
        term.select_word((row, 2));
        assert_eq!(term.selection_text().as_deref(), Some("alpha"));
        term.select_word((row, 5)); // the space between words selects nothing
        assert_eq!(term.selection_text(), None);
        term.select((row, 0), (row, 0));
        assert_eq!(term.selected(), None, "an empty range is no selection");
        term.select_word((row, 7));
        term.write(b"x").unwrap();
        assert_eq!(term.selection_text(), None, "typing ends it");
    }

    /// A real shell on a real pty: what is typed comes back, and exit is seen.
    #[cfg(unix)]
    #[test]
    fn a_shell_runs_echoes_and_exits() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let (tx, rx) = mpsc::channel();
        let sh = Path::new("/bin/sh");
        let mut term = Terminal::spawn(Some(sh), &std::env::temp_dir(), 24, 80, move |e| {
            tx.send(e).is_ok()
        })
        .unwrap();
        assert_eq!(term.size(), (24, 80));
        term.write(b"echo verdigris-$((6*7))\r").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = String::new();
        while Instant::now() < deadline && !seen.contains("verdigris-42") {
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
                term.feed(&e);
                seen = term
                    .lines(false)
                    .iter()
                    .flatten()
                    .map(|r| r.text.clone())
                    .collect();
            }
        }
        assert!(seen.contains("verdigris-42"), "{seen}");
        term.resize(10, 40).unwrap();
        assert_eq!(term.size(), (10, 40));
        term.write(b"exit\r").unwrap();
        while Instant::now() < deadline && !term.exited() {
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
                term.feed(&e);
            }
        }
        assert!(term.exited());
        assert_eq!(term.cursor(), None, "no cursor after exit");
    }
}
