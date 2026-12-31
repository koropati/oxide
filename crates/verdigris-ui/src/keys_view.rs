//! Keyboard Shortcuts (Ctrl+K Ctrl+S), as VS Code's editor: every command
//! with its keybinding, command id and source, searchable; select a row
//! and press keys to bind them (written to keybindings.json).

use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length};

use crate::theme;

pub const SEARCH_ID: &str = "keybindings-search";

#[derive(Debug, Clone)]
pub enum Msg {
    Query(String),
    /// Row `i` was chosen: the next key press becomes its binding.
    Record(usize),
    /// Row `i` loses its keys (a `-command` entry in keybindings.json).
    Remove(usize),
    /// Row `i` goes back to its default (the user's entries for it are removed).
    Reset(usize),
    OpenJson,
    Close,
}

#[derive(Debug, Default)]
pub struct State {
    pub query: String,
    /// The row waiting for its new keys, and those pressed so far (a chord
    /// is two), saved on Enter as in VS Code.
    pub recording: Option<usize>,
    pub pressed: Vec<crate::keymap::Stroke>,
}

/// One command in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: String,
    /// What it is bound to now, "" for nothing.
    pub keys: String,
    /// VS Code's command id; `None` for commands VS Code has no id for here.
    pub id: Option<&'static str>,
    /// Bound by the user (keybindings.json) rather than by default.
    pub user: bool,
}

/// Rows matching `query` (label, keys or id, any case), by index.
pub fn matching(rows: &[Row], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    rows.iter()
        .enumerate()
        .filter(|(_, r)| {
            query.is_empty()
                || r.label.to_lowercase().contains(&query)
                || r.keys.to_lowercase().contains(&query)
                || r.id.is_some_and(|id| id.to_lowercase().contains(&query))
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn view<'a>(state: &'a State, rows: &'a [Row]) -> Element<'a, Msg> {
    let c = theme::colors();
    let search = text_input("Type to search in keybindings", &state.query)
        .id(SEARCH_ID)
        .on_input(Msg::Query)
        .padding([5, 8])
        .size(13)
        .style(crate::input_style);
    let header = row![
        text("Keyboard Shortcuts")
            .size(18)
            .color(c.fg)
            .width(Length::Fill),
        button(text("Open Keyboard Shortcuts (JSON)").size(12))
            .on_press(Msg::OpenJson)
            .style(|_, status| theme::flat(false, status, theme::colors().list_highlight)),
        button(text("Close").size(12))
            .on_press(Msg::Close)
            .style(|_, status| theme::flat(false, status, theme::colors().fg)),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let note = match state.recording.and_then(|i| rows.get(i)) {
        Some(r) => format!(
            "Press the keys for \"{}\", then Enter to save them to keybindings.json (Escape to cancel).",
            r.label
        ),
        None => "Click a command, then press the keys to bind to it.".into(),
    };
    let cell = |s: String, w: u16, color: iced::Color| {
        container(text(s).size(13).color(color).wrapping(text::Wrapping::None))
            .width(Length::FillPortion(w))
            .clip(true)
    };
    let titles = row![
        cell("Command".into(), 5, c.description_fg),
        cell("Keybinding".into(), 3, c.description_fg),
        cell("Source".into(), 1, c.description_fg),
        cell("Command ID".into(), 4, c.description_fg),
    ]
    .spacing(8);
    let mut list = column![];
    for i in matching(rows, &state.query) {
        let r = &rows[i];
        let recording = state.recording == Some(i);
        let keys = if recording && state.pressed.is_empty() {
            "Press keys…".into()
        } else if recording {
            let keys: Vec<String> = state.pressed.iter().map(|s| s.label()).collect();
            keys.join(" ")
        } else {
            r.keys.clone()
        };
        let line = row![
            cell(r.label.clone(), 5, c.fg),
            cell(keys, 3, if recording { c.accent } else { c.fg }),
            cell(
                if r.keys.is_empty() {
                    String::new()
                } else if r.user {
                    "User".into()
                } else {
                    "Default".into()
                },
                1,
                c.description_fg
            ),
            cell(r.id.unwrap_or("").into(), 4, c.description_fg),
        ]
        .spacing(8);
        let mut row_button = button(line)
            .width(Length::Fill)
            .padding([3, 6])
            .style(move |_, status| theme::flat(recording, status, theme::colors().fg));
        let mut remove = button(text("Remove").size(12))
            .padding([3, 6])
            .style(|_, status| theme::flat(false, status, theme::colors().fg));
        let mut reset = button(text("Reset").size(12))
            .padding([3, 6])
            .style(|_, status| theme::flat(false, status, theme::colors().fg));
        // Only commands with a VS Code id can go into keybindings.json.
        if r.id.is_some() {
            row_button = row_button.on_press(Msg::Record(i));
            if !r.keys.is_empty() {
                remove = remove.on_press(Msg::Remove(i));
            }
            if r.user {
                reset = reset.on_press(Msg::Reset(i));
            }
        }
        list = list.push(row![row_button, remove, reset].align_y(Alignment::Center));
    }
    container(
        column![
            header,
            search,
            text(note).size(12).color(c.description_fg),
            titles,
            scrollable(list).height(Length::Fill),
        ]
        .spacing(10),
    )
    .padding([16, 24])
    .width(Length::Fill)
    .height(Length::Fill)
    .style(|_| theme::filled(theme::colors().editor_bg))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_by_label_keys_or_id() {
        let row = |label: &str, keys: &str, id| Row {
            label: label.into(),
            keys: keys.into(),
            id,
            user: false,
        };
        let rows = [
            row(
                "Edit: Delete Line",
                "Ctrl+Shift+K",
                Some("editor.action.deleteLines"),
            ),
            row(
                "View: Toggle Panel",
                "Ctrl+J",
                Some("workbench.action.togglePanel"),
            ),
            row("About", "", None),
        ];
        assert_eq!(matching(&rows, ""), [0, 1, 2]);
        assert_eq!(matching(&rows, "delete"), [0]);
        assert_eq!(matching(&rows, "ctrl+j"), [1]);
        assert_eq!(matching(&rows, "WORKBENCH"), [1]);
        assert!(matching(&rows, "nothing").is_empty());
    }
}
