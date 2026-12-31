//! Explorer view: the project folder as a lazily expanded tree, VS Code style.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Element, Length};
use verdigris_application::{DirEntry, RepoStatus, list_dir};
use verdigris_fs::LocalFs;

use crate::theme::{self, glyph, icon};

const INDENT: f32 = 8.0;

/// Expanded folders keep their listing; collapsing forgets it, so reopening
/// a folder shows changes made on disk meanwhile.
// Lists on the UI thread, fine for normal folders (one level at a time).
/// The active file icon theme, and whether the color theme is light.
#[derive(Clone, Copy)]
pub struct FileIcons<'t> {
    pub theme: &'t verdigris_extensions::IconTheme,
    pub light: bool,
}

/// VS Code draws file icons 16 px.
const ICON_SIZE: f32 = 16.0;

fn svg_icon<'a, M: 'a>(path: &Path) -> Element<'a, M> {
    iced::widget::svg(iced::widget::svg::Handle::from_path(path))
        .width(ICON_SIZE)
        .height(ICON_SIZE)
        .into()
}

impl FileIcons<'_> {
    pub fn file<'a, M: 'a>(&self, path: &Path) -> Option<Element<'a, M>> {
        let name = path.file_name()?.to_str()?;
        let parent = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str());
        let icon = self.theme.file_icon(
            name,
            parent,
            verdigris_extensions::language_id(name),
            self.light,
        )?;
        Some(svg_icon(icon))
    }

    pub fn folder<'a, M: 'a>(&self, name: &str, open: bool) -> Option<Element<'a, M>> {
        Some(svg_icon(
            self.theme.folder_icon(name, open, false, self.light)?,
        ))
    }
}

pub struct Explorer {
    root: PathBuf,
    expanded: HashMap<PathBuf, Vec<DirEntry>>,
    error: Option<String>,
}

/// What happened on a row besides a click.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RowEvent {
    /// A right-click, at a window point.
    Menu(iced::Point),
    /// A drag started from it, or ended.
    DragStart,
    DragEnd,
    /// A button came up over it (a drop, when something is dragged).
    Drop,
}

/// A flattened, visible row.
struct Row<'a> {
    entry: &'a DirEntry,
    depth: usize,
}

impl Explorer {
    pub fn new(root: PathBuf) -> Self {
        let mut explorer = Self {
            root: root.clone(),
            expanded: HashMap::new(),
            error: None,
        };
        explorer.toggle(&root);
        explorer
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn toggle(&mut self, dir: &Path) {
        if self.expanded.remove(dir).is_some() && dir != self.root {
            return;
        }
        match list_dir(&LocalFs, dir) {
            Ok(entries) => {
                self.expanded.insert(dir.to_path_buf(), entries);
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Close every folder but the root (the Explorer's Collapse Folders).
    pub fn collapse_all(&mut self) {
        let root = self.root.clone();
        self.expanded.retain(|dir, _| *dir == root);
    }

    /// Show `dir`'s contents, opening it (and listing it again) if needed.
    pub fn open_dir(&mut self, dir: &Path) {
        if !self.expanded.contains_key(dir) {
            self.toggle(dir);
        }
    }

    /// Is `dir` shown open?
    pub fn is_open(&self, dir: &Path) -> bool {
        self.expanded.contains_key(dir)
    }

    /// The row below (or above) `from`, as (path, is a folder): what Down and
    /// Up move to; the first row when `from` isn't shown.
    pub fn step(&self, from: Option<&Path>, down: bool) -> Option<(PathBuf, bool)> {
        let rows = self.rows();
        let at = from.and_then(|p| rows.iter().position(|r| r.entry.path == p));
        let i = match at {
            None => 0,
            Some(i) if down => (i + 1).min(rows.len().saturating_sub(1)),
            Some(i) => i.saturating_sub(1),
        };
        rows.get(i).map(|r| (r.entry.path.clone(), r.entry.is_dir))
    }

    /// Is `path` a row of an open folder?
    #[cfg(test)]
    pub fn lists(&self, path: &Path) -> bool {
        self.expanded.values().flatten().any(|e| e.path == path)
    }

    /// Folders shown open, the root included: what the file watcher watches.
    pub fn expanded_dirs(&self) -> impl Iterator<Item = &Path> {
        self.expanded.keys().map(PathBuf::as_path)
    }

    /// Paths changed on disk: list their open parent folders again, and close
    /// open folders that are gone.
    pub fn refresh(&mut self, changed: &[PathBuf]) {
        let dirs: std::collections::HashSet<&Path> = changed
            .iter()
            .filter_map(|p| p.parent())
            .filter(|d| self.expanded.contains_key(*d))
            .collect();
        let dirs: Vec<PathBuf> = dirs.into_iter().map(Path::to_path_buf).collect();
        for dir in dirs {
            match list_dir(&LocalFs, &dir) {
                Ok(entries) => {
                    self.expanded.insert(dir, entries);
                }
                Err(e) if dir == self.root => self.error = Some(e.to_string()),
                Err(_) => {
                    self.expanded.remove(&dir);
                }
            }
        }
        let root = self.root.clone();
        self.expanded.retain(|dir, _| *dir == root || dir.is_dir());
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut out = Vec::new();
        self.walk(&self.root, 0, &mut out);
        out
    }

    fn walk<'a>(&'a self, dir: &Path, depth: usize, out: &mut Vec<Row<'a>>) {
        for entry in self.expanded.get(dir).into_iter().flatten() {
            out.push(Row { entry, depth });
            if entry.is_dir {
                self.walk(&entry.path, depth + 1, out);
            }
        }
    }

    pub fn view<'a, M: Clone + 'a>(
        &'a self,
        active: Option<&'a Path>,
        repo: Option<&RepoStatus>,
        icons: Option<FileIcons<'_>>,
        // (path, is a folder): a click on an entry.
        on_entry: impl Fn(PathBuf, bool) -> M + 'a,
        // A right-click or a drag on a row.
        on_row: impl Fn(PathBuf, RowEvent) -> M + Copy + 'a,
        actions: Element<'a, M>,
    ) -> Element<'a, M> {
        let folder = self
            .root
            .file_name()
            .map(|n| n.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        let c = theme::colors();
        let header = row![
            icon(glyph::CHEVRON_DOWN, 14).color(c.sidebar_fg),
            text(folder)
                .size(11)
                .color(c.sidebar_fg)
                .width(Length::Fill),
            actions,
        ]
        .spacing(2)
        .align_y(iced::Alignment::Center);
        let mut list = column![container(header).padding([3, 4])];
        for Row { entry, depth } in self.rows() {
            let open = entry.is_dir && self.expanded.contains_key(&entry.path);
            let hide_arrows = icons.is_some_and(|i| i.theme.hides_explorer_arrows());
            let twisty: Element<'a, M> = if entry.is_dir && !hide_arrows {
                icon(
                    if open {
                        glyph::CHEVRON_DOWN
                    } else {
                        glyph::CHEVRON_RIGHT
                    },
                    14,
                )
                .color(c.sidebar_fg)
                .into()
            } else if hide_arrows {
                Space::new().width(0).into()
            } else {
                Space::new().width(14).into()
            };
            let name = entry.name();
            let file_icon = icons.and_then(|i| {
                if entry.is_dir {
                    i.folder(&name, open)
                } else {
                    i.file(&entry.path)
                }
            });
            // Git decoration: the file's own state, or for a folder the first
            // change found inside it (VS Code colors such folders too).
            let change = repo.and_then(|r| {
                if entry.is_dir {
                    r.changes
                        .iter()
                        .find(|c| c.path.starts_with(&entry.path))
                        .and_then(|c| c.unstaged.or(c.staged))
                } else {
                    r.decoration(&entry.path)
                }
            });
            let color = match change {
                Some(kind) => theme::git_color(kind),
                None if entry.ignored => c.description_fg,
                None => c.sidebar_fg,
            };
            let letter: Element<'a, M> = match change.filter(|_| !entry.is_dir) {
                Some(kind) => text(kind.letter().to_string()).size(12).color(color).into(),
                None => Space::new().width(0).into(),
            };
            let label = row![
                Space::new().width(8.0 + depth as f32 * INDENT),
                twisty,
                file_icon,
                text(name.into_owned())
                    .size(13)
                    .color(color)
                    .width(Length::Fill),
                letter,
                Space::new().width(12)
            ]
            .spacing(4)
            .align_y(iced::Alignment::Center);
            let selected = active == Some(entry.path.as_path());
            let message = on_entry(entry.path.clone(), entry.is_dir);
            let path = entry.path.clone();
            let menu_path = path.clone();
            let row = crate::click_area::right_click(
                button(label)
                    .width(Length::Fill)
                    .padding([2, 0])
                    .on_press(message)
                    .style(move |_, status| theme::flat(selected, status, color)),
                move |_, at| on_row(menu_path.clone(), RowEvent::Menu(at)),
            );
            list = list.push(crate::click_area::drag_drop(
                row,
                on_row(path.clone(), RowEvent::DragStart),
                on_row(path.clone(), RowEvent::DragEnd),
                on_row(path, RowEvent::Drop),
            ));
        }
        if let Some(error) = &self.error {
            list = list.push(
                container(
                    text(error.clone())
                        .size(12)
                        .color(theme::colors().description_fg),
                )
                .padding([4, 12]),
            );
        }
        scrollable(list).height(Length::Fill).into()
    }
}
