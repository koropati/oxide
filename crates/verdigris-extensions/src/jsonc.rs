//! JSON with comments and trailing commas, as VS Code reads its own files
//! (themes, `settings.json`). Comments become spaces so error positions stay
//! put; then trailing commas are dropped, then `serde_json` parses.

use serde_json::Value;

pub fn parse(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(&strip(text))
}

fn strip(text: &str) -> String {
    let no_comments = strip_comments(text);
    strip_trailing_commas(&no_comments)
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    out.push(if c == '\n' { '\n' } else { ' ' });
                    prev = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                }
                i += 1;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some('}' | ']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_are_allowed() {
        let v = parse(
            r#"{
                // line comment
                "a": 1, /* block
                comment */ "b": [1, 2,],
                "c": { "d": true, },
            }"#,
        )
        .unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(v["b"], serde_json::json!([1, 2]));
        assert_eq!(v["c"]["d"], true);
    }

    #[test]
    fn strings_keep_comment_like_text_and_escapes() {
        let v =
            parse(r#"{ "url": "http://x.y/*z*/", "q": "say \"hi\", // no", "e": "a\\" }"#).unwrap();
        assert_eq!(v["url"], "http://x.y/*z*/");
        assert_eq!(v["q"], "say \"hi\", // no");
        assert_eq!(v["e"], "a\\");
        // A comma inside a string before a bracket is text, not a trailing comma.
        assert_eq!(parse(r#"[",]"]"#).unwrap()[0], ",]");
    }

    #[test]
    fn invalid_json_is_still_an_error() {
        assert!(parse("{ \"a\": }").is_err());
        assert!(parse("/* unterminated").is_err());
        assert!(parse("").is_err());
    }
}
