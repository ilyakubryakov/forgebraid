mod git_actions;
mod hub;

use std::path::Path;

use forgebraid_core::discovery::{Marker, PROJECT_FILE};
use forgebraid_core::git::{CheckoutKind, GitState, Status};
use forgebraid_core::references::{Form, Kind, Report};
use forgebraid_core::remote::Ownership;
use forgebraid_core::{Config, Project};
use iced::alignment::Vertical;
use iced::widget::{Column, button, column, container, row, rule, scrollable, tooltip};
use iced::{Element, Fill};

use crate::app::{DETAILS_SCROLL, Message, ProjectMessage, ProjectTab, SettingsMessage};
use crate::catalogue::{ProjectKind, group_label, name, remote_address};
use crate::management::Message as Manage;
use crate::project_actions::{OpenAction, OpenError, ProjectActivity, display_error};

use super::design::*;

pub(super) fn card<'a>(
    project: &'a Project,
    config: &'a Config,
    group: Option<&Path>,
    activity: &'a ProjectActivity,
    tab: ProjectTab,
    self_source: bool,
) -> Element<'a, Message> {
    let kind = ProjectKind::of(project);
    let status = project.git.as_ref().and_then(|git| git.status.as_ref());
    let header = column![
        heading(name(project), TITLE),
        inline_path(
            project.path.display().to_string(),
            tooltip::Position::Bottom
        ),
        row![
            status.map(|state| mono(state.branch.as_deref().unwrap_or("Detached HEAD"))),
            badge(
                kind.to_string(),
                if kind == ProjectKind::Work {
                    Tone::Warning
                } else {
                    Tone::Neutral
                }
            ),
            status
                .filter(|state| !state.changes.is_clean())
                .map(|_| badge("Dirty", Tone::Warning)),
            status
                .and_then(|state| state.ahead)
                .filter(|&count| count > 0)
                .map(|count| badge(format!("↑{count}"), Tone::Accent)),
            status
                .and_then(|state| state.behind)
                .filter(|&count| count > 0)
                .map(|count| badge(format!("↓{count}"), Tone::Accent)),
            status
                .filter(|state| state.upstream_gone())
                .map(|_| badge("Upstream gone", Tone::Warning)),
            row(project
                .agents
                .iter()
                .map(|setup| badge(setup.agent.name(), Tone::Neutral)))
            .spacing(4)
            .wrap(),
        ]
        .align_y(Vertical::Center)
        .spacing(8)
        .wrap(),
    ]
    .spacing(4);
    let tabs = row(ProjectTab::ALL.into_iter().map(|item| {
        let active = item == tab;
        column![
            action(item.label())
                .padding([8, 12])
                .width(88)
                .style(move |theme, status| selectable(theme, status, active))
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
        .width(88)
        .into()
    }))
    .spacing(4);
    let body: Element<'a, Message> = match tab {
        ProjectTab::Overview => column![
            row![
                open_actions(&project.path, activity),
                action("Move project…")
                    .on_press(Message::Manage(Manage::Move(project.path.clone()))),
                self_source
                    .then(|| action("ForgeBraid builds").on_press(Message::Manage(Manage::Builds))),
            ]
            .spacing(4)
            .wrap(),
            activity.opening.then(|| caption("Opening…", SMALL)),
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
        .spacing(16)
        .into(),
        ProjectTab::Git => column![
            project
                .git
                .as_ref()
                .map(|git| git_actions::panel(&project.path, git, activity)),
            git_section(project.git.as_ref()),
        ]
        .spacing(16)
        .into(),
        ProjectTab::Agents => column![hub::panel(project, activity), agents(project),]
            .spacing(16)
            .into(),
        ProjectTab::References => incoming_references(&project.path, activity),
    };
    column![
        container(header).padding([12, 16]).width(Fill),
        container(tabs).padding([0, 12]).width(Fill),
        separator(),
        scrollable(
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
            caption("Choose an editor to open this path.", BODY),
            action("Open Settings")
                .style(primary)
                .on_press(Message::Settings(SettingsMessage::OpenEditor)),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .wrap()
        .into(),
        OpenError::Other(error) => notice("Could not open path", error),
    }
}

fn git_section(git: Option<&GitState>) -> Element<'_, Message> {
    let Some(git) = git else {
        return section("Git", caption("No Git information available.", BODY).into());
    };

    let checkout = match git.checkout {
        CheckoutKind::Repository => "Repository",
        CheckoutKind::Worktree => "Linked worktree",
        CheckoutKind::Submodule => "Submodule",
        CheckoutKind::Gitfile => "Git directory stored elsewhere",
    };
    let status = git.status.as_ref().map_or_else(
        || caption("Git status unavailable.", BODY).into(),
        git_status,
    );
    let errors = column(git.errors.iter().map(|error| {
        container(column![badge("Git error", Tone::Danger), mono(display_error(error)),].spacing(4))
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
            count("Staged", changes.staged),
            count("Unstaged", changes.unstaged),
            count("Untracked", changes.untracked),
            count("Conflicts", changes.conflicted),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(8)
    .into()
}

fn remotes<'a>(git: &'a GitState, config: &Config) -> Element<'a, Message> {
    let body = if !git.remotes_known {
        caption("Remote information unavailable.", BODY).into()
    } else if git.remotes.is_empty() {
        caption("No remotes configured.", BODY).into()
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
                    .chain(push),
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
    let (ownership, tone) = match ownership {
        Ownership::Local => ("Local", Tone::Neutral),
        Ownership::Personal => ("Personal", Tone::Accent),
        Ownership::Work => ("Work", Tone::Warning),
    };
    row(label
        .map(|label| caption(label, SMALL).into())
        .into_iter()
        .chain([badge(ownership, tone), mono(remote_address(url)).into()]))
    .align_y(Vertical::Center)
    .spacing(8)
    .wrap()
    .into()
}

fn agents(project: &Project) -> Element<'_, Message> {
    let body = if project.agents.is_empty() {
        caption("No agent setup detected.", BODY).into()
    } else {
        column(project.agents.iter().map(|setup| {
            column![
                heading(setup.agent.name(), BODY),
                column(
                    setup
                        .files
                        .iter()
                        .map(|path| mono(path.display().to_string()).into())
                )
                .spacing(4),
            ]
            .spacing(4)
            .into()
        }))
        .spacing(8)
        .into()
    };

    section("Coding agents", body)
}

fn open_actions(path: &Path, activity: &ProjectActivity) -> Element<'static, Message> {
    let ready = !activity.opening && activity.pending_open.is_none();
    row![
        action_button(
            path,
            "Open in editor",
            ready.then_some(ProjectMessage::Open(OpenAction::Editor))
        )
        .style(primary),
        action_button(
            path,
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
    label: &'static str,
    message: Option<ProjectMessage>,
) -> button::Button<'static, Message> {
    action(label).on_press_maybe(message.map(|message| Message::Project(path.to_owned(), message)))
}

fn incoming_references<'a>(path: &Path, activity: &'a ProjectActivity) -> Element<'a, Message> {
    let button = action_button(
        path,
        if activity.finding_references {
            "Searching…"
        } else {
            "Find references"
        },
        (!activity.finding_references).then_some(ProjectMessage::FindReferences),
    );
    let report = activity.references.as_ref().map(|result| match result {
        Ok(report) => reference_results(report),
        Err(error) => super::notice("Reference search failed", error.as_str()),
    });
    section("Referenced by", column![button, report].spacing(8).into())
}

fn reference_results(report: &Report) -> Element<'_, Message> {
    let mut files = Column::new().spacing(8).width(Fill);
    for matches in report
        .references
        .chunk_by(|left, right| left.file == right.file)
    {
        files = files.push(
            column![
                heading(matches[0].file.display().to_string(), SMALL),
                column(matches.iter().map(|reference| {
                    row![
                        mono(format!("{}:{}", reference.line, reference.column)),
                        (reference.kind == Kind::History).then(|| badge("History", Tone::Neutral)),
                        (reference.form == Form::RootRelative)
                            .then(|| badge("Possible", Tone::Warning)),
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
                    column(
                        paths
                            .iter()
                            .map(|path| mono(path.display().to_string()).into())
                    )
                    .spacing(4),
                ]
                .spacing(4)
                .into()
            }),
    )
    .spacing(8);
    column![caption(summary, SMALL), scan_issues, files]
        .spacing(8)
        .into()
}

fn count(label: &'static str, count: u32) -> Element<'static, Message> {
    badge(
        format!("{label} {count}"),
        if count > 0 && label == "Conflicts" {
            Tone::Danger
        } else {
            Tone::Neutral
        },
    )
}

fn section<'a>(label: &'static str, content: Element<'a, Message>) -> Element<'a, Message> {
    column![separator(), heading(label, SECTION), content]
        .spacing(8)
        .width(Fill)
        .into()
}

fn field<'a>(
    label: &'static str,
    value: impl iced::widget::text::IntoFragment<'a>,
) -> Element<'a, Message> {
    row![caption(label, SMALL).width(104), mono(value).width(Fill)]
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
