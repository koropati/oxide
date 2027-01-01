#![cfg_attr(windows, windows_subsystem = "windows")] // no console window behind the editor
//! Verdigris desktop editor (ADR-0001): iced with the CPU renderer (tiny-skia), so
//! no GPU driver is ever loaded. Edits go through `verdigris_application` only.
//! The workbench follows VS Code's layout and its "Dark Modern" theme (see theme.rs).
//!
//! `verdigris [--wait] [--measure] [--screenshot OUT.ppm] [--bench-scroll N | --bench-type N | --bench-open N] [file-or-folder]`
//! - from a terminal it gives the terminal back at once (the editor goes on
//!   detached from it), as `code .`; `--wait` (`-w`) keeps it until the window closes
//! - a folder becomes the Explorer root; a file opens in a tab with its folder as root
//! - `--measure`: print `first-frame-ms <n>` to stdout
//! - `--screenshot`: save this window's first frame as PPM, then exit
//! - `--bench-open N`: fullscreen; each frame opens the folder's next text file
//!   (as an Explorer click), then prints the same stats
//! - `--bench-scroll N` / `--bench-type N`: fullscreen; each frame scrolls one line
//!   (full repaint) or types one char (small repaint); prints frame times, then exits

mod chat_view;
mod claude_view;
mod click_area;
mod editor;
mod explorer;
mod ext_view;
mod keymap;
mod keys_view;
mod lines;
mod palette;
mod prefs;
mod preview;
mod sash;
mod session;
mod settings_view;
mod term_view;
mod theme;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::scrollable::Viewport;
use iced::widget::{
    Space, button, column, container, image, mouse_area, rich_text, row, scrollable, span, stack,
    text, text_input,
};
use iced::{
    Alignment, Background, Border, Element, Length, Settings, Size, Subscription, Task, Theme,
    event, window,
};
use serde_json::Value;
use verdigris_application::FileSystem as _;
use verdigris_application::VersionControl as _;
use verdigris_application::{
    Case, Close, Command, FindOptions, Highlighted, LineChange, LineCol, LineEnding, MAX_FILES,
    PathFilter, Reload, SearchHit, Workspace, child_path, copy_text, cut, detect_indentation,
    execute, expand_replacement, find_in_document, highlight_window, preserve_case, quick_diff,
    region_at, replace_in_document, replace_in_file, search, workspace_files,
};
use verdigris_application::{ChatMessage, Role, StashOp, SyncOp};
use verdigris_application::{
    Commit, CompletionItem, Diagnostic, DiffLine, DiffLineKind, LanguageClient as _, LanguageEvent,
    RepoStatus, Revision, Severity, SignatureHelp, SyntaxHighlighter as _, TextEdit,
    apply_text_edits, commit_staged, next_problem, opens_region, problem_counts, problems,
    rank_completions, stage_ranges, symbol_path, syntax_units, triggers_completion, unified_diff,
    with_changes_reverted, word_before_cursor, word_completions,
};
use verdigris_extensions::{
    IconTheme, IconThemeEntry, Settings as UserSettings, ThemeEntry, ThemeKind, ThemeSource,
};
use verdigris_fs::{DirWatcher, LocalFs};
use verdigris_git::GitCli;
use verdigris_lsp::LspClient;
use verdigris_syntax::TreeSitter;
use verdigris_terminal::Terminal;

use explorer::Explorer;
use palette::{Palette, Target};
use sash::{Edge, Sash};
use theme::{glyph, icon};

/// Window icon: docs/brand/verdigris-icon.svg rendered to raw 64x64 RGBA
/// (`rsvg-convert -w 64 -h 64 … | magick png:- -depth 8 rgba:icon-64.rgba`),
/// so no image decoder is linked.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
/// The empty editor's watermark, VS Code's "letterpress".
const MARK_SVG: &[u8] = include_bytes!("../assets/verdigris-mark.svg");
const CODICON_TTF: &[u8] = include_bytes!("../assets/codicon.ttf");

const TITLE_HEIGHT: f32 = 35.0;
const ACTIVITY_WIDTH: f32 = 48.0;
const SIDEBAR_WIDTH: f32 = 260.0;
const PANEL_HEIGHT: f32 = 180.0;
const TIMELINE_HEIGHT: f32 = 200.0;
const SECONDARY_WIDTH: f32 = 340.0;
/// VS Code's custom title bar: no system decorations (on KDE their frame was
/// a second title bar and a see-through border under the status bar), our own
/// window buttons, dragging and edge resizing. macOS keeps its native buttons
/// over a transparent title bar instead.
const CUSTOM_TITLE_BAR: bool = !cfg!(target_os = "macos");
/// Where the first menu title starts: after VS Code's 35 px app icon, or after
/// macOS' traffic lights.
const TITLE_LEAD: f32 = if CUSTOM_TITLE_BAR { 35.0 } else { 80.0 };
/// Grab width of the window edges (and twice that at the corners) for resizing.
const RESIZE_EDGE: f32 = 4.0;
const SECONDARY_MIN: f32 = 220.0;
/// Smallest sizes a sash can drag a part to (VS Code: side bar 170).
const SIDEBAR_MIN: f32 = 170.0;
const PANEL_MIN: f32 = 80.0;
const TIMELINE_MIN: f32 = 60.0;
const SEARCH_INPUT_ID: &str = "search-input";
const SAVE_AS_INPUT_ID: &str = "save-as-input";
const FIND_INPUT_ID: &str = "find-input";
const REPLACE_INPUT_ID: &str = "replace-input";
const BRANCH_INPUT_ID: &str = "branch-input";
const STASH_INPUT_ID: &str = "stash-input";
const VSIX_INPUT_ID: &str = "vsix-input";
const OPEN_PATH_INPUT_ID: &str = "open-path-input";
const EXPLORER_INPUT_ID: &str = "explorer-input";
const RENAME_INPUT_ID: &str = "rename-input";
const MAX_SEARCH_HITS: usize = 2_000;
/// The window's size at start.
const WINDOW_SIZE: Size = Size::new(1280.0, 800.0);

/// Width of a menu row (context, Accounts and Manage menus).
const MENU_WIDTH: f32 = 300.0;

const PRIMARY: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

/// Command-line options, parsed in `main` so the window size can depend on them.
#[derive(Clone, Default)]
struct Config {
    path: Option<PathBuf>,
    measure: bool,
    screenshot: Option<PathBuf>,
    bench_frames: usize,
    bench_type: bool,
    bench_open: bool,
    /// `--wait`: stay attached to the terminal until the window closes.
    wait: bool,
    /// The user's settings.json; `None` (tests) reads and writes no settings.
    settings: Option<PathBuf>,
    /// sessions.json beside it; `None` (tests) restores and saves no session.
    sessions: Option<PathBuf>,
    /// keybindings.json beside it; `None` (tests) has VS Code's chords only.
    keybindings: Option<PathBuf>,
    /// Shell for the terminal; `None` is the user's login shell.
    shell: Option<PathBuf>,
    /// The Claude Code CLI instead of `claude` on PATH (tests): `Some(None)` = not installed.
    claude: Option<Option<PathBuf>>,
    /// Home folder holding ~/.claude (tests); `None` is the user's.
    claude_home: Option<PathBuf>,
    /// AI settings instead of settings.json and the environment (tests).
    ai: Option<(verdigris_ai::AiConfig, HashMap<String, String>)>,
    /// This program, started again for New Window and for opening a folder;
    /// `None` (tests) starts nothing.
    program: Option<PathBuf>,
}

impl Config {
    fn parse() -> Result<Self, String> {
        let settings = verdigris_extensions::settings_path();
        let mut config = Self {
            program: std::env::current_exe().ok(),
            keybindings: verdigris_extensions::keybindings_path(),
            sessions: settings
                .as_deref()
                .and_then(Path::parent)
                .map(|d| d.join("sessions.json")),
            settings,
            ..Self::default()
        };
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--measure") => config.measure = true,
                Some("--wait" | "-w") => config.wait = true,
                Some("--screenshot") => {
                    config.screenshot = Some(args.next().ok_or("--screenshot needs a path")?.into())
                }
                Some(flag @ ("--bench-scroll" | "--bench-type" | "--bench-open")) => {
                    config.bench_type = flag == "--bench-type";
                    config.bench_open = flag == "--bench-open";
                    let n = args.next().and_then(|n| n.to_str()?.parse().ok());
                    config.bench_frames = n
                        .filter(|&n| n > 0)
                        .ok_or("--bench-* needs a frame count > 0")?;
                }
                _ => config.path = Some(arg.into()),
            }
        }
        Ok(config)
    }
}

/// VS Code's find widget (Ctrl+F, Ctrl+H) over the focused editor.
#[derive(Default)]
struct FindWidget {
    query: String,
    /// The replace row, shown by Ctrl+H or the chevron.
    replace: Option<String>,
    opts: FindOptions,
    /// Matches in the active document (char ranges) and the current one.
    found: Vec<std::ops::Range<usize>>,
    current: Option<usize>,
    /// Find in Selection (Alt+L): matches only inside this char range.
    scope: Option<std::ops::Range<usize>>,
    /// The selection when the widget opened (typing a query then moves the
    /// selection to the matches): what Find in Selection looks in.
    selection_at_open: Option<std::ops::Range<usize>>,
    /// Replace keeps each match's casing (Alt+P).
    preserve_case: bool,
    /// What `found` was computed for: tab, document version, query, options, scope.
    key: Option<FindKey>,
    /// The input with keyboard focus, until a click in the editor. Text inputs
    /// let Tab and the arrows through, which mustn't edit the text behind.
    focus: Option<&'static str>,
}

/// The menus at the foot of the activity bar, as in VS Code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Corner {
    Accounts,
    Manage,
}

/// What the Accounts menu shows, read in the background when it opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Accounts {
    /// Git's `user.name` and `user.email`.
    git: Option<(String, String)>,
    /// The GitHub CLI's accounts (the active one marked); `None` without `gh`.
    github: Option<Vec<(String, bool)>>,
    /// The Claude Code account's email.
    claude: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindToggle {
    MatchCase,
    WholeWord,
    Regex,
    InSelection,
    PreserveCase,
    Replace,
}

/// Alt+C, Alt+W and Alt+R toggle the find widget's options, as in VS Code.
fn find_toggle_key(c: &str) -> Option<FindToggle> {
    match c.to_ascii_lowercase().as_str() {
        "c" => Some(FindToggle::MatchCase),
        "w" => Some(FindToggle::WholeWord),
        "r" => Some(FindToggle::Regex),
        "l" => Some(FindToggle::InSelection),
        "p" => Some(FindToggle::PreserveCase),
        _ => None,
    }
}

/// The one char typed into `old` to make `new`, if that is all that changed.
fn inserted_char(old: &str, new: &str) -> Option<String> {
    let same = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let mut rest = new.chars().skip(same);
    let c = rest.next()?;
    (rest.eq(old.chars().skip(same))).then(|| c.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    File,
    Edit,
    Selection,
    View,
    Go,
    Help,
}

const MENUS: [(Menu, &str); 6] = [
    (Menu::File, "File"),
    (Menu::Edit, "Edit"),
    (Menu::Selection, "Selection"),
    (Menu::View, "View"),
    (Menu::Go, "Go"),
    (Menu::Help, "Help"),
];

/// Parts resizable by dragging their edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Sidebar,
    Secondary,
    Panel,
    Timeline,
    Outline,
}

/// Sidebar views reachable from the activity bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Explorer,
    Search,
    SourceControl,
    Extensions,
}

/// An editor group (a split): its tabs (workspace tab ids), the one shown,
/// and where its editor is scrolled.
#[derive(Debug, Clone, Default)]
struct Group {
    tabs: Vec<u64>,
    active: Option<u64>,
    top: f32,
    height: f32,
    /// Its size along the split once its sash was dragged (width side by
    /// side, height stacked); `None` shares the room equally.
    size: Option<f32>,
    /// Its measured size, where a drag of its sash starts from.
    area: Size,
}

/// How the editor groups are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplitAxis {
    Right,
    Down,
}

/// At most this many editor groups.
const MAX_GROUPS: usize = 4;

/// How a file's preview shows: instead of its text, or beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preview {
    Only,
    Side,
}

/// Views of the secondary side bar (VS Code's auxiliary bar, where its chat lives).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Secondary {
    Chat,
    Claude,
}

/// Where a terminal lives: the panel's TERMINAL tab, or Claude Code in the
/// secondary side bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    /// The panel's active terminal.
    Panel,
    /// The terminal split beside it (Split Terminal).
    PanelSplit,
    Claude,
}

/// One terminal and the grid its area fits.
#[derive(Default)]
struct TermPane {
    term: Option<Terminal>,
    /// Unique per spawn (across all terminals): output goes to the terminal
    /// whose id it carries, and a closed terminal's is dropped.
    id: u64,
    grid: (u16, u16),
    /// Where a mouse selection started, while the button is down.
    anchor: Option<verdigris_terminal::Cell>,
}

/// Everything a menu item, palette command or shortcut can do; all go through `perform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    NewFile,
    NewWindow,
    /// The Explorer's file operations, on its selected entry.
    ExplorerNewFile,
    ExplorerNewFolder,
    ExplorerRename,
    ExplorerDelete,
    ExplorerDeletePermanently,
    /// The Explorer's Copy / Cut / Paste of files and folders.
    /// Show the active file in the Explorer, focused.
    RevealActiveFile,
    /// Column Selection Mode: Shift+Arrows and plain drags select boxes.
    ToggleColumnSelection,
    /// Pin the active tab (Unpin when it is pinned already), or unpin it.
    PinEditor,
    UnpinEditor,
    ExplorerCopyFile,
    ExplorerCutFile,
    ExplorerPaste,
    ExplorerCollapse,
    CopyPath,
    CopyRelativePath,
    CloseAllEditors,
    CloseOtherEditors,
    CloseEditorsToRight,
    CloseSavedEditors,
    ReopenClosedEditor,
    OpenFile,
    OpenFolder,
    OpenRecent,
    Save,
    SaveAs,
    CloseTab,
    NextTab,
    /// Scroll the view by rows without moving the cursor (a page for
    /// |rows| >= 1000: scrollPageUp/Down).
    Scroll {
        rows: i32,
    },
    PrevTab,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    SelectLine,
    ToggleSidebar,
    ToggleSidebarPosition,
    TogglePanel,
    ToggleTerminal,
    ShowExplorer,
    ShowSearch,
    ShowSourceControl,
    ShowExtensions,
    ShowChat,
    ShowClaudeCode,
    ToggleSecondarySidebar,
    ToggleStatusBar,
    CustomizeLayout,
    QuickOpen,
    CommandPalette,
    GoToDefinition,
    GoToTypeDefinition,
    /// Peek Definition (Alt+F12): the definition in a card under the cursor.
    PeekDefinition,
    /// Go to Implementations (Ctrl+F12): one jumps there, several are listed.
    GoToImplementation,
    FormatDocument,
    RenameSymbol,
    ColorTheme,
    FileIconTheme,
    OpenPreview,
    OpenPreviewSide,
    SplitRight,
    SplitDown,
    /// Focus editor group N (0-based), VS Code's Ctrl+1..
    FocusGroup(u8),
    OpenExternally,
    InstallVsix,
    About,
    Find,
    Replace,
    FindNext,
    FindPrev,
    GoToLine,
    ToggleComment,
    DeleteLine,
    MoveLineUp,
    MoveLineDown,
    CopyLineUp,
    CopyLineDown,
    AddNextOccurrence,
    SelectAllOccurrences,
    JumpToBracket,
    AddCursorAbove,
    AddCursorBelow,
    CursorsAtLineEnds,
    IndentLines,
    OutdentLines,
    ExpandSelection,
    ShrinkSelection,
    /// The status bar's "Spaces: 4": indent using spaces or tabs, convert.
    IndentationPicker,
    /// The status bar's "LF" / "CRLF".
    LineEndingPicker,
    CursorUndo,
    CursorRedo,
    TriggerParameterHints,
    InsertLineBelow,
    InsertLineAbove,
    UpperCase,
    LowerCase,
    TitleCase,
    SortLinesAscending,
    SortLinesDescending,
    JoinLines,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    /// View: Toggle Word Wrap (Alt+Z).
    ToggleWordWrap,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    GoToSymbol,
    GoToWorkspaceSymbol,
    /// F8 / Shift+F8 across files, Alt+F8 / Shift+Alt+F8 in the file.
    Problem {
        forward: bool,
        in_files: bool,
    },
    /// Ctrl+.: the server's fixes and refactorings at the cursor.
    QuickFix,
    FindReferences,
    /// References: Find All References (Shift+Alt+F12), into the REFERENCES panel.
    FindAllReferences,
    NewTerminal,
    SplitTerminal,
    KillTerminal,
    GitCheckout,
    GitCreateBranch,
    GitPull,
    GitPush,
    GitFetch,
    GitSync,
    GitDiscardAll,
    /// Stage only the changes on the selected lines of the active file.
    GitStageSelectedRanges,
    /// Undo the active file's unstaged changes on the selected lines.
    GitRevertSelectedRanges,
    GitStash {
        untracked: bool,
    },
    /// Pop or apply `stash@{0}`.
    GitStashLatest(StashPick),
    /// Pick a stash to pop, apply or drop.
    GitStashPick(StashPick),
    RevertFile,
    OpenSettings,
    OpenSettingsJson,
    OpenKeybindingsJson,
    /// Ctrl+K Ctrl+S: the Keyboard Shortcuts editor.
    OpenKeyboardShortcuts,
}

/// Commands only in the palette, as VS Code's Git ones are.
/// VS Code's keys for these differ per platform.
const COPY_LINE_UP: &str = if cfg!(any(target_os = "windows", target_os = "macos")) {
    "Shift+Alt+Up"
} else {
    "Ctrl+Shift+Alt+Up"
};
const COPY_LINE_DOWN: &str = if cfg!(any(target_os = "windows", target_os = "macos")) {
    "Shift+Alt+Down"
} else {
    "Ctrl+Shift+Alt+Down"
};
const CURSOR_ABOVE: &str = if cfg!(target_os = "windows") {
    "Ctrl+Alt+Up"
} else if cfg!(target_os = "macos") {
    "Cmd+Alt+Up"
} else {
    "Shift+Alt+Up"
};
const CURSOR_BELOW: &str = if cfg!(target_os = "windows") {
    "Ctrl+Alt+Down"
} else if cfg!(target_os = "macos") {
    "Cmd+Alt+Down"
} else {
    "Shift+Alt+Down"
};

const SPLIT_TERMINAL_KEYS: &str = if cfg!(target_os = "macos") {
    "Cmd+\\"
} else {
    "Ctrl+Shift+5"
};

const EXPAND_KEYS: &str = if cfg!(target_os = "macos") {
    "Ctrl+Shift+Cmd+Right"
} else {
    "Shift+Alt+Right"
};
const SHRINK_KEYS: &str = if cfg!(target_os = "macos") {
    "Ctrl+Shift+Cmd+Left"
} else {
    "Shift+Alt+Left"
};

/// The modifiers (besides Alt) of Add Cursor Above/Below on this platform.
fn adds_cursor(m: Modifiers) -> bool {
    if cfg!(target_os = "windows") {
        m.control() && !m.shift()
    } else if cfg!(target_os = "macos") {
        m.logo() && !m.shift()
    } else {
        m.shift() && !m.control()
    }
}

const PALETTE_ONLY: [(&str, Action); 48] = [
    (
        "Preferences: Open Keyboard Shortcuts",
        Action::OpenKeyboardShortcuts,
    ),
    ("Trigger Parameter Hints", Action::TriggerParameterHints),
    (
        "Preferences: Open Keyboard Shortcuts (JSON)",
        Action::OpenKeybindingsJson,
    ),
    ("Fold All", Action::FoldAll),
    ("Unfold All", Action::UnfoldAll),
    (
        "Go to Next Problem in File (Error, Warning, Info)",
        Action::Problem {
            forward: true,
            in_files: false,
        },
    ),
    (
        "Go to Previous Problem in File (Error, Warning, Info)",
        Action::Problem {
            forward: false,
            in_files: false,
        },
    ),
    ("Explorer: New File...", Action::ExplorerNewFile),
    ("Explorer: New Folder...", Action::ExplorerNewFolder),
    ("Explorer: Rename...", Action::ExplorerRename),
    ("Explorer: Delete", Action::ExplorerDelete),
    (
        "Explorer: Delete Permanently",
        Action::ExplorerDeletePermanently,
    ),
    (
        "Explorer: Collapse Folders in Explorer",
        Action::ExplorerCollapse,
    ),
    ("File: Copy Path of Active File", Action::CopyPath),
    (
        "File: Reveal Active File in Explorer View",
        Action::RevealActiveFile,
    ),
    (
        "File: Copy Relative Path of Active File",
        Action::CopyRelativePath,
    ),
    ("View: Close All Editors", Action::CloseAllEditors),
    ("View: Pin Editor", Action::PinEditor),
    ("View: Unpin Editor", Action::UnpinEditor),
    (
        "View: Close Other Editors in Group",
        Action::CloseOtherEditors,
    ),
    (
        "View: Close Editors to the Right in Group",
        Action::CloseEditorsToRight,
    ),
    (
        "View: Close Saved Editors in Group",
        Action::CloseSavedEditors,
    ),
    ("View: Reopen Closed Editor", Action::ReopenClosedEditor),
    ("Quick Fix...", Action::QuickFix),
    ("Transform to Uppercase", Action::UpperCase),
    ("Transform to Lowercase", Action::LowerCase),
    ("Transform to Title Case", Action::TitleCase),
    ("Sort Lines Ascending", Action::SortLinesAscending),
    ("Sort Lines Descending", Action::SortLinesDescending),
    ("Join Lines", Action::JoinLines),
    ("Preferences: Open Settings (UI)", Action::OpenSettings),
    (
        "Preferences: Open Settings (JSON)",
        Action::OpenSettingsJson,
    ),
    ("Git: Checkout to...", Action::GitCheckout),
    ("Git: Create Branch...", Action::GitCreateBranch),
    ("Git: Pull", Action::GitPull),
    ("Git: Push", Action::GitPush),
    ("Git: Fetch", Action::GitFetch),
    ("Git: Sync", Action::GitSync),
    ("Git: Discard All Changes", Action::GitDiscardAll),
    ("Git: Stage Selected Ranges", Action::GitStageSelectedRanges),
    (
        "Git: Revert Selected Ranges",
        Action::GitRevertSelectedRanges,
    ),
    ("Git: Stash", Action::GitStash { untracked: false }),
    (
        "Git: Stash (Include Untracked)",
        Action::GitStash { untracked: true },
    ),
    (
        "Git: Pop Latest Stash",
        Action::GitStashLatest(StashPick::Pop),
    ),
    (
        "Git: Apply Latest Stash",
        Action::GitStashLatest(StashPick::Apply),
    ),
    ("Git: Pop Stash...", Action::GitStashPick(StashPick::Pop)),
    (
        "Git: Apply Stash...",
        Action::GitStashPick(StashPick::Apply),
    ),
    ("Git: Drop Stash...", Action::GitStashPick(StashPick::Drop)),
];

/// (label, keys, action); keys are shown after the platform's primary modifier
/// unless they start with "Ctrl" or "F".
fn menu_items(menu: Menu) -> &'static [(&'static str, &'static str, Action)] {
    match menu {
        Menu::File => &[
            ("New File", "N", Action::NewFile),
            ("New Window", "Shift+N", Action::NewWindow),
            ("Open File...", "O", Action::OpenFile),
            ("Open Folder...", "", Action::OpenFolder),
            ("Open Recent...", "R", Action::OpenRecent),
            ("Save", "S", Action::Save),
            ("Save As...", "Shift+S", Action::SaveAs),
            ("Revert File", "", Action::RevertFile),
            ("Settings", ",", Action::OpenSettings),
            ("Close Editor", "W", Action::CloseTab),
            ("Color Theme...", "", Action::ColorTheme),
            ("File Icon Theme...", "", Action::FileIconTheme),
            ("Install Extension from VSIX...", "", Action::InstallVsix),
        ],
        Menu::Edit => &[
            ("Undo", "Z", Action::Undo),
            ("Redo", "Shift+Z", Action::Redo),
            ("Cut", "X", Action::Cut),
            ("Copy", "C", Action::Copy),
            ("Paste", "V", Action::Paste),
            ("Find", "F", Action::Find),
            ("Replace", "H", Action::Replace),
            ("Toggle Line Comment", "/", Action::ToggleComment),
            ("Delete Line", "Shift+K", Action::DeleteLine),
            ("Indent Line", "]", Action::IndentLines),
            ("Outdent Line", "[", Action::OutdentLines),
            ("Format Document", "Shift+Alt+F", Action::FormatDocument),
        ],
        Menu::Selection => &[
            ("Select All", "A", Action::SelectAll),
            ("Select Line", "L", Action::SelectLine),
            ("Cursor Undo", "U", Action::CursorUndo),
            ("Cursor Redo", "Shift+U", Action::CursorRedo),
            ("Expand Selection", EXPAND_KEYS, Action::ExpandSelection),
            ("Shrink Selection", SHRINK_KEYS, Action::ShrinkSelection),
            ("Copy Line Up", COPY_LINE_UP, Action::CopyLineUp),
            ("Copy Line Down", COPY_LINE_DOWN, Action::CopyLineDown),
            ("Move Line Up", "Alt+Up", Action::MoveLineUp),
            ("Move Line Down", "Alt+Down", Action::MoveLineDown),
            ("Add Next Occurrence", "D", Action::AddNextOccurrence),
            (
                "Select All Occurrences",
                "Shift+L",
                Action::SelectAllOccurrences,
            ),
            ("Add Cursor Above", CURSOR_ABOVE, Action::AddCursorAbove),
            ("Add Cursor Below", CURSOR_BELOW, Action::AddCursorBelow),
            (
                "Add Cursors to Line Ends",
                "Shift+Alt+I",
                Action::CursorsAtLineEnds,
            ),
            ("Column Selection Mode", "", Action::ToggleColumnSelection),
        ],
        Menu::View => &[
            ("Command Palette...", "Shift+P", Action::CommandPalette),
            ("Explorer", "Shift+E", Action::ShowExplorer),
            ("Search", "Shift+F", Action::ShowSearch),
            ("Source Control", "Shift+G", Action::ShowSourceControl),
            ("Extensions", "Shift+X", Action::ShowExtensions),
            ("Chat", "Ctrl+Alt+I", Action::ShowChat),
            ("Claude Code", "", Action::ShowClaudeCode),
            ("Customize Layout...", "", Action::CustomizeLayout),
            ("Toggle Primary Side Bar", "B", Action::ToggleSidebar),
            (
                "Toggle Primary Side Bar Position",
                "",
                Action::ToggleSidebarPosition,
            ),
            (
                "Toggle Secondary Side Bar",
                "Ctrl+Alt+B",
                Action::ToggleSecondarySidebar,
            ),
            ("Toggle Panel", "J", Action::TogglePanel),
            ("Toggle Status Bar", "", Action::ToggleStatusBar),
            ("Fold", "Shift+[", Action::Fold),
            ("Unfold", "Shift+]", Action::Unfold),
            ("Word Wrap", "Alt+Z", Action::ToggleWordWrap),
            ("Zoom In", "=", Action::ZoomIn),
            ("Zoom Out", "-", Action::ZoomOut),
            ("Reset Zoom", "", Action::ZoomReset),
            ("Split Editor Right", "\\", Action::SplitRight),
            ("Split Editor Down", "", Action::SplitDown),
            ("Open Preview", "Shift+V", Action::OpenPreview),
            ("Open Preview to the Side", "", Action::OpenPreviewSide),
            ("Open with System App", "", Action::OpenExternally),
            ("Terminal", "Ctrl+`", Action::ToggleTerminal),
            ("New Terminal", "Ctrl+Shift+`", Action::NewTerminal),
            ("Split Terminal", SPLIT_TERMINAL_KEYS, Action::SplitTerminal),
            ("Kill Terminal", "", Action::KillTerminal),
        ],
        Menu::Go => &[
            ("Go to File...", "P", Action::QuickOpen),
            ("Go to Line/Column...", "Ctrl+G", Action::GoToLine),
            ("Go to Symbol in Editor...", "Shift+O", Action::GoToSymbol),
            (
                "Go to Symbol in Workspace...",
                "T",
                Action::GoToWorkspaceSymbol,
            ),
            ("Go to Definition", "F12", Action::GoToDefinition),
            ("Go to Type Definition", "", Action::GoToTypeDefinition),
            ("Peek Definition", "Alt+F12", Action::PeekDefinition),
            (
                "Go to Implementations",
                "Ctrl+F12",
                Action::GoToImplementation,
            ),
            ("Go to References", "Shift+F12", Action::FindReferences),
            (
                "Find All References",
                "Shift+Alt+F12",
                Action::FindAllReferences,
            ),
            (
                "Next Problem",
                "F8",
                Action::Problem {
                    forward: true,
                    in_files: true,
                },
            ),
            (
                "Previous Problem",
                "Shift+F8",
                Action::Problem {
                    forward: false,
                    in_files: true,
                },
            ),
            ("Go to Bracket", "Shift+\\", Action::JumpToBracket),
            ("Rename Symbol", "F2", Action::RenameSymbol),
            ("Focus First Editor Group", "1", Action::FocusGroup(0)),
            ("Focus Second Editor Group", "2", Action::FocusGroup(1)),
            ("Next Editor", "Ctrl+Tab", Action::NextTab),
            ("Previous Editor", "Ctrl+Shift+Tab", Action::PrevTab),
        ],
        Menu::Help => &[("About", "", Action::About)],
    }
}

fn shortcut_label(keys: &str) -> String {
    match keys {
        "" => String::new(),
        k if k.starts_with("Ctrl")
            || k.contains("Alt")
            || k.starts_with('F') && k.len() <= 3
            || k.starts_with("Shift+F") && k.len() > "Shift+F".len() =>
        {
            k.to_string()
        }
        k => format!("{PRIMARY}{k}"),
    }
}

/// Every menu entry as a palette command, VS Code style ("View: Toggle Panel").
fn palette_commands() -> Vec<(String, String, Action)> {
    MENUS
        .iter()
        .flat_map(|&(menu, category)| {
            menu_items(menu)
                .iter()
                .filter(|(_, _, a)| *a != Action::CommandPalette)
                .map(move |&(label, keys, action)| {
                    (
                        format!("{category}: {}", label.trim_end_matches("...")),
                        shortcut_label(keys),
                        action,
                    )
                })
        })
        .chain(PALETTE_ONLY.iter().map(|&(label, action)| {
            (
                label.trim_end_matches("...").to_string(),
                String::new(),
                action,
            )
        }))
        .collect()
}

/// Workbench shortcuts, checked before editing keys.
fn shortcut_action(key: &Key, m: Modifiers) -> Option<Action> {
    match key {
        // VS Code: Ctrl+PageDown / Ctrl+PageUp switch editors.
        Key::Named(Named::PageDown) if m.command() && !m.shift() => Some(Action::NextTab),
        Key::Named(Named::PageUp) if m.command() && !m.shift() => Some(Action::PrevTab),
        // Alt+PageUp/PageDown scroll a page, Ctrl+Up/Down a line (the cursor stays).
        Key::Named(Named::PageDown) if m.alt() => Some(Action::Scroll { rows: 1000 }),
        Key::Named(Named::PageUp) if m.alt() => Some(Action::Scroll { rows: -1000 }),
        Key::Named(Named::ArrowDown)
            if m.control() && !m.shift() && !m.alt() && !cfg!(target_os = "macos") =>
        {
            Some(Action::Scroll { rows: 1 })
        }
        Key::Named(Named::ArrowUp)
            if m.control() && !m.shift() && !m.alt() && !cfg!(target_os = "macos") =>
        {
            Some(Action::Scroll { rows: -1 })
        }
        Key::Named(Named::Tab) if m.control() => Some(if m.shift() {
            Action::PrevTab
        } else {
            Action::NextTab
        }),
        Key::Named(Named::F1) => Some(Action::CommandPalette),
        // VS Code's secondary side bar: Ctrl+Alt+B.
        Key::Character(c) if m.control() && m.alt() && c.eq_ignore_ascii_case("b") => {
            Some(Action::ToggleSecondarySidebar)
        }
        // VS Code's chat: Ctrl+Alt+I.
        Key::Character(c) if m.control() && m.alt() && c.eq_ignore_ascii_case("i") => {
            Some(Action::ShowChat)
        }
        // Ctrl+` on every platform, as in VS Code; with Shift (`~` on US layouts) a new one.
        Key::Character(c) if m.control() && !m.shift() && c.as_str() == "`" => {
            Some(Action::ToggleTerminal)
        }
        Key::Character(c) if m.control() && m.shift() && matches!(c.as_str(), "`" | "~") => {
            Some(Action::NewTerminal)
        }
        Key::Named(Named::F12) if m.shift() && m.alt() => Some(Action::FindAllReferences),
        Key::Named(Named::F12) if m.control() => Some(Action::GoToImplementation),
        Key::Named(Named::F12) if m.alt() && !m.shift() => Some(Action::PeekDefinition),
        Key::Named(Named::F12) if m.shift() => Some(Action::FindReferences),
        Key::Named(Named::F12) => Some(Action::GoToDefinition),
        Key::Named(Named::F8) => Some(Action::Problem {
            forward: !m.shift(),
            in_files: !m.alt(),
        }),
        Key::Named(Named::F3) => Some(if m.shift() {
            Action::FindPrev
        } else {
            Action::FindNext
        }),
        // Alt+Up/Down move lines; with Shift (Ctrl+Shift+Alt on Linux) they copy;
        // the platform's other modifier adds a cursor (see `adds_cursor`).
        Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) if m.alt() => {
            let down = *arrow == Named::ArrowDown;
            if adds_cursor(m) {
                return Some(if down {
                    Action::AddCursorBelow
                } else {
                    Action::AddCursorAbove
                });
            }
            Some(match (m.shift(), down) {
                (true, false) => Action::CopyLineUp,
                (true, true) => Action::CopyLineDown,
                (false, false) => Action::MoveLineUp,
                (false, true) => Action::MoveLineDown,
            })
        }
        // Go to Line is Ctrl+G on every platform, as in VS Code.
        Key::Character(c) if m.control() && !m.shift() && !m.alt() && c.as_str() == "g" => {
            Some(Action::GoToLine)
        }
        Key::Named(Named::F2) => Some(Action::RenameSymbol),
        Key::Character(c)
            if m.alt()
                && !m.shift()
                && !m.control()
                && !m.logo()
                && c.eq_ignore_ascii_case("z") =>
        {
            Some(Action::ToggleWordWrap)
        }
        // Expand/Shrink Selection: Shift+Alt+Right/Left, Ctrl+Shift+Cmd on macOS
        // (where Shift+Option+arrows select words).
        Key::Named(arrow @ (Named::ArrowLeft | Named::ArrowRight))
            if if cfg!(target_os = "macos") {
                m.control() && m.shift() && m.logo()
            } else {
                m.alt() && m.shift() && !m.control()
            } =>
        {
            Some(if *arrow == Named::ArrowRight {
                Action::ExpandSelection
            } else {
                Action::ShrinkSelection
            })
        }
        Key::Named(Named::Enter) if m.command() && !m.alt() => Some(if m.shift() {
            Action::InsertLineAbove
        } else {
            Action::InsertLineBelow
        }),
        Key::Character(c)
            if m.alt() && m.shift() && !m.command() && c.eq_ignore_ascii_case("i") =>
        {
            Some(Action::CursorsAtLineEnds)
        }
        // VS Code's Format Document on Windows and macOS (Linux's Ctrl+Shift+I is below).
        Key::Character(c)
            if m.alt() && m.shift() && !m.command() && c.eq_ignore_ascii_case("f") =>
        {
            Some(Action::FormatDocument)
        }
        Key::Character(c) if m.command() && !m.alt() => {
            match (c.to_lowercase().as_str(), m.shift()) {
                ("n", false) => Some(Action::NewFile),
                ("n", true) => Some(Action::NewWindow),
                // Split Terminal: Ctrl+Shift+5 (Shift may turn 5 into %).
                ("5" | "%", true) if !cfg!(target_os = "macos") => Some(Action::SplitTerminal),
                ("t", true) => Some(Action::ReopenClosedEditor),
                ("o", false) => Some(Action::OpenFile),
                ("r", false) => Some(Action::OpenRecent),
                ("s", false) => Some(Action::Save),
                ("s", true) => Some(Action::SaveAs),
                ("w", false) => Some(Action::CloseTab),
                ("b", false) => Some(Action::ToggleSidebar),
                ("j", false) => Some(Action::TogglePanel),
                ("c", false) => Some(Action::Copy),
                ("x", false) => Some(Action::Cut),
                ("v", false) => Some(Action::Paste),
                ("p", false) => Some(Action::QuickOpen),
                ("p", true) => Some(Action::CommandPalette),
                ("e", true) => Some(Action::ShowExplorer),
                ("f", true) => Some(Action::ShowSearch),
                ("g", true) => Some(Action::ShowSourceControl),
                ("x", true) => Some(Action::ShowExtensions),
                ("v", true) => Some(Action::OpenPreview),
                ("\\", false) => Some(Action::SplitRight),
                ("\\" | "|", true) => Some(Action::JumpToBracket),
                // Shift may turn [ and ] into { and }.
                ("[" | "{", true) => Some(Action::Fold),
                ("]" | "}", true) => Some(Action::Unfold),
                ("]", false) => Some(Action::IndentLines),
                ("u", false) => Some(Action::CursorUndo),
                ("u" | "U", true) => Some(Action::CursorRedo),
                ("[", false) => Some(Action::OutdentLines),
                // Shift may turn "=" into "+": both zoom in, as in VS Code.
                ("=" | "+", _) => Some(Action::ZoomIn),
                ("-", false) => Some(Action::ZoomOut),
                (n @ ("1" | "2" | "3" | "4"), false) => {
                    n.parse::<u8>().ok().map(|n| Action::FocusGroup(n - 1))
                }
                ("i", true) => Some(Action::FormatDocument),
                ("f", false) => Some(Action::Find),
                ("h", false) => Some(Action::Replace),
                ("/", false) => Some(Action::ToggleComment),
                ("k", true) => Some(Action::DeleteLine),
                ("d", false) => Some(Action::AddNextOccurrence),
                ("l", true) => Some(Action::SelectAllOccurrences),
                ("o", true) => Some(Action::GoToSymbol),
                ("t", false) => Some(Action::GoToWorkspaceSymbol),
                (".", false) => Some(Action::QuickFix),
                (",", false) => Some(Action::OpenSettings),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Status bar language mode, from the file extension.
fn language(path: Option<&Path>) -> &'static str {
    match path.and_then(|p| p.extension()).and_then(|e| e.to_str()) {
        Some("rs") => "Rust",
        Some("toml") => "TOML",
        Some("md") => "Markdown",
        Some("json") => "JSON",
        Some("yml" | "yaml") => "YAML",
        Some("py") => "Python",
        Some("js" | "mjs" | "cjs") => "JavaScript",
        Some("ts") => "TypeScript",
        Some("tsx") => "TypeScript JSX",
        Some("jsx") => "JavaScript JSX",
        Some("go") => "Go",
        Some("c" | "h") => "C",
        Some("cpp" | "cc" | "hpp") => "C++",
        Some("java") => "Java",
        Some("sh" | "bash") => "Shell Script",
        Some("html") => "HTML",
        Some("css") => "CSS",
        Some("svg" | "xml") => "XML",
        _ => "Plain Text",
    }
}

/// A language's line comment and block comment pair, for Ctrl+/.
fn comment_tokens(language: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    match language {
        "Rust" | "JavaScript" | "TypeScript" | "TypeScript JSX" | "JavaScript JSX" | "Go" | "C"
        | "C++" | "Java" | "JSON" => (Some("//"), Some(("/*", "*/"))),
        "TOML" | "YAML" | "Python" | "Shell Script" => (Some("#"), None),
        "CSS" => (None, Some(("/*", "*/"))),
        "HTML" | "XML" | "Markdown" => (None, Some(("<!--", "-->"))),
        _ => (None, None),
    }
}

struct App {
    workspace: Workspace,
    explorer: Explorer,
    view: View,
    sidebar: bool,
    /// Activity bar and side bar on the right of the editor.
    sidebar_right: bool,
    panel: bool,
    /// Part sizes, changed by dragging their sashes.
    sidebar_width: f32,
    panel_height: f32,
    /// Menu title under the pointer.
    menu_hover: Option<Menu>,
    timeline_height: f32,
    /// The Explorer's OUTLINE: open?, its height, the symbols of the file and
    /// version it shows, and the request in flight.
    outline_open: bool,
    outline_height: f32,
    outline: Option<(PathBuf, u64, Vec<verdigris_application::DocumentSymbol>)>,
    outline_request: Option<(u64, PathBuf, u64)>,
    /// The OUTLINE's filter text and order.
    outline_filter: String,
    outline_sort: OutlineSort,
    /// The file and version whose folding ranges the document holds, and
    /// the request in flight for the active file.
    folding: Option<(PathBuf, u64)>,
    folding_request: Option<(u64, PathBuf, u64)>,
    menu: Option<Menu>,
    palette: Option<Palette>,
    /// Workspace files for Quick Open, loaded once in the background.
    // LIMIT: never refreshed while running (no watcher); reopen the folder to pick up new files.
    files: Option<Vec<PathBuf>>,
    search_query: String,
    /// The Search view's Match Case / Whole Word / Regex toggles.
    search_opts: FindOptions,
    /// Files to include / exclude (glob patterns), shown by the "..." toggle.
    search_include: String,
    search_exclude: String,
    search_details: bool,
    /// Git status of the open folder; `None` outside a repository (or without git).
    repo: Option<RepoStatus>,
    commit_message: String,
    /// The file the Timeline shows, and its commits (newest first).
    timeline_for: Option<PathBuf>,
    timeline: Vec<Commit>,
    /// The first git status arrived and no Timeline load is in flight
    /// (so --screenshot shows decorations and history).
    git_checked: bool,
    timeline_loading: bool,
    /// Bumped by every git status read; staged copies older than this get reloaded.
    git_gen: u64,
    /// Staged copy per file (for the gutter quick diff), tagged with `git_gen`.
    originals: std::collections::HashMap<PathBuf, (u64, Option<String>)>,
    original_loading: Option<(PathBuf, u64)>,
    /// Inline diff shown in place of the editor (Source Control → click a file).
    diff: Option<DiffView>,
    /// Language servers by name, started when a file they serve is opened.
    lsp: std::collections::HashMap<&'static str, LspClient>,
    /// Servers that failed to start or stopped; not retried until restart.
    lsp_failed: std::collections::HashSet<&'static str>,
    /// Documents the servers know: path → (server, version sent).
    lsp_synced: std::collections::HashMap<PathBuf, (&'static str, u64)>,
    diagnostics: std::collections::HashMap<PathBuf, Vec<Diagnostic>>,
    /// The Go to Definition request still wanted (newer ones replace it).
    definition_request: Option<u64>,
    /// Peek Definition: the request is a peek, and the card it opened.
    peek_wanted: bool,
    peek: Option<Peek>,
    /// A pull/push/fetch/sync running (its label), so another waits.
    git_busy: Option<&'static str>,
    /// Paths a first Discard click asked about.
    confirm_discard: Option<Vec<PathBuf>>,
    /// Create Branch's name prompt.
    branch_input: Option<String>,
    /// Git: Stash's message prompt: (include untracked, message so far).
    stash_input: Option<(bool, String)>,
    /// Changes shown inline instead of side by side.
    diff_inline: bool,
    /// A save refused because this file changed on disk: the editor asks what to do.
    save_conflict: Option<PathBuf>,
    /// Pending Find All References and Go to Symbol requests.
    references_request: Option<u64>,
    /// The request is Find All References: its answer fills the panel.
    references_to_panel: bool,
    /// The REFERENCES panel's results, with each one's line of code.
    reference_list: Vec<(verdigris_application::Location, String)>,
    symbols_request: Option<u64>,
    /// The latest `#` query sent; older answers are dropped.
    workspace_symbols_request: Option<u64>,
    code_actions_request: Option<u64>,
    panel_tab: PanelTab,
    /// The panel's terminal and Claude Code's, each started when first shown.
    /// The panel's terminals (never empty; an unstarted one has no `term`).
    panel_terms: Vec<TermPane>,
    panel_active: usize,
    /// Split Terminal: the terminal shown beside the active one (an index into
    /// `panel_terms`).
    // LIMIT: two terminals side by side at most; VS Code splits further.
    panel_split: Option<usize>,
    /// Terminals started so far: the next spawn's id.
    term_spawns: u64,
    claude_term: TermPane,
    /// The terminal that gets the keys (from a click in it until a click in the editor).
    focus_pane: Option<Pane>,
    /// Claude Code wasn't found on PATH when last opened.
    claude_missing: bool,
    /// The Claude Code panel, its CLI process, and that process' number (events
    /// of an earlier process are dropped).
    claude: claude_view::Panel,
    claude_session: Option<verdigris_ai::claude_code::Session>,
    claude_run: u64,
    /// Files shown as previews (Markdown, SVG): instead of the text, or beside it.
    previews: HashMap<PathBuf, Preview>,
    /// Previewed Markdown files parsed: path -> (document version, dark theme,
    /// items); a dark theme picks `<picture>`'s dark images.
    markdown: HashMap<PathBuf, (u64, bool, Vec<iced::widget::markdown::Item>)>,
    /// The secondary side bar, opposite the primary one.
    secondary: bool,
    secondary_view: Secondary,
    secondary_width: f32,
    status_bar: bool,
    completion: Option<CompletionPopup>,
    /// Ask for completions after this update's changes reach the server.
    completion_wanted: bool,
    hover: Option<HoverPopup>,
    signature: Option<SignaturePopup>,
    /// Ask for signature help after this update's changes reach the server.
    signature_wanted: bool,
    rename: Option<RenameBox>,
    /// Formatting asked for: (request, file, document version then).
    format_request: Option<(u64, PathBuf, u64)>,
    /// Format on save: the format request, and the tab to save once it is answered.
    format_then_save: Option<(u64, u64)>,
    /// Quick diff per file, valid for one (document version, `git_gen`).
    diffs: std::cell::RefCell<std::collections::HashMap<PathBuf, QuickDiff>>,
    /// Word wrap layouts per tab: (version, width, folds, rows), rebuilt when
    /// any of those changes.
    wrap_layouts: std::cell::RefCell<HashMap<u64, WrapLayout>>,
    /// The sticky lines' colors, for the (tab, version, lines) they were made for.
    sticky_highlights: std::cell::RefCell<Option<StickyColors>>,
    /// Each editor group's text area width, for word wrap.
    editor_widths: HashMap<usize, f32>,
    /// View: Toggle Word Wrap (Alt+Z) flips `editor.wordWrap` for this window.
    wrap_toggled: bool,
    /// Bracket depth at each line start, per tab: (document version, depths
    /// from line 0 as far as has been shown).
    bracket_depths: std::cell::RefCell<std::collections::HashMap<u64, (u64, Vec<u32>)>>,
    replace_text: String,
    /// Replace All was clicked once; the next click replaces (it rewrites files).
    replace_armed: bool,
    /// Save As prompt: the path being typed, and whether overwriting was confirmed.
    save_as: Option<(String, bool)>,
    /// Open File / Open Folder: (a folder?, the typed path).
    open_path: Option<(bool, String)>,
    /// The Explorer entry last clicked: what its file operations act on.
    explorer_target: Option<PathBuf>,
    /// New File / New Folder / Rename in the Explorer, with the typed name.
    explorer_prompt: Option<(ExplorerOp, String)>,
    /// Delete was asked once for this path (permanently?); asking again does it.
    pending_delete: Option<(PathBuf, bool)>,
    chat: Chat,
    market: ext_view::Marketplace,
    /// Bumped per Open VSX search, so a slow older answer is dropped.
    ext_search_id: u64,
    /// Path typed into the "Install from VSIX" prompt.
    vsix: Option<String>,
    /// The applied color theme and iced's theme made from it.
    theme: ThemeEntry,
    iced_theme: iced::Theme,
    /// Themes listed by the open color theme picker.
    themes: Vec<ThemeEntry>,
    /// The file icon theme in use (none by default, as Verdigris ships none).
    icon_theme: Option<(IconThemeEntry, Arc<IconTheme>)>,
    /// Icon themes listed by the open picker; its first choice is "None".
    icon_themes: Vec<IconThemeEntry>,
    /// The icon theme being loaded; a slower, superseded load is dropped.
    icon_loading: Option<String>,
    /// The open theme picker and what to restore if it is dismissed (arrows preview).
    quick_pick: Option<QuickPick>,
    search_hits: Vec<SearchHit>,
    search_status: String,
    /// Bumped per query so slower, stale searches are dropped.
    search_generation: u64,
    output: Vec<String>,
    /// Transient status-bar text (last action's result).
    message: String,
    /// Tab whose unsaved changes the user was warned about; closing it again discards them.
    /// The tab (id) whose unsaved changes a second close discards.
    pending_discard: Option<u64>,
    /// Files closed, latest last, with their cursors: Reopen Closed Editor.
    closed: Vec<(PathBuf, LineCol)>,
    /// Editor groups (VS Code's splits); `focused` shows the workspace's active
    /// tab and owns `top`/`height`, the others keep their own.
    groups: Vec<Group>,
    focused: usize,
    split: SplitAxis,
    /// Keyboard modifiers now (Alt on the split button splits down).
    modifiers: Modifiers,
    /// The app icon at the title bar's left; one handle, so it is uploaded once.
    logo: image::Handle,
    /// Maximized from our title bar (its button shows Restore; edges don't resize).
    maximized: bool,
    /// The window's size, to keep context menus inside it.
    window_size: Size,
    find: Option<FindWidget>,
    /// Watches the open folders, open files' folders and `.git` (ADR-0012).
    watcher: Option<DirWatcher>,
    /// The folders last asked of `watcher` (some may have failed to watch).
    watch_wanted: std::collections::HashSet<PathBuf>,
    /// Where this folder's session is saved on close: set when a folder (not a
    /// single file) was opened and sessions are on.
    session_file: Option<PathBuf>,
    /// settings.json as last read, and the settings in effect from it.
    user_settings: UserSettings,
    /// keybindings.json and VS Code's chords, looked up before the default shortcuts.
    keymap: keymap::Keymap,
    /// The Keyboard Shortcuts editor's rows, made when it opens or changes.
    keys_rows: Vec<keys_view::Row>,
    /// The first key of a chord, waiting for the second.
    chord: Option<keymap::Stroke>,
    /// Expand Selection's earlier selections (oldest first), and what the last
    /// expand or shrink selected: Shrink goes back while that is still selected.
    expand_history: Vec<Vec<(usize, usize)>>,
    expanded: Option<Vec<(usize, usize)>>,
    /// Find history (oldest first, at most 20), and where Up/Down in the find
    /// input are in it.
    find_history: History,
    replace_history: History,
    /// The Search view's earlier queries, and whether its query input has
    /// the keys (so Up/Down walk them instead of moving the cursor).
    search_history: History,
    search_focus: bool,
    /// Of the Search view's inputs, the replace one has the keys; its history.
    search_in_replace: bool,
    search_replace_history: History,
    /// Per tab, the indentation detected in its file or picked in the status
    /// bar, over `editor.insertSpaces` / `editor.tabSize`: (spaces, size).
    indents: HashMap<u64, (bool, usize)>,
    /// Cursor Undo: earlier cursors of the active tab (oldest first) while its
    /// text stays the same, and the cursors seen last: (tab, version, ranges).
    cursor_history: Vec<Ranges>,
    /// What Cursor Undo went back from, for Cursor Redo.
    cursor_redo: Vec<Ranges>,
    /// Shift+Alt+drag: where the column selection started (line, visual column).
    box_from: Option<(usize, usize)>,
    /// A drag after a double-click (by words) or a triple-click (`true`: by
    /// lines), from the unit first selected.
    drag_unit: Option<(bool, std::ops::Range<usize>)>,
    /// A press on the selection, where it was: the release moves (or copies)
    /// the selected text there, or places the cursor if it didn't leave it.
    text_drag: Option<usize>,
    /// Column Selection Mode, and the box Shift+Arrows grow in it: (anchor,
    /// head) as (line, visual column), and the selections that box made.
    column_mode: bool,
    box_keys: Option<BoxKeys>,
    cursor_seen: Option<(u64, u64, Ranges)>,
    /// The folder's `.vscode/settings.json`, over the user's; `None` for a single file.
    workspace_settings: Option<UserSettings>,
    prefs: prefs::Prefs,
    /// The Settings editor (Ctrl+,), when open over the editor.
    settings_ui: Option<settings_view::State>,
    /// The Keyboard Shortcuts editor, when open (in place of the editor).
    keys_ui: Option<keys_view::State>,
    /// The open Accounts or Manage menu, and the accounts it shows (`None`
    /// while they load).
    corner: Option<Corner>,
    /// The open context menu and where the right-click was.
    context_menu: Option<(ContextMenu, iced::Point)>,
    /// The preview tab (italic): the next file opened from the Explorer
    /// replaces it, until it is edited or double-clicked.
    preview_tab: Option<u64>,
    /// The Explorer's tree has the keys (after a click in it), as in VS Code:
    /// arrows move its selection, Enter opens, F2 renames, Delete deletes.
    explorer_focus: bool,
    /// Files copied or cut in the Explorer: (what, cut).
    file_clipboard: Option<(PathBuf, bool)>,
    /// Pinned tabs: first in their group, with a pin, kept by Close Others/All.
    pinned: std::collections::HashSet<u64>,
    /// Where each tab was last scrolled to, for coming back to it.
    tab_tops: HashMap<u64, f32>,
    /// Expand Selection waiting for the language server: (request, version,
    /// the selections it was asked about).
    expand_request: Option<(u64, u64, Ranges)>,
    /// The Explorer entry being dragged.
    dragging: Option<PathBuf>,
    /// A drop waiting for its confirmation: (what, into which folder).
    pending_move: Option<(PathBuf, PathBuf)>,
    /// The active file `explorer.autoReveal` last showed.
    revealed: Option<PathBuf>,
    accounts: Option<Accounts>,
    /// Auto save after a delay: when it is due, and whether a timer runs.
    autosave_due: Option<Instant>,
    autosave_timer: bool,
    /// The edit and the tab auto save last saw.
    autosave_seen: Option<(u64, u64)>,
    autosave_active: Option<u64>,
    /// Layout and open files as last persisted; a save is due a second after
    /// they change, so a crash or a killed window loses little.
    persist_key: u64,
    persist_due: Option<Instant>,
    persist_timer: bool,
    /// Scroll offset and height of the visible text, for virtualization.
    // LIMIT: one scroll position shared by all tabs (reset on switch); keep one per tab.
    top: f32,
    height: f32,
    /// Measured monospace cell widths, for mapping clicks to columns: the
    /// terminal's (at the default font size) and the editor's (at `editor.fontSize`).
    char_width: f32,
    editor_char_width: f32,
    /// The indent guide glyph that fits the editor's cell (`editor::guide_glyph`).
    guide_glyph: Option<char>,
    /// Left edge of each menu title, where its dropdown opens.
    menu_x: [f32; MENUS.len()],
    highlighter: TreeSitter,
    /// Highlighted lines per file, valid for one document version. Filled lazily
    /// from `view` (hence the RefCell): only files actually shown get parsed.
    highlights:
        std::cell::RefCell<std::collections::HashMap<PathBuf, (u64, std::rc::Rc<Highlighted>)>>,
    started: Instant,
    config: Config,
    first_frame_seen: bool,
    shot_requested: bool,
    bench: Vec<Instant>,
    /// `--bench-open`: the files opened in turn.
    bench_files: Option<Vec<PathBuf>>,
}

#[derive(Debug, Clone)]
enum Message {
    Key(keyboard::Event),
    /// Escape, seen even when a text input captured it.
    Escape,
    Scrolled(usize, Viewport),
    /// Left press in the text area (position in its coordinates); see `click_area`.
    EditorPress(usize, iced::Point, Modifiers),
    EditorDrag(iced::Point),
    EditorDoubleClick(usize, iced::Point),
    EditorTripleClick(usize, iced::Point),
    /// The mouse button came up after a press in the text (ends a text drag).
    EditorRelease(usize, iced::Point),
    ReplaceInput(String),
    ReplaceAll,
    SaveAsInput(String),
    SaveAsSubmit,
    OpenPathInput(String),
    OpenPathSubmit,
    ExplorerPromptInput(String),
    ExplorerPromptSubmit,
    /// Installed themes found on disk, to list in the theme picker.
    ThemesLoaded(Vec<ThemeEntry>),
    IconThemesLoaded(Vec<IconThemeEntry>),
    /// A file icon theme finished loading; `true` saves it as the user's choice.
    IconThemeLoaded(IconThemeEntry, Result<Arc<IconTheme>, String>, bool),
    SettingsSaved(Result<(), String>),
    TerminalEvent(Pane, u64, verdigris_terminal::Event),
    /// A terminal area was laid out at this size.
    TerminalArea(Pane, iced::Size),
    TerminalFocus(Pane),
    /// Mouse wheel over a terminal, in lines (positive = back in history).
    TerminalScroll(Pane, f32),
    TerminalPaste(Pane, Option<String>),
    /// Context menu: copy the selection, paste the clipboard, select the screen.
    TerminalCopy(Pane),
    TerminalPasteKey(Pane),
    TerminalSelectAll(Pane),
    /// Mouse on a terminal's text: press (starts a selection), drag, double-click.
    TerminalPress(Pane, iced::Point),
    TerminalDrag(Pane, iced::Point),
    TerminalDouble(Pane, iced::Point),
    /// Show panel terminal `n`.
    SelectTerminal(usize),
    /// The Settings editor's own messages.
    Settings(settings_view::Msg),
    /// Installed color and icon themes, for the Settings editor's dropdowns.
    SettingsThemes(Vec<ThemeEntry>, Vec<IconThemeEntry>),
    /// A delayed auto save, and a delayed state save, may be due.
    AutoSaveDue,
    PersistDue,
    /// The window lost focus (auto save `onFocusChange`).
    WindowUnfocused,
    /// Open (or with `None` close) the Accounts or Manage menu.
    Corner(Option<Corner>),
    AccountsLoaded(Accounts),
    /// A command typed into a new terminal (`gh auth login`, which asks).
    RunInTerminal(&'static str),
    /// The Settings editor, on one category.
    OpenSettingsAt(&'static str),
    /// Discard Changes on these paths: the first click asks, the second does it.
    Discard(Vec<PathBuf>),
    /// A pull, push, fetch or sync finished: (what, git's last line or error).
    GitRemoteDone(&'static str, Result<String, String>),
    StashesLoaded(StashPick, Result<Vec<verdigris_application::Stash>, String>),
    BranchesLoaded(Result<Vec<verdigris_application::Branch>, String>),
    BranchInput(String),
    BranchSubmit,
    StashInput(String),
    StashSubmit,
    /// Side by side or inline changes.
    ToggleDiffInline,
    /// The save conflict's answers.
    ConflictCompare,
    ConflictOverwrite,
    ConflictDismiss,
    ShowSecondary(Secondary),
    /// A link clicked in a Markdown preview.
    PreviewLink(String),
    OpenExternal(PathBuf),
    ClaudeInput(String),
    ClaudeSend,
    ClaudeStop,
    ClaudeNew,
    ClaudeHistory,
    ClaudeHistoryLoaded(Vec<verdigris_ai::claude_code::SessionSummary>),
    ClaudeMode,
    ClaudeModel,
    ClaudeToggleFile,
    ClaudeToggleTerminal,
    ClaudeToggleTool(String),
    /// (request id, allow, always)
    ClaudeAnswer(String, bool, bool),
    ClaudeEvent(u64, verdigris_ai::claude_code::Event),
    ChatInput(String),
    ChatSend,
    ChatStop,
    ChatNew,
    ChatToggleContext,
    ChatStream(u64, ChatStream),
    ExtQuery(String),
    ExtSearch,
    ExtResults(u64, Result<Vec<verdigris_extensions::Listing>, String>),
    ExtInstall(usize),
    ExtInstalled(Result<verdigris_extensions::Installed, String>),
    ExtUninstall(PathBuf),
    ExtList(Vec<verdigris_extensions::InstalledExtension>),
    VsixInput(String),
    VsixSubmit,
    VsixInstalled(Result<verdigris_extensions::Installed, String>),
    GitRefresh,
    GitStatus(Result<Option<RepoStatus>, String>),
    Stage(Vec<PathBuf>),
    Unstage(Vec<PathBuf>),
    /// A stage/unstage finished (error text on failure).
    GitDone(Result<(), String>),
    CommitInput(String),
    CommitSubmit,
    Committed(Result<String, String>),
    TimelineLoaded(PathBuf, Result<Vec<Commit>, String>),
    OriginalLoaded(PathBuf, u64, Result<Option<String>, String>),
    /// Show a changed file's diff: staged (HEAD ↔ index) or not (index ↔ working copy).
    OpenChanges(PathBuf, bool),
    ChangesLoaded(DiffView),
    CloseDiff,
    /// An event from the named language server.
    Lsp(&'static str, LanguageEvent),
    ShowPanel(PanelTab),
    /// Accept the completion at this row of the shown list.
    CompletionPick(usize),
    EditorHover(usize, iced::Point),
    RenameInput(String),
    RenameSubmit,
    EditorUnhover,
    /// Print a line to the Output panel and show it.
    ShowInOutput(String),
    Frame(Instant),
    ShotSaved(String),
    /// No-op whose only effect is a redraw (see `redraw_after`).
    Redraw,
    /// Clipboard contents for a paste (`None`: empty or not text).
    Paste(Option<String>),
    Action(Action),
    OpenFile(PathBuf),
    OpenAt(PathBuf, usize, usize),
    ToggleDir(PathBuf),
    /// (group, tab id)
    ActivateTab(usize, u64),
    CloseTab(usize, u64),
    /// The split button: right, or down with Alt held.
    SplitButton,
    /// Paths the file watcher saw change, one debounced batch.
    FilesChanged(Vec<PathBuf>),
    /// Format on save took too long: save as it is.
    FormatSaveTimeout(u64),
    /// The OUTLINE header: show or hide its symbols.
    ToggleOutline,
    /// An editor group's text area got its size (word wrap follows the width).
    EditorArea(usize, iced::Size),
    Keys(keys_view::Msg),
    /// A sticky scroll line was clicked: go to it.
    StickyClick(usize, usize),
    FindInput(String),
    FindReplaceInput(String),
    FindToggle(FindToggle),
    /// Enter in the find input: next match, or previous with Shift.
    FindSubmit,
    /// The arrows: next (true) or previous match.
    FindStep(bool),
    FindReplaceOne,
    FindReplaceAll,
    FindClose,
    /// A press on the title bar's empty space: closes a menu, else moves the window.
    TitleBarPress,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    /// The window manager asks to close (Alt+F4, its close button).
    CloseRequested(window::Id),
    WindowResize(window::Direction),
    /// The window changed size: maximized (by us or the window manager) or not.
    WindowResized(window::Id, Size),
    Maximized(bool),
    /// An editor action from a group's tab bar: focus the group, then run it
    /// (Alt turns Split Right into Split Down, as in VS Code).
    ActionIn(usize, Action),
    OpenMenu(Menu),
    /// The pointer entered a menu title: switches menus while one is open.
    HoverMenu(Menu),
    LeaveMenu,
    Resize(Part, f32),
    CloseMenu,
    /// A right-click in a group's text: (group, point in the text, in the window).
    EditorRightClick(usize, iced::Point, iced::Point),
    /// A single click on a file in the Explorer: open it in the preview tab.
    PreviewFile(PathBuf),
    /// Keep a preview tab open (a double-click on it).
    PinTab(u64),
    /// The pin on a pinned tab was clicked.
    Unpin(u64),
    /// Explorer drag and drop: a row is dragged, the drag ended (cleared
    /// once the drop it may have made is handled), dropped on a row.
    DragStart(PathBuf),
    DragEnd,
    DragDone,
    DropOn(PathBuf),
    /// The answer to "move this there?" after a drop.
    ConfirmMove(bool),
    /// The answer to "discard these changes?".
    ConfirmDiscard(bool),
    OutlineFilter(String),
    OutlineSort(OutlineSort),
    /// An editor group's measured size, and its sash dragged to a size.
    GroupArea(usize, Size),
    GroupSize(usize, f32),
    /// A breadcrumb symbol (index into the outline) was clicked.
    BreadcrumbSymbol(usize),
    /// A file or folder dropped on the window from outside.
    FileDropped(PathBuf),
    /// Show a file or folder in the Explorer, its folders opened (a breadcrumb click).
    Reveal(PathBuf),
    /// A paste in the Explorer finished: (what, cut, where it went).
    Pasted(PathBuf, bool, Result<PathBuf, String>),
    /// A right-click, at a window point.
    ContextMenu(ContextMenu, iced::Point),
    /// A pick in the context menu: done to what was right-clicked.
    ContextPick(Action),
    /// A pick in the context menu that is a message of its own.
    ContextRun(Box<Message>),
    ShowView(View),
    SearchInput(String),
    /// Enter in the Search view's query input.
    SearchSubmit,
    SearchToggle(FindToggle),
    SearchInclude(String),
    SearchExclude(String),
    /// The "..." under the search box: files to include / exclude.
    ToggleSearchDetails,
    SearchDone(u64, Result<Vec<SearchHit>, String>),
    FilesLoaded(Result<Vec<PathBuf>, String>),
    PaletteInput(String),
    PaletteSubmit,
    PalettePick(Target<Action>),
    ClosePalette,
}

impl App {
    fn boot(config: Config, started: Instant) -> (Self, Task<Message>) {
        // `is_dir` stats the path; the presentation layer is the composition root here.
        // Absolute, so Explorer paths compare equal to the absolute paths git reports.
        // LIMIT: a root reached through a symlink still differs from git's resolved
        // toplevel; canonicalize both if that shows up.
        let path = config
            .path
            .as_deref()
            .map(|p| std::path::absolute(p).unwrap_or(p.into()));
        let (root, file) = match &path {
            Some(p) if p.is_dir() => (p.clone(), None),
            Some(p) => (
                p.parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .map_or(".".into(), Path::to_path_buf),
                Some(p.clone()),
            ),
            None => (std::env::current_dir().unwrap_or_else(|_| ".".into()), None),
        };
        let mut app = Self {
            workspace: Workspace::default(),
            explorer: Explorer::new(root),
            view: View::Explorer,
            sidebar: true,
            sidebar_right: false,
            panel: false,
            sidebar_width: SIDEBAR_WIDTH,
            menu_hover: None,
            panel_height: PANEL_HEIGHT,
            timeline_height: TIMELINE_HEIGHT,
            outline_open: true,
            outline_height: TIMELINE_HEIGHT,
            outline: None,
            outline_request: None,
            outline_filter: String::new(),
            outline_sort: OutlineSort::Position,
            folding: None,
            folding_request: None,
            menu: None,
            palette: None,
            vsix: None,
            chat: Chat::default(),
            market: ext_view::Marketplace::default(),
            ext_search_id: 0,
            theme: verdigris_extensions::default_theme(),
            iced_theme: theme::iced_theme(verdigris_extensions::DEFAULT_THEME),
            themes: Vec::new(),
            icon_theme: None,
            icon_themes: Vec::new(),
            icon_loading: None,
            quick_pick: None,
            files: None,
            search_query: String::new(),
            search_opts: FindOptions::default(),
            search_include: String::new(),
            search_exclude: String::new(),
            search_details: false,
            repo: None,
            commit_message: String::new(),
            timeline_for: None,
            timeline: Vec::new(),
            git_checked: false,
            timeline_loading: false,
            git_gen: 0,
            originals: Default::default(),
            original_loading: None,
            diff: None,
            lsp: Default::default(),
            lsp_failed: Default::default(),
            lsp_synced: Default::default(),
            diagnostics: Default::default(),
            definition_request: None,
            peek_wanted: false,
            peek: None,
            references_request: None,
            references_to_panel: false,
            reference_list: Vec::new(),
            symbols_request: None,
            workspace_symbols_request: None,
            code_actions_request: None,
            git_busy: None,
            confirm_discard: None,
            branch_input: None,
            stash_input: None,
            diff_inline: false,
            save_conflict: None,
            panel_tab: PanelTab::Problems,
            panel_terms: vec![TermPane {
                grid: (24, 80),
                ..TermPane::default()
            }],
            panel_active: 0,
            panel_split: None,
            term_spawns: 0,
            claude_term: TermPane {
                grid: (40, 60),
                ..TermPane::default()
            },
            focus_pane: None,
            claude_missing: false,
            claude: claude_view::Panel::default(),
            claude_session: None,
            claude_run: 0,
            previews: HashMap::new(),
            markdown: HashMap::new(),
            secondary: false,
            secondary_view: Secondary::Chat,
            secondary_width: SECONDARY_WIDTH,
            status_bar: true,
            completion: None,
            completion_wanted: false,
            hover: None,
            signature: None,
            signature_wanted: false,
            rename: None,
            format_request: None,
            format_then_save: None,
            diffs: Default::default(),
            bracket_depths: Default::default(),
            wrap_layouts: Default::default(),
            sticky_highlights: Default::default(),
            editor_widths: HashMap::new(),
            wrap_toggled: false,
            replace_text: String::new(),
            replace_armed: false,
            save_as: None,
            open_path: None,
            explorer_target: None,
            explorer_prompt: None,
            pending_delete: None,
            search_hits: Vec::new(),
            search_status: String::new(),
            search_generation: 0,
            output: Vec::new(),
            message: String::new(),
            pending_discard: None,
            closed: Vec::new(),
            groups: vec![Group::default()],
            focused: 0,
            split: SplitAxis::Right,
            modifiers: Modifiers::empty(),
            maximized: false,
            window_size: WINDOW_SIZE,
            find: None,
            watcher: None,
            watch_wanted: Default::default(),
            session_file: None,
            user_settings: UserSettings::load(Path::new("")),
            keymap: keymap::Keymap::default(),
            keys_rows: Vec::new(),
            chord: None,
            expand_history: Vec::new(),
            expanded: None,
            cursor_history: Vec::new(),
            cursor_redo: Vec::new(),
            indents: HashMap::new(),
            find_history: History::default(),
            replace_history: History::default(),
            search_history: History::default(),
            search_focus: false,
            search_in_replace: false,
            search_replace_history: History::default(),
            box_from: None,
            drag_unit: None,
            text_drag: None,
            column_mode: false,
            box_keys: None,
            cursor_seen: None,
            workspace_settings: None,
            prefs: prefs::Prefs::default(),
            settings_ui: None,
            keys_ui: None,
            corner: None,
            context_menu: None,
            preview_tab: None,
            explorer_focus: false,
            file_clipboard: None,
            pinned: Default::default(),
            revealed: None,
            dragging: None,
            expand_request: None,
            tab_tops: HashMap::new(),
            pending_move: None,
            accounts: None,
            autosave_due: None,
            autosave_timer: false,
            autosave_seen: None,
            autosave_active: None,
            persist_key: 0,
            persist_due: None,
            persist_timer: false,
            logo: image::Handle::from_rgba(64, 64, ICON_RGBA),
            top: 0.0,
            height: 1200.0,
            char_width: editor::measure_char_width(editor::FONT_SIZE),
            editor_char_width: editor::measure_char_width(editor::FONT_SIZE),
            guide_glyph: None,
            menu_x: menu_offsets(),
            highlighter: TreeSitter::default(),
            highlights: Default::default(),
            started,
            config,
            first_frame_seen: false,
            shot_requested: false,
            bench: Vec::new(),
            bench_files: None,
        };
        if let Some(path) = app.config.settings.clone() {
            app.user_settings = UserSettings::load(&path);
        }
        if file.is_none() {
            app.workspace_settings = Some(UserSettings::load(&app.workspace_settings_path()));
        }
        app.prefs = app.read_prefs();
        app.load_keymap();
        app.editor_char_width = editor::measure_char_width(f32::from(app.prefs.font_size));
        app.guide_glyph =
            editor::guide_glyph(f32::from(app.prefs.font_size), app.editor_char_width);
        let mut restore = Task::none();
        if let Some(sessions) = app.config.sessions.clone() {
            // The last layout of any window, then the folder's own over it.
            if let Some(layout) = session::load_layout(&sessions, app.layout()) {
                app.apply_layout(layout);
            }
            if file.is_none() {
                if app.prefs.restore_windows {
                    restore = app.restore_session(&sessions);
                }
                app.session_file = Some(sessions);
            }
        }
        // Settings (side bar location, status bar) win over a saved layout.
        app.sidebar_right = app.prefs.sidebar_right;
        app.status_bar = app.prefs.status_bar;
        app.persist_key = app.persist_key();
        if let Some(file) = file {
            // LIMIT: opens on the UI thread before the first frame; move to a Task with a loading state.
            // Same path as Explorer clicks, so images and binaries open view-only here too.
            let _ = app.open(&file);
        }
        // The saved theme is applied before the first frame, so it never flashes.
        // LIMIT: reads settings.json and one theme file on the UI thread (~1 ms).
        if let Some(path) = &app.config.settings {
            let entry = saved_theme(&UserSettings::load(path));
            if entry != app.theme
                && let Err(e) = app.apply_theme(entry)
            {
                app.log(e);
            }
        }
        let git = app.refresh_git();
        let (tx, rx) = iced::futures::channel::mpsc::unbounded();
        match DirWatcher::new(move |batch| tx.unbounded_send(batch).is_ok()) {
            Ok(watcher) => app.watcher = Some(watcher),
            Err(e) => app.log(format!("file watcher: {e}")),
        }
        let watch = Task::run(rx, Message::FilesChanged);
        // The icon theme's JSON can be large (Material: 450 KB, ~15 ms): loaded after
        // the first frame, its icons appear a moment later.
        let icons = match app.config.settings.as_deref().map(UserSettings::load) {
            Some(settings) => match saved_icon_theme(&settings) {
                Some(entry) => app.load_icon_theme(Some(entry), false),
                None => Task::none(),
            },
            None => Task::none(),
        };
        (app, Task::batch([git, icons, watch, restore]))
    }

    /// Loads and applies a theme (colors are read on the next redraw).
    fn apply_theme(&mut self, entry: ThemeEntry) -> Result<(), String> {
        let loaded = entry
            .load()
            .map_err(|e| format!("Color theme \"{}\": {e}", entry.label))?;
        theme::set_colors(theme::resolve(&loaded));
        self.iced_theme = theme::iced_theme(&entry.label);
        self.theme = entry;
        Ok(())
    }

    /// The theme under the picker's selection, applied without saving.
    fn preview_theme(&mut self) -> Task<Message> {
        let Some(palette) = &self.palette else {
            return Task::none();
        };
        if palette.choices.is_none() {
            return Task::none();
        }
        let items = palette.items::<Action>(self.explorer.root(), &[]);
        let Some(Target::Choice(i)) = items.get(palette.selected).map(|i| i.target.clone()) else {
            return Task::none();
        };
        match &self.quick_pick {
            Some(QuickPick::ColorTheme(_)) => {
                if let Some(entry) = self.themes.get(i).cloned()
                    && entry != self.theme
                    && let Err(e) = self.apply_theme(entry)
                {
                    self.log(e);
                }
                Task::none()
            }
            Some(QuickPick::IconTheme(_)) => {
                let entry = self.icon_choice(i);
                if entry.as_ref().map(|e| &e.id) == self.icon_theme.as_ref().map(|(e, _)| &e.id) {
                    return Task::none();
                }
                self.load_icon_theme(entry, false)
            }
            Some(
                QuickPick::Layout
                | QuickPick::ClaudeHistory(_)
                | QuickPick::ClaudeModel
                | QuickPick::References(_)
                | QuickPick::Branches(_)
                | QuickPick::CodeActions(_)
                | QuickPick::Recent(_)
                | QuickPick::Symbols(_)
                | QuickPick::Stashes(..)
                | QuickPick::Indentation
                | QuickPick::LineEnding,
            )
            | None => Task::none(),
        }
    }

    /// Start this program again: a new window, on `folder` if given.
    fn start_window(&mut self, folder: Option<&Path>) -> bool {
        let Some(program) = self.config.program.clone() else {
            self.log("Can't start another window".into());
            return false;
        };
        let mut command = std::process::Command::new(program);
        command.args(folder);
        match command.spawn() {
            Ok(mut child) => {
                // Reaped when it exits, so it never lingers as a zombie.
                std::thread::spawn(move || child.wait());
                true
            }
            Err(e) => {
                self.log(format!("Can't start another window: {e}"));
                false
            }
        }
    }

    /// Open a folder in place of this window, as VS Code does: the folder
    /// starts in a new process, and this window saves its session and closes.
    fn replace_window(&mut self, folder: &Path) -> Task<Message> {
        if folder == self.root() {
            return Task::none();
        }
        if !self.start_window(Some(folder)) {
            return Task::none();
        }
        self.update_inner(Message::WindowClose)
    }

    /// File > Open Recent (Ctrl+R): the remembered folders, latest first.
    fn open_recent(&mut self) -> Task<Message> {
        let root = self.root();
        let folders: Vec<PathBuf> = self
            .config
            .sessions
            .as_deref()
            .map(session::recent_folders)
            .unwrap_or_default()
            .into_iter()
            .filter(|f| *f != root && f.is_dir())
            .collect();
        if folders.is_empty() {
            self.message = "No recently opened folders".into();
            return Task::none();
        }
        let choices = folders
            .iter()
            .map(|f| {
                let name = f.file_name().map_or_else(
                    || f.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                (name, f.display().to_string())
            })
            .collect();
        self.close_palette();
        self.quick_pick = Some(QuickPick::Recent(folders));
        self.palette = Some(Palette::pick("Open Recent", choices, 0));
        operation::focus(palette::INPUT_ID)
    }

    /// What the Explorer's file operations act on: the entry last clicked
    /// while it still exists, else the active file, else the folder itself.
    fn explorer_selection(&self) -> PathBuf {
        self.explorer_target
            .clone()
            .filter(|p| p.exists() && p.starts_with(self.explorer.root()))
            .or_else(|| {
                self.workspace
                    .active()
                    .and_then(|t| t.path())
                    .map(Path::to_path_buf)
            })
            .unwrap_or_else(|| self.root())
    }

    /// Explorer: Delete (to the OS trash) or Delete Permanently. The first
    /// request asks; the second does it.
    fn delete_selection(&mut self, permanently: bool) {
        let target = self.explorer_selection();
        if target == self.root() {
            self.message = "The workspace folder itself can't be deleted here".into();
            return;
        }
        let name = target
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let asked = (target.clone(), permanently);
        if self.pending_delete.as_ref() != Some(&asked) {
            self.message = if permanently {
                format!(
                    "Permanently delete '{name}'? Run Explorer: Delete Permanently again to confirm"
                )
            } else {
                format!("Move '{name}' to the Trash? Run Explorer: Delete again to confirm")
            };
            self.pending_delete = Some(asked);
            return;
        }
        self.pending_delete = None;
        let done = if permanently {
            LocalFs.remove(&target)
        } else {
            LocalFs.trash(&target)
        };
        match done {
            Ok(()) => {
                let how = if permanently { "Deleted" } else { "Moved to the Trash:" };
                self.log(format!("{how} {}", target.display()));
                self.explorer.refresh(std::slice::from_ref(&target));
                // Open tabs of it keep their text and say "(deleted)".
                let open: Vec<PathBuf> = self
                    .workspace
                    .tabs()
                    .iter()
                    .filter_map(|t| {
                        t.path()
                            .filter(|p| p.starts_with(&target))
                            .map(Path::to_path_buf)
                    })
                    .collect();
                for path in open {
                    self.workspace.reload(&LocalFs, &path);
                }
                self.explorer_target = None;
            }
            Err(e) if permanently => self.log(format!("Couldn't delete {name}: {e}")),
            Err(e) => self.log(format!(
                "Couldn't move {name} to the Trash ({e}); Explorer: Delete Permanently deletes it for good"
            )),
        }
    }

    /// Enter in the Explorer's New File / New Folder / Rename prompt.
    fn submit_explorer_prompt(&mut self) -> Task<Message> {
        let Some((op, typed)) = self.explorer_prompt.clone() else {
            return Task::none();
        };
        let dir = match &op {
            ExplorerOp::NewFile(dir) | ExplorerOp::NewFolder(dir) => dir.clone(),
            ExplorerOp::Rename(from) => {
                from.parent().map_or_else(|| self.root(), Path::to_path_buf)
            }
        };
        let Some(path) = child_path(&dir, &typed) else {
            self.message = "Type a name inside this folder".into();
            return Task::none();
        };
        let done = match &op {
            ExplorerOp::NewFile(_) => LocalFs.create_file(&path),
            ExplorerOp::NewFolder(_) => LocalFs.create_dir(&path),
            ExplorerOp::Rename(from) if *from == path => Ok(()),
            ExplorerOp::Rename(from) => LocalFs.rename(from, &path),
        };
        if let Err(e) = done {
            let e = match e.kind() {
                std::io::ErrorKind::AlreadyExists => "it already exists".to_string(),
                _ => e.to_string(),
            };
            self.message = format!("Couldn't use {}: {e}", path.display());
            return Task::none();
        }
        self.explorer_prompt = None;
        if let Some(parent) = path.parent() {
            self.explorer.open_dir(parent);
        }
        let mut changed = vec![path.clone()];
        if let ExplorerOp::Rename(from) = &op {
            self.workspace.moved(from, &path);
            changed.push(from.clone());
        }
        self.explorer.refresh(&changed);
        self.explorer_target = Some(path.clone());
        match op {
            ExplorerOp::NewFile(_) => self.open(&path),
            _ => Task::none(),
        }
    }

    /// Enter in the Open File / Open Folder prompt.
    fn submit_open_path(&mut self) -> Task<Message> {
        let Some((folder, typed)) = self.open_path.clone() else {
            return Task::none();
        };
        let path = expand_home(typed.trim());
        let path = if path.is_relative() {
            self.root().join(path)
        } else {
            path
        };
        match (folder, path.is_dir(), path.is_file()) {
            (true, true, _) => {
                self.open_path = None;
                self.replace_window(&path)
            }
            (false, _, true) => {
                self.open_path = None;
                self.open(&path)
            }
            (true, ..) => {
                self.message = format!("{} is not a folder", path.display());
                Task::none()
            }
            (false, ..) => {
                self.message = format!("{} is not a file", path.display());
                Task::none()
            }
        }
    }

    /// Choice `i` of the icon theme picker: 0 is "None".
    fn icon_choice(&self, i: usize) -> Option<IconThemeEntry> {
        i.checked_sub(1)
            .and_then(|i| self.icon_themes.get(i).cloned())
    }

    /// Closes the quick input; a dismissed theme picker restores the old theme.
    fn close_palette(&mut self) -> bool {
        let was_open = self.palette.take().is_some();
        match self.quick_pick.take() {
            Some(QuickPick::ColorTheme(entry)) => {
                if entry != self.theme
                    && let Err(e) = self.apply_theme(entry)
                {
                    self.log(e);
                }
            }
            Some(QuickPick::IconTheme(before)) => {
                self.icon_loading = None;
                self.icon_theme = before;
            }
            Some(
                QuickPick::Layout
                | QuickPick::ClaudeHistory(_)
                | QuickPick::ClaudeModel
                | QuickPick::References(_)
                | QuickPick::Branches(_)
                | QuickPick::CodeActions(_)
                | QuickPick::Recent(_)
                | QuickPick::Symbols(_)
                | QuickPick::Stashes(..)
                | QuickPick::Indentation
                | QuickPick::LineEnding,
            )
            | None => {}
        }
        was_open
    }

    /// Switches the file icon theme: `None` at once, others once loaded in the
    /// background (`save` then records it in settings.json).
    fn load_icon_theme(&mut self, entry: Option<IconThemeEntry>, save: bool) -> Task<Message> {
        let Some(entry) = entry else {
            self.icon_loading = None;
            self.icon_theme = None;
            return if save {
                self.save_icon_theme()
            } else {
                Task::none()
            };
        };
        self.icon_loading = Some(entry.id.clone());
        blocking(
            {
                let entry = entry.clone();
                async move {
                    entry
                        .load()
                        .map(Arc::new)
                        .map_err(|e| format!("File icon theme \"{}\": {e}", entry.label))
                }
            },
            move |result| Message::IconThemeLoaded(entry.clone(), result, save),
        )
    }

    fn open_icon_theme_picker(&mut self, installed: Vec<IconThemeEntry>) -> Task<Message> {
        let mut choices = vec![("None".to_string(), "no file icons".to_string())];
        choices.extend(
            installed
                .iter()
                .map(|t| (t.label.clone(), t.extension.clone())),
        );
        let current = self.icon_theme.as_ref().map(|(e, _)| e.id.as_str());
        let selected = installed
            .iter()
            .position(|t| Some(t.id.as_str()) == current)
            .map_or(0, |i| i + 1);
        self.icon_themes = installed;
        self.menu = None;
        self.close_palette();
        self.quick_pick = Some(QuickPick::IconTheme(self.icon_theme.clone()));
        self.palette = Some(Palette::pick(
            "Select File Icon Theme (Up/Down Keys to Preview)",
            choices,
            selected,
        ));
        operation::focus(palette::INPUT_ID)
    }

    fn save_icon_theme(&self) -> Task<Message> {
        let Some(path) = self.config.settings.clone() else {
            return Task::none();
        };
        let entry = self.icon_theme.as_ref().map(|(e, _)| e.clone());
        blocking(
            async move { save_icon_setting(&path, entry.as_ref()) },
            Message::SettingsSaved,
        )
    }

    /// The icon theme for Explorer rows and tabs.
    fn file_icons(&self) -> Option<explorer::FileIcons<'_>> {
        self.icon_theme
            .as_ref()
            .map(|(_, theme)| explorer::FileIcons {
                theme,
                light: self.theme.kind.is_light(),
            })
    }

    fn open_theme_picker(&mut self, installed: Vec<ThemeEntry>) -> Task<Message> {
        let mut themes = verdigris_extensions::builtin_themes();
        themes.extend(installed);
        // Stable: bundled themes stay ahead of installed ones within a group.
        themes.sort_by_key(|t| theme_group(t.kind));
        let choices = themes
            .iter()
            .map(|t| {
                let kind = match t.kind {
                    ThemeKind::Dark => "dark",
                    ThemeKind::Light => "light",
                    ThemeKind::HighContrastDark | ThemeKind::HighContrastLight => "high contrast",
                };
                let detail = match t.extension.as_str() {
                    "" => kind.to_string(),
                    ext => format!("{kind} · {ext}"),
                };
                (t.label.clone(), detail)
            })
            .collect();
        let selected = themes.iter().position(|t| *t == self.theme).unwrap_or(0);
        self.themes = themes;
        self.menu = None;
        self.close_palette();
        self.quick_pick = Some(QuickPick::ColorTheme(self.theme.clone()));
        self.palette = Some(Palette::pick(
            "Select Color Theme (Up/Down Keys to Preview)",
            choices,
            selected,
        ));
        operation::focus(palette::INPUT_ID)
    }

    /// Writes the applied theme to settings.json in the background.
    fn save_theme(&self) -> Task<Message> {
        let Some(path) = self.config.settings.clone() else {
            return Task::none();
        };
        let entry = self.theme.clone();
        blocking(
            async move { save_theme_setting(&path, &entry) },
            Message::SettingsSaved,
        )
    }

    fn root(&self) -> PathBuf {
        self.explorer.root().to_path_buf()
    }

    fn log(&mut self, line: String) {
        self.message = line.clone();
        self.output.push(line);
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_inner(message);
        self.sync_groups();
        self.sync_find();
        self.sync_cursor_history();
        self.sync_watch();
        let timeline = self.sync_timeline();
        self.sync_markdown();
        let original = self.sync_original();
        let language = self.sync_language();
        self.sync_outline();
        self.sync_folding();
        self.sync_preview_tab();
        self.sync_reveal();
        // A peek card belongs to the text it was opened on.
        let shown = self.workspace.active().map(|t| (t.id(), t.doc().version()));
        if self
            .peek
            .as_ref()
            .is_some_and(|p| Some((p.tab, p.version)) != shown)
        {
            self.peek = None;
        }
        self.sync_completion();
        self.sync_signature();
        // Frames stop once the window is idle, so a pending shot is checked after every update.
        let shot = self.screenshot().unwrap_or_else(Task::none);
        let autosave = self.sync_autosave();
        let persist = self.sync_persist();
        Task::batch([task, timeline, original, language, shot, autosave, persist])
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame(at) => self.on_frame(at),
            Message::Redraw => Task::none(),
            Message::ShotSaved(result) => {
                println!("{result}");
                iced::exit()
            }
            Message::Scrolled(group, viewport) => {
                let (top, height) = (viewport.absolute_offset().y, viewport.bounds().height);
                if group == self.focused {
                    self.hover = None;
                    self.top = top;
                    self.height = height;
                    if let Some(id) = self.workspace.active().map(|t| t.id()) {
                        self.tab_tops.insert(id, top);
                    }
                } else if let Some(g) = self.groups.get_mut(group) {
                    g.top = top;
                    g.height = height;
                }
                Task::none()
            }
            Message::EditorPress(group, point, modifiers) => {
                self.drag_unit = None;
                self.text_drag = None;
                if let Some(find) = &mut self.find {
                    find.focus = None;
                }
                self.search_focus = false;
                self.explorer_focus = false;
                self.peek = None;
                self.focus_group(group);
                self.focus_pane = None;
                self.completion = None;
                self.hover = None;
                self.signature = None;
                self.rename = None;
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                // A click in the gutter folds or unfolds the line's region.
                if let Some(line) = editor::gutter_line(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    point,
                    self.editor_options(),
                ) && (self.rows_for(tab).folded(line) || region_at(tab.doc(), line).is_some())
                {
                    return self.run(Command::ToggleFold(line));
                }
                let pos = editor::offset_at(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    point,
                    self.editor_options(),
                );
                // Shift+Alt+drag selects a column (box), as in VS Code.
                // In Column Selection Mode a plain drag selects a box too.
                let boxed = modifiers.alt() && modifiers.shift()
                    || self.column_mode && !modifiers.alt() && !modifiers.shift();
                self.box_from = boxed.then(|| {
                    editor::grid_at(
                        tab.doc(),
                        &self.rows_for_doc(tab.doc()),
                        point,
                        self.editor_options(),
                    )
                });
                // A press on the selection may start dragging it (editor.dragAndDrop);
                // the release decides: elsewhere moves it, in place only places the cursor.
                // The char under the pointer, not the nearest boundary: a press on
                // the left half of the selection's first char is on it too.
                let under = editor::offset_at(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    iced::Point::new(point.x - self.editor_char_width / 2.0, point.y),
                    self.editor_options(),
                );
                let sels = tab.doc().selections().as_slice();
                if !modifiers.shift()
                    && !modifiers.alt()
                    && !modifiers.command()
                    && let [only] = sels
                    && only.start() <= under
                    && under < only.end()
                {
                    self.text_drag = Some(pos);
                    self.box_from = None;
                    return Task::none();
                }
                // VS Code: Alt+Click adds a cursor (Option on macOS), Shift+Click extends.
                let cmd = if self.box_from.is_some() {
                    Command::SetCursor(pos)
                } else if modifiers.alt() {
                    Command::AddCursor(pos)
                } else if modifiers.shift() {
                    Command::SelectTo(pos)
                } else {
                    Command::SetCursor(pos)
                };
                let task = self.run(cmd);
                // Ctrl+Click (Cmd on macOS) goes to the definition, as VS Code.
                if modifiers.command() && !modifiers.alt() && !modifiers.shift() {
                    self.go_to_definition(Action::GoToDefinition);
                }
                task
            }
            Message::EditorDrag(point) => {
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                if let Some(from) = self.box_from {
                    let to = editor::grid_at(
                        tab.doc(),
                        &self.rows_for_doc(tab.doc()),
                        point,
                        self.editor_options(),
                    );
                    let ranges = editor::box_selection(tab.doc(), from, to);
                    return self.run(Command::Select(ranges));
                }
                let pos = editor::offset_at(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    point,
                    self.editor_options(),
                );
                // Dragging the selection: nothing changes until the release.
                // LIMIT: no caret shows where it will land; VS Code draws one.
                if self.text_drag.is_some() {
                    return Task::none();
                }
                // After a double (triple) click the selection grows by words (lines).
                if let Some((lines, anchor)) = self.drag_unit.clone() {
                    let b = tab.doc().buffer();
                    let unit = if lines {
                        let line = b.line_col(pos).line;
                        let start = b.char_at(LineCol { line, col: 0 });
                        start..b.next_line_start(start + b.line_len(line))
                    } else {
                        b.word_range_at(pos)
                    };
                    let range = if unit.start < anchor.start {
                        (anchor.end, unit.start)
                    } else {
                        (anchor.start, unit.end.max(anchor.end))
                    };
                    return self.run(Command::Select(vec![range]));
                }
                self.run(Command::SelectTo(pos))
            }
            Message::Escape => {
                // Escape belongs to the shell (vim!) unless a popup is open over it.
                if let Some(pane) = self.focused_pane()
                    && self.save_as.is_none()
                    && self.open_path.is_none()
                    && self.explorer_prompt.is_none()
                    && self.vsix.is_none()
                    && self.menu.is_none()
                {
                    return self.terminal_key(
                        pane,
                        &Key::Named(Named::Escape),
                        Modifiers::empty(),
                        None,
                    );
                }
                if self.completion.take().is_some()
                    || self.hover.take().is_some()
                    || self.signature.take().is_some()
                    || self.rename.take().is_some()
                {
                    return Task::none();
                }
                self.remember_find();
                if self.save_as.take().is_none()
                    && self.open_path.take().is_none()
                    && self.explorer_prompt.take().is_none()
                    && self.vsix.take().is_none()
                    && self.branch_input.take().is_none()
                    && self.stash_input.take().is_none()
                    && !self.close_palette()
                    && self.menu.take().is_none()
                    && self.corner.take().is_none()
                    && self.context_menu.take().is_none()
                    && self.pending_move.take().is_none()
                    && self.peek.take().is_none()
                    && self.confirm_discard.take().is_none()
                    && self.find.take().is_none()
                {
                    self.diff = None;
                }
                Task::none()
            }
            // A triple-click selects the line, its line break included, as VS Code.
            Message::EditorTripleClick(group, point) => {
                self.focus_group(group);
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let doc = tab.doc();
                let pos =
                    editor::offset_at(doc, &self.rows_for_doc(doc), point, self.editor_options());
                let b = doc.buffer();
                let line = b.line_col(pos).line;
                let start = b.char_at(LineCol { line, col: 0 });
                let end = b.next_line_start(start + b.line_len(line));
                self.drag_unit = Some((true, start..end));
                self.run(Command::Select(vec![(start, end)]))
            }
            Message::EditorRelease(group, point) => {
                let Some(pressed) = self.text_drag.take().filter(|_| group == self.focused) else {
                    return Task::none();
                };
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let doc = tab.doc();
                let pos =
                    editor::offset_at(doc, &self.rows_for_doc(doc), point, self.editor_options());
                let Some(sel) = doc.selections().as_slice().first().map(|s| s.range()) else {
                    return Task::none();
                };
                // Dropped on itself: a plain click there.
                if sel.contains(&pos) || pos == sel.end {
                    return self.run(Command::SetCursor(pressed));
                }
                let Ok(moved) = doc.buffer().slice(sel.clone()) else {
                    return Task::none();
                };
                let len = moved.chars().count();
                // Ctrl (Option on macOS) copies, as VS Code.
                let copy = if cfg!(target_os = "macos") {
                    self.modifiers.alt()
                } else {
                    self.modifiers.control()
                };
                let (edits, start) = if copy {
                    (vec![(pos..pos, moved)], pos)
                } else if pos < sel.start {
                    (vec![(pos..pos, moved), (sel.clone(), String::new())], pos)
                } else {
                    (
                        vec![(sel.clone(), String::new()), (pos..pos, moved)],
                        pos - len,
                    )
                };
                let task = self.run(Command::ReplaceAll(edits));
                Task::batch([
                    task,
                    self.select(Command::Select(vec![(start, start + len)])),
                ])
            }
            Message::EditorDoubleClick(group, point) => {
                self.focus_group(group);
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let pos = editor::offset_at(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    point,
                    self.editor_options(),
                );
                let task = self.run(Command::SelectWordAt(pos));
                self.drag_unit = self.workspace.active().and_then(|t| {
                    t.doc()
                        .selections()
                        .as_slice()
                        .last()
                        .map(|s| (false, s.range()))
                });
                task
            }
            Message::ReplaceInput(text) => {
                self.replace_text = text;
                self.replace_armed = false;
                self.search_focus = true;
                self.search_in_replace = true;
                self.search_replace_history.keep_place = false;
                Task::none()
            }
            Message::ReplaceAll => {
                self.search_replace_history.keep_place = false;
                self.search_replace_history.remember(&self.replace_text);
                self.replace_all()
            }
            Message::SaveAsInput(path) => {
                self.save_as = Some((path, false));
                Task::none()
            }
            Message::SaveAsSubmit => self.submit_save_as(),
            Message::OpenPathInput(path) => {
                if let Some((_, typed)) = &mut self.open_path {
                    *typed = path;
                }
                Task::none()
            }
            Message::OpenPathSubmit => self.submit_open_path(),
            Message::ExplorerPromptInput(name) => {
                if let Some((_, typed)) = &mut self.explorer_prompt {
                    *typed = name;
                }
                Task::none()
            }
            Message::ExplorerPromptSubmit => self.submit_explorer_prompt(),
            Message::ThemesLoaded(installed) => self.open_theme_picker(installed),
            Message::IconThemesLoaded(installed) => self.open_icon_theme_picker(installed),
            Message::IconThemeLoaded(entry, result, save) => {
                if self.icon_loading.as_deref() != Some(entry.id.as_str()) {
                    return Task::none(); // superseded, or the picker was dismissed
                }
                self.icon_loading = None;
                match result {
                    Ok(theme) => {
                        self.icon_theme = Some((entry, theme));
                        if save {
                            return self.save_icon_theme();
                        }
                    }
                    Err(e) => self.log(e),
                }
                Task::none()
            }
            Message::ChatInput(text) => {
                self.chat.input = text;
                Task::none()
            }
            Message::ChatSend => self.send_chat(),
            Message::ChatStop => {
                if let Some((_, cancel)) = self.chat.streaming.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.chat.notice = Some("Stopped.".into());
                }
                Task::none()
            }
            Message::ChatNew => {
                if let Some((_, cancel)) = self.chat.streaming.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.chat.messages.clear();
                self.chat.notice = None;
                operation::focus(chat_view::INPUT_ID)
            }
            Message::ChatToggleContext => {
                self.chat.without_file = !self.chat.without_file;
                Task::none()
            }
            Message::ChatStream(id, event) => {
                self.on_chat_stream(id, event);
                Task::none()
            }
            Message::ExtQuery(query) => {
                self.market.query = query;
                Task::none()
            }
            Message::ExtSearch => self.search_extensions(),
            Message::ExtResults(id, result) => {
                if id == self.ext_search_id {
                    self.market.searching = false;
                    match result {
                        Ok(found) => self.market.results = Some(found),
                        Err(e) => {
                            self.market.results = Some(Vec::new());
                            self.market.notice = Some(e);
                        }
                    }
                }
                Task::none()
            }
            Message::ExtInstall(i) => {
                let (Some(listing), Some(dir)) = (
                    self.market.results.as_ref().and_then(|r| r.get(i)).cloned(),
                    verdigris_extensions::extensions_dir(),
                ) else {
                    return Task::none();
                };
                if !listing.theme {
                    return Task::none(); // code extensions can't run yet (no extension host)
                }
                self.market.installing = Some(listing.id.clone());
                self.market.notice = None;
                blocking(
                    async move {
                        verdigris_extensions::install_from_open_vsx(
                            verdigris_extensions::OPEN_VSX,
                            &listing,
                            &dir,
                        )
                        .map_err(|e| e.to_string())
                    },
                    Message::ExtInstalled,
                )
            }
            Message::ExtInstalled(result) => {
                self.market.installing = None;
                let list = self.load_installed();
                match result {
                    Ok(installed) => {
                        self.log(format!(
                            "Installed {} to {}",
                            installed.name,
                            installed.dir.display()
                        ));
                        if let Some(action) = theme_picker_for(&installed.dir) {
                            return Task::batch([list, self.perform(action)]);
                        }
                        self.market.notice = Some(format!(
                            "{} is installed, but it has no color or file icon themes \
                             Verdigris can use (code extensions aren't supported yet).",
                            installed.name
                        ));
                    }
                    Err(e) => self.market.notice = Some(e),
                }
                list
            }
            Message::ExtUninstall(dir) => {
                let Some(root) = verdigris_extensions::extensions_dir() else {
                    return Task::none();
                };
                if let Err(e) = verdigris_extensions::uninstall(&root, &dir) {
                    self.market.notice = Some(e.to_string());
                    return Task::none();
                }
                let mut tasks = vec![self.load_installed()];
                // Its themes can't stay applied once their files are gone.
                if self
                    .icon_theme
                    .as_ref()
                    .is_some_and(|(e, _)| e.path.starts_with(&dir))
                {
                    tasks.push(self.load_icon_theme(None, true));
                }
                if matches!(&self.theme.source, ThemeSource::File(p) if p.starts_with(&dir)) {
                    if let Err(e) = self.apply_theme(verdigris_extensions::default_theme()) {
                        self.log(e);
                    }
                    tasks.push(self.save_theme());
                }
                Task::batch(tasks)
            }
            Message::ExtList(list) => {
                self.market.installed = list;
                Task::none()
            }
            Message::TerminalEvent(pane, id, event) => {
                if let Some(term) = self.pane_by_id(pane, id).and_then(|t| t.term.as_mut()) {
                    term.feed(&event);
                }
                Task::none()
            }
            Message::TerminalArea(pane, size) => {
                let grid = term_view::grid(size.width, size.height, self.char_width);
                // Panel terminals share the panel: hidden ones follow its size too.
                let split = self.panel_split;
                let panes: Vec<&mut TermPane> = match pane {
                    // All but the split one, which has its own half.
                    Pane::Panel => self
                        .panel_terms
                        .iter_mut()
                        .enumerate()
                        .filter(|(i, _)| Some(*i) != split)
                        .map(|(_, t)| t)
                        .collect(),
                    Pane::PanelSplit => split
                        .and_then(|i| self.panel_terms.get_mut(i))
                        .into_iter()
                        .collect(),
                    Pane::Claude => vec![&mut self.claude_term],
                };
                let mut failed = None;
                for tp in panes {
                    tp.grid = grid;
                    if let Some(term) = &mut tp.term
                        && let Err(e) = term.resize(grid.0, grid.1)
                    {
                        failed = Some(e.to_string());
                    }
                }
                if let Some(e) = failed {
                    self.log(e);
                }
                Task::none()
            }
            Message::TerminalPress(pane, point) => {
                self.focus_pane = Some(pane);
                let width = self.char_width;
                let tp = self.pane_mut(pane);
                let cell = term_view::cell_at(point, width, tp.grid);
                tp.anchor = Some(cell);
                if let Some(term) = &mut tp.term {
                    term.clear_selection();
                }
                Task::none()
            }
            Message::TerminalDrag(pane, point) => {
                let width = self.char_width;
                let tp = self.pane_mut(pane);
                let cell = term_view::cell_at(point, width, tp.grid);
                if let (Some(anchor), Some(term)) = (tp.anchor, &mut tp.term) {
                    term.select(anchor, cell);
                }
                Task::none()
            }
            Message::TerminalDouble(pane, point) => {
                let width = self.char_width;
                let tp = self.pane_mut(pane);
                // The cell under the pointer, not the nearest edge.
                let shifted = iced::Point::new(point.x - width / 2.0, point.y);
                let cell = term_view::cell_at(shifted, width, tp.grid);
                tp.anchor = None;
                if let Some(term) = &mut tp.term {
                    term.select_word(cell);
                }
                Task::none()
            }
            Message::SelectTerminal(n) => {
                if n < self.panel_terms.len() {
                    // Picking the split one swaps the two halves.
                    if self.panel_split == Some(n) {
                        self.panel_split = Some(self.panel_active);
                    }
                    self.panel_active = n;
                }
                self.show_panel(PanelTab::Terminal);
                self.focus_pane = Some(Pane::Panel);
                self.ensure_terminal(Pane::Panel)
            }
            Message::TerminalFocus(pane) => {
                self.focus_pane = Some(pane);
                Task::none()
            }
            Message::TerminalCopy(pane) => {
                match self.pane_term(pane).and_then(Terminal::selection_text) {
                    Some(text) => iced::clipboard::write(text),
                    None => Task::none(),
                }
            }
            Message::TerminalPasteKey(pane) => {
                iced::clipboard::read().map(move |text| Message::TerminalPaste(pane, text))
            }
            Message::TerminalSelectAll(pane) => {
                if let Some(term) = &mut self.pane_mut(pane).term {
                    // LIMIT: the screen only; VS Code selects the scrollback too.
                    let (rows, cols) = term.size();
                    term.select((0, 0), (rows.saturating_sub(1), cols));
                }
                Task::none()
            }
            Message::TerminalScroll(pane, lines) => {
                if let Some(term) = &mut self.pane_mut(pane).term {
                    term.scroll(lines.round() as i32);
                }
                Task::none()
            }
            Message::TerminalPaste(pane, text) => {
                if let (Some(text), Some(term)) = (text, &mut self.pane_mut(pane).term)
                    && let Err(e) = term.paste(&text)
                {
                    self.log(e.to_string());
                }
                Task::none()
            }
            Message::PreviewLink(url) => {
                let base = self
                    .workspace
                    .active()
                    .and_then(|t| t.path())
                    .and_then(Path::parent)
                    .map_or_else(|| self.root(), Path::to_path_buf);
                match preview::link(&url, &base) {
                    preview::Link::External(url) => {
                        if let Err(e) = preview::open_external(url.as_ref()) {
                            self.log(format!("Couldn't open {url}: {e}"));
                        }
                        Task::none()
                    }
                    preview::Link::File(path) if path.is_file() => self.open(&path),
                    preview::Link::File(path) => {
                        self.log(format!("No such file: {}", path.display()));
                        Task::none()
                    }
                    preview::Link::Ignored => Task::none(),
                }
            }
            Message::OpenExternal(path) => {
                if let Err(e) = preview::open_external(path.as_os_str()) {
                    self.log(format!("Couldn't open {}: {e}", path.display()));
                }
                Task::none()
            }
            Message::ClaudeInput(text) => {
                self.claude.input = text;
                Task::none()
            }
            Message::ClaudeSend => self.send_to_claude(),
            Message::ClaudeStop => {
                if let Some(session) = &mut self.claude_session
                    && let Err(e) = session.interrupt()
                {
                    self.claude.notice = Some(format!("Couldn't stop Claude Code: {e}"));
                }
                Task::none()
            }
            Message::ClaudeNew => {
                self.end_claude_process();
                self.claude.clear();
                operation::focus(claude_view::INPUT_ID)
            }
            Message::ClaudeHistory => {
                let (home, root) = (self.claude_home(), self.root());
                blocking(
                    async move {
                        home.map(|h| verdigris_ai::claude_code::list_sessions(&h, &root))
                            .unwrap_or_default()
                    },
                    Message::ClaudeHistoryLoaded,
                )
            }
            Message::ClaudeHistoryLoaded(sessions) => self.open_claude_history(sessions),
            Message::ClaudeMode => {
                self.claude.mode = self.claude.mode.next();
                if let Some(session) = &mut self.claude_session
                    && let Err(e) = session.set_mode(self.claude.mode)
                {
                    self.claude.notice = Some(e.to_string());
                }
                Task::none()
            }
            Message::ClaudeModel => {
                let choices = CLAUDE_MODELS
                    .iter()
                    .map(|(label, alias)| (label.to_string(), alias.unwrap_or("").to_string()))
                    .collect();
                let selected = CLAUDE_MODELS
                    .iter()
                    .position(|(_, alias)| alias.map(str::to_string) == self.claude.model_choice)
                    .unwrap_or(0);
                self.close_palette();
                self.quick_pick = Some(QuickPick::ClaudeModel);
                self.palette = Some(Palette::pick(
                    "Select a model for Claude Code",
                    choices,
                    selected,
                ));
                operation::focus(palette::INPUT_ID)
            }
            Message::ClaudeToggleFile => {
                self.claude.without_file = !self.claude.without_file;
                Task::none()
            }
            Message::ClaudeToggleTerminal => {
                self.claude.terminal = !self.claude.terminal;
                if self.claude.terminal {
                    self.focus_pane = Some(Pane::Claude);
                    self.ensure_terminal(Pane::Claude)
                } else {
                    if self.focus_pane == Some(Pane::Claude) {
                        self.focus_pane = None;
                    }
                    operation::focus(claude_view::INPUT_ID)
                }
            }
            Message::ClaudeToggleTool(id) => {
                if !self.claude.expanded.remove(&id) {
                    self.claude.expanded.insert(id);
                }
                Task::none()
            }
            Message::ClaudeAnswer(id, allow, always) => {
                let Some(i) = self.claude.pending.iter().position(|p| p.request_id == id) else {
                    return Task::none();
                };
                let ask = self.claude.pending.remove(i);
                if let Some(session) = &mut self.claude_session {
                    let sent = if allow {
                        session.allow(&ask, always)
                    } else {
                        session.deny(&ask)
                    };
                    if let Err(e) = sent {
                        self.claude.notice = Some(e.to_string());
                    }
                }
                Task::none()
            }
            Message::ClaudeEvent(run, event) => {
                if run == self.claude_run {
                    if matches!(event, verdigris_ai::claude_code::Event::Exited(_)) {
                        self.claude_session = None;
                    }
                    let root = self.root();
                    self.claude.apply(event, &root);
                }
                Task::none()
            }
            Message::ShowSecondary(view) => self.perform(match view {
                Secondary::Chat => Action::ShowChat,
                Secondary::Claude => Action::ShowClaudeCode,
            }),
            Message::SettingsSaved(result) => {
                if let Err(e) = result {
                    self.log(e);
                }
                Task::none()
            }
            Message::VsixInput(path) => {
                self.vsix = Some(path);
                Task::none()
            }
            Message::VsixSubmit => {
                let (Some(typed), Some(into)) =
                    (self.vsix.take(), verdigris_extensions::extensions_dir())
                else {
                    return Task::none();
                };
                let vsix = expand_home(typed.trim());
                self.message = format!("Installing {}…", vsix.display());
                blocking(
                    async move {
                        verdigris_extensions::install_vsix(&vsix, &into).map_err(|e| e.to_string())
                    },
                    Message::VsixInstalled,
                )
            }
            Message::VsixInstalled(result) => match result {
                Ok(installed) => {
                    let list = self.load_installed();
                    self.log(format!(
                        "Installed {} to {}",
                        installed.name,
                        installed.dir.display()
                    ));
                    // Like VS Code after installing a theme: offer the themes right away.
                    match theme_picker_for(&installed.dir) {
                        Some(action) => Task::batch([list, self.perform(action)]),
                        None => list,
                    }
                }
                Err(e) => {
                    self.log(e);
                    Task::none()
                }
            },
            Message::GitRefresh => self.refresh_git(),
            Message::Settings(msg) => self.on_settings(msg),
            Message::Corner(corner) => {
                self.menu = None;
                self.corner = corner;
                if corner != Some(Corner::Accounts) {
                    return Task::none();
                }
                let (root, home) = (self.root(), self.claude_home());
                blocking(
                    async move {
                        Accounts {
                            git: verdigris_git::identity(&root),
                            github: verdigris_git::github_accounts(),
                            claude: home.and_then(|h| verdigris_ai::claude_code::account(&h)),
                        }
                    },
                    Message::AccountsLoaded,
                )
            }
            Message::AccountsLoaded(accounts) => {
                self.accounts = Some(accounts);
                Task::none()
            }
            Message::RunInTerminal(command) => {
                self.corner = None;
                let task = self.perform(Action::NewTerminal);
                if let Some(term) = &mut self.pane_mut(Pane::Panel).term
                    && let Err(e) = term.write(format!("{command}\r").as_bytes())
                {
                    self.log(e.to_string());
                }
                task
            }
            Message::OpenSettingsAt(category) => {
                self.corner = None;
                let task = self.open_settings();
                if let Some(state) = &mut self.settings_ui {
                    state.category = Some(category);
                }
                task
            }
            Message::SettingsThemes(installed, icons) => {
                let mut themes = verdigris_extensions::builtin_themes();
                themes.extend(installed);
                themes.sort_by_key(|t| theme_group(t.kind));
                self.themes = themes;
                self.icon_themes = icons;
                Task::none()
            }
            Message::AutoSaveDue => {
                self.autosave_timer = false;
                match self.autosave_due {
                    Some(due) if due > Instant::now() => {
                        self.autosave_timer = true;
                        timer(due - Instant::now(), Message::AutoSaveDue)
                    }
                    Some(_) => {
                        self.autosave_due = None;
                        self.auto_save(None)
                    }
                    None => Task::none(),
                }
            }
            Message::PersistDue => {
                self.persist_timer = false;
                match self.persist_due {
                    Some(due) if due > Instant::now() => {
                        self.persist_timer = true;
                        timer(due - Instant::now(), Message::PersistDue)
                    }
                    Some(_) => {
                        self.persist_due = None;
                        self.save_session();
                        Task::none()
                    }
                    None => Task::none(),
                }
            }
            Message::WindowUnfocused => {
                if self.prefs.auto_save == prefs::AutoSave::OnFocusChange {
                    return self.auto_save(None);
                }
                Task::none()
            }
            // Asked first, as VS Code's dialog does; the answer comes as ConfirmDiscard.
            Message::Discard(paths) => {
                self.confirm_discard = Some(paths);
                Task::none()
            }
            Message::ConfirmDiscard(yes) => {
                let Some(paths) = self.confirm_discard.take().filter(|_| yes) else {
                    return Task::none();
                };
                let status = self.repo.clone().unwrap_or_default();
                self.git_task(move |root| {
                    verdigris_application::discard_changes(&GitCli, &root, &status, &paths)
                })
            }
            Message::GitRemoteDone(what, result) => {
                self.git_busy = None;
                match result {
                    Ok(line) if line.is_empty() => self.log(format!("git {what}: done")),
                    Ok(line) => self.log(format!("git {what}: {line}")),
                    Err(e) => self.log(format!("git {what} failed: {e}")),
                }
                self.refresh_git()
            }
            Message::StashesLoaded(pick, result) => match result {
                Ok(stashes) if stashes.is_empty() => {
                    self.message = "There are no stashes in the repository".into();
                    Task::none()
                }
                Ok(stashes) => {
                    let choices = stashes
                        .iter()
                        .map(|s| (format!("#{}: {}", s.index, s.message), String::new()))
                        .collect();
                    self.close_palette();
                    self.quick_pick = Some(QuickPick::Stashes(pick, stashes));
                    let title = match pick {
                        StashPick::Pop => "Pick a stash to pop",
                        StashPick::Apply => "Pick a stash to apply",
                        StashPick::Drop => "Pick a stash to drop",
                    };
                    self.palette = Some(Palette::pick(title, choices, 0));
                    operation::focus(palette::INPUT_ID)
                }
                Err(e) => {
                    self.log(format!("git stash list failed: {e}"));
                    Task::none()
                }
            },
            Message::BranchesLoaded(result) => match result {
                Ok(branches) => {
                    let mut choices = vec![("+ Create new branch...".to_string(), String::new())];
                    choices.extend(branches.iter().map(|b| {
                        let detail = if b.current {
                            "current"
                        } else if b.remote {
                            "remote branch"
                        } else {
                            ""
                        };
                        (b.name.clone(), detail.to_string())
                    }));
                    self.close_palette();
                    self.quick_pick = Some(QuickPick::Branches(branches));
                    self.palette = Some(Palette::pick("Select a branch to checkout", choices, 0));
                    operation::focus(palette::INPUT_ID)
                }
                Err(e) => {
                    self.log(format!("git: {e}"));
                    Task::none()
                }
            },
            Message::BranchInput(name) => {
                self.branch_input = Some(name);
                Task::none()
            }
            Message::StashInput(text) => {
                if let Some((_, message)) = &mut self.stash_input {
                    *message = text;
                }
                Task::none()
            }
            Message::StashSubmit => {
                let Some((untracked, message)) = self.stash_input.take() else {
                    return Task::none();
                };
                let message = Some(message.trim().to_string()).filter(|m| !m.is_empty());
                self.git_stash("stash", StashOp::Push { untracked, message })
            }
            Message::BranchSubmit => {
                let Some(name) = self.branch_input.take() else {
                    return Task::none();
                };
                self.git_task(move |root| {
                    verdigris_application::create_branch(&GitCli, &root, &name)
                })
            }
            Message::ToggleDiffInline => {
                self.diff_inline ^= true;
                Task::none()
            }
            Message::ConflictCompare => {
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let Some(path) = tab.path().map(Path::to_path_buf) else {
                    return Task::none();
                };
                let mine = tab.doc().buffer().to_string();
                let (hunks, error) = match verdigris_application::open(&LocalFs, &path) {
                    Ok(disk) => (
                        unified_diff(&disk.buffer().to_string(), &mine, DIFF_CONTEXT),
                        None,
                    ),
                    Err(e) => (Vec::new(), Some(e.to_string())),
                };
                self.diff = Some(DiffView {
                    path,
                    label: "On Disk ↔ Your Changes",
                    hunks,
                    error,
                });
                Task::none()
            }
            Message::ConflictOverwrite => {
                self.save_conflict = None;
                let saved = self.workspace.overwrite_active(&LocalFs);
                self.after_save(saved)
            }
            Message::ConflictDismiss => {
                self.save_conflict = None;
                Task::none()
            }
            Message::GitStatus(result) => {
                self.git_checked = true;
                match result {
                    Ok(repo) => {
                        self.repo = repo;
                        self.git_gen += 1;
                    }
                    Err(e) => self.log(format!("git: {e}")),
                }
                Task::none()
            }
            Message::Stage(paths) => self.git_task(move |root| GitCli.stage(&root, &paths)),
            Message::Unstage(paths) => self.git_task(move |root| GitCli.unstage(&root, &paths)),
            Message::GitDone(result) => {
                if let Err(e) = result {
                    self.log(format!("git: {e}"));
                }
                self.refresh_git()
            }
            Message::CommitInput(text) => {
                self.commit_message = text;
                Task::none()
            }
            Message::CommitSubmit => {
                let Some(status) = self.repo.clone() else {
                    return Task::none();
                };
                let (root, message) = (self.root(), self.commit_message.clone());
                blocking(
                    async move {
                        commit_staged(&GitCli, &root, &status, &message).map_err(|e| e.to_string())
                    },
                    Message::Committed,
                )
            }
            Message::Committed(result) => {
                match result {
                    Ok(summary) => {
                        self.commit_message.clear();
                        self.log(summary);
                        self.timeline_for = None; // the active file's history may have grown
                    }
                    Err(e) => self.log(e),
                }
                self.refresh_git()
            }
            Message::TimelineLoaded(path, result) => {
                self.timeline_loading = false;
                if self.timeline_for.as_deref() == Some(path.as_path()) {
                    // Untracked or new files have no history; that's not worth an error.
                    self.timeline = result.unwrap_or_default();
                }
                Task::none()
            }
            Message::OriginalLoaded(path, generation, result) => {
                if self.original_loading.as_ref() == Some(&(path.clone(), generation)) {
                    self.original_loading = None;
                }
                let original = result.unwrap_or_else(|e| {
                    self.log(format!("git: {e}"));
                    None
                });
                self.originals.insert(path, (generation, original));
                Task::none()
            }
            Message::OpenChanges(path, staged) => {
                // An open document's unsaved text is what the user sees, so diff that.
                let open = (!staged)
                    .then(|| {
                        self.workspace
                            .tabs()
                            .iter()
                            .find(|t| t.path() == Some(path.as_path()))
                    })
                    .flatten()
                    .map(|t| t.doc().buffer().to_string());
                blocking(load_diff(path, staged, open), Message::ChangesLoaded)
            }
            Message::ChangesLoaded(view) => {
                if let Some(e) = &view.error {
                    self.log(format!("git: {e}"));
                }
                self.diff = Some(view);
                Task::none()
            }
            Message::CloseDiff => {
                self.diff = None;
                Task::none()
            }
            Message::ShowInOutput(line) => {
                self.log(line);
                self.show_panel(PanelTab::Output);
                Task::none()
            }
            Message::ShowPanel(tab) => {
                self.show_panel(tab);
                if tab == PanelTab::Terminal {
                    self.focus_pane = Some(Pane::Panel);
                    return self.ensure_terminal(Pane::Panel);
                }
                Task::none()
            }
            Message::Lsp(server, event) => self.on_language_event(server, event),
            Message::CompletionPick(row) => {
                if let Some(c) = &mut self.completion {
                    c.selected = row;
                }
                self.accept_completion()
            }
            Message::EditorHover(group, point) => {
                // Hovers belong to the focused editor (they're drawn over it).
                if group == self.focused {
                    self.request_hover(point);
                }
                Task::none()
            }
            Message::RenameInput(text) => {
                if let Some(r) = &mut self.rename {
                    r.text = text;
                }
                Task::none()
            }
            Message::RenameSubmit => {
                self.submit_rename();
                Task::none()
            }
            Message::EditorUnhover => {
                self.hover = None;
                Task::none()
            }
            Message::Key(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) => {
                // Discarding takes a click on Discard: no key confirms it.
                if self.confirm_discard.is_some() {
                    return Task::none();
                }
                // A drop waits for its confirmation: Enter moves.
                if self.pending_move.is_some() {
                    if key == Key::Named(Named::Enter) {
                        return self.update_inner(Message::ConfirmMove(true));
                    }
                    return Task::none();
                }
                // Keyboard Shortcuts is waiting for a row's new keys.
                if let Some(k) = self.keys_ui.as_mut().filter(|k| k.recording.is_some()) {
                    let plain = modifiers.is_empty();
                    match &key {
                        Key::Named(Named::Escape) if plain => {
                            k.recording = None;
                            k.pressed.clear();
                        }
                        Key::Named(Named::Enter) if plain && !k.pressed.is_empty() => {
                            let (row, keys) = (k.recording, std::mem::take(&mut k.pressed));
                            if let Some(row) = row {
                                self.bind_keys(row, &keys);
                            }
                        }
                        _ => {
                            if let Some(stroke) = keymap::Stroke::from_event(&key, modifiers) {
                                // A third key starts over, as VS Code does.
                                if k.pressed.len() == 2 {
                                    k.pressed.clear();
                                }
                                k.pressed.push(stroke);
                            }
                        }
                    }
                    return Task::none();
                }
                if let Some(palette) = &mut self.palette {
                    // The quick input owns the keyboard; arrows move its selection.
                    let down = match key {
                        Key::Named(Named::ArrowDown) => true,
                        Key::Named(Named::ArrowUp) => false,
                        _ => return Task::none(),
                    };
                    let len = palette
                        .items(self.explorer.root(), &palette_commands())
                        .len();
                    palette.move_selection(down, len);
                    return self.preview_theme();
                }
                if let Some(pane) = self.focused_pane() {
                    return self.terminal_key(pane, &key, modifiers, text.as_deref());
                }
                if let Some(task) = self.explorer_key(&key, modifiers) {
                    return task;
                }
                if self.column_mode
                    && modifiers.shift()
                    && !modifiers.control()
                    && !modifiers.alt()
                    && !modifiers.logo()
                    && self.find.as_ref().is_none_or(|f| f.focus.is_none())
                    && !self.search_focus
                    && let Key::Named(arrow) = &key
                    && let Some(step) = match arrow {
                        Named::ArrowUp => Some((-1, 0)),
                        Named::ArrowDown => Some((1, 0)),
                        Named::ArrowLeft => Some((0, -1)),
                        Named::ArrowRight => Some((0, 1)),
                        _ => None,
                    }
                {
                    return self.box_step(step);
                }
                self.hover = None;
                if let Some(task) = self.completion_key(&key, modifiers) {
                    return task;
                }
                if let Some(stroke) = keymap::Stroke::from_event(&key, modifiers) {
                    match self.keymap.press(&mut self.chord, stroke) {
                        keymap::Press::Run(action) => {
                            self.message.clear();
                            return self.perform(action);
                        }
                        keymap::Press::Chord(first) => {
                            self.message = format!(
                                "({first}) was pressed. Waiting for second key of chord..."
                            );
                            return Task::none();
                        }
                        keymap::Press::NoChord(keys) => {
                            self.message =
                                format!("The key combination ({keys}) is not a command.");
                            return Task::none();
                        }
                        keymap::Press::Swallowed => return Task::none(),
                        keymap::Press::Pass => {}
                    }
                }
                if let Some(action) = shortcut_action(&key, modifiers) {
                    return self.perform(action);
                }
                if self.find.is_some()
                    && modifiers.alt()
                    && !modifiers.control()
                    && let Key::Character(c) = &key
                    && let Some(toggle) = find_toggle_key(c)
                {
                    return self.update_inner(Message::FindToggle(toggle));
                }
                // Up/Down in the find input: earlier searches, as in VS Code.
                if let Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) = &key
                    && self
                        .find
                        .as_ref()
                        .is_some_and(|f| f.focus == Some(FIND_INPUT_ID))
                {
                    return match self.find_history.step(*arrow == Named::ArrowUp) {
                        Some(query) => self.update_inner(Message::FindInput(query)),
                        None => Task::none(),
                    };
                }
                // And in the replace input, its own history.
                if let Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) = &key
                    && self
                        .find
                        .as_ref()
                        .is_some_and(|f| f.focus == Some(REPLACE_INPUT_ID))
                {
                    return match self.replace_history.step(*arrow == Named::ArrowUp) {
                        Some(text) => self.update_inner(Message::FindReplaceInput(text)),
                        None => Task::none(),
                    };
                }
                // The same in the Search view's query input; other keys it lets
                // through (arrows) stay out of the document.
                let find_has_keys = self.find.as_ref().is_some_and(|f| f.focus.is_some());
                if self.search_focus && self.sidebar && self.view == View::Search && !find_has_keys
                {
                    if let Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) = &key {
                        let back = *arrow == Named::ArrowUp;
                        if self.search_in_replace {
                            let replace = &self.replace_text;
                            if let Some(text) = self.search_replace_history.walk(replace, back) {
                                self.replace_text = text;
                                self.replace_armed = false;
                            }
                            return Task::none();
                        }
                        let query = &self.search_query;
                        return match self.search_history.walk(query, back) {
                            Some(query) => self.start_search(query),
                            None => Task::none(),
                        };
                    }
                } else {
                    self.search_focus = false;
                }
                if let Some(find) = self.find.as_mut().filter(|f| f.focus.is_some()) {
                    // Tab moves between the find and replace inputs; other keys the
                    // inputs let through (arrows) stay out of the document.
                    if key == Key::Named(Named::Tab) && find.replace.is_some() {
                        let input = if find.focus == Some(FIND_INPUT_ID) {
                            REPLACE_INPUT_ID
                        } else {
                            FIND_INPUT_ID
                        };
                        find.focus = Some(input);
                        return operation::focus(input);
                    }
                    return Task::none();
                }
                // PageUp/PageDown: the cursors and the view a screen at a time.
                if let Key::Named(page @ (Named::PageUp | Named::PageDown)) = &key
                    && !modifiers.alt()
                    && !modifiers.command()
                {
                    return self.page(*page == Named::PageDown, modifiers.shift());
                }
                // With word wrap, Up/Down move by the rows on screen, as VS Code.
                if let Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) = &key
                    && !modifiers.alt()
                    && !modifiers.command()
                    && let Some(task) =
                        self.move_by_rows(*arrow == Named::ArrowDown, modifiers.shift())
                {
                    return task;
                }
                match editor::key_command(&key, modifiers, text.as_deref()) {
                    Some(Command::Type(typed)) => {
                        let cmd = if self.prefs.auto_closing {
                            Command::Type(typed.clone())
                        } else {
                            Command::TypePlain(typed.clone())
                        };
                        let task = self.run(cmd);
                        self.after_typing(&typed);
                        task
                    }
                    // Indentation from the settings (editor.tabSize, insertSpaces).
                    Some(Command::Tab(_)) => self.run(Command::Tab(self.indent_unit())),
                    Some(Command::InsertNewline) => self.run(Command::Enter(self.indent_unit())),
                    Some(Command::Outdent(_)) => self.run(Command::Outdent(self.indent().1)),
                    Some(cmd) => self.run(cmd),
                    None => Task::none(),
                }
            }
            Message::Key(keyboard::Event::ModifiersChanged(m)) => {
                self.modifiers = m;
                Task::none()
            }
            Message::Key(_) => Task::none(),
            Message::TitleBarPress => {
                if self.menu.take().is_some() {
                    return Task::none();
                }
                window::latest().and_then(window::drag)
            }
            Message::WindowMinimize => window::latest().and_then(|id| window::minimize(id, true)),
            Message::WindowToggleMaximize => window::latest().and_then(window::toggle_maximize),
            Message::WindowResized(id, size) => {
                self.window_size = size;
                if CUSTOM_TITLE_BAR {
                    window::is_maximized(id).map(Message::Maximized)
                } else {
                    Task::none()
                }
            }
            Message::EditorRightClick(group, point, at) => {
                self.focus_group(group);
                self.focus_pane = None;
                self.completion = None;
                self.hover = None;
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let pos = editor::offset_at(
                    tab.doc(),
                    &self.rows_for_doc(tab.doc()),
                    point,
                    self.editor_options(),
                );
                // VS Code moves the cursor to the click unless it is in a selection.
                let inside = tab
                    .doc()
                    .selections()
                    .iter()
                    .any(|s| s.start() <= pos && pos <= s.end());
                let task = if inside {
                    Task::none()
                } else {
                    self.run(Command::SetCursor(pos))
                };
                self.menu = None;
                self.corner = None;
                self.context_menu = Some((ContextMenu::Editor, at));
                task
            }
            Message::ContextRun(message) => {
                self.context_menu = None;
                self.update_inner(*message)
            }
            Message::ContextMenu(menu, at) => {
                // A terminal's Kill and Paste act on the one clicked.
                if let ContextMenu::Terminal(pane) = menu {
                    self.focus_pane = Some(pane);
                }
                self.menu = None;
                self.corner = None;
                self.context_menu = Some((menu, at));
                Task::none()
            }
            Message::ContextPick(action) => match self.context_menu.take() {
                // VS Code acts on the clicked tab: make it the active one first.
                Some((ContextMenu::Tab(group, id), _)) => {
                    let activated = self.update_inner(Message::ActivateTab(group, id));
                    Task::batch([activated, self.perform(action)])
                }
                Some((ContextMenu::Explorer(path) | ContextMenu::Scm(path, _), _)) => {
                    match action {
                        Action::CopyPath | Action::CopyRelativePath => {
                            let shown = match action {
                                Action::CopyRelativePath => {
                                    path.strip_prefix(self.explorer.root()).unwrap_or(&path)
                                }
                                _ => &path,
                            };
                            iced::clipboard::write(shown.display().to_string())
                        }
                        _ => {
                            self.explorer_target = Some(path);
                            self.perform(action)
                        }
                    }
                }
                Some((ContextMenu::Editor | ContextMenu::Terminal(_), _)) => self.perform(action),
                None => Task::none(),
            },
            Message::Maximized(maximized) => {
                self.maximized = maximized;
                Task::none()
            }
            Message::WindowClose => {
                self.save_session();
                window::latest().and_then(window::close)
            }
            Message::CloseRequested(id) => {
                self.save_session();
                window::close(id)
            }
            Message::WindowResize(direction) => {
                window::latest().and_then(move |id| window::drag_resize(id, direction))
            }
            Message::FilesChanged(paths) => self.on_files_changed(&paths),
            Message::EditorArea(group, size) => {
                self.editor_widths.insert(group, size.width);
                Task::none()
            }
            Message::Keys(msg) => {
                let Some(state) = &mut self.keys_ui else {
                    return Task::none();
                };
                match msg {
                    keys_view::Msg::Query(q) => state.query = q,
                    keys_view::Msg::Record(i) => {
                        state.recording = Some(i);
                        state.pressed.clear();
                    }
                    keys_view::Msg::Remove(i) => {
                        state.recording = None;
                        self.unbind_keys(i);
                    }
                    keys_view::Msg::Reset(i) => {
                        state.recording = None;
                        if let Some(r) = self.keys_rows.get(i).cloned()
                            && let Some(id) = r.id
                            && self.edit_keybindings(|text| keymap::reset_bindings(text, id))
                        {
                            self.message = format!("{} is back to its default", r.label);
                        }
                    }
                    keys_view::Msg::OpenJson => {
                        self.keys_ui = None;
                        return self.perform(Action::OpenKeybindingsJson);
                    }
                    keys_view::Msg::Close => self.keys_ui = None,
                }
                Task::none()
            }
            Message::ToggleOutline => {
                self.outline_open ^= true;
                Task::none()
            }
            Message::StickyClick(group, line) => {
                self.focus_group(group);
                let Some(tab) = self.workspace.active_mut() else {
                    return Task::none();
                };
                let pos = tab.doc().buffer().char_at(LineCol { line, col: 0 });
                let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                let row = self
                    .workspace
                    .active()
                    .map_or(line, |tab| self.rows_for(tab).row(line));
                self.top = row as f32 * self.line_height();
                redraw_after(operation::scroll_to(
                    editor::scroll_id(group),
                    AbsoluteOffset {
                        x: None,
                        y: Some(self.top),
                    },
                ))
            }
            Message::FormatSaveTimeout(request) => {
                if self.format_request.as_ref().is_some_and(|f| f.0 == request) {
                    self.format_request = None; // late edits must not land after the save
                }
                self.save_after_format(request)
            }
            Message::FindInput(query) => {
                // Alt+C/W/R reach the focused input as text; they toggle instead.
                if self.modifiers.alt()
                    && let Some(toggle) = self
                        .find
                        .as_ref()
                        .and_then(|f| inserted_char(&f.query, &query))
                        .and_then(|c| find_toggle_key(&c))
                {
                    return self.update_inner(Message::FindToggle(toggle));
                }
                if let Some(find) = &mut self.find {
                    find.query = query;
                    find.focus = Some(FIND_INPUT_ID);
                }
                self.sync_find();
                self.select_find_match()
            }
            Message::FindReplaceInput(text) => {
                if let Some(find) = &mut self.find {
                    find.replace = Some(text);
                    find.focus = Some(REPLACE_INPUT_ID);
                }
                Task::none()
            }
            Message::FindToggle(toggle) => {
                let Some(find) = &mut self.find else {
                    return Task::none();
                };
                match toggle {
                    FindToggle::MatchCase => find.opts.match_case ^= true,
                    FindToggle::WholeWord => find.opts.whole_word ^= true,
                    FindToggle::Regex => find.opts.regex ^= true,
                    FindToggle::PreserveCase => find.preserve_case ^= true,
                    FindToggle::InSelection => {
                        find.scope = match find.scope {
                            Some(_) => None,
                            // The selection the widget opened on, else the current
                            // one, else the cursor's line.
                            None if find.selection_at_open.is_some() => {
                                find.selection_at_open.clone()
                            }
                            None => self.workspace.active().and_then(|t| {
                                let doc = t.doc();
                                let s = doc.selections().as_slice().last()?;
                                Some(if s.is_empty() {
                                    let b = doc.buffer();
                                    b.line_start(s.head)..b.line_end(s.head)
                                } else {
                                    s.range()
                                })
                            }),
                        };
                    }
                    FindToggle::Replace => {
                        find.replace = match find.replace {
                            Some(_) => None,
                            None => Some(String::new()),
                        };
                        let input = if find.replace.is_some() {
                            REPLACE_INPUT_ID
                        } else {
                            FIND_INPUT_ID
                        };
                        find.focus = Some(input);
                        return operation::focus(input);
                    }
                }
                // The click took focus from the input; give it back, as VS Code keeps it.
                let input = find.focus.unwrap_or(FIND_INPUT_ID);
                find.focus = Some(input);
                self.sync_find();
                Task::batch([self.select_find_match(), operation::focus(input)])
            }
            Message::FindSubmit => {
                self.remember_find();
                self.find_step(!self.modifiers.shift())
            }
            Message::FindStep(down) => self.find_step(down),
            Message::FindReplaceOne => {
                self.remember_find();
                self.replace_one()
            }
            Message::FindReplaceAll => {
                self.remember_find();
                let Some(find) = &self.find else {
                    return Task::none();
                };
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let text = find.replace.clone().unwrap_or_default();
                let buffer = tab.doc().buffer();
                let edits: Vec<_> = find
                    .found
                    .iter()
                    .map(|r| {
                        let matched = buffer.slice(r.clone()).unwrap_or_default();
                        let with = expand_replacement(&matched, &find.query, find.opts, &text);
                        let with = if find.preserve_case {
                            preserve_case(&matched, &with)
                        } else {
                            with
                        };
                        (r.clone(), with)
                    })
                    .collect();
                if edits.is_empty() {
                    return Task::none();
                }
                self.run(Command::ReplaceAll(edits))
            }
            Message::FindClose => {
                self.remember_find();
                self.find = None;
                Task::none()
            }
            Message::SplitButton => self.perform(if self.modifiers.alt() {
                Action::SplitDown
            } else {
                Action::SplitRight
            }),
            Message::ActionIn(group, action) => {
                self.focus_group(group);
                if action == Action::SplitRight {
                    return self.update_inner(Message::SplitButton);
                }
                self.perform(action)
            }
            Message::Paste(Some(text)) => self.run(Command::InsertText(text)),
            Message::Paste(None) => Task::none(),
            Message::Action(action) => self.perform(action),
            Message::OpenFile(path) => {
                self.explorer_target = Some(path.clone());
                self.open(&path)
            }
            Message::PreviewFile(path) => {
                self.explorer_target = Some(path.clone());
                self.explorer_focus = true;
                let open = self
                    .workspace
                    .tabs()
                    .iter()
                    .any(|t| t.path() == Some(path.as_path()));
                if !self.prefs.enable_preview || open {
                    return self.open(&path);
                }
                // The file takes the preview tab's place.
                let mut task = Task::none();
                if let Some(old) = self.preview_tab.take()
                    && let Some(group) = self.groups.iter().position(|g| g.tabs.contains(&old))
                {
                    task = self.close_tab(group, old);
                }
                let opened = self.open(&path);
                self.preview_tab = self
                    .workspace
                    .active()
                    .filter(|t| t.path() == Some(path.as_path()) && !t.is_viewer())
                    .map(|t| t.id());
                Task::batch([task, opened])
            }
            Message::DragStart(path) => {
                self.dragging = Some(path);
                Task::none()
            }
            // The drop (published in the same pass) comes first; then this clears.
            Message::DragEnd => Task::done(Message::DragDone),
            Message::DragDone => {
                self.dragging = None;
                Task::none()
            }
            Message::DropOn(target) => {
                let Some(from) = self.dragging.take() else {
                    return Task::none();
                };
                // Onto a folder: into it; onto a file: beside it.
                let dir = if target.is_dir() {
                    target
                } else {
                    target
                        .parent()
                        .map_or_else(|| self.root(), Path::to_path_buf)
                };
                if from.parent() == Some(dir.as_path()) || dir.starts_with(&from) {
                    return Task::none();
                }
                // explorer.confirmDragAndDrop: asked first, as VS Code does.
                if self.prefs.confirm_drag_and_drop {
                    self.pending_move = Some((from, dir));
                    return Task::none();
                }
                move_entry(from, dir)
            }
            Message::ConfirmMove(yes) => match self.pending_move.take() {
                Some((from, dir)) if yes => move_entry(from, dir),
                _ => Task::none(),
            },
            // As VS Code: a file opens, a folder of this one shows in the
            // Explorer, another folder is opened in place of this one.
            Message::FileDropped(path) if path.is_dir() => {
                if path.starts_with(self.root()) {
                    self.update_inner(Message::Reveal(path))
                } else {
                    self.replace_window(&path)
                }
            }
            Message::FileDropped(path) => {
                let task = self.open(&path);
                if self.preview_tab == self.workspace.active().map(|t| t.id()) {
                    self.preview_tab = None;
                }
                task
            }
            Message::GroupArea(g, size) => {
                if let Some(group) = self.groups.get_mut(g) {
                    group.area = size;
                }
                Task::none()
            }
            Message::GroupSize(g, px) => {
                // Never below a usable editor.
                if let Some(group) = self.groups.get_mut(g) {
                    group.size = Some(px.max(120.0));
                }
                Task::none()
            }
            Message::BreadcrumbSymbol(i) => {
                let Some((_, _, symbols)) = &self.outline else {
                    return Task::none();
                };
                let shown = symbol_siblings(symbols, i);
                let choices = shown
                    .iter()
                    .map(|&j| {
                        let s = &symbols[j];
                        (s.name.clone(), s.detail.clone().unwrap_or_default())
                    })
                    .collect();
                let at = shown.iter().position(|&j| j == i).unwrap_or(0);
                let places = shown
                    .iter()
                    .map(|&j| (symbols[j].pos.line, symbols[j].pos.col))
                    .collect();
                self.close_palette();
                self.quick_pick = Some(QuickPick::Symbols(places));
                self.palette = Some(Palette::pick("Go to Symbol", choices, at));
                operation::focus(palette::INPUT_ID)
            }
            Message::OutlineSort(sort) => {
                self.outline_sort = sort;
                Task::none()
            }
            Message::OutlineFilter(text) => {
                self.outline_filter = text;
                Task::none()
            }
            Message::Reveal(path) => {
                let root = self.root();
                if !path.starts_with(&root) {
                    return Task::none();
                }
                // Every folder on the way down opens.
                for dir in path
                    .ancestors()
                    .skip(1)
                    .take_while(|d| d.starts_with(&root))
                {
                    self.explorer.open_dir(dir);
                }
                if path.is_dir() {
                    self.explorer.open_dir(&path);
                }
                self.explorer_target = Some(path);
                self.explorer_focus = true;
                self.sidebar = true;
                self.view = View::Explorer;
                Task::none()
            }
            Message::Pasted(from, cut, result) => {
                match result {
                    Ok(to) => {
                        if cut {
                            self.workspace.moved(&from, &to);
                            // A cut pastes once (a drag-move leaves the clipboard be).
                            if self
                                .file_clipboard
                                .as_ref()
                                .is_some_and(|(p, _)| *p == from)
                            {
                                self.file_clipboard = None;
                            }
                        }
                        if let Some(dir) = to.parent() {
                            self.explorer.open_dir(dir);
                        }
                        self.explorer.refresh(&[to.clone(), from]);
                        self.explorer_target = Some(to);
                    }
                    Err(e) => self.message = format!("Couldn't paste: {e}"),
                }
                Task::none()
            }
            Message::Unpin(id) => {
                self.pinned.remove(&id);
                // Out of the pinned run, to just after it.
                let pinned = &self.pinned;
                for g in &mut self.groups {
                    if g.tabs.contains(&id) {
                        g.tabs.retain(|&t| t != id);
                        let at = g.tabs.iter().take_while(|t| pinned.contains(t)).count();
                        g.tabs.insert(at, id);
                    }
                }
                Task::none()
            }
            Message::PinTab(id) => {
                if self.preview_tab == Some(id) {
                    self.preview_tab = None;
                }
                Task::none()
            }
            Message::OpenAt(path, line, col) => {
                self.peek = None;
                // A result opened from the Search view: its query is kept.
                if std::mem::take(&mut self.search_focus) {
                    self.search_history.remember(&self.search_query);
                }
                let opened = self.open(&path);
                let Some(tab) = self.workspace.active_mut() else {
                    return opened;
                };
                let pos = tab.doc().buffer().char_at(LineCol { line, col });
                let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                let row = self
                    .workspace
                    .active()
                    .map_or(line, |tab| self.rows_for(tab).row(line));
                let lh = self.line_height();
                self.height = self.height.max(lh);
                let y = (row as f32 * lh - self.height / 3.0).max(0.0);
                self.top = y;
                Task::batch([
                    opened,
                    redraw_after(operation::scroll_to(
                        editor::scroll_id(self.focused),
                        AbsoluteOffset {
                            x: None,
                            y: Some(y),
                        },
                    )),
                ])
            }
            Message::ToggleDir(dir) => {
                self.explorer.toggle(&dir);
                self.explorer_target = Some(dir);
                self.explorer_focus = true;
                Task::none()
            }
            Message::ActivateTab(group, id) => {
                self.explorer_focus = false;
                self.diff = None;
                self.settings_ui = None;
                self.focus_group(group);
                if let Some(i) = self.workspace.index_of(id) {
                    self.workspace.activate(i);
                }
                if let Some(g) = self.groups.get_mut(group) {
                    g.active = Some(id);
                }
                self.reset_scroll()
            }
            Message::CloseTab(group, id) => self.close_tab(group, id),
            Message::OpenMenu(menu) => {
                self.menu = if self.menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
                Task::none()
            }
            Message::HoverMenu(menu) => {
                self.menu_hover = Some(menu);
                if self.menu.is_some() {
                    self.menu = Some(menu);
                }
                Task::none()
            }
            Message::LeaveMenu => {
                self.menu_hover = None;
                Task::none()
            }
            Message::Resize(part, size) => {
                match part {
                    Part::Sidebar => self.sidebar_width = size.max(SIDEBAR_MIN),
                    Part::Secondary => self.secondary_width = size.max(SECONDARY_MIN),
                    Part::Panel => self.panel_height = size.max(PANEL_MIN),
                    Part::Timeline => self.timeline_height = size.max(TIMELINE_MIN),
                    Part::Outline => self.outline_height = size.max(TIMELINE_MIN),
                }
                Task::none()
            }
            Message::CloseMenu => {
                self.menu = None;
                Task::none()
            }
            Message::ShowView(view) => self.show_view(view),
            Message::SearchInput(query) => {
                self.search_focus = true;
                self.search_in_replace = false;
                self.search_history.keep_place = false;
                self.start_search(query)
            }
            Message::SearchSubmit => {
                self.search_history.remember(&self.search_query);
                Task::none()
            }
            Message::SearchInclude(globs) => {
                self.search_include = globs;
                self.start_search(self.search_query.clone())
            }
            Message::SearchExclude(globs) => {
                self.search_exclude = globs;
                self.start_search(self.search_query.clone())
            }
            Message::ToggleSearchDetails => {
                self.search_details ^= true;
                Task::none()
            }
            Message::SearchToggle(toggle) => {
                let o = &mut self.search_opts;
                match toggle {
                    FindToggle::MatchCase => o.match_case ^= true,
                    FindToggle::WholeWord => o.whole_word ^= true,
                    FindToggle::Regex => o.regex ^= true,
                    FindToggle::Replace | FindToggle::InSelection | FindToggle::PreserveCase => {}
                }
                self.start_search(self.search_query.clone())
            }
            Message::SearchDone(generation, result) => {
                if generation == self.search_generation {
                    match result {
                        Ok(hits) => {
                            let files = hits
                                .iter()
                                .map(|h| &h.path)
                                .collect::<std::collections::HashSet<_>>()
                                .len();
                            self.search_status = match hits.len() {
                                0 => "No results found.".into(),
                                n if n >= MAX_SEARCH_HITS => {
                                    format!("{n}+ results in {files} files (search stopped early)")
                                }
                                n => format!("{n} results in {files} files"),
                            };
                            self.search_hits = hits;
                        }
                        Err(e) => self.search_status = e,
                    }
                }
                Task::none()
            }
            Message::FilesLoaded(result) => {
                match result {
                    Ok(files) => {
                        if let Some(palette) = &mut self.palette {
                            palette.files = Some(files.clone());
                        }
                        self.files = Some(files);
                    }
                    Err(e) => self.log(e),
                }
                Task::none()
            }
            Message::PaletteInput(query) => {
                if let Some(palette) = &mut self.palette {
                    palette.query = query;
                    palette.selected = 0;
                }
                // Typing `@` in Quick Open asks for the outline, as Ctrl+Shift+O does.
                if self
                    .palette
                    .as_ref()
                    .is_some_and(|p| p.is_symbols() && p.symbols.is_none())
                    && self.symbols_request.is_none()
                {
                    self.request_symbols();
                }
                self.request_workspace_symbols();
                self.preview_theme()
            }
            Message::PaletteSubmit => {
                let Some(palette) = &self.palette else {
                    return Task::none();
                };
                let items = palette.items(self.explorer.root(), &palette_commands());
                match items.into_iter().nth(palette.selected) {
                    Some(item) => self.pick(item.target),
                    None => Task::none(),
                }
            }
            Message::PalettePick(target) => self.pick(target),
            Message::ClosePalette => {
                self.close_palette();
                Task::none()
            }
        }
    }

    fn perform(&mut self, action: Action) -> Task<Message> {
        self.menu = None;
        self.corner = None;
        self.context_menu = None;
        match action {
            Action::NewFile => {
                self.workspace.new_untitled();
                self.reset_scroll()
            }
            Action::NewWindow => {
                self.start_window(None);
                Task::none()
            }
            Action::OpenFile | Action::OpenFolder => {
                let folder = action == Action::OpenFolder;
                let start = if folder {
                    self.root()
                } else {
                    self.workspace
                        .active()
                        .and_then(|t| t.path()?.parent().map(Path::to_path_buf))
                        .unwrap_or_else(|| self.root())
                };
                self.palette = None;
                let mut typed = start.display().to_string();
                typed.push(std::path::MAIN_SEPARATOR);
                self.open_path = Some((folder, typed));
                operation::focus(OPEN_PATH_INPUT_ID)
            }
            Action::OpenRecent => self.open_recent(),
            Action::ExplorerNewFile | Action::ExplorerNewFolder => {
                let target = self.explorer_selection();
                let dir = if target.is_dir() {
                    target
                } else {
                    target
                        .parent()
                        .map_or_else(|| self.root(), Path::to_path_buf)
                };
                let op = if action == Action::ExplorerNewFile {
                    ExplorerOp::NewFile(dir)
                } else {
                    ExplorerOp::NewFolder(dir)
                };
                self.palette = None;
                self.explorer_prompt = Some((op, String::new()));
                operation::focus(EXPLORER_INPUT_ID)
            }
            Action::ExplorerRename => {
                let target = self.explorer_selection();
                if target == self.root() {
                    return Task::none();
                }
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.palette = None;
                self.explorer_prompt = Some((ExplorerOp::Rename(target), name));
                operation::focus(EXPLORER_INPUT_ID)
            }
            Action::ExplorerDelete => {
                self.delete_selection(false);
                Task::none()
            }
            Action::ToggleColumnSelection => {
                self.column_mode ^= true;
                self.box_keys = None;
                Task::none()
            }
            Action::RevealActiveFile => match self.group_tab(self.focused).and_then(|t| t.path()) {
                Some(path) => self.update_inner(Message::Reveal(path.to_path_buf())),
                None => Task::none(),
            },
            Action::PinEditor | Action::UnpinEditor => {
                let Some(id) = self.group_tab(self.focused).map(|t| t.id()) else {
                    return Task::none();
                };
                let pin = action == Action::PinEditor && !self.pinned.contains(&id);
                if pin {
                    self.pinned.insert(id);
                    // A pinned tab can't be the preview one.
                    if self.preview_tab == Some(id) {
                        self.preview_tab = None;
                    }
                } else {
                    self.pinned.remove(&id);
                }
                // Pinned tabs first: it goes to the end of their run, or just after it.
                let pinned = &self.pinned;
                if let Some(g) = self.groups.get_mut(self.focused) {
                    g.tabs.retain(|&t| t != id);
                    let at = g.tabs.iter().take_while(|t| pinned.contains(t)).count();
                    g.tabs.insert(at, id);
                }
                Task::none()
            }
            Action::ExplorerCopyFile | Action::ExplorerCutFile => {
                let target = self.explorer_selection();
                if target != self.root() {
                    let cut = action == Action::ExplorerCutFile;
                    self.file_clipboard = Some((target, cut));
                }
                Task::none()
            }
            Action::ExplorerPaste => {
                let Some((from, cut)) = self.file_clipboard.clone() else {
                    return Task::none();
                };
                // Into the selected folder, or the selected file's.
                let target = self.explorer_selection();
                let dir = if target.is_dir() {
                    target
                } else {
                    target
                        .parent()
                        .map_or_else(|| self.root(), Path::to_path_buf)
                };
                // Off the UI thread: a folder may be big.
                blocking(
                    async move {
                        let to = verdigris_application::paste(&LocalFs, &from, &dir, cut)
                            .map_err(|e| e.to_string());
                        (from, to)
                    },
                    move |(from, to)| Message::Pasted(from, cut, to),
                )
            }
            Action::ExplorerDeletePermanently => {
                self.delete_selection(true);
                Task::none()
            }
            Action::ExplorerCollapse => {
                self.explorer.collapse_all();
                Task::none()
            }
            Action::CopyPath | Action::CopyRelativePath => {
                let Some(path) = self.workspace.active().and_then(|t| t.path()) else {
                    return Task::none();
                };
                let shown = match action {
                    Action::CopyRelativePath => {
                        path.strip_prefix(self.explorer.root()).unwrap_or(path)
                    }
                    _ => path,
                };
                iced::clipboard::write(shown.display().to_string())
            }
            Action::CloseAllEditors => {
                let mut task = Task::none();
                for g in (0..self.groups.len()).rev() {
                    task = self.close_tabs(g, |_, _| true);
                }
                task
            }
            Action::CloseOtherEditors => {
                let active = self.groups.get(self.focused).and_then(|g| g.active);
                self.close_tabs(self.focused, |_, id| Some(id) != active)
            }
            Action::CloseEditorsToRight => {
                let g = self.groups.get(self.focused);
                let at = g
                    .and_then(|g| g.tabs.iter().position(|t| Some(*t) == g.active))
                    .unwrap_or(usize::MAX);
                self.close_tabs(self.focused, |pos, _| pos > at)
            }
            Action::CloseSavedEditors => self.close_tabs(self.focused, |_, _| true),
            Action::ReopenClosedEditor => {
                let Some((path, at)) = self.closed.pop() else {
                    return Task::none();
                };
                let task = self.open(&path);
                if let Some(tab) = self.workspace.active_mut() {
                    let pos = tab.doc().buffer().char_at(at);
                    let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                }
                Task::batch([task, self.reveal_cursor()])
            }
            Action::Save => self.save(),
            Action::OpenSettings => self.open_settings(),
            Action::OpenSettingsJson => self.open_settings_json(),
            Action::OpenKeyboardShortcuts => {
                self.diff = None;
                self.settings_ui = None;
                self.close_palette();
                self.keys_rows = self.make_keys_rows();
                self.keys_ui.get_or_insert_with(Default::default);
                operation::focus(keys_view::SEARCH_ID)
            }
            Action::OpenKeybindingsJson => {
                let Some(path) = self.config.keybindings.clone() else {
                    self.log("There is no settings folder on this system".into());
                    return Task::none();
                };
                if !path.exists() {
                    let template =
                        "// Place your key bindings in this file to override the defaults\n[\n]\n";
                    let made = path
                        .parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|()| std::fs::write(&path, template));
                    if let Err(e) = made {
                        self.log(format!("{}: {e}", path.display()));
                        return Task::none();
                    }
                }
                self.settings_ui = None;
                self.open(&path)
            }
            Action::RevertFile => {
                self.save_conflict = None;
                self.diff = None;
                match self.workspace.revert_active(&LocalFs) {
                    Reload::Missing => self.log("The file is gone or can't be read".into()),
                    Reload::Reloaded | Reload::Unchanged | Reload::Conflict => {}
                }
                Task::none()
            }
            Action::SaveAs => self.open_save_as(),
            Action::CloseTab => match self.workspace.active().map(|t| t.id()) {
                Some(id) => self.close_tab(self.focused, id),
                None => Task::none(),
            },
            Action::Scroll { rows } => {
                let lh = self.line_height();
                let rows = if rows.abs() >= 1000 {
                    let page = ((self.height / lh).floor() as i32 - 1).max(1);
                    page * rows.signum()
                } else {
                    rows
                };
                let total = self
                    .workspace
                    .active()
                    .map_or(0, |t| self.rows_for(t).count());
                let max_top = (total as f32 * lh - self.height).max(0.0);
                self.top = (self.top + rows as f32 * lh).clamp(0.0, max_top);
                redraw_after(operation::scroll_to(
                    editor::scroll_id(self.focused),
                    AbsoluteOffset {
                        x: None,
                        y: Some(self.top),
                    },
                ))
            }
            Action::NextTab | Action::PrevTab => {
                // Within the focused group, as VS Code cycles.
                let g = &self.groups[self.focused];
                let Some(pos) = g.active.and_then(|a| g.tabs.iter().position(|t| *t == a)) else {
                    return Task::none();
                };
                let n = g.tabs.len();
                let next = if action == Action::NextTab {
                    (pos + 1) % n
                } else {
                    (pos + n - 1) % n
                };
                let id = g.tabs[next];
                self.update_inner(Message::ActivateTab(self.focused, id))
            }
            Action::SplitRight => self.split_editor(SplitAxis::Right),
            Action::SplitDown => self.split_editor(SplitAxis::Down),
            Action::FocusGroup(n) => {
                let n = usize::from(n);
                if n < self.groups.len() {
                    self.focus_group(n);
                } else if n == self.groups.len() {
                    // VS Code: focusing the next group past the last one splits.
                    return self.split_editor(self.split);
                }
                Task::none()
            }
            Action::Undo => self.run(Command::Undo),
            Action::Redo => self.run(Command::Redo),
            Action::SelectAll => self.run(Command::SelectAll),
            Action::SelectLine => self.run(Command::SelectLine),
            Action::Find => self.open_find(false),
            Action::Replace => self.open_find(true),
            Action::FindNext | Action::FindPrev if self.find.is_none() => self.open_find(false),
            Action::FindNext => self.find_step(true),
            Action::FindPrev => self.find_step(false),
            Action::GoToLine => self.open_palette(":"),
            Action::ToggleComment => {
                let path = self.workspace.active().and_then(|t| t.path());
                let (line, block) = comment_tokens(language(path));
                self.run(Command::ToggleComment {
                    line: line.map(Into::into),
                    block: block.map(|(o, c)| (o.into(), c.into())),
                })
            }
            Action::DeleteLine => self.run(Command::DeleteLines),
            Action::MoveLineUp => self.run(Command::MoveLines { down: false }),
            Action::MoveLineDown => self.run(Command::MoveLines { down: true }),
            Action::CopyLineUp => self.run(Command::CopyLines { down: false }),
            Action::CopyLineDown => self.run(Command::CopyLines { down: true }),
            Action::AddNextOccurrence => self.select(Command::AddNextOccurrence),
            Action::SelectAllOccurrences => self.select(Command::SelectAllOccurrences),
            Action::JumpToBracket => self.select(Command::JumpToBracket),
            Action::AddCursorAbove => self.select(Command::AddCursorVertical { down: false }),
            Action::AddCursorBelow => self.select(Command::AddCursorVertical { down: true }),
            Action::CursorsAtLineEnds => self.select(Command::CursorsAtLineEnds),
            Action::IndentLines => self.run(Command::IndentLines(self.indent_unit())),
            Action::ExpandSelection => {
                // With a language server, its selection ranges join in when
                // they arrive; pressed again while waiting, it goes on without.
                let now = self.selection_ranges();
                if self.expand_request.take().is_none()
                    && let Some(tab) = self.workspace.active()
                {
                    let version = tab.doc().version();
                    let b = tab.doc().buffer();
                    let positions: Vec<LineCol> = tab
                        .doc()
                        .selections()
                        .iter()
                        .map(|s| b.line_col(s.start()))
                        .collect();
                    if let Some((client, path, _)) = self.active_client() {
                        let request = client.selection_ranges(&path, &positions);
                        self.expand_request = Some((request, version, now));
                        return Task::none();
                    }
                }
                self.expand(Vec::new())
            }
            Action::IndentationPicker => {
                let choices = INDENT_CHOICES
                    .iter()
                    .map(|(label, _)| (label.to_string(), String::new()))
                    .collect();
                self.close_palette();
                self.quick_pick = Some(QuickPick::Indentation);
                self.palette = Some(Palette::pick("Select Action", choices, 0));
                operation::focus(palette::INPUT_ID)
            }
            Action::LineEndingPicker => {
                let choices = vec![("LF".into(), String::new()), ("CRLF".into(), String::new())];
                let current = match self.workspace.active().map(|t| t.doc().line_ending()) {
                    Some(LineEnding::CrLf) => 1,
                    _ => 0,
                };
                self.close_palette();
                self.quick_pick = Some(QuickPick::LineEnding);
                self.palette = Some(Palette::pick(
                    "Select End of Line Sequence",
                    choices,
                    current,
                ));
                operation::focus(palette::INPUT_ID)
            }
            Action::CursorUndo | Action::CursorRedo => {
                let now = self.selection_ranges();
                let (from, to) = if action == Action::CursorUndo {
                    (&mut self.cursor_history, &mut self.cursor_redo)
                } else {
                    (&mut self.cursor_redo, &mut self.cursor_history)
                };
                let Some(before) = from.pop() else {
                    return Task::none();
                };
                to.push(now);
                let task = self.select(Command::Select(before));
                // Going back isn't a move to remember.
                self.cursor_seen = self
                    .workspace
                    .active()
                    .map(|t| (t.id(), t.doc().version(), self.selection_ranges()));
                task
            }
            Action::ShrinkSelection => {
                if self.expanded.as_ref() != Some(&self.selection_ranges()) {
                    self.expand_history.clear();
                    return Task::none();
                }
                let Some(before) = self.expand_history.pop() else {
                    return Task::none();
                };
                self.expanded = Some(before.clone());
                self.select(Command::Select(before))
            }
            Action::OutdentLines => self.run(Command::Outdent(self.indent().1)),
            Action::TriggerParameterHints => {
                self.signature_wanted = true;
                Task::none()
            }
            Action::InsertLineBelow => self.run(Command::InsertLine { below: true }),
            Action::InsertLineAbove => self.run(Command::InsertLine { below: false }),
            Action::UpperCase => self.run(Command::TransformCase(Case::Upper)),
            Action::LowerCase => self.run(Command::TransformCase(Case::Lower)),
            Action::TitleCase => self.run(Command::TransformCase(Case::Title)),
            Action::SortLinesAscending => self.run(Command::SortLines { descending: false }),
            Action::SortLinesDescending => self.run(Command::SortLines { descending: true }),
            Action::JoinLines => self.run(Command::JoinLines),
            Action::Fold => self.run(Command::Fold),
            Action::Unfold => self.run(Command::Unfold),
            Action::FoldAll => self.run(Command::FoldAll),
            Action::UnfoldAll => self.run(Command::UnfoldAll),
            Action::Copy => match self.workspace.active() {
                Some(tab) => iced::clipboard::write(copy_text(tab.doc())),
                None => Task::none(),
            },
            Action::Cut => {
                let Some(tab) = self.workspace.active_mut() else {
                    return Task::none();
                };
                match cut(tab.doc_mut()) {
                    Ok(text) => {
                        Task::batch([iced::clipboard::write(text), self.scroll_to_cursor()])
                    }
                    Err(e) => {
                        self.log(e.to_string());
                        Task::none()
                    }
                }
            }
            Action::Paste => iced::clipboard::read().map(Message::Paste),
            Action::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                Task::none()
            }
            Action::ToggleSidebarPosition => {
                self.sidebar_right = !self.sidebar_right;
                let side = if self.sidebar_right { "right" } else { "left" };
                self.write_settings(&[("workbench.sideBar.location", Some(Value::from(side)))]);
                Task::none()
            }
            Action::TogglePanel => {
                self.panel = !self.panel;
                Task::none()
            }
            Action::ToggleTerminal => {
                // Like VS Code: a focused, visible terminal hides; otherwise it is shown and focused.
                if self.panel
                    && self.panel_tab == PanelTab::Terminal
                    && self.focus_pane == Some(Pane::Panel)
                {
                    self.panel = false;
                    self.focus_pane = None;
                    return Task::none();
                }
                self.show_panel(PanelTab::Terminal);
                self.focus_pane = Some(Pane::Panel);
                self.ensure_terminal(Pane::Panel)
            }
            Action::GitCheckout => {
                let root = self.root();
                blocking(
                    async move { GitCli.branches(&root).map_err(|e| e.to_string()) },
                    Message::BranchesLoaded,
                )
            }
            Action::GitCreateBranch => {
                self.close_palette();
                self.branch_input = Some(String::new());
                operation::focus(BRANCH_INPUT_ID)
            }
            Action::GitPull => self.git_remote("pull", &[SyncOp::Pull]),
            // VS Code asks for an optional message first.
            Action::GitStash { untracked } => {
                if self.repo.is_none() {
                    self.log("This folder isn't a git repository".into());
                    return Task::none();
                }
                self.close_palette();
                self.stash_input = Some((untracked, String::new()));
                operation::focus(STASH_INPUT_ID)
            }
            Action::GitStashLatest(pick) => self.git_stash(pick.verb(), pick.op(0)),
            Action::GitStashPick(pick) => {
                if self.repo.is_none() {
                    self.log("This folder isn't a git repository".into());
                    return Task::none();
                }
                let root = self.root();
                blocking(
                    async move { GitCli.stashes(&root).map_err(|e| e.to_string()) },
                    move |r| Message::StashesLoaded(pick, r),
                )
            }
            Action::GitPush => self.git_remote("push", &[SyncOp::Push]),
            Action::GitFetch => self.git_remote("fetch", &[SyncOp::Fetch]),
            // VS Code's Synchronize Changes: pull, then push.
            Action::GitSync => self.git_remote("sync", &[SyncOp::Pull, SyncOp::Push]),
            Action::GitStageSelectedRanges => {
                let Some((path, doc)) = self
                    .workspace
                    .active()
                    .and_then(|t| Some((t.path()?.to_path_buf(), t.doc())))
                else {
                    return Task::none();
                };
                let lines = selected_lines(doc);
                let current = doc.buffer().to_string();
                self.git_task(move |root| stage_ranges(&GitCli, &root, &path, &current, &lines))
            }
            Action::GitRevertSelectedRanges => {
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                // The staged text, as the gutter compares against.
                let Some((_, Some(index))) = tab.path().and_then(|p| self.originals.get(p)) else {
                    return Task::none();
                };
                let doc = tab.doc();
                let current = doc.buffer().to_string();
                let new = with_changes_reverted(index, &current, &selected_lines(doc));
                // One edit over what differs, so undo brings it back in one step.
                let pre = current
                    .chars()
                    .zip(new.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                let (cur_len, new_len) = (current.chars().count(), new.chars().count());
                if pre == cur_len && cur_len == new_len {
                    return Task::none();
                }
                let suf = current
                    .chars()
                    .rev()
                    .zip(new.chars().rev())
                    .take_while(|(a, b)| a == b)
                    .count()
                    .min(cur_len - pre)
                    .min(new_len - pre);
                let text: String = new.chars().skip(pre).take(new_len - pre - suf).collect();
                self.run(Command::ReplaceAll(vec![(pre..cur_len - suf, text)]))
            }
            Action::GitDiscardAll => {
                let paths: Vec<PathBuf> = self
                    .repo
                    .iter()
                    .flat_map(|r| r.unstaged().map(|(p, _)| p.to_path_buf()))
                    .collect();
                if paths.is_empty() {
                    return Task::none();
                }
                self.update_inner(Message::Discard(paths))
            }
            Action::NewTerminal => {
                // The never-started placeholder becomes the first terminal, not a second.
                let placeholder =
                    self.panel_terms.len() == 1 && self.pane_term(Pane::Panel).is_none();
                if !placeholder {
                    let grid = self.pane(Pane::Panel).map_or((24, 80), |t| t.grid);
                    self.panel_terms.push(TermPane {
                        grid,
                        ..TermPane::default()
                    });
                }
                self.panel_active = self.panel_terms.len() - 1;
                self.show_panel(PanelTab::Terminal);
                self.focus_pane = Some(Pane::Panel);
                self.ensure_terminal(Pane::Panel)
            }
            Action::SplitTerminal => {
                if self.panel_split.is_none() {
                    let grid = self.pane(Pane::Panel).map_or((24, 80), |t| t.grid);
                    self.panel_terms.push(TermPane {
                        grid: (grid.0, (grid.1 / 2).max(10)),
                        ..TermPane::default()
                    });
                    self.panel_split = Some(self.panel_terms.len() - 1);
                }
                self.show_panel(PanelTab::Terminal);
                self.focus_pane = Some(Pane::PanelSplit);
                Task::batch([
                    self.ensure_terminal(Pane::Panel),
                    self.ensure_terminal(Pane::PanelSplit),
                ])
            }
            Action::KillTerminal => {
                // Dropping a terminal kills its shell: the focused one of a split.
                let killing_split = self.focus_pane == Some(Pane::PanelSplit);
                let i = match (killing_split, self.panel_split) {
                    (true, Some(split)) => split,
                    _ => self
                        .panel_active
                        .min(self.panel_terms.len().saturating_sub(1)),
                };
                // Whichever half goes, the other stays as the active terminal.
                if let Some(split) = self.panel_split.take() {
                    let other = if i == split { self.panel_active } else { split };
                    self.panel_active = if other > i { other - 1 } else { other };
                    self.focus_pane = Some(Pane::Panel);
                    if i < self.panel_terms.len() {
                        self.panel_terms.remove(i);
                    }
                    return Task::none();
                }
                if i < self.panel_terms.len() {
                    let gone = self.panel_terms.remove(i);
                    if self.panel_terms.is_empty() {
                        // Like VS Code, killing the last terminal hides the panel.
                        self.panel_terms.push(TermPane {
                            grid: gone.grid,
                            ..TermPane::default()
                        });
                        self.panel = false;
                        self.focus_pane = None;
                    }
                }
                self.panel_active = i.min(self.panel_terms.len() - 1);
                Task::none()
            }
            Action::ShowExplorer => self.show_view(View::Explorer),
            Action::ShowSearch => self.show_view(View::Search),
            Action::ShowSourceControl => self.show_view(View::SourceControl),
            Action::ShowExtensions => self.show_view(View::Extensions),
            Action::ShowChat => {
                self.secondary = true;
                self.secondary_view = Secondary::Chat;
                operation::focus(chat_view::INPUT_ID)
            }
            Action::ShowClaudeCode => {
                self.secondary = true;
                self.secondary_view = Secondary::Claude;
                self.claude_missing = self.claude_program().is_none();
                if self.claude.terminal {
                    self.focus_pane = Some(Pane::Claude);
                    return self.ensure_terminal(Pane::Claude);
                }
                operation::focus(claude_view::INPUT_ID)
            }
            Action::ToggleSecondarySidebar => {
                self.secondary = !self.secondary;
                if self.secondary
                    && self.secondary_view == Secondary::Claude
                    && self.claude.terminal
                {
                    return self.ensure_terminal(Pane::Claude);
                }
                if !self.secondary && self.focus_pane == Some(Pane::Claude) {
                    self.focus_pane = None;
                }
                Task::none()
            }
            Action::ToggleWordWrap => {
                self.wrap_toggled ^= true;
                self.scroll_to_cursor()
            }
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let level = match action {
                    Action::ZoomIn => self.prefs.zoom_level + 1,
                    Action::ZoomOut => self.prefs.zoom_level - 1,
                    _ => 0,
                }
                .clamp(-8, 8);
                // Back at the original size, the key leaves settings.json.
                let value = (level != 0).then(|| Value::from(level));
                self.write_settings(&[("window.zoomLevel", value)]);
                Task::none()
            }
            Action::ToggleStatusBar => {
                self.status_bar = !self.status_bar;
                let shown = Value::from(self.status_bar);
                self.write_settings(&[("workbench.statusBar.visible", Some(shown))]);
                Task::none()
            }
            Action::CustomizeLayout => self.open_layout_picker(0),
            Action::QuickOpen => self.open_palette(""),
            Action::OpenPreview | Action::OpenPreviewSide => {
                let mode = if action == Action::OpenPreview {
                    Preview::Only
                } else {
                    Preview::Side
                };
                let Some(path) = self
                    .workspace
                    .active()
                    .and_then(|t| t.path())
                    .map(Path::to_path_buf)
                else {
                    return Task::none();
                };
                match preview::kind(&path) {
                    Some(preview::Kind::Markdown | preview::Kind::Svg) => {
                        // The same command again closes the preview, as in VS Code.
                        if self.previews.get(&path) == Some(&mode) {
                            self.previews.remove(&path);
                        } else {
                            self.previews.insert(path, mode);
                        }
                    }
                    Some(preview::Kind::Html) => return self.perform(Action::OpenExternally),
                    _ => self.log(format!("{} has no preview.", path.display())),
                }
                Task::none()
            }
            Action::OpenExternally => match self.workspace.active().and_then(|t| t.path()) {
                Some(path) => {
                    let path = path.to_path_buf();
                    if self.workspace.active().is_some_and(|t| t.is_dirty()) {
                        self.log("Save the file first: the other app reads it from disk.".into());
                    }
                    self.update_inner(Message::OpenExternal(path))
                }
                None => Task::none(),
            },
            Action::FileIconTheme => blocking(
                async {
                    verdigris_extensions::installed_icon_themes(
                        &verdigris_extensions::extension_dirs(),
                    )
                },
                Message::IconThemesLoaded,
            ),
            Action::ColorTheme => blocking(
                async {
                    verdigris_extensions::installed_themes(&verdigris_extensions::extension_dirs())
                },
                Message::ThemesLoaded,
            ),
            Action::InstallVsix => {
                self.close_palette();
                let start = std::env::home_dir()
                    .map(|h| format!("{}{}", h.display(), std::path::MAIN_SEPARATOR))
                    .unwrap_or_default();
                self.vsix = Some(start);
                operation::focus(VSIX_INPUT_ID)
            }
            Action::CommandPalette => self.open_palette(">"),
            Action::GoToDefinition
            | Action::GoToTypeDefinition
            | Action::GoToImplementation
            | Action::PeekDefinition => {
                self.peek_wanted = action == Action::PeekDefinition;
                self.go_to_definition(action);
                Task::none()
            }
            Action::GoToSymbol => {
                let task = self.open_palette("@");
                self.request_symbols();
                task
            }
            Action::GoToWorkspaceSymbol => self.open_palette("#"),
            Action::Problem { forward, in_files } => {
                let (file, at) = match self.workspace.active() {
                    Some(tab) => {
                        let doc = tab.doc();
                        let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
                        let file = tab.path().map_or_else(PathBuf::new, Path::to_path_buf);
                        (file, doc.buffer().line_col(head))
                    }
                    None => (PathBuf::new(), LineCol { line: 0, col: 0 }),
                };
                let found = next_problem(&self.diagnostics, &file, at, forward, in_files)
                    .map(|(p, d)| (p.to_path_buf(), d.clone()));
                let Some((path, d)) = found else {
                    self.message = "No problems".into();
                    return Task::none();
                };
                let opened =
                    self.update_inner(Message::OpenAt(path, d.range.start.line, d.range.start.col));
                let kind = match d.severity {
                    Severity::Error => "Error",
                    Severity::Warning => "Warning",
                    Severity::Information | Severity::Hint => "Info",
                };
                let source = d.source.map(|s| format!(" ({s})")).unwrap_or_default();
                self.message = format!("{kind}: {}{source}", d.message);
                opened
            }
            Action::QuickFix => {
                self.request_code_actions();
                Task::none()
            }
            Action::FindReferences | Action::FindAllReferences => {
                match self.active_client() {
                    Some((client, path, pos)) => {
                        self.references_request = Some(client.references(&path, pos));
                        self.references_to_panel = action == Action::FindAllReferences;
                    }
                    None => self.log("No language server for this file".into()),
                }
                Task::none()
            }
            Action::FormatDocument => {
                self.format_document();
                Task::none()
            }
            Action::RenameSymbol => self.open_rename(),
            Action::About => {
                self.log(format!(
                    "Verdigris {}: fast to open, light to keep open. MIT OR Apache-2.0. Icons: Codicons (CC BY 4.0). https://github.com/koropati/verdigris",
                    env!("CARGO_PKG_VERSION")
                ));
                self.show_panel(PanelTab::Output);
                Task::none()
            }
        }
    }

    /// Re-read git status in the background (after saves, stages, commits).
    // LIMIT: no file watcher, so edits made outside Verdigris show after the next
    // refresh (save, view switch, or the refresh button).
    fn refresh_git(&self) -> Task<Message> {
        let root = self.root();
        blocking(
            async move { GitCli.status(&root).map_err(|e| e.to_string()) },
            Message::GitStatus,
        )
    }

    /// Pull, push, fetch or sync in the background; one at a time. Push
    /// publishes a branch that has no upstream yet.
    fn git_remote(&mut self, what: &'static str, ops: &'static [SyncOp]) -> Task<Message> {
        if let Some(busy) = self.git_busy {
            self.log(format!("git {busy} is still running"));
            return Task::none();
        }
        if self.repo.is_none() {
            self.log("This folder isn't a git repository".into());
            return Task::none();
        }
        self.git_busy = Some(what);
        let root = self.root();
        let run = move || -> std::io::Result<String> {
            let mut last = String::new();
            for &op in ops {
                last = match op {
                    SyncOp::Push => {
                        let status = GitCli.status(&root)?.unwrap_or_default();
                        verdigris_application::push(&GitCli, &root, &status)?
                    }
                    op => GitCli.sync(&root, op)?,
                };
            }
            Ok(last)
        };
        blocking(async move { run().map_err(|e| e.to_string()) }, move |r| {
            Message::GitRemoteDone(what, r)
        })
    }

    /// Stash, pop, apply or drop in the background, then refresh git status.
    fn git_stash(&mut self, what: &'static str, op: StashOp) -> Task<Message> {
        if let Some(busy) = self.git_busy {
            self.log(format!("git {busy} is still running"));
            return Task::none();
        }
        if self.repo.is_none() {
            self.log("This folder isn't a git repository".into());
            return Task::none();
        }
        self.git_busy = Some(what);
        let root = self.root();
        blocking(
            async move { GitCli.stash(&root, op).map_err(|e| e.to_string()) },
            move |r| Message::GitRemoteDone(what, r),
        )
    }

    fn git_task(
        &self,
        op: impl FnOnce(PathBuf) -> std::io::Result<()> + Send + 'static,
    ) -> Task<Message> {
        let root = self.root();
        blocking(
            async move { op(root).map_err(|e| e.to_string()) },
            Message::GitDone,
        )
    }

    /// Load the Timeline when the active file changes while the Explorer is shown.
    fn sync_timeline(&mut self) -> Task<Message> {
        let visible = self.sidebar && self.view == View::Explorer;
        let active = self
            .workspace
            .active()
            .and_then(|t| t.path())
            .map(Path::to_path_buf);
        if !visible || active == self.timeline_for || self.repo.is_none() {
            return Task::none();
        }
        self.timeline_for = active.clone();
        self.timeline.clear();
        let Some(file) = active else {
            return Task::none();
        };
        let root = self.root();
        self.timeline_loading = true;
        blocking(
            async move {
                let result = GitCli.history(&root, &file, 50).map_err(|e| e.to_string());
                (file, result)
            },
            |(file, result)| Message::TimelineLoaded(file, result),
        )
    }

    /// `verdigris.ai.*` from settings.json (defaults: Claude, ANTHROPIC_API_KEY).
    fn ai_config(&self) -> verdigris_ai::AiConfig {
        if let Some((config, _)) = &self.config.ai {
            return config.clone();
        }
        if self.config.settings.is_none() {
            return verdigris_ai::AiConfig::default();
        }
        // settings.json as last read: it is reloaded whenever it changes.
        let get = |k: &str| {
            self.user_settings
                .get(k)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        verdigris_ai::AiConfig {
            provider: get("verdigris.ai.provider"),
            model: get("verdigris.ai.model"),
            base_url: get("verdigris.ai.baseUrl"),
            api_key_env: get("verdigris.ai.apiKeyEnv"),
            effort: get("verdigris.ai.effort"),
        }
    }

    /// The active file's path relative to the workspace, if it has one.
    fn active_file_name(&self) -> Option<String> {
        let path = self.workspace.active()?.path()?;
        let root = self.explorer.root();
        Some(
            path.strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string(),
        )
    }

    fn chat_system_prompt(&self) -> String {
        let folder = self
            .explorer
            .root()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut ctx = verdigris_application::CodeContext {
            workspace: &folder,
            ..Default::default()
        };
        let (name, text, selection);
        if !self.chat.without_file
            && let Some(tab) = self.workspace.active()
        {
            let doc = tab.doc();
            name = self.active_file_name().unwrap_or_else(|| tab.title());
            text = doc.buffer().to_string();
            selection = doc
                .selections()
                .as_slice()
                .iter()
                .find(|s| !s.is_empty())
                .and_then(|s| doc.buffer().slice(s.start()..s.end()).ok());
            let head = doc.selections().as_slice().first().map_or(0, |s| s.head);
            ctx.file = Some(&name);
            ctx.language = language(tab.path());
            ctx.text = Some(&text);
            ctx.cursor_line = doc.buffer().line_col(head).line;
            ctx.selection = selection.as_deref();
            return verdigris_application::system_prompt(&ctx);
        }
        verdigris_application::system_prompt(&ctx)
    }

    /// Sends the typed question; the answer streams in from a worker thread.
    fn send_chat(&mut self) -> Task<Message> {
        let question = self.chat.input.trim().to_string();
        if question.is_empty() || self.chat.streaming.is_some() {
            return Task::none();
        }
        let env = |var: &str| match &self.config.ai {
            Some((_, vars)) => vars.get(var).cloned(),
            None => std::env::var(var).ok(),
        };
        let provider = match verdigris_ai::provider(&self.ai_config(), &env) {
            Ok(p) => p,
            Err(e) => {
                self.chat.notice = Some(e.to_string());
                return Task::none();
            }
        };
        let system = self.chat_system_prompt();
        self.chat.input.clear();
        self.chat.notice = None;
        self.chat.label = provider.label();
        self.chat.messages.push(ChatMessage {
            role: Role::User,
            text: question,
        });
        let history = self.chat.messages.clone();
        self.chat.messages.push(ChatMessage {
            role: Role::Assistant,
            text: String::new(),
        });
        self.chat.request += 1;
        let id = self.chat.request;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.chat.streaming = Some((id, cancel.clone()));
        let (tx, rx) = iced::futures::channel::mpsc::unbounded();
        let spawned = std::thread::Builder::new()
            .name("ai-chat".into())
            .spawn(move || {
                let text_tx = tx.clone();
                let result = provider.chat(&system, &history, &mut |piece| {
                    !cancel.load(std::sync::atomic::Ordering::Relaxed)
                        && text_tx
                            .unbounded_send(ChatStream::Text(piece.to_string()))
                            .is_ok()
                });
                let _ = tx.unbounded_send(ChatStream::Done(result.map_err(|e| e.to_string())));
            });
        if let Err(e) = spawned {
            self.on_chat_stream(id, ChatStream::Done(Err(e.to_string())));
            return Task::none();
        }
        Task::run(rx, move |event| Message::ChatStream(id, event))
    }

    fn on_chat_stream(&mut self, id: u64, event: ChatStream) {
        if self
            .chat
            .streaming
            .as_ref()
            .is_none_or(|(current, _)| *current != id)
        {
            return; // stopped, or a newer question replaced it
        }
        match event {
            ChatStream::Text(piece) => {
                if let Some(answer) = self.chat.messages.last_mut() {
                    answer.text.push_str(&piece);
                }
            }
            ChatStream::Done(result) => {
                self.chat.streaming = None;
                self.chat.notice = match result {
                    Ok(verdigris_application::Finish::Complete) => None,
                    Ok(verdigris_application::Finish::Cancelled) => Some("Stopped.".into()),
                    Ok(verdigris_application::Finish::Truncated) => {
                        Some("The answer was cut off at the output limit.".into())
                    }
                    Ok(verdigris_application::Finish::Refused) => {
                        Some("The model declined to answer this.".into())
                    }
                    Err(e) => {
                        // Nothing came back: take the question back into the input to retry.
                        if self.chat.messages.last().is_some_and(|m| m.text.is_empty()) {
                            self.chat.messages.pop();
                            if let Some(question) = self.chat.messages.pop()
                                && self.chat.input.is_empty()
                            {
                                self.chat.input = question.text;
                            }
                        }
                        Some(e)
                    }
                };
            }
        }
    }

    fn chat_view(&self) -> Element<'_, Message> {
        let file = self.active_file_name();
        chat_view::view(
            chat_view::ChatState {
                messages: &self.chat.messages,
                input: &self.chat.input,
                streaming: self.chat.streaming.is_some(),
                label: if self.chat.label.is_empty() {
                    "Assistant"
                } else {
                    &self.chat.label
                },
                notice: self.chat.notice.as_deref(),
                context: file.map(|f| (f, !self.chat.without_file)),
            },
            chat_view::ChatEvents {
                input: Message::ChatInput,
                send: Message::ChatSend,
                stop: Message::ChatStop,
                new_chat: Message::ChatNew,
                toggle_context: Message::ChatToggleContext,
            },
        )
    }

    fn search_extensions(&mut self) -> Task<Message> {
        self.ext_search_id += 1;
        let id = self.ext_search_id;
        self.market.searching = true;
        self.market.notice = None;
        let query = self.market.query.clone();
        blocking(
            async move {
                verdigris_extensions::search_extensions(verdigris_extensions::OPEN_VSX, &query)
                    .map_err(|e| e.to_string())
            },
            move |result| Message::ExtResults(id, result),
        )
    }

    fn load_installed(&self) -> Task<Message> {
        let Some(dir) = verdigris_extensions::extensions_dir() else {
            return Task::none();
        };
        blocking(
            async move { verdigris_extensions::installed_extensions(&dir) },
            Message::ExtList,
        )
    }

    /// The pane's terminal: for the panel, the one shown.
    fn pane_mut(&mut self, pane: Pane) -> &mut TermPane {
        match pane {
            Pane::PanelSplit if self.panel_split.is_some_and(|i| i < self.panel_terms.len()) => {
                let i = self.panel_split.unwrap_or_default();
                &mut self.panel_terms[i]
            }
            Pane::Panel | Pane::PanelSplit => {
                if self.panel_terms.is_empty() {
                    self.panel_terms.push(TermPane::default());
                }
                let i = self.panel_active.min(self.panel_terms.len() - 1);
                &mut self.panel_terms[i]
            }
            Pane::Claude => &mut self.claude_term,
        }
    }

    fn pane(&self, pane: Pane) -> Option<&TermPane> {
        match pane {
            Pane::PanelSplit => self.panel_terms.get(self.panel_split?),
            Pane::Panel => self
                .panel_terms
                .get(self.panel_active)
                .or(self.panel_terms.last()),
            Pane::Claude => Some(&self.claude_term),
        }
    }

    fn pane_term(&self, pane: Pane) -> Option<&Terminal> {
        self.pane(pane)?.term.as_ref()
    }

    /// The terminal that spawn `id` started, wherever it is.
    fn pane_by_id(&mut self, pane: Pane, id: u64) -> Option<&mut TermPane> {
        match pane {
            Pane::Panel | Pane::PanelSplit => self.panel_terms.iter_mut().find(|t| t.id == id),
            Pane::Claude => Some(&mut self.claude_term).filter(|t| t.id == id),
        }
    }

    /// The shell's name for the terminal list ("bash", "zsh", "cmd").
    fn shell_name(&self) -> String {
        let shell = self.config.shell.clone().or_else(|| {
            std::env::var_os(if cfg!(windows) { "COMSPEC" } else { "SHELL" }).map(Into::into)
        });
        shell
            .as_deref()
            .and_then(Path::file_stem)
            .map_or_else(|| "terminal".into(), |n| n.to_string_lossy().into_owned())
    }

    /// The terminal that takes the keys now, if it has focus and is visible.
    fn focused_pane(&self) -> Option<Pane> {
        if self.palette.is_some() {
            return None;
        }
        match self.focus_pane? {
            Pane::Panel if self.panel && self.panel_tab == PanelTab::Terminal => Some(Pane::Panel),
            Pane::PanelSplit
                if self.panel
                    && self.panel_tab == PanelTab::Terminal
                    && self.panel_split.is_some() =>
            {
                Some(Pane::PanelSplit)
            }
            Pane::Claude
                if self.secondary
                    && self.secondary_view == Secondary::Claude
                    && self.claude.terminal =>
            {
                Some(Pane::Claude)
            }
            _ => None,
        }
    }

    /// The Claude Code CLI (`claude` on PATH, `claude.cmd` from npm on Windows).
    fn claude_program(&self) -> Option<PathBuf> {
        match &self.config.claude {
            Some(program) => program.clone(),
            None => verdigris_terminal::find_program("claude", std::env::var_os("PATH").as_deref()),
        }
    }

    /// Starts the pane's program unless it is running (spawned lazily: no
    /// process exists until the terminal is first shown). The panel runs the
    /// user's shell; Claude Code runs the `claude` CLI in the workspace.
    fn ensure_terminal(&mut self, pane: Pane) -> Task<Message> {
        if self.pane_term(pane).is_some_and(|t| !t.exited()) {
            return Task::none();
        }
        let program = match pane {
            Pane::Panel | Pane::PanelSplit => self.config.shell.clone(),
            Pane::Claude => match self.claude_program() {
                Some(claude) => {
                    self.claude_missing = false;
                    Some(claude)
                }
                None => {
                    self.claude_missing = true;
                    return Task::none();
                }
            },
        };
        let root = self.root();
        self.term_spawns += 1;
        let id = self.term_spawns;
        let tp = self.pane_mut(pane);
        tp.id = id;
        let (rows, cols) = tp.grid;
        let (tx, rx) = iced::futures::channel::mpsc::unbounded();
        match Terminal::spawn(program.as_deref(), &root, rows, cols, move |event| {
            tx.unbounded_send(event).is_ok()
        }) {
            Ok(term) => {
                self.pane_mut(pane).term = Some(term);
                Task::run(rx, move |event| Message::TerminalEvent(pane, id, event))
            }
            Err(e) => {
                self.pane_mut(pane).term = None;
                self.log(e.to_string());
                Task::none()
            }
        }
    }

    /// A key press while a terminal has focus. Workbench shortcuts VS Code
    /// keeps from the shell (its commandsToSkipShell) still work.
    fn terminal_key(
        &mut self,
        pane: Pane,
        key: &Key,
        m: Modifiers,
        text: Option<&str>,
    ) -> Task<Message> {
        // macOS: Cmd+\ splits the terminal it is pressed in, as in VS Code.
        let action = shortcut_action(key, m).map(|a| match a {
            Action::SplitRight if cfg!(target_os = "macos") => Action::SplitTerminal,
            a => a,
        });
        if let Some(action) = action
            && matches!(
                action,
                Action::QuickOpen
                    | Action::CommandPalette
                    | Action::ToggleSidebar
                    | Action::ToggleSecondarySidebar
                    | Action::TogglePanel
                    | Action::ToggleTerminal
                    | Action::ShowExplorer
                    | Action::ShowSearch
                    | Action::ShowSourceControl
                    | Action::ShowExtensions
                    | Action::ShowChat
                    | Action::NextTab
                    | Action::PrevTab
                    | Action::NewTerminal
                    | Action::SplitTerminal
                    | Action::KillTerminal
            )
        {
            return self.perform(action);
        }
        // Copy: Ctrl+Shift+C (Cmd+C on macOS), as in VS Code's terminal.
        if let Key::Character(c) = key
            && c.eq_ignore_ascii_case("c")
            && (if cfg!(target_os = "macos") {
                m.logo()
            } else {
                m.control() && m.shift()
            })
        {
            return match self.pane_term(pane).and_then(Terminal::selection_text) {
                Some(text) => iced::clipboard::write(text),
                None => Task::none(),
            };
        }
        if let Key::Character(c) = key
            && m.control()
            && m.shift()
            && c.eq_ignore_ascii_case("v")
        {
            return iced::clipboard::read().map(move |text| Message::TerminalPaste(pane, text));
        }
        let Some((key, mods)) = term_view::key(key, m, text) else {
            return Task::none();
        };
        // A program that exited comes back on the next key, as VS Code offers.
        if self.pane_term(pane).is_none_or(Terminal::exited) {
            return self.ensure_terminal(pane);
        }
        let Some(term) = &mut self.pane_mut(pane).term else {
            return Task::none();
        };
        let Some(bytes) = verdigris_terminal::key_bytes(&key, mods, term.application_cursor())
        else {
            return Task::none();
        };
        if let Err(e) = term.write(&bytes) {
            self.log(e.to_string());
        }
        Task::none()
    }

    fn claude_home(&self) -> Option<PathBuf> {
        self.config.claude_home.clone().or_else(std::env::home_dir)
    }

    /// Stops the CLI; its late events are dropped. The session id stays, so
    /// the next message resumes it.
    fn end_claude_process(&mut self) {
        self.claude_session = None;
        self.claude_run += 1;
        self.claude.busy = false;
        self.claude.pending.clear();
    }

    /// The editor context sent with a prompt, as the VS Code extension sends
    /// it (`<ide_opened_file>`, `<ide_selection>`), and the file's short name.
    fn claude_context(&self) -> (Vec<String>, Option<String>) {
        if self.claude.without_file {
            return (Vec::new(), None);
        }
        let Some(tab) = self.workspace.active() else {
            return (Vec::new(), None);
        };
        let Some(path) = tab.path() else {
            return (Vec::new(), None);
        };
        let mut blocks = vec![format!(
            "<ide_opened_file>The user opened the file {} in the IDE. This may or may not be \
             related to the current task.</ide_opened_file>",
            path.display()
        )];
        let doc = tab.doc();
        if let Some(sel) = doc.selections().as_slice().iter().find(|s| !s.is_empty())
            && let Ok(selected) = doc.buffer().slice(sel.start()..sel.end())
        {
            let (a, b) = (
                doc.buffer().line_col(sel.start()).line + 1,
                doc.buffer().line_col(sel.end()).line + 1,
            );
            blocks.push(format!(
                "<ide_selection>The user selected the lines {a} to {b} from {}:\n{selected}\n\n\
                 This may or may not be related to the current task.</ide_selection>",
                path.display()
            ));
        }
        (blocks, self.active_file_name())
    }

    /// Sends the typed prompt, starting the CLI (resuming the session) if needed.
    fn send_to_claude(&mut self) -> Task<Message> {
        let prompt = self.claude.input.trim().to_string();
        if prompt.is_empty() || self.claude.busy {
            return Task::none();
        }
        let Some(program) = self.claude_program() else {
            self.claude_missing = true;
            return Task::none();
        };
        let mut task = Task::none();
        if self.claude_session.is_none() {
            self.claude_run += 1;
            let run = self.claude_run;
            let (tx, rx) = iced::futures::channel::mpsc::unbounded();
            let options = verdigris_ai::claude_code::Options {
                model: self.claude.model_choice.clone(),
                mode: self.claude.mode,
                resume: self.claude.session_id.clone(),
            };
            match verdigris_ai::claude_code::Session::start(
                &program,
                &self.root(),
                &options,
                move |e| tx.unbounded_send(e).is_ok(),
            ) {
                Ok(session) => {
                    self.claude_session = Some(session);
                    task = Task::run(rx, move |e| Message::ClaudeEvent(run, e));
                }
                Err(e) => {
                    self.claude.notice = Some(format!("Couldn't start Claude Code: {e}"));
                    return Task::none();
                }
            }
        }
        let (context, file) = self.claude_context();
        let sent = self
            .claude_session
            .as_mut()
            .map(|s| s.send(&context, &prompt));
        match sent {
            Some(Ok(())) => {
                self.claude.input.clear();
                self.claude.sent(prompt, file);
            }
            Some(Err(e)) => {
                self.end_claude_process();
                self.claude.notice = Some(format!("Claude Code didn't take the message: {e}"));
            }
            None => {}
        }
        task
    }

    fn open_claude_history(
        &mut self,
        sessions: Vec<verdigris_ai::claude_code::SessionSummary>,
    ) -> Task<Message> {
        if sessions.is_empty() {
            self.claude.notice = Some("No earlier Claude Code sessions in this folder.".into());
            return Task::none();
        }
        let now = std::time::SystemTime::now();
        let choices = sessions
            .iter()
            .map(|s| {
                let ago = now.duration_since(s.modified).map_or(0, |d| d.as_secs());
                (s.title.clone(), relative_age(ago))
            })
            .collect();
        self.close_palette();
        self.quick_pick = Some(QuickPick::ClaudeHistory(sessions));
        self.palette = Some(Palette::pick("Resume a Claude Code session", choices, 0));
        operation::focus(palette::INPUT_ID)
    }

    /// Customize Layout: toggles shown as a quick pick that stays open, like VS Code's.
    fn open_layout_picker(&mut self, selected: usize) -> Task<Message> {
        let check = |on: bool, label: &str| format!("{} {label}", if on { "✓" } else { "  " });
        let choices = vec![
            (check(self.sidebar, "Primary Side Bar"), shortcut_label("B")),
            (
                check(self.secondary, "Secondary Side Bar"),
                shortcut_label("Ctrl+Alt+B"),
            ),
            (check(self.panel, "Panel"), shortcut_label("J")),
            (check(self.status_bar, "Status Bar"), String::new()),
            (
                format!(
                    "   Primary Side Bar Position: {}",
                    if self.sidebar_right { "Right" } else { "Left" }
                ),
                format!(
                    "move to the {}",
                    if self.sidebar_right { "left" } else { "right" }
                ),
            ),
        ];
        self.menu = None;
        self.close_palette();
        self.quick_pick = Some(QuickPick::Layout);
        self.palette = Some(Palette::pick("Customize Layout", choices, selected));
        operation::focus(palette::INPUT_ID)
    }

    fn show_panel(&mut self, tab: PanelTab) {
        self.panel = true;
        self.panel_tab = tab;
    }

    /// Keep language servers in step with the open tabs: start a file's server
    /// on first need, then send opens, changes (by document version) and closes.
    fn sync_language(&mut self) -> Task<Message> {
        let root = self.root();
        let mut tasks = Vec::new();
        let mut logs = Vec::new();
        for tab in self.workspace.tabs() {
            let Some(path) = tab.path() else { continue };
            let version = tab.doc().version();
            if self
                .lsp_synced
                .get(path)
                .is_some_and(|(_, v)| *v == version)
            {
                continue;
            }
            let Some(spec) = verdigris_lsp::server_for(path) else {
                continue;
            };
            if self.lsp_failed.contains(spec.name) {
                continue;
            }
            if !self.lsp.contains_key(spec.name) {
                let (tx, rx) = iced::futures::channel::mpsc::unbounded();
                let started = LspClient::start(&spec, &root, move |event| {
                    let _ = tx.unbounded_send(event);
                });
                match started {
                    Ok(client) => {
                        self.lsp.insert(spec.name, client);
                        let name = spec.name;
                        tasks.push(Task::run(rx, move |event| Message::Lsp(name, event)));
                        logs.push(format!("Started {}", spec.program));
                    }
                    Err(e) => {
                        self.lsp_failed.insert(spec.name);
                        logs.push(format!(
                            "{}: {e}. Install it to get diagnostics and Go to Definition for this language.",
                            spec.program
                        ));
                        continue;
                    }
                }
            }
            let Some(client) = self.lsp.get_mut(spec.name) else {
                continue;
            };
            let text = tab.doc().buffer().to_string();
            if self.lsp_synced.contains_key(path) {
                client.did_change(path, version, text);
            } else {
                client.did_open(path, version, text);
            }
            self.lsp_synced
                .insert(path.to_path_buf(), (spec.name, version));
        }
        let tabs = self.workspace.tabs();
        let closed: Vec<PathBuf> = self
            .lsp_synced
            .keys()
            .filter(|p| !tabs.iter().any(|t| t.path() == Some(p.as_path())))
            .cloned()
            .collect();
        for path in closed {
            if let Some((name, _)) = self.lsp_synced.remove(&path)
                && let Some(client) = self.lsp.get_mut(name)
            {
                client.did_close(&path);
            }
        }
        for line in logs {
            self.log(line);
        }
        Task::batch(tasks)
    }

    fn on_language_event(&mut self, server: &'static str, event: LanguageEvent) -> Task<Message> {
        match event {
            LanguageEvent::Diagnostics(path, items) => {
                if items.is_empty() {
                    self.diagnostics.remove(&path);
                } else {
                    self.diagnostics.insert(path, items);
                }
            }
            LanguageEvent::Definition(id, locations) => {
                if self.definition_request != Some(id) {
                    return Task::none();
                }
                self.definition_request = None;
                if std::mem::take(&mut self.peek_wanted)
                    && let Some(l) = locations.first()
                {
                    self.peek = self.peek_at(l.clone());
                    return Task::none();
                }
                match locations.into_iter().next() {
                    Some(l) => {
                        return self.update_inner(Message::OpenAt(l.path, l.pos.line, l.pos.col));
                    }
                    // rust-analyzer answers empty until the project is loaded.
                    None => self.log(format!("{server}: no definition found")),
                }
            }
            LanguageEvent::References(id, found) => {
                if self.references_request != Some(id) {
                    return Task::none();
                }
                self.references_request = None;
                if std::mem::take(&mut self.references_to_panel) {
                    let lines = self.reference_lines(&found);
                    self.reference_list = found.into_iter().zip(lines).collect();
                    self.show_panel(PanelTab::References);
                    return Task::none();
                }
                return self.show_references(server, found);
            }
            LanguageEvent::Symbols(id, symbols) => {
                if let Some((request, path, version)) = self.outline_request.take() {
                    if request == id {
                        self.outline = Some((path, version, symbols));
                        return Task::none();
                    }
                    self.outline_request = Some((request, path, version));
                }
                if self.symbols_request != Some(id) {
                    return Task::none();
                }
                self.symbols_request = None;
                if let Some(palette) = self.palette.as_mut().filter(|p| p.is_symbols()) {
                    palette.symbols = Some(symbols);
                }
            }
            LanguageEvent::SelectionRanges(id, ranges) => {
                let Some((request, version, before)) = self.expand_request.take() else {
                    return Task::none();
                };
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                // Only for the text and selections it was asked about.
                if request != id
                    || tab.doc().version() != version
                    || self.selection_ranges() != before
                {
                    return Task::none();
                }
                let b = tab.doc().buffer();
                let lines = b.len_lines();
                let offset = |lc: LineCol| {
                    if lc.line >= lines {
                        b.len_chars()
                    } else {
                        b.char_at(lc)
                    }
                };
                let nodes = ranges
                    .into_iter()
                    .map(|r| offset(r.start)..offset(r.end))
                    .collect();
                return self.expand(nodes);
            }
            LanguageEvent::FoldingRanges(id, ranges) => {
                let Some((request, path, version)) = self.folding_request.take() else {
                    return Task::none();
                };
                if request != id {
                    self.folding_request = Some((request, path, version));
                    return Task::none();
                }
                // For the tab still shown; another one asks again when shown.
                if let Some(tab) = self.workspace.active_mut()
                    && tab.path() == Some(path.as_path())
                {
                    let regions = (!ranges.is_empty()).then_some(ranges);
                    let _ = execute(tab.doc_mut(), Command::SetFoldRegions(regions));
                    self.folding = Some((path, version));
                }
            }
            LanguageEvent::CodeActions(id, actions) => {
                if self.code_actions_request != Some(id) {
                    return Task::none();
                }
                self.code_actions_request = None;
                if actions.is_empty() {
                    self.message = "No code actions available".into();
                    return Task::none();
                }
                let choices = actions
                    .iter()
                    .map(|a| (a.title.clone(), a.kind.clone().unwrap_or_default()))
                    .collect();
                self.close_palette();
                self.quick_pick = Some(QuickPick::CodeActions(actions));
                self.palette = Some(Palette::pick("Quick Fix", choices, 0));
                return operation::focus(palette::INPUT_ID);
            }
            LanguageEvent::WorkspaceSymbols(id, found) => {
                if self.workspace_symbols_request != Some(id) {
                    return Task::none();
                }
                self.workspace_symbols_request = None;
                if let Some(palette) = self
                    .palette
                    .as_mut()
                    .filter(|p| p.workspace_query().is_some())
                {
                    palette.workspace_symbols = Some(found);
                }
            }
            LanguageEvent::Completion(id, list) => {
                if let Some(c) = &mut self.completion
                    && c.request == id
                {
                    c.items = list.items;
                    c.incomplete = list.incomplete;
                    c.loaded = true;
                    c.typed = None; // rank again
                    self.sync_completion();
                }
            }
            LanguageEvent::Hover(id, text) => {
                if self.hover.as_ref().is_some_and(|h| h.request == id) {
                    match text {
                        Some(text) => {
                            if let Some(h) = &mut self.hover {
                                h.text = Some(text);
                            }
                        }
                        None => self.hover = None,
                    }
                }
            }
            LanguageEvent::Signature(id, help) => {
                if let Some(sig) = &mut self.signature
                    && sig.request == id
                {
                    match help {
                        Some(help) => sig.help = Some(help),
                        None => self.signature = None,
                    }
                }
            }
            LanguageEvent::Edits(id, files) => {
                self.apply_server_edits(id, files);
                return self.save_after_format(id);
            }
            LanguageEvent::Failed(id, why) => {
                let ours = self.format_request.as_ref().is_some_and(|f| f.0 == id)
                    || self.rename.as_ref().is_some_and(|r| r.request == Some(id));
                if ours {
                    self.format_request = None;
                    self.rename = None;
                    self.message = why.clone();
                    self.log(format!("{server}: {why}"));
                }
                return self.save_after_format(id);
            }
            LanguageEvent::Log(line) => self.log(format!("{server}: {line}")),
            LanguageEvent::Exited(why) => {
                self.lsp.remove(server);
                self.lsp_failed.insert(server);
                self.lsp_synced.retain(|_, (s, _)| *s != server);
                // Its answers won't come: ask the next server.
                self.outline_request = None;
                self.expand_request = None;
                self.folding_request = None;
                self.log(format!("{server} stopped: {why}"));
            }
        }
        Task::none()
    }

    /// The server for the active document, with its path and the primary cursor.
    fn active_client(&mut self) -> Option<(&mut LspClient, PathBuf, LineCol)> {
        let tab = self.workspace.active()?;
        let path = tab.path()?.to_path_buf();
        let doc = tab.doc();
        let pos = doc
            .buffer()
            .line_col(doc.selections().as_slice().last()?.head);
        let (name, _) = self.lsp_synced.get(&path)?;
        Some((self.lsp.get_mut(name)?, path, pos))
    }

    /// Typing a word char or `.`/`::` opens completions, or asks again when
    /// the list was incomplete or the char starts a member access; other chars close it.
    fn after_typing(&mut self, typed: &str) {
        match typed {
            "(" | "," => self.signature_wanted = true,
            ")" => self.signature = None,
            _ => {}
        }
        let Some(tab) = self.workspace.active() else {
            return;
        };
        if !triggers_completion(tab.doc(), typed) {
            self.completion = None;
            return;
        }
        let word = typed.chars().all(|c| c.is_alphanumeric() || c == '_');
        self.completion_wanted |= match &self.completion {
            None => true,
            Some(c) => !word || c.incomplete,
        };
    }

    /// Send a wanted completion request (after `sync_language`, so the server
    /// has the edit) and re-rank the open list against what is typed now.
    fn sync_completion(&mut self) {
        if std::mem::take(&mut self.completion_wanted)
            && let Some(tab) = self.workspace.active()
        {
            let (anchor, _) = word_before_cursor(tab.doc());
            let words = (self.prefs.word_suggestions && self.active_client().is_none())
                .then(|| {
                    let tab = self.workspace.active()?;
                    let path = tab.path().map_or_else(PathBuf::new, Path::to_path_buf);
                    Some((path, word_completions(tab.doc(), anchor)))
                })
                .flatten();
            if let Some((path, items)) = words {
                // No language server: VS Code's word-based suggestions.
                if self.completion.as_ref().is_none_or(|c| c.anchor != anchor) {
                    self.completion = Some(CompletionPopup {
                        path,
                        anchor,
                        items,
                        loaded: true,
                        ..CompletionPopup::default()
                    });
                }
            } else if let Some((client, path, pos)) = self.active_client() {
                let request = client.completion(&path, pos);
                match &mut self.completion {
                    // Keep showing the old list until the new one arrives.
                    Some(c) if c.anchor == anchor && c.path == path => c.request = request,
                    _ => {
                        self.completion = Some(CompletionPopup {
                            request,
                            path,
                            anchor,
                            ..CompletionPopup::default()
                        })
                    }
                }
            }
        }
        let Some(c) = &mut self.completion else {
            return;
        };
        let Some(tab) = self.workspace.active() else {
            self.completion = None;
            return;
        };
        let (anchor, typed) = word_before_cursor(tab.doc());
        if tab.path().unwrap_or(Path::new("")) != c.path || anchor != c.anchor {
            self.completion = None;
            return;
        }
        if c.typed.as_deref() != Some(typed.as_str()) {
            c.shown = rank_completions(&c.items, &typed);
            c.selected = 0;
            c.typed = Some(typed);
        }
        if c.loaded && c.shown.is_empty() {
            self.completion = None;
        }
    }

    /// Keys the completion list takes while it shows: arrows, Enter/Tab, Ctrl+Space.
    fn completion_key(&mut self, key: &Key, m: Modifiers) -> Option<Task<Message>> {
        if matches!(key, Key::Named(Named::Space)) && m.control() {
            // Ctrl+Shift+Space: parameter hints; Ctrl+Space: suggestions.
            if m.shift() {
                self.signature_wanted = true;
            } else {
                self.completion_wanted = true;
            }
            return Some(Task::none());
        }
        let c = self.completion.as_mut().filter(|c| !c.shown.is_empty())?;
        let last = c.shown.len() - 1;
        match key {
            Key::Named(Named::ArrowDown) => {
                c.selected = if c.selected == last {
                    0
                } else {
                    c.selected + 1
                }
            }
            Key::Named(Named::ArrowUp) => {
                c.selected = if c.selected == 0 {
                    last
                } else {
                    c.selected - 1
                }
            }
            Key::Named(Named::Enter | Named::Tab) if m.is_empty() => {
                return Some(self.accept_completion());
            }
            _ => return None,
        }
        Some(Task::none())
    }

    /// Replace the typed word (or the server's range) with the chosen item.
    // LIMIT: primary cursor only; other cursors are left as they are.
    fn accept_completion(&mut self) -> Task<Message> {
        let Some(c) = self.completion.take() else {
            return Task::none();
        };
        let Some(item) = c.shown.get(c.selected).and_then(|&i| c.items.get(i)) else {
            return Task::none();
        };
        let Some(tab) = self.workspace.active() else {
            return Task::none();
        };
        let doc = tab.doc();
        let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
        let start = item
            .replace
            .as_ref()
            .map_or(c.anchor, |r| doc.buffer().char_at(r.start))
            .min(head);
        let insert = item.insert.clone();
        Task::batch([
            self.run(Command::SetCursor(start)),
            self.run(Command::SelectTo(head)),
            self.run(Command::InsertText(insert)),
        ])
    }

    /// The pointer rested over the text: ask the server what is there.
    fn request_hover(&mut self, point: iced::Point) {
        self.hover = None;
        if self
            .completion
            .as_ref()
            .is_some_and(|c| !c.shown.is_empty())
        {
            return;
        }
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let doc = tab.doc();
        let rows = self.rows_for_doc(doc).count();
        let offset = editor::offset_at(doc, &self.rows_for_doc(doc), point, self.editor_options());
        let word = doc.buffer().word_range_at(offset);
        // Below the last line or past a line's end is not over any word.
        let cell = editor::cell_origin(
            doc,
            &self.rows_for_doc(doc),
            word.end,
            self.editor_options(),
        );
        if word.is_empty() || point.y >= rows as f32 * self.line_height() || point.x > cell.x {
            return;
        }
        let pos = doc.buffer().line_col(word.start);
        let start = word.start;
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path().map(Path::to_path_buf) else {
            return;
        };
        let Some(client) = self
            .lsp_synced
            .get(&path)
            .and_then(|(name, _)| self.lsp.get_mut(name))
        else {
            return;
        };
        self.hover = Some(HoverPopup {
            request: client.hover(&path, pos),
            at: start,
            text: None,
        });
    }

    /// Ask for signature help (after `sync_language`, so the server has the edit).
    fn sync_signature(&mut self) {
        if !std::mem::take(&mut self.signature_wanted) {
            return;
        }
        let Some(at) = self
            .workspace
            .active()
            .and_then(|t| t.doc().selections().as_slice().last())
            .map(|s| s.head)
        else {
            return;
        };
        if let Some((client, path, pos)) = self.active_client() {
            let request = client.signature_help(&path, pos);
            // Keep the old card until the answer replaces or closes it.
            let help = self.signature.take().and_then(|s| s.help);
            self.signature = Some(SignaturePopup { request, at, help });
        }
    }

    fn format_document(&mut self) {
        let Some(version) = self.workspace.active().map(|t| t.doc().version()) else {
            return;
        };
        let (spaces, tab_size) = self.indent();
        match self.active_client() {
            Some((client, path, _)) => {
                let request = client.format(&path, tab_size, spaces);
                self.format_request = Some((request, path, version));
            }
            None => self.log("No language server for this file".into()),
        }
    }

    /// F2: a box under the symbol, prefilled with its name.
    fn open_rename(&mut self) -> Task<Message> {
        let Some(tab) = self.workspace.active() else {
            return Task::none();
        };
        let doc = tab.doc();
        let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
        let word = doc.buffer().word_range_at(head);
        if word.is_empty() || tab.path().is_none() {
            return Task::none();
        }
        let text = doc.buffer().slice(word.clone()).unwrap_or_default();
        self.completion = None;
        self.rename = Some(RenameBox {
            at: word.start,
            text,
            request: None,
        });
        Task::batch([
            operation::focus(RENAME_INPUT_ID),
            operation::select_all(RENAME_INPUT_ID),
        ])
    }

    fn submit_rename(&mut self) {
        let Some(r) = &self.rename else { return };
        let (at, name) = (r.at, r.text.trim().to_string());
        if name.is_empty() {
            self.rename = None;
            return;
        }
        let Some(pos) = self
            .workspace
            .active()
            .map(|t| t.doc().buffer().line_col(at))
        else {
            return;
        };
        let request = match self.active_client() {
            Some((client, path, _)) => client.rename(&path, pos, &name),
            None => {
                self.rename = None;
                self.log("No language server for this file".into());
                return;
            }
        };
        if let Some(r) = &mut self.rename {
            r.request = Some(request);
        }
    }

    /// Formatting edits go to the document they were asked for (if it is
    /// unchanged); rename edits go to every file, opening the closed ones as
    /// unsaved tabs so each change can be reviewed and undone.
    fn apply_server_edits(&mut self, id: u64, files: Vec<(PathBuf, Vec<TextEdit>)>) {
        if let Some((request, path, version)) = self.format_request.clone()
            && request == id
        {
            self.format_request = None;
            let Some(tab) = self.workspace.active_mut() else {
                return;
            };
            if tab.path() != Some(path.as_path()) || tab.doc().version() != version {
                self.log("The document changed while formatting; format again".into());
                return;
            }
            let edits = files.into_iter().flat_map(|(_, e)| e).collect::<Vec<_>>();
            if let Err(e) = apply_text_edits(tab.doc_mut(), &edits) {
                self.log(format!("Format: {e}"));
            }
            return;
        }
        if self.rename.as_ref().and_then(|r| r.request) != Some(id) {
            return;
        }
        self.rename = None;
        let (changed, count) = self.apply_workspace_edit(&files, "Rename");
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        self.message = format!(
            "Renamed {} in {} (unsaved)",
            plural(count, "occurrence"),
            plural(changed, "file")
        );
        self.log(self.message.clone());
    }

    /// A server's edits across files, one undo step per file, opening the
    /// files that aren't open (as unsaved tabs). The active tab stays active.
    /// Returns the files and edits applied; failures are logged under `what`.
    fn apply_workspace_edit(
        &mut self,
        files: &[(PathBuf, Vec<TextEdit>)],
        what: &str,
    ) -> (usize, usize) {
        let back = self.workspace.active_index();
        let (mut changed, mut count) = (0, 0);
        for (path, edits) in files.iter().filter(|(_, e)| !e.is_empty()) {
            let open = self
                .workspace
                .tabs()
                .iter()
                .position(|t| t.path() == Some(path.as_path()));
            match open {
                Some(i) => self.workspace.activate(i),
                None => {
                    if let Err(e) = self.workspace.open(&LocalFs, path) {
                        self.log(format!("{what}: {e}"));
                        continue;
                    }
                }
            }
            let Some(tab) = self.workspace.active_mut() else {
                continue;
            };
            match apply_text_edits(tab.doc_mut(), edits) {
                Ok(()) => {
                    changed += 1;
                    count += edits.len();
                }
                Err(e) => self.log(format!("{what} in {}: {e}", path.display())),
            }
        }
        if let Some(i) = back {
            self.workspace.activate(i);
        }
        (changed, count)
    }

    /// Ctrl+.: ask the active file's server for actions over the selection (or
    /// at the cursor), passing the problems that touch it.
    fn request_code_actions(&mut self) {
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path().map(Path::to_path_buf) else {
            return;
        };
        let doc = tab.doc();
        let Some(sel) = doc.selections().as_slice().last() else {
            return;
        };
        let range = doc.buffer().line_col(sel.start())..doc.buffer().line_col(sel.end());
        let key = |p: LineCol| (p.line, p.col);
        let problems: Vec<Diagnostic> = self
            .diagnostics
            .get(&path)
            .into_iter()
            .flatten()
            .filter(|d| {
                key(d.range.start) <= key(range.end) && key(range.start) <= key(d.range.end)
            })
            .cloned()
            .collect();
        let Some((name, _)) = self.lsp_synced.get(&path) else {
            self.message = "No code actions available".into();
            return;
        };
        if let Some(client) = self.lsp.get_mut(name) {
            self.code_actions_request = Some(client.code_actions(&path, range, &problems));
        }
    }

    /// `#` in Quick Open: ask the active file's server (else any running one)
    /// for the query; each keystroke asks again, as VS Code does.
    // LIMIT: one server answers; VS Code merges every provider's matches.
    fn request_workspace_symbols(&mut self) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        let Some(query) = palette.workspace_query().map(str::to_string) else {
            return;
        };
        palette.workspace_symbols = None;
        self.workspace_symbols_request = None;
        let active = self
            .workspace
            .active()
            .and_then(|t| t.path())
            .and_then(|p| self.lsp_synced.get(p))
            .map(|(name, _)| *name);
        let client = match active {
            Some(name) => self.lsp.get_mut(name),
            None => self.lsp.values_mut().next(),
        };
        match client.filter(|_| !query.is_empty()) {
            Some(client) => self.workspace_symbols_request = Some(client.workspace_symbols(&query)),
            None => {
                if let Some(palette) = &mut self.palette {
                    palette.workspace_symbols = Some(Vec::new());
                }
            }
        }
    }

    /// Ask the active file's server for its outline; without one, `@` shows
    /// "No symbols" instead of loading forever.
    fn request_symbols(&mut self) {
        let request = self
            .active_client()
            .map(|(client, path, _)| client.document_symbols(&path));
        self.symbols_request = request;
        if request.is_none()
            && let Some(palette) = &mut self.palette
        {
            palette.symbols = Some(Vec::new());
        }
    }

    /// One reference jumps there; more open a list of their lines, VS Code's
    /// references peek as a quick pick.
    // LIMIT: a quick pick, not VS Code's peek view or References side bar.
    fn show_references(
        &mut self,
        server: &str,
        found: Vec<verdigris_application::Location>,
    ) -> Task<Message> {
        if found.len() <= 1 {
            return match found.into_iter().next() {
                Some(l) => self.update_inner(Message::OpenAt(l.path, l.pos.line, l.pos.col)),
                None => {
                    self.log(format!("{server}: no references found"));
                    Task::none()
                }
            };
        }
        let root = self.root();
        let choices = found
            .iter()
            .zip(self.reference_lines(&found))
            .map(|(l, code)| {
                let file = l.path.strip_prefix(&root).unwrap_or(&l.path);
                (code, format!("{}:{}", file.display(), l.pos.line + 1))
            })
            .collect();
        self.close_palette();
        self.quick_pick = Some(QuickPick::References(found));
        self.palette = Some(Palette::pick("References", choices, 0));
        operation::focus(palette::INPUT_ID)
    }

    /// A Peek Definition card for `target`, under the cursor: its file's lines
    /// around it, read from the open tab or the disk.
    fn peek_at(&self, target: verdigris_application::Location) -> Option<Peek> {
        let tab = self.workspace.active()?;
        let doc = tab.doc();
        let at = doc.selections().as_slice().last()?.head;
        let open = self
            .workspace
            .tabs()
            .iter()
            .find(|t| t.path() == Some(target.path.as_path()));
        let text = match open {
            Some(t) => t.doc().buffer().to_string(),
            None => std::fs::read_to_string(&target.path).ok()?,
        };
        let first = target.pos.line.saturating_sub(2);
        let lines = text
            .lines()
            .skip(first)
            .take(PEEK_LINES)
            .map(|l| l.replace('\t', "    "))
            .collect();
        Some(Peek {
            tab: tab.id(),
            version: doc.version(),
            at,
            target,
            first,
            lines,
        })
    }

    /// The peek card: the file and line (a click opens it there) over the code.
    fn peek_view(&self, p: &Peek) -> (Element<'static, Message>, f32) {
        let c = theme::colors();
        let file = p
            .target
            .path
            .strip_prefix(self.explorer.root())
            .unwrap_or(&p.target.path);
        let title = button(
            text(format!("{}:{}", file.display(), p.target.pos.line + 1))
                .size(12)
                .color(c.accent),
        )
        .padding([2, 8])
        .on_press(Message::OpenAt(
            p.target.path.clone(),
            p.target.pos.line,
            p.target.pos.col,
        ))
        .style(|_, status| theme::flat(false, status, theme::colors().fg));
        let mut code = column![];
        for (i, line) in p.lines.iter().enumerate() {
            let target = p.first + i == p.target.pos.line;
            let row = container(editor::mono(line.clone()).color(c.fg))
                .width(Length::Fill)
                .padding([0, 8])
                .style(move |_| {
                    if target {
                        theme::filled(theme::colors().selection)
                    } else {
                        container::Style::default()
                    }
                });
            code = code.push(row);
        }
        let height = 28.0 + p.lines.len() as f32 * editor::LINE_HEIGHT + 8.0;
        let card = container(column![title, scrollable(code)])
            .width(640)
            .max_height(height)
            .padding([2, 0])
            .style(widget_card);
        (card.into(), height)
    }

    /// The code on each reference's line, trimmed. Each file read once:
    /// open documents from memory, others from disk.
    fn reference_lines(&self, found: &[verdigris_application::Location]) -> Vec<String> {
        let mut texts: HashMap<PathBuf, Vec<String>> = HashMap::new();
        found
            .iter()
            .map(|l| {
                let lines = texts.entry(l.path.clone()).or_insert_with(|| {
                    let open = self
                        .workspace
                        .tabs()
                        .iter()
                        .find(|t| t.path() == Some(&l.path));
                    let text = match open {
                        Some(tab) => tab.doc().buffer().to_string(),
                        None => std::fs::read_to_string(&l.path).unwrap_or_default(),
                    };
                    text.lines().map(str::to_string).collect()
                });
                lines.get(l.pos.line).map_or("", |s| s.trim()).to_string()
            })
            .collect()
    }

    /// The REFERENCES panel: Find All References' results by file, each a
    /// click away.
    fn references_view(&self) -> Element<'_, Message> {
        let c = theme::colors();
        if self.reference_list.is_empty() {
            return text("No references. Run Find All References (Shift+Alt+F12) on a symbol.")
                .size(12)
                .color(c.description_fg)
                .into();
        }
        let root = self.explorer.root();
        let files = {
            let mut paths: Vec<&Path> = self
                .reference_list
                .iter()
                .map(|(l, _)| l.path.as_path())
                .collect();
            paths.dedup();
            paths.len()
        };
        let mut rows = column![
            text(format!(
                "{} results in {files} files",
                self.reference_list.len()
            ))
            .size(12)
            .color(c.description_fg)
        ];
        let mut current: Option<&Path> = None;
        for (l, code) in &self.reference_list {
            if current != Some(l.path.as_path()) {
                current = Some(l.path.as_path());
                let count = self
                    .reference_list
                    .iter()
                    .filter(|(o, _)| o.path == l.path)
                    .count();
                let file = l.path.strip_prefix(root).unwrap_or(&l.path);
                rows = rows.push(
                    row![
                        text(file.display().to_string()).size(13).color(c.fg),
                        text(count.to_string()).size(12).color(c.description_fg),
                    ]
                    .spacing(8),
                );
            }
            let line = row![
                Space::new().width(16),
                text(format!("{}", l.pos.line + 1))
                    .size(12)
                    .color(c.description_fg),
                text(code.clone())
                    .size(13)
                    .color(c.fg)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            rows = rows.push(
                button(container(line).clip(true))
                    .width(Length::Fill)
                    .padding([1, 4])
                    .on_press(Message::OpenAt(l.path.clone(), l.pos.line, l.pos.col))
                    .style(|_, status| theme::flat(false, status, theme::colors().fg)),
            );
        }
        rows.spacing(2).into()
    }

    /// Go to Definition, Type Definition or Implementations at the cursor.
    fn go_to_definition(&mut self, action: Action) {
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path().map(Path::to_path_buf) else {
            return;
        };
        let doc = tab.doc();
        let pos = doc
            .selections()
            .as_slice()
            .last()
            .map_or(LineCol { line: 0, col: 0 }, |s| {
                doc.buffer().line_col(s.head)
            });
        let client = self
            .lsp_synced
            .get(&path)
            .and_then(|(name, _)| self.lsp.get_mut(name));
        match client {
            Some(client) => match action {
                Action::GoToTypeDefinition => {
                    self.definition_request = Some(client.type_definition(&path, pos));
                }
                Action::GoToImplementation => {
                    self.references_request = Some(client.implementation(&path, pos));
                    self.references_to_panel = false;
                }
                _ => self.definition_request = Some(client.definition(&path, pos)),
            },
            None => self.log("No language server for this file".into()),
        }
    }

    /// Load the active file's staged copy when it is missing or older than the
    /// last git status; the old one keeps the markers up meanwhile.
    fn sync_original(&mut self) -> Task<Message> {
        if self.repo.is_none() {
            return Task::none();
        }
        let Some(path) = self
            .workspace
            .active()
            .and_then(|t| t.path())
            .map(Path::to_path_buf)
        else {
            return Task::none();
        };
        let generation = self.git_gen;
        let fresh = self
            .originals
            .get(&path)
            .is_some_and(|(g, _)| *g == generation);
        let key = (path, generation);
        if fresh || self.original_loading.as_ref() == Some(&key) {
            return Task::none();
        }
        self.original_loading = Some(key.clone());
        blocking(
            async move {
                let result = GitCli
                    .original(&key.0, Revision::Index)
                    .map_err(|e| e.to_string());
                (key, result)
            },
            |((path, generation), result)| Message::OriginalLoaded(path, generation, result),
        )
    }

    fn show_view(&mut self, view: View) -> Task<Message> {
        // Clicking the active view's icon hides the sidebar, as in VS Code.
        if self.sidebar && self.view == view && self.menu.is_none() {
            self.sidebar = false;
            return Task::none();
        }
        self.view = view;
        self.sidebar = true;
        self.menu = None;
        match view {
            View::Search => {
                self.search_focus = true;
                operation::focus(SEARCH_INPUT_ID)
            }
            View::Explorer => Task::none(),
            View::SourceControl => self.refresh_git(),
            View::Extensions => {
                let mut tasks = vec![operation::focus(ext_view::INPUT_ID), self.load_installed()];
                if self.market.results.is_none() && !self.market.searching {
                    tasks.push(self.search_extensions());
                }
                Task::batch(tasks)
            }
        }
    }

    fn open_palette(&mut self, query: &str) -> Task<Message> {
        self.close_palette();
        self.menu = None;
        self.palette = Some(Palette::new(query, self.files.clone()));
        let focus = operation::focus(palette::INPUT_ID);
        if self.files.is_some() {
            return focus;
        }
        let root = self.root();
        let load = blocking(
            async move { workspace_files(&LocalFs, &root, MAX_FILES).map_err(|e| e.to_string()) },
            Message::FilesLoaded,
        );
        Task::batch([focus, load])
    }

    fn pick(&mut self, target: Target<Action>) -> Task<Message> {
        self.palette = None;
        match target {
            Target::Action(action) => self.perform(action),
            Target::File(path) => self.open(&path),
            Target::At(path, pos) => self.update_inner(Message::OpenAt(path, pos.line, pos.col)),
            Target::Line(line, col) => {
                if let Some(tab) = self.workspace.active_mut() {
                    let pos = tab.doc().buffer().char_at(LineCol {
                        line: line - 1,
                        col: col - 1,
                    });
                    let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                }
                self.reveal_cursor()
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::ClaudeModel)) => {
                self.quick_pick = None;
                let Some((_, alias)) = CLAUDE_MODELS.get(i) else {
                    return Task::none();
                };
                let choice = alias.map(str::to_string);
                if choice != self.claude.model_choice {
                    self.claude.model_choice = choice;
                    // The next message restarts the CLI on this model, resuming the session.
                    self.end_claude_process();
                }
                operation::focus(claude_view::INPUT_ID)
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::ClaudeHistory(_))) => {
                let Some(QuickPick::ClaudeHistory(sessions)) = self.quick_pick.take() else {
                    return Task::none();
                };
                let Some(chosen) = sessions.get(i) else {
                    return Task::none();
                };
                self.end_claude_process();
                self.claude.clear();
                let root = self.root();
                if let Some(home) = self.claude_home() {
                    for event in
                        verdigris_ai::claude_code::load_transcript(&home, &root, &chosen.id)
                    {
                        self.claude.apply(event, &root);
                    }
                }
                self.claude.session_id = Some(chosen.id.clone());
                self.claude.title = Some(chosen.title.clone());
                operation::focus(claude_view::INPUT_ID)
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Branches(_))) => {
                let Some(QuickPick::Branches(branches)) = self.quick_pick.take() else {
                    return Task::none();
                };
                match i.checked_sub(1).and_then(|i| branches.into_iter().nth(i)) {
                    None => self.perform(Action::GitCreateBranch),
                    Some(branch) => self.git_task(move |root| GitCli.checkout(&root, &branch)),
                }
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Indentation)) => {
                self.quick_pick = None;
                let Some(id) = self.workspace.active().map(|t| t.id()) else {
                    return Task::none();
                };
                let (spaces, size) = self.indent();
                match INDENT_CHOICES.get(i).map(|c| c.1) {
                    Some(IndentChoice::Use { spaces }) => {
                        self.indents.insert(id, (spaces, size));
                    }
                    Some(IndentChoice::Size(size)) => {
                        self.indents.insert(id, (spaces, size));
                    }
                    Some(IndentChoice::Convert { spaces }) => {
                        self.indents.insert(id, (spaces, size));
                        return self.run(Command::ConvertIndentation { spaces, tab: size });
                    }
                    None => {}
                }
                Task::none()
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::LineEnding)) => {
                self.quick_pick = None;
                let ending = if i == 1 {
                    LineEnding::CrLf
                } else {
                    LineEnding::Lf
                };
                self.run(Command::SetLineEnding(ending))
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Stashes(..))) => {
                let Some(QuickPick::Stashes(pick, stashes)) = self.quick_pick.take() else {
                    return Task::none();
                };
                match stashes.get(i) {
                    Some(s) => self.git_stash(pick.verb(), pick.op(s.index)),
                    None => Task::none(),
                }
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Symbols(_))) => {
                let Some(QuickPick::Symbols(places)) = self.quick_pick.take() else {
                    return Task::none();
                };
                match places.get(i) {
                    Some(&(line, col)) => {
                        self.update_inner(Message::PalettePick(Target::Line(line + 1, col + 1)))
                    }
                    None => Task::none(),
                }
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Recent(_))) => {
                let Some(QuickPick::Recent(folders)) = self.quick_pick.take() else {
                    return Task::none();
                };
                match folders.get(i) {
                    Some(folder) => self.replace_window(&folder.clone()),
                    None => Task::none(),
                }
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::CodeActions(_))) => {
                let Some(QuickPick::CodeActions(actions)) = self.quick_pick.take() else {
                    return Task::none();
                };
                if let Some(action) = actions.into_iter().nth(i) {
                    let (_, count) = self.apply_workspace_edit(&action.edits, "Quick Fix");
                    if count > 0 {
                        self.message = action.title;
                    }
                }
                self.scroll_to_cursor()
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::References(_))) => {
                let Some(QuickPick::References(found)) = self.quick_pick.take() else {
                    return Task::none();
                };
                match found.into_iter().nth(i) {
                    Some(l) => self.update_inner(Message::OpenAt(l.path, l.pos.line, l.pos.col)),
                    None => Task::none(),
                }
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::Layout)) => {
                self.quick_pick = None;
                let toggle = match i {
                    0 => Action::ToggleSidebar,
                    1 => Action::ToggleSecondarySidebar,
                    2 => Action::TogglePanel,
                    3 => Action::ToggleStatusBar,
                    _ => Action::ToggleSidebarPosition,
                };
                let task = self.perform(toggle);
                Task::batch([task, self.open_layout_picker(i)])
            }
            Target::Choice(i) if matches!(self.quick_pick, Some(QuickPick::IconTheme(_))) => {
                self.quick_pick = None;
                let entry = self.icon_choice(i);
                let current = self.icon_theme.as_ref().map(|(e, _)| &e.id);
                if entry.as_ref().map(|e| &e.id) == current && self.icon_loading.is_none() {
                    return self.save_icon_theme();
                }
                self.load_icon_theme(entry, true)
            }
            Target::Choice(i) => {
                self.quick_pick = None;
                let Some(entry) = self.themes.get(i).cloned() else {
                    return Task::none();
                };
                if entry != self.theme
                    && let Err(e) = self.apply_theme(entry)
                {
                    self.log(e);
                    return Task::none();
                }
                self.save_theme()
            }
        }
    }

    fn start_search(&mut self, query: String) -> Task<Message> {
        self.search_generation += 1;
        self.search_query = query.clone();
        self.replace_armed = false;
        if query.chars().count() < 2 {
            self.search_hits.clear();
            self.search_status.clear();
            return Task::none();
        }
        self.search_status = "Searching…".into();
        let (generation, root, opts) = (self.search_generation, self.root(), self.search_opts);
        let filter = PathFilter::new(&self.search_include, &self.search_exclude);
        blocking(
            async move {
                search(&LocalFs, &root, &query, opts, &filter, MAX_SEARCH_HITS)
                    .map_err(|e| e.to_string())
            },
            move |result| Message::SearchDone(generation, result),
        )
    }

    fn open(&mut self, path: &Path) -> Task<Message> {
        self.diff = None;
        self.settings_ui = None;
        self.keys_ui = None;
        // Images and binaries get a view-only tab (VS Code's image and binary editors).
        if preview::kind(path) == Some(preview::Kind::Image) || preview::is_binary_document(path) {
            self.workspace.open_viewer(path);
            return Task::none();
        }
        match self.workspace.open(&LocalFs, path) {
            Ok(()) => {
                // editor.detectIndentation: the file's own indentation, as VS Code.
                if self.prefs.detect_indentation
                    && let Some(tab) = self.workspace.active()
                    && !self.indents.contains_key(&tab.id())
                    && let Some(found) = detect_indentation(tab.doc().buffer())
                {
                    self.indents.insert(tab.id(), found);
                }
            }
            Err(verdigris_application::FileError::Decode { .. }) => {
                self.workspace.open_viewer(path)
            }
            Err(e) => self.log(e.to_string()),
        }
        self.reset_scroll()
    }

    /// The preview shown for the active tab, if any.
    fn active_preview(&self) -> Option<Preview> {
        let path = self.workspace.active()?.path()?;
        self.previews.get(path).copied()
    }

    /// Keeps the parsed Markdown in step with the previewed document.
    fn sync_markdown(&mut self) {
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path() else {
            return;
        };
        if !self.previews.contains_key(path) || preview::kind(path) != Some(preview::Kind::Markdown)
        {
            return;
        }
        let version = tab.doc().version();
        let dark = !self.theme.kind.is_light();
        if self
            .markdown
            .get(path)
            .is_some_and(|(v, d, _)| *v == version && *d == dark)
        {
            return;
        }
        let text = tab.doc().buffer().to_string();
        let items =
            iced::widget::markdown::parse(&preview::html_to_markdown(&text, dark)).collect();
        self.markdown
            .insert(path.to_path_buf(), (version, dark, items));
    }

    fn run(&mut self, cmd: Command) -> Task<Message> {
        // No edits to text that isn't on screen: a viewer tab, or a preview shown instead.
        if self.workspace.active().is_some_and(|t| t.is_viewer())
            || self.active_preview() == Some(Preview::Only)
        {
            return Task::none();
        }
        // Edits go to the hidden editor, so show it.
        self.diff = None;
        let Some(tab) = self.workspace.active_mut() else {
            return Task::none();
        };
        match execute(tab.doc_mut(), cmd) {
            Ok(()) => self.message.clear(),
            Err(e) => self.log(e.to_string()),
        }
        self.pending_discard = None; // new edits are not covered by an earlier "discard?"
        self.scroll_to_cursor()
    }

    /// Closes tab `id` in `group`. The document closes only when no other
    /// group shows it; an emptied group closes too (unless it's the last).
    fn close_tab(&mut self, group: usize, id: u64) -> Task<Message> {
        let Some(g) = self.groups.get(group) else {
            return Task::none();
        };
        let Some(pos) = g.tabs.iter().position(|t| *t == id) else {
            return Task::none();
        };
        let elsewhere = self
            .groups
            .iter()
            .enumerate()
            .any(|(i, g)| i != group && g.tabs.contains(&id));
        if !elsewhere && let Some(index) = self.workspace.index_of(id) {
            let discard = self.pending_discard == Some(id);
            let tab = &self.workspace.tabs()[index];
            let title = tab.title();
            let closing = tab.path().map(|p| {
                let doc = tab.doc();
                let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
                (p.to_path_buf(), doc.buffer().line_col(head))
            });
            match self.workspace.close(index, discard) {
                Close::Closed => {
                    self.pending_discard = None;
                    self.message.clear();
                    if let Some(path) = closing {
                        self.closed.retain(|(p, _)| *p != path.0);
                        self.closed.push(path);
                        let excess = self.closed.len().saturating_sub(20);
                        self.closed.drain(..excess);
                    }
                    // Versions restart when a file is reopened, so a closed file's
                    // cached colors could match a different text later: drop them.
                    let tabs = self.workspace.tabs();
                    self.highlights
                        .borrow_mut()
                        .retain(|path, _| tabs.iter().any(|t| t.path() == Some(path.as_path())));
                }
                Close::Unsaved => {
                    self.pending_discard = Some(id);
                    self.log(format!(
                        "{title} has unsaved changes: save it, or close it again to discard them"
                    ));
                    return Task::none();
                }
            }
        }
        let g = &mut self.groups[group];
        g.tabs.remove(pos);
        if g.active == Some(id) {
            // VS Code shows the tab to the left (or the new first one).
            g.active = g.tabs.get(pos.saturating_sub(1)).copied();
        }
        if g.tabs.is_empty() && self.groups.len() > 1 {
            self.close_group(group);
        } else if group == self.focused {
            self.show_group_tab();
        }
        self.reset_scroll()
    }

    /// Close the tabs of `group` that `pick` (position, id) chooses; tabs with
    /// unsaved changes stay open and are counted in the status bar.
    // LIMIT: VS Code asks to save each unsaved one; here they are kept.
    fn close_tabs(&mut self, group: usize, pick: impl Fn(usize, u64) -> bool) -> Task<Message> {
        let Some(g) = self.groups.get(group) else {
            return Task::none();
        };
        let ws = &self.workspace;
        let dirty = |id: u64| ws.index_of(id).is_some_and(|i| ws.tabs()[i].is_dirty());
        let pinned = &self.pinned;
        let (kept, ids): (Vec<u64>, Vec<u64>) = g
            .tabs
            .iter()
            .enumerate()
            .filter(|&(pos, &id)| pick(pos, id) && !pinned.contains(&id))
            .map(|(_, &id)| id)
            .partition(|&id| dirty(id));
        let mut task = Task::none();
        for id in ids {
            task = self.close_tab(group, id);
        }
        if !kept.is_empty() {
            self.message = format!("{} unsaved editor(s) kept open", kept.len());
        }
        task
    }

    /// Makes the workspace's active tab the focused group's.
    fn show_group_tab(&mut self) {
        if let Some(i) = self.groups[self.focused]
            .active
            .and_then(|id| self.workspace.index_of(id))
        {
            self.workspace.activate(i);
        }
    }

    fn close_group(&mut self, group: usize) {
        self.groups.remove(group);
        self.groups.iter_mut().for_each(|g| g.size = None);
        if self.groups.is_empty() {
            self.groups.push(Group::default());
        }
        let focus = if group < self.focused || self.focused >= self.groups.len() {
            self.focused.saturating_sub(1)
        } else {
            self.focused
        };
        self.focused = focus.min(self.groups.len() - 1);
        self.top = self.groups[self.focused].top;
        self.height = self.groups[self.focused].height;
        self.show_group_tab();
    }

    /// Focuses editor group `group`: its tab becomes the active one, and its
    /// scroll the one `top`/`height` track.
    fn focus_group(&mut self, group: usize) {
        if group == self.focused || group >= self.groups.len() {
            return;
        }
        let old = &mut self.groups[self.focused];
        old.top = self.top;
        old.height = self.height;
        self.focused = group;
        self.top = self.groups[group].top;
        self.height = self.groups[group].height;
        self.completion = None;
        self.hover = None;
        self.signature = None;
        self.rename = None;
        self.show_group_tab();
    }

    /// Opens the focused tab again in a new group beside (or under) it.
    fn split_editor(&mut self, axis: SplitAxis) -> Task<Message> {
        if self.groups.len() >= MAX_GROUPS {
            self.log(format!("At most {MAX_GROUPS} editor groups."));
            return Task::none();
        }
        let Some(id) = self.workspace.active().map(|t| t.id()) else {
            return Task::none();
        };
        // LIMIT: one direction for all groups (VS Code nests rows and columns);
        // the first split decides it.
        if self.groups.len() == 1 {
            self.split = axis;
        }
        let old = &mut self.groups[self.focused];
        old.top = self.top;
        old.height = self.height;
        let new = Group {
            tabs: vec![id],
            active: Some(id),
            top: self.top,
            height: self.height,
            ..Group::default()
        };
        self.groups.insert(self.focused + 1, new);
        // A new group: the room is shared equally again.
        self.groups.iter_mut().for_each(|g| g.size = None);
        self.focused += 1;
        // The new editor opens where the old one was scrolled to.
        redraw_after(operation::scroll_to(
            editor::scroll_id(self.focused),
            AbsoluteOffset {
                x: None,
                y: Some(self.top),
            },
        ))
    }

    /// Keeps groups in step with the open tabs: closed tabs leave every group,
    /// tabs opened elsewhere (Quick Open, rename) join the focused one, and
    /// the focused group shows the workspace's active tab.
    fn sync_groups(&mut self) {
        let open: Vec<u64> = self.workspace.tabs().iter().map(|t| t.id()).collect();
        self.pinned.retain(|id| open.contains(id));
        self.tab_tops.retain(|id, _| open.contains(id));
        for g in &mut self.groups {
            g.tabs.retain(|id| open.contains(id));
            if g.active.is_some_and(|a| !g.tabs.contains(&a)) {
                g.active = g.tabs.last().copied();
            }
        }
        let shown: Vec<u64> = self.groups.iter().flat_map(|g| g.tabs.clone()).collect();
        let focused = &mut self.groups[self.focused];
        for id in open.iter().filter(|id| !shown.contains(id)) {
            focused.tabs.push(*id);
        }
        if let Some(id) = self.workspace.active().map(|t| t.id()) {
            if !focused.tabs.contains(&id) {
                focused.tabs.push(id);
            }
            focused.active = Some(id);
        }
        while self.groups.len() > 1
            && let Some(empty) = self.groups.iter().position(|g| g.tabs.is_empty())
        {
            self.close_group(empty);
        }
    }

    // LIMIT: saves on the UI thread; move to a Task (ADR-0002).
    /// Save, after the settings' cleanups (as undoable edits, as VS Code does).
    /// Save the active tab: with `editor.formatOnSave` and a language server,
    /// format it first and save when the edits arrive (or after a second).
    fn save(&mut self) -> Task<Message> {
        if self.prefs.format_on_save
            && self.format_then_save.is_none()
            && let Some(id) = self.workspace.active().map(|t| t.id())
            && self.active_client().is_some()
        {
            self.format_document();
            if let Some((request, ..)) = self.format_request {
                self.format_then_save = Some((request, id));
                let wait = std::time::Duration::from_secs(1);
                return timer(wait, Message::FormatSaveTimeout(request));
            }
        }
        self.save_now()
    }

    /// The format of a format-on-save was answered (or gave up): save its tab.
    fn save_after_format(&mut self, request: u64) -> Task<Message> {
        let Some((_, id)) = self.format_then_save.filter(|(r, _)| *r == request) else {
            return Task::none();
        };
        self.format_then_save = None;
        let Some(index) = self.workspace.index_of(id) else {
            return Task::none(); // closed meanwhile
        };
        self.workspace.activate(index);
        self.save_now()
    }

    fn save_now(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        if self.prefs.trim_trailing_whitespace {
            tasks.push(self.run(Command::TrimTrailingWhitespace));
        }
        if self.prefs.insert_final_newline {
            tasks.push(self.run(Command::InsertFinalNewline));
        }
        let saved = self.workspace.save_active(&LocalFs);
        tasks.push(self.after_save(saved));
        Task::batch(tasks)
    }

    fn after_save(
        &mut self,
        saved: Result<Option<PathBuf>, verdigris_application::FileError>,
    ) -> Task<Message> {
        match saved {
            Err(verdigris_application::FileError::Conflict { path }) => {
                self.log(format!(
                    "Not saved: {} changed on disk. Compare, overwrite it, or revert to it.",
                    path.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                ));
                self.save_conflict = Some(path);
            }
            Ok(Some(path)) => {
                if self.save_conflict.as_ref() == Some(&path) {
                    self.save_conflict = None;
                }
                self.log(format!("Saved {}", path.display()));
                // Servers run their slower checks (rust-analyzer: cargo check) on save.
                if let Some((name, _)) = self.lsp_synced.get(&path)
                    && let Some(client) = self.lsp.get_mut(name)
                {
                    client.did_save(&path);
                }
                return self.refresh_git();
            }
            // Untitled: VS Code asks for a path, so do we.
            Ok(None) if self.workspace.active().is_some() => return self.open_save_as(),
            Ok(None) => {}
            Err(e) => self.log(e.to_string()),
        }
        Task::none()
    }

    fn open_save_as(&mut self) -> Task<Message> {
        let Some(tab) = self.workspace.active() else {
            return Task::none();
        };
        let suggested = tab
            .path()
            .map_or_else(|| self.root().join("untitled.txt"), Path::to_path_buf);
        self.palette = None;
        self.save_as = Some((suggested.display().to_string(), false));
        operation::focus(SAVE_AS_INPUT_ID)
    }

    /// Enter in the Save As prompt. An existing file is only replaced after a
    /// second Enter on the same path.
    fn submit_save_as(&mut self) -> Task<Message> {
        let Some((input, confirmed)) = self.save_as.clone() else {
            return Task::none();
        };
        let path = PathBuf::from(input.trim());
        if path.as_os_str().is_empty() {
            return Task::none();
        }
        let is_current = self.workspace.active().and_then(|t| t.path()) == Some(path.as_path());
        if !confirmed && !is_current && LocalFs.read(&path).is_ok() {
            self.save_as = Some((input, true));
            self.log(format!(
                "{} already exists: press Enter again to replace it",
                path.display()
            ));
            return Task::none();
        }
        match self.workspace.save_active_as(&LocalFs, &path) {
            Ok(()) => {
                self.save_as = None;
                self.log(format!("Saved {}", path.display()));
                return self.refresh_git();
            }
            Err(e) => self.log(e.to_string()),
        }
        Task::none()
    }

    /// Replace All: first click asks, second click rewrites. Open files change
    /// in their buffers (one undo step each, unsaved, like VS Code); other files
    /// are saved atomically.
    fn replace_all(&mut self) -> Task<Message> {
        let mut paths: Vec<PathBuf> = self.search_hits.iter().map(|h| h.path.clone()).collect();
        paths.dedup();
        if paths.is_empty() || self.search_query.is_empty() {
            return Task::none();
        }
        if !self.replace_armed {
            self.replace_armed = true;
            self.search_status = format!(
                "Replace {} occurrences in {} files with \"{}\"? Click Replace All again.",
                self.search_hits.len(),
                paths.len(),
                self.replace_text
            );
            return Task::none();
        }
        self.replace_armed = false;
        let (query, with) = (self.search_query.clone(), self.replace_text.clone());
        let opts = self.search_opts;
        let (mut replaced, mut errors) = (0, Vec::new());
        for path in &paths {
            let open = self
                .workspace
                .tabs()
                .iter()
                .position(|t| t.path() == Some(path.as_path()));
            let result = match open {
                Some(i) => {
                    self.workspace.activate(i);
                    match self.workspace.active_mut() {
                        Some(tab) => replace_in_document(tab.doc_mut(), &query, opts, &with)
                            .map_err(|e| e.to_string()),
                        None => Ok(0),
                    }
                }
                None => {
                    replace_in_file(&LocalFs, path, &query, opts, &with).map_err(|e| e.to_string())
                }
            };
            match result {
                Ok(n) => replaced += n,
                Err(e) => errors.push(e),
            }
        }
        self.log(format!(
            "Replaced {replaced} occurrences in {} files",
            paths.len() - errors.len()
        ));
        for e in errors {
            self.log(e);
        }
        Task::batch([self.start_search(query), self.refresh_git()])
    }

    /// The active tab shows where it was last scrolled to (the top for a
    /// file just opened), as VS Code keeps each editor's view.
    fn reset_scroll(&mut self) -> Task<Message> {
        let top = self
            .workspace
            .active()
            .and_then(|t| self.tab_tops.get(&t.id()))
            .copied()
            .unwrap_or(0.0);
        self.top = top;
        redraw_after(operation::scroll_to(
            editor::scroll_id(self.focused),
            AbsoluteOffset {
                x: None,
                y: Some(top),
            },
        ))
    }

    /// Keep the last cursor visible, scrolling as little as possible.
    fn scroll_to_cursor(&self) -> Task<Message> {
        let Some(doc) = self.workspace.active().map(|t| t.doc()) else {
            return Task::none();
        };
        let Some(last) = doc.selections().as_slice().last() else {
            return Task::none();
        };
        let row = self
            .rows_for_doc(doc)
            .row(doc.buffer().line_col(last.head).line);
        match editor::scroll_target(row, self.top, self.height, self.line_height()) {
            Some(y) => redraw_after(operation::scroll_to(
                editor::scroll_id(self.focused),
                AbsoluteOffset {
                    x: None,
                    y: Some(y),
                },
            )),
            None => Task::none(),
        }
    }

    /// Like `scroll_to_cursor`, but a cursor off screen comes to the middle, as
    /// VS Code reveals find matches and Go to Line targets.
    fn reveal_cursor(&self) -> Task<Message> {
        let Some(doc) = self.workspace.active().map(|t| t.doc()) else {
            return Task::none();
        };
        let Some(last) = doc.selections().as_slice().last() else {
            return Task::none();
        };
        let row = self
            .rows_for_doc(doc)
            .row(doc.buffer().line_col(last.head).line);
        let lh = self.line_height();
        if editor::scroll_target(row, self.top, self.height, lh).is_none() {
            return Task::none();
        }
        let y = (row as f32 * lh - self.height / 2.0).max(0.0);
        redraw_after(operation::scroll_to(
            editor::scroll_id(self.focused),
            AbsoluteOffset {
                x: None,
                y: Some(y),
            },
        ))
    }

    /// Selection-only commands (Ctrl+D): no edit, so `run`'s guards don't apply.
    fn select(&mut self, cmd: Command) -> Task<Message> {
        let Some(tab) = self.workspace.active_mut() else {
            return Task::none();
        };
        if let Err(e) = execute(tab.doc_mut(), cmd) {
            self.log(e.to_string());
        }
        self.scroll_to_cursor()
    }

    fn layout(&self) -> session::Layout {
        session::Layout {
            sidebar: self.sidebar,
            sidebar_right: self.sidebar_right,
            sidebar_width: self.sidebar_width,
            panel: self.panel,
            panel_height: self.panel_height,
            secondary: self.secondary,
            secondary_width: self.secondary_width,
            status_bar: self.status_bar,
        }
    }

    /// Reopen the files, cursors, Explorer folders and layout this folder was
    /// left with. Files that are gone are skipped.
    // LIMIT: files reopen on the UI thread before the first frame, all into one
    // editor group; only the active file's scroll comes back.
    fn restore_session(&mut self, sessions: &Path) -> Task<Message> {
        let Some(saved) = session::load(sessions, &self.root(), self.layout()) else {
            return Task::none();
        };
        self.apply_layout(saved.layout);
        let mut expanded = saved.expanded;
        expanded.sort_by_key(|p| p.components().count()); // parents first
        for dir in expanded.iter().filter(|d| d.is_dir()) {
            self.explorer.toggle(dir);
        }
        let mut active = None;
        // The tab each saved file came back as.
        let mut tab_of = HashMap::new();
        for (i, f) in saved.files.iter().enumerate() {
            // Hot exit: unsaved text comes back over the file's, as unsaved changes.
            let backup = f
                .backup
                .as_deref()
                .and_then(|b| std::fs::read_to_string(b).ok());
            match (&f.path, &backup) {
                (Some(path), _) if path.is_file() => {
                    let _ = self.open(path);
                }
                (None, Some(_)) => self.workspace.new_untitled(),
                _ => continue,
            }
            if let Some(tab) = self.workspace.active_mut() {
                if let Some(text) = backup
                    && text != tab.doc().buffer().to_string()
                {
                    let all = 0..tab.doc().buffer().len_chars();
                    let _ = execute(tab.doc_mut(), Command::ReplaceAll(vec![(all, text)]));
                }
                let pos = tab.doc().buffer().char_at(LineCol {
                    line: f.line,
                    col: f.col,
                });
                let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                for &line in &f.folds {
                    let _ = execute(tab.doc_mut(), Command::ToggleFold(line));
                }
                if f.pinned {
                    self.pinned.insert(tab.id());
                }
                tab_of.insert(i, tab.id());
                if f.top > 0.0 {
                    self.tab_tops.insert(tab.id(), f.top);
                }
                if saved.active == Some(i) {
                    active = Some((tab.id(), f.top));
                }
            }
        }
        self.sync_groups();
        // The split groups as they were, each with its tabs.
        let groups: Vec<Group> = saved
            .groups
            .iter()
            .map(|g| Group {
                tabs: g
                    .tabs
                    .iter()
                    .filter_map(|i| tab_of.get(i).copied())
                    .collect(),
                active: g.active.and_then(|i| tab_of.get(&i).copied()),
                top: 0.0,
                height: self.height,
                size: g.size,
                ..Group::default()
            })
            .filter(|g| !g.tabs.is_empty())
            .take(MAX_GROUPS)
            .collect();
        if groups.len() > 1 {
            self.groups = groups;
            self.split = if saved.split_down {
                SplitAxis::Down
            } else {
                SplitAxis::Right
            };
            self.focused = saved.focused_group.min(self.groups.len() - 1);
            // The focused group's tab is the active one.
            let shown = self.groups[self.focused].active;
            if active.is_none_or(|(id, _)| Some(id) != shown) {
                active = shown.map(|id| (id, 0.0));
            }
        }
        // Pinned tabs first, in the order they were.
        let pinned = &self.pinned;
        for g in &mut self.groups {
            g.tabs.sort_by_key(|id| !pinned.contains(id));
        }
        let Some((id, top)) = active else {
            return Task::none();
        };
        if let Some(index) = self.workspace.index_of(id) {
            self.workspace.activate(index);
        }
        self.top = top;
        redraw_after(operation::scroll_to(
            editor::scroll_id(0),
            AbsoluteOffset {
                x: None,
                y: Some(top),
            },
        ))
    }

    /// Remember this folder's files, cursors and layout for next time.
    fn apply_layout(&mut self, l: session::Layout) {
        (self.sidebar, self.sidebar_right, self.sidebar_width) =
            (l.sidebar, l.sidebar_right, l.sidebar_width);
        (self.panel, self.panel_height) = (l.panel, l.panel_height);
        (self.secondary, self.secondary_width) = (l.secondary, l.secondary_width);
        self.status_bar = l.status_bar;
    }

    /// Changes whenever the layout, the open files or the Explorer folders do.
    fn persist_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        let l = self.layout();
        (
            l.sidebar,
            l.sidebar_right,
            l.panel,
            l.secondary,
            l.status_bar,
        )
            .hash(&mut h);
        [l.sidebar_width, l.panel_height, l.secondary_width]
            .map(f32::to_bits)
            .hash(&mut h);
        for tab in self.workspace.tabs() {
            tab.path().hash(&mut h);
        }
        self.workspace.active().map(|t| t.id()).hash(&mut h);
        for g in &self.groups {
            g.tabs.hash(&mut h);
            g.size.map(f32::to_bits).hash(&mut h);
        }
        (self.split == SplitAxis::Down, self.focused).hash(&mut h);
        let mut dirs: Vec<&Path> = self.explorer.expanded_dirs().collect();
        dirs.sort();
        dirs.hash(&mut h);
        h.finish()
    }

    /// A save one second after the state stops changing.
    fn sync_persist(&mut self) -> Task<Message> {
        if self.config.sessions.is_none() {
            return Task::none();
        }
        let key = self.persist_key();
        if key == self.persist_key {
            return Task::none();
        }
        self.persist_key = key;
        self.persist_due = Some(Instant::now() + PERSIST_DELAY);
        if std::mem::replace(&mut self.persist_timer, true) {
            return Task::none();
        }
        timer(PERSIST_DELAY, Message::PersistDue)
    }

    /// Auto save: after a delay since the last edit, or when the active editor
    /// changes (`files.autoSave`).
    fn sync_autosave(&mut self) -> Task<Message> {
        let active = self.workspace.active().map(|t| {
            (
                t.id(),
                t.doc().version(),
                t.is_dirty() && t.path().is_some(),
            )
        });
        match self.prefs.auto_save {
            prefs::AutoSave::AfterDelay => {
                let Some((id, version, true)) = active else {
                    return Task::none();
                };
                if self.autosave_seen == Some((id, version)) {
                    return Task::none();
                }
                self.autosave_seen = Some((id, version));
                let delay = std::time::Duration::from_millis(self.prefs.auto_save_delay_ms);
                self.autosave_due = Some(Instant::now() + delay);
                if std::mem::replace(&mut self.autosave_timer, true) {
                    return Task::none();
                }
                timer(delay, Message::AutoSaveDue)
            }
            prefs::AutoSave::OnFocusChange => {
                let id = active.map(|(id, _, _)| id);
                match std::mem::replace(&mut self.autosave_active, id) {
                    Some(previous) if Some(previous) != id => self.auto_save(Some(previous)),
                    _ => Task::none(),
                }
            }
            prefs::AutoSave::Off => Task::none(),
        }
    }

    /// Save dirty files (one, or all) without asking, as VS Code's auto save.
    /// A file changed on disk is not overwritten: its editor shows the conflict.
    fn auto_save(&mut self, only: Option<u64>) -> Task<Message> {
        let ids: Vec<u64> = self
            .workspace
            .tabs()
            .iter()
            .filter(|t| t.is_dirty() && t.path().is_some() && !t.is_viewer())
            .map(|t| t.id())
            .filter(|id| only.is_none_or(|only| only == *id))
            .collect();
        let mut saved = false;
        for id in ids {
            match self.workspace.save_tab(&LocalFs, id, false) {
                Ok(Some(path)) => {
                    saved = true;
                    if let Some((name, _)) = self.lsp_synced.get(&path)
                        && let Some(client) = self.lsp.get_mut(name)
                    {
                        client.did_save(&path);
                    }
                }
                Ok(None) => {}
                Err(verdigris_application::FileError::Conflict { path }) => {
                    self.log(format!(
                        "Not auto saved: {} changed on disk.",
                        path.display()
                    ));
                    self.save_conflict = Some(path);
                }
                Err(e) => self.log(e.to_string()),
            }
        }
        if saved {
            self.refresh_git()
        } else {
            Task::none()
        }
    }

    /// Settings (Ctrl+,): open the editor, and load the themes it lists.
    fn open_settings(&mut self) -> Task<Message> {
        self.diff = None;
        self.close_palette();
        self.settings_ui.get_or_insert_with(Default::default);
        let load = blocking(
            async {
                let dirs = verdigris_extensions::extension_dirs();
                (
                    verdigris_extensions::installed_themes(&dirs),
                    verdigris_extensions::installed_icon_themes(&dirs),
                )
            },
            |(themes, icons)| Message::SettingsThemes(themes, icons),
        );
        Task::batch([load, operation::focus(settings_view::SEARCH_ID)])
    }

    /// settings.json in an editor tab (created empty first if missing).
    fn open_settings_json(&mut self) -> Task<Message> {
        let Some(path) = self.config.settings.clone() else {
            self.log("There is no settings folder on this system".into());
            return Task::none();
        };
        if !path.exists() {
            let made = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, "{\n}\n"));
            if let Err(e) = made {
                self.log(format!("{}: {e}", path.display()));
                return Task::none();
            }
        }
        self.settings_ui = None;
        self.open(&path)
    }

    fn on_settings(&mut self, msg: settings_view::Msg) -> Task<Message> {
        use settings_view::Msg;
        let Some(state) = &mut self.settings_ui else {
            return Task::none();
        };
        match msg {
            Msg::Query(query) => state.query = query,
            Msg::Category(category) => state.category = category,
            Msg::Close => self.settings_ui = None,
            Msg::OpenJson => return self.open_settings_json(),
            Msg::Input(key, input) => {
                state.drafts.insert(key, input.clone());
                if let Some(def) = prefs::def(key)
                    && let Some(value) = settings_view::parse_input(def, &input)
                {
                    // An emptied text box goes back to the default.
                    let empty = value.as_str().is_some_and(str::is_empty);
                    self.write_settings(&[(key, (!empty).then_some(value))]);
                }
            }
            Msg::Set(key, value) => return self.set_setting(key, value),
            Msg::Reset(key) => {
                state.drafts.remove(key);
                return self.reset_setting(key);
            }
        }
        Task::none()
    }

    /// A dropdown or checkbox choice. Themes are applied, then saved as the
    /// theme pickers save them.
    fn set_setting(&mut self, key: &'static str, value: Value) -> Task<Message> {
        let label = value.as_str().unwrap_or_default().to_string();
        match key {
            THEME_KEY => {
                if let Some(entry) = self.themes.iter().find(|t| t.label == label).cloned() {
                    if let Err(e) = self.apply_theme(entry.clone()) {
                        self.log(e);
                    } else if let Some(path) = self.config.settings.clone()
                        && let Err(e) = save_theme_setting(&path, &entry)
                    {
                        self.log(e);
                    }
                    self.reload_settings();
                }
                Task::none()
            }
            ICON_KEY => {
                let entry = self.icon_themes.iter().find(|t| t.label == label).cloned();
                self.load_icon_theme(entry, true)
            }
            _ => {
                self.write_settings(&[(key, Some(value))]);
                Task::none()
            }
        }
    }

    fn reset_setting(&mut self, key: &'static str) -> Task<Message> {
        match key {
            THEME_KEY => {
                self.write_settings(&[
                    (THEME_KEY, None),
                    (THEME_PATH_KEY, None),
                    (THEME_KIND_KEY, None),
                ]);
                let entry = saved_theme(&self.user_settings);
                if let Err(e) = self.apply_theme(entry) {
                    self.log(e);
                }
                Task::none()
            }
            ICON_KEY => {
                self.write_settings(&[(ICON_KEY, None), (ICON_PATH_KEY, None)]);
                self.load_icon_theme(None, false)
            }
            _ => {
                self.write_settings(&[(key, None)]);
                Task::none()
            }
        }
    }

    /// Change settings.json (without a settings folder, as in tests, only in
    /// memory), then apply it.
    fn write_settings(&mut self, changes: &[(&str, Option<Value>)]) {
        let Some(path) = self.config.settings.clone() else {
            for (key, value) in changes {
                self.user_settings.set_value(key, value.clone());
            }
            self.apply_prefs();
            return;
        };
        let mut settings = UserSettings::load(&path);
        for (key, value) in changes {
            settings.set_value(key, value.clone());
        }
        if let Err(e) = settings.save() {
            self.log(e.to_string());
        }
        self.reload_settings();
    }

    fn editor_options(&self) -> editor::Options {
        let font_size = f32::from(self.prefs.font_size);
        editor::Options {
            char_width: self.editor_char_width,
            font_size,
            line_height: editor::line_height_for(font_size),
            tab_size: self.indent().1,
            guide: self.guide_glyph.filter(|_| self.prefs.indent_guides),
            cursor: self.prefs.cursor_style,
            line_numbers: self.prefs.line_numbers,
            whitespace: self.prefs.whitespace,
        }
    }

    fn line_height(&self) -> f32 {
        self.editor_options().line_height
    }

    /// Remember cursor moves for Cursor Undo: a change of cursors with the
    /// same text is one step; an edit or another tab starts over.
    fn sync_cursor_history(&mut self) {
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let now = (tab.id(), tab.doc().version(), self.selection_ranges());
        match self.cursor_seen.take() {
            Some((id, version, before)) if (id, version) == (now.0, now.1) => {
                if before != now.2 {
                    // A move of its own: what Cursor Undo left is gone.
                    self.cursor_redo.clear();
                    self.cursor_history.push(before);
                    let excess = self.cursor_history.len().saturating_sub(50);
                    self.cursor_history.drain(..excess);
                }
            }
            _ => {
                self.cursor_history.clear();
                self.cursor_redo.clear();
            }
        }
        self.cursor_seen = Some(now);
    }

    /// The active tab's indentation: (spaces, size), its own or the settings'.
    fn indent(&self) -> (bool, usize) {
        self.workspace
            .active()
            .and_then(|t| self.indents.get(&t.id()).copied())
            .unwrap_or((self.prefs.insert_spaces, self.prefs.tab_size))
    }

    /// What Tab inserts in the active tab.
    fn indent_unit(&self) -> String {
        match self.indent() {
            (true, size) => " ".repeat(size),
            (false, _) => "\t".into(),
        }
    }

    /// Keep the find widget's query, and replacement if shown, in their histories.
    fn remember_find(&mut self) {
        if let Some(find) = &self.find {
            self.find_history.remember(&find.query);
            if let Some(with) = &find.replace {
                self.replace_history.remember(with);
            }
        }
    }

    /// The active tab's selections as (anchor, head) pairs.
    fn selection_ranges(&self) -> Vec<(usize, usize)> {
        self.workspace.active().map_or_else(Vec::new, |t| {
            t.doc()
                .selections()
                .iter()
                .map(|s| (s.anchor, s.head))
                .collect()
        })
    }

    /// Every palette command with its keys and VS Code id, for Keyboard Shortcuts.
    fn make_keys_rows(&self) -> Vec<keys_view::Row> {
        palette_commands()
            .into_iter()
            .map(|(label, default, action)| {
                let (keys, user) = self.keymap.keys_for(action).unwrap_or((default, false));
                keys_view::Row {
                    label,
                    keys,
                    id: keymap::id_of(action),
                    user,
                }
            })
            .collect()
    }

    /// Keyboard Shortcuts got the keys for row `row`: add the binding to
    /// keybindings.json (as text, keeping its comments) and apply it.
    fn bind_keys(&mut self, row: usize, strokes: &[keymap::Stroke]) {
        if let Some(k) = &mut self.keys_ui {
            k.recording = None;
        }
        let Some(r) = self.keys_rows.get(row).cloned() else {
            return;
        };
        let join =
            |f: fn(&keymap::Stroke) -> String| strokes.iter().map(f).collect::<Vec<_>>().join(" ");
        if let Some(id) = r.id
            && self.append_keybinding(&join(keymap::Stroke::json), id)
        {
            self.message = format!("{} is now {}", r.label, join(keymap::Stroke::label));
        }
    }

    /// Keyboard Shortcuts' Remove: a `-command` entry for the row's keys.
    fn unbind_keys(&mut self, row: usize) {
        let Some(r) = self.keys_rows.get(row).cloned() else {
            return;
        };
        if let (Some(id), Some(key)) = (r.id, keymap::key_json(&r.keys))
            && self.append_keybinding(&key, &format!("-{id}"))
        {
            self.message = format!("{} has no keybinding now", r.label);
        }
    }

    /// One more keybindings.json entry (as text, keeping its comments),
    /// applied at once; false if it couldn't be written.
    fn append_keybinding(&mut self, key: &str, command: &str) -> bool {
        self.edit_keybindings(|text| keymap::append_binding(text, key, command))
    }

    /// Rewrite keybindings.json's text with `edit`, then apply it.
    fn edit_keybindings(&mut self, edit: impl FnOnce(&str) -> String) -> bool {
        let Some(file) = self.config.keybindings.clone() else {
            self.log("There is no settings folder on this system".into());
            return false;
        };
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let new = edit(&text);
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| LocalFs.write_atomic(&file, new.as_bytes()));
        match written {
            Ok(()) => {
                self.load_keymap();
                self.keys_rows = self.make_keys_rows();
                true
            }
            Err(e) => {
                self.log(format!("{}: {e}", file.display()));
                false
            }
        }
    }

    /// keybindings.json (again): what can't be read goes to the Output log.
    fn load_keymap(&mut self) {
        let (map, problems) = keymap::Keymap::load(self.config.keybindings.as_deref());
        self.keymap = map;
        for p in problems {
            self.log(p);
        }
    }

    fn workspace_settings_path(&self) -> PathBuf {
        self.explorer.root().join(".vscode").join("settings.json")
    }

    /// The settings in effect: the folder's over the user's.
    // LIMIT: the Settings editor and the theme pickers edit user settings only;
    // VS Code also has a Workspace tab, and reads themes from the workspace too.
    fn read_prefs(&self) -> prefs::Prefs {
        match &self.workspace_settings {
            Some(w) => prefs::Prefs::read(&[w, &self.user_settings]),
            None => prefs::Prefs::read(&[&self.user_settings]),
        }
    }

    /// settings.json changed (here or elsewhere): read it, and apply what changed.
    fn reload_settings(&mut self) {
        if let Some(path) = &self.config.settings {
            self.user_settings = UserSettings::load(path);
        }
        self.apply_prefs();
    }

    /// Settings that are also layout follow the file only when they change in
    /// it, so the menu toggles (which write them) and the file agree.
    fn apply_prefs(&mut self) {
        let new = self.read_prefs();
        if new.font_size != self.prefs.font_size {
            let size = f32::from(new.font_size);
            self.editor_char_width = editor::measure_char_width(size);
            self.guide_glyph = editor::guide_glyph(size, self.editor_char_width);
        }
        if new.sidebar_right != self.prefs.sidebar_right {
            self.sidebar_right = new.sidebar_right;
        }
        if new.status_bar != self.prefs.status_bar {
            self.status_bar = new.status_bar;
        }
        self.prefs = new;
    }

    /// settings.json was changed outside the Settings editor: a theme set
    /// there applies too, as in VS Code.
    fn settings_changed_on_disk(&mut self) -> Task<Message> {
        self.reload_settings();
        let entry = saved_theme(&self.user_settings);
        if entry != self.theme
            && let Err(e) = self.apply_theme(entry)
        {
            self.log(e);
        }
        let icons = saved_icon_theme(&self.user_settings);
        let current = self.icon_theme.as_ref().map(|(e, _)| e.id.clone());
        if icons.as_ref().map(|e| e.id.clone()) != current {
            return self.load_icon_theme(icons, false);
        }
        Task::none()
    }

    fn save_session(&mut self) {
        // The layout of every window is remembered, folder or single file,
        // and its size and whether it was maximized (how it opens next time).
        if let Some(file) = self.config.sessions.clone() {
            // Resize events report sizes divided by the zoom; the window's own
            // size is without it. Benchmarks and screenshots run fullscreen.
            let zoom = self.prefs.zoom_factor();
            let size = (
                (self.window_size.width * zoom).round(),
                (self.window_size.height * zoom).round(),
            );
            let fullscreen = self.config.bench_frames > 0 || self.config.screenshot.is_some();
            let saved = session::save_layout(&file, &self.layout()).and_then(|()| {
                if fullscreen {
                    Ok(())
                } else {
                    session::save_window(&file, size, self.maximized)
                }
            });
            if let Err(e) = saved {
                self.log(format!("couldn't save the layout: {e}"));
            }
        }
        let Some(file) = self.session_file.clone() else {
            return;
        };
        let active = self.workspace.active().map(|t| t.id());
        let mut files = Vec::new();
        let mut active_index = None;
        let mut file_of: HashMap<u64, usize> = HashMap::new();
        let root = self.root();
        // Hot exit: the backups are written anew each time; stale ones go.
        let backups = session::backup_dir(&file, &root);
        let _ = std::fs::remove_dir_all(&backups);
        let mut failed = Vec::new();
        for tab in self.workspace.tabs() {
            let dirty = self.prefs.hot_exit && tab.is_dirty() && !tab.is_viewer();
            if tab.path().is_none() && !dirty {
                continue;
            }
            let backup = dirty.then(|| backups.join(format!("{}.txt", files.len())));
            let backup = backup.filter(|b| {
                let text = tab.doc().buffer().to_string();
                let written =
                    std::fs::create_dir_all(&backups).and_then(|()| std::fs::write(b, text));
                written
                    .map_err(|e| failed.push(format!("{}: {e}", tab.title())))
                    .is_ok()
            });
            let doc = tab.doc();
            let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
            let at = doc.buffer().line_col(head);
            if Some(tab.id()) == active {
                active_index = Some(files.len());
            }
            file_of.insert(tab.id(), files.len());
            let folds = doc
                .folds()
                .iter()
                .map(|f| doc.buffer().line_col(f.start).line)
                .collect();
            files.push(session::OpenFile {
                path: tab.path().map(Path::to_path_buf),
                backup,
                folds,
                pinned: self.pinned.contains(&tab.id()),
                line: at.line,
                col: at.col,
                top: if Some(tab.id()) == active {
                    self.top
                } else {
                    self.tab_tops.get(&tab.id()).copied().unwrap_or(0.0)
                },
            });
        }
        for e in failed {
            self.log(format!("couldn't back up unsaved changes of {e}"));
        }
        let mut expanded: Vec<PathBuf> = self
            .explorer
            .expanded_dirs()
            .filter(|d| *d != root)
            .map(Path::to_path_buf)
            .collect();
        expanded.sort();
        // Split groups, by index into `files` (the same tab may be in several).
        let groups = if self.groups.len() > 1 {
            self.groups
                .iter()
                .map(|g| session::SavedGroup {
                    tabs: g
                        .tabs
                        .iter()
                        .filter_map(|id| file_of.get(id).copied())
                        .collect(),
                    active: g.active.and_then(|id| file_of.get(&id).copied()),
                    size: g.size,
                })
                .collect()
        } else {
            Vec::new()
        };
        let saved = session::Session {
            files,
            active: active_index,
            expanded,
            layout: self.layout(),
            groups,
            split_down: self.split == SplitAxis::Down,
            focused_group: self.focused,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if let Err(e) = session::save(&file, &root, &saved, now) {
            self.log(format!("couldn't save the session: {e}"));
        }
    }

    /// Watch what is on screen: open Explorer folders, the folders of open
    /// files, and `.git` (HEAD, index) for branch and staging changes.
    // LIMIT: `.git` of the workspace root only, not of a repository above it.
    fn sync_watch(&mut self) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let mut dirs: std::collections::HashSet<PathBuf> = self
            .explorer
            .expanded_dirs()
            .map(Path::to_path_buf)
            .collect();
        let open = self
            .workspace
            .tabs()
            .iter()
            .filter_map(|t| t.path()?.parent());
        dirs.extend(open.map(Path::to_path_buf));
        // settings.json edited elsewhere applies at once, as in VS Code.
        if let Some(dir) = self.config.settings.as_deref().and_then(Path::parent) {
            dirs.insert(dir.to_path_buf());
        }
        if self.repo.is_some() {
            dirs.insert(self.explorer.root().join(".git"));
        }
        let vscode = self.explorer.root().join(".vscode");
        if self.workspace_settings.is_some() && vscode.is_dir() {
            dirs.insert(vscode);
        }
        if dirs != self.watch_wanted {
            watcher.watch_dirs(dirs.clone());
            self.watch_wanted = dirs;
        }
    }

    /// Files changed on disk: open tabs follow them (unless they have unsaved
    /// changes), and the Explorer, Quick Open's file list and git status refresh.
    fn on_files_changed(&mut self, paths: &[PathBuf]) -> Task<Message> {
        // The settings folder: settings.json is applied; the rest (sessions.json,
        // written by us) is ignored, unless it is also inside the workspace.
        let mut settings = Task::none();
        let config_dir = self
            .config
            .settings
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        if let Some(file) = self.config.settings.clone()
            && paths.contains(&file)
        {
            settings = self.settings_changed_on_disk();
        }
        if let Some(file) = &self.config.keybindings
            && paths.contains(file)
        {
            self.load_keymap();
        }
        let workspace_file = self.workspace_settings_path();
        if self.workspace_settings.is_some() && paths.contains(&workspace_file) {
            self.workspace_settings = Some(UserSettings::load(&workspace_file));
            self.apply_prefs();
        }
        let root = self.explorer.root().to_path_buf();
        let paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| {
                config_dir
                    .as_deref()
                    .is_none_or(|dir| !p.starts_with(dir) || p.starts_with(&root))
            })
            .cloned()
            .collect();
        Task::batch([settings, self.on_workspace_files_changed(&paths)])
    }

    fn on_workspace_files_changed(&mut self, paths: &[PathBuf]) -> Task<Message> {
        let git_dir = self.explorer.root().join(".git");
        // Lock files come and go with every git command, ours included.
        let paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| !(p.starts_with(&git_dir) && p.extension().is_some_and(|e| e == "lock")))
            .cloned()
            .collect();
        if paths.is_empty() {
            return Task::none();
        }
        let files: Vec<&PathBuf> = paths.iter().filter(|p| !p.starts_with(&git_dir)).collect();
        for path in &files {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            match self.workspace.reload(&LocalFs, path) {
                Reload::Unchanged | Reload::Reloaded => {}
                Reload::Conflict => self.log(format!(
                    "{name} changed on disk; your unsaved changes are kept"
                )),
                // The tab says "(deleted)"; VS Code doesn't notify either.
                Reload::Missing => {}
            }
        }
        self.explorer.refresh(&paths);
        // A file appeared or went away: Quick Open lists the workspace again.
        if let Some(known) = &self.files
            && files.iter().any(|p| p.is_file() != known.contains(p))
        {
            self.files = None;
        }
        self.refresh_git()
    }

    /// Ctrl+F / Ctrl+H: open the find widget, seeded with a one-line selection.
    fn open_find(&mut self, replace: bool) -> Task<Message> {
        let seed = self.workspace.active().and_then(|tab| {
            let doc = tab.doc();
            let s = doc.selections().as_slice().last()?;
            let text = doc.buffer().slice(s.range()).ok()?;
            (!text.is_empty() && !text.contains(['\n', '\r'])).then_some(text)
        });
        let selected = self.workspace.active().and_then(|tab| {
            let s = tab.doc().selections().as_slice().last()?;
            (!s.is_empty()).then(|| s.range())
        });
        let find = self.find.get_or_insert_with(FindWidget::default);
        find.selection_at_open = selected;
        if let Some(seed) = seed {
            find.query = seed;
        }
        if replace && find.replace.is_none() {
            find.replace = Some(String::new());
        }
        let input = if replace && !find.query.is_empty() {
            REPLACE_INPUT_ID
        } else {
            FIND_INPUT_ID
        };
        find.focus = Some(input);
        self.sync_find();
        Task::batch([operation::focus(input), operation::select_all(input)])
    }

    /// Recompute the matches when the query, options or document changed; the
    /// current match is then the first at or after the cursor.
    fn sync_find(&mut self) {
        let Some(find) = &mut self.find else {
            return;
        };
        let Some(tab) = self.workspace.active() else {
            find.found.clear();
            find.current = None;
            find.key = None;
            return;
        };
        let doc = tab.doc();
        let key = (
            tab.id(),
            doc.version(),
            find.query.clone(),
            find.opts,
            find.scope.clone(),
        );
        if find.key.as_ref() == Some(&key) {
            return;
        }
        find.found = find_in_document(doc, &find.query, find.opts);
        // LIMIT: the scope stays at its char offsets while editing; VS Code
        // moves it with the text.
        if let Some(scope) = &find.scope {
            find.found
                .retain(|r| scope.start <= r.start && r.end <= scope.end);
        }
        let at = doc.selections().as_slice().last().map_or(0, |s| s.start());
        let n = find.found.len();
        find.current = (n > 0).then(|| find.found.partition_point(|r| r.start < at) % n);
        find.key = Some(key);
    }

    /// Select the current match and bring it into view.
    fn select_find_match(&mut self) -> Task<Message> {
        let Some(range) = self
            .find
            .as_ref()
            .and_then(|f| f.found.get(f.current?).cloned())
        else {
            return Task::none();
        };
        let Some(tab) = self.workspace.active_mut() else {
            return Task::none();
        };
        let doc = tab.doc_mut();
        let _ = execute(doc, Command::SetCursor(range.start))
            .and_then(|()| execute(doc, Command::SelectTo(range.end)));
        self.reveal_cursor()
    }

    /// The next (or previous) match from the selection, wrapping around.
    fn find_step(&mut self, down: bool) -> Task<Message> {
        self.sync_find();
        let Some(sel) = self
            .workspace
            .active()
            .and_then(|t| t.doc().selections().as_slice().last().copied())
        else {
            return Task::none();
        };
        let Some(find) = self.find.as_mut().filter(|f| !f.found.is_empty()) else {
            return Task::none();
        };
        let n = find.found.len();
        find.current = Some(if down {
            find.found.partition_point(|r| r.start < sel.end()) % n
        } else {
            (find.found.partition_point(|r| r.end <= sel.start()) + n - 1) % n
        });
        self.select_find_match()
    }

    /// Replace the selected match, then move on to the next one.
    fn replace_one(&mut self) -> Task<Message> {
        let Some(find) = &self.find else {
            return Task::none();
        };
        let current = find.current.and_then(|i| find.found.get(i)).cloned();
        let selected = self
            .workspace
            .active()
            .and_then(|t| t.doc().selections().as_slice().last().map(|s| s.range()));
        let (Some(range), true) = (current.clone(), current == selected) else {
            return self.find_step(true);
        };
        let matched = self
            .workspace
            .active()
            .and_then(|t| t.doc().buffer().slice(range).ok())
            .unwrap_or_default();
        let replacement = find.replace.as_deref().unwrap_or_default();
        let text = expand_replacement(&matched, &find.query, find.opts, replacement);
        let text = if find.preserve_case {
            preserve_case(&matched, &text)
        } else {
            text
        };
        let edit = self.run(Command::InsertText(text));
        Task::batch([edit, self.find_step(true)])
    }

    /// `--screenshot`: once the window is up and git status is known, capture it.
    fn screenshot(&mut self) -> Option<Task<Message>> {
        let path = self.config.screenshot.clone().filter(|_| {
            !self.shot_requested
                && self.git_checked
                && !self.timeline_loading
                && self.original_loading.is_none()
                && self.first_frame_seen
        })?;
        self.shot_requested = true;
        Some(
            window::latest()
                .and_then(window::screenshot)
                .map(move |shot| Message::ShotSaved(write_ppm(&path, &shot))),
        )
    }

    fn on_frame(&mut self, at: Instant) -> Task<Message> {
        if !self.first_frame_seen {
            self.first_frame_seen = true;
            if self.config.measure {
                println!("first-frame-ms {}", self.started.elapsed().as_millis());
            }
        }
        if self.config.bench_frames == 0 {
            return Task::none();
        }
        self.bench.push(at);
        if self.bench.len() > self.config.bench_frames {
            println!("{}", frame_stats(&self.bench));
            return iced::exit();
        }
        if self.config.bench_open {
            // The folder's text files, in turn: every frame a newly opened one.
            let files = self.bench_files.get_or_insert_with(|| {
                let root = self.explorer.root().to_path_buf();
                let mut files: Vec<PathBuf> = workspace_files(&LocalFs, &root, 500)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| {
                        std::fs::metadata(p).is_ok_and(|m| m.len() < 1 << 20)
                            && !preview::is_binary_document(p)
                            && preview::kind(p) != Some(preview::Kind::Image)
                    })
                    .collect();
                files.sort();
                files
            });
            let Some(next) = files.get(self.bench.len() % files.len().max(1)).cloned() else {
                return Task::none();
            };
            return self.update_inner(Message::PreviewFile(next));
        }
        if self.config.bench_type {
            // A doc change already triggers a redraw; only the edited line repaints.
            if let Some(tab) = self.workspace.active_mut() {
                let _ = execute(tab.doc_mut(), Command::Type("x".into()));
            }
            return Task::none();
        }
        redraw_after(operation::scroll_by(
            editor::scroll_id(self.focused),
            AbsoluteOffset {
                x: 0.0,
                y: self.line_height(),
            },
        ))
    }

    fn view(&self) -> Element<'_, Message> {
        // Benchmarks run fullscreen, where a window has no edges to drag.
        if CUSTOM_TITLE_BAR && !self.maximized && self.config.bench_frames == 0 {
            self.resize_edges(self.view_inner())
        } else {
            self.view_inner()
        }
    }

    fn view_inner(&self) -> Element<'_, Message> {
        let mut parts = vec![self.activity_bar()];
        if self.sidebar {
            parts.push(self.sidebar_view());
        }
        parts.push(container(self.editor_groups()).width(Length::Fill).into());
        if self.secondary {
            parts.push(self.secondary_view());
        }
        // VS Code mirrors the whole strip: side bar next to the editor, activity bar at the edge.
        if self.sidebar_right {
            parts.reverse();
        }
        let middle = row(parts);

        let mut body = column![self.title_bar(), middle.height(Length::Fill)];
        if self.panel {
            body = body.push(self.panel_view());
        }
        // No background fill: the window's clear color is already the editor
        // background (see `theme::iced_theme`), and on the CPU renderer every
        // stacked full-size fill is repainted under scrolled text each frame.
        if self.status_bar {
            body = body.push(self.status_bar());
        }
        let base = container(body);

        if let Some((path, _)) = &self.save_as {
            let input = text_input("Path to save to", path)
                .id(SAVE_AS_INPUT_ID)
                .on_input(Message::SaveAsInput)
                .on_submit(Message::SaveAsSubmit);
            return prompt_overlay(base, "Save As (Enter to save, Esc to cancel)", input);
        }
        if let Some((op, name)) = &self.explorer_prompt {
            let (placeholder, title) = match op {
                ExplorerOp::NewFile(_) => (
                    "File name (a/b.rs makes folders too)",
                    "New File (Enter to create, Esc to cancel)",
                ),
                ExplorerOp::NewFolder(_) => {
                    ("Folder name", "New Folder (Enter to create, Esc to cancel)")
                }
                ExplorerOp::Rename(_) => ("New name", "Rename (Enter to rename, Esc to cancel)"),
            };
            let input = text_input(placeholder, name)
                .id(EXPLORER_INPUT_ID)
                .on_input(Message::ExplorerPromptInput)
                .on_submit(Message::ExplorerPromptSubmit);
            return prompt_overlay(base, title, input);
        }
        if let Some((folder, path)) = &self.open_path {
            let (placeholder, title) = if *folder {
                (
                    "Folder to open",
                    "Open Folder (Enter to open it in this window, Esc to cancel)",
                )
            } else {
                ("File to open", "Open File (Enter to open, Esc to cancel)")
            };
            let input = text_input(placeholder, path)
                .id(OPEN_PATH_INPUT_ID)
                .on_input(Message::OpenPathInput)
                .on_submit(Message::OpenPathSubmit);
            return prompt_overlay(base, title, input);
        }
        if let Some(paths) = &self.confirm_discard {
            let question = match paths.as_slice() {
                [one] => format!(
                    "Are you sure you want to discard changes in '{}'? This is IRREVERSIBLE!",
                    one.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                ),
                many => format!(
                    "Are you sure you want to discard ALL changes in {} files? This is IRREVERSIBLE!",
                    many.len()
                ),
            };
            return confirm_overlay(base, question, "Discard", Message::ConfirmDiscard);
        }
        if let Some((from, dir)) = &self.pending_move {
            let name = |p: &Path| {
                p.file_name().map_or_else(
                    || p.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                )
            };
            let question = format!(
                "Are you sure you want to move '{}' into '{}'? (Enter to move, Esc to cancel)",
                name(from),
                name(dir)
            );
            return confirm_overlay(base, question, "Move", Message::ConfirmMove);
        }
        if let Some((_, message)) = &self.stash_input {
            let input = text_input("Message (optional)", message)
                .id(STASH_INPUT_ID)
                .on_input(Message::StashInput)
                .on_submit(Message::StashSubmit);
            return prompt_overlay(base, "Stash Message (Enter to stash, Esc to cancel)", input);
        }
        if let Some(name) = &self.branch_input {
            let input = text_input("Branch name", name)
                .id(BRANCH_INPUT_ID)
                .on_input(Message::BranchInput)
                .on_submit(Message::BranchSubmit);
            return prompt_overlay(
                base,
                "Create Branch (Enter to create and switch to it, Esc to cancel)",
                input,
            );
        }
        if let Some(path) = &self.vsix {
            let input = text_input("Path to a .vsix file", path)
                .id(VSIX_INPUT_ID)
                .on_input(Message::VsixInput)
                .on_submit(Message::VsixSubmit);
            return prompt_overlay(
                base,
                "Install Extension from VSIX (Enter to install, Esc to cancel)",
                input,
            );
        }
        if let Some(palette) = &self.palette {
            let items = palette.items(self.explorer.root(), &palette_commands());
            let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::ClosePalette);
            let quick = palette.view(
                items,
                Message::PaletteInput,
                Message::PaletteSubmit,
                Message::PalettePick,
            );
            let overlay = column![
                Space::new().height(TITLE_HEIGHT + 4.0),
                container(quick).width(Length::Fill).center_x(Length::Fill)
            ];
            return stack![base, backdrop, overlay].into();
        }
        if let Some(corner) = self.corner {
            let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::Corner(None));
            // Beside its icon at the activity bar's foot, which may be on the right.
            let beside = Space::new().width(ACTIVITY_WIDTH + 4.0);
            let card = self.corner_menu(corner);
            let placed = if self.sidebar_right {
                row![Space::new().width(Length::Fill), card, beside]
            } else {
                row![beside, card]
            };
            let status = if self.status_bar { 22.0 } else { 0.0 };
            let overlay = column![
                Space::new().height(Length::Fill),
                placed,
                Space::new().height(status + 6.0)
            ];
            return stack![base, backdrop, overlay].into();
        }
        if let Some((menu, at)) = &self.context_menu {
            let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::Escape);
            let (items, height) = self.context_items(menu);
            // Inside the window, as VS Code flips a menu that would run off it.
            let x = at.x.min(self.window_size.width - MENU_WIDTH - 8.0).max(0.0);
            let y = at.y.min(self.window_size.height - height - 8.0).max(0.0);
            let overlay = column![
                Space::new().height(y),
                row![Space::new().width(x), menu_card(items)]
            ];
            return stack![base, backdrop, overlay].into();
        }
        let Some(menu) = self.menu else {
            return base.into();
        };
        let x = MENUS
            .iter()
            .position(|(m, _)| *m == menu)
            .map_or(0.0, |i| self.menu_x[i]);
        // Below the title bar, which stays live: another title switches menus at once.
        let backdrop = column![
            Space::new().height(TITLE_HEIGHT),
            mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseMenu)
        ];
        let dropdown = column![
            Space::new().height(TITLE_HEIGHT),
            row![Space::new().width(x), menu_dropdown(menu)]
        ];
        stack![base, backdrop, dropdown].into()
    }

    /// A context menu's rows, and about how tall they are.
    fn context_items(&self, menu: &ContextMenu) -> (Vec<Element<'static, Message>>, f32) {
        // (label, default keys, action); `None` is a separator.
        if let ContextMenu::Scm(path, staged) = menu {
            return self.scm_context_items(path, *staged);
        }
        if let ContextMenu::Terminal(pane) = menu {
            return self.terminal_context_items(*pane);
        }
        let entries: &[Option<(&str, &str, Action)>] = match menu {
            ContextMenu::Scm(..) | ContextMenu::Terminal(_) => &[],
            ContextMenu::Tab(..) => &[
                Some(("Close", "Ctrl+W", Action::CloseTab)),
                Some(("Close Others", "", Action::CloseOtherEditors)),
                Some(("Close to the Right", "", Action::CloseEditorsToRight)),
                Some(("Close Saved", "", Action::CloseSavedEditors)),
                Some(("Close All", "", Action::CloseAllEditors)),
                None,
                Some(("Copy Path", "", Action::CopyPath)),
                Some(("Copy Relative Path", "", Action::CopyRelativePath)),
                Some(("Reveal in Explorer View", "", Action::RevealActiveFile)),
            ],
            ContextMenu::Editor => &[
                Some(("Go to Definition", "F12", Action::GoToDefinition)),
                Some(("Go to References", "Shift+F12", Action::FindReferences)),
                None,
                Some(("Rename Symbol", "F2", Action::RenameSymbol)),
                Some((
                    "Change All Occurrences",
                    "Ctrl+F2",
                    Action::SelectAllOccurrences,
                )),
                Some(("Format Document", "Shift+Alt+F", Action::FormatDocument)),
                Some(("Quick Fix...", "Ctrl+.", Action::QuickFix)),
                None,
                Some(("Cut", "Ctrl+X", Action::Cut)),
                Some(("Copy", "Ctrl+C", Action::Copy)),
                Some(("Paste", "Ctrl+V", Action::Paste)),
                None,
                Some(("Command Palette...", "Ctrl+Shift+P", Action::CommandPalette)),
            ],
            ContextMenu::Explorer(_) => &[
                Some(("New File...", "", Action::ExplorerNewFile)),
                Some(("New Folder...", "", Action::ExplorerNewFolder)),
                None,
                Some(("Cut", "Ctrl+X", Action::ExplorerCutFile)),
                Some(("Copy", "Ctrl+C", Action::ExplorerCopyFile)),
                Some(("Paste", "Ctrl+V", Action::ExplorerPaste)),
                None,
                Some(("Copy Path", "", Action::CopyPath)),
                Some(("Copy Relative Path", "", Action::CopyRelativePath)),
                None,
                Some(("Rename...", "F2", Action::ExplorerRename)),
                Some(("Delete", "Delete", Action::ExplorerDelete)),
            ],
        };
        let mut entries = entries.to_vec();
        if let ContextMenu::Tab(_, id) = menu {
            let label = if self.pinned.contains(id) {
                "Unpin"
            } else {
                "Pin"
            };
            entries.push(None);
            entries.push(Some((label, "Ctrl+K Shift+Enter", Action::PinEditor)));
        }
        let mut height = 8.0;
        let items = entries
            .iter()
            .map(|entry| match *entry {
                Some((label, keys, action)) => {
                    height += 26.0;
                    let keys = self
                        .keymap
                        .keys_for(action)
                        .map_or_else(|| keys.replace("Ctrl+", PRIMARY), |(k, _)| k);
                    menu_row(label.into(), keys, Message::ContextPick(action))
                }
                None => {
                    height += 9.0;
                    menu_separator()
                }
            })
            .collect();
        (items, height)
    }

    /// A terminal's context menu, as `context_items`.
    fn terminal_context_items(&self, pane: Pane) -> (Vec<Element<'static, Message>>, f32) {
        let run = |m: Message| Message::ContextRun(Box::new(m));
        let (copy, paste) = if cfg!(target_os = "macos") {
            ("Cmd+C", "Cmd+V")
        } else {
            ("Ctrl+Shift+C", "Ctrl+Shift+V")
        };
        let mut rows = vec![
            Some(("Copy", copy.to_string(), run(Message::TerminalCopy(pane)))),
            Some((
                "Paste",
                paste.to_string(),
                run(Message::TerminalPasteKey(pane)),
            )),
            Some((
                "Select All",
                String::new(),
                run(Message::TerminalSelectAll(pane)),
            )),
            None,
            Some((
                "New Terminal",
                shortcut_label("Ctrl+Shift+`"),
                run(Message::Action(Action::NewTerminal)),
            )),
        ];
        if self.panel_split.is_none() {
            rows.push(Some((
                "Split Terminal",
                shortcut_label("Ctrl+Shift+5"),
                run(Message::Action(Action::SplitTerminal)),
            )));
        }
        rows.push(Some((
            "Kill Terminal",
            String::new(),
            run(Message::Action(Action::KillTerminal)),
        )));
        let mut height = 8.0;
        let items = rows
            .into_iter()
            .map(|row| match row {
                Some((label, keys, message)) => {
                    height += 26.0;
                    menu_row(label.into(), keys, message)
                }
                None => {
                    height += 9.0;
                    menu_separator()
                }
            })
            .collect();
        (items, height)
    }

    /// A Source Control change's context menu, as `context_items`.
    fn scm_context_items(
        &self,
        path: &Path,
        staged: bool,
    ) -> (Vec<Element<'static, Message>>, f32) {
        let run = |m: Message| Message::ContextRun(Box::new(m));
        let one = vec![path.to_path_buf()];
        let mut rows = vec![
            Some((
                "Open Changes",
                run(Message::OpenChanges(path.to_path_buf(), staged)),
            )),
            Some(("Open File", run(Message::OpenFile(path.to_path_buf())))),
            None,
        ];
        if staged {
            rows.push(Some(("Unstage Changes", run(Message::Unstage(one)))));
        } else {
            rows.push(Some(("Stage Changes", run(Message::Stage(one.clone())))));
            rows.push(Some(("Discard Changes", run(Message::Discard(one)))));
        }
        rows.push(None);
        rows.push(Some(("Copy Path", Message::ContextPick(Action::CopyPath))));
        rows.push(Some((
            "Copy Relative Path",
            Message::ContextPick(Action::CopyRelativePath),
        )));
        let mut height = 8.0;
        let items = rows
            .into_iter()
            .map(|row| match row {
                Some((label, message)) => {
                    height += 26.0;
                    menu_row(label.into(), String::new(), message)
                }
                None => {
                    height += 9.0;
                    menu_separator()
                }
            })
            .collect();
        (items, height)
    }

    /// VS Code's Accounts and Manage (gear) menus.
    fn corner_menu(&self, corner: Corner) -> Element<'static, Message> {
        let act = |label: &str, keys: &str, action: Action| {
            menu_row(label.into(), shortcut_label(keys), Message::Action(action))
        };
        let items = match corner {
            Corner::Manage => vec![
                act("Command Palette...", "Shift+P", Action::CommandPalette),
                act("Settings", ",", Action::OpenSettings),
                act("Extensions", "Shift+X", Action::ShowExtensions),
                menu_separator(),
                act("Themes: Color Theme", "", Action::ColorTheme),
                act("Themes: File Icon Theme", "", Action::FileIconTheme),
                menu_separator(),
                act("Open Settings (JSON)", "", Action::OpenSettingsJson),
            ],
            Corner::Accounts => self.accounts_items(),
        };
        menu_card(items)
    }

    fn accounts_items(&self) -> Vec<Element<'static, Message>> {
        let run = |label: &str, command: &'static str| {
            menu_row(label.into(), String::new(), Message::RunInTerminal(command))
        };
        let Some(accounts) = &self.accounts else {
            return vec![menu_note("Loading accounts…".into(), true)];
        };
        let mut items = vec![menu_note("GITHUB".into(), true)];
        match &accounts.github {
            None => items.push(menu_note(
                "The GitHub CLI (gh) is not installed".into(),
                true,
            )),
            Some(list) if list.is_empty() => {
                items.push(menu_note("Not signed in".into(), true));
                items.push(run("Sign in with GitHub...", "gh auth login"));
            }
            Some(list) => {
                for (name, active) in list {
                    let label = if *active {
                        format!("{name} (active)")
                    } else {
                        name.clone()
                    };
                    items.push(menu_note(label, false));
                }
                items.push(run("Switch Account...", "gh auth switch"));
                items.push(run("Sign in Another Account...", "gh auth login"));
                items.push(run("Sign Out...", "gh auth logout"));
            }
        }
        items.push(menu_separator());
        items.push(menu_note("GIT".into(), true));
        items.push(match &accounts.git {
            Some((name, email)) => menu_note(format!("{name} <{email}>"), false),
            None => menu_note("No user.name / user.email set".into(), true),
        });
        items.push(menu_separator());
        items.push(menu_note("CLAUDE CODE".into(), true));
        match &accounts.claude {
            Some(email) => items.push(menu_note(email.clone(), false)),
            None => {
                items.push(menu_note("Not signed in".into(), true));
                items.push(menu_row(
                    "Open Claude Code to Sign In".into(),
                    String::new(),
                    Message::Action(Action::ShowClaudeCode),
                ));
            }
        }
        items.push(menu_separator());
        items.push(menu_note("AI CHAT".into(), true));
        let ai = self.ai_config();
        let provider = ai.provider.clone().unwrap_or_else(|| "anthropic".into());
        let env = ai.api_key_env.clone().unwrap_or_else(|| {
            if provider == "openai" {
                "OPENAI_API_KEY"
            } else {
                "ANTHROPIC_API_KEY"
            }
            .into()
        });
        let model = ai
            .model
            .clone()
            .map_or(String::new(), |m| format!(" · {m}"));
        items.push(menu_note(format!("{provider}{model}"), false));
        let has_key = std::env::var_os(&env).is_some_and(|v| !v.is_empty());
        items.push(menu_note(
            if has_key {
                format!("API key from ${env}")
            } else {
                format!("No API key: set ${env}")
            },
            true,
        ));
        items.push(menu_row(
            "Chat Settings...".into(),
            String::new(),
            Message::OpenSettingsAt("Chat"),
        ));
        items
    }

    /// Menus left, command center in the middle, layout toggles right.
    fn title_bar(&self) -> Element<'_, Message> {
        let lead: Element<'_, Message> = if CUSTOM_TITLE_BAR {
            container(image(self.logo.clone()).width(16).height(16))
                .center_x(TITLE_LEAD)
                .center_y(TITLE_HEIGHT)
                .into()
        } else {
            Space::new().width(TITLE_LEAD).into()
        };
        let mut menus = row![lead];
        for (menu, label) in MENUS {
            let open = self.menu == Some(menu);
            let hot = open || self.menu_hover == Some(menu);
            let title = container(text(label).size(13).color(theme::colors().title_fg))
                .padding([4.0, MENU_PAD])
                .style(move |_| title_style(hot));
            // Opens on mouse down like VS Code (a button would wait for the release).
            menus = menus.push(
                mouse_area(title)
                    .on_press(Message::OpenMenu(menu))
                    .on_enter(Message::HoverMenu(menu))
                    .on_exit(Message::LeaveMenu),
            );
        }
        let folder = self
            .explorer
            .root()
            .file_name()
            .map_or_else(|| "Verdigris".into(), |n| n.to_string_lossy().into_owned());
        let center = button(
            row![
                icon(glyph::SEARCH, 14).color(theme::colors().description_fg),
                text(folder).size(12).color(theme::colors().fg)
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fixed(380.0))
        .padding([3, 10])
        .on_press(Message::Action(Action::QuickOpen))
        .style(|_, status| button::Style {
            background: Some(Background::Color(
                if matches!(status, button::Status::Hovered) {
                    theme::colors().list_hover
                } else {
                    theme::colors().input_bg
                },
            )),
            text_color: theme::colors().fg,
            border: Border {
                color: theme::colors().input_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });
        // VS Code's layout controls; the side bar icons follow the primary side bar's side.
        let (left, left_off, right, right_off) = (
            glyph::SIDEBAR,
            glyph::SIDEBAR_LEFT_OFF,
            glyph::SIDEBAR_RIGHT,
            glyph::SIDEBAR_RIGHT_OFF,
        );
        let (primary_on, primary_off, second_on, second_off) = if self.sidebar_right {
            (right, right_off, left, left_off)
        } else {
            (left, left_off, right, right_off)
        };
        let control = |glyph: char, on: bool, action: Action, tip: String| {
            tip_button(icon_button(glyph, on, Message::Action(action)), tip)
        };
        let mut toggles = row![
            control(
                glyph::LAYOUT,
                true,
                Action::CustomizeLayout,
                "Customize Layout...".into()
            ),
            control(
                if self.sidebar {
                    primary_on
                } else {
                    primary_off
                },
                self.sidebar,
                Action::ToggleSidebar,
                format!("Toggle Primary Side Bar ({})", shortcut_label("B"))
            ),
            control(
                if self.panel {
                    glyph::PANEL
                } else {
                    glyph::PANEL_OFF
                },
                self.panel,
                Action::TogglePanel,
                format!("Toggle Panel ({})", shortcut_label("J"))
            ),
            control(
                if self.secondary {
                    second_on
                } else {
                    second_off
                },
                self.secondary,
                Action::ToggleSecondarySidebar,
                format!(
                    "Toggle Secondary Side Bar ({})",
                    shortcut_label("Ctrl+Alt+B")
                )
            ),
            Space::new().width(8),
        ]
        .spacing(2);
        if CUSTOM_TITLE_BAR {
            toggles = toggles.push(self.window_controls());
        }
        let bar = row![
            menus.width(Length::Fill).align_y(Alignment::Center),
            center,
            container(toggles)
                .width(Length::Fill)
                .align_x(Alignment::End),
        ]
        .align_y(Alignment::Center);
        let bar = container(bar)
            .height(TITLE_HEIGHT)
            .width(Length::Fill)
            .center_y(TITLE_HEIGHT)
            .style(|_| bottom_bordered(theme::colors().title_bg));
        // Empty title bar: closes an open menu, else drags the window (double-click
        // maximizes), as VS Code's custom title bar does.
        let bar = mouse_area(bar).on_press(Message::TitleBarPress);
        if CUSTOM_TITLE_BAR {
            bar.on_double_click(Message::WindowToggleMaximize).into()
        } else {
            bar.into()
        }
    }

    /// Minimize, maximize/restore and close, VS Code's custom title bar buttons.
    fn window_controls(&self) -> Element<'_, Message> {
        let control = |glyph: char, message: Message, close: bool| {
            button(
                container(icon(glyph, 16).color(theme::colors().title_fg))
                    .center_x(46)
                    .center_y(TITLE_HEIGHT),
            )
            .padding(0)
            .on_press(message)
            .style(move |_, status| {
                let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: hover.then(|| {
                        Background::Color(if close {
                            // VS Code's close hover red.
                            iced::Color::from_rgb8(0xe8, 0x11, 0x23)
                        } else {
                            theme::colors().list_hover
                        })
                    }),
                    text_color: theme::colors().title_fg,
                    ..Default::default()
                }
            })
        };
        row![
            control(glyph::CHROME_MINIMIZE, Message::WindowMinimize, false),
            control(
                if self.maximized {
                    glyph::CHROME_RESTORE
                } else {
                    glyph::CHROME_MAXIMIZE
                },
                Message::WindowToggleMaximize,
                false
            ),
            control(glyph::CHROME_CLOSE, Message::WindowClose, true),
        ]
        .into()
    }

    /// Without system decorations the window resizes from thin strips along
    /// its edges and corners. They frame the content rather than overlay it:
    /// on the CPU renderer a full-window `stack` layer cost ~7% per scrolled frame.
    fn resize_edges<'a>(&self, content: Element<'a, Message>) -> Element<'a, Message> {
        use iced::mouse::Interaction as I;
        use window::Direction as D;
        let grip = |w: Length, h: Length, direction: D, cursor: I| -> Element<'a, Message> {
            mouse_area(
                container(Space::new().width(w).height(h))
                    .style(|_| container::Style::default().background(theme::colors().title_bg)),
            )
            .on_press(Message::WindowResize(direction))
            .interaction(cursor)
            .into()
        };
        let edge = Length::Fixed(RESIZE_EDGE);
        let corner = Length::Fixed(RESIZE_EDGE * 2.0);
        let fill = Length::Fill;
        column![
            row![
                grip(corner, edge, D::NorthWest, I::ResizingDiagonallyDown),
                grip(fill, edge, D::North, I::ResizingVertically),
                grip(corner, edge, D::NorthEast, I::ResizingDiagonallyUp),
            ],
            row![
                grip(edge, fill, D::West, I::ResizingHorizontally),
                content,
                grip(edge, fill, D::East, I::ResizingHorizontally),
            ]
            .height(fill),
            row![
                grip(corner, edge, D::SouthWest, I::ResizingDiagonallyUp),
                grip(fill, edge, D::South, I::ResizingVertically),
                grip(corner, edge, D::SouthEast, I::ResizingDiagonallyDown),
            ],
        ]
        .into()
    }

    fn activity_bar(&self) -> Element<'_, Message> {
        let item = |glyph: char, view: View| {
            let active = self.sidebar && self.view == view;
            let indicator = container(Space::new().width(2).height(24)).style(move |_| {
                if active {
                    theme::filled(theme::colors().activity_indicator)
                } else {
                    container::Style::default()
                }
            });
            let glyph = icon(glyph, 24).color(if active {
                theme::colors().activity_fg
            } else {
                theme::colors().activity_inactive_fg
            });
            button(
                row![
                    indicator,
                    container(glyph).width(Length::Fill).center_x(Length::Fill)
                ]
                .align_y(Alignment::Center),
            )
            .width(ACTIVITY_WIDTH)
            .height(48)
            .padding(0)
            .on_press(Message::ShowView(view))
            .style(|_, _| button::Style {
                background: None,
                text_color: theme::colors().fg,
                ..Default::default()
            })
        };
        let changes = self.repo.as_ref().map_or(0, |r| r.changes.len());
        let scm: Element<'_, Message> = if changes == 0 {
            item(glyph::SOURCE_CONTROL, View::SourceControl).into()
        } else {
            // VS Code's count badge in the icon's lower right.
            let badge = container(
                text(if changes > 99 {
                    "99+".into()
                } else {
                    changes.to_string()
                })
                .size(10)
                .color(theme::colors().badge_fg),
            )
            .padding([1, 5])
            .style(|_| container::Style {
                background: Some(Background::Color(theme::colors().badge_bg)),
                border: Border {
                    radius: 8.0.into(),
                    ..Border::default()
                },
                ..Default::default()
            });
            let corner = container(badge)
                .width(ACTIVITY_WIDTH)
                .height(48)
                .align_x(Alignment::End)
                .align_y(Alignment::End)
                .padding([6, 6]);
            stack![item(glyph::SOURCE_CONTROL, View::SourceControl), corner].into()
        };
        let corner = |glyph: char, corner: Corner, tip: &str| {
            let open = self.corner == Some(corner);
            let toggle = if open { None } else { Some(corner) };
            tip_button(
                button(
                    container(icon(glyph, 24).color(if open {
                        theme::colors().activity_fg
                    } else {
                        theme::colors().activity_inactive_fg
                    }))
                    .center_x(ACTIVITY_WIDTH)
                    .center_y(48),
                )
                .padding(0)
                .on_press(Message::Corner(toggle))
                .style(|_, _| button::Style::default())
                .into(),
                tip.to_string(),
            )
        };
        container(column![
            item(glyph::FILES, View::Explorer),
            item(glyph::SEARCH, View::Search),
            scm,
            item(glyph::EXTENSIONS, View::Extensions),
            Space::new().height(Length::Fill),
            corner(glyph::ACCOUNT, Corner::Accounts, "Accounts"),
            corner(glyph::SETTINGS_GEAR, Corner::Manage, "Manage"),
        ])
        .width(ACTIVITY_WIDTH)
        .height(Length::Fill)
        .style(|_| right_bordered(theme::colors().activity_bg))
        .into()
    }

    fn sidebar_view(&self) -> Element<'_, Message> {
        let (title, body): (&str, Element<'_, Message>) = match self.view {
            View::Explorer => (
                "EXPLORER",
                column![
                    self.explorer.view(
                        // The tree's own selection while it has the keys.
                        if self.explorer_focus {
                            self.explorer_target.as_deref()
                        } else {
                            self.workspace.active().and_then(|t| t.path())
                        },
                        self.repo.as_ref(),
                        self.file_icons(),
                        |path, dir| {
                            if dir {
                                Message::ToggleDir(path)
                            } else {
                                Message::PreviewFile(path)
                            }
                        },
                        |path, event| match event {
                            explorer::RowEvent::Menu(at) => {
                                Message::ContextMenu(ContextMenu::Explorer(path), at)
                            }
                            explorer::RowEvent::DragStart => Message::DragStart(path),
                            // After this event's drop, if any, is handled.
                            explorer::RowEvent::DragEnd => Message::DragEnd,
                            explorer::RowEvent::Drop => Message::DropOn(path),
                        },
                        self.explorer_actions(),
                    ),
                    self.outline_view(),
                    self.timeline_view(),
                ]
                .into(),
            ),
            View::Search => ("SEARCH", self.search_view()),
            View::SourceControl => ("SOURCE CONTROL", self.scm_view()),
            View::Extensions => (
                "EXTENSIONS",
                ext_view::view(
                    &self.market,
                    ext_view::Events {
                        query: Message::ExtQuery,
                        search: Message::ExtSearch,
                        install: Message::ExtInstall,
                        uninstall: Message::ExtUninstall,
                        open_claude: Message::Action(Action::ShowClaudeCode),
                    },
                ),
            ),
        };
        let header = container(text(title).size(11).color(theme::colors().fg)).padding([10, 20]);
        let part = container(column![header, body])
            .width(self.sidebar_width)
            .height(Length::Fill)
            .style(|_| right_bordered(theme::colors().sidebar_bg));
        let edge = if self.sidebar_right {
            Edge::Left
        } else {
            Edge::Right
        };
        Sash::new(part, edge, self.sidebar_width, |w| {
            Message::Resize(Part::Sidebar, w)
        })
        .into()
    }

    /// Source Control view: commit box, then staged and unstaged changes.
    fn scm_view(&self) -> Element<'_, Message> {
        let Some(repo) = &self.repo else {
            return container(
                text("The folder currently open doesn't have a git repository (or git isn't installed).")
                    .size(13)
                    .color(theme::colors().description_fg),
            )
            .padding([4, 20])
            .into();
        };
        let message = text_input("Message (Enter to commit)", &self.commit_message)
            .on_input(Message::CommitInput)
            .on_submit(Message::CommitSubmit)
            .padding([4, 6])
            .size(13)
            .style(input_style);
        let commit = button(
            container(
                row![icon(glyph::CHECK, 14), text("Commit").size(13)]
                    .spacing(6)
                    .align_y(Alignment::Center),
            )
            .center_x(Length::Fill),
        )
        .width(Length::Fill)
        .padding([4, 0])
        .on_press(Message::CommitSubmit)
        .style(|_, status| button::Style {
            background: Some(Background::Color(
                if matches!(status, button::Status::Hovered) {
                    theme::colors().button_hover_bg
                } else {
                    theme::colors().button_bg
                },
            )),
            text_color: theme::colors().button_fg,
            border: Border {
                radius: 2.0.into(),
                ..Border::default()
            },
            ..Default::default()
        });
        let section = |title: &'static str,
                       rows: Vec<(&Path, verdigris_application::ChangeKind)>,
                       staged: bool| {
            let paths: Vec<PathBuf> = rows.iter().map(|(p, _)| p.to_path_buf()).collect();
            let (glyph, all) = if staged {
                (glyph::REMOVE, Message::Unstage(paths.clone()))
            } else {
                (glyph::ADD, Message::Stage(paths.clone()))
            };
            let discard_all = (!staged && !rows.is_empty()).then(|| {
                let asked = self.confirm_discard.as_ref() == Some(&paths);
                tip_button(
                    icon_button(glyph::DISCARD, asked, Message::Discard(paths.clone())),
                    "Discard All Changes".into(),
                )
            });
            let header = row![
                text(format!("{title}  {}", rows.len()))
                    .size(12)
                    .color(theme::colors().fg)
                    .width(Length::Fill),
            ]
            .push(discard_all)
            .push(icon_button(glyph, false, all))
            .align_y(Alignment::Center);
            let mut list = column![container(header).padding([2, 12])];
            for (path, kind) in rows {
                let rel = path.strip_prefix(&repo.root).unwrap_or(path);
                let name = rel
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = rel
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let one = vec![path.to_path_buf()];
                let discard = (!staged).then(|| {
                    let asked = self.confirm_discard.as_ref() == Some(&one);
                    tip_button(
                        icon_button(glyph::DISCARD, asked, Message::Discard(one.clone())),
                        "Discard Changes".into(),
                    )
                });
                let toggle = if staged {
                    Message::Unstage(one)
                } else {
                    Message::Stage(one)
                };
                let label = row![
                    text(name).size(13).color(theme::git_color(kind)),
                    container(
                        text(dir)
                            .size(12)
                            .color(theme::colors().description_fg)
                            .wrapping(text::Wrapping::None)
                    )
                    .width(Length::Fill)
                    .clip(true),
                    text(kind.letter().to_string())
                        .size(12)
                        .color(theme::git_color(kind)),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                let file = path.to_path_buf();
                let label = click_area::right_click(
                    button(label)
                        .width(Length::Fill)
                        .padding([2, 4])
                        .on_press(Message::OpenChanges(path.to_path_buf(), staged))
                        .style(|_, status| theme::flat(false, status, theme::colors().fg)),
                    move |_, at| Message::ContextMenu(ContextMenu::Scm(file.clone(), staged), at),
                );
                list = list.push(
                    row![
                        label,
                        icon_button(
                            glyph::GO_TO_FILE,
                            false,
                            Message::OpenFile(path.to_path_buf())
                        ),
                    ]
                    .push(discard)
                    .push(icon_button(glyph, false, toggle))
                    .padding([0, 12])
                    .align_y(Alignment::Center),
                );
            }
            list
        };
        let mut body = column![
            row![
                container(message).width(Length::Fill),
                tip_button(
                    icon_button(glyph::REPO_PULL, false, Message::Action(Action::GitPull)),
                    "Pull".into()
                ),
                tip_button(
                    icon_button(glyph::REPO_PUSH, false, Message::Action(Action::GitPush)),
                    "Push".into()
                ),
                tip_button(
                    icon_button(glyph::REFRESH, false, Message::GitRefresh),
                    "Refresh".into()
                ),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .padding([0, 12]),
            container(commit).padding([0, 12]),
        ]
        .spacing(8);
        let staged: Vec<_> = repo.staged().collect();
        if !staged.is_empty() {
            body = body.push(section("Staged Changes", staged, true));
        }
        body = body.push(section("Changes", repo.unstaged().collect(), false));
        scrollable(body).height(Length::Fill).into()
    }

    /// Commits that touched the active file (VS Code's Timeline, git source).
    /// Keep the active file's symbols (OUTLINE, breadcrumbs) current: ask its
    /// server when the file or its text changed, one request at a time.
    fn sync_outline(&mut self) {
        if self.outline_request.is_some() {
            return;
        }
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path().map(Path::to_path_buf) else {
            return;
        };
        let version = tab.doc().version();
        if self
            .outline
            .as_ref()
            .is_some_and(|(p, v, _)| *p == path && *v == version)
        {
            return;
        }
        match self.active_client() {
            Some((client, _, _)) => {
                let request = client.document_symbols(&path);
                self.outline_request = Some((request, path, version));
            }
            // No server: say so once, not on every update.
            None => self.outline = Some((path, version, Vec::new())),
        }
    }

    /// A key while the Explorer's tree has the focus; `None` lets it through
    /// (shortcuts with Ctrl/Alt/Cmd still work there).
    fn explorer_key(&mut self, key: &Key, m: Modifiers) -> Option<Task<Message>> {
        let shown = self.sidebar && self.view == View::Explorer;
        let typing_elsewhere = self.find.as_ref().is_some_and(|f| f.focus.is_some())
            || self.search_focus
            || self.explorer_prompt.is_some();
        if !self.explorer_focus || !shown || typing_elsewhere {
            self.explorer_focus &= shown;
            return None;
        }
        if m.command() && !m.shift() && !m.alt() {
            let action = match key {
                Key::Character(c) if c.eq_ignore_ascii_case("c") => Action::ExplorerCopyFile,
                Key::Character(c) if c.eq_ignore_ascii_case("x") => Action::ExplorerCutFile,
                Key::Character(c) if c.eq_ignore_ascii_case("v") => Action::ExplorerPaste,
                _ => return None,
            };
            return Some(self.perform(action));
        }
        if m.control() || m.alt() || m.logo() {
            return None;
        }
        let target = self.explorer_target.clone();
        let task = match key {
            Key::Named(arrow @ (Named::ArrowUp | Named::ArrowDown)) => {
                let down = *arrow == Named::ArrowDown;
                if let Some((path, _)) = self.explorer.step(target.as_deref(), down) {
                    self.explorer_target = Some(path);
                }
                Task::none()
            }
            // Right opens a folder, Left closes it.
            Key::Named(arrow @ (Named::ArrowRight | Named::ArrowLeft)) => {
                if let Some(dir) = target.filter(|p| p.is_dir())
                    && self.explorer.is_open(&dir) == (*arrow == Named::ArrowLeft)
                {
                    self.explorer.toggle(&dir);
                }
                Task::none()
            }
            Key::Named(Named::Enter) => match target {
                Some(dir) if dir.is_dir() => {
                    self.explorer.toggle(&dir);
                    Task::none()
                }
                // A file opens for good, and the editor takes the keys.
                Some(file) => {
                    self.explorer_focus = false;
                    let task = self.open(&file);
                    if self.preview_tab == self.workspace.active().map(|t| t.id()) {
                        self.preview_tab = None;
                    }
                    task
                }
                None => Task::none(),
            },
            Key::Named(Named::F2) => self.perform(Action::ExplorerRename),
            Key::Named(Named::Delete) if m.shift() => {
                self.perform(Action::ExplorerDeletePermanently)
            }
            Key::Named(Named::Delete) => self.perform(Action::ExplorerDelete),
            // Plain typing doesn't reach the editor behind the tree.
            Key::Character(_) | Key::Named(Named::Space | Named::Backspace | Named::Tab) => {
                Task::none()
            }
            _ => return None,
        };
        Some(task)
    }

    /// `explorer.autoReveal`: as the active file changes, the Explorer opens
    /// its folders and selects it (without taking the keys).
    fn sync_reveal(&mut self) {
        if !self.prefs.auto_reveal {
            return;
        }
        let Some(path) = self.workspace.active().and_then(|t| t.path()) else {
            return;
        };
        if self.revealed.as_deref() == Some(path) {
            return;
        }
        let path = path.to_path_buf();
        let root = self.root();
        if path.starts_with(&root) {
            for dir in path
                .ancestors()
                .skip(1)
                .take_while(|d| d.starts_with(&root))
            {
                self.explorer.open_dir(dir);
            }
            if !self.explorer_focus {
                self.explorer_target = Some(path.clone());
            }
        }
        self.revealed = Some(path);
    }

    /// Shift+Arrow in Column Selection Mode: the box grows a line or a column
    /// from where the last one left it, or starts at the primary selection.
    fn box_step(&mut self, (lines, cols): (isize, isize)) -> Task<Message> {
        let Some(tab) = self.workspace.active() else {
            return Task::none();
        };
        let doc = tab.doc();
        let b = doc.buffer();
        let mut now: Vec<(usize, usize)> = doc
            .selections()
            .iter()
            .map(|s| (s.anchor, s.head))
            .collect();
        now.sort_unstable();
        let grid = |offset: usize| {
            let at = b.line_col(offset);
            (
                at.line,
                editor::visual_for_col(&b.line_text(at.line), at.col),
            )
        };
        let (anchor, head) = match &self.box_keys {
            Some((anchor, head, made)) if *made == now => (*anchor, *head),
            _ => {
                let Some(primary) = doc.selections().as_slice().last() else {
                    return Task::none();
                };
                (grid(primary.anchor), grid(primary.head))
            }
        };
        let last_line = b.len_lines().saturating_sub(1);
        let head = (
            head.0.saturating_add_signed(lines).min(last_line),
            head.1.saturating_add_signed(cols),
        );
        let ranges = editor::box_selection(doc, anchor, head);
        let mut made = ranges.clone();
        made.sort_unstable();
        self.box_keys = Some((anchor, head, made));
        self.run(Command::Select(ranges))
    }

    /// Expand Selection with these extra units (the language server's), the
    /// syntax tree's nodes and the word/string/bracket ones.
    fn expand(&mut self, mut nodes: Vec<std::ops::Range<usize>>) -> Task<Message> {
        let now = self.selection_ranges();
        if self.expanded.as_ref() != Some(&now) {
            self.expand_history.clear();
        }
        self.expand_history.push(now);
        if let Some(tab) = self.workspace.active()
            && let Some(language) = tab.path().and_then(|p| self.highlighter.language_for(p))
        {
            nodes.extend(syntax_units(&self.highlighter, language, tab.doc()));
        }
        let task = self.select(Command::ExpandSelection(nodes));
        self.expanded = Some(self.selection_ranges());
        task
    }

    /// The preview tab stays one until it is edited (or closed).
    fn sync_preview_tab(&mut self) {
        if let Some(id) = self.preview_tab
            && self
                .workspace
                .index_of(id)
                .is_none_or(|i| self.workspace.tabs()[i].is_dirty())
        {
            self.preview_tab = None;
        }
    }

    /// Keep the active file's folding ranges current, as `sync_outline` its
    /// symbols; with no server (or none given) indentation folds.
    fn sync_folding(&mut self) {
        if self.folding_request.is_some() {
            return;
        }
        let Some(tab) = self.workspace.active() else {
            return;
        };
        let Some(path) = tab.path().map(Path::to_path_buf) else {
            return;
        };
        let version = tab.doc().version();
        if self
            .folding
            .as_ref()
            .is_some_and(|(p, v)| *p == path && *v == version)
        {
            return;
        }
        // Without a server yet, asked again on a later update.
        if let Some((client, _, _)) = self.active_client() {
            let request = client.folding_ranges(&path);
            self.folding_request = Some((request, path, version));
        }
    }

    /// The Explorer's OUTLINE section, as in VS Code: the active file's
    /// symbols, nested; a click goes there. Its header folds it away.
    fn outline_view(&self) -> Element<'_, Message> {
        let c = theme::colors();
        let chevron = if self.outline_open {
            glyph::CHEVRON_DOWN
        } else {
            glyph::CHEVRON_RIGHT
        };
        let title = button(
            row![
                icon(chevron, 14).color(c.fg),
                text("OUTLINE").size(11).color(c.fg)
            ]
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([4, 4])
        .on_press(Message::ToggleOutline)
        .style(|_, status| theme::flat(false, status, theme::colors().fg));
        // VS Code's Sort By, one click to the next: Position, Name, Category.
        let sort = button(
            text(self.outline_sort.label())
                .size(11)
                .color(c.description_fg),
        )
        .padding([2, 6])
        .on_press(Message::OutlineSort(self.outline_sort.next()))
        .style(|_, status| theme::flat(false, status, theme::colors().fg));
        let header = row![title]
            .push(self.outline_open.then_some(sort))
            .align_y(Alignment::Center);
        if !self.outline_open {
            return container(header)
                .width(Length::Fill)
                .style(|_| top_bordered(theme::colors().sidebar_bg))
                .into();
        }
        let active = self.workspace.active().and_then(|t| t.path());
        let symbols = self
            .outline
            .as_ref()
            .filter(|(p, _, _)| Some(p.as_path()) == active)
            .map(|(_, _, s)| s.as_slice());
        let note = |s: &'static str| {
            container(text(s).size(12).color(theme::colors().description_fg)).padding([2, 20])
        };
        let current = self.symbol_path().last().copied();
        let filter = text_input("Filter", &self.outline_filter)
            .on_input(Message::OutlineFilter)
            .padding([2, 6])
            .size(12)
            .style(input_style);
        let mut list = column![];
        match symbols {
            None if active.is_none() => list = list.push(note("No file selected")),
            None => list = list.push(note("Loading symbols...")),
            Some([]) => {
                list = list.push(note(
                    "The active editor cannot provide outline information.",
                ))
            }
            Some(symbols) => {
                let keep = outline_keep(symbols, &self.outline_filter);
                let order = outline_order(symbols, self.outline_sort);
                for (i, s) in order
                    .into_iter()
                    .map(|i| (i, &symbols[i]))
                    .filter(|(i, _)| keep[*i])
                {
                    let at_cursor = current == Some(i);
                    let (glyph, color) = theme::completion_icon(s.kind);
                    let line = row![
                        Space::new().width(8.0 + s.depth as f32 * 12.0),
                        icon(glyph, 14).color(color),
                        text(s.name.clone())
                            .size(13)
                            .color(theme::colors().fg)
                            .wrapping(text::Wrapping::None),
                        text(s.detail.clone().unwrap_or_default())
                            .size(12)
                            .color(theme::colors().description_fg)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);
                    let target = Target::Line(s.pos.line + 1, s.pos.col + 1);
                    list = list.push(
                        button(container(line).clip(true))
                            .width(Length::Fill)
                            .padding([1, 4])
                            .on_press(Message::PalettePick(target))
                            .style(move |_, status| {
                                theme::flat(at_cursor, status, theme::colors().fg)
                            }),
                    );
                }
            }
        }
        let part = container(column![
            header,
            container(filter).padding([2, 8]),
            scrollable(list).height(Length::Fill)
        ])
        .width(Length::Fill)
        .height(self.outline_height)
        .style(|_| top_bordered(theme::colors().sidebar_bg));
        Sash::new(part, Edge::Top, self.outline_height, |h| {
            Message::Resize(Part::Outline, h)
        })
        .into()
    }

    /// The wrap width in cells for `group`'s editor, or `None` without wrap.
    fn wrap_cols(&self, group: usize, doc: &verdigris_application::Document) -> Option<usize> {
        let on = (self.prefs.word_wrap != prefs::WordWrap::Off) != self.wrap_toggled;
        if !on {
            return None;
        }
        let opts = self.editor_options();
        let gutter = editor::gutter_cols(doc.buffer().len_lines(), opts.line_numbers);
        let width = self.editor_widths.get(&group).copied().unwrap_or(0.0);
        // The scrollbar takes about two cells; unknown widths don't wrap yet.
        let view = (width / opts.char_width) as usize;
        let view = view.checked_sub(gutter + 2).filter(|&c| c > 0);
        let column = self.prefs.word_wrap_column;
        match self.prefs.word_wrap {
            prefs::WordWrap::Column => Some(column),
            prefs::WordWrap::Bounded => Some(view.map_or(column, |v| v.min(column))),
            // On, or Off toggled on.
            _ => view,
        }
    }

    /// Up/Down by visual rows when lines wrap; `None` without wrap (the
    /// editing commands move by lines then).
    /// PageDown / PageUp (Shift: selecting), as VS Code: every cursor moves
    /// a screen's rows less one, and the view scrolls as far, so the cursor
    /// stays where it was on screen.
    fn page(&mut self, down: bool, extend: bool) -> Task<Message> {
        let lh = self.line_height();
        let page = ((self.height / lh).floor() as isize - 1).max(1);
        let step = if down { page } else { -page };
        let Some(tab) = self.workspace.active() else {
            return Task::none();
        };
        let rows = self.rows_for(tab);
        let doc = tab.doc();
        let ranges: Vec<(usize, usize)> = doc
            .selections()
            .iter()
            .map(|s| {
                let head = rows.vertical_by(doc, s.head, step);
                (if extend { s.anchor } else { head }, head)
            })
            .collect();
        let max_top = (rows.count() as f32 * lh - self.height).max(0.0);
        let top = (self.top + step as f32 * lh).clamp(0.0, max_top);
        if let Some(tab) = self.workspace.active_mut()
            && let Err(e) = execute(tab.doc_mut(), Command::Select(ranges))
        {
            self.log(e.to_string());
        }
        self.top = top;
        Task::batch([
            redraw_after(operation::scroll_to(
                editor::scroll_id(self.focused),
                AbsoluteOffset {
                    x: None,
                    y: Some(top),
                },
            )),
            self.scroll_to_cursor(),
        ])
    }

    fn move_by_rows(&mut self, down: bool, extend: bool) -> Option<Task<Message>> {
        let tab = self.workspace.active()?;
        let rows = self.rows_for(tab);
        if !rows.is_wrapped() {
            return None;
        }
        let doc = tab.doc();
        let ranges = doc
            .selections()
            .iter()
            .map(|s| {
                let head = rows.vertical(doc, s.head, down);
                (if extend { s.anchor } else { head }, head)
            })
            .collect();
        Some(self.select(Command::Select(ranges)))
    }

    /// The rows of the active tab as drawn (folds, word wrap).
    fn rows_for(&self, tab: &verdigris_application::Tab) -> std::rc::Rc<editor::Rows> {
        self.rows_in(tab, self.focused)
    }

    /// `rows_for` given only the document: the active tab's.
    fn rows_for_doc(&self, doc: &verdigris_application::Document) -> std::rc::Rc<editor::Rows> {
        match self.workspace.active() {
            Some(tab) if std::ptr::eq(tab.doc(), doc) => self.rows_for(tab),
            _ => std::rc::Rc::new(editor::Rows::new(doc)),
        }
    }

    /// The rows of `tab` in `group`: rebuilt for word wrap only when its text,
    /// the width or its folds changed.
    fn rows_in(&self, tab: &verdigris_application::Tab, group: usize) -> std::rc::Rc<editor::Rows> {
        let doc = tab.doc();
        let Some(cols) = self.wrap_cols(group, doc) else {
            return std::rc::Rc::new(editor::Rows::new(doc));
        };
        let mut cache = self.wrap_layouts.borrow_mut();
        if let Some((v, w, folds, rows)) = cache.get(&tab.id())
            && *v == doc.version()
            && *w == cols
            && folds.as_slice() == doc.folds()
        {
            return rows.clone();
        }
        let rows = std::rc::Rc::new(editor::Rows::wrapped(doc, cols));
        cache.insert(
            tab.id(),
            (doc.version(), cols, doc.folds().to_vec(), rows.clone()),
        );
        rows
    }

    /// The symbols around the active cursor, outermost first (indices into the
    /// active file's outline), when its outline is current.
    fn symbol_path(&self) -> Vec<usize> {
        let Some(tab) = self.workspace.active() else {
            return Vec::new();
        };
        let Some((_, _, symbols)) = self
            .outline
            .as_ref()
            .filter(|(p, _, _)| Some(p.as_path()) == tab.path())
        else {
            return Vec::new();
        };
        let doc = tab.doc();
        let head = doc.selections().as_slice().last().map_or(0, |s| s.head);
        symbol_path(symbols, doc.buffer().line_col(head))
    }

    fn timeline_view(&self) -> Element<'_, Message> {
        let header =
            container(text("TIMELINE").size(11).color(theme::colors().fg)).padding([6, 20]);
        let mut list = column![];
        match (&self.timeline_for, self.repo.is_some()) {
            (_, false) => {}
            (None, true) => {
                list = list.push(
                    container(
                        text("No file selected")
                            .size(12)
                            .color(theme::colors().description_fg),
                    )
                    .padding([2, 20]),
                )
            }
            (Some(_), true) if self.timeline.is_empty() => {
                list = list.push(
                    container(
                        text("No commits for this file")
                            .size(12)
                            .color(theme::colors().description_fg),
                    )
                    .padding([2, 20]),
                )
            }
            (Some(_), true) => {
                for c in &self.timeline {
                    // One line each, as in VS Code; long subjects are clipped.
                    let line = row![
                        container(
                            text(c.subject.clone())
                                .size(13)
                                .color(theme::colors().fg)
                                .wrapping(text::Wrapping::None)
                        )
                        .width(Length::Fill)
                        .clip(true),
                        text(c.when.clone())
                            .size(12)
                            .color(theme::colors().description_fg)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(6);
                    let detail = format!(
                        "{}  {}  {}  {}",
                        &c.hash[..c.hash.len().min(10)],
                        c.author,
                        c.when,
                        c.subject
                    );
                    list = list.push(
                        button(line)
                            .width(Length::Fill)
                            .padding([2, 20])
                            .on_press(Message::ShowInOutput(detail))
                            .style(|_, status| theme::flat(false, status, theme::colors().fg)),
                    );
                }
            }
        }
        let part = container(column![header, scrollable(list).height(Length::Fill)])
            .width(Length::Fill)
            .height(self.timeline_height)
            .style(|_| top_bordered(theme::colors().sidebar_bg));
        Sash::new(part, Edge::Top, self.timeline_height, |h| {
            Message::Resize(Part::Timeline, h)
        })
        .into()
    }

    fn search_view(&self) -> Element<'_, Message> {
        let o = self.search_opts;
        let input = row![
            text_input("Search", &self.search_query)
                .id(SEARCH_INPUT_ID)
                .on_input(Message::SearchInput)
                .on_submit(Message::SearchSubmit)
                .padding([4, 6])
                .size(13)
                .style(input_style),
            option_toggle(
                glyph::CASE_SENSITIVE,
                o.match_case,
                Message::SearchToggle(FindToggle::MatchCase),
                "Match Case",
            ),
            option_toggle(
                glyph::WHOLE_WORD,
                o.whole_word,
                Message::SearchToggle(FindToggle::WholeWord),
                "Match Whole Word",
            ),
            option_toggle(
                glyph::REGEX,
                o.regex,
                Message::SearchToggle(FindToggle::Regex),
                "Use Regular Expression",
            ),
        ]
        .spacing(2)
        .align_y(Alignment::Center);
        let replace = text_input("Replace", &self.replace_text)
            .on_input(Message::ReplaceInput)
            .on_submit(Message::ReplaceAll)
            .padding([4, 6])
            .size(13)
            .style(input_style);
        let replace_all = button(icon(glyph::REPLACE_ALL, 16).color(if self.replace_armed {
            theme::colors().accent
        } else {
            theme::colors().fg
        }))
        .padding([3, 5])
        .on_press_maybe((!self.search_hits.is_empty()).then_some(Message::ReplaceAll))
        .style(|_, status| theme::flat(false, status, theme::colors().fg));
        let mut results = column![];
        let root = self.explorer.root();
        let mut current: Option<&Path> = None;
        for hit in &self.search_hits {
            if current != Some(hit.path.as_path()) {
                current = Some(hit.path.as_path());
                let count = self
                    .search_hits
                    .iter()
                    .filter(|h| h.path == hit.path)
                    .count();
                let rel = hit.path.strip_prefix(root).unwrap_or(&hit.path);
                let name = rel
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = rel
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                results = results.push(
                    container(
                        row![
                            icon(glyph::CHEVRON_DOWN, 14).color(theme::colors().fg),
                            text(name).size(13).color(theme::colors().fg),
                            text(dir)
                                .size(12)
                                .color(theme::colors().description_fg)
                                .width(Length::Fill),
                            container(text(count.to_string()).size(11).color(theme::colors().fg))
                                .padding([0, 6])
                                .style(|_| container::Style {
                                    background: Some(Background::Color(theme::colors().input_bg)),
                                    border: Border {
                                        radius: 8.0.into(),
                                        ..Border::default()
                                    },
                                    ..Default::default()
                                }),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([2, 8]),
                );
            }
            let chars: Vec<char> = hit.text.chars().collect();
            let (a, b) = (
                hit.preview_col.min(chars.len()),
                (hit.preview_col + hit.len).min(chars.len()),
            );
            let part = |r: std::ops::Range<usize>| chars[r].iter().collect::<String>();
            let line = row![
                Space::new().width(28),
                text(part(0..a)).size(13).color(theme::colors().fg),
                container(text(part(a..b)).size(13).color(theme::colors().fg))
                    .style(|_| theme::filled(theme::colors().find_match)),
                text(part(b..chars.len()))
                    .size(13)
                    .color(theme::colors().fg),
            ];
            results = results.push(
                button(line)
                    .width(Length::Fill)
                    .padding([1, 0])
                    .on_press(Message::OpenAt(hit.path.clone(), hit.line, hit.col))
                    .style(|_, status| theme::flat(false, status, theme::colors().fg)),
            );
        }
        // VS Code's "..." (Toggle Search Details): files to include / exclude.
        let details = button(icon(glyph::ELLIPSIS, 14).color(theme::colors().fg))
            .padding([0, 4])
            .on_press(Message::ToggleSearchDetails)
            .style(|_, status| theme::flat(false, status, theme::colors().fg));
        let mut fields = column![
            input,
            row![replace, replace_all]
                .spacing(4)
                .align_y(Alignment::Center),
            row![
                Space::new().width(Length::Fill),
                tip_button(details.into(), "Toggle Search Details".into())
            ],
        ]
        .spacing(4);
        if self.search_details {
            let globs = |label: &'static str, value: &str, on: fn(String) -> Message| {
                column![
                    text(label).size(11).color(theme::colors().description_fg),
                    text_input("e.g. *.rs, src/**", value)
                        .on_input(on)
                        .padding([4, 6])
                        .size(13)
                        .style(input_style),
                ]
                .spacing(2)
            };
            fields = fields
                .push(globs(
                    "files to include",
                    &self.search_include,
                    Message::SearchInclude,
                ))
                .push(globs(
                    "files to exclude",
                    &self.search_exclude,
                    Message::SearchExclude,
                ));
        }
        column![
            container(fields).padding([0, 12]),
            container(
                text(self.search_status.clone())
                    .size(12)
                    .color(theme::colors().description_fg)
            )
            .padding([6, 14]),
            scrollable(results).height(Length::Fill),
        ]
        .into()
    }

    /// The tab shown in `group` (the workspace's active one for the focused group).
    fn group_tab(&self, group: usize) -> Option<&verdigris_application::Tab> {
        if group == self.focused {
            return self.workspace.active();
        }
        let id = self.groups.get(group)?.active?;
        self.workspace.tabs().get(self.workspace.index_of(id)?)
    }

    /// The editor groups side by side (or stacked), split by 1px lines with
    /// a sash to drag: side by side the right edge of each group but the
    /// last, stacked the top edge of each but the first.
    fn editor_groups(&self) -> Element<'_, Message> {
        let one = |g: usize| -> Element<'_, Message> {
            column![self.tab_bar(g), self.breadcrumbs(g), self.editor_area(g)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        if self.groups.len() == 1 {
            return one(0);
        }
        let last = self.groups.len() - 1;
        let mut parts: Vec<Element<'_, Message>> = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            if g > 0 {
                let line = match self.split {
                    SplitAxis::Right => Space::new().width(1).height(Length::Fill),
                    SplitAxis::Down => Space::new().width(Length::Fill).height(1),
                };
                parts.push(
                    container(line)
                        .style(|_| theme::filled(theme::colors().border))
                        .into(),
                );
            }
            let measured: Element<'_, Message> = iced::widget::sensor(one(g))
                .on_show(move |size| Message::GroupArea(g, size))
                .on_resize(move |size| Message::GroupArea(g, size))
                .into();
            let resize = move |px| Message::GroupSize(g, px);
            let part: Element<'_, Message> = match (self.split, g) {
                (SplitAxis::Right, g) if g < last => {
                    let width = group.size.unwrap_or(group.area.width);
                    let sized = container(measured)
                        .width(group.size.map_or(Length::FillPortion(1), Length::Fixed));
                    Sash::new(sized, Edge::Right, width, resize).into()
                }
                (SplitAxis::Down, g) if g > 0 => {
                    let height = group.size.unwrap_or(group.area.height);
                    let sized = container(measured)
                        .height(group.size.map_or(Length::FillPortion(1), Length::Fixed));
                    Sash::new(sized, Edge::Top, height, resize).into()
                }
                _ => container(measured)
                    .width(Length::FillPortion(1))
                    .height(Length::FillPortion(1))
                    .into(),
            };
            parts.push(part);
        }
        match self.split {
            SplitAxis::Right => row(parts).into(),
            SplitAxis::Down => column(parts).into(),
        }
    }

    fn tab_bar(&self, group: usize) -> Element<'_, Message> {
        let mut tabs = row![];
        let shown = self.group_tab(group).map(|t| t.id());
        let ids = self
            .groups
            .get(group)
            .map_or(&[][..], |g| g.tabs.as_slice());
        for &id in ids {
            let Some(tab) = self
                .workspace
                .index_of(id)
                .map(|i| &self.workspace.tabs()[i])
            else {
                continue;
            };
            let active = shown == Some(id);
            // Only the focused group's active tab gets the accent line, as in VS Code.
            let marked = active && group == self.focused;
            // VS Code shows a dot instead of the close button on unsaved tabs,
            // and a pin on pinned ones (a click unpins).
            let pinned = self.pinned.contains(&id);
            let close_glyph = if pinned {
                glyph::PINNED
            } else if tab.is_dirty() {
                glyph::DIRTY
            } else {
                glyph::CLOSE
            };
            let close = button(icon(close_glyph, 14).color(if active {
                theme::colors().tab_active_fg
            } else {
                theme::colors().tab_inactive_fg
            }))
            .padding([1, 2])
            .on_press(if pinned {
                Message::Unpin(id)
            } else {
                Message::CloseTab(group, id)
            })
            .style(|_, status| theme::flat(false, status, theme::colors().fg));
            let file_icon = self
                .file_icons()
                .zip(tab.path())
                .and_then(|(icons, path)| icons.file(path));
            let fg = if active {
                theme::colors().tab_active_fg
            } else {
                theme::colors().tab_inactive_fg
            };
            // VS Code strikes a deleted file's name through and says so.
            let title: Element<'_, Message> = if tab.is_deleted() {
                rich_text::<(), _, _, _>([
                    span(tab.title()).strikethrough(true),
                    span(" (deleted)"),
                ])
                .size(13)
                .color(fg)
                .into()
            } else if self.preview_tab == Some(id) {
                // VS Code's preview tab: its title in italics.
                text(tab.title())
                    .size(13)
                    .color(fg)
                    .font(iced::Font {
                        style: iced::font::Style::Italic,
                        ..iced::Font::DEFAULT
                    })
                    .into()
            } else {
                text(tab.title()).size(13).color(fg).into()
            };
            let label = row![file_icon, title, close]
                .spacing(8)
                .align_y(Alignment::Center);
            // tab.activeBorderTop: a 1px accent line over the active tab only (iced
            // borders wrap all four sides, so it is drawn as its own strip).
            let top = container(Space::new().width(Length::Fill).height(1)).style(move |_| {
                if marked {
                    theme::filled(theme::colors().tab_active_border_top)
                } else {
                    container::Style::default()
                }
            });
            let body = container(label).padding([6, 12]);
            let cell = container(column![top, body].width(Length::Shrink)).style(move |_| {
                theme::filled(if active {
                    theme::colors().tab_active_bg
                } else {
                    theme::colors().tab_inactive_bg
                })
            });
            tabs = tabs.push(click_area::right_click(
                mouse_area(cell)
                    .on_press(Message::ActivateTab(group, id))
                    .on_double_click(Message::PinTab(id))
                    .on_middle_press(Message::CloseTab(group, id)),
                move |_, at| Message::ContextMenu(ContextMenu::Tab(group, id), at),
            ));
        }
        // VS Code's editor actions at the tab bar's right end.
        let mut actions = row![].spacing(2).padding([0, 6]).align_y(Alignment::Center);
        let preview_action = |action: Action| {
            // The group's buttons act on its tab: focus the group first.
            Message::ActionIn(group, action)
        };
        if let Some(path) = self.group_tab(group).and_then(|t| t.path()) {
            let open = self.previews.get(path).copied();
            match preview::kind(path) {
                Some(preview::Kind::Markdown | preview::Kind::Svg) => {
                    actions = actions.push(tip_button(
                        icon_button(
                            glyph::OPEN_PREVIEW,
                            open == Some(Preview::Side),
                            preview_action(Action::OpenPreviewSide),
                        ),
                        "Open Preview to the Side".into(),
                    ));
                    actions = actions.push(tip_button(
                        icon_button(
                            glyph::PREVIEW,
                            open == Some(Preview::Only),
                            preview_action(Action::OpenPreview),
                        ),
                        format!("Toggle Preview ({})", shortcut_label("Shift+V")),
                    ));
                }
                Some(preview::Kind::Html) => {
                    actions = actions.push(tip_button(
                        icon_button(glyph::GLOBE, true, preview_action(Action::OpenExternally)),
                        "Open in Browser".into(),
                    ));
                }
                _ => {}
            }
        }
        if self.group_tab(group).is_some() {
            actions = actions.push(tip_button(
                button(icon(glyph::SPLIT, 16).color(theme::colors().fg))
                    .padding([3, 5])
                    .on_press(Message::ActionIn(group, Action::SplitRight))
                    .style(|_, status| theme::flat(false, status, theme::colors().fg))
                    .into(),
                format!(
                    "Split Editor Right ({})\n[Alt] Split Editor Down",
                    shortcut_label("\\")
                ),
            ));
        }
        container(
            row![
                scrollable(tabs)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::new().width(2).scroller_width(2),
                    ))
                    .width(Length::Fill),
                actions
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .style(|_| theme::filled(theme::colors().tabs_bg))
        .into()
    }

    /// Path of the active file under the workspace root, VS Code's breadcrumbs.
    fn breadcrumbs(&self, group: usize) -> Element<'_, Message> {
        let Some(path) = self.group_tab(group).and_then(|t| t.path()) else {
            return Space::new().height(0).into();
        };
        let root = self.explorer.root();
        let rel = path.strip_prefix(root).unwrap_or(path);
        // Each part is a click away: a folder or the file shows in the Explorer.
        let clickable = |label: Element<'static, Message>, message: Message| {
            mouse_area(label)
                .on_press(message)
                .interaction(iced::mouse::Interaction::Pointer)
        };
        let mut crumbs = row![].spacing(2).align_y(Alignment::Center);
        let mut at = if rel == path {
            PathBuf::new()
        } else {
            root.to_path_buf()
        };
        for (i, part) in rel.iter().enumerate() {
            if i > 0 {
                crumbs = crumbs
                    .push(icon(glyph::CHEVRON_RIGHT, 12).color(theme::colors().breadcrumb_fg));
            }
            at.push(part);
            let label = text(part.to_string_lossy().into_owned())
                .size(12)
                .color(theme::colors().breadcrumb_fg);
            crumbs = crumbs.push(clickable(label.into(), Message::Reveal(at.clone())));
        }
        // Then the symbols around the cursor, as VS Code: `file.rs › impl S › go`.
        let symbols = self.outline.as_ref().map(|(_, _, s)| s.as_slice());
        if group == self.focused
            && let Some(symbols) = symbols
        {
            // A symbol lists the symbols beside it, to pick where to go.
            for i in self.symbol_path() {
                let s = &symbols[i];
                let (glyph, color) = theme::completion_icon(s.kind);
                let label = row![
                    icon(glyph, 12).color(color),
                    text(s.name.clone())
                        .size(12)
                        .color(theme::colors().breadcrumb_fg)
                ]
                .spacing(2)
                .align_y(Alignment::Center);
                crumbs = crumbs
                    .push(icon(glyph::CHEVRON_RIGHT, 12).color(theme::colors().breadcrumb_fg))
                    .push(clickable(label.into(), Message::BreadcrumbSymbol(i)));
            }
        }
        container(crumbs)
            .padding([2, 16])
            .width(Length::Fill)
            .style(|_| theme::filled(theme::colors().editor_bg))
            .into()
    }

    /// Colors for the tab's visible lines, recomputed only when its text changed
    /// or the view scrolled past the highlighted window.
    fn spans_for(&self, tab: &verdigris_application::Tab) -> Option<std::rc::Rc<Highlighted>> {
        let path = tab.path()?;
        let version = tab.doc().version();
        let visible = self.visible_lines(tab, self.top, self.height);
        let mut cache = self.highlights.borrow_mut();
        if let Some((v, hl)) = cache.get(path)
            && *v == version
            && hl.covers(&visible)
        {
            return Some(hl.clone());
        }
        let hl = std::rc::Rc::new(highlight_window(
            &self.highlighter,
            path,
            tab.doc(),
            visible,
        )?);
        cache.insert(path.to_path_buf(), (version, hl.clone()));
        Some(hl)
    }

    /// The lines from the first to the last in view (folded ones between included).
    // LIMIT: syntax highlighting and bracket depths cover the lines a fold hides
    // too, so a view of many folds highlights much of the file.
    fn visible_lines(
        &self,
        tab: &verdigris_application::Tab,
        top: f32,
        height: f32,
    ) -> std::ops::Range<usize> {
        let rows = self.rows_for(tab);
        let (total, lh) = (rows.count(), self.line_height());
        let first = ((top / lh).floor().max(0.0) as usize).min(total);
        let last = (first + (height / lh).ceil() as usize + 2).min(total);
        let lines = tab.doc().buffer().len_lines();
        let end = if last == 0 {
            0
        } else {
            (rows.line(last - 1) + 1).min(lines)
        };
        rows.line(first).min(end)..end
    }

    /// Bracket pair colorization's depths for the lines in view (from `first`),
    /// counted from the top once per version and extended as it scrolls down.
    // LIMIT: off past 5M chars, and an edit rescans from the top to the view;
    // restart from the edited line to make that proportional to the edit.
    /// The visible lines that open a foldable region, when every one shows a
    /// chevron (`editor.showFoldingControls: always`).
    fn foldable_for(&self, tab: &verdigris_application::Tab, top: f32, height: f32) -> Vec<usize> {
        if self.prefs.folding_controls != prefs::FoldingControls::Always {
            return Vec::new();
        }
        let doc = tab.doc();
        self.visible_lines(tab, top, height)
            .filter(|&line| opens_region(doc, line))
            .collect()
    }

    fn depths_for(
        &self,
        tab: &verdigris_application::Tab,
        top: f32,
        height: f32,
    ) -> Option<(usize, Vec<u32>)> {
        let buffer = tab.doc().buffer();
        if !self.prefs.bracket_colors || buffer.len_chars() > 5_000_000 {
            return None;
        }
        let std::ops::Range {
            start: first,
            end: last,
        } = self.visible_lines(tab, top, height);
        let version = tab.doc().version();
        let mut cache = self.bracket_depths.borrow_mut();
        let entry = cache.entry(tab.id()).or_insert((version, Vec::new()));
        if entry.0 != version {
            *entry = (version, Vec::new());
        }
        let known = &mut entry.1;
        if known.len() < last {
            let (from, depth) = match known.pop() {
                Some(depth) => (known.len(), depth),
                None => (0, 0),
            };
            known.extend(buffer.line_bracket_depths(from, depth, last));
        }
        Some((first, known.get(first..last)?.to_vec()))
    }

    /// Gutter markers for the tab, recomputed when its text or the staged copy changed.
    fn changes_for(&self, tab: &verdigris_application::Tab) -> std::rc::Rc<Vec<LineChange>> {
        let Some((path, (generation, Some(original)))) =
            tab.path().and_then(|p| Some((p, self.originals.get(p)?)))
        else {
            return Default::default();
        };
        let version = tab.doc().version();
        let mut cache = self.diffs.borrow_mut();
        if let Some((v, g, changes)) = cache.get(path)
            && (*v, *g) == (version, *generation)
        {
            return changes.clone();
        }
        let changes = std::rc::Rc::new(quick_diff(tab.doc(), original));
        cache.insert(path.to_path_buf(), (version, *generation, changes.clone()));
        changes
    }

    fn editor_area(&self, group: usize) -> Element<'_, Message> {
        let focused = group == self.focused;
        if focused && let Some(state) = &self.keys_ui {
            return keys_view::view(state, &self.keys_rows).map(Message::Keys);
        }
        if focused && let Some(state) = &self.settings_ui {
            let themes: Vec<String> = self.themes.iter().map(|t| t.label.clone()).collect();
            let icons: Vec<(String, String)> = self
                .icon_themes
                .iter()
                .map(|t| (t.id.clone(), t.label.clone()))
                .collect();
            return settings_view::view(state, &self.user_settings, &themes, &icons)
                .map(Message::Settings);
        }
        if focused && let Some(diff) = &self.diff {
            return diff_view(diff, self.diff_inline);
        }
        match self.group_tab(group) {
            Some(tab) if tab.is_viewer() => match tab.path() {
                Some(path) if preview::kind(path) == Some(preview::Kind::Image) => {
                    preview::image_view(path, None)
                }
                Some(path) => preview::binary_view(path),
                None => self.empty_editor(),
            },
            Some(tab) => {
                let editor = self.editor_view(group, tab);
                let editor = match &self.save_conflict {
                    Some(path) if focused && tab.path() == Some(path.as_path()) => {
                        column![conflict_banner(), editor].into()
                    }
                    _ => editor,
                };
                // Completion and hover cards follow the cursor of the focused editor.
                let popups = if focused {
                    self.popups(tab)
                } else {
                    Vec::new()
                };
                let editor = if popups.is_empty() {
                    editor
                } else {
                    stack(std::iter::once(editor).chain(popups)).into()
                };
                let mode = tab.path().and_then(|p| self.previews.get(p)).copied();
                match (mode, self.preview_of(tab)) {
                    (Some(Preview::Only), Some(rendered)) => rendered,
                    (Some(Preview::Side), Some(rendered)) => row![
                        container(editor).width(Length::FillPortion(1)),
                        container(Space::new().width(1).height(Length::Fill))
                            .style(|_| theme::filled(theme::colors().border)),
                        container(rendered).width(Length::FillPortion(1)),
                    ]
                    .into(),
                    _ => editor,
                }
            }
            None => self.empty_editor(),
        }
    }

    /// New File, New Folder and Collapse Folders, at the right of the
    /// Explorer's folder row, as in VS Code.
    fn explorer_actions(&self) -> Element<'_, Message> {
        let action = |glyph: char, action: Action, tip: &str| {
            let b = button(icon(glyph, 16).color(theme::colors().sidebar_fg))
                .padding([1, 3])
                .on_press(Message::Action(action))
                .style(|_, status| theme::flat(false, status, theme::colors().sidebar_fg));
            tip_button(b.into(), tip.to_string())
        };
        row![
            action(glyph::NEW_FILE, Action::ExplorerNewFile, "New File..."),
            action(
                glyph::NEW_FOLDER,
                Action::ExplorerNewFolder,
                "New Folder..."
            ),
            action(
                glyph::COLLAPSE_ALL,
                Action::ExplorerCollapse,
                "Collapse Folders in Explorer"
            ),
        ]
        .spacing(2)
        .into()
    }

    /// The rendered Markdown or SVG of `tab`.
    fn preview_of<'a>(
        &'a self,
        tab: &'a verdigris_application::Tab,
    ) -> Option<Element<'a, Message>> {
        let path = tab.path()?;
        match preview::kind(path)? {
            preview::Kind::Markdown => {
                let (_, _, items) = self.markdown.get(path)?;
                Some(preview::markdown_view(
                    items,
                    path.parent().unwrap_or(Path::new("")),
                    &self.iced_theme,
                ))
            }
            preview::Kind::Svg => {
                let text = tab.doc().buffer().to_string();
                Some(preview::image_view(path, Some(&text)))
            }
            _ => None,
        }
    }

    /// The completion list under the cursor, or the hover card above the word.
    // LIMIT: not clamped to the editor's right edge; long rows are clipped there.
    /// Cards over the text: completions and the rename box under their word,
    /// signature help and hover above.
    fn popups(&self, tab: &verdigris_application::Tab) -> Vec<Element<'_, Message>> {
        let doc = tab.doc();
        let place = |offset: usize, card, height, above| {
            let cell =
                editor::cell_origin(doc, &self.rows_for_doc(doc), offset, self.editor_options());
            let line = self.line_height();
            place_card(
                cell.x,
                cell.y - self.top,
                line,
                self.height,
                card,
                height,
                above,
            )
        };
        let mut layers = Vec::new();
        if let Some(r) = &self.rename {
            let input = text_input("New name", &r.text)
                .id(RENAME_INPUT_ID)
                .on_input(Message::RenameInput)
                .on_submit(Message::RenameSubmit)
                .padding([3, 6])
                .size(13)
                .width(260)
                .style(input_style);
            let card = container(input).padding(2).style(widget_card);
            layers.push(place(r.at, card.into(), 36.0, false));
        }
        if let Some((at, help)) = self
            .signature
            .as_ref()
            .and_then(|s| Some((s.at, s.help.as_ref()?)))
        {
            layers.push(place(at, signature_view(help), 120.0, true));
        } else if let Some((at, text)) = self
            .hover
            .as_ref()
            .and_then(|h| Some((h.at, h.text.as_deref()?)))
        {
            layers.push(place(at, hover_view(text), HOVER_MAX_HEIGHT, true));
        }
        if let Some(c) = self.completion.as_ref().filter(|c| !c.shown.is_empty()) {
            let (card, height) = completion_view(c);
            layers.push(place(c.anchor, card, height, false));
        }
        if let Some(p) = &self.peek {
            let (card, height) = self.peek_view(p);
            layers.push(place(p.at, card, height, false));
        }
        if let Some(find) = &self.find {
            layers.push(find_view(find));
        }
        layers
    }

    fn editor_view<'a>(
        &'a self,
        group: usize,
        tab: &'a verdigris_application::Tab,
    ) -> Element<'a, Message> {
        let (top, height) = if group == self.focused {
            (self.top, self.height)
        } else {
            self.groups
                .get(group)
                .map_or((0.0, self.height), |g| (g.top, g.height.max(self.height)))
        };
        let depths = self.depths_for(tab, top, height);
        let foldable = self.foldable_for(tab, top, height);
        let opts = self.editor_options();
        let rows = self.rows_in(tab, group);
        let editor = editor::view(
            tab.doc(),
            &rows,
            editor::Marks {
                spans: self.spans_for(tab).as_deref(),
                changes: &self.changes_for(tab),
                diagnostics: tab
                    .path()
                    .and_then(|p| self.diagnostics.get(p))
                    .map_or(&[], Vec::as_slice),
                found: self
                    .find
                    .as_ref()
                    .filter(|_| group == self.focused)
                    .map_or(&[], |f| f.found.as_slice()),
                current: self.find.as_ref().and_then(|f| f.current),
                bracket_depths: depths.as_ref().map(|(first, d)| (*first, d.as_slice())),
                foldable: match self.prefs.folding_controls {
                    prefs::FoldingControls::Never => None,
                    _ => Some(&foldable),
                },
            },
            self.editor_options(),
            top,
            height,
            editor::Events {
                id: editor::scroll_id(group),
                scroll: Box::new(move |v| Message::Scrolled(group, v)),
                press: Box::new(move |p, m| Message::EditorPress(group, p, m)),
                drag: Box::new(Message::EditorDrag),
                double: Box::new(move |p| Message::EditorDoubleClick(group, p)),
                triple: Box::new(move |p| Message::EditorTripleClick(group, p)),
                release: Box::new(move |p| Message::EditorRelease(group, p)),
                hover: Box::new(move |p| Message::EditorHover(group, p)),
                unhover: Message::EditorUnhover,
                right: Box::new(move |p, at| Message::EditorRightClick(group, p, at)),
            },
        );
        // Its width, for word wrap.
        let editor: Element<'_, Message> = iced::widget::sensor(editor)
            .on_show(move |size| Message::EditorArea(group, size))
            .on_resize(move |size| Message::EditorArea(group, size))
            .into();
        let sticky = self.sticky_for(tab, top);
        if sticky.is_empty() {
            return editor;
        }
        let tokens = self.sticky_tokens(tab, &sticky);
        let pinned = editor::sticky_view(tab.doc(), &sticky, &tokens, opts, move |line| {
            Message::StickyClick(group, line)
        });
        stack![editor, pinned].into()
    }

    /// Syntax colors for the sticky lines, highlighted on their own (they are
    /// above the highlighted window) and kept while the text and lines stay.
    fn sticky_tokens(
        &self,
        tab: &verdigris_application::Tab,
        lines: &[usize],
    ) -> Vec<Vec<(std::ops::Range<usize>, verdigris_application::TokenKind)>> {
        let Some(path) = tab.path() else {
            return Vec::new();
        };
        let key = (tab.id(), tab.doc().version(), lines.to_vec());
        let mut cache = self.sticky_highlights.borrow_mut();
        if let Some((k, tokens)) = cache.as_ref()
            && *k == key
        {
            return tokens.clone();
        }
        let tokens: Vec<_> = lines
            .iter()
            .map(|&line| {
                highlight_window(&self.highlighter, path, tab.doc(), line..line + 1)
                    .map_or_else(Vec::new, |h| h.line(line).to_vec())
            })
            .collect();
        *cache = Some((key, tokens.clone()));
        tokens
    }

    /// The sticky lines over the editor scrolled to `top`: the blocks around
    /// the first line the pinned ones leave in view.
    fn sticky_for(&self, tab: &verdigris_application::Tab, top: f32) -> Vec<usize> {
        const MAX: usize = 5;
        if !self.prefs.sticky_scroll || top <= 0.0 {
            return Vec::new();
        }
        let doc = tab.doc();
        let rows = self.rows_for_doc(doc);
        let first = (top / self.line_height()).ceil() as usize;
        // The language server's symbols when it gave some, else indentation.
        let symbols = self
            .outline
            .as_ref()
            .filter(|(path, _, symbols)| tab.path() == Some(path.as_path()) && !symbols.is_empty())
            .map(|(_, _, symbols)| symbols.as_slice());
        let sticky = |line: usize| match symbols {
            Some(symbols) => editor::sticky_from_symbols(symbols, line, MAX),
            None => editor::sticky_lines(doc, line, MAX),
        };
        let lines = sticky(rows.line(first));
        // The pinned lines hide as many below them: look past those once.
        let below = sticky(rows.line(first + lines.len()));
        if below.len() > lines.len() {
            below
        } else {
            lines
        }
    }

    fn empty_editor(&self) -> Element<'_, Message> {
        let hint = |label: &'static str, keys: String| {
            row![
                text(label)
                    .size(13)
                    .color(theme::colors().description_fg)
                    .width(170)
                    .align_x(Alignment::End),
                text(keys).size(13).color(theme::colors().fg),
            ]
            .spacing(16)
        };
        let hints = column![
            hint("Show All Commands", format!("{PRIMARY}Shift+P")),
            hint("Go to File", format!("{PRIMARY}P")),
            hint("Find in Files", format!("{PRIMARY}Shift+F")),
            hint("Toggle Side Bar", format!("{PRIMARY}B")),
            hint("New File", format!("{PRIMARY}N")),
        ]
        .spacing(10);
        // The mark in a faint mix of text and background, so it suits light and
        // dark themes. Mixed here: the renderer's SVG tint ignores alpha.
        let mark = iced::widget::svg(iced::widget::svg::Handle::from_memory(MARK_SVG))
            .width(166)
            .height(180)
            .style(|_, _| {
                let c = theme::colors();
                iced::widget::svg::Style {
                    color: Some(theme::mix(c.editor_bg, c.fg, 0.12)),
                }
            });
        container(column![mark, hints].spacing(48).align_x(Alignment::Center))
            .center(Length::Fill)
            .style(|_| theme::filled(theme::colors().editor_bg))
            .into()
    }

    fn panel_view(&self) -> Element<'_, Message> {
        let (errors, warnings) = problem_counts(&self.diagnostics);
        let tab = |label: String, underline: f32, tab: PanelTab| {
            let on = self.panel_tab == tab;
            let mut title = column![text(label).size(11).color(if on {
                theme::colors().panel_title_fg
            } else {
                theme::colors().panel_title_inactive_fg
            })]
            .spacing(4);
            if on {
                title = title.push(
                    container(Space::new().width(underline).height(1))
                        .style(|_| theme::filled(theme::colors().panel_title_border)),
                );
            }
            mouse_area(title).on_press(Message::ShowPanel(tab))
        };
        let count = errors + warnings;
        let header = row![
            tab(
                if count > 0 {
                    format!("PROBLEMS  {count}")
                } else {
                    "PROBLEMS".into()
                },
                if count > 0 { 82.0 } else { 62.0 },
                PanelTab::Problems
            ),
            tab("OUTPUT".into(), 52.0, PanelTab::Output),
            tab("REFERENCES".into(), 78.0, PanelTab::References),
            tab("TERMINAL".into(), 64.0, PanelTab::Terminal),
            Space::new().width(Length::Fill),
            self.terminal_tools(),
            icon_button(glyph::CLOSE, false, Message::Action(Action::TogglePanel))
        ]
        .spacing(20)
        .align_y(Alignment::Start);
        let body: Element<'_, Message> = match self.panel_tab {
            PanelTab::Output => scrollable(column(
                self.output
                    .iter()
                    .map(|l| editor::mono(l.clone()).color(theme::colors().fg).into()),
            ))
            .anchor_bottom()
            .height(Length::Fill)
            .width(Length::Fill)
            .into(),
            PanelTab::Problems => scrollable(self.problems_view())
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
            PanelTab::References => scrollable(self.references_view())
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
            PanelTab::Terminal if self.panel_split.is_some() => row![
                self.terminal_view(Pane::Panel),
                container(Space::new().width(1).height(Length::Fill))
                    .style(|_| theme::filled(theme::colors().border)),
                self.terminal_view(Pane::PanelSplit),
            ]
            .spacing(6)
            .into(),
            PanelTab::Terminal => self.terminal_view(Pane::Panel),
        };
        let part = container(column![header, body].spacing(6))
            .padding([6, 16])
            .height(self.panel_height)
            .width(Length::Fill)
            .style(|_| top_bordered(theme::colors().panel_bg));
        Sash::new(part, Edge::Top, self.panel_height, |h| {
            Message::Resize(Part::Panel, h)
        })
        .into()
    }

    /// On the TERMINAL tab: the terminals (when there are several), New and Kill.
    fn terminal_tools(&self) -> Element<'_, Message> {
        if self.panel_tab != PanelTab::Terminal {
            return Space::new().into();
        }
        let mut tools = row![].spacing(4).align_y(Alignment::Center);
        if self.panel_terms.len() > 1 {
            let name = self.shell_name();
            for (i, _) in self.panel_terms.iter().enumerate() {
                let on = i == self.panel_active;
                tools = tools.push(
                    button(text(format!("{}: {name}", i + 1)).size(11))
                        .padding([1, 6])
                        .on_press(Message::SelectTerminal(i))
                        .style(move |_, status| theme::flat(on, status, theme::colors().fg)),
                );
            }
        }
        tools
            .push(tip_button(
                icon_button(glyph::ADD, false, Message::Action(Action::NewTerminal)),
                format!("New Terminal ({})", shortcut_label("Ctrl+Shift+`")),
            ))
            .push(tip_button(
                icon_button(glyph::SPLIT, false, Message::Action(Action::SplitTerminal)),
                format!("Split Terminal ({SPLIT_TERMINAL_KEYS})"),
            ))
            .push(tip_button(
                icon_button(glyph::TRASH, false, Message::Action(Action::KillTerminal)),
                "Kill Terminal".into(),
            ))
            .into()
    }

    fn terminal_view(&self, pane: Pane) -> Element<'_, Message> {
        let focused = self.focus_pane == Some(pane);
        let ended = match pane {
            Pane::Panel | Pane::PanelSplit => {
                "The terminal process exited. Press any key to start a new one."
            }
            Pane::Claude => "Claude Code exited. Press any key to start it again.",
        };
        let body: Element<'_, Message> = match self.pane_term(pane) {
            Some(term) => {
                let screen = term_view::view(term, focused);
                if term.exited() {
                    column![
                        screen,
                        text(ended).size(12).color(theme::colors().description_fg)
                    ]
                    .into()
                } else {
                    screen
                }
            }
            None => text("Starting…")
                .size(12)
                .color(theme::colors().description_fg)
                .into(),
        };
        let text_area = click_area::ClickArea::new(
            container(body).width(Length::Fill).height(Length::Fill),
            move |p, _| Message::TerminalPress(pane, p),
            move |p| Message::TerminalDrag(pane, p),
            move |p| Message::TerminalDouble(pane, p),
        );
        let area = mouse_area(
            container(text_area)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| theme::filled(theme::colors().terminal_bg)),
        )
        .on_press(Message::TerminalFocus(pane))
        .on_scroll(move |delta| {
            let lines = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. } => y * 3.0,
                iced::mouse::ScrollDelta::Pixels { y, .. } => y / editor::LINE_HEIGHT,
            };
            Message::TerminalScroll(pane, lines)
        })
        .interaction(iced::mouse::Interaction::Text);
        let area = click_area::right_click(area, move |_, at| {
            Message::ContextMenu(ContextMenu::Terminal(pane), at)
        });
        iced::widget::sensor(area)
            .on_show(move |size| Message::TerminalArea(pane, size))
            .on_resize(move |size| Message::TerminalArea(pane, size))
            .into()
    }

    /// The secondary side bar: Chat and Claude Code, as tabs over one view.
    fn secondary_view(&self) -> Element<'_, Message> {
        let c = theme::colors();
        let tab = |label: &'static str, view: Secondary| {
            let on = self.secondary_view == view;
            let mut title = column![text(label).size(11).color(if on {
                c.panel_title_fg
            } else {
                c.panel_title_inactive_fg
            })]
            .spacing(4);
            if on {
                title = title.push(
                    container(Space::new().width(label.len() as f32 * 7.0).height(1))
                        .style(|_| theme::filled(theme::colors().panel_title_border)),
                );
            }
            mouse_area(title).on_press(Message::ShowSecondary(view))
        };
        let header = row![
            tab("CHAT", Secondary::Chat),
            tab("CLAUDE CODE", Secondary::Claude),
            Space::new().width(Length::Fill),
            icon_button(
                glyph::CLOSE,
                false,
                Message::Action(Action::ToggleSecondarySidebar)
            )
        ]
        .spacing(16)
        .align_y(Alignment::Start)
        .padding([8, 12]);
        let body: Element<'_, Message> = match self.secondary_view {
            Secondary::Chat => self.chat_view(),
            Secondary::Claude if self.claude_missing => container(
                column![
                    text("Claude Code isn't installed (no `claude` on PATH).")
                        .size(13)
                        .color(c.sidebar_fg),
                    text(
                        "Install the CLI, then open this view again:\n\
                         npm install -g @anthropic-ai/claude-code\n\
                         or see https://docs.claude.com/en/docs/claude-code"
                    )
                    .size(12)
                    .color(c.description_fg),
                ]
                .spacing(8),
            )
            .padding([4, 12])
            .into(),
            Secondary::Claude => {
                let terminal = self
                    .claude
                    .terminal
                    .then(|| self.terminal_view(Pane::Claude));
                claude_view::view(
                    &self.claude,
                    self.active_file_name()
                        .filter(|_| self.workspace.active().is_some()),
                    terminal,
                    claude_view::Events {
                        input: Message::ClaudeInput,
                        send: Message::ClaudeSend,
                        stop: Message::ClaudeStop,
                        new_session: Message::ClaudeNew,
                        history: Message::ClaudeHistory,
                        mode: Message::ClaudeMode,
                        model: Message::ClaudeModel,
                        toggle_file: Message::ClaudeToggleFile,
                        toggle_terminal: Message::ClaudeToggleTerminal,
                        toggle_tool: Message::ClaudeToggleTool,
                        answer: Message::ClaudeAnswer,
                    },
                )
            }
        };
        let part = container(column![header, body])
            .width(self.secondary_width)
            .height(Length::Fill)
            .style(|_| right_bordered(theme::colors().sidebar_bg));
        // The edge facing the editor is the one to drag.
        let edge = if self.sidebar_right {
            Edge::Right
        } else {
            Edge::Left
        };
        Sash::new(part, edge, self.secondary_width, |w| {
            Message::Resize(Part::Secondary, w)
        })
        .into()
    }

    /// Problems panel: one row per diagnostic, click to jump to it.
    // LIMIT: flat list (VS Code groups by file) and capped at 500 rows.
    fn problems_view(&self) -> Element<'_, Message> {
        let list = problems(&self.diagnostics);
        if list.is_empty() {
            let note = if self.lsp.is_empty() {
                "No problems. Diagnostics come from a language server, started when a file it serves is opened."
            } else {
                "No problems have been detected in the workspace."
            };
            return text(note)
                .size(12)
                .color(theme::colors().description_fg)
                .into();
        }
        let root = self.explorer.root();
        let mut rows = column![];
        for (path, d) in list.into_iter().take(500) {
            let (glyph, color) = match d.severity {
                Severity::Error => (glyph::ERROR, theme::colors().error),
                Severity::Warning => (glyph::WARNING, theme::colors().warning),
                Severity::Information | Severity::Hint => (glyph::INFO, theme::colors().info),
            };
            let place = format!(
                "{}{}  [Ln {}, Col {}]",
                d.source
                    .as_deref()
                    .map_or(String::new(), |s| format!("{s}  ")),
                path.strip_prefix(root).unwrap_or(path).display(),
                d.range.start.line + 1,
                d.range.start.col + 1
            );
            let line = row![
                icon(glyph, 14).color(color),
                text(d.message.lines().next().unwrap_or_default().to_string())
                    .size(13)
                    .color(theme::colors().fg)
                    .wrapping(text::Wrapping::None),
                text(place)
                    .size(12)
                    .color(theme::colors().description_fg)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            rows = rows.push(
                button(container(line).clip(true))
                    .width(Length::Fill)
                    .padding([1, 4])
                    .on_press(Message::OpenAt(
                        path.to_path_buf(),
                        d.range.start.line,
                        d.range.start.col,
                    ))
                    .style(|_, status| theme::flat(false, status, theme::colors().fg)),
            );
        }
        rows.into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let item = |s: String| text(s).size(12).color(theme::colors().status_fg);
        // A status bar entry that opens a picker, as VS Code's do.
        let status_button = |label: String, action: Action| {
            button(text(label).size(12).color(theme::colors().status_fg))
                .padding([0, 4])
                .on_press(Message::Action(action))
                .style(|_, status| theme::flat(false, status, theme::colors().status_fg))
        };
        // Branch, like VS Code's status bar; clicking opens Source Control.
        let branch: Element<'_, Message> = match &self.repo {
            Some(repo) => button(
                row![
                    icon(glyph::BRANCH, 14).color(theme::colors().status_fg),
                    item(repo.branch.clone().unwrap_or_else(|| "(detached)".into()))
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([0, 4])
            .on_press(Message::Action(Action::GitCheckout))
            .style(|_, status| theme::flat(false, status, theme::colors().status_fg))
            .into(),
            None => Space::new().width(0).into(),
        };
        // VS Code's sync item: ↓behind ↑ahead (pull then push), or Publish Branch.
        let sync: Element<'_, Message> = match &self.repo {
            Some(_) if self.git_busy.is_some() => row![
                icon(glyph::SYNC, 14).color(theme::colors().status_fg),
                item(format!("{}…", self.git_busy.unwrap_or_default()))
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            Some(repo) if repo.upstream.is_some() => tip_button(
                button(
                    row![
                        icon(glyph::SYNC, 14).color(theme::colors().status_fg),
                        item(format!("{}↓ {}↑", repo.behind, repo.ahead))
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .padding([0, 4])
                .on_press(Message::Action(Action::GitSync))
                .style(|_, status| theme::flat(false, status, theme::colors().status_fg))
                .into(),
                "Synchronize Changes (pull, then push)".into(),
            ),
            Some(repo) if repo.branch.is_some() => tip_button(
                button(icon(glyph::CLOUD_UPLOAD, 14).color(theme::colors().status_fg))
                    .padding([0, 4])
                    .on_press(Message::Action(Action::GitPush))
                    .style(|_, status| theme::flat(false, status, theme::colors().status_fg))
                    .into(),
                "Publish Branch".into(),
            ),
            _ => Space::new().width(0).into(),
        };
        let (errors, warnings) = problem_counts(&self.diagnostics);
        let problems = button(
            row![
                icon(glyph::ERROR, 14).color(theme::colors().status_fg),
                item(errors.to_string()),
                icon(glyph::WARNING, 14).color(theme::colors().status_fg),
                item(warnings.to_string()),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 4])
        .on_press(Message::ShowPanel(PanelTab::Problems))
        .style(|_, status| theme::flat(false, status, theme::colors().status_fg));
        let mut right = row![].spacing(18);
        if let Some(tab) = self.workspace.active() {
            let doc = tab.doc();
            let sels = doc.selections().as_slice();
            let LineCol { line, col } = sels.last().map_or(LineCol { line: 0, col: 0 }, |s| {
                doc.buffer().line_col(s.head)
            });
            let selected: usize = sels.iter().map(|s| s.end() - s.start()).sum();
            let position = match (sels.len(), selected) {
                (n, _) if n > 1 => format!("{n} selections"),
                (_, 0) => format!("Ln {}, Col {}", line + 1, col + 1),
                (_, chars) => format!("Ln {}, Col {} ({chars} selected)", line + 1, col + 1),
            };
            let eol = match doc.line_ending() {
                LineEnding::Lf => "LF",
                LineEnding::CrLf => "CRLF",
            };
            if self.column_mode {
                right = right.push(status_button(
                    "Column Selection".into(),
                    Action::ToggleColumnSelection,
                ));
            }
            right = right
                .push(item(position))
                .push(status_button(
                    match self.indent() {
                        (true, size) => format!("Spaces: {size}"),
                        (false, size) => format!("Tab Size: {size}"),
                    },
                    Action::IndentationPicker,
                ))
                .push(item("UTF-8".into()))
                .push(status_button(eol.into(), Action::LineEndingPicker))
                .push(item(language(tab.path()).into()));
        }
        container(
            row![
                branch,
                sync,
                problems,
                // One line, clipped: server messages can be long.
                container(
                    item(self.message.lines().next().unwrap_or_default().to_string())
                        .wrapping(text::Wrapping::None)
                )
                .width(Length::Fill)
                .clip(true),
                right
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([2, 10])
        .height(22)
        .width(Length::Fill)
        .style(|_| top_bordered(theme::colors().status_bg))
        .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = keyboard::listen().map(Message::Key);
        // Text inputs capture Escape, so it is also read from the raw event stream.
        let escape = event::listen_with(|event, _status, _window| match event {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                ..
            }) => Some(Message::Escape),
            _ => None,
        });
        let wants_frames = (self.config.measure && !self.first_frame_seen)
            || (self.config.screenshot.is_some() && !self.shot_requested)
            || (self.config.bench_frames > 0);
        let unfocused = event::listen_with(|event, _status, _window| match event {
            iced::Event::Window(window::Event::Unfocused) => Some(Message::WindowUnfocused),
            // Files dragged in from the system; nothing while they only hover.
            iced::Event::Window(window::Event::FileDropped(path)) => {
                Some(Message::FileDropped(path))
            }
            _ => None,
        });
        let mut subs = vec![
            keys,
            escape,
            unfocused,
            window::close_requests().map(Message::CloseRequested),
        ];
        subs.push(window::resize_events().map(|(id, size)| Message::WindowResized(id, size)));
        if wants_frames {
            subs.push(window::frames().map(Message::Frame));
        }
        Subscription::batch(subs)
    }
}

/// A one-line prompt under the title bar, like VS Code's quick input.
fn prompt_overlay<'a>(
    base: impl Into<Element<'a, Message>>,
    title: &'a str,
    input: iced::widget::TextInput<'a, Message>,
) -> Element<'a, Message> {
    card_overlay(
        base,
        column![
            text(title).size(12).color(theme::colors().description_fg),
            input.padding([4, 8]).size(13).style(input_style)
        ]
        .spacing(6)
        .into(),
    )
}

/// Move a dropped Explorer entry into `dir`, off the UI thread.
fn move_entry(from: PathBuf, dir: PathBuf) -> Task<Message> {
    blocking(
        async move {
            let to = verdigris_application::paste(&LocalFs, &from, &dir, true)
                .map_err(|e| e.to_string());
            (from, to)
        },
        |(from, to)| Message::Pasted(from, true, to),
    )
}

/// A question under the title bar with its buttons (Escape or a click
/// outside cancels).
fn confirm_overlay<'a>(
    base: impl Into<Element<'a, Message>>,
    question: String,
    yes: &'a str,
    on_answer: fn(bool) -> Message,
) -> Element<'a, Message> {
    let answer = |label: &'a str, yes: bool| {
        button(text(label).size(13))
            .padding([4, 12])
            .on_press(on_answer(yes))
            .style(move |_, status| theme::flat(yes, status, theme::colors().fg))
    };
    card_overlay(
        base,
        column![
            text(question).size(13).color(theme::colors().fg),
            row![
                Space::new().width(Length::Fill),
                answer(yes, true),
                answer("Cancel", false)
            ]
            .spacing(8)
        ]
        .spacing(10)
        .into(),
    )
}

/// A card under the title bar over everything, as VS Code's quick input.
fn card_overlay<'a>(
    base: impl Into<Element<'a, Message>>,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let backdrop =
        mouse_area(Space::new().width(Length::Fill).height(Length::Fill)).on_press(Message::Escape);
    let card = container(content)
        .padding(8)
        .width(600)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::colors().quick_input_bg)),
            border: Border {
                color: theme::colors().widget_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });
    let overlay = column![
        Space::new().height(TITLE_HEIGHT + 4.0),
        container(card).width(Length::Fill).center_x(Length::Fill)
    ];
    stack![base.into(), backdrop, overlay].into()
}

/// settings.json keys: VS Code's theme name, plus where a non-bundled theme
/// lives so startup needn't scan every extension to find it.
const THEME_KEY: &str = "workbench.colorTheme";
const THEME_PATH_KEY: &str = "verdigris.colorThemePath";
const THEME_KIND_KEY: &str = "verdigris.colorThemeKind";

/// Records `entry` as the color theme in the settings file at `path`.
fn save_theme_setting(path: &Path, entry: &ThemeEntry) -> Result<(), String> {
    let mut settings = UserSettings::load(path);
    settings.set(THEME_KEY, Some(&entry.label));
    match &entry.source {
        ThemeSource::File(file) => {
            settings.set(THEME_PATH_KEY, Some(&file.to_string_lossy()));
            settings.set(THEME_KIND_KEY, Some(entry.kind.ui_theme()));
        }
        ThemeSource::Builtin(_) => {
            settings.set(THEME_PATH_KEY, None);
            settings.set(THEME_KIND_KEY, None);
        }
    }
    settings.save().map_err(|e| e.to_string())
}

/// The theme settings.json asks for; Dark Modern if none (or an unknown one).
fn saved_theme(settings: &UserSettings) -> ThemeEntry {
    let Some(label) = settings.get(THEME_KEY) else {
        return verdigris_extensions::default_theme();
    };
    if let Some(path) = settings.get(THEME_PATH_KEY) {
        return ThemeEntry {
            label: label.to_string(),
            kind: settings
                .get(THEME_KIND_KEY)
                .and_then(ThemeKind::from_ui_theme)
                .unwrap_or_default(),
            source: ThemeSource::File(PathBuf::from(path)),
            extension: String::new(),
        };
    }
    verdigris_extensions::builtin_themes()
        .into_iter()
        .find(|t| t.label == label)
        .unwrap_or_else(verdigris_extensions::default_theme)
}

/// settings.json keys for the file icon theme: VS Code's id, plus its file.
const ICON_KEY: &str = "workbench.iconTheme";
const ICON_PATH_KEY: &str = "verdigris.iconThemePath";

fn save_icon_setting(path: &Path, entry: Option<&IconThemeEntry>) -> Result<(), String> {
    let mut settings = UserSettings::load(path);
    settings.set(ICON_KEY, entry.map(|e| e.id.as_str()));
    let file = entry.map(|e| e.path.to_string_lossy().into_owned());
    settings.set(ICON_PATH_KEY, file.as_deref());
    settings.save().map_err(|e| e.to_string())
}

/// The icon theme settings.json names, if its file is recorded.
fn saved_icon_theme(settings: &UserSettings) -> Option<IconThemeEntry> {
    let id = settings.get(ICON_KEY)?;
    let path = settings.get(ICON_PATH_KEY)?;
    Some(IconThemeEntry {
        id: id.to_string(),
        label: id.to_string(),
        path: PathBuf::from(path),
        extension: String::new(),
    })
}

/// The picker to open after installing the extension in `dir`: color themes
/// first, else file icon themes.
fn theme_picker_for(dir: &Path) -> Option<Action> {
    if verdigris_extensions::extension_themes(dir).is_ok_and(|t| !t.is_empty()) {
        Some(Action::ColorTheme)
    } else if verdigris_extensions::extension_icon_themes(dir).is_ok_and(|t| !t.is_empty()) {
        Some(Action::FileIconTheme)
    } else {
        None
    }
}

/// An open theme picker and the theme it restores when dismissed.
#[derive(Debug, Clone)]
enum QuickPick {
    ColorTheme(ThemeEntry),
    IconTheme(Option<(IconThemeEntry, Arc<IconTheme>)>),
    Layout,
    ClaudeHistory(Vec<verdigris_ai::claude_code::SessionSummary>),
    ClaudeModel,
    /// Find All References' results, in the order shown.
    References(Vec<verdigris_application::Location>),
    /// Checkout to...: "Create new branch..." then these.
    Branches(Vec<verdigris_application::Branch>),
    /// Quick Fix: the actions, in the order shown.
    CodeActions(Vec<verdigris_application::CodeAction>),
    /// Open Recent: the folders, in the order shown.
    Recent(Vec<PathBuf>),
    /// A breadcrumb's symbols: where each one shown is, (line, col).
    Symbols(Vec<(usize, usize)>),
    Stashes(StashPick, Vec<verdigris_application::Stash>),
    Indentation,
    LineEnding,
}

/// The status bar indentation picker's choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndentChoice {
    Use { spaces: bool },
    Size(usize),
    Convert { spaces: bool },
}

const INDENT_CHOICES: [(&str, IndentChoice); 7] = [
    ("Indent Using Spaces", IndentChoice::Use { spaces: true }),
    ("Indent Using Tabs", IndentChoice::Use { spaces: false }),
    ("Tab Size: 2", IndentChoice::Size(2)),
    ("Tab Size: 4", IndentChoice::Size(4)),
    ("Tab Size: 8", IndentChoice::Size(8)),
    (
        "Convert Indentation to Spaces",
        IndentChoice::Convert { spaces: true },
    ),
    (
        "Convert Indentation to Tabs",
        IndentChoice::Convert { spaces: false },
    ),
];

/// What the find widget's matches were computed for.
type FindKey = (
    u64,
    u64,
    String,
    FindOptions,
    Option<std::ops::Range<usize>>,
);

/// The sticky lines' syntax colors and what they were made for.
type StickyColors = (
    (u64, u64, Vec<usize>),
    Vec<Vec<(std::ops::Range<usize>, verdigris_application::TokenKind)>>,
);

/// A tab's word wrap layout and what it was built for.
type WrapLayout = (
    u64,
    usize,
    Vec<std::ops::Range<usize>>,
    std::rc::Rc<editor::Rows>,
);

/// Selections as (anchor, head) pairs.
type Ranges = Vec<(usize, usize)>;

/// The Explorer's prompts.
/// What a context menu was opened on.
#[derive(Debug, Clone, PartialEq)]
enum ContextMenu {
    /// A tab: (group, tab).
    Tab(usize, u64),
    /// An Explorer entry.
    Explorer(PathBuf),
    /// The focused group's text.
    Editor,
    /// A change in Source Control: (file, in Staged Changes).
    Scm(PathBuf, bool),
    /// A terminal.
    Terminal(Pane),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExplorerOp {
    /// In this folder.
    NewFile(PathBuf),
    NewFolder(PathBuf),
    /// This file or folder.
    Rename(PathBuf),
}

/// What a picked stash is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StashPick {
    Pop,
    Apply,
    Drop,
}

impl StashPick {
    fn verb(self) -> &'static str {
        match self {
            Self::Pop => "stash pop",
            Self::Apply => "stash apply",
            Self::Drop => "stash drop",
        }
    }

    fn op(self, index: usize) -> StashOp {
        match self {
            Self::Pop => StashOp::Pop(index),
            Self::Apply => StashOp::Apply(index),
            Self::Drop => StashOp::Drop(index),
        }
    }
}

/// Claude Code's model aliases (label, `--model`); `None` keeps the account's default.
const CLAUDE_MODELS: [(&str, Option<&str>); 5] = [
    ("Default (your Claude Code setting)", None),
    ("Opus", Some("opus")),
    ("Sonnet", Some("sonnet")),
    ("Haiku", Some("haiku")),
    ("Fable", Some("fable")),
];

/// "just now", "5 min ago", "3 h ago", "2 days ago".
fn relative_age(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// VS Code's picker order: dark, light, then high contrast themes.
fn theme_group(kind: ThemeKind) -> u8 {
    match kind {
        ThemeKind::Dark => 0,
        ThemeKind::Light => 1,
        ThemeKind::HighContrastDark | ThemeKind::HighContrastLight => 2,
    }
}

/// `~/x` as typed in a prompt.
fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// VS Code input box: dark field, blue border when focused.
fn input_style(_: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(theme::colors().input_bg),
        border: Border {
            color: if matches!(status, text_input::Status::Focused { .. }) {
                theme::colors().accent
            } else {
                theme::colors().input_border
            },
            width: 1.0,
            radius: 2.0.into(),
        },
        icon: theme::colors().input_fg,
        placeholder: theme::colors().input_placeholder,
        value: theme::colors().input_fg,
        selection: theme::colors().selection,
    }
}

/// A menu row: label, shortcut hint, and what it does.
fn menu_row(label: String, keys: String, message: Message) -> Element<'static, Message> {
    button(row![
        text(label).size(13).width(Length::Fill),
        text(keys).size(12).color(theme::colors().description_fg)
    ])
    .width(MENU_WIDTH)
    .padding([5, 14])
    .on_press(message)
    .style(|_, status| button::Style {
        background: matches!(status, button::Status::Hovered | button::Status::Pressed)
            .then(|| Background::Color(theme::colors().menu_selection_bg)),
        text_color: theme::colors().menu_fg,
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..Default::default()
    })
    .into()
}

/// A line of the Accounts menu that isn't a command.
fn menu_note(label: String, dim: bool) -> Element<'static, Message> {
    container(text(label).size(12).color(if dim {
        theme::colors().description_fg
    } else {
        theme::colors().menu_fg
    }))
    .width(300)
    .padding([3, 14])
    .into()
}

fn menu_separator() -> Element<'static, Message> {
    container(
        container(Space::new().width(Length::Fill).height(1))
            .style(|_| theme::filled(theme::colors().widget_border)),
    )
    .width(300)
    .padding([4, 8])
    .into()
}

fn menu_card(items: Vec<Element<'static, Message>>) -> Element<'static, Message> {
    container(column(items))
        .padding(4)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::colors().menu_bg)),
            border: Border {
                color: theme::colors().widget_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn menu_dropdown(menu: Menu) -> Element<'static, Message> {
    let mut items = column![];
    for &(label, keys, action) in menu_items(menu) {
        items = items.push(
            button(row![
                text(label).size(13).width(Length::Fill),
                text(shortcut_label(keys))
                    .size(12)
                    .color(theme::colors().description_fg)
            ])
            .width(280)
            .padding([5, 14])
            .on_press(Message::Action(action))
            .style(|_, status| button::Style {
                background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                    .then(|| Background::Color(theme::colors().menu_selection_bg)),
                text_color: theme::colors().menu_fg,
                border: Border {
                    radius: 4.0.into(),
                    ..Border::default()
                },
                ..Default::default()
            }),
        );
    }
    container(items)
        .padding(4)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::colors().menu_bg)),
            border: Border {
                color: theme::colors().widget_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into()
}

/// Gutter markers with the (document version, `git_gen`) they were computed for.
type QuickDiff = (u64, u64, std::rc::Rc<Vec<LineChange>>);

/// The symbols beside `i` in the outline: those with the same parent (the
/// top-level ones for a top-level symbol), in order, `i` among them.
fn symbol_siblings(symbols: &[verdigris_application::DocumentSymbol], i: usize) -> Vec<usize> {
    let Some(depth) = symbols.get(i).map(|s| s.depth) else {
        return Vec::new();
    };
    // The parent's run: back to the row above `i`'s depth, on to the next one.
    let start = (0..i)
        .rev()
        .find(|&j| symbols[j].depth < depth)
        .map_or(0, |p| p + 1);
    symbols[start..]
        .iter()
        .enumerate()
        .take_while(|(_, s)| s.depth >= depth)
        .filter(|(_, s)| s.depth == depth)
        .map(|(k, _)| start + k)
        .collect()
}

/// The OUTLINE's order, as VS Code's Sort By.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutlineSort {
    Position,
    Name,
    Category,
}

impl OutlineSort {
    fn next(self) -> Self {
        match self {
            Self::Position => Self::Name,
            Self::Name => Self::Category,
            Self::Category => Self::Position,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Position => "Sort: Position",
            Self::Name => "Sort: Name",
            Self::Category => "Sort: Category",
        }
    }
}

/// The outline's rows in `sort` order: each symbol's children sorted among
/// themselves and kept under it.
fn outline_order(
    symbols: &[verdigris_application::DocumentSymbol],
    sort: OutlineSort,
) -> Vec<usize> {
    use verdigris_application::CompletionKind as K;
    if sort == OutlineSort::Position {
        return (0..symbols.len()).collect();
    }
    // Each row's children, from the depths (the outline is flat, in order).
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); symbols.len() + 1];
    let mut open: Vec<usize> = Vec::new();
    for (i, s) in symbols.iter().enumerate() {
        while open.last().is_some_and(|&p| symbols[p].depth >= s.depth) {
            open.pop();
        }
        // Slot 0 holds the top level; row i's children are in slot i + 1.
        let parent = open.last().map_or(0, |&p| p + 1);
        children[parent].push(i);
        open.push(i);
    }
    let category = |k: K| match k {
        K::Module => 0,
        K::Type | K::Interface | K::Enum => 1,
        K::Constant => 2,
        K::Field => 3,
        K::Function => 4,
        K::Variable => 5,
        _ => 6,
    };
    for list in &mut children {
        list.sort_by(|&a, &b| {
            let (a, b) = (&symbols[a], &symbols[b]);
            let name = a.name.to_lowercase().cmp(&b.name.to_lowercase());
            match sort {
                OutlineSort::Category => category(a.kind).cmp(&category(b.kind)).then(name),
                _ => name,
            }
        });
    }
    fn walk(children: &[Vec<usize>], slot: usize, out: &mut Vec<usize>) {
        for &i in &children[slot] {
            out.push(i);
            walk(children, i + 1, out);
        }
    }
    let mut out = Vec::with_capacity(symbols.len());
    walk(&children, 0, &mut out);
    out
}

/// Which OUTLINE rows show for `filter` (any case): the symbols whose name
/// has it, and the symbols around them, so each match keeps its place.
fn outline_keep(symbols: &[verdigris_application::DocumentSymbol], filter: &str) -> Vec<bool> {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return vec![true; symbols.len()];
    }
    let mut keep = vec![false; symbols.len()];
    // Backwards, children come before their parent: `kept[d]` says a kept
    // row at depth d was seen since the last row above it.
    let mut kept: Vec<bool> = Vec::new();
    for (i, s) in symbols.iter().enumerate().rev() {
        let d = s.depth;
        if kept.len() <= d + 1 {
            kept.resize(d + 2, false);
        }
        let below = kept[d + 1..].iter().any(|&k| k);
        keep[i] = below || s.name.to_lowercase().contains(&filter);
        kept[d + 1..].iter_mut().for_each(|k| *k = false);
        kept[d] |= keep[i];
    }
    keep
}

/// The lines under the selections; a selection ending at a line's start
/// leaves that line out.
fn selected_lines(doc: &verdigris_application::Document) -> Vec<std::ops::Range<usize>> {
    let b = doc.buffer();
    doc.selections()
        .iter()
        .map(|s| {
            let (start, end) = (b.line_col(s.start()), b.line_col(s.end()));
            let last = if end.col == 0 && end.line > start.line {
                end.line - 1
            } else {
                end.line
            };
            start.line..last + 1
        })
        .collect()
}

/// Earlier queries of an input, latest last and without repeats, walked
/// with Up/Down as in VS Code.
#[derive(Debug, Default)]
struct History {
    items: Vec<String>,
    /// Where Up/Down are, while walking.
    at: Option<usize>,
    /// The query shown came from walking: remembering it keeps the place.
    keep_place: bool,
}

impl History {
    /// Keep `query` (the last 20); walking starts over from the latest.
    fn remember(&mut self, query: &str) {
        if self.keep_place {
            return;
        }
        self.at = None;
        if query.is_empty() {
            return;
        }
        self.items.retain(|q| q != query);
        self.items.push(query.to_string());
        let excess = self.items.len().saturating_sub(20);
        self.items.drain(..excess);
    }

    /// Up/Down from an input showing `current`: what was typed is kept, and
    /// Up goes to the one before it; walking keeps its place.
    fn walk(&mut self, current: &str, back: bool) -> Option<String> {
        self.remember(current);
        if self.at.is_none() && self.items.last().is_some_and(|q| q == current) {
            self.at = Some(self.items.len() - 1);
        }
        let found = self.step(back)?;
        self.keep_place = true;
        Some(found)
    }

    /// One step back (Up) or forward (Down), from the latest at first.
    fn step(&mut self, back: bool) -> Option<String> {
        let last = self.items.len().checked_sub(1)?;
        let at = match (self.at, back) {
            (None, _) => last,
            (Some(i), true) => i.saturating_sub(1),
            (Some(i), false) => (i + 1).min(last),
        };
        self.at = Some(at);
        self.items.get(at).cloned()
    }
}

/// See `App::box_keys`: (anchor, head, the selections made).
type BoxKeys = ((usize, usize), (usize, usize), Vec<(usize, usize)>);

/// The suggest widget: items from one request, filtered as the word grows.
#[derive(Debug, Default)]
struct CompletionPopup {
    request: u64,
    path: PathBuf,
    /// Start of the word being completed.
    anchor: usize,
    items: Vec<CompletionItem>,
    incomplete: bool,
    /// The answer arrived (an empty list then closes the popup).
    loaded: bool,
    /// Indices into `items`, best first, for the text in `typed`.
    shown: Vec<usize>,
    typed: Option<String>,
    selected: usize,
}

#[derive(Debug)]
struct HoverPopup {
    request: u64,
    /// Start of the hovered word.
    at: usize,
    /// Markdown, once the server answered.
    text: Option<String>,
}

/// Lines a Peek Definition card shows.
const PEEK_LINES: usize = 12;

/// A Peek Definition card: under the cursor offset `at`, the lines of the
/// definition's file from `first` on.
#[derive(Debug)]
struct Peek {
    /// The tab and text version it was opened on.
    tab: u64,
    version: u64,
    at: usize,
    target: verdigris_application::Location,
    first: usize,
    lines: Vec<String>,
}

#[derive(Debug)]
struct SignaturePopup {
    request: u64,
    /// Where it was asked (the card sits above it).
    at: usize,
    help: Option<SignatureHelp>,
}

/// F2's input, under the symbol being renamed.
#[derive(Debug)]
struct RenameBox {
    /// Start of the symbol.
    at: usize,
    text: String,
    /// Set once submitted.
    request: Option<u64>,
}

/// A find option's toggle (Match Case, Whole Word, Regex), lit when on.
fn option_toggle<'a>(glyph: char, on: bool, message: Message, tip: &str) -> Element<'a, Message> {
    let button = button(icon(glyph, 14).color(theme::colors().fg))
        .padding([2, 3])
        .on_press(message)
        .style(move |_, status| {
            let mut style = theme::flat(false, status, theme::colors().fg);
            if on {
                let accent = theme::colors().accent;
                style.background = Some(Background::Color(accent.scale_alpha(0.3)));
                style.border = Border {
                    color: accent,
                    width: 1.0,
                    radius: 3.0.into(),
                };
            }
            style
        });
    tip_button(button.into(), tip.to_string())
}

/// The find widget at the top right of the editor: query with its toggles,
/// match count, arrows and close; the replace row under it.
fn find_view(find: &FindWidget) -> Element<'_, Message> {
    let toggle = option_toggle;
    let input = |id: &'static str, placeholder: &'static str, value: &str| {
        text_input(placeholder, value)
            .id(id)
            .padding([3, 6])
            .size(13)
            .width(220)
            .style(input_style)
    };
    let count = match (find.query.is_empty(), find.found.len(), find.current) {
        (true, _, _) => String::new(),
        (false, 0, _) => "No results".into(),
        (false, n, Some(i)) => format!("{} of {n}", i + 1),
        (false, n, None) => format!("? of {n}"),
    };
    let no_results = !find.query.is_empty() && find.found.is_empty();
    let find_row = row![
        input(FIND_INPUT_ID, "Find", &find.query)
            .on_input(Message::FindInput)
            .on_submit(Message::FindSubmit),
        toggle(
            glyph::CASE_SENSITIVE,
            find.opts.match_case,
            Message::FindToggle(FindToggle::MatchCase),
            "Match Case (Alt+C)",
        ),
        toggle(
            glyph::WHOLE_WORD,
            find.opts.whole_word,
            Message::FindToggle(FindToggle::WholeWord),
            "Match Whole Word (Alt+W)",
        ),
        toggle(
            glyph::REGEX,
            find.opts.regex,
            Message::FindToggle(FindToggle::Regex),
            "Use Regular Expression (Alt+R)",
        ),
        container(text(count).size(12).color(if no_results {
            theme::colors().error
        } else {
            theme::colors().fg
        }))
        .width(70)
        .padding([0, 4]),
        toggle(
            glyph::ARROW_UP,
            false,
            Message::FindStep(false),
            "Previous Match (Shift+Enter)",
        ),
        toggle(
            glyph::ARROW_DOWN,
            false,
            Message::FindStep(true),
            "Next Match (Enter)",
        ),
        toggle(
            glyph::IN_SELECTION,
            find.scope.is_some(),
            Message::FindToggle(FindToggle::InSelection),
            "Find in Selection (Alt+L)",
        ),
        toggle(glyph::CLOSE, false, Message::FindClose, "Close (Escape)"),
    ]
    .spacing(2)
    .align_y(Alignment::Center);
    let mut rows = column![find_row].spacing(4);
    if let Some(replace) = &find.replace {
        rows = rows.push(
            row![
                input(REPLACE_INPUT_ID, "Replace", replace)
                    .on_input(Message::FindReplaceInput)
                    .on_submit(Message::FindReplaceOne),
                toggle(
                    glyph::PRESERVE_CASE,
                    find.preserve_case,
                    Message::FindToggle(FindToggle::PreserveCase),
                    "Preserve Case (Alt+P)"
                ),
                toggle(
                    glyph::REPLACE,
                    false,
                    Message::FindReplaceOne,
                    "Replace (Enter)"
                ),
                toggle(
                    glyph::REPLACE_ALL,
                    false,
                    Message::FindReplaceAll,
                    "Replace All"
                ),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
        );
    }
    let chevron = toggle(
        if find.replace.is_some() {
            glyph::CHEVRON_DOWN
        } else {
            glyph::CHEVRON_RIGHT
        },
        false,
        Message::FindToggle(FindToggle::Replace),
        "Toggle Replace",
    );
    let card = container(row![chevron, rows].spacing(2))
        .padding([4, 6])
        .style(widget_card);
    // Right-aligned with room for the scrollbar, like VS Code.
    container(card)
        .width(Length::Fill)
        .align_x(Alignment::End)
        .padding(iced::Padding {
            right: 14.0,
            ..Default::default()
        })
        .into()
}

/// Put a card under the cursor's line, whose top is `top` and height `line` (in
/// the editor's viewport of `view` height), or above it when asked and there
/// is room, or when it doesn't fit below.
fn place_card(
    x: f32,
    top: f32,
    line: f32,
    view: f32,
    card: Element<'_, Message>,
    height: f32,
    above: bool,
) -> Element<'_, Message> {
    let x = Space::new().width(x.max(0.0));
    let fits_below = top + line + height <= view || top < height;
    if above && top >= height.min(120.0) || !fits_below {
        // Bottom-aligned in the space above the line, so it sits right on it.
        let space = container(card).height(top.max(0.0)).align_y(Alignment::End);
        column![row![x, space]].into()
    } else {
        column![Space::new().height((top + line).max(0.0)), row![x, card]].into()
    }
}

/// The signature in the editor font with the active parameter highlighted,
/// then the first paragraph of its documentation.
fn signature_view(help: &SignatureHelp) -> Element<'static, Message> {
    let byte = |c: usize| {
        help.label
            .char_indices()
            .nth(c)
            .map_or(help.label.len(), |(b, _)| b)
    };
    let (a, b) = help
        .active
        .as_ref()
        .map_or((0, 0), |r| (byte(r.start), byte(r.end)));
    let label = &help.label;
    let spans: Vec<iced::widget::text::Span<'static, (), iced::Font>> = vec![
        span(label[..a].to_string()).color(theme::colors().fg),
        span(label[a..b].to_string())
            .color(theme::colors().list_highlight)
            .font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..iced::Font::MONOSPACE
            }),
        span(label[b..].to_string()).color(theme::colors().fg),
    ];
    let mut body = column![
        rich_text(spans)
            .font(iced::Font::MONOSPACE)
            .size(editor::FONT_SIZE)
    ]
    .spacing(4);
    if let Some(doc) = &help.documentation {
        let first = doc.split("\n\n").next().unwrap_or_default().trim();
        body = body.push(
            text(first.to_string())
                .size(12)
                .color(theme::colors().description_fg),
        );
    }
    container(body)
        .padding([4, 8])
        .max_width(640)
        .style(widget_card)
        .into()
}

const COMPLETION_ROWS: usize = 12;
const COMPLETION_ROW_HEIGHT: f32 = 22.0;
const HOVER_MAX_HEIGHT: f32 = 260.0;

/// editorSuggestWidget / editorHoverWidget look: widget background, thin border.
fn widget_card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::colors().widget_bg)),
        border: Border {
            color: theme::colors().widget_edge,
            width: 1.0,
            radius: 3.0.into(),
        },
        ..Default::default()
    }
}

/// Up to `COMPLETION_ROWS` rows around the selection; returns the card and its height.
fn completion_view(c: &CompletionPopup) -> (Element<'static, Message>, f32) {
    let first = (c.selected + 1).saturating_sub(COMPLETION_ROWS);
    let mut rows = column![];
    for (row, &i) in c.shown.iter().enumerate().skip(first).take(COMPLETION_ROWS) {
        let Some(item) = c.items.get(i) else { continue };
        let (glyph, color) = theme::completion_icon(item.kind);
        let selected = row == c.selected;
        let line = row![
            icon(glyph, 14).color(color),
            container(
                text(item.label.clone())
                    .size(13)
                    .color(theme::colors().fg)
                    .wrapping(text::Wrapping::None)
            )
            .clip(true),
            Space::new().width(Length::Fill),
            container(
                text(item.detail.clone().unwrap_or_default())
                    .size(12)
                    .color(theme::colors().description_fg)
                    .wrapping(text::Wrapping::None)
            )
            .max_width(220)
            .clip(true),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        rows = rows.push(
            button(line)
                .width(Length::Fill)
                .height(COMPLETION_ROW_HEIGHT)
                .padding([2, 6])
                .on_press(Message::CompletionPick(row))
                .style(move |_, status| theme::flat(selected, status, theme::colors().fg)),
        );
    }
    let shown = c.shown.len().min(COMPLETION_ROWS) as f32;
    let height = shown * COMPLETION_ROW_HEIGHT + 2.0;
    let card = container(rows)
        .width(430)
        .height(height)
        .padding(1)
        .style(widget_card);
    (card.into(), height)
}

/// Hover markdown as text: code blocks in the editor font, fences and
/// horizontal rules dropped.
// LIMIT: no markdown formatting (bold, links, lists) or syntax colors yet.
fn hover_view(markdown: &str) -> Element<'static, Message> {
    let mut lines = column![].spacing(2);
    let mut code = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        // Blank lines only separate blocks: a small gap, not a full line.
        if !code && line.trim().is_empty() {
            lines = lines.push(Space::new().height(4));
            continue;
        }
        if !code && line.trim() == "---" {
            lines = lines.push(
                container(Space::new().width(Length::Fill).height(1))
                    .style(|_| theme::filled(theme::colors().widget_edge)),
            );
            continue;
        }
        lines = lines.push(if code {
            editor::mono(line.replace('\t', "    ")).color(theme::colors().fg)
        } else {
            text(line.to_string()).size(13).color(theme::colors().fg)
        });
    }
    container(scrollable(container(lines).padding([6, 10])))
        .max_width(600)
        .max_height(HOVER_MAX_HEIGHT)
        .style(widget_card)
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Problems,
    Output,
    Terminal,
    References,
}

/// The AI chat conversation (ADR-0009).
#[derive(Debug, Default)]
struct Chat {
    messages: Vec<ChatMessage>,
    input: String,
    /// The answer streaming in: (request id, stop flag read by the worker).
    streaming: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    request: u64,
    /// Who answers ("Claude (claude-opus-5-5)").
    label: String,
    notice: Option<String>,
    /// The active file is left out of the next question.
    without_file: bool,
}

/// What the chat worker thread reports.
#[derive(Debug, Clone)]
enum ChatStream {
    Text(String),
    Done(Result<verdigris_application::Finish, String>),
}

#[derive(Debug, Clone)]
struct DiffView {
    path: PathBuf,
    /// What is compared, shown after the name: "Working Tree", "Index"...
    label: &'static str,
    hunks: Vec<Vec<DiffLine>>,
    error: Option<String>,
}

/// Unchanged lines shown around each change, as in `git diff`.
const DIFF_CONTEXT: usize = 3;
/// Rows the diff view builds; the rest is summarized.
// LIMIT: not virtualized like the editor; virtualize if huge diffs need to be read here.
const DIFF_MAX_ROWS: usize = 3000;

/// Texts for a diff, read in the background. `open` is the editor's text for the
/// working copy when the file is open; otherwise it is read from disk.
async fn load_diff(path: PathBuf, staged: bool, open: Option<String>) -> DiffView {
    let texts = (|| -> Result<(String, String), String> {
        let stored = |rev| {
            GitCli
                .original(&path, rev)
                .map(Option::unwrap_or_default)
                .map_err(|e| e.to_string())
        };
        if staged {
            return Ok((stored(Revision::Head)?, stored(Revision::Index)?));
        }
        let working = match open {
            Some(text) => text,
            // Deleted from disk: everything was removed.
            None if !path.exists() => String::new(),
            None => verdigris_application::open(&LocalFs, &path)
                .map_err(|e| e.to_string())?
                .buffer()
                .to_string(),
        };
        Ok((stored(Revision::Index)?, working))
    })();
    let (hunks, error) = match texts {
        Ok((old, new)) => (unified_diff(&old, &new, DIFF_CONTEXT), None),
        Err(e) => (Vec::new(), Some(e)),
    };
    DiffView {
        path,
        label: if staged { "Index" } else { "Working Tree" },
        hunks,
        error,
    }
}

/// VS Code's inline diff: removed lines on red, added on green, both line numbers.
// LIMIT: no syntax colors or word-level highlights inside changed lines.
/// VS Code's save conflict, as a bar over the editor: the file on disk is
/// newer than the changes being saved.
fn conflict_banner() -> Element<'static, Message> {
    let action = |label: &'static str, message: Message| {
        button(text(label).size(12))
            .padding([2, 10])
            .on_press(message)
            .style(|_, status| button::Style {
                background: Some(Background::Color(
                    if matches!(status, button::Status::Hovered) {
                        theme::colors().button_hover_bg
                    } else {
                        theme::colors().button_bg
                    },
                )),
                text_color: theme::colors().button_fg,
                border: Border {
                    radius: 2.0.into(),
                    ..Border::default()
                },
                ..Default::default()
            })
    };
    container(
        row![
            icon(glyph::WARNING, 14).color(theme::colors().warning),
            text("The file on disk is newer than your changes; your save was not written.")
                .size(12)
                .color(theme::colors().fg)
                .width(Length::Fill),
            action("Compare", Message::ConflictCompare),
            action("Overwrite", Message::ConflictOverwrite),
            action("Revert", Message::Action(Action::RevertFile)),
            icon_button(glyph::CLOSE, false, Message::ConflictDismiss),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([4, 12])
    .width(Length::Fill)
    .style(|_| theme::filled(theme::colors().widget_bg))
    .into()
}

/// A hunk as rows of (old side, new side): unchanged lines on both, each run
/// of removed lines beside the added run after it, the shorter one padded.
fn side_by_side(hunk: &[DiffLine]) -> Vec<(Option<&DiffLine>, Option<&DiffLine>)> {
    let mut rows = Vec::new();
    let mut lines = hunk.iter().peekable();
    while let Some(line) = lines.next() {
        if line.kind == DiffLineKind::Context {
            rows.push((Some(line), Some(line)));
            continue;
        }
        let mut removed = Vec::new();
        let mut added = Vec::new();
        let mut next = Some(line);
        while let Some(l) = next.filter(|l| l.kind == DiffLineKind::Removed) {
            removed.push(l);
            next = lines.next_if(|l| l.kind != DiffLineKind::Context);
        }
        while let Some(l) = next.filter(|l| l.kind == DiffLineKind::Added) {
            added.push(l);
            next = lines.next_if(|l| l.kind == DiffLineKind::Added);
        }
        for i in 0..removed.len().max(added.len()) {
            rows.push((removed.get(i).copied(), added.get(i).copied()));
        }
    }
    rows
}

fn diff_view(diff: &DiffView, inline: bool) -> Element<'_, Message> {
    let name = diff
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let side = diff.label;
    let header = row![
        icon(glyph::DIFF, 14),
        text(format!("{name} ({side})"))
            .size(13)
            .color(theme::colors().fg),
        Space::new().width(Length::Fill),
        tip_button(
            icon_button(
                if inline {
                    glyph::SPLIT
                } else {
                    glyph::LIST_FLAT
                },
                false,
                Message::ToggleDiffInline
            ),
            if inline {
                "Side by Side View"
            } else {
                "Inline View"
            }
            .into(),
        ),
        icon_button(glyph::CLOSE, false, Message::CloseDiff),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let digits = diff
        .hunks
        .iter()
        .flatten()
        .filter_map(|l| l.old.max(l.new))
        .max()
        .map_or(1, |n| (n + 1).to_string().len());
    let number = |n: Option<usize>| n.map_or(" ".repeat(digits), |n| format!("{:>digits$}", n + 1));
    let mut rows = column![];
    let mut built = 0;
    for hunk in &diff.hunks {
        if built >= DIFF_MAX_ROWS {
            break;
        }
        let first =
            |pick: fn(&DiffLine) -> Option<usize>| hunk.iter().find_map(pick).map_or(0, |n| n + 1);
        // Old side = all but added lines; new side = all but removed.
        let without = |kind| hunk.iter().filter(|l| l.kind != kind).count();
        rows = rows.push(
            container(
                editor::mono(format!(
                    "@@ -{},{} +{},{} @@",
                    first(|l| l.old),
                    without(DiffLineKind::Added),
                    first(|l| l.new),
                    without(DiffLineKind::Removed)
                ))
                .color(theme::colors().description_fg),
            )
            .padding([4, 0]),
        );
        if !inline {
            let cell = |line: Option<&DiffLine>, new: bool| -> Element<'_, Message> {
                let Some(line) = line else {
                    return Space::new().width(Length::FillPortion(1)).into();
                };
                let changed = match (line.kind, new) {
                    (DiffLineKind::Removed, false) => Some(theme::colors().diff_removed),
                    (DiffLineKind::Added, true) => Some(theme::colors().diff_inserted),
                    _ => None,
                };
                container(row![
                    editor::mono(format!(
                        "{}  ",
                        number(if new { line.new } else { line.old })
                    ))
                    .color(theme::colors().line_number),
                    editor::mono(line.text.replace('\t', "    ")).color(theme::colors().fg),
                ])
                .width(Length::FillPortion(1))
                .clip(true)
                .style(move |_| container::Style {
                    background: changed.map(Background::Color),
                    ..Default::default()
                })
                .into()
            };
            for (old, new) in side_by_side(hunk).into_iter().take(DIFF_MAX_ROWS - built) {
                rows = rows.push(row![cell(old, false), cell(new, true)].spacing(8));
                built += 1;
            }
            continue;
        }
        for line in hunk.iter().take(DIFF_MAX_ROWS - built) {
            let (sign, background) = match line.kind {
                DiffLineKind::Context => (' ', None),
                DiffLineKind::Removed => ('-', Some(theme::colors().diff_removed)),
                DiffLineKind::Added => ('+', Some(theme::colors().diff_inserted)),
            };
            rows = rows.push(
                container(row![
                    editor::mono(format!("{} {}  ", number(line.old), number(line.new)))
                        .color(theme::colors().line_number),
                    editor::mono(format!("{sign} {}", line.text.replace('\t', "    ")))
                        .color(theme::colors().fg),
                ])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: background.map(Background::Color),
                    ..Default::default()
                }),
            );
            built += 1;
        }
    }
    let total: usize = diff.hunks.iter().map(Vec::len).sum();
    let note = if diff.error.is_some() {
        Some("Couldn't load the changes; see Output.".to_string())
    } else if diff.hunks.is_empty() {
        Some("No changes.".to_string())
    } else {
        (total > built).then(|| format!("{} more lines not shown.", total - built))
    };
    if let Some(note) = note {
        rows = rows.push(
            container(text(note).size(12).color(theme::colors().description_fg)).padding([8, 0]),
        );
    }
    column![
        container(header).padding([4, 16]).width(Length::Fill),
        scrollable(container(rows).padding([0, 16]))
            .height(Length::Fill)
            .width(Length::Fill),
    ]
    .into()
}

/// `content` with VS Code's hover hint under it.
fn tip_button<M: 'static>(content: Element<'static, M>, tip: String) -> Element<'static, M> {
    iced::widget::tooltip(
        content,
        container(text(tip).size(12).color(theme::colors().widget_fg))
            .padding([4, 8])
            .style(|_| container::Style {
                background: Some(Background::Color(theme::colors().widget_bg)),
                border: Border {
                    color: theme::colors().widget_edge,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            }),
        iced::widget::tooltip::Position::Bottom,
    )
    .gap(4)
    .delay(std::time::Duration::from_millis(500))
    .into()
}

fn icon_button<M: Clone + 'static>(glyph: char, on: bool, message: M) -> Element<'static, M> {
    button(icon(glyph, 16).color(if on {
        theme::colors().fg
    } else {
        theme::colors().description_fg
    }))
    .padding([3, 5])
    .on_press(message)
    .style(|_, status| theme::flat(false, status, theme::colors().fg))
    .into()
}

/// Menu title padding (each side), as laid out in `title_bar`.
const MENU_PAD: f32 = 8.0;

fn menu_offsets() -> [f32; MENUS.len()] {
    let mut x = TITLE_LEAD;
    MENUS.map(|(_, label)| {
        let left = x;
        x += editor::text_width(label, 13.0, iced::Font::DEFAULT) + 2.0 * MENU_PAD;
        left
    })
}

fn title_style(hot: bool) -> container::Style {
    container::Style {
        background: hot.then_some(Background::Color(theme::colors().list_hover)),
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..Default::default()
    }
}

/// iced draws borders on all four sides; these approximate VS Code's single
/// separators by drawing the chrome with its border color around it.
fn bottom_bordered(background: iced::Color) -> container::Style {
    theme::bordered(background, theme::colors().border)
}

fn right_bordered(background: iced::Color) -> container::Style {
    theme::bordered(background, theme::colors().border)
}

fn top_bordered(background: iced::Color) -> container::Style {
    theme::bordered(background, theme::colors().border)
}

/// iced 0.14 applies widget operations (like scrolling) without requesting a
/// redraw, so the new position would only show on the next event. A message
/// afterwards forces the redraw.
/// Before the layout and open files are saved after they change.
const PERSIST_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// `message` after `delay` (see `blocking`: the wait holds no executor thread).
fn timer(delay: std::time::Duration, message: Message) -> Task<Message> {
    blocking(async move { std::thread::sleep(delay) }, move |()| message)
}

/// Blocking work (git, files, processes, timers) as a task, run on a thread
/// of its own. Inside a plain `Task::perform` it would hold one of the
/// executor's threads, which also carry the window's messages: with a few
/// held, a click's redraw waited for them (up to a second).
fn blocking<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
    then: impl FnOnce(T) -> Message + Send + 'static,
) -> Task<Message> {
    let (done, wait) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(iced::futures::executor::block_on(work));
    });
    Task::perform(wait, move |result| match result {
        Ok(value) => then(value),
        // The thread ended without an answer: nothing to report.
        Err(_) => Message::Redraw,
    })
}

fn redraw_after(scroll: Task<Message>) -> Task<Message> {
    scroll.chain(Task::done(Message::Redraw))
}

/// Binary PPM (P6): trivially viewable/convertible without an image crate.
fn write_ppm(path: &Path, shot: &window::Screenshot) -> String {
    let mut out = format!("P6 {} {} 255\n", shot.size.width, shot.size.height).into_bytes();
    out.extend(
        shot.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, _]| [r, g, b]),
    );
    match std::fs::write(path, out) {
        Ok(()) => format!(
            "screenshot {} {}x{}",
            path.display(),
            shot.size.width,
            shot.size.height
        ),
        Err(e) => format!("screenshot failed: {e}"),
    }
}

/// Frame-to-frame intervals while scrolling, in ms (vsync caps the floor).
fn frame_stats(frames: &[Instant]) -> String {
    let mut ms: Vec<f64> = frames
        .windows(2)
        .map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0)
        .collect();
    ms.sort_by(f64::total_cmp);
    let avg = ms.iter().sum::<f64>() / ms.len().max(1) as f64;
    let pick = |q: f64| {
        ms.get(((ms.len() as f64 - 1.0) * q).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    format!(
        "frames {} avg-ms {avg:.1} p95-ms {:.1} max-ms {:.1}",
        ms.len(),
        pick(0.95),
        pick(1.0)
    )
}

fn main() -> iced::Result {
    let started = Instant::now();
    let config = match Config::parse() {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    {
        use std::io::IsTerminal;
        let terminal = std::io::stdout().is_terminal() || std::io::stderr().is_terminal();
        if wants_detach(&config, terminal) && detach() {
            return Ok(());
        }
    }
    // Benchmarks run fullscreen: Wayland compositors stop frame callbacks for
    // windows hidden behind others, which would stall the frame loop.
    // The size the last window had, as VS Code reopens.
    let size = config
        .sessions
        .as_deref()
        .and_then(session::window_size)
        .map_or(WINDOW_SIZE, |(w, h)| Size::new(w, h));
    let maximized = config
        .sessions
        .as_deref()
        .is_some_and(session::window_maximized);
    let window = window::Settings {
        size,
        maximized: maximized && config.bench_frames == 0,
        fullscreen: config.bench_frames > 0,
        icon: window::icon::from_rgba(ICON_RGBA.to_vec(), 64, 64).ok(),
        // Wayland app_id / X11 WM_CLASS on Linux: lets desktops match the window
        // to verdigris.desktop (title bar and taskbar icon, grouping). Wayland has
        // no window icon of its own, so without it the desktop shows a generic one.
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific {
            application_id: "verdigris".into(),
            ..Default::default()
        },
        #[cfg(target_os = "macos")]
        platform_specific: window::settings::PlatformSpecific {
            title_hidden: true,
            titlebar_transparent: true,
            fullsize_content_view: true,
        },
        decorations: !CUSTOM_TITLE_BAR,
        // Closing goes through `Message::CloseRequested`, which saves the session first.
        exit_on_close_request: false,
        ..Default::default()
    };
    iced::application(
        move || App::boot(config.clone(), started),
        App::update,
        App::view,
    )
    .title("Verdigris")
    // The same id for the BSDs, where iced reads it from here instead.
    .settings(Settings {
        id: Some("verdigris".into()),
        ..Settings::default()
    })
    .font(CODICON_TTF)
    .subscription(App::subscription)
    .theme(|app: &App| app.iced_theme.clone())
    .scale_factor(|app: &App| app.prefs.zoom_factor())
    .window(window)
    .run()
}

/// Started from a terminal, the editor gives it back at once, as `code .`
/// does: unless asked to wait, or measuring (which prints to it).
fn wants_detach(config: &Config, terminal: bool) -> bool {
    terminal
        && !config.wait
        && !config.measure
        && config.screenshot.is_none()
        && config.bench_frames == 0
}

/// This program again with the same arguments, detached from the terminal
/// (its own process group, no stdin/stdout/stderr) and told to stay (so it
/// doesn't detach again); false if it couldn't start.
#[cfg(unix)]
fn detach() -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    std::process::Command::new(program)
        .args(std::env::args_os().skip(1))
        .arg("--wait")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .is_ok()
}

/// Windows builds a GUI program (`windows_subsystem`): shells don't wait for it.
#[cfg(not(unix))]
fn detach() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_shortcuts() {
        let ch = |c: &str| Key::Character(c.into());
        assert_eq!(
            shortcut_action(&ch("b"), Modifiers::COMMAND),
            Some(Action::ToggleSidebar)
        );
        assert_eq!(
            shortcut_action(&ch("j"), Modifiers::COMMAND),
            Some(Action::TogglePanel)
        );
        assert_eq!(
            shortcut_action(&ch("p"), Modifiers::COMMAND),
            Some(Action::QuickOpen)
        );
        assert_eq!(
            shortcut_action(&ch("P"), Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::CommandPalette)
        );
        assert_eq!(
            shortcut_action(&ch("F"), Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::ShowSearch)
        );
        assert_eq!(
            shortcut_action(&Key::Named(Named::F1), Modifiers::empty()),
            Some(Action::CommandPalette)
        );
        for key in ["=", "+"] {
            assert_eq!(
                shortcut_action(&ch(key), Modifiers::COMMAND),
                Some(Action::ZoomIn)
            );
        }
        assert_eq!(
            shortcut_action(&ch("-"), Modifiers::COMMAND),
            Some(Action::ZoomOut)
        );
        assert_eq!(
            shortcut_action(&ch("t"), Modifiers::COMMAND),
            Some(Action::GoToWorkspaceSymbol)
        );
        // Shift may or may not turn "\\" into "|", depending on the layout.
        for key in ["\\", "|"] {
            assert_eq!(
                shortcut_action(&ch(key), Modifiers::COMMAND | Modifiers::SHIFT),
                Some(Action::JumpToBracket)
            );
        }
        assert_eq!(
            shortcut_action(&Key::Named(Named::F12), Modifiers::empty()),
            Some(Action::GoToDefinition)
        );
        assert_eq!(
            shortcut_action(&Key::Named(Named::F2), Modifiers::empty()),
            Some(Action::RenameSymbol)
        );
        assert_eq!(
            shortcut_action(&ch("F"), Modifiers::ALT | Modifiers::SHIFT),
            Some(Action::FormatDocument)
        );
        assert_eq!(
            shortcut_action(&ch("I"), Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::FormatDocument)
        );
        assert_eq!(
            shortcut_action(&ch("s"), Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::SaveAs)
        );
        assert_eq!(shortcut_action(&ch("s"), Modifiers::empty()), None);
        let tab = Key::Named(Named::Tab);
        assert_eq!(
            shortcut_action(&tab, Modifiers::CTRL),
            Some(Action::NextTab)
        );
        assert_eq!(
            shortcut_action(&tab, Modifiers::CTRL | Modifiers::SHIFT),
            Some(Action::PrevTab)
        );
    }

    #[test]
    fn every_menu_shortcut_works_from_the_keyboard() {
        // A menu that advertises Ctrl+B must really do that on Ctrl+B.
        for (menu, _) in MENUS {
            for &(label, keys, action) in menu_items(menu) {
                let (shift, key) = match keys.strip_prefix("Shift+") {
                    Some(k) => (true, k),
                    None => (false, keys),
                };
                if key.len() != 1 {
                    continue;
                }
                let m = if shift {
                    Modifiers::COMMAND | Modifiers::SHIFT
                } else {
                    Modifiers::COMMAND
                };
                let k = Key::Character(key.to_lowercase().into());
                let by_key =
                    shortcut_action(&k, m).or_else(|| match editor::key_command(&k, m, None) {
                        Some(Command::Undo) => Some(Action::Undo),
                        Some(Command::Redo) => Some(Action::Redo),
                        Some(Command::SelectAll) => Some(Action::SelectAll),
                        Some(Command::SelectLine) => Some(Action::SelectLine),
                        _ => None,
                    });
                assert_eq!(by_key, Some(action), "{label}: {keys}");
            }
        }
    }

    #[test]
    fn palette_lists_every_menu_command_once() {
        let commands = palette_commands();
        assert!(
            commands
                .iter()
                .any(|(l, k, _)| l == "View: Toggle Panel" && k == &format!("{PRIMARY}J"))
        );
        assert!(
            commands
                .iter()
                .all(|(_, _, a)| *a != Action::CommandPalette)
        );
        let mut labels: Vec<_> = commands.iter().map(|(l, _, _)| l).collect();
        labels.dedup();
        assert_eq!(labels.len(), commands.len());
    }

    #[test]
    fn language_from_extension() {
        assert_eq!(language(Some(Path::new("a/b.rs"))), "Rust");
        assert_eq!(language(Some(Path::new("Makefile"))), "Plain Text");
        assert_eq!(language(None), "Plain Text");
    }

    /// An app on an empty folder; boot's IO (git, file list) is returned as tasks, not run.
    fn app() -> App {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = Config {
            path: Some(dir),
            // A plain shell, not the developer's configured login shell.
            shell: cfg!(unix).then(|| PathBuf::from("/bin/sh")),
            ..Config::default()
        };
        App::boot(config, Instant::now()).0
    }

    fn press(app: &mut App, key: Key, modifiers: Modifiers, text: Option<&str>) {
        let _ = app.update(Message::Key(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers,
            text: text.map(Into::into),
            repeat: false,
        }));
    }

    #[test]
    fn the_custom_title_bar_closes_menus_and_follows_maximize() {
        let mut app = app();
        let _ = app.view();
        app.menu = Some(Menu::File);
        // A press on the empty title bar closes the menu instead of moving the window.
        let _ = app.update(Message::TitleBarPress);
        assert!(app.menu.is_none());
        // Maximized (from our button or the window manager): Restore button, no edges.
        let _ = app.update(Message::Maximized(true));
        assert!(app.maximized);
        let _ = app.view();
        let _ = app.update(Message::Maximized(false));
        assert!(!app.maximized);
        let _ = app.view();
    }

    #[test]
    fn terminal_opens_lazily_takes_keys_and_toggles() {
        let mut app = app();
        assert!(
            app.pane_term(Pane::Panel).is_none(),
            "no shell until the terminal is shown"
        );
        let _ = app.update(Message::Action(Action::ToggleTerminal));
        assert!(app.panel && app.panel_tab == PanelTab::Terminal);
        assert!(app.focused_pane() == Some(Pane::Panel));
        #[cfg(unix)]
        assert!(app.pane_term(Pane::Panel).is_some());
        let _ = app.view();

        // The panel's size decides the shell's rows and columns.
        let _ = app.update(Message::TerminalArea(
            Pane::Panel,
            iced::Size::new(app.char_width * 50.0, editor::LINE_HEIGHT * 7.0),
        ));
        assert_eq!(app.pane(Pane::Panel).unwrap().grid, (7, 50));
        #[cfg(unix)]
        assert_eq!(
            app.pane_term(Pane::Panel).map(Terminal::size),
            Some((7, 50))
        );

        // Typing goes to the shell, not to a new editor tab; Escape too.
        press(
            &mut app,
            Key::Character("x".into()),
            Modifiers::empty(),
            Some("x"),
        );
        let _ = app.update(Message::Escape);
        assert!(app.workspace.active().is_none());
        assert!(app.panel, "Escape is the shell's, the panel stays");
        // Workbench shortcuts still work from the terminal.
        press(
            &mut app,
            Key::Character("p".into()),
            Modifiers::COMMAND,
            None,
        );
        assert!(app.palette.is_some());
        assert!(app.focused_pane().is_none(), "the quick input has the keys");
        let _ = app.update(Message::Escape);
        assert!(app.palette.is_none());

        // Output of an earlier, replaced terminal is ignored.
        let stale = app.pane(Pane::Panel).unwrap().id.wrapping_sub(1);
        let _ = app.update(Message::TerminalEvent(
            Pane::Panel,
            stale,
            verdigris_terminal::Event::Exited,
        ));
        #[cfg(unix)]
        assert!(!app.pane_term(Pane::Panel).is_some_and(Terminal::exited));

        // A click in the editor takes focus back; Ctrl+` then shows/focuses, then hides.
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::ORIGIN,
            Modifiers::empty(),
        ));
        assert!(app.focused_pane().is_none());
        let _ = app.update(Message::Action(Action::ToggleTerminal));
        assert!(app.panel && app.focus_pane == Some(Pane::Panel));
        let _ = app.update(Message::Action(Action::ToggleTerminal));
        assert!(!app.panel && app.focus_pane.is_none());
    }

    /// An app whose AI talks to a closed local port with no key in its environment.
    fn chat_app(config: verdigris_ai::AiConfig) -> App {
        let mut app = app();
        app.config.ai = Some((config, HashMap::new()));
        app
    }

    fn local_openai() -> verdigris_ai::AiConfig {
        verdigris_ai::AiConfig {
            provider: Some("openai".into()),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            model: Some("test-model".into()),
            ..Default::default()
        }
    }

    #[test]
    fn chat_explains_missing_setup_and_keeps_the_question() {
        let mut app = chat_app(verdigris_ai::AiConfig::default());
        let _ = app.update(Message::Action(Action::ShowChat));
        assert!(app.secondary && app.secondary_view == Secondary::Chat);
        let _ = app.update(Message::ChatInput("why?".into()));
        let _ = app.update(Message::ChatSend);
        assert!(
            app.chat
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("ANTHROPIC_API_KEY")
        );
        assert!(app.chat.messages.is_empty());
        assert_eq!(app.chat.input, "why?");
        let _ = app.view();
    }

    #[test]
    fn chat_streams_an_answer_and_can_be_stopped() {
        let mut app = chat_app(local_openai());
        let _ = app.update(Message::ChatInput("  hello  ".into()));
        let _ = app.update(Message::ChatSend);
        let id = app.chat.request;
        assert!(app.chat.streaming.is_some());
        assert_eq!(app.chat.input, "");
        assert_eq!(app.chat.label, "test-model");
        assert_eq!(app.chat.messages.len(), 2);
        assert_eq!(app.chat.messages[0].text, "hello");
        // A second send while streaming does nothing.
        let _ = app.update(Message::ChatInput("again".into()));
        let _ = app.update(Message::ChatSend);
        assert_eq!(app.chat.messages.len(), 2);

        for piece in ["Hel", "lo"] {
            let _ = app.update(Message::ChatStream(id, ChatStream::Text(piece.into())));
        }
        let _ = app.update(Message::ChatStream(
            id - 1,
            ChatStream::Text("stale".into()),
        ));
        let _ = app.view();
        let _ = app.update(Message::ChatStream(
            id,
            ChatStream::Done(Ok(verdigris_application::Finish::Truncated)),
        ));
        assert_eq!(app.chat.messages[1].text, "Hello");
        assert!(app.chat.streaming.is_none());
        assert!(app.chat.notice.as_deref().unwrap_or("").contains("cut off"));

        // Stop keeps the partial answer and ignores what the worker still sends.
        app.chat.input = "next".into();
        let _ = app.update(Message::ChatSend);
        let id = app.chat.request;
        let _ = app.update(Message::ChatStream(id, ChatStream::Text("part".into())));
        let _ = app.update(Message::ChatStop);
        let _ = app.update(Message::ChatStream(id, ChatStream::Text("more".into())));
        assert_eq!(
            app.chat.messages.last().map(|m| m.text.as_str()),
            Some("part")
        );
        assert_eq!(app.chat.notice.as_deref(), Some("Stopped."));

        let _ = app.update(Message::ChatNew);
        assert!(app.chat.messages.is_empty() && app.chat.notice.is_none());
    }

    #[test]
    fn a_failed_answer_gives_the_question_back() {
        let mut app = chat_app(local_openai());
        app.chat.input = "explain".into();
        let _ = app.update(Message::ChatSend);
        let id = app.chat.request;
        let _ = app.update(Message::ChatStream(
            id,
            ChatStream::Done(Err("network: connection refused".into())),
        ));
        assert!(app.chat.messages.is_empty());
        assert_eq!(app.chat.input, "explain");
        assert_eq!(
            app.chat.notice.as_deref(),
            Some("network: connection refused")
        );
    }

    #[test]
    fn chat_context_is_the_active_file_unless_turned_off() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lib.rs");
        std::fs::write(&file, "pub fn answer() -> u32 { 42 }\n").unwrap();
        let mut app = App::boot(
            Config {
                path: Some(dir.clone()),
                ..Config::default()
            },
            Instant::now(),
        )
        .0;
        let _ = app.update(Message::OpenFile(file));
        let _ = app.update(Message::Action(Action::SelectAll));
        let prompt = app.chat_system_prompt();
        assert!(prompt.contains("`lib.rs` (Rust)"), "{prompt}");
        assert!(prompt.contains("pub fn answer() -> u32 { 42 }"));
        assert!(prompt.contains("<selection>"));
        let _ = app.update(Message::ChatToggleContext);
        let prompt = app.chat_system_prompt();
        assert!(!prompt.contains("answer()"));
        let _ = app.view();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extensions_view_handles_results_errors_and_stale_searches() {
        let mut app = app();
        app.ext_search_id = 5;
        app.market.searching = true;
        let _ = app.update(Message::ExtResults(4, Ok(Vec::new())));
        assert!(app.market.searching, "an older search's answer is ignored");
        let _ = app.update(Message::ExtResults(5, Err("open-vsx.org: offline".into())));
        assert!(!app.market.searching);
        assert_eq!(app.market.notice.as_deref(), Some("open-vsx.org: offline"));
        let _ = app.update(Message::ExtInstalled(Err("bad hash".into())));
        assert_eq!(app.market.notice.as_deref(), Some("bad hash"));
        assert!(app.market.installing.is_none());
        let _ = app.update(Message::ExtList(vec![
            verdigris_extensions::InstalledExtension {
                dir: "/x/acme.night-1.0.0".into(),
                name: "Acme".into(),
                version: "1.0.0".into(),
                themes: 0,
                icon_themes: 1,
            },
        ]));
        assert_eq!(app.market.installed.len(), 1);
        app.view = View::Extensions;
        app.sidebar = true;
        let _ = app.view();
        // Installing from a stale index (no results) does nothing.
        let _ = app.update(Message::ExtInstall(99));
        assert!(app.market.installing.is_none());
        assert!(
            palette_commands()
                .iter()
                .any(|(l, k, a)| l == "View: Extensions"
                    && *a == Action::ShowExtensions
                    && k.ends_with("Shift+X"))
        );
    }

    #[test]
    fn customize_layout_toggles_and_stays_open() {
        let mut app = app();
        let _ = app.update(Message::Action(Action::CustomizeLayout));
        let choices = |app: &App| {
            app.palette
                .as_ref()
                .unwrap()
                .choices
                .as_ref()
                .unwrap()
                .1
                .clone()
        };
        let labels: Vec<String> = choices(&app).into_iter().map(|c| c.0).collect();
        assert_eq!(labels.len(), 5);
        assert!(labels[0].starts_with('✓') && labels[0].ends_with("Primary Side Bar"));
        assert!(
            !labels[1].starts_with('✓'),
            "secondary side bar starts hidden"
        );
        // Picking toggles and reopens on the same row.
        app.palette.as_mut().unwrap().selected = 1;
        let _ = app.update(Message::PaletteSubmit);
        assert!(app.secondary);
        assert_eq!(app.palette.as_ref().map(|p| p.selected), Some(1));
        assert!(choices(&app)[1].0.starts_with('✓'));
        for row in [3, 4] {
            app.palette.as_mut().unwrap().selected = row;
            let _ = app.update(Message::PaletteSubmit);
        }
        assert!(!app.status_bar && app.sidebar_right);
        let _ = app.view();
        let _ = app.update(Message::Escape);
        assert!(app.palette.is_none() && app.quick_pick.is_none());
        assert!(app.secondary, "Escape keeps what was toggled");
    }

    #[test]
    fn the_secondary_side_bar_sits_opposite_the_primary() {
        let mut app = app();
        assert_eq!(
            shortcut_action(
                &Key::Character("b".into()),
                Modifiers::CTRL | Modifiers::ALT
            ),
            Some(Action::ToggleSecondarySidebar)
        );
        let _ = app.update(Message::Action(Action::ShowChat));
        assert!(app.secondary && app.secondary_view == Secondary::Chat);
        let _ = app.view();
        let _ = app.update(Message::Action(Action::ToggleSidebarPosition));
        let _ = app.view();
        let _ = app.update(Message::Resize(Part::Secondary, 50.0));
        assert_eq!(app.secondary_width, SECONDARY_MIN);
        let _ = app.update(Message::Action(Action::ToggleSecondarySidebar));
        assert!(!app.secondary);
    }

    #[test]
    fn claude_code_explains_a_missing_cli() {
        let mut app = app();
        app.config.claude = Some(None);
        let _ = app.update(Message::Action(Action::ShowClaudeCode));
        assert!(app.secondary && app.secondary_view == Secondary::Claude);
        assert!(app.claude_missing && app.claude_term.term.is_none());
        let _ = app.view();
    }

    #[cfg(unix)]
    #[test]
    fn claude_code_runs_in_its_own_terminal() {
        let mut app = app();
        // Any program stands in for the CLI.
        app.config.claude = Some(Some(PathBuf::from("/bin/sh")));
        let _ = app.update(Message::ShowSecondary(Secondary::Claude));
        assert!(!app.claude_missing);
        assert!(
            app.claude_term.term.is_none(),
            "the panel opens on the chat, not the CLI"
        );
        let _ = app.update(Message::ClaudeToggleTerminal);
        assert!(app.claude_term.term.is_some() && app.pane_term(Pane::Panel).is_none());
        assert_eq!(app.focused_pane(), Some(Pane::Claude));
        let _ = app.view();
        // The panel terminal is separate; focus moves between them by click.
        let _ = app.update(Message::Action(Action::ToggleTerminal));
        assert!(app.pane_term(Pane::Panel).is_some());
        assert_eq!(app.focused_pane(), Some(Pane::Panel));
        let _ = app.update(Message::TerminalFocus(Pane::Claude));
        assert_eq!(app.focused_pane(), Some(Pane::Claude));
        let claude = app.claude_term.id;
        let _ = app.update(Message::TerminalEvent(
            Pane::Claude,
            claude,
            verdigris_terminal::Event::Exited,
        ));
        assert!(app.claude_term.term.as_ref().is_some_and(Terminal::exited));
        assert!(!app.pane_term(Pane::Panel).is_some_and(Terminal::exited));
        // Hiding the side bar takes the keys away from it.
        let _ = app.update(Message::Action(Action::ToggleSecondarySidebar));
        assert_eq!(app.focused_pane(), None);
    }

    #[test]
    fn the_claude_panel_explains_a_missing_cli() {
        let mut app = app();
        app.config.claude = Some(None);
        let _ = app.update(Message::Action(Action::ShowClaudeCode));
        assert!(app.claude_missing);
        let _ = app.update(Message::ClaudeInput("hi".into()));
        let _ = app.update(Message::ClaudeSend);
        assert!(app.claude_session.is_none() && app.claude.items.is_empty());
        let _ = app.view();
    }

    #[test]
    fn bracket_depths_are_cached_per_version_and_extended() {
        let (dir, mut app, _) = split_app("depths", &[("a.rs", "{\n(\n[\n]\n)\n}\n")]);
        let lh = app.line_height();
        let tab = app.workspace.active().unwrap();
        assert_eq!(app.depths_for(tab, 0.0, lh), Some((0, vec![0, 1, 2])));
        assert_eq!(app.bracket_depths.borrow()[&tab.id()].1.len(), 3);
        // Scrolling down extends what is known; the view gets its own lines.
        assert_eq!(app.depths_for(tab, 2.0 * lh, lh), Some((2, vec![2, 3, 2])));
        assert_eq!(app.bracket_depths.borrow()[&tab.id()].1, [0, 1, 2, 3, 2]);
        // An edit starts over.
        let _ = app.update(Message::Action(Action::SelectAll));
        let _ = app.update(Message::Action(Action::Cut));
        let tab = app.workspace.active().unwrap();
        assert_eq!(app.depths_for(tab, 0.0, lh), Some((0, vec![0])));
        app.write_settings(&[(
            "editor.bracketPairColorization.enabled",
            Some(Value::from(false)),
        )]);
        let tab = app.workspace.active().unwrap();
        assert_eq!(app.depths_for(tab, 0.0, lh), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn editor_font_size_scales_lines_and_cells() {
        let mut app = app();
        let small = app.editor_options();
        assert_eq!((small.font_size, small.line_height), (14.0, 19.0));
        app.write_settings(&[("editor.fontSize", Some(Value::from(20)))]);
        let big = app.editor_options();
        assert_eq!((big.font_size, big.line_height), (20.0, 27.0));
        assert!(big.char_width > small.char_width, "measured again");
        assert_eq!(
            app.char_width, small.char_width,
            "the terminal keeps its size"
        );
        // A click on line 2 lands there at the new line height.
        let doc = verdigris_application::Document::new("a\nbc\n");
        let p = iced::Point::new(1000.0, 27.0 * 1.5);
        assert_eq!(editor::offset_at(&doc, &editor::Rows::new(&doc), p, big), 4);
    }

    #[test]
    fn zoom_steps_by_20_percent_and_resets() {
        let mut app = app();
        let zoom = |app: &mut App, action| {
            let _ = app.update(Message::Action(action));
            app.prefs.zoom_level
        };
        assert_eq!(zoom(&mut app, Action::ZoomIn), 1);
        assert_eq!(zoom(&mut app, Action::ZoomIn), 2);
        assert!((app.prefs.zoom_factor() - 1.44).abs() < 1e-4);
        assert_eq!(
            app.user_settings.value("window.zoomLevel"),
            Some(&Value::from(2))
        );
        assert_eq!(zoom(&mut app, Action::ZoomOut), 1);
        assert_eq!(zoom(&mut app, Action::ZoomReset), 0);
        assert_eq!(app.user_settings.value("window.zoomLevel"), None); // the default again
        for _ in 0..12 {
            zoom(&mut app, Action::ZoomOut);
        }
        assert_eq!(app.prefs.zoom_level, -8); // VS Code's smallest
    }

    /// `cat` stands in for the CLI: it takes our JSON lines and prints them
    /// back (which parse to nothing), so writes succeed and nothing is billed.
    /// Wrapped in a script that ignores the CLI's flags: `cat -p` would exit at
    /// once, and a write racing that exit failed with a broken pipe.
    #[cfg(unix)]
    fn claude_app() -> App {
        use std::os::unix::fs::PermissionsExt;
        static FAKE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        // Written once, before any test runs it: executing a file that another
        // thread is still writing fails with "text file busy".
        let fake = FAKE.get_or_init(|| {
            let path =
                std::env::temp_dir().join(format!("verdigris-fake-claude-{}", std::process::id()));
            std::fs::write(&path, "#!/bin/sh\nexec cat\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        });
        let mut app = app();
        app.config.claude = Some(Some(fake.clone()));
        let _ = app.update(Message::Action(Action::ShowClaudeCode));
        app
    }

    #[cfg(unix)]
    #[test]
    fn the_claude_panel_sends_answers_and_stops() {
        use verdigris_ai::claude_code::{Event as E, Mode, PermissionRequest};
        let mut app = claude_app();
        assert!(
            app.claude_session.is_none(),
            "no process before the first message"
        );
        let _ = app.update(Message::ClaudeInput("  fix it  ".into()));
        let _ = app.update(Message::ClaudeSend);
        assert!(
            app.claude_session.is_some() && app.claude.busy,
            "{:?}",
            app.claude.notice
        );
        assert_eq!(app.claude.input, "");
        let run = app.claude_run;
        // A second prompt waits for the turn to end.
        let _ = app.update(Message::ClaudeInput("more".into()));
        let _ = app.update(Message::ClaudeSend);
        assert_eq!(app.claude.items.len(), 1);

        let ask = PermissionRequest {
            request_id: "r1".into(),
            tool: "Write".into(),
            input: serde_json::json!({ "file_path": "/x" }),
            tool_use_id: Some("t1".into()),
            description: "x".into(),
            suggestions: serde_json::json!([{ "type": "setMode", "mode": "acceptEdits" }]),
        };
        let _ = app.update(Message::ClaudeEvent(run, E::Permission(ask)));
        assert_eq!(app.claude.pending.len(), 1);
        let _ = app.view();
        let _ = app.update(Message::ClaudeAnswer("r1".into(), true, true));
        assert!(app.claude.pending.is_empty());
        let _ = app.update(Message::ClaudeEvent(run - 1, E::Text("stale".into())));
        let _ = app.update(Message::ClaudeEvent(
            run,
            E::Done {
                is_error: false,
                text: "ok".into(),
                cost_usd: 0.01,
                duration_ms: 900,
            },
        ));
        assert!(!app.claude.busy);
        assert!(
            !app.claude
                .items
                .iter()
                .any(|i| *i == claude_view::Item::Text("stale".into()))
        );

        let _ = app.update(Message::ClaudeMode);
        assert_eq!(app.claude.mode, Mode::AcceptEdits);
        let _ = app.update(Message::ClaudeStop);
        let _ = app.update(Message::ClaudeNew);
        assert!(app.claude_session.is_none() && app.claude.items.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn picking_a_model_restarts_on_the_next_message() {
        let mut app = claude_app();
        app.claude.input = "hi".into();
        let _ = app.update(Message::ClaudeSend);
        app.claude.session_id = Some("s1".into());
        let _ = app.update(Message::ClaudeEvent(
            app.claude_run,
            verdigris_ai::claude_code::Event::Done {
                is_error: false,
                text: String::new(),
                cost_usd: 0.0,
                duration_ms: 1,
            },
        ));
        let _ = app.update(Message::ClaudeModel);
        app.palette.as_mut().unwrap().selected = 2;
        let _ = app.update(Message::PaletteSubmit);
        assert_eq!(app.claude.model_choice.as_deref(), Some("sonnet"));
        assert_eq!(app.claude.model_label(), "Sonnet");
        assert!(
            app.claude_session.is_none(),
            "restarts with --resume on the next message"
        );
        assert_eq!(app.claude.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn claude_history_resumes_a_saved_session() {
        let home = std::env::temp_dir().join(format!("verdigris-ui-cchome-{}", std::process::id()));
        let mut app = app();
        app.config.claude_home = Some(home.clone());
        let dir = verdigris_ai::claude_code::sessions_dir(&home, &app.root());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("abc.jsonl"),
            [
                r#"{"type":"user","message":{"role":"user","content":"Explain main"}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"It starts the app."}]}}"#,
                r#"{"type":"ai-title","aiTitle":"Explain main"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let sessions = verdigris_ai::claude_code::list_sessions(&home, &app.root());
        let _ = app.update(Message::ClaudeHistoryLoaded(sessions));
        let choices = app
            .palette
            .as_ref()
            .unwrap()
            .choices
            .as_ref()
            .unwrap()
            .1
            .clone();
        assert_eq!(choices[0].0, "Explain main");
        assert_eq!(choices[0].1, "just now");
        let _ = app.update(Message::PaletteSubmit);
        assert_eq!(app.claude.session_id.as_deref(), Some("abc"));
        assert_eq!(app.claude.title.as_deref(), Some("Explain main"));
        assert_eq!(app.claude.items.len(), 2);
        let _ = app.update(Message::ClaudeHistoryLoaded(Vec::new()));
        assert!(
            app.claude
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("No earlier")
        );
        assert_eq!(relative_age(7200), "2 h ago");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn claude_gets_the_open_file_and_selection_like_vs_code() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-ccctx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lib.rs");
        std::fs::write(&file, "a\nb\nc\n").unwrap();
        let mut app = App::boot(
            Config {
                path: Some(dir.clone()),
                ..Config::default()
            },
            Instant::now(),
        )
        .0;
        assert_eq!(
            app.claude_context(),
            (Vec::new(), None),
            "no file, no context"
        );
        let _ = app.update(Message::OpenFile(file.clone()));
        let (blocks, name) = app.claude_context();
        assert_eq!(name.as_deref(), Some("lib.rs"));
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].starts_with("<ide_opened_file>The user opened the file "));
        let _ = app.update(Message::Action(Action::SelectAll));
        let (blocks, _) = app.claude_context();
        assert!(
            blocks[1].contains("selected the lines 1 to 4"),
            "{}",
            blocks[1]
        );
        let _ = app.update(Message::ClaudeToggleFile);
        assert_eq!(app.claude_context(), (Vec::new(), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn preview_dir(tag: &str) -> (PathBuf, App) {
        let dir =
            std::env::temp_dir().join(format!("verdigris-ui-preview-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let app = App::boot(
            Config {
                path: Some(dir.clone()),
                ..Config::default()
            },
            Instant::now(),
        )
        .0;
        (dir, app)
    }

    fn text_of(app: &App) -> String {
        app.workspace.active().unwrap().doc().buffer().to_string()
    }

    /// An app with `files` (name, text) open, the last one active.
    fn split_app(tag: &str, files: &[(&str, &str)]) -> (PathBuf, App, Vec<u64>) {
        let (dir, mut app) = preview_dir(tag);
        let mut ids = Vec::new();
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let _ = app.update(Message::OpenFile(path));
            ids.push(app.workspace.active().unwrap().id());
        }
        (dir, app, ids)
    }

    fn selection_of(app: &App) -> std::ops::Range<usize> {
        let doc = app.workspace.active().unwrap().doc();
        doc.selections().as_slice().last().unwrap().range()
    }

    #[test]
    fn quick_fix_lists_the_servers_actions_and_applies_one() {
        use verdigris_application::{CodeAction, TextEdit};
        let (dir, mut app, _) = split_app("fix", &[("a.rs", "let x = 1;\n")]);
        assert_eq!(
            shortcut_action(&Key::Character(".".into()), Modifiers::COMMAND),
            Some(Action::QuickFix)
        );
        let _ = app.update(Message::Action(Action::QuickFix));
        assert_eq!(app.message, "No code actions available", "no server");
        app.code_actions_request = Some(5);
        let _ = app.update(Message::Lsp("rust", LanguageEvent::CodeActions(5, vec![])));
        assert_eq!(app.message, "No code actions available");
        let at = |col| LineCol { line: 0, col };
        let fix = CodeAction {
            title: "Prefix with _".into(),
            kind: Some("quickfix".into()),
            preferred: true,
            edits: vec![(
                dir.join("a.rs"),
                vec![TextEdit {
                    range: at(4)..at(5),
                    text: "_x".into(),
                }],
            )],
        };
        app.code_actions_request = Some(6);
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::CodeActions(6, vec![fix]),
        ));
        assert!(app.palette.is_some(), "a quick pick of the actions");
        let _ = app.view();
        let _ = app.update(Message::PalettePick(Target::Choice(0)));
        assert_eq!(text_of(&app), "let _x = 1;\n");
        assert_eq!(app.message, "Prefix with _");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_folders_vscode_settings_apply_over_the_users() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        let file = dir.join(".vscode/settings.json");
        std::fs::write(&file, r#"{"editor.tabSize": 2}"#).unwrap();
        let boot = |path: PathBuf| {
            App::boot(
                Config {
                    path: Some(path),
                    ..Config::default()
                },
                Instant::now(),
            )
            .0
        };
        let mut app = boot(dir.clone());
        assert_eq!(app.prefs.tab_size, 2);
        // Edited (here or elsewhere): applied at once; removed: the user's again.
        std::fs::write(&file, r#"{"editor.tabSize": 3}"#).unwrap();
        let _ = app.update(Message::FilesChanged(vec![file.clone()]));
        assert_eq!(app.prefs.tab_size, 3);
        assert!(app.watch_wanted.contains(&dir.join(".vscode")), "watched");
        std::fs::remove_file(&file).unwrap();
        let _ = app.update(Message::FilesChanged(vec![file.clone()]));
        assert_eq!(app.prefs.tab_size, 4);
        // A single file doesn't read the folder's settings.
        std::fs::write(&file, r#"{"editor.tabSize": 2}"#).unwrap();
        std::fs::write(dir.join("a.rs"), "").unwrap();
        assert_eq!(boot(dir.join("a.rs")).prefs.tab_size, 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn files_changed_on_disk_reload_refresh_and_get_watched() {
        let (dir, mut app, _) = split_app("watch", &[("a.rs", "one")]);
        let path = dir.join("a.rs");
        assert!(app.watcher.is_some());
        assert!(
            app.watch_wanted.contains(&dir),
            "the root and a.rs's folder"
        );

        // A clean tab follows the disk.
        std::fs::write(&path, "two").unwrap();
        let _ = app.update(Message::FilesChanged(vec![path.clone()]));
        assert_eq!(text_of(&app), "two");
        assert!(!app.workspace.active().unwrap().is_dirty());

        // Unsaved changes are kept, and the user is told.
        let _ = app.update(Message::Paste(Some("!".into())));
        std::fs::write(&path, "three").unwrap();
        let _ = app.update(Message::FilesChanged(vec![path.clone()]));
        assert_eq!(text_of(&app), "two!");
        assert!(app.message.contains("changed on disk"), "{}", app.message);

        // New files show in the Explorer and reset Quick Open's list.
        app.files = Some(vec![path.clone()]);
        let new = dir.join("b.rs");
        std::fs::write(&new, "").unwrap();
        let _ = app.update(Message::FilesChanged(vec![new.clone()]));
        assert!(app.explorer.lists(&new));
        assert!(app.files.is_none());
        // A folder opened in the Explorer gets watched.
        std::fs::create_dir(dir.join("sub")).unwrap();
        let _ = app.update(Message::FilesChanged(vec![dir.join("sub")]));
        app.explorer.toggle(&dir.join("sub"));
        let _ = app.update(Message::Redraw);
        assert!(app.watch_wanted.contains(&dir.join("sub")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_watcher_reports_a_saved_file_end_to_end() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = DirWatcher::new(move |batch| tx.send(batch).is_ok()).unwrap();
        watcher.watch_dirs([dir.clone()].into());
        let path = dir.join("x.rs");
        // Saved the way editors save: a temporary file renamed over the target.
        LocalFs.write_atomic(&path, b"saved").unwrap();
        let batch = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(batch.contains(&path), "{batch:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn word_wrap_toggles_and_follows_the_width() {
        let long = "word ".repeat(40);
        let (dir, mut app, _) = split_app("wrap", &[("a.txt", &format!("{long}\nshort\n"))]);
        let rows = |app: &App| app.rows_for(app.workspace.active().unwrap()).count();
        assert_eq!(rows(&app), 3, "off by default");
        assert_eq!(
            shortcut_action(&Key::Character("z".into()), Modifiers::ALT),
            Some(Action::ToggleWordWrap)
        );
        press(
            &mut app,
            Key::Character("z".into()),
            Modifiers::ALT,
            Some("z"),
        );
        assert_eq!(rows(&app), 3, "the width isn't known yet");
        let cw = app.editor_options().char_width;
        let _ = app.update(Message::EditorArea(0, iced::Size::new(cw * 60.0, 400.0)));
        let wrapped = rows(&app);
        assert!(wrapped > 3, "{wrapped}");
        let _ = app.view();
        // Down moves to the next row on screen, still in the first line.
        let _ = app.run(Command::SetCursor(2));
        press(
            &mut app,
            Key::Named(Named::ArrowDown),
            Modifiers::empty(),
            None,
        );
        let head = selection_of(&app).end;
        assert!(head > 40 && head < 200, "{head}");
        press(
            &mut app,
            Key::Named(Named::ArrowDown),
            Modifiers::SHIFT,
            None,
        );
        assert_eq!(selection_of(&app).start, head, "Shift extends");
        // Narrower: more rows; the layout is rebuilt for the new width only.
        let _ = app.update(Message::EditorArea(0, iced::Size::new(cw * 40.0, 400.0)));
        assert!(rows(&app) > wrapped);
        // editor.wordWrap: wordWrapColumn wraps at its column whatever the width.
        app.wrap_toggled = false;
        app.write_settings(&[
            ("editor.wordWrap", Some(Value::from("wordWrapColumn"))),
            ("editor.wordWrapColumn", Some(Value::from(100))),
        ]);
        assert_eq!(rows(&app), 4, "200 chars at 100 columns: two rows");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn indentation_and_line_endings_from_the_status_bar() {
        let (dir, mut app, _) = split_app("indentpick", &[("a.go", "func a() {\n\tb()\n}\n")]);
        let tab = Key::Named(Named::Tab);
        // The file indents with tabs: Tab inserts one, whatever the settings say.
        assert_eq!(app.indent(), (false, 4));
        let _ = app.run(Command::SetCursor(0));
        press(&mut app, tab.clone(), Modifiers::empty(), None);
        assert!(text_of(&app).starts_with("\tfunc"));
        // Indent Using Spaces (the picker's first choice), then Convert.
        let _ = app.update(Message::Action(Action::IndentationPicker));
        let _ = app.view();
        let _ = app.update(Message::PalettePick(Target::Choice(0)));
        assert_eq!(app.indent(), (true, 4));
        let _ = app.update(Message::Action(Action::IndentationPicker));
        let _ = app.update(Message::PalettePick(Target::Choice(5)));
        assert_eq!(text_of(&app), "    func a() {\n    b()\n}\n");
        // End of line: CRLF, back to LF.
        let _ = app.update(Message::Action(Action::LineEndingPicker));
        let _ = app.update(Message::PalettePick(Target::Choice(1)));
        assert_eq!(text_of(&app), "    func a() {\r\n    b()\r\n}\r\n");
        let _ = app.view();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outline_lists_the_active_files_symbols() {
        use verdigris_application::{CompletionKind, DocumentSymbol};
        let (dir, mut app, _) = split_app("outline", &[("a.rs", "struct S;\nfn f() {}\n")]);
        let path = dir.join("a.rs");
        let _ = app.view();
        assert_eq!(
            app.outline.as_ref().map(|o| o.2.len()),
            Some(0),
            "no server: none"
        );
        // A server's answer to the request in flight fills it.
        let version = app.workspace.active().unwrap().doc().version();
        app.outline = None;
        app.outline_request = Some((9, path.clone(), version));
        let sym = |name: &str, line| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line, col: 3 },
            range: LineCol { line, col: 0 }..LineCol { line, col: 99 },
            depth: 0,
        };
        let found = vec![sym("S", 0), sym("f", 1)];
        let _ = app.update(Message::Lsp("rust", LanguageEvent::Symbols(9, found)));
        assert_eq!(app.outline.as_ref().unwrap().2.len(), 2);
        let _ = app.view();
        // A click on `f` goes there.
        let _ = app.update(Message::PalettePick(Target::Line(2, 4)));
        assert_eq!(selection_of(&app), 13..13);
        // The breadcrumbs and the highlight follow the symbol at the cursor.
        assert_eq!(app.symbol_path(), [1]);
        let _ = app.view();
        // Folded away, it asks nothing more.
        let _ = app.update(Message::ToggleOutline);
        assert!(!app.outline_open);
        let _ = app.run(Command::InsertText("x".into()));
        assert!(app.outline_request.is_none());
        let _ = app.view();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explorer_keys_move_open_rename_and_delete() {
        let (dir, mut app, _) = split_app("explkeys", &[("a.rs", "a")]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/x.rs"), "x").unwrap();
        std::fs::write(dir.join("b.rs"), "b").unwrap();
        app.explorer = explorer::Explorer::new(dir.clone());
        assert!(app.sidebar && app.view == View::Explorer);
        let key = |app: &mut App, k: Named| press(app, Key::Named(k), Modifiers::empty(), None);
        // A click gives the tree the keys; rows: sub/, a.rs, b.rs.
        let _ = app.update(Message::PreviewFile(dir.join("a.rs")));
        assert!(app.explorer_focus);
        let _ = app.view();
        key(&mut app, Named::ArrowUp);
        assert_eq!(app.explorer_target, Some(dir.join("sub")));
        key(&mut app, Named::ArrowRight);
        key(&mut app, Named::ArrowDown);
        assert_eq!(
            app.explorer_target,
            Some(dir.join("sub/x.rs")),
            "sub opened"
        );
        // Typing stays out of the editor; F2 asks for a new name.
        press(
            &mut app,
            Key::Character("q".into()),
            Modifiers::empty(),
            Some("q"),
        );
        assert_eq!(text_of(&app), "a");
        key(&mut app, Named::F2);
        assert!(
            matches!(&app.explorer_prompt, Some((ExplorerOp::Rename(p), _)) if *p == dir.join("sub/x.rs"))
        );
        let _ = app.update(Message::Escape);
        // Enter opens the file for good and the editor takes the keys.
        key(&mut app, Named::Enter);
        assert_eq!(app.workspace.active().unwrap().title(), "x.rs");
        assert!(!app.explorer_focus && app.preview_tab.is_none());
        press(
            &mut app,
            Key::Character("q".into()),
            Modifiers::empty(),
            Some("q"),
        );
        assert_eq!(text_of(&app), "qx");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pinned_tabs_go_first_and_stay_on_close_all() {
        let files = [("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c")];
        let (dir, mut app, ids) = split_app("pin", &files);
        let order = |app: &App| app.groups[0].tabs.clone();
        // Pin c: it moves to the front.
        let _ = app.update(Message::Action(Action::PinEditor));
        assert_eq!(order(&app), [ids[2], ids[0], ids[1]]);
        let _ = app.view();
        // Pin b from its context menu: after c.
        let _ = app.update(Message::ContextMenu(
            ContextMenu::Tab(0, ids[1]),
            iced::Point::ORIGIN,
        ));
        let _ = app.view();
        let _ = app.update(Message::ContextPick(Action::PinEditor));
        assert_eq!(order(&app), [ids[2], ids[1], ids[0]]);
        // Close All keeps the pinned ones; the pin unpins.
        let _ = app.update(Message::Action(Action::CloseAllEditors));
        assert_eq!(order(&app), [ids[2], ids[1]]);
        let _ = app.update(Message::Unpin(ids[2]));
        assert_eq!(order(&app), [ids[1], ids[2]], "after the pinned run");
        // Pin Editor on a pinned tab unpins it (the shared Ctrl+K Shift+Enter).
        let _ = app.update(Message::ActivateTab(0, ids[1]));
        let _ = app.update(Message::Action(Action::PinEditor));
        assert!(app.pinned.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn breadcrumb_clicks_reveal_in_the_explorer() {
        let (dir, mut app, _) = split_app("crumbs", &[("a.rs", "a")]);
        std::fs::create_dir_all(dir.join("src/deep")).unwrap();
        let file = dir.join("src/deep/x.rs");
        std::fs::write(&file, "x").unwrap();
        app.explorer = explorer::Explorer::new(dir.clone());
        let _ = app.update(Message::OpenFile(file.clone()));
        let _ = app.view();
        app.sidebar = false;
        let _ = app.update(Message::Reveal(file.clone()));
        assert!(app.sidebar && app.view == View::Explorer && app.explorer_focus);
        assert_eq!(app.explorer_target.as_deref(), Some(file.as_path()));
        assert!(app.explorer.lists(&file), "its folders opened");
        // Outside the folder: nothing.
        let _ = app.update(Message::Reveal(std::env::temp_dir()));
        assert_eq!(app.explorer_target.as_deref(), Some(file.as_path()));
        // explorer.autoReveal: another active file opens its folders too.
        std::fs::create_dir_all(dir.join("other")).unwrap();
        let other = dir.join("other/y.rs");
        std::fs::write(&other, "y").unwrap();
        app.explorer_focus = false;
        let _ = app.update(Message::OpenFile(other.clone()));
        assert!(app.explorer.lists(&other));
        assert_eq!(app.explorer_target.as_deref(), Some(other.as_path()));
        assert!(!app.explorer_focus, "the editor keeps the keys");
        // Reveal Active File (also in the tab menu) gives the tree the keys.
        let _ = app.update(Message::Action(Action::RevealActiveFile));
        assert!(app.explorer_focus);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explorer_drag_and_drop_moves() {
        let (dir, mut app, _) = split_app("dragdrop", &[("a.rs", "a")]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        app.explorer = explorer::Explorer::new(dir.clone());
        let _ = app.view();
        let a = dir.join("a.rs");
        // A plain click's release over a row is no drop.
        let _ = app.update(Message::DropOn(dir.join("sub")));
        assert!(app.dragging.is_none());
        // Onto its own folder (via a file beside it): nothing to do.
        let _ = app.update(Message::DragStart(a.clone()));
        let _ = app.update(Message::DropOn(a.clone()));
        assert!(app.dragging.is_none());
        // Onto a folder: asked first; Escape cancels, Enter moves (off the UI thread).
        for confirm in [false, true] {
            let _ = app.update(Message::DragStart(a.clone()));
            let _ = app.update(Message::DropOn(dir.join("sub")));
            assert_eq!(app.pending_move, Some((a.clone(), dir.join("sub"))));
            let _ = app.view();
            if confirm {
                press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
            } else {
                let _ = app.update(Message::Escape);
            }
            assert!(app.pending_move.is_none() && app.dragging.is_none());
        }
        // explorer.confirmDragAndDrop off: no question.
        app.prefs.confirm_drag_and_drop = false;
        let _ = app.update(Message::DragStart(a.clone()));
        let _ = app.update(Message::DropOn(dir.join("sub")));
        assert!(app.pending_move.is_none());
        let to = dir.join("sub/a.rs");
        std::fs::rename(&a, &to).unwrap();
        let _ = app.update(Message::Pasted(a.clone(), true, Ok(to.clone())));
        assert_eq!(
            app.workspace.active().and_then(|t| t.path()),
            Some(to.as_path())
        );
        // Released elsewhere: the drag ends.
        let _ = app.update(Message::DragStart(to));
        let _ = app.update(Message::DragEnd);
        let _ = app.update(Message::DragDone);
        assert!(app.dragging.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dropped_files_open_and_folders_show() {
        let (dir, mut app, _) = split_app("dropped", &[("a.rs", "a")]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let outside =
            std::env::temp_dir().join(format!("verdigris-dropped-{}.txt", std::process::id()));
        std::fs::write(&outside, "from outside").unwrap();
        app.explorer = explorer::Explorer::new(dir.clone());
        let _ = app.update(Message::FileDropped(outside.clone()));
        assert_eq!(text_of(&app), "from outside");
        let _ = app.update(Message::FileDropped(dir.join("sub")));
        assert_eq!(app.explorer_target, Some(dir.join("sub")));
        // Another folder starts its own window (tests start no process).
        let _ = app.update(Message::FileDropped(std::env::temp_dir()));
        assert!(app.message.contains("Can't start"), "{}", app.message);
        let _ = std::fs::remove_file(outside);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn column_selection_mode_boxes_with_shift_arrows() {
        let (dir, mut app, _) = split_app("colmode", &[("a.rs", "abcd\nab\nabcd\n")]);
        let _ = app.run(Command::SetCursor(1));
        let shift = |app: &mut App, k: Named| press(app, Key::Named(k), Modifiers::SHIFT, None);
        let _ = app.update(Message::Action(Action::ToggleColumnSelection));
        assert!(app.column_mode);
        let _ = app.view();
        shift(&mut app, Named::ArrowDown);
        shift(&mut app, Named::ArrowDown);
        shift(&mut app, Named::ArrowRight);
        shift(&mut app, Named::ArrowRight);
        let sels = |app: &App| -> Vec<(usize, usize)> {
            let doc = app.workspace.active().unwrap().doc();
            let mut v: Vec<_> = doc
                .selections()
                .iter()
                .map(|s| (s.start(), s.end()))
                .collect();
            v.sort_unstable();
            v
        };
        // Columns 1..3 on each line; "ab" is cut short at its end.
        assert_eq!(sels(&app), [(1, 3), (6, 7), (9, 11)]);
        shift(&mut app, Named::ArrowUp);
        assert_eq!(sels(&app), [(1, 3), (6, 7)]);
        // Off again: Shift+Arrow extends the usual way.
        let _ = app.update(Message::Action(Action::ToggleColumnSelection));
        let _ = app.run(Command::SetCursor(1));
        shift(&mut app, Named::ArrowDown);
        assert_eq!(sels(&app), [(1, 6)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn split_groups_resize_by_their_sash() {
        let (dir, mut app, _) = split_app("groupsize", &[("a.rs", "a")]);
        let _ = app.update(Message::Action(Action::SplitRight));
        let _ = app.update(Message::GroupArea(0, Size::new(500.0, 600.0)));
        assert_eq!(app.groups[0].area.width, 500.0);
        let _ = app.view();
        // Dragged: that width from now on (never below a usable editor).
        let _ = app.update(Message::GroupSize(0, 320.0));
        assert_eq!(app.groups[0].size, Some(320.0));
        let _ = app.view();
        let _ = app.update(Message::GroupSize(0, 20.0));
        assert_eq!(app.groups[0].size, Some(120.0));
        // Another group: the room is shared equally again.
        let _ = app.update(Message::Action(Action::SplitDown));
        assert!(app.groups.iter().all(|g| g.size.is_none()));
        let _ = app.view();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tabs_keep_their_scroll_position() {
        let (dir, mut app, ids) = split_app("tabtops", &[("a.rs", "a"), ("b.rs", "b")]);
        // a.rs was scrolled down, then b.rs shown: a.rs comes back there.
        app.tab_tops.insert(ids[0], 300.0);
        let _ = app.update(Message::ActivateTab(0, ids[1]));
        assert_eq!(app.top, 0.0);
        let _ = app.update(Message::ActivateTab(0, ids[0]));
        assert_eq!(app.top, 300.0);
        // A closed tab's position goes with it.
        let _ = app.update(Message::CloseTab(0, ids[0]));
        assert!(!app.tab_tops.contains_key(&ids[0]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explorer_copy_cut_and_paste() {
        let (dir, mut app, _) = split_app("explpaste", &[("a.rs", "a")]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        app.explorer = explorer::Explorer::new(dir.clone());
        let a = dir.join("a.rs");
        let _ = app.update(Message::PreviewFile(a.clone()));
        let ctrl = |app: &mut App, k: &str| {
            press(app, Key::Character(k.into()), Modifiers::COMMAND, None);
        };
        ctrl(&mut app, "c");
        assert_eq!(app.file_clipboard, Some((a.clone(), false)));
        assert_eq!(
            text_of(&app),
            "a",
            "the editor's Copy didn't run on the text"
        );
        ctrl(&mut app, "x");
        assert_eq!(app.file_clipboard, Some((a.clone(), true)));
        // The paste itself runs off the UI thread; its answer moves the tab along.
        ctrl(&mut app, "v");
        let to = dir.join("sub/a.rs");
        std::fs::rename(&a, &to).unwrap();
        let _ = app.update(Message::Pasted(a.clone(), true, Ok(to.clone())));
        assert_eq!(
            app.workspace.active().and_then(|t| t.path()),
            Some(to.as_path())
        );
        assert_eq!(app.explorer_target.as_deref(), Some(to.as_path()));
        assert!(app.file_clipboard.is_none(), "a cut pastes once");
        let _ = app.update(Message::Pasted(to.clone(), false, Err("disk full".into())));
        assert!(app.message.contains("disk full"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explorer_clicks_share_one_preview_tab() {
        let (dir, mut app, ids) = split_app("previewtab", &[("a.rs", "a")]);
        for name in ["b.rs", "c.rs", "d.rs"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
        let titles =
            |app: &App| -> Vec<String> { app.workspace.tabs().iter().map(|t| t.title()).collect() };
        let click = |app: &mut App, name: &str| {
            let _ = app.update(Message::PreviewFile(dir.join(name)));
        };
        click(&mut app, "b.rs");
        let b = app.workspace.active().unwrap().id();
        assert_eq!(app.preview_tab, Some(b));
        let _ = app.view();
        click(&mut app, "c.rs");
        assert_eq!(titles(&app), ["a.rs", "c.rs"], "c took b's preview tab");
        // An already open file just comes forward, a.rs stays pinned.
        click(&mut app, "a.rs");
        assert_eq!(app.workspace.active().unwrap().id(), ids[0]);
        assert_eq!(titles(&app).len(), 2);
        // Edited, the preview tab is kept.
        click(&mut app, "c.rs");
        let _ = app.update(Message::Paste(Some("!".into())));
        assert_eq!(app.preview_tab, None);
        click(&mut app, "d.rs");
        assert_eq!(titles(&app), ["a.rs", "c.rs", "d.rs"]);
        // A double-click on its tab keeps it too.
        let d = app.workspace.active().unwrap().id();
        let _ = app.update(Message::PinTab(d));
        click(&mut app, "b.rs");
        assert_eq!(titles(&app), ["a.rs", "c.rs", "d.rs", "b.rs"]);
        // workbench.editor.enablePreview off: every click keeps its tab.
        app.prefs.enable_preview = false;
        let b = app.workspace.active().unwrap().id();
        let _ = app.update(Message::PinTab(b));
        std::fs::write(dir.join("e.rs"), "e").unwrap();
        click(&mut app, "e.rs");
        assert_eq!(app.preview_tab, None);
        assert_eq!(titles(&app).len(), 5);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folding_controls_always_marks_every_foldable_line() {
        let text = "fn a() {\n    if x {\n        y;\n    }\n}\n";
        let (dir, mut app, _) = split_app("foldctl", &[("a.rs", text)]);
        let lines = |app: &App| {
            let t = app.workspace.active().unwrap();
            app.foldable_for(t, 0.0, 400.0)
        };
        assert!(lines(&app).is_empty(), "mouseover: folded ones only");
        app.prefs.folding_controls = prefs::FoldingControls::Always;
        assert_eq!(lines(&app), [0, 1]);
        let _ = app.view();
        let _ = app.run(Command::SetCursor(0));
        let _ = app.run(Command::InsertText("\n".into()));
        assert_eq!(lines(&app), [1, 2], "follows the text");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folding_ranges_from_the_server_fold_comments() {
        let text = "// a\n// b\nfn f() {\n    x;\n}\n";
        let (dir, mut app, _) = split_app("foldlsp", &[("a.rs", text)]);
        let path = dir.join("a.rs");
        let _ = app.view();
        assert!(app.folding_request.is_none(), "no server: nothing asked");
        let version = app.workspace.active().unwrap().doc().version();
        app.folding_request = Some((9, path.clone(), version));
        // An answer to another request changes nothing.
        let ranges = vec![(0, 1), (2, 3)];
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::FoldingRanges(8, ranges.clone()),
        ));
        assert!(app.folding_request.is_some());
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::FoldingRanges(9, ranges),
        ));
        assert!(app.folding_request.is_none());
        assert_eq!(app.folding, Some((path, version)));
        let doc = app.workspace.active().unwrap().doc();
        assert_eq!(region_at(doc, 0), Some((0, 1)), "the comment block folds");
        let _ = app.update(Message::Action(Action::FoldAll));
        let doc = app.workspace.active().unwrap().doc();
        assert_eq!(doc.folds().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outline_sorts_within_each_parent() {
        use verdigris_application::{CompletionKind as K, DocumentSymbol};
        let sym = |name: &str, depth, kind| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind,
            pos: LineCol { line: 0, col: 0 },
            range: LineCol { line: 0, col: 0 }..LineCol { line: 0, col: 0 },
            depth,
        };
        let symbols = [
            sym("zeta", 0, K::Function),
            sym("Beta", 0, K::Type),
            sym("y", 1, K::Field),
            sym("x", 1, K::Field),
            sym("alpha", 0, K::Function),
        ];
        let names = |sort| -> Vec<&str> {
            outline_order(&symbols, sort)
                .into_iter()
                .map(|i| symbols[i].name.as_str())
                .collect()
        };
        assert_eq!(
            names(OutlineSort::Position),
            ["zeta", "Beta", "y", "x", "alpha"]
        );
        assert_eq!(
            names(OutlineSort::Name),
            ["alpha", "Beta", "x", "y", "zeta"]
        );
        assert_eq!(
            names(OutlineSort::Category),
            ["Beta", "x", "y", "alpha", "zeta"]
        );
        assert_eq!(OutlineSort::Category.next(), OutlineSort::Position);
    }

    #[test]
    fn page_down_and_up_move_a_screen() {
        let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let (dir, mut app, _) = split_app("paging", &[("a.rs", text.as_str())]);
        let lh = app.line_height();
        app.height = 10.0 * lh;
        let _ = app.run(Command::SetCursor(2)); // line 0, col 2
        let line = |app: &App| {
            let doc = app.workspace.active().unwrap().doc();
            doc.buffer().line_col(selection_of(app).end)
        };
        let key = |app: &mut App, k: Named, m: Modifiers| press(app, Key::Named(k), m, None);
        key(&mut app, Named::PageDown, Modifiers::empty());
        assert_eq!(
            line(&app),
            LineCol { line: 9, col: 2 },
            "a screen less one, same column"
        );
        assert_eq!(app.top, 9.0 * lh, "the view scrolled as far");
        key(&mut app, Named::PageDown, Modifiers::SHIFT);
        assert_eq!(line(&app).line, 18);
        assert_eq!(
            selection_of(&app).start,
            text.find("line 9").unwrap() + 2,
            "selecting"
        );
        key(&mut app, Named::PageUp, Modifiers::empty());
        key(&mut app, Named::PageUp, Modifiers::empty());
        key(&mut app, Named::PageUp, Modifiers::empty());
        assert_eq!(selection_of(&app), 0..0, "past the top: the start");
        assert_eq!(app.top, 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ctrl_click_asks_for_the_definition() {
        let (dir, mut app, _) = split_app("ctrlclick", &[("a.rs", "one two")]);
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::ORIGIN,
            Modifiers::COMMAND,
        ));
        // No language server in tests: it says so, as F12 does.
        assert!(
            app.message.contains("No language server")
                || app.output.iter().any(|l| l.contains("No language server"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dragging_after_double_or_triple_click_goes_by_words_or_lines() {
        let (dir, mut app, _) =
            split_app("worddrag", &[("a.rs", "alpha beta gamma\nsecond line\n")]);
        let cw = app.editor_char_width;
        let gutter = editor::gutter_cols(3, app.prefs.line_numbers) as f32;
        let lh = app.line_height();
        let at = |col: f32, line: f32| iced::Point::new((gutter + col) * cw, (line + 0.5) * lh);
        let _ = app.update(Message::EditorDoubleClick(0, at(7.0, 0.0))); // beta
        assert_eq!(selection_of(&app), 6..10);
        let _ = app.update(Message::EditorDrag(at(13.0, 0.0))); // into gamma
        assert_eq!(selection_of(&app), 6..16, "to gamma's end");
        let _ = app.update(Message::EditorDrag(at(1.0, 0.0))); // back into alpha
        let doc = app.workspace.active().unwrap().doc();
        let s = doc.selections().as_slice()[0];
        assert_eq!((s.anchor, s.head), (10, 0), "alpha's start, beta still in");
        // Triple-click then drag down: whole lines.
        let _ = app.update(Message::EditorTripleClick(0, at(2.0, 0.0)));
        let _ = app.update(Message::EditorDrag(at(3.0, 1.0)));
        assert_eq!(selection_of(&app), 0..29);
        // A plain press ends it.
        let _ = app.update(Message::EditorPress(0, at(2.0, 1.0), Modifiers::empty()));
        assert!(app.drag_unit.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_terminal_launch_detaches_unless_asked_to_wait() {
        let config = Config::default();
        assert!(
            wants_detach(&config, true),
            "verdigris . gives the terminal back"
        );
        assert!(
            !wants_detach(&config, false),
            "from a launcher or New Window: nothing to give back"
        );
        let wait = Config {
            wait: true,
            ..Config::default()
        };
        assert!(
            !wants_detach(&wait, true),
            "--wait, and the detached copy itself"
        );
        let measure = Config {
            measure: true,
            ..Config::default()
        };
        assert!(
            !wants_detach(&measure, true),
            "--measure prints to the terminal"
        );
        let bench = Config {
            bench_frames: 10,
            ..Config::default()
        };
        assert!(!wants_detach(&bench, true));
    }

    #[test]
    fn dragging_the_selection_moves_or_copies_it() {
        let (dir, mut app, _) = split_app("textdrag", &[("a.rs", "one two three")]);
        let cw = app.editor_char_width;
        let gutter = editor::gutter_cols(1, app.prefs.line_numbers) as f32;
        let lh = app.line_height();
        let at = |col: f32| iced::Point::new((gutter + col) * cw, 0.5 * lh);
        let text = |app: &App| text_of(app);
        let _ = app.run(Command::Select(vec![(4, 7)])); // "two"
        // Pressed on it, released at the end: moved there, still selected.
        let _ = app.update(Message::EditorPress(0, at(5.0), Modifiers::empty()));
        assert_eq!(
            selection_of(&app),
            4..7,
            "a press on it keeps the selection"
        );
        let _ = app.update(Message::EditorDrag(at(13.0)));
        let _ = app.update(Message::EditorRelease(0, at(13.0)));
        assert_eq!(text(&app), "one  threetwo");
        assert_eq!(selection_of(&app), 10..13);
        // Back to the front: moved before.
        let _ = app.update(Message::EditorPress(0, at(11.0), Modifiers::empty()));
        let _ = app.update(Message::EditorRelease(0, at(0.0)));
        assert_eq!(text(&app), "twoone  three");
        assert_eq!(selection_of(&app), 0..3);
        // With Ctrl held at the drop, copied.
        app.modifiers = Modifiers::CTRL | Modifiers::ALT;
        let _ = app.update(Message::EditorPress(0, at(1.0), Modifiers::empty()));
        let _ = app.update(Message::EditorRelease(0, at(13.0)));
        assert_eq!(text(&app), "twoone  threetwo");
        app.modifiers = Modifiers::empty();
        // A press on the left half of its first char is on it too.
        let _ = app.run(Command::Select(vec![(0, 3)]));
        let _ = app.update(Message::EditorPress(0, at(0.2), Modifiers::empty()));
        assert!(app.text_drag.is_some());
        let _ = app.update(Message::EditorRelease(0, at(0.2)));
        // Released where it was pressed: a plain click.
        let _ = app.update(Message::EditorPress(0, at(14.0), Modifiers::empty()));
        let _ = app.update(Message::EditorRelease(0, at(14.0)));
        assert_eq!(selection_of(&app), 14..14);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn triple_click_selects_the_line() {
        let (dir, mut app, _) = split_app("triple", &[("a.rs", "one\ntwo three\nfour")]);
        let lh = app.line_height();
        let _ = app.update(Message::EditorTripleClick(
            0,
            iced::Point::new(200.0, lh * 1.5),
        ));
        assert_eq!(selection_of(&app), 4..14, "the line and its break");
        let _ = app.update(Message::EditorTripleClick(
            0,
            iced::Point::new(200.0, lh * 2.5),
        ));
        assert_eq!(selection_of(&app), 14..18, "the last line has no break");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn scroll_lines_and_pages_and_switch_editors() {
        let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let (dir, mut app, ids) =
            split_app("scrollkeys", &[("a.rs", text.as_str()), ("b.rs", "b")]);
        let _ = app.update(Message::ActivateTab(0, ids[0]));
        let lh = app.line_height();
        app.height = 10.0 * lh;
        let key = |app: &mut App, k: Named, m: Modifiers| press(app, Key::Named(k), m, None);
        let cursor = selection_of(&app);
        if !cfg!(target_os = "macos") {
            key(&mut app, Named::ArrowDown, Modifiers::CTRL);
            key(&mut app, Named::ArrowDown, Modifiers::CTRL);
            assert_eq!(app.top, 2.0 * lh, "two lines down");
            assert_eq!(selection_of(&app), cursor, "the cursor stays");
            key(&mut app, Named::ArrowUp, Modifiers::CTRL);
            assert_eq!(app.top, lh);
        }
        key(&mut app, Named::PageDown, Modifiers::ALT);
        assert_eq!(app.top, 10.0 * lh, "a page (9 rows) more");
        assert_eq!(selection_of(&app), cursor);
        key(&mut app, Named::PageUp, Modifiers::ALT);
        key(&mut app, Named::PageUp, Modifiers::ALT);
        assert_eq!(app.top, 0.0, "not past the top");
        // Ctrl+PageDown: the next editor.
        key(&mut app, Named::PageDown, Modifiers::COMMAND);
        assert_eq!(app.workspace.active().unwrap().id(), ids[1]);
        key(&mut app, Named::PageUp, Modifiers::COMMAND);
        assert_eq!(app.workspace.active().unwrap().id(), ids[0]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn peek_definition_shows_the_code_under_the_cursor() {
        let text = "fn target() {}\nfn main() {\n    target();\n}\n";
        let (dir, mut app, _) = split_app("peek", &[("a.rs", text)]);
        let path = dir.join("a.rs");
        let _ = app.run(Command::SetCursor(text.find("target();").unwrap()));
        assert_eq!(
            shortcut_action(&Key::Named(Named::F12), Modifiers::ALT),
            Some(Action::PeekDefinition)
        );
        // The server's answer to a peek opens the card instead of jumping.
        app.definition_request = Some(3);
        app.peek_wanted = true;
        let at = |line, col| verdigris_application::Location {
            path: path.clone(),
            pos: LineCol { line, col },
        };
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::Definition(3, vec![at(0, 3)]),
        ));
        let peek = app.peek.as_ref().expect("a peek card");
        assert_eq!((peek.first, peek.lines[0].as_str()), (0, "fn target() {}"));
        assert_eq!(
            selection_of(&app).start,
            text.find("target();").unwrap(),
            "no jump"
        );
        let _ = app.view();
        // Escape closes it; an edit too.
        let _ = app.update(Message::Escape);
        assert!(app.peek.is_none());
        app.definition_request = Some(4);
        app.peek_wanted = true;
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::Definition(4, vec![at(0, 3)]),
        ));
        assert!(app.peek.is_some());
        let _ = app.update(Message::Paste(Some("x".into())));
        assert!(app.peek.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn implementations_and_type_definitions_have_their_keys() {
        let f12 = Key::Named(Named::F12);
        assert_eq!(
            shortcut_action(&f12, Modifiers::CTRL),
            Some(Action::GoToImplementation)
        );
        assert_eq!(
            shortcut_action(&f12, Modifiers::empty()),
            Some(Action::GoToDefinition)
        );
        assert_eq!(
            keymap::command("editor.action.goToTypeDefinition"),
            Some(Action::GoToTypeDefinition)
        );
        // Without a server, they say so.
        let mut app = app();
        let _ = app.update(Message::Action(Action::GoToImplementation));
        let _ = app.update(Message::Action(Action::GoToTypeDefinition));
    }

    #[test]
    fn breadcrumb_symbols_list_their_siblings() {
        use verdigris_application::{CompletionKind, DocumentSymbol};
        let sym = |name: &str, depth, line| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line, col: 4 },
            range: LineCol { line, col: 0 }..LineCol { line, col: 9 },
            depth,
        };
        let symbols = vec![
            sym("S", 0, 0),
            sym("impl S", 0, 2),
            sym("new", 1, 3),
            sym("go", 1, 6),
            sym("inner", 2, 7),
            sym("stop", 1, 9),
            sym("main", 0, 12),
        ];
        assert_eq!(symbol_siblings(&symbols, 3), [2, 3, 5], "impl S's methods");
        assert_eq!(symbol_siblings(&symbols, 0), [0, 1, 6], "top level");
        assert_eq!(symbol_siblings(&symbols, 4), [4]);
        // The click lists them; a pick goes there.
        let text = "xxxxxxxxxx\n".repeat(14);
        let (dir, mut app, _) = split_app("crumbsyms", &[("a.rs", text.as_str())]);
        let path = dir.join("a.rs");
        let version = app.workspace.active().unwrap().doc().version();
        app.outline = Some((path, version, symbols));
        let _ = app.update(Message::BreadcrumbSymbol(3));
        assert!(matches!(&app.quick_pick, Some(QuickPick::Symbols(p)) if p.len() == 3));
        let _ = app.view();
        let _ = app.update(Message::PalettePick(Target::Choice(2)));
        let doc = app.workspace.active().unwrap().doc();
        assert_eq!(
            doc.buffer().line_col(selection_of(&app).start).line,
            9,
            "stop"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn outline_filter_keeps_matches_with_their_parents() {
        use verdigris_application::{CompletionKind, DocumentSymbol};
        let sym = |name: &str, depth| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line: 0, col: 0 },
            range: LineCol { line: 0, col: 0 }..LineCol { line: 0, col: 0 },
            depth,
        };
        let symbols = [
            sym("impl App", 0),
            sym("update", 1),
            sym("view", 1),
            sym("helper", 2),
            sym("main", 0),
        ];
        let shown = |f: &str| -> Vec<&str> {
            let keep = outline_keep(&symbols, f);
            symbols
                .iter()
                .zip(keep)
                .filter(|(_, k)| *k)
                .map(|(s, _)| s.name.as_str())
                .collect()
        };
        assert_eq!(shown(""), ["impl App", "update", "view", "helper", "main"]);
        assert_eq!(shown("HELP"), ["impl App", "view", "helper"]);
        assert_eq!(shown("main"), ["main"]);
        assert!(shown("zzz").is_empty());
    }

    #[test]
    fn enter_indents_like_vs_code() {
        let (dir, mut app, _) = split_app("enter", &[("a.rs", "fn a() {}\n")]);
        let _ = app.run(Command::SetCursor(8)); // between { and }
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "fn a() {\n    \n}\n");
        assert_eq!(selection_of(&app), 13..13);
        // editor.tabSize applies.
        app.write_settings(&[("editor.tabSize", Some(Value::from(2)))]);
        press(
            &mut app,
            Key::Character("(".into()),
            Modifiers::empty(),
            Some("("),
        );
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "fn a() {\n    (\n      \n    )\n}\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn word_suggestions_without_a_language_server() {
        let (dir, mut app, _) = split_app("words", &[("notes.txt", "alphabet soup\n")]);
        let _ = app.update(Message::Action(Action::SelectAll));
        let end = app.workspace.active().unwrap().doc().buffer().len_chars();
        let _ = app.run(Command::SetCursor(end));
        for c in ["a", "l"] {
            press(
                &mut app,
                Key::Character(c.into()),
                Modifiers::empty(),
                Some(c),
            );
        }
        let c = app.completion.as_ref().expect("suggestions");
        let shown: Vec<&str> = c.shown.iter().map(|&i| c.items[i].label.as_str()).collect();
        assert_eq!(shown, ["alphabet"]);
        let _ = app.view();
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "alphabet soup\nalphabet");
        // Turned off: nothing is suggested.
        app.write_settings(&[("editor.wordBasedSuggestions", Some(Value::from("off")))]);
        press(
            &mut app,
            Key::Character("s".into()),
            Modifiers::empty(),
            Some("s"),
        );
        assert!(app.completion.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shift_alt_drag_selects_a_column() {
        let (dir, mut app, _) = split_app("boxsel", &[("a.rs", "abcd\nefgh\nij\n")]);
        let opts = app.editor_options();
        let gutter = 7.0; // "  1    ": three digits and four of padding
        let at = |line: f32, col: f32| {
            iced::Point::new(
                (gutter + col) * opts.char_width,
                (line + 0.5) * opts.line_height,
            )
        };
        let _ = app.update(Message::EditorPress(
            0,
            at(0.0, 1.0),
            Modifiers::SHIFT | Modifiers::ALT,
        ));
        let _ = app.update(Message::EditorDrag(at(2.0, 3.0)));
        let doc = app.workspace.active().unwrap().doc();
        let got: Vec<_> = doc.selections().iter().map(|s| s.range()).collect();
        assert_eq!(got, [1..3, 6..8, 11..12], "the short last line to its end");
        // A plain press ends it: dragging selects text again.
        let _ = app.update(Message::EditorPress(0, at(0.0, 0.0), Modifiers::empty()));
        let _ = app.update(Message::EditorDrag(at(1.0, 2.0)));
        assert_eq!(selection_of(&app), 0..7);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cursor_undo_goes_back_through_cursor_moves() {
        let (dir, mut app, _) = split_app("curundo", &[("a.rs", "abcdef\n")]);
        let ch = |c: &str| Key::Character(c.into());
        for pos in [1, 3, 5] {
            let _ = app.update(Message::PalettePick(Target::Line(1, pos + 1)));
        }
        assert_eq!(selection_of(&app), 5..5);
        press(&mut app, ch("u"), Modifiers::COMMAND, None);
        assert_eq!(selection_of(&app), 3..3);
        press(&mut app, ch("u"), Modifiers::COMMAND, None);
        assert_eq!(selection_of(&app), 1..1);
        // Cursor Redo (Ctrl+Shift+U) steps forward again.
        let redo = Modifiers::COMMAND | Modifiers::SHIFT;
        press(&mut app, ch("U"), redo, None);
        assert_eq!(selection_of(&app), 3..3);
        press(&mut app, ch("u"), Modifiers::COMMAND, None);
        assert_eq!(selection_of(&app), 1..1);
        // A move of its own forgets what was undone.
        let _ = app.update(Message::PalettePick(Target::Line(1, 3)));
        press(&mut app, ch("U"), redo, None);
        assert_eq!(selection_of(&app), 2..2);
        // An edit starts over: nothing to go back to.
        let _ = app.update(Message::Action(Action::InsertLineBelow));
        let at = selection_of(&app);
        press(&mut app, ch("u"), Modifiers::COMMAND, None);
        assert_eq!(selection_of(&app), at);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expand_selection_follows_the_syntax_tree() {
        let text = "fn f() {\n    let x = a + b;\n}\n";
        let (dir, mut app, _) = split_app("smartts", &[("a.rs", text)]);
        let at = text.find("a + b").unwrap();
        let _ = app.run(Command::SetCursor(at));
        let mut seen = Vec::new();
        for _ in 0..4 {
            let _ = app.update(Message::Action(Action::ExpandSelection));
            let r = selection_of(&app);
            seen.push(text[r].to_string());
        }
        assert_eq!(seen[..3], ["a", "a + b", "let x = a + b;"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expand_selection_takes_the_language_servers_ranges() {
        // C has no grammar here: the server's ranges give `a + b` and the statement.
        let text = "int f() {\n  int x = a + b;\n}\n";
        let (dir, mut app, _) = split_app("smartlsp", &[("a.c", text)]);
        let at = text.find("a + b").unwrap();
        let _ = app.run(Command::SetCursor(at));
        let version = app.workspace.active().unwrap().doc().version();
        let lc = |col| LineCol { line: 1, col };
        let ranges = vec![lc(10)..lc(11), lc(10)..lc(15), lc(2)..lc(16)];
        for (step, want) in ["a", "a + b", "int x = a + b;"].into_iter().enumerate() {
            let asked = app.selection_ranges();
            app.expand_request = Some((7, version, asked));
            let event = LanguageEvent::SelectionRanges(7, ranges.clone());
            let _ = app.update(Message::Lsp("c", event));
            assert_eq!(&text[selection_of(&app)], want, "step {step}");
        }
        // A stale answer (the selection moved since) does nothing.
        app.expand_request = Some((8, version, vec![(0, 0)]));
        let before = selection_of(&app);
        let _ = app.update(Message::Lsp("c", LanguageEvent::SelectionRanges(8, ranges)));
        assert_eq!(selection_of(&app), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expand_and_shrink_selection() {
        let (dir, mut app, _) = split_app("smart", &[("a.rs", "f(ab, c)\n")]);
        let mods = if cfg!(target_os = "macos") {
            Modifiers::CTRL | Modifiers::SHIFT | Modifiers::LOGO
        } else {
            Modifiers::SHIFT | Modifiers::ALT
        };
        let right = Key::Named(Named::ArrowRight);
        let left = Key::Named(Named::ArrowLeft);
        let _ = app.run(Command::SetCursor(3)); // in "ab"
        press(&mut app, right.clone(), mods, None);
        assert_eq!(selection_of(&app), 2..4, "ab");
        press(&mut app, right.clone(), mods, None);
        assert_eq!(selection_of(&app), 2..7, "the parentheses' contents");
        press(&mut app, left.clone(), mods, None);
        assert_eq!(selection_of(&app), 2..4, "back to ab");
        press(&mut app, left.clone(), mods, None);
        assert_eq!(selection_of(&app), 3..3, "back to the cursor");
        // Moving the cursor forgets the history: Shrink does nothing then.
        press(&mut app, right.clone(), mods, None);
        let _ = app.run(Command::SetCursor(0));
        press(&mut app, left, mods, None);
        assert_eq!(selection_of(&app), 0..0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn indent_outdent_lines_and_parameter_hints() {
        let (dir, mut app, _) = split_app("indent", &[("a.rs", "x\n")]);
        let ch = |c: &str| Key::Character(c.into());
        press(&mut app, ch("]"), Modifiers::COMMAND, None);
        assert_eq!(text_of(&app), "    x\n");
        press(&mut app, ch("["), Modifiers::COMMAND, None);
        assert_eq!(text_of(&app), "x\n");
        let space = Key::Named(Named::Space);
        let _ = app.completion_key(&space, Modifiers::CTRL | Modifiers::SHIFT);
        assert!(app.signature_wanted && !app.completion_wanted);
        app.signature_wanted = false;
        let _ = app.completion_key(&space, Modifiers::CTRL);
        assert!(app.completion_wanted && !app.signature_wanted);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keyboard_shortcuts_editor_binds_keys() {
        let (dir, mut app, _) = split_app("keysui", &[("a.rs", "one\ntwo\n")]);
        let file = dir.join("config/keybindings.json");
        app.config.keybindings = Some(file.clone());
        let _ = app.update(Message::Action(Action::OpenKeyboardShortcuts));
        let _ = app.update(Message::Keys(keys_view::Msg::Query("delete line".into())));
        let _ = app.view();
        let state = app.keys_ui.as_ref().unwrap();
        let hits = keys_view::matching(&app.keys_rows, &state.query);
        let row = hits[0];
        assert_eq!(app.keys_rows[row].id, Some("editor.action.deleteLines"));
        assert!(!app.keys_rows[row].user, "a default binding");
        // Record Alt+D, then Enter: written to the file and applied at once.
        let _ = app.update(Message::Keys(keys_view::Msg::Record(row)));
        press(
            &mut app,
            Key::Character("d".into()),
            Modifiers::ALT,
            Some("d"),
        );
        let _ = app.view();
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"key\": \"alt+d\", \"command\": \"editor.action.deleteLines\""),
            "{saved}"
        );
        let r = &app.keys_rows[row];
        assert_eq!((r.keys.as_str(), r.user), ("Alt+D", true));
        let _ = app.update(Message::Keys(keys_view::Msg::Close));
        press(
            &mut app,
            Key::Character("d".into()),
            Modifiers::ALT,
            Some("d"),
        );
        assert_eq!(text_of(&app), "two\n", "Alt+D deleted the line");
        // Escape cancels a recording without binding anything.
        let _ = app.update(Message::Action(Action::OpenKeyboardShortcuts));
        let _ = app.update(Message::Keys(keys_view::Msg::Record(row)));
        press(
            &mut app,
            Key::Named(Named::Escape),
            Modifiers::empty(),
            None,
        );
        assert!(app.keys_ui.as_ref().unwrap().recording.is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
        // Remove: Alt+D does nothing any more and the row shows no keys.
        let _ = app.update(Message::Keys(keys_view::Msg::Remove(row)));
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("\"key\": \"alt+d\", \"command\": \"-editor.action.deleteLines\""),
            "{saved}"
        );
        assert_eq!(app.keys_rows[row].keys, "");
        let _ = app.update(Message::Keys(keys_view::Msg::Close));
        press(
            &mut app,
            Key::Character("d".into()),
            Modifiers::ALT,
            Some("d"),
        );
        assert_eq!(text_of(&app), "two\n", "nothing deleted");
        // Reset: both entries go, the default keys are back.
        let _ = app.update(Message::Action(Action::OpenKeyboardShortcuts));
        let _ = app.update(Message::Keys(keys_view::Msg::Reset(row)));
        let reset = std::fs::read_to_string(&file).unwrap();
        assert!(!reset.contains("deleteLines"), "{reset}");
        let r = &app.keys_rows[row];
        assert!(!r.user && !r.keys.is_empty(), "{r:?}");
        // A chord: two keys, then Enter.
        let _ = app.update(Message::Keys(keys_view::Msg::Record(row)));
        for k in ["k", "x"] {
            press(&mut app, Key::Character(k.into()), Modifiers::CTRL, None);
        }
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"key\": \"ctrl+k ctrl+x\""), "{saved}");
        assert_eq!(app.keys_rows[row].keys, "Ctrl+K Ctrl+X");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chords_and_keybindings_json() {
        let (dir, mut app, _) = split_app("keys", &[("a.rs", "a"), ("b.rs", "b")]);
        let file = dir.join("config/keybindings.json");
        app.config.keybindings = Some(file.clone());
        let primary = Modifiers::COMMAND;
        let ch = |c: &str| Key::Character(c.into());
        // VS Code's Ctrl+K Ctrl+W: close all editors.
        press(&mut app, ch("k"), primary, None);
        assert!(
            app.message.contains("Waiting for second key"),
            "{}",
            app.message
        );
        press(&mut app, ch("w"), primary, None);
        assert!(app.workspace.tabs().is_empty());
        press(&mut app, ch("k"), primary, None);
        press(&mut app, ch("q"), Modifiers::empty(), Some("q"));
        assert!(app.message.contains("is not a command"));
        // Open Keyboard Shortcuts (JSON) creates the file; a binding in it applies
        // as soon as it is saved.
        let _ = app.update(Message::Action(Action::OpenKeybindingsJson));
        assert!(file.is_file() && app.workspace.active().is_some());
        std::fs::write(
            &file,
            r#"[{"key": "alt+n", "command": "workbench.action.files.newUntitledFile"}]"#,
        )
        .unwrap();
        let _ = app.update(Message::FilesChanged(vec![file.clone()]));
        let before = app.workspace.tabs().len();
        press(&mut app, ch("n"), Modifiers::ALT, Some("n"));
        assert_eq!(
            app.workspace.tabs().len(),
            before + 1,
            "alt+n made a new file"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folding_by_keys_and_gutter_clicks() {
        let (dir, mut app, _) = split_app("fold", &[("a.rs", "fn a() {\n    x;\n    y;\n}\nz\n")]);
        let key = |c: &str| Key::Character(c.into());
        let mods = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(shortcut_action(&key("{"), mods), Some(Action::Fold));
        assert_eq!(shortcut_action(&key("]"), mods), Some(Action::Unfold));
        let hidden = |app: &App| editor::Rows::new(app.workspace.active().unwrap().doc()).count();
        let _ = app.run(Command::SetCursor(12)); // on "x;"
        let _ = app.update(Message::Action(Action::Fold));
        assert_eq!(hidden(&app), 4, "x; and y; hidden");
        assert_eq!(
            selection_of(&app),
            8..8,
            "the cursor moved to the end of the first line"
        );
        let _ = app.view();
        let _ = app.update(Message::Action(Action::Unfold));
        assert_eq!(hidden(&app), 6);
        // A click on line 1's gutter folds it; again unfolds.
        let lh = app.line_height();
        let gutter = iced::Point::new(2.0, 0.5 * lh);
        let _ = app.update(Message::EditorPress(0, gutter, Modifiers::empty()));
        assert_eq!(hidden(&app), 4);
        // Clicking text below the fold lands on the right line ("}" is row 1).
        let x = 20.0 * app.editor_options().char_width;
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::new(x, 1.5 * lh),
            Modifiers::empty(),
        ));
        assert_eq!(selection_of(&app), 24..24, "after the closing brace");
        let _ = app.update(Message::EditorPress(0, gutter, Modifiers::empty()));
        assert_eq!(hidden(&app), 6);
        let _ = app.update(Message::Action(Action::FoldAll));
        assert_eq!(hidden(&app), 4);
        // Going to a hidden line opens its fold.
        let _ = app.update(Message::PalettePick(Target::Line(2, 1)));
        assert_eq!(hidden(&app), 6);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn f8_walks_problems_across_files() {
        use verdigris_application::{Diagnostic, Severity};
        let (dir, mut app, _) =
            split_app("problems", &[("a.rs", "one\ntwo\n"), ("b.rs", "x\ny\n")]);
        let f8 = |app: &mut App, m: Modifiers| press(app, Key::Named(Named::F8), m, None);
        f8(&mut app, Modifiers::empty());
        assert_eq!(app.message, "No problems");
        let d = |line, message: &str| {
            let at = LineCol { line, col: 1 };
            Diagnostic {
                range: at..at,
                severity: Severity::Error,
                message: message.into(),
                source: Some("rustc".into()),
            }
        };
        app.diagnostics
            .insert(dir.join("a.rs"), vec![d(1, "bad a")]);
        app.diagnostics
            .insert(dir.join("b.rs"), vec![d(0, "bad b")]);
        // b.rs is active, its cursor at the start: F8 goes to its problem.
        f8(&mut app, Modifiers::empty());
        assert_eq!(app.workspace.active().unwrap().title(), "b.rs");
        assert_eq!(selection_of(&app), 1..1);
        assert_eq!(app.message, "Error: bad b (rustc)");
        // Alt+F8 stays in the file (wrapping onto the same one).
        f8(&mut app, Modifiers::ALT);
        assert_eq!(app.workspace.active().unwrap().title(), "b.rs");
        // F8 again: on to a.rs.
        f8(&mut app, Modifiers::empty());
        assert_eq!(app.workspace.active().unwrap().title(), "a.rs");
        assert_eq!(selection_of(&app), 5..5, "line 2, column 2");
        f8(&mut app, Modifiers::SHIFT);
        assert_eq!(
            app.workspace.active().unwrap().title(),
            "b.rs",
            "Shift+F8 goes back"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explorer_creates_renames_and_deletes() {
        let (dir, mut app) = preview_dir("fileops");
        let prompt = |app: &mut App, action, name: &str| {
            let _ = app.update(Message::Action(action));
            let _ = app.update(Message::ExplorerPromptInput(name.into()));
            let _ = app.view();
            let _ = app.update(Message::ExplorerPromptSubmit);
        };
        // New File in the root (nothing selected): created, listed, opened.
        prompt(&mut app, Action::ExplorerNewFile, "src/main.rs");
        let file = dir.join("src/main.rs");
        assert!(file.is_file() && app.explorer.lists(&file));
        assert_eq!(app.workspace.active().unwrap().title(), "main.rs");
        // A name that leaves the folder, or one that exists, is refused.
        prompt(&mut app, Action::ExplorerNewFile, "../escape.rs");
        assert!(app.explorer_prompt.is_some() && !dir.join("../escape.rs").exists());
        let _ = app.update(Message::ExplorerPromptInput("main.rs".into()));
        let _ = app.update(Message::ExplorerPromptSubmit);
        assert!(app.message.contains("already exists"), "{}", app.message);
        let _ = app.update(Message::Escape);
        // New Folder next to the selected file.
        prompt(&mut app, Action::ExplorerNewFolder, "util");
        assert!(dir.join("src/util").is_dir());
        // Rename the open file: the tab follows.
        app.explorer_target = Some(file.clone());
        let _ = app.update(Message::Action(Action::ExplorerRename));
        assert_eq!(
            app.explorer_prompt.as_ref().unwrap().1,
            "main.rs",
            "prefilled"
        );
        let _ = app.update(Message::ExplorerPromptInput("lib.rs".into()));
        let _ = app.update(Message::ExplorerPromptSubmit);
        let renamed = dir.join("src/lib.rs");
        assert!(renamed.is_file() && !file.exists());
        assert_eq!(
            app.workspace.active().unwrap().path(),
            Some(renamed.as_path())
        );
        // Delete offers the Trash (not exercised here: it is the user's real
        // trash); Delete Permanently asks, then deletes; the tab says "(deleted)".
        let _ = app.update(Message::Action(Action::ExplorerDelete));
        assert!(app.message.contains("to the Trash?"), "{}", app.message);
        let _ = app.update(Message::Action(Action::ExplorerDeletePermanently));
        assert!(renamed.exists() && app.message.contains("again to confirm"));
        let _ = app.update(Message::Action(Action::ExplorerDeletePermanently));
        assert!(!renamed.exists());
        assert!(app.workspace.active().unwrap().is_deleted());
        // The workspace folder itself is never deleted.
        app.explorer_target = Some(dir.clone());
        let _ = app.update(Message::Action(Action::ExplorerDeletePermanently));
        let _ = app.update(Message::Action(Action::ExplorerDeletePermanently));
        assert!(dir.is_dir());
        let _ = app.update(Message::Action(Action::ExplorerCollapse));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stash_commands_pick_a_stash() {
        use verdigris_application::Stash;
        let mut app = app();
        assert!(
            palette_commands()
                .iter()
                .any(|(l, _, _)| l == "Git: Stash (Include Untracked)")
        );
        let _ = app.update(Message::Action(Action::GitStash { untracked: false }));
        assert!(app.message.contains("isn't a git repository"));
        // In a repository it asks for a message first; Escape cancels.
        app.repo = Some(RepoStatus::default());
        let _ = app.update(Message::Action(Action::GitStash { untracked: true }));
        assert_eq!(app.stash_input, Some((true, String::new())));
        let _ = app.view();
        let _ = app.update(Message::StashInput("wip parser".into()));
        let _ = app.update(Message::Escape);
        assert!(app.stash_input.is_none() && app.git_busy.is_none());
        let _ = app.update(Message::Action(Action::GitStash { untracked: false }));
        let _ = app.update(Message::StashSubmit);
        assert!(app.stash_input.is_none());
        assert_eq!(app.git_busy, Some("stash"));
        app.git_busy = None;
        app.repo = None;
        let _ = app.update(Message::StashesLoaded(StashPick::Pop, Ok(vec![])));
        assert_eq!(app.message, "There are no stashes in the repository");
        let list = vec![
            Stash {
                index: 0,
                message: "On main: two".into(),
            },
            Stash {
                index: 1,
                message: "WIP on main: one".into(),
            },
        ];
        let _ = app.update(Message::StashesLoaded(StashPick::Drop, Ok(list)));
        let labels: Vec<String> = app
            .palette
            .as_ref()
            .unwrap()
            .items::<Action>(Path::new("/"), &[])
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(labels, ["#0: On main: two", "#1: WIP on main: one"]);
        // Picking runs the command for that stash (here: no repository to run in).
        app.repo = Some(Default::default());
        let _ = app.update(Message::PalettePick(Target::Choice(1)));
        assert_eq!(app.git_busy, Some("stash drop"));
    }

    #[test]
    fn sticky_scroll_pins_headers_and_jumps_to_them() {
        let mut text = String::from("fn f() {\n");
        for i in 0..40 {
            text.push_str(&format!("    let a{i} = {i};\n"));
        }
        text.push_str("}\n");
        let (dir, mut app, _) = split_app("sticky", &[("a.rs", &text)]);
        let lh = app.line_height();
        let tab = app.workspace.active().unwrap();
        assert!(app.sticky_for(tab, 0.0).is_empty(), "nothing above the top");
        assert_eq!(app.sticky_for(tab, 10.0 * lh), [0]);
        app.top = 10.0 * lh;
        let _ = app.view();
        let _ = app.update(Message::StickyClick(0, 0));
        assert_eq!((app.top, selection_of(&app)), (0.0, 0..0));
        app.write_settings(&[("editor.stickyScroll.enabled", Some(Value::from(false)))]);
        let tab = app.workspace.active().unwrap();
        assert!(app.sticky_for(tab, 10.0 * lh).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn format_on_save_saves_after_the_edits_or_a_timeout() {
        use verdigris_application::TextEdit;
        let (dir, mut app, _) = split_app("fmtsave", &[("a.rs", "x")]);
        let path = dir.join("a.rs");
        app.write_settings(&[("editor.formatOnSave", Some(Value::from(true)))]);
        let _ = app.run(Command::InsertText("y".into()));
        // No language server: saved at once.
        let _ = app.update(Message::Action(Action::Save));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "yx");
        // A format in flight: the save waits for its edits, then writes them.
        let _ = app.run(Command::InsertText("z".into()));
        let tab = app.workspace.active().unwrap();
        let version = tab.doc().version();
        app.format_request = Some((7, path.clone(), version));
        app.format_then_save = Some((7, tab.id()));
        let at = |col| LineCol { line: 0, col };
        let edit = TextEdit {
            range: at(0)..at(0),
            text: "// ".into(),
        };
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::Edits(7, vec![(path.clone(), vec![edit])]),
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "// yzx");
        assert!(app.format_then_save.is_none());
        // No answer in time: saved as it is, and the late edits are dropped.
        let _ = app.run(Command::InsertText("!".into()));
        let tab = app.workspace.active().unwrap();
        app.format_request = Some((8, path.clone(), tab.doc().version()));
        app.format_then_save = Some((8, tab.id()));
        let _ = app.update(Message::FormatSaveTimeout(8));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "// yz!x");
        let late = TextEdit {
            range: at(0)..at(1),
            text: String::new(),
        };
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::Edits(8, vec![(path.clone(), vec![late])]),
        ));
        assert_eq!(text_of(&app), "// yz!x");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn context_menus_act_on_what_was_clicked() {
        let files = [("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c")];
        let (dir, mut app, ids) = split_app("tabmenu", &files);
        let titles =
            |app: &App| -> Vec<String> { app.workspace.tabs().iter().map(|t| t.title()).collect() };
        let _ = app.update(Message::ActivateTab(0, ids[2]));
        // Near the window's corner: the menu stays inside it.
        let at = iced::Point::new(5000.0, 5000.0);
        let tab = ContextMenu::Tab(0, ids[0]);
        let _ = app.update(Message::ContextMenu(tab.clone(), at));
        let _ = app.view();
        assert!(app.context_menu.is_some());
        let _ = app.update(Message::Escape);
        assert!(app.context_menu.is_none(), "Escape closes it");
        let _ = app.update(Message::ContextMenu(tab, at));
        let _ = app.update(Message::ContextPick(Action::CloseEditorsToRight));
        assert!(app.context_menu.is_none());
        // On an Explorer entry: Rename asks for c.rs's new name.
        let c = dir.join("c.rs");
        let _ = app.update(Message::ContextMenu(ContextMenu::Explorer(c.clone()), at));
        let _ = app.view();
        let _ = app.update(Message::ContextPick(Action::ExplorerRename));
        assert!(
            matches!(&app.explorer_prompt, Some((ExplorerOp::Rename(p), name)) if *p == c && name == "c.rs")
        );
        assert_eq!(titles(&app), ["a.rs"], "closed right of a, not of c");
        app.explorer_prompt = None;
        // On a Source Control change: its own messages, then the menu closes.
        let b = dir.join("b.rs");
        for staged in [false, true] {
            let menu = ContextMenu::Scm(b.clone(), staged);
            let _ = app.update(Message::ContextMenu(menu, at));
            let _ = app.view();
        }
        let open = Message::OpenFile(b.clone());
        let _ = app.update(Message::ContextRun(Box::new(open)));
        assert!(app.context_menu.is_none());
        assert_eq!(
            app.workspace.active().and_then(|t| t.path()),
            Some(b.as_path())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn editor_context_menu_moves_the_cursor_unless_on_the_selection() {
        let (dir, mut app, _) = split_app("edmenu", &[("a.rs", "one\ntwo")]);
        let _ = app.run(Command::Select(vec![(0, 3)]));
        let lh = app.editor_options().line_height;
        let at = iced::Point::new(40.0, 40.0);
        let heads = |app: &App| -> Vec<(usize, usize)> {
            let doc = app.workspace.active().unwrap().doc();
            doc.selections()
                .iter()
                .map(|s| (s.start(), s.end()))
                .collect()
        };
        let _ = app.update(Message::EditorRightClick(
            0,
            iced::Point::new(0.0, lh / 2.0),
            at,
        ));
        assert_eq!(heads(&app), [(0, 3)], "on the selection: kept");
        assert_eq!(app.context_menu, Some((ContextMenu::Editor, at)));
        let _ = app.view();
        let _ = app.update(Message::Escape);
        let _ = app.update(Message::EditorRightClick(
            0,
            iced::Point::new(1e4, lh * 1.5),
            at,
        ));
        assert_eq!(heads(&app), [(7, 7)], "elsewhere: the cursor moves there");
        let _ = app.update(Message::ContextPick(Action::CommandPalette));
        assert!(app.context_menu.is_none() && app.palette.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn close_groups_of_editors_and_reopen_closed_ones() {
        let files = [("a.rs", "a"), ("b.rs", "b"), ("c.rs", "c"), ("d.rs", "d")];
        let (dir, mut app, ids) = split_app("closeall", &files);
        let titles =
            |app: &App| -> Vec<String> { app.workspace.tabs().iter().map(|t| t.title()).collect() };
        // c has unsaved changes; b is active.
        let _ = app.update(Message::ActivateTab(0, ids[2]));
        let _ = app.run(Command::InsertText("!".into()));
        let _ = app.update(Message::ActivateTab(0, ids[1]));
        let _ = app.update(Message::Action(Action::CloseEditorsToRight));
        assert_eq!(titles(&app), ["a.rs", "b.rs", "c.rs"], "c is unsaved: kept");
        assert!(app.message.contains("1 unsaved"));
        let _ = app.update(Message::Action(Action::CloseOtherEditors));
        assert_eq!(titles(&app), ["b.rs", "c.rs"]);
        // Reopen brings back the latest closed first, at its cursor.
        assert_eq!(
            shortcut_action(
                &Key::Character("T".into()),
                Modifiers::COMMAND | Modifiers::SHIFT
            ),
            Some(Action::ReopenClosedEditor)
        );
        let _ = app.update(Message::Action(Action::ReopenClosedEditor));
        assert_eq!(app.workspace.active().unwrap().title(), "a.rs");
        let _ = app.update(Message::Action(Action::ReopenClosedEditor));
        assert_eq!(app.workspace.active().unwrap().title(), "d.rs");
        let _ = app.update(Message::Action(Action::CloseSavedEditors));
        assert_eq!(titles(&app), ["c.rs"]);
        let _ = app.update(Message::Action(Action::CloseAllEditors));
        assert_eq!(titles(&app), ["c.rs"], "still unsaved");
        // Middle click closes a tab like its close button.
        let c = app.workspace.active().unwrap().id();
        let _ = app.update(Message::CloseTab(0, c));
        let _ = app.update(Message::CloseTab(0, c));
        assert!(
            app.workspace.tabs().is_empty(),
            "discarded on the second close"
        );
        let _ = app.view();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_file_folder_and_recent() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["w", "other", "gone"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("w/a.rs"), "a").unwrap();
        let sessions = dir.join("state/sessions.json");
        let boot = |path: PathBuf| {
            let config = Config {
                path: Some(path),
                sessions: Some(sessions.clone()),
                ..Config::default()
            };
            App::boot(config, Instant::now()).0
        };
        for folder in ["other", "gone", "w"] {
            let mut app = boot(dir.join(folder));
            let _ = app.update(Message::WindowClose);
        }
        std::fs::remove_dir_all(dir.join("gone")).unwrap();
        let ch = |c: &str| Key::Character(c.into());
        assert_eq!(
            shortcut_action(&ch("o"), Modifiers::COMMAND),
            Some(Action::OpenFile)
        );
        assert_eq!(
            shortcut_action(&ch("r"), Modifiers::COMMAND),
            Some(Action::OpenRecent)
        );
        assert_eq!(
            shortcut_action(&ch("N"), Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::NewWindow)
        );

        // Open File: a path typed relative to the folder; a folder is refused.
        let mut app = boot(dir.join("w"));
        let _ = app.update(Message::Action(Action::OpenFile));
        assert!(
            app.open_path
                .as_ref()
                .unwrap()
                .1
                .ends_with(std::path::MAIN_SEPARATOR)
        );
        let _ = app.update(Message::OpenPathInput("../other".into()));
        let _ = app.update(Message::OpenPathSubmit);
        assert!(app.message.contains("not a file"), "{}", app.message);
        let _ = app.view();
        let _ = app.update(Message::OpenPathInput("a.rs".into()));
        let _ = app.update(Message::OpenPathSubmit);
        assert!(app.open_path.is_none());
        assert_eq!(app.workspace.active().unwrap().title(), "a.rs");

        // Open Recent lists the other folders that still exist, latest first.
        let _ = app.update(Message::Action(Action::OpenRecent));
        let Some(QuickPick::Recent(folders)) = &app.quick_pick else {
            unreachable!("a quick pick of folders")
        };
        assert_eq!(folders, &[dir.join("other")]);
        // Tests start no process: the window stays and says why.
        let _ = app.update(Message::PalettePick(Target::Choice(0)));
        assert!(app.message.contains("Can't start"), "{}", app.message);
        let _ = app.update(Message::Action(Action::OpenFolder));
        let _ = app.update(Message::OpenPathInput("a.rs".into()));
        let _ = app.update(Message::OpenPathSubmit);
        assert!(app.message.contains("not a folder"));
        let _ = app.update(Message::Escape);
        assert!(app.open_path.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folds_come_back_with_the_folder() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-folds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "fn a() {\n    x;\n}\n").unwrap();
        let sessions = dir.join("state/sessions.json");
        let boot = |path: PathBuf| {
            let config = Config {
                path: Some(path),
                sessions: Some(sessions.clone()),
                ..Config::default()
            };
            App::boot(config, Instant::now()).0
        };
        std::fs::write(dir.join("b.rs"), "b").unwrap();
        let mut app = boot(dir.clone());
        let _ = app.update(Message::OpenFile(dir.join("b.rs")));
        let _ = app.update(Message::OpenFile(dir.join("a.rs")));
        let _ = app.update(Message::Action(Action::FoldAll));
        let _ = app.update(Message::Action(Action::PinEditor));
        let _ = app.update(Message::WindowClose);
        let app = boot(dir.clone());
        let doc = app.workspace.active().unwrap().doc();
        assert_eq!(editor::Rows::new(doc).count(), 3, "x; is folded again");
        // The window size is kept too (in window units: times the zoom).
        let mut app = boot(dir.clone());
        app.window_size = Size::new(1000.0, 700.0);
        app.prefs.zoom_level = 1;
        let _ = app.update(Message::WindowClose);
        assert_eq!(session::window_size(&sessions), Some((1200.0, 840.0)));
        let app = boot(dir.clone());
        // Split groups come back too: b.rs on the left, a.rs beside it, focused.
        let mut split = boot(dir.clone());
        let b = split
            .workspace
            .tabs()
            .iter()
            .find(|t| t.title() == "b.rs")
            .map(|t| t.id());
        let _ = split.update(Message::ActivateTab(0, b.unwrap()));
        let _ = split.update(Message::Action(Action::SplitDown));
        let a = split
            .workspace
            .tabs()
            .iter()
            .find(|t| t.title() == "a.rs")
            .map(|t| t.id());
        let _ = split.update(Message::ActivateTab(1, a.unwrap()));
        let _ = split.update(Message::GroupSize(1, 250.0));
        let _ = split.update(Message::WindowClose);
        let again = boot(dir.clone());
        assert_eq!(again.groups.len(), 2);
        assert_eq!((again.split, again.focused), (SplitAxis::Down, 1));
        assert_eq!(again.groups[1].size, Some(250.0), "its dragged height");
        let title = |id: Option<u64>| {
            id.and_then(|id| again.workspace.index_of(id))
                .map(|i| again.workspace.tabs()[i].title())
        };
        assert_eq!(title(again.groups[1].active).as_deref(), Some("a.rs"));
        assert_eq!(
            title(again.workspace.active().map(|t| t.id())).as_deref(),
            Some("a.rs")
        );
        assert_eq!(title(again.groups[0].active).as_deref(), Some("b.rs"));
        // a.rs is pinned again, first in the group.
        let first = app.groups[0].tabs[0];
        assert!(app.pinned.contains(&first));
        let a = app
            .workspace
            .index_of(first)
            .map(|i| app.workspace.tabs()[i].title());
        assert_eq!(a.as_deref(), Some("a.rs"));
        assert_eq!(app.pinned.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hot_exit_brings_back_unsaved_changes_and_untitled_tabs() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-hotexit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "saved").unwrap();
        let sessions = dir.join("state/sessions.json");
        let boot = |path: PathBuf| {
            let config = Config {
                path: Some(path),
                sessions: Some(sessions.clone()),
                ..Config::default()
            };
            App::boot(config, Instant::now()).0
        };
        let mut app = boot(dir.clone());
        let _ = app.update(Message::OpenFile(dir.join("a.rs")));
        let _ = app.update(Message::Action(Action::SelectAll));
        let _ = app.run(Command::InsertText("unsaved".into()));
        let _ = app.update(Message::Action(Action::NewFile));
        let _ = app.run(Command::InsertText("draft".into()));
        let _ = app.update(Message::WindowClose);
        assert_eq!(std::fs::read_to_string(dir.join("a.rs")).unwrap(), "saved");

        let mut app = boot(dir.clone());
        let tabs: Vec<_> = app
            .workspace
            .tabs()
            .iter()
            .map(|t| (t.title(), t.doc().buffer().to_string(), t.is_dirty()))
            .collect();
        assert_eq!(
            tabs,
            [
                ("a.rs".into(), "unsaved".into(), true),
                ("Untitled".into(), "draft".into(), true),
            ]
        );
        // One undo brings back what is on disk.
        app.workspace.activate(0);
        let _ = app.update(Message::Action(Action::Undo));
        assert_eq!(text_of(&app), "saved");

        // With hot exit off, nothing unsaved is kept.
        app.write_settings(&[("files.hotExit", Some(Value::from("off")))]);
        let _ = app.update(Message::Action(Action::Redo));
        let _ = app.update(Message::WindowClose);
        let app = boot(dir.clone());
        let titles: Vec<_> = app.workspace.tabs().iter().map(|t| t.title()).collect();
        assert_eq!(titles, ["a.rs"]);
        assert_eq!(text_of(&app), "saved");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_folder_reopens_with_its_files_cursors_and_layout() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.rs"), "a").unwrap();
        std::fs::write(dir.join("sub/b.rs"), "one\ntwo\nthree").unwrap();
        let sessions = dir.join("state/sessions.json");
        let boot = |path: PathBuf| {
            App::boot(
                Config {
                    path: Some(path),
                    sessions: Some(sessions.clone()),
                    ..Config::default()
                },
                Instant::now(),
            )
            .0
        };
        let mut app = boot(dir.clone());
        assert!(app.workspace.tabs().is_empty(), "nothing saved yet");
        let _ = app.update(Message::OpenFile(dir.join("a.rs")));
        app.explorer.toggle(&dir.join("sub"));
        let _ = app.update(Message::OpenFile(dir.join("sub/b.rs")));
        let _ = app.update(Message::PalettePick(Target::Line(3, 2)));
        let _ = app.update(Message::Action(Action::TogglePanel));
        let _ = app.update(Message::WindowClose);
        assert!(sessions.is_file());

        let app = boot(dir.clone());
        let titles: Vec<String> = app.workspace.tabs().iter().map(|t| t.title()).collect();
        assert_eq!(titles, ["a.rs", "b.rs"]);
        let tab = app.workspace.active().unwrap();
        assert_eq!(tab.title(), "b.rs", "the active file comes back active");
        assert_eq!(
            tab.doc().selections().as_slice()[0].head,
            9,
            "line 3, column 2"
        );
        assert!(app.panel);
        assert!(
            app.explorer.lists(&dir.join("sub/b.rs")),
            "sub is open again"
        );

        // A deleted file is skipped; opening a single file neither restores nor saves.
        std::fs::remove_file(dir.join("a.rs")).unwrap();
        assert_eq!(boot(dir.clone()).workspace.tabs().len(), 1);
        let single = boot(dir.join("sub/b.rs"));
        assert_eq!(single.workspace.tabs().len(), 1);
        assert!(single.session_file.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn references_list_or_jump_and_symbols_fill_the_outline() {
        use verdigris_application::{CompletionKind, DocumentSymbol, Location};
        let (dir, mut app, _) = split_app(
            "refs",
            &[
                ("b.rs", "use a::S;\n"),
                ("a.rs", "struct S;\nfn f(s: S) {}\n"),
            ],
        );
        let loc = |name: &str, line, col| Location {
            path: dir.join(name),
            pos: LineCol { line, col },
        };
        assert_eq!(
            shortcut_action(&Key::Named(Named::F12), Modifiers::SHIFT),
            Some(Action::FindReferences)
        );
        assert_eq!(shortcut_label("Shift+F12"), "Shift+F12");

        // Several: a quick pick of their lines; picking one opens it there.
        app.references_request = Some(5);
        let found = vec![loc("a.rs", 0, 7), loc("a.rs", 1, 8), loc("b.rs", 0, 7)];
        let _ = app.update(Message::Lsp("rust", LanguageEvent::References(5, found)));
        let palette = app.palette.as_ref().expect("a list of references");
        let items = palette.items::<Action>(&dir, &[]);
        let rows: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i.label.as_str(), i.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("struct S;", "a.rs:1"),
                ("fn f(s: S) {}", "a.rs:2"),
                ("use a::S;", "b.rs:1")
            ]
        );
        let _ = app.view();
        let _ = app.update(Message::PalettePick(Target::Choice(2)));
        let tab = app.workspace.active().unwrap();
        assert_eq!((tab.title(), selection_of(&app)), ("b.rs".into(), 7..7));
        // One jumps straight there; none says so. Stale answers are ignored.
        app.references_request = Some(6);
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::References(6, vec![loc("a.rs", 1, 3)]),
        ));
        assert_eq!(
            (app.workspace.active().unwrap().title(), selection_of(&app)),
            ("a.rs".into(), 13..13)
        );
        app.references_request = Some(7);
        let _ = app.update(Message::Lsp("rust", LanguageEvent::References(7, vec![])));
        assert!(app.message.contains("no references"), "{}", app.message);
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::References(7, vec![loc("b.rs", 0, 0)]),
        ));
        assert_eq!(app.workspace.active().unwrap().title(), "a.rs");
        // Find All References: the results go to the REFERENCES panel, by file.
        app.references_request = Some(8);
        app.references_to_panel = true;
        let found = vec![loc("a.rs", 0, 7), loc("a.rs", 1, 8), loc("b.rs", 0, 7)];
        let _ = app.update(Message::Lsp("rust", LanguageEvent::References(8, found)));
        assert!(app.panel && app.panel_tab == PanelTab::References);
        let codes: Vec<&str> = app.reference_list.iter().map(|(_, c)| c.as_str()).collect();
        assert_eq!(codes, ["struct S;", "fn f(s: S) {}", "use a::S;"]);
        assert!(!app.references_to_panel);
        let _ = app.view();

        // Go to Symbol: the outline fills the `@` list; filtering and picking moves there.
        let _ = app.update(Message::Action(Action::GoToSymbol));
        assert!(app.palette.as_ref().is_some_and(Palette::is_symbols));
        app.symbols_request = Some(9);
        let symbol = |name: &str, line| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line, col: 3 },
            range: LineCol { line, col: 0 }..LineCol { line, col: 99 },
            depth: 0,
        };
        let outline = vec![symbol("S", 0), symbol("f", 1)];
        let _ = app.update(Message::Lsp("rust", LanguageEvent::Symbols(9, outline)));
        let _ = app.update(Message::PaletteInput("@f".into()));
        let _ = app.update(Message::PaletteSubmit);
        assert_eq!(selection_of(&app), 13..13, "line 2, column 4");

        // Go to Symbol in Workspace: `#` with no server running finds nothing;
        // an answer to the latest query fills the list, and picking opens the file.
        let _ = app.update(Message::Action(Action::GoToWorkspaceSymbol));
        let _ = app.update(Message::PaletteInput("#S".into()));
        let palette = app.palette.as_ref().unwrap();
        assert_eq!(palette.workspace_symbols, Some(vec![]), "no server");
        app.workspace_symbols_request = Some(11);
        app.palette.as_mut().unwrap().workspace_symbols = None;
        let found = vec![verdigris_application::WorkspaceSymbol {
            name: "S".into(),
            container: None,
            kind: CompletionKind::Type,
            location: loc("a.rs", 0, 7),
        }];
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::WorkspaceSymbols(10, found.clone()),
        ));
        assert!(
            app.palette.as_ref().unwrap().workspace_symbols.is_none(),
            "stale"
        );
        let _ = app.update(Message::Lsp(
            "rust",
            LanguageEvent::WorkspaceSymbols(11, found),
        ));
        let _ = app.view();
        let _ = app.update(Message::PaletteSubmit);
        assert_eq!(
            (app.workspace.active().unwrap().title(), selection_of(&app)),
            ("a.rs".into(), 7..7)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn side_by_side_pairs_removed_with_added_lines() {
        let l = |kind, old: Option<usize>, new: Option<usize>, text: &str| DiffLine {
            kind,
            old,
            new,
            text: text.into(),
        };
        use DiffLineKind::{Added as A, Context as C, Removed as R};
        let hunk = [
            l(C, Some(0), Some(0), "same"),
            l(R, Some(1), None, "old1"),
            l(R, Some(2), None, "old2"),
            l(A, None, Some(1), "new1"),
            l(C, Some(3), Some(2), "same2"),
            l(A, None, Some(3), "added"),
        ];
        let rows: Vec<(Option<&str>, Option<&str>)> = side_by_side(&hunk)
            .into_iter()
            .map(|(a, b)| (a.map(|l| l.text.as_str()), b.map(|l| l.text.as_str())))
            .collect();
        assert_eq!(
            rows,
            [
                (Some("same"), Some("same")),
                (Some("old1"), Some("new1")),
                (Some("old2"), None),
                (Some("same2"), Some("same2")),
                (None, Some("added")),
            ]
        );
    }

    #[test]
    fn git_branches_sync_and_discard_from_the_ui() {
        let mut app = app();
        let root = app.root();
        let status = RepoStatus {
            root: root.clone(),
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 1,
            changes: vec![verdigris_application::FileChange {
                path: root.join("a.rs"),
                staged: None,
                unstaged: Some(verdigris_application::ChangeKind::Modified),
            }],
        };
        let _ = app.update(Message::GitStatus(Ok(Some(status))));
        let _ = app.update(Message::Action(Action::ShowSourceControl));
        let _ = app.view();
        assert!(
            palette_commands()
                .iter()
                .any(|(label, _, a)| label == "Git: Pull" && *a == Action::GitPull)
        );

        // Checkout to...: create first, then the branches; picking "create" asks a name.
        let branch = |name: &str, remote, current| verdigris_application::Branch {
            name: name.into(),
            remote,
            current,
        };
        let _ = app.update(Message::BranchesLoaded(Ok(vec![
            branch("main", false, true),
            branch("origin/dev", true, false),
        ])));
        let items = app.palette.as_ref().unwrap().items::<Action>(&root, &[]);
        let rows: Vec<(&str, &str)> = items
            .iter()
            .map(|i| (i.label.as_str(), i.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("+ Create new branch...", ""),
                ("main", "current"),
                ("origin/dev", "remote branch")
            ]
        );
        let _ = app.update(Message::PalettePick(Target::Choice(0)));
        assert_eq!(app.branch_input.as_deref(), Some(""));
        let _ = app.view();
        let _ = app.update(Message::BranchInput("feat/x".into()));
        let _ = app.update(Message::BranchSubmit);
        assert!(app.branch_input.is_none());

        // One remote operation at a time; its result lands in the status bar.
        let _ = app.update(Message::Action(Action::GitPull));
        assert_eq!(app.git_busy, Some("pull"));
        let _ = app.view();
        let _ = app.update(Message::Action(Action::GitPush));
        assert!(app.message.contains("still running"), "{}", app.message);
        let _ = app.update(Message::GitRemoteDone(
            "pull",
            Ok("Already up to date.".into()),
        ));
        assert_eq!(app.git_busy, None);
        assert_eq!(app.message, "git pull: Already up to date.");
        let _ = app.update(Message::GitRemoteDone("push", Err("rejected".into())));
        assert!(app.message.contains("push failed: rejected"));

        // Discard asks first: Escape (or Cancel) keeps the changes, Discard goes ahead.
        let _ = app.update(Message::Action(Action::GitDiscardAll));
        assert_eq!(app.confirm_discard, Some(vec![root.join("a.rs")]));
        let _ = app.view();
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        assert!(app.confirm_discard.is_some(), "no key discards");
        let _ = app.update(Message::Escape);
        assert_eq!(app.confirm_discard, None);
        let _ = app.update(Message::Action(Action::GitDiscardAll));
        let _ = app.update(Message::ConfirmDiscard(true));
        assert_eq!(app.confirm_discard, None);

        // Changes view: side by side by default, inline on request.
        app.diff = Some(DiffView {
            path: root.join("a.rs"),
            label: "Working Tree",
            hunks: vec![vec![DiffLine {
                kind: DiffLineKind::Added,
                old: None,
                new: Some(0),
                text: "x".into(),
            }]],
            error: None,
        });
        let _ = app.view();
        let _ = app.update(Message::ToggleDiffInline);
        assert!(app.diff_inline);
        let _ = app.view();
    }

    #[test]
    fn saving_over_a_newer_file_asks_compare_overwrite_or_revert() {
        let (dir, mut app, _) = split_app("conflict", &[("a.rs", "one\n")]);
        let path = dir.join("a.rs");
        let _ = app.update(Message::Action(Action::SelectAll));
        let _ = app.update(Message::Paste(Some("mine\n".into())));
        std::fs::write(&path, "theirs\n").unwrap();
        let _ = app.update(Message::Action(Action::Save));
        assert_eq!(app.save_conflict.as_ref(), Some(&path));
        assert!(app.message.starts_with("Not saved"), "{}", app.message);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "theirs\n",
            "not overwritten"
        );
        let _ = app.view();

        // Compare: the disk's text against the editor's.
        let _ = app.update(Message::ConflictCompare);
        let diff = app.diff.as_ref().unwrap();
        assert_eq!(diff.label, "On Disk ↔ Your Changes");
        let texts: Vec<(DiffLineKind, &str)> = diff
            .hunks
            .iter()
            .flatten()
            .map(|l| (l.kind, l.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (DiffLineKind::Removed, "theirs"),
                (DiffLineKind::Added, "mine")
            ]
        );
        let _ = app.view();
        let _ = app.update(Message::CloseDiff);

        // Overwrite writes ours and ends the conflict.
        let _ = app.update(Message::ConflictOverwrite);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine\n");
        assert!(app.save_conflict.is_none());

        // Revert takes theirs instead.
        let _ = app.update(Message::Paste(Some("more".into())));
        std::fs::write(&path, "theirs again\n").unwrap();
        let _ = app.update(Message::Action(Action::Save));
        assert!(app.save_conflict.is_some());
        let _ = app.update(Message::Action(Action::RevertFile));
        assert_eq!(text_of(&app), "theirs again\n");
        assert!(app.save_conflict.is_none());
        assert!(!app.workspace.active().unwrap().is_dirty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An app on `dir` with its own settings.json and sessions.json there.
    fn app_with_settings(dir: &Path, path: Option<PathBuf>) -> App {
        App::boot(
            Config {
                path: path.or_else(|| Some(dir.to_path_buf())),
                settings: Some(dir.join("config/settings.json")),
                sessions: Some(dir.join("config/sessions.json")),
                ..Config::default()
            },
            Instant::now(),
        )
        .0
    }

    #[test]
    fn the_settings_editor_writes_settings_that_apply() {
        let dir =
            std::env::temp_dir().join(format!("verdigris-ui-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "x").unwrap();
        let mut app = app_with_settings(&dir, None);
        press(
            &mut app,
            Key::Character(",".into()),
            Modifiers::COMMAND,
            None,
        );
        assert!(app.settings_ui.is_some(), "Ctrl+, opens Settings");
        let _ = app.view();
        use settings_view::Msg;
        let _ = app.update(Message::Settings(Msg::Query("tab".into())));
        let _ = app.view();

        // A number: applied when valid, kept as typed when not.
        let _ = app.update(Message::Settings(Msg::Input("editor.tabSize", "2".into())));
        assert_eq!(app.prefs.tab_size, 2);
        let _ = app.update(Message::Settings(Msg::Input("editor.tabSize", "99".into())));
        assert_eq!(app.prefs.tab_size, 2, "out of range: not applied");
        let _ = app.view();
        let saved = std::fs::read_to_string(dir.join("config/settings.json")).unwrap();
        assert!(saved.contains("\"editor.tabSize\": 2"), "{saved}");

        // Tab and the status bar follow; tabs instead of spaces too.
        let _ = app.update(Message::OpenFile(dir.join("a.rs")));
        assert!(app.settings_ui.is_none(), "opening a file shows it");
        press(&mut app, Key::Named(Named::Home), Modifiers::empty(), None);
        press(&mut app, Key::Named(Named::Tab), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "  x");
        let _ = app.update(Message::Action(Action::OpenSettings));
        let _ = app.update(Message::Settings(Msg::Set(
            "editor.insertSpaces",
            Value::from(false),
        )));
        let _ = app.update(Message::Settings(Msg::Set(
            "editor.autoClosingBrackets",
            Value::from("never"),
        )));
        let _ = app.update(Message::Settings(Msg::Close));
        press(&mut app, Key::Named(Named::Home), Modifiers::empty(), None);
        press(&mut app, Key::Named(Named::Tab), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "\t  x");
        press(
            &mut app,
            Key::Character("(".into()),
            Modifiers::empty(),
            Some("("),
        );
        assert_eq!(text_of(&app), "\t(  x", "no closing bracket");

        // Reset goes back to the default and out of the file.
        let _ = app.update(Message::Action(Action::OpenSettings));
        let _ = app.update(Message::Settings(Msg::Reset("editor.insertSpaces")));
        assert!(app.prefs.insert_spaces);
        let saved = std::fs::read_to_string(dir.join("config/settings.json")).unwrap();
        assert!(!saved.contains("insertSpaces"), "{saved}");

        // The side bar toggle is a setting too, and survives a restart.
        let _ = app.update(Message::Action(Action::ToggleSidebarPosition));
        assert!(app.sidebar_right);
        let app = app_with_settings(&dir, None);
        assert!(app.sidebar_right && app.prefs.sidebar_right);

        // settings.json edited elsewhere applies at once.
        let mut app = app;
        std::fs::write(dir.join("config/settings.json"), r#"{"editor.tabSize": 3}"#).unwrap();
        let _ = app.update(Message::FilesChanged(vec![
            dir.join("config/settings.json"),
        ]));
        assert_eq!(app.prefs.tab_size, 3);
        assert!(!app.sidebar_right, "the file no longer says right");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_trims_and_auto_save_saves_after_the_delay() {
        let (dir, mut app, _) = split_app("autosave", &[("b.rs", "b"), ("a.rs", "a")]);
        app.user_settings
            .set_value("files.trimTrailingWhitespace", Some(Value::from(true)));
        app.user_settings
            .set_value("files.insertFinalNewline", Some(Value::from(true)));
        app.apply_prefs();
        let _ = app.update(Message::Paste(Some("x  \n".into())));
        let _ = app.update(Message::Action(Action::Save));
        assert_eq!(std::fs::read_to_string(dir.join("a.rs")).unwrap(), "x\na\n");

        // After a delay: the edit schedules one save, done when it is due.
        app.user_settings
            .set_value("files.autoSave", Some(Value::from("afterDelay")));
        app.apply_prefs();
        let _ = app.update(Message::Paste(Some("y".into())));
        assert!(app.autosave_due.is_some() && app.autosave_timer);
        let _ = app.update(Message::Paste(Some("z".into())));
        app.autosave_due = Some(Instant::now());
        let _ = app.update(Message::AutoSaveDue);
        assert!(!app.workspace.active().unwrap().is_dirty());
        assert!(
            std::fs::read_to_string(dir.join("a.rs"))
                .unwrap()
                .contains("yz")
        );

        // On focus change: leaving a tab saves it.
        app.user_settings
            .set_value("files.autoSave", Some(Value::from("onFocusChange")));
        app.apply_prefs();
        let _ = app.update(Message::Redraw);
        let _ = app.update(Message::Paste(Some("w".into())));
        let ids: Vec<u64> = app.workspace.tabs().iter().map(|t| t.id()).collect();
        let _ = app.update(Message::ActivateTab(0, ids[0]));
        assert!(
            std::fs::read_to_string(dir.join("a.rs"))
                .unwrap()
                .contains("yzw")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_layout_is_kept_for_any_window_and_saved_soon() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-global-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("other/one.rs"), "1").unwrap();
        let mut app = app_with_settings(&dir, None);
        assert!(!app.panel);
        let _ = app.update(Message::Action(Action::TogglePanel));
        let _ = app.update(Message::Resize(Part::Sidebar, 333.0));
        assert!(app.persist_timer, "a change schedules a save");
        app.persist_due = Some(Instant::now());
        let _ = app.update(Message::PersistDue);
        assert!(
            dir.join("config/sessions.json").is_file(),
            "saved without closing"
        );
        // A single file elsewhere opens with that layout.
        let single = app_with_settings(&dir, Some(dir.join("other/one.rs")));
        assert!(single.panel);
        assert_eq!(single.sidebar_width, 333.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn accounts_and_manage_menus() {
        let mut app = app();
        let _ = app.update(Message::Corner(Some(Corner::Manage)));
        assert_eq!(app.corner, Some(Corner::Manage));
        let _ = app.view();
        let _ = app.update(Message::Action(Action::OpenSettings));
        assert!(app.corner.is_none() && app.settings_ui.is_some());
        let _ = app.update(Message::Corner(Some(Corner::Accounts)));
        let _ = app.view(); // loading
        let _ = app.update(Message::AccountsLoaded(Accounts {
            git: Some(("Ann".into(), "ann@example.com".into())),
            github: Some(vec![("ann".into(), true), ("work".into(), false)]),
            claude: None,
        }));
        let _ = app.view();
        let _ = app.update(Message::Escape);
        assert!(app.corner.is_none());
        let _ = app.update(Message::OpenSettingsAt("Chat"));
        assert_eq!(app.settings_ui.as_ref().unwrap().category, Some("Chat"));
        let _ = app.update(Message::RunInTerminal("echo hi"));
        assert!(app.panel && app.pane_term(Pane::Panel).is_some());
    }

    #[test]
    fn find_widget_finds_steps_replaces_and_closes() {
        let (dir, mut app, _) = split_app("find", &[("a.rs", "foo bar Foo\nfoo")]);
        press(
            &mut app,
            Key::Character("f".into()),
            Modifiers::COMMAND,
            None,
        );
        assert!(app.find.is_some());
        let _ = app.update(Message::FindInput("foo".into()));
        let find = |app: &App| {
            let f = app.find.as_ref().unwrap();
            (f.found.len(), f.current)
        };
        assert_eq!(find(&app), (3, Some(0)));
        assert_eq!(selection_of(&app), 0..3, "typing selects the first match");
        let _ = app.update(Message::FindSubmit);
        assert_eq!((find(&app), selection_of(&app)), ((3, Some(1)), 8..11));
        let _ = app.update(Message::FindStep(true));
        let _ = app.update(Message::FindStep(true)); // wraps around
        assert_eq!((find(&app), selection_of(&app)), ((3, Some(0)), 0..3));
        let _ = app.update(Message::FindStep(false));
        assert_eq!(find(&app).1, Some(2));
        let _ = app.update(Message::FindToggle(FindToggle::MatchCase));
        assert_eq!(find(&app).0, 2);
        let _ = app.view();

        // Ctrl+H opens the replace row; Replace replaces the selected match only.
        let _ = app.update(Message::Action(Action::Replace));
        let _ = app.update(Message::FindReplaceInput("x".into()));
        let _ = app.update(Message::FindStep(true));
        let _ = app.update(Message::FindReplaceOne);
        assert_eq!(text_of(&app), "x bar Foo\nfoo");
        let _ = app.view();
        let _ = app.update(Message::FindReplaceAll);
        assert_eq!(text_of(&app), "x bar Foo\nx");
        assert_eq!(find(&app), (0, None));
        let _ = app.update(Message::Action(Action::Undo));
        assert_eq!(
            text_of(&app),
            "x bar Foo\nfoo",
            "Replace All is one undo step"
        );

        // Tab, which the inputs let through, moves between them instead of editing.
        press(&mut app, Key::Named(Named::Tab), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "x bar Foo\nfoo");
        assert_eq!(app.find.as_ref().unwrap().focus, Some(FIND_INPUT_ID));
        // A click in the editor gives it the keyboard back.
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::ORIGIN,
            Modifiers::empty(),
        ));
        press(&mut app, Key::Named(Named::Tab), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "    x bar Foo\nfoo");

        let _ = app.update(Message::Escape);
        assert!(app.find.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn workspace_search_toggles_and_regex_replace_all() {
        let (dir, mut app, _) = split_app("wsearch", &[("a.rs", "a1 b2\n")]);
        std::fs::write(dir.join("b.rs"), "c3\n").unwrap();
        let _ = app.update(Message::SearchInput(r"(\w)(\d)".into()));
        let before = app.search_generation;
        let _ = app.update(Message::SearchToggle(FindToggle::Regex));
        assert!(app.search_opts.regex);
        assert_eq!(app.search_generation, before + 1, "toggling searches again");
        // An answer to the search before the toggle is dropped.
        let _ = app.update(Message::SearchDone(before, Ok(vec![])));
        assert_eq!(app.search_status, "Searching…");
        let hits = search(
            &LocalFs,
            &dir,
            r"(\w)(\d)",
            app.search_opts,
            &PathFilter::default(),
            MAX_SEARCH_HITS,
        )
        .unwrap();
        assert_eq!(hits.len(), 2, "one line in each file");
        // Files to include / exclude narrow it, and searching again follows them.
        let _ = app.update(Message::ToggleSearchDetails);
        let _ = app.view();
        let generation = app.search_generation;
        let _ = app.update(Message::SearchExclude("b.rs".into()));
        assert_eq!(app.search_generation, generation + 1);
        let filter = PathFilter::new(&app.search_include, &app.search_exclude);
        let only_a = search(
            &LocalFs,
            &dir,
            r"(\w)(\d)",
            app.search_opts,
            &filter,
            MAX_SEARCH_HITS,
        )
        .unwrap();
        assert_eq!(only_a.len(), 1);
        let _ = app.update(Message::SearchExclude(String::new()));
        let _ = app.update(Message::SearchDone(app.search_generation, Ok(hits)));
        let _ = app.view();
        // Replace All with captures: the open file in its buffer, the other on disk.
        let _ = app.update(Message::ReplaceInput("$2$1".into()));
        let _ = app.update(Message::ReplaceAll);
        let _ = app.update(Message::ReplaceAll);
        assert_eq!(text_of(&app), "1a 2b\n");
        assert_eq!(std::fs::read_to_string(dir.join("b.rs")).unwrap(), "3c\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn revert_selected_ranges_from_the_staged_text() {
        let (dir, mut app, _) = split_app("revert", &[("a.rs", "a\nB\nc\nD\n")]);
        let path = dir.join("a.rs");
        // No staged text known (untracked, or not loaded): nothing happens.
        let _ = app.update(Message::Action(Action::GitRevertSelectedRanges));
        assert_eq!(text_of(&app), "a\nB\nc\nD\n");
        app.originals
            .insert(path, (app.git_gen, Some("a\nb\nc\nd\n".into())));
        let _ = app.run(Command::SetCursor(7)); // on `D`
        let _ = app.update(Message::Action(Action::GitRevertSelectedRanges));
        assert_eq!(
            text_of(&app),
            "a\nB\nc\nd\n",
            "only the change at the cursor"
        );
        let _ = app.update(Message::Action(Action::Undo));
        assert_eq!(text_of(&app), "a\nB\nc\nD\n", "one undo step");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn search_view_history_with_up_and_down() {
        let (dir, mut app, _) = split_app("searchhist", &[("a.rs", "alpha beta gamma\n")]);
        let up = |app: &mut App, up: bool| {
            let arrow = if up { Named::ArrowUp } else { Named::ArrowDown };
            press(app, Key::Named(arrow), Modifiers::empty(), None);
        };
        let _ = app.update(Message::ShowView(View::Search));
        for q in ["alpha", "beta"] {
            let _ = app.update(Message::SearchInput(q.into()));
            let _ = app.update(Message::SearchSubmit);
        }
        let _ = app.update(Message::SearchInput("gam".into()));
        let before = selection_of(&app);
        up(&mut app, true);
        assert_eq!(
            app.search_query, "beta",
            "typed text kept, the one before shown"
        );
        up(&mut app, true);
        assert_eq!(app.search_query, "alpha");
        up(&mut app, false);
        up(&mut app, false);
        assert_eq!(app.search_query, "gam");
        assert_eq!(app.search_history.items, ["alpha", "beta", "gam"]);
        assert_eq!(selection_of(&app), before, "the cursor stayed");
        // The replace input has a history of its own, kept on Replace All.
        for with in ["one", "two"] {
            let _ = app.update(Message::ReplaceInput(with.into()));
            let _ = app.update(Message::ReplaceAll);
        }
        let _ = app.update(Message::ReplaceInput("thr".into()));
        up(&mut app, true);
        assert_eq!(app.replace_text, "two");
        assert_eq!(app.search_query, "gam", "the query stays");
        // Once the editor has the keys, Up is the editor's again.
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::ORIGIN,
            Modifiers::empty(),
        ));
        assert!(!app.search_focus);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn find_history_with_up_and_down() {
        let (dir, mut app, _) = split_app("findhist", &[("a.rs", "alpha beta gamma\n")]);
        let search = |app: &mut App, q: &str| {
            let _ = app.update(Message::Action(Action::Find));
            let _ = app.update(Message::FindInput(q.into()));
            let _ = app.update(Message::FindSubmit);
            let _ = app.update(Message::Escape);
        };
        search(&mut app, "alpha");
        search(&mut app, "beta");
        search(&mut app, "alpha"); // again: moves to the end, no repeat
        assert_eq!(app.find_history.items, ["beta", "alpha"]);
        let _ = app.update(Message::Action(Action::Find));
        let query = |app: &App| app.find.as_ref().unwrap().query.clone();
        press(
            &mut app,
            Key::Named(Named::ArrowUp),
            Modifiers::empty(),
            None,
        );
        assert_eq!(query(&app), "alpha");
        press(
            &mut app,
            Key::Named(Named::ArrowUp),
            Modifiers::empty(),
            None,
        );
        assert_eq!(query(&app), "beta");
        press(
            &mut app,
            Key::Named(Named::ArrowDown),
            Modifiers::empty(),
            None,
        );
        assert_eq!(query(&app), "alpha");
        assert_eq!(app.find.as_ref().unwrap().found.len(), 1, "and it searches");
        // Replacements have a history of their own, kept on each replace.
        let _ = app.update(Message::Action(Action::Replace));
        for with in ["one", "two"] {
            let _ = app.update(Message::FindReplaceInput(with.into()));
            let _ = app.update(Message::FindReplaceOne);
        }
        assert_eq!(app.replace_history.items, ["one", "two"]);
        let _ = app.update(Message::FindReplaceInput(String::new())); // focus there
        for _ in 0..2 {
            press(
                &mut app,
                Key::Named(Named::ArrowUp),
                Modifiers::empty(),
                None,
            );
        }
        let find = app.find.as_ref().unwrap();
        assert_eq!(find.replace.as_deref(), Some("one"));
        assert_eq!(find.query, "alpha", "the query stays");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn find_in_selection_and_preserve_case() {
        let (dir, mut app, _) = split_app("findsel", &[("a.rs", "foo Foo FOO\nfoo\n")]);
        let _ = app.run(Command::Select(vec![(0, 11)])); // the first line
        let _ = app.update(Message::Action(Action::Replace));
        let _ = app.update(Message::FindInput("foo".into()));
        assert_eq!(app.find.as_ref().unwrap().found.len(), 4);
        // Alt+L, typed into the input: only the first line's three.
        app.modifiers = Modifiers::ALT;
        let _ = app.update(Message::FindInput("fool".into()));
        app.modifiers = Modifiers::empty();
        assert_eq!(app.find.as_ref().unwrap().found.len(), 3);
        let _ = app.update(Message::FindToggle(FindToggle::PreserveCase));
        let _ = app.view();
        let _ = app.update(Message::FindReplaceInput("bar".into()));
        let _ = app.update(Message::FindReplaceAll);
        assert_eq!(
            text_of(&app),
            "bar Bar BAR\nfoo\n",
            "the second line is outside"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn regex_find_and_replace_with_captures() {
        let (dir, mut app, _) = split_app("regex", &[("a.rs", "a1 b22 c\n")]);
        let _ = app.update(Message::Action(Action::Replace));
        let _ = app.update(Message::FindInput(r"([a-z])(\d+)".into()));
        let count = |app: &App| app.find.as_ref().unwrap().found.len();
        assert_eq!(count(&app), 0, "literal text by default");
        // Alt+R typed in the focused input toggles regex, without typing an "r".
        app.modifiers = Modifiers::ALT;
        let _ = app.update(Message::FindInput(r"([a-z])(\d+)r".into()));
        app.modifiers = Modifiers::empty();
        let find = app.find.as_ref().unwrap();
        assert!(find.opts.regex && find.query == r"([a-z])(\d+)");
        assert_eq!(count(&app), 2);
        let _ = app.view();
        let _ = app.update(Message::FindReplaceInput("$2$1".into()));
        let _ = app.update(Message::FindReplaceOne); // the toggle selected the first match
        assert_eq!(text_of(&app), "1a b22 c\n");
        let _ = app.update(Message::FindReplaceAll);
        assert_eq!(text_of(&app), "1a 22b c\n");
        // From the editor, Alt+W toggles whole word and types nothing.
        let _ = app.update(Message::EditorPress(
            0,
            iced::Point::ORIGIN,
            Modifiers::empty(),
        ));
        press(
            &mut app,
            Key::Character("w".into()),
            Modifiers::ALT,
            Some("w"),
        );
        assert!(app.find.as_ref().unwrap().opts.whole_word);
        assert_eq!(text_of(&app), "1a 22b c\n");
        assert_eq!(inserted_char("ab", "acb").as_deref(), Some("c"));
        assert_eq!(inserted_char("ab", "abc").as_deref(), Some("c"));
        assert_eq!(inserted_char("ab", "xab x"), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn go_to_line_and_line_editing_keys() {
        let (dir, mut app, _) = split_app("lines", &[("a.rs", "one\ntwo\nthree")]);
        press(&mut app, Key::Character("g".into()), Modifiers::CTRL, None);
        assert!(app.palette.as_ref().is_some_and(Palette::is_go_to_line));
        let _ = app.update(Message::PaletteInput(":2:3".into()));
        let _ = app.view();
        let _ = app.update(Message::PaletteSubmit);
        assert!(app.palette.is_none());
        assert_eq!(selection_of(&app), 6..6, "line 2, character 3");

        press(&mut app, Key::Named(Named::ArrowDown), Modifiers::ALT, None);
        assert_eq!(text_of(&app), "one\nthree\ntwo");
        let copy = if cfg!(any(target_os = "windows", target_os = "macos")) {
            Modifiers::ALT | Modifiers::SHIFT
        } else {
            Modifiers::ALT | Modifiers::SHIFT | Modifiers::CTRL
        };
        press(&mut app, Key::Named(Named::ArrowUp), copy, None);
        assert_eq!(text_of(&app), "one\nthree\ntwo\ntwo");
        press(
            &mut app,
            Key::Character("/".into()),
            Modifiers::COMMAND,
            None,
        );
        assert_eq!(text_of(&app), "one\nthree\n// two\ntwo");
        press(
            &mut app,
            Key::Character("k".into()),
            Modifiers::COMMAND | Modifiers::SHIFT,
            None,
        );
        assert_eq!(text_of(&app), "one\nthree\ntwo");
        press(&mut app, Key::Named(Named::Home), Modifiers::empty(), None);
        press(&mut app, Key::Named(Named::Tab), Modifiers::empty(), None);
        assert_eq!(text_of(&app), "one\nthree\n    two");
        press(&mut app, Key::Named(Named::Tab), Modifiers::SHIFT, None);
        assert_eq!(text_of(&app), "one\nthree\ntwo");
        press(
            &mut app,
            Key::Character("d".into()),
            Modifiers::COMMAND,
            None,
        );
        assert_eq!(selection_of(&app), 10..13, "Ctrl+D selects the word");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cursor_and_line_commands_have_vs_codes_keys() {
        let (dir, mut app, _) = split_app("cursors", &[("a.rs", "b x\na y\n")]);
        let arrow = |down| {
            Key::Named(if down {
                Named::ArrowDown
            } else {
                Named::ArrowUp
            })
        };
        let cursor_mods = if cfg!(target_os = "windows") {
            Modifiers::CTRL | Modifiers::ALT
        } else if cfg!(target_os = "macos") {
            Modifiers::LOGO | Modifiers::ALT
        } else {
            Modifiers::SHIFT | Modifiers::ALT
        };
        assert_eq!(
            shortcut_action(&arrow(true), cursor_mods),
            Some(Action::AddCursorBelow)
        );
        assert_eq!(
            shortcut_action(&arrow(false), cursor_mods),
            Some(Action::AddCursorAbove)
        );
        let enter = Key::Named(Named::Enter);
        assert_eq!(
            shortcut_action(&enter, Modifiers::COMMAND),
            Some(Action::InsertLineBelow)
        );
        assert_eq!(
            shortcut_action(&enter, Modifiers::COMMAND | Modifiers::SHIFT),
            Some(Action::InsertLineAbove)
        );
        assert_eq!(
            shortcut_action(&enter, Modifiers::empty()),
            None,
            "Enter types"
        );
        let i = Key::Character("I".into());
        assert_eq!(
            shortcut_action(&i, Modifiers::SHIFT | Modifiers::ALT),
            Some(Action::CursorsAtLineEnds)
        );
        // Through the app: a cursor below, then both words upper-cased.
        let _ = app.update(Message::Action(Action::AddCursorBelow));
        let _ = app.update(Message::Action(Action::UpperCase));
        assert_eq!(text_of(&app), "B x\nA y\n");
        let _ = app.update(Message::Action(Action::SortLinesAscending));
        assert_eq!(text_of(&app), "A y\nB x\n");
        let _ = app.update(Message::Action(Action::JoinLines));
        assert_eq!(text_of(&app), "A y B x\n");
        let _ = app.update(Message::Action(Action::InsertLineAbove));
        assert_eq!(text_of(&app), "\nA y B x\n");
        assert!(palette_commands().iter().any(|(l, _, _)| l == "Join Lines"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn split_editor_right_shares_the_document() {
        let (dir, mut app, ids) = split_app("split", &[("a.rs", "a"), ("b.rs", "b")]);
        assert_eq!(
            shortcut_action(&Key::Character("\\".into()), Modifiers::COMMAND),
            Some(Action::SplitRight)
        );
        assert_eq!(app.groups[0].tabs, ids);
        let _ = app.update(Message::Action(Action::SplitRight));
        assert_eq!(
            (app.groups.len(), app.focused, app.split),
            (2, 1, SplitAxis::Right)
        );
        assert_eq!(
            app.groups[1].tabs,
            [ids[1]],
            "the new group shows the focused tab"
        );
        let _ = app.view();

        // Both groups show b.rs: typing in one is seen in the other (one document).
        let _ = app.update(Message::Action(Action::SelectAll));
        let _ = app.update(Message::Paste(Some("shared".into())));
        let _ = app.update(Message::ActivateTab(0, ids[1]));
        assert_eq!((app.focused, text_of(&app).as_str()), (0, "shared"));

        // Switching tabs in group 0 leaves group 1 showing b.rs.
        let _ = app.update(Message::ActivateTab(0, ids[0]));
        assert_eq!(app.workspace.active().unwrap().id(), ids[0]);
        assert_eq!(app.group_tab(1).map(|t| t.id()), Some(ids[1]));

        // A file opened now goes to the focused group only.
        let c = dir.join("c.rs");
        std::fs::write(&c, "c").unwrap();
        let _ = app.update(Message::OpenFile(c));
        let c_id = app.workspace.active().unwrap().id();
        assert!(app.groups[0].tabs.contains(&c_id) && !app.groups[1].tabs.contains(&c_id));

        // Closing b.rs in group 1 keeps the document (group 0 still has it) and
        // closes the emptied group.
        let _ = app.update(Message::CloseTab(1, ids[1]));
        assert_eq!((app.groups.len(), app.focused), (1, 0));
        assert!(app.workspace.index_of(ids[1]).is_some());
        assert_eq!(app.groups[0].tabs.len(), 3);
        let _ = app.view();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_the_last_copy_asks_about_unsaved_changes() {
        let (dir, mut app, ids) = split_app("split-dirty", &[("a.rs", "a")]);
        let _ = app.update(Message::Paste(Some("x".into())));
        let _ = app.update(Message::Action(Action::SplitRight));
        // The other group still shows it: closing here needs no question.
        let _ = app.update(Message::CloseTab(1, ids[0]));
        assert_eq!(app.groups.len(), 1);
        assert!(app.pending_discard.is_none());
        // The last copy: asked once, discarded on the second close.
        let _ = app.update(Message::CloseTab(0, ids[0]));
        assert_eq!(app.pending_discard, Some(ids[0]));
        assert!(app.workspace.index_of(ids[0]).is_some());
        let _ = app.update(Message::CloseTab(0, ids[0]));
        assert!(app.workspace.tabs().is_empty() && app.groups[0].tabs.is_empty());
        let _ = app.view();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_down_focus_cycle_and_limits() {
        let (dir, mut app, ids) = split_app("split-more", &[("a.rs", "a"), ("b.rs", "b")]);
        // Alt on the split button splits down, as in VS Code.
        let _ = app.update(Message::Key(keyboard::Event::ModifiersChanged(
            Modifiers::ALT,
        )));
        let _ = app.update(Message::ActionIn(0, Action::SplitRight));
        assert_eq!((app.groups.len(), app.split), (2, SplitAxis::Down));
        let _ = app.update(Message::Key(keyboard::Event::ModifiersChanged(
            Modifiers::empty(),
        )));
        let _ = app.view();

        // Ctrl+1 / Ctrl+2 move between groups; scrolls are kept per group.
        assert_eq!(
            shortcut_action(&Key::Character("1".into()), Modifiers::COMMAND),
            Some(Action::FocusGroup(0))
        );
        app.top = 120.0;
        let _ = app.update(Message::Action(Action::FocusGroup(0)));
        assert_eq!(app.focused, 0);
        assert_eq!(app.groups[1].top, 120.0);
        let viewport_group = app.groups[0].tabs.clone();
        assert_eq!(viewport_group, ids);
        let _ = app.update(Message::Action(Action::FocusGroup(1)));
        assert_eq!((app.focused, app.top), (1, 120.0));

        // Ctrl+Tab cycles the focused group's tabs only (group 1 has one).
        let _ = app.update(Message::Action(Action::FocusGroup(0)));
        let before = app.workspace.active().unwrap().id();
        let _ = app.update(Message::Action(Action::NextTab));
        assert_ne!(app.workspace.active().unwrap().id(), before);
        assert_eq!(app.focused, 0);

        for _ in 0..5 {
            let _ = app.update(Message::Action(Action::SplitRight));
        }
        assert_eq!(app.groups.len(), MAX_GROUPS);
        assert!(app.message.contains("At most"));
        let _ = app.view();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn markdown_previews_beside_or_instead_of_the_text() {
        let (dir, mut app) = preview_dir("md");
        let md = dir.join("README.md");
        std::fs::write(&md, "# Title\n\nSee [guide](guide.md) and **bold**.\n").unwrap();
        std::fs::write(dir.join("guide.md"), "guide").unwrap();
        let _ = app.update(Message::OpenFile(md.clone()));
        assert_eq!(
            shortcut_action(
                &Key::Character("V".into()),
                Modifiers::COMMAND | Modifiers::SHIFT
            ),
            Some(Action::OpenPreview)
        );

        let _ = app.update(Message::Action(Action::OpenPreviewSide));
        assert_eq!(app.active_preview(), Some(Preview::Side));
        let (version, _, items) = app.markdown[&md].clone();
        assert!(!items.is_empty());
        let _ = app.view();
        // Typing beside the preview edits the text and re-renders it.
        let _ = app.update(Message::Action(Action::SelectAll));
        let _ = app.update(Message::Paste(Some("## New".into())));
        assert_eq!(text_of(&app), "## New");
        assert_ne!(app.markdown[&md].0, version);

        // Preview instead of the text: edits are refused.
        let _ = app.update(Message::Action(Action::OpenPreview));
        assert_eq!(app.active_preview(), Some(Preview::Only));
        let _ = app.update(Message::Paste(Some("lost".into())));
        assert_eq!(text_of(&app), "## New");
        let _ = app.view();
        // The same command again closes it.
        let _ = app.update(Message::Action(Action::OpenPreview));
        assert_eq!(app.active_preview(), None);

        // Links: a relative file opens in the editor; scripts and anchors do nothing.
        let _ = app.update(Message::PreviewLink("guide.md".into()));
        assert_eq!(app.workspace.active().unwrap().title(), "guide.md");
        let tabs = app.workspace.tabs().len();
        let _ = app.update(Message::PreviewLink("javascript:alert(1)".into()));
        let _ = app.update(Message::PreviewLink("#top".into()));
        let _ = app.update(Message::PreviewLink("missing.md".into()));
        assert_eq!(app.workspace.tabs().len(), tabs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn images_and_binaries_open_view_only() {
        let (dir, mut app) = preview_dir("bin");
        let png = dir.join("logo.png");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 0xff, 0xfe]).unwrap();
        let _ = app.update(Message::OpenFile(png.clone()));
        let tab = app.workspace.active().unwrap();
        assert!(tab.is_viewer() && tab.title() == "logo.png");
        let _ = app.view();
        let _ = app.update(Message::Paste(Some("text".into())));
        assert!(
            !app.workspace.active().unwrap().is_dirty(),
            "no edits in a viewer"
        );
        let _ = app.update(Message::Action(Action::Save));
        assert_eq!(
            std::fs::read(&png).unwrap(),
            [0x89, b'P', b'N', b'G', 0xff, 0xfe]
        );

        // Not UTF-8 and of no known kind: a viewer too, instead of an error.
        let data = dir.join("blob.dat");
        std::fs::write(&data, [0xff, 0xfe, 0x00, 0x81]).unwrap();
        let _ = app.update(Message::OpenFile(data));
        assert!(app.workspace.active().unwrap().is_viewer());
        let _ = app.view();
        let pdf = dir.join("spec.pdf");
        std::fs::write(&pdf, "%PDF-1.7").unwrap();
        let _ = app.update(Message::OpenFile(pdf));
        assert!(
            app.workspace.active().unwrap().is_viewer(),
            "PDFs never open as text"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn svg_is_text_with_a_rendered_preview() {
        let (dir, mut app) = preview_dir("svg");
        let svg = dir.join("icon.svg");
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#,
        )
        .unwrap();
        let _ = app.update(Message::OpenFile(svg));
        assert!(!app.workspace.active().unwrap().is_viewer());
        let _ = app.update(Message::Action(Action::OpenPreviewSide));
        assert_eq!(app.active_preview(), Some(Preview::Side));
        let _ = app.view();
        // A file with no preview says so instead of toggling anything.
        let rs = dir.join("main.rs");
        std::fs::write(&rs, "fn main() {}").unwrap();
        let _ = app.update(Message::OpenFile(rs));
        let _ = app.update(Message::Action(Action::OpenPreview));
        assert_eq!(app.active_preview(), None);
        assert!(app.message.contains("has no preview"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_themes_install_from_open_vsx() {
        let mut app = app();
        let listing = |id: &str, theme: bool| verdigris_extensions::Listing {
            id: id.into(),
            display_name: id.into(),
            description: String::new(),
            version: "1".into(),
            downloads: 0,
            verified: true,
            download_url: format!("{}/api/x", verdigris_extensions::OPEN_VSX),
            sha256_url: None,
            theme,
        };
        app.ext_search_id = 1;
        let _ = app.update(Message::ExtResults(
            1,
            Ok(vec![
                listing("anthropic.claude-code", false),
                listing("ms-python.python", false),
            ]),
        ));
        let _ = app.update(Message::ExtInstall(1));
        assert!(
            app.market.installing.is_none(),
            "code extensions don't install"
        );
        app.view = View::Extensions;
        app.sidebar = true;
        app.market.query = "claude".into();
        let _ = app.view();
    }

    #[cfg(unix)]
    #[test]
    fn split_terminal_side_by_side() {
        let mut app = app();
        let _ = app.update(Message::Action(Action::NewTerminal));
        press(
            &mut app,
            Key::Character("%".into()),
            Modifiers::CTRL | Modifiers::SHIFT,
            None,
        );
        if cfg!(target_os = "macos") {
            let _ = app.update(Message::Action(Action::SplitTerminal));
        }
        assert_eq!((app.panel_terms.len(), app.panel_split), (2, Some(1)));
        assert_eq!(app.focus_pane, Some(Pane::PanelSplit));
        assert!(app.pane_term(Pane::Panel).is_some() && app.pane_term(Pane::PanelSplit).is_some());
        let _ = app.view();
        // Each half has its own size and output.
        let _ = app.update(Message::TerminalArea(
            Pane::PanelSplit,
            iced::Size::new(300.0, 200.0),
        ));
        let _ = app.update(Message::TerminalArea(
            Pane::Panel,
            iced::Size::new(600.0, 200.0),
        ));
        // Right-click: the menu acts on that half, which gets the focus.
        let at = iced::Point::new(50.0, 50.0);
        let menu = ContextMenu::Terminal(Pane::Panel);
        let _ = app.update(Message::ContextMenu(menu, at));
        assert_eq!(app.focus_pane, Some(Pane::Panel));
        let _ = app.view();
        let all = Message::TerminalSelectAll(Pane::Panel);
        let _ = app.update(Message::ContextRun(Box::new(all)));
        assert!(app.context_menu.is_none());
        assert!(app.pane_term(Pane::Panel).unwrap().selected().is_some());
        let _ = app.update(Message::TerminalCopy(Pane::Panel));
        let (left, right) = (
            app.pane(Pane::Panel).unwrap(),
            app.pane(Pane::PanelSplit).unwrap(),
        );
        assert!(
            left.grid.1 > right.grid.1,
            "{:?} {:?}",
            left.grid,
            right.grid
        );
        let right_id = right.id;
        let out = verdigris_terminal::Event::Output(b"right-half".to_vec());
        let _ = app.update(Message::TerminalEvent(Pane::PanelSplit, right_id, out));
        let text: String = app.pane_term(Pane::PanelSplit).unwrap().lines(false)[0]
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        assert!(text.starts_with("right-half"), "{text}");
        // Killing the focused half leaves the other one, unsplit.
        let _ = app.update(Message::Action(Action::KillTerminal));
        assert_eq!(
            (app.panel_terms.len(), app.panel_split, app.panel_active),
            (1, None, 0)
        );
        // Split again and kill the left: the right one stays, active.
        let _ = app.update(Message::Action(Action::SplitTerminal));
        let right_id = app.pane(Pane::PanelSplit).unwrap().id;
        app.focus_pane = Some(Pane::Panel);
        let _ = app.update(Message::Action(Action::KillTerminal));
        assert_eq!(app.panel_split, None);
        assert_eq!(app.pane(Pane::Panel).unwrap().id, right_id);
    }

    #[cfg(unix)]
    #[test]
    fn several_terminals_route_output_select_text_and_close() {
        let mut app = app();
        let _ = app.update(Message::Action(Action::NewTerminal));
        assert_eq!(
            app.panel_terms.len(),
            1,
            "the first new terminal takes the empty slot"
        );
        assert!(app.pane_term(Pane::Panel).is_some());
        let first = app.pane(Pane::Panel).unwrap().id;
        press(
            &mut app,
            Key::Character("~".into()),
            Modifiers::CTRL | Modifiers::SHIFT,
            None,
        );
        assert_eq!((app.panel_terms.len(), app.panel_active), (2, 1));
        let second = app.pane(Pane::Panel).unwrap().id;
        assert_ne!(first, second, "spawn ids are unique across terminals");
        let _ = app.view();

        // Output for the hidden first terminal still reaches it, and only it.
        let out = |bytes: &[u8]| verdigris_terminal::Event::Output(bytes.to_vec());
        let _ = app.update(Message::TerminalEvent(
            Pane::Panel,
            first,
            out(b"from-one two"),
        ));
        let _ = app.update(Message::SelectTerminal(0));
        assert_eq!(app.panel_active, 0);
        let row = |app: &App| -> String {
            app.pane_term(Pane::Panel).unwrap().lines(false)[0]
                .iter()
                .map(|r| r.text.as_str())
                .collect()
        };
        assert!(row(&app).starts_with("from-one two"), "{}", row(&app));

        // Drag selects from the pressed edge; double-click takes the word; copy has it.
        let w = app.char_width;
        let _ = app.update(Message::TerminalPress(
            Pane::Panel,
            iced::Point::new(0.0, 3.0),
        ));
        assert_eq!(app.focus_pane, Some(Pane::Panel));
        let _ = app.update(Message::TerminalDrag(
            Pane::Panel,
            iced::Point::new(4.0 * w, 5.0),
        ));
        let selected = |app: &App| {
            app.pane_term(Pane::Panel)
                .and_then(Terminal::selection_text)
        };
        assert_eq!(selected(&app).as_deref(), Some("from"));
        let _ = app.update(Message::TerminalDouble(
            Pane::Panel,
            iced::Point::new(6.5 * w, 5.0),
        ));
        assert_eq!(selected(&app).as_deref(), Some("from-one"));
        let _ = app.view();

        // Kill closes the shown one; killing the last hides the panel.
        let _ = app.update(Message::Action(Action::KillTerminal));
        assert_eq!(app.panel_terms.len(), 1);
        assert_eq!(app.pane(Pane::Panel).unwrap().id, second);
        let _ = app.update(Message::Action(Action::KillTerminal));
        assert_eq!(app.panel_terms.len(), 1);
        assert!(app.pane_term(Pane::Panel).is_none() && !app.panel);
    }

    #[test]
    fn an_exited_shell_restarts_on_the_next_key() {
        let mut app = app();
        let _ = app.update(Message::Action(Action::ToggleTerminal));
        let first = app.pane(Pane::Panel).unwrap().id;
        let _ = app.update(Message::TerminalEvent(
            Pane::Panel,
            first,
            verdigris_terminal::Event::Exited,
        ));
        assert!(app.pane_term(Pane::Panel).is_some_and(Terminal::exited));
        let _ = app.view();
        press(&mut app, Key::Named(Named::Enter), Modifiers::empty(), None);
        assert_eq!(app.pane(Pane::Panel).unwrap().id, first + 1);
        assert!(app.pane_term(Pane::Panel).is_some_and(|t| !t.exited()));
    }

    #[test]
    fn clicking_menu_titles_opens_switches_and_closes() {
        let mut app = app();
        let _ = app.update(Message::OpenMenu(Menu::File));
        assert_eq!(app.menu, Some(Menu::File));
        // Another title switches in one click (the backdrop doesn't cover the title bar).
        let _ = app.update(Message::OpenMenu(Menu::Edit));
        assert_eq!(app.menu, Some(Menu::Edit));
        // The open title closes it.
        let _ = app.update(Message::OpenMenu(Menu::Edit));
        assert_eq!(app.menu, None);
    }

    #[test]
    fn hovering_titles_switches_only_while_a_menu_is_open() {
        let mut app = app();
        let _ = app.update(Message::HoverMenu(Menu::Edit));
        assert_eq!(app.menu, None);
        assert_eq!(app.menu_hover, Some(Menu::Edit));
        let _ = app.update(Message::OpenMenu(Menu::File));
        let _ = app.update(Message::HoverMenu(Menu::View));
        assert_eq!(app.menu, Some(Menu::View));
        // Leaving the titles (towards the dropdown) keeps the menu open.
        let _ = app.update(Message::LeaveMenu);
        assert_eq!(app.menu_hover, None);
        assert_eq!(app.menu, Some(Menu::View));
    }

    #[test]
    fn menus_close_on_backdrop_escape_and_picked_items() {
        let mut app = app();
        let _ = app.update(Message::OpenMenu(Menu::File));
        let _ = app.update(Message::CloseMenu);
        assert_eq!(app.menu, None);
        let _ = app.update(Message::OpenMenu(Menu::View));
        let _ = app.update(Message::Escape);
        assert_eq!(app.menu, None);
        let _ = app.update(Message::OpenMenu(Menu::View));
        let _ = app.update(Message::Action(Action::TogglePanel));
        assert_eq!(app.menu, None);
        assert!(app.panel);
    }

    #[test]
    fn dropdowns_open_under_their_titles() {
        let x = menu_offsets();
        assert_eq!(x[0], TITLE_LEAD);
        for pair in x.windows(2) {
            // Each title is its text plus padding on both sides.
            assert!(pair[1] - pair[0] > 2.0 * MENU_PAD, "{x:?}");
        }
        // Steps follow the measured labels: the old fixed 52 px step misplaced
        // every dropdown after a short title like "Go".
        let go = x[5] - x[4];
        assert_eq!(
            go,
            editor::text_width("Go", 13.0, iced::Font::DEFAULT) + 2.0 * MENU_PAD
        );
        assert_ne!(go, x[1] - x[0], "{x:?}");
    }

    #[test]
    fn parts_resize_down_to_a_minimum() {
        let mut app = app();
        let cases = [
            (Part::Sidebar, 400.0, 400.0),
            (Part::Sidebar, 10.0, SIDEBAR_MIN),
            (Part::Panel, 320.0, 320.0),
            (Part::Panel, -50.0, PANEL_MIN),
            (Part::Timeline, 90.0, 90.0),
            (Part::Timeline, 0.0, TIMELINE_MIN),
            (Part::Outline, 150.0, 150.0),
            (Part::Outline, 1.0, TIMELINE_MIN),
        ];
        for (part, asked, got) in cases {
            let _ = app.update(Message::Resize(part, asked));
            let size = match part {
                Part::Sidebar => app.sidebar_width,
                Part::Secondary => app.secondary_width,
                Part::Panel => app.panel_height,
                Part::Timeline => app.timeline_height,
                Part::Outline => app.outline_height,
            };
            assert_eq!(size, got, "{part:?} {asked}");
        }
    }

    #[test]
    fn side_bar_position_toggles_and_is_a_palette_command() {
        let mut app = app();
        assert!(!app.sidebar_right);
        let _ = app.update(Message::Action(Action::ToggleSidebarPosition));
        assert!(app.sidebar_right);
        let _ = app.update(Message::Action(Action::ToggleSidebarPosition));
        assert!(!app.sidebar_right);
        assert!(
            palette_commands()
                .iter()
                .any(|(l, _, a)| l == "View: Toggle Primary Side Bar Position"
                    && *a == Action::ToggleSidebarPosition)
        );
    }

    #[test]
    fn saved_theme_reads_vs_code_style_settings() {
        let dir =
            std::env::temp_dir().join(format!("verdigris-ui-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = |name: &str, json: &str| {
            let path = dir.join(name);
            std::fs::write(&path, json).unwrap();
            UserSettings::load(&path)
        };
        let default = verdigris_extensions::default_theme();
        assert_eq!(saved_theme(&settings("none.json", "{}")), default);
        assert_eq!(
            saved_theme(&settings(
                "unknown.json",
                r#"{ "workbench.colorTheme": "Nope" }"#
            )),
            default
        );
        assert_eq!(saved_theme(&settings("broken.json", "{ nope")), default);
        let light = saved_theme(&settings(
            "light.json",
            r#"{ "workbench.colorTheme": "Light Modern" }"#,
        ));
        assert_eq!(light.label, "Light Modern");
        assert_eq!(light.kind, ThemeKind::Light);
        let file = saved_theme(&settings(
            "file.json",
            r#"{ "workbench.colorTheme": "One Dark Pro", "verdigris.colorThemePath": "/x/od.json", "verdigris.colorThemeKind": "vs-dark" }"#,
        ));
        assert_eq!(file.label, "One Dark Pro");
        assert_eq!(file.kind, ThemeKind::Dark);
        assert_eq!(file.source, ThemeSource::File("/x/od.json".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_a_theme_round_trips_through_settings() {
        let dir = std::env::temp_dir().join(format!("verdigris-ui-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("verdigris/settings.json");
        let one_dark = ThemeEntry {
            label: "One Dark Pro".into(),
            kind: ThemeKind::Dark,
            source: ThemeSource::File("/ext/od.json".into()),
            extension: "One Dark Pro".into(),
        };
        save_theme_setting(&path, &one_dark).unwrap();
        let back = saved_theme(&UserSettings::load(&path));
        assert_eq!(
            (back.label.as_str(), back.kind),
            ("One Dark Pro", ThemeKind::Dark)
        );
        assert_eq!(back.source, one_dark.source);
        // Back to a bundled theme: the file keys are removed, so no stale path wins.
        let light = verdigris_extensions::builtin_themes()
            .into_iter()
            .find(|t| t.label == "Light Modern")
            .unwrap();
        save_theme_setting(&path, &light).unwrap();
        assert_eq!(saved_theme(&UserSettings::load(&path)), light);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(THEME_PATH_KEY), "{text}");
        // A settings file the user broke is left alone and the error is reported.
        std::fs::write(&path, "{ oops").unwrap();
        assert!(save_theme_setting(&path, &light).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ oops");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An extension folder with one file icon theme, as Material ships it.
    fn icon_extension(tag: &str) -> (PathBuf, IconThemeEntry) {
        let dir =
            std::env::temp_dir().join(format!("verdigris-ui-icons-{}-{tag}", std::process::id()));
        let ext = dir.join("pkief.material-1.0.0");
        std::fs::create_dir_all(ext.join("dist")).unwrap();
        std::fs::create_dir_all(ext.join("icons")).unwrap();
        std::fs::write(
            ext.join("package.json"),
            r#"{ "name": "material", "contributes": { "iconThemes": [
                { "id": "material-icon-theme", "label": "Material Icon Theme", "path": "./dist/icons.json" } ] } }"#,
        )
        .unwrap();
        std::fs::write(
            ext.join("dist/icons.json"),
            r#"{ "iconDefinitions": { "rust": { "iconPath": "./../icons/rust.svg" },
                 "folder": { "iconPath": "./../icons/folder.svg" } },
                 "fileExtensions": { "rs": "rust" }, "folder": "folder" }"#,
        )
        .unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="16" height="16"/></svg>"#;
        std::fs::write(ext.join("icons/rust.svg"), svg).unwrap();
        std::fs::write(ext.join("icons/folder.svg"), svg).unwrap();
        let entry = verdigris_extensions::extension_icon_themes(&ext)
            .unwrap()
            .remove(0);
        (dir, entry)
    }

    #[test]
    fn icon_theme_picker_previews_restores_and_saves() {
        let (dir, entry) = icon_extension("picker");
        let loaded = || Ok(Arc::new(entry.load().unwrap()));
        let mut app = app();
        assert!(app.icon_theme.is_none(), "no file icons by default");
        let _ = app.update(Message::IconThemesLoaded(vec![entry.clone()]));
        let picker = app.palette.as_ref().unwrap();
        let (_, choices) = picker.choices.as_ref().unwrap();
        assert_eq!(choices[0].0, "None");
        assert_eq!(choices[1].0, "Material Icon Theme");
        assert_eq!(picker.selected, 0, "opens on the current choice: none");

        // Filtering previews; the theme arrives from a background load.
        let _ = app.update(Message::PaletteInput("material".into()));
        assert_eq!(app.icon_loading.as_deref(), Some("material-icon-theme"));
        let _ = app.update(Message::IconThemeLoaded(entry.clone(), loaded(), false));
        assert!(app.icon_theme.is_some());
        let _ = app.view();
        // Escape puts "None" back, and a load landing afterwards is dropped.
        let _ = app.update(Message::Escape);
        assert!(app.icon_theme.is_none() && app.palette.is_none());
        let _ = app.update(Message::IconThemeLoaded(entry.clone(), loaded(), false));
        assert!(app.icon_theme.is_none());

        // Enter keeps it.
        let _ = app.update(Message::IconThemesLoaded(vec![entry.clone()]));
        let _ = app.update(Message::PaletteInput("material".into()));
        let _ = app.update(Message::PaletteSubmit);
        assert!(app.palette.is_none() && app.quick_pick.is_none());
        let _ = app.update(Message::IconThemeLoaded(entry.clone(), loaded(), true));
        assert_eq!(
            app.icon_theme.as_ref().map(|(e, _)| e.id.as_str()),
            Some("material-icon-theme")
        );

        // Explorer rows and tabs get icons.
        let ext = dir.join("pkief.material-1.0.0");
        let icons = app.file_icons().unwrap();
        assert!(icons.file::<Message>(&ext.join("main.rs")).is_some());
        assert!(icons.folder::<Message>("src", false).is_some());
        app.view = View::Explorer;
        let _ = app.view();

        // "None" applies at once; a failed load is reported and changes nothing.
        let _ = app.update(Message::IconThemesLoaded(vec![entry.clone()]));
        let _ = app.update(Message::PaletteInput("none".into()));
        assert!(app.icon_theme.is_none(), "None previews at once");
        let _ = app.update(Message::PaletteSubmit);
        let broken = IconThemeEntry {
            path: "/nonexistent/icons.json".into(),
            ..entry.clone()
        };
        drop(app.load_icon_theme(Some(broken.clone()), true));
        let _ = app.update(Message::IconThemeLoaded(
            broken,
            Err("File icon theme: gone".into()),
            true,
        ));
        assert!(app.icon_theme.is_none());
        assert!(app.message.contains("gone"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_theme_settings_round_trip() {
        let (dir, entry) = icon_extension("settings");
        let path = dir.join("settings.json");
        save_icon_setting(&path, Some(&entry)).unwrap();
        let back = saved_icon_theme(&UserSettings::load(&path)).unwrap();
        assert_eq!(
            (back.id.as_str(), back.path.as_path()),
            ("material-icon-theme", entry.path.as_path())
        );
        save_icon_setting(&path, None).unwrap();
        assert!(saved_icon_theme(&UserSettings::load(&path)).is_none());
        // Installing an extension opens the matching picker.
        assert_eq!(
            theme_picker_for(&dir.join("pkief.material-1.0.0")),
            Some(Action::FileIconTheme)
        );
        assert_eq!(theme_picker_for(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn theme_picker_previews_restores_and_applies() {
        let _turn = theme::tests::GLOBAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = app();
        let original = app.theme.clone();
        let _ = app.update(Message::ThemesLoaded(Vec::new()));
        let picker = app.palette.as_ref().unwrap();
        let (_, choices) = picker.choices.as_ref().unwrap();
        // The picker opens on the applied theme.
        assert_eq!(choices[picker.selected].0, original.label);
        assert_eq!(choices.len(), verdigris_extensions::builtin_themes().len());

        // Filtering previews the first match; Escape puts the old theme back.
        let _ = app.update(Message::PaletteInput("light modern".into()));
        assert_eq!(app.theme.label, "Light Modern");
        assert_eq!(theme::colors().editor_bg, iced::Color::WHITE);
        let _ = app.update(Message::Escape);
        assert!(app.palette.is_none());
        assert_eq!(app.theme, original);
        assert_ne!(theme::colors().editor_bg, iced::Color::WHITE);

        // Moving the selection previews; Enter keeps it.
        let _ = app.update(Message::ThemesLoaded(Vec::new()));
        let _ = app.update(Message::PaletteInput("dark+".into()));
        assert_eq!(app.theme.label, "Dark+");
        let _ = app.update(Message::PaletteSubmit);
        assert!(app.palette.is_none());
        assert_eq!(app.theme.label, "Dark+");
        assert!(app.quick_pick.is_none());
        // Closing later doesn't undo a picked theme.
        let _ = app.update(Message::ClosePalette);
        assert_eq!(app.theme.label, "Dark+");

        // Clicking outside the picker also restores.
        let _ = app.update(Message::ThemesLoaded(Vec::new()));
        let _ = app.update(Message::PaletteInput("light 2026".into()));
        assert_eq!(app.theme.label, "Light 2026");
        let _ = app.update(Message::ClosePalette);
        assert_eq!(app.theme.label, "Dark+");
        app.apply_theme(original).unwrap();
    }

    #[test]
    fn a_broken_theme_file_is_reported_not_applied() {
        let _turn = theme::tests::GLOBAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut app = app();
        let before = app.theme.clone();
        let missing = ThemeEntry {
            label: "Gone".into(),
            kind: ThemeKind::Dark,
            source: ThemeSource::File("/nonexistent/theme.json".into()),
            extension: "X".into(),
        };
        let _ = app.update(Message::ThemesLoaded(vec![missing]));
        let _ = app.update(Message::PaletteInput("gone".into()));
        assert_eq!(app.theme, before);
        assert!(app.message.contains("Gone"), "{}", app.message);
        let _ = app.update(Message::Escape);
        assert_eq!(app.theme, before);
    }

    #[test]
    fn vsix_prompt_opens_closes_and_reports_errors() {
        let mut app = app();
        let _ = app.update(Message::Action(Action::InstallVsix));
        assert!(app.vsix.is_some());
        let _ = app.view();
        let _ = app.update(Message::VsixInput("~/x.vsix".into()));
        let _ = app.update(Message::Escape);
        assert!(app.vsix.is_none());
        let _ = app.update(Message::VsixInstalled(Err("bad.vsix: not a .vsix".into())));
        assert!(app.message.contains("not a .vsix"));
        assert!(
            palette_commands()
                .iter()
                .any(|(l, _, a)| l == "File: Install Extension from VSIX"
                    && *a == Action::InstallVsix)
        );
        assert!(
            palette_commands()
                .iter()
                .any(|(l, _, a)| l == "File: Color Theme" && *a == Action::ColorTheme)
        );
    }

    #[test]
    fn home_is_expanded_in_typed_paths() {
        if let Some(home) = std::env::home_dir() {
            assert_eq!(expand_home("~/a/b.vsix"), home.join("a/b.vsix"));
        }
        assert_eq!(expand_home("/abs/x.vsix"), PathBuf::from("/abs/x.vsix"));
        assert_eq!(expand_home("~user/x"), PathBuf::from("~user/x"));
    }

    #[test]
    fn every_layout_builds() {
        let mut app = app();
        let _ = app.view();
        for message in [
            Message::Action(Action::ToggleSidebarPosition),
            Message::Action(Action::TogglePanel),
            Message::Resize(Part::Sidebar, 500.0),
            Message::OpenMenu(Menu::Help),
            Message::HoverMenu(Menu::Go),
            Message::Action(Action::ToggleSidebar),
            Message::Action(Action::QuickOpen),
        ] {
            let _ = app.update(message);
            let _ = app.view();
        }
    }
}
