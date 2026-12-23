use std::fmt;

use iced::widget::text::Wrapping;
use iced::widget::{
    button, column, container, mouse_area, opaque, pick_list, row, space, stack, text, tooltip,
};
use iced::{Element, Fill, Shrink};

use crate::app::navigation::{Action, INPUT, Message as Nav, Palette, RESULTS};
use crate::app::{App, Message};
use crate::catalogue::Collection;
use crate::management::Message as Manage;

use super::design::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Adopt,
    Journal,
    Builds,
}

impl fmt::Display for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Adopt => "Repair moved folder",
            Self::Journal => "Move journal",
            Self::Builds => "ForgeBraid builds",
        })
    }
}

pub(super) fn tools(app: &App) -> Element<'_, Message> {
    let mut list = vec![Tool::Journal, Tool::Builds];
    if app.snapshot.is_some() && !app.tag_state.saving() {
        list.insert(0, Tool::Adopt);
    }
    pick_list(list, None::<Tool>, |option| {
        Message::Manage(match option {
            Tool::Adopt => Manage::Adopt,
            Tool::Journal => Manage::Journal,
            Tool::Builds => Manage::Builds,
        })
    })
    .placeholder("Project tools")
    .text_size(SMALL)
    .text_line_height(PICKER_LINE)
    .style(picker_style)
    .padding([8, 8])
    .into()
}

pub(super) fn collection(app: &App) -> Element<'_, Message> {
    pick_list(
        Collection::ALL.as_slice(),
        Some(app.filters.collection),
        |collection| Message::Navigation(Nav::Collection(collection)),
    )
    .width(Fill)
    .text_size(SMALL)
    .text_line_height(PICKER_LINE)
    .style(picker_style)
    .padding([8, 8])
    .into()
}

pub(super) fn counts(app: &App) -> Element<'_, Message> {
    row([
        (
            Collection::Attention,
            Icon::Conflict,
            "Projects needing attention",
        ),
        (
            Collection::Active,
            Icon::Terminal,
            "Projects with live agents",
        ),
    ]
    .into_iter()
    .filter_map(|(collection, icon, label)| {
        let count = app
            .projects()
            .iter()
            .filter(|project| app.in_collection(project, collection))
            .count();
        (count > 0).then(|| {
            with_hint(
                super::chip(
                    icon,
                    count.to_string(),
                    false,
                    Message::Navigation(Nav::Collection(collection)),
                ),
                text(label).size(SMALL),
                tooltip::Position::Bottom,
            )
        })
    }))
    .into()
}

fn icon(action: Action) -> Icon {
    match action {
        Action::Open => Icon::Project,
        Action::Editor => Icon::Editor,
        Action::Terminal => Icon::Terminal,
        Action::Resume => Icon::Resume,
        Action::Git => Icon::Git,
        Action::Tags => Icon::Group,
        Action::Agents => Icon::Agent,
        Action::Favorite => Icon::Confirm,
    }
}

pub(super) fn layer<'a>(
    content: Element<'a, Message>,
    palette: Option<&'a Palette>,
) -> Element<'a, Message> {
    let Some(palette) = palette else {
        return stack![content].into();
    };
    let choices = column(palette.choices.iter().enumerate().map(|(index, choice)| {
        let face = Face::Panel.selected(index == palette.selected);
        let label = row![
            icon(choice.action).inherited(BODY),
            text(&choice.title).size(BODY).width(174),
            container(text(&choice.detail).size(SMALL).wrapping(Wrapping::None))
                .clip(true)
                .width(Fill),
        ]
        .spacing(8)
        .align_y(iced::Center);
        with_hint(
            button(label)
                .width(Fill)
                .height(32)
                .padding([6, 8])
                .style(move |theme, status| face.button(theme, status))
                .on_press(Message::Navigation(Nav::Choose(index))),
            mono_text(&choice.detail),
            tooltip::Position::Bottom,
        )
    }));
    let panel = column![
        row![
            Icon::Search.draw(SECTION, foreground),
            input("Find a project, session or action", &palette.query)
                .id(INPUT)
                .on_input(|query| Message::Navigation(Nav::Query(query))),
            labeled_action(Icon::Close, "Esc", BODY, Face::Panel)
                .on_press(Message::Navigation(Nav::Dismiss)),
        ]
        .align_y(iced::Center)
        .spacing(8),
        separator(),
        palette
            .choices
            .is_empty()
            .then(|| empty("No matches. Try a different name or action.", BODY)),
        container(scroll_area(choices).width(Fill).height(Shrink).id(RESULTS)).max_height(320),
        separator(),
        caption(
            "Up / Down to select     Enter to run     Esc to close",
            SMALL
        ),
    ]
    .spacing(8);
    let dialog = container(panel)
        .width(Fill)
        .max_width(640)
        .padding(12)
        .style(|theme: &iced::Theme| {
            surface(theme).border(
                iced::border::rounded(8)
                    .width(1)
                    .color(theme.extended_palette().background.strong.color),
            )
        });
    let shade = mouse_area(container(space()).width(Fill).height(Fill).style(
        |theme: &iced::Theme| {
            container::Style::default().background(theme.palette().background.scale_alpha(0.66))
        },
    ))
    .on_press(Message::Navigation(Nav::Dismiss))
    .on_right_press(Message::Navigation(Nav::Dismiss));
    stack![
        content,
        shade,
        container(opaque(dialog)).padding(24).center(Fill)
    ]
    .into()
}
