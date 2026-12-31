//! The settings Verdigris applies, under VS Code's keys in settings.json, and
//! the catalog the Settings editor (Ctrl+,) shows them from.

use serde_json::Value;
use verdigris_extensions::Settings;

use crate::editor::{CursorStyle, LineNumbers, Whitespace};

/// How a setting is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Number {
        min: i64,
        max: i64,
    },
    Choice(&'static [&'static str]),
    Text,
    /// Picked from the installed color themes.
    ColorTheme,
    /// Picked from the installed file icon themes.
    IconTheme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    Bool(bool),
    Number(i64),
    Text(&'static str),
}

impl Fallback {
    pub fn value(self) -> Value {
        match self {
            Self::Bool(b) => Value::from(b),
            Self::Number(n) => Value::from(n),
            Self::Text(t) => Value::from(t),
        }
    }
}

/// One entry of the Settings editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Def {
    pub key: &'static str,
    pub category: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: Kind,
    pub default: Fallback,
}

pub const CATEGORIES: [&str; 5] = ["Text Editor", "Files", "Workbench", "Window", "Chat"];

pub const DEFS: &[Def] = &[
    Def {
        key: "editor.tabSize",
        category: "Text Editor",
        title: "Tab Size",
        description: "The number of spaces a tab is equal to.",
        kind: Kind::Number { min: 1, max: 16 },
        default: Fallback::Number(4),
    },
    Def {
        key: "editor.insertSpaces",
        category: "Text Editor",
        title: "Insert Spaces",
        description: "Insert spaces when pressing Tab, instead of a tab character.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "editor.fontSize",
        category: "Text Editor",
        title: "Font Size",
        description: "The editor's font size in pixels; the line height follows it.",
        kind: Kind::Number { min: 6, max: 100 },
        default: Fallback::Number(14),
    },
    Def {
        key: "editor.cursorStyle",
        category: "Text Editor",
        title: "Cursor Style",
        description: "The cursor's shape.",
        kind: Kind::Choice(&[
            "line",
            "block",
            "underline",
            "line-thin",
            "block-outline",
            "underline-thin",
        ]),
        default: Fallback::Text("line"),
    },
    Def {
        key: "editor.bracketPairColorization.enabled",
        category: "Text Editor",
        title: "Bracket Pair Colorization",
        description: "Color matching brackets by how deeply they are nested.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "editor.formatOnSave",
        category: "Text Editor",
        title: "Format On Save",
        description: "Format a file with its language server when saving it.",
        kind: Kind::Bool,
        default: Fallback::Bool(false),
    },
    Def {
        key: "editor.showFoldingControls",
        category: "Text Editor",
        title: "Show Folding Controls",
        description: "When the chevrons in the gutter show: on every line that can fold, or only on folded ones (mouseover), or never.",
        kind: Kind::Choice(&["always", "never", "mouseover"]),
        default: Fallback::Text("mouseover"),
    },
    Def {
        key: "editor.stickyScroll.enabled",
        category: "Text Editor",
        title: "Sticky Scroll",
        description: "Keep the lines that open the blocks around the top of the editor pinned there while scrolling.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "editor.wordBasedSuggestions",
        category: "Text Editor",
        title: "Word Based Suggestions",
        description: "Suggest the document's words while typing in a file no language server handles.",
        kind: Kind::Choice(&["off", "currentDocument"]),
        default: Fallback::Text("currentDocument"),
    },
    Def {
        key: "editor.guides.indentation",
        category: "Text Editor",
        title: "Guides: Indentation",
        description: "Draw vertical lines at each indentation level.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "editor.wordWrap",
        category: "Text Editor",
        title: "Word Wrap",
        description: "Wrap long lines: off, at the editor's width (on), at Word Wrap Column, or at the smaller of the two (bounded).",
        kind: Kind::Choice(&["off", "on", "wordWrapColumn", "bounded"]),
        default: Fallback::Text("off"),
    },
    Def {
        key: "editor.wordWrapColumn",
        category: "Text Editor",
        title: "Word Wrap Column",
        description: "The column lines wrap at with Word Wrap set to wordWrapColumn or bounded.",
        kind: Kind::Number { min: 1, max: 1000 },
        default: Fallback::Number(80),
    },
    Def {
        key: "editor.lineNumbers",
        category: "Text Editor",
        title: "Line Numbers",
        description: "Line numbers: shown, hidden, relative to the cursor's line, or every tenth line.",
        kind: Kind::Choice(&["on", "off", "relative", "interval"]),
        default: Fallback::Text("on"),
    },
    Def {
        key: "editor.renderWhitespace",
        category: "Text Editor",
        title: "Render Whitespace",
        description: "Where spaces and tabs show as dots and arrows: nowhere, except single spaces between words, in selections, at line ends, or everywhere.",
        kind: Kind::Choice(&["none", "boundary", "selection", "trailing", "all"]),
        default: Fallback::Text("selection"),
    },
    Def {
        key: "editor.detectIndentation",
        category: "Text Editor",
        title: "Detect Indentation",
        description: "Use the indentation an opened file already has (spaces or tabs, and how many) instead of Tab Size and Insert Spaces.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "editor.autoClosingBrackets",
        category: "Text Editor",
        title: "Auto Closing Brackets",
        description: "Add the closing bracket or quote after typing an opening one.",
        kind: Kind::Choice(&["always", "never"]),
        default: Fallback::Text("always"),
    },
    Def {
        key: "files.autoSave",
        category: "Files",
        title: "Auto Save",
        description: "Save dirty files: after a delay, or when the editor loses focus.",
        kind: Kind::Choice(&["off", "afterDelay", "onFocusChange"]),
        default: Fallback::Text("off"),
    },
    Def {
        key: "files.autoSaveDelay",
        category: "Files",
        title: "Auto Save Delay",
        description: "Milliseconds after the last edit before an auto save, with Auto Save on afterDelay.",
        kind: Kind::Number {
            min: 100,
            max: 60_000,
        },
        default: Fallback::Number(1000),
    },
    Def {
        key: "files.hotExit",
        category: "Files",
        title: "Hot Exit",
        description: "Keep unsaved changes, untitled files included, when the window closes, and bring them back when the folder opens again.",
        kind: Kind::Choice(&["off", "onExit"]),
        default: Fallback::Text("onExit"),
    },
    Def {
        key: "files.trimTrailingWhitespace",
        category: "Files",
        title: "Trim Trailing Whitespace",
        description: "Remove trailing whitespace when saving a file.",
        kind: Kind::Bool,
        default: Fallback::Bool(false),
    },
    Def {
        key: "files.insertFinalNewline",
        category: "Files",
        title: "Insert Final Newline",
        description: "End a file with a line break when saving it.",
        kind: Kind::Bool,
        default: Fallback::Bool(false),
    },
    Def {
        key: "workbench.colorTheme",
        category: "Workbench",
        title: "Color Theme",
        description: "The color theme of the workbench and editor.",
        kind: Kind::ColorTheme,
        default: Fallback::Text("Dark Modern"),
    },
    Def {
        key: "workbench.iconTheme",
        category: "Workbench",
        title: "File Icon Theme",
        description: "The file icons shown in the Explorer and tabs.",
        kind: Kind::IconTheme,
        default: Fallback::Text(""),
    },
    Def {
        key: "explorer.confirmDragAndDrop",
        category: "Workbench",
        title: "Explorer: Confirm Drag And Drop",
        description: "Ask before moving files and folders by drag and drop.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "explorer.autoReveal",
        category: "Workbench",
        title: "Explorer: Auto Reveal",
        description: "Open the Explorer's folders down to the active file and select it, as the active editor changes.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "workbench.editor.enablePreview",
        category: "Workbench",
        title: "Editor: Enable Preview",
        description: "A file opened with a single click in the Explorer shows in a preview tab (italic), replaced by the next one until it is edited or its tab double-clicked.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "workbench.sideBar.location",
        category: "Workbench",
        title: "Side Bar: Location",
        description: "Where the primary side bar and activity bar are.",
        kind: Kind::Choice(&["left", "right"]),
        default: Fallback::Text("left"),
    },
    Def {
        key: "workbench.statusBar.visible",
        category: "Workbench",
        title: "Status Bar: Visible",
        description: "Show the status bar at the bottom of the window.",
        kind: Kind::Bool,
        default: Fallback::Bool(true),
    },
    Def {
        key: "window.restoreWindows",
        category: "Window",
        title: "Restore Windows",
        description: "Reopen a folder's files and layout as they were left (all), or start empty (none).",
        kind: Kind::Choice(&["all", "none"]),
        default: Fallback::Text("all"),
    },
    Def {
        key: "window.zoomLevel",
        category: "Window",
        title: "Zoom Level",
        description: "The zoom of the whole window: 0 is the original size, each step up or down is 20% larger or smaller.",
        kind: Kind::Number { min: -8, max: 8 },
        default: Fallback::Number(0),
    },
    Def {
        key: "verdigris.ai.provider",
        category: "Chat",
        title: "Provider",
        description: "The chat's model provider: anthropic, or openai for any OpenAI-compatible server.",
        kind: Kind::Choice(&["anthropic", "openai"]),
        default: Fallback::Text("anthropic"),
    },
    Def {
        key: "verdigris.ai.model",
        category: "Chat",
        title: "Model",
        description: "The model's id; empty uses the provider's default.",
        kind: Kind::Text,
        default: Fallback::Text(""),
    },
    Def {
        key: "verdigris.ai.baseUrl",
        category: "Chat",
        title: "Base URL",
        description: "The API's address, for a local or self-hosted OpenAI-compatible server.",
        kind: Kind::Text,
        default: Fallback::Text(""),
    },
    Def {
        key: "verdigris.ai.apiKeyEnv",
        category: "Chat",
        title: "API Key Variable",
        description: "The environment variable holding the API key (keys are never stored in settings).",
        kind: Kind::Text,
        default: Fallback::Text(""),
    },
    Def {
        key: "verdigris.ai.effort",
        category: "Chat",
        title: "Effort",
        description: "How much the model thinks before answering (Anthropic).",
        kind: Kind::Choice(&["low", "medium", "high", "xhigh", "max"]),
        default: Fallback::Text("high"),
    },
];

pub fn def(key: &str) -> Option<&'static Def> {
    DEFS.iter().find(|d| d.key == key)
}

/// `value` as this setting takes it: right type, within range, a listed
/// choice. Anything else is `None`, and the default applies.
pub fn valid(def: &Def, value: &Value) -> Option<Value> {
    match def.kind {
        Kind::Bool => value.as_bool().map(Value::from),
        Kind::Number { min, max } => value
            .as_i64()
            .filter(|n| (min..=max).contains(n))
            .map(Value::from),
        Kind::Choice(choices) => value
            .as_str()
            .filter(|v| choices.contains(v))
            .map(Value::from),
        Kind::Text | Kind::ColorTheme | Kind::IconTheme => value.as_str().map(Value::from),
    }
}

/// The value in effect: the user's when valid, else the default.
pub fn effective(settings: &Settings, def: &Def) -> Value {
    settings
        .value(def.key)
        .and_then(|v| valid(def, v))
        .unwrap_or_else(|| def.default.value())
}

/// `editor.wordWrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordWrap {
    Off,
    /// At the editor's width.
    On,
    /// At `editor.wordWrapColumn`.
    Column,
    /// At the smaller of the two.
    Bounded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSave {
    Off,
    AfterDelay,
    OnFocusChange,
}

/// The settings the app acts on, read once per change of settings.json.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub auto_closing: bool,
    pub auto_save: AutoSave,
    pub auto_save_delay_ms: u64,
    pub trim_trailing_whitespace: bool,
    pub insert_final_newline: bool,
    pub sidebar_right: bool,
    pub status_bar: bool,
    pub enable_preview: bool,
    pub auto_reveal: bool,
    pub confirm_drag_and_drop: bool,
    pub restore_windows: bool,
    /// `window.zoomLevel`: the window is 1.2^level times its original size.
    pub zoom_level: i64,
    pub line_numbers: LineNumbers,
    pub whitespace: Whitespace,
    /// `editor.fontSize`.
    pub font_size: u16,
    pub indent_guides: bool,
    pub cursor_style: CursorStyle,
    pub bracket_colors: bool,
    /// `files.hotExit` is not "off".
    pub hot_exit: bool,
    pub format_on_save: bool,
    pub sticky_scroll: bool,
    pub folding_controls: FoldingControls,
    pub word_suggestions: bool,
    pub detect_indentation: bool,
    pub word_wrap: WordWrap,
    pub word_wrap_column: usize,
}

/// `editor.showFoldingControls`.
// LIMIT: "mouseover" shows the folded lines' chevrons only: showing the rest
// on hover would redraw the editor as the pointer moves over the gutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldingControls {
    Always,
    MouseOver,
    Never,
}

impl std::default::Default for Prefs {
    fn default() -> Self {
        Self::read(&[])
    }
}

impl Prefs {
    /// From settings files, the first one holding a valid value winning
    /// (workspace before user, as in VS Code); none gives the defaults.
    pub fn read(layers: &[&Settings]) -> Self {
        let get = |key: &str| match def(key) {
            Some(d) => layers
                .iter()
                .find_map(|s| s.value(d.key).and_then(|v| valid(d, v)))
                .unwrap_or_else(|| d.default.value()),
            None => Value::Null,
        };
        let text = |key: &str| get(key).as_str().unwrap_or_default().to_string();
        let number = |key: &str| get(key).as_i64().unwrap_or(0);
        let flag = |key: &str| get(key).as_bool().unwrap_or(false);
        Self {
            tab_size: number("editor.tabSize").max(1) as usize,
            insert_spaces: flag("editor.insertSpaces"),
            auto_closing: text("editor.autoClosingBrackets") != "never",
            auto_save: match text("files.autoSave").as_str() {
                "afterDelay" => AutoSave::AfterDelay,
                "onFocusChange" => AutoSave::OnFocusChange,
                _ => AutoSave::Off,
            },
            auto_save_delay_ms: number("files.autoSaveDelay").max(0) as u64,
            trim_trailing_whitespace: flag("files.trimTrailingWhitespace"),
            insert_final_newline: flag("files.insertFinalNewline"),
            sidebar_right: text("workbench.sideBar.location") == "right",
            status_bar: flag("workbench.statusBar.visible"),
            enable_preview: flag("workbench.editor.enablePreview"),
            auto_reveal: flag("explorer.autoReveal"),
            confirm_drag_and_drop: flag("explorer.confirmDragAndDrop"),
            restore_windows: text("window.restoreWindows") != "none",
            zoom_level: number("window.zoomLevel"),
            font_size: number("editor.fontSize").clamp(6, 100) as u16,
            indent_guides: flag("editor.guides.indentation"),
            bracket_colors: flag("editor.bracketPairColorization.enabled"),
            hot_exit: text("files.hotExit") != "off",
            format_on_save: flag("editor.formatOnSave"),
            sticky_scroll: flag("editor.stickyScroll.enabled"),
            folding_controls: match text("editor.showFoldingControls").as_str() {
                "always" => FoldingControls::Always,
                "never" => FoldingControls::Never,
                _ => FoldingControls::MouseOver,
            },
            word_suggestions: text("editor.wordBasedSuggestions") != "off",
            detect_indentation: flag("editor.detectIndentation"),
            word_wrap: match text("editor.wordWrap").as_str() {
                "on" => WordWrap::On,
                "wordWrapColumn" => WordWrap::Column,
                "bounded" => WordWrap::Bounded,
                _ => WordWrap::Off,
            },
            word_wrap_column: number("editor.wordWrapColumn").max(1) as usize,
            cursor_style: match text("editor.cursorStyle").as_str() {
                "block" => CursorStyle::Block,
                "underline" => CursorStyle::Underline,
                "line-thin" => CursorStyle::LineThin,
                "block-outline" => CursorStyle::BlockOutline,
                "underline-thin" => CursorStyle::UnderlineThin,
                _ => CursorStyle::Line,
            },
            line_numbers: match text("editor.lineNumbers").as_str() {
                "off" => LineNumbers::Off,
                "relative" => LineNumbers::Relative,
                "interval" => LineNumbers::Interval,
                _ => LineNumbers::On,
            },
            whitespace: match text("editor.renderWhitespace").as_str() {
                "none" => Whitespace::None,
                "boundary" => Whitespace::Boundary,
                "trailing" => Whitespace::Trailing,
                "all" => Whitespace::All,
                _ => Whitespace::Selection,
            },
        }
    }

    /// How much the whole window is scaled, as VS Code zooms.
    pub fn zoom_factor(&self) -> f32 {
        1.2f32.powi(self.zoom_level as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(json: &str) -> Settings {
        let dir = std::env::temp_dir().join(format!("verdigris-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.json", json.len()));
        std::fs::write(&path, json).unwrap();
        Settings::load(&path)
    }

    #[test]
    fn defaults_match_vs_code() {
        let p = Prefs::default();
        assert_eq!(
            (p.tab_size, p.insert_spaces, p.auto_closing),
            (4, true, true)
        );
        assert_eq!(p.auto_save, AutoSave::Off);
        assert_eq!(p.auto_save_delay_ms, 1000);
        assert!(!p.trim_trailing_whitespace && !p.insert_final_newline);
        assert!(!p.sidebar_right && p.status_bar && p.restore_windows);
        // Every default is a valid value of its own kind.
        for d in DEFS {
            if !matches!(d.kind, Kind::Text | Kind::ColorTheme | Kind::IconTheme) {
                assert!(valid(d, &d.default.value()).is_some(), "{}", d.key);
            }
            assert!(CATEGORIES.contains(&d.category), "{}", d.key);
        }
    }

    #[test]
    fn user_values_apply_and_invalid_ones_fall_back() {
        let s = settings(
            r#"{"editor.tabSize": 2, "editor.insertSpaces": false, "files.autoSave": "afterDelay",
                "workbench.sideBar.location": "right", "files.autoSaveDelay": 5,
                "editor.autoClosingBrackets": "sometimes", "unknown.key": 1}"#,
        );
        let p = Prefs::read(&[&s]);
        assert_eq!((p.tab_size, p.insert_spaces), (2, false));
        assert_eq!(p.auto_save, AutoSave::AfterDelay);
        assert!(p.sidebar_right);
        assert_eq!(p.auto_save_delay_ms, 1000, "below the minimum: the default");
        assert!(p.auto_closing, "not a listed choice: the default");
    }

    #[test]
    fn editor_look_settings() {
        let s = settings(
            r#"{"editor.cursorStyle": "block-outline", "editor.guides.indentation": false}"#,
        );
        let p = Prefs::read(&[&s]);
        assert_eq!(p.cursor_style, CursorStyle::BlockOutline);
        assert!(!p.indent_guides);
        let d = Prefs::default();
        assert_eq!(d.cursor_style, CursorStyle::Line);
        assert!(d.indent_guides && d.font_size == 14);
    }

    #[test]
    fn workspace_settings_win_over_user_settings() {
        let user = settings(r#"{"editor.tabSize": 2, "files.autoSave": "afterDelay"}"#);
        let workspace = settings(r#"{"editor.tabSize": 8, "files.autoSave": "sometimes"}"#);
        let p = Prefs::read(&[&workspace, &user]);
        assert_eq!(p.tab_size, 8);
        assert_eq!(
            p.auto_save,
            AutoSave::AfterDelay,
            "invalid there: the user's"
        );
        assert_eq!(Prefs::read(&[&workspace]).auto_save, AutoSave::Off);
    }
}
