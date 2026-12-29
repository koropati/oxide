//! File previews (ADR-0011): Markdown rendered like VS Code's preview
//! (iced's pulldown-cmark widget), images and SVG shown, and what Verdigris
//! can't show (HTML pages, PDFs, office files) handed to the system's app.

use std::path::{Path, PathBuf};

use iced::widget::{column, container, image, markdown, scrollable, svg, text};
use iced::{ContentFit, Element, Length, Theme};

use crate::Message;
use crate::theme;

/// What a file can be previewed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    /// Raster images: opened as a view-only tab, never as text.
    Image,
    /// SVG is text (edited like VS Code does) with a rendered preview.
    Svg,
    /// Shown by the system's browser.
    Html,
}

pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "md" | "markdown" | "mdown" | "mkd" => Kind::Markdown,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => Kind::Image,
        "svg" => Kind::Svg,
        "html" | "htm" | "xhtml" => Kind::Html,
        _ => return None,
    })
}

/// Files never worth opening as text (they would fail to decode anyway).
pub fn is_binary_document(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "zip"
            | "gz"
            | "tgz"
            | "xz"
            | "7z"
            | "rar"
            | "mp3"
            | "mp4"
            | "mov"
            | "wav"
            | "ogg"
            | "webm"
            | "mkv"
            | "exe"
            | "dll"
            | "so"
            | "dylib"
            | "bin"
            | "wasm"
    )
}

/// Raw HTML in Markdown (READMEs center logos with `<p><img>`), turned into
/// Markdown iced's parser renders: images, links, bold/italic/code; other
/// tags dropped. `<picture>` picks its dark `<source>` when `dark`. Fenced
/// code is left alone.
// LIMIT: no layout (alignment, widths, tables of images become a column).
pub fn html_to_markdown(markdown: &str, dark: bool) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<&str> = None;
    let mut dark_src: Option<String> = None;
    let mut links: Vec<String> = Vec::new();
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        for marker in ["```", "~~~"] {
            if trimmed.starts_with(marker) {
                fence = match fence {
                    Some(open) if open == marker => None,
                    None => Some(marker),
                    other => other,
                };
            }
        }
        if fence.is_some()
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
            || !line.contains('<')
        {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('<') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let is_tag = after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
            let autolink = after.starts_with("http://") || after.starts_with("https://");
            let Some(end) = after.find('>').filter(|_| is_tag && !autolink) else {
                out.push('<');
                rest = after;
                continue;
            };
            let tag = &after[..end];
            rest = &after[end + 1..];
            let closing = tag.starts_with('/');
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase();
            match (name.as_str(), closing) {
                ("img", false) => {
                    let src = dark_src
                        .take()
                        .or_else(|| attr(tag, "src"))
                        .unwrap_or_default();
                    let alt = attr(tag, "alt").unwrap_or_default();
                    if !src.is_empty() {
                        out.push_str(&format!("\n\n![{alt}]({src})\n\n"));
                    }
                }
                ("source", false) => {
                    if dark && attr(tag, "media").is_some_and(|m| m.contains("dark")) {
                        dark_src = attr(tag, "srcset")
                            .and_then(|s| s.split([',', ' ']).next().map(str::to_string));
                    }
                }
                ("strong" | "b", _) => out.push_str("**"),
                ("em" | "i", _) => out.push('*'),
                ("code", _) => out.push('`'),
                ("br", _) => out.push('\n'),
                ("a", false) => match attr(tag, "href") {
                    Some(href) => {
                        out.push('[');
                        links.push(href);
                    }
                    None => links.push(String::new()),
                },
                ("a", true) => match links.pop() {
                    Some(href) if !href.is_empty() => out.push_str(&format!("]({href})")),
                    _ => {}
                },
                _ => {}
            }
        }
        out.push_str(rest);
    }
    out
}

/// `name="value"` (or single-quoted) inside a tag.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = tag[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let value = rest[1..].trim_start();
        let quote = value.chars().next()?;
        if quote == '"' || quote == '\'' {
            let inner = &value[1..];
            return inner.find(quote).map(|end| inner[..end].to_string());
        }
        return Some(value.split_whitespace().next().unwrap_or("").to_string());
    }
    None
}

/// Where a link clicked in a preview leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A web or mail address, for the system's browser or mail app.
    External(String),
    /// A file next to the document, opened in the editor.
    File(PathBuf),
    /// Anchors (`#section`) and schemes that are not followed (`file:`,
    /// `javascript:`...).
    Ignored,
}

pub fn link(url: &str, base_dir: &Path) -> Link {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return Link::External(url.to_string());
    }
    // Any other scheme (file:, javascript:, data:, vscode:...) is not followed.
    let has_scheme = url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    if url.is_empty() || url.starts_with('#') || has_scheme {
        return Link::Ignored;
    }
    let path = url.split(['#', '?']).next().unwrap_or(url);
    Link::File(base_dir.join(path))
}

/// Opens `target` (a URL or a file) with the system's default app.
pub fn open_external(target: &std::ffi::OsStr) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut cmd = std::process::Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler").arg(target);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(target);
        cmd
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(target);
        cmd
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// Renders Markdown items, with images next to `base_dir` shown and links
/// reported as `Message::PreviewLink`.
struct Viewer<'a> {
    base_dir: &'a Path,
}

impl<'a> markdown::Viewer<'a, Message> for Viewer<'a> {
    fn on_link_click(url: markdown::Uri) -> Message {
        Message::PreviewLink(url)
    }

    fn image(
        &self,
        settings: markdown::Settings,
        url: &'a markdown::Uri,
        title: &'a str,
        alt: &markdown::Text,
    ) -> Element<'a, Message> {
        let path = match link(url, self.base_dir) {
            Link::File(path) if path.is_file() => path,
            // LIMIT: remote images show their alt text; fetching them needs the HTTP client.
            _ => {
                let _ = title;
                return container(iced::widget::rich_text(alt.spans(settings.style)))
                    .padding(settings.spacing.0)
                    .into();
            }
        };
        match kind(&path) {
            Some(Kind::Svg) => svg(svg::Handle::from_path(path))
                .width(Length::Shrink)
                .height(Length::Shrink)
                .into(),
            _ => image(image::Handle::from_path(path))
                .content_fit(ContentFit::ScaleDown)
                .into(),
        }
    }
}

/// The rendered document, scrolled, as VS Code lays out its preview.
pub fn markdown_view<'a>(
    items: &'a [markdown::Item],
    base_dir: &'a Path,
    theme: &Theme,
) -> Element<'a, Message> {
    let settings = markdown::Settings::with_text_size(14, theme);
    let body = markdown::view_with(items, settings, &Viewer { base_dir });
    scrollable(
        container(container(body).max_width(900))
            .width(Length::Fill)
            .padding([20, 28])
            .center_x(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// An image file or SVG text, scaled down to fit, on the editor background.
pub fn image_view<'a>(path: &Path, svg_text: Option<&str>) -> Element<'a, Message> {
    let picture: Element<'a, Message> = match svg_text {
        Some(text) => svg(svg::Handle::from_memory(text.as_bytes().to_vec()))
            .content_fit(ContentFit::Contain)
            .into(),
        None if kind(path) == Some(Kind::Svg) => svg(svg::Handle::from_path(path))
            .content_fit(ContentFit::Contain)
            .into(),
        None => image(image::Handle::from_path(path))
            .content_fit(ContentFit::ScaleDown)
            .into(),
    };
    container(picture).center(Length::Fill).padding(16).into()
}

/// A file Verdigris doesn't display, with a way to open it elsewhere.
pub fn binary_view<'a>(path: &Path) -> Element<'a, Message> {
    let c = theme::colors();
    container(
        column![
            text("This file is not displayed in the editor because it is binary or of an unsupported type.")
                .size(13)
                .color(c.description_fg),
            iced::widget::button(text("Open with System App").size(13))
                .padding([4, 12])
                .on_press(Message::OpenExternal(path.to_path_buf()))
                .style(|_, status| iced::widget::button::Style {
                    background: Some(iced::Background::Color(
                        if matches!(status, iced::widget::button::Status::Hovered) {
                            theme::colors().button_hover_bg
                        } else {
                            theme::colors().button_bg
                        },
                    )),
                    text_color: theme::colors().button_fg,
                    border: iced::Border {
                        radius: 2.0.into(),
                        ..iced::Border::default()
                    },
                    ..Default::default()
                }),
        ]
        .spacing(12)
        .align_x(iced::Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_have_preview_kinds() {
        let k = |p: &str| kind(Path::new(p));
        assert_eq!(k("README.md"), Some(Kind::Markdown));
        assert_eq!(k("a/Notes.MARKDOWN"), Some(Kind::Markdown));
        assert_eq!(k("logo.PNG"), Some(Kind::Image));
        assert_eq!(k("icon.svg"), Some(Kind::Svg));
        assert_eq!(k("index.html"), Some(Kind::Html));
        assert_eq!(k("main.rs"), None);
        assert_eq!(k("Makefile"), None);
        assert!(is_binary_document(Path::new("spec.PDF")));
        assert!(!is_binary_document(Path::new("spec.txt")));
    }

    #[test]
    fn readme_html_becomes_markdown() {
        let readme = r#"<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="logo-dark.svg">
    <img src="logo-light.svg" alt="Logo" width="420">
  </picture>
</p>
<p align="center"><strong>Fast</strong> and <a href="https://x.org">light</a><br>ok</p>
<td align="center">Palette (<code>Ctrl+P</code>)</td>

```html
<img src="kept.png">
```
a < b and <https://auto.link>
"#;
        let dark = html_to_markdown(readme, true);
        assert!(dark.contains("![Logo](logo-dark.svg)"), "{dark}");
        assert!(
            dark.contains("**Fast** and [light](https://x.org)\nok"),
            "{dark}"
        );
        assert!(dark.contains("Palette (`Ctrl+P`)"), "{dark}");
        assert!(
            dark.contains("```html\n<img src=\"kept.png\">\n```"),
            "code is untouched"
        );
        assert!(dark.contains("a < b and <https://auto.link>"), "{dark}");
        assert!(!dark.contains("<p") && !dark.contains("<picture"));
        let light = html_to_markdown(readme, false);
        assert!(light.contains("![Logo](logo-light.svg)"), "{light}");
        assert_eq!(
            attr(r#"img data-src="x" src='y'"#, "src").as_deref(),
            Some("y")
        );
        assert_eq!(attr("img src=z alt=w", "alt").as_deref(), Some("w"));
        assert_eq!(attr("img", "src"), None);
    }

    #[test]
    fn links_open_the_web_or_files_but_nothing_else() {
        let base = Path::new("/w/docs");
        assert_eq!(
            link("https://x.org/a?b", base),
            Link::External("https://x.org/a?b".into())
        );
        assert_eq!(
            link("MAILTO:me@x.org", base),
            Link::External("MAILTO:me@x.org".into())
        );
        assert_eq!(
            link("guide.md#setup", base),
            Link::File("/w/docs/guide.md".into())
        );
        assert_eq!(
            link("../README.md", base),
            Link::File("/w/docs/../README.md".into())
        );
        for ignored in [
            "#top",
            "",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "vscode:extension/x",
            "data:text/html,x",
        ] {
            assert_eq!(link(ignored, base), Link::Ignored, "{ignored}");
        }
        // A one-letter "scheme" is a Windows drive, so a file.
        assert!(matches!(link("C:/x.md", base), Link::File(_)));
    }
}
