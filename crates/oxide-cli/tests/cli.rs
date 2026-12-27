//! End-to-end: real binary, real files, real exit codes.
#![allow(clippy::unwrap_used)] // test-only helpers below sit outside #[test] fns

use std::path::PathBuf;
use std::process::{Command, Output};

fn temp_file(name: &str, contents: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("oxide-cli-{}-{name}", std::process::id()));
    std::fs::write(&path, contents).unwrap();
    path
}

fn oxide(args: &[&std::path::Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oxide-cli"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn edits_crlf_file_and_prints_result() {
    let input = temp_file("crlf.txt", "one\r\ntwo\r\n");
    let script = temp_file("crlf.oxs", "goto 5\nbackspace\ninsert  +\n");
    let out = oxide(&[&input, &script]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Backspace removed the whole "\r\n", not just "\n".
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "one +two\r\n");
}

#[test]
fn bad_script_fails_with_line_number() {
    let input = temp_file("bad.txt", "x");
    let script = temp_file("bad.oxs", "right\nexplode\n");
    let out = oxide(&[&input, &script]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 2: unknown command `explode`"));
}

#[test]
fn missing_args_print_usage() {
    let out = oxide(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage:"));
}
