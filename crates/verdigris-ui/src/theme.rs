//! VS Code "Dark Modern" look. Colors come from the VS Code sources, not guesses:
//! extensions/theme-defaults/themes/dark_modern.json (and the dark_plus/dark_vs
//! files it includes), with unset keys taken from the defaults registered in
//! src/vs/platform/theme/common/colors/*.ts.

use iced::widget::{button, container, text};
use iced::{Background, Border, Color, Font};

const fn rgb(hex: u32) -> Color {
    Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// titleBar / activityBar / sideBar / panel / statusBar / inactive tab background.
pub const CHROME: Color = rgb(0x181818);
/// titleBar.border, sideBar.border, panel.border, tab.border, statusBar.border.
pub const BORDER: Color = rgb(0x2b2b2b);
pub const EDITOR_BG: Color = rgb(0x1f1f1f);
pub const FG: Color = rgb(0xcccccc);
pub const TAB_ACTIVE_FG: Color = rgb(0xffffff);
pub const TAB_INACTIVE_FG: Color = rgb(0x9d9d9d);
pub const ACTIVITY_FG: Color = rgb(0xd7d7d7);
pub const ACTIVITY_INACTIVE_FG: Color = rgb(0x868686);
/// focusBorder, activityBar.activeBorder, tab.activeBorderTop, panelTitle.activeBorder.
pub const ACCENT: Color = rgb(0x0078d4);
pub const LINE_NUMBER: Color = rgb(0x6e7681);
pub const LINE_NUMBER_ACTIVE: Color = rgb(0xcccccc);
pub const LINE_HIGHLIGHT_BORDER: Color = rgb(0x282828);
pub const SELECTION: Color = rgb(0x264f78);
pub const CURSOR: Color = rgb(0xaeafad);
pub const LIST_ACTIVE: Color = rgb(0x04395e);
pub const LIST_HOVER: Color = rgb(0x2a2d2e);
pub const LIST_HIGHLIGHT: Color = rgb(0x2aaaff);
pub const INPUT_BG: Color = rgb(0x313131);
pub const INPUT_BORDER: Color = rgb(0x3c3c3c);
pub const QUICK_INPUT_BG: Color = rgb(0x222222);
pub const WIDGET_BORDER: Color = rgb(0x313131);
pub const MENU_BG: Color = rgb(0x1f1f1f);
/// editor.findMatchHighlightBackground (#EA5C0055).
pub const FIND_MATCH: Color = Color::from_rgba8(0xea, 0x5c, 0x00, 0x55 as f32 / 255.0);
pub const DESCRIPTION_FG: Color = rgb(0x9d9d9d);

/// The app theme: the window is cleared to the editor background, so the
/// editor and the window need no background fills of their own. Fills under
/// the scrolling text are repainted every frame on the CPU renderer.
pub fn palette() -> iced::theme::Palette {
    iced::theme::Palette {
        background: EDITOR_BG,
        text: FG,
        primary: ACCENT,
        // Used only by iced's built-in widget styles; VS Code's test/warning/error hues.
        success: rgb(0x73c991),
        warning: rgb(0xcca700),
        danger: rgb(0xf14c4c),
    }
}

/// Codicons (CC BY 4.0, see assets/CODICONS-LICENSE.md), loaded in `main`.
pub const ICON_FONT: Font = Font::with_name("codicon");

/// Code points from @vscode/codicons 0.0.46-24 (dist/codicon.csv).
pub mod glyph {
    pub const FILES: char = '\u{eaf0}';
    pub const SEARCH: char = '\u{ea6d}';
    pub const CHEVRON_RIGHT: char = '\u{eab6}';
    pub const CHEVRON_DOWN: char = '\u{eab4}';
    pub const CLOSE: char = '\u{ea76}';
    pub const DIRTY: char = '\u{ea71}';
    pub const SIDEBAR: char = '\u{ebf3}';
    pub const PANEL: char = '\u{ebf2}';
    pub const REPLACE_ALL: char = '\u{eb3c}';
    pub const SOURCE_CONTROL: char = '\u{ea68}';
    pub const BRANCH: char = '\u{ec6f}';
    pub const ADD: char = '\u{ea60}';
    pub const REMOVE: char = '\u{eb3b}';
    pub const CHECK: char = '\u{eab2}';
    pub const REFRESH: char = '\u{eb37}';
    pub const DIFF: char = '\u{eae1}';
    pub const SYMBOL_METHOD: char = '\u{ea8c}';
    pub const SYMBOL_FIELD: char = '\u{eb5f}';
    pub const SYMBOL_VARIABLE: char = '\u{ea88}';
    pub const SYMBOL_CLASS: char = '\u{eb5b}';
    pub const SYMBOL_INTERFACE: char = '\u{eb61}';
    pub const SYMBOL_ENUM: char = '\u{ea95}';
    pub const SYMBOL_CONSTANT: char = '\u{eb5d}';
    pub const SYMBOL_NAMESPACE: char = '\u{ea8b}';
    pub const SYMBOL_KEYWORD: char = '\u{eb62}';
    pub const SYMBOL_SNIPPET: char = '\u{eb66}';
    pub const SYMBOL_MISC: char = '\u{eb63}';
    pub const ERROR: char = '\u{ea87}';
    pub const WARNING: char = '\u{ea6c}';
    pub const INFO: char = '\u{ea74}';
    pub const GO_TO_FILE: char = '\u{ea94}';
}

pub fn icon<'a>(glyph: char, size: impl Into<iced::Pixels>) -> text::Text<'a> {
    text(glyph.to_string()).font(ICON_FONT).size(size)
}

pub fn filled(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        ..Default::default()
    }
}

pub fn bordered(background: Color, border: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(background)),
        border: Border {
            color: border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

/// Flat, borderless button: list rows, menu items, icon buttons.
pub fn flat(selected: bool, status: button::Status, text_color: Color) -> button::Style {
    let background = match (selected, status) {
        (true, _) => Some(Background::Color(LIST_ACTIVE)),
        (false, button::Status::Hovered | button::Status::Pressed) => {
            Some(Background::Color(LIST_HOVER))
        }
        _ => None,
    };
    button::Style {
        background,
        text_color,
        ..Default::default()
    }
}

/// Token colors from VS Code's dark_plus/dark_vs `tokenColors` (inherited by
/// Dark Modern), matched to the closest TextMate scope.
pub fn token_color(kind: verdigris_application::TokenKind) -> Color {
    use verdigris_application::TokenKind as K;
    match kind {
        K::Comment => rgb(0x6a9955),                // comment
        K::String => rgb(0xce9178),                 // string
        K::Escape => rgb(0xd7ba7d),                 // constant.character.escape
        K::Number => rgb(0xb5cea8),                 // constant.numeric
        K::Keyword | K::Builtin => rgb(0x569cd6),   // keyword, constant.language, variable.language
        K::Function => rgb(0xdcdcaa),               // entity.name.function
        K::Type => rgb(0x4ec9b0),                   // entity.name.type
        K::Variable | K::Property => rgb(0x9cdcfe), // variable, support.type.property-name
        K::Constant => rgb(0x4fc1ff),               // variable.other.constant
        K::Operator => rgb(0xd4d4d4),               // keyword.operator
        K::Label => rgb(0xc8c8c8),                  // entity.name.label
    }
}

/// gitDecoration.*ResourceForeground defaults from VS Code's git extension.
/// editorWidget.background (Dark Modern) and editorWidget.border.
pub const WIDGET_BG: Color = rgb(0x202020);
pub const WIDGET_EDGE: Color = rgb(0x454545);

/// Completion icon and its symbolIcon.*Foreground color (VS Code defaults;
/// constants, modules, keywords and snippets use the plain foreground).
pub fn completion_icon(kind: verdigris_application::CompletionKind) -> (char, Color) {
    use verdigris_application::CompletionKind as K;
    let purple = rgb(0xb180d7);
    let blue = rgb(0x75beff);
    let orange = rgb(0xee9d28);
    match kind {
        K::Function => (glyph::SYMBOL_METHOD, purple),
        K::Field => (glyph::SYMBOL_FIELD, blue),
        K::Variable => (glyph::SYMBOL_VARIABLE, blue),
        K::Type => (glyph::SYMBOL_CLASS, orange),
        K::Interface => (glyph::SYMBOL_INTERFACE, blue),
        K::Enum => (glyph::SYMBOL_ENUM, orange),
        K::Constant => (glyph::SYMBOL_CONSTANT, FG),
        K::Module => (glyph::SYMBOL_NAMESPACE, FG),
        K::Keyword => (glyph::SYMBOL_KEYWORD, FG),
        K::Snippet => (glyph::SYMBOL_SNIPPET, FG),
        K::Other => (glyph::SYMBOL_MISC, FG),
    }
}

/// editorError/Warning/Info.foreground (also the Problems panel icons).
pub const ERROR: Color = rgb(0xf14c4c);
pub const WARNING: Color = rgb(0xcca700);
pub const INFO: Color = rgb(0x59a4f9);

/// A 2px line in the severity's color (editorError/Warning/Info.foreground) at
/// the bottom of a text span: a gradient, so the text keeps its own color.
// LIMIT: straight, not wavy like VS Code's squiggles.
pub fn squiggle(severity: verdigris_application::Severity) -> Background {
    use verdigris_application::Severity as S;
    let color = match severity {
        S::Error => ERROR,
        S::Warning => WARNING,
        S::Information | S::Hint => INFO,
    };
    let clear = Color::TRANSPARENT;
    // Pointing down: offset 0 is the top of the line, 1 the bottom.
    Background::Gradient(iced::Gradient::Linear(
        iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
            .add_stop(0.0, clear)
            .add_stop(0.86, clear)
            .add_stop(0.86, color)
            .add_stop(0.96, color)
            .add_stop(0.96, clear)
            .add_stop(1.0, clear),
    ))
}

/// diffEditor.insertedLineBackground / removedLineBackground (VS Code defaults).
pub const DIFF_INSERTED: Color = Color::from_rgba8(155, 185, 85, 0.2);
pub const DIFF_REMOVED: Color = Color::from_rgba8(255, 0, 0, 0.2);

/// editorGutter.{added,modified,deleted}Background (Dark Modern).
pub fn gutter_color(kind: verdigris_application::LineChangeKind) -> Color {
    use verdigris_application::LineChangeKind as K;
    match kind {
        K::Added => rgb(0x2ea043),
        K::Modified => rgb(0x0078d4),
        K::Deleted => rgb(0xf85149),
    }
}

pub fn git_color(kind: verdigris_application::ChangeKind) -> Color {
    use verdigris_application::ChangeKind as K;
    match kind {
        K::Modified => rgb(0xe2c08d),
        K::Added => rgb(0x81b88b),
        K::Deleted => rgb(0xc74e39),
        K::Renamed | K::Untracked => rgb(0x73c991),
        K::Conflicted => rgb(0xe4676b),
    }
}
