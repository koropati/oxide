//! Headless runner: `oxide-cli <file> <script-file>` opens the file, applies the script,
//! and prints the edited text to stdout. Drives the editor only through
//! `oxide_application` use cases, like the UI will.

use std::path::Path;
use std::process::ExitCode;

use oxide_application::{Command, Document, execute, open, save};
use oxide_fs::LocalFs;

const USAGE: &str = "usage: oxide-cli <file> <script-file>

Script: one command per line; blank lines and lines starting with '#' are ignored.
  insert <text>     type text at every cursor (escapes: \\n \\r \\t \\\\)
  newline           insert the file's own line ending (Enter)
  backspace | delete
  left | right | select-left | select-right
  goto <offset>     single cursor at char offset
  cursor <offset>   add a cursor at char offset
  undo | redo
  save              write the file back (atomic; keeps BOM and line endings)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, script] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match open_run_print(Path::new(file), Path::new(script)) {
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

fn open_run_print(file: &Path, script: &Path) -> Result<String, String> {
    // The script is the CLI's own input (like keystrokes), not a document, so no port.
    let script =
        std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
    let mut doc = open(&LocalFs, file).map_err(|e| e.to_string())?;
    run(&mut doc, &script, &mut |d| {
        save(&LocalFs, file, d).map_err(|e| e.to_string())
    })?;
    Ok(doc.buffer().to_string())
}

enum Step {
    Edit(Command),
    Save,
}

fn run(
    doc: &mut Document,
    script: &str,
    save: &mut dyn FnMut(&Document) -> Result<(), String>,
) -> Result<(), String> {
    for (i, line) in script.lines().enumerate() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("line {}: {e}", i + 1);
        match parse(line).map_err(at)? {
            Step::Edit(cmd) => execute(doc, cmd).map_err(|e| at(e.to_string()))?,
            Step::Save => save(doc).map_err(at)?,
        }
    }
    Ok(())
}

fn parse(line: &str) -> Result<Step, String> {
    let (name, arg) = line.split_once(' ').unwrap_or((line, ""));
    let offset = || {
        arg.trim()
            .parse::<usize>()
            .map_err(|_| format!("`{name}` needs a char offset, got `{arg}`"))
    };
    if name == "save" {
        return Ok(Step::Save);
    }
    Ok(Step::Edit(match name {
        "newline" => Command::InsertNewline,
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
    }))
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

    fn run(text: &str, script: &str) -> Result<String, String> {
        let mut doc = Document::new(text);
        super::run(&mut doc, script, &mut |_| Ok(()))?;
        Ok(doc.buffer().to_string())
    }

    #[test]
    fn save_sees_document_state_at_that_line() {
        let mut doc = Document::new("");
        let mut saved = Vec::new();
        super::run(&mut doc, "insert a\nsave\ninsert b\nsave", &mut |d| {
            saved.push(d.buffer().to_string());
            Ok(())
        })
        .unwrap();
        assert_eq!(saved, ["a", "ab"]);

        let err = super::run(&mut doc, "\nsave", &mut |_| Err("disk full".into())).unwrap_err();
        assert_eq!(err, "line 2: disk full");
    }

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
