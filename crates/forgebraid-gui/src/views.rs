mod management;
mod project;

use std::path::Path;

use forgebraid_core::Project;
use forgebraid_core::agents::Agent;
use iced::alignment::Vertical;
use iced::border;
use iced::font::Weight;
use iced::theme::palette::Pair;
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Text, button, checkbox, column, container, pick_list, row, rule, scrollable, space,
    text, text_input,
};
use iced::{Element, Fill, Font, Theme};

use crate::app::{App, DETAILS_SCROLL, LIST_SCROLL, Message};
use crate::catalogue::{GitFilter, Placement, ProjectKind, Sort, group_label, name};
use crate::management::Message as Manage;
use crate::project_actions::display_error;
use crate::theme::ThemeChoice;

pub fn view(app: &App) -> Element<'_, Message> {
    if let Some(id) = app.close_warning {
        let running = app.running_operations();
        let blocks_close = app.blocks_close();
        if running.is_empty() {
            return container(
                column![
                    heading("Operations finished", 24),
                    row![
                        button("Keep window open").on_press(Message::WaitForOperations),
                        button("Close window").on_press(Message::CloseAnyway(id)),
                    ]
                    .spacing(10),
                ]
                .spacing(12),
            )
            .center(Fill)
            .into();
        }
        return container(
            column![
                heading("Operations are still running", 24),
                caption(
                    if blocks_close {
                        "Wait for the operation to finish before closing ForgeBraid."
                    } else {
                        "Closing now can interrupt an operation or leave it running in the background."
                    },
                    14
                ),
                column(
                    running
                        .into_iter()
                        .map(|operation| caption(operation, 14).into())
                )
                .spacing(5),
                row![
                    button("Wait").on_press(Message::WaitForOperations),
                    (!blocks_close).then(|| button("Close anyway")
                        .style(button::danger)
                        .on_press(Message::CloseAnyway(id))),
                ]
                .spacing(10),
            ]
            .spacing(12)
            .padding(20),
        )
        .center(Fill)
        .into();
    }
    if let Some(screen) = &app.management {
        return management::view(app, screen);
    }
    let alerts = column(
        [
            app.scan_error.as_deref().map(|error| {
                notice(
                    if app.snapshot.is_some() {
                        "Refresh failed. Showing previous results."
                    } else {
                        "Scan failed"
                    },
                    error,
                )
            }),
            app.theme_error
                .as_deref()
                .filter(|_| app.theme_choice == ThemeChoice::File || app.theme_file.is_none())
                .map(|error| notice("Theme file", error)),
            app.startup_notice
                .as_ref()
                .map(|message| notice("Build startup", message)),
            app.create_notice.as_ref().map(|error| {
                row![
                    notice(
                        "Project created. Claude memory could not be initialized.",
                        error
                    ),
                    button("Dismiss").on_press(Message::DismissCreateNotice),
                ]
                .spacing(8)
                .into()
            }),
            unreadable(app),
        ]
        .into_iter()
        .flatten(),
    )
    .spacing(6);

    column![
        toolbar(app),
        rule::horizontal(1),
        container(alerts).padding([0, 18]),
        row![sidebar(app), rule::vertical(1), details(app),].height(Fill)
    ]
    .height(Fill)
    .into()
}

fn toolbar(app: &App) -> Element<'_, Message> {
    let root = app
        .snapshot
        .as_ref()
        .map(|snapshot| snapshot.root.as_path());
    let title = column![
        heading("ForgeBraid", 26),
        root.map(|path| caption(path.display().to_string(), 13)),
    ]
    .spacing(2)
    .width(Fill);

    let theme_menu = row![
        caption("Theme", 13),
        pick_list(
            ThemeChoice::options(app.theme_file.is_some()),
            Some(app.theme_choice),
            Message::Theme
        )
        .text_size(13)
        .padding([7, 10]),
    ]
    .spacing(8)
    .align_y(Vertical::Center);

    let refresh = button(if app.scanning {
        "Scanning…"
    } else {
        "Refresh"
    })
    .padding([8, 14])
    .on_press_maybe(app.can_refresh().then_some(Message::Refresh));
    let actions = row![
        button("New project").on_press_maybe(root.map(|_| Message::Manage(Manage::New))),
        button("Adopt moved folder").on_press_maybe(root.map(|_| Message::Manage(Manage::Adopt))),
        button("Journal").on_press(Message::Manage(Manage::Journal)),
        button("ForgeBraid builds").on_press(Message::Manage(Manage::Builds)),
    ]
    .spacing(6)
    .wrap();
    container(
        column![
            row![title, theme_menu, refresh]
                .align_y(Vertical::Center)
                .spacing(16),
            actions,
        ]
        .spacing(9),
    )
    .padding([15, 22])
    .width(Fill)
    .into()
}

fn sidebar(app: &App) -> Element<'_, Message> {
    let count = format!("{} / {}", app.visible().len(), app.projects().len());
    let intro = row![
        heading("Projects", 19),
        space::horizontal(),
        caption(count, 13)
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    let filters = column![
        intro,
        text_input("Search by name, path, or remote", &app.filters.search)
            .on_input(Message::Search)
            .padding([8, 10])
            .size(14),
        row![
            pick_list(ProjectKind::ALL, Some(app.filters.kind), Message::Kind)
                .width(Fill)
                .padding([6, 8])
                .text_size(13),
            caption("Sort by", 13),
            pick_list(Sort::ALL, Some(app.sort), Message::Sort)
                .padding([6, 8])
                .text_size(13),
        ]
        .align_y(Vertical::Center)
        .spacing(8),
        row![
            pick_list(
                app.groups.as_slice(),
                Some(&app.filters.group),
                Message::Group
            )
            .width(Fill)
            .padding([6, 8])
            .text_size(13),
            pick_list(
                app.hosts.as_slice(),
                Some(&app.filters.hosting),
                Message::Hosting
            )
            .width(Fill)
            .padding([6, 8])
            .text_size(13),
        ]
        .spacing(8),
        row(GitFilter::ALL.into_iter().map(|filter| {
            checkbox(app.filters.git(filter))
                .label(filter.label())
                .text_size(13)
                .size(15)
                .on_toggle(move |enabled| Message::GitFilter(filter, enabled))
                .into()
        }))
        .spacing(10)
        .wrap(),
        app.filters.is_active().then(|| {
            button("Clear search and filters")
                .on_press(Message::ClearFilters)
                .style(button::text)
                .padding([2, 0])
        }),
        row(Agent::ALL.into_iter().map(|agent| {
            checkbox(app.filters.agents.contains(&agent))
                .label(agent.name())
                .text_size(13)
                .size(15)
                .on_toggle(move |enabled| Message::Agent(agent, enabled))
                .into()
        }))
        .spacing(10)
        .wrap(),
    ]
    .spacing(10)
    .width(Fill);

    container(column![
        container(filters).padding([16, 16]).width(Fill),
        rule::horizontal(1),
        scrollable(container(project_list(app)).padding([10, 12]).width(Fill))
            .id(LIST_SCROLL)
            .height(Fill)
            .width(Fill),
    ])
    .style(|theme| {
        let pair = theme.extended_palette().background.weakest;
        container::Style::default()
            .background(pair.color)
            .color(pair.text)
    })
    .height(Fill)
    .width(386)
    .into()
}

fn project_list(app: &App) -> Element<'_, Message> {
    if app.visible().len() == 0 {
        let message = if app.scanning {
            "Scanning for projects…"
        } else if app.snapshot.is_none() {
            "Projects could not be loaded."
        } else if app.filters.is_active() {
            "No projects match your search and filters."
        } else {
            "No projects found in this directory."
        };
        return container(caption(message, 14)).padding(8).into();
    }

    let selected = app.selected().map(|project| &project.path);
    let visible: std::collections::HashSet<_> = app
        .visible()
        .map(|(project, _)| project.relative.as_path())
        .collect();
    let mut last_group: Option<Option<&Path>> = None;
    let mut list = Column::new().spacing(4).width(Fill);
    for (project, placement) in app.visible() {
        let group = placement.group.as_deref();
        if app.sort == Sort::Group && last_group != Some(group) {
            list = list.push(container(caption(group_label(group), 12)).padding([6, 8]));
            last_group = Some(group);
        }
        list = list.push(project_row(
            project,
            placement,
            selected == Some(&project.path),
            app.sort,
            placement.visible_depth(&visible),
        ));
    }
    list.into()
}

fn project_row<'a>(
    project: &'a Project,
    placement: &Placement,
    selected: bool,
    sort: Sort,
    depth: usize,
) -> Element<'a, Message> {
    let project_name = name(project);
    let kind = ProjectKind::of(project);
    let branch = project
        .git
        .as_ref()
        .and_then(|git| git.status.as_ref())
        .map(|status| status.branch.as_deref().unwrap_or("Detached HEAD"));

    let path_context = if sort == Sort::Group
        && placement.group.is_some()
        && placement.depth() == 0
        && project.nested_in.is_none()
    {
        None
    } else {
        project
            .relative
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
    };
    let context = match (path_context, branch) {
        (Some(path), Some(branch)) => Some(format!("{}  ·  {branch}", path.display())),
        (Some(path), None) => Some(path.display().to_string()),
        (None, branch) => branch.map(str::to_owned),
    };

    let tags = row![
        (kind == ProjectKind::Work).then(|| badge("Work", Tone::Warning)),
        (kind == ProjectKind::NoGit).then(|| badge("No Git", Tone::Neutral)),
        project
            .git
            .as_ref()
            .and_then(|git| { (!git.errors.is_empty()).then(|| badge("Git error", Tone::Danger)) }),
        project
            .git
            .as_ref()
            .and_then(|git| git.status.as_ref())
            .map(|status| {
                row![
                    GitFilter::Dirty
                        .matches(status)
                        .then(|| badge("Dirty", Tone::Warning)),
                    status
                        .upstream_gone()
                        .then(|| badge("Upstream gone", Tone::Warning)),
                    status
                        .ahead
                        .filter(|&count| count > 0)
                        .map(|count| badge(format!("↑{count}"), Tone::Accent)),
                    status
                        .behind
                        .filter(|&count| count > 0)
                        .map(|count| badge(format!("↓{count}"), Tone::Accent)),
                ]
                .spacing(4)
                .wrap()
            }),
    ]
    .spacing(4)
    .wrap();

    let content = button(
        column![
            heading(project_name, 15),
            context.map(|label| caption(label, 12)),
            tags,
        ]
        .spacing(3)
        .width(Fill),
    )
    .padding([7, 9])
    .width(Fill)
    .style(move |theme, status| project_button(theme, status, selected))
    .on_press(Message::Select(project.path.clone()));
    if sort == Sort::Group && depth > 0 {
        container(content)
            .padding(iced::Padding::ZERO.left(14.0 * depth as f32))
            .width(Fill)
            .into()
    } else {
        content.into()
    }
}

fn project_button(theme: &Theme, status: button::Status, selected: bool) -> button::Style {
    let palette = theme.extended_palette();
    let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let pair = if selected {
        Some(palette.background.strong)
    } else if hover {
        Some(palette.background.weaker)
    } else {
        None
    };
    button::Style {
        background: pair.map(|pair| pair.color.into()),
        text_color: pair.map_or(palette.background.weakest.text, |pair| pair.text),
        border: border::rounded(7).width(1).color(if selected {
            palette.primary.base.color
        } else {
            iced::Color::TRANSPARENT
        }),
        ..Default::default()
    }
}

fn details(app: &App) -> Element<'_, Message> {
    let content: Element<'_, Message> = match (app.visible_card_project(), app.snapshot.as_ref()) {
        (Some(project), Some(snapshot)) => scrollable(project::card(
            project,
            &snapshot.config,
            app.selected_group(),
            app.activity(&project.path),
            app.editor.is_some(),
            app.self_source() == Some(project.path.as_path()),
        ))
        .id(DETAILS_SCROLL)
        .width(Fill)
        .height(Fill)
        .into(),
        _ => container(caption(
            if app.scanning {
                "Scanning projects…"
            } else {
                "Select a project to see its details."
            },
            15,
        ))
        .center(Fill)
        .into(),
    };
    container(content).width(Fill).height(Fill).into()
}

fn unreadable(app: &App) -> Option<Element<'_, Message>> {
    let unreadable = &app.snapshot.as_ref()?.unreadable;
    if unreadable.is_empty() {
        return None;
    }
    let count = unreadable.len();
    let mut paths: Vec<_> = unreadable
        .iter()
        .take(3)
        .map(|path| path.display().to_string())
        .collect();
    if count > paths.len() {
        paths.push(format!("and {} more", count - paths.len()));
    }
    Some(notice(
        format!(
            "Could not read {count} {}",
            if count == 1 {
                "directory"
            } else {
                "directories"
            }
        ),
        paths.join(", "),
    ))
}

fn notice<'a>(
    title: impl iced::widget::text::IntoFragment<'a>,
    body: impl AsRef<str>,
) -> Element<'a, Message> {
    container(
        column![
            heading(title, 13),
            text(display_error(body.as_ref()))
                .size(13)
                .wrapping(Wrapping::WordOrGlyph)
        ]
        .spacing(2),
    )
    .padding([7, 10])
    .width(Fill)
    .style(|theme| {
        let pair = theme.extended_palette().warning.weak;
        container::Style::default()
            .background(pair.color)
            .color(pair.text)
            .border(border::rounded(6))
    })
    .into()
}

fn heading<'a>(label: impl iced::widget::text::IntoFragment<'a>, size: u32) -> Text<'a> {
    text(label)
        .size(size)
        .font(Font {
            weight: Weight::Semibold,
            ..Font::DEFAULT
        })
        .wrapping(Wrapping::WordOrGlyph)
}

fn caption<'a>(label: impl iced::widget::text::IntoFragment<'a>, size: u32) -> Text<'a> {
    text(label).size(size).wrapping(Wrapping::WordOrGlyph)
}

#[derive(Clone, Copy)]
enum Tone {
    Neutral,
    Accent,
    Warning,
    Danger,
}

impl Tone {
    fn pair(self, theme: &Theme) -> Pair {
        let palette = theme.extended_palette();
        match self {
            Self::Neutral => palette.background.weak,
            Self::Accent => palette.primary.weak,
            Self::Warning => palette.warning.weak,
            Self::Danger => palette.danger.weak,
        }
    }
}

fn badge<'a>(label: impl iced::widget::text::IntoFragment<'a>, tone: Tone) -> Element<'a, Message> {
    container(heading(label, 11))
        .padding([2, 7])
        .style(move |theme| {
            let pair = tone.pair(theme);
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
                .border(border::rounded(5))
        })
        .into()
}
