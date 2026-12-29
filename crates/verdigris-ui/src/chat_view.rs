//! The AI chat in the side bar (ADR-0009): the conversation, answers split
//! into prose and fenced code, and the input row with its context chip.

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Border, Element, Length};
use verdigris_application::{ChatMessage, Role};

use crate::editor;
use crate::theme::{self, glyph, icon};

/// Prose or a fenced code block in an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    Code { lang: &'a str, code: &'a str },
}

/// Splits Markdown-ish text on ``` fence lines; an unclosed fence (still
/// streaming) runs to the end. Backticks inside a line are prose.
pub fn segments(text: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let (mut pos, mut prose_start) = (0, 0);
    let mut code: Option<(&str, usize)> = None;
    for line in text.split_inclusive('\n') {
        let fence = line.trim_start().strip_prefix("```");
        match (code, fence) {
            (None, Some(info)) => {
                out.push(Segment::Text(&text[prose_start..pos]));
                code = Some((info.trim(), pos + line.len()));
            }
            (Some((lang, start)), Some(_)) => {
                out.push(Segment::Code {
                    lang,
                    code: text[start..pos].trim_end_matches('\n'),
                });
                code = None;
                prose_start = pos + line.len();
            }
            _ => {}
        }
        pos += line.len();
    }
    match code {
        Some((lang, start)) => out.push(Segment::Code {
            lang,
            code: text[start.min(text.len())..].trim_end_matches('\n'),
        }),
        None => out.push(Segment::Text(&text[prose_start..])),
    }
    out.retain(|s| !matches!(s, Segment::Text(t) if t.trim().is_empty()));
    out
}

/// An answer as prose and bordered code blocks. No fill under the code:
/// backgrounds under scrolled content repaint every frame on the CPU renderer.
pub fn markdown<'a, M: 'a>(answer: &str) -> Element<'a, M> {
    let c = theme::colors();
    let mut body = column![].spacing(6);
    for segment in segments(answer) {
        body = body.push(match segment {
            Segment::Text(t) => Element::from(
                text(t.trim_matches('\n').to_string())
                    .size(13)
                    .color(c.sidebar_fg),
            ),
            Segment::Code { code, .. } => container(
                editor::mono(code.to_string())
                    .size(12)
                    .color(c.editor_fg)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding(8)
            .width(Length::Fill)
            .style(move |_| container::Style {
                border: Border {
                    color: theme::colors().widget_edge,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            })
            .into(),
        });
    }
    body.into()
}

pub struct ChatState<'a> {
    pub messages: &'a [ChatMessage],
    pub input: &'a str,
    pub streaming: bool,
    /// Who answered ("Claude (claude-opus-5-5)").
    pub label: &'a str,
    pub notice: Option<&'a str>,
    /// The active file's name, and whether it goes with the next question.
    pub context: Option<(String, bool)>,
}

pub struct ChatEvents<M> {
    pub input: fn(String) -> M,
    pub send: M,
    pub stop: M,
    pub new_chat: M,
    pub toggle_context: M,
}

pub const INPUT_ID: &str = "chat-input";

pub fn view<'a, M: Clone + 'a>(state: ChatState<'a>, on: ChatEvents<M>) -> Element<'a, M> {
    let c = theme::colors();
    let mut list = column![].spacing(14).padding([4, 12]);
    if state.messages.is_empty() {
        list = list.push(
            text(
                "Ask about your code. The active file goes along as context (toggle it below); \
                 answers stream in here.",
            )
            .size(12)
            .color(c.description_fg),
        );
    }
    for (i, message) in state.messages.iter().enumerate() {
        let (glyph, who) = match message.role {
            Role::User => (glyph::ACCOUNT, "You"),
            Role::Assistant => (glyph::SPARKLE, state.label),
        };
        let mut body = column![
            row![
                icon(glyph, 14).color(c.sidebar_fg),
                text(who).size(12).color(c.sidebar_fg)
            ]
            .spacing(6)
            .align_y(Alignment::Center)
        ]
        .spacing(6);
        let last = i + 1 == state.messages.len();
        if message.text.is_empty() && state.streaming && last {
            body = body.push(text("Thinking…").size(13).color(c.description_fg));
        }
        body = body.push(markdown(&message.text));
        list = list.push(body);
    }
    if let Some(notice) = state.notice {
        list = list.push(text(notice.to_string()).size(12).color(c.warning));
    }

    let input = text_input("Ask a question (Enter to send)", state.input)
        .id(INPUT_ID)
        .on_input(on.input)
        .padding([6, 8])
        .size(13)
        .style(crate::input_style);
    let input = if state.streaming {
        input
    } else {
        input.on_submit(on.send.clone())
    };
    let action = if state.streaming {
        icon_button(glyph::STOP_CIRCLE, on.stop)
    } else {
        icon_button(glyph::SEND, on.send)
    };
    let mut bottom = column![row![input, action].spacing(4).align_y(Alignment::Center)].spacing(4);
    if let Some((file, on_ctx)) = state.context {
        let chip = button(
            row![
                icon(glyph::FILE, 12).color(if on_ctx {
                    c.sidebar_fg
                } else {
                    c.description_fg
                }),
                text(if on_ctx {
                    file
                } else {
                    format!("{file} (not sent)")
                })
                .size(11)
                .color(if on_ctx {
                    c.sidebar_fg
                } else {
                    c.description_fg
                })
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([2, 6])
        .on_press(on.toggle_context)
        .style(|_, status| theme::flat(false, status, theme::colors().sidebar_fg));
        bottom = bottom.push(chip);
    }
    let header = row![
        Space::new().width(Length::Fill),
        icon_button(glyph::CLEAR_ALL, on.new_chat)
    ]
    .padding([0, 8]);
    column![
        header,
        scrollable(list).anchor_bottom().height(Length::Fill),
        container(bottom).padding([8, 12])
    ]
    .into()
}

fn icon_button<'a, M: Clone + 'a>(glyph: char, on: M) -> Element<'a, M> {
    button(icon(glyph, 16).color(theme::colors().sidebar_fg))
        .padding([3, 5])
        .on_press(on)
        .style(|_, status| theme::flat(false, status, theme::colors().sidebar_fg))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_split_into_prose_and_code() {
        let s = "Use this:\n```rust\nfn main() {}\n```\nThen run it.";
        assert_eq!(
            segments(s),
            [
                Segment::Text("Use this:\n"),
                Segment::Code {
                    lang: "rust",
                    code: "fn main() {}"
                },
                Segment::Text("Then run it."),
            ]
        );
    }

    #[test]
    fn an_unclosed_fence_streams_as_code() {
        assert_eq!(
            segments("Here:\n```py\nprint(1)\n"),
            [
                Segment::Text("Here:\n"),
                Segment::Code {
                    lang: "py",
                    code: "print(1)"
                }
            ]
        );
        assert_eq!(segments("```"), [Segment::Code { lang: "", code: "" }]);
    }

    #[test]
    fn inline_backticks_are_prose() {
        assert_eq!(
            segments("call ```x``` inline"),
            [Segment::Text("call ```x``` inline")]
        );
        assert_eq!(segments(""), []);
        assert_eq!(segments("plain"), [Segment::Text("plain")]);
    }

    #[test]
    fn consecutive_blocks() {
        let s = "```a\n1\n```\n```b\n2\n```";
        assert_eq!(
            segments(s),
            [
                Segment::Code {
                    lang: "a",
                    code: "1"
                },
                Segment::Code {
                    lang: "b",
                    code: "2"
                }
            ]
        );
    }
}
