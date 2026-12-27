//! Quick Open (Ctrl+P) and the Command Palette (Ctrl+Shift+P) share one overlay,
//! as in VS Code: a leading `>` turns Quick Open into the command list.

use std::path::{Path, PathBuf};

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Background, Border, Element, Length};
use verdigris_application::fuzzy_match;

use crate::theme;

pub const INPUT_ID: &str = "quick-input";
const MAX_ITEMS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target<A> {
    Action(A),
    File(PathBuf),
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
}

impl Palette {
    pub fn new(query: &str, files: Option<Vec<PathBuf>>) -> Self {
        Self {
            query: query.into(),
            selected: 0,
            files,
        }
    }

    pub fn is_commands(&self) -> bool {
        self.query.starts_with('>')
    }

    /// Matching entries, best first. `commands` are (label, keybinding, action).
    pub fn items<A: Copy>(&self, root: &Path, commands: &[(String, String, A)]) -> Vec<Item<A>> {
        let mut scored: Vec<(i32, Item<A>)> = Vec::new();
        if let Some(query) = self.query.strip_prefix('>') {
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
        let placeholder = if self.is_commands() {
            "Type a command"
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
                background: Background::Color(theme::INPUT_BG),
                border: Border {
                    color: theme::ACCENT,
                    width: 1.0,
                    radius: 2.0.into(),
                },
                icon: theme::FG,
                placeholder: theme::DESCRIPTION_FG,
                value: theme::FG,
                selection: theme::SELECTION,
            });
        let mut list = column![];
        if items.is_empty() {
            let note = if self.files.is_none() && !self.is_commands() {
                "Loading files…"
            } else {
                "No matching results"
            };
            list = list
                .push(container(text(note).size(13).color(theme::DESCRIPTION_FG)).padding([6, 10]));
        }
        for (i, item) in items.into_iter().enumerate() {
            let selected = i == self.selected;
            let line = row![
                highlighted(&item.label, &item.matched),
                text(item.detail).size(12).color(theme::DESCRIPTION_FG)
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center);
            list = list.push(
                button(line)
                    .width(Length::Fill)
                    .padding([3, 10])
                    .on_press(on_pick(item.target))
                    .style(move |_, status| theme::flat(selected, status, theme::FG)),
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
            background: Some(Background::Color(theme::QUICK_INPUT_BG)),
            border: Border {
                color: theme::WIDGET_BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: iced::Shadow {
                color: iced::Color::from_rgba8(0, 0, 0, 0.36),
                offset: iced::Vector::new(0.0, 0.0),
                blur_radius: 8.0,
            },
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
                theme::LIST_HIGHLIGHT
            } else {
                theme::FG
            }));
        }
        run_hit = hit;
        run.push(c);
    }
    if !run.is_empty() {
        parts = parts.push(text(run).size(13).color(if run_hit {
            theme::LIST_HIGHLIGHT
        } else {
            theme::FG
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
