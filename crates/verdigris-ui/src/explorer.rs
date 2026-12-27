//! Explorer sidebar: the project folder as a lazily expanded tree.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::{column, container, mouse_area, row, scrollable, text};
use iced::{Color, Element, Length};
use verdigris_application::{DirEntry, list_dir};
use verdigris_fs::LocalFs;

const FG: Color = Color::from_rgb8(0xcb, 0xd5, 0xe1);
const IGNORED: Color = Color::from_rgb8(0x64, 0x74, 0x8b);
const ACTIVE_BG: Color = Color::from_rgb8(0x13, 0x4e, 0x4a);
const INDENT: f32 = 12.0;

/// Expanded folders keep their listing; collapsing forgets it, so reopening
/// a folder shows changes made on disk meanwhile.
// LIMIT: no file watcher; an expanded folder only refreshes when re-expanded.
// Lists on the UI thread, fine for normal folders (one level at a time).
pub struct Explorer {
    root: PathBuf,
    expanded: HashMap<PathBuf, Vec<DirEntry>>,
    error: Option<String>,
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
        on_dir: impl Fn(PathBuf) -> M + 'a,
        on_file: impl Fn(PathBuf) -> M + 'a,
    ) -> Element<'a, M> {
        let title = self
            .root
            .file_name()
            .map(|n| n.to_string_lossy().to_uppercase())
            .unwrap_or_default();
        let mut list = column![].spacing(0);
        for Row { entry, depth } in self.rows() {
            let open = entry.is_dir && self.expanded.contains_key(&entry.path);
            let marker = match (entry.is_dir, open) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                (false, _) => "  ",
            };
            let color = if entry.ignored { IGNORED } else { FG };
            let label = row![
                text(marker).size(13).color(IGNORED),
                text(entry.name().into_owned()).size(13).color(color)
            ];
            let is_active = active == Some(entry.path.as_path());
            let cell = container(label)
                .padding(iced::Padding {
                    top: 2.0,
                    bottom: 2.0,
                    left: 8.0 + depth as f32 * INDENT,
                    right: 8.0,
                })
                .width(Length::Fill)
                .style(move |_| {
                    if is_active {
                        crate::editor::filled(ACTIVE_BG)
                    } else {
                        container::Style::default()
                    }
                });
            let message = if entry.is_dir {
                on_dir(entry.path.clone())
            } else {
                on_file(entry.path.clone())
            };
            list = list.push(
                mouse_area(cell)
                    .on_press(message)
                    .interaction(iced::mouse::Interaction::Pointer),
            );
        }
        let mut body = column![container(text(title).size(11).color(IGNORED)).padding([8, 12])];
        if let Some(error) = &self.error {
            body = body.push(
                container(
                    text(error.clone())
                        .size(12)
                        .color(Color::from_rgb8(0xf8, 0x71, 0x71)),
                )
                .padding([4, 12]),
            );
        }
        body.push(scrollable(list).height(Length::Fill)).into()
    }
}
