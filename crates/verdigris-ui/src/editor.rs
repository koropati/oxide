//! The text area: key-to-command mapping and the virtualized line view.

use iced::keyboard::Modifiers as KeyModifiers;
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::widget::scrollable::Viewport;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Space, column, container, rich_text, row, scrollable, span, text};
use iced::{Border, Element, Font, Length, Point, Size};
use verdigris_application::{
    Command, Diagnostic, Document, FindOptions, Highlighted, LineChange, LineChangeKind, LineCol,
    Motion, Severity, TokenKind, find_in_text, hidden_lines,
};

use crate::click_area::ClickArea;
use crate::theme::{self, filled};

/// The default editor font size and line height, also used by the terminal and
/// the other code views (which don't follow `editor.fontSize`).
pub const LINE_HEIGHT: f32 = 19.0;
pub const FONT_SIZE: f32 = 14.0;

/// VS Code's line height for a font size when `editor.lineHeight` is 0.
pub fn line_height_for(font_size: f32) -> f32 {
    (font_size * 1.35).round()
}
/// The scrollable of editor group `group`; each split keeps its own scroll.
pub fn scroll_id(group: usize) -> String {
    format!("editor-{group}")
}

/// Editing keys only; workbench shortcuts (save, tabs, panels) are matched first
/// by `shortcut_action` in main.
pub fn key_command(key: &Key, m: Modifiers, text: Option<&str>) -> Option<Command> {
    let primary = m.command(); // Cmd on macOS, Ctrl elsewhere
    let word = if cfg!(target_os = "macos") {
        m.alt()
    } else {
        m.control()
    };
    let mv = |motion| {
        Some(Command::Move {
            motion,
            extend: m.shift(),
        })
    };
    match key {
        Key::Named(named) => match named {
            Named::ArrowLeft => mv(if word { Motion::WordLeft } else { Motion::Left }),
            Named::ArrowRight => mv(if word {
                Motion::WordRight
            } else {
                Motion::Right
            }),
            Named::ArrowUp => mv(Motion::Up),
            Named::ArrowDown => mv(Motion::Down),
            Named::Home => mv(if primary {
                Motion::DocStart
            } else {
                Motion::LineStart
            }),
            Named::End => mv(if primary {
                Motion::DocEnd
            } else {
                Motion::LineEnd
            }),
            Named::Backspace => Some(if word {
                Command::DeleteWordBackward
            } else {
                Command::DeleteBackward
            }),
            Named::Delete => Some(if word {
                Command::DeleteWordForward
            } else {
                Command::DeleteForward
            }),
            Named::Enter => Some(Command::InsertNewline),
            // LIMIT: four spaces; read editor.tabSize/insertSpaces from settings.json.
            Named::Tab if !m.control() && m.shift() => Some(Command::Outdent(4)),
            Named::Tab if !m.control() => Some(Command::Tab("    ".into())),
            Named::Space if !primary => Some(Command::Type(" ".into())),
            _ => None,
        },
        Key::Character(c) if primary => match c.as_str() {
            "z" if m.shift() => Some(Command::Redo),
            "z" => Some(Command::Undo),
            "y" => Some(Command::Redo),
            "a" => Some(Command::SelectAll),
            "l" => Some(Command::SelectLine),
            _ => None,
        },
        // LIMIT: committed text only, no IME preedit (CJK input); wire iced input methods.
        _ if !m.control() => text
            .filter(|t| !t.chars().any(char::is_control))
            .map(|t| Command::Type(t.into())),
        _ => None,
    }
}

/// Width of one monospace cell, measured with the font the system actually
/// resolves `Font::MONOSPACE` to (DejaVu Sans Mono, Menlo, Consolas...).
pub fn measure_char_width(font_size: f32) -> f32 {
    (text_width("0123456789", font_size, Font::MONOSPACE) / 10.0).max(1.0)
}

/// Width of `content` on one line, shaped with the font the system resolves `font` to.
pub fn text_width(content: &str, size: f32, font: Font) -> f32 {
    use iced::advanced::text::{self as adv, Paragraph as _};
    iced::advanced::graphics::text::Paragraph::with_text(adv::Text {
        content,
        bounds: Size::INFINITE,
        size: size.into(),
        line_height: LineHeight::default(),
        font,
        align_x: adv::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        // As the `text` widget shapes, so measured and drawn widths agree.
        shaping: adv::Shaping::default(),
        wrapping: Wrapping::None,
    })
    .min_bounds()
    .width
}

/// `editor.lineNumbers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineNumbers {
    #[default]
    On,
    Off,
    /// Distance to the cursor's line; that line shows its own number.
    Relative,
    /// Every tenth line, and the cursor's.
    Interval,
}

/// `editor.renderWhitespace`: where spaces show as `·` and tabs as `→`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Whitespace {
    None,
    /// All but single spaces between words.
    Boundary,
    /// Inside selections only (VS Code's default).
    #[default]
    Selection,
    /// At line ends.
    Trailing,
    All,
}

/// `editor.cursorStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Line,
    LineThin,
    /// The char under the cursor in reverse (the cursor color behind it).
    Block,
    BlockOutline,
    Underline,
    UnderlineThin,
}

impl CursorStyle {
    /// Drawn on the char under the cursor rather than as a bar between chars.
    fn on_char(self) -> bool {
        !matches!(self, Self::Line | Self::LineThin)
    }
}

/// How the text area is laid out and drawn, from the settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// One monospace cell (see `measure_char_width`).
    pub char_width: f32,
    /// `editor.fontSize`, and the line height that goes with it.
    pub font_size: f32,
    pub line_height: f32,
    pub line_numbers: LineNumbers,
    pub whitespace: Whitespace,
    /// `editor.tabSize`: where indent guides stand.
    pub tab_size: usize,
    /// The glyph indent guides are drawn with; `None` draws none.
    pub guide: Option<char>,
    pub cursor: CursorStyle,
}

/// A glyph that draws an indent guide and is exactly one cell wide in the
/// editor font, so the text after it stays on the grid; `None` if neither is.
pub fn guide_glyph(font_size: f32, char_width: f32) -> Option<char> {
    ['\u{258f}', '\u{2502}'].into_iter().find(|&g| {
        let ten: String = std::iter::repeat_n(g, 10).collect();
        (text_width(&ten, font_size, Font::MONOSPACE) / 10.0 - char_width).abs() < 0.01
    })
}

/// Leading whitespace of a line: its width in cells (tabs as 4, as drawn) and
/// in chars.
fn leading(chars: &[char]) -> (usize, usize) {
    let lead = chars.iter().take_while(|c| matches!(c, ' ' | '\t')).count();
    let cols = chars[..lead]
        .iter()
        .map(|&c| if c == '\t' { 4 } else { 1 })
        .sum();
    (cols, lead)
}

/// Chars of the leading whitespace `lead` that start a guide: those at a
/// multiple of `tab` cells, left of `limit`.
fn guide_chars(lead: &[char], tab: usize, limit: usize) -> Vec<usize> {
    let mut col = 0;
    let mut out = Vec::new();
    for (i, &c) in lead.iter().enumerate() {
        if col >= limit {
            break;
        }
        if col % tab == 0 {
            out.push(i);
        }
        col += if c == '\t' { 4 } else { 1 };
    }
    out
}

/// The indentation a blank line's guides follow: the deeper of the nearest
/// non-blank lines above and below, so a block's guides run through its gaps.
// LIMIT: looks 100 lines each way; VS Code walks the whole indentation block.
fn blank_indent(doc: &Document, line: usize) -> usize {
    let b = doc.buffer();
    let indent = |l: usize| {
        let chars: Vec<char> = b.line_text(l).chars().collect();
        let (cols, lead) = leading(&chars);
        (lead < chars.len()).then_some(cols)
    };
    let up = (line.saturating_sub(100)..line).rev().find_map(indent);
    let down = (line + 1..b.len_lines().min(line + 101)).find_map(indent);
    up.unwrap_or(0).max(down.unwrap_or(0))
}

/// The bracket pairs to highlight, as offsets: at every cursor, as VS Code
/// does; the primary's wherever it is, the others' when on a `visible` line
/// (each a bounded scan, at most 100 of them).
fn matched_brackets(doc: &Document, visible: std::ops::Range<usize>) -> Vec<usize> {
    let b = doc.buffer();
    let mut out: Vec<usize> = doc
        .selections()
        .as_slice()
        .iter()
        .rev()
        .enumerate()
        .filter(|(i, s)| *i == 0 || visible.contains(&b.line_col(s.head).line))
        .take(100)
        .filter_map(|(_, s)| b.matching_bracket(s.head))
        .flat_map(|(o, c)| [o, c])
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The active indent guide, as VS Code draws it brighter: the guide of the
/// block holding `line` (the block it opens, when it opens one), as (its
/// column, the lines it runs through). Only looked for around `visible`.
fn active_guide(
    doc: &Document,
    line: usize,
    tab: usize,
    visible: std::ops::Range<usize>,
) -> Option<(usize, std::ops::Range<usize>)> {
    let b = doc.buffer();
    let lines = b.len_lines();
    let indent = |l: usize| {
        let chars: Vec<char> = b.line_text(l).chars().collect();
        let (cols, lead) = leading(&chars);
        (lead < chars.len()).then_some(cols)
    };
    let here = indent(line).unwrap_or_else(|| blank_indent(doc, line));
    let next = (line + 1..lines.min(line + 100)).find_map(indent);
    let (col, from) = match next {
        Some(n) if n > here => (here, line + 1),
        _ if here > 0 => ((here - 1) / tab.max(1) * tab.max(1), line),
        _ => return None,
    };
    let inside = |l: usize| indent(l).is_none_or(|i| i > col);
    // Down to the visible lines at least, and no further than 2000 lines.
    let lo = visible.start.min(from).max(from.saturating_sub(2000));
    let hi = visible.end.max(from + 1).min(from + 2000).min(lines);
    let mut start = from;
    while start > lo && inside(start - 1) {
        start -= 1;
    }
    let mut end = from + 1;
    while end < hi && inside(end) {
        end += 1;
    }
    Some((col, start..end))
}

/// What the editor draws besides the text. Only read while the widgets are
/// built, so it needn't outlive them.
pub struct Marks<'m> {
    pub spans: Option<&'m Highlighted>,
    /// Quick diff against the staged copy, sorted by line.
    pub changes: &'m [LineChange],
    pub diagnostics: &'m [Diagnostic],
    /// Find widget matches (char ranges, sorted) and the current one's index.
    pub found: &'m [std::ops::Range<usize>],
    pub current: Option<usize>,
    /// Bracket pair colorization: the nesting depth at the start of each line
    /// from the first (see `Buffer::line_bracket_depths`); `None` when off.
    pub bracket_depths: Option<(usize, &'m [u32])>,
    /// `editor.showFoldingControls`: the lines that open a foldable region
    /// (sorted) get a chevron; empty shows only folded ones, `None` none.
    pub foldable: Option<&'m [usize]>,
}

/// Colors of the brackets on a line (by char index), from the depth at its
/// start: openers by their depth, closers by the depth they close, a closer
/// with nothing open in red. Brackets inside strings and comments keep their
/// token color but still count, as the depth scan counts them.
fn bracket_colors(
    chars: &[char],
    depth: u32,
    tokens: &[(std::ops::Range<usize>, TokenKind)],
    colors: &theme::Colors,
) -> Vec<(usize, iced::Color)> {
    let quoted = |i: usize| {
        tokens
            .iter()
            .any(|(r, k)| r.contains(&i) && matches!(k, TokenKind::String | TokenKind::Comment))
    };
    let mut depth = depth;
    let mut out = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        let color = match c {
            '(' | '[' | '{' => {
                depth += 1;
                colors.bracket_pair((depth - 1) as usize)
            }
            ')' | ']' | '}' if depth == 0 => colors.bracket_unexpected,
            ')' | ']' | '}' => {
                depth -= 1;
                colors.bracket_pair(depth as usize)
            }
            _ => continue,
        };
        if !quoted(i) {
            out.push((i, color));
        }
    }
    out
}

/// Char ranges on `line` to underline, with their severity. Hints get none
/// (VS Code only dots them); empty ranges still mark one char.
fn squiggles(
    diagnostics: &[Diagnostic],
    line: usize,
    len: usize,
) -> Vec<(std::ops::Range<usize>, Severity)> {
    diagnostics
        .iter()
        .filter(|d| {
            d.severity != Severity::Hint && d.range.start.line <= line && line <= d.range.end.line
        })
        .map(|d| {
            let a = if d.range.start.line == line {
                d.range.start.col
            } else {
                0
            };
            let b = if d.range.end.line == line {
                d.range.end.col
            } else {
                len
            };
            let (a, b) = (a.min(len), b.min(len));
            let range = match (a < b, a < len) {
                (true, _) => a..b,
                (false, true) => a..a + 1,
                (false, false) => a.saturating_sub(1)..len,
            };
            (range, d.severity)
        })
        .filter(|(r, _)| !r.is_empty())
        .collect()
}

/// What VS Code highlights wherever else it occurs: the selected text (one
/// line, not blank), else the word at or just before an empty cursor, whole.
fn occurrence_needle(doc: &Document) -> Option<(String, FindOptions)> {
    let b = doc.buffer();
    let s = doc.selections().as_slice().last()?;
    let (range, whole_word) = if s.is_empty() {
        let word = b
            .word_at(s.head)
            .or_else(|| b.word_at(s.head.checked_sub(1)?))?;
        (word, true)
    } else {
        (s.range(), false)
    };
    let text = b.slice(range).ok()?;
    let blank = text.trim().is_empty() || text.contains(['\n', '\r']);
    let opts = FindOptions {
        match_case: true,
        whole_word,
        regex: false,
    };
    (!blank).then_some((text, opts))
}

/// Find matches on `line`, as char ranges within it, flagged when current.
fn matches_on(
    doc: &Document,
    found: &[std::ops::Range<usize>],
    current: Option<usize>,
    line: usize,
) -> Vec<(std::ops::Range<usize>, bool)> {
    if found.is_empty() {
        return Vec::new();
    }
    let b = doc.buffer();
    let start = b.char_at(LineCol { line, col: 0 });
    let end = start + b.line_len(line);
    let first = found.partition_point(|r| r.end <= start);
    found[first..]
        .iter()
        .enumerate()
        .take_while(|(_, r)| r.start < end || (r.start == end && r.is_empty()))
        .map(|(i, r)| {
            let a = r.start.max(start) - start;
            let z = r.end.min(end) - start;
            (a..z, current == Some(first + i))
        })
        .filter(|(r, _)| !r.is_empty())
        .collect()
}

/// The quick diff marker on `line`. A deletion past the last line shows on it.
fn change_at(changes: &[LineChange], line: usize, lines: usize) -> Option<LineChangeKind> {
    let last = lines.saturating_sub(1);
    let span = |c: &LineChange| match c.kind {
        LineChangeKind::Deleted => {
            let s = c.lines.start.min(last);
            s..s + 1
        }
        _ => c.lines.clone(),
    };
    let i = changes.partition_point(|c| span(c).end <= line);
    changes
        .get(i)
        .filter(|c| span(c).contains(&line))
        .map(|c| c.kind)
}

/// Sticky scroll: the lines that open the blocks around `top` (the first line
/// in view), outermost first, at most `max`. Blocks come from indentation, as
/// VS Code finds them for languages without a folding provider.
// LIMIT: looks 2000 lines up. Used when no language server gives symbols
// (see `sticky_from_symbols`).
pub fn sticky_lines(doc: &Document, top: usize, max: usize) -> Vec<usize> {
    let b = doc.buffer();
    let lines = b.len_lines();
    let Some(mut indent) = (top..lines.min(top + 50)).find_map(|l| b.indent(l, 4)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for l in (top.saturating_sub(2000)..top).rev() {
        if indent == 0 {
            break;
        }
        if let Some(i) = b.indent(l, 4).filter(|&i| i < indent) {
            out.push(l);
            indent = i;
        }
    }
    out.reverse();
    out.truncate(max);
    out
}

/// The sticky lines from a language server's symbols (VS Code's default
/// `outlineModel`): the name line of each symbol whose body runs past `top`,
/// outermost first, at most `max`.
pub fn sticky_from_symbols(
    symbols: &[verdigris_application::DocumentSymbol],
    top: usize,
    max: usize,
) -> Vec<usize> {
    let mut out: Vec<usize> = symbols
        .iter()
        .filter(|s| s.pos.line < top && top <= s.range.end.line)
        .map(|s| s.pos.line)
        .collect();
    out.sort_unstable();
    out.dedup();
    out.truncate(max);
    out
}

/// The sticky lines over the top of the editor, each a click away.
pub fn sticky_view<'a, M: Clone + 'a>(
    doc: &'a Document,
    lines: &[usize],
    tokens: &[Vec<(std::ops::Range<usize>, TokenKind)>],
    opts: Options,
    on_click: impl Fn(usize) -> M,
) -> Element<'a, M> {
    let colors = theme::colors();
    let gutter = gutter_cols(doc.buffer().len_lines(), opts.line_numbers) - 4;
    let rows = lines
        .iter()
        .enumerate()
        .map(|(i, &line)| -> Element<'a, M> {
            let label = match opts.line_numbers {
                LineNumbers::Off => String::new(),
                _ => (line + 1).to_string(),
            };
            let text = colored_spans(
                &doc.buffer().line_text(line),
                tokens.get(i).map_or(&[], Vec::as_slice),
                &colors,
            );
            let row = row![
                code(format!("{label:>gutter$}    "), opts).color(colors.line_number),
                paragraph(text, opts),
            ];
            iced::widget::mouse_area(container(row).width(Length::Fill))
                .on_press(on_click(line))
                .interaction(iced::mouse::Interaction::Pointer)
                .into()
        });
    let shadow = container(Space::new().width(Length::Fill).height(1))
        .style(|_| filled(theme::colors().sticky_shadow));
    container(column(rows).push(shadow))
        .width(Length::Fill)
        .style(|_| filled(theme::colors().sticky_bg))
        .into()
}

/// A line's text as spans in its tokens' colors (tabs drawn as 4 spaces).
fn colored_spans<'a>(
    text: &str,
    tokens: &[(std::ops::Range<usize>, TokenKind)],
    colors: &theme::Colors,
) -> Vec<text::Span<'a, (), Font>> {
    let color_at = |i: usize| {
        tokens
            .iter()
            .find(|(r, _)| r.contains(&i))
            .map_or(colors.editor_fg, |(_, k)| colors.token(*k))
    };
    let mut spans = Vec::new();
    let mut piece = String::new();
    let mut current = None;
    for (i, c) in text.chars().enumerate() {
        let color = color_at(i);
        if current.is_some_and(|c| c != color) {
            spans.push(span(std::mem::take(&mut piece)).color(current.unwrap_or(color)));
        }
        current = Some(color);
        if c == '\t' {
            piece.push_str("    ");
        } else {
            piece.push(c);
        }
    }
    if let Some(color) = current {
        spans.push(span(piece).color(color));
    }
    spans
}

/// Where lines are drawn once folds hide some: line <-> row (each row is one
/// line height tall).
pub struct Rows {
    /// Hidden lines, sorted and merged.
    hidden: Vec<std::ops::Range<usize>>,
    lines: usize,
    /// Word wrap: the width in cells, and each line's first row (one more
    /// entry than lines: the total). A hidden line has no rows.
    wrap: Option<(usize, Vec<usize>)>,
}

/// Where a line wraps at `width` cells (tabs as 4): the char index each row
/// of it starts at, the first being 0. It breaks after the last space or
/// tab that fits, else mid-word, as VS Code's word wrap does.
pub fn wrap_points(chars: &[char], width: usize) -> Vec<usize> {
    let width = width.max(1);
    let cells = |c: char| if c == '\t' { 4 } else { 1 };
    let mut out = vec![0];
    let (mut start, mut used, mut space) = (0, 0, None);
    for (i, &c) in chars.iter().enumerate() {
        if used + cells(c) > width && i > start {
            let at = space.filter(|&b| b > start).unwrap_or(i);
            out.push(at);
            start = at;
            used = chars[at..i].iter().map(|&c| cells(c)).sum();
            space = None;
        }
        used += cells(c);
        if c == ' ' || c == '\t' {
            space = Some(i + 1);
        }
    }
    out
}

impl Rows {
    /// Lines wrapped at `width` cells: every line's row count is worked out
    /// once (the caller keeps it while the text, width and folds stay).
    pub fn wrapped(doc: &Document, width: usize) -> Self {
        let mut rows = Self::new(doc);
        let b = doc.buffer();
        let mut starts = Vec::with_capacity(rows.lines + 1);
        let widths = b.line_widths(4);
        let mut row = 0;
        let mut hidden = rows.hidden.iter().peekable();
        for line in 0..rows.lines {
            starts.push(row);
            while hidden.peek().is_some_and(|r| r.end <= line) {
                hidden.next();
            }
            if hidden.peek().is_some_and(|r| r.contains(&line)) {
                continue;
            }
            let fits = widths.get(line).is_none_or(|&w| w <= width);
            row += if fits {
                1
            } else {
                wrap_points(&b.line_chars(line).collect::<Vec<char>>(), width).len()
            };
        }
        starts.push(row);
        rows.wrap = Some((width, starts));
        rows
    }

    pub fn is_wrapped(&self) -> bool {
        self.wrap.is_some()
    }

    /// Up/Down with word wrap: the offset one row above or below `offset`,
    /// at the same visual column (the first or last offset past the ends).
    // LIMIT: no sticky goal column across shorter rows; the domain keeps one
    // for line moves.
    pub fn vertical(&self, doc: &Document, offset: usize, down: bool) -> usize {
        self.vertical_by(doc, offset, if down { 1 } else { -1 })
    }

    /// `vertical` by `rows` rows at once (PageUp/PageDown): past the first
    /// row the document's start, past the last its end.
    pub fn vertical_by(&self, doc: &Document, offset: usize, rows: isize) -> usize {
        let b = doc.buffer();
        let (row, from) = self.place(doc, offset);
        let LineCol { line, col } = b.line_col(offset);
        let visual: usize = b
            .line_chars(line)
            .take(col)
            .skip(from)
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let target = match row.checked_add_signed(rows) {
            None => return 0,
            Some(r) if r >= self.count() => return b.len_chars(),
            Some(r) => r,
        };
        let (line, seg) = self.segment(doc, target);
        let text: String = b.line_chars(line).skip(seg.start).take(seg.len()).collect();
        let col = seg.start + col_for_visual(&text, visual);
        // A wrapped row's last offset is the next row's first: stop before it.
        let col = if seg.end < b.line_len(line) {
            col.min(seg.end.saturating_sub(1).max(seg.start))
        } else {
            col
        };
        b.char_at(LineCol { line, col })
    }

    /// The char range of `line` that `row` shows: all of it without wrap.
    pub fn segment(&self, doc: &Document, row: usize) -> (usize, std::ops::Range<usize>) {
        let line = self.line(row);
        let b = doc.buffer();
        let Some((width, starts)) = &self.wrap else {
            return (line, 0..b.line_len(line));
        };
        let chars: Vec<char> = b.line_text(line).chars().collect();
        let points = wrap_points(&chars, *width);
        let k = row.saturating_sub(starts[line]).min(points.len() - 1);
        let end = points.get(k + 1).copied().unwrap_or(chars.len());
        (line, points[k]..end)
    }

    /// The row a char offset is drawn on and where that row starts in its
    /// line; an offset at a wrap point begins the next row.
    pub fn place(&self, doc: &Document, offset: usize) -> (usize, usize) {
        let b = doc.buffer();
        let LineCol { line, col } = b.line_col(offset);
        let Some((width, starts)) = &self.wrap else {
            return (self.row(line), 0);
        };
        if self.hidden.iter().any(|r| r.contains(&line)) {
            return (self.row(line), 0);
        }
        let chars: Vec<char> = b.line_text(line).chars().collect();
        let points = wrap_points(&chars, *width);
        let k = points.partition_point(|&p| p <= col).saturating_sub(1);
        (starts[line] + k, points[k])
    }

    pub fn new(doc: &Document) -> Self {
        let b = doc.buffer();
        let mut hidden: Vec<std::ops::Range<usize>> =
            doc.folds().iter().map(|f| hidden_lines(b, f)).collect();
        hidden.sort_by_key(|r| r.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::with_capacity(hidden.len());
        for r in hidden {
            match merged.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => merged.push(r),
            }
        }
        Self {
            hidden: merged,
            lines: b.len_lines(),
            wrap: None,
        }
    }

    /// Rows drawn: lines minus hidden ones (plus wrapped rows).
    pub fn count(&self) -> usize {
        if let Some((_, starts)) = &self.wrap {
            return starts.last().copied().unwrap_or(0);
        }
        self.lines - self.hidden.iter().map(|r| r.len()).sum::<usize>()
    }

    /// The (first) row `line` is drawn on; a hidden line is on its fold's first line's row.
    pub fn row(&self, line: usize) -> usize {
        if let Some((_, starts)) = &self.wrap {
            let line = match self.hidden.iter().find(|r| r.contains(&line)) {
                Some(r) => r.start.saturating_sub(1),
                None => line,
            };
            return starts.get(line).copied().unwrap_or(0);
        }
        let mut before = 0;
        for r in &self.hidden {
            if r.end <= line {
                before += r.len();
            } else if r.start <= line {
                return (r.start - 1).saturating_sub(before);
            } else {
                break;
            }
        }
        line.saturating_sub(before)
    }

    /// The line drawn on `row` (the last one past the end).
    pub fn line(&self, row: usize) -> usize {
        if let Some((_, starts)) = &self.wrap {
            // The line whose rows hold `row`: hidden lines have none, so the
            // last start at or before it is a shown line's.
            let line = starts.partition_point(|&s| s <= row).saturating_sub(1);
            return line.min(self.lines.saturating_sub(1));
        }
        let mut line = row;
        for r in &self.hidden {
            if r.start <= line {
                line += r.len();
            } else {
                break;
            }
        }
        line.min(self.lines.saturating_sub(1))
    }

    /// Does a fold start at `line` (its next lines hidden)?
    pub fn folded(&self, line: usize) -> bool {
        self.hidden.iter().any(|r| r.start == line + 1)
    }
}

/// The line whose gutter (line numbers and fold control) is under `p`, if `p`
/// is in the gutter: a click there folds or unfolds.
pub fn gutter_line(doc: &Document, rows: &Rows, p: Point, opts: Options) -> Option<usize> {
    let width = gutter_cols(doc.buffer().len_lines(), opts.line_numbers) as f32 * opts.char_width;
    let row = (p.y / opts.line_height).floor().max(0.0) as usize;
    (p.x < width && row < rows.count()).then(|| rows.line(row))
}

/// Columns of the line-number gutter (number plus padding), as drawn by `view`.
/// Without numbers, the padding still leaves room for the quick diff bars.
pub fn gutter_cols(lines: usize, numbers: LineNumbers) -> usize {
    match numbers {
        LineNumbers::Off => 4,
        _ => lines.to_string().len().max(3) + 4,
    }
}

/// The number shown beside `line`; `cursor` is the primary cursor's line.
fn line_label(line: usize, cursor: usize, numbers: LineNumbers) -> String {
    match numbers {
        LineNumbers::On => (line + 1).to_string(),
        LineNumbers::Off => String::new(),
        LineNumbers::Relative if line != cursor => line.abs_diff(cursor).to_string(),
        LineNumbers::Interval if line != cursor && !(line + 1).is_multiple_of(10) => String::new(),
        LineNumbers::Relative | LineNumbers::Interval => (line + 1).to_string(),
    }
}

/// Whitespace runs of a line that `mode` draws visibly, as char ranges. For
/// `Selection`, the caller keeps only their selected parts.
fn visible_whitespace(chars: &[char], mode: Whitespace) -> Vec<std::ops::Range<usize>> {
    if mode == Whitespace::None {
        return Vec::new();
    }
    let mut runs = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], ' ' | '\t') {
            let start = i;
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            runs.push(start..i);
        } else {
            i += 1;
        }
    }
    let len = chars.len();
    match mode {
        Whitespace::Trailing => runs.into_iter().filter(|r| r.end == len).collect(),
        Whitespace::Boundary => runs
            .into_iter()
            .filter(|r| r.len() > 1 || r.start == 0 || r.end == len || chars[r.start] == '\t')
            .collect(),
        _ => runs,
    }
}

/// Top-left corner of the cell holding `offset`, in the text area's
/// coordinates (the same ones `offset_at` takes).
pub fn cell_origin(doc: &Document, rows: &Rows, offset: usize, opts: Options) -> Point {
    let buffer = doc.buffer();
    let LineCol { line, col } = buffer.line_col(offset);
    let (row, from) = rows.place(doc, offset);
    let visual: usize = buffer
        .line_text(line)
        .chars()
        .take(col)
        .skip(from)
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    Point::new(
        (gutter_cols(buffer.len_lines(), opts.line_numbers) + visual) as f32 * opts.char_width,
        row as f32 * opts.line_height,
    )
}

/// The line and visual column under a point (for column selection).
// LIMIT: with word wrap, the column is the row's, not the line's.
pub fn grid_at(doc: &Document, rows: &Rows, p: Point, opts: Options) -> (usize, usize) {
    let row =
        ((p.y / opts.line_height).floor().max(0.0) as usize).min(rows.count().saturating_sub(1));
    let gutter = gutter_cols(doc.buffer().len_lines(), opts.line_numbers);
    let col = (p.x / opts.char_width - gutter as f32).round().max(0.0) as usize;
    (rows.line(row), col)
}

/// Column (box) selection from one (line, visual column) to another: one
/// selection per line between them, over the same columns; a shorter line
/// gets an empty one at its end, as in VS Code.
pub fn box_selection(
    doc: &Document,
    from: (usize, usize),
    to: (usize, usize),
) -> Vec<(usize, usize)> {
    let b = doc.buffer();
    let lines = from.0.min(to.0)..=from.0.max(to.0);
    let mut out: Vec<(usize, usize)> = lines
        .map(|line| {
            let text = b.line_text(line);
            let start = b.char_at(LineCol { line, col: 0 });
            (
                start + col_for_visual(&text, from.1),
                start + col_for_visual(&text, to.1),
            )
        })
        .collect();
    // The line the drag is on goes last: it is the primary cursor.
    if to.0 < from.0 {
        out.reverse();
    }
    out
}

/// The visual column of char `col` on a line (tabs as 4 cells), the inverse
/// of `col_for_visual`.
pub fn visual_for_col(line: &str, col: usize) -> usize {
    line.chars()
        .take(col)
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Char index on a line for a visual column, counting tabs as 4 cells like the renderer.
// LIMIT: wide (CJK) and combining chars count as one cell; use display widths with the goal column fix.
pub fn col_for_visual(line: &str, visual: usize) -> usize {
    let mut cells = 0;
    for (i, c) in line.chars().enumerate() {
        if cells >= visual {
            return i;
        }
        cells += if c == '\t' { 4 } else { 1 };
    }
    line.chars().count()
}

/// Document offset under a point in the text area's coordinates (as reported
/// by `ClickArea`): rows from the line height, columns from the measured cell width,
/// rounded to the nearest char boundary. Points past the end clamp.
pub fn offset_at(doc: &Document, rows: &Rows, p: Point, opts: Options) -> usize {
    let buffer = doc.buffer();
    let row =
        ((p.y / opts.line_height).floor().max(0.0) as usize).min(rows.count().saturating_sub(1));
    let (line, seg) = rows.segment(doc, row);
    let gutter = gutter_cols(buffer.len_lines(), opts.line_numbers);
    let visual = (p.x / opts.char_width - gutter as f32).round().max(0.0) as usize;
    let text: String = buffer
        .line_text(line)
        .chars()
        .skip(seg.start)
        .take(seg.len())
        .collect();
    // Past a wrapped row's end lands before its last char, not on the next row.
    let wrapped = seg.end < buffer.line_len(line);
    let col = (seg.start + col_for_visual(&text, visual)).min(if wrapped {
        seg.end.saturating_sub(1).max(seg.start)
    } else {
        seg.end
    });
    buffer.char_at(LineCol { line, col })
}

/// Scroll offset to keep `row` (see `Rows`) visible, scrolling as little as
/// possible; `None` when it already is.
pub fn scroll_target(row: usize, top: f32, height: f32, line_height: f32) -> Option<f32> {
    let y = row as f32 * line_height;
    if y < top {
        Some(y)
    } else if y + line_height > top + height {
        Some(y + line_height - height)
    } else {
        None
    }
}

/// What the text area reports, as messages (see `ClickArea` for the mouse ones).
pub struct Events<'a, M> {
    /// The scrollable's id (see `scroll_id`).
    pub id: String,
    pub scroll: Box<dyn Fn(Viewport) -> M + 'a>,
    pub press: Box<dyn Fn(Point, KeyModifiers) -> M + 'a>,
    pub drag: Box<dyn Fn(Point) -> M + 'a>,
    pub double: Box<dyn Fn(Point) -> M + 'a>,
    pub triple: Box<dyn Fn(Point) -> M + 'a>,
    pub release: Box<dyn Fn(Point) -> M + 'a>,
    /// The pointer rested on a point, then moved on.
    pub hover: Box<dyn Fn(Point) -> M + 'a>,
    pub unhover: M,
    /// A right-click: (point as `press` gives it, point in the window).
    pub right: Box<dyn Fn(Point, Point) -> M + 'a>,
}

/// Only the visible lines exist as widgets; spacers stand in for the rest.
/// Lines holding a cursor get VS Code's current-line border and a bright number.
pub fn view<'a, M: Clone + 'a>(
    doc: &'a Document,
    rows: &Rows,
    marks: Marks<'_>,
    opts: Options,
    top: f32,
    height: f32,
    events: Events<'a, M>,
) -> Element<'a, M> {
    let Marks {
        spans,
        changes,
        diagnostics,
        found,
        current: current_match,
        bracket_depths,
        foldable,
    } = marks;
    let Events {
        id: scroll_id,
        scroll: on_scroll,
        press: on_press,
        drag: on_drag,
        double: on_double,
        triple: on_triple,
        release: on_release,
        hover: on_hover,
        unhover: on_unhover,
        right: on_right,
    } = events;
    let lines = doc.buffer().len_lines();
    let total = rows.count();
    let lh = opts.line_height;
    let first = ((top / lh).floor() as usize).min(total);
    let last = (first + (height / lh).ceil() as usize + 2).min(total);
    let char_width = opts.char_width;
    let gutter = gutter_cols(lines, opts.line_numbers) - 4;
    let primary_line = doc
        .selections()
        .as_slice()
        .last()
        .map_or(0, |s| doc.buffer().line_col(s.head).line);
    let cursor_lines: Vec<usize> = doc
        .selections()
        .iter()
        .map(|s| doc.buffer().line_col(s.head).line)
        .collect();
    // Read once per view: scrolling rebuilds every visible line each frame.
    let colors = theme::colors();
    let brackets = matched_brackets(doc, rows.line(first)..rows.line(last.saturating_sub(1)) + 1);
    let active = opts.guide.and_then(|_| {
        let visible = rows.line(first)..rows.line(last.saturating_sub(1)) + 1;
        active_guide(doc, primary_line, opts.tab_size, visible)
    });
    let needle = occurrence_needle(doc);
    let word_bg = match &needle {
        Some((_, opts)) if !opts.whole_word => colors.selection_highlight,
        _ => colors.word_highlight,
    };
    let body = column![
        Space::new().height(first as f32 * lh),
        // Keyed by line number: when scrolling shifts the rows, each line keeps its
        // widget state (shaped text), so only newly visible lines get shaped
        // (`lines`, not iced's `keyed_column`: see there).
        // Keyed by row: with word wrap a line takes several.
        crate::lines::lines((first..last).map(|row| (row, rows.segment(doc, row))).map(
            |(row, (line, seg))| {
                let first_row = seg.start == 0;
                let last_row = seg.end >= doc.buffer().line_len(line);
                let current = cursor_lines.contains(&line);
                let color = if current {
                    colors.line_number_active
                } else {
                    colors.line_number
                };
                // A wrapped line's later rows have an empty gutter.
                let label = if first_row {
                    line_label(line, primary_line, opts.line_numbers)
                } else {
                    String::new()
                };
                let folded = rows.folded(line);
                let change = change_at(changes, line, lines).filter(|_| first_row);
                let chevron = match foldable {
                    Some(_) if folded && first_row => Some(theme::glyph::CHEVRON_RIGHT),
                    Some(open) if first_row && open.binary_search(&line).is_ok() => {
                        Some(theme::glyph::CHEVRON_DOWN)
                    }
                    _ => None,
                };
                let number: Element<'a, M> = match (change, chevron) {
                    (None, None) => code(format!("{label:>gutter$}    "), opts)
                        .color(color)
                        .into(),
                    // The bar and the fold chevron sit in the padding, so the gutter
                    // keeps its width.
                    (kind, chevron) => {
                        let bar: Element<'a, M> = match kind {
                            Some(kind) => {
                                let deleted = kind == LineChangeKind::Deleted;
                                container(
                                    Space::new()
                                        .width(if deleted { 6 } else { 3 })
                                        .height(if deleted { 4.0 } else { lh }),
                                )
                                .style(move |_| filled(theme::gutter_color(kind)))
                                .into()
                            }
                            None => Space::new().width(3).into(),
                        };
                        let chevron: Element<'a, M> = match chevron {
                            Some(glyph) => theme::icon(glyph, opts.font_size)
                                .color(colors.line_number)
                                .into(),
                            None => Space::new().width(0).into(),
                        };
                        // Fixed width, not a `stack` over spaces: stack layers lose
                        // their content inside the scrolled view on the CPU renderer.
                        row![
                            code(format!("{label:>gutter$} "), opts).color(color),
                            container(
                                row![bar, chevron]
                                    .spacing(2)
                                    .align_y(iced::Alignment::Center)
                            )
                            .padding([0, 3])
                            .width(3.0 * char_width),
                        ]
                        .into()
                    }
                };
                // A folded line ends with VS Code's "…" placeholder.
                let placeholder: Element<'a, M> = if folded && last_row {
                    code(" \u{22ef} ".into(), opts)
                        .color(colors.description_fg)
                        .into()
                } else {
                    Space::new().width(0).into()
                };
                let element: Element<'a, M> = container(row![
                    number,
                    render_line(
                        doc,
                        line,
                        seg,
                        &LineMarks {
                            tokens: spans.map_or(&[], |h| h.line(line)),
                            squiggles: &squiggles(diagnostics, line, doc.buffer().line_len(line)),
                            found: &matches_on(doc, found, current_match, line),
                            brackets: &brackets,
                            words: &needle.as_ref().map_or(Vec::new(), |(n, opts)| {
                                find_in_text(&doc.buffer().line_text(line), n, *opts)
                            }),
                            word_bg,
                            whitespace: opts.whitespace,
                            bracket_depth: bracket_depths
                                .and_then(|(from, d)| d.get(line.checked_sub(from)?).copied()),
                            active_guide: active
                                .as_ref()
                                .filter(|(_, lines)| lines.contains(&line))
                                .map(|(col, _)| *col),
                            blank_indent: if opts.guide.is_some() && is_blank(doc, line) {
                                blank_indent(doc, line)
                            } else {
                                0
                            },
                        },
                        &colors,
                        opts,
                    ),
                    placeholder,
                ])
                .width(Length::Fill)
                .style(move |_| {
                    let mut style = container::Style::default();
                    if current {
                        style.border = Border {
                            color: theme::colors().line_highlight_border,
                            width: 2.0,
                            radius: 0.0.into(),
                        };
                    }
                    style
                })
                .into();
                (row, element)
            }
        )),
        Space::new().height((total - last) as f32 * lh),
    ];
    let body = ClickArea::new(body, on_press, on_drag, on_double)
        .on_triple(on_triple)
        .on_release(on_release)
        .on_hover(on_hover, on_unhover);
    let body = crate::click_area::right_click(body, on_right);
    container(
        scrollable(body)
            .id(scroll_id)
            .on_scroll(on_scroll)
            .height(Length::Fill)
            .width(Length::Fill),
    )
    .into()
}

/// Text in the editor's font and size.
fn code<'a>(s: String, opts: Options) -> iced::widget::Text<'a> {
    text(s)
        .font(Font::MONOSPACE)
        .size(opts.font_size)
        .line_height(LineHeight::Absolute(opts.line_height.into()))
        .wrapping(Wrapping::None)
}

pub fn mono<'a>(s: String) -> iced::widget::Text<'a> {
    text(s)
        .font(Font::MONOSPACE)
        .size(FONT_SIZE)
        .line_height(LineHeight::Absolute(LINE_HEIGHT.into()))
        .wrapping(Wrapping::None)
}

/// What one line draws over its text; ranges are chars within the line.
struct LineMarks<'m> {
    tokens: &'m [(std::ops::Range<usize>, TokenKind)],
    squiggles: &'m [(std::ops::Range<usize>, Severity)],
    found: &'m [(std::ops::Range<usize>, bool)],
    /// The matched bracket pair, as document offsets.
    brackets: &'m [usize],
    /// Other occurrences of the selection or the word at the cursor, and their background.
    words: &'m [std::ops::Range<usize>],
    word_bg: iced::Color,
    whitespace: Whitespace,
    /// A blank line's guide indentation (see `blank_indent`).
    blank_indent: usize,
    /// The column of the active indent guide, on the lines it runs through.
    active_guide: Option<usize>,
    /// Nesting depth at the line's start, with pair colorization on.
    bracket_depth: Option<u32>,
}

/// One visual line. Selection edges and token boundaries split it into spans of
/// one `rich_text` (one shaped paragraph per line, not one widget per token);
/// only carets break it into separate pieces.
fn render_line<'a, M: 'a>(
    doc: &'a Document,
    line: usize,
    seg: std::ops::Range<usize>,
    marks: &LineMarks<'_>,
    colors: &theme::Colors,
    opts: Options,
) -> Element<'a, M> {
    let LineMarks {
        tokens,
        squiggles,
        found,
        brackets,
        words,
        word_bg,
        whitespace,
        blank_indent,
        active_guide,
        bracket_depth,
    } = *marks;
    let buffer = doc.buffer();
    let start = buffer.char_at(LineCol { line, col: 0 });
    let chars: Vec<char> = buffer.line_text(line).chars().collect();
    let end = start + chars.len();
    let sels = doc.selections().as_slice();
    let brackets: Vec<std::ops::Range<usize>> = brackets
        .iter()
        .filter(|&&b| (start..end).contains(&b))
        .map(|&b| b - start..b - start + 1)
        .collect();
    let selected_here = sels
        .iter()
        .any(|s| !s.is_empty() && s.start() < end && s.end() > start);
    let shown_ws = if whitespace == Whitespace::Selection && !selected_here {
        Vec::new() // the common case: nothing to look for
    } else {
        visible_whitespace(&chars, whitespace)
    };
    let (lead_cols, lead) = leading(&chars);
    let blank = lead == chars.len();
    let tab = opts.tab_size.max(1);
    let guide_limit = if blank { blank_indent } else { lead_cols };
    let guides = match opts.guide {
        Some(_) => guide_chars(&chars[..lead], tab, guide_limit),
        None => Vec::new(),
    };

    let mut cuts = vec![0, chars.len()];
    for s in sels {
        cuts.extend(
            [s.start(), s.end(), s.head]
                .into_iter()
                .filter(|p| (start..=end).contains(p))
                .map(|p| p - start),
        );
    }
    for range in tokens
        .iter()
        .map(|t| &t.0)
        .chain(squiggles.iter().map(|s| &s.0))
        .chain(found.iter().map(|f| &f.0))
        .chain(&brackets)
        .chain(words)
        .chain(&shown_ws)
    {
        cuts.extend([range.start.min(chars.len()), range.end.min(chars.len())]);
    }
    cuts.extend(guides.iter().flat_map(|&g| [g, g + 1]));
    let paired = match bracket_depth {
        Some(depth) => bracket_colors(&chars, depth, tokens, colors),
        None => Vec::new(),
    };
    cuts.extend(paired.iter().flat_map(|&(i, _)| [i, i + 1]));
    // Block and underline cursors style the char under them: it is its own piece.
    let on_char = opts.cursor.on_char();
    if on_char {
        cuts.extend(
            sels.iter()
                .filter(|s| (start..end).contains(&s.head))
                .map(|s| s.head - start + 1),
        );
    }
    // With word wrap this row shows only `seg` of the line.
    cuts.retain(|&c| seg.start <= c && c <= seg.end);
    cuts.extend([seg.start, seg.end]);
    cuts.sort_unstable();
    cuts.dedup();
    let last_row = seg.end >= chars.len();

    let mut pieces: Vec<Element<'a, M>> = Vec::new();
    let mut spans: Vec<text::Span<'a, (), Font>> = Vec::new();
    let bar = if opts.cursor == CursorStyle::LineThin {
        1
    } else {
        2
    };
    for (i, &cut) in cuts.iter().enumerate() {
        // A caret at a wrap point is drawn at the start of the next row.
        if !on_char && (cut < seg.end || last_row) && sels.iter().any(|s| s.head == start + cut) {
            pieces.push(paragraph(std::mem::take(&mut spans), opts));
            pieces.push(
                container(Space::new().width(bar).height(opts.line_height))
                    .style(move |_| filled(theme::colors().cursor))
                    .into(),
            );
        }
        let Some(&next) = cuts.get(i + 1) else {
            continue;
        };
        let (a, b) = (start + cut, start + next);
        let selected = sels
            .iter()
            .any(|s| !s.is_empty() && s.start() <= a && b <= s.end());
        let color = tokens
            .iter()
            .find(|(r, _)| r.contains(&cut))
            .map_or(colors.editor_fg, |(_, k)| colors.token(*k));
        let shown = shown_ws.iter().any(|r| r.start <= cut && next <= r.end)
            && (whitespace != Whitespace::Selection || selected);
        let guide = opts
            .guide
            .filter(|_| next == cut + 1 && guides.binary_search(&cut).is_ok());
        // LIMIT: tabs drawn as 4 cells; carets stay right because cuts are char-based.
        let mut piece = String::with_capacity(next - cut);
        for &c in &chars[cut..next] {
            match (c, shown, guide) {
                ('\t', _, Some(g)) => piece.extend([g, ' ', ' ', ' ']),
                (_, _, Some(g)) => piece.push(g),
                ('\t', true, None) => piece.push_str("\u{2192}   "),
                ('\t', false, None) => piece.push_str("    "),
                (' ', true, None) => piece.push('\u{b7}'),
                _ => piece.push(c),
            }
        }
        let pair = paired
            .iter()
            .find(|(i, _)| *i == cut && next == cut + 1)
            .map(|(_, c)| *c);
        let guide_color = || {
            let col: usize = chars[..cut]
                .iter()
                .map(|&c| if c == '\t' { 4 } else { 1 })
                .sum();
            if active_guide == Some(col) {
                colors.indent_guide_active
            } else {
                colors.indent_guide
            }
        };
        let fg = match (guide, shown, pair) {
            (Some(_), _, _) => guide_color(),
            (None, true, _) => colors.whitespace,
            (None, false, Some(c)) => c,
            (None, false, None) => color,
        };
        let segment = span(piece).color(fg);
        // The most severe diagnostic over this piece draws its line under it.
        let squiggle = squiggles
            .iter()
            .filter(|(r, _)| r.start <= cut && next <= r.end)
            .map(|(_, s)| *s)
            .min();
        let hit = found
            .iter()
            .filter(|(r, _)| r.start <= cut && next <= r.end)
            .map(|(_, current)| *current)
            .max();
        let covers = |r: &std::ops::Range<usize>| r.start <= cut && next <= r.end;
        let bracket = brackets.iter().any(covers);
        let segment = match (selected, hit, squiggle) {
            (true, _, _) => segment.background(colors.selection),
            (false, Some(true), _) => segment.background(colors.find_current),
            (false, Some(false), _) => segment.background(colors.find_match),
            _ if bracket => segment.background(colors.bracket_match),
            _ if words.iter().any(covers) => segment.background(word_bg),
            (false, None, Some(severity)) => segment.background(theme::squiggle(severity)),
            (false, None, None) => segment,
        };
        let segment = if bracket {
            segment.border(Border {
                color: colors.bracket_match_border,
                width: 1.0,
                radius: 0.0.into(),
            })
        } else {
            segment
        };
        let under_cursor = on_char && sels.iter().any(|s| s.head == a);
        spans.push(if under_cursor {
            cursor_on(segment, opts.cursor, colors)
        } else {
            segment
        });
    }
    // A block or underline cursor past the line's end sits on a space.
    if on_char && last_row && sels.iter().any(|s| s.head == end) {
        spans.push(cursor_on(span(" "), opts.cursor, colors));
    }
    // A blank line shorter than its block still shows the block's guides.
    if let (true, Some(g), 0) = (blank, opts.guide, seg.start) {
        let mut col = lead_cols;
        for target in (lead_cols.next_multiple_of(tab)..guide_limit).step_by(tab) {
            let color = if active_guide == Some(target) {
                colors.indent_guide_active
            } else {
                colors.indent_guide
            };
            let gap: String = std::iter::repeat_n(' ', target - col).collect();
            spans.push(span(format!("{gap}{g}")).color(color));
            col = target + 1;
        }
    }
    pieces.push(paragraph(spans, opts));
    row(pieces).height(opts.line_height).into()
}

/// The char under a block or underline cursor.
// LIMIT: underlines take the text's color, not editorCursor.foreground; iced
// spans have no underline color.
fn cursor_on<'a>(
    segment: text::Span<'a, (), Font>,
    style: CursorStyle,
    colors: &theme::Colors,
) -> text::Span<'a, (), Font> {
    match style {
        CursorStyle::Block => segment.background(colors.cursor).color(colors.editor_bg),
        CursorStyle::BlockOutline => segment.border(Border {
            color: colors.cursor,
            width: 1.0,
            radius: 0.0.into(),
        }),
        CursorStyle::Underline | CursorStyle::UnderlineThin => segment.underline(true),
        CursorStyle::Line | CursorStyle::LineThin => segment,
    }
}

fn is_blank(doc: &Document, line: usize) -> bool {
    doc.buffer()
        .line_text(line)
        .chars()
        .all(|c| c == ' ' || c == '\t')
}

fn paragraph<'a, M: 'a>(spans: Vec<text::Span<'a, (), Font>>, opts: Options) -> Element<'a, M> {
    rich_text(spans)
        .font(Font::MONOSPACE)
        .size(opts.font_size)
        .line_height(LineHeight::Absolute(opts.line_height.into()))
        .wrapping(Wrapping::None)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_lines_from_symbols() {
        use verdigris_application::{CompletionKind, DocumentSymbol};
        // impl at 2 (doc comment from 0) to 20, fn at 5 to 9, fn at 11 to 18.
        let sym = |name: &str, start: usize, line: usize, end: usize| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line, col: 4 },
            range: LineCol {
                line: start,
                col: 0,
            }..LineCol { line: end, col: 1 },
            depth: 0,
        };
        let symbols = [sym("S", 0, 2, 20), sym("a", 5, 5, 9), sym("b", 11, 11, 18)];
        assert_eq!(
            sticky_from_symbols(&symbols, 7, 5),
            [2, 5],
            "the name lines"
        );
        assert_eq!(sticky_from_symbols(&symbols, 10, 5), [2]);
        assert_eq!(sticky_from_symbols(&symbols, 2, 5), Vec::<usize>::new());
        assert_eq!(sticky_from_symbols(&symbols, 15, 1), [2], "outermost kept");
    }

    #[test]
    fn gutter_marker_lookup() {
        use LineChangeKind::*;
        let c = |kind, lines| LineChange { kind, lines };
        let changes = [
            c(Added, 0..2),
            c(Deleted, 4..4),
            c(Modified, 6..7),
            c(Deleted, 9..9),
        ];
        let at = |line| change_at(&changes, line, 9);
        let got: Vec<_> = (0..9).map(at).collect();
        assert_eq!(
            got,
            [
                Some(Added),
                Some(Added),
                None,
                None,
                Some(Deleted),
                None,
                Some(Modified),
                None,
                Some(Deleted)
            ]
        ); // the deletion at the end shows on the last line
        assert_eq!(change_at(&[], 0, 1), None);
    }

    #[test]
    fn typing_and_shortcuts() {
        let ch = |c: &str| Key::Character(c.into());
        assert_eq!(
            key_command(&ch("a"), Modifiers::empty(), Some("a")),
            Some(Command::Type("a".into()))
        );
        assert_eq!(
            key_command(&ch("z"), Modifiers::COMMAND, Some("z")),
            Some(Command::Undo)
        );
        assert_eq!(
            key_command(&ch("z"), Modifiers::COMMAND | Modifiers::SHIFT, None),
            Some(Command::Redo)
        );
        // Ctrl+<letter> that isn't an editing shortcut never types the letter.
        assert_eq!(key_command(&ch("q"), Modifiers::CTRL, Some("q")), None);
        // Control characters (e.g. from Ctrl+H on some layouts) are not text.
        assert_eq!(
            key_command(&ch("h"), Modifiers::empty(), Some("\u{8}")),
            None
        );
    }

    #[test]
    fn arrows_move_and_shift_extends() {
        let k = Key::Named(Named::ArrowRight);
        assert_eq!(
            key_command(&k, Modifiers::SHIFT, None),
            Some(Command::Move {
                motion: Motion::Right,
                extend: true
            })
        );
        let word = if cfg!(target_os = "macos") {
            Modifiers::ALT
        } else {
            Modifiers::CTRL
        };
        assert_eq!(
            key_command(&k, word, None),
            Some(Command::Move {
                motion: Motion::WordRight,
                extend: false
            })
        );
    }

    #[test]
    fn monospace_cell_width_is_measured() {
        // 14 px monospace fonts are ~7-9 px wide; 0 or a proportional fallback would break clicks.
        let w = measure_char_width(FONT_SIZE);
        assert!((5.0..12.0).contains(&w), "measured {w}");
    }

    #[test]
    fn visual_columns_map_to_chars_with_tabs() {
        assert_eq!(col_for_visual("abc", 0), 0);
        assert_eq!(col_for_visual("abc", 2), 2);
        assert_eq!(col_for_visual("abc", 9), 3); // past the end
        assert_eq!(col_for_visual("\tx", 2), 1); // inside a tab: after it
        assert_eq!(col_for_visual("\tx", 4), 1);
        assert_eq!(col_for_visual("\tx", 5), 2);
    }

    #[test]
    fn points_map_to_offsets() {
        let doc = Document::new("fn main() {\n    x\n}");
        let opts = Options {
            char_width: 10.0,
            font_size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            line_numbers: LineNumbers::On,
            whitespace: Whitespace::None,
            tab_size: 4,
            guide: None,
            cursor: CursorStyle::Line,
        };
        let at = |x: f32, y: f32| offset_at(&doc, &Rows::new(&doc), Point::new(x, y), opts);
        let x = |col: f32| (gutter_cols(3, LineNumbers::On) as f32 + col) * 10.0;
        assert_eq!(at(x(3.0), 5.0), 3); // line 0, col 3
        assert_eq!(at(x(3.4), 5.0), 3); // rounds to nearest boundary
        assert_eq!(at(x(99.0), LINE_HEIGHT + 1.0), 17); // past line end
        assert_eq!(at(0.0, LINE_HEIGHT * 50.0), 18); // below last line: its start
        assert_eq!(at(-5.0, -5.0), 0);
        // Without numbers the text starts further left, for clicks and carets alike.
        let off = Options {
            line_numbers: LineNumbers::Off,
            ..opts
        };
        assert_eq!(
            offset_at(&doc, &Rows::new(&doc), Point::new(70.0, 5.0), off),
            3
        );
        assert_eq!(
            cell_origin(&doc, &Rows::new(&doc), 3, off),
            Point::new(70.0, 0.0)
        );
    }

    #[test]
    fn box_selection_per_line() {
        let doc = Document::new("abcdef\nab\n\tabcd");
        assert_eq!(
            box_selection(&doc, (0, 1), (2, 5)),
            [(1, 5), (8, 9), (11, 12)],
            "the tab is 4 cells: column 5 is after `a`"
        );
        // Upwards: the same ranges, the dragged-to line last; a short line gets
        // an empty one at its end.
        assert_eq!(box_selection(&doc, (1, 4), (0, 2)), [(9, 9), (4, 2)]);
        let opts = Options {
            char_width: 10.0,
            font_size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            line_numbers: LineNumbers::On,
            whitespace: Whitespace::None,
            tab_size: 4,
            guide: None,
            cursor: CursorStyle::Line,
        };
        let x = (gutter_cols(3, LineNumbers::On) as f32 + 3.0) * 10.0;
        assert_eq!(
            grid_at(
                &doc,
                &Rows::new(&doc),
                Point::new(x, LINE_HEIGHT * 1.5),
                opts
            ),
            (1, 3)
        );
    }

    #[test]
    fn word_wrap_breaks_after_spaces() {
        let chars = |s: &str| s.chars().collect::<Vec<char>>();
        assert_eq!(wrap_points(&chars("short"), 10), [0]);
        assert_eq!(
            wrap_points(&chars("aaa bbb ccc"), 8),
            [0, 8],
            "after the space that fits"
        );
        assert_eq!(
            wrap_points(&chars("abcdefghij"), 4),
            [0, 4, 8],
            "no space: mid-word"
        );
        assert_eq!(wrap_points(&chars("\tab"), 4), [0, 1], "a tab is 4 cells");
        assert_eq!(wrap_points(&chars(""), 4), [0]);
    }

    #[test]
    fn wrapped_rows_map_lines_clicks_and_carets() {
        use verdigris_application::{Command, execute};
        //                          0         1         2
        //                          0123456789012345678901234567
        let mut doc = Document::new("aaa bbb ccc\nshort\nx {\n  y\n}\n");
        let rows = Rows::wrapped(&doc, 8);
        assert_eq!(rows.count(), 7, "the first line takes two rows");
        assert_eq!(
            (rows.row(0), rows.row(1), rows.line(1), rows.line(2)),
            (0, 2, 0, 1)
        );
        assert_eq!(rows.segment(&doc, 1), (0, 8..11));
        assert_eq!(
            rows.place(&doc, 8),
            (1, 8),
            "a wrap point starts the next row"
        );
        assert_eq!(rows.place(&doc, 7), (0, 0));
        let opts = Options {
            char_width: 10.0,
            font_size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            line_numbers: LineNumbers::On,
            whitespace: Whitespace::None,
            tab_size: 4,
            guide: None,
            cursor: CursorStyle::Line,
        };
        let gutter = gutter_cols(6, LineNumbers::On) as f32 * 10.0;
        let at = |x: f32, row: f32| Point::new(gutter + x * 10.0, (row + 0.5) * LINE_HEIGHT);
        assert_eq!(
            offset_at(&doc, &rows, at(1.0, 1.0), opts),
            9,
            "the second row of line 0"
        );
        assert_eq!(
            offset_at(&doc, &rows, at(50.0, 0.0), opts),
            7,
            "past a wrapped row: its end"
        );
        assert_eq!(
            cell_origin(&doc, &rows, 9, opts),
            Point::new(gutter + 10.0, LINE_HEIGHT)
        );
        // With a fold too: "  y" is hidden, rows keep counting right.
        execute(&mut doc, Command::FoldAll).unwrap();
        let rows = Rows::wrapped(&doc, 8);
        assert_eq!(rows.count(), 6);
        assert_eq!(
            (rows.row(3), rows.line(4)),
            (3, 4),
            "the hidden line sits on its fold's row"
        );
    }

    #[test]
    fn up_and_down_by_wrapped_rows() {
        let doc = Document::new("aaa bbb ccc\nshort\n");
        let rows = Rows::wrapped(&doc, 8);
        assert_eq!(
            rows.vertical(&doc, 1, true),
            9,
            "row 0 col 1 -> row 1 col 1"
        );
        assert_eq!(rows.vertical(&doc, 9, true), 13, "-> the next line, col 1");
        assert_eq!(rows.vertical(&doc, 13, false), 9, "and back up");
        assert_eq!(
            rows.vertical(&doc, 6, true),
            11,
            "past a short row's end: its end"
        );
        assert_eq!(rows.vertical(&doc, 2, false), 0, "above the first row");
        assert_eq!(rows.vertical(&doc, 18, true), 18, "below the last row");
    }

    #[test]
    fn rows_skip_folded_lines() {
        use verdigris_application::{Command, execute};
        let mut doc = Document::new("a {\n  b\n  c\n}\nd {\n  e\n}\n");
        assert_eq!(Rows::new(&doc).count(), 8);
        // Fold both blocks: lines 1-2 and 5 are hidden.
        execute(&mut doc, Command::FoldAll).unwrap();
        let rows = Rows::new(&doc);
        assert_eq!(rows.count(), 5);
        let drawn: Vec<usize> = (0..rows.count()).map(|r| rows.line(r)).collect();
        assert_eq!(drawn, [0, 3, 4, 6, 7]);
        assert_eq!(
            (0..8).map(|l| rows.row(l)).collect::<Vec<_>>(),
            [0, 0, 0, 1, 2, 2, 3, 4]
        );
        assert!(rows.folded(0) && rows.folded(4) && !rows.folded(3));
        assert_eq!(rows.line(99), 7, "past the end: the last line");
        // Clicks and carets use rows: row 1 is line 3 ("}").
        let opts = Options {
            char_width: 10.0,
            font_size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            line_numbers: LineNumbers::On,
            whitespace: Whitespace::None,
            tab_size: 4,
            guide: None,
            cursor: CursorStyle::Line,
        };
        let at = |row: f32| {
            offset_at(
                &doc,
                &Rows::new(&doc),
                Point::new(0.0, row * LINE_HEIGHT + 1.0),
                opts,
            )
        };
        assert_eq!(doc.buffer().line_col(at(1.0)).line, 3);
        assert_eq!(
            cell_origin(&doc, &Rows::new(&doc), at(2.0), opts).y,
            2.0 * LINE_HEIGHT
        );
        assert_eq!(
            gutter_line(
                &doc,
                &Rows::new(&doc),
                Point::new(5.0, 2.5 * LINE_HEIGHT),
                opts
            ),
            Some(4)
        );
        assert_eq!(
            gutter_line(
                &doc,
                &Rows::new(&doc),
                Point::new(500.0, 2.5 * LINE_HEIGHT),
                opts
            ),
            None
        );
    }

    #[test]
    fn sticky_lines_keep_their_token_colors() {
        let colors = theme::colors();
        let tokens = [(0..2, TokenKind::Keyword), (3..4, TokenKind::Function)];
        let spans = colored_spans("fn\tf() {", &tokens, &colors);
        let parts: Vec<(&str, iced::Color)> = spans
            .iter()
            .map(|s| (s.text.as_ref(), s.color.unwrap_or(iced::Color::BLACK)))
            .collect();
        assert_eq!(
            parts,
            [
                ("fn", colors.token(TokenKind::Keyword)),
                ("    ", colors.editor_fg),
                ("f", colors.token(TokenKind::Function)),
                ("() {", colors.editor_fg),
            ]
        );
        assert!(colored_spans("", &[], &colors).is_empty());
    }

    #[test]
    fn sticky_lines_are_the_enclosing_block_headers() {
        let doc = Document::new(
            "mod m {\n    fn f() {\n        if x {\n\n            a;\n        }\n    }\n}\nb\n",
        );
        assert_eq!(
            sticky_lines(&doc, 4, 5),
            [0, 1, 2],
            "a blank line looks below"
        );
        assert_eq!(sticky_lines(&doc, 4, 2), [0, 1], "the outermost first");
        assert_eq!(sticky_lines(&doc, 5, 5), [0, 1]);
        assert!(sticky_lines(&doc, 8, 5).is_empty(), "top level");
        assert!(sticky_lines(&doc, 99, 5).is_empty());
    }

    #[test]
    fn brackets_are_colored_by_depth() {
        let colors = theme::colors();
        let chars: Vec<char> = "f(a[\"(\"]) }".chars().collect();
        // The `(` inside the string keeps its color but still counts.
        let tokens = [(4..7, TokenKind::String)];
        let got = bracket_colors(&chars, 0, &tokens, &colors);
        let at = |i: usize| got.iter().find(|(j, _)| *j == i).map(|(_, c)| *c);
        assert_eq!(at(1), Some(colors.bracket_pair(0)));
        assert_eq!(at(3), Some(colors.bracket_pair(1)));
        assert_eq!(at(5), None, "in a string");
        assert_eq!(at(7), Some(colors.bracket_pair(2)), "closes the string's (");
        assert_eq!(at(8), Some(colors.bracket_pair(1)));
        assert_eq!(at(10), Some(colors.bracket_pair(0)));
        // A line starting inside a block; a closer with nothing open is red.
        let got = bracket_colors(&['}', '}'], 1, &[], &colors);
        assert_eq!(
            got,
            [(0, colors.bracket_pair(0)), (1, colors.bracket_unexpected)]
        );
    }

    #[test]
    fn brackets_match_at_every_cursor() {
        let mut doc = Document::new("f(a)\ng[b]\nh{c}\n");
        use verdigris_application::{Selection, Selections};
        let sels = vec![Selection::cursor(1), Selection::cursor(6)];
        doc.set_selections(Selections::new(sels).unwrap()).unwrap();
        assert_eq!(matched_brackets(&doc, 0..3), [1, 3, 6, 8]);
        // Off screen, only the primary (the last) still counts.
        assert_eq!(matched_brackets(&doc, 2..3), [6, 8]);
    }

    #[test]
    fn the_active_guide_is_the_cursors_block() {
        let doc = Document::new("fn a() {\n    if x {\n        y;\n\n        z;\n    }\n}\n");
        let at = |line| active_guide(&doc, line, 4, 0..8);
        assert_eq!(
            at(2),
            Some((4, 2..5)),
            "inside `if`: its guide, blank line included"
        );
        assert_eq!(at(1), Some((4, 2..5)), "on the `if`: the block it opens");
        assert_eq!(at(0), Some((0, 1..6)));
        assert_eq!(at(6), None, "top level");
    }

    #[test]
    fn indent_guides_stand_at_each_level() {
        let chars = |s: &str| s.chars().collect::<Vec<char>>();
        assert_eq!(leading(&chars("    x")), (4, 4));
        assert_eq!(leading(&chars("\t  x")), (6, 3));
        assert_eq!(leading(&chars("")), (0, 0));
        let lead = chars("        ");
        assert_eq!(guide_chars(&lead, 4, 8), [0, 4]);
        assert_eq!(guide_chars(&lead, 4, 5), [0, 4]);
        assert_eq!(guide_chars(&lead, 4, 4), [0], "none where the text starts");
        assert_eq!(guide_chars(&lead, 2, 8), [0, 2, 4, 6]);
        assert_eq!(guide_chars(&chars("\t\t"), 4, 8), [0, 1]);
        // Blank lines follow the deeper neighbour, so a block's guides run through.
        let doc = Document::new("fn a() {\n    x;\n\n        y;\n\n}\n");
        assert_eq!(blank_indent(&doc, 2), 8);
        assert_eq!(blank_indent(&doc, 4), 8);
        assert_eq!(blank_indent(&Document::new("\n\n"), 0), 0);
        // The system's monospace font draws one of the glyphs one cell wide.
        let cell = measure_char_width(FONT_SIZE);
        assert!(guide_glyph(FONT_SIZE, cell).is_some());
        assert_eq!(
            guide_glyph(FONT_SIZE, cell + 1.0),
            None,
            "never off the grid"
        );
    }

    #[test]
    fn line_number_modes() {
        let label = |line, mode| line_label(line, 12, mode);
        assert_eq!(label(4, LineNumbers::On), "5");
        assert_eq!(label(4, LineNumbers::Off), "");
        assert_eq!(label(4, LineNumbers::Relative), "8");
        assert_eq!(label(15, LineNumbers::Relative), "3");
        assert_eq!(label(12, LineNumbers::Relative), "13"); // the cursor's line
        assert_eq!(label(19, LineNumbers::Interval), "20");
        assert_eq!(label(18, LineNumbers::Interval), "");
        assert_eq!(label(12, LineNumbers::Interval), "13");
    }

    #[test]
    fn whitespace_modes_pick_runs() {
        let chars: Vec<char> = "  a b\t c  ".chars().collect();
        let runs = |mode| visible_whitespace(&chars, mode);
        assert!(runs(Whitespace::None).is_empty());
        assert_eq!(runs(Whitespace::All), [0..2, 3..4, 5..7, 8..10]);
        assert_eq!(runs(Whitespace::Selection), runs(Whitespace::All));
        // Single spaces between words are left out; tabs and runs stay.
        assert_eq!(runs(Whitespace::Boundary), [0..2, 5..7, 8..10]);
        assert_eq!(runs(Whitespace::Trailing).first(), Some(&(8..10)));
        assert_eq!(runs(Whitespace::Trailing).len(), 1);
        assert!(visible_whitespace(&[], Whitespace::All).is_empty());
    }

    #[test]
    fn line_height_follows_the_font_size_as_in_vs_code() {
        assert_eq!(line_height_for(FONT_SIZE), LINE_HEIGHT);
        assert_eq!(line_height_for(20.0), 27.0);
        assert_eq!(line_height_for(10.0), 14.0);
        assert!(measure_char_width(20.0) > measure_char_width(FONT_SIZE));
    }

    #[test]
    fn scroll_target_scrolls_minimally() {
        assert_eq!(scroll_target(5, 0.0, 400.0, LINE_HEIGHT), None); // visible
        assert_eq!(scroll_target(0, 100.0, 400.0, LINE_HEIGHT), Some(0.0)); // above: align top
        assert_eq!(
            scroll_target(30, 0.0, 400.0, LINE_HEIGHT),
            Some(30.0 * LINE_HEIGHT + LINE_HEIGHT - 400.0)
        ); // below
    }
}
