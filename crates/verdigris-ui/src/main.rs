#![cfg_attr(windows, windows_subsystem = "windows")] // no console window behind the editor
//! Verdigris desktop editor (ADR-0001): iced with the CPU renderer (tiny-skia), so
//! no GPU driver is ever loaded. Edits go through `verdigris_application` only.
//!
//! `verdigris [--measure] [--screenshot OUT.ppm] [--bench-scroll FRAMES] [file]`
//! - `--measure`: print `first-frame-ms <n>` to stdout
//! - `--screenshot`: save this window's first frame as PPM, then exit
//! - `--bench-scroll N` / `--bench-type N`: fullscreen window; each frame scrolls one line
//!   (full repaint) or types one char (small repaint); prints frame times, then exits

use std::path::PathBuf;
use std::time::Instant;

use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::scrollable::Viewport;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Background, Color, Element, Font, Length, Size, Subscription, Task, Theme, window};
use verdigris_application::{
    Command, Document, LineCol, LineEnding, Motion, copy_text, cut, execute, open, save,
};
use verdigris_fs::LocalFs;

/// Window icon: docs/brand/verdigris-icon.svg rendered to raw 64x64 RGBA
/// (`rsvg-convert -w 64 -h 64 … | magick png:- -depth 8 rgba:icon-64.rgba`),
/// so no image decoder is linked.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
const LINE_HEIGHT: f32 = 20.0;
const FONT_SIZE: f32 = 14.0;
const SCROLL_ID: &str = "editor";
const FG: Color = Color::from_rgb8(0xd4, 0xd4, 0xd4);
const DIM: Color = Color::from_rgb8(0x85, 0x85, 0x85);
const SELECTION: Color = Color::from_rgb8(0x26, 0x4f, 0x78);
const CARET: Color = Color::from_rgb8(0xae, 0xaf, 0xad);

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

struct Editor {
    doc: Document,
    path: Option<PathBuf>,
    /// Scroll offset and height of the visible area, for virtualization.
    top: f32,
    height: f32,
    message: String,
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
    /// No-op whose only effect is a redraw (see `scroll`).
    Redraw,
    /// Clipboard contents for a paste (`None`: empty or not text).
    Paste(Option<String>),
}

impl Editor {
    fn boot(config: Config, started: Instant) -> Self {
        let path = config.path.clone();
        // LIMIT: opens on the UI thread before the first frame; move to a Task with a loading state.
        let (doc, message) = match &path {
            Some(p) => match open(&LocalFs, p) {
                Ok(doc) => (doc, String::new()),
                Err(e) => (Document::new(""), e.to_string()),
            },
            None => (Document::new(""), String::new()),
        };
        Self {
            doc,
            path,
            top: 0.0,
            height: 1200.0,
            message,
            started,
            config,
            first_frame_seen: false,
            shot_requested: false,
            bench: Vec::new(),
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame(at) => {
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
                if self.config.bench_frames > 0 {
                    self.bench.push(at);
                    if self.bench.len() > self.config.bench_frames {
                        println!("{}", frame_stats(&self.bench));
                        return iced::exit();
                    }
                    if self.config.bench_type {
                        // A doc change already triggers a redraw; only the edited line repaints.
                        let _ = execute(&mut self.doc, Command::Type("x".into()));
                        return Task::none();
                    }
                    return redraw_after(operation::scroll_by(
                        SCROLL_ID,
                        AbsoluteOffset {
                            x: 0.0,
                            y: LINE_HEIGHT,
                        },
                    ));
                }
                Task::none()
            }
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
                if let Some(task) = self.clipboard_key(&key, modifiers) {
                    return task;
                }
                let Some(cmd) = self.command_for(&key, modifiers, text.as_deref()) else {
                    return Task::none();
                };
                self.run(cmd)
            }
            Message::Key(_) => Task::none(),
            Message::Paste(Some(text)) => self.run(Command::InsertText(text)),
            Message::Paste(None) => Task::none(),
        }
    }

    fn run(&mut self, cmd: Command) -> Task<Message> {
        match execute(&mut self.doc, cmd) {
            Ok(()) => self.message.clear(),
            Err(e) => self.message = e.to_string(),
        }
        self.scroll_to_cursor()
    }

    /// Cmd/Ctrl+C, X, V. Clipboard access is asynchronous in iced, so these
    /// return tasks instead of commands.
    fn clipboard_key(&mut self, key: &Key, m: keyboard::Modifiers) -> Option<Task<Message>> {
        let Key::Character(c) = key else { return None };
        if !m.command() || m.shift() || m.alt() {
            return None;
        }
        Some(match c.as_str() {
            "c" => iced::clipboard::write(copy_text(&self.doc)),
            "x" => match cut(&mut self.doc) {
                Ok(text) => Task::batch([iced::clipboard::write(text), self.scroll_to_cursor()]),
                Err(e) => {
                    self.message = e.to_string();
                    Task::none()
                }
            },
            "v" => iced::clipboard::read().map(Message::Paste),
            _ => return None,
        })
    }

    fn command_for(
        &mut self,
        key: &Key,
        m: keyboard::Modifiers,
        text: Option<&str>,
    ) -> Option<Command> {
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
                Named::Tab => Some(Command::Type("    ".into())),
                Named::Space if !primary => Some(Command::Type(" ".into())),
                _ => None,
            },
            Key::Character(c) if primary => match c.as_str() {
                "z" if m.shift() => Some(Command::Redo),
                "z" => Some(Command::Undo),
                "y" => Some(Command::Redo),
                "a" => Some(Command::SelectAll),
                "l" => Some(Command::SelectLine),
                "s" => {
                    self.save();
                    None
                }
                _ => None,
            },
            // LIMIT: committed text only, no IME preedit (CJK input); wire iced input methods.
            _ if !m.control() => text
                .filter(|t| !t.chars().any(char::is_control))
                .map(|t| Command::Type(t.into())),
            _ => None,
        }
    }

    /// Keep the last cursor visible, scrolling as little as possible.
    fn scroll_to_cursor(&self) -> Task<Message> {
        let Some(last) = self.doc.selections().as_slice().last() else {
            return Task::none();
        };
        let y = self.doc.buffer().line_col(last.head).line as f32 * LINE_HEIGHT;
        let target = if y < self.top {
            y
        } else if y + LINE_HEIGHT > self.top + self.height {
            y + LINE_HEIGHT - self.height
        } else {
            return Task::none();
        };
        redraw_after(operation::scroll_to(
            SCROLL_ID,
            AbsoluteOffset {
                x: None,
                y: Some(target),
            },
        ))
    }

    // LIMIT: saves on the UI thread; move to a Task (ADR-0002).
    fn save(&mut self) {
        self.message = match &self.path {
            Some(path) => match save(&LocalFs, path, &self.doc) {
                Ok(()) => format!("saved {}", path.display()),
                Err(e) => e.to_string(),
            },
            None => "no file to save to (start with `verdigris <file>`)".into(),
        };
    }

    fn status(&self) -> String {
        let sels = self.doc.selections().as_slice();
        let LineCol { line, col } = sels
            .last()
            .map(|s| self.doc.buffer().line_col(s.head))
            .unwrap_or(LineCol { line: 0, col: 0 });
        let eol = match self.doc.line_ending() {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        };
        let name = self
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "untitled".into());
        let cursors = if sels.len() > 1 {
            format!("  {} cursors", sels.len())
        } else {
            String::new()
        };
        format!(
            "Ln {}, Col {}{cursors}   {eol}   {name}   {}",
            line + 1,
            col + 1,
            self.message
        )
    }

    fn view(&self) -> Element<'_, Message> {
        let lines = self.doc.buffer().len_lines();
        // Only the visible lines exist as widgets; spacers stand in for the rest.
        let first = ((self.top / LINE_HEIGHT).floor() as usize).min(lines);
        let last = (first + (self.height / LINE_HEIGHT).ceil() as usize + 2).min(lines);
        let gutter = lines.to_string().len();
        let body = column![
            Space::new().height(first as f32 * LINE_HEIGHT),
            column((first..last).map(|line| {
                row![
                    mono(format!("{:>gutter$} ", line + 1)).color(DIM),
                    render_line(&self.doc, line)
                ]
                .into()
            })),
            Space::new().height((lines - last) as f32 * LINE_HEIGHT),
        ];
        column![
            scrollable(body)
                .id(SCROLL_ID)
                .on_scroll(Message::Scrolled)
                .height(Length::Fill)
                .width(Length::Fill),
            container(text(self.status()).size(13).color(Color::WHITE))
                .padding([2, 8])
                .width(Length::Fill)
                .style(|_| filled(Color::from_rgb8(0x00, 0x7a, 0xcc))),
        ]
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

/// iced 0.14 applies widget operations (like scrolling) without requesting a
/// redraw, so the new position would only show on the next event. A message
/// afterwards forces the redraw.
fn redraw_after(scroll: Task<Message>) -> Task<Message> {
    scroll.chain(Task::done(Message::Redraw))
}

fn mono<'a>(s: String) -> iced::widget::Text<'a> {
    text(s)
        .font(Font::MONOSPACE)
        .size(FONT_SIZE)
        .line_height(LineHeight::Absolute(LINE_HEIGHT.into()))
        .wrapping(Wrapping::None)
}

fn filled(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        ..Default::default()
    }
}

/// One visual line: text split at selection edges, carets between segments.
fn render_line(doc: &Document, line: usize) -> Element<'_, Message> {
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

    let mut parts: Vec<Element<'_, Message>> = Vec::new();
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

/// Binary PPM (P6): trivially viewable/convertible without an image crate.
fn write_ppm(path: &std::path::Path, shot: &window::Screenshot) -> String {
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
        size: Size::new(1000.0, 700.0),
        fullscreen: config.bench_frames > 0,
        icon: window::icon::from_rgba(ICON_RGBA.to_vec(), 64, 64).ok(),
        ..Default::default()
    };
    iced::application(
        move || Editor::boot(config.clone(), started),
        Editor::update,
        Editor::view,
    )
    .title("Verdigris")
    .subscription(Editor::subscription)
    .theme(Theme::Dark)
    .window(window)
    .run()
}
