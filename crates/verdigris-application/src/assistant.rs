//! The AI chat (ADR-0009): the `LlmProvider` port, and the context a request
//! carries about the user's code. Providers (Anthropic, OpenAI-compatible)
//! live in `verdigris-ai`; nothing here does IO.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: Role,
    pub text: String,
}

/// How a streamed answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Complete,
    /// The user stopped it.
    Cancelled,
    /// The output limit cut it off.
    Truncated,
    /// The model declined to answer.
    Refused,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// Missing API key, unknown provider, no model: the user can fix it in settings.
    #[error("{0}")]
    Config(String),
    #[error("{provider}: HTTP {status}: {message}")]
    Http {
        provider: String,
        status: u16,
        message: String,
    },
    /// An error reported inside the stream (e.g. overloaded).
    #[error("{provider}: {message}")]
    Api { provider: String, message: String },
    #[error("network: {0}")]
    Network(String),
    #[error("unexpected response: {0}")]
    Protocol(String),
}

/// A chat model. `chat` blocks (run it off the UI thread) and hands each
/// piece of answer text to `on_text`; returning `false` stops the stream.
pub trait LlmProvider: Send + Sync {
    /// "Claude (claude-opus-5-5)", shown over answers.
    fn label(&self) -> String;
    fn chat(
        &self,
        system: &str,
        messages: &[ChatMessage],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Finish, LlmError>;
}

/// The editor state a question is asked about.
#[derive(Debug, Clone, Copy, Default)]
pub struct CodeContext<'a> {
    /// Workspace folder name.
    pub workspace: &'a str,
    /// The active file, relative to the workspace.
    pub file: Option<&'a str>,
    pub language: &'a str,
    pub text: Option<&'a str>,
    /// Zero-based cursor line, to center an excerpt of a long file.
    pub cursor_line: usize,
    pub selection: Option<&'a str>,
}

/// File text sent with a question, at most this many chars (~15k tokens).
pub const MAX_FILE_CONTEXT: usize = 60_000;
/// Selected text sent, at most this many chars.
pub const MAX_SELECTION_CONTEXT: usize = 20_000;

/// The system prompt: who the assistant is, plus the attached code.
pub fn system_prompt(ctx: &CodeContext<'_>) -> String {
    let mut prompt = format!(
        "You are the AI assistant built into Verdigris, a code editor. The user is working in \
         the folder \"{}\". Answer their questions about code clearly and concisely. Put code in \
         fenced blocks with a language tag. When you suggest a change to their file, show only \
         the changed part with enough surrounding lines to locate it.",
        ctx.workspace
    );
    if let (Some(file), Some(text)) = (ctx.file, ctx.text) {
        let (excerpt, whole) = excerpt(text, ctx.cursor_line, MAX_FILE_CONTEXT);
        prompt.push_str(&format!(
            "\n\nThe user's active file is `{file}` ({}). {}\n<file path=\"{file}\">\n{excerpt}\n</file>",
            ctx.language,
            if whole {
                "Its full contents:"
            } else {
                "It is long; this is the part around their cursor:"
            }
        ));
    }
    if let Some(selection) = ctx.selection.filter(|s| !s.trim().is_empty()) {
        let (sel, whole) = excerpt(selection, 0, MAX_SELECTION_CONTEXT);
        prompt.push_str(&format!(
            "\n\nThey have this text selected{}; questions like \"this\" refer to it:\n<selection>\n{sel}\n</selection>",
            if whole { "" } else { " (beginning only)" }
        ));
    }
    prompt
}

/// At most `max` chars of `text`, whole lines centered on `line`; `true` when
/// nothing was cut.
pub fn excerpt(text: &str, line: usize, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), true);
    }
    let lines: Vec<&str> = text.lines().collect();
    let line = line.min(lines.len().saturating_sub(1));
    let (mut start, mut end) = (line, line);
    let mut used = lines.get(line).map_or(0, |l| l.chars().count() + 1);
    // Grow alternately below and above the cursor while it fits.
    loop {
        let mut grew = false;
        for below in [true, false] {
            let next = if below {
                (end + 1 < lines.len()).then_some(end + 1)
            } else {
                start.checked_sub(1)
            };
            if let Some(n) = next {
                let cost = lines[n].chars().count() + 1;
                if used + cost <= max {
                    used += cost;
                    if below {
                        end = n;
                    } else {
                        start = n;
                    }
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    let mut out = lines[start..=end.min(lines.len().saturating_sub(1))].join("\n");
    if out.chars().count() > max {
        // A single giant line: keep its beginning.
        out = out.chars().take(max).collect();
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_sent_whole() {
        assert_eq!(excerpt("a\nb", 0, 10), ("a\nb".into(), true));
    }

    #[test]
    fn long_text_is_cut_to_whole_lines_around_the_cursor() {
        let text: String = (0..100).map(|i| format!("line{i:02}\n")).collect();
        let (out, whole) = excerpt(&text, 50, 7 * 5);
        assert!(!whole);
        let got: Vec<&str> = out.lines().collect();
        assert_eq!(got.len(), 5);
        assert!(got.contains(&"line50"), "{got:?}");
        assert!(out.chars().count() <= 35);
        // Near the end the window shifts up instead of running off.
        let (out, _) = excerpt(&text, 99, 7 * 3);
        assert_eq!(out.lines().last(), Some("line99"));
        // A cursor past the end clamps.
        let (out, _) = excerpt(&text, 10_000, 7 * 2);
        assert_eq!(out.lines().last(), Some("line99"));
    }

    #[test]
    fn a_single_huge_line_keeps_its_start() {
        let text = "x".repeat(1000);
        let (out, whole) = excerpt(&text, 0, 100);
        assert_eq!((out.len(), whole), (100, false));
        let (out, _) = excerpt("é".repeat(50).as_str(), 0, 10);
        assert_eq!(out.chars().count(), 10, "cuts on chars, not bytes");
    }

    #[test]
    fn the_prompt_carries_file_and_selection() {
        let ctx = CodeContext {
            workspace: "verdigris",
            file: Some("src/main.rs"),
            language: "Rust",
            text: Some("fn main() {}"),
            cursor_line: 0,
            selection: Some("main"),
        };
        let p = system_prompt(&ctx);
        assert!(p.contains("\"verdigris\""));
        assert!(p.contains("`src/main.rs` (Rust). Its full contents:"));
        assert!(p.contains("<file path=\"src/main.rs\">\nfn main() {}\n</file>"));
        assert!(p.contains("<selection>\nmain\n</selection>"));

        let bare = system_prompt(&CodeContext {
            workspace: "w",
            selection: Some("   "),
            ..CodeContext::default()
        });
        assert!(!bare.contains("<file") && !bare.contains("<selection>"));
    }
}
