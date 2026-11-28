use std::path::Path;
use std::sync::Arc;

use forgebraid_core::Project;
use forgebraid_core::agents::Agent;
use forgebraid_core::hub::Attribution;
use forgebraid_core::hub::instructions::{Relation, Scope, Via};
use forgebraid_core::hub::launch::LaunchPlan;
use forgebraid_core::hub::memory::{Location, MemoryReport, Problem};
use iced::widget::{button, checkbox, column, row, tooltip};
use iced::{Element, Fill};

use crate::agent_hub::{HubReport, OpenRequest};
use crate::app::{Message, ProjectMessage};
use crate::project_actions::{ProjectActivity, display_error};

use super::{action_button, section};
use crate::views::design::*;

pub(super) fn panel<'a>(
    project: &'a Project,
    activity: &'a ProjectActivity,
) -> Element<'a, Message> {
    let path = &project.path;
    let hub = &activity.hub;
    let enabled = !activity.opening && activity.pending_open.is_none() && !hub.loading;
    let load = action_button(
        path,
        if hub.loading {
            Icon::Pending
        } else if hub.report.is_some() {
            Icon::Refresh
        } else {
            Icon::Agent
        },
        if hub.loading {
            "Loading agent hub…"
        } else if hub.report.is_some() {
            "Refresh agent hub"
        } else {
            "Load agent hub"
        },
        (!hub.loading && activity.pending_open.is_none()).then_some(ProjectMessage::LoadHub),
    );
    let confirmation = activity.pending_open.as_ref().map(|(id, request, _)| {
        column![
            notice("Work project", request.description()),
            row![
                action_button(
                    path,
                    Icon::Confirm,
                    "Confirm",
                    Some(ProjectMessage::ConfirmOpen(*id))
                )
                .style(primary),
                action_button(
                    path,
                    Icon::Close,
                    "Cancel",
                    Some(ProjectMessage::CancelOpen)
                ),
            ]
            .spacing(8),
        ]
        .spacing(8)
    });
    let body = hub.report.as_ref().map(|result| match result {
        Ok(report) => {
            let target = path.clone();
            let sessions_toggle = checkbox(hub.show_non_interactive)
                .label("Show non-interactive sessions")
                .on_toggle(move |enabled| {
                    Message::Project(target.clone(), ProjectMessage::ShowNonInteractive(enabled))
                });
            let agents =
                column(Agent::ALL.into_iter().map(|agent| {
                    agent_panel(path, agent, report, enabled, hub.show_non_interactive)
                }))
                .spacing(12);
            column![
                sessions_toggle,
                (!report.sessions.ambiguous_with.is_empty()).then(|| notice(
                    "Ambiguous Claude Code session locations",
                    report
                        .sessions
                        .ambiguous_with
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n"),
                )),
                agents,
                drift(path, report, hub.expanded_drift),
                memory(path, &report.memory, enabled),
            ]
            .spacing(12)
            .into()
        }
        Err(error) => error_notice("Could not load agent hub", error),
    });
    section(
        "Agent hub",
        column![load.style(primary), confirmation, body]
            .spacing(8)
            .into(),
    )
}

fn agent_panel<'a>(
    path: &Path,
    agent: Agent,
    report: &'a HubReport,
    enabled: bool,
    include_non_interactive: bool,
) -> Element<'a, Message> {
    let status = report
        .instructions
        .agents
        .iter()
        .find(|status| status.agent == agent);
    let files = report
        .instructions
        .files
        .iter()
        .filter(|file| file.agents.contains(&agent));
    let contained = path.to_owned();
    let files =
        column(files.map(|file| {
            let scope = match file.scope {
                Scope::Project => "Project",
                Scope::Ancestor => "Ancestor",
                Scope::Global => "Global",
            };
            let imports = column(file.imports.iter().filter(|import| !import.exists).map(
                |import| {
                    notice(
                        "Missing import",
                        format!("{} → {}", import.raw, import.target.display()),
                    )
                },
            ))
            .spacing(4);
            column![
                row![
                    badge(Icon::File, scope, Tone::Neutral),
                    inline_path(
                        file.path
                            .strip_prefix(&contained)
                            .unwrap_or(&file.path)
                            .display()
                            .to_string(),
                        tooltip::Position::Bottom,
                    ),
                    edit_button(&contained, &file.path, enabled),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .width(Fill),
                imports,
            ]
            .spacing(4)
            .into()
        }))
        .spacing(4);
    let sessions: Vec<_> = report
        .sessions
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, session)| {
            session.agent == agent && (include_non_interactive || session.interactive)
        })
        .collect();
    let standalone_live = report.sessions.live.iter().filter(|process| {
        process.agent == agent
            && !report.sessions.sessions.iter().any(|session| {
                session.agent == agent
                    && (session
                        .live
                        .as_ref()
                        .is_some_and(|live| live.pid == process.pid)
                        || process.session_id.as_deref() == Some(session.id.as_str()))
            })
    });
    let standalone = column(standalone_live.map(|process| {
        column![
            heading(
                format!(
                    "PID {} · {}",
                    process.pid,
                    live_status(process.status.as_deref(), process.attached)
                ),
                13
            ),
            process
                .cwd
                .as_ref()
                .map(|cwd| inline_path(cwd.display().to_string(), tooltip::Position::Bottom)),
        ]
        .spacing(4)
        .into()
    }))
    .spacing(4);
    let session_rows = column(sessions.iter().map(|&(index, session)| {
        let title = session
            .title
            .as_deref()
            .filter(|title| !title.is_empty())
            .or(session.first_prompt.as_deref())
            .unwrap_or(&session.id);
        let status = match &session.live {
            Some(live) => live_status(live.status.as_deref(), live.attached),
            None if session.live_unverified => "Live status unverified".into(),
            None => "Past session".into(),
        };
        let details = [
            session
                .updated
                .as_deref()
                .or(session.started.as_deref())
                .unwrap_or("Time unknown"),
            if session.interactive {
                "Interactive"
            } else {
                "Non-interactive"
            },
            match session.attribution {
                Attribution::Exact => "",
                Attribution::Subdir => "Subfolder",
                Attribution::SlugOnly => "Matched by project slug",
                Attribution::Shared => "Shared agent history",
            },
        ]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        row![
            column![
                row![
                    heading(display_error(title), BODY).width(Fill),
                    badge(
                        if session.live.is_some() {
                            Icon::Terminal
                        } else {
                            Icon::Journal
                        },
                        status,
                        if session.live.is_some() {
                            Tone::Success
                        } else {
                            Tone::Neutral
                        }
                    ),
                ]
                .spacing(8)
                .align_y(iced::Center),
                caption(display_error(details), SMALL),
                session
                    .cwd
                    .as_ref()
                    .filter(|cwd| cwd.as_path() != path)
                    .map(|cwd| inline_path(cwd.display().to_string(), tooltip::Position::Bottom)),
            ]
            .spacing(4)
            .width(Fill),
            launch_button(
                path,
                Icon::Resume,
                "Resume",
                report.resume_plan(index),
                enabled
            ),
        ]
        .spacing(8)
        .width(Fill)
        .into()
    }))
    .spacing(8);
    let session_content: Element<'_, Message> = if sessions.len() > 6 {
        scroll_area(session_rows).height(250).width(Fill).into()
    } else {
        session_rows.into()
    };
    column![
        row![
            heading(agent.name(), SECTION).width(Fill),
            launch_button(
                path,
                Icon::Terminal,
                "New session",
                report
                    .new_sessions
                    .get(&agent)
                    .map(|plan| plan.as_ref().map_err(String::as_str)),
                enabled
            ),
        ]
        .spacing(8)
        .align_y(iced::Center),
        status.and_then(|status| status
            .trust_level
            .as_deref()
            .map(|level| caption(format!("Trust: {level}"), SMALL))
            .or_else(|| status.trusted.map(|trusted| caption(
                if trusted { "Trusted" } else { "Trust required" },
                SMALL
            )))),
        if status.is_some_and(|status| status.configured) {
            badge(Icon::Verify, "Configured", Tone::Success)
        } else {
            empty("No configuration detected", SMALL)
        },
        heading("Instruction files", SMALL),
        (!report
            .instructions
            .files
            .iter()
            .any(|file| file.agents.contains(&agent)))
        .then(|| empty("No instruction files found.", SMALL)),
        files,
        heading("Sessions", SMALL),
        sessions
            .is_empty()
            .then(|| empty("No matching sessions.", SMALL)),
        standalone,
        session_content,
    ]
    .spacing(8)
    .into()
}

fn live_status(status: Option<&str>, attached: Option<bool>) -> String {
    let attachment = match attached {
        Some(true) => "Attached",
        Some(false) => "Detached",
        None => "Live",
    };
    status.filter(|status| !status.is_empty()).map_or_else(
        || attachment.into(),
        |status| format!("{attachment} · {status}"),
    )
}

fn launch_button(
    path: &Path,
    icon: Icon,
    label: &'static str,
    plan: Option<Result<&Arc<LaunchPlan>, &str>>,
    enabled: bool,
) -> Element<'static, Message> {
    let request = plan
        .and_then(Result::ok)
        .filter(|_| enabled)
        .map(|plan| ProjectMessage::HubOpen(OpenRequest::Launch(Arc::clone(plan))));
    let button = action_button(path, icon, label, request);
    let preview = match plan {
        Some(Ok(plan)) => display_error(
            plan.argv
                .iter()
                .map(|arg| format!("{arg:?}"))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        Some(Err(error)) => display_error(error),
        None => "No launch plan available.".into(),
    };
    with_hint(button, mono_text(preview), tooltip::Position::Bottom)
}

fn edit_button(path: &Path, file: &Path, enabled: bool) -> button::Button<'static, Message> {
    action_button(
        path,
        Icon::Editor,
        "Open in editor",
        enabled.then(|| ProjectMessage::HubOpen(OpenRequest::EditFile(file.to_owned()))),
    )
}

fn drift<'a>(path: &Path, report: &'a HubReport, expanded: Option<usize>) -> Element<'a, Message> {
    if report.instructions.drift.is_empty() {
        return empty("No instruction pairs to compare.", SMALL);
    }
    let rows = column(
        report
            .instructions
            .drift
            .iter()
            .enumerate()
            .map(|(index, drift)| {
                let name = |file: &Path| {
                    file.strip_prefix(path)
                        .unwrap_or(file)
                        .display()
                        .to_string()
                };
                let (icon, label, tone, diff) = match &drift.relation {
                    Relation::Same { via } => (
                        Icon::Verify,
                        match via {
                            Via::Symlink => "Same via symlink",
                            Via::Import => "Same via import",
                            Via::Identical => "Identical",
                        },
                        Tone::Neutral,
                        None,
                    ),
                    Relation::Differ { diff } => {
                        (Icon::Diff, "Differs", Tone::Warning, diff.as_deref())
                    }
                    Relation::Unreadable { .. } => (Icon::Error, "Unreadable", Tone::Danger, None),
                };
                column![
                    row![
                        inline_path(
                            format!("{} ↔ {}", name(&drift.left), name(&drift.right)),
                            tooltip::Position::Bottom
                        ),
                        badge(icon, label, tone),
                        matches!(&drift.relation, Relation::Differ { .. }).then(|| action_button(
                            path,
                            Icon::Diff,
                            if expanded == Some(index) {
                                "Hide diff"
                            } else {
                                "Show diff"
                            },
                            Some(ProjectMessage::ToggleDrift(index))
                        )),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .width(Fill),
                    (expanded == Some(index)).then(|| -> Element<'_, Message> {
                        diff.map_or_else(
                            || {
                                status_line(
                                    Icon::Error,
                                    "A diff is unavailable for these files.",
                                    SMALL,
                                )
                            },
                            |diff| super::git_actions::diff_content(diff, 192),
                        )
                    }),
                ]
                .spacing(4)
                .into()
            }),
    )
    .spacing(8);
    column![heading("Instruction drift", SECTION), rows]
        .spacing(8)
        .into()
}

fn memory<'a>(path: &Path, report: &'a MemoryReport, enabled: bool) -> Element<'a, Message> {
    let location = match &report.location {
        Location::Default => None,
        Location::Unknown { reason } => Some(notice("Memory location may be overridden", reason)),
    };
    let problems = column(report.problems.iter().map(|problem| {
        notice(
            "Memory lint",
            match problem {
                Problem::NoIndex => "MEMORY.md is missing or unreadable.".into(),
                Problem::MissingIndexTarget { line, file } => {
                    format!("Line {line} points to missing {file}.")
                }
                Problem::NotInIndex { file } => format!("{file} is missing from MEMORY.md."),
                Problem::DuplicateName { name, files } => {
                    format!("{name} is used by {}.", files.join(", "))
                }
                Problem::NoFrontmatter { file } => format!("{file} has no frontmatter."),
                Problem::BrokenLink { file, line, target } => {
                    format!("{file}:{line} links to missing {target}.")
                }
                Problem::PossiblyStalePath { file, line, path } => {
                    format!("{file}:{line} references a possibly stale path: {path}.")
                }
            },
        )
    }))
    .spacing(4);
    let files = column(report.files.iter().map(|file| {
        row![
            column![
                inline_path(
                    file.path
                        .strip_prefix(&report.dir)
                        .unwrap_or(&file.path)
                        .display()
                        .to_string(),
                    tooltip::Position::Bottom,
                ),
                file.name.as_ref().map(|name| heading(name.as_str(), SMALL)),
                file.description
                    .as_ref()
                    .map(|description| caption(description.as_str(), SMALL)),
                file.modified
                    .as_ref()
                    .map(|modified| caption(modified.as_str(), SMALL)),
            ]
            .width(Fill)
            .spacing(4),
            edit_button(path, &file.path, enabled),
        ]
        .spacing(8)
        .width(Fill)
        .into()
    }))
    .spacing(8);
    let index = column(report.index.iter().map(|entry| {
        caption(
            format!(
                "{} · {}{}",
                entry.title,
                entry.file,
                entry
                    .hook
                    .as_ref()
                    .map_or_else(String::new, |hook| format!(" · {hook}"))
            ),
            12,
        )
        .into()
    }))
    .spacing(4);
    column![
        heading("Claude Code memory", SECTION),
        location,
        if report.exists {
            inline_path(report.dir.display().to_string(), tooltip::Position::Bottom)
        } else {
            empty("No memory folder found.", SMALL)
        },
        (report.exists
            && !report
                .problems
                .iter()
                .any(|issue| matches!(issue, Problem::NoIndex)))
        .then(|| {
            row![
                heading("MEMORY.md", SMALL),
                edit_button(path, &report.dir.join("MEMORY.md"), enabled)
            ]
            .spacing(8)
            .align_y(iced::Center)
        }),
        index,
        problems,
        files,
    ]
    .spacing(8)
    .into()
}
