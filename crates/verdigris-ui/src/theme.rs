//! Workbench colors from the active VS Code color theme (ADR-0007). Each
//! color reads the theme's keys in order and falls back to VS Code's own
//! registry default for the theme's kind (src/vs/platform/theme/common/colors/*.ts,
//! src/vs/workbench/common/theme.ts), so a theme that sets few keys still
//! looks like it does in VS Code. Dark Modern, bundled, is the default.

use std::sync::{Arc, LazyLock, RwLock};

use iced::widget::{button, container, text};
use iced::{Background, Border, Color, Font};
use verdigris_extensions::{ColorTheme, Rgba};

const fn rgb(hex: u32) -> Color {
    Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn from_rgba(c: Rgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, f32::from(c.a) / 255.0)
}

fn alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

/// (dark default, light default). High contrast themes use the dark or light column.
// LIMIT: VS Code has separate hcDark/hcLight defaults; its HC themes set nearly every key.
type Fallback = (Color, Color);

const fn dl(dark: u32, light: u32) -> Fallback {
    (rgb(dark), rgb(light))
}

fn same(c: Color) -> Fallback {
    (c, c)
}

macro_rules! colors {
    ($( $(#[$doc:meta])* $field:ident: [$($key:literal),+] or $fallback:expr; )*) => {
        /// The resolved colors of one theme.
        #[derive(Debug, Clone, PartialEq)]
        pub struct Colors {
            $( $(#[$doc])* pub $field: Color, )*
            /// Indexed by `token_index`.
            pub tokens: [Color; TOKEN_SCOPES.len()],
        }

        /// Fields resolve in order, so a fallback may use the ones above it.
        fn resolve_workbench(theme: &ColorTheme) -> Colors {
            let light = theme.kind.is_light();
            $(
                let $field = [$($key),+]
                    .iter()
                    .find_map(|k| theme.color(k))
                    .map(from_rgba)
                    .unwrap_or_else(|| {
                        let (dark, lightc): Fallback = $fallback;
                        if light { lightc } else { dark }
                    });
            )*
            Colors { $($field,)* tokens: [Color::BLACK; TOKEN_SCOPES.len()] }
        }
    };
}

/// `a` moved `t` of the way to `b` (opaque).
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let m = |x: f32, y: f32| x + (y - x) * t;
    Color::from_rgb(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

pub fn resolve(theme: &ColorTheme) -> Colors {
    let mut colors = resolve_workbench(theme);
    colors.tokens = TOKEN_SCOPES.map(|scopes| {
        scopes
            .iter()
            .find_map(|s| theme.token_foreground(s))
            .map_or(colors.editor_fg, from_rgba)
    });
    colors
}

colors! {
    editor_bg: ["editor.background"] or dl(0x1e1e1e, 0xffffff);
    fg: ["foreground"] or dl(0xcccccc, 0x616161);
    editor_fg: ["editor.foreground"] or dl(0xbbbbbb, 0x333333);
    description_fg: ["descriptionForeground"] or (alpha(fg, 0.7), rgb(0x717171));
    /// focusBorder: focused inputs.
    accent: ["focusBorder"] or dl(0x007fd4, 0x0090f1);
    /// Separators between parts (side bar, panel, title and status bars).
    border: ["sideBar.border", "panel.border", "editorGroup.border"] or dl(0x444444, 0xe7e7e7);
    title_bg: ["titleBar.activeBackground"] or dl(0x3c3c3c, 0xdddddd);
    title_fg: ["titleBar.activeForeground"] or dl(0xcccccc, 0x333333);
    activity_bg: ["activityBar.background"] or dl(0x333333, 0x2c2c2c);
    activity_fg: ["activityBar.foreground"] or dl(0xffffff, 0xffffff);
    activity_inactive_fg: ["activityBar.inactiveForeground"] or same(alpha(activity_fg, 0.4));
    activity_indicator: ["activityBar.activeBorder"] or same(activity_fg);
    badge_bg: ["activityBarBadge.background"] or dl(0x007acc, 0x007acc);
    badge_fg: ["activityBarBadge.foreground"] or dl(0xffffff, 0xffffff);
    button_bg: ["button.background"] or dl(0x0e639c, 0x007acc);
    button_fg: ["button.foreground"] or dl(0xffffff, 0xffffff);
    button_hover_bg: ["button.hoverBackground"] or same(button_bg);
    sidebar_bg: ["sideBar.background"] or dl(0x252526, 0xf3f3f3);
    sidebar_fg: ["sideBar.foreground"] or same(fg);
    panel_bg: ["panel.background"] or same(editor_bg);
    panel_title_fg: ["panelTitle.activeForeground"] or dl(0xe7e7e7, 0x424242);
    panel_title_inactive_fg: ["panelTitle.inactiveForeground"]
        or (alpha(panel_title_fg, 0.6), alpha(panel_title_fg, 0.75));
    panel_title_border: ["panelTitle.activeBorder"] or same(panel_title_fg);
    status_bg: ["statusBar.background"] or dl(0x007acc, 0x007acc);
    status_fg: ["statusBar.foreground"] or dl(0xffffff, 0xffffff);
    tabs_bg: ["editorGroupHeader.tabsBackground"] or dl(0x252526, 0xf3f3f3);
    tab_active_bg: ["tab.activeBackground"] or same(editor_bg);
    tab_active_fg: ["tab.activeForeground"] or dl(0xffffff, 0x333333);
    tab_inactive_bg: ["tab.inactiveBackground"] or dl(0x2d2d2d, 0xececec);
    tab_inactive_fg: ["tab.inactiveForeground"]
        or (alpha(tab_active_fg, 0.5), alpha(tab_active_fg, 0.7));
    tab_active_border_top: ["tab.activeBorderTop"] or same(Color::TRANSPARENT);
    breadcrumb_fg: ["breadcrumb.foreground"] or same(alpha(fg, 0.8));
    line_number: ["editorLineNumber.foreground"] or dl(0x858585, 0x237893);
    line_number_active: ["editorLineNumber.activeForeground", "editorActiveLineNumber.foreground"]
        or dl(0xc6c6c6, 0x0b216f);
    line_highlight_border: ["editor.lineHighlightBorder"] or dl(0x282828, 0xeeeeee);
    selection: ["editor.selectionBackground"] or dl(0x264f78, 0xadd6ff);
    cursor: ["editorCursor.foreground"] or dl(0xaeafad, 0x000000);
    list_active: ["list.activeSelectionBackground"] or dl(0x04395e, 0x0060c0);
    list_active_fg: ["list.activeSelectionForeground"] or dl(0xffffff, 0xffffff);
    list_hover: ["list.hoverBackground"] or dl(0x2a2d2e, 0xf0f0f0);
    list_highlight: ["list.highlightForeground"] or dl(0x2aaaff, 0x0066bf);
    input_bg: ["input.background"] or dl(0x3c3c3c, 0xffffff);
    input_fg: ["input.foreground"] or same(fg);
    input_border: ["input.border"] or same(Color::TRANSPARENT);
    input_placeholder: ["input.placeholderForeground"] or same(alpha(fg, 0.5));
    widget_bg: ["editorWidget.background"] or dl(0x252526, 0xf3f3f3);
    widget_fg: ["editorWidget.foreground"] or same(fg);
    /// editorWidget.border: hover and completion cards.
    widget_edge: ["editorWidget.border"] or same(alpha(widget_fg, 0.2));
    /// widget.border: quick input, menus.
    widget_border: ["widget.border"] or same(Color::TRANSPARENT);
    quick_input_bg: ["quickInput.background"] or same(widget_bg);
    menu_bg: ["menu.background", "dropdown.background"] or dl(0x3c3c3c, 0xffffff);
    menu_fg: ["menu.foreground", "dropdown.foreground"] or (rgb(0xf0f0f0), fg);
    menu_selection_bg: ["menu.selectionBackground"] or same(list_hover);
    find_match: ["editor.findMatchHighlightBackground"]
        or same(Color::from_rgba8(0xea, 0x5c, 0x00, 0x55 as f32 / 255.0));
    /// The find widget's current match.
    find_current: ["editor.findMatchBackground"] or dl(0x515c6a, 0xa8ac94);
    bracket1: ["editorBracketHighlight.foreground1"] or dl(0xffd700, 0x0431fa);
    bracket2: ["editorBracketHighlight.foreground2"] or dl(0xda70d6, 0x319331);
    bracket3: ["editorBracketHighlight.foreground3"] or dl(0x179fff, 0x7b3814);
    bracket_unexpected: ["editorBracketHighlight.unexpectedBracket.foreground"]
        or same(Color::from_rgba8(0xff, 0x12, 0x12, 0.8));
    sticky_bg: ["editorStickyScroll.background"] or same(editor_bg);
    sticky_shadow: ["editorStickyScroll.shadow", "scrollbar.shadow"] or dl(0x000000, 0xdddddd);
    indent_guide: ["editorIndentGuide.background1", "editorIndentGuide.background"]
        or dl(0x404040, 0xd3d3d3);
    indent_guide_active: ["editorIndentGuide.activeBackground1", "editorIndentGuide.activeBackground"]
        or dl(0x707070, 0x939393);
    whitespace: ["editorWhitespace.foreground"]
        or (Color::from_rgba8(0xe3, 0xe4, 0xe2, 0.16), Color::from_rgba8(0x33, 0x33, 0x33, 0.2));
    bracket_match: ["editorBracketMatch.background"] or same(Color::from_rgba8(0x00, 0x64, 0x00, 0.1));
    bracket_match_border: ["editorBracketMatch.border"] or dl(0x888888, 0xb9b9b9);
    /// Other occurrences of the word at the cursor.
    word_highlight: ["editor.wordHighlightBackground"]
        or (Color::from_rgba8(0x57, 0x57, 0x57, 0.72), Color::from_rgba8(0x57, 0x57, 0x57, 0.25));
    /// Other occurrences of the selected text.
    selection_highlight: ["editor.selectionHighlightBackground"]
        or (Color::from_rgba8(0xad, 0xd6, 0xff, 0.15), Color::from_rgba8(0xad, 0xd6, 0xff, 0.5));
    error: ["editorError.foreground"] or dl(0xf14c4c, 0xe51400);
    warning: ["editorWarning.foreground"] or dl(0xcca700, 0xbf8803);
    info: ["editorInfo.foreground"] or dl(0x59a4f9, 0x0063d3);
    diff_inserted: ["diffEditor.insertedLineBackground"] or same(Color::from_rgba8(155, 185, 85, 0.2));
    diff_removed: ["diffEditor.removedLineBackground"] or same(Color::from_rgba8(255, 0, 0, 0.2));
    gutter_added: ["editorGutter.addedBackground"] or dl(0x487e02, 0x48985d);
    gutter_modified: ["editorGutter.modifiedBackground"] or dl(0x1b81a8, 0x2090d3);
    gutter_deleted: ["editorGutter.deletedBackground"] or same(error);
    git_added: ["gitDecoration.addedResourceForeground"] or dl(0x81b88b, 0x587c0c);
    git_modified: ["gitDecoration.modifiedResourceForeground"] or dl(0xe2c08d, 0x895503);
    git_deleted: ["gitDecoration.deletedResourceForeground"] or dl(0xc74e39, 0xad0707);
    git_untracked: ["gitDecoration.untrackedResourceForeground"] or dl(0x73c991, 0x007100);
    git_renamed: ["gitDecoration.renamedResourceForeground"] or dl(0x73c991, 0x007100);
    git_conflicted: ["gitDecoration.conflictingResourceForeground"] or dl(0xe4676b, 0xad0707);
    sym_method: ["symbolIcon.methodForeground"] or dl(0xb180d7, 0x652d90);
    sym_field: ["symbolIcon.fieldForeground"] or dl(0x75beff, 0x007acc);
    sym_variable: ["symbolIcon.variableForeground"] or dl(0x75beff, 0x007acc);
    sym_class: ["symbolIcon.classForeground"] or dl(0xee9d28, 0xd67e00);
    sym_interface: ["symbolIcon.interfaceForeground"] or dl(0x75beff, 0x007acc);
    sym_enum: ["symbolIcon.enumeratorForeground"] or dl(0xee9d28, 0xd67e00);
    terminal_bg: ["terminal.background"] or same(panel_bg);
    terminal_fg: ["terminal.foreground"] or dl(0xcccccc, 0x333333);
    terminal_cursor: ["terminalCursor.foreground"] or same(terminal_fg);
    terminal_selection: ["terminal.selectionBackground"] or same(selection);
    ansi_black: ["terminal.ansiBlack"] or dl(0x000000, 0x000000);
    ansi_red: ["terminal.ansiRed"] or dl(0xcd3131, 0xcd3131);
    ansi_green: ["terminal.ansiGreen"] or dl(0x0dbc79, 0x107c10);
    ansi_yellow: ["terminal.ansiYellow"] or dl(0xe5e510, 0x949800);
    ansi_blue: ["terminal.ansiBlue"] or dl(0x2472c8, 0x0451a5);
    ansi_magenta: ["terminal.ansiMagenta"] or dl(0xbc3fbc, 0xbc05bc);
    ansi_cyan: ["terminal.ansiCyan"] or dl(0x11a8cd, 0x0598bc);
    ansi_white: ["terminal.ansiWhite"] or dl(0xe5e5e5, 0x555555);
    ansi_bright_black: ["terminal.ansiBrightBlack"] or dl(0x666666, 0x666666);
    ansi_bright_red: ["terminal.ansiBrightRed"] or dl(0xf14c4c, 0xf14c4c);
    ansi_bright_green: ["terminal.ansiBrightGreen"] or dl(0x23d18b, 0x14ce14);
    ansi_bright_yellow: ["terminal.ansiBrightYellow"] or dl(0xf5f543, 0xb5ba00);
    ansi_bright_blue: ["terminal.ansiBrightBlue"] or dl(0x3b8eea, 0x3b8eea);
    ansi_bright_magenta: ["terminal.ansiBrightMagenta"] or dl(0xd670d6, 0xd670d6);
    ansi_bright_cyan: ["terminal.ansiBrightCyan"] or dl(0x29b8db, 0x29b8db);
    ansi_bright_white: ["terminal.ansiBrightWhite"] or dl(0xe5e5e5, 0xa5a5a5);
}

/// TextMate scopes asked of the theme per token kind, most specific first;
/// a token no rule colors gets editor.foreground.
const TOKEN_SCOPES: [&[&str]; 13] = [
    &["comment"],
    &["string"],
    &["constant.character.escape"],
    &["constant.numeric"],
    &["keyword"],
    &["entity.name.function"],
    &["entity.name.type"],
    &["variable"],
    &["variable.other.property", "variable"],
    &["variable.other.constant", "variable"],
    &["constant.language"],
    &["keyword.operator"],
    &["entity.name.label"],
];

fn token_index(kind: verdigris_application::TokenKind) -> usize {
    use verdigris_application::TokenKind as K;
    match kind {
        K::Comment => 0,
        K::String => 1,
        K::Escape => 2,
        K::Number => 3,
        K::Keyword => 4,
        K::Function => 5,
        K::Type => 6,
        K::Variable => 7,
        K::Property => 8,
        K::Constant => 9,
        K::Builtin => 10,
        K::Operator => 11,
        K::Label => 12,
    }
}

/// The active theme's colors. Read from the view on every redraw; a theme
/// switch replaces them as a whole.
static CURRENT: LazyLock<RwLock<Arc<Colors>>> = LazyLock::new(|| {
    let colors = verdigris_extensions::default_theme()
        .load()
        .map(|t| resolve(&t))
        .unwrap_or_else(|_| resolve(&ColorTheme::default()));
    RwLock::new(Arc::new(colors))
});

pub fn colors() -> Arc<Colors> {
    match CURRENT.read() {
        Ok(c) => Arc::clone(&c),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}

pub fn set_colors(colors: Colors) {
    let colors = Arc::new(colors);
    match CURRENT.write() {
        Ok(mut c) => *c = colors,
        Err(poisoned) => *poisoned.into_inner() = colors,
    }
}

/// iced's theme: the window is cleared to the editor background, so the
/// editor and the window need no background fills of their own. Fills under
/// the scrolling text are repainted every frame on the CPU renderer.
pub fn iced_theme(name: &str) -> iced::Theme {
    let c = colors();
    iced::Theme::custom(
        name.to_string(),
        iced::theme::Palette {
            background: c.editor_bg,
            text: c.fg,
            primary: c.accent,
            // Used only by iced's built-in widget styles.
            success: c.git_added,
            warning: c.warning,
            danger: c.error,
        },
    )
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
    pub const PINNED: char = '\u{eba0}';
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
    pub const NEW_FILE: char = '\u{ea7f}';
    pub const ELLIPSIS: char = '\u{ea7c}';
    pub const NEW_FOLDER: char = '\u{ea80}';
    pub const COLLAPSE_ALL: char = '\u{eac5}';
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
    pub const ACCOUNT: char = '\u{eb99}';
    pub const SETTINGS_GEAR: char = '\u{eb51}';
    pub const SPARKLE: char = '\u{ec10}';
    pub const SEND: char = '\u{ec0f}';
    pub const STOP_CIRCLE: char = '\u{eba5}';
    pub const CLEAR_ALL: char = '\u{eabf}';
    pub const FILE: char = '\u{eae9}';
    pub const EXTENSIONS: char = '\u{eae6}';
    pub const CLOUD_DOWNLOAD: char = '\u{eac2}';
    pub const TRASH: char = '\u{ea81}';
    pub const VERIFIED: char = '\u{ebe9}';
    pub const LAYOUT: char = '\u{ebeb}';
    pub const CHROME_MINIMIZE: char = '\u{eaba}';
    pub const CHROME_MAXIMIZE: char = '\u{eab9}';
    pub const CHROME_RESTORE: char = '\u{eabb}';
    pub const CHROME_CLOSE: char = '\u{eab8}';
    pub const SPLIT: char = '\u{eb56}';
    pub const OPEN_PREVIEW: char = '\u{eb28}';
    pub const PREVIEW: char = '\u{eb2f}';
    pub const GLOBE: char = '\u{eb01}';
    pub const HISTORY: char = '\u{ea82}';
    pub const TERMINAL: char = '\u{ea85}';
    pub const SHIELD: char = '\u{eb53}';
    pub const EDIT: char = '\u{ea73}';
    pub const LIST: char = '\u{eb17}';
    pub const CIRCLE: char = '\u{ea71}';
    pub const ARROW_UP: char = '\u{eaa1}';
    pub const ARROW_DOWN: char = '\u{ea9a}';
    pub const CASE_SENSITIVE: char = '\u{eab1}';
    pub const WHOLE_WORD: char = '\u{eb7e}';
    pub const REGEX: char = '\u{eb38}';
    pub const PRESERVE_CASE: char = '\u{eb2e}';
    pub const IN_SELECTION: char = '\u{eb85}';
    pub const REPLACE: char = '\u{eb3d}';
    pub const DISCARD: char = '\u{eae2}';
    pub const SYNC: char = '\u{ea77}';
    pub const CLOUD_UPLOAD: char = '\u{eac3}';
    pub const REPO_PULL: char = '\u{eb40}';
    pub const REPO_PUSH: char = '\u{eb41}';
    pub const LIST_FLAT: char = '\u{eb84}';
    pub const CLAUDE: char = '\u{ec82}';
    pub const SIDEBAR_LEFT_OFF: char = '\u{ec02}';
    pub const SIDEBAR_RIGHT: char = '\u{ebf4}';
    pub const SIDEBAR_RIGHT_OFF: char = '\u{ec00}';
    pub const PANEL_OFF: char = '\u{ec01}';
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
    let c = colors();
    let (background, text_color) = match (selected, status) {
        (true, _) => (Some(Background::Color(c.list_active)), c.list_active_fg),
        (false, button::Status::Hovered | button::Status::Pressed) => {
            (Some(Background::Color(c.list_hover)), text_color)
        }
        _ => (None, text_color),
    };
    button::Style {
        background,
        text_color,
        ..Default::default()
    }
}

impl Colors {
    /// ANSI color 0..=15 (`terminal.ansi*`).
    pub fn ansi(&self, index: u8) -> Color {
        match index {
            0 => self.ansi_black,
            1 => self.ansi_red,
            2 => self.ansi_green,
            3 => self.ansi_yellow,
            4 => self.ansi_blue,
            5 => self.ansi_magenta,
            6 => self.ansi_cyan,
            7 => self.ansi_white,
            8 => self.ansi_bright_black,
            9 => self.ansi_bright_red,
            10 => self.ansi_bright_green,
            11 => self.ansi_bright_yellow,
            12 => self.ansi_bright_blue,
            13 => self.ansi_bright_magenta,
            14 => self.ansi_bright_cyan,
            _ => self.ansi_bright_white,
        }
    }

    /// A token's color from the theme's `tokenColors` (see `TOKEN_SCOPES`).
    pub fn token(&self, kind: verdigris_application::TokenKind) -> Color {
        self.tokens[token_index(kind)]
    }

    /// A bracket pair's color at nesting `depth`, cycling as VS Code does.
    pub fn bracket_pair(&self, depth: usize) -> Color {
        [self.bracket1, self.bracket2, self.bracket3][depth % 3]
    }
}

/// Completion icon and its symbolIcon.*Foreground color (VS Code defaults;
/// constants, modules, keywords and snippets use the plain foreground).
pub fn completion_icon(kind: verdigris_application::CompletionKind) -> (char, Color) {
    use verdigris_application::CompletionKind as K;
    let c = colors();
    match kind {
        K::Function => (glyph::SYMBOL_METHOD, c.sym_method),
        K::Field => (glyph::SYMBOL_FIELD, c.sym_field),
        K::Variable => (glyph::SYMBOL_VARIABLE, c.sym_variable),
        K::Type => (glyph::SYMBOL_CLASS, c.sym_class),
        K::Interface => (glyph::SYMBOL_INTERFACE, c.sym_interface),
        K::Enum => (glyph::SYMBOL_ENUM, c.sym_enum),
        K::Constant => (glyph::SYMBOL_CONSTANT, c.fg),
        K::Module => (glyph::SYMBOL_NAMESPACE, c.fg),
        K::Keyword => (glyph::SYMBOL_KEYWORD, c.fg),
        K::Snippet => (glyph::SYMBOL_SNIPPET, c.fg),
        K::Other => (glyph::SYMBOL_MISC, c.fg),
    }
}

/// A 2px line in the severity's color (editorError/Warning/Info.foreground) at
/// the bottom of a text span: a gradient, so the text keeps its own color.
// LIMIT: straight, not wavy like VS Code's squiggles.
pub fn squiggle(severity: verdigris_application::Severity) -> Background {
    use verdigris_application::Severity as S;
    let c = colors();
    let color = match severity {
        S::Error => c.error,
        S::Warning => c.warning,
        S::Information | S::Hint => c.info,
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

pub fn gutter_color(kind: verdigris_application::LineChangeKind) -> Color {
    use verdigris_application::LineChangeKind as K;
    let c = colors();
    match kind {
        K::Added => c.gutter_added,
        K::Modified => c.gutter_modified,
        K::Deleted => c.gutter_deleted,
    }
}

/// gitDecoration.*ResourceForeground (defaults from VS Code's git extension).
pub fn git_color(kind: verdigris_application::ChangeKind) -> Color {
    use verdigris_application::ChangeKind as K;
    let c = colors();
    match kind {
        K::Modified => c.git_modified,
        K::Added => c.git_added,
        K::Deleted => c.git_deleted,
        K::Renamed => c.git_renamed,
        K::Untracked => c.git_untracked,
        K::Conflicted => c.git_conflicted,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use verdigris_application::TokenKind as K;
    use verdigris_extensions::ThemeKind;

    #[test]
    fn mix_moves_toward_the_second_color_and_is_opaque() {
        let (black, white) = (Color::BLACK, Color::WHITE);
        assert_eq!(mix(black, white, 0.0), black);
        assert_eq!(mix(black, white, 1.0), white);
        let m = mix(black, white.scale_alpha(0.0), 0.25);
        assert_eq!((m.r, m.a), (0.25, 1.0));
    }

    fn load(label: &str) -> Colors {
        let entry = verdigris_extensions::builtin_themes()
            .into_iter()
            .find(|t| t.label == label)
            .unwrap();
        resolve(&entry.load().unwrap())
    }

    /// Dark Modern from its JSON must look exactly as the hand-copied colors did.
    #[test]
    fn dark_modern_matches_the_previous_hardcoded_look() {
        let c = load("Dark Modern");
        let chrome = rgb(0x181818);
        for (name, got) in [
            ("title", c.title_bg),
            ("activity", c.activity_bg),
            ("side bar", c.sidebar_bg),
            ("panel", c.panel_bg),
            ("status", c.status_bg),
            ("tabs", c.tabs_bg),
            ("inactive tab", c.tab_inactive_bg),
        ] {
            assert_eq!(got, chrome, "{name}");
        }
        let accent = rgb(0x0078d4);
        for got in [
            c.accent,
            c.activity_indicator,
            c.tab_active_border_top,
            c.panel_title_border,
            c.badge_bg,
            c.button_bg,
            c.gutter_modified,
        ] {
            assert_eq!(got, accent);
        }
        let expected = [
            (c.border, 0x2b2b2b),
            (c.editor_bg, 0x1f1f1f),
            (c.tab_active_bg, 0x1f1f1f),
            (c.fg, 0xcccccc),
            (c.tab_active_fg, 0xffffff),
            (c.tab_inactive_fg, 0x9d9d9d),
            (c.activity_fg, 0xd7d7d7),
            (c.activity_inactive_fg, 0x868686),
            (c.line_number, 0x6e7681),
            (c.line_number_active, 0xcccccc),
            (c.line_highlight_border, 0x282828),
            (c.selection, 0x264f78),
            (c.cursor, 0xaeafad),
            (c.list_active, 0x04395e),
            (c.list_hover, 0x2a2d2e),
            (c.list_highlight, 0x2aaaff),
            (c.input_bg, 0x313131),
            (c.input_border, 0x3c3c3c),
            (c.quick_input_bg, 0x222222),
            (c.widget_border, 0x313131),
            (c.menu_bg, 0x1f1f1f),
            (c.description_fg, 0x9d9d9d),
            (c.widget_bg, 0x202020),
            (c.error, 0xf14c4c),
            (c.warning, 0xcca700),
            (c.info, 0x59a4f9),
            (c.gutter_added, 0x2ea043),
            (c.gutter_deleted, 0xf85149),
            (c.git_modified, 0xe2c08d),
            (c.git_added, 0x81b88b),
            (c.git_deleted, 0xc74e39),
            (c.git_untracked, 0x73c991),
            (c.git_conflicted, 0xe4676b),
            (c.button_hover_bg, 0x026ec1),
            (c.badge_fg, 0xffffff),
            (c.button_fg, 0xffffff),
            (c.sym_method, 0xb180d7),
            (c.sym_field, 0x75beff),
            (c.sym_class, 0xee9d28),
        ];
        for (i, (got, hex)) in expected.into_iter().enumerate() {
            assert_eq!(got, rgb(hex), "row {i}: expected {hex:06x}");
        }
        assert_eq!(
            c.find_match,
            Color::from_rgba8(0xea, 0x5c, 0x00, 0x55 as f32 / 255.0)
        );
        // editorWidget.border: VS Code's default is the widget text at 20%
        // (the old hand-picked #454545 approximated it over #202020).
        assert_eq!(c.widget_edge, alpha(rgb(0xcccccc), 0.2));
        assert_eq!(c.diff_inserted, Color::from_rgba8(155, 185, 85, 0.2));
        assert_eq!(c.diff_removed, Color::from_rgba8(255, 0, 0, 0.2));
        let token = |k| c.token(k);
        for (kind, hex) in [
            (K::Comment, 0x6a9955),
            (K::String, 0xce9178),
            (K::Escape, 0xd7ba7d),
            (K::Number, 0xb5cea8),
            (K::Keyword, 0x569cd6),
            (K::Builtin, 0x569cd6),
            (K::Function, 0xdcdcaa),
            (K::Type, 0x4ec9b0),
            (K::Variable, 0x9cdcfe),
            (K::Property, 0x9cdcfe),
            (K::Constant, 0x4fc1ff),
            (K::Operator, 0xd4d4d4),
            (K::Label, 0xc8c8c8),
        ] {
            assert_eq!(token(kind), rgb(hex), "{kind:?}");
        }
    }

    #[test]
    fn unset_keys_fall_back_to_vs_code_defaults_by_kind() {
        let empty_dark = resolve(&ColorTheme::default());
        assert_eq!(empty_dark.sidebar_bg, rgb(0x252526));
        assert_eq!(empty_dark.status_bg, rgb(0x007acc));
        // Derived defaults follow the theme's own colors.
        assert_eq!(empty_dark.panel_bg, empty_dark.editor_bg);
        assert_eq!(empty_dark.description_fg, alpha(rgb(0xcccccc), 0.7));
        assert_eq!(
            empty_dark.tokens[token_index(K::Keyword)],
            empty_dark.editor_fg
        );

        let mut light_theme = ColorTheme::default();
        light_theme.kind = ThemeKind::Light;
        let empty_light = resolve(&light_theme);
        assert_eq!(empty_light.editor_bg, rgb(0xffffff));
        assert_eq!(empty_light.sidebar_bg, rgb(0xf3f3f3));
        assert_eq!(empty_light.description_fg, rgb(0x717171));

        let light = load("Light Modern");
        assert_eq!(light.editor_bg, rgb(0xffffff));
        assert_eq!(light.sidebar_bg, rgb(0xf8f8f8));
        assert_eq!(light.tokens[token_index(K::Comment)], rgb(0x008000));
    }

    #[test]
    fn every_bundled_theme_resolves() {
        for entry in verdigris_extensions::builtin_themes() {
            let c = resolve(&entry.load().unwrap());
            assert_eq!(
                c.editor_bg.r + c.editor_bg.g + c.editor_bg.b > 1.5,
                entry.kind.is_light(),
                "{}: background brightness matches its kind",
                entry.label
            );
        }
    }

    /// Tests that switch the global colors take turns.
    pub(crate) static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn switching_colors_is_seen_by_later_reads() {
        let _turn = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = colors();
        set_colors(load("Light Modern"));
        assert_eq!(colors().editor_bg, rgb(0xffffff));
        set_colors((*before).clone());
        assert_eq!(*colors(), *before);
    }
}
