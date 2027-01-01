//! Reopening a folder as it was left, as VS Code does: open files with their
//! cursor and scroll, open Explorer folders, and the layout. One
//! `sessions.json` next to settings.json holds the most recent folders, and
//! the last layout of any window: what a folder seen for the first time, or a
//! single file, opens with.
//!
//! Hot exit (`files.hotExit`): unsaved text, untitled tabs included, is kept in
//! backup files beside it and comes back as unsaved changes.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use verdigris_application::FileSystem as _;
use verdigris_fs::LocalFs;

/// Folders remembered; the least recently closed are dropped.
const MAX_FOLDERS: usize = 30;

#[derive(Debug, Clone, PartialEq)]
pub struct OpenFile {
    /// `None` for an untitled tab, which only comes back with a backup.
    pub path: Option<PathBuf>,
    /// 0-based cursor line and column.
    pub line: usize,
    pub col: usize,
    /// Editor scroll offset, in pixels.
    pub top: f32,
    /// Its unsaved text, kept at close (hot exit).
    pub backup: Option<PathBuf>,
    /// The first lines of its folded regions.
    pub folds: Vec<usize>,
    /// Its tab was pinned.
    pub pinned: bool,
}

/// Where `root`'s hot exit backups are kept: beside the sessions file, one
/// folder per workspace folder.
// LIMIT: folders dropped from sessions.json (past MAX_FOLDERS) leave theirs behind.
pub fn backup_dir(sessions: &Path, root: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut h);
    let dir = sessions.parent().unwrap_or(Path::new("."));
    dir.join("backups").join(format!("{:016x}", h.finish()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub sidebar: bool,
    pub sidebar_right: bool,
    pub sidebar_width: f32,
    pub panel: bool,
    pub panel_height: f32,
    pub secondary: bool,
    pub secondary_width: f32,
    pub status_bar: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub files: Vec<OpenFile>,
    /// Index into `files`.
    pub active: Option<usize>,
    /// Open Explorer folders besides the root.
    pub expanded: Vec<PathBuf>,
    pub layout: Layout,
    /// Split editor groups, when there were several: each one's tabs (into
    /// `files`) and active tab; side by side or stacked; the focused one.
    pub groups: Vec<SavedGroup>,
    pub split_down: bool,
    pub focused_group: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedGroup {
    pub tabs: Vec<usize>,
    pub active: Option<usize>,
    /// Its dragged size along the split, if it was resized.
    pub size: Option<f32>,
}

// LIMIT: paths are stored as UTF-8 strings; non-UTF-8 paths come back mangled
// (and fail to open, which restoring skips).
fn path(p: &Path) -> Value {
    Value::from(p.to_string_lossy())
}

impl Session {
    fn to_json(&self) -> Value {
        let l = &self.layout;
        json!({
            "files": self.files.iter().map(|f| json!({
                "path": f.path.as_deref().map(path),
                "line": f.line,
                "col": f.col,
                "top": f.top,
                "backup": f.backup.as_deref().map(path),
                "folds": f.folds,
                "pinned": f.pinned,
            })).collect::<Vec<_>>(),
            "active": self.active,
            "expanded": self.expanded.iter().map(|p| path(p)).collect::<Vec<_>>(),
            "layout": layout_json(l),
            "groups": self.groups.iter().map(|g| json!({"tabs": g.tabs, "active": g.active, "size": g.size})).collect::<Vec<_>>(),
            "splitDown": self.split_down,
            "focusedGroup": self.focused_group,
        })
    }

    /// Missing or mistyped entries fall back to `layout`'s values or are skipped,
    /// so a session written by another version still restores what it can.
    fn from_json(v: &Value, layout: Layout) -> Self {
        let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).map(|n| n as usize);
        let files = v
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|f| {
                let text = |k: &str| f.get(k).and_then(Value::as_str).map(PathBuf::from);
                let (path, backup) = (text("path"), text("backup"));
                (path.is_some() || backup.is_some()).then(|| OpenFile {
                    path,
                    line: num(f, "line").unwrap_or(0),
                    col: num(f, "col").unwrap_or(0),
                    top: f.get("top").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                    backup,
                    folds: f
                        .get("folds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|l| l.as_u64().map(|l| l as usize))
                        .collect(),
                    pinned: f.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect();
        let expanded = v
            .get("expanded")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some(p.as_str()?.into()))
            .collect();
        let groups = v
            .get("groups")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|g| SavedGroup {
                tabs: g
                    .get("tabs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t.as_u64().map(|t| t as usize))
                    .collect(),
                active: num(g, "active"),
                size: g
                    .get("size")
                    .and_then(Value::as_f64)
                    .filter(|s| (120.0..=20_000.0).contains(s))
                    .map(|s| s as f32),
            })
            .collect();
        Self {
            files,
            active: num(v, "active"),
            expanded,
            layout: layout_from(v.get("layout"), layout),
            groups,
            split_down: v.get("splitDown").and_then(Value::as_bool).unwrap_or(false),
            focused_group: num(v, "focusedGroup").unwrap_or(0),
        }
    }
}

fn layout_json(l: &Layout) -> Value {
    json!({
        "sidebar": l.sidebar,
        "sidebarRight": l.sidebar_right,
        "sidebarWidth": l.sidebar_width,
        "panel": l.panel,
        "panelHeight": l.panel_height,
        "secondary": l.secondary,
        "secondaryWidth": l.secondary_width,
        "statusBar": l.status_bar,
    })
}

/// A stored layout; what is missing or mistyped keeps `layout`'s value.
fn layout_from(v: Option<&Value>, layout: Layout) -> Layout {
    let l = v.cloned().unwrap_or_default();
    let flag = |k: &str, d: bool| l.get(k).and_then(Value::as_bool).unwrap_or(d);
    let size = |k: &str, d: f32| l.get(k).and_then(Value::as_f64).map_or(d, |n| n as f32);
    Layout {
        sidebar: flag("sidebar", layout.sidebar),
        sidebar_right: flag("sidebarRight", layout.sidebar_right),
        sidebar_width: size("sidebarWidth", layout.sidebar_width),
        panel: flag("panel", layout.panel),
        panel_height: size("panelHeight", layout.panel_height),
        secondary: flag("secondary", layout.secondary),
        secondary_width: size("secondaryWidth", layout.secondary_width),
        status_bar: flag("statusBar", layout.status_bar),
    }
}

/// The whole file: `folders` and the last `layout`.
fn read_doc(file: &Path) -> Map<String, Value> {
    LocalFs
        .read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn read_all(file: &Path) -> Map<String, Value> {
    read_doc(file)
        .get("folders")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn write_doc(file: &Path, mut doc: Map<String, Value>) -> std::io::Result<()> {
    doc.insert("version".into(), 1.into());
    let text = serde_json::to_string_pretty(&doc).map_err(std::io::Error::other)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    LocalFs.write_atomic(file, text.as_bytes())
}

/// The last layout of any window, with `layout` filling in what it lacks.
pub fn load_layout(file: &Path, layout: Layout) -> Option<Layout> {
    read_doc(file)
        .get("layout")
        .map(|l| layout_from(Some(l), layout))
}

/// Remember `layout` as the last one, for windows that have none of their own.
pub fn save_layout(file: &Path, layout: &Layout) -> std::io::Result<()> {
    let mut doc = read_doc(file);
    doc.insert("layout".into(), layout_json(layout));
    write_doc(file, doc)
}

/// The last window's size (width, height), when it was a sensible one.
pub fn window_size(file: &Path) -> Option<(f32, f32)> {
    let doc = read_doc(file);
    let w = doc.get("window")?;
    let side = |k: &str, min: f64| {
        w.get(k)
            .and_then(Value::as_f64)
            .filter(|v| (min..=20_000.0).contains(v))
    };
    Some((side("width", 400.0)? as f32, side("height", 300.0)? as f32))
}

/// Whether the last window was maximized.
pub fn window_maximized(file: &Path) -> bool {
    read_doc(file)
        .get("window")
        .and_then(|w| w.get("maximized"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Remember the window for the next start: maximized, or its size (a
/// maximized window keeps the size it had before).
pub fn save_window(file: &Path, size: (f32, f32), maximized: bool) -> std::io::Result<()> {
    let mut doc = read_doc(file);
    let (width, height) = if maximized {
        window_size(file).unwrap_or(size)
    } else {
        size
    };
    doc.insert(
        "window".into(),
        json!({"width": width, "height": height, "maximized": maximized}),
    );
    write_doc(file, doc)
}

/// The session saved for `root`, with `layout` filling in what it lacks.
pub fn load(file: &Path, root: &Path, layout: Layout) -> Option<Session> {
    let all = read_all(file);
    let saved = all.get(root.to_string_lossy().as_ref())?;
    Some(Session::from_json(saved, layout))
}

/// The folders remembered, most recently closed first (File > Open Recent).
pub fn recent_folders(file: &Path) -> Vec<PathBuf> {
    let mut all: Vec<(u64, PathBuf)> = read_all(file)
        .into_iter()
        .map(|(k, v)| {
            (
                v.get("saved").and_then(Value::as_u64).unwrap_or(0),
                k.into(),
            )
        })
        .collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    all.into_iter().map(|(_, p)| p).collect()
}

/// Remember `session` for `root`, keeping the `MAX_FOLDERS` most recent folders.
pub fn save(file: &Path, root: &Path, session: &Session, now: u64) -> std::io::Result<()> {
    let mut all = read_all(file);
    let mut entry = session.to_json();
    if let Some(obj) = entry.as_object_mut() {
        obj.insert("saved".into(), now.into());
    }
    all.insert(root.to_string_lossy().into_owned(), entry);
    if all.len() > MAX_FOLDERS {
        let mut by_age: Vec<(u64, String)> = all
            .iter()
            .map(|(k, v)| {
                (
                    v.get("saved").and_then(Value::as_u64).unwrap_or(0),
                    k.clone(),
                )
            })
            .collect();
        by_age.sort();
        for (_, key) in by_age.iter().take(all.len() - MAX_FOLDERS) {
            all.remove(key);
        }
    }
    let mut doc = read_doc(file);
    doc.insert("folders".into(), Value::Object(all));
    write_doc(file, doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Layout = Layout {
        sidebar: true,
        sidebar_right: false,
        sidebar_width: 260.0,
        panel: false,
        panel_height: 240.0,
        secondary: false,
        secondary_width: 340.0,
        status_bar: true,
    };

    fn sample() -> Session {
        Session {
            files: vec![
                OpenFile {
                    path: Some("/w/src/main.rs".into()),
                    line: 12,
                    col: 4,
                    top: 95.0,
                    backup: None,
                    folds: vec![3, 10],
                    pinned: true,
                },
                OpenFile {
                    path: None,
                    line: 0,
                    col: 2,
                    top: 0.0,
                    backup: Some("/state/backups/x/1.txt".into()),
                    folds: Vec::new(),
                    pinned: false,
                },
            ],
            active: Some(0),
            expanded: vec!["/w/src".into()],
            layout: Layout {
                panel: true,
                sidebar_width: 300.0,
                ..LAYOUT
            },
            groups: vec![
                SavedGroup {
                    tabs: vec![0, 1],
                    active: Some(1),
                    size: Some(400.0),
                },
                SavedGroup {
                    tabs: vec![0],
                    active: Some(0),
                    size: None,
                },
            ],
            split_down: true,
            focused_group: 1,
        }
    }

    #[test]
    fn round_trips_per_folder_and_keeps_the_most_recent() {
        let dir = std::env::temp_dir().join(format!("verdigris-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("sessions.json");
        assert_eq!(load(&file, Path::new("/w"), LAYOUT), None, "no file yet");
        save(&file, Path::new("/w"), &sample(), 1).unwrap();
        assert_eq!(load(&file, Path::new("/w"), LAYOUT), Some(sample()));
        assert_eq!(load(&file, Path::new("/other"), LAYOUT), None);
        for i in 0..MAX_FOLDERS as u64 {
            save(&file, Path::new(&format!("/f{i}")), &sample(), 2 + i).unwrap();
        }
        assert_eq!(read_all(&file).len(), MAX_FOLDERS);
        assert_eq!(
            load(&file, Path::new("/w"), LAYOUT),
            None,
            "the oldest went"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_last_layout_is_kept_beside_the_folders() {
        let dir = std::env::temp_dir().join(format!("verdigris-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("sessions.json");
        assert_eq!(load_layout(&file, LAYOUT), None);
        save(&file, Path::new("/w"), &sample(), 1).unwrap();
        let wide = Layout {
            sidebar_width: 420.0,
            panel: true,
            ..LAYOUT
        };
        save_layout(&file, &wide).unwrap();
        assert_eq!(load_layout(&file, LAYOUT), Some(wide));
        assert!(
            load(&file, Path::new("/w"), LAYOUT).is_some(),
            "folders kept"
        );
        save(&file, Path::new("/x"), &sample(), 2).unwrap();
        assert_eq!(load_layout(&file, LAYOUT), Some(wide), "layout kept");
        assert_eq!(window_size(&file), None);
        save_window(&file, (1500.0, 900.0), false).unwrap();
        assert_eq!(window_size(&file), Some((1500.0, 900.0)));
        assert_eq!(load_layout(&file, LAYOUT), Some(wide), "layout kept");
        // Maximized: remembered, with the size from before.
        save_window(&file, (3000.0, 2000.0), true).unwrap();
        assert!(window_maximized(&file));
        assert_eq!(window_size(&file), Some((1500.0, 900.0)));
        save_window(&file, (10.0, 900.0), false).unwrap();
        assert_eq!(window_size(&file), None, "too small to use");
        assert!(!window_maximized(&file));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_or_odd_entries_restore_what_they_can() {
        let v = json!({
            "files": [{"path": "/a.rs", "line": 3}, {"line": 1}, 7],
            "active": "x",
            "layout": {"panel": true, "sidebarWidth": "wide"},
        });
        let s = Session::from_json(&v, LAYOUT);
        assert_eq!(s.files.len(), 1);
        assert_eq!((s.files[0].line, s.files[0].col), (3, 0));
        assert_eq!(s.active, None);
        assert_eq!(
            s.layout,
            Layout {
                panel: true,
                ..LAYOUT
            }
        );
    }
}
