//! Installing a `.vsix`: a zip whose `extension/` folder is the extension
//! (`extension/package.json` and its files). It is unpacked into
//! `<extensions dir>/<publisher>.<name>-<version>`, the folder name VS Code uses.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Error;

/// Unpacked size and entry count limits: a zip bomb must not fill the disk.
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub dir: PathBuf,
    /// `displayName`, else `name`, from the manifest (unlocalized).
    pub name: String,
}

pub fn install_vsix(vsix: &Path, extensions_dir: &Path) -> Result<Installed, Error> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { path, source }
    };
    let invalid = |why: &str| Error::Invalid(format!("{}: {why}", vsix.display()));
    let file = std::fs::File::open(vsix).map_err(io(vsix))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| invalid(&format!("not a .vsix (zip) file: {e}")))?;
    if zip.len() > MAX_ENTRIES {
        return Err(invalid("too many files"));
    }

    let manifest = {
        let mut entry = zip
            .by_name("extension/package.json")
            .map_err(|_| invalid("not a VS Code extension (no extension/package.json)"))?;
        let mut text = String::new();
        entry
            .by_ref()
            .take(MAX_BYTES)
            .read_to_string(&mut text)
            .map_err(|e| invalid(&format!("unreadable package.json: {e}")))?;
        crate::jsonc::parse(&text).map_err(|e| invalid(&format!("package.json: {e}")))?
    };
    let field = |key: &str| manifest.get(key).and_then(Value::as_str).unwrap_or("");
    let (publisher, name, version) = (field("publisher"), field("name"), field("version"));
    if [publisher, name, version].iter().any(|p| !safe_part(p)) {
        return Err(invalid(
            "package.json needs a publisher, name and version made of letters, digits, '.', '-' or '_'",
        ));
    }
    let folder = format!("{publisher}.{name}-{version}").to_lowercase();
    let display = match field("displayName") {
        "" => name.to_string(),
        d => d.to_string(),
    };

    std::fs::create_dir_all(extensions_dir).map_err(io(extensions_dir))?;
    // Unpacked next to its final place, then renamed: a failed install leaves nothing half-done.
    let staging = extensions_dir.join(format!(".{folder}.partial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let result = unpack(&mut zip, &staging, vsix);
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let dir = extensions_dir.join(&folder);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io(&dir))?;
    }
    std::fs::rename(&staging, &dir).map_err(io(&dir))?;
    Ok(Installed { dir, name: display })
}

fn unpack<R: Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    into: &Path,
    vsix: &Path,
) -> Result<(), Error> {
    let invalid = |why: String| Error::Invalid(format!("{}: {why}", vsix.display()));
    let mut budget = MAX_BYTES;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| invalid(format!("corrupt entry {i}: {e}")))?;
        // `enclosed_name` rejects absolute paths and `..` (zip slip).
        let Some(name) = entry.enclosed_name() else {
            return Err(invalid(format!(
                "unsafe path {:?}",
                entry.name().unwrap_or_default()
            )));
        };
        let Ok(rel) = name.strip_prefix("extension") else {
            continue; // [Content_Types].xml, extension.vsixmanifest
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = into.join(rel);
        let io = |source| Error::Io {
            path: out.clone(),
            source,
        };
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(io)?;
            continue;
        }
        if entry.is_symlink() {
            return Err(invalid(format!("symbolic link {}", rel.display())));
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let mut file = std::fs::File::create(&out).map_err(io)?;
        // Counted while copying: the size in the zip header may lie.
        let copied = std::io::copy(&mut entry.by_ref().take(budget + 1), &mut file).map_err(io)?;
        if copied > budget {
            return Err(invalid(format!(
                "unpacks to more than {} MiB",
                MAX_BYTES / 1024 / 1024
            )));
        }
        budget -= copied;
        file.flush().map_err(io)?;
    }
    Ok(())
}

fn safe_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// A .vsix built in memory with the `zip` writer is not available (read-only
    /// features), so archives are assembled by hand: stored (uncompressed) entries.
    pub fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let offset = out.len() as u32;
            let crc = crc32(data);
            let header = |sig: u32, central: bool| {
                let mut h = Vec::new();
                h.extend(sig.to_le_bytes());
                if central {
                    h.extend(20u16.to_le_bytes()); // version made by
                }
                h.extend(20u16.to_le_bytes()); // version needed
                h.extend(0u16.to_le_bytes()); // flags
                h.extend(0u16.to_le_bytes()); // stored
                h.extend(0u32.to_le_bytes()); // time, date
                h.extend(crc.to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((data.len() as u32).to_le_bytes());
                h.extend((name.len() as u16).to_le_bytes());
                h.extend(0u16.to_le_bytes()); // extra
                if central {
                    h.extend(0u16.to_le_bytes()); // comment
                    h.extend(0u16.to_le_bytes()); // disk
                    h.extend(0u16.to_le_bytes()); // internal attrs
                    h.extend(0u32.to_le_bytes()); // external attrs
                    h.extend(offset.to_le_bytes());
                }
                h.extend(name.as_bytes());
                h
            };
            out.extend(header(0x0403_4b50, false));
            out.extend(*data);
            central.extend(header(0x0201_4b50, true));
        }
        let start = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]); // disk numbers
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// A .vsix with one dark color theme.
    pub fn theme_vsix(publisher: &str, name: &str, version: &str) -> Vec<u8> {
        let manifest = format!(
            r#"{{ "publisher": "{publisher}", "name": "{name}", "version": "{version}",
                "displayName": "Acme Night",
                "contributes": {{ "themes": [ {{ "label": "Acme Night", "uiTheme": "vs-dark", "path": "./t.json" }} ] }} }}"#
        );
        zip_bytes(&[
            ("extension/package.json", manifest.as_bytes()),
            (
                "extension/t.json",
                br##"{ "colors": { "editor.background": "#0a0a0a" } }"##,
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::zip_bytes;
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("verdigris-vsix-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MANIFEST: &[u8] = br#"{ "publisher": "Acme", "name": "night-theme", "version": "1.2.3",
        "displayName": "Acme Night",
        "contributes": { "themes": [ { "label": "Acme Night", "uiTheme": "vs-dark", "path": "./themes/n.json" } ] } }"#;

    #[test]
    fn installs_the_extension_folder_and_replaces_older_copies() {
        let dir = temp("ok");
        let vsix = dir.join("night.vsix");
        std::fs::write(
            &vsix,
            zip_bytes(&[
                ("extension.vsixmanifest", b"<xml/>"),
                ("extension/package.json", MANIFEST),
                (
                    "extension/themes/n.json",
                    br##"{ "colors": { "editor.background": "#0a0a0a" } }"##,
                ),
            ]),
        )
        .unwrap();
        let exts = dir.join("extensions");
        std::fs::create_dir_all(exts.join("acme.night-theme-1.2.3/stale")).unwrap();
        let installed = install_vsix(&vsix, &exts).unwrap();
        assert_eq!(installed.name, "Acme Night");
        assert_eq!(installed.dir, exts.join("acme.night-theme-1.2.3"));
        assert!(installed.dir.join("themes/n.json").is_file());
        assert!(!installed.dir.join("stale").exists(), "older copy replaced");
        assert!(!installed.dir.join("extension.vsixmanifest").exists());
        let themes = crate::installed_themes(&[exts]);
        assert_eq!(themes.len(), 1);
        assert_eq!(
            themes[0].load().unwrap().color("editor.background"),
            crate::Rgba::parse("#0a0a0a")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_archives_without_leaving_files() {
        let dir = temp("bad");
        let exts = dir.join("extensions");
        let cases: [(&str, Vec<u8>, &str); 4] = [
            ("text.vsix", b"not a zip".to_vec(), "not a .vsix"),
            (
                "nomanifest.vsix",
                zip_bytes(&[("extension/readme.md", b"hi")]),
                "no extension/package.json",
            ),
            (
                "badname.vsix",
                zip_bytes(&[(
                    "extension/package.json",
                    br#"{ "publisher": "../x", "name": "n", "version": "1" }"#,
                )]),
                "publisher, name and version",
            ),
            (
                "slip.vsix",
                zip_bytes(&[
                    ("extension/package.json", MANIFEST),
                    ("extension/../../evil.txt", b"x"),
                ]),
                "unsafe path",
            ),
        ];
        for (file, bytes, want) in cases {
            let vsix = dir.join(file);
            std::fs::write(&vsix, bytes).unwrap();
            let err = install_vsix(&vsix, &exts).unwrap_err().to_string();
            assert!(err.contains(want), "{file}: {err}");
        }
        assert!(!dir.join("evil.txt").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&exts)
            .map(|d| d.filter_map(Result::ok).collect())
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let missing = install_vsix(&dir.join("nope.vsix"), &exts).unwrap_err();
        assert!(missing.to_string().contains("nope.vsix"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_name_parts_must_be_plain() {
        for ok in ["acme", "night-theme", "1.2.3", "a_b"] {
            assert!(safe_part(ok), "{ok}");
        }
        for bad in ["", ".", "..", "a/b", "a\\b", "a b", ".hidden", "é"] {
            assert!(!safe_part(bad), "{bad}");
        }
    }
}
