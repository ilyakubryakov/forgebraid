use super::design::*;
use crate::app::{
    App, Message,
    fleet::{self, Event, Field, Section},
    workspace,
};
use forgebraid_core::{
    Config,
    fleetwright::{self as fw, Action},
};
use iced::{
    Element, Fill,
    widget::{column, container, pick_list, row, tooltip},
};
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq)]
struct Root(PathBuf);
impl std::fmt::Display for Root {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

pub(super) fn root_picker(app: &App) -> Element<'_, Message> {
    let Some(snapshot) = &app.snapshot else {
        return caption("Projects folder", SMALL).into();
    };
    let config = &snapshot.config;
    let mut roots = config.saved_roots();
    if let Some(default) = Config::default_projects_root()
        && !roots
            .iter()
            .any(|r| forgebraid_core::config::same_root(r, &default))
        && !roots.is_empty()
    {
        roots.push(default);
    }
    let active = config
        .projects_root
        .clone()
        .unwrap_or_else(|| snapshot.catalogue.root.clone());
    let control: Element<'_, Message> = if roots.len() > 1
        && app.root_override().is_none()
        && app.settings.is_none()
        && !app.scanning
        && !app.has_project_operations()
        && app.file_editor.is_none()
    {
        pick_list(
            roots.into_iter().map(Root).collect::<Vec<_>>(),
            Some(Root(active)),
            |root| Message::Workspace(workspace::Event::Root(root.0)),
        )
        .text_size(SMALL)
        .style(picker_style)
        .width(Fill)
        .into()
    } else {
        inline_path(
            snapshot.catalogue.root.display().to_string(),
            tooltip::Position::Top,
        )
    };
    column![
        app.workspace.error.as_ref().map(|e| caption(e, SMALL)),
        control
    ]
    .spacing(4)
    .into()
}

pub(super) fn installation(app: &App) -> Element<'_, Message> {
    let state = &app.fleet;
    if !fw::SUPPORTED {
        return status_line(Icon::Agent, "Fleetwright for Windows · Coming soon", BODY);
    }
    if let Some(fleet) = &state.runtime {
        return column![
            status_line(Icon::Verify, "Fleetwright connected", BODY),
            inline_path(fleet.root.display().to_string(), tooltip::Position::Bottom),
            caption(
                "Open Agents in a project to see tasks, reviews and usage.",
                SMALL
            )
        ]
        .spacing(4)
        .into();
    }
    if !state.checked {
        return status_line(Icon::Pending, "Checking for Fleetwright…", BODY);
    }
    column![
        heading("Fleetwright",SECTION),
        caption("Optional agent sessions, worktree tasks and independent reviews. Requires Git and Python 3.11+ with SQLite FTS5 and curses. Agent sessions also need tmux.",BODY),
        caption(format!("Downloads revision {} from GitHub to ForgeBraid's private data folder. No administrator access, shell changes or scheduled jobs.",&fw::REVISION[..12]),SMALL),
        if let Some(label)=state.busy{status_line(Icon::Pending,label,BODY)}else{
            action(Icon::Fetch,"Install Fleetwright").style(primary).on_press_maybe((!app.has_project_operations()).then_some(Message::Fleet(Event::Install))).into()
        },
        state.install_error.as_ref().map(|e|error_notice("Installation failed",e)),
    ].spacing(8).into()
}

pub(super) fn project<'a>(app: &'a App, path: &'a std::path::Path) -> Element<'a, Message> {
    let state = &app.fleet;
    if state.runtime.is_none() {
        return installation(app);
    }
    let run = |a| Message::Fleet(Event::Run(path.to_owned(), a));
    let git = app.selected().is_some_and(|p| p.git.is_some());
    let ready = !app.has_project_operations()
        && state.pending.is_none()
        && state
            .report
            .as_ref()
            .is_some_and(|(p, report)| p == path && report.is_ok());
    let button =
        |icon, label: &'static str, a| action(icon, label).on_press_maybe(ready.then(|| run(a)));
    let head = row![
        heading("Fleetwright", SECTION),
        action(Icon::Refresh, "Refresh")
            .on_press_maybe((state.loading.is_none()).then_some(Message::Fleet(Event::Refresh))),
        button(Icon::Terminal, "Open console", Action::Console)
    ]
    .align_y(iced::Center)
    .spacing(8)
    .wrap();
    let Some((_, report)) = state.report.as_ref().filter(|(p, _)| p == path) else {
        return column![head, caption("Reading project roles and tasks…", SMALL)]
            .spacing(8)
            .into();
    };
    let report = match report {
        Ok(r) => r,
        Err(e) => {
            return column![head, error_notice("Fleetwright unavailable", e)]
                .spacing(8)
                .into();
        }
    };
    let Some(form) = state.forms.get(path) else {
        return head.into();
    };
    let field = |which, placeholder: &'static str, value: &str| {
        input(placeholder, value).on_input(move |s| Message::Fleet(Event::Choose(which, s)))
    };
    let choice = |which, selected: &str| {
        let options = report
            .agents
            .iter()
            .filter(|a| {
                a.as_str() != "opencode"
                    && (!matches!(which, Field::Reviewer) || **a != form.author)
                    && (!matches!(which, Field::Worker)
                        || report.lead == "opencode"
                        || **a == report.lead)
            })
            .cloned()
            .collect::<Vec<_>>();
        let current = options.iter().find(|s| *s == selected).cloned();
        pick_list(options, current, move |s| {
            Message::Fleet(Event::Choose(which, s))
        })
        .placeholder("Choose agent")
        .padding(8)
        .text_size(SMALL)
        .style(picker_style)
    };
    let lead = &report.lead;
    let roles = row![
        caption("Lead", BODY),
        pick_list(
            report.agents.clone(),
            (!lead.is_empty()).then(|| lead.clone()),
            {
                let target = path.to_owned();
                move |s| Message::Fleet(Event::Run(target.clone(), Action::SetLead(s)))
            }
        )
        .placeholder("Set lead")
        .padding(8)
        .text_size(SMALL)
        .style(picker_style),
        (!lead.is_empty()).then(|| button(
            Icon::Terminal,
            "Open lead",
            Action::Launch {
                agent: lead.clone(),
                new: false
            }
        )),
        pick_list(report.agents.clone(), None::<String>, {
            let target = path.to_owned();
            move |agent| {
                Message::Fleet(Event::Run(
                    target.clone(),
                    Action::Launch { agent, new: true },
                ))
            }
        })
        .placeholder("New session")
        .padding(8)
        .text_size(SMALL)
        .style(picker_style),
        (report.questions > 0).then(|| button(
            Icon::Conflict,
            "Questions in console",
            Action::Console
        )),
    ]
    .spacing(8)
    .align_y(iced::Center)
    .wrap();
    let tabs = row([
        (Section::Tasks, "Tasks"),
        (Section::Delegate, "Delegate"),
        (Section::Review, "Review"),
        (Section::Knowledge, "Knowledge"),
        (Section::Usage, "Usage"),
    ]
    .into_iter()
    .map(|(section, label)| {
        labeled_action(
            Icon::Agent,
            label,
            SMALL,
            Face::Workspace.selected(section == form.section),
        )
        .on_press(Message::Fleet(Event::Section(section)))
        .into()
    }))
    .spacing(4)
    .wrap();
    let content: Element<'_, Message> = match form.section {
        Section::Tasks => column![
            report
                .tasks
                .is_empty()
                .then(|| caption("No Fleetwright tasks for this project.", SMALL)),
            column(report.tasks.iter().map(|task| {
                column![
                    row![
                        heading(&task.title, BODY).width(Fill),
                        button(Icon::Diff, "Diff", Action::Diff(task.id.clone()))
                    ]
                    .spacing(8),
                    caption(
                        format!("{} · {} · {}", task.agent, task.status, task.review),
                        SMALL
                    ),
                    inline_path(
                        task.worktree.display().to_string(),
                        tooltip::Position::Bottom
                    ),
                    task.missing_worktree.then(|| status_line(
                        Icon::Conflict,
                        "Worktree missing",
                        SMALL
                    ))
                ]
                .spacing(4)
                .into()
            }))
            .spacing(12)
        ]
        .into(),
        Section::Delegate | Section::Review if !git => caption(
            "Choose a Git checkout to delegate work or review changes.",
            BODY,
        )
        .into(),
        Section::Delegate => column![
            row![
                caption("Worker", BODY),
                choice(Field::Worker, &form.worker),
                caption(
                    format!(
                        "Permissions · {}",
                        report
                            .worker_permissions
                            .get(&form.worker)
                            .map(String::as_str)
                            .unwrap_or("choose a worker")
                    ),
                    SMALL
                )
            ]
            .align_y(iced::Center)
            .spacing(8)
            .wrap(),
            field(Field::Title, "Task title", &form.title),
            field(
                Field::Brief,
                "Describe the work and acceptance criteria",
                &form.brief
            ),
            caption(
                "The worker must match the lead. With OpenCode, choose a supported worker.",
                SMALL
            ),
            action(Icon::New, "Review task…").on_press_maybe(
                (ready
                    && !form.title.trim().is_empty()
                    && !form.brief.trim().is_empty()
                    && (form.worker == *lead || lead == "opencode")
                    && form.worker != "opencode"
                    && report.agents.contains(&form.worker)
                    && report.worker_permissions.contains_key(&form.worker))
                .then(|| run(Action::Delegate {
                    worker: form.worker.clone(),
                    permissions: report.worker_permissions[&form.worker].clone(),
                    title: form.title.clone(),
                    brief: form.brief.clone()
                }))
            )
        ]
        .spacing(8)
        .into(),
        Section::Review => column![
            row![
                caption("Author", BODY),
                choice(Field::Author, &form.author),
                caption("Reviewer", BODY),
                choice(Field::Reviewer, &form.reviewer)
            ]
            .spacing(8)
            .align_y(iced::Center)
            .wrap(),
            field(
                Field::Context,
                "What should the reviewer check?",
                &form.context
            ),
            action(Icon::Review, "Request review…").on_press_maybe(
                (ready
                    && !form.context.trim().is_empty()
                    && !form.author.is_empty()
                    && report.agents.contains(&form.reviewer)
                    && form.author != form.reviewer)
                    .then(|| run(Action::Review {
                        author: form.author.clone(),
                        reviewer: form.reviewer.clone(),
                        context: form.context.clone()
                    }))
            )
        ]
        .spacing(8)
        .into(),
        Section::Knowledge => column![
            field(Field::Query, "Search terms or decision scope", &form.query),
            row![
                button(
                    Icon::Search,
                    "Search vault",
                    Action::Search(form.query.clone())
                ),
                button(
                    Icon::Journal,
                    "Decisions",
                    Action::Decisions(form.query.clone())
                ),
                button(Icon::Refresh, "Index sources…", Action::Index)
            ]
            .spacing(4)
            .wrap()
        ]
        .spacing(8)
        .into(),
        Section::Usage => column![
            caption("Cached budgets across projects", SMALL),
            column(report.budgets.iter().map(|s| mono(s).into())).spacing(4),
            row![
                button(Icon::Refresh, "Check budgets…", Action::RefreshBudget),
                button(Icon::Journal, "Last 7 days", Action::Usage),
                button(Icon::Fetch, "Import usage…", Action::Import)
            ]
            .spacing(4)
            .wrap()
        ]
        .spacing(8)
        .into(),
    };
    let prompt = state.pending.as_ref().filter(|p| p.path == path).map(|p| {
        let global = fleet::machine_wide(&p.action);
        column![
            notice(
                if global {
                    "Confirm Fleetwright action across projects"
                } else if app
                    .selected()
                    .is_some_and(|p| p.ownership == Some(forgebraid_core::remote::Ownership::Work))
                {
                    "Confirm Fleetwright action for a work project"
                } else {
                    "Confirm Fleetwright action"
                },
                fleet::confirmation(&p.action).unwrap_or_default()
            ),
            (!global).then(|| mono(path.display().to_string())),
            row![
                action(Icon::Back, "Cancel").on_press(Message::Fleet(Event::Cancel)),
                action(Icon::Confirm, "Confirm")
                    .style(primary)
                    .on_press(Message::Fleet(Event::Confirm(p.id)))
            ]
            .spacing(8),
        ]
        .spacing(8)
    });
    let output = state
        .output
        .as_ref()
        .filter(|(p, _)| p.as_deref().is_none_or(|target| target == path))
        .map(|(_, result)| {
            column![
                action(Icon::Close, "Close result").on_press(Message::Fleet(Event::Dismiss)),
                match result {
                    Ok(text) =>
                        scroll_area(mono(if text.is_empty() { "Completed." } else { text }))
                            .height(190)
                            .into(),
                    Err(e) => error_notice("Fleetwright action failed", e),
                }
            ]
            .spacing(4)
        });
    container(
        column![
            head,
            roles,
            tabs,
            content,
            prompt,
            state
                .busy
                .map(|label| status_line(Icon::Pending, label, BODY)),
            output,
            column(report.warnings.iter().map(|w| caption(w, SMALL).into())).spacing(4),
        ]
        .spacing(8),
    )
    .width(Fill)
    .into()
}
