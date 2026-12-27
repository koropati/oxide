//! Headless runner: `oxide-cli <input-file> <script-file>` prints the edited text to stdout.
//! Drives the editor exclusively through `oxide_application::execute`, like the UI will.

use std::process::ExitCode;

use oxide_application::{Command, Document, execute};

const USAGE: &str = "usage: oxide-cli <input-file> <script-file>

Script: one command per line; blank lines and lines starting with '#' are ignored.
  insert <text>     type text at every cursor (escapes: \\n \\r \\t \\\\)
  backspace | delete
  left | right | select-left | select-right
  goto <offset>     single cursor at char offset
  cursor <offset>   add a cursor at char offset
  undo | redo";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, script] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    // LIMIT: direct std::fs at the composition root; move behind the application
    // `FileSystem` port when it lands (Fase 1).
    let read = |path: &String| std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"));
    match read(input).and_then(|text| run(&text, &read(script)?)) {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(text: &str, script: &str) -> Result<String, String> {
    let mut doc = Document::new(text);
    for (i, line) in script.lines().enumerate() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("line {}: {e}", i + 1);
        let cmd = parse(line).map_err(at)?;
        execute(&mut doc, cmd).map_err(|e| at(e.to_string()))?;
    }
    Ok(doc.buffer().to_string())
}

fn parse(line: &str) -> Result<Command, String> {
    let (name, arg) = line.split_once(' ').unwrap_or((line, ""));
    let offset = || {
        arg.trim()
            .parse::<usize>()
            .map_err(|_| format!("`{name}` needs a char offset, got `{arg}`"))
    };
    Ok(match name {
        "insert" => Command::InsertText(unescape(arg)?),
        "backspace" => Command::DeleteBackward,
        "delete" => Command::DeleteForward,
        "left" => Command::MoveLeft { extend: false },
        "right" => Command::MoveRight { extend: false },
        "select-left" => Command::MoveLeft { extend: true },
        "select-right" => Command::MoveRight { extend: true },
        "goto" => Command::SetCursor(offset()?),
        "cursor" => Command::AddCursor(offset()?),
        "undo" => Command::Undo,
        "redo" => Command::Redo,
        _ => return Err(format!("unknown command `{name}`")),
    })
}

fn unescape(s: &str) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('\\') => '\\',
            Some(other) => return Err(format!("unknown escape `\\{other}`")),
            None => return Err("trailing `\\`".into()),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_drives_editor() {
        let script = "# comment\n\ngoto 2\ncursor 5\ninsert ;\\n\nundo\nredo\nleft\nbackspace\n";
        assert_eq!(run("ab\ncd\n", script).unwrap(), "ab\n\ncd\n\n");
    }

    #[test]
    fn insert_keeps_inner_spaces_and_unicode() {
        assert_eq!(run("", "insert  fn 🦀() {}\\t").unwrap(), " fn 🦀() {}\t");
    }

    #[test]
    fn errors_carry_line_numbers() {
        assert_eq!(
            run("", "undo\nfly").unwrap_err(),
            "line 2: unknown command `fly`"
        );
        assert_eq!(
            run("", "\ngoto x").unwrap_err(),
            "line 2: `goto` needs a char offset, got `x`"
        );
        assert_eq!(
            run("ab", "goto 9").unwrap_err(),
            "line 1: offset 9 out of bounds (len 2)"
        );
        assert_eq!(
            run("", "insert a\\q").unwrap_err(),
            "line 1: unknown escape `\\q`"
        );
        assert_eq!(run("", "insert a\\").unwrap_err(), "line 1: trailing `\\`");
    }
}
