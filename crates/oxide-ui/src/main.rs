//! Oxide desktop editor. Fase 2 spike (ADR-0001): one file, virtualized lines,
//! multi-cursor editing, undo/redo and save, all through `oxide_application`.
//!
//! `oxide [--measure] [file]`; `--measure` prints `first-frame-ms <n>` to stdout.

use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Rgba, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
    uniform_list,
};
use gpui_platform::application;
use oxide_application::{Command, Document, LineCol, LineEnding, Motion, execute, open, save};
use oxide_fs::LocalFs;

const LINE_HEIGHT: f32 = 20.0;
const BG: u32 = 0x1e1e1e;
const FG: u32 = 0xd4d4d4;
const DIM: u32 = 0x858585;
const SELECTION: u32 = 0x264f78;
const CARET: u32 = 0xaeafad;

/// Monospace family shipped with the OS. Linux has no guaranteed one and gpui's
/// Linux text system matches family names exactly (no generic `monospace`), so
/// take the first common one that is installed.
// LIMIT: hard-coded preference list; becomes a user setting with fallbacks later.
fn mono_font(cx: &App) -> SharedString {
    if cfg!(target_os = "macos") {
        return "Menlo".into();
    }
    if cfg!(windows) {
        return "Consolas".into();
    }
    const LINUX: [&str; 6] = [
        "DejaVu Sans Mono",
        "Noto Sans Mono",
        "Liberation Mono",
        "Ubuntu Mono",
        "Source Code Pro",
        "Adwaita Mono",
    ];
    let installed = cx.text_system().all_font_names();
    LINUX
        .into_iter()
        .find(|f| installed.iter().any(|i| i == f))
        .unwrap_or(LINUX[0])
        .into()
}

struct Editor {
    doc: Document,
    path: Option<PathBuf>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    font: SharedString,
    message: String,
    started: Instant,
    measure: bool,
    first_frame_seen: bool,
    bench: Option<Bench>,
}

/// `--bench-scroll N` / `--bench-type N`: same loop as the iced spike, for ADR-0001.
struct Bench {
    frames: usize,
    typing: bool,
    line: usize,
    times: Vec<Instant>,
}

impl Editor {
    fn bench_step(&mut self, cx: &mut Context<Self>) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        bench.times.push(Instant::now());
        if bench.times.len() > bench.frames {
            println!("{}", frame_stats(&bench.times));
            cx.quit();
            return;
        }
        if bench.typing {
            let _ = execute(&mut self.doc, Command::Type("x".into()));
        } else {
            bench.line += 1;
            self.scroll
                .scroll_to_item_strict(bench.line, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let m = &key.modifiers;
        let primary = m.secondary(cx); // Cmd on macOS, Ctrl elsewhere
        // Word-wise movement/deletion: Option on macOS, Ctrl elsewhere.
        let word = if cfg!(target_os = "macos") {
            m.alt
        } else {
            m.control
        };
        let mv = |motion| {
            Some(Command::Move {
                motion,
                extend: m.shift,
            })
        };
        let cmd = match key.key.as_str() {
            "left" => mv(if word { Motion::WordLeft } else { Motion::Left }),
            "right" => mv(if word {
                Motion::WordRight
            } else {
                Motion::Right
            }),
            "up" => mv(Motion::Up),
            "down" => mv(Motion::Down),
            "home" => mv(if primary {
                Motion::DocStart
            } else {
                Motion::LineStart
            }),
            "end" => mv(if primary {
                Motion::DocEnd
            } else {
                Motion::LineEnd
            }),
            "backspace" => Some(if word {
                Command::DeleteWordBackward
            } else {
                Command::DeleteBackward
            }),
            "delete" => Some(if word {
                Command::DeleteWordForward
            } else {
                Command::DeleteForward
            }),
            "enter" => Some(Command::InsertNewline),
            "tab" => Some(Command::Type("    ".into())),
            "z" if primary && m.shift => Some(Command::Redo),
            "z" if primary => Some(Command::Undo),
            "y" if primary => Some(Command::Redo),
            "a" if primary => Some(Command::SelectAll),
            "l" if primary => Some(Command::SelectLine),
            "s" if primary => {
                self.save();
                None
            }
            // LIMIT: plain key_char input, no IME composition (CJK); implement gpui's
            // input handler before calling Fase 2 done.
            _ if !primary && !m.control => key.key_char.clone().map(Command::Type),
            _ => None,
        };
        let Some(cmd) = cmd else {
            cx.notify();
            return;
        };
        match execute(&mut self.doc, cmd) {
            Ok(()) => self.message.clear(),
            Err(e) => self.message = e.to_string(),
        }
        if let Some(last) = self.doc.selections().as_slice().last() {
            let line = self.doc.buffer().line_col(last.head).line;
            self.scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        cx.notify();
    }

    // LIMIT: saves on the UI thread; move to a background task (ADR-0002) once
    // gpui's executor is wired in. Fine for the spike's file sizes.
    fn save(&mut self) {
        self.message = match &self.path {
            Some(path) => match save(&LocalFs, path, &self.doc) {
                Ok(()) => format!("saved {}", path.display()),
                Err(e) => e.to_string(),
            },
            None => "no file to save to (start with `oxide <file>`)".into(),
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
}

/// One visual line: text split at selection edges, carets between segments.
fn render_line(doc: &Document, line: usize) -> impl IntoElement {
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

    let mut row = div()
        .flex()
        .flex_row()
        .h(px(LINE_HEIGHT))
        .whitespace_nowrap();
    for (i, &cut) in cuts.iter().enumerate() {
        if sels.iter().any(|s| s.head == start + cut) {
            row = row.child(div().w(px(2.)).h_full().bg(rgb(CARET)));
        }
        let Some(&next) = cuts.get(i + 1) else {
            continue;
        };
        let (a, b) = (start + cut, start + next);
        let selected = sels
            .iter()
            .any(|s| !s.is_empty() && s.start() <= a && b <= s.end());
        // LIMIT: tabs drawn as 4 spaces; carets stay right because cuts are char-based.
        let text: String = chars[cut..next]
            .iter()
            .collect::<String>()
            .replace('\t', "    ");
        let segment = div().child(text);
        row = row.child(if selected {
            segment.bg(rgb(SELECTION))
        } else {
            segment
        });
    }
    row
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame_seen {
            self.first_frame_seen = true;
            if self.measure {
                let started = self.started;
                window.on_next_frame(move |_, _| {
                    println!("first-frame-ms {}", started.elapsed().as_millis())
                });
            }
        }
        if self.bench.is_some() {
            let this = cx.entity();
            window.on_next_frame(move |_, cx| this.update(cx, |editor, cx| editor.bench_step(cx)));
        }
        let lines = self.doc.buffer().len_lines();
        let gutter = lines.to_string().len();
        let fg: Rgba = rgb(FG);
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(fg)
            .font_family(self.font.clone())
            .text_size(px(14.))
            .child(
                uniform_list(
                    "lines",
                    lines,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, _cx| {
                        range
                            .map(|line| {
                                div()
                                    .flex()
                                    .flex_row()
                                    .child(
                                        div()
                                            .w(px(12. + gutter as f32 * 9.))
                                            .text_color(rgb(DIM))
                                            .child(format!("{:>gutter$} ", line + 1)),
                                    )
                                    .child(render_line(&this.doc, line))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_grow(1.),
            )
            .child(
                div()
                    .h(px(22.))
                    .px_2()
                    .bg(rgb(0x007acc))
                    .text_color(rgb(0xffffff))
                    .child(self.status()),
            )
    }
}

/// Frame-to-frame intervals in ms (vsync caps the floor).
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

fn main() {
    let started = Instant::now();
    let mut measure = false;
    let mut path = None;
    let mut bench = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--measure") => measure = true,
            Some(flag @ ("--bench-scroll" | "--bench-type")) => {
                let Some(frames) = args
                    .next()
                    .and_then(|n| n.to_str()?.parse().ok())
                    .filter(|&n: &usize| n > 0)
                else {
                    eprintln!("{flag} needs a frame count > 0");
                    std::process::exit(2);
                };
                bench = Some(Bench {
                    frames,
                    typing: flag == "--bench-type",
                    line: 0,
                    times: Vec::new(),
                });
            }
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    // Benchmarks run fullscreen: Wayland compositors stop frame callbacks for
    // windows hidden behind others, which would stall the frame loop.
    let fullscreen = bench.is_some();
    // LIMIT: opens before the window, on the main thread; move to a background task
    // with a loading state so big files never delay the first frame.
    let (doc, message) = match &path {
        Some(p) => match open(&LocalFs, p) {
            Ok(doc) => (doc, String::new()),
            Err(e) => (Document::new(""), e.to_string()),
        },
        None => (Document::new(""), String::new()),
    };

    application().run(move |cx: &mut App| {
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1000.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(if fullscreen {
                WindowBounds::Fullscreen(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            let editor = cx.new(|cx| Editor {
                doc,
                path,
                focus: cx.focus_handle(),
                scroll: UniformListScrollHandle::new(),
                font: mono_font(cx),
                message,
                started,
                measure,
                first_frame_seen: false,
                bench,
            });
            let focus = editor.read(cx).focus.clone();
            window.focus(&focus, cx);
            editor
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
