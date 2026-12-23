mod git_actions;
mod git_tools;
mod hub;

use std::path::Path;

use forgebraid_core::discovery::{Marker, PROJECT_FILE};
use forgebraid_core::git::{CheckoutKind, GitState, Status};
use forgebraid_core::references::{Form, Kind, Report};
use forgebraid_core::remote::Ownership;
use forgebraid_core::{Config, Project};
use iced::alignment::Vertical;
use iced::widget::{Column, button, column, container, row, rule, tooltip};
use iced::{Element, Fill};

use crate::app::{
    App, DETAILS_SCROLL, Message, ProjectMessage, ProjectTab, SettingsMessage, TREE_ROW_HEIGHT,
};
use crate::catalogue::{ProjectKind, group_label, name, remote_address};
use crate::management::Message as Manage;
use crate::project_actions::{OpenAction, OpenError, ProjectActivity, display_error};

use super::design::*;

pub(super) fn card<'a>(
    app: &'a App,
    project: &'a Project,
    config: &'a Config,
) -> Element<'a, Message> {
    let group = app.selected_group();
    let tab = app.tab;
    let activity = app.activity(&project.path);
    let self_source = app.self_source() == Some(project.path.as_path());
    let builtin = app.prefers_builtin_editor();
    let kind = ProjectKind::of(project);
    let without_agents = app.without_agents(&project.path);
    let status = project.git.as_ref().and_then(|git| git.status.as_ref());
    let header = column![
        row![
            heading(name(project), TITLE),
            action(
                if app.favorite(&project.path) {
                    Icon::Verify
                } else {
                    Icon::Stage
                },
                if app.favorite(&project.path) {
                    "Favorited"
                } else {
                    "Favorite"
                }
            )
            .on_press(Message::Navigation(
                crate::app::navigation::Message::Favorite(project.path.clone())
            )),
            hub::shortcut(app, project, activity),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .wrap(),
        row![
            inline_path(
                project.path.display().to_string(),
                tooltip::Position::Bottom
            ),
            icon_action(
                Icon::Copy,
                "Copy project path",
                Message::CopyPath(project.path.clone()),
                TREE_ROW_HEIGHT,
                Face::Workspace,
            ),
        ]
        .spacing(4)
        .align_y(Vertical::Center),
        row![
            status.map(|state| status_line(
                Icon::Git,
                state.branch.as_deref().unwrap_or("Detached HEAD"),
                SMALL
            )),
            badge(
                match kind {
                    ProjectKind::Work => Icon::Work,
                    ProjectKind::Personal => Icon::Personal,
                    ProjectKind::Local => Icon::Local,
                    _ => Icon::Project,
                },
                kind.to_string(),
                if kind == ProjectKind::Work {
                    Tone::Warning
                } else {
                    Tone::Neutral
                }
            ),
            status
                .filter(|state| !state.changes.is_clean())
                .map(|_| badge(Icon::Dirty, "Dirty", Tone::Warning)),
            status
                .and_then(|state| state.ahead)
                .filter(|&count| count > 0)
                .map(|count| badge(Icon::Ahead, format!("Ahead {count}"), Tone::Accent)),
            status
                .and_then(|state| state.behind)
                .filter(|&count| count > 0)
                .map(|count| badge(Icon::Behind, format!("Behind {count}"), Tone::Accent)),
            status.filter(|state| state.upstream_gone()).map(|_| badge(
                Icon::RemoteGone,
                "Upstream gone",
                Tone::Warning
            )),
            status
                .filter(|state| state.changes.conflicted > 0)
                .map(|state| count(
                    Icon::Conflict,
                    "Conflicts",
                    state.changes.conflicted,
                    Tone::Danger
                )),
            (app.fleet.questions.unwrap_or_default() > 0 && tab != ProjectTab::Agents)
                .then(|| action(Icon::Conflict, "Fleetwright questions")
                    .on_press(Message::Tab(ProjectTab::Agents))),
            app.summary(&project.path)
                .filter(|s| s.live > 0)
                .map(|s| badge(Icon::Terminal, format!("{} live", s.live), Tone::Success)),
        ]
        .align_y(Vertical::Center)
        .spacing(8)
        .wrap(),
    ]
    .spacing(4);
    let tabs = row(ProjectTab::ALL.into_iter().map(|item| {
        let active = item == tab;
        let icon = match item {
            ProjectTab::Overview => Icon::Overview,
            ProjectTab::Git => Icon::Git,
            ProjectTab::Agents => Icon::Agent,
            ProjectTab::References => Icon::References,
        };
        column![
            labeled_action(
                icon,
                item.label(),
                SECTION,
                Face::Workspace.selected(active)
            )
            .width(108)
            .on_press(Message::Tab(item)),
            rule::horizontal(2).style(move |theme| if active {
                accent_rule(theme)
            } else {
                rule::Style {
                    color: iced::Color::TRANSPARENT,
                    ..rule::default(theme)
                }
            }),
        ]
        .width(108)
        .into()
    }))
    .spacing(4)
    .wrap();
    let body: Element<'a, Message> = match tab {
        ProjectTab::Overview => column![
            activity
                .opening
                .then(|| status_line(Icon::Pending, "Opening…", SMALL)),
            app.summary(&project.path)
                .and_then(|s| s.last.as_ref())
                .map(|session| section(
                    "Last conversation",
                    column![
                        heading(
                            display_error(
                                session
                                    .title
                                    .as_deref()
                                    .or(session.first_prompt.as_deref())
                                    .unwrap_or("Untitled session")
                            )
                            .chars()
                            .take(180)
                            .collect::<String>(),
                            BODY
                        ),
                        caption(
                            format!("{} · {}", session.agent.name(), hub::timestamp(session)),
                            SMALL
                        ),
                    ]
                    .spacing(4)
                    .into()
                )),
            status.map(|git| section(
                "Changes",
                column![
                    if git.changes.is_clean() {
                        status_line(Icon::Verify, "Working tree clean", BODY)
                    } else {
                        git_status(git)
                    },
                    action(Icon::Diff, "View changes").on_press(Message::Tab(ProjectTab::Git)),
                ]
                .spacing(8)
                .into()
            )),
            row![
                open_actions(&project.path, activity),
                without_agents.then(|| super::init_agents::action_for(app, &project.path)),
                action(Icon::References, "References")
                    .on_press(Message::Tab(ProjectTab::References)),
                action(Icon::Move, "Move…").on_press_maybe(
                    (!app.tag_state.saving())
                        .then(|| Message::Manage(Manage::Move(project.path.clone())))
                ),
                action(Icon::Folder, "Archive…").on_press_maybe(
                    (!app.tag_state.saving())
                        .then(|| Message::Manage(Manage::Archive(project.path.clone())))
                ),
                self_source.then(|| action(Icon::Build, "ForgeBraid builds")
                    .on_press(Message::Manage(Manage::Builds))),
            ]
            .spacing(4)
            .wrap(),
            section("Tags", super::tags::project(&app.tag_state, &project.path)),
            action(
                if activity.hub.details_open {
                    Icon::Expanded
                } else {
                    Icon::Collapsed
                },
                "Project details and remotes"
            )
            .on_press(Message::Project(
                project.path.clone(),
                ProjectMessage::ToggleDetails
            )),
            activity.hub.details_open.then(|| column![
                section(
                    "Project",
                    column![
                        field("Group", group_label(group)),
                        project
                            .nested_in
                            .as_ref()
                            .map(|parent| field("Nested in", parent.display().to_string())),
                        field(
                            "Markers",
                            project
                                .markers
                                .iter()
                                .map(marker_label)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ]
                    .spacing(4)
                    .into()
                ),
                project.git.as_ref().map(|git| remotes(git, config)),
            ]
            .spacing(12)),
        ]
        .spacing(16)
        .into(),
        ProjectTab::Git => column![
            project.git.as_ref().map(|git| git_actions::panel(
                &project.path,
                git,
                activity,
                app.projects()
            )),
            git_section(project.git.as_ref()),
        ]
        .spacing(16)
        .into(),
        ProjectTab::Agents => column![
            without_agents.then(|| section(
                "No agents",
                super::init_agents::action_for(app, &project.path)
            )),
            app.fleet
                .runtime
                .is_some()
                .then(|| super::fleet_panel::project(app, &project.path)),
            hub::panel(project, activity, builtin),
            app.fleet
                .runtime
                .is_none()
                .then(|| super::fleet_panel::installation(app)),
        ]
        .spacing(16)
        .into(),
        ProjectTab::References => incoming_references(&project.path, activity),
    };
    let selected_row = app
        .tree_state
        .rows(&app.tree, app.filters.is_active())
        .iter()
        .any(|(node, _)| node.relative == project.relative);
    let header = super::context_menu::target(
        &project.path,
        container(header).padding([12, 16]).width(Fill),
        !selected_row,
    );
    column![
        header,
        hub::confirmation(&project.path, activity)
            .map(|prompt| container(prompt).padding([0, 16]).width(Fill)),
        container(tabs).padding([0, 12]).width(Fill),
        separator(),
        scroll_area(
            container(column![activity.open_error.as_ref().map(open_error), body].spacing(8))
                .padding(16)
                .width(Fill)
        )
        .id(DETAILS_SCROLL)
        .width(Fill)
        .height(Fill),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

fn open_error(error: &OpenError) -> Element<'_, Message> {
    match error {
        OpenError::EditorNotConfigured => row![
            status_line(Icon::Error, "Choose an editor to open this path.", BODY),
            action(Icon::Settings, "Open Settings")
                .style(primary)
                .on_press(Message::Settings(SettingsMessage::OpenEditor)),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .wrap()
        .into(),
        OpenError::Other(error) => error_notice("Could not open path", error),
    }
}

fn git_section(git: Option<&GitState>) -> Element<'_, Message> {
    let Some(git) = git else {
        return section("Git", empty("No Git information available.", BODY));
    };

    let checkout = match git.checkout {
        CheckoutKind::Repository => "Repository",
        CheckoutKind::Worktree => "Linked worktree",
        CheckoutKind::Submodule => "Submodule",
        CheckoutKind::Gitfile => "Git directory stored elsewhere",
    };
    let status = git.status.as_ref().map_or_else(
        || status_line(Icon::Error, "Git status unavailable.", BODY),
        git_status,
    );
    let errors = column(git.errors.iter().map(|error| {
        container(
            column![
                badge(Icon::Error, "Git error", Tone::Danger),
                mono(display_error(error)),
            ]
            .spacing(4),
        )
        .padding([4, 0])
        .into()
    }))
    .spacing(4);

    section(
        "Git",
        column![field("Checkout", checkout), status, errors]
            .spacing(8)
            .into(),
    )
}

fn git_status(status: &Status) -> Element<'_, Message> {
    let branch = status.branch.as_deref().unwrap_or("Detached HEAD");
    let upstream = match status.upstream.as_deref() {
        Some(upstream) if status.upstream_gone() => format!("{upstream} (upstream gone)"),
        Some(upstream) => upstream.to_owned(),
        None => String::from("None"),
    };
    let changes = &status.changes;
    column![
        field("Branch", branch),
        field("Upstream", upstream),
        row![
            count(Icon::Stage, "Staged", changes.staged, Tone::Neutral),
            count(Icon::Unstage, "Unstaged", changes.unstaged, Tone::Neutral),
            count(Icon::File, "Untracked", changes.untracked, Tone::Neutral),
            count(
                Icon::Conflict,
                "Conflicts",
                changes.conflicted,
                Tone::Danger
            ),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(8)
    .into()
}

fn remotes<'a>(git: &'a GitState, config: &Config) -> Element<'a, Message> {
    let body = if !git.remotes_known {
        status_line(Icon::Error, "Remote information unavailable.", BODY)
    } else if git.remotes.is_empty() {
        empty("No remotes configured.", BODY)
    } else {
        column(git.remotes.iter().map(|remote| {
            let distinct_push = !remote.push_urls.is_empty();
            let fetch = remote_route(
                distinct_push.then_some("Fetch"),
                &remote.url,
                config.ownership(&remote.location),
            );
            let push = remote
                .push_urls
                .iter()
                .zip(&remote.push_locations)
                .map(|(url, location)| remote_route(Some("Push"), url, config.ownership(location)));
            column(
                std::iter::once(heading(remote.name.as_str(), BODY).into())
                    .chain(std::iter::once(fetch))
                    .chain(push)
                    .chain(std::iter::once(
                        row(remote.location.web_urls(&remote.url).into_iter().map(
                            |(label, url)| {
                                action(Icon::References, label)
                                    .on_press(Message::Workspace(
                                        crate::app::workspace::Event::Visit(url),
                                    ))
                                    .into()
                            },
                        ))
                        .spacing(4)
                        .wrap()
                        .into(),
                    )),
            )
            .spacing(4)
            .into()
        }))
        .spacing(8)
        .into()
    };

    section("Remotes", body)
}

fn remote_route(
    label: Option<&'static str>,
    url: &str,
    ownership: Ownership,
) -> Element<'static, Message> {
    let (icon, ownership, tone) = match ownership {
        Ownership::Local => (Icon::Local, "Local", Tone::Neutral),
        Ownership::Personal => (Icon::Personal, "Personal", Tone::Accent),
        Ownership::Work => (Icon::Work, "Work", Tone::Warning),
    };
    row(label
        .map(|label| caption(label, SMALL).into())
        .into_iter()
        .chain([
            badge(icon, ownership, tone),
            inline_path(remote_address(url), tooltip::Position::Bottom),
        ]))
    .align_y(Vertical::Center)
    .spacing(8)
    .width(Fill)
    .into()
}

fn open_actions(path: &Path, activity: &ProjectActivity) -> Element<'static, Message> {
    let ready = activity.can_open();
    row![
        action_button(
            path,
            Icon::Editor,
            "Open in editor",
            ready.then_some(ProjectMessage::Open(OpenAction::Editor))
        ),
        action_button(
            path,
            Icon::Terminal,
            "Terminal",
            ready.then_some(ProjectMessage::Open(OpenAction::Terminal))
        ),
        action_button(
            path,
            Icon::FolderOpen,
            "Open folder",
            ready.then_some(ProjectMessage::Open(OpenAction::Folder))
        ),
    ]
    .spacing(4)
    .wrap()
    .into()
}

fn action_button(
    path: &Path,
    icon: Icon,
    label: impl iced::widget::text::IntoFragment<'static>,
    message: Option<ProjectMessage>,
) -> button::Button<'static, Message> {
    action(icon, label)
        .on_press_maybe(message.map(|message| Message::Project(path.to_owned(), message)))
}

fn incoming_references<'a>(path: &Path, activity: &'a ProjectActivity) -> Element<'a, Message> {
    let button = action_button(
        path,
        Icon::Search,
        if activity.finding_references {
            "Searching…"
        } else {
            "Find references"
        },
        (!activity.finding_references).then_some(ProjectMessage::FindReferences),
    );
    let report = activity.references.as_ref().map(|result| match result {
        Ok(report) => reference_results(report),
        Err(error) => error_notice("Reference search failed", error.as_str()),
    });
    section("Referenced by", column![activity.references.is_none().then(||caption("Search projects and configured reference folders for links to this project. The scan does not edit files.", BODY)),button, report].spacing(8).into())
}

pub(super) fn reference_results(report: &Report) -> Element<'_, Message> {
    let mut files = Column::new().spacing(8).width(Fill);
    for matches in report
        .references
        .chunk_by(|left, right| left.file == right.file)
    {
        files = files.push(
            column![
                inline_path(
                    matches[0].file.display().to_string(),
                    tooltip::Position::Bottom
                ),
                column(matches.iter().map(|reference| {
                    row![
                        mono(format!("{}:{}", reference.line, reference.column)),
                        (reference.kind == Kind::History).then(|| badge(
                            Icon::Journal,
                            "History",
                            Tone::Neutral
                        )),
                        (reference.form == Form::RootRelative).then(|| badge(
                            Icon::Conflict,
                            "Possible",
                            Tone::Warning
                        )),
                        mono(reference.excerpt.as_str()),
                    ]
                    .spacing(8)
                    .wrap()
                    .into()
                }))
                .spacing(4)
            ]
            .spacing(4),
        );
    }
    let summary = format!(
        "{} references · {} files scanned",
        report.references.len(),
        report.files_scanned
    );
    let details = [
        ("Unreadable paths", report.unreadable.as_slice()),
        ("Skipped large files", report.skipped_large.as_slice()),
    ];
    let scan_issues = column(
        details
            .into_iter()
            .filter(|(_, paths)| !paths.is_empty())
            .map(|(label, paths)| {
                column![
                    heading(format!("{label} ({})", paths.len()), SMALL),
                    column(paths.iter().map(|path| inline_path(
                        path.display().to_string(),
                        tooltip::Position::Bottom
                    )))
                    .spacing(4),
                ]
                .spacing(4)
                .into()
            }),
    )
    .spacing(8);
    column![
        caption(summary, SMALL),
        report
            .references
            .is_empty()
            .then(|| empty("No references found.", SMALL)),
        scan_issues,
        files
    ]
    .spacing(8)
    .into()
}

fn count(icon: Icon, label: &'static str, count: u32, tone: Tone) -> Element<'static, Message> {
    badge(
        icon,
        format!("{label} {count}"),
        if count > 0 { tone } else { Tone::Neutral },
    )
}

fn section<'a>(label: &'static str, content: Element<'a, Message>) -> Element<'a, Message> {
    column![separator(), heading(label, SECTION), content]
        .spacing(8)
        .width(Fill)
        .into()
}

fn field<'a>(label: &'static str, value: impl Into<String>) -> Element<'a, Message> {
    row![
        caption(label, SMALL).width(104),
        inline_path(value, tooltip::Position::Bottom),
    ]
    .align_y(Vertical::Center)
    .spacing(8)
    .width(Fill)
    .into()
}

fn marker_label(marker: &Marker) -> &'static str {
    match marker {
        Marker::Git => "Git",
        Marker::ProjectFile => PROJECT_FILE,
        Marker::Agent(agent) => agent.name(),
        Marker::Build(file) => file,
    }
}
