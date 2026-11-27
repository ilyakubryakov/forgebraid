mod git_actions;
mod hub;

use std::path::Path;

use forgebraid_core::discovery::{Marker, PROJECT_FILE};
use forgebraid_core::git::{CheckoutKind, GitState, Status};
use forgebraid_core::references::{Form, Kind, Report};
use forgebraid_core::remote::Ownership;
use forgebraid_core::{Config, Project};
use iced::alignment::Vertical;
use iced::widget::text::Wrapping;
use iced::widget::{Column, button, column, container, row, text, tooltip};
use iced::{Element, Fill, Font, border};

use crate::app::{Message, ProjectMessage};
use crate::catalogue::{ProjectKind, group_label, name, remote_address};
use crate::management::Message as Manage;
use crate::project_actions::{OpenAction, ProjectActivity, display_error};

use super::{Tone, badge, caption, heading};

pub(super) fn card<'a>(
    project: &'a Project,
    config: &'a Config,
    group: Option<&Path>,
    activity: &'a ProjectActivity,
    has_editor: bool,
    self_source: bool,
) -> Element<'a, Message> {
    let kind = ProjectKind::of(project);
    let header = column![
        row![
            heading(name(project), 30),
            badge(
                kind.to_string(),
                if kind == ProjectKind::Work {
                    Tone::Warning
                } else {
                    Tone::Neutral
                }
            ),
        ]
        .align_y(Vertical::Center)
        .spacing(10)
        .wrap(),
        mono(project.path.display().to_string()),
    ]
    .spacing(6);

    let overview = section(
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
        .spacing(6)
        .into(),
    );

    container(
        column![
            header,
            row![
                open_actions(&project.path, has_editor, activity),
                button("Move project…")
                    .style(button::secondary)
                    .on_press(Message::Manage(Manage::Move(project.path.clone()))),
                self_source.then(|| button("ForgeBraid builds")
                    .style(button::secondary)
                    .on_press(Message::Manage(Manage::Builds))),
            ]
            .spacing(6)
            .wrap(),
            activity.opening.then(|| caption("Opening…", 13)),
            activity
                .open_error
                .as_deref()
                .map(|error| super::notice("Open failed", error)),
            overview,
            git_section(project.git.as_ref()),
            project
                .git
                .as_ref()
                .map(|git| git_actions::panel(&project.path, git, activity)),
            project.git.as_ref().map(|git| remotes(git, config)),
            incoming_references(&project.path, activity),
            agents(project),
            hub::panel(project, activity, has_editor),
        ]
        .spacing(14)
        .width(Fill),
    )
    .padding(22)
    .width(Fill)
    .into()
}

fn git_section(git: Option<&GitState>) -> Element<'_, Message> {
    let Some(git) = git else {
        return section("Git", caption("No Git information available.", 14).into());
    };

    let checkout = match git.checkout {
        CheckoutKind::Repository => "Repository",
        CheckoutKind::Worktree => "Linked worktree",
        CheckoutKind::Submodule => "Submodule",
        CheckoutKind::Gitfile => "Git directory stored elsewhere",
    };
    let status = git
        .status
        .as_ref()
        .map_or_else(|| caption("Git status unavailable.", 14).into(), git_status);
    let errors = column(git.errors.iter().map(|error| {
        container(column![badge("Git error", Tone::Danger), mono(display_error(error)),].spacing(5))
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
    let ahead = status
        .ahead
        .map_or_else(|| String::from("-"), |count| count.to_string());
    let behind = status
        .behind
        .map_or_else(|| String::from("-"), |count| count.to_string());
    let changes = &status.changes;
    column![
        field("Branch", branch),
        field("Upstream", upstream),
        field("Ahead / behind", format!("{ahead} / {behind}")),
        row![
            count("Staged", changes.staged),
            count("Unstaged", changes.unstaged),
            count("Untracked", changes.untracked),
            count("Conflicts", changes.conflicted),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(6)
    .into()
}

fn remotes<'a>(git: &'a GitState, config: &Config) -> Element<'a, Message> {
    let body = if !git.remotes_known {
        caption("Remote information unavailable.", 14).into()
    } else if git.remotes.is_empty() {
        caption("No remotes configured.", 14).into()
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
                std::iter::once(heading(remote.name.as_str(), 14).into())
                    .chain(std::iter::once(fetch))
                    .chain(push),
            )
            .spacing(4)
            .into()
        }))
        .spacing(10)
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
        .map(|label| caption(label, 12).into())
        .into_iter()
        .chain([badge(ownership, tone), mono(remote_address(url)).into()]))
    .align_y(Vertical::Center)
    .spacing(8)
    .wrap()
    .into()
}

fn agents(project: &Project) -> Element<'_, Message> {
    let body = if project.agents.is_empty() {
        caption("No agent setup detected.", 14).into()
    } else {
        column(project.agents.iter().map(|setup| {
            column![
                heading(setup.agent.name(), 14),
                column(
                    setup
                        .files
                        .iter()
                        .map(|path| mono(path.display().to_string()).into())
                )
                .spacing(2),
            ]
            .spacing(4)
            .into()
        }))
        .spacing(10)
        .into()
    };

    section("Coding agents", body)
}

fn open_actions(
    path: &Path,
    has_editor: bool,
    activity: &ProjectActivity,
) -> Element<'static, Message> {
    let ready = !activity.opening && activity.pending_open.is_none();
    let editor = if has_editor {
        action_button(
            path,
            "Open in editor",
            ready.then_some(ProjectMessage::Open(OpenAction::Editor)),
        )
        .into()
    } else {
        disabled_action(
            "Open in editor",
            "Set VISUAL or EDITOR to choose an editor.",
        )
    };
    row![
        action_button(
            path,
            "Open folder",
            ready.then_some(ProjectMessage::Open(OpenAction::Folder))
        ),
        editor,
    ]
    .spacing(6)
    .wrap()
    .into()
}

fn action_button(
    path: &Path,
    label: &'static str,
    message: Option<ProjectMessage>,
) -> button::Button<'static, Message> {
    button(text(label).size(13))
        .padding([5, 9])
        .style(button::secondary)
        .on_press_maybe(message.map(|message| Message::Project(path.to_owned(), message)))
}

fn disabled_action(label: &'static str, reason: &'static str) -> Element<'static, Message> {
    tooltip(
        button(text(label).size(13))
            .padding([5, 9])
            .style(button::secondary),
        text(reason).size(12),
        tooltip::Position::Bottom,
    )
    .style(container::rounded_box)
    .into()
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
    let mut files = Column::new().spacing(10).width(Fill);
    for matches in report
        .references
        .chunk_by(|left, right| left.file == right.file)
    {
        files = files.push(
            column![
                heading(matches[0].file.display().to_string(), 13),
                column(matches.iter().map(|reference| {
                    row![
                        mono(format!("{}:{}", reference.line, reference.column)),
                        (reference.kind == Kind::History).then(|| badge("History", Tone::Neutral)),
                        (reference.form == Form::RootRelative)
                            .then(|| badge("Possible", Tone::Warning)),
                        mono(reference.excerpt.as_str()),
                    ]
                    .spacing(6)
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
                    heading(format!("{label} ({})", paths.len()), 13),
                    column(
                        paths
                            .iter()
                            .map(|path| mono(path.display().to_string()).into())
                    )
                    .spacing(2),
                ]
                .spacing(4)
                .into()
            }),
    )
    .spacing(6);
    column![caption(summary, 13), scan_issues, files]
        .spacing(10)
        .into()
}

fn count(label: &'static str, count: u32) -> Element<'static, Message> {
    container(column![heading(count.to_string(), 19), caption(label, 12)].spacing(2))
        .padding([5, 8])
        .width(74)
        .style(|theme: &iced::Theme| {
            let pair = theme.extended_palette().background.weaker;
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
                .border(border::rounded(6))
        })
        .into()
}

fn section<'a>(label: &'static str, content: Element<'a, Message>) -> Element<'a, Message> {
    container(column![heading(label, 17), content].spacing(9))
        .padding([12, 15])
        .width(Fill)
        .style(|theme: &iced::Theme| {
            let palette = theme.extended_palette();
            let pair = palette.background.weakest;
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
                .border(
                    border::rounded(8)
                        .width(1)
                        .color(palette.background.weak.color),
                )
        })
        .into()
}

fn field<'a>(
    label: &'static str,
    value: impl iced::widget::text::IntoFragment<'a>,
) -> Element<'a, Message> {
    row![
        caption(label, 13).width(118),
        text(value)
            .size(14)
            .wrapping(Wrapping::WordOrGlyph)
            .width(Fill),
    ]
    .spacing(6)
    .width(Fill)
    .into()
}

fn mono<'a>(value: impl iced::widget::text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(value)
        .size(12)
        .font(Font::MONOSPACE)
        .wrapping(Wrapping::WordOrGlyph)
}

fn marker_label(marker: &Marker) -> &'static str {
    match marker {
        Marker::Git => "Git",
        Marker::ProjectFile => PROJECT_FILE,
        Marker::Agent(agent) => agent.name(),
        Marker::Build(file) => file,
    }
}
