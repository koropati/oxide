//! VS Code compatibility, declarative layer (ADR-0007): color themes
//! (bundled VS Code defaults and `contributes.themes` of installed
//! extensions), `.vsix` install, and the user's `settings.json`.
//! All of it is file IO, so callers run it off the UI thread, except loading
//! one already-chosen theme at startup.

mod catalog;
mod icon_theme;
mod jsonc;
mod openvsx;
mod settings;
mod theme;
mod vsix;

use std::path::{Path, PathBuf};

pub use catalog::{
    DEFAULT_THEME, IconThemeEntry, ThemeEntry, ThemeSource, builtin_themes, default_theme,
    extension_icon_themes, extension_themes, installed_icon_themes, installed_themes,
};
pub use icon_theme::{IconTheme, language_id};
pub use jsonc::parse as parse_jsonc;
pub use openvsx::{
    InstalledExtension, Listing, OPEN_VSX, install as install_from_open_vsx, installed_extensions,
    search_extensions, uninstall,
};
pub use settings::Settings;
pub use theme::{ColorTheme, Rgba, ThemeKind};
pub use vsix::{Installed, install_vsix};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{}: {message}", path.display())]
    Json { path: PathBuf, message: String },
    #[error("{0}")]
    Invalid(String),
}

pub(crate) fn read_file(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Where `.vsix` installs go: `~/.verdigris/extensions`, like `~/.vscode/extensions`.
pub fn extensions_dir() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".verdigris").join("extensions"))
}

/// Folders searched for themes: Verdigris' own, then VS Code's and VSCodium's
/// (only read, so themes installed there work without reinstalling).
pub fn extension_dirs() -> Vec<PathBuf> {
    let home = std::env::home_dir();
    extensions_dir()
        .into_iter()
        .chain(home.iter().map(|h| h.join(".vscode").join("extensions")))
        .chain(
            home.iter()
                .map(|h| h.join(".vscode-oss").join("extensions")),
        )
        .collect()
}

/// The user's settings.json, in the platform's config folder.
pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.json"))
}

/// The user's `keybindings.json`, beside settings.json as in VS Code.
pub fn keybindings_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("keybindings.json"))
}

#[cfg(target_os = "windows")]
fn config_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Verdigris"))
}

#[cfg(target_os = "macos")]
fn config_dir() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Application Support/Verdigris"))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(std::env::home_dir()?.join(".config")))?;
    Some(base.join("verdigris"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_folders_are_absolute_and_ordered() {
        let dirs = extension_dirs();
        if let Some(own) = extensions_dir() {
            assert_eq!(dirs[0], own, "Verdigris' folder is searched first");
            assert!(own.is_absolute());
            assert!(own.ends_with(".verdigris/extensions"));
        }
        if let Some(path) = settings_path() {
            assert!(path.is_absolute());
            assert!(path.ends_with("settings.json"));
        }
    }
}
