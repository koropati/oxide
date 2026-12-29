//! The Extensions view (ADR-0007): color themes from Open VSX to install,
//! and what is installed in ~/.verdigris/extensions.

use std::path::PathBuf;

use iced::widget::{Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length};
use verdigris_extensions::{InstalledExtension, Listing};

use crate::theme::{self, glyph, icon};

pub const INPUT_ID: &str = "extensions-search";

#[derive(Debug, Default)]
pub struct Marketplace {
    pub query: String,
    /// `None` until the first search answers.
    pub results: Option<Vec<Listing>>,
    pub searching: bool,
    /// Id of the extension being downloaded and installed.
    pub installing: Option<String>,
    pub installed: Vec<InstalledExtension>,
    pub notice: Option<String>,
}

pub struct Events<M> {
    pub query: fn(String) -> M,
    pub search: M,
    pub install: fn(usize) -> M,
    pub uninstall: fn(PathBuf) -> M,
    /// Opens the built-in Claude Code view (for the Claude Code extension's entry).
    pub open_claude: M,
}

/// Open VSX id of Anthropic's extension; Verdigris runs the same CLI natively.
const CLAUDE_CODE: &str = "anthropic.claude-code";

/// "1.2M", "45K", "980": VS Code's compact download counts.
pub fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}K", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

pub fn view<'a, M: Clone + 'a>(state: &'a Marketplace, on: Events<M>) -> Element<'a, M> {
    let c = theme::colors();
    let search = text_input("Search extensions on Open VSX", &state.query)
        .id(INPUT_ID)
        .on_input(on.query)
        .on_submit(on.search)
        .padding([4, 6])
        .size(13)
        .style(crate::input_style);
    let mut list = column![].spacing(2);
    let section =
        |title: String| container(text(title).size(11).color(c.sidebar_fg)).padding([8, 12]);

    list = list.push(section(format!("INSTALLED  {}", state.installed.len())));
    if state.installed.is_empty() {
        list = list.push(
            container(
                text("Nothing installed yet. Themes from VS Code's own extensions folder are listed in File > Color Theme.")
                    .size(12)
                    .color(c.description_fg),
            )
            .padding([0, 12]),
        );
    }
    for ext in &state.installed {
        let plural = |n: usize, what: &str| match n {
            1 => format!("1 {what}"),
            n => format!("{n} {what}s"),
        };
        let detail = match (ext.themes, ext.icon_themes) {
            (0, 0) => "no themes Verdigris can use".to_string(),
            (c, 0) => plural(c, "color theme"),
            (0, i) => plural(i, "file icon theme"),
            (c, i) => format!(
                "{}, {}",
                plural(c, "color theme"),
                plural(i, "file icon theme")
            ),
        };
        list = list.push(
            row![
                column![
                    text(format!("{}  v{}", ext.name, ext.version))
                        .size(13)
                        .color(c.sidebar_fg),
                    text(detail).size(11).color(c.description_fg)
                ]
                .width(Length::Fill),
                button(icon(glyph::TRASH, 14).color(c.sidebar_fg))
                    .padding([3, 5])
                    .on_press((on.uninstall)(ext.dir.clone()))
                    .style(|_, s| theme::flat(false, s, theme::colors().sidebar_fg)),
            ]
            .align_y(Alignment::Center)
            .padding([2, 12]),
        );
    }

    list = list.push(section(if state.query.trim().is_empty() {
        "OPEN VSX: POPULAR THEMES".into()
    } else {
        "OPEN VSX".into()
    }));
    let status = if state.searching {
        Some("Searching…")
    } else {
        match &state.results {
            Some(r) if r.is_empty() => Some("No themes found."),
            _ => None,
        }
    };
    if let Some(status) = status {
        list = list.push(container(text(status).size(12).color(c.description_fg)).padding([0, 12]));
    }
    for (i, listing) in state.results.iter().flatten().enumerate() {
        let busy = state.installing.as_deref() == Some(listing.id.as_str());
        let installed = state.installed.iter().any(|e| {
            e.dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&format!("{}-", listing.id.to_lowercase())))
        });
        let mut title = row![
            text(listing.display_name.clone())
                .size(13)
                .color(c.sidebar_fg)
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if listing.verified {
            title = title.push(icon(glyph::VERIFIED, 12).color(c.accent));
        }
        let action: Element<'a, M> = if listing.id.eq_ignore_ascii_case(CLAUDE_CODE) {
            button(text("Open Claude Code").size(11))
                .padding([2, 6])
                .on_press(on.open_claude.clone())
                .style(|_, status| theme::flat(false, status, theme::colors().sidebar_fg))
                .into()
        } else if !listing.theme {
            // LIMIT: extensions that run code need VS Code's extension host (Node + the
            // `vscode` API + webviews), Fase 5 layer 3; until then only themes install.
            text("Not supported yet")
                .size(11)
                .color(c.description_fg)
                .into()
        } else if installed {
            text("Installed").size(11).color(c.description_fg).into()
        } else if busy {
            text("Installing…").size(11).color(c.description_fg).into()
        } else {
            button(
                row![icon(glyph::CLOUD_DOWNLOAD, 12), text("Install").size(11)]
                    .spacing(4)
                    .align_y(Alignment::Center),
            )
            .padding([2, 6])
            .on_press_maybe(state.installing.is_none().then(|| (on.install)(i)))
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if matches!(status, button::Status::Hovered) {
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
            })
            .into()
        };
        list = list.push(
            row![
                column![
                    title,
                    text(listing.description.clone())
                        .size(12)
                        .color(c.description_fg)
                        .wrapping(text::Wrapping::None),
                    text(format!(
                        "{}  ·  v{}  ·  {} downloads",
                        listing.id,
                        listing.version,
                        compact(listing.downloads)
                    ))
                    .size(11)
                    .color(c.description_fg)
                ]
                .width(Length::Fill)
                .clip(true),
                action
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .padding([4, 12]),
        );
    }

    let mut body = column![container(search).padding([0, 12])];
    if let Some(notice) = &state.notice {
        body =
            body.push(container(text(notice.clone()).size(12).color(c.warning)).padding([6, 12]));
    }
    body.push(Space::new().height(4))
        .push(scrollable(list).height(Length::Fill))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_counts_read_like_vs_code() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(999), "999");
        assert_eq!(compact(45_678), "45K");
        assert_eq!(compact(1_234_567), "1.2M");
    }
}
