#![cfg_attr(windows, windows_subsystem = "windows")] // no console window behind the editor
//! Verdigris desktop editor (ADR-0001): iced with the CPU renderer (tiny-skia), so
//! no GPU driver is ever loaded. Edits go through `verdigris_application` only.
//!
//! `verdigris [--measure] [--screenshot OUT.ppm] [--bench-scroll N | --bench-type N] [file-or-folder]`
//! - a folder becomes the Explorer root; a file opens in a tab with its folder as root
//! - `--measure`: print `first-frame-ms <n>` to stdout
//! - `--screenshot`: save this window's first frame as PPM, then exit
//! - `--bench-scroll N` / `--bench-type N`: fullscreen; each frame scrolls one line
//!   (full repaint) or types one char (small repaint); prints frame times, then exits

mod editor;
mod explorer;

use std::path::{Path, PathBuf};
use std::time::Instant;

use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::scrollable::Viewport;
use iced::widget::{Space, button, column, container, mouse_area, row, scrollable, stack, text};
use iced::{Border, Color, Element, Length, Settings, Size, Subscription, Task, Theme, window};
use verdigris_application::{
    Close, Command, LineCol, LineEnding, Workspace, copy_text, cut, execute,
};
use verdigris_fs::LocalFs;

use editor::{LINE_HEIGHT, SCROLL_ID, filled};
use explorer::Explorer;

/// Window icon: docs/brand/verdigris-icon.svg rendered to raw 64x64 RGBA
/// (`rsvg-convert -w 64 -h 64 … | magick png:- -depth 8 rgba:icon-64.rgba`),
/// so no image decoder is linked.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");

// Brand palette (docs/brand/README.md).
const NIGHT: Color = Color::from_rgb8(0x0f, 0x17, 0x2a);
const CHROME: Color = Color::from_rgb8(0x0b, 0x11, 0x20);
const BORDER: Color = Color::from_rgb8(0x1e, 0x29, 0x3b);
const TEXT: Color = Color::from_rgb8(0xcb, 0xd5, 0xe1);
const MUTED: Color = Color::from_rgb8(0x94, 0xa3, 0xb8);
const ACCENT: Color = Color::from_rgb8(0x2d, 0xd4, 0xbf);
const STATUS_BG: Color = Color::from_rgb8(0x0d, 0x94, 0x88);
const HOVER: Color = Color::from_rgb8(0x1e, 0x29, 0x3b);

const MENU_HEIGHT: f32 = 28.0;
const MENU_WIDTH: f32 = 56.0;
const SIDEBAR_WIDTH: f32 = 240.0;
const PANEL_HEIGHT: f32 = 160.0;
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
    Help,
}

const MENUS: [(Menu, &str); 4] = [
    (Menu::File, "File"),
    (Menu::Edit, "Edit"),
    (Menu::View, "View"),
    (Menu::Help, "Help"),
];

/// Everything a menu item or a workbench shortcut can do; both go through `perform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    NewFile,
    Save,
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
    About,
}

fn menu_items(menu: Menu) -> &'static [(&'static str, &'static str, Action)] {
    match menu {
        Menu::File => &[
            ("New File", "N", Action::NewFile),
            ("Save", "S", Action::Save),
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
        ],
        Menu::View => &[
            ("Toggle Sidebar", "B", Action::ToggleSidebar),
            ("Toggle Panel", "J", Action::TogglePanel),
            ("Next Editor", "Ctrl+Tab", Action::NextTab),
            ("Previous Editor", "Ctrl+Shift+Tab", Action::PrevTab),
        ],
        Menu::Help => &[("About Verdigris", "", Action::About)],
    }
}

/// Workbench shortcuts, checked before editing keys.
fn shortcut_action(key: &Key, m: Modifiers) -> Option<Action> {
    match key {
        Key::Named(Named::Tab) if m.control() => Some(if m.shift() {
            Action::PrevTab
        } else {
            Action::NextTab
        }),
        Key::Character(c) if m.command() && !m.alt() && !m.shift() => match c.as_str() {
            "n" => Some(Action::NewFile),
            "s" => Some(Action::Save),
            "w" => Some(Action::CloseTab),
            "b" => Some(Action::ToggleSidebar),
            "j" => Some(Action::TogglePanel),
            "c" => Some(Action::Copy),
            "x" => Some(Action::Cut),
            "v" => Some(Action::Paste),
            _ => None,
        },
        _ => None,
    }
}

struct App {
    workspace: Workspace,
    explorer: Explorer,
    sidebar: bool,
    panel: bool,
    menu: Option<Menu>,
    output: Vec<String>,
    /// Transient status-bar text (last action's result).
    message: String,
    /// Tab whose unsaved changes the user was warned about; closing it again discards them.
    pending_discard: Option<usize>,
    /// Scroll offset and height of the visible text, for virtualization.
    // LIMIT: one scroll position shared by all tabs (reset on switch); keep one per tab.
    top: f32,
    height: f32,
    started: Instant,
    config: Config,
    first_frame_seen: bool,
    shot_requested: bool,
    bench: Vec<Instant>,
}

#[derive(Debug, Clone)]
enum Message {
    Key(keyboard::Event),
    Scrolled(Viewport),
    Frame(Instant),
    ShotSaved(String),
    /// No-op whose only effect is a redraw (see `redraw_after`).
    Redraw,
    /// Clipboard contents for a paste (`None`: empty or not text).
    Paste(Option<String>),
    Action(Action),
    OpenFile(PathBuf),
    ToggleDir(PathBuf),
    ActivateTab(usize),
    CloseTab(usize),
    OpenMenu(Menu),
    CloseMenu,
}

impl App {
    fn boot(config: Config, started: Instant) -> Self {
        // `is_dir` stats the path; the presentation layer is the composition root here.
        let (root, file) = match &config.path {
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
            sidebar: true,
            panel: false,
            menu: None,
            output: Vec::new(),
            message: String::new(),
            pending_discard: None,
            top: 0.0,
            height: 1200.0,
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
        app
    }

    fn log(&mut self, line: String) {
        self.message = line.clone();
        self.output.push(line);
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame(at) => self.on_frame(at),
            Message::Redraw => Task::none(),
            Message::ShotSaved(result) => {
                println!("{result}");
                iced::exit()
            }
            Message::Scrolled(viewport) => {
                self.top = viewport.absolute_offset().y;
                self.height = viewport.bounds().height;
                Task::none()
            }
            Message::Key(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) => {
                if self.menu.is_some() && key == Key::Named(Named::Escape) {
                    self.menu = None;
                    return Task::none();
                }
                if let Some(action) = shortcut_action(&key, modifiers) {
                    return self.perform(action);
                }
                match editor::key_command(&key, modifiers, text.as_deref()) {
                    Some(cmd) => self.run(cmd),
                    None => Task::none(),
                }
            }
            Message::Key(_) => Task::none(),
            Message::Paste(Some(text)) => self.run(Command::InsertText(text)),
            Message::Paste(None) => Task::none(),
            Message::Action(action) => self.perform(action),
            Message::OpenFile(path) => {
                if let Err(e) = self.workspace.open(&LocalFs, &path) {
                    self.log(e.to_string());
                }
                self.reset_scroll()
            }
            Message::ToggleDir(dir) => {
                self.explorer.toggle(&dir);
                Task::none()
            }
            Message::ActivateTab(i) => {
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
        }
    }

    fn perform(&mut self, action: Action) -> Task<Message> {
        self.menu = None;
        match action {
            Action::NewFile => {
                self.workspace.new_untitled();
                self.reset_scroll()
            }
            Action::Save => {
                self.save();
                Task::none()
            }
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
            Action::About => {
                self.log(format!(
                    "Verdigris {}: fast to open, light to keep open. MIT OR Apache-2.0. https://github.com/koropati/verdigris",
                    env!("CARGO_PKG_VERSION")
                ));
                self.panel = true;
                Task::none()
            }
        }
    }

    fn run(&mut self, cmd: Command) -> Task<Message> {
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
    fn save(&mut self) {
        match self.workspace.save_active(&LocalFs) {
            Ok(Some(path)) => self.log(format!("Saved {}", path.display())),
            Ok(None) if self.workspace.active().is_some() => {
                self.log("Untitled files can't be saved yet: Save As needs a file dialog".into())
            }
            Ok(None) => {}
            Err(e) => self.log(e.to_string()),
        }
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

    fn on_frame(&mut self, at: Instant) -> Task<Message> {
        if !self.first_frame_seen {
            self.first_frame_seen = true;
            if self.config.measure {
                println!("first-frame-ms {}", self.started.elapsed().as_millis());
            }
        }
        if let Some(path) = self
            .config
            .screenshot
            .clone()
            .filter(|_| !self.shot_requested)
        {
            self.shot_requested = true;
            return window::latest()
                .and_then(window::screenshot)
                .map(move |shot| Message::ShotSaved(write_ppm(&path, &shot)));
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
        let active_path = self.workspace.active().and_then(|t| t.path());
        let mut middle = row![];
        if self.sidebar {
            let explorer = self
                .explorer
                .view(active_path, Message::ToggleDir, Message::OpenFile);
            middle = middle.push(
                container(explorer)
                    .width(SIDEBAR_WIDTH)
                    .height(Length::Fill)
                    .style(|_| bordered(CHROME, BORDER)),
            );
        }
        middle = middle.push(column![self.tab_bar(), self.editor_area()].width(Length::Fill));

        let mut body = column![self.menu_bar(), middle.height(Length::Fill)];
        if self.panel {
            body = body.push(self.output_panel());
        }
        let base = container(body.push(self.status_bar())).style(|_| filled(NIGHT));

        let Some(menu) = self.menu else {
            return base.into();
        };
        let x = MENUS.iter().position(|(m, _)| *m == menu).unwrap_or(0) as f32 * MENU_WIDTH;
        let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::CloseMenu);
        let dropdown = column![
            Space::new().height(MENU_HEIGHT),
            row![Space::new().width(x), menu_dropdown(menu)]
        ];
        stack![base, backdrop, dropdown].into()
    }

    fn menu_bar(&self) -> Element<'_, Message> {
        let mut bar = row![];
        for (menu, label) in MENUS {
            let open = self.menu == Some(menu);
            bar = bar.push(
                button(text(label).size(13))
                    .width(MENU_WIDTH)
                    .height(MENU_HEIGHT)
                    .padding([5, 10])
                    .on_press(Message::OpenMenu(menu))
                    .style(move |_, status| flat_button(open, status)),
            );
        }
        container(bar)
            .width(Length::Fill)
            .style(|_| bordered(CHROME, BORDER))
            .into()
    }

    fn tab_bar(&self) -> Element<'_, Message> {
        let mut tabs = row![];
        for (i, tab) in self.workspace.tabs().iter().enumerate() {
            let active = self.workspace.active_index() == Some(i);
            let title = if tab.is_dirty() {
                format!("● {}", tab.title())
            } else {
                tab.title()
            };
            let close = button(text("×").size(14))
                .padding([0, 6])
                .on_press(Message::CloseTab(i))
                .style(|_, s| flat_button(false, s));
            let label = row![
                text(title)
                    .size(13)
                    .color(if active { TEXT } else { MUTED }),
                close
            ]
            .spacing(6);
            let cell = container(label).padding([6, 12]).style(move |_| {
                let mut style = filled(if active { NIGHT } else { CHROME });
                style.border = Border {
                    color: if active { ACCENT } else { BORDER },
                    width: if active { 1.0 } else { 0.0 },
                    radius: 0.0.into(),
                };
                style
            });
            tabs = tabs.push(mouse_area(cell).on_press(Message::ActivateTab(i)));
        }
        container(
            scrollable(tabs).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(2).scroller_width(2),
            )),
        )
        .width(Length::Fill)
        .style(|_| filled(CHROME))
        .into()
    }

    fn editor_area(&self) -> Element<'_, Message> {
        match self.workspace.active() {
            Some(tab) => editor::view(tab.doc(), self.top, self.height, Message::Scrolled),
            None => container(
                column![
                    text("No open editors").size(18).color(TEXT),
                    text(format!(
                        "Open a file from the Explorer ({PRIMARY}B), or create one with {PRIMARY}N."
                    ))
                    .size(13)
                    .color(MUTED),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center),
            )
            .center(Length::Fill)
            .into(),
        }
    }

    fn output_panel(&self) -> Element<'_, Message> {
        let lines = column(
            self.output
                .iter()
                .map(|l| editor::mono(l.clone()).color(TEXT).into()),
        );
        container(
            column![
                text("OUTPUT").size(11).color(MUTED),
                scrollable(lines)
                    .anchor_bottom()
                    .height(Length::Fill)
                    .width(Length::Fill),
            ]
            .spacing(4),
        )
        .padding([6, 12])
        .height(PANEL_HEIGHT)
        .width(Length::Fill)
        .style(|_| bordered(CHROME, BORDER))
        .into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let left = match self.workspace.active() {
            Some(tab) => tab
                .path()
                .map_or_else(|| tab.title(), |p| p.display().to_string()),
            None => self.explorer.root().display().to_string(),
        };
        let mut right = String::new();
        if let Some(doc) = self.workspace.active().map(|t| t.doc()) {
            let sels = doc.selections().as_slice();
            let LineCol { line, col } = sels.last().map_or(LineCol { line: 0, col: 0 }, |s| {
                doc.buffer().line_col(s.head)
            });
            let eol = match doc.line_ending() {
                LineEnding::Lf => "LF",
                LineEnding::CrLf => "CRLF",
            };
            let cursors = if sels.len() > 1 {
                format!("{} cursors   ", sels.len())
            } else {
                String::new()
            };
            right = format!("{cursors}Ln {}, Col {}   {eol}   UTF-8", line + 1, col + 1);
        }
        container(
            row![
                text(left).size(12).color(NIGHT),
                text(self.message.clone())
                    .size(12)
                    .color(NIGHT)
                    .width(Length::Fill)
                    .align_x(iced::Alignment::Center),
                text(right).size(12).color(NIGHT),
            ]
            .spacing(16),
        )
        .padding([3, 10])
        .width(Length::Fill)
        .style(|_| filled(STATUS_BG))
        .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = keyboard::listen().map(Message::Key);
        let wants_frames = (self.config.measure && !self.first_frame_seen)
            || (self.config.screenshot.is_some() && !self.shot_requested)
            || (self.config.bench_frames > 0);
        if wants_frames {
            Subscription::batch([keys, window::frames().map(Message::Frame)])
        } else {
            keys
        }
    }
}

fn menu_dropdown(menu: Menu) -> Element<'static, Message> {
    let mut items = column![];
    for &(label, key, action) in menu_items(menu) {
        let shortcut = match key {
            "" => String::new(),
            k if k.starts_with("Ctrl") => k.to_string(),
            k => format!("{PRIMARY}{k}"),
        };
        items = items.push(
            button(row![
                text(label).size(13).width(Length::Fill),
                text(shortcut).size(12).color(MUTED)
            ])
            .width(260)
            .padding([5, 12])
            .on_press(Message::Action(action))
            .style(|_, s| flat_button(false, s)),
        );
    }
    container(items)
        .padding(4)
        .style(|_| bordered(CHROME, BORDER))
        .into()
}

fn flat_button(open: bool, status: button::Status) -> button::Style {
    let hot = open || matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: hot.then_some(iced::Background::Color(HOVER)),
        text_color: TEXT,
        ..Default::default()
    }
}

fn bordered(background: Color, border: Color) -> container::Style {
    let mut style = filled(background);
    style.border = Border {
        color: border,
        width: 1.0,
        radius: 0.0.into(),
    };
    style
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
        size: Size::new(1200.0, 780.0),
        fullscreen: config.bench_frames > 0,
        icon: window::icon::from_rgba(ICON_RGBA.to_vec(), 64, 64).ok(),
        ..Default::default()
    };
    iced::application(
        move || App::boot(config.clone(), started),
        App::update,
        App::view,
    )
    .title("Verdigris")
    // Wayland app_id / X11 WM_CLASS: lets desktops match the window to
    // verdigris.desktop (icon, taskbar grouping). iced leaves it unset otherwise.
    .settings(Settings {
        id: Some("verdigris".into()),
        ..Settings::default()
    })
    .subscription(App::subscription)
    .theme(Theme::Dark)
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
            shortcut_action(&ch("w"), Modifiers::COMMAND),
            Some(Action::CloseTab)
        );
        // Shift/Alt variants are not these shortcuts (Ctrl+Shift+Z is redo, handled by the editor).
        assert_eq!(
            shortcut_action(&ch("s"), Modifiers::COMMAND | Modifiers::SHIFT),
            None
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
        assert_eq!(shortcut_action(&tab, Modifiers::empty()), None);
    }

    #[test]
    fn every_menu_item_shortcut_matches_the_keyboard() {
        // A menu that advertises "Ctrl+B" must really do that on Ctrl+B.
        for (menu, _) in MENUS {
            for &(label, key, action) in menu_items(menu) {
                if key.len() == 1 {
                    let by_key = shortcut_action(
                        &Key::Character(key.to_lowercase().into()),
                        Modifiers::COMMAND,
                    )
                    .or_else(|| {
                        editor::key_command(
                            &Key::Character(key.to_lowercase().into()),
                            Modifiers::COMMAND,
                            None,
                        )
                        .and_then(|cmd| match cmd {
                            Command::Undo => Some(Action::Undo),
                            Command::SelectAll => Some(Action::SelectAll),
                            Command::SelectLine => Some(Action::SelectLine),
                            _ => None,
                        })
                    });
                    assert_eq!(by_key, Some(action), "{label}: {key}");
                }
            }
        }
    }
}
