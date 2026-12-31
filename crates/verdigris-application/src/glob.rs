//! VS Code's "files to include" and "files to exclude" in Search: comma
//! separated glob patterns over paths relative to the workspace folder.
//! `*` and `?` stay within a path segment, `**` crosses segments, `{a,b}`
//! picks one, `[...]` is a character class. A pattern without `/` matches a
//! file or folder of that name anywhere, as VS Code reads it.

use std::path::Path;

use regex::Regex;

/// Include and exclude patterns; empty ones let everything through.
#[derive(Debug, Default)]
pub struct PathFilter {
    include: Vec<Regex>,
    exclude: Vec<Regex>,
}

impl PathFilter {
    /// From the two text boxes; patterns that can't be read are skipped.
    pub fn new(include: &str, exclude: &str) -> Self {
        Self {
            include: patterns(include),
            exclude: patterns(exclude),
        }
    }

    /// Does `rel` (relative to the workspace folder) pass?
    pub fn allows(&self, rel: &Path) -> bool {
        let text: String = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        (self.include.is_empty() || self.include.iter().any(|r| r.is_match(&text)))
            && !self.exclude.iter().any(|r| r.is_match(&text))
    }
}

fn patterns(text: &str) -> Vec<Regex> {
    split_top_level(text)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            let p = p.strip_prefix("./").unwrap_or(p);
            let p = p.trim_end_matches('/');
            let body = translate(p);
            // A bare name matches anywhere; anything matched may be a folder,
            // whose files then match too.
            let anywhere = if p.contains('/') { "" } else { "(?:.*/)?" };
            Regex::new(&format!("^{anywhere}{body}(?:/.*)?$")).ok()
        })
        .collect()
}

/// Commas outside `{...}` separate patterns.
fn split_top_level(text: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0usize, 0);
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// A glob as a regex body.
fn translate(glob: &str) -> String {
    let chars: Vec<char> = glob.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut braces = 0usize;
    while i < chars.len() {
        match chars[i] {
            '*' if chars.get(i + 1) == Some(&'*') => {
                if chars.get(i + 2) == Some(&'/') {
                    out.push_str("(?:.*/)?");
                    i += 2;
                } else {
                    out.push_str(".*");
                    i += 1;
                }
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '{' => {
                braces += 1;
                out.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                out.push(')');
            }
            ',' if braces > 0 => out.push('|'),
            '[' => match chars[i..].iter().position(|&c| c == ']') {
                Some(end) if end > 1 => {
                    let class: String = chars[i + 1..i + end].iter().collect();
                    let class = class
                        .strip_prefix('!')
                        .map_or(class.clone(), |c| format!("^{c}"));
                    out.push('[');
                    out.push_str(&class.replace('\\', "\\\\"));
                    out.push(']');
                    i += end;
                }
                _ => out.push_str("\\["),
            },
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allows(include: &str, exclude: &str, path: &str) -> bool {
        PathFilter::new(include, exclude).allows(Path::new(path))
    }

    #[test]
    fn include_and_exclude_globs() {
        assert!(allows("", "", "any/file.rs"), "no patterns: everything");
        assert!(allows("*.rs", "", "src/deep/a.rs"), "a bare name: anywhere");
        assert!(!allows("*.rs", "", "src/a.rs.bak"));
        assert!(allows("src/**", "", "src/x/y.txt"));
        assert!(
            !allows("src/**", "", "docs/src/y.txt"),
            "with a slash: from the top"
        );
        assert!(allows("src", "", "src/a.rs"), "a folder: what's inside");
        assert!(
            allows("tests", "", "crates/ui/tests/a.rs"),
            "a bare folder name: anywhere"
        );
        assert!(allows("**/*.{ts,tsx}", "", "web/app.tsx"));
        assert!(!allows("**/*.{ts,tsx}", "", "web/app.js"));
        assert!(allows("*.md, *.toml", "", "Cargo.toml"), "comma separated");
        assert!(allows("a?.rs", "", "ab.rs") && !allows("a?.rs", "", "a/b.rs"));
        assert!(allows("[ab].rs", "", "b.rs") && !allows("[!ab].rs", "", "b.rs"));
        assert!(allows("./src/*.rs", "", "src/main.rs"));
        // Exclude wins.
        assert!(!allows("*.rs", "target", "target/debug/build.rs"));
        assert!(!allows(
            "",
            "*.min.js, node_modules",
            "web/node_modules/x/index.js"
        ));
        assert!(allows("", "*.min.js", "web/app.js"));
        // Special regex characters are plain text in a glob.
        assert!(allows("a+b (1).txt", "", "a+b (1).txt"));
    }
}
