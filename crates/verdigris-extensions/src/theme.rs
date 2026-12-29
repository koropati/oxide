//! VS Code color themes: `colors` (workbench keys like `editor.background`)
//! and `tokenColors` (TextMate scope rules), with `include` chains as in
//! VS Code's own Dark Modern -> Dark+ -> Dark (Visual Studio).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Error;

/// A color as VS Code writes it: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub fn parse(hex: &str) -> Option<Self> {
        let digits = hex.trim().strip_prefix('#')?;
        if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let nibble = |i: usize| u8::from_str_radix(&digits[i..=i], 16).ok().map(|v| v * 17);
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        match digits.len() {
            3 => Some(Self {
                r: nibble(0)?,
                g: nibble(1)?,
                b: nibble(2)?,
                a: 255,
            }),
            4 => Some(Self {
                r: nibble(0)?,
                g: nibble(1)?,
                b: nibble(2)?,
                a: nibble(3)?,
            }),
            6 => Some(Self {
                r: byte(0)?,
                g: byte(2)?,
                b: byte(4)?,
                a: 255,
            }),
            8 => Some(Self {
                r: byte(0)?,
                g: byte(2)?,
                b: byte(4)?,
                a: byte(6)?,
            }),
            _ => None,
        }
    }
}

/// VS Code's `uiTheme`: picks the defaults for keys a theme leaves unset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    Dark,
    Light,
    HighContrastDark,
    HighContrastLight,
}

impl ThemeKind {
    /// `uiTheme` from a manifest (`vs`, `vs-dark`, `hc-black`, `hc-light`).
    pub fn from_ui_theme(ui: &str) -> Option<Self> {
        match ui {
            "vs" => Some(Self::Light),
            "vs-dark" => Some(Self::Dark),
            "hc-black" => Some(Self::HighContrastDark),
            "hc-light" => Some(Self::HighContrastLight),
            _ => None,
        }
    }

    pub fn ui_theme(self) -> &'static str {
        match self {
            Self::Light => "vs",
            Self::Dark => "vs-dark",
            Self::HighContrastDark => "hc-black",
            Self::HighContrastLight => "hc-light",
        }
    }

    /// `type` inside a theme file (`dark`, `light`, `hc`, `hcLight`).
    fn from_type(ty: &str) -> Option<Self> {
        match ty {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "hc" | "hcDark" | "hc-black" => Some(Self::HighContrastDark),
            "hcLight" | "hc-light" => Some(Self::HighContrastLight),
            _ => None,
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, Self::Light | Self::HighContrastLight)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ColorTheme {
    pub name: String,
    pub kind: ThemeKind,
    colors: HashMap<String, Rgba>,
    /// (selector, foreground) in file order; later rules win ties.
    rules: Vec<(String, Rgba)>,
    /// A `tokenColors` entry without a scope: the default text color.
    default_foreground: Option<Rgba>,
}

/// Deepest `include` chain followed (VS Code's own is three files).
const MAX_INCLUDES: usize = 8;

impl ColorTheme {
    /// Loads `path`, following `include`s through `read`. `kind` comes from
    /// the manifest and is overridden by a `type` in the file.
    pub fn load(
        path: &Path,
        kind: ThemeKind,
        read: &mut dyn FnMut(&Path) -> Result<String, Error>,
    ) -> Result<Self, Error> {
        let mut theme = Self::load_depth(path, read, 0)?;
        if theme.kind_from_file.is_none() {
            theme.theme.kind = kind;
        }
        Ok(theme.theme)
    }

    fn load_depth(
        path: &Path,
        read: &mut dyn FnMut(&Path) -> Result<String, Error>,
        depth: usize,
    ) -> Result<Loaded, Error> {
        if depth > MAX_INCLUDES {
            return Err(Error::Invalid(format!(
                "{}: theme includes nest deeper than {MAX_INCLUDES}",
                path.display()
            )));
        }
        let text = read(path)?;
        let json = crate::jsonc::parse(&text).map_err(|e| Error::Json {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let mut loaded = match json.get("include").and_then(Value::as_str) {
            Some(include) => Self::load_depth(&sibling(path, include), read, depth + 1)?,
            None => Loaded::default(),
        };
        let theme = &mut loaded.theme;
        if let Some(name) = json.get("name").and_then(Value::as_str) {
            theme.name = name.to_string();
        }
        if let Some(kind) = json
            .get("type")
            .and_then(Value::as_str)
            .and_then(ThemeKind::from_type)
        {
            theme.kind = kind;
            loaded.kind_from_file = Some(kind);
        }
        if let Some(colors) = json.get("colors").and_then(Value::as_object) {
            for (key, value) in colors {
                match value.as_str().and_then(Rgba::parse) {
                    Some(color) => theme.colors.insert(key.clone(), color),
                    // `null` (or junk) unsets an included value, as in VS Code.
                    None => theme.colors.remove(key),
                };
            }
        }
        match json.get("tokenColors") {
            Some(Value::Array(rules)) => theme.add_rules(rules),
            // LIMIT: `.tmTheme` (plist) token files are skipped; JSON ones are read.
            Some(Value::String(file)) if file.ends_with(".json") => {
                let file = sibling(path, file);
                let text = read(&file)?;
                let json = crate::jsonc::parse(&text).map_err(|e| Error::Json {
                    path: file,
                    message: e.to_string(),
                })?;
                let rules = json.get("tokenColors").unwrap_or(&json);
                if let Some(rules) = rules.as_array() {
                    theme.add_rules(rules);
                }
            }
            _ => {}
        }
        Ok(loaded)
    }

    fn add_rules(&mut self, rules: &[Value]) {
        for rule in rules {
            let Some(fg) = rule
                .pointer("/settings/foreground")
                .and_then(Value::as_str)
                .and_then(Rgba::parse)
            else {
                continue;
            };
            let selectors: Vec<&str> = match rule.get("scope") {
                Some(Value::String(s)) => s.split(',').collect(),
                Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
                None => {
                    self.default_foreground = Some(fg);
                    continue;
                }
                Some(_) => continue,
            };
            for selector in selectors {
                let selector = selector.trim();
                // LIMIT: descendant ("meta.x keyword") and exclusion ("a - b") selectors
                // need the token's parent scopes, which tree-sitter tokens don't carry.
                if !selector.is_empty() && !selector.contains(' ') {
                    self.rules.push((selector.to_string(), fg));
                }
            }
        }
    }

    /// A workbench color (`editor.background`, ...), if the theme sets it.
    pub fn color(&self, key: &str) -> Option<Rgba> {
        self.colors.get(key).copied()
    }

    /// The foreground TextMate would give a token with `scope`: the most
    /// specific matching selector, the later one on a tie.
    pub fn token_foreground(&self, scope: &str) -> Option<Rgba> {
        let mut best: Option<(usize, Rgba)> = None;
        for (selector, fg) in &self.rules {
            let matches = scope == selector
                || scope
                    .strip_prefix(selector.as_str())
                    .is_some_and(|rest| rest.starts_with('.'));
            if matches {
                let depth = selector.split('.').count();
                if best.is_none_or(|(d, _)| depth >= d) {
                    best = Some((depth, *fg));
                }
            }
        }
        best.map(|(_, fg)| fg).or(self.default_foreground)
    }
}

#[derive(Default)]
struct Loaded {
    theme: ColorTheme,
    kind_from_file: Option<ThemeKind>,
}

/// `relative` resolved next to `file` (theme paths are written `./x.json`).
pub(crate) fn sibling(file: &Path, relative: &str) -> PathBuf {
    let relative: PathBuf = Path::new(relative)
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    file.parent().unwrap_or(Path::new("")).join(relative)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }

    #[test]
    fn colors_parse_in_every_vs_code_form() {
        assert_eq!(Rgba::parse("#1F1F1F"), Some(rgb(0x1f, 0x1f, 0x1f)));
        assert_eq!(
            Rgba::parse("#EA5C0055"),
            Some(Rgba {
                r: 0xea,
                g: 0x5c,
                b: 0,
                a: 0x55
            })
        );
        assert_eq!(Rgba::parse("#fff"), Some(rgb(255, 255, 255)));
        assert_eq!(
            Rgba::parse("#0008"),
            Some(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0x88
            })
        );
        for bad in ["", "#", "1F1F1F", "#12345", "#GGGGGG", "#1234567", "#ééé"] {
            assert_eq!(Rgba::parse(bad), None, "{bad}");
        }
    }

    /// Files in memory, read like a folder.
    fn reader(files: &[(&str, &str)]) -> impl FnMut(&Path) -> Result<String, Error> {
        let files: HashMap<PathBuf, String> = files
            .iter()
            .map(|(p, t)| (PathBuf::from(p), t.to_string()))
            .collect();
        move |path: &Path| {
            files.get(path).cloned().ok_or_else(|| Error::Io {
                path: path.to_path_buf(),
                source: std::io::ErrorKind::NotFound.into(),
            })
        }
    }

    #[test]
    fn includes_merge_with_the_including_file_winning() {
        let mut read = reader(&[
            (
                "t/base.json",
                r##"{ "type": "dark", "colors": { "editor.background": "#111111", "foreground": "#222222" },
                     "tokenColors": [ { "scope": "comment", "settings": { "foreground": "#00ff00" } } ] }"##,
            ),
            (
                "t/top.json",
                r##"{ "name": "Top", "include": "./base.json",
                     // comments and trailing commas, as VS Code allows
                     "colors": { "editor.background": "#333333", "foreground": null, },
                     "tokenColors": [ { "scope": "comment.line", "settings": { "foreground": "#0000ff" } } ] }"##,
            ),
        ]);
        let theme = ColorTheme::load(Path::new("t/top.json"), ThemeKind::Light, &mut read).unwrap();
        assert_eq!(theme.name, "Top");
        // `type` in the included file beats the manifest's kind.
        assert_eq!(theme.kind, ThemeKind::Dark);
        assert_eq!(
            theme.color("editor.background"),
            Some(rgb(0x33, 0x33, 0x33))
        );
        assert_eq!(theme.color("foreground"), None, "null unsets");
        assert_eq!(theme.color("missing"), None);
        assert_eq!(
            theme.token_foreground("comment.block"),
            Some(rgb(0, 255, 0))
        );
        assert_eq!(
            theme.token_foreground("comment.line.double-slash"),
            Some(rgb(0, 0, 255))
        );
    }

    #[test]
    fn manifest_kind_applies_when_the_file_has_no_type() {
        let mut read = reader(&[("a.json", "{}")]);
        let theme = ColorTheme::load(Path::new("a.json"), ThemeKind::Light, &mut read).unwrap();
        assert_eq!(theme.kind, ThemeKind::Light);
    }

    #[test]
    fn scope_rules_pick_the_most_specific_then_the_last() {
        let mut read = reader(&[(
            "a.json",
            r##"{ "tokenColors": [
                { "settings": { "foreground": "#010101" } },
                { "scope": "keyword", "settings": { "foreground": "#020202" } },
                { "scope": "keyword.control, storage", "settings": { "foreground": "#030303" } },
                { "scope": ["keyword"], "settings": { "foreground": "#040404" } },
                { "scope": "meta.block keyword.operator", "settings": { "foreground": "#050505" } },
                { "scope": "string", "settings": { "fontStyle": "italic" } }
            ] }"##,
        )]);
        let theme = ColorTheme::load(Path::new("a.json"), ThemeKind::Dark, &mut read).unwrap();
        let fg = |s| theme.token_foreground(s).map(|c| c.r);
        assert_eq!(fg("keyword"), Some(4), "later rule wins a tie");
        assert_eq!(fg("keyword.control.rust"), Some(3), "deeper selector wins");
        assert_eq!(fg("storage.type"), Some(3));
        assert_eq!(
            fg("keyword.operator"),
            Some(4),
            "descendant selectors are skipped"
        );
        assert_eq!(
            fg("keywords"),
            Some(1),
            "prefixes match whole segments only"
        );
        assert_eq!(
            fg("string"),
            Some(1),
            "rules without a foreground are skipped"
        );
    }

    #[test]
    fn token_colors_may_live_in_their_own_json_file() {
        let mut read = reader(&[
            ("t/a.json", r#"{ "tokenColors": "./tokens.json" }"#),
            (
                "t/tokens.json",
                r##"{ "tokenColors": [ { "scope": "string", "settings": { "foreground": "#0a0b0c" } } ] }"##,
            ),
        ]);
        let theme = ColorTheme::load(Path::new("t/a.json"), ThemeKind::Dark, &mut read).unwrap();
        assert_eq!(
            theme.token_foreground("string.quoted"),
            Some(rgb(10, 11, 12))
        );
    }

    #[test]
    fn bad_files_are_errors_not_panics() {
        let mut read = reader(&[
            ("loop.json", r#"{ "include": "./loop.json" }"#),
            ("bad.json", "{ not json"),
            ("missing.json", r#"{ "include": "./nowhere.json" }"#),
        ]);
        for (file, want) in [
            ("loop.json", "nest deeper"),
            ("bad.json", "bad.json"),
            ("missing.json", "nowhere.json"),
        ] {
            let err = ColorTheme::load(Path::new(file), ThemeKind::Dark, &mut read).unwrap_err();
            assert!(err.to_string().contains(want), "{file}: {err}");
        }
    }
}
