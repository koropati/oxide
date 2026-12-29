//! The Claude Code panel (ADR-0010), laid out like Anthropic's VS Code
//! extension: the conversation (prompts, answers, tool calls with their
//! output, permission questions) over an input box with the permission mode,
//! model and file context.

use std::collections::HashSet;
use std::path::Path;

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Background, Border, Element, Length};
use verdigris_ai::claude_code::{Event, Mode, PermissionRequest, tool_summary};

use crate::theme::{self, glyph, icon};

pub const INPUT_ID: &str = "claude-input";

/// One row of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User {
        text: String,
        file: Option<String>,
    },
    Text(String),
    Tool {
        id: String,
        summary: String,
        output: Option<String>,
        is_error: bool,
    },
    /// "Done in 5.1s · $0.0069".
    Done(String),
    Error(String),
}

#[derive(Debug, Default)]
pub struct Panel {
    pub items: Vec<Item>,
    pub input: String,
    /// The session to continue when a process (re)starts.
    pub session_id: Option<String>,
    pub title: Option<String>,
    /// The model the CLI reported, and the one picked here (an alias).
    pub model: String,
    pub model_choice: Option<String>,
    pub mode: Mode,
    /// A turn is running.
    pub busy: bool,
    pub pending: Vec<PermissionRequest>,
    pub notice: Option<String>,
    /// Tool calls whose output is shown.
    pub expanded: HashSet<String>,
    /// The active file is not sent as context.
    pub without_file: bool,
    /// Show the CLI in a terminal instead.
    pub terminal: bool,
}

impl Panel {
    /// Applies what the CLI reported. `cwd` shortens paths in tool summaries.
    pub fn apply(&mut self, event: Event, cwd: &Path) {
        match event {
            Event::Init {
                session_id,
                model,
                mode,
            } => {
                if !session_id.is_empty() {
                    self.session_id = Some(session_id);
                }
                if !model.is_empty() {
                    self.model = model;
                }
                if let Some(mode) = mode {
                    self.mode = mode;
                }
            }
            Event::User(text) => {
                if self.title.is_none() {
                    self.title = Some(first_line(&text));
                }
                self.items.push(Item::User { text, file: None });
            }
            Event::Text(text) if !text.trim().is_empty() => self.items.push(Item::Text(text)),
            Event::Text(_) | Event::Thinking => {}
            Event::ToolUse { id, name, input } => self.items.push(Item::Tool {
                summary: tool_summary(&name, &input, cwd),
                id,
                output: None,
                is_error: false,
            }),
            Event::ToolResult {
                tool_use_id,
                output: out,
                is_error: err,
            } => {
                for item in self.items.iter_mut().rev() {
                    if let Item::Tool {
                        id,
                        output,
                        is_error,
                        ..
                    } = item
                        && *id == tool_use_id
                    {
                        *output = Some(out);
                        *is_error = err;
                        break;
                    }
                }
            }
            Event::Permission(request) => self.pending.push(request),
            Event::PermissionCancelled(id) => self.pending.retain(|p| p.request_id != id),
            Event::Done {
                is_error,
                text,
                cost_usd,
                duration_ms,
            } => {
                self.busy = false;
                self.pending.clear();
                if is_error && !text.trim().is_empty() {
                    self.items.push(Item::Error(text));
                }
                self.items.push(Item::Done(format!(
                    "{:.1}s · ${cost_usd:.4}",
                    duration_ms as f64 / 1000.0
                )));
            }
            Event::Exited(stderr) => {
                self.pending.clear();
                if self.busy {
                    self.busy = false;
                    let why = stderr.lines().last().unwrap_or("").trim().to_string();
                    self.items.push(Item::Error(if why.is_empty() {
                        "Claude Code stopped unexpectedly.".into()
                    } else {
                        format!("Claude Code stopped: {why}")
                    }));
                }
            }
        }
    }

    /// A prompt sent from here.
    pub fn sent(&mut self, text: String, file: Option<String>) {
        if self.title.is_none() {
            self.title = Some(first_line(&text));
        }
        self.items.push(Item::User { text, file });
        self.busy = true;
        self.notice = None;
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.pending.clear();
        self.session_id = None;
        self.title = None;
        self.busy = false;
        self.notice = None;
        self.expanded.clear();
    }

    /// What the model chip shows: the picked alias, or what the CLI runs.
    pub fn model_label(&self) -> String {
        match (&self.model_choice, self.model.as_str()) {
            (Some(choice), _) => capitalize(choice),
            (None, "") => "Default model".into(),
            (None, model) => pretty_model(model),
        }
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        out.push('…');
    }
    out
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// "claude-opus-5-5" -> "Opus 5.5", as the extension's model chip reads.
pub fn pretty_model(id: &str) -> String {
    let Some(rest) = id.strip_prefix("claude-") else {
        return id.to_string();
    };
    let mut parts = rest.split('-');
    let family = parts.next().map(capitalize).unwrap_or_default();
    let version: Vec<&str> = parts.take_while(|p| p.len() <= 2).collect();
    if version.is_empty() {
        family
    } else {
        format!("{family} {}", version.join("."))
    }
}

pub struct Events<M> {
    pub input: fn(String) -> M,
    pub send: M,
    pub stop: M,
    pub new_session: M,
    pub history: M,
    pub mode: M,
    pub model: M,
    pub toggle_file: M,
    pub toggle_terminal: M,
    pub toggle_tool: fn(String) -> M,
    /// (request id, allow, always)
    pub answer: fn(String, bool, bool) -> M,
}

fn chip<'a, M: Clone + 'a>(content: Element<'a, M>, on: M) -> Element<'a, M> {
    button(content)
        .padding([2, 6])
        .on_press(on)
        .style(|_, status| theme::flat(false, status, theme::colors().sidebar_fg))
        .into()
}

fn icon_button<'a, M: Clone + 'a>(glyph: char, on: M) -> Element<'a, M> {
    chip(icon(glyph, 16).color(theme::colors().sidebar_fg).into(), on)
}

/// `body` (the conversation) and the input row; `file` is the active file's name.
pub fn view<'a, M: Clone + 'a>(
    panel: &'a Panel,
    file: Option<String>,
    body: Option<Element<'a, M>>,
    on: Events<M>,
) -> Element<'a, M> {
    let c = theme::colors();
    let title = panel.title.clone().unwrap_or_else(|| "New session".into());
    let header = row![
        icon(glyph::CLAUDE, 14).color(c.sidebar_fg),
        // Clipped: a long title must not run under the buttons.
        container(
            text(title)
                .size(13)
                .color(c.sidebar_fg)
                .wrapping(text::Wrapping::None)
        )
        .width(Length::Fill)
        .clip(true),
        icon_button(glyph::TERMINAL, on.toggle_terminal.clone()),
        icon_button(glyph::HISTORY, on.history.clone()),
        icon_button(glyph::ADD, on.new_session.clone()),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .padding([4, 12]);

    let conversation = match body {
        Some(terminal) => terminal,
        None => conversation(panel, &on),
    };

    let mut input = text_input("Ask Claude Code (Enter to send)", &panel.input)
        .id(INPUT_ID)
        .on_input(on.input)
        .padding([8, 8])
        .size(13)
        .style(|_, _| text_input::Style {
            background: Background::Color(iced::Color::TRANSPARENT),
            border: Border::default(),
            icon: theme::colors().input_fg,
            placeholder: theme::colors().input_placeholder,
            value: theme::colors().input_fg,
            selection: theme::colors().selection,
        });
    if !panel.busy {
        input = input.on_submit(on.send.clone());
    }
    let mode_icon = match panel.mode {
        Mode::Default => glyph::SHIELD,
        Mode::AcceptEdits => glyph::EDIT,
        Mode::Plan => glyph::LIST,
    };
    let small = |s: String, color| text(s).size(11).color(color);
    let mut controls = row![
        chip(
            row![
                icon(mode_icon, 12).color(c.sidebar_fg),
                small(panel.mode.label().into(), c.sidebar_fg)
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            on.mode,
        ),
        chip(small(panel.model_label(), c.sidebar_fg).into(), on.model),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if let Some(file) = file {
        let on_ctx = !panel.without_file;
        let color = if on_ctx {
            c.sidebar_fg
        } else {
            c.description_fg
        };
        controls = controls.push(chip(
            row![
                icon(glyph::FILE, 12).color(color),
                small(
                    if on_ctx {
                        file
                    } else {
                        format!("{file} (off)")
                    },
                    color
                )
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            on.toggle_file,
        ));
    }
    let action = if panel.busy {
        icon_button(glyph::STOP_CIRCLE, on.stop)
    } else {
        icon_button(glyph::ARROW_UP, on.send)
    };
    controls = controls.push(Space::new().width(Length::Fill)).push(action);
    let input_card = container(column![input, controls].spacing(2))
        .padding([4, 6])
        .style(|_| container::Style {
            background: Some(Background::Color(theme::colors().input_bg)),
            border: Border {
                color: theme::colors().input_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });
    column![
        header,
        container(conversation).height(Length::Fill),
        container(input_card).padding([8, 12])
    ]
    .into()
}

fn conversation<'a, M: Clone + 'a>(panel: &'a Panel, on: &Events<M>) -> Element<'a, M> {
    let c = theme::colors();
    let mut list = column![].spacing(10).padding([4, 12]);
    if panel.items.is_empty() && !panel.busy {
        list = list.push(
            text(
                "Claude Code works in this folder: it reads files, edits them and runs \
                 commands, asking first as the mode below says. The active file goes along \
                 as context.",
            )
            .size(12)
            .color(c.description_fg),
        );
    }
    for item in &panel.items {
        list = list.push(match item {
            Item::User { text: t, file } => {
                let mut card = column![].spacing(4);
                if let Some(file) = file {
                    card = card.push(
                        row![
                            icon(glyph::FILE, 11).color(c.description_fg),
                            text(file.clone()).size(11).color(c.description_fg)
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    );
                }
                card = card.push(text(t.clone()).size(13).color(c.sidebar_fg));
                container(card)
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(|_| container::Style {
                        border: Border {
                            color: theme::colors().widget_edge,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            }
            Item::Text(t) => crate::chat_view::markdown(t),
            Item::Tool {
                id,
                summary,
                output,
                is_error,
            } => {
                let dot = match (output, is_error) {
                    (None, _) => c.description_fg,
                    (Some(_), false) => c.git_added,
                    (Some(_), true) => c.error,
                };
                let open = panel.expanded.contains(id);
                let mut tool = column![
                    button(
                        row![
                            icon(glyph::CIRCLE, 8).color(dot),
                            text(summary.clone())
                                .size(12)
                                .color(c.sidebar_fg)
                                .wrapping(text::Wrapping::None),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                    )
                    .padding([1, 0])
                    .on_press((on.toggle_tool)(id.clone()))
                    .style(|_, status| theme::flat(
                        false,
                        status,
                        theme::colors().sidebar_fg
                    ))
                ];
                if open && let Some(out) = output {
                    // LIMIT: long outputs show their first 40 lines.
                    let shown: String = out.lines().take(40).collect::<Vec<_>>().join("\n");
                    tool = tool.push(
                        container(
                            crate::editor::mono(if shown.is_empty() {
                                "(no output)".into()
                            } else {
                                shown
                            })
                            .size(11)
                            .color(c.description_fg)
                            .wrapping(text::Wrapping::WordOrGlyph),
                        )
                        .padding([4, 14]),
                    );
                }
                tool.into()
            }
            Item::Done(d) => container(text(d.clone()).size(11).color(c.description_fg))
                .width(Length::Fill)
                .align_x(Alignment::End)
                .into(),
            Item::Error(e) => text(e.clone()).size(12).color(c.error).into(),
        });
    }
    for ask in &panel.pending {
        let id = ask.request_id.clone();
        let mut buttons = row![answer_button(
            "Yes",
            (on.answer)(id.clone(), true, false),
            true
        ),]
        .spacing(6);
        if ask.suggestions.as_array().is_some_and(|s| !s.is_empty()) {
            buttons = buttons.push(answer_button(
                "Yes, don't ask again",
                (on.answer)(id.clone(), true, true),
                false,
            ));
        }
        buttons = buttons.push(answer_button("No", (on.answer)(id, false, false), false));
        list = list.push(
            container(
                column![
                    text(format!("Allow {}?", ask.tool))
                        .size(13)
                        .color(c.sidebar_fg),
                    text(ask.description.clone())
                        .size(12)
                        .color(c.description_fg),
                    buttons
                ]
                .spacing(6),
            )
            .padding(8)
            .width(Length::Fill)
            .style(|_| container::Style {
                border: Border {
                    color: theme::colors().accent,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }
    if panel.busy && panel.pending.is_empty() {
        list = list.push(text("Working…").size(12).color(c.description_fg));
    }
    if let Some(notice) = &panel.notice {
        list = list.push(text(notice.clone()).size(12).color(c.warning));
    }
    scrollable(list).anchor_bottom().height(Length::Fill).into()
}

fn answer_button<'a, M: Clone + 'a>(label: &'a str, on: M, primary: bool) -> Element<'a, M> {
    button(text(label).size(12))
        .padding([3, 10])
        .on_press(on)
        .style(move |_, status| {
            let c = theme::colors();
            let hover = matches!(status, button::Status::Hovered);
            button::Style {
                background: Some(Background::Color(match (primary, hover) {
                    (true, false) => c.button_bg,
                    (true, true) => c.button_hover_bg,
                    (false, false) => c.input_bg,
                    (false, true) => c.list_hover,
                })),
                text_color: if primary { c.button_fg } else { c.sidebar_fg },
                border: Border {
                    radius: 3.0.into(),
                    ..Border::default()
                },
                ..Default::default()
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_build_the_conversation() {
        let cwd = Path::new("/w");
        let mut p = Panel::default();
        p.sent("Fix the bug\nin main".into(), Some("main.rs".into()));
        assert!(p.busy);
        assert_eq!(p.title.as_deref(), Some("Fix the bug"));
        for event in [
            Event::Init {
                session_id: "s1".into(),
                model: "claude-opus-5-5".into(),
                mode: Some(Mode::AcceptEdits),
            },
            Event::Thinking,
            Event::Text("Looking.".into()),
            Event::Text("  ".into()),
            Event::ToolUse {
                id: "t1".into(),
                name: "Read".into(),
                input: json!({ "file_path": "/w/src/main.rs" }),
            },
            Event::ToolResult {
                tool_use_id: "t1".into(),
                output: "fn main".into(),
                is_error: false,
            },
            Event::Done {
                is_error: false,
                text: "ok".into(),
                cost_usd: 0.0069,
                duration_ms: 5113,
            },
        ] {
            p.apply(event, cwd);
        }
        assert_eq!(p.session_id.as_deref(), Some("s1"));
        assert_eq!(p.mode, Mode::AcceptEdits);
        assert_eq!(p.model_label(), "Opus 5.5");
        assert!(!p.busy);
        assert_eq!(
            p.items,
            [
                Item::User {
                    text: "Fix the bug\nin main".into(),
                    file: Some("main.rs".into())
                },
                Item::Text("Looking.".into()),
                Item::Tool {
                    id: "t1".into(),
                    summary: "Read src/main.rs".into(),
                    output: Some("fn main".into()),
                    is_error: false
                },
                Item::Done("5.1s · $0.0069".into()),
            ]
        );
    }

    #[test]
    fn permissions_queue_and_clear() {
        let mut p = Panel::default();
        let ask = PermissionRequest {
            request_id: "r1".into(),
            tool: "Write".into(),
            input: json!({}),
            tool_use_id: None,
            description: "note.txt".into(),
            suggestions: json!([]),
        };
        p.apply(Event::Permission(ask.clone()), Path::new("/"));
        p.apply(
            Event::Permission(PermissionRequest {
                request_id: "r2".into(),
                ..ask
            }),
            Path::new("/"),
        );
        p.apply(Event::PermissionCancelled("r1".into()), Path::new("/"));
        assert_eq!(p.pending.len(), 1);
        p.busy = true;
        p.apply(Event::Exited("Error: not logged in".into()), Path::new("/"));
        assert!(p.pending.is_empty() && !p.busy);
        assert_eq!(
            p.items.last(),
            Some(&Item::Error(
                "Claude Code stopped: Error: not logged in".into()
            ))
        );
        // An exit between turns is quiet (a restart for another model, say).
        let n = p.items.len();
        p.apply(Event::Exited(String::new()), Path::new("/"));
        assert_eq!(p.items.len(), n);
        p.clear();
        assert!(p.items.is_empty() && p.session_id.is_none() && p.title.is_none());
    }

    #[test]
    fn model_names_read_like_the_extension() {
        assert_eq!(pretty_model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(pretty_model("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(pretty_model("claude-sonnet-5"), "Sonnet 5");
        assert_eq!(pretty_model("gpt-x"), "gpt-x");
        let mut p = Panel::default();
        assert_eq!(p.model_label(), "Default model");
        p.model_choice = Some("sonnet".into());
        assert_eq!(p.model_label(), "Sonnet");
        assert_eq!(first_line(&"x".repeat(70)).chars().count(), 61);
    }
}
