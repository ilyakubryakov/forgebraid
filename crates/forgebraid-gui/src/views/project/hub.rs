use std::path::Path;
use std::sync::Arc;

use forgebraid_core::Project;
use forgebraid_core::agents::Agent;
use forgebraid_core::hub::Attribution;
use forgebraid_core::hub::instructions::{Relation, Scope, Via};
use forgebraid_core::hub::launch::LaunchPlan;
use forgebraid_core::hub::memory::{Location, MemoryReport, Problem};
use iced::widget::{checkbox, column, container, pick_list, row, tooltip};
use iced::{Element, Fill};

use crate::agent_hub::{
    HubReport, LIVE_DETECTION_UNAVAILABLE, OpenRequest, SESSION_MAY_BE_RUNNING,
};
use crate::app::{Message, ProjectMessage};
use crate::project_actions::{ProjectActivity, display_error};

use super::{action_button, section};
use crate::views::design::*;

pub(super) fn panel<'a>(
    project: &'a Project,
    activity: &'a ProjectActivity,
    builtin: bool,
) -> Element<'a, Message> {
    let path = &project.path;
    let hub = &activity.hub;
    let enabled = activity.can_open() && !hub.loading;
    let load: Element<'_, Message> = if hub.loading {
        status_line(Icon::Pending, "Loading agent hub…", BODY)
    } else {
        action_button(
            path,
            Icon::Refresh,
            "Refresh agent hub",
            activity
                .pending_open
                .is_none()
                .then_some(ProjectMessage::LoadHub),
        )
        .into()
    };
    let body = hub.report.as_ref().map(|result| match result {
        Ok(report) => {
            let target = path.clone();
            let sessions_toggle = checkbox(hub.show_non_interactive)
                .label("Show non-interactive sessions")
                .on_toggle(move |enabled| {
                    Message::Project(target.clone(), ProjectMessage::ShowNonInteractive(enabled))
                });
            let agents = row(Agent::ALL.into_iter().map(|agent| {
                let status = report.instructions.agents.iter().find(|s| s.agent == agent);
                let live = report.live_count(agent);
                let trust = status
                    .and_then(|s| s.trusted)
                    .map(|trusted| if trusted { "Trusted" } else { "Trust required" })
                    .or_else(|| status.and_then(|s| s.trust_level.as_deref()))
                    .unwrap_or("Trust unknown");
                container(
                    column![
                        launch_button(
                            path,
                            Icon::Terminal,
                            format!("Start {}", agent.name()),
                            report
                                .new_sessions
                                .get(&agent)
                                .map(|p| p.as_ref().map_err(String::as_str)),
                            enabled,
                            outlined
                        ),
                        caption(
                            if live > 0 {
                                format!("{live} live · {trust}")
                            } else {
                                trust.to_string()
                            },
                            SMALL
                        ),
                    ]
                    .spacing(4),
                )
                .padding(8)
                .style(surface)
                .into()
            }))
            .spacing(8)
            .wrap();
            column![
                (!report.live_detection_available())
                    .then(|| caption(LIVE_DETECTION_UNAVAILABLE, BODY)),
                agents,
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
                history(path, report, enabled, hub.show_non_interactive),
                action_button(
                    path,
                    if hub.instructions_open {
                        Icon::Expanded
                    } else {
                        Icon::Collapsed
                    },
                    format!(
                        "Instructions · {} files · {} differences",
                        report.instructions.files.len(),
                        report.instructions.drift.len()
                    ),
                    Some(ProjectMessage::ToggleInstructions)
                ),
                hub.instructions_open
                    .then(|| instructions(path, report, enabled, builtin)),
                hub.instructions_open
                    .then(|| drift(path, report, hub.expanded_drift)),
                action_button(
                    path,
                    if hub.memory_open {
                        Icon::Expanded
                    } else {
                        Icon::Collapsed
                    },
                    "Memory",
                    Some(ProjectMessage::ToggleMemory)
                ),
                hub.memory_open
                    .then(|| memory(path, &report.memory, enabled, builtin)),
            ]
            .spacing(12)
            .into()
        }
        Err(error) => error_notice("Could not load agent hub", error),
    });
    section("Agent hub", column![load, body].spacing(8).into())
}

fn instructions<'a>(
    path: &Path,
    report: &'a HubReport,
    enabled: bool,
    builtin: bool,
) -> Element<'a, Message> {
    let files = report.instructions.files.iter();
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
                    caption(
                        file.agents
                            .iter()
                            .map(|agent| agent.name())
                            .collect::<Vec<_>>()
                            .join(", "),
                        SMALL
                    ),
                    inline_path(
                        file.path
                            .strip_prefix(&contained)
                            .unwrap_or(&file.path)
                            .display()
                            .to_string(),
                        tooltip::Position::Bottom,
                    ),
                    edit_button(&contained, &file.path, enabled, builtin),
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
    files.into()
}

pub(super) fn timestamp(session: &forgebraid_core::hub::Session) -> String {
    let Some(value) = session.updated.as_deref().or(session.started.as_deref()) else {
        return "Time unknown".into();
    };
    if value.ends_with('Z')
        && value.as_bytes().get(10) == Some(&b'T')
        && let Some(prefix) = value.get(..16)
    {
        format!("{} UTC", prefix.replace('T', " "))
    } else {
        value.to_string()
    }
}

fn attach(
    path: &Path,
    agent: Agent,
    pid: u32,
    started: Option<u64>,
    enabled: bool,
) -> Option<Element<'static, Message>> {
    if cfg!(windows) {
        return None;
    }
    let started = started?;
    Some(
        action_button(
            path,
            Icon::Terminal,
            "Reattach",
            enabled.then_some(ProjectMessage::HubOpen(OpenRequest::Attach {
                agent,
                pid,
                started,
            })),
        )
        .into(),
    )
}

fn history<'a>(
    path: &Path,
    report: &'a HubReport,
    enabled: bool,
    include_non_interactive: bool,
) -> Element<'a, Message> {
    let sessions: Vec<_> = report
        .sessions
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, session)| include_non_interactive || session.interactive)
        .collect();
    let standalone_live = report.sessions.live.iter().filter(|process| {
        !report.sessions.sessions.iter().any(|session| {
            session.agent == process.agent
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
                    "{} · PID {} · {}",
                    process.agent.name(),
                    process.pid,
                    live_status(process.status.as_deref(), process.attached)
                ),
                13
            ),
            attach(
                path,
                process.agent,
                process.pid,
                process.start_time.filter(|_| process.attached.is_some()),
                enabled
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
            None if session.live_unverified || !report.live_detection_available() => {
                "Live status unverified".into()
            }
            None => "Past session".into(),
        };
        let stamp = timestamp(session);
        let details = [
            session.agent.name(),
            stamp.as_str(),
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
            session.live.as_ref().and_then(|live| attach(
                path,
                session.agent,
                live.pid,
                live.start_time.filter(|_| live.attached.is_some()),
                enabled
            )),
            (session.live.is_none() && !session.live_unverified).then(|| launch_button(
                path,
                Icon::Resume,
                "Resume",
                report.resume_plan(index),
                enabled,
                outlined,
            )),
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
        Some(true) => "Live · Attached",
        Some(false) => "Live · Detached",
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
    label: impl iced::widget::text::IntoFragment<'static>,
    plan: Option<Result<&Arc<LaunchPlan>, &str>>,
    enabled: bool,
    style: fn(&iced::Theme, iced::widget::button::Status) -> iced::widget::button::Style,
) -> Element<'static, Message> {
    let request = plan
        .and_then(Result::ok)
        .filter(|_| enabled)
        .map(|plan| ProjectMessage::HubOpen(OpenRequest::Launch(Arc::clone(plan))));
    let button = action_button(path, icon, label, request).style(style);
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

fn edit_button(
    path: &Path,
    file: &Path,
    enabled: bool,
    builtin: bool,
) -> Element<'static, Message> {
    row![
        action_button(
            path,
            Icon::Editor,
            if builtin { "Open in editor" } else { "Edit" },
            enabled.then(|| ProjectMessage::EditFile(file.to_owned())),
        ),
        (!builtin).then(|| action_button(
            path,
            Icon::Terminal,
            "Open in editor",
            enabled.then(|| ProjectMessage::HubOpen(OpenRequest::EditFile(file.to_owned()))),
        )),
    ]
    .spacing(4)
    .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AgentOption(Agent);

impl std::fmt::Display for AgentOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.name())
    }
}

pub(super) fn shortcut(
    app: &crate::app::App,
    project: &Project,
    activity: &ProjectActivity,
) -> Element<'static, Message> {
    use crate::app::{ProjectTab, workspace};
    let path = &project.path;
    let enabled = activity.can_open();
    let summary = app.summary(path);
    let primary_button: Element<'static, Message> =
        if summary.is_some_and(workspace::needs_session_picker) {
            action(Icon::Agent, "Choose session")
                .on_press(Message::Tab(ProjectTab::Agents))
                .style(primary)
                .into()
        } else if let Some(last) = summary.and_then(|s| s.last.as_ref()) {
            let verb = if last.live.is_some() {
                "Reattach"
            } else {
                "Resume"
            };
            action(Icon::Resume, format!("{verb} {}", last.agent.name()))
                .style(primary)
                .on_press_maybe(enabled.then(|| {
                    Message::Workspace(workspace::Event::Resume(path.clone(), last.into()))
                }))
                .into()
        } else if app.without_agents(path) {
            action_button(
                path,
                Icon::Editor,
                "Open in editor",
                enabled.then_some(ProjectMessage::Open(
                    crate::project_actions::OpenAction::Editor,
                )),
            )
            .style(primary)
            .into()
        } else {
            let agent = project.agents.first().map(|a| a.agent);
            action_button(
                path,
                Icon::Terminal,
                agent.map_or_else(
                    || "Start agent".to_string(),
                    |a| format!("Start {}", a.name()),
                ),
                enabled.then_some(ProjectMessage::HubOpen(OpenRequest::Start(agent))),
            )
            .style(primary)
            .into()
        };
    let target = path.clone();
    row![
        primary_button,
        enabled.then(|| pick_list(
            Agent::ALL.into_iter().map(AgentOption).collect::<Vec<_>>(),
            None::<AgentOption>,
            move |a| Message::Project(
                target.clone(),
                ProjectMessage::HubOpen(OpenRequest::Start(Some(a.0)))
            )
        )
        .placeholder("Start agent")
        .padding(8)
        .text_size(SMALL)
        .text_line_height(PICKER_LINE)
        .style(picker_style))
    ]
    .spacing(4)
    .align_y(iced::Center)
    .wrap()
    .into()
}

pub(super) fn confirmation<'a>(
    path: &Path,
    activity: &'a ProjectActivity,
) -> Option<Element<'a, Message>> {
    let pending = activity.pending_open.as_ref()?;
    Some(
        column![
            pending
                .work
                .then(|| notice("Work project", pending.request.description(path))),
            pending.unknown_live_status.then(|| notice(
                LIVE_DETECTION_UNAVAILABLE,
                format!("{SESSION_MAY_BE_RUNNING} Resume it here anyway?"),
            )),
            row![
                action_button(
                    path,
                    Icon::Confirm,
                    "Confirm",
                    Some(ProjectMessage::ConfirmOpen(pending.id))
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
        .into(),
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

fn memory<'a>(
    path: &Path,
    report: &'a MemoryReport,
    enabled: bool,
    builtin: bool,
) -> Element<'a, Message> {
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
            edit_button(path, &file.path, enabled, builtin),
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
                edit_button(path, &report.dir.join("MEMORY.md"), enabled, builtin)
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
