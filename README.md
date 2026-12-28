<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/verdigris-wordmark.svg">
    <img src="docs/brand/verdigris-wordmark-light.svg" alt="Verdigris" width="420">
  </picture>
</p>

<p align="center"><strong>Fast to open. Light to keep open.</strong></p>

<p align="center">
  <img src="docs/screenshots/editor.png" alt="Verdigris editing a Rust file, with git change markers in the gutter" width="900">
</p>

<table>
  <tr>
    <td><img src="docs/screenshots/command-palette.png" alt="Command palette"></td>
    <td><img src="docs/screenshots/source-control.png" alt="Source Control view with changed files"></td>
  </tr>
  <tr>
    <td align="center">Command palette (<code>Ctrl+Shift+P</code>)</td>
    <td align="center">Source Control (<code>Ctrl+Shift+G</code>)</td>
  </tr>
</table>

Verdigris is an open-source code editor for Linux, macOS and Windows, written in Rust: it opens in
about 60 ms, idles at around 27 MB of RAM, and never touches your GPU. (Measured on Linux with
`scripts/measure_ui.py`; see [ADR-0001](docs/adr/0001-ui-framework.md).)

Planned: first-class LSP/DAP, realistic VS Code theme and extension compatibility, and an integrated
AI coding agent sidebar. Brand assets and guidelines: [docs/brand](docs/brand/README.md).

> **Status: pre-alpha.** The core text engine and a headless runner exist; the desktop editor is early
> (`cargo run --release -p verdigris-ui -- <file>`).
> See the [roadmap](docs/ROADMAP.md).

## Architecture

Clean Architecture, enforced by the crate graph:

| Crate | Layer | Depends on |
|---|---|---|
| `verdigris-domain` | Entities: rope buffer, transactions, multi-cursor selections, grapheme-aware navigation, grouped undo/redo | `ropey`, `thiserror`, `unicode-segmentation` only |
| `verdigris-application` | Use cases: `Command` + `execute()`, `open`/`save`, `FileSystem` port | `verdigris-domain`, `thiserror` |
| `verdigris-fs` | Infrastructure: local disk adapter with atomic saves and gitignore-aware listing | `verdigris-application`, `ignore` |
| `verdigris-cli` | Presentation: headless runner | `verdigris-application`, `verdigris-fs` |
| `verdigris-syntax` | Infrastructure: syntax highlighting adapter | `verdigris-application`, `tree-sitter` |
| `verdigris-git` | Infrastructure: version control adapter that runs the system `git` | `verdigris-application` |
| `verdigris-lsp` | Infrastructure: Language Server Protocol client over stdio | `verdigris-application`, `serde_json` |
| `verdigris-ui` | Presentation: desktop editor (iced, CPU renderer) | `verdigris-application`, `verdigris-fs`, `verdigris-syntax`, `verdigris-git`, `verdigris-lsp`, `iced` |

Infrastructure adapters (filesystem, LSP, DAP, extensions, AI providers) implement
ports defined in the application layer. Decisions are recorded in [docs/adr](docs/adr).

## Download

Each [release](https://github.com/koropati/verdigris/releases) ships the desktop editor (`verdigris`) and
the headless runner (`verdigris-cli`):

| Platform | Editor | CLI |
|---|---|---|
| Linux x86_64 | `verdigris-<tag>-x86_64-unknown-linux-gnu.tar.gz` (glibc 2.35+) | `verdigris-cli-<tag>-x86_64-unknown-linux-musl.tar.gz` (static) |
| Windows x64 | `verdigris-<tag>-x86_64-pc-windows-msvc.zip` | `verdigris-cli-<tag>-x86_64-pc-windows-msvc.zip` |
| macOS Apple Silicon | `verdigris-<tag>-aarch64-apple-darwin.tar.gz` | `verdigris-cli-<tag>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `verdigris-<tag>-x86_64-apple-darwin.tar.gz` | `verdigris-cli-<tag>-x86_64-apple-darwin.tar.gz` |

Each archive has a `.sha256` file next to it. macOS binaries are not notarized, so Gatekeeper
may block the first run; `xattr -d com.apple.quarantine verdigris-cli` clears that.

### Language servers

Diagnostics, completion, hover, signature help, Go to Definition (F12), Rename Symbol (F2) and
Format Document (Shift+Alt+F) come from the language server for the file, started the first time
such a file is opened. Install the ones you need and keep them on `PATH`:

| Files | Server | Override |
|---|---|---|
| Rust | `rust-analyzer` (also install the `rust-src` component or package) | `VERDIGRIS_LSP_RUST` |
| Python | `pyright-langserver` (from `pyright`) | `VERDIGRIS_LSP_PYTHON` |
| TypeScript, JavaScript | `typescript-language-server` | `VERDIGRIS_LSP_TYPESCRIPT` |
| Shell | `bash-language-server` | `VERDIGRIS_LSP_BASH` |

The override variables take the full path of a server program.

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
cargo run -p verdigris-cli -- <file> <script-file>
cargo run -p verdigris-cli -- tree <dir> [depth]
```

`tree` lists a folder the way the editor's explorer will: folders first, gitignored entries
flagged `(ignored)` and not expanded, `.git` and friends hidden.

The edited text is printed to stdout; the file changes only if the script says `save`.
The script holds one command per line: editing (`type <text>`, `insert <text>`, `newline`, `backspace`,
`delete`, `backspace-word`, `delete-word`), movement (`left`, `right`, `up`, `down`, `word-left`,
`word-right`, `home`, `end`, `doc-start`, `doc-end`, each with a `select-` variant), `select-all`,
`select-line`, cursors (`goto <pos>`, `cursor <pos>`, where `<pos>` is a char offset or a 1-based
`<line>:<col>`), `undo`, `redo` and `save`. Run `verdigris-cli` without arguments for the full syntax.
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

The editor's icons are [Codicons](https://github.com/microsoft/vscode-codicons) by Microsoft, used
unmodified under [CC BY 4.0](crates/verdigris-ui/assets/CODICONS-LICENSE.md). The default colors follow
VS Code's "Dark Modern" theme.
