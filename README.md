# Oxide

A lightweight, cross-platform code editor written in Rust.

Goals: cold start under 150 ms, idle memory under 80 MB, no GPU work while idle,
first-class LSP/DAP, realistic VS Code extension compatibility, and an integrated
AI coding agent sidebar.

> **Status: pre-alpha.** The core text engine and a headless runner exist; the desktop editor is early
> (`cargo run --release -p oxide-ui -- <file>`).
> See the [roadmap](docs/ROADMAP.md).

## Architecture

Clean Architecture, enforced by the crate graph:

| Crate | Layer | Depends on |
|---|---|---|
| `oxide-domain` | Entities: rope buffer, transactions, multi-cursor selections, grapheme-aware navigation, grouped undo/redo | `ropey`, `thiserror`, `unicode-segmentation` only |
| `oxide-application` | Use cases: `Command` + `execute()`, `open`/`save`, `FileSystem` port | `oxide-domain`, `thiserror` |
| `oxide-fs` | Infrastructure: local disk adapter with atomic saves and gitignore-aware listing | `oxide-application`, `ignore` |
| `oxide-cli` | Presentation: headless runner | `oxide-application`, `oxide-fs` |
| `oxide-ui` | Presentation: desktop editor (iced, CPU renderer) | `oxide-application`, `oxide-fs`, `iced` |

Infrastructure adapters (filesystem, LSP, DAP, extensions, AI providers) implement
ports defined in the application layer. Decisions are recorded in [docs/adr](docs/adr).

## Download

Each [release](https://github.com/koropati/oxide/releases) ships the desktop editor (`oxide`) and
the headless runner (`oxide-cli`):

| Platform | Editor | CLI |
|---|---|---|
| Linux x86_64 | `oxide-<tag>-x86_64-unknown-linux-gnu.tar.gz` (glibc 2.35+) | `oxide-cli-<tag>-x86_64-unknown-linux-musl.tar.gz` (static) |
| Windows x64 | `oxide-<tag>-x86_64-pc-windows-msvc.zip` | `oxide-cli-<tag>-x86_64-pc-windows-msvc.zip` |
| macOS Apple Silicon | `oxide-<tag>-aarch64-apple-darwin.tar.gz` | `oxide-cli-<tag>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `oxide-<tag>-x86_64-apple-darwin.tar.gz` | `oxide-cli-<tag>-x86_64-apple-darwin.tar.gz` |

Each archive has a `.sha256` file next to it. macOS binaries are not notarized, so Gatekeeper
may block the first run; `xattr -d com.apple.quarantine oxide-cli` clears that.

## Build & test

Requires Rust 1.88 or newer.

```sh
scripts/check.sh           # fmt + clippy + tests, the gate before every push
scripts/check.sh --quick   # core crates only, skips the UI
```

CI runs on demand (Actions → CI → Run workflow). Every release tests the core crates and
builds binaries on Linux, Windows and macOS.

## Headless runner

```sh
cargo run -p oxide-cli -- <file> <script-file>
cargo run -p oxide-cli -- tree <dir> [depth]
```

`tree` lists a folder the way the editor's explorer will: folders first, gitignored entries
flagged `(ignored)` and not expanded, `.git` and friends hidden.

The edited text is printed to stdout; the file changes only if the script says `save`.
The script holds one command per line: editing (`type <text>`, `insert <text>`, `newline`, `backspace`,
`delete`, `backspace-word`, `delete-word`), movement (`left`, `right`, `up`, `down`, `word-left`,
`word-right`, `home`, `end`, `doc-start`, `doc-end`, each with a `select-` variant), `select-all`,
`select-line`, cursors (`goto <pos>`, `cursor <pos>`, where `<pos>` is a char offset or a 1-based
`<line>:<col>`), `undo`, `redo` and `save`. Run `oxide-cli` without arguments for the full syntax.
For example, this adds `;` to the end of lines 2 and 3 at once:

```
goto 2:999
cursor 3:999
insert ;
save
```

Saves are atomic and keep the file's BOM and line endings byte for byte.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
