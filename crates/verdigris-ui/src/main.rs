#![cfg_attr(windows, windows_subsystem = "windows")] // no console window behind the editor
//! Verdigris desktop editor (ADR-0001): iced with the CPU renderer (tiny-skia), so
//! no GPU driver is ever loaded. Edits go through `verdigris_application` only.
//! The workbench follows VS Code's layout and its "Dark Modern" theme (see theme.rs).
//!
//! `verdigris [--measure] [--screenshot OUT.ppm] [--bench-scroll N | --bench-type N] [file-or-folder]`
//! - a folder becomes the Explorer root; a file opens in a tab with its folder as root
//! - `--measure`: print `first-frame-ms <n>` to stdout
//! - `--screenshot`: save this window's first frame as PPM, then exit
//! - `--bench-scroll N` / `--bench-type N`: fullscreen; each frame scrolls one line
//!   (full repaint) or types one char (small repaint); prints frame times, then exits

mod click_area;
mod editor;
mod explorer;
mod palette;
mod theme;

use std::path::{Path, PathBuf};
use std::time::Instant;

use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::scrollable::Viewport;
use iced::widget::{
    Space, button, column, container, mouse_area, rich_text, row, scrollable, span, stack, text,
    text_input,
};
use iced::{
    Alignment, Background, Border, Element, Length, Settings, Size, Subscription, Task, Theme,
    event, window,
};
use verdigris_application::FileSystem as _;
use verdigris_application::VersionControl as _;
use verdigris_application::{
    Close, Command, Highlighted, LineChange, LineCol, LineEnding, MAX_FILES, SearchHit, Workspace,
    copy_text, cut, execute, highlight_window, quick_diff, replace_in_document, replace_in_file,
    search, workspace_files,
};
use verdigris_application::{
    Commit, CompletionItem, Diagnostic, DiffLine, DiffLineKind, LanguageClient as _, LanguageEvent,
    RepoStatus, Revision, Severity, SignatureHelp, TextEdit, apply_text_edits, commit_staged,
    problem_counts, problems, rank_completions, triggers_completion, unified_diff,
    word_before_cursor,
};
use verdigris_fs::LocalFs;
use verdigris_git::GitCli;
use verdigris_lsp::LspClient;
use verdigris_syntax::TreeSitter;

use editor::{LINE_HEIGHT, SCROLL_ID};
use explorer::Explorer;
use palette::{Palette, Target};
use theme::{glyph, icon};

/// Window icon: docs/brand/verdigris-icon.svg rendered to raw 64x64 RGBA
/// (`rsvg-convert -w 64 -h 64 … | magick png:- -depth 8 rgba:icon-64.rgba`),
/// so no image decoder is linked.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
const CODICON_TTF: &[u8] = include_bytes!("../assets/codicon.ttf");

const TITLE_HEIGHT: f32 = 35.0;
const ACTIVITY_WIDTH: f32 = 48.0;
const SIDEBAR_WIDTH: f32 = 260.0;
const PANEL_HEIGHT: f32 = 180.0;
const SEARCH_INPUT_ID: &str = "search-input";
const SAVE_AS_INPUT_ID: &str = "save-as-input";
const RENAME_INPUT_ID: &str = "rename-input";
const MAX_SEARCH_HITS: usize = 2_000;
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
}

impl Config {
    fn parse() -> Result<Self, String> {
        let mut config = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--measure") => config.measure = true,
                Some("--screenshot") => {
                    config.screenshot = Some(args.next().ok_or("--screenshot needs a path")?.into())
                }
                Some(flag @ ("--bench-scroll" | "--bench-type")) => {
                    config.bench_type = flag == "--bench-type";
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    File,
    Edit,
    View,
    Go,
    Help,
}

const MENUS: [(Menu, &str); 5] = [
    (Menu::File, "File"),
    (Menu::Edit, "Edit"),
    (Menu::View, "View"),
    (Menu::Go, "Go"),
    (Menu::Help, "Help"),
];

/// Sidebar views reachable from the activity bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Explorer,
    Search,
    SourceControl,
}

/// Everything a menu item, palette command or shortcut can do; all go through `perform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    NewFile,
    Save,
    SaveAs,
    CloseTab,
    NextTab,
    PrevTab,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    SelectLine,
    ToggleSidebar,
    TogglePanel,
    ShowExplorer,
    ShowSearch,
    ShowSourceControl,
    QuickOpen,
    CommandPalette,
    GoToDefinition,
    FormatDocument,
    RenameSymbol,
    About,
}

/// (label, keys, action); keys are shown after the platform's primary modifier
/// unless they start with "Ctrl" or "F".
fn menu_items(menu: Menu) -> &'static [(&'static str, &'static str, Action)] {
    match menu {
        Menu::File => &[
            ("New File", "N", Action::NewFile),
            ("Save", "S", Action::Save),
            ("Save As...", "Shift+S", Action::SaveAs),
            ("Close Editor", "W", Action::CloseTab),
        ],
        Menu::Edit => &[
            ("Undo", "Z", Action::Undo),
            ("Redo", "Shift+Z", Action::Redo),
            ("Cut", "X", Action::Cut),
            ("Copy", "C", Action::Copy),
            ("Paste", "V", Action::Paste),
            ("Select All", "A", Action::SelectAll),
            ("Select Line", "L", Action::SelectLine),
            ("Format Document", "Shift+Alt+F", Action::FormatDocument),
        ],
        Menu::View => &[
            ("Command Palette...", "Shift+P", Action::CommandPalette),
            ("Explorer", "Shift+E", Action::ShowExplorer),
            ("Search", "Shift+F", Action::ShowSearch),
            ("Source Control", "Shift+G", Action::ShowSourceControl),
            ("Toggle Primary Side Bar", "B", Action::ToggleSidebar),
            ("Toggle Panel", "J", Action::TogglePanel),
        ],
        Menu::Go => &[
            ("Go to File...", "P", Action::QuickOpen),
            ("Go to Definition", "F12", Action::GoToDefinition),
            ("Rename Symbol", "F2", Action::RenameSymbol),
            ("Next Editor", "Ctrl+Tab", Action::NextTab),
            ("Previous Editor", "Ctrl+Shift+Tab", Action::PrevTab),
        ],
        Menu::Help => &[("About", "", Action::About)],
    }
}

fn shortcut_label(keys: &str) -> String {
    match keys {
        "" => String::new(),
        k if k.starts_with("Ctrl") || k.contains("Alt") || k.starts_with('F') && k.len() <= 3 => {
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
        .collect()
}

/// Workbench shortcuts, checked before editing keys.
fn shortcut_action(key: &Key, m: Modifiers) -> Option<Action> {
    match key {
        Key::Named(Named::Tab) if m.control() => Some(if m.shift() {
            Action::PrevTab
        } else {
            Action::NextTab
        }),
        Key::Named(Named::F1) => Some(Action::CommandPalette),
        Key::Named(Named::F12) => Some(Action::GoToDefinition),
        Key::Named(Named::F2) => Some(Action::RenameSymbol),
        // VS Code's Format Document on Windows and macOS (Linux's Ctrl+Shift+I is below).
        Key::Character(c)
            if m.alt() && m.shift() && !m.command() && c.eq_ignore_ascii_case("f") =>
        {
            Some(Action::FormatDocument)
        }
        Key::Character(c) if m.command() && !m.alt() => {
            match (c.to_lowercase().as_str(), m.shift()) {
                ("n", false) => Some(Action::NewFile),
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
                ("i", true) => Some(Action::FormatDocument),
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

struct App {
    workspace: Workspace,
    explorer: Explorer,
    view: View,
    sidebar: bool,
    panel: bool,
    menu: Option<Menu>,
    palette: Option<Palette>,
    /// Workspace files for Quick Open, loaded once in the background.
    // LIMIT: never refreshed while running (no watcher); reopen the folder to pick up new files.
    files: Option<Vec<PathBuf>>,
    search_query: String,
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
    panel_tab: PanelTab,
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
    /// Quick diff per file, valid for one (document version, `git_gen`).
    diffs: std::cell::RefCell<std::collections::HashMap<PathBuf, QuickDiff>>,
    replace_text: String,
    /// Replace All was clicked once; the next click replaces (it rewrites files).
    replace_armed: bool,
    /// Save As prompt: the path being typed, and whether overwriting was confirmed.
    save_as: Option<(String, bool)>,
    search_hits: Vec<SearchHit>,
    search_status: String,
    /// Bumped per query so slower, stale searches are dropped.
    search_generation: u64,
    output: Vec<String>,
    /// Transient status-bar text (last action's result).
    message: String,
    /// Tab whose unsaved changes the user was warned about; closing it again discards them.
    pending_discard: Option<usize>,
    /// Scroll offset and height of the visible text, for virtualization.
    // LIMIT: one scroll position shared by all tabs (reset on switch); keep one per tab.
    top: f32,
    height: f32,
    /// Measured monospace cell width, for mapping clicks to columns.
    char_width: f32,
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
}

#[derive(Debug, Clone)]
enum Message {
    Key(keyboard::Event),
    /// Escape, seen even when a text input captured it.
    Escape,
    Scrolled(Viewport),
    /// Left press in the text area (position in its coordinates); see `click_area`.
    EditorPress(iced::Point, Modifiers),
    EditorDrag(iced::Point),
    EditorDoubleClick(iced::Point),
    ReplaceInput(String),
    ReplaceAll,
    SaveAsInput(String),
    SaveAsSubmit,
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
    EditorHover(iced::Point),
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
    ActivateTab(usize),
    CloseTab(usize),
    OpenMenu(Menu),
    CloseMenu,
    ShowView(View),
    SearchInput(String),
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
            panel: false,
            menu: None,
            palette: None,
            files: None,
            search_query: String::new(),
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
            panel_tab: PanelTab::Problems,
            completion: None,
            completion_wanted: false,
            hover: None,
            signature: None,
            signature_wanted: false,
            rename: None,
            format_request: None,
            diffs: Default::default(),
            replace_text: String::new(),
            replace_armed: false,
            save_as: None,
            search_hits: Vec::new(),
            search_status: String::new(),
            search_generation: 0,
            output: Vec::new(),
            message: String::new(),
            pending_discard: None,
            top: 0.0,
            height: 1200.0,
            char_width: editor::measure_char_width(),
            highlighter: TreeSitter::default(),
            highlights: Default::default(),
            started,
            config,
            first_frame_seen: false,
            shot_requested: false,
            bench: Vec::new(),
        };
        if let Some(file) = file {
            // LIMIT: opens on the UI thread before the first frame; move to a Task with a loading state.
            if let Err(e) = app.workspace.open(&LocalFs, &file) {
                app.log(e.to_string());
            }
        }
        let git = app.refresh_git();
        (app, git)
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
        let timeline = self.sync_timeline();
        let original = self.sync_original();
        let language = self.sync_language();
        self.sync_completion();
        self.sync_signature();
        // Frames stop once the window is idle, so a pending shot is checked after every update.
        let shot = self.screenshot().unwrap_or_else(Task::none);
        Task::batch([task, timeline, original, language, shot])
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame(at) => self.on_frame(at),
            Message::Redraw => Task::none(),
            Message::ShotSaved(result) => {
                println!("{result}");
                iced::exit()
            }
            Message::Scrolled(viewport) => {
                self.hover = None;
                self.top = viewport.absolute_offset().y;
                self.height = viewport.bounds().height;
                Task::none()
            }
            Message::EditorPress(point, modifiers) => {
                self.completion = None;
                self.hover = None;
                self.signature = None;
                self.rename = None;
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let pos = editor::offset_at(tab.doc(), point, self.char_width);
                // VS Code: Alt+Click adds a cursor (Option on macOS), Shift+Click extends.
                let cmd = if modifiers.alt() {
                    Command::AddCursor(pos)
                } else if modifiers.shift() {
                    Command::SelectTo(pos)
                } else {
                    Command::SetCursor(pos)
                };
                self.run(cmd)
            }
            Message::EditorDrag(point) => {
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let pos = editor::offset_at(tab.doc(), point, self.char_width);
                self.run(Command::SelectTo(pos))
            }
            Message::Escape => {
                if self.completion.take().is_some()
                    || self.hover.take().is_some()
                    || self.signature.take().is_some()
                    || self.rename.take().is_some()
                {
                    return Task::none();
                }
                if self.save_as.take().is_none()
                    && self.palette.take().is_none()
                    && self.menu.take().is_none()
                {
                    self.diff = None;
                }
                Task::none()
            }
            Message::EditorDoubleClick(point) => {
                let Some(tab) = self.workspace.active() else {
                    return Task::none();
                };
                let pos = editor::offset_at(tab.doc(), point, self.char_width);
                self.run(Command::SelectWordAt(pos))
            }
            Message::ReplaceInput(text) => {
                self.replace_text = text;
                self.replace_armed = false;
                Task::none()
            }
            Message::ReplaceAll => self.replace_all(),
            Message::SaveAsInput(path) => {
                self.save_as = Some((path, false));
                Task::none()
            }
            Message::SaveAsSubmit => self.submit_save_as(),
            Message::GitRefresh => self.refresh_git(),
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
                Task::perform(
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
                Task::perform(load_diff(path, staged, open), Message::ChangesLoaded)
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
                Task::none()
            }
            Message::Lsp(server, event) => self.on_language_event(server, event),
            Message::CompletionPick(row) => {
                if let Some(c) = &mut self.completion {
                    c.selected = row;
                }
                self.accept_completion()
            }
            Message::EditorHover(point) => {
                self.request_hover(point);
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
                    return Task::none();
                }
                self.hover = None;
                if let Some(task) = self.completion_key(&key, modifiers) {
                    return task;
                }
                if let Some(action) = shortcut_action(&key, modifiers) {
                    return self.perform(action);
                }
                match editor::key_command(&key, modifiers, text.as_deref()) {
                    Some(Command::Type(typed)) => {
                        let task = self.run(Command::Type(typed.clone()));
                        self.after_typing(&typed);
                        task
                    }
                    Some(cmd) => self.run(cmd),
                    None => Task::none(),
                }
            }
            Message::Key(_) => Task::none(),
            Message::Paste(Some(text)) => self.run(Command::InsertText(text)),
            Message::Paste(None) => Task::none(),
            Message::Action(action) => self.perform(action),
            Message::OpenFile(path) => self.open(&path),
            Message::OpenAt(path, line, col) => {
                let opened = self.open(&path);
                let Some(tab) = self.workspace.active_mut() else {
                    return opened;
                };
                let pos = tab.doc().buffer().char_at(LineCol { line, col });
                let _ = execute(tab.doc_mut(), Command::SetCursor(pos));
                self.height = self.height.max(LINE_HEIGHT);
                let y = (line as f32 * LINE_HEIGHT - self.height / 3.0).max(0.0);
                self.top = y;
                Task::batch([
                    opened,
                    redraw_after(operation::scroll_to(
                        SCROLL_ID,
                        AbsoluteOffset {
                            x: None,
                            y: Some(y),
                        },
                    )),
                ])
            }
            Message::ToggleDir(dir) => {
                self.explorer.toggle(&dir);
                Task::none()
            }
            Message::ActivateTab(i) => {
                self.diff = None;
                self.workspace.activate(i);
                self.reset_scroll()
            }
            Message::CloseTab(i) => self.close_tab(i),
            Message::OpenMenu(menu) => {
                self.menu = if self.menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
                Task::none()
            }
            Message::CloseMenu => {
                self.menu = None;
                Task::none()
            }
            Message::ShowView(view) => self.show_view(view),
            Message::SearchInput(query) => self.start_search(query),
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
                Task::none()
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
                self.palette = None;
                Task::none()
            }
        }
    }

    fn perform(&mut self, action: Action) -> Task<Message> {
        self.menu = None;
        match action {
            Action::NewFile => {
                self.workspace.new_untitled();
                self.reset_scroll()
            }
            Action::Save => self.save(),
            Action::SaveAs => self.open_save_as(),
            Action::CloseTab => match self.workspace.active_index() {
                Some(i) => self.close_tab(i),
                None => Task::none(),
            },
            Action::NextTab | Action::PrevTab => {
                self.workspace.cycle(action == Action::NextTab);
                self.reset_scroll()
            }
            Action::Undo => self.run(Command::Undo),
            Action::Redo => self.run(Command::Redo),
            Action::SelectAll => self.run(Command::SelectAll),
            Action::SelectLine => self.run(Command::SelectLine),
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
            Action::TogglePanel => {
                self.panel = !self.panel;
                Task::none()
            }
            Action::ShowExplorer => self.show_view(View::Explorer),
            Action::ShowSearch => self.show_view(View::Search),
            Action::ShowSourceControl => self.show_view(View::SourceControl),
            Action::QuickOpen => self.open_palette(""),
            Action::CommandPalette => self.open_palette(">"),
            Action::GoToDefinition => {
                self.go_to_definition();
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
        Task::perform(
            async move { GitCli.status(&root).map_err(|e| e.to_string()) },
            Message::GitStatus,
        )
    }

    fn git_task(
        &self,
        op: impl FnOnce(PathBuf) -> std::io::Result<()> + Send + 'static,
    ) -> Task<Message> {
        let root = self.root();
        Task::perform(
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
        Task::perform(
            async move {
                let result = GitCli.history(&root, &file, 50).map_err(|e| e.to_string());
                (file, result)
            },
            |(file, result)| Message::TimelineLoaded(file, result),
        )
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
                match locations.into_iter().next() {
                    Some(l) => {
                        return self.update_inner(Message::OpenAt(l.path, l.pos.line, l.pos.col));
                    }
                    // rust-analyzer answers empty until the project is loaded.
                    None => self.log(format!("{server}: no definition found")),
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
            LanguageEvent::Edits(id, files) => self.apply_server_edits(id, files),
            LanguageEvent::Failed(id, why) => {
                let ours = self.format_request.as_ref().is_some_and(|f| f.0 == id)
                    || self.rename.as_ref().is_some_and(|r| r.request == Some(id));
                if ours {
                    self.format_request = None;
                    self.rename = None;
                    self.message = why.clone();
                    self.log(format!("{server}: {why}"));
                }
            }
            LanguageEvent::Log(line) => self.log(format!("{server}: {line}")),
            LanguageEvent::Exited(why) => {
                self.lsp.remove(server);
                self.lsp_failed.insert(server);
                self.lsp_synced.retain(|_, (s, _)| *s != server);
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
            if let Some((client, path, pos)) = self.active_client() {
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
        if tab.path() != Some(c.path.as_path()) || anchor != c.anchor {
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
            self.completion_wanted = true;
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
        let lines = doc.buffer().len_lines();
        let offset = editor::offset_at(doc, point, self.char_width);
        let word = doc.buffer().word_range_at(offset);
        // Below the last line or past a line's end is not over any word.
        let cell = editor::cell_origin(doc, word.end, self.char_width);
        if word.is_empty() || point.y >= lines as f32 * LINE_HEIGHT || point.x > cell.x {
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
        match self.active_client() {
            Some((client, path, _)) => {
                // LIMIT: always 4 spaces, like the status bar says; no per-file indentation yet.
                let request = client.format(&path, 4, true);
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
                        self.log(format!("Rename: {e}"));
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
                Err(e) => self.log(format!("Rename in {}: {e}", path.display())),
            }
        }
        if let Some(i) = back {
            self.workspace.activate(i);
        }
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        self.message = format!(
            "Renamed {} in {} (unsaved)",
            plural(count, "occurrence"),
            plural(changed, "file")
        );
        self.log(self.message.clone());
    }

    fn go_to_definition(&mut self) {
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
            Some(client) => self.definition_request = Some(client.definition(&path, pos)),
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
        Task::perform(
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
            View::Search => operation::focus(SEARCH_INPUT_ID),
            View::Explorer => Task::none(),
            View::SourceControl => self.refresh_git(),
        }
    }

    fn open_palette(&mut self, query: &str) -> Task<Message> {
        self.menu = None;
        self.palette = Some(Palette::new(query, self.files.clone()));
        let focus = operation::focus(palette::INPUT_ID);
        if self.files.is_some() {
            return focus;
        }
        let root = self.root();
        let load = Task::perform(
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
        let (generation, root) = (self.search_generation, self.root());
        Task::perform(
            async move { search(&LocalFs, &root, &query, MAX_SEARCH_HITS).map_err(|e| e.to_string()) },
            move |result| Message::SearchDone(generation, result),
        )
    }

    fn open(&mut self, path: &Path) -> Task<Message> {
        self.diff = None;
        if let Err(e) = self.workspace.open(&LocalFs, path) {
            self.log(e.to_string());
        }
        self.reset_scroll()
    }

    fn run(&mut self, cmd: Command) -> Task<Message> {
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

    fn close_tab(&mut self, index: usize) -> Task<Message> {
        let discard = self.pending_discard == Some(index);
        let title = self
            .workspace
            .tabs()
            .get(index)
            .map(|t| t.title())
            .unwrap_or_default();
        match self.workspace.close(index, discard) {
            Close::Closed => {
                self.pending_discard = None;
                self.message.clear();
                // Versions restart when a file is reopened, so a closed file's
                // cached colors could match a different text later: drop them.
                let tabs = self.workspace.tabs();
                self.highlights
                    .borrow_mut()
                    .retain(|path, _| tabs.iter().any(|t| t.path() == Some(path.as_path())));
                self.reset_scroll()
            }
            Close::Unsaved => {
                self.pending_discard = Some(index);
                self.log(format!(
                    "{title} has unsaved changes: save it, or close it again to discard them"
                ));
                Task::none()
            }
        }
    }

    // LIMIT: saves on the UI thread; move to a Task (ADR-0002).
    fn save(&mut self) -> Task<Message> {
        match self.workspace.save_active(&LocalFs) {
            Ok(Some(path)) => {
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
                        Some(tab) => replace_in_document(tab.doc_mut(), &query, &with)
                            .map_err(|e| e.to_string()),
                        None => Ok(0),
                    }
                }
                None => replace_in_file(&LocalFs, path, &query, &with).map_err(|e| e.to_string()),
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

    fn reset_scroll(&mut self) -> Task<Message> {
        self.top = 0.0;
        redraw_after(operation::scroll_to(
            SCROLL_ID,
            AbsoluteOffset {
                x: None,
                y: Some(0.0),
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
        let line = doc.buffer().line_col(last.head).line;
        match editor::scroll_target(line, self.top, self.height) {
            Some(y) => redraw_after(operation::scroll_to(
                SCROLL_ID,
                AbsoluteOffset {
                    x: None,
                    y: Some(y),
                },
            )),
            None => Task::none(),
        }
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
        if self.config.bench_type {
            // A doc change already triggers a redraw; only the edited line repaints.
            if let Some(tab) = self.workspace.active_mut() {
                let _ = execute(tab.doc_mut(), Command::Type("x".into()));
            }
            return Task::none();
        }
        redraw_after(operation::scroll_by(
            SCROLL_ID,
            AbsoluteOffset {
                x: 0.0,
                y: LINE_HEIGHT,
            },
        ))
    }

    fn view(&self) -> Element<'_, Message> {
        let mut middle = row![self.activity_bar()];
        if self.sidebar {
            middle = middle.push(self.sidebar_view());
        }
        middle = middle.push(
            column![self.tab_bar(), self.breadcrumbs(), self.editor_area()].width(Length::Fill),
        );

        let mut body = column![self.title_bar(), middle.height(Length::Fill)];
        if self.panel {
            body = body.push(self.panel_view());
        }
        // No background fill: the window's clear color is already the editor
        // background (see `theme::palette`), and on the CPU renderer every
        // stacked full-size fill is repainted under scrolled text each frame.
        let base = container(body.push(self.status_bar()));

        if let Some((path, _)) = &self.save_as {
            let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_press(Message::Escape);
            let prompt = text_input("Path to save to", path)
                .id(SAVE_AS_INPUT_ID)
                .on_input(Message::SaveAsInput)
                .on_submit(Message::SaveAsSubmit)
                .padding([4, 8])
                .size(13)
                .style(input_style);
            let card = container(
                column![
                    text("Save As (Enter to save, Esc to cancel)")
                        .size(12)
                        .color(theme::DESCRIPTION_FG),
                    prompt
                ]
                .spacing(6),
            )
            .padding(8)
            .width(600)
            .style(|_| container::Style {
                background: Some(Background::Color(theme::QUICK_INPUT_BG)),
                border: Border {
                    color: theme::WIDGET_BORDER,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            });
            let overlay = column![
                Space::new().height(TITLE_HEIGHT + 4.0),
                container(card).width(Length::Fill).center_x(Length::Fill)
            ];
            return stack![base, backdrop, overlay].into();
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
        let Some(menu) = self.menu else {
            return base.into();
        };
        let x = 8.0 + MENUS.iter().position(|(m, _)| *m == menu).unwrap_or(0) as f32 * 52.0;
        let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::CloseMenu);
        let dropdown = column![
            Space::new().height(TITLE_HEIGHT),
            row![Space::new().width(x), menu_dropdown(menu)]
        ];
        stack![base, backdrop, dropdown].into()
    }

    /// Menus left, command center in the middle, layout toggles right.
    fn title_bar(&self) -> Element<'_, Message> {
        let mut menus = row![Space::new().width(8)];
        for (menu, label) in MENUS {
            let open = self.menu == Some(menu);
            menus = menus.push(
                button(text(label).size(13))
                    .padding([4, 8])
                    .on_press(Message::OpenMenu(menu))
                    .style(move |_, status| title_button(open, status)),
            );
        }
        let folder = self
            .explorer
            .root()
            .file_name()
            .map_or_else(|| "Verdigris".into(), |n| n.to_string_lossy().into_owned());
        let center = button(
            row![
                icon(glyph::SEARCH, 14).color(theme::DESCRIPTION_FG),
                text(folder).size(12).color(theme::FG)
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
                    theme::LIST_HOVER
                } else {
                    theme::INPUT_BG
                },
            )),
            text_color: theme::FG,
            border: Border {
                color: theme::INPUT_BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });
        let toggles = row![
            icon_button(
                glyph::SIDEBAR,
                self.sidebar,
                Message::Action(Action::ToggleSidebar)
            ),
            icon_button(
                glyph::PANEL,
                self.panel,
                Message::Action(Action::TogglePanel)
            ),
            Space::new().width(8),
        ]
        .spacing(2);
        let bar = row![
            menus.width(Length::Fill).align_y(Alignment::Center),
            center,
            container(toggles)
                .width(Length::Fill)
                .align_x(Alignment::End),
        ]
        .align_y(Alignment::Center);
        container(bar)
            .height(TITLE_HEIGHT)
            .width(Length::Fill)
            .center_y(TITLE_HEIGHT)
            .style(|_| bottom_bordered(theme::CHROME))
            .into()
    }

    fn activity_bar(&self) -> Element<'_, Message> {
        let item = |glyph: char, view: View| {
            let active = self.sidebar && self.view == view;
            let indicator = container(Space::new().width(2).height(24)).style(move |_| {
                if active {
                    theme::filled(theme::ACCENT)
                } else {
                    container::Style::default()
                }
            });
            let glyph = icon(glyph, 24).color(if active {
                theme::ACTIVITY_FG
            } else {
                theme::ACTIVITY_INACTIVE_FG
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
                text_color: theme::FG,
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
                .color(iced::Color::WHITE),
            )
            .padding([1, 5])
            .style(|_| container::Style {
                background: Some(Background::Color(theme::ACCENT)),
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
        container(column![
            item(glyph::FILES, View::Explorer),
            item(glyph::SEARCH, View::Search),
            scm
        ])
        .width(ACTIVITY_WIDTH)
        .height(Length::Fill)
        .style(|_| right_bordered(theme::CHROME))
        .into()
    }

    fn sidebar_view(&self) -> Element<'_, Message> {
        let (title, body): (&str, Element<'_, Message>) = match self.view {
            View::Explorer => (
                "EXPLORER",
                column![
                    self.explorer.view(
                        self.workspace.active().and_then(|t| t.path()),
                        self.repo.as_ref(),
                        Message::ToggleDir,
                        Message::OpenFile,
                    ),
                    self.timeline_view(),
                ]
                .into(),
            ),
            View::Search => ("SEARCH", self.search_view()),
            View::SourceControl => ("SOURCE CONTROL", self.scm_view()),
        };
        let header = container(text(title).size(11).color(theme::FG)).padding([10, 20]);
        container(column![header, body])
            .width(SIDEBAR_WIDTH)
            .height(Length::Fill)
            .style(|_| right_bordered(theme::CHROME))
            .into()
    }

    /// Source Control view: commit box, then staged and unstaged changes.
    fn scm_view(&self) -> Element<'_, Message> {
        let Some(repo) = &self.repo else {
            return container(
                text("The folder currently open doesn't have a git repository (or git isn't installed).")
                    .size(13)
                    .color(theme::DESCRIPTION_FG),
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
                    iced::Color::from_rgb8(0x02, 0x6e, 0xc1) // button.hoverBackground
                } else {
                    theme::ACCENT
                },
            )),
            text_color: iced::Color::WHITE,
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
                (glyph::REMOVE, Message::Unstage(paths))
            } else {
                (glyph::ADD, Message::Stage(paths))
            };
            let header = row![
                text(format!("{title}  {}", rows.len()))
                    .size(12)
                    .color(theme::FG)
                    .width(Length::Fill),
                icon_button(glyph, false, all)
            ]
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
                            .color(theme::DESCRIPTION_FG)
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
                list = list.push(
                    row![
                        button(label)
                            .width(Length::Fill)
                            .padding([2, 4])
                            .on_press(Message::OpenChanges(path.to_path_buf(), staged))
                            .style(|_, status| theme::flat(false, status, theme::FG)),
                        icon_button(
                            glyph::GO_TO_FILE,
                            false,
                            Message::OpenFile(path.to_path_buf())
                        ),
                        icon_button(glyph, false, toggle),
                    ]
                    .padding([0, 12])
                    .align_y(Alignment::Center),
                );
            }
            list
        };
        let mut body = column![
            row![
                container(message).width(Length::Fill),
                icon_button(glyph::REFRESH, false, Message::GitRefresh)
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
    fn timeline_view(&self) -> Element<'_, Message> {
        let header = container(text("TIMELINE").size(11).color(theme::FG)).padding([6, 20]);
        let mut list = column![];
        match (&self.timeline_for, self.repo.is_some()) {
            (_, false) => {}
            (None, true) => {
                list = list.push(
                    container(
                        text("No file selected")
                            .size(12)
                            .color(theme::DESCRIPTION_FG),
                    )
                    .padding([2, 20]),
                )
            }
            (Some(_), true) if self.timeline.is_empty() => {
                list = list.push(
                    container(
                        text("No commits for this file")
                            .size(12)
                            .color(theme::DESCRIPTION_FG),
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
                                .color(theme::FG)
                                .wrapping(text::Wrapping::None)
                        )
                        .width(Length::Fill)
                        .clip(true),
                        text(c.when.clone())
                            .size(12)
                            .color(theme::DESCRIPTION_FG)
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
                            .style(|_, status| theme::flat(false, status, theme::FG)),
                    );
                }
            }
        }
        container(column![header, scrollable(list).height(Length::Fill)])
            .width(Length::Fill)
            .height(200)
            .style(|_| top_bordered(theme::CHROME))
            .into()
    }

    fn search_view(&self) -> Element<'_, Message> {
        let input = text_input("Search", &self.search_query)
            .id(SEARCH_INPUT_ID)
            .on_input(Message::SearchInput)
            .padding([4, 6])
            .size(13)
            .style(input_style);
        let replace = text_input("Replace", &self.replace_text)
            .on_input(Message::ReplaceInput)
            .on_submit(Message::ReplaceAll)
            .padding([4, 6])
            .size(13)
            .style(input_style);
        let replace_all = button(icon(glyph::REPLACE_ALL, 16).color(if self.replace_armed {
            theme::ACCENT
        } else {
            theme::FG
        }))
        .padding([3, 5])
        .on_press_maybe((!self.search_hits.is_empty()).then_some(Message::ReplaceAll))
        .style(|_, status| theme::flat(false, status, theme::FG));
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
                            icon(glyph::CHEVRON_DOWN, 14).color(theme::FG),
                            text(name).size(13).color(theme::FG),
                            text(dir)
                                .size(12)
                                .color(theme::DESCRIPTION_FG)
                                .width(Length::Fill),
                            container(text(count.to_string()).size(11).color(theme::FG))
                                .padding([0, 6])
                                .style(|_| container::Style {
                                    background: Some(Background::Color(theme::INPUT_BG)),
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
                text(part(0..a)).size(13).color(theme::FG),
                container(text(part(a..b)).size(13).color(theme::FG))
                    .style(|_| theme::filled(theme::FIND_MATCH)),
                text(part(b..chars.len())).size(13).color(theme::FG),
            ];
            results = results.push(
                button(line)
                    .width(Length::Fill)
                    .padding([1, 0])
                    .on_press(Message::OpenAt(hit.path.clone(), hit.line, hit.col))
                    .style(|_, status| theme::flat(false, status, theme::FG)),
            );
        }
        column![
            container(
                column![
                    input,
                    row![replace, replace_all]
                        .spacing(4)
                        .align_y(Alignment::Center)
                ]
                .spacing(4)
            )
            .padding([0, 12]),
            container(
                text(self.search_status.clone())
                    .size(12)
                    .color(theme::DESCRIPTION_FG)
            )
            .padding([6, 14]),
            scrollable(results).height(Length::Fill),
        ]
        .into()
    }

    fn tab_bar(&self) -> Element<'_, Message> {
        let mut tabs = row![];
        for (i, tab) in self.workspace.tabs().iter().enumerate() {
            let active = self.workspace.active_index() == Some(i);
            // VS Code shows a dot instead of the close button on unsaved tabs.
            let close_glyph = if tab.is_dirty() {
                glyph::DIRTY
            } else {
                glyph::CLOSE
            };
            let close = button(icon(close_glyph, 14).color(if active {
                theme::TAB_ACTIVE_FG
            } else {
                theme::TAB_INACTIVE_FG
            }))
            .padding([1, 2])
            .on_press(Message::CloseTab(i))
            .style(|_, status| theme::flat(false, status, theme::FG));
            let label = row![
                text(tab.title()).size(13).color(if active {
                    theme::TAB_ACTIVE_FG
                } else {
                    theme::TAB_INACTIVE_FG
                }),
                close
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            // tab.activeBorderTop: a 1px accent line over the active tab only (iced
            // borders wrap all four sides, so it is drawn as its own strip).
            let top = container(Space::new().width(Length::Fill).height(1)).style(move |_| {
                if active {
                    theme::filled(theme::ACCENT)
                } else {
                    container::Style::default()
                }
            });
            let body = container(label).padding([6, 12]);
            let cell = container(column![top, body].width(Length::Shrink)).style(move |_| {
                theme::filled(if active {
                    theme::EDITOR_BG
                } else {
                    theme::CHROME
                })
            });
            tabs = tabs.push(mouse_area(cell).on_press(Message::ActivateTab(i)));
        }
        container(
            scrollable(tabs).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(2).scroller_width(2),
            )),
        )
        .width(Length::Fill)
        .style(|_| theme::filled(theme::CHROME))
        .into()
    }

    /// Path of the active file under the workspace root, VS Code's breadcrumbs.
    fn breadcrumbs(&self) -> Element<'_, Message> {
        let Some(path) = self.workspace.active().and_then(|t| t.path()) else {
            return Space::new().height(0).into();
        };
        let rel = path.strip_prefix(self.explorer.root()).unwrap_or(path);
        let mut crumbs = row![].spacing(2).align_y(Alignment::Center);
        for (i, part) in rel.iter().enumerate() {
            if i > 0 {
                crumbs = crumbs.push(icon(glyph::CHEVRON_RIGHT, 12).color(theme::DESCRIPTION_FG));
            }
            crumbs = crumbs.push(
                text(part.to_string_lossy().into_owned())
                    .size(12)
                    .color(theme::DESCRIPTION_FG),
            );
        }
        container(crumbs)
            .padding([2, 16])
            .width(Length::Fill)
            .style(|_| theme::filled(theme::EDITOR_BG))
            .into()
    }

    /// Colors for the tab's visible lines, recomputed only when its text changed
    /// or the view scrolled past the highlighted window.
    fn spans_for(&self, tab: &verdigris_application::Tab) -> Option<std::rc::Rc<Highlighted>> {
        let path = tab.path()?;
        let version = tab.doc().version();
        let lines = tab.doc().buffer().len_lines();
        let first = ((self.top / LINE_HEIGHT).floor().max(0.0) as usize).min(lines);
        let visible = first..(first + (self.height / LINE_HEIGHT).ceil() as usize + 2).min(lines);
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

    fn editor_area(&self) -> Element<'_, Message> {
        if let Some(diff) = &self.diff {
            return diff_view(diff);
        }
        match self.workspace.active() {
            Some(tab) => {
                let editor = self.editor_view(tab);
                let popups = self.popups(tab);
                if popups.is_empty() {
                    editor
                } else {
                    stack(std::iter::once(editor).chain(popups)).into()
                }
            }
            None => self.empty_editor(),
        }
    }

    /// The completion list under the cursor, or the hover card above the word.
    // LIMIT: not clamped to the editor's right edge; long rows are clipped there.
    /// Cards over the text: completions and the rename box under their word,
    /// signature help and hover above.
    fn popups(&self, tab: &verdigris_application::Tab) -> Vec<Element<'_, Message>> {
        let doc = tab.doc();
        let place = |offset: usize, card, height, above| {
            let cell = editor::cell_origin(doc, offset, self.char_width);
            place_card(cell.x, cell.y - self.top, self.height, card, height, above)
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
        layers
    }

    fn editor_view<'a>(&'a self, tab: &'a verdigris_application::Tab) -> Element<'a, Message> {
        editor::view(
            tab.doc(),
            editor::Marks {
                spans: self.spans_for(tab).as_deref(),
                changes: &self.changes_for(tab),
                diagnostics: tab
                    .path()
                    .and_then(|p| self.diagnostics.get(p))
                    .map_or(&[], Vec::as_slice),
            },
            self.char_width,
            self.top,
            self.height,
            editor::Events {
                scroll: Message::Scrolled,
                press: Message::EditorPress,
                drag: Message::EditorDrag,
                double: Message::EditorDoubleClick,
                hover: Message::EditorHover,
                unhover: Message::EditorUnhover,
            },
        )
    }

    fn empty_editor(&self) -> Element<'_, Message> {
        let hint = |label: &'static str, keys: String| {
            row![
                text(label)
                    .size(13)
                    .color(theme::DESCRIPTION_FG)
                    .width(170)
                    .align_x(Alignment::End),
                text(keys).size(13).color(theme::FG),
            ]
            .spacing(16)
        };
        container(
            column![
                hint("Show All Commands", format!("{PRIMARY}Shift+P")),
                hint("Go to File", format!("{PRIMARY}P")),
                hint("Find in Files", format!("{PRIMARY}Shift+F")),
                hint("Toggle Side Bar", format!("{PRIMARY}B")),
                hint("New File", format!("{PRIMARY}N")),
            ]
            .spacing(10),
        )
        .center(Length::Fill)
        .style(|_| theme::filled(theme::EDITOR_BG))
        .into()
    }

    fn panel_view(&self) -> Element<'_, Message> {
        let (errors, warnings) = problem_counts(&self.diagnostics);
        let tab = |label: String, underline: f32, tab: PanelTab| {
            let on = self.panel_tab == tab;
            let mut title = column![text(label).size(11).color(if on {
                theme::FG
            } else {
                theme::DESCRIPTION_FG
            })]
            .spacing(4);
            if on {
                title = title.push(
                    container(Space::new().width(underline).height(1))
                        .style(|_| theme::filled(theme::ACCENT)),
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
            Space::new().width(Length::Fill),
            icon_button(glyph::CLOSE, false, Message::Action(Action::TogglePanel))
        ]
        .spacing(20)
        .align_y(Alignment::Start);
        let body: Element<'_, Message> = match self.panel_tab {
            PanelTab::Output => scrollable(column(
                self.output
                    .iter()
                    .map(|l| editor::mono(l.clone()).color(theme::FG).into()),
            ))
            .anchor_bottom()
            .height(Length::Fill)
            .width(Length::Fill)
            .into(),
            PanelTab::Problems => scrollable(self.problems_view())
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
        };
        container(column![header, body].spacing(6))
            .padding([6, 16])
            .height(PANEL_HEIGHT)
            .width(Length::Fill)
            .style(|_| top_bordered(theme::CHROME))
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
            return text(note).size(12).color(theme::DESCRIPTION_FG).into();
        }
        let root = self.explorer.root();
        let mut rows = column![];
        for (path, d) in list.into_iter().take(500) {
            let (glyph, color) = match d.severity {
                Severity::Error => (glyph::ERROR, theme::ERROR),
                Severity::Warning => (glyph::WARNING, theme::WARNING),
                Severity::Information | Severity::Hint => (glyph::INFO, theme::INFO),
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
                    .color(theme::FG)
                    .wrapping(text::Wrapping::None),
                text(place)
                    .size(12)
                    .color(theme::DESCRIPTION_FG)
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
                    .style(|_, status| theme::flat(false, status, theme::FG)),
            );
        }
        rows.into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let item = |s: String| text(s).size(12).color(theme::FG);
        // Branch, like VS Code's status bar; clicking opens Source Control.
        let branch: Element<'_, Message> = match &self.repo {
            Some(repo) => button(
                row![
                    icon(glyph::BRANCH, 14).color(theme::FG),
                    item(repo.branch.clone().unwrap_or_else(|| "(detached)".into()))
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([0, 4])
            .on_press(Message::Action(Action::ShowSourceControl))
            .style(|_, status| theme::flat(false, status, theme::FG))
            .into(),
            None => Space::new().width(0).into(),
        };
        let (errors, warnings) = problem_counts(&self.diagnostics);
        let problems = button(
            row![
                icon(glyph::ERROR, 14).color(theme::FG),
                item(errors.to_string()),
                icon(glyph::WARNING, 14).color(theme::FG),
                item(warnings.to_string()),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 4])
        .on_press(Message::ShowPanel(PanelTab::Problems))
        .style(|_, status| theme::flat(false, status, theme::FG));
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
            right = right
                .push(item(position))
                .push(item("Spaces: 4".into()))
                .push(item("UTF-8".into()))
                .push(item(eol.into()))
                .push(item(language(tab.path()).into()));
        }
        container(
            row![
                branch,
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
        .style(|_| top_bordered(theme::CHROME))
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
        let mut subs = vec![keys, escape];
        if wants_frames {
            subs.push(window::frames().map(Message::Frame));
        }
        Subscription::batch(subs)
    }
}

/// VS Code input box: dark field, blue border when focused.
fn input_style(_: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(theme::INPUT_BG),
        border: Border {
            color: if matches!(status, text_input::Status::Focused { .. }) {
                theme::ACCENT
            } else {
                theme::INPUT_BORDER
            },
            width: 1.0,
            radius: 2.0.into(),
        },
        icon: theme::FG,
        placeholder: theme::DESCRIPTION_FG,
        value: theme::FG,
        selection: theme::SELECTION,
    }
}

fn menu_dropdown(menu: Menu) -> Element<'static, Message> {
    let mut items = column![];
    for &(label, keys, action) in menu_items(menu) {
        items = items.push(
            button(row![
                text(label).size(13).width(Length::Fill),
                text(shortcut_label(keys))
                    .size(12)
                    .color(theme::DESCRIPTION_FG)
            ])
            .width(280)
            .padding([5, 14])
            .on_press(Message::Action(action))
            .style(|_, s| theme::flat(false, s, theme::FG)),
        );
    }
    container(items)
        .padding(4)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::MENU_BG)),
            border: Border {
                color: theme::WIDGET_BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into()
}

/// Gutter markers with the (document version, `git_gen`) they were computed for.
type QuickDiff = (u64, u64, std::rc::Rc<Vec<LineChange>>);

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

/// Put a card under the line whose top is `top` (in the editor's viewport of
/// `view` height), or above it when asked and there is room, or when it
/// doesn't fit below.
fn place_card(
    x: f32,
    top: f32,
    view: f32,
    card: Element<'_, Message>,
    height: f32,
    above: bool,
) -> Element<'_, Message> {
    let x = Space::new().width(x.max(0.0));
    let fits_below = top + LINE_HEIGHT + height <= view || top < height;
    if above && top >= height.min(120.0) || !fits_below {
        // Bottom-aligned in the space above the line, so it sits right on it.
        let space = container(card).height(top.max(0.0)).align_y(Alignment::End);
        column![row![x, space]].into()
    } else {
        column![
            Space::new().height((top + LINE_HEIGHT).max(0.0)),
            row![x, card]
        ]
        .into()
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
        span(label[..a].to_string()).color(theme::FG),
        span(label[a..b].to_string())
            .color(theme::LIST_HIGHLIGHT)
            .font(iced::Font {
                weight: iced::font::Weight::Bold,
                ..iced::Font::MONOSPACE
            }),
        span(label[b..].to_string()).color(theme::FG),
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
                .color(theme::DESCRIPTION_FG),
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
        background: Some(Background::Color(theme::WIDGET_BG)),
        border: Border {
            color: theme::WIDGET_EDGE,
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
                    .color(theme::FG)
                    .wrapping(text::Wrapping::None)
            )
            .clip(true),
            Space::new().width(Length::Fill),
            container(
                text(item.detail.clone().unwrap_or_default())
                    .size(12)
                    .color(theme::DESCRIPTION_FG)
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
                .style(move |_, status| theme::flat(selected, status, theme::FG)),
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
                    .style(|_| theme::filled(theme::WIDGET_EDGE)),
            );
            continue;
        }
        lines = lines.push(if code {
            editor::mono(line.replace('\t', "    ")).color(theme::FG)
        } else {
            text(line.to_string()).size(13).color(theme::FG)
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
}

#[derive(Debug, Clone)]
struct DiffView {
    path: PathBuf,
    staged: bool,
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
        staged,
        hunks,
        error,
    }
}

/// VS Code's inline diff: removed lines on red, added on green, both line numbers.
// LIMIT: no syntax colors or word-level highlights inside changed lines.
fn diff_view(diff: &DiffView) -> Element<'_, Message> {
    let name = diff
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let side = if diff.staged { "Index" } else { "Working Tree" };
    let header = row![
        icon(glyph::DIFF, 14),
        text(format!("{name} ({side})")).size(13).color(theme::FG),
        Space::new().width(Length::Fill),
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
                .color(theme::DESCRIPTION_FG),
            )
            .padding([4, 0]),
        );
        for line in hunk.iter().take(DIFF_MAX_ROWS - built) {
            let (sign, background) = match line.kind {
                DiffLineKind::Context => (' ', None),
                DiffLineKind::Removed => ('-', Some(theme::DIFF_REMOVED)),
                DiffLineKind::Added => ('+', Some(theme::DIFF_INSERTED)),
            };
            rows = rows.push(
                container(row![
                    editor::mono(format!("{} {}  ", number(line.old), number(line.new)))
                        .color(theme::LINE_NUMBER),
                    editor::mono(format!("{sign} {}", line.text.replace('\t', "    ")))
                        .color(theme::FG),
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
        rows =
            rows.push(container(text(note).size(12).color(theme::DESCRIPTION_FG)).padding([8, 0]));
    }
    column![
        container(header).padding([4, 16]).width(Length::Fill),
        scrollable(container(rows).padding([0, 16]))
            .height(Length::Fill)
            .width(Length::Fill),
    ]
    .into()
}

fn icon_button(glyph: char, on: bool, message: Message) -> Element<'static, Message> {
    button(icon(glyph, 16).color(if on { theme::FG } else { theme::DESCRIPTION_FG }))
        .padding([3, 5])
        .on_press(message)
        .style(|_, status| theme::flat(false, status, theme::FG))
        .into()
}

fn title_button(open: bool, status: button::Status) -> button::Style {
    let hot = open || matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: hot.then_some(Background::Color(theme::LIST_HOVER)),
        text_color: theme::FG,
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
    theme::bordered(background, theme::BORDER)
}

fn right_bordered(background: iced::Color) -> container::Style {
    theme::bordered(background, theme::BORDER)
}

fn top_bordered(background: iced::Color) -> container::Style {
    theme::bordered(background, theme::BORDER)
}

/// iced 0.14 applies widget operations (like scrolling) without requesting a
/// redraw, so the new position would only show on the next event. A message
/// afterwards forces the redraw.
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
    // Benchmarks run fullscreen: Wayland compositors stop frame callbacks for
    // windows hidden behind others, which would stall the frame loop.
    let window = window::Settings {
        size: Size::new(1280.0, 800.0),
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
    .theme(Theme::custom("Verdigris Dark Modern", theme::palette()))
    .window(window)
    .run()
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
}
