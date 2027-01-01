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
about 60 ms, shows a file you click in about 15 ms, idles at around 27 MB of RAM, and never touches
your GPU. (Measured on Linux with `scripts/measure_ui.py` and `--bench-open`; see
[ADR-0001](docs/adr/0001-ui-framework.md).)

It looks and behaves like VS Code (same layout, shortcuts, themes and `settings.json` keys), but it
is a ground-up rewrite in Rust, aiming to be faster and to use a fraction of the memory.
Brand assets and guidelines: [docs/brand](docs/brand/README.md).

> **Status: alpha.** Usable for day-to-day editing; debugging (DAP), AI agent tools and
> extensions beyond themes are still to come. See the [roadmap](docs/ROADMAP.md).

## What works today

- **Editing:**
  - PageUp/PageDown a screen at a time (Shift to select), the view keeping the cursor in place;
    Ctrl+Up/Down and Alt+PageUp/PageDown scroll without moving it, Ctrl+PageUp/PageDown switch editors;
    double-click selects a word, triple-click the line (dragging on from either goes by words or lines);
    drag a selection to move it (Ctrl to copy);
  - multi-cursor: Alt+Click, Ctrl+D, Ctrl+Shift+L, Add Cursor Above/Below, cursors at line ends
    (Shift+Alt+I), column selection (Shift+Alt+drag, or Column Selection Mode with Shift+Arrows and plain drags); Expand/Shrink Selection (Shift+Alt+Right/Left, following the syntax tree and the language server's selection ranges);
    Cursor Undo / Redo (Ctrl+U / Ctrl+Shift+U);
  - line commands: move, copy, delete, comment, indent/outdent (Ctrl+] / Ctrl+[), insert line
    below/above (Ctrl+Enter / Ctrl+Shift+Enter), sort, join, upper/lower/title case;
  - indentation detected per file (tabs or spaces, and how many), changeable from the status bar
    with Convert Indentation; line endings switchable there (LF/CRLF);
  - Enter keeps the indentation, indents after `{`, `(`, `[` and `:`, opens `{}` onto its own lines, continues `///`, `//!` and `/** */` comments, and moves `else:`/`elif`/`except`/`finally` out of their block;
    a closing bracket typed first on a line goes back to its opener's indentation;
  - brackets: auto-closing, pair colorization, matching at every cursor, Go to Bracket (Ctrl+Shift+\\);
  - highlighted occurrences of the word or selection under the cursor;
  - Find/Replace with regular expressions (Alt+C / Alt+W / Alt+R, `$1` in replacements), Find in
    Selection (Alt+L), Preserve Case (Alt+P), history for the query and the replacement (Up/Down), Go to Line, grouped undo;
  - word wrap (Alt+Z, `editor.wordWrap`: on, wordWrapColumn, bounded), with Up/Down moving by the
    rows on screen;
  - code folding (Ctrl+Shift+[ / ], gutter clicks, Fold All; by the language server's folding ranges, else by indentation; chevrons with `editor.showFoldingControls`; remembered per folder), sticky scroll
    (in syntax colors, from the language server's symbols when it has them),
    indent guides (the cursor's block highlighted), `editor.cursorStyle`, `editor.fontSize`, `editor.lineNumbers` (on, off,
    relative, interval) and `editor.renderWhitespace`.
- **Workbench:** New Window (Ctrl+Shift+N), Open File (Ctrl+O) or drop files on the window, Open Folder, Open Recent (Ctrl+R),
  Explorer (New File, New Folder, Rename, Delete to the trash or permanently, Collapse, Copy Path, Cut/Copy/Paste files, also on right-click; drag and drop to move, confirmed as in VS Code; arrows, Enter, F2 and Delete in the tree; the active file revealed as you switch, `explorer.autoReveal`) with
  OUTLINE (with a filter and Sort By position, name or category) and TIMELINE sections, breadcrumbs with the symbols around the cursor (a click reveals the folder, or lists the symbols beside one), tabs that follow their files on disk (reloaded when changed, marked
  "(deleted)" when removed; middle-click, pinned tabs (Ctrl+K Shift+Enter, kept per folder), preview tabs (italic, from an Explorer click), right-click menus on tabs, Explorer entries and the text, Close All/Others/to the Right/Saved, Reopen Closed Editor
  with Ctrl+Shift+T), split editors (resized by dragging the line between them), Quick Open (Ctrl+P; `node_modules` left out, as VS Code's `search.exclude`), Command Palette (Ctrl+Shift+P),
  workspace Search and Replace (with Match Case, Whole Word, regex, files to include/exclude, query and replace history on Up/Down), Markdown and image previews, an integrated terminal (several, split side by side with Ctrl+Shift+5, a right-click menu), Settings
  (Ctrl+,, with a folder's `.vscode/settings.json` applied over yours), window zoom (Ctrl+= / Ctrl+-, `window.zoomLevel`) and sessions restored per folder (split groups with their sizes and every tab's scroll position included; the window reopens at its last size, maximized if it was), unsaved
  changes and untitled files included (hot exit).
- **Languages:** tree-sitter highlighting, word-based suggestions in any file, and through language
  servers: diagnostics (F8 / Shift+F8
  walks them across files, Alt+F8 within one), completion,
  hover, signature help, Go to / Peek Definition (F12 or Ctrl+Click / Alt+F12), Type Definition, Implementations (Ctrl+F12), references (a list, or the REFERENCES panel with Shift+Alt+F12), symbols in the file (Ctrl+Shift+O) and the
  workspace (Ctrl+T), Quick Fix and refactorings (Ctrl+.), rename and formatting (also on save with
  `editor.formatOnSave`).
- **Git:** status in the Explorer, gutter markers, Source Control (stage, commit, discard after a confirmation; also on right-click), branches,
  pull/push/sync, stash (with an optional message, pop, apply, drop), Stage / Revert Selected Ranges (Ctrl+K Ctrl+Alt+S / Ctrl+K Ctrl+R), side-by-side diffs, Timeline.
- **Keys:** VS Code's shortcuts and `Ctrl+K` chords (Ctrl+K Ctrl+O, Ctrl+K Ctrl+0, Ctrl+K Ctrl+W...),
  and your own: the Keyboard Shortcuts editor (Ctrl+K Ctrl+S) lists every command with its keys and
  binds (chords too: press the keys, then Enter), removes or resets them, or edit `keybindings.json` with VS Code's command ids.
- **VS Code themes and icon themes:** the built-in themes, `.vsix` files, and Open VSX.
- **AI:** a chat side bar (Anthropic or any OpenAI-compatible server) and a Claude Code panel.

## Architecture

Clean Architecture, enforced by the crate graph:

| Crate | Layer | Depends on |
|---|---|---|
| `verdigris-domain` | Entities: rope buffer, transactions, multi-cursor selections, grapheme-aware navigation, grouped undo/redo | `ropey`, `thiserror`, `unicode-segmentation` only |
| `verdigris-application` | Use cases: `Command` + `execute()`, `open`/`save`, `FileSystem` port | `verdigris-domain`, `thiserror`, `regex` |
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

From a terminal, `verdigris .` opens the current folder (or `verdigris path/to/file`) and gives the
terminal back at once, as `code .` does; `verdigris --wait` (`-w`) keeps it until the window closes,
for example as `git`'s editor.

### Language servers

Diagnostics, completion, hover, signature help, Go to Definition (F12), Rename Symbol (F2),
Quick Fix (Ctrl+.), Go to Symbol in Workspace (Ctrl+T) and Format Document (Shift+Alt+F) come from the language server for the file, started the first time
such a file is opened. Install the ones you need and keep them on `PATH`:

| Files | Server | Override |
|---|---|---|
| Rust | `rust-analyzer` (also install the `rust-src` component or package) | `VERDIGRIS_LSP_RUST` |
| Python | `pyright-langserver` (from `pyright`) | `VERDIGRIS_LSP_PYTHON` |
| TypeScript, JavaScript | `typescript-language-server` | `VERDIGRIS_LSP_TYPESCRIPT` |
| Shell | `bash-language-server` | `VERDIGRIS_LSP_BASH` |
| C, C++ | `clangd` | `VERDIGRIS_LSP_C` |
| Go | `gopls` | `VERDIGRIS_LSP_GO` |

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

## Buy me a coffee

Verdigris exists because a code editor shouldn't need a gigabyte of RAM to open a text file. Every
feature here, from the rope buffer to the LSP client to the VS Code themes, is written, profiled and
re-measured so that the editor stays fast on any laptop.

If Verdigris saved you some memory, some waiting, or made you smile because it opened before you let
go of the mouse, please consider buying me a coffee. It keeps the late-night commits coming, and it
tells me people want a fast, open, VS Code-compatible editor built this way.

<p align="center">
  <img src="docs/donate/qris-wokdev.webp" alt="QRIS code for donations to WOKDEV" width="280">
</p>

Scan the code with any QRIS-enabled app: Indonesian mobile banking and e-wallets such as GoPay, OVO,
DANA and ShopeePay. Any amount helps.

Downloaded it, forked it, or built something on top of it? A coffee and a star on GitHub are the two
best ways to say thanks, and to keep this project moving.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.

The editor's icons are [Codicons](https://github.com/microsoft/vscode-codicons) by Microsoft, used
unmodified under [CC BY 4.0](crates/verdigris-ui/assets/CODICONS-LICENSE.md). The default colors follow
VS Code's "Dark Modern" theme.
