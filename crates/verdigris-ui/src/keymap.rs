//! VS Code's user `keybindings.json` and key chords (`Ctrl+K Ctrl+O`): key
//! strings as VS Code writes them, its command ids, and the default chords.
//! Single-key defaults stay in `shortcut_action`; bindings here are looked up
//! first, so a user's binding wins over them.

use std::path::Path;

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};
use serde_json::Value;

use crate::{Action, StashPick};

/// One key press with its modifiers, normalized as VS Code names keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stroke {
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
    key: String,
}

impl Stroke {
    /// The stroke of a key event; `None` for a modifier pressed on its own.
    pub fn from_event(key: &Key, m: Modifiers) -> Option<Self> {
        let key = match key {
            Key::Character(c) => unshift(&c.to_lowercase()).to_string(),
            Key::Named(named) => named_key(*named)?.to_string(),
            Key::Unidentified => return None,
        };
        Some(Self {
            ctrl: m.control(),
            shift: m.shift(),
            alt: m.alt(),
            meta: m.logo(),
            key,
        })
    }

    /// `ctrl+shift+k`, `cmd+k`, `f8`... `cmd`/`meta`/`win` are the logo key.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        // The key is after the last `+`, which may itself be the key (`ctrl++`).
        let (mods, key) = match text.strip_suffix("++") {
            Some(mods) => (mods, "+"),
            None => text.rsplit_once('+').unwrap_or(("", &text)),
        };
        let mut stroke = Self {
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
            key: unshift(key).to_string(),
        };
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            match m {
                "ctrl" => stroke.ctrl = true,
                "shift" => stroke.shift = true,
                "alt" | "option" => stroke.alt = true,
                "cmd" | "meta" | "win" | "super" => stroke.meta = true,
                _ => return None,
            }
        }
        (!stroke.key.is_empty()).then_some(stroke)
    }

    /// As keybindings.json writes it: `ctrl+shift+k`.
    pub fn json(&self) -> String {
        let mut parts = Vec::new();
        for (on, name) in [
            (self.ctrl, "ctrl"),
            (self.shift, "shift"),
            (self.alt, "alt"),
            (self.meta, "cmd"),
        ] {
            if on {
                parts.push(name);
            }
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// As VS Code shows it: `Ctrl+K`.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.shift, "Shift"),
            (self.alt, "Alt"),
            (
                self.meta,
                if cfg!(target_os = "macos") {
                    "Cmd"
                } else {
                    "Meta"
                },
            ),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.push(self.key.to_uppercase());
        parts.join("+")
    }
}

/// The unshifted key of a US-layout symbol, so `ctrl+shift+[` matches a key
/// event that reports `{`.
fn unshift(key: &str) -> &str {
    match key {
        "{" => "[",
        "}" => "]",
        "+" => "=",
        "_" => "-",
        "|" => "\\",
        ":" => ";",
        "\"" => "'",
        "<" => ",",
        ">" => ".",
        "?" => "/",
        "~" => "`",
        other => other,
    }
}

fn named_key(named: Named) -> Option<&'static str> {
    Some(match named {
        Named::Enter => "enter",
        Named::Escape => "escape",
        Named::Tab => "tab",
        Named::Space => "space",
        Named::Backspace => "backspace",
        Named::Delete => "delete",
        Named::Insert => "insert",
        Named::ArrowUp => "up",
        Named::ArrowDown => "down",
        Named::ArrowLeft => "left",
        Named::ArrowRight => "right",
        Named::Home => "home",
        Named::End => "end",
        Named::PageUp => "pageup",
        Named::PageDown => "pagedown",
        Named::F1 => "f1",
        Named::F2 => "f2",
        Named::F3 => "f3",
        Named::F4 => "f4",
        Named::F5 => "f5",
        Named::F6 => "f6",
        Named::F7 => "f7",
        Named::F8 => "f8",
        Named::F9 => "f9",
        Named::F10 => "f10",
        Named::F11 => "f11",
        Named::F12 => "f12",
        _ => return None,
    })
}

/// VS Code's command ids for what Verdigris can do.
const COMMANDS: &[(&str, Action)] = &[
    ("workbench.action.files.newUntitledFile", Action::NewFile),
    ("workbench.action.newWindow", Action::NewWindow),
    ("workbench.action.files.openFile", Action::OpenFile),
    ("workbench.action.files.openFolder", Action::OpenFolder),
    ("workbench.action.openRecent", Action::OpenRecent),
    ("workbench.action.files.save", Action::Save),
    ("workbench.action.files.saveAs", Action::SaveAs),
    ("workbench.action.files.revert", Action::RevertFile),
    ("workbench.action.closeActiveEditor", Action::CloseTab),
    ("workbench.action.closeAllEditors", Action::CloseAllEditors),
    (
        "workbench.action.closeOtherEditors",
        Action::CloseOtherEditors,
    ),
    (
        "workbench.action.closeEditorsToTheRight",
        Action::CloseEditorsToRight,
    ),
    (
        "workbench.action.closeUnmodifiedEditors",
        Action::CloseSavedEditors,
    ),
    (
        "workbench.action.reopenClosedEditor",
        Action::ReopenClosedEditor,
    ),
    ("workbench.action.nextEditor", Action::NextTab),
    ("scrollLineUp", Action::Scroll { rows: -1 }),
    ("scrollLineDown", Action::Scroll { rows: 1 }),
    ("scrollPageUp", Action::Scroll { rows: -1000 }),
    ("scrollPageDown", Action::Scroll { rows: 1000 }),
    ("workbench.action.previousEditor", Action::PrevTab),
    ("undo", Action::Undo),
    ("redo", Action::Redo),
    ("editor.action.clipboardCutAction", Action::Cut),
    ("editor.action.clipboardCopyAction", Action::Copy),
    ("editor.action.clipboardPasteAction", Action::Paste),
    ("editor.action.selectAll", Action::SelectAll),
    ("expandLineSelection", Action::SelectLine),
    (
        "workbench.action.toggleSidebarVisibility",
        Action::ToggleSidebar,
    ),
    (
        "workbench.action.toggleSidebarPosition",
        Action::ToggleSidebarPosition,
    ),
    ("workbench.action.togglePanel", Action::TogglePanel),
    (
        "workbench.action.toggleAuxiliaryBar",
        Action::ToggleSecondarySidebar,
    ),
    (
        "workbench.action.toggleStatusbarVisibility",
        Action::ToggleStatusBar,
    ),
    (
        "workbench.action.terminal.toggleTerminal",
        Action::ToggleTerminal,
    ),
    ("workbench.action.terminal.new", Action::NewTerminal),
    ("workbench.action.terminal.kill", Action::KillTerminal),
    ("workbench.action.terminal.split", Action::SplitTerminal),
    ("workbench.view.explorer", Action::ShowExplorer),
    ("workbench.view.search", Action::ShowSearch),
    ("workbench.action.findInFiles", Action::ShowSearch),
    ("workbench.view.scm", Action::ShowSourceControl),
    ("workbench.view.extensions", Action::ShowExtensions),
    ("workbench.action.chat.open", Action::ShowChat),
    ("workbench.action.quickOpen", Action::QuickOpen),
    ("workbench.action.showCommands", Action::CommandPalette),
    ("workbench.action.gotoLine", Action::GoToLine),
    ("workbench.action.gotoSymbol", Action::GoToSymbol),
    (
        "workbench.action.showAllSymbols",
        Action::GoToWorkspaceSymbol,
    ),
    ("workbench.action.selectTheme", Action::ColorTheme),
    ("workbench.action.selectIconTheme", Action::FileIconTheme),
    ("workbench.action.openSettings", Action::OpenSettings),
    (
        "workbench.action.openSettingsJson",
        Action::OpenSettingsJson,
    ),
    (
        "workbench.action.openGlobalKeybindingsFile",
        Action::OpenKeybindingsJson,
    ),
    (
        "workbench.action.openGlobalKeybindings",
        Action::OpenKeyboardShortcuts,
    ),
    ("workbench.action.splitEditor", Action::SplitRight),
    ("workbench.action.splitEditorDown", Action::SplitDown),
    (
        "workbench.action.focusFirstEditorGroup",
        Action::FocusGroup(0),
    ),
    (
        "workbench.action.focusSecondEditorGroup",
        Action::FocusGroup(1),
    ),
    (
        "workbench.action.focusThirdEditorGroup",
        Action::FocusGroup(2),
    ),
    (
        "workbench.action.focusFourthEditorGroup",
        Action::FocusGroup(3),
    ),
    ("editor.action.toggleWordWrap", Action::ToggleWordWrap),
    ("workbench.action.zoomIn", Action::ZoomIn),
    ("workbench.action.zoomOut", Action::ZoomOut),
    ("workbench.action.zoomReset", Action::ZoomReset),
    ("markdown.showPreview", Action::OpenPreview),
    ("markdown.showPreviewToSide", Action::OpenPreviewSide),
    ("actions.find", Action::Find),
    ("editor.action.startFindReplaceAction", Action::Replace),
    ("editor.action.nextMatchFindAction", Action::FindNext),
    ("editor.action.previousMatchFindAction", Action::FindPrev),
    ("editor.action.commentLine", Action::ToggleComment),
    ("editor.action.deleteLines", Action::DeleteLine),
    ("editor.action.moveLinesUpAction", Action::MoveLineUp),
    ("editor.action.moveLinesDownAction", Action::MoveLineDown),
    ("editor.action.copyLinesUpAction", Action::CopyLineUp),
    ("editor.action.copyLinesDownAction", Action::CopyLineDown),
    (
        "editor.action.addSelectionToNextFindMatch",
        Action::AddNextOccurrence,
    ),
    (
        "editor.action.selectHighlights",
        Action::SelectAllOccurrences,
    ),
    ("editor.action.jumpToBracket", Action::JumpToBracket),
    ("editor.action.insertCursorAbove", Action::AddCursorAbove),
    ("editor.action.insertCursorBelow", Action::AddCursorBelow),
    (
        "editor.action.insertCursorAtEndOfEachLineSelected",
        Action::CursorsAtLineEnds,
    ),
    ("editor.action.insertLineAfter", Action::InsertLineBelow),
    ("editor.action.insertLineBefore", Action::InsertLineAbove),
    ("editor.action.transformToUppercase", Action::UpperCase),
    ("editor.action.transformToLowercase", Action::LowerCase),
    ("editor.action.transformToTitlecase", Action::TitleCase),
    (
        "editor.action.sortLinesAscending",
        Action::SortLinesAscending,
    ),
    (
        "editor.action.sortLinesDescending",
        Action::SortLinesDescending,
    ),
    ("editor.action.joinLines", Action::JoinLines),
    ("editor.action.indentLines", Action::IndentLines),
    ("editor.action.smartSelect.expand", Action::ExpandSelection),
    ("cursorUndo", Action::CursorUndo),
    ("editor.action.smartSelect.shrink", Action::ShrinkSelection),
    ("editor.action.outdentLines", Action::OutdentLines),
    (
        "editor.action.triggerParameterHints",
        Action::TriggerParameterHints,
    ),
    ("editor.fold", Action::Fold),
    ("editor.unfold", Action::Unfold),
    ("editor.foldAll", Action::FoldAll),
    ("editor.unfoldAll", Action::UnfoldAll),
    ("editor.action.formatDocument", Action::FormatDocument),
    ("editor.action.revealDefinition", Action::GoToDefinition),
    ("editor.action.peekDefinition", Action::PeekDefinition),
    (
        "editor.action.goToTypeDefinition",
        Action::GoToTypeDefinition,
    ),
    (
        "editor.action.goToImplementation",
        Action::GoToImplementation,
    ),
    ("editor.action.goToReferences", Action::FindReferences),
    ("references-view.findReferences", Action::FindAllReferences),
    ("editor.action.rename", Action::RenameSymbol),
    ("editor.action.quickFix", Action::QuickFix),
    (
        "editor.action.marker.nextInFiles",
        Action::Problem {
            forward: true,
            in_files: true,
        },
    ),
    (
        "editor.action.marker.prevInFiles",
        Action::Problem {
            forward: false,
            in_files: true,
        },
    ),
    (
        "editor.action.marker.next",
        Action::Problem {
            forward: true,
            in_files: false,
        },
    ),
    (
        "editor.action.marker.prev",
        Action::Problem {
            forward: false,
            in_files: false,
        },
    ),
    ("git.checkout", Action::GitCheckout),
    ("git.branch", Action::GitCreateBranch),
    ("git.pull", Action::GitPull),
    ("git.push", Action::GitPush),
    ("git.fetch", Action::GitFetch),
    ("git.sync", Action::GitSync),
    ("git.cleanAll", Action::GitDiscardAll),
    ("git.stageSelectedRanges", Action::GitStageSelectedRanges),
    ("workbench.action.pinEditor", Action::PinEditor),
    ("cursorRedo", Action::CursorRedo),
    (
        "editor.action.toggleColumnSelection",
        Action::ToggleColumnSelection,
    ),
    (
        "workbench.files.action.showActiveFileInExplorer",
        Action::RevealActiveFile,
    ),
    ("workbench.action.unpinEditor", Action::UnpinEditor),
    ("git.revertSelectedRanges", Action::GitRevertSelectedRanges),
    ("git.stash", Action::GitStash { untracked: false }),
    (
        "git.stashIncludeUntracked",
        Action::GitStash { untracked: true },
    ),
    ("git.stashPopLatest", Action::GitStashLatest(StashPick::Pop)),
    (
        "git.stashApplyLatest",
        Action::GitStashLatest(StashPick::Apply),
    ),
    ("git.stashPop", Action::GitStashPick(StashPick::Pop)),
    ("git.stashApply", Action::GitStashPick(StashPick::Apply)),
    ("git.stashDrop", Action::GitStashPick(StashPick::Drop)),
    ("explorer.newFile", Action::ExplorerNewFile),
    ("explorer.newFolder", Action::ExplorerNewFolder),
    ("renameFile", Action::ExplorerRename),
    ("moveFileToTrash", Action::ExplorerDelete),
    ("deleteFile", Action::ExplorerDeletePermanently),
    (
        "workbench.files.action.collapseExplorerFolders",
        Action::ExplorerCollapse,
    ),
    ("copyFilePath", Action::CopyPath),
    ("copyRelativeFilePath", Action::CopyRelativePath),
];

pub fn command(id: &str) -> Option<Action> {
    COMMANDS.iter().find(|(c, _)| *c == id).map(|(_, a)| *a)
}

/// The VS Code command id of `action`, if it has one.
pub fn id_of(action: Action) -> Option<&'static str> {
    COMMANDS.iter().find(|(_, a)| *a == action).map(|(c, _)| *c)
}

/// `keybindings.json` with one more binding, added as text before its final
/// `]` so the user's comments and layout stay as they are.
pub fn append_binding(text: &str, key: &str, id: &str) -> String {
    let entry = format!("  {{ \"key\": \"{key}\", \"command\": \"{id}\" }}");
    let Some(end) = text.rfind(']') else {
        return format!("[\n{entry}\n]\n");
    };
    // A comma unless the list is empty so far (ignoring comments).
    let before = &text[..end];
    let last = strip_comments(before).trim_end().chars().last();
    let comma = if matches!(last, Some('[') | Some(',')) {
        ""
    } else {
        ","
    };
    format!("{}{comma}\n{entry}\n{}", before.trim_end(), &text[end..])
}

/// A shown key label (`Ctrl+K Ctrl+S`) as keybindings.json writes it.
pub fn key_json(label: &str) -> Option<String> {
    let strokes = strokes(&label.replace(',', " "), false)?;
    Some(
        strokes
            .iter()
            .map(Stroke::json)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// keybindings.json without the user's entries for `id` (bindings and
/// `-id` removals), cut out as text so the rest stays as written: VS Code's
/// Reset Keybinding.
pub fn reset_bindings(text: &str, id: &str) -> String {
    let removal = format!("-{id}");
    let mut out = text.to_string();
    // From the end, so earlier spans stay where they are.
    for span in entry_spans(text).into_iter().rev() {
        let Ok(entry) = verdigris_extensions::parse_jsonc(&text[span.clone()]) else {
            continue;
        };
        let command = entry["command"].as_str();
        if command != Some(id) && command != Some(removal.as_str()) {
            continue;
        }
        let (mut start, mut end) = (span.start, span.end);
        let after = &out[end..];
        let gap = after.len() - after.trim_start().len();
        if after[gap..].starts_with(',') {
            end += gap + 1;
        } else {
            // The last entry: the comma before it goes instead.
            let before = out[..start].trim_end();
            if before.ends_with(',') {
                start = before.len() - 1;
            }
        }
        // Its whole line when nothing else is on it.
        let line_start = out[..start].rfind('\n').map_or(0, |i| i + 1);
        let rest = &out[end..];
        let line_end = rest.find('\n').map_or(out.len(), |i| end + i + 1);
        if out[line_start..start].trim().is_empty() && out[end..line_end].trim().is_empty() {
            (start, end) = (line_start, line_end);
        }
        out.replace_range(start..end, "");
    }
    out
}

/// Byte ranges of the `{ ... }` entries of the top-level list, skipping
/// strings and comments.
fn entry_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let (mut depth, mut open) = (0usize, 0usize);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                while let Some((_, c)) = chars.next() {
                    match c {
                        '\\' => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek().is_some_and(|(_, c)| *c == '/') => {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek().is_some_and(|(_, c)| *c == '*') => {
                chars.next();
                let mut prev = ' ';
                for (_, c) in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            '[' | '{' => {
                if c == '{' && depth == 1 {
                    open = i;
                }
                depth += 1;
            }
            ']' | '}' => {
                depth = depth.saturating_sub(1);
                if c == '}' && depth == 1 {
                    spans.push(open..i + 1);
                }
            }
            _ => {}
        }
    }
    spans
}

/// `text` with `//` and `/* */` comments blanked out (strings kept).
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        match (c, in_string, chars.peek()) {
            ('"', _, _) => {
                in_string = !in_string;
                out.push(c);
            }
            ('\\', true, Some(_)) => {
                out.push(c);
                out.extend(chars.next());
            }
            ('/', false, Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', false, Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// VS Code's default chords (`Ctrl+K` then a key; `Cmd+K` on macOS).
const CHORDS: &[(&str, &str, Action)] = &[
    ("ctrl+k", "ctrl+o", Action::OpenFolder),
    ("ctrl+k", "ctrl+0", Action::FoldAll),
    ("ctrl+k", "ctrl+j", Action::UnfoldAll),
    ("ctrl+k", "ctrl+[", Action::Fold),
    ("ctrl+k", "ctrl+]", Action::Unfold),
    ("ctrl+k", "ctrl+w", Action::CloseAllEditors),
    ("ctrl+k", "u", Action::CloseSavedEditors),
    ("ctrl+k", "ctrl+t", Action::ColorTheme),
    ("ctrl+k", "ctrl+s", Action::OpenKeyboardShortcuts),
    ("ctrl+k", "ctrl+c", Action::ToggleComment),
    ("ctrl+k", "ctrl+u", Action::ToggleComment),
    ("ctrl+k", "ctrl+f", Action::FormatDocument),
    ("ctrl+k", "v", Action::OpenPreviewSide),
    ("ctrl+k", "p", Action::CopyPath),
    ("ctrl+k", "ctrl+shift+c", Action::CopyRelativePath),
    ("ctrl+k", "ctrl+alt+s", Action::GitStageSelectedRanges),
    ("ctrl+k", "ctrl+r", Action::GitRevertSelectedRanges),
    // VS Code's Pin, or Unpin on a pinned tab.
    ("ctrl+k", "shift+enter", Action::PinEditor),
];

/// Bindings, latest winning: VS Code's chords, then the user's in file order.
/// `None` is a `-command` entry: it frees its key from the defaults.
#[derive(Debug, Default)]
pub struct Keymap {
    bindings: Vec<(Vec<Stroke>, Option<Action>)>,
    /// Where the user's bindings start in `bindings` (VS Code's chords come first).
    user_from: usize,
    /// `-command` entries: where in `bindings` the command lost its keys.
    removed: Vec<(usize, Action)>,
}

/// What a key press did.
#[derive(Debug, PartialEq)]
pub enum Press {
    Run(Action),
    /// The first key of a chord: waiting for the second (its label).
    Chord(String),
    /// A chord with no command (its label).
    NoChord(String),
    /// Bound to nothing on purpose (`-command`): the default doesn't run.
    Swallowed,
    /// Not ours: the default shortcuts decide.
    Pass,
}

/// `ctrl+k ctrl+o` into strokes; `ctrl` stands for `cmd` on macOS in the
/// defaults, as VS Code's macOS defaults use Cmd.
fn strokes(text: &str, mac_cmd: bool) -> Option<Vec<Stroke>> {
    let strokes: Option<Vec<Stroke>> = text.split_whitespace().map(Stroke::parse).collect();
    let mut strokes = strokes.filter(|s| (1..=2).contains(&s.len()))?;
    if mac_cmd {
        for s in &mut strokes {
            (s.meta, s.ctrl) = (s.ctrl, false);
        }
    }
    Some(strokes)
}

impl Keymap {
    /// VS Code's chords, then `keybindings.json` (JSON with comments) if
    /// given; returns what couldn't be read, one line each.
    // LIMIT: `when` clauses are ignored, so a binding applies everywhere.
    pub fn load(file: Option<&Path>) -> (Self, Vec<String>) {
        let mac = cfg!(target_os = "macos");
        let mut bindings: Vec<(Vec<Stroke>, Option<Action>)> = CHORDS
            .iter()
            .filter_map(|&(a, b, action)| Some((strokes(&format!("{a} {b}"), mac)?, Some(action))))
            .collect();
        let user_from = bindings.len();
        let mut problems = Vec::new();
        let mut removed = Vec::new();
        let text = file.and_then(|f| std::fs::read_to_string(f).ok());
        let entries = match text.as_deref().map(verdigris_extensions::parse_jsonc) {
            None => Vec::new(),
            Some(Ok(Value::Array(entries))) => entries,
            Some(Ok(_)) => {
                problems.push("keybindings.json: expected a list of bindings".into());
                Vec::new()
            }
            Some(Err(e)) => {
                problems.push(format!("keybindings.json: {e}"));
                Vec::new()
            }
        };
        for entry in entries {
            let (Some(key), Some(id)) = (entry["key"].as_str(), entry["command"].as_str()) else {
                continue;
            };
            let Some(keys) = strokes(key, false) else {
                problems.push(format!("keybindings.json: can't read the key \"{key}\""));
                continue;
            };
            match id.strip_prefix('-') {
                Some(id) => {
                    if let Some(action) = command(id) {
                        removed.push((bindings.len(), action));
                    }
                    bindings.push((keys, None));
                }
                None => match command(id) {
                    Some(action) => bindings.push((keys, Some(action))),
                    None => problems.push(format!(
                        "keybindings.json: \"{id}\" isn't a Verdigris command (yet)"
                    )),
                },
            }
        }
        (
            Self {
                bindings,
                user_from,
                removed,
            },
            problems,
        )
    }

    /// The key(s) bound to `action`: the user's latest binding, else VS Code's
    /// chord; `(label, from the user)`. A user's later `-command` makes it
    /// `("", true)`.
    // LIMIT: a removal unbinds the command whatever key it names; VS Code
    // removes only that key, which matters once a command has several.
    pub fn keys_for(&self, action: Action) -> Option<(String, bool)> {
        let bound = self
            .bindings
            .iter()
            .enumerate()
            .rev()
            .find(|(_, (_, a))| *a == Some(action));
        let removed = self.removed.iter().rev().find(|(_, a)| *a == action);
        let (i, (keys, _)) = match (bound, removed) {
            (Some(b), Some(&(r, _))) if r > b.0 => return Some((String::new(), true)),
            (None, Some(_)) => return Some((String::new(), true)),
            (b, _) => b?,
        };
        let label = keys.iter().map(Stroke::label).collect::<Vec<_>>().join(" ");
        Some((label, i >= self.user_from))
    }

    /// A key press, given the first key of a chord if one is pending.
    pub fn press(&self, pending: &mut Option<Stroke>, stroke: Stroke) -> Press {
        if let Some(first) = pending.take() {
            let label = format!("{}, {}", first.label(), stroke.label());
            return match self.find(&[first, stroke]) {
                Some(Some(action)) => Press::Run(action),
                Some(None) => Press::Swallowed,
                None => Press::NoChord(label),
            };
        }
        match self.find(std::slice::from_ref(&stroke)) {
            Some(Some(action)) => return Press::Run(action),
            Some(None) => return Press::Swallowed,
            None => {}
        }
        let starts_chord = self
            .bindings
            .iter()
            .any(|(keys, action)| keys.len() == 2 && keys[0] == stroke && action.is_some());
        if starts_chord {
            let label = stroke.label();
            *pending = Some(stroke);
            return Press::Chord(label);
        }
        Press::Pass
    }

    /// The latest binding of exactly these strokes.
    fn find(&self, keys: &[Stroke]) -> Option<Option<Action>> {
        self.bindings
            .iter()
            .rev()
            .find(|(k, _)| k.as_slice() == keys)
            .map(|(_, a)| *a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(map: &Keymap, pending: &mut Option<Stroke>, key: &str) -> Press {
        let stroke = Stroke::parse(key).unwrap();
        map.press(pending, stroke)
    }

    #[test]
    fn bindings_are_appended_as_text() {
        assert_eq!(
            append_binding("", "ctrl+k", "undo"),
            "[\n  { \"key\": \"ctrl+k\", \"command\": \"undo\" }\n]\n"
        );
        let kept = "// mine\n[\n  // nothing yet\n]\n";
        let added = append_binding(kept, "f9", "redo");
        assert!(
            added.starts_with("// mine\n[\n  // nothing yet\n  {"),
            "{added}"
        );
        assert!(crate::keymap::tests::parses(&added));
        let one = "[ { \"key\": \"a\", \"command\": \"undo\" } /* ] */ ]";
        let two = append_binding(one, "b", "redo");
        assert!(two.contains("} /* ] */,\n  {"), "{two}");
        assert!(crate::keymap::tests::parses(&two));
        assert_eq!(id_of(Action::DeleteLine), Some("editor.action.deleteLines"));
        assert_eq!(
            Stroke::parse("Ctrl+Shift+K").unwrap().json(),
            "ctrl+shift+k"
        );
    }

    pub(crate) fn parses(text: &str) -> bool {
        matches!(verdigris_extensions::parse_jsonc(text), Ok(Value::Array(_)))
    }

    #[test]
    fn key_strings_and_events_agree() {
        let s = Stroke::parse("Ctrl+Shift+[").unwrap();
        let event = Stroke::from_event(
            &Key::Character("{".into()),
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert_eq!(Some(s.clone()), event, "the shifted symbol is its key");
        assert_eq!(s.label(), "Ctrl+Shift+[");
        assert_eq!(Stroke::parse("ctrl++").unwrap().key, "=");
        assert_eq!(
            Stroke::from_event(&Key::Named(Named::F8), Modifiers::ALT),
            Stroke::parse("alt+f8")
        );
        assert_eq!(
            Stroke::from_event(&Key::Named(Named::Shift), Modifiers::SHIFT),
            None
        );
        assert_eq!(Stroke::parse("hyper+k"), None);
        assert_eq!(
            strokes("ctrl+k ctrl+o ctrl+p", false),
            None,
            "at most a chord of two"
        );
        assert_eq!(
            command("editor.action.deleteLines"),
            Some(Action::DeleteLine)
        );
    }

    #[test]
    fn reset_cuts_the_commands_entries_out() {
        let text = r#"[
    // Mine.
    { "key": "alt+d", "command": "editor.action.deleteLines" },
    { "key": "ctrl+e", "command": "workbench.action.quickOpen" /* "}" */ },
    { "key": "ctrl+shift+k", "command": "-editor.action.deleteLines" }
]
"#;
        let reset = reset_bindings(text, "editor.action.deleteLines");
        assert_eq!(
            reset,
            "[\n    // Mine.\n    { \"key\": \"ctrl+e\", \"command\": \"workbench.action.quickOpen\" /* \"}\" */ }\n]\n"
        );
        assert!(parses(&reset));
        assert_eq!(reset_bindings(text, "nothing.here"), text);
        assert_eq!(
            reset_bindings(r#"[{"key": "a", "command": "x"}]"#, "x"),
            "[]"
        );
    }

    #[test]
    fn labels_back_to_json_and_removed_keys() {
        assert_eq!(key_json("Ctrl+Shift+K").as_deref(), Some("ctrl+shift+k"));
        assert_eq!(key_json("Ctrl+K Ctrl+S").as_deref(), Some("ctrl+k ctrl+s"));
        assert_eq!(key_json("Ctrl+K, Ctrl+S").as_deref(), Some("ctrl+k ctrl+s"));
        assert_eq!(key_json(""), None);
        let dir = std::env::temp_dir().join(format!("verdigris-keyrm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keybindings.json");
        let rm = r#"{ "key": "alt+d", "command": "-editor.action.deleteLines" }"#;
        let bind = r#"{ "key": "alt+e", "command": "editor.action.deleteLines" }"#;
        std::fs::write(&file, format!("[{bind}, {rm}]")).unwrap();
        let (map, _) = Keymap::load(Some(&file));
        assert_eq!(
            map.keys_for(Action::DeleteLine),
            Some((String::new(), true))
        );
        // Bound again after the removal: the new keys count.
        std::fs::write(&file, format!("[{rm}, {bind}]")).unwrap();
        let (map, _) = Keymap::load(Some(&file));
        assert_eq!(
            map.keys_for(Action::DeleteLine),
            Some(("Alt+E".into(), true))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn user_bindings_chords_and_removals() {
        let dir = std::env::temp_dir().join(format!("verdigris-keymap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("keybindings.json");
        std::fs::write(
            &file,
            r#"[
                // Comments and trailing commas, as VS Code allows.
                { "key": "ctrl+shift+d", "command": "editor.action.deleteLines" },
                { "key": "ctrl+k ctrl+d", "command": "editor.action.formatDocument" },
                { "key": "ctrl+k ctrl+0", "command": "-editor.foldAll" },
                { "key": "f9", "command": "workbench.action.notAThing" },
                { "key": "nope+x", "command": "undo" },
            ]"#,
        )
        .unwrap();
        let (map, problems) = Keymap::load(Some(&file));
        assert_eq!(problems.len(), 2, "{problems:?}");
        let mut pending = None;
        assert_eq!(
            press(&map, &mut pending, "ctrl+shift+d"),
            Press::Run(Action::DeleteLine)
        );
        assert_eq!(
            press(&map, &mut pending, "ctrl+s"),
            Press::Pass,
            "defaults decide"
        );
        let k = if cfg!(target_os = "macos") {
            "cmd+k"
        } else {
            "ctrl+k"
        };
        assert!(matches!(
            press(&map, &mut pending, "ctrl+k"),
            Press::Chord(_)
        ));
        assert_eq!(
            press(&map, &mut pending, "ctrl+d"),
            Press::Run(Action::FormatDocument)
        );
        assert!(pending.is_none());
        // A default chord (Cmd on macOS), and one the user removed.
        assert!(matches!(press(&map, &mut pending, k), Press::Chord(_)));
        let second = if cfg!(target_os = "macos") {
            "cmd+j"
        } else {
            "ctrl+j"
        };
        assert_eq!(
            press(&map, &mut pending, second),
            Press::Run(Action::UnfoldAll)
        );
        let _ = press(&map, &mut pending, "ctrl+k");
        assert_eq!(press(&map, &mut pending, "ctrl+0"), Press::Swallowed);
        let _ = press(&map, &mut pending, "ctrl+k");
        assert!(matches!(press(&map, &mut pending, "x"), Press::NoChord(_)));
        // No file: VS Code's chords only.
        let (defaults, problems) = Keymap::load(None);
        assert!(problems.is_empty());
        assert_eq!(press(&defaults, &mut pending, "ctrl+shift+d"), Press::Pass);
        let _ = std::fs::remove_dir_all(dir);
    }
}
