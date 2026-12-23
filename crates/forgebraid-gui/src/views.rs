mod context_menu;
mod design;
mod file_editor;
mod fleet_panel;
mod icons;
mod init_agents;
mod management;
mod navigation;
mod project;
mod removal;
mod settings;
mod splitter;
mod tags;
mod tree_labels;

use forgebraid_core::agents::Agent;
use forgebraid_core::tree::{Node, NodeKind};
use iced::alignment::Vertical;
use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, pick_list, row, rule, space, svg, text, tooltip};
use iced::{Element, Fill, Padding, Shrink};

use crate::app::{App, LIST_SCROLL, Message, SEARCH, SettingsMessage, TREE_ROW_HEIGHT, TreeAction};
use crate::catalogue::{GitFilter, GitSignal, ProjectKind, git_signals};
use crate::management::Message as Manage;
use crate::theme::ThemeChoice;

use design::*;

pub fn view(app: &App, _window: iced::window::Id) -> Element<'_, Message> {
    if let Some(id) = app.close_warning {
        let running = app.running_operations();
        let blocks_close = app.blocks_close();
        return container(
            column![
                row![
                    (if running.is_empty() { Icon::Verify } else { Icon::Pending }).draw(TITLE, foreground),
                    heading(if running.is_empty() { "Operations finished" } else { "Operations are still running" }, TITLE),
                ].spacing(8).align_y(Vertical::Center),
                (!running.is_empty()).then(|| caption(
                    if blocks_close {
                        "Wait for the operation to finish before closing ForgeBraid."
                    } else {
                        "Closing now can interrupt an operation or leave it running in the background."
                    },
                    BODY,
                )),
                column(running.iter().cloned().map(|operation| mono(operation).into())).spacing(4),
                app.layout_error
                    .as_deref()
                    .map(|error| error_notice("Window preferences", error)),
                row![
                    action(Icon::Back, "Keep window open").style(primary).on_press(Message::WaitForOperations),
                    (!blocks_close).then(|| action(Icon::Close, if running.is_empty() { "Close window" } else { "Close anyway" })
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
    if app.init_dialog.is_some() {
        return init_agents::dialog(app);
    }
    if let Some(screen) = &app.management {
        return management::view(app, screen);
    }
    if let Some(settings) = &app.settings {
        return settings::view(app, settings);
    }
    if app.tag_state.managing {
        return tags::manage(&app.tag_state);
    }
    let content = column![
        toolbar(app),
        separator(),
        row![
            sidebar(app),
            splitter::view(),
            if let Some(editor) = &app.file_editor {
                file_editor::view(editor, file_editor::dark(app.theme(), app.system_theme))
            } else {
                workspace(app)
            }
        ]
        .height(Fill),
    ]
    .height(Fill)
    .into();
    navigation::layer(
        context_menu::layer(app, app.context_menu.as_ref(), content),
        app.palette.as_ref(),
    )
}

fn toolbar(app: &App) -> Element<'_, Message> {
    container(
        row![
            svg(svg::Handle::from_memory(
                include_bytes!("../../../packaging/icons/forgebraid.svg").as_slice()
            ))
            .width(20)
            .height(20),
            heading("ForgeBraid", SECTION),
            space::horizontal(),
            header_action(
                Icon::Search,
                if cfg!(target_os = "macos") {
                    "Quick open   Cmd+K"
                } else {
                    "Quick open   Ctrl+K"
                }
            )
            .on_press_maybe(
                app.can_use_project_menu()
                    .then(crate::app::navigation::open)
            ),
            header_action(Icon::New, "New project")
                .style(primary_header)
                .on_press_maybe(app.snapshot.as_ref().map(|_| Message::Manage(Manage::New))),
            row![Icon::Adopt.draw(BODY, foreground), navigation::tools(app)]
                .align_y(Vertical::Center)
                .spacing(4),
            header_action(Icon::Settings, "Settings")
                .on_press(Message::Settings(SettingsMessage::Open)),
            if app.scanning {
                status_line_on(Face::Panel, Icon::Pending, "Scanning…", SMALL)
            } else {
                header_action(Icon::Refresh, "Refresh")
                    .on_press(Message::Refresh)
                    .into()
            },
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
            (!app.filters.is_active() && app.sidebar_width() >= 240.0)
                .then(|| navigation::counts(app)),
            app.filters.is_active().then(|| icon_action(
                Icon::Close,
                "Clear filters",
                Message::ClearFilters,
                TREE_ROW_HEIGHT,
                Face::Panel
            )),
            text(format!(
                "{} / {}",
                app.visible_count(),
                app.projects().len()
            ))
            .size(SMALL),
        ]
        .height(TREE_ROW_HEIGHT)
        .spacing(4)
        .align_y(Vertical::Center),
        input("Search projects", &app.filters.search)
            .id(SEARCH)
            .on_input(Message::Search)
            .on_submit(Message::Tree(TreeAction::AcceptSearch)),
        row![
            navigation::collection(app),
            chip(
                Icon::Filters,
                if app.filters.has_options() {
                    "Filtered"
                } else {
                    "Filters"
                },
                app.filter_options || app.filters.has_options(),
                Message::FilterOptions
            )
        ]
        .spacing(4)
        .align_y(Vertical::Center),
        app.filter_options
            .then(|| container(scroll_area(filter_options(app)).height(Shrink)).max_height(230)),
    ]
    .spacing(8);
    let tree: Element<'_, Message> = if app.visible_count() == 0 {
        let label = if app.scanning {
            "Scanning projects…"
        } else if app.snapshot.is_none() {
            "Open Settings to check the projects folder."
        } else if !app.filters.has_options() && app.filters.search.trim().is_empty() {
            match app.filters.collection {
                crate::catalogue::Collection::Favorites => {
                    "Choose Add to favorites from Quick open to pin a project."
                }
                crate::catalogue::Collection::Recent => "Projects you select will appear here.",
                crate::catalogue::Collection::Active => "No active agents detected.",
                crate::catalogue::Collection::Attention => "No projects need attention.",
                crate::catalogue::Collection::All => {
                    "Add a project or choose a different projects folder."
                }
            }
        } else {
            "Clear filters or try a different search."
        };
        container(status_line_on(
            Face::Panel,
            if app.scanning {
                Icon::Pending
            } else if app.scan_error.is_some() {
                Icon::Error
            } else {
                Icon::Empty
            },
            label,
            SMALL,
        ))
        .padding(12)
        .into()
    } else {
        let rows = app.tree_state.rows(&app.tree, app.filters.is_active());
        column(
            rows.into_iter()
                .map(|(node, depth)| tree_row(app, node, depth)),
        )
        .width(Fill)
        .into()
    };
    container(column![
        container(filters).padding(12).width(Fill),
        separator(),
        scroll_area(tree)
            .id(LIST_SCROLL)
            .on_scroll(|viewport| Message::Tree(TreeAction::Scroll(viewport)))
            .height(Fill)
            .width(Fill),
        separator(),
        container(fleet_panel::root_picker(app))
            .padding([8, 12])
            .width(Fill),
    ])
    .style(surface)
    .height(Fill)
    .width(app.sidebar_width())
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
    .text_line_height(PICKER_LINE)
    .style(picker_style)
    .padding([8, 8]);
    let host = pick_list(
        app.hosts.as_slice(),
        Some(&app.filters.hosting),
        Message::Hosting,
    )
    .width(Fill)
    .text_size(SMALL)
    .text_line_height(PICKER_LINE)
    .style(picker_style)
    .padding([8, 8]);
    let kinds = row(ProjectKind::ALL
        .into_iter()
        .filter(|kind| matches!(kind, ProjectKind::Local | ProjectKind::NoGit))
        .map(|kind| {
            chip(
                if kind == ProjectKind::Local {
                    Icon::Local
                } else {
                    Icon::Folder
                },
                kind.to_string(),
                app.filters.kind == kind,
                Message::Kind(kind),
            )
            .into()
        }));
    let git = row(GitFilter::ALL.into_iter().map(|filter| {
        let active = app.filters.git(filter);
        let icon = match filter {
            GitFilter::Dirty => Icon::Dirty,
            GitFilter::AheadOrBehind => Icon::Git,
            GitFilter::NoUpstream | GitFilter::UpstreamGone => Icon::RemoteGone,
        };
        chip(
            icon,
            filter.label(),
            active,
            Message::GitFilter(filter, !active),
        )
        .into()
    }))
    .spacing(4)
    .wrap();
    let agents = row(Agent::ALL.into_iter().map(|agent| {
        let active = app.filters.agents.contains(&agent);
        chip(
            Icon::Agent,
            agent.name(),
            active,
            Message::Agent(agent, !active),
        )
        .into()
    }))
    .spacing(4)
    .wrap();
    column![
        row![
            chip(
                Icon::All,
                "All",
                app.filters.kind == ProjectKind::All,
                Message::Kind(ProjectKind::All)
            ),
            chip(
                Icon::Personal,
                "Personal",
                app.filters.kind == ProjectKind::Personal,
                Message::Kind(ProjectKind::Personal)
            ),
            chip(
                Icon::Work,
                "Work",
                app.filters.kind == ProjectKind::Work,
                Message::Kind(ProjectKind::Work)
            ),
            chip(
                Icon::Agent,
                "No agents",
                app.filters.no_agents,
                Message::NoAgents(!app.filters.no_agents)
            ),
        ]
        .spacing(4)
        .wrap(),
        kinds.spacing(4),
        row![group, host].spacing(4),
        git,
        agents,
        heading("Collections", SMALL),
        tags::filters(&app.tag_state, &app.filters.tags, app.settings.is_none()),
    ]
    .spacing(4)
    .into()
}

fn chip<'a>(
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'a>,
    active: bool,
    message: Message,
) -> button::Button<'a, Message> {
    labeled_action(icon, label, CHIP_ICON, Face::Panel.selected(active))
        .padding([0, 5])
        .height(TREE_ROW_HEIGHT)
        .on_press(message)
}

fn tree_row<'a>(app: &'a App, node: &'a Node, depth: usize) -> Element<'a, Message> {
    let project = match node.kind {
        NodeKind::Project(index) => Some(&app.projects()[index]),
        _ => None,
    };
    let selected = project.is_some_and(|project| {
        app.selected()
            .is_some_and(|current| current.path == project.path)
    });
    let cursor = app.tree_state.keyboard && app.tree_state.cursor.as_ref() == Some(&node.relative);
    let face = Face::Panel.selected(selected);
    let expanded = app.tree_state.is_expanded(node, app.filters.is_active());
    let branch = !node.children.is_empty();
    let indicator: Element<'a, Message> = if branch {
        icon_action(
            if expanded {
                Icon::Expanded
            } else {
                Icon::Collapsed
            },
            if expanded { "Collapse" } else { "Expand" },
            Message::Tree(TreeAction::Toggle(node.relative.clone())),
            TREE_ROW_HEIGHT,
            face,
        )
    } else {
        space::horizontal().width(TREE_ROW_HEIGHT).into()
    };
    let icon = match node.kind {
        NodeKind::Folder if expanded => Icon::FolderOpen,
        NodeKind::Folder => Icon::Folder,
        NodeKind::Group(_) => Icon::Group,
        NodeKind::Project(_)
            if project
                .is_some_and(|project| project.git.is_some() && project.nested_in.is_some()) =>
        {
            Icon::NestedRepo
        }
        NodeKind::Project(_) => Icon::Project,
    };
    let label = if matches!(node.kind, NodeKind::Folder) {
        text(&node.name).size(BODY)
    } else {
        heading(&node.name, BODY)
    };
    let without_agents = project.is_some_and(|project| app.without_agents(&project.path));
    let tags = &app.tag_state.data.tags;
    let names = project.map_or_else(Vec::new, |project| tags.of(&project.path));
    let labels = names
        .iter()
        .map(|&name| tags::chip(name, tags.tags.get(name).and_then(|tag| tag.colour)))
        .collect();
    let mut hint = node.relative.display().to_string();
    let live = project
        .and_then(|project| app.summary(&project.path))
        .map_or(0, |summary| summary.live);
    if live > 0 {
        hint.push_str(&format!("\nLive agents: {live}"));
    }
    let mut signal = None;
    for status in project.into_iter().flat_map(git_signals) {
        hint.push_str(&format!("\n{status}"));
        signal.get_or_insert(match status {
            GitSignal::Conflicts(_) => Icon::Conflict,
            GitSignal::Incomplete => Icon::Error,
            GitSignal::UpstreamGone | GitSignal::NoUpstream => Icon::RemoteGone,
            GitSignal::Dirty => Icon::Dirty,
            GitSignal::Ahead(_) => Icon::Ahead,
            GitSignal::Behind(_) => Icon::Behind,
        });
    }
    let content = row![
        icon.draw(BODY, move |theme| face.foreground(theme)),
        Element::new(tree_labels::Labels::new(
            label.wrapping(Wrapping::None),
            labels
        )),
        (without_agents && live == 0)
            .then(|| Icon::Agent.draw(SMALL, move |theme| face.muted_foreground(theme))),
        (live > 0).then(|| row![
            Icon::Terminal.draw(SMALL, move |theme| face
                .role_ink(theme, theme.extended_palette().success.base.color)),
            text(live).size(SMALL)
        ]
        .spacing(2)
        .align_y(Vertical::Center)),
        signal.map(|icon| icon.draw(SMALL, move |theme| {
            let palette = theme.extended_palette();
            let color = match icon {
                Icon::Conflict | Icon::Error => palette.danger.base.color,
                Icon::Ahead | Icon::Behind => palette.primary.base.color,
                _ => palette.warning.base.color,
            };
            face.role_ink(theme, color)
        })),
        (branch && (project.is_none() || !expanded)).then(|| mono_text(node.projects.to_string())),
        project
            .filter(|project| ProjectKind::of(project) == ProjectKind::Work)
            .map(|_| badge(Icon::Work, "Work", Tone::Warning)),
    ]
    .spacing(8)
    .height(Fill)
    .align_y(Vertical::Center);
    let item = button(content)
        .padding([0, 8])
        .height(Fill)
        .width(Fill)
        .clip(true)
        .style(move |theme, status| face.button(theme, status))
        .on_press(Message::Tree(TreeAction::Click(node.relative.clone())));
    if without_agents {
        hint.push_str("\nNo agents");
    }
    if !names.is_empty() {
        hint.push_str(&format!("\nTags: {}", names.join(", ")));
    }
    let item = with_hint(item, mono_text(hint), tooltip::Position::Right);
    let rail: Element<'a, Message> = if selected {
        rule::vertical(2)
            .style(|theme| accent_rule_on(theme, Face::Selection))
            .into()
    } else {
        space::horizontal().width(2).into()
    };
    let row = container(
        row![
            rail,
            space::horizontal()
                .width(((depth.min(10) * 12) as f32).min(app.sidebar_width() - 180.0)),
            indicator,
            item,
        ]
        .height(TREE_ROW_HEIGHT)
        .width(Fill),
    )
    .padding(Padding::ZERO.right(4))
    .style(move |theme| {
        let palette = theme.extended_palette();
        let mut style = container::Style::default();
        if selected {
            style = style.background(palette.background.strong.color);
        }
        if cursor && !selected {
            style = style.border(
                iced::border::rounded(3)
                    .width(1)
                    .color(Face::Panel.role_ink(theme, palette.primary.base.color)),
            );
        }
        style
    });
    if app.can_use_project_menu()
        && let Some(project) = project
    {
        context_menu::target(&project.path, row, selected)
    } else {
        row.into()
    }
}

fn workspace(app: &App) -> Element<'_, Message> {
    let alerts = column(
        [
            app.scan_error.as_deref().map(|error| {
                row![
                    error_notice(
                        if app.snapshot.is_some() {
                            "Refresh failed"
                        } else {
                            "Scan failed"
                        },
                        error
                    ),
                    action(Icon::Settings, "Settings")
                        .on_press(Message::Settings(SettingsMessage::Open)),
                ]
                .spacing(8)
                .into()
            }),
            app.theme_error
                .as_deref()
                .filter(|_| app.theme_choice == ThemeChoice::File || app.theme_file.is_none())
                .map(|error| error_notice("Theme file", error)),
            app.startup_notice
                .as_ref()
                .map(|message| notice("Build startup", message)),
            app.create_notice.as_ref().map(|error| {
                row![
                    notice("Project created. Claude memory setup failed.", error),
                    action(Icon::Close, "Dismiss").on_press(Message::DismissCreateNotice),
                ]
                .spacing(8)
                .into()
            }),
            app.layout_error
                .as_ref()
                .map(|error| error_notice("Window preferences", error)),
            app.tag_state
                .load_error
                .as_deref()
                .filter(|_| {
                    app.visible_card_project().is_none()
                        || app.tab != crate::app::ProjectTab::Overview
                })
                .map(|error| error_notice("Could not load tags", error)),
            app.tag_state
                .update_error
                .as_deref()
                .filter(|error| app.tag_state.load_error.as_deref() != Some(*error))
                .filter(|_| {
                    app.visible_card_project().is_none()
                        || app.tab != crate::app::ProjectTab::Overview
                })
                .map(|error| error_notice("Could not update tags", error)),
            unreadable(app),
        ]
        .into_iter()
        .flatten(),
    )
    .spacing(4);
    let details = match (app.visible_card_project(), app.snapshot.as_ref()) {
        (Some(selected), Some(snapshot)) => project::card(app, selected, &snapshot.config),
        _ => container(status_line(
            if app.scanning {
                Icon::Pending
            } else {
                Icon::Empty
            },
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
        container(scroll_area(container(alerts).padding([0, 16])).height(Shrink)).max_height(128),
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
