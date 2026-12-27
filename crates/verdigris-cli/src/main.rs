//! Headless runner: `verdigris-cli <file> <script-file>` opens the file, applies the script,
//! and prints the edited text to stdout; `verdigris-cli tree <dir>` prints the project tree.
//! Drives the editor only through `verdigris_application` use cases, like the UI will.

use std::path::Path;
use std::process::ExitCode;

use verdigris_application::{Command, Document, LineCol, Motion, execute, list_dir, open, save};
use verdigris_fs::LocalFs;

const DEFAULT_TREE_DEPTH: usize = 3;

const USAGE: &str = "usage: verdigris-cli <file> <script-file>
       verdigris-cli tree <dir> [depth]   print the project tree (default depth 3; a file
                                      named `tree` can still be edited as ./tree)

Script: one command per line; blank lines and lines starting with '#' are ignored.
  type <text>       type text at every cursor; consecutive typing undoes as one step
  insert <text>     paste text at every cursor; its own undo step
                    (both accept escapes: \\n \\r \\t \\\\)
  newline           insert the file's own line ending (Enter)
  backspace | delete | backspace-word | delete-word
  left | right | up | down | word-left | word-right | home | end | doc-start | doc-end
                    move every cursor; prefix with `select-` to extend (select-up, ...)
  select-all | select-line
  goto <pos>        single cursor at <pos>
  cursor <pos>      add a cursor at <pos>
                    <pos> is a char offset (0-based) or <line>:<col> (1-based, clamped)
  undo | redo
  save              write the file back (atomic; keeps BOM and line endings)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, dir] if cmd == "tree" => tree(Path::new(dir), DEFAULT_TREE_DEPTH),
        [cmd, dir, depth] if cmd == "tree" && depth.parse::<usize>().is_ok_and(|d| d > 0) => {
            tree(Path::new(dir), depth.parse().unwrap_or(DEFAULT_TREE_DEPTH))
        }
        [file, script] => open_run_print(Path::new(file), Path::new(script)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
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

/// Folders expand up to `depth` levels, one `list_dir` per folder like the UI's lazy
/// tree. Gitignored folders are listed but never expanded (think `target/`).
fn tree(dir: &Path, depth: usize) -> Result<String, String> {
    let mut out = String::new();
    tree_level(dir, depth, 0, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn tree_level(
    dir: &Path,
    depth: usize,
    level: usize,
    out: &mut String,
) -> Result<(), verdigris_application::FileError> {
    let indent = "  ".repeat(level);
    for e in list_dir(&LocalFs, dir)? {
        let slash = if e.is_dir { "/" } else { "" };
        let flag = if e.ignored { "  (ignored)" } else { "" };
        out.push_str(&format!("{indent}{}{slash}{flag}\n", e.name()));
        if e.is_dir && !e.ignored && level + 1 < depth {
            // One unreadable folder should not hide the rest of the tree.
            if let Err(err) = tree_level(&e.path, depth, level + 1, out) {
                out.push_str(&format!("{indent}  (unreadable: {err})\n"));
            }
        }
    }
    Ok(())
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
        match parse(line, doc).map_err(at)? {
            Step::Edit(cmd) => execute(doc, cmd).map_err(|e| at(e.to_string()))?,
            Step::Save => save(doc).map_err(at)?,
        }
    }
    Ok(())
}

fn parse(line: &str, doc: &Document) -> Result<Step, String> {
    let (name, arg) = line.split_once(' ').unwrap_or((line, ""));
    let pos = || {
        position(doc, arg)
            .ok_or_else(|| format!("`{name}` needs <offset> or <line>:<col>, got `{arg}`"))
    };
    let (extend, motion_name) = match name.strip_prefix("select-") {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    if let Some(motion) = motion(motion_name) {
        return Ok(Step::Edit(Command::Move { motion, extend }));
    }
    Ok(Step::Edit(match name {
        "save" => return Ok(Step::Save),
        "newline" => Command::InsertNewline,
        "type" => Command::Type(unescape(arg)?),
        "insert" => Command::InsertText(unescape(arg)?),
        "backspace" => Command::DeleteBackward,
        "delete" => Command::DeleteForward,
        "backspace-word" => Command::DeleteWordBackward,
        "delete-word" => Command::DeleteWordForward,
        "select-all" => Command::SelectAll,
        "select-line" => Command::SelectLine,
        "goto" => Command::SetCursor(pos()?),
        "cursor" => Command::AddCursor(pos()?),
        "undo" => Command::Undo,
        "redo" => Command::Redo,
        _ => return Err(format!("unknown command `{name}`")),
    }))
}

fn motion(name: &str) -> Option<Motion> {
    Some(match name {
        "left" => Motion::Left,
        "right" => Motion::Right,
        "up" => Motion::Up,
        "down" => Motion::Down,
        "word-left" => Motion::WordLeft,
        "word-right" => Motion::WordRight,
        "home" => Motion::LineStart,
        "end" => Motion::LineEnd,
        "doc-start" => Motion::DocStart,
        "doc-end" => Motion::DocEnd,
        _ => return None,
    })
}

/// `<offset>` as-is (bounds-checked later), or 1-based `<line>:<col>` clamped like an editor's "Go to Line".
fn position(doc: &Document, arg: &str) -> Option<usize> {
    let arg = arg.trim();
    let Some((line, col)) = arg.split_once(':') else {
        return arg.parse().ok();
    };
    let (line, col): (usize, usize) = (line.parse().ok()?, col.parse().ok()?);
    let lc = LineCol {
        line: line.checked_sub(1)?,
        col: col.checked_sub(1)?,
    };
    Some(doc.buffer().char_at(lc))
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
    fn line_col_positions_and_motions() {
        let text = "fn a() {\r\n    x\r\n}\r\n";
        // 1-based line:col, clamped past the line end; then add `;` at both line ends.
        assert_eq!(
            run(text, "goto 2:99\ninsert ;").unwrap(),
            "fn a() {\r\n    x;\r\n}\r\n"
        );
        assert_eq!(
            run(text, "goto 2:1\nhome\nselect-end\ninsert y").unwrap(),
            "fn a() {\r\n    y\r\n}\r\n"
        );
        assert_eq!(
            run(text, "goto 1:1\ndown\ndown\nselect-line\nbackspace").unwrap(),
            "fn a() {\r\n    x\r\n"
        );
        assert_eq!(
            run(
                "a b c",
                "doc-end\nbackspace-word\nword-left\nselect-word-right\ninsert Z"
            )
            .unwrap(),
            "a Z "
        );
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
            "line 2: `goto` needs <offset> or <line>:<col>, got `x`"
        );
        assert_eq!(
            run("", "cursor 0:1").unwrap_err(),
            "line 1: `cursor` needs <offset> or <line>:<col>, got `0:1`"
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
