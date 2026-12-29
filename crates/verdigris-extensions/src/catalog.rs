//! Where themes come from: VS Code's default themes bundled in the binary,
//! and `contributes.themes` of extensions installed on disk (Verdigris' own
//! folder first, then VS Code's and VSCodium's, read-only).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::theme::{ColorTheme, ThemeKind, sibling};
use crate::{Error, read_file};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeSource {
    /// A file name among the bundled VS Code themes.
    Builtin(&'static str),
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeEntry {
    pub label: String,
    pub kind: ThemeKind,
    pub source: ThemeSource,
    /// Display name of the contributing extension; empty for bundled themes.
    pub extension: String,
}

/// VS Code's `extensions/theme-defaults` (MIT, see themes/LICENSE.txt).
const BUNDLED: [(&str, &str); 10] = [
    (
        "dark_modern.json",
        include_str!("../themes/dark_modern.json"),
    ),
    ("dark_plus.json", include_str!("../themes/dark_plus.json")),
    ("dark_vs.json", include_str!("../themes/dark_vs.json")),
    (
        "light_modern.json",
        include_str!("../themes/light_modern.json"),
    ),
    ("light_plus.json", include_str!("../themes/light_plus.json")),
    ("light_vs.json", include_str!("../themes/light_vs.json")),
    ("hc_black.json", include_str!("../themes/hc_black.json")),
    ("hc_light.json", include_str!("../themes/hc_light.json")),
    ("2026-dark.json", include_str!("../themes/2026-dark.json")),
    ("2026-light.json", include_str!("../themes/2026-light.json")),
];

/// Labels and kinds from theme-defaults' package.json / package.nls.json.
const BUILTIN: [(&str, &str, ThemeKind); 10] = [
    ("Dark Modern", "dark_modern.json", ThemeKind::Dark),
    ("Light Modern", "light_modern.json", ThemeKind::Light),
    ("Dark+", "dark_plus.json", ThemeKind::Dark),
    ("Light+", "light_plus.json", ThemeKind::Light),
    ("Dark (Visual Studio)", "dark_vs.json", ThemeKind::Dark),
    ("Light (Visual Studio)", "light_vs.json", ThemeKind::Light),
    (
        "Dark High Contrast",
        "hc_black.json",
        ThemeKind::HighContrastDark,
    ),
    (
        "Light High Contrast",
        "hc_light.json",
        ThemeKind::HighContrastLight,
    ),
    ("Dark 2026", "2026-dark.json", ThemeKind::Dark),
    ("Light 2026", "2026-light.json", ThemeKind::Light),
];

pub const DEFAULT_THEME: &str = "Dark Modern";

pub fn builtin_themes() -> Vec<ThemeEntry> {
    BUILTIN
        .iter()
        .map(|&(label, file, kind)| ThemeEntry {
            label: label.into(),
            kind,
            source: ThemeSource::Builtin(file),
            extension: String::new(),
        })
        .collect()
}

pub fn default_theme() -> ThemeEntry {
    ThemeEntry {
        label: DEFAULT_THEME.into(),
        kind: ThemeKind::Dark,
        source: ThemeSource::Builtin("dark_modern.json"),
        extension: String::new(),
    }
}

impl ThemeEntry {
    pub fn load(&self) -> Result<ColorTheme, Error> {
        match &self.source {
            ThemeSource::Builtin(file) => {
                ColorTheme::load(Path::new(file), self.kind, &mut |path: &Path| {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    BUNDLED
                        .iter()
                        .find(|(file, _)| *file == name)
                        .map(|(_, text)| (*text).to_string())
                        .ok_or_else(|| Error::Invalid(format!("no bundled theme file {name}")))
                })
            }
            ThemeSource::File(path) => ColorTheme::load(path, self.kind, &mut |p| read_file(p)),
        }
    }
}

/// Extension folders under `dirs`, in search order: hidden folders and the
/// versions VS Code marked replaced (`.obsolete`) are skipped.
fn extension_folders(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let obsolete = read_file(&dir.join(".obsolete"))
            .ok()
            .and_then(|t| crate::jsonc::parse(&t).ok())
            .unwrap_or(Value::Null);
        let mut folders: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                !name.starts_with('.') && obsolete.get(name).is_none()
            })
            .collect();
        folders.sort();
        all.extend(folders);
    }
    all
}

/// Themes contributed by the extensions under `dirs`, dark ones first, then
/// light, then high contrast, each by label. An earlier folder wins a label
/// clash; unreadable extensions are skipped (one bad folder must not hide the rest).
pub fn installed_themes(dirs: &[PathBuf]) -> Vec<ThemeEntry> {
    let mut found: Vec<ThemeEntry> = Vec::new();
    for folder in extension_folders(dirs) {
        for entry in extension_themes(&folder).unwrap_or_default() {
            if !found.iter().any(|t| t.label == entry.label) {
                found.push(entry);
            }
        }
    }
    found.sort_by(|a, b| {
        (group(a.kind), a.label.to_lowercase()).cmp(&(group(b.kind), b.label.to_lowercase()))
    });
    found
}

/// A file icon theme an extension contributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconThemeEntry {
    /// What settings.json stores (`workbench.iconTheme`).
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    pub extension: String,
}

impl IconThemeEntry {
    pub fn load(&self) -> Result<crate::IconTheme, Error> {
        crate::IconTheme::load(&self.path)
    }
}

/// File icon themes of the extensions under `dirs`, by label; the first
/// folder wins an id clash.
pub fn installed_icon_themes(dirs: &[PathBuf]) -> Vec<IconThemeEntry> {
    let mut found: Vec<IconThemeEntry> = Vec::new();
    for folder in extension_folders(dirs) {
        for entry in extension_icon_themes(&folder).unwrap_or_default() {
            if !found.iter().any(|t| t.id == entry.id) {
                found.push(entry);
            }
        }
    }
    found.sort_by_key(|t| t.label.to_lowercase());
    found
}

/// The `contributes.iconThemes` of one extension folder.
pub fn extension_icon_themes(folder: &Path) -> Result<Vec<IconThemeEntry>, Error> {
    let manifest = folder.join("package.json");
    let json = parse_file(&manifest)?;
    let nls = parse_file(&folder.join("package.nls.json")).unwrap_or(Value::Null);
    let text = |v: Option<&Value>| localized(v.and_then(Value::as_str).unwrap_or(""), &nls);
    let extension = match text(json.get("displayName")) {
        name if name.is_empty() => text(json.get("name")),
        name => name,
    };
    Ok(json
        .pointer("/contributes/iconThemes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|theme| {
            let id = theme.get("id")?.as_str()?.to_string();
            let path = theme.get("path")?.as_str()?;
            let label = match text(theme.get("label")) {
                label if label.is_empty() => id.clone(),
                label => label,
            };
            Some(IconThemeEntry {
                id,
                label,
                path: sibling(&manifest, path),
                extension: extension.clone(),
            })
        })
        .collect())
}

fn group(kind: ThemeKind) -> u8 {
    match kind {
        ThemeKind::Dark => 0,
        ThemeKind::Light => 1,
        ThemeKind::HighContrastDark | ThemeKind::HighContrastLight => 2,
    }
}

/// The `contributes.themes` of one extension folder.
pub fn extension_themes(folder: &Path) -> Result<Vec<ThemeEntry>, Error> {
    let manifest = folder.join("package.json");
    let json = parse_file(&manifest)?;
    let nls = parse_file(&folder.join("package.nls.json")).unwrap_or(Value::Null);
    let text = |v: Option<&Value>| localized(v.and_then(Value::as_str).unwrap_or(""), &nls);
    let extension = match text(json.get("displayName")) {
        name if name.is_empty() => text(json.get("name")),
        name => name,
    };
    let themes = json
        .pointer("/contributes/themes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    Ok(themes
        .iter()
        .filter_map(|theme| {
            let path = theme.get("path")?.as_str()?;
            let label = match text(theme.get("label")) {
                label if label.is_empty() => text(theme.get("id")),
                label => label,
            };
            (!label.is_empty()).then(|| ThemeEntry {
                label,
                kind: theme
                    .get("uiTheme")
                    .and_then(Value::as_str)
                    .and_then(ThemeKind::from_ui_theme)
                    .unwrap_or_default(),
                source: ThemeSource::File(sibling(&manifest, path)),
                extension: extension.clone(),
            })
        })
        .collect())
}

fn parse_file(path: &Path) -> Result<Value, Error> {
    crate::jsonc::parse(&read_file(path)?).map_err(|e| Error::Json {
        path: path.to_path_buf(),
        message: e.to_string(),
    })
}

/// `%key%` placeholders resolved through package.nls.json, as VS Code does.
fn localized(text: &str, nls: &Value) -> String {
    text.strip_prefix('%')
        .and_then(|t| t.strip_suffix('%'))
        .and_then(|key| match nls.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            // Newer manifests use { "message": ..., "comment": [...] }.
            Some(v) => v.get("message").and_then(Value::as_str).map(str::to_string),
            None => None,
        })
        .unwrap_or_else(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_theme_loads_with_its_includes() {
        for entry in builtin_themes() {
            let theme = entry.load().unwrap();
            assert!(!theme.name.is_empty(), "{}", entry.label);
            assert_eq!(theme.kind, entry.kind, "{}", entry.label);
            assert!(
                theme.token_foreground("comment").is_some(),
                "{}",
                entry.label
            );
        }
        let dark = default_theme().load().unwrap();
        assert_eq!(dark.name, "Dark Modern");
        assert_eq!(dark.kind, ThemeKind::Dark);
        // dark_modern -> dark_plus -> dark_vs: rules from all three apply.
        assert_eq!(
            dark.token_foreground("entity.name.function"),
            crate::Rgba::parse("#DCDCAA")
        );
        assert_eq!(
            dark.token_foreground("comment"),
            crate::Rgba::parse("#6A9955")
        );
        assert_eq!(
            dark.color("sideBar.background"),
            crate::Rgba::parse("#181818")
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("verdigris-ext-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn installed_extensions_contribute_localized_themes() {
        let dir = temp_dir("installed");
        write(
            &dir.join("acme.night-1.0.0/package.json"),
            r#"{ "name": "night", "displayName": "%display%", "contributes": { "themes": [
                { "label": "%label%", "uiTheme": "vs-dark", "path": "./themes/night.json" },
                { "id": "Acme Day", "uiTheme": "vs", "path": "./themes/day.json" },
                { "label": "No path", "uiTheme": "vs" }
            ] } }"#,
        );
        write(
            &dir.join("acme.night-1.0.0/package.nls.json"),
            r#"{ "display": "Acme Themes", "label": { "message": "Acme Night", "comment": ["x"] } }"#,
        );
        write(
            &dir.join("acme.night-1.0.0/themes/night.json"),
            r##"{ "colors": { "editor.background": "#101010" } }"##,
        );
        write(&dir.join("broken.ext-1.0.0/package.json"), "{ nope");
        write(
            &dir.join("old.ext-0.1.0/package.json"),
            r#"{ "contributes": { "themes": [ { "label": "Old", "path": "./x.json" } ] } }"#,
        );
        write(&dir.join(".obsolete"), r#"{ "old.ext-0.1.0": true }"#);

        let themes = installed_themes(&[dir.clone(), dir.join("missing")]);
        let labels: Vec<_> = themes.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Acme Night", "Acme Day"],
            "dark first, obsolete and broken skipped"
        );
        assert_eq!(themes[0].extension, "Acme Themes");
        assert_eq!(themes[1].kind, ThemeKind::Light);
        let night = themes[0].load().unwrap();
        assert_eq!(
            night.color("editor.background"),
            crate::Rgba::parse("#101010")
        );
        assert!(
            themes[1].load().is_err(),
            "a missing theme file is an error"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installed_extensions_contribute_icon_themes() {
        let dir = temp_dir("icons");
        write(
            &dir.join("pkief.material-1.0.0/package.json"),
            r#"{ "displayName": "Material", "contributes": { "iconThemes": [
                { "id": "material-icon-theme", "label": "%label%", "path": "./dist/icons.json" },
                { "label": "No id", "path": "./x.json" }
            ] } }"#,
        );
        write(
            &dir.join("pkief.material-1.0.0/package.nls.json"),
            r#"{ "label": "Material Icons" }"#,
        );
        write(
            &dir.join("pkief.material-1.0.0/dist/icons.json"),
            r#"{ "iconDefinitions": { "f": { "iconPath": "./../i/f.svg" } }, "file": "f" }"#,
        );
        let themes = installed_icon_themes(std::slice::from_ref(&dir));
        assert_eq!(themes.len(), 1, "an icon theme needs an id");
        assert_eq!(
            (themes[0].id.as_str(), themes[0].label.as_str()),
            ("material-icon-theme", "Material Icons")
        );
        assert_eq!(themes[0].extension, "Material");
        let theme = themes[0].load().unwrap();
        assert_eq!(
            theme.file_icon("x.any", None, None, false),
            Some(dir.join("pkief.material-1.0.0/i/f.svg").as_path())
        );
        // No color themes in it.
        assert!(installed_themes(std::slice::from_ref(&dir)).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_folder_wins_a_label_clash() {
        let (a, b) = (temp_dir("clash-a"), temp_dir("clash-b"));
        for (dir, path) in [(&a, "./mine.json"), (&b, "./theirs.json")] {
            write(
                &dir.join("x.theme-1.0.0/package.json"),
                &format!(
                    r#"{{ "contributes": {{ "themes": [ {{ "label": "Same", "path": "{path}" }} ] }} }}"#
                ),
            );
        }
        let themes = installed_themes(&[a.clone(), b.clone()]);
        assert_eq!(themes.len(), 1);
        assert!(matches!(&themes[0].source, ThemeSource::File(p) if p.ends_with("mine.json")));
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }
}
