//! Drawing the integrated terminal and turning iced keys into terminal keys.
//! One `rich_text` per row (like editor lines); colors come from the theme's
//! `terminal.*` keys, the 256-color cube and truecolor from the program.

use iced::font::{Style as FontStyle, Weight};
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::widget::text::{LineHeight, Span, Wrapping};
use iced::widget::{column, container, rich_text, span};
use iced::{Color, Element, Font, Length};
use verdigris_terminal::{Color as TermColor, Mods, Run, Terminal};

use crate::editor::{FONT_SIZE, LINE_HEIGHT};
use crate::theme::{self, Colors};

/// The cell boundary nearest `p` (in the terminal area's coordinates), within
/// a `rows` x `cols` grid: rows from the line height, columns rounded to the
/// nearest edge, so a press between two characters selects from there.
pub fn cell_at(p: iced::Point, char_width: f32, (rows, cols): (u16, u16)) -> (u16, u16) {
    let row = (p.y / LINE_HEIGHT)
        .floor()
        .clamp(0.0, f32::from(rows.saturating_sub(1)));
    let col = (p.x / char_width.max(1.0))
        .round()
        .clamp(0.0, f32::from(cols));
    (row as u16, col as u16)
}

/// Rows that fit `height` and columns that fit `width` for a cell `char_width` wide.
pub fn grid(width: f32, height: f32, char_width: f32) -> (u16, u16) {
    let rows = (height / LINE_HEIGHT).floor().clamp(1.0, 500.0) as u16;
    let cols = (width / char_width.max(1.0)).floor().clamp(1.0, 1000.0) as u16;
    (rows, cols)
}

pub fn view<'a, M: 'a>(term: &Terminal, focused: bool) -> Element<'a, M> {
    let c = theme::colors();
    let rows = term.lines(focused).into_iter().map(|runs| {
        let spans: Vec<Span<'a, (), Font>> = runs.iter().map(|run| styled(run, &c)).collect();
        container(
            rich_text(spans)
                .font(Font::MONOSPACE)
                .size(FONT_SIZE)
                .line_height(LineHeight::Absolute(LINE_HEIGHT.into()))
                .wrapping(Wrapping::None),
        )
        .height(LINE_HEIGHT)
        .into()
    });
    container(column(rows))
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
}

fn color(c: TermColor, theme: &Colors, default: Color) -> Color {
    match c {
        TermColor::Default => default,
        TermColor::Indexed(i @ 0..=15) => theme.ansi(i),
        TermColor::Indexed(i) => {
            let (r, g, b) = verdigris_terminal::xterm_color(i);
            Color::from_rgb8(r, g, b)
        }
        TermColor::Rgb(r, g, b) => Color::from_rgb8(r, g, b),
    }
}

fn styled<'a>(run: &Run, c: &Colors) -> Span<'a, (), Font> {
    let s = &run.style;
    // VS Code's terminal.integrated.drawBoldTextInBrightColors (on by default).
    let fg = match s.fg {
        TermColor::Indexed(i @ 0..=7) if s.bold => TermColor::Indexed(i + 8),
        other => other,
    };
    let mut fg = color(fg, c, c.terminal_fg);
    let mut bg = (s.bg != TermColor::Default).then(|| color(s.bg, c, c.terminal_bg));
    if s.inverse {
        let old_fg = fg;
        fg = bg.unwrap_or(c.terminal_bg);
        bg = Some(old_fg);
    }
    if s.selected {
        bg = Some(c.terminal_selection);
    }
    if s.cursor {
        fg = c.terminal_bg;
        bg = Some(c.terminal_cursor);
    }
    let font = Font {
        weight: if s.bold { Weight::Bold } else { Weight::Normal },
        style: if s.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..Font::MONOSPACE
    };
    let piece = span(run.text.clone())
        .color(fg)
        .font(font)
        .underline(s.underline);
    match bg {
        Some(bg) => piece.background(bg),
        None => piece,
    }
}

/// The terminal key for an iced key press, or `None` for keys it ignores.
pub fn key(key: &Key, m: Modifiers, text: Option<&str>) -> Option<(verdigris_terminal::Key, Mods)> {
    use verdigris_terminal::Key as T;
    let mods = Mods {
        ctrl: m.control(),
        alt: m.alt(),
        shift: m.shift(),
    };
    let named = match key {
        Key::Named(n) => match n {
            Named::Enter => T::Enter,
            Named::Backspace => T::Backspace,
            Named::Tab => T::Tab,
            Named::Escape => T::Escape,
            Named::ArrowUp => T::Up,
            Named::ArrowDown => T::Down,
            Named::ArrowLeft => T::Left,
            Named::ArrowRight => T::Right,
            Named::Home => T::Home,
            Named::End => T::End,
            Named::PageUp => T::PageUp,
            Named::PageDown => T::PageDown,
            Named::Insert => T::Insert,
            Named::Delete => T::Delete,
            Named::Space => T::Text(" ".into()),
            Named::F1 => T::F(1),
            Named::F2 => T::F(2),
            Named::F3 => T::F(3),
            Named::F4 => T::F(4),
            Named::F5 => T::F(5),
            Named::F6 => T::F(6),
            Named::F7 => T::F(7),
            Named::F8 => T::F(8),
            Named::F9 => T::F(9),
            Named::F10 => T::F(10),
            Named::F11 => T::F(11),
            Named::F12 => T::F(12),
            _ => return None,
        },
        // With Ctrl or Alt the key itself matters (Ctrl+C), otherwise the typed
        // text (it carries Shift and the keyboard layout).
        Key::Character(c) if mods.ctrl || mods.alt => T::Text(c.to_string()),
        Key::Character(c) => T::Text(text.map_or_else(|| c.to_string(), str::to_string)),
        Key::Unidentified => T::Text(text?.to_string()),
    };
    Some((named, mods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use verdigris_terminal::{Key as T, Style};

    #[test]
    fn points_become_cell_boundaries() {
        let p = |x, y| iced::Point::new(x, y);
        assert_eq!(cell_at(p(0.0, 0.0), 8.0, (10, 40)), (0, 0));
        assert_eq!(
            cell_at(p(13.0, LINE_HEIGHT * 2.5), 8.0, (10, 40)),
            (2, 2),
            "nearest edge"
        );
        assert_eq!(cell_at(p(-5.0, 9999.0), 8.0, (10, 40)), (9, 0), "clamped");
        assert_eq!(
            cell_at(p(9999.0, 0.0), 8.0, (10, 40)),
            (0, 40),
            "after the last column"
        );
    }

    #[test]
    fn panel_sizes_become_rows_and_columns() {
        assert_eq!(grid(800.0, 10.0 * LINE_HEIGHT + 3.0, 8.0), (10, 100));
        assert_eq!(grid(0.0, 0.0, 8.0), (1, 1), "never zero-sized");
        assert_eq!(grid(100.0, 100.0, 0.0), (5, 100), "no division by zero");
    }

    #[test]
    fn iced_keys_map_to_terminal_keys() {
        let ch = |c: &str| Key::Character(c.into());
        assert_eq!(
            key(&ch("a"), Modifiers::SHIFT, Some("A")).map(|k| k.0),
            Some(T::Text("A".into()))
        );
        let (k, m) = key(&ch("c"), Modifiers::CTRL, Some("\u{3}")).unwrap();
        assert_eq!((k, m.ctrl), (T::Text("c".into()), true));
        assert_eq!(
            key(&Key::Named(Named::ArrowUp), Modifiers::empty(), None).map(|k| k.0),
            Some(T::Up)
        );
        assert_eq!(
            key(&Key::Named(Named::Space), Modifiers::empty(), Some(" ")).map(|k| k.0),
            Some(T::Text(" ".into()))
        );
        assert_eq!(key(&Key::Named(Named::Shift), Modifiers::SHIFT, None), None);
        assert_eq!(key(&Key::Unidentified, Modifiers::empty(), None), None);
    }

    fn run(style: Style) -> Run {
        Run {
            col: 0,
            text: "x".into(),
            style,
        }
    }

    #[test]
    fn run_colors_follow_the_theme() {
        let c = theme::colors();
        let plain = styled(&run(Style::default()), &c);
        assert_eq!(plain.color, Some(c.terminal_fg));
        assert!(
            plain.highlight.is_none(),
            "default background is not painted"
        );
        let bold_red = styled(
            &run(Style {
                fg: TermColor::Indexed(1),
                bold: true,
                ..Style::default()
            }),
            &c,
        );
        assert_eq!(bold_red.color, Some(c.ansi_bright_red), "bold is bright");
        let cube = styled(
            &run(Style {
                fg: TermColor::Indexed(196),
                ..Style::default()
            }),
            &c,
        );
        assert_eq!(cube.color, Some(Color::from_rgb8(255, 0, 0)));
        let inverse = styled(
            &run(Style {
                inverse: true,
                ..Style::default()
            }),
            &c,
        );
        assert_eq!(inverse.color, Some(c.terminal_bg));
        let cursor = styled(
            &run(Style {
                cursor: true,
                fg: TermColor::Rgb(1, 2, 3),
                ..Style::default()
            }),
            &c,
        );
        assert_eq!(cursor.color, Some(c.terminal_bg));
        assert!(cursor.highlight.is_some());
        let selected = styled(
            &run(Style {
                selected: true,
                ..Style::default()
            }),
            &c,
        );
        assert_eq!(
            selected.highlight.map(|h| h.background),
            Some(iced::Background::Color(c.terminal_selection))
        );
    }
}
