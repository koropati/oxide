//! Open VSX (open-vsx.org, the Eclipse Foundation's open registry that
//! VSCodium uses): search color themes, download and install them, list and
//! uninstall what is installed (ADR-0007).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::{Error, Installed, install_vsix};

pub const OPEN_VSX: &str = "https://open-vsx.org";

/// Downloads larger than this are refused (the biggest theme packs are a few MiB).
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// `namespace.name`, the extension id.
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub version: String,
    pub downloads: u64,
    /// Publisher verified by Open VSX.
    pub verified: bool,
    pub download_url: String,
    pub sha256_url: Option<String>,
    /// In Open VSX's Themes category: color or file icon themes, which
    /// Verdigris can use. Other extensions run code in VS Code's extension host.
    pub theme: bool,
}

fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_global(Some(Duration::from_secs(300)))
            .user_agent(concat!("verdigris/", env!("CARGO_PKG_VERSION")))
            .build(),
    )
}

fn net(url: &str) -> impl Fn(ureq::Error) -> Error + '_ {
    move |e| Error::Invalid(format!("{url}: {e}"))
}

fn get(url: &str, query: &[(&str, &str)]) -> Result<ureq::Body, Error> {
    let mut request = agent().get(url);
    for (k, v) in query {
        request = request.query(*k, *v);
    }
    let response = request.call().map_err(net(url))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(Error::Invalid(format!("{url}: HTTP {status}")));
    }
    Ok(response.into_body())
}

/// Extensions matching `query`, most downloaded first, each marked whether it
/// is a theme; with no query, the most downloaded themes.
pub fn search_extensions(base: &str, query: &str) -> Result<Vec<Listing>, Error> {
    let themes = search(base, query, Some("Themes"))?;
    if query.trim().is_empty() {
        return Ok(themes);
    }
    let mut all = search(base, query, None)?;
    for listing in &mut all {
        listing.theme = themes.iter().any(|t| t.id == listing.id);
    }
    Ok(all)
}

fn search(base: &str, query: &str, category: Option<&str>) -> Result<Vec<Listing>, Error> {
    let url = format!("{}/api/-/search", base.trim_end_matches('/'));
    let mut params = vec![
        ("size", "40"),
        ("sortBy", "downloadCount"),
        ("sortOrder", "desc"),
    ];
    if let Some(category) = category {
        params.push(("category", category));
    }
    if !query.trim().is_empty() {
        params.push(("query", query.trim()));
    }
    let text = get(&url, &params)?
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(net(&url))?;
    let json = crate::jsonc::parse(&text).map_err(|e| Error::Json {
        path: url.clone().into(),
        message: e.to_string(),
    })?;
    let text_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Ok(json
        .get("extensions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|e| {
            !e.get("deprecated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .filter_map(|e| {
            let download_url = e.pointer("/files/download")?.as_str()?.to_string();
            let (namespace, name) = (text_of(e, "namespace"), text_of(e, "name"));
            Some(Listing {
                id: format!("{namespace}.{name}"),
                display_name: match text_of(e, "displayName") {
                    d if d.is_empty() => name.clone(),
                    d => d,
                },
                description: text_of(e, "description"),
                version: text_of(e, "version"),
                downloads: e.get("downloadCount").and_then(Value::as_u64).unwrap_or(0),
                verified: e.get("verified").and_then(Value::as_bool).unwrap_or(false),
                download_url,
                sha256_url: e
                    .pointer("/files/sha256")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                theme: category == Some("Themes"),
            })
        })
        .collect())
}

/// Downloads `listing`, checks its SHA-256 when Open VSX publishes one, and
/// installs it into `extensions_dir`.
pub fn install(base: &str, listing: &Listing, extensions_dir: &Path) -> Result<Installed, Error> {
    // The URLs came from the registry's answer; only follow them back to the registry.
    let origin = format!("{}/", base.trim_end_matches('/'));
    for url in std::iter::once(&listing.download_url).chain(&listing.sha256_url) {
        if !url.starts_with(&origin) {
            return Err(Error::Invalid(format!(
                "{}: download link {url} is not on {origin}",
                listing.id
            )));
        }
    }
    std::fs::create_dir_all(extensions_dir).map_err(|source| Error::Io {
        path: extensions_dir.to_path_buf(),
        source,
    })?;
    let file = extensions_dir.join(format!(".download-{}.vsix", std::process::id()));
    let result = download(listing, &file).and_then(|()| install_vsix(&file, extensions_dir));
    let _ = std::fs::remove_file(&file);
    result
}

fn download(listing: &Listing, to: &Path) -> Result<(), Error> {
    let url = &listing.download_url;
    let io = |source| Error::Io {
        path: to.to_path_buf(),
        source,
    };
    let mut reader = get(url, &[])?.into_reader().take(MAX_DOWNLOAD + 1);
    let mut out = std::fs::File::create(to).map_err(io)?;
    let mut hash = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_DOWNLOAD {
            return Err(Error::Invalid(format!("{url}: larger than 256 MiB")));
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(io)?;
    }
    out.flush().map_err(io)?;
    if let Some(sha_url) = &listing.sha256_url {
        let expected = get(sha_url, &[])?
            .with_config()
            .limit(4096)
            .read_to_string()
            .map_err(net(sha_url))?;
        let expected = expected
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_lowercase();
        let actual: String = hash
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if expected != actual {
            return Err(Error::Invalid(format!(
                "{}: download is corrupt or tampered with (SHA-256 {actual}, Open VSX says {expected})",
                listing.id
            )));
        }
    }
    Ok(())
}

/// An extension in Verdigris' own folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledExtension {
    pub dir: PathBuf,
    pub name: String,
    pub version: String,
    pub themes: usize,
    pub icon_themes: usize,
}

pub fn installed_extensions(extensions_dir: &Path) -> Vec<InstalledExtension> {
    let Ok(entries) = std::fs::read_dir(extensions_dir) else {
        return Vec::new();
    };
    let mut found: Vec<InstalledExtension> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !hidden(p))
        .filter_map(|dir| {
            let text = crate::read_file(&dir.join("package.json")).ok()?;
            let json = crate::jsonc::parse(&text).ok()?;
            let field = |k: &str| {
                json.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            Some(InstalledExtension {
                name: match field("displayName") {
                    d if d.is_empty() || d.starts_with('%') => field("name"),
                    d => d,
                },
                version: field("version"),
                themes: crate::extension_themes(&dir).map_or(0, |t| t.len()),
                icon_themes: crate::extension_icon_themes(&dir).map_or(0, |t| t.len()),
                dir,
            })
        })
        .collect();
    found.sort_by_key(|e| e.name.to_lowercase());
    found
}

fn hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_none_or(|n| n.starts_with('.'))
}

/// Deletes an installed extension; only folders directly inside `extensions_dir`.
pub fn uninstall(extensions_dir: &Path, dir: &Path) -> Result<(), Error> {
    let inside = dir.parent() == Some(extensions_dir) && !hidden(dir) && dir.is_dir();
    if !inside {
        return Err(Error::Invalid(format!(
            "{} is not an extension in {}",
            dir.display(),
            extensions_dir.display()
        )));
    }
    std::fs::remove_dir_all(dir).map_err(|source| Error::Io {
        path: dir.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::TcpListener;

    /// Serves `routes` (path -> (status, body)) to `count` requests on a local port.
    fn serve(routes: HashMap<String, (u16, Vec<u8>)>, count: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for _ in 0..count {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&request)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let target = line.split(' ').nth(1).unwrap_or("/");
                let path = target.split('?').next().unwrap_or(target);
                // A Themes-category search can have its own answer ("path#themes").
                let themed = format!("{path}#themes");
                let key = if target.contains("category=Themes") && routes.contains_key(&themed) {
                    themed
                } else {
                    path.to_string()
                };
                let (status, body) = routes.get(&key).cloned().unwrap_or((404, b"no".to_vec()));
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        url
    }

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("verdigris-ovsx-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha256_hex(data: &[u8]) -> String {
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn search_json(base: &str) -> String {
        format!(
            r#"{{ "extensions": [
                {{ "namespace": "acme", "name": "night", "displayName": "Acme Night", "version": "1.2.3",
                   "description": "Dark", "downloadCount": 42, "verified": true,
                   "files": {{ "download": "{base}/api/acme/night/1.2.3/file/x.vsix", "sha256": "{base}/api/acme/night/1.2.3/file/x.sha256" }} }},
                {{ "namespace": "old", "name": "gone", "deprecated": true, "files": {{ "download": "{base}/x" }} }},
                {{ "namespace": "no", "name": "files" }}
            ], "totalSize": 3 }}"#
        )
    }

    #[test]
    fn search_marks_themes_and_skips_deprecated_ones() {
        let base = serve(HashMap::new(), 0);
        let tool = format!(
            r#"{{ "extensions": [
                {{ "namespace": "acme", "name": "tool", "displayName": "Acme Tool", "version": "1",
                   "files": {{ "download": "{base}/api/acme/tool/1/file/t.vsix" }} }},
                {{ "namespace": "acme", "name": "night", "displayName": "Acme Night", "version": "1.2.3",
                   "files": {{ "download": "{base}/x.vsix" }} }}
            ] }}"#
        );
        let mut routes = HashMap::new();
        routes.insert(
            "/api/-/search#themes".to_string(),
            (200, search_json(&base).into_bytes()),
        );
        routes.insert("/api/-/search".to_string(), (200, tool.into_bytes()));
        let url = serve(routes, 3);
        // No query: the popular themes.
        let popular = search_extensions(&url, "").unwrap();
        assert_eq!(popular.len(), 1);
        let l = &popular[0];
        assert_eq!(
            (
                l.id.as_str(),
                l.display_name.as_str(),
                l.downloads,
                l.verified,
                l.theme
            ),
            ("acme.night", "Acme Night", 42, true, true)
        );
        // A query searches everything and marks which results are themes.
        let found = search_extensions(&url, "acme").unwrap();
        let marks: Vec<_> = found.iter().map(|l| (l.id.as_str(), l.theme)).collect();
        assert_eq!(marks, [("acme.tool", false), ("acme.night", true)]);
        // Server errors are errors.
        let failing = serve(HashMap::new(), 1);
        assert!(
            search_extensions(&failing, "x")
                .unwrap_err()
                .to_string()
                .contains("HTTP 404")
        );
    }

    #[test]
    fn install_checks_the_hash_and_the_origin() {
        let vsix = crate::vsix::tests_support::theme_vsix("acme", "night", "1.2.3");
        let good = sha256_hex(&vsix);
        for (sha, ok) in [(good.as_str(), true), ("00ff", false)] {
            let mut routes = HashMap::new();
            routes.insert(
                "/api/acme/night/1.2.3/file/x.vsix".to_string(),
                (200, vsix.clone()),
            );
            routes.insert(
                "/api/acme/night/1.2.3/file/x.sha256".to_string(),
                (200, format!("{sha}  x.vsix\n").into_bytes()),
            );
            let base = serve(routes, 2);
            let listing = Listing {
                id: "acme.night".into(),
                display_name: "Acme Night".into(),
                description: String::new(),
                version: "1.2.3".into(),
                downloads: 0,
                verified: true,
                download_url: format!("{base}/api/acme/night/1.2.3/file/x.vsix"),
                sha256_url: Some(format!("{base}/api/acme/night/1.2.3/file/x.sha256")),
                theme: true,
            };
            let exts = temp(if ok { "good" } else { "bad" });
            let result = install(&base, &listing, &exts);
            if ok {
                let installed = result.unwrap();
                assert_eq!(installed.dir, exts.join("acme.night-1.2.3"));
                let list = installed_extensions(&exts);
                assert_eq!(list.len(), 1);
                assert_eq!((list[0].name.as_str(), list[0].themes), ("Acme Night", 1));
                uninstall(&exts, &installed.dir).unwrap();
                assert!(installed_extensions(&exts).is_empty());
            } else {
                assert!(result.unwrap_err().to_string().contains("tampered"));
                assert!(installed_extensions(&exts).is_empty(), "nothing installed");
            }
            let leftovers: Vec<_> = std::fs::read_dir(&exts).unwrap().collect();
            assert!(leftovers.is_empty(), "download removed: {leftovers:?}");
            let _ = std::fs::remove_dir_all(&exts);
        }
        // A link pointing away from the registry is never fetched.
        let listing = Listing {
            id: "x.y".into(),
            display_name: String::new(),
            description: String::new(),
            version: "1".into(),
            downloads: 0,
            verified: false,
            download_url: "https://evil.example/x.vsix".into(),
            sha256_url: None,
            theme: false,
        };
        let err = install(OPEN_VSX, &listing, &temp("origin")).unwrap_err();
        assert!(err.to_string().contains("not on https://open-vsx.org/"));
    }

    #[test]
    fn uninstall_stays_inside_the_extensions_folder() {
        let exts = temp("uninstall");
        let outside = temp("uninstall-outside");
        std::fs::create_dir_all(exts.join(".hidden")).unwrap();
        for dir in [
            outside.clone(),
            exts.join(".hidden"),
            exts.join("missing"),
            exts.clone(),
        ] {
            assert!(uninstall(&exts, &dir).is_err(), "{}", dir.display());
        }
        assert!(outside.exists());
        let _ = std::fs::remove_dir_all(&exts);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
