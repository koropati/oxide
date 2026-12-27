# Oxide

A lightweight, cross-platform code editor written in Rust.

Goals: cold start under 150 ms, idle memory under 80 MB, no GPU work while idle,
first-class LSP/DAP, realistic VS Code extension compatibility, and an integrated
AI coding agent sidebar.

> **Status: pre-alpha.** The core text engine and a headless runner exist; there is no GUI yet.
> See the [roadmap](docs/ROADMAP.md).

## Architecture

Clean Architecture, enforced by the crate graph:

| Crate | Layer | Depends on |
|---|---|---|
| `oxide-domain` | Entities: rope buffer, transactions, multi-cursor selections, undo/redo | `ropey`, `thiserror` only |
| `oxide-application` | Use cases: `Command` + `execute()`, `open`/`save`, `FileSystem` port | `oxide-domain`, `thiserror` |
| `oxide-fs` | Infrastructure: local disk adapter with atomic saves | `oxide-application` |
| `oxide-cli` | Presentation: headless runner | `oxide-application`, `oxide-fs` |

Infrastructure adapters (filesystem, LSP, DAP, extensions, AI providers) implement
ports defined in the application layer. Decisions are recorded in [docs/adr](docs/adr).

## Build & test

Requires Rust 1.88 or newer.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Headless runner

```sh
cargo run -p oxide-cli -- <file> <script-file>
```

The edited text is printed to stdout; the file changes only if the script says `save`.
The script holds one command per line (`insert <text>`, `newline`, `backspace`, `delete`, `left`,
`right`, `select-left`, `select-right`, `goto <offset>`, `cursor <offset>`, `undo`, `redo`, `save`).
Run `oxide-cli` without arguments for the full syntax. For example, this adds `;` at two places at once:

```
goto 25
cursor 39
insert ;
save
```

Saves are atomic and keep the file's BOM and line endings byte for byte.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
