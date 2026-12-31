//! Verdigris use cases. Presentation layers (UI, CLI, tests) drive the editor only
//! through [`execute`]; they never build transactions themselves.

mod assistant;
mod editing;
mod files;
mod folding;
mod glob;
mod language;
mod line_diff;
mod search;
mod syntax;
mod vcs;
mod workspace;

use std::ops::Range;

pub use assistant::{
    ChatMessage, CodeContext, Finish, LlmError, LlmProvider, MAX_FILE_CONTEXT,
    MAX_SELECTION_CONTEXT, Role, excerpt, system_prompt,
};
pub use editing::{Case, detect_indentation};
pub use files::{
    DirEntry, FileError, FileSystem, child_path, list_dir, open, paste, save, workspace_files,
};
pub use folding::{hidden_lines, opens_region, region_at};
pub use glob::PathFilter;
pub use language::{
    CodeAction, CompletionItem, CompletionKind, Completions, Diagnostic, DocumentSymbol,
    LanguageClient, LanguageEvent, Location, Severity, SignatureHelp, TextEdit, WorkspaceSymbol,
    apply_text_edits, next_problem, problem_counts, problems, rank_completions, symbol_path,
    triggers_completion, word_before_cursor, word_completions,
};
pub use line_diff::{
    DiffLine, DiffLineKind, LineChange, LineChangeKind, line_changes, quick_diff, unified_diff,
    with_changes_in, with_changes_reverted,
};
pub use search::{
    FindOptions, MAX_FILES, Matcher, SearchHit, expand_replacement, find_in_document, find_in_text,
    fuzzy_match, preserve_case, replace_in_document, replace_in_file, replace_matches, search,
};
pub use syntax::{
    ByteToken, Highlighted, LineSpans, SyntaxHighlighter, TokenKind, highlight_window, line_spans,
    syntax_units,
};
pub use vcs::{
    Branch, ChangeKind, Commit, CommitError, FileChange, RepoStatus, Revision, Stash, StashOp,
    SyncOp, VersionControl, commit_staged, create_branch, discard_changes, push, stage_ranges,
};
use verdigris_domain::{Buffer, Edit, Result, Transaction, UndoGroup};
pub use verdigris_domain::{Document, DomainError, LineCol, LineEnding, Selection, Selections};
pub use workspace::{Close, Reload, Tab, Workspace};

/// Where a cursor goes; see [`Command::Move`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    /// Home (smart: first non-blank, then column 0).
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Keyboard/IME input at every cursor. Consecutive typing undoes as one step.
    Type(String),
    /// Paste or programmatic insert at every cursor; always its own undo step.
    InsertText(String),
    /// A line break in the document's line ending, nothing more (the CLI's `newline`).
    InsertNewline,
    /// Enter in the editor: a line break indented as VS Code does (see
    /// `editing::enter`), with this indentation unit.
    Enter(String),
    /// Backspace.
    DeleteBackward,
    /// Delete key.
    DeleteForward,
    /// Ctrl+Backspace.
    DeleteWordBackward,
    /// Ctrl+Delete.
    DeleteWordForward,
    /// Move every cursor; with `extend` the anchor stays (Shift held).
    Move {
        motion: Motion,
        extend: bool,
    },
    SelectAll,
    /// Expand each selection to whole lines, including the line break.
    SelectLine,
    /// Replace all cursors with one at a char offset (Click).
    SetCursor(usize),
    /// Add a cursor at a char offset (Alt+Click).
    AddCursor(usize),
    /// Shift+Click / mouse drag: one selection from the last selection's anchor to `pos`.
    SelectTo(usize),
    /// Double-click: select the word (or punctuation/whitespace run) at `pos`.
    SelectWordAt(usize),
    Undo,
    Redo,
    /// Alt+Up/Down: move the selected lines.
    MoveLines {
        down: bool,
    },
    /// Shift+Alt+Up/Down: duplicate the selected lines.
    CopyLines {
        down: bool,
    },
    /// Ctrl+Shift+K.
    DeleteLines,
    /// Tab with this indentation unit (e.g. four spaces).
    Tab(String),
    /// Shift+Tab with this tab width.
    Outdent(usize),
    /// Ctrl+/ with the language's line comment, or its block comment pair when
    /// it has no line comment.
    ToggleComment {
        line: Option<String>,
        block: Option<(String, String)>,
    },
    /// Ctrl+D.
    AddNextOccurrence,
    /// Ctrl+Shift+L.
    SelectAllOccurrences,
    /// Typing without bracket pairs (`editor.autoClosingBrackets: never`).
    TypePlain(String),
    /// `files.trimTrailingWhitespace` on save.
    TrimTrailingWhitespace,
    /// `files.insertFinalNewline` on save.
    InsertFinalNewline,
    /// The find widget's Replace All: each char range with its text, as one step.
    ReplaceAll(Vec<(Range<usize>, String)>),
    /// Ctrl+Shift+\: each cursor to its matching bracket (see `Buffer::bracket_jump`).
    JumpToBracket,
    /// Add Cursor Above / Below.
    AddCursorVertical {
        down: bool,
    },
    /// Ctrl+Enter / Ctrl+Shift+Enter.
    InsertLine {
        below: bool,
    },
    /// Shift+Alt+I.
    CursorsAtLineEnds,
    /// Ctrl+]: indent the selected lines by this unit, selection or not.
    IndentLines(String),
    /// Change End of Line Sequence for the whole document.
    SetLineEnding(LineEnding),
    /// Convert Indentation to Spaces (or Tabs), a tab being `tab` cells.
    ConvertIndentation {
        spaces: bool,
        tab: usize,
    },
    /// Shift+Alt+Right: grow each selection to the enclosing unit.
    /// Grow each selection to the smallest enclosing unit, these syntax
    /// nodes (char ranges, from `syntax_units`) among them.
    ExpandSelection(Vec<Range<usize>>),
    /// Select these (anchor, head) ranges, e.g. what Shrink Selection returns to.
    Select(Vec<(usize, usize)>),
    TransformCase(Case),
    SortLines {
        descending: bool,
    },
    JoinLines,
    /// Ctrl+Shift+[: fold the innermost region at each cursor.
    Fold,
    /// Ctrl+Shift+]: unfold the innermost fold at each cursor.
    Unfold,
    /// A click on the fold control of a line.
    ToggleFold(usize),
    FoldAll,
    UnfoldAll,
    /// The regions a language server says can fold (first line, last line);
    /// `None` goes back to indentation.
    SetFoldRegions(Option<Vec<(usize, usize)>>),
}

pub fn execute(doc: &mut Document, cmd: Command) -> Result<()> {
    let folding = matches!(
        cmd,
        Command::Fold
            | Command::Unfold
            | Command::ToggleFold(_)
            | Command::FoldAll
            | Command::UnfoldAll
            | Command::SetFoldRegions(_)
    );
    run_command(doc, cmd)?;
    if !folding {
        folding::reveal_cursors(doc);
    }
    Ok(())
}

fn run_command(doc: &mut Document, cmd: Command) -> Result<()> {
    let sels = doc.selections().clone();
    match cmd {
        Command::Type(text) => {
            if !editing::type_paired(doc, &text)? {
                insert(doc, &text, Some(UndoGroup::Typing))?;
            }
            editing::outdent_closer(doc, &text)
        }
        Command::InsertText(text) => insert(doc, &text, None),
        Command::InsertNewline => {
            execute(doc, Command::InsertText(doc.line_ending().as_str().into()))
        }
        Command::DeleteBackward => delete(doc, Some(UndoGroup::Deleting), |b, s| {
            let end = s.head + usize::from(editing::pair_around(b, s.head));
            b.prev_boundary(s.head)..end
        }),
        Command::DeleteForward => delete(doc, Some(UndoGroup::Deleting), |b, s| {
            s.head..b.next_boundary(s.head)
        }),
        Command::DeleteWordBackward => delete(doc, None, |b, s| b.prev_word_start(s.head)..s.head),
        Command::DeleteWordForward => delete(doc, None, |b, s| s.head..b.next_word_end(s.head)),
        Command::Move { motion, extend } => move_cursors(doc, motion, extend),
        Command::SelectAll => doc.set_selections(Selections::single(Selection::new(
            0,
            doc.buffer().len_chars(),
        ))),
        Command::SelectLine => {
            let b = doc.buffer();
            let lines = sels
                .iter()
                .map(|s| Selection::new(b.line_start(s.start()), b.next_line_start(s.end())));
            doc.set_selections(Selections::new(lines.collect())?)
        }
        Command::SetCursor(pos) => doc.set_selections(Selections::single(Selection::cursor(pos))),
        Command::SelectTo(pos) => {
            let anchor = sels.as_slice().last().map_or(0, |s| s.anchor);
            doc.set_selections(Selections::single(Selection::new(anchor, pos)))
        }
        Command::SelectWordAt(pos) => {
            let len = doc.buffer().len_chars();
            if pos > len {
                return Err(DomainError::OutOfBounds { offset: pos, len });
            }
            let word = doc.buffer().word_range_at(pos);
            doc.set_selections(Selections::single(Selection::new(word.start, word.end)))
        }
        Command::AddCursor(pos) => {
            let mut all = sels.as_slice().to_vec();
            all.push(Selection::cursor(pos));
            doc.set_selections(Selections::new(all)?)
        }
        Command::Undo => doc.undo().map(drop),
        Command::Redo => doc.redo().map(drop),
        Command::MoveLines { down } => editing::move_lines(doc, down),
        Command::CopyLines { down } => editing::copy_lines(doc, down),
        Command::DeleteLines => editing::delete_lines(doc),
        Command::Tab(unit) => editing::tab(doc, &unit),
        Command::Outdent(width) => editing::outdent(doc, width),
        Command::ToggleComment { line, block } => editing::toggle_comment(
            doc,
            line.as_deref(),
            block.as_ref().map(|(o, c)| (o.as_str(), c.as_str())),
        ),
        Command::AddNextOccurrence => editing::add_next_occurrence(doc),
        Command::SelectAllOccurrences => editing::select_all_occurrences(doc),
        Command::TypePlain(text) => {
            insert(doc, &text, Some(UndoGroup::Typing))?;
            editing::outdent_closer(doc, &text)
        }
        Command::TrimTrailingWhitespace => editing::trim_trailing_whitespace(doc),
        Command::InsertFinalNewline => editing::insert_final_newline(doc),
        Command::ReplaceAll(edits) => {
            let edits = edits
                .into_iter()
                .map(|(r, t)| Edit::replace(r, t))
                .collect();
            doc.apply(Transaction::new(edits)?)
        }
        Command::AddCursorVertical { down } => editing::add_cursor_vertical(doc, down),
        Command::InsertLine { below } => editing::insert_line(doc, below),
        Command::CursorsAtLineEnds => editing::cursors_at_line_ends(doc),
        Command::IndentLines(unit) => editing::indent_lines(doc, &unit),
        Command::Enter(unit) => editing::enter(doc, &unit),
        Command::SetLineEnding(ending) => editing::set_line_ending(doc, ending),
        Command::ConvertIndentation { spaces, tab } => {
            editing::convert_indentation(doc, spaces, tab)
        }
        Command::ExpandSelection(nodes) => editing::expand_selection(doc, &nodes),
        Command::Select(ranges) => {
            let sels = ranges
                .into_iter()
                .map(|(a, h)| Selection::new(a, h))
                .collect();
            doc.set_selections(Selections::new(sels)?)
        }
        Command::TransformCase(case) => editing::transform_case(doc, case),
        Command::SortLines { descending } => editing::sort_lines(doc, descending),
        Command::JoinLines => editing::join_lines(doc),
        Command::Fold => folding::fold(doc),
        Command::Unfold => folding::unfold(doc),
        Command::ToggleFold(line) => folding::toggle(doc, line),
        Command::FoldAll => folding::fold_all(doc),
        Command::SetFoldRegions(regions) => {
            doc.set_fold_regions(regions);
            Ok(())
        }
        Command::UnfoldAll => {
            doc.set_folds(Vec::new());
            Ok(())
        }
        Command::JumpToBracket => {
            let b = doc.buffer();
            let to = sels
                .iter()
                .map(|s| Selection::cursor(b.bracket_jump(s.head).unwrap_or(s.head)));
            doc.set_selections(Selections::new(to.collect())?)
        }
    }
}

/// Text for Copy: each selection, or its whole line (with line break) when the
/// selection is empty, as VS Code does by default. Multiple cursors join with
/// the document's line ending, except after a part that already ends a line.
// LIMIT: pasting doesn't spread one clipboard line per cursor, and a copied whole
// line pastes at the cursor rather than above the line (VS Code does both).
pub fn copy_text(doc: &Document) -> String {
    let buffer = doc.buffer();
    let mut out = String::new();
    for (i, s) in doc.selections().iter().enumerate() {
        if i > 0 && !out.ends_with(['\n', '\r']) {
            out.push_str(doc.line_ending().as_str());
        }
        let range = if s.is_empty() {
            buffer.line_start(s.head)..buffer.next_line_start(s.head)
        } else {
            s.range()
        };
        out.push_str(&buffer.slice(range).unwrap_or_default());
    }
    out
}

/// Cut: [`copy_text`], then delete what it copied, as one undo step.
pub fn cut(doc: &mut Document) -> Result<String> {
    let text = copy_text(doc);
    delete(doc, None, |b, s| {
        b.line_start(s.head)..b.next_line_start(s.head)
    })?;
    Ok(text)
}

/// Replace every selection with `text`.
fn insert(doc: &mut Document, text: &str, group: Option<UndoGroup>) -> Result<()> {
    let edits = doc
        .selections()
        .iter()
        .map(|s| Edit::replace(s.range(), text))
        .collect();
    commit(doc, Transaction::new(edits)?, group)
}

/// Non-empty selections delete themselves (own undo step); cursors delete the
/// range `at_cursor` gives (grouped with `group`).
fn delete(
    doc: &mut Document,
    group: Option<UndoGroup>,
    at_cursor: impl Fn(&Buffer, &Selection) -> Range<usize>,
) -> Result<()> {
    let group = group.filter(|_| doc.selections().iter().all(Selection::is_empty));
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for s in doc.selections().iter() {
        let r = if s.is_empty() {
            at_cursor(doc.buffer(), s)
        } else {
            s.range()
        };
        // Neighbouring cursors can claim overlapping ranges (e.g. both sides of `\r\n`): merge.
        match ranges.last_mut() {
            Some(last) if r.start < last.end => last.end = last.end.max(r.end),
            _ => ranges.push(r),
        }
    }
    commit(
        doc,
        Transaction::new(ranges.into_iter().map(Edit::delete).collect())?,
        group,
    )
}

fn commit(doc: &mut Document, tx: Transaction, group: Option<UndoGroup>) -> Result<()> {
    match group {
        Some(g) => doc.apply_grouped(tx, g),
        None => doc.apply(tx),
    }
}

/// Up/Down landed at `pos`: if a fold hides it, go on past the fold (above:
/// to its first line; below: to the line after it), at the goal column, as
/// VS Code's cursor jumps over folded code.
fn past_folds(doc: &Document, mut pos: usize, goal: usize, down: bool) -> usize {
    let b = doc.buffer();
    for _ in 0..doc.folds().len() {
        let hiding = doc.folds().iter().filter(|f| f.start < pos && pos <= f.end);
        let fold = if down {
            hiding.max_by_key(|f| f.end)
        } else {
            hiding.min_by_key(|f| f.start)
        };
        let Some(fold) = fold else {
            break;
        };
        pos = if down {
            b.vertical(fold.end, goal, true)
        } else {
            b.char_at(LineCol {
                line: b.line_col(fold.start).line,
                col: goal,
            })
        };
        if down && pos == b.len_chars() && pos <= fold.end {
            return fold.start; // nothing below the fold: stay on its first line
        }
    }
    pos
}

fn move_cursors(doc: &mut Document, motion: Motion, extend: bool) -> Result<()> {
    let b = doc.buffer();
    let moved = doc.selections().iter().map(|s| {
        // VS Code: Left/Right on a selection collapse it instead of moving.
        match (motion, extend || s.is_empty()) {
            (Motion::Left, false) => return Selection::cursor(s.start()),
            (Motion::Right, false) => return Selection::cursor(s.end()),
            _ => {}
        }
        let goal = || s.goal.unwrap_or_else(|| b.line_col(s.head).col);
        let (head, goal) = match motion {
            Motion::Left => (b.prev_boundary(s.head), None),
            Motion::Right => (b.next_boundary(s.head), None),
            Motion::Up => (
                past_folds(doc, b.vertical(s.head, goal(), false), goal(), false),
                Some(goal()),
            ),
            Motion::Down => (
                past_folds(doc, b.vertical(s.head, goal(), true), goal(), true),
                Some(goal()),
            ),
            Motion::WordLeft => (b.prev_word_start(s.head), None),
            Motion::WordRight => (b.next_word_end(s.head), None),
            Motion::LineStart => (b.smart_home(s.head), None),
            Motion::LineEnd => (b.line_end(s.head), None),
            Motion::DocStart => (0, None),
            Motion::DocEnd => (b.len_chars(), None),
        };
        Selection {
            anchor: if extend { s.anchor } else { head },
            head,
            goal,
        }
    });
    let moved = Selections::new(moved.collect())?;
    doc.set_selections(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with_cursors(text: &str, cursors: &[usize]) -> Document {
        let mut d = Document::new(text);
        d.set_selections(
            Selections::new(cursors.iter().map(|&p| Selection::cursor(p)).collect()).unwrap(),
        )
        .unwrap();
        d
    }

    fn run(d: &mut Document, cmds: impl IntoIterator<Item = Command>) {
        for c in cmds {
            execute(d, c).unwrap();
        }
    }

    fn heads(d: &Document) -> Vec<usize> {
        d.selections().iter().map(|s| s.head).collect()
    }

    #[test]
    fn multi_cursor_typing() {
        let mut d = doc_with_cursors("ab\ncd\n", &[2, 5]);
        run(&mut d, [Command::InsertText(";".into())]);
        assert_eq!(d.buffer().to_string(), "ab;\ncd;\n");
        assert_eq!(heads(&d), [3, 7]);
    }

    #[test]
    fn insert_replaces_selection() {
        let mut d = Document::new("hello world");
        d.set_selections(Selections::single(Selection::new(11, 6)))
            .unwrap();
        run(&mut d, [Command::InsertText("rust".into())]);
        assert_eq!(d.buffer().to_string(), "hello rust");
        assert_eq!(heads(&d), [10]);
    }

    #[test]
    fn backspace_multi_cursor_merges_cursors() {
        let mut d = doc_with_cursors("abc", &[0, 1, 2]);
        run(&mut d, [Command::DeleteBackward]);
        assert_eq!(d.buffer().to_string(), "c");
        assert_eq!(heads(&d), [0]); // three cursors collapsed into one
    }

    #[test]
    fn backspace_and_delete_treat_crlf_as_one() {
        let mut d = doc_with_cursors("a\r\nb", &[3]);
        run(&mut d, [Command::DeleteBackward]);
        assert_eq!(d.buffer().to_string(), "ab");

        let mut d = doc_with_cursors("a\r\nb", &[1]);
        run(&mut d, [Command::DeleteForward]);
        assert_eq!(d.buffer().to_string(), "ab");
    }

    #[test]
    fn overlapping_deletes_from_adjacent_cursors_merge() {
        // Cursor at 1 sits inside "\r\n"; cursor at 2 wants to delete 0..2 too.
        let mut d = doc_with_cursors("\r\nx", &[1, 2]);
        run(&mut d, [Command::DeleteBackward]);
        assert_eq!(d.buffer().to_string(), "x");
    }

    #[test]
    fn movement_and_extend() {
        let mut d = doc_with_cursors("abcd", &[2]);
        run(
            &mut d,
            [
                Command::Move {
                    motion: Motion::Right,
                    extend: true,
                },
                Command::Move {
                    motion: Motion::Right,
                    extend: true,
                },
            ],
        );
        assert_eq!(d.selections().as_slice(), &[Selection::new(2, 4)]);
        run(
            &mut d,
            [Command::Move {
                motion: Motion::Left,
                extend: false,
            }],
        ); // collapse to start
        assert_eq!(d.selections().as_slice(), &[Selection::cursor(2)]);
        run(
            &mut d,
            [
                Command::Move {
                    motion: Motion::Left,
                    extend: false,
                },
                Command::Move {
                    motion: Motion::Left,
                    extend: false,
                },
                Command::Move {
                    motion: Motion::Left,
                    extend: false,
                },
            ],
        );
        assert_eq!(heads(&d), [0]); // clamped at start
    }

    fn mv(motion: Motion) -> Command {
        Command::Move {
            motion,
            extend: false,
        }
    }

    #[test]
    fn vertical_movement_keeps_goal_column_per_cursor() {
        let mut d = doc_with_cursors("abcdef\nxy\nabcdef\n", &[5]);
        run(&mut d, [mv(Motion::Down)]);
        assert_eq!(heads(&d), [9]); // clamped to "xy" end
        run(&mut d, [mv(Motion::Down)]);
        assert_eq!(heads(&d), [15]); // back to column 5
        run(&mut d, [mv(Motion::Left), mv(Motion::Up)]);
        assert_eq!(heads(&d), [9]); // horizontal move reset the goal to column 4 -> clamped 2

        let mut d = doc_with_cursors("ab\ncd\nef", &[1, 4]);
        run(
            &mut d,
            [Command::Move {
                motion: Motion::Down,
                extend: true,
            }],
        );
        assert_eq!(
            d.selections()
                .as_slice()
                .iter()
                .map(|s| (s.anchor, s.head))
                .collect::<Vec<_>>(),
            [(1, 4), (4, 7)]
        );
    }

    #[test]
    fn word_line_and_document_motions() {
        let mut d = doc_with_cursors("    let x = 1;", &[14]);
        run(&mut d, [mv(Motion::WordLeft)]);
        assert_eq!(heads(&d), [13]);
        run(&mut d, [mv(Motion::LineStart)]);
        assert_eq!(heads(&d), [4]);
        run(&mut d, [mv(Motion::LineStart)]);
        assert_eq!(heads(&d), [0]);
        run(&mut d, [mv(Motion::WordRight), mv(Motion::LineEnd)]);
        assert_eq!(heads(&d), [14]);
        run(&mut d, [mv(Motion::DocStart)]);
        assert_eq!(heads(&d), [0]);
        run(
            &mut d,
            [Command::Move {
                motion: Motion::DocEnd,
                extend: true,
            }],
        );
        assert_eq!(d.selections().as_slice(), &[Selection::new(0, 14)]);
    }

    #[test]
    fn delete_by_word_multi_cursor() {
        let mut d = doc_with_cursors("foo bar\nbaz qux", &[7, 15]);
        run(&mut d, [Command::DeleteWordBackward]);
        assert_eq!(d.buffer().to_string(), "foo \nbaz ");
        run(
            &mut d,
            [
                Command::Undo,
                Command::SetCursor(0),
                Command::DeleteWordForward,
            ],
        );
        assert_eq!(d.buffer().to_string(), " bar\nbaz qux");
    }

    #[test]
    fn select_all_and_select_line() {
        let mut d = doc_with_cursors("one\r\ntwo\r\nthree", &[1]);
        run(&mut d, [Command::SelectLine]);
        assert_eq!(d.selections().as_slice(), &[Selection::new(0, 5)]); // includes \r\n
        run(&mut d, [Command::SetCursor(11), Command::SelectLine]);
        assert_eq!(d.selections().as_slice(), &[Selection::new(10, 15)]); // last line: to doc end
        run(
            &mut d,
            [Command::SelectAll, Command::InsertText("x".into())],
        );
        assert_eq!(d.buffer().to_string(), "x");
    }

    #[test]
    fn typing_and_backspacing_undo_in_runs() {
        let mut d = Document::new("");
        let ty = |t: &str| Command::Type(t.into());
        run(
            &mut d,
            [
                ty("h"),
                ty("i"),
                ty(" "),
                ty("x"),
                Command::DeleteBackward,
                Command::DeleteBackward,
            ],
        );
        assert_eq!(d.buffer().to_string(), "hi");
        run(&mut d, [Command::Undo]); // both backspaces
        assert_eq!(d.buffer().to_string(), "hi x");
        run(&mut d, [Command::Undo]); // the whole typing run
        assert_eq!(d.buffer().to_string(), "");

        // Paste is its own step; a cursor move splits typing runs.
        let mut d = Document::new("");
        run(
            &mut d,
            [
                ty("a"),
                Command::InsertText("PASTE".into()),
                ty("b"),
                mv(Motion::Left),
                ty("c"),
            ],
        );
        assert_eq!(d.buffer().to_string(), "aPASTEcb");
        let undo_steps: Vec<String> = (0..4)
            .map(|_| {
                run(&mut d, [Command::Undo]);
                d.buffer().to_string()
            })
            .collect();
        assert_eq!(undo_steps, ["aPASTEb", "aPASTE", "a", ""]);
    }

    #[test]
    fn deleting_a_selection_is_its_own_step() {
        let mut d = doc_with_cursors("abcd", &[4]);
        run(
            &mut d,
            [
                Command::DeleteBackward,
                Command::Move {
                    motion: Motion::Left,
                    extend: true,
                },
            ],
        );
        run(&mut d, [Command::DeleteBackward, Command::DeleteBackward]);
        assert_eq!(d.buffer().to_string(), "a");
        run(&mut d, [Command::Undo]);
        assert_eq!(d.buffer().to_string(), "ab"); // only the cursor backspace after the selection delete
        run(&mut d, [Command::Undo]);
        assert_eq!(d.buffer().to_string(), "abc");
    }

    #[test]
    fn backspace_removes_whole_emoji() {
        let mut d = doc_with_cursors("ok\u{1F44D}\u{1F3FD}", &[4]);
        run(&mut d, [Command::DeleteBackward]);
        assert_eq!(d.buffer().to_string(), "ok");
    }

    #[test]
    fn copy_selection_or_whole_line() {
        let mut d = Document::new("one\ntwo\nthree");
        d.set_selections(Selections::single(Selection::new(4, 7)))
            .unwrap();
        assert_eq!(copy_text(&d), "two");
        run(&mut d, [Command::SetCursor(5)]);
        assert_eq!(copy_text(&d), "two\n"); // empty selection: the line, with its break
        run(&mut d, [Command::SetCursor(10)]);
        assert_eq!(copy_text(&d), "three"); // last line has no break
    }

    #[test]
    fn copy_multi_cursor_joins_with_document_line_ending() {
        let mut d = Document::new("ab\r\ncd\r\n");
        d.set_selections(
            Selections::new(vec![Selection::new(0, 1), Selection::new(4, 5)]).unwrap(),
        )
        .unwrap();
        assert_eq!(copy_text(&d), "a\r\nc");
    }

    #[test]
    fn cut_lines_and_undo_in_one_step() {
        let mut d = doc_with_cursors("one\ntwo\nthree\n", &[1, 5]);
        assert_eq!(cut(&mut d).unwrap(), "one\ntwo\n"); // whole lines: no doubled break
        assert_eq!(d.buffer().to_string(), "three\n");
        run(&mut d, [Command::Undo]);
        assert_eq!(d.buffer().to_string(), "one\ntwo\nthree\n");
    }

    #[test]
    fn cut_selection_then_paste_moves_text() {
        let mut d = Document::new("hello world");
        d.set_selections(Selections::single(Selection::new(0, 6)))
            .unwrap();
        let text = cut(&mut d).unwrap();
        run(
            &mut d,
            [
                Command::Move {
                    motion: Motion::DocEnd,
                    extend: false,
                },
                Command::InsertText(format!(" {text}")),
            ],
        );
        assert_eq!(d.buffer().to_string(), "world hello ");
    }

    #[test]
    fn select_to_extends_from_the_last_anchor() {
        let mut d = doc_with_cursors("hello world", &[2, 8]);
        run(&mut d, [Command::SelectTo(10)]);
        assert_eq!(d.selections().as_slice(), &[Selection::new(8, 10)]);
        run(&mut d, [Command::SelectTo(1)]); // dragging back past the anchor
        assert_eq!(d.selections().as_slice(), &[Selection::new(8, 1)]);
        assert!(execute(&mut d, Command::SelectTo(99)).is_err());
    }

    #[test]
    fn jump_to_bracket_moves_every_cursor() {
        // A cursor before "(" and one inside "[..]" away from its brackets.
        let mut d = doc_with_cursors("f(x) [a b]", &[1, 7]);
        run(&mut d, [Command::JumpToBracket]);
        assert_eq!(heads(&d), [3, 9]);
        run(&mut d, [Command::JumpToBracket]);
        assert_eq!(heads(&d), [1, 5]); // back from before ")"; and from before "]"
    }

    #[test]
    fn select_word_at() {
        let mut d = Document::new("fn main() {}");
        run(&mut d, [Command::SelectWordAt(4)]);
        assert_eq!(d.selections().as_slice(), &[Selection::new(3, 7)]);
        assert!(execute(&mut d, Command::SelectWordAt(99)).is_err());
    }

    #[test]
    fn add_cursor_validates_bounds() {
        let mut d = Document::new("ab");
        assert_eq!(
            execute(&mut d, Command::AddCursor(9)),
            Err(DomainError::OutOfBounds { offset: 9, len: 2 })
        );
        run(&mut d, [Command::AddCursor(2)]);
        assert_eq!(heads(&d), [0, 2]);
    }

    #[test]
    fn set_cursor_replaces_all_cursors() {
        let mut d = doc_with_cursors("abc", &[0, 2]);
        run(&mut d, [Command::SetCursor(1)]);
        assert_eq!(heads(&d), [1]);
        assert_eq!(
            execute(&mut d, Command::SetCursor(4)),
            Err(DomainError::OutOfBounds { offset: 4, len: 3 })
        );
    }

    #[test]
    fn undo_redo_full_session() {
        let mut d = doc_with_cursors("fn main() {}", &[11]);
        run(
            &mut d,
            [
                Command::InsertText("\n    ".into()),
                Command::InsertText("todo".into()),
            ],
        );
        assert_eq!(d.buffer().to_string(), "fn main() {\n    todo}");
        run(&mut d, [Command::Undo, Command::Undo]);
        assert_eq!(d.buffer().to_string(), "fn main() {}");
        assert_eq!(heads(&d), [11]);
        run(&mut d, [Command::Redo, Command::Redo, Command::Redo]); // extra redo is a no-op
        assert_eq!(d.buffer().to_string(), "fn main() {\n    todo}");
        assert_eq!(heads(&d), [20]);
    }

    #[test]
    fn newline_follows_document_line_ending() {
        let mut d = doc_with_cursors("a\r\nb", &[4]);
        run(&mut d, [Command::InsertNewline]);
        assert_eq!(d.buffer().to_string(), "a\r\nb\r\n");
    }

    #[test]
    fn backspace_at_start_records_nothing() {
        let mut d = Document::new("a");
        run(&mut d, [Command::DeleteBackward]);
        assert!(!d.undo().unwrap());
    }
}
