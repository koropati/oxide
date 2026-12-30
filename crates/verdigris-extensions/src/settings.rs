//! The user's `settings.json`, VS Code style (`"workbench.colorTheme": ...`).
//! Keys Verdigris doesn't know are kept when it writes the file.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::Error;

#[derive(Debug, Clone)]
pub struct Settings {
    path: PathBuf,
    values: Map<String, Value>,
    /// The file exists but isn't valid JSON(C): never overwrite the user's text.
    broken: Option<String>,
}

impl Settings {
    /// A missing file is empty settings; an unreadable one is kept read-only.
    pub fn load(path: &Path) -> Self {
        let mut settings = Self {
            path: path.to_path_buf(),
            values: Map::new(),
            broken: None,
        };
        match std::fs::read_to_string(path) {
            Ok(text) if text.trim().is_empty() => {}
            Ok(text) => match crate::jsonc::parse(&text) {
                Ok(Value::Object(values)) => settings.values = values,
                Ok(_) => settings.broken = Some("is not a JSON object".into()),
                Err(e) => settings.broken = Some(e.to_string()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => settings.broken = Some(e.to_string()),
        }
        settings
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }

    /// Any JSON value (VS Code settings are booleans, numbers and strings).
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(Value::as_bool)
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.values.get(key).and_then(Value::as_u64)
    }

    /// Sets (or with `None` removes) any value; written by `save`.
    pub fn set_value(&mut self, key: &str, value: Option<Value>) {
        match value {
            Some(v) => {
                self.values.insert(key.to_string(), v);
            }
            None => {
                self.values.remove(key);
            }
        }
    }

    /// Why the file can't be read (and won't be written), if it can't.
    pub fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    /// Sets (or with `None` removes) a string value; written by `save`.
    pub fn set(&mut self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => self
                .values
                .insert(key.to_string(), Value::String(v.to_string())),
            None => self.values.remove(key),
        };
    }

    /// Writes the file (temp file + rename, so a crash never truncates it).
    // LIMIT: comments in the user's file are dropped on write; keep a JSONC CST to preserve them.
    pub fn save(&self) -> Result<(), Error> {
        if let Some(why) = &self.broken {
            return Err(Error::Invalid(format!(
                "{} not saved: fix the file first ({why})",
                self.path.display()
            )));
        }
        let io = |source| Error::Io {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let text = serde_json::to_string_pretty(&self.values)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let tmp = self
            .path
            .with_extension(format!("json.tmp-{}", std::process::id()));
        std::fs::write(&tmp, text + "\n").map_err(io)?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io(e)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("verdigris-settings-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn typed_values_round_trip() {
        let dir = temp("typed");
        let path = dir.join("settings.json");
        let mut s = Settings::load(&path);
        s.set_value("editor.tabSize", Some(Value::from(2)));
        s.set_value("editor.insertSpaces", Some(Value::from(false)));
        s.save().unwrap();
        let mut s = Settings::load(&path);
        assert_eq!(s.get_u64("editor.tabSize"), Some(2));
        assert_eq!(s.get_bool("editor.insertSpaces"), Some(false));
        assert_eq!(s.get_bool("editor.tabSize"), None, "wrong type");
        s.set_value("editor.tabSize", None);
        assert_eq!(s.value("editor.tabSize"), None);
        std::fs::write(&path, "{ nope").unwrap();
        assert!(Settings::load(&path).broken().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_and_keeps_unknown_keys() {
        let dir = temp("rt");
        let path = dir.join("nested/settings.json");
        let mut s = Settings::load(&path);
        assert_eq!(s.get("workbench.colorTheme"), None, "missing file is empty");
        s.set("workbench.colorTheme", Some("Light Modern"));
        s.save().unwrap();

        std::fs::write(
            &path,
            "{ // user comment\n \"editor.fontSize\": 14, \"workbench.colorTheme\": \"Light Modern\", }",
        )
        .unwrap();
        let mut s = Settings::load(&path);
        assert_eq!(s.get("workbench.colorTheme"), Some("Light Modern"));
        assert_eq!(s.get("editor.fontSize"), None, "not a string");
        s.set("workbench.colorTheme", Some("Dark+"));
        s.set("missing", None);
        s.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"editor.fontSize\": 14"), "{text}");
        assert!(text.contains("Dark+"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_is_never_overwritten() {
        let dir = temp("broken");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [("a.json", "{ \"x\": "), ("b.json", "[1, 2]")] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let mut s = Settings::load(&path);
            s.set("workbench.colorTheme", Some("Dark+"));
            assert!(s.save().unwrap_err().to_string().contains("fix the file"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
