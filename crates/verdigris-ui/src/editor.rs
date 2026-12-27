//! The text area: key-to-command mapping and the virtualized line view.

use iced::keyboard::{Key, Modifiers, key::Named};
use iced::widget::scrollable::Viewport;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Background, Color, Element, Font, Length};
use verdigris_application::{Command, Document, LineCol, Motion};

pub const LINE_HEIGHT: f32 = 20.0;
pub const FONT_SIZE: f32 = 14.0;
pub const SCROLL_ID: &str = "editor";
const FG: Color = Color::from_rgb8(0xe2, 0xe8, 0xf0);
const DIM: Color = Color::from_rgb8(0x64, 0x74, 0x8b);
const SELECTION: Color = Color::from_rgb8(0x13, 0x4e, 0x4a);
const CARET: Color = Color::from_rgb8(0x2d, 0xd4, 0xbf);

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
            Named::Tab if !m.control() => Some(Command::Type("    ".into())),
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

/// Scroll offset to keep `line` visible, scrolling as little as possible;
/// `None` when it already is.
pub fn scroll_target(line: usize, top: f32, height: f32) -> Option<f32> {
    let y = line as f32 * LINE_HEIGHT;
    if y < top {
        Some(y)
    } else if y + LINE_HEIGHT > top + height {
        Some(y + LINE_HEIGHT - height)
    } else {
        None
    }
}

/// Only the visible lines exist as widgets; spacers stand in for the rest.
pub fn view<'a, M: Clone + 'a>(
    doc: &'a Document,
    top: f32,
    height: f32,
    on_scroll: impl Fn(Viewport) -> M + 'a,
) -> Element<'a, M> {
    let lines = doc.buffer().len_lines();
    let first = ((top / LINE_HEIGHT).floor() as usize).min(lines);
    let last = (first + (height / LINE_HEIGHT).ceil() as usize + 2).min(lines);
    let gutter = lines.to_string().len();
    let body = column![
        Space::new().height(first as f32 * LINE_HEIGHT),
        column((first..last).map(|line| {
            row![
                mono(format!(" {:>gutter$}  ", line + 1)).color(DIM),
                render_line(doc, line)
            ]
            .into()
        })),
        Space::new().height((lines - last) as f32 * LINE_HEIGHT),
    ];
    scrollable(body)
        .id(SCROLL_ID)
        .on_scroll(on_scroll)
        .height(Length::Fill)
        .width(Length::Fill)
        .into()
}

pub fn mono<'a>(s: String) -> iced::widget::Text<'a> {
    text(s)
        .font(Font::MONOSPACE)
        .size(FONT_SIZE)
        .line_height(LineHeight::Absolute(LINE_HEIGHT.into()))
        .wrapping(Wrapping::None)
}

pub fn filled(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        ..Default::default()
    }
}

/// One visual line: text split at selection edges, carets between segments.
fn render_line<'a, M: 'a>(doc: &'a Document, line: usize) -> Element<'a, M> {
    let buffer = doc.buffer();
    let start = buffer.char_at(LineCol { line, col: 0 });
    let chars: Vec<char> = buffer.line_text(line).chars().collect();
    let end = start + chars.len();
    let sels = doc.selections().as_slice();

    let mut cuts = vec![0, chars.len()];
    for s in sels {
        cuts.extend(
            [s.start(), s.end(), s.head]
                .into_iter()
                .filter(|p| (start..=end).contains(p))
                .map(|p| p - start),
        );
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut parts: Vec<Element<'a, M>> = Vec::new();
    for (i, &cut) in cuts.iter().enumerate() {
        if sels.iter().any(|s| s.head == start + cut) {
            parts.push(
                container(Space::new().width(2).height(LINE_HEIGHT))
                    .style(|_| filled(CARET))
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
        // LIMIT: tabs drawn as 4 spaces; carets stay right because cuts are char-based.
        let segment = mono(
            chars[cut..next]
                .iter()
                .collect::<String>()
                .replace('\t', "    "),
        )
        .color(FG);
        parts.push(if selected {
            container(segment).style(|_| filled(SELECTION)).into()
        } else {
            segment.into()
        });
    }
    row(parts).height(LINE_HEIGHT).into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn scroll_target_scrolls_minimally() {
        assert_eq!(scroll_target(5, 0.0, 400.0), None); // visible
        assert_eq!(scroll_target(0, 100.0, 400.0), Some(0.0)); // above: align top
        assert_eq!(
            scroll_target(30, 0.0, 400.0),
            Some(30.0 * LINE_HEIGHT + LINE_HEIGHT - 400.0)
        ); // below
    }
}
