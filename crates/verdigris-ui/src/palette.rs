//! Quick Open (Ctrl+P) and the Command Palette (Ctrl+Shift+P) share one overlay,
//! as in VS Code: a leading `>` turns Quick Open into the command list, a
//! leading `:` into Go to Line (Ctrl+G), `@` into Go to Symbol (Ctrl+Shift+O),
//! and `#` into Go to Symbol in Workspace (Ctrl+T).

use std::path::{Path, PathBuf};

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Background, Border, Element, Length};
use verdigris_application::{DocumentSymbol, LineCol, WorkspaceSymbol, fuzzy_match};

use crate::theme;

pub const INPUT_ID: &str = "quick-input";
const MAX_ITEMS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target<A> {
    Action(A),
    File(PathBuf),
    /// Index into the choices of a quick pick.
    Choice(usize),
    /// Go to Line: 1-based line and column.
    Line(usize, usize),
    /// A place in some file (a workspace symbol).
    At(PathBuf, LineCol),
}

pub struct Item<A> {
    pub label: String,
    pub detail: String,
    /// Matched char positions in `label`, highlighted like VS Code.
    pub matched: Vec<usize>,
    pub target: Target<A>,
}

pub struct Palette {
    pub query: String,
    pub selected: usize,
    /// `None` while the workspace file list is still loading.
    pub files: Option<Vec<PathBuf>>,
    /// A quick pick instead of files and commands: (placeholder, [(label, detail)]).
    pub choices: Option<(&'static str, Vec<(String, String)>)>,
    /// The active file's outline for `@`; `None` while the server is asked.
    pub symbols: Option<Vec<DocumentSymbol>>,
    /// The server's matches for `#`; `None` while it is asked.
    pub workspace_symbols: Option<Vec<WorkspaceSymbol>>,
}

impl Palette {
    pub fn new(query: &str, files: Option<Vec<PathBuf>>) -> Self {
        Self {
            query: query.into(),
            selected: 0,
            files,
            choices: None,
            symbols: None,
            workspace_symbols: None,
        }
    }

    /// A quick pick over `choices`, starting on `selected`.
    pub fn pick(
        placeholder: &'static str,
        choices: Vec<(String, String)>,
        selected: usize,
    ) -> Self {
        Self {
            query: String::new(),
            selected,
            files: None,
            choices: Some((placeholder, choices)),
            symbols: None,
            workspace_symbols: None,
        }
    }

    pub fn is_commands(&self) -> bool {
        self.choices.is_none() && self.query.starts_with('>')
    }

    pub fn is_go_to_line(&self) -> bool {
        self.choices.is_none() && self.query.starts_with(':')
    }

    pub fn is_symbols(&self) -> bool {
        self.choices.is_none() && self.query.starts_with('@')
    }

    /// `#`: what to ask the language server for, trimmed.
    pub fn workspace_query(&self) -> Option<&str> {
        self.query
            .strip_prefix('#')
            .filter(|_| self.choices.is_none())
            .map(str::trim)
    }

    /// Matching entries, best first. `commands` are (label, keybinding, action).
    pub fn items<A: Copy>(&self, root: &Path, commands: &[(String, String, A)]) -> Vec<Item<A>> {
        let mut scored: Vec<(i32, Item<A>)> = Vec::new();
        if let Some((_, choices)) = &self.choices {
            for (i, (label, detail)) in choices.iter().enumerate() {
                if let Some((score, matched)) = fuzzy_match(self.query.trim(), label) {
                    scored.push((
                        score,
                        Item {
                            label: label.clone(),
                            detail: detail.clone(),
                            matched,
                            target: Target::Choice(i),
                        },
                    ));
                }
            }
        } else if let Some(query) = self.query.strip_prefix('@') {
            let query = query.trim();
            for s in self.symbols.iter().flatten() {
                // Unfiltered, the outline shows its nesting; filtered, the best first.
                let (score, matched, label) = if query.is_empty() {
                    (0, Vec::new(), format!("{}{}", "  ".repeat(s.depth), s.name))
                } else {
                    let Some((score, matched)) = fuzzy_match(query, &s.name) else {
                        continue;
                    };
                    (score, matched, s.name.clone())
                };
                scored.push((
                    score,
                    Item {
                        label,
                        detail: s.detail.clone().unwrap_or_default(),
                        matched,
                        target: Target::Line(s.pos.line + 1, s.pos.col + 1),
                    },
                ));
            }
        } else if let Some(query) = self.workspace_query() {
            // The server already filtered; matching again ranks and highlights.
            for s in self.workspace_symbols.iter().flatten() {
                let Some((score, matched)) = fuzzy_match(query, &s.name) else {
                    continue;
                };
                let file = s
                    .location
                    .path
                    .strip_prefix(root)
                    .unwrap_or(&s.location.path);
                let detail = match &s.container {
                    Some(c) => format!("{c}  {}", file.display()),
                    None => file.display().to_string(),
                };
                scored.push((
                    score,
                    Item {
                        label: s.name.clone(),
                        detail,
                        matched,
                        target: Target::At(s.location.path.clone(), s.location.pos),
                    },
                ));
            }
        } else if let Some(query) = self.query.strip_prefix(':') {
            // "12" or "12:5" (VS Code also takes "12,5").
            let mut parts = query.trim().splitn(2, [':', ',']);
            let line = parts.next().and_then(|l| l.trim().parse::<usize>().ok());
            let col = parts.next().map(|c| c.trim().parse::<usize>().ok());
            if let (Some(line @ 1..), None | Some(Some(1..))) = (line, col) {
                let col = col.flatten().unwrap_or(1);
                let label = if col > 1 {
                    format!("Go to line {line}, character {col}")
                } else {
                    format!("Go to line {line}")
                };
                scored.push((
                    0,
                    Item {
                        label,
                        detail: String::new(),
                        matched: Vec::new(),
                        target: Target::Line(line, col),
                    },
                ));
            }
        } else if let Some(query) = self.query.strip_prefix('>') {
            for (label, keys, action) in commands {
                if let Some((score, matched)) = fuzzy_match(query.trim(), label) {
                    scored.push((
                        score,
                        Item {
                            label: label.clone(),
                            detail: keys.clone(),
                            matched,
                            target: Target::Action(*action),
                        },
                    ));
                }
            }
        } else {
            for path in self.files.iter().flatten() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned();
                let Some((score, matched)) = fuzzy_match(&self.query, &rel) else {
                    continue;
                };
                let name = path
                    .file_name()
                    .map_or_else(|| rel.clone(), |n| n.to_string_lossy().into_owned());
                let dir = Path::new(&rel)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // Matches are on the relative path; keep the ones inside the file name.
                let offset = rel.chars().count() - name.chars().count();
                let in_name = matched
                    .iter()
                    .filter_map(|&i| i.checked_sub(offset))
                    .collect();
                scored.push((
                    score,
                    Item {
                        label: name,
                        detail: dir,
                        matched: in_name,
                        target: Target::File(path.clone()),
                    },
                ));
            }
        }
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score)); // stable: ties keep list order
        scored
            .into_iter()
            .take(MAX_ITEMS)
            .map(|(_, item)| item)
            .collect()
    }

    pub fn move_selection(&mut self, down: bool, len: usize) {
        if len == 0 {
            self.selected = 0;
        } else if down {
            self.selected = (self.selected + 1) % len;
        } else {
            self.selected = (self.selected + len - 1) % len;
        }
    }

    pub fn view<'a, A: Copy + 'a, M: Clone + 'a>(
        &'a self,
        items: Vec<Item<A>>,
        on_input: impl Fn(String) -> M + 'a,
        on_submit: M,
        on_pick: impl Fn(Target<A>) -> M + 'a,
    ) -> Element<'a, M> {
        let placeholder = if let Some((placeholder, _)) = &self.choices {
            placeholder
        } else if self.is_commands() {
            "Type a command"
        } else if self.is_go_to_line() {
            "Type a line number, then a colon and a character number"
        } else if self.is_symbols() {
            "Go to symbol in editor"
        } else if self.workspace_query().is_some() {
            "Go to symbol in workspace"
        } else {
            "Search files by name (type > for commands)"
        };
        let input = text_input(placeholder, &self.query)
            .id(INPUT_ID)
            .on_input(on_input)
            .on_submit(on_submit)
            .padding([4, 8])
            .size(13)
            .style(|_, _| text_input::Style {
                background: Background::Color(theme::colors().input_bg),
                border: Border {
                    color: theme::colors().accent,
                    width: 1.0,
                    radius: 2.0.into(),
                },
                icon: theme::colors().input_fg,
                placeholder: theme::colors().input_placeholder,
                value: theme::colors().input_fg,
                selection: theme::colors().selection,
            });
        let mut list = column![];
        if items.is_empty() {
            let note = if self.is_go_to_line() {
                "Type a line number to go to"
            } else if self.is_symbols() && self.symbols.is_none() {
                "Loading symbols…"
            } else if self.is_symbols() {
                "No symbols"
            } else if self.workspace_query().is_some_and(str::is_empty) {
                "Type to search for symbols"
            } else if self.workspace_query().is_some() && self.workspace_symbols.is_none() {
                "Searching symbols…"
            } else if self.files.is_none() && !self.is_commands() && self.choices.is_none() {
                "Loading files…"
            } else {
                "No matching results"
            };
            list = list.push(
                container(text(note).size(13).color(theme::colors().description_fg))
                    .padding([6, 10]),
            );
        }
        for (i, item) in items.into_iter().enumerate() {
            let selected = i == self.selected;
            let line = row![
                highlighted(&item.label, &item.matched),
                text(item.detail)
                    .size(12)
                    .color(theme::colors().description_fg)
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center);
            list = list.push(
                button(line)
                    .width(Length::Fill)
                    .padding([3, 10])
                    .on_press(on_pick(item.target))
                    .style(move |_, status| theme::flat(selected, status, theme::colors().fg)),
            );
        }
        container(
            column![
                container(input).padding(6),
                scrollable(list).height(Length::Shrink)
            ]
            .spacing(2),
        )
        .width(600)
        .max_height(420)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::colors().quick_input_bg)),
            border: Border {
                color: theme::colors().widget_border,
                width: 1.0,
                radius: 6.0.into(),
            },
            // LIMIT: no drop shadow. iced_tiny_skia 0.14 draws shadows without the
            // damage clip, so each partial redraw (caret blink, hover) darkened the
            // list until a full repaint: visible flicker. Restore once fixed upstream.
            ..Default::default()
        })
        .into()
    }
}

/// `label` with the chars at `matched` in VS Code's highlight blue.
fn highlighted<'a, M: 'a>(label: &str, matched: &[usize]) -> Element<'a, M> {
    let mut parts = row![];
    let mut run = String::new();
    let mut run_hit = false;
    for (i, c) in label.chars().enumerate() {
        let hit = matched.contains(&i);
        if hit != run_hit && !run.is_empty() {
            parts = parts.push(text(std::mem::take(&mut run)).size(13).color(if run_hit {
                theme::colors().list_highlight
            } else {
                theme::colors().fg
            }));
        }
        run_hit = hit;
        run.push(c);
    }
    if !run.is_empty() {
        parts = parts.push(text(run).size(13).color(if run_hit {
            theme::colors().list_highlight
        } else {
            theme::colors().fg
        }));
    }
    parts.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_open_ranks_files_and_highlights_the_name() {
        let root = Path::new("/w");
        let files = vec![
            PathBuf::from("/w/src/main.rs"),
            PathBuf::from("/w/docs/manual.md"),
            PathBuf::from("/w/README.md"),
        ];
        let p = Palette::new("main", Some(files));
        let items = p.items::<u8>(root, &[]);
        assert_eq!(items[0].label, "main.rs");
        assert_eq!(items[0].detail, "src");
        assert_eq!(items[0].matched, vec![0, 1, 2, 3]);
        assert!(items.iter().all(|i| i.label != "README.md"));
    }

    #[test]
    fn leading_gt_lists_commands() {
        let commands = vec![
            (
                "View: Toggle Sidebar".to_string(),
                "Ctrl+B".to_string(),
                1u8,
            ),
            ("File: Save".into(), "Ctrl+S".into(), 2),
        ];
        let p = Palette::new(">save", Some(vec![]));
        let items = p.items(Path::new("/"), &commands);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].target, Target::Action(2));
        assert!(
            Palette::new(">", None)
                .items(Path::new("/"), &commands)
                .len()
                == 2
        );
    }

    #[test]
    fn leading_at_lists_the_outline() {
        use verdigris_application::{CompletionKind, LineCol};
        let sym = |name: &str, depth, line| DocumentSymbol {
            name: name.into(),
            detail: None,
            kind: CompletionKind::Function,
            pos: LineCol { line, col: 4 },
            range: LineCol { line, col: 0 }..LineCol { line, col: 99 },
            depth,
        };
        let mut p = Palette::new("@", None);
        assert!(
            p.items::<u8>(Path::new("/"), &[]).is_empty(),
            "still loading"
        );
        p.symbols = Some(vec![
            sym("Config", 0, 0),
            sym("parse", 1, 3),
            sym("main", 0, 9),
        ]);
        let labels = |p: &Palette| -> Vec<String> {
            p.items::<u8>(Path::new("/"), &[])
                .into_iter()
                .map(|i| i.label)
                .collect()
        };
        assert_eq!(
            labels(&p),
            ["Config", "  parse", "main"],
            "in order, nested"
        );
        p.query = "@pa".into();
        let items = p.items::<u8>(Path::new("/"), &[]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].target, Target::Line(4, 5));
    }

    #[test]
    fn hash_lists_workspace_symbols_with_their_files() {
        use verdigris_application::{CompletionKind, Location};
        let sym = |name: &str, container: Option<&str>, path: &str| WorkspaceSymbol {
            name: name.into(),
            container: container.map(Into::into),
            kind: CompletionKind::Function,
            location: Location {
                path: path.into(),
                pos: LineCol { line: 2, col: 4 },
            },
        };
        let mut p = Palette::new("#par", None);
        assert_eq!(p.workspace_query(), Some("par"));
        assert!(p.items::<u8>(Path::new("/w"), &[]).is_empty(), "asked");
        p.workspace_symbols = Some(vec![
            sym("parse", Some("config"), "/w/src/config.rs"),
            sym("main", None, "/w/src/main.rs"), // the server's fuzzier match
        ]);
        let items = p.items::<u8>(Path::new("/w"), &[]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "parse");
        assert_eq!(items[0].detail, "config  src/config.rs");
        assert_eq!(
            items[0].target,
            Target::At("/w/src/config.rs".into(), LineCol { line: 2, col: 4 })
        );
        assert_eq!(Palette::new("> #", None).workspace_query(), None);
    }

    #[test]
    fn leading_colon_goes_to_a_line() {
        let target = |q: &str| {
            Palette::new(q, None)
                .items::<u8>(Path::new("/"), &[])
                .first()
                .map(|i| i.target.clone())
        };
        assert_eq!(target(":12"), Some(Target::Line(12, 1)));
        assert_eq!(target(": 12:5"), Some(Target::Line(12, 5)));
        assert_eq!(target(":12,5"), Some(Target::Line(12, 5)));
        assert_eq!(target(":"), None);
        assert_eq!(target(":0"), None);
        assert_eq!(target(":x"), None);
        assert_eq!(target(":3:x"), None);
    }

    #[test]
    fn quick_pick_filters_choices_and_keeps_their_order() {
        let choices = vec![
            ("Dark Modern".to_string(), "Dark".to_string()),
            ("Light Modern".into(), "Light".into()),
            ("One Dark Pro".into(), "Dark · One Dark Pro".into()),
        ];
        let mut p = Palette::pick("Select Color Theme", choices, 1);
        assert_eq!(p.selected, 1);
        assert!(!p.is_commands());
        let all = p.items::<u8>(Path::new("/"), &[]);
        let targets: Vec<_> = all.iter().map(|i| i.target.clone()).collect();
        assert_eq!(
            targets,
            [Target::Choice(0), Target::Choice(1), Target::Choice(2)]
        );
        p.query = "dark".into();
        let dark = p.items::<u8>(Path::new("/"), &[]);
        assert_eq!(dark.len(), 2);
        assert!(dark.iter().all(|i| i.label.contains("Dark")));
        // A leading '>' is just text in a quick pick, not the command list.
        p.query = ">".into();
        assert!(p.items::<u8>(Path::new("/"), &[]).is_empty());
    }

    #[test]
    fn selection_wraps() {
        let mut p = Palette::new("", None);
        p.move_selection(false, 3);
        assert_eq!(p.selected, 2);
        p.move_selection(true, 3);
        assert_eq!(p.selected, 0);
        p.move_selection(true, 0);
        assert_eq!(p.selected, 0);
    }
}
