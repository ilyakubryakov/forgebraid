mod design;
mod management;
mod project;
mod settings;

use forgebraid_core::agents::Agent;
use forgebraid_core::tree::{Node, NodeKind};
use iced::alignment::Vertical;
use iced::widget::text::Wrapping;
use iced::widget::{
    button, column, container, pick_list, row, rule, scrollable, space, text, tooltip,
};
use iced::{Element, Fill, Padding, Shrink};

use crate::app::{App, LIST_SCROLL, Message, SEARCH, SettingsMessage, TREE_ROW_HEIGHT, TreeAction};
use crate::catalogue::{GitFilter, ProjectKind};
use crate::management::Message as Manage;
use crate::theme::ThemeChoice;

use design::*;

pub fn view(app: &App) -> Element<'_, Message> {
    if let Some(id) = app.close_warning {
        let running = app.running_operations();
        let blocks_close = app.blocks_close();
        return container(
            column![
                heading(if running.is_empty() { "Operations finished" } else { "Operations are still running" }, TITLE),
                (!running.is_empty()).then(|| caption(
                    if blocks_close {
                        "Wait for the operation to finish before closing ForgeBraid."
                    } else {
                        "Closing now can interrupt an operation or leave it running in the background."
                    },
                    BODY,
                )),
                column(running.iter().cloned().map(|operation| mono(operation).into())).spacing(4),
                row![
                    action("Keep window open").style(primary).on_press(Message::WaitForOperations),
                    (!blocks_close).then(|| action(if running.is_empty() { "Close window" } else { "Close anyway" })
                        .on_press(Message::CloseAnyway(id))),
                ]
                .spacing(8),
            ]
            .spacing(12)
            .padding(24),
        )
        .center(Fill)
        .into();
    }
    if let Some(screen) = &app.management {
        return management::view(app, screen);
    }
    if let Some(settings) = &app.settings {
        return settings::view(app, settings);
    }
    column![
        toolbar(app),
        separator(),
        row![
            sidebar(app),
            rule::vertical(1).style(rule::weak),
            workspace(app)
        ]
        .height(Fill),
    ]
    .height(Fill)
    .into()
}

fn toolbar(app: &App) -> Element<'_, Message> {
    container(
        row![
            heading("ForgeBraid", SECTION),
            space::horizontal(),
            action("New project")
                .style(primary)
                .on_press_maybe(app.snapshot.as_ref().map(|_| Message::Manage(Manage::New))),
            action("Adopt folder").on_press_maybe(
                app.snapshot
                    .as_ref()
                    .map(|_| Message::Manage(Manage::Adopt))
            ),
            action("Journal").on_press(Message::Manage(Manage::Journal)),
            action("Builds").on_press(Message::Manage(Manage::Builds)),
            action("⚙ Settings").on_press(Message::Settings(SettingsMessage::Open)),
            action(if app.scanning {
                "Scanning…"
            } else {
                "Refresh"
            })
            .on_press_maybe(app.can_refresh().then_some(Message::Refresh)),
        ]
        .align_y(Vertical::Center)
        .spacing(8),
    )
    .padding([8, 16])
    .width(Fill)
    .style(surface)
    .into()
}

fn sidebar(app: &App) -> Element<'_, Message> {
    let filters = column![
        row![
            heading("Projects", BODY),
            space::horizontal(),
            caption(
                format!("{} / {}", app.visible_count(), app.projects().len()),
                SMALL
            ),
        ]
        .align_y(Vertical::Center),
        input("Search projects", &app.filters.search)
            .id(SEARCH)
            .on_input(Message::Search)
            .on_submit(Message::Tree(TreeAction::AcceptSearch)),
        row![
            chip(
                "All",
                app.filters.kind == ProjectKind::All,
                Message::Kind(ProjectKind::All)
            ),
            chip(
                "Personal",
                app.filters.kind == ProjectKind::Personal,
                Message::Kind(ProjectKind::Personal)
            ),
            chip(
                "Work",
                app.filters.kind == ProjectKind::Work,
                Message::Kind(ProjectKind::Work)
            ),
            space::horizontal(),
            chip("Filters", app.filter_options, Message::FilterOptions),
        ]
        .align_y(Vertical::Center)
        .spacing(4),
        app.filter_options.then(|| filter_options(app)),
        app.filters
            .is_active()
            .then(|| action("Clear filters").on_press(Message::ClearFilters)),
    ]
    .spacing(8);
    let tree: Element<'_, Message> = if app.visible_count() == 0 {
        let label = if app.scanning {
            "Scanning projects…"
        } else if app.snapshot.is_none() {
            "Open Settings to check the projects folder."
        } else if app.filters.is_active() {
            "Clear filters or try a different search."
        } else {
            "Add a project or choose a different projects folder."
        };
        container(caption(label, SMALL)).padding(12).into()
    } else {
        let rows = app.tree_state.rows(&app.tree, app.filters.is_active());
        column(
            rows.into_iter()
                .map(|(node, depth)| tree_row(app, node, depth)),
        )
        .width(Fill)
        .into()
    };
    let root = app.snapshot.as_ref().map(|snapshot| {
        inline_path(
            snapshot.catalogue.root.display().to_string(),
            tooltip::Position::Top,
        )
    });
    container(column![
        container(filters).padding(12).width(Fill),
        separator(),
        scrollable(tree)
            .id(LIST_SCROLL)
            .on_scroll(|viewport| Message::Tree(TreeAction::Scroll(viewport)))
            .height(Fill)
            .width(Fill),
        separator(),
        container(root).padding([8, 12]).width(Fill),
    ])
    .style(surface)
    .height(Fill)
    .width(296)
    .into()
}

fn filter_options(app: &App) -> Element<'_, Message> {
    let group = pick_list(
        app.groups.as_slice(),
        Some(&app.filters.group),
        Message::Group,
    )
    .width(Fill)
    .text_size(SMALL)
    .padding([4, 8]);
    let host = pick_list(
        app.hosts.as_slice(),
        Some(&app.filters.hosting),
        Message::Hosting,
    )
    .width(Fill)
    .text_size(SMALL)
    .padding([4, 8]);
    let kinds = row(ProjectKind::ALL
        .into_iter()
        .filter(|kind| matches!(kind, ProjectKind::Local | ProjectKind::NoGit))
        .map(|kind| {
            chip(
                kind.to_string(),
                app.filters.kind == kind,
                Message::Kind(kind),
            )
            .into()
        }));
    let git = row(GitFilter::ALL.into_iter().map(|filter| {
        let active = app.filters.git(filter);
        chip(filter.label(), active, Message::GitFilter(filter, !active)).into()
    }))
    .spacing(4)
    .wrap();
    let agents = row(Agent::ALL.into_iter().map(|agent| {
        let active = app.filters.agents.contains(&agent);
        chip(agent.name(), active, Message::Agent(agent, !active)).into()
    }))
    .spacing(4)
    .wrap();
    column![row![group, host].spacing(4), kinds.spacing(4), git, agents,]
        .spacing(4)
        .into()
}

fn chip<'a>(
    label: impl iced::widget::text::IntoFragment<'a>,
    active: bool,
    message: Message,
) -> button::Button<'a, Message> {
    action(label)
        .padding([4, 8])
        .style(move |theme, status| selectable(theme, status, active))
        .on_press(message)
}

fn tree_row<'a>(app: &App, node: &'a Node, depth: usize) -> Element<'a, Message> {
    let project = match node.kind {
        NodeKind::Project(index) => Some(&app.projects()[index]),
        _ => None,
    };
    let selected = project.is_some_and(|project| {
        app.selected()
            .is_some_and(|current| current.path == project.path)
    });
    let cursor = app.tree_state.cursor.as_ref() == Some(&node.relative);
    let expanded = app.tree_state.is_expanded(node, app.filters.is_active());
    let branch = !node.children.is_empty();
    let indicator: Element<'a, Message> = if branch {
        action(if expanded { "▾" } else { "▸" })
            .padding(0)
            .width(24)
            .height(Fill)
            .on_press(Message::Tree(TreeAction::Toggle(node.relative.clone())))
            .into()
    } else {
        space::horizontal().width(24).into()
    };
    let glyph = match node.kind {
        NodeKind::Folder => "□",
        NodeKind::Group(_) => "▦",
        NodeKind::Project(_) => "◇",
    };
    let label = if matches!(node.kind, NodeKind::Folder) {
        text(&node.name).size(BODY)
    } else {
        heading(&node.name, BODY)
    };
    let content = row![
        caption(glyph, BODY),
        container(label.wrapping(Wrapping::None))
            .width(Fill)
            .clip(true),
        (branch && (project.is_none() || !expanded)).then(|| mono(node.projects.to_string())),
        project
            .filter(|project| ProjectKind::of(project) == ProjectKind::Work)
            .map(|_| badge("Work", Tone::Warning)),
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    let item = button(content)
        .padding([0, 8])
        .height(Fill)
        .width(Fill)
        .clip(true)
        .style(move |theme, status| selectable(theme, status, selected))
        .on_press(Message::Tree(TreeAction::Click(node.relative.clone())));
    let rail: Element<'a, Message> = if cursor || selected && app.tree_state.cursor.is_none() {
        rule::vertical(2).style(accent_rule).into()
    } else {
        space::horizontal().width(2).into()
    };
    container(
        row![
            rail,
            space::horizontal().width((depth.min(10) * 12) as f32),
            indicator,
            item
        ]
        .height(TREE_ROW_HEIGHT)
        .width(Fill),
    )
    .padding(Padding::ZERO.right(4))
    .into()
}

fn workspace(app: &App) -> Element<'_, Message> {
    let alerts = column(
        [
            app.scan_error.as_deref().map(|error| {
                row![
                    notice(
                        if app.snapshot.is_some() {
                            "Refresh failed"
                        } else {
                            "Scan failed"
                        },
                        error
                    ),
                    action("Settings").on_press(Message::Settings(SettingsMessage::Open)),
                ]
                .spacing(8)
                .into()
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
                    notice("Project created. Claude memory setup failed.", error),
                    action("Dismiss").on_press(Message::DismissCreateNotice),
                ]
                .spacing(8)
                .into()
            }),
            unreadable(app),
        ]
        .into_iter()
        .flatten(),
    )
    .spacing(4);
    let details = match (app.visible_card_project(), app.snapshot.as_ref()) {
        (Some(selected), Some(snapshot)) => project::card(
            selected,
            &snapshot.config,
            app.selected_group(),
            app.activity(&selected.path),
            app.tab,
            app.self_source() == Some(selected.path.as_path()),
        ),
        _ => container(caption(
            if app.scanning {
                "Scanning projects…"
            } else {
                "Select a project in the sidebar."
            },
            BODY,
        ))
        .center(Fill)
        .into(),
    };
    column![
        container(scrollable(container(alerts).padding([0, 16])).height(Shrink)).max_height(128),
        details
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

fn unreadable(app: &App) -> Option<Element<'_, Message>> {
    let unreadable = &app.snapshot.as_ref()?.catalogue.unreadable;
    if unreadable.is_empty() {
        return None;
    }
    let mut paths: Vec<_> = unreadable
        .iter()
        .take(3)
        .map(|path| path.display().to_string())
        .collect();
    if unreadable.len() > paths.len() {
        paths.push(format!("and {} more", unreadable.len() - paths.len()));
    }
    Some(notice(
        format!("Unreadable directories ({})", unreadable.len()),
        paths.join("\n"),
    ))
}
