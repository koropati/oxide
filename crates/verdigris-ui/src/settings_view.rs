//! The Settings editor (Ctrl+,), VS Code style: a search box, categories on
//! the left, and each setting with its description and control. Changes are
//! written to settings.json at once; "Open Settings (JSON)" edits the file.

use std::collections::HashMap;

use iced::widget::{
    Space, button, checkbox, column, container, pick_list, row, scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Element, Length};
use serde_json::Value;
use verdigris_extensions::Settings;

use crate::prefs::{CATEGORIES, DEFS, Def, Kind, effective, valid};
use crate::theme::{self, glyph};

pub const SEARCH_ID: &str = "settings-search";

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Query(String),
    /// `None` shows every category.
    Category(Option<&'static str>),
    /// A checkbox or dropdown chose this value.
    Set(&'static str, Value),
    /// Typed into a number or text box: applied when valid.
    Input(&'static str, String),
    Reset(&'static str),
    OpenJson,
    Close,
}

#[derive(Debug, Default)]
pub struct State {
    pub query: String,
    pub category: Option<&'static str>,
    /// What a number or text box shows while it is being typed in.
    pub drafts: HashMap<&'static str, String>,
}

/// Settings matching `query` (key, title, description or category, any case)
/// within `category`.
pub fn matching(query: &str, category: Option<&str>) -> Vec<&'static Def> {
    let query = query.trim().to_lowercase();
    DEFS.iter()
        .filter(|d| category.is_none_or(|c| d.category == c))
        .filter(|d| {
            query.is_empty()
                || [d.key, d.title, d.description, d.category]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
        })
        .collect()
}

/// A typed number or text, as the setting would store it; `None` if invalid.
pub fn parse_input(def: &Def, input: &str) -> Option<Value> {
    let value = match def.kind {
        Kind::Number { .. } => Value::from(input.trim().parse::<i64>().ok()?),
        _ => Value::from(input),
    };
    valid(def, &value)
}

pub fn view<'a>(
    state: &'a State,
    settings: &Settings,
    themes: &[String],
    icon_themes: &[(String, String)],
) -> Element<'a, Msg> {
    let c = theme::colors();
    let search = text_input("Search settings", &state.query)
        .id(SEARCH_ID)
        .on_input(Msg::Query)
        .padding([5, 8])
        .size(13)
        .style(crate::input_style);
    let header = row![
        container(search).width(Length::Fill),
        crate::tip_button(
            crate::icon_button(glyph::GO_TO_FILE, false, Msg::OpenJson),
            "Open Settings (JSON)".into()
        ),
        crate::icon_button(glyph::CLOSE, false, Msg::Close),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let tab = |label: &'static str, category: Option<&'static str>| {
        let on = state.category == category;
        button(text(label).size(13))
            .width(Length::Fill)
            .padding([3, 10])
            .on_press(Msg::Category(category))
            .style(move |_, status| theme::flat(on, status, theme::colors().fg))
    };
    let mut categories = column![tab("All", None)].spacing(1).width(180);
    for category in CATEGORIES {
        categories = categories.push(tab(category, Some(category)));
    }

    let defs = matching(&state.query, state.category);
    let mut list = column![].spacing(18);
    if defs.is_empty() {
        list = list.push(text("No settings found").size(13).color(c.description_fg));
    }
    for def in defs {
        list = list.push(setting(state, settings, def, themes, icon_themes));
    }
    let path = text(settings.path().display().to_string())
        .size(11)
        .color(c.description_fg);
    let mut body = column![header, path].spacing(8);
    if let Some(why) = settings.broken() {
        body = body.push(
            text(format!(
                "settings.json can't be read ({why}); fix it to change settings here."
            ))
            .size(12)
            .color(c.error),
        );
    }
    body = body.push(
        row![
            categories,
            scrollable(container(list).padding([4, 16]))
                .height(Length::Fill)
                .width(Length::Fill),
        ]
        .spacing(12)
        .height(Length::Fill),
    );
    container(body)
        .padding([10, 20])
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| theme::filled(theme::colors().editor_bg))
        .into()
}

fn setting<'a>(
    state: &'a State,
    settings: &Settings,
    def: &'static Def,
    themes: &[String],
    icon_themes: &[(String, String)],
) -> Element<'a, Msg> {
    let c = theme::colors();
    let value = effective(settings, def);
    let modified = settings.value(def.key).is_some();
    let mut title = row![
        text(format!("{}: ", def.category)).size(13).color(c.fg),
        text(def.title).size(13).color(c.fg).font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..iced::Font::DEFAULT
        }),
    ]
    .align_y(Alignment::Center);
    if modified {
        title = title.push(Space::new().width(8)).push(crate::tip_button(
            crate::icon_button(glyph::DISCARD, false, Msg::Reset(def.key)),
            "Reset Setting".into(),
        ));
    }
    let key = text(def.key).size(11).color(c.description_fg);
    let description = text(def.description).size(12).color(c.description_fg);
    let control: Element<'a, Msg> = match def.kind {
        Kind::Bool => checkbox(value.as_bool().unwrap_or(false))
            .label(def.description)
            .text_size(12)
            .on_toggle(move |on| Msg::Set(def.key, Value::from(on)))
            .style(|_, _| checkbox::Style {
                background: Background::Color(theme::colors().input_bg),
                icon_color: theme::colors().fg,
                border: Border {
                    color: theme::colors().widget_border,
                    width: 1.0,
                    radius: 3.0.into(),
                },
                text_color: Some(theme::colors().description_fg),
            })
            .into(),
        Kind::Choice(choices) => {
            let options: Vec<String> = choices.iter().map(|s| (*s).to_string()).collect();
            dropdown(options, value.as_str().map(str::to_string), def.key)
        }
        Kind::ColorTheme => dropdown(themes.to_vec(), value.as_str().map(str::to_string), def.key),
        // Stored by id, shown by label.
        Kind::IconTheme => {
            let mut options = vec!["None".to_string()];
            options.extend(icon_themes.iter().map(|(_, label)| label.clone()));
            let id = value.as_str().unwrap_or_default();
            let current = icon_themes
                .iter()
                .find(|(theme, _)| theme == id)
                .map_or("None", |(_, label)| label.as_str());
            dropdown(options, Some(current.to_string()), def.key)
        }
        Kind::Number { min, max } => {
            let shown = state
                .drafts
                .get(def.key)
                .cloned()
                .unwrap_or_else(|| value.to_string());
            let bad = parse_input(def, &shown).is_none();
            let input = text_input("", &shown)
                .on_input(move |s| Msg::Input(def.key, s))
                .padding([4, 8])
                .size(13)
                .width(160)
                .style(crate::input_style);
            let mut col = column![input].spacing(4);
            if bad {
                col = col.push(
                    text(format!("Value must be a number from {min} to {max}."))
                        .size(12)
                        .color(c.error),
                );
            }
            col.into()
        }
        Kind::Text => {
            let shown = state
                .drafts
                .get(def.key)
                .cloned()
                .unwrap_or_else(|| value.as_str().unwrap_or_default().to_string());
            text_input("", &shown)
                .on_input(move |s| Msg::Input(def.key, s))
                .padding([4, 8])
                .size(13)
                .width(360)
                .style(crate::input_style)
                .into()
        }
    };
    // Checkboxes carry the description as their label, as in VS Code.
    let mut entry = column![title, key].spacing(3);
    if def.kind != Kind::Bool {
        entry = entry.push(description);
    }
    entry = entry.push(control);
    // VS Code marks settings that differ from the default with a bar.
    row![
        container(Space::new().width(2).height(Length::Fill)).style(move |_| {
            if modified {
                theme::filled(theme::colors().accent)
            } else {
                container::Style::default()
            }
        }),
        entry,
    ]
    .spacing(10)
    .height(Length::Shrink)
    .into()
}

fn dropdown<'a>(
    options: Vec<String>,
    selected: Option<String>,
    key: &'static str,
) -> Element<'a, Msg> {
    pick_list(options, selected, move |choice: String| {
        Msg::Set(key, Value::from(choice))
    })
    .text_size(13)
    .padding([4, 8])
    .width(260)
    .style(|_, _| pick_list::Style {
        text_color: theme::colors().menu_fg,
        placeholder_color: theme::colors().description_fg,
        handle_color: theme::colors().menu_fg,
        background: Background::Color(theme::colors().menu_bg),
        border: Border {
            color: theme::colors().widget_border,
            width: 1.0,
            radius: 2.0.into(),
        },
    })
    // No shadow: the CPU renderer draws shadows outside the damage clip.
    .menu_style(|_| iced::widget::overlay::menu::Style {
        background: Background::Color(theme::colors().menu_bg),
        border: Border {
            color: theme::colors().widget_border,
            width: 1.0,
            radius: 2.0.into(),
        },
        text_color: theme::colors().menu_fg,
        selected_text_color: theme::colors().list_active_fg,
        selected_background: Background::Color(theme::colors().list_active),
        shadow: iced::Shadow::default(),
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_categories_filter() {
        let keys = |q: &str, c| -> Vec<&str> { matching(q, c).iter().map(|d| d.key).collect() };
        assert_eq!(keys("", None).len(), DEFS.len());
        assert_eq!(
            keys("TAB SIZE", None),
            ["editor.tabSize", "editor.detectIndentation"],
            "titles and descriptions"
        );
        assert!(keys("save", None).contains(&"files.autoSave"));
        assert!(
            keys("", Some("Chat"))
                .iter()
                .all(|k| k.starts_with("verdigris.ai."))
        );
        assert!(keys("tab size", Some("Files")).is_empty());
    }

    #[test]
    fn inputs_are_checked_against_their_setting() {
        let tab = crate::prefs::def("editor.tabSize").unwrap();
        assert_eq!(parse_input(tab, " 2 "), Some(Value::from(2)));
        assert_eq!(parse_input(tab, "0"), None, "below the minimum");
        assert_eq!(parse_input(tab, "two"), None);
        let model = crate::prefs::def("verdigris.ai.model").unwrap();
        assert_eq!(parse_input(model, "x"), Some(Value::from("x")));
    }
}
