//! Fase 1 exit benchmarks: 100 MB documents and 10k cursors, through the same
//! use cases the UI will call. Run: `cargo bench -p verdigris-application`.
#![allow(clippy::unwrap_used)] // bench harness, not production code

use std::hint::black_box;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use verdigris_application::{Command, Document, LineCol, Motion, Selection, Selections, execute};

const BIG: usize = 100 * 1024 * 1024;
const CURSORS: usize = 10_000;

/// Code-like text (indentation, non-ASCII, punctuation) repeated to `bytes`.
fn corpus(bytes: usize) -> String {
    let mut s = String::with_capacity(bytes + 128);
    let mut i = 0u64;
    while s.len() < bytes {
        s.push_str(&format!(
            "    let value_{i} = compute(\"héllo wörld\", {i}); // ünïcode 🦀\n"
        ));
        i += 1;
    }
    s
}

fn with_cursors(doc: &mut Document, positions: impl Iterator<Item = usize>) {
    let sels = Selections::new(positions.map(Selection::cursor).collect()).unwrap();
    doc.set_selections(sels).unwrap();
}

fn big_file(c: &mut Criterion) {
    let bytes = corpus(BIG).into_bytes();
    let mut g = c.benchmark_group("100mb");
    g.sample_size(10)
        .throughput(Throughput::Bytes(bytes.len() as u64));

    g.bench_function("open (decode + build rope)", |b| {
        b.iter(|| Document::from_bytes(black_box(&bytes)).unwrap())
    });

    let doc = Document::from_bytes(&bytes).unwrap();
    g.bench_function("save (encode)", |b| b.iter(|| black_box(doc.to_bytes())));

    let middle = doc.buffer().len_chars() / 2;
    g.bench_function("type 1 char mid-file", |b| {
        b.iter_batched(
            || {
                let mut d = doc.clone(); // rope clone shares structure: O(1)
                execute(&mut d, Command::SetCursor(middle)).unwrap();
                d
            },
            |mut d| execute(&mut d, Command::Type("x".into())).unwrap(),
            BatchSize::LargeInput,
        )
    });

    let mid_line = doc.buffer().len_lines() / 2;
    g.bench_function("goto line:col mid-file", |b| {
        b.iter(|| {
            doc.buffer().char_at(black_box(LineCol {
                line: mid_line,
                col: 20,
            }))
        })
    });
    g.finish();
}

fn many_cursors(c: &mut Criterion) {
    let text = "    let value = compute(\"héllo\", 42);\n".repeat(CURSORS);
    let mut doc = Document::new(&text);
    let starts: Vec<usize> = (0..CURSORS)
        .map(|l| doc.buffer().char_at(LineCol { line: l, col: 4 }))
        .collect();
    with_cursors(&mut doc, starts.iter().copied());

    let mut g = c.benchmark_group("10k cursors");
    g.throughput(Throughput::Elements(CURSORS as u64));
    for (name, cmd) in [
        ("type", Command::Type("x".into())),
        ("backspace", Command::DeleteBackward),
        (
            "move down",
            Command::Move {
                motion: Motion::Down,
                extend: false,
            },
        ),
        (
            "word right + extend",
            Command::Move {
                motion: Motion::WordRight,
                extend: true,
            },
        ),
    ] {
        g.bench_function(name, |b| {
            b.iter_batched(
                || doc.clone(),
                |mut d| execute(&mut d, cmd.clone()).unwrap(),
                BatchSize::LargeInput,
            )
        });
    }
    let mut edited = doc.clone();
    execute(&mut edited, Command::Type("x".into())).unwrap();
    g.bench_function("undo", |b| {
        b.iter_batched(
            || edited.clone(),
            |mut d| execute(&mut d, Command::Undo).unwrap(),
            BatchSize::LargeInput,
        )
    });
    g.finish();
}

criterion_group!(benches, big_file, many_cursors);
criterion_main!(benches);
