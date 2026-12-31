//! Tree-sitter implementation of the `SyntaxHighlighter` port (ADR-0004).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};
use verdigris_application::{ByteToken, SyntaxHighlighter, TokenKind};

/// Capture names we color, most specific first where it matters. tree-sitter
/// matches hierarchically ("function" also takes "function.method").
const CAPTURES: [(&str, TokenKind); 22] = [
    ("comment", TokenKind::Comment),
    ("string.special.key", TokenKind::Property),
    ("string", TokenKind::String),
    ("escape", TokenKind::Escape),
    ("number", TokenKind::Number),
    ("boolean", TokenKind::Builtin),
    ("constant.builtin", TokenKind::Builtin),
    ("constant", TokenKind::Constant),
    ("keyword", TokenKind::Keyword),
    ("function", TokenKind::Function),
    ("constructor", TokenKind::Type),
    ("type", TokenKind::Type),
    ("attribute", TokenKind::Type),
    ("variable.builtin", TokenKind::Builtin),
    ("variable.parameter", TokenKind::Variable),
    ("variable", TokenKind::Variable),
    ("property", TokenKind::Property),
    ("label", TokenKind::Label),
    ("operator", TokenKind::Operator),
    ("tag", TokenKind::Keyword),
    ("module", TokenKind::Type),
    ("embedded", TokenKind::Variable),
];

/// Languages: (id, extensions).
const LANGUAGES: [(&str, &[&str]); 8] = [
    ("rust", &["rs"]),
    ("toml", &["toml"]),
    ("json", &["json", "jsonc"]),
    ("python", &["py", "pyi"]),
    ("javascript", &["js", "mjs", "cjs", "jsx"]),
    ("typescript", &["ts", "mts", "cts"]),
    ("tsx", &["tsx"]),
    ("bash", &["sh", "bash"]),
];

/// Builds each language's configuration on first use (query compilation
/// takes milliseconds) and keeps it.
#[derive(Default)]
pub struct TreeSitter {
    configs: RefCell<HashMap<&'static str, Option<HighlightConfiguration>>>,
    highlighter: RefCell<Option<Highlighter>>,
}

/// The tree-sitter grammar of a language id.
fn grammar(language: &str) -> Option<tree_sitter::Language> {
    Some(match language {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "toml" => tree_sitter_toml_ng::LANGUAGE.into(),
        "json" => tree_sitter_json::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "bash" => tree_sitter_bash::LANGUAGE.into(),
        _ => return None,
    })
}

fn config(language: &str) -> Option<HighlightConfiguration> {
    let js = tree_sitter_javascript::HIGHLIGHT_QUERY;
    let ts = tree_sitter_typescript::HIGHLIGHTS_QUERY;
    let (lang, query): (tree_sitter::Language, String) = match language {
        "rust" => (
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
        ),
        "toml" => (
            tree_sitter_toml_ng::LANGUAGE.into(),
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
        ),
        "json" => (
            tree_sitter_json::LANGUAGE.into(),
            tree_sitter_json::HIGHLIGHTS_QUERY.into(),
        ),
        "python" => (
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY.into(),
        ),
        "javascript" => (
            tree_sitter_javascript::LANGUAGE.into(),
            format!("{}\n{js}", tree_sitter_javascript::JSX_HIGHLIGHT_QUERY),
        ),
        // The TypeScript queries only add to the JavaScript ones.
        "typescript" => (
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            format!("{ts}\n{js}"),
        ),
        "tsx" => (
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            format!(
                "{ts}\n{}\n{js}",
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ),
        ),
        "bash" => (
            tree_sitter_bash::LANGUAGE.into(),
            tree_sitter_bash::HIGHLIGHT_QUERY.into(),
        ),
        _ => return None,
    };
    // LIMIT: no injections (embedded languages, e.g. SQL in strings) or locals.
    let mut config = HighlightConfiguration::new(lang, language, &query, "", "").ok()?;
    config.configure(&CAPTURES.map(|(name, _)| name));
    Some(config)
}

impl SyntaxHighlighter for TreeSitter {
    // A fresh parse per call: Expand Selection is a key press, not a frame.
    fn enclosing(
        &self,
        language: &str,
        text: &str,
        around: std::ops::Range<usize>,
    ) -> Vec<std::ops::Range<usize>> {
        let mut parser = tree_sitter::Parser::new();
        let Some(tree) = grammar(language)
            .filter(|g| parser.set_language(g).is_ok())
            .and_then(|_| parser.parse(text, None))
        else {
            return Vec::new();
        };
        let mut node = tree
            .root_node()
            .named_descendant_for_byte_range(around.start, around.end);
        let mut out: Vec<std::ops::Range<usize>> = Vec::new();
        while let Some(n) = node {
            if out.last() != Some(&n.byte_range()) {
                out.push(n.byte_range());
            }
            node = n.parent();
        }
        out
    }

    fn language_for(&self, path: &Path) -> Option<&'static str> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        LANGUAGES
            .iter()
            .find(|(_, exts)| exts.contains(&ext.as_str()))
            .map(|(id, _)| *id)
    }

    fn highlight(&self, language: &str, text: &str) -> Vec<ByteToken> {
        let Some(&(id, _)) = LANGUAGES.iter().find(|(id, _)| *id == language) else {
            return Vec::new();
        };
        let mut configs = self.configs.borrow_mut();
        let Some(config) = configs.entry(id).or_insert_with(|| config(id)).as_ref() else {
            return Vec::new();
        };
        let mut slot = self.highlighter.borrow_mut();
        let highlighter = slot.get_or_insert_with(Highlighter::new);
        let Ok(events) = highlighter.highlight(config, text.as_bytes(), None, |_| None) else {
            return Vec::new();
        };

        let mut tokens: Vec<ByteToken> = Vec::new();
        let mut stack: Vec<TokenKind> = Vec::new();
        for event in events {
            match event {
                Ok(HighlightEvent::HighlightStart(h)) => {
                    // Unrecognised captures inherit the enclosing color.
                    let kind = CAPTURES.get(h.0).map(|c| c.1).or(stack.last().copied());
                    stack.push(kind.unwrap_or(TokenKind::Variable));
                }
                Ok(HighlightEvent::HighlightEnd) => {
                    stack.pop();
                }
                Ok(HighlightEvent::Source { start, end }) => {
                    let Some(&kind) = stack.last() else { continue };
                    // Grammars like Rust's tag numbers and booleans alike (@constant.builtin);
                    // VS Code colors numbers differently, so tell them apart by text.
                    let kind = match kind {
                        TokenKind::Builtin
                            if text.as_bytes().get(start).is_some_and(u8::is_ascii_digit) =>
                        {
                            TokenKind::Number
                        }
                        k => k,
                    };
                    match tokens.last_mut() {
                        Some(last) if last.kind == kind && last.range.end == start => {
                            last.range.end = end
                        }
                        _ => tokens.push(ByteToken {
                            range: start..end,
                            kind,
                        }),
                    }
                }
                Err(_) => return tokens, // cancelled or invalid: keep what we have
            }
        }
        tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_query_compiles() {
        for (id, _) in LANGUAGES {
            assert!(
                config(id).is_some(),
                "{id} query failed to compile against its grammar"
            );
        }
    }

    #[test]
    fn enclosing_nodes_innermost_first() {
        let text = "fn f() { let x = a + b; }";
        let at = text.find("a + b").unwrap();
        let found = TreeSitter::default().enclosing("rust", text, at..at);
        let texts: Vec<&str> = found.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(texts[..3], ["a", "a + b", "let x = a + b;"]);
        assert_eq!(texts.last(), Some(&text), "up to the file");
        assert!(
            TreeSitter::default()
                .enclosing("cobol", text, 0..0)
                .is_empty()
        );
    }

    #[test]
    fn rust_tokens() {
        let ts = TreeSitter::default();
        let text = "// hi\nfn main() { let s = \"x\"; 42 }";
        let kind_of = |needle: &str| {
            let at = text.find(needle).unwrap();
            ts.highlight("rust", text)
                .into_iter()
                .find(|t| t.range.contains(&at))
                .map(|t| t.kind)
        };
        assert_eq!(kind_of("// hi"), Some(TokenKind::Comment));
        assert_eq!(kind_of("fn"), Some(TokenKind::Keyword));
        assert_eq!(kind_of("main"), Some(TokenKind::Function));
        assert_eq!(kind_of("\"x\""), Some(TokenKind::String));
        assert_eq!(kind_of("42"), Some(TokenKind::Number)); // @constant.builtin, told apart from booleans
        assert_eq!(
            ts.highlight("rust", "let b = true;")
                .iter()
                .find(|t| t.range.start == 8)
                .map(|t| t.kind),
            Some(TokenKind::Builtin)
        );
    }

    #[test]
    fn languages_by_extension() {
        let ts = TreeSitter::default();
        assert_eq!(ts.language_for(Path::new("a/main.rs")), Some("rust"));
        assert_eq!(ts.language_for(Path::new("Cargo.TOML")), Some("toml"));
        assert_eq!(ts.language_for(Path::new("app.tsx")), Some("tsx"));
        assert_eq!(ts.language_for(Path::new("README")), None);
        assert!(ts.highlight("cobol", "x").is_empty());
    }
}
