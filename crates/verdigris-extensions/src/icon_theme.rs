//! VS Code file icon themes (`contributes.iconThemes`, e.g. Material Icon
//! Theme): icon definitions plus associations from file names, extensions,
//! language ids and folder names, with `light` overrides (ADR-0007).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Error;
use crate::theme::sibling;

/// One association set: the theme's top level, or its `light` section.
#[derive(Debug, Default)]
struct Associations {
    file: Option<String>,
    folder: Option<String>,
    folder_expanded: Option<String>,
    root_folder: Option<String>,
    root_folder_expanded: Option<String>,
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    folder_names: HashMap<String, String>,
    folder_names_expanded: HashMap<String, String>,
    root_folder_names: HashMap<String, String>,
    root_folder_names_expanded: HashMap<String, String>,
    language_ids: HashMap<String, String>,
}

impl Associations {
    fn parse(json: &Value) -> Self {
        let id = |k: &str| json.get(k).and_then(Value::as_str).map(str::to_string);
        // Keys are matched case-insensitively, as VS Code does.
        let map = |k: &str| -> HashMap<String, String> {
            json.get(k)
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            file: id("file"),
            folder: id("folder"),
            folder_expanded: id("folderExpanded"),
            root_folder: id("rootFolder"),
            root_folder_expanded: id("rootFolderExpanded"),
            file_extensions: map("fileExtensions"),
            file_names: map("fileNames"),
            folder_names: map("folderNames"),
            folder_names_expanded: map("folderNamesExpanded"),
            root_folder_names: map("rootFolderNames"),
            root_folder_names_expanded: map("rootFolderNamesExpanded"),
            language_ids: map("languageIds"),
        }
    }
}

#[derive(Debug, Default)]
pub struct IconTheme {
    /// Icon id -> image file. Font glyph icons are not loaded.
    icons: HashMap<String, PathBuf>,
    base: Associations,
    light: Associations,
    hides_explorer_arrows: bool,
}

impl IconTheme {
    pub fn load(path: &Path) -> Result<Self, Error> {
        let text = crate::read_file(path)?;
        let json = crate::jsonc::parse(&text).map_err(|e| Error::Json {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let icons = json
            .get("iconDefinitions")
            .and_then(Value::as_object)
            .map(|defs| {
                defs.iter()
                    .filter_map(|(id, def)| {
                        // LIMIT: `fontCharacter` icons (Seti, font-based themes) are
                        // skipped; load the theme's `fonts` with iced::font::load to add them.
                        let file = def.get("iconPath")?.as_str()?;
                        Some((id.clone(), normalize(&sibling(path, file))))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            icons,
            base: Associations::parse(&json),
            light: json
                .get("light")
                .map(Associations::parse)
                .unwrap_or_default(),
            hides_explorer_arrows: json
                .get("hidesExplorerArrows")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn hides_explorer_arrows(&self) -> bool {
        self.hides_explorer_arrows
    }

    /// The association sets to consult in order: `light` first on light themes.
    fn sets(&self, light: bool) -> impl Iterator<Item = &Associations> {
        light.then_some(&self.light).into_iter().chain([&self.base])
    }

    fn icon(&self, id: Option<&String>) -> Option<&Path> {
        self.icons.get(id?).map(PathBuf::as_path)
    }

    /// The icon of a file named `name` (in folder `parent`), as VS Code picks
    /// it: file name, then the longest matching extension, then language,
    /// then the default file icon.
    pub fn file_icon(
        &self,
        name: &str,
        parent: Option<&str>,
        language: Option<&str>,
        light: bool,
    ) -> Option<&Path> {
        let name = name.to_lowercase();
        let qualified = parent.map(|p| format!("{}/{name}", p.to_lowercase()));
        let by_name = self.sets(light).find_map(|a| {
            qualified
                .as_ref()
                .and_then(|q| a.file_names.get(q))
                .or_else(|| a.file_names.get(&name))
        });
        if let Some(icon) = self.icon(by_name) {
            return Some(icon);
        }
        // "a.test.ts": try "test.ts", then "ts".
        for (i, _) in name.match_indices('.') {
            let ext = &name[i + 1..];
            if ext.is_empty() {
                continue;
            }
            if let Some(icon) = self.icon(self.sets(light).find_map(|a| a.file_extensions.get(ext)))
            {
                return Some(icon);
            }
        }
        if let Some(language) = language
            && let Some(icon) =
                self.icon(self.sets(light).find_map(|a| a.language_ids.get(language)))
        {
            return Some(icon);
        }
        self.icon(self.sets(light).find_map(|a| a.file.as_ref()))
    }

    pub fn folder_icon(
        &self,
        name: &str,
        expanded: bool,
        root: bool,
        light: bool,
    ) -> Option<&Path> {
        let name = name.to_lowercase();
        let named = self.sets(light).find_map(|a| match (root, expanded) {
            (true, true) => a.root_folder_names_expanded.get(&name),
            (true, false) => a.root_folder_names.get(&name),
            (false, true) => a.folder_names_expanded.get(&name),
            (false, false) => a.folder_names.get(&name),
        });
        if let Some(icon) = self.icon(named) {
            return Some(icon);
        }
        let default = self.sets(light).find_map(|a| match (root, expanded) {
            (true, true) => a
                .root_folder_expanded
                .as_ref()
                .or(a.folder_expanded.as_ref()),
            (true, false) => a.root_folder.as_ref().or(a.folder.as_ref()),
            (false, true) => a.folder_expanded.as_ref(),
            (false, false) => a.folder.as_ref(),
        });
        self.icon(default)
    }
}

/// `a/dist/./../icons/x.svg` -> `a/icons/x.svg` (icon themes point up out of
/// their JSON's folder), so identical icons share one path and one cache entry.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// VS Code language id for a file extension, for `languageIds` associations
/// (the common ones; most icon themes also map these by extension).
pub fn language_id(file_name: &str) -> Option<&'static str> {
    let lower = file_name.to_lowercase();
    match lower.as_str() {
        "makefile" | "gnumakefile" => return Some("makefile"),
        "dockerfile" => return Some("dockerfile"),
        "cmakelists.txt" => return Some("cmake"),
        _ => {}
    }
    let ext = lower.rsplit_once('.')?.1;
    Some(match ext {
        "rs" => "rust",
        "py" | "pyw" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "json" => "json",
        "jsonc" => "jsonc",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "shellscript",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "cs" => "csharp",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "rb" => "ruby",
        "php" => "php",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "less" => "less",
        "sql" => "sql",
        "xml" => "xml",
        "lua" => "lua",
        "dart" => "dart",
        "swift" => "swift",
        "txt" => "plaintext",
        "log" => "log",
        "ini" | "cfg" => "ini",
        "bat" | "cmd" => "bat",
        "ps1" => "powershell",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(tag: &str, json: &str) -> (PathBuf, IconTheme) {
        let dir =
            std::env::temp_dir().join(format!("verdigris-icons-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(dir.join("dist")).unwrap();
        let file = dir.join("dist/icons.json");
        std::fs::write(&file, json).unwrap();
        (dir.clone(), IconTheme::load(&file).unwrap())
    }

    const JSON: &str = r#"{
        "iconDefinitions": {
            "file": { "iconPath": "./../icons/file.svg" },
            "rust": { "iconPath": "./../icons/rust.svg" },
            "test-ts": { "iconPath": "./../icons/test-ts.svg" },
            "ts": { "iconPath": "./../icons/ts.svg" },
            "cargo": { "iconPath": "./../icons/cargo.svg" },
            "stylelint": { "iconPath": "./../icons/stylelint.svg" },
            "make": { "iconPath": "./../icons/make.svg" },
            "folder": { "iconPath": "./../icons/folder.svg" },
            "folder-open": { "iconPath": "./../icons/folder-open.svg" },
            "folder-src": { "iconPath": "./../icons/folder-src.svg" },
            "root": { "iconPath": "./../icons/root.svg" },
            "toml": { "iconPath": "./../icons/toml.svg" },
            "toml_light": { "iconPath": "./../icons/toml_light.svg" },
            "glyph": { "fontCharacter": "\\E001", "fontId": "seti" }
        },
        "file": "file",
        "folder": "folder",
        "folderExpanded": "folder-open",
        "rootFolder": "root",
        "fileExtensions": { "rs": "rust", "test.ts": "test-ts", "ts": "ts", "TOML": "toml", "g": "glyph" },
        "fileNames": { "Cargo.toml": "cargo", ".config/stylelintrc": "stylelint" },
        "folderNames": { "src": "folder-src" },
        "languageIds": { "makefile": "make" },
        "light": { "fileExtensions": { "toml": "toml_light" } },
        "hidesExplorerArrows": true,
    }"#;

    #[test]
    fn files_match_names_then_longest_extension_then_language() {
        let (dir, t) = theme("files", JSON);
        let icon = |name, parent, lang, light| {
            t.file_icon(name, parent, lang, light)
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(str::to_string)
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(icon("main.rs", None, None, false), some("rust.svg"));
        assert_eq!(
            icon("Cargo.toml", None, None, false),
            some("cargo.svg"),
            "name beats extension"
        );
        assert_eq!(
            icon("x.toml", None, None, false),
            some("toml.svg"),
            "keys ignore case"
        );
        assert_eq!(
            icon("x.toml", None, None, true),
            some("toml_light.svg"),
            "light override"
        );
        assert_eq!(
            icon("app.test.ts", None, None, false),
            some("test-ts.svg"),
            "longest extension"
        );
        assert_eq!(icon("app.ts", None, None, false), some("ts.svg"));
        assert_eq!(
            icon("stylelintrc", Some(".config"), None, false),
            some("stylelint.svg")
        );
        assert_eq!(
            icon("stylelintrc", Some("src"), None, false),
            some("file.svg")
        );
        assert_eq!(
            icon("Makefile", None, language_id("Makefile"), false),
            some("make.svg")
        );
        assert_eq!(
            icon("notes.xyz", None, None, false),
            some("file.svg"),
            "default"
        );
        assert_eq!(
            icon("font.g", None, None, false),
            some("file.svg"),
            "font icons skipped"
        );
        // Paths are normalized out of dist/.
        assert_eq!(
            t.file_icon("main.rs", None, None, false),
            Some(dir.join("icons/rust.svg").as_path())
        );
        assert!(t.hides_explorer_arrows());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_have_named_expanded_and_root_icons() {
        let (dir, t) = theme("folders", JSON);
        let icon = |name, expanded, root| {
            t.folder_icon(name, expanded, root, false)
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(str::to_string)
        };
        assert_eq!(icon("SRC", false, false).as_deref(), Some("folder-src.svg"));
        assert_eq!(icon("docs", false, false).as_deref(), Some("folder.svg"));
        assert_eq!(
            icon("docs", true, false).as_deref(),
            Some("folder-open.svg")
        );
        assert_eq!(icon("proj", false, true).as_deref(), Some("root.svg"));
        // No rootFolderExpanded: the expanded folder icon stands in.
        assert_eq!(icon("proj", true, true).as_deref(), Some("folder-open.svg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_theme_has_no_icons() {
        let (dir, t) = theme("empty", "{}");
        assert_eq!(t.file_icon("a.rs", None, None, false), None);
        assert_eq!(t.folder_icon("a", false, false, false), None);
        assert!(!t.hides_explorer_arrows());
        assert!(IconTheme::load(&dir.join("missing.json")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn language_ids_for_common_files() {
        assert_eq!(language_id("main.rs"), Some("rust"));
        assert_eq!(language_id("Makefile"), Some("makefile"));
        assert_eq!(language_id("a.TSX"), Some("typescriptreact"));
        assert_eq!(language_id("README"), None);
        assert_eq!(language_id("a.unknown"), None);
    }
}
