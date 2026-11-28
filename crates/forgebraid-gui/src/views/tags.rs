use std::fmt;
use std::path::Path;

use forgebraid_core::tags::Colour;
use iced::theme::palette::Pair;
use iced::widget::{button, column, container, pick_list, row, space, text, tooltip};
use iced::{Element, Fill, Shrink, Theme, border};

use crate::app::{ADD_TAG_INPUT, Message, TagMessage as Tag, TagState, TagTarget};

use super::design::*;

pub(super) fn tone(theme: &Theme, colour: Option<Colour>) -> Pair {
    let palette = theme.extended_palette();
    let base = palette.background.base;
    let primary = palette.primary.base.color;
    let danger = palette.danger.base.color;
    let warning = palette.warning.base.color;
    let success = palette.success.base.color;
    let accent = match colour.unwrap_or(Colour::Grey) {
        Colour::Red => danger,
        Colour::Orange => blend(danger, warning, 0.55),
        Colour::Yellow => warning,
        Colour::Green => success,
        Colour::Teal => blend(success, primary, 0.45),
        Colour::Blue => primary,
        Colour::Purple => blend(primary, danger, 0.40),
        Colour::Pink => blend(primary, danger, 0.75),
        Colour::Grey => return palette.background.weak,
    };
    crate::theme::ensure_text_contrast(Pair::new(blend(base.color, accent, 0.32), base.text))
}

pub(super) fn chip(label: impl Into<String>, colour: Option<Colour>) -> Element<'static, Message> {
    container(heading(label.into(), SMALL).wrapping(iced::widget::text::Wrapping::None))
        .padding([1, 5])
        .style(move |theme| {
            let pair = tone(theme, colour);
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
                .border(border::rounded(3))
        })
        .into()
}

pub(super) fn filters<'a>(
    state: &'a TagState,
    selected: &std::collections::BTreeSet<String>,
    manage: bool,
) -> Element<'a, Message> {
    let chips = row(state.data.tags.tags.iter().map(|(name, tag)| {
        let active = selected.contains(name);
        let colour = tag.colour;
        let total = state.data.counts[name];
        let label = format!("{name} {total}");
        button(
            row![
                active.then(|| Icon::Confirm.inherited(CHIP_ICON)),
                text(label).size(SMALL),
            ]
            .spacing(4)
            .align_y(iced::Center),
        )
        .padding([3, 5])
        .style(move |theme, status| {
            let pair = tone(theme, colour);
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let base = Face::Panel.button(theme, status);
            let bg = if hovered {
                blend(pair.color, pair.text, 0.10)
            } else {
                pair.color
            };
            button::Style {
                background: Some(bg.into()),
                text_color: Pair::new(bg, pair.text).text,
                border: border::rounded(3)
                    .width(if active || hovered { 1 } else { 0 })
                    .color(pair.text),
                ..base
            }
        })
        .on_press(Message::Tags(Tag::Filter(name.clone())))
        .into()
    }))
    .spacing(4)
    .wrap();
    column![
        (!state.data.tags.tags.is_empty())
            .then(|| { container(scroll_area(chips).height(Shrink)).max_height(92) }),
        manage.then(
            || labeled_action(Icon::Settings, "Manage tags", BODY, Face::Panel)
                .on_press(Message::Tags(Tag::Open))
        ),
        state.load_error.as_deref().map(|_| status_line_on(
            Face::Panel,
            Icon::Error,
            "Tags unavailable for editing",
            SMALL
        )),
    ]
    .spacing(4)
    .into()
}

pub(super) fn project<'a>(state: &'a TagState, path: &Path) -> Element<'a, Message> {
    let target = TagTarget::Project(path.to_owned());
    let editable = state.can_edit();
    let tags = &state.data.tags;
    let assigned = tags.of(path);
    let current = row(assigned.iter().map(|&name| {
        let colour = tags.tags.get(name).and_then(|tag| tag.colour);
        row![
            chip(name, colour),
            editable.then(|| with_hint(
                button(Icon::Close.inherited(CHIP_ICON))
                    .style(|theme, status| Face::Workspace.button(theme, status))
                    .padding(3)
                    .on_press(Message::Tags(Tag::Remove(path.to_owned(), name.to_owned()))),
                text(format!("Remove {name}")).size(SMALL),
                tooltip::Position::Bottom,
            )),
        ]
        .align_y(iced::Center)
        .into()
    }))
    .spacing(8)
    .wrap();
    let draft = state.project_draft(path);
    let name = draft.map_or("", |draft| draft.name.as_str());
    let query = name.trim();
    let existing = tags.find(query);
    let create = !query.is_empty() && existing.is_none();
    let query_lower = query.to_lowercase();
    let suggestions: Vec<_> = tags
        .tags
        .iter()
        .filter(|(name, _)| {
            !query_lower.is_empty()
                && !assigned.contains(&name.as_str())
                && name.to_lowercase().contains(&query_lower)
        })
        .take(8)
        .collect();
    let completion = match (existing, suggestions.as_slice()) {
        (Some(name), _) if !tags.has(path, name) => Some(name),
        (None, [(name, _)]) => Some(name.as_str()),
        _ => None,
    };
    let submit =
        completion.map(|name| Message::Tags(Tag::Assign(path.to_owned(), name.to_owned())));
    let mut input = input("Add tag", name).id(ADD_TAG_INPUT).width(220);
    if editable {
        let target = target.clone();
        input = input
            .on_input(move |value| Message::Tags(Tag::Name(target.clone(), value)))
            .on_submit_maybe(submit);
    }
    let completions = row(suggestions.into_iter().map(|(name, tag)| {
        button(chip(name, tag.colour))
            .style(|theme, status| Face::Workspace.button(theme, status))
            .padding(2)
            .on_press_maybe(
                editable.then(|| Message::Tags(Tag::Assign(path.to_owned(), name.clone()))),
            )
            .into()
    }))
    .spacing(4)
    .wrap();
    column![
        current,
        row![
            input,
            create.then(|| colour_picker(
                draft.and_then(|draft| draft.colour),
                editable,
                move |colour| Tag::Colour(target.clone(), colour),
            )),
            create.then(|| action(Icon::Stage, format!("Create {query}"))
                .style(primary)
                .on_press_maybe(
                    editable.then(|| Message::Tags(Tag::Add(TagTarget::Project(path.to_owned()))))
                )),
        ]
        .spacing(8)
        .align_y(iced::Center)
        .wrap(),
        messages(state),
        completions,
        existing
            .filter(|name| tags.has(path, name))
            .map(|_| caption("Already assigned", SMALL)),
    ]
    .spacing(6)
    .into()
}

pub(super) fn manage(state: &TagState) -> Element<'_, Message> {
    let editable = state.can_edit();
    let create = &state.create;
    let name_field = input("New tag name", &create.name).width(220);
    let name_field = if editable {
        name_field
            .on_input(|name| Message::Tags(Tag::Name(TagTarget::Catalogue, name)))
            .on_submit_maybe(
                (!create.name.trim().is_empty())
                    .then_some(Message::Tags(Tag::Add(TagTarget::Catalogue))),
            )
    } else {
        name_field
    };
    let rows = column(state.data.tags.tags.iter().map(|(name, tag)| {
        let editing = state.rename.as_ref().filter(|(old, _)| old == name);
        let label: Element<'_, Message> = if let Some((_, draft)) = editing {
            let field = input("Tag name", draft).width(220);
            if editable {
                field
                    .on_input(|name| Message::Tags(Tag::RenameName(name)))
                    .on_submit(Message::Tags(Tag::Rename))
                    .into()
            } else {
                field.into()
            }
        } else {
            chip(name, tag.colour)
        };
        let picker = colour_picker(tag.colour, editable, |colour| {
            Tag::SetColour(name.clone(), colour)
        });
        let rename = if editing.is_some() {
            action(Icon::Save, "Save name")
                .style(primary)
                .on_press_maybe(editable.then_some(Message::Tags(Tag::Rename)))
        } else {
            action(Icon::Editor, "Rename")
                .on_press_maybe(editable.then(|| Message::Tags(Tag::StartRename(name.clone()))))
        };
        let secondary = if editing.is_some() {
            action(Icon::Close, "Cancel")
                .on_press_maybe(editable.then_some(Message::Tags(Tag::Cancel)))
        } else {
            action(Icon::Remove, "Delete")
                .on_press_maybe(editable.then(|| Message::Tags(Tag::AskDelete(name.clone()))))
        };
        column![
            row![label, picker, rename, secondary]
                .spacing(8)
                .align_y(iced::Center)
                .wrap(),
            state
                .delete
                .as_ref()
                .filter(|(requested, _)| requested == name)
                .map(|(_, count)| delete_prompt(name, *count, editable)),
        ]
        .spacing(4)
        .into()
    }))
    .spacing(8);
    let missing = (!state.data.missing.is_empty()).then(|| {
        column![
            separator(),
            heading("Missing projects", SECTION),
            caption(
                "Forget removes the tag assignments for a folder that is gone.",
                BODY
            ),
            column(state.data.missing.iter().map(|path| {
                row![
                    inline_path(path.clone(), tooltip::Position::Bottom),
                    action(Icon::Remove, "Forget")
                        .on_press_maybe(editable.then(|| Message::Tags(Tag::Forget(path.clone())))),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            }))
            .spacing(4),
        ]
        .spacing(8)
    });
    column![
        container(
            row![
                action(Icon::Back, "Back").on_press(Message::Tags(Tag::Close)),
                heading("Manage tags", TITLE),
                space::horizontal(),
                action(Icon::Refresh, "Reload tags").on_press_maybe(
                    (!state.loading() && !state.saving()).then_some(Message::Tags(Tag::Reload))
                ),
            ]
            .spacing(8)
            .align_y(iced::Center)
        )
        .padding([8, 16])
        .width(Fill)
        .style(surface),
        separator(),
        container(
            (state.load_error.is_some()
                || state.update_error.is_some()
                || state.loading()
                || state.saving())
            .then(|| scroll_area(container(messages(state)).padding([4, 16])).height(Shrink)),
        )
        .max_height(128)
        .width(Fill),
        scroll_area(
            container(
                column![
                    row![
                        name_field,
                        colour_picker(create.colour, editable, |colour| Tag::Colour(
                            TagTarget::Catalogue,
                            colour
                        )),
                        action(Icon::Stage, "Create tag")
                            .style(primary)
                            .on_press_maybe(
                                (editable && !create.name.trim().is_empty())
                                    .then_some(Message::Tags(Tag::Add(TagTarget::Catalogue)))
                            ),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .wrap(),
                    rows,
                    missing,
                ]
                .spacing(12)
            )
            .padding(16)
            .width(Fill)
        )
        .height(Fill),
    ]
    .height(Fill)
    .into()
}

fn delete_prompt(name: &str, count: usize, editable: bool) -> Element<'_, Message> {
    let noun = if count == 1 { "project" } else { "projects" };
    column![
        notice(
            format!("Delete {name}?"),
            format!("{count} {noun} will lose this tag.")
        ),
        row![
            action(Icon::Remove, "Delete tag")
                .style(destructive)
                .on_press_maybe(editable.then_some(Message::Tags(Tag::Delete))),
            action(Icon::Close, "Cancel")
                .on_press_maybe(editable.then_some(Message::Tags(Tag::Cancel))),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(4)
    .into()
}

fn messages(state: &TagState) -> Element<'_, Message> {
    column![
        state
            .load_error
            .as_deref()
            .map(|error| error_notice("Could not load tags", error)),
        state
            .update_error
            .as_deref()
            .filter(|error| state.load_error.as_deref() != Some(*error))
            .map(|error| error_notice("Could not update tags", error)),
        state
            .saving()
            .then(|| status_line(Icon::Pending, "Saving tags…", SMALL)),
        state
            .loading()
            .then(|| status_line(Icon::Pending, "Loading tags…", SMALL)),
    ]
    .spacing(4)
    .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColourChoice(Option<Colour>);

impl fmt::Display for ColourChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.map_or("Default", Colour::name))
    }
}

fn colour_picker<'a>(
    colour: Option<Colour>,
    editable: bool,
    select: impl Fn(Option<Colour>) -> Tag + 'a,
) -> Element<'a, Message> {
    if !editable {
        return caption(ColourChoice(colour).to_string(), SMALL).into();
    }
    let choices: Vec<_> = std::iter::once(None)
        .chain(Colour::ALL.map(Some))
        .map(ColourChoice)
        .collect();
    row![
        container(space()).width(12).height(12).style(move |theme| {
            let pair = tone(theme, colour);
            container::Style::default().background(pair.color).border(
                border::rounded(3)
                    .width(1)
                    .color(blend(pair.color, pair.text, 0.36)),
            )
        }),
        pick_list(choices, Some(ColourChoice(colour)), move |choice| {
            Message::Tags(select(choice.0))
        })
        .text_size(BODY)
        .text_line_height(PICKER_LINE)
        .padding([5, 8])
        .style(picker_style),
    ]
    .spacing(4)
    .align_y(iced::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use iced::{Color, theme::Palette};

    use super::*;

    #[test]
    fn all_tag_tones_have_readable_text_and_follow_the_palette() {
        let imported = Theme::custom(
            "Imported",
            Palette {
                primary: Color::from_rgb(0.79, 0.38, 0.59),
                ..Palette::DARK
            },
        );
        let bundled = [true, false]
            .into_iter()
            .flat_map(crate::theme::ThemeChoice::bundled_options)
            .map(|choice| choice.resolve(None).expect("bundled theme"));
        for theme in [Theme::Light, Theme::Dark, imported.clone()]
            .into_iter()
            .chain(bundled)
        {
            for colour in Colour::ALL.map(Some).into_iter().chain([None]) {
                let pair = tone(&theme, colour);
                assert!(
                    pair.text.relative_contrast(pair.color) >= 4.5,
                    "{theme:?} {colour:?}"
                );
            }
        }
        assert_ne!(
            tone(&imported, Some(Colour::Blue)).color,
            tone(&Theme::Dark, Some(Colour::Blue)).color
        );
    }
}
