//! End-to-end: real binary, real files, real exit codes.
#![allow(clippy::unwrap_used)] // test-only helpers below sit outside #[test] fns

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn temp_file(name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let path = std::env::temp_dir().join(format!("verdigris-cli-{}-{name}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

fn verdigris(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_verdigris-cli"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn edits_crlf_file_and_prints_result() {
    let input = temp_file("crlf.txt", "one\r\ntwo\r\n");
    let script = temp_file("crlf.oxs", "goto 5\nbackspace\ninsert  +\n");
    let out = verdigris(&[&input, &script]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Backspace removed the whole "\r\n", not just "\n".
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "one +two\r\n");
}

#[test]
fn save_keeps_bom_and_crlf_byte_exact() {
    let file = temp_file("save.txt", b"\xEF\xBB\xBFa\r\nb");
    let script = temp_file("save.oxs", "goto 4\nnewline\ninsert c\nsave\n");
    let out = verdigris(&[&file, &script]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"\xEF\xBB\xBFa\r\nb\r\nc");
}

#[test]
fn non_utf8_file_is_refused_not_mangled() {
    let file = temp_file("latin1.txt", b"caf\xE9");
    let script = temp_file("latin1.oxs", "save\n");
    let out = verdigris(&[&file, &script]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not valid UTF-8 (invalid byte at 3)"));
    assert_eq!(std::fs::read(&file).unwrap(), b"caf\xE9");
}

#[test]
fn bad_script_fails_with_line_number() {
    let input = temp_file("bad.txt", "x");
    let script = temp_file("bad.oxs", "right\nexplode\n");
    let out = verdigris(&[&input, &script]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 2: unknown command `explode`"));
}

#[test]
fn tree_lists_lazily_with_gitignore_flags() {
    let root = std::env::temp_dir().join(format!("verdigris-cli-{}-tree", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for d in [".git", "src/deep/deeper", "target/debug"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    for (f, body) in [
        (".gitignore", "target/\n"),
        ("README.md", ""),
        ("src/main.rs", ""),
        ("src/deep/deeper/x.rs", ""),
    ] {
        std::fs::write(root.join(f), body).unwrap();
    }

    let out = verdigris(&[Path::new("tree"), &root, Path::new("3")]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let expected =
        "src/\n  deep/\n    deeper/\n  main.rs\ntarget/  (ignored)\n.gitignore\nREADME.md\n";
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);

    let out = verdigris(&[Path::new("tree"), &root, Path::new("0")]);
    assert_eq!(out.status.code(), Some(2)); // depth must be at least 1
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn missing_args_print_usage() {
    let out = verdigris(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage:"));
}
