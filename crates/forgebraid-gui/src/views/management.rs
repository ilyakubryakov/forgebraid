use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::moves::Step;
use iced::widget::{
    button, checkbox, column, container, pick_list, row, rule, scrollable, text, text_input,
};
use iced::{Element, Fill, Font};

use crate::app::{App, Message, OPERATION_SCROLL};
use crate::management::{
    BuildAction, BuildDialog, CreateMode, DestinationMode, JournalDialog, Message as Manage,
    MoveDialog, MoveDraft, MoveResult, NewDialog, Rollback, Screen, TextField,
};
use crate::project_actions::display_error;

use super::{Tone, badge, caption, heading, notice};

pub(super) fn view<'a>(app: &'a App, screen: &'a Screen) -> Element<'a, Message> {
    let could_write = !app.has_project_operations();
    let (title, content) = match screen {
        Screen::Move(dialog) => (
            if dialog.adopt {
                "Adopt moved folder"
            } else {
                "Move project"
            },
            move_view(dialog, could_write),
        ),
        Screen::New(dialog) => (
            "New project",
            new_project(
                dialog,
                app.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.root.as_path()),
            ),
        ),
        Screen::Journal(dialog) => ("Move journal", journal(dialog, could_write)),
        Screen::Builds(dialog) => ("ForgeBraid builds", builds(dialog, could_write)),
    };
    let header = container(
        row![
            action("Back", app.can_leave_management().then_some(Manage::Back)),
            heading(title, 24),
        ]
        .align_y(iced::alignment::Vertical::Center)
        .spacing(14),
    )
    .padding([14, 18])
    .width(Fill);
    column![
        header,
        rule::horizontal(1),
        scrollable(container(content).padding(20).max_width(900))
            .id(OPERATION_SCROLL)
            .width(Fill)
            .height(Fill),
    ]
    .height(Fill)
    .into()
}

fn action<'a>(label: &'static str, message: Option<Manage>) -> button::Button<'a, Message> {
    button(label)
        .padding([6, 11])
        .on_press_maybe(message.map(Message::Manage))
}

fn input<'a>(
    label: &'static str,
    value: &'a str,
    field: TextField,
    enabled: bool,
) -> Element<'a, Message> {
    let mut input = text_input(label, value).padding([7, 10]);
    if enabled {
        input = input.on_input(move |value| Message::Manage(Manage::Text(field, value)));
    }
    column![caption(label, 13), input]
        .spacing(3)
        .width(Fill)
        .into()
}

fn new_project<'a>(dialog: &'a NewDialog, root: Option<&Path>) -> Element<'a, Message> {
    let enabled = !dialog.busy;
    let mut agents = row([]).spacing(12);
    for agent in Agent::ALL {
        let mut choice = checkbox(dialog.agents.contains(&agent)).label(agent.name());
        if enabled {
            choice = choice.on_toggle(move |value| Message::Manage(Manage::Agent(agent, value)));
        }
        agents = agents.push(choice);
    }
    let mode: Element<'_, Message> = if enabled {
        pick_list(CreateMode::ALL, Some(dialog.mode), |mode| {
            Message::Manage(Manage::CreateMode(mode))
        })
        .into()
    } else {
        caption(dialog.mode.to_string(), 14).into()
    };
    let optional = match dialog.mode {
        CreateMode::Init => Some("Optional origin URL"),
        CreateMode::Clone => Some("Optional publish remote URL"),
        CreateMode::Empty => None,
    };
    let create: Element<'_, Message> = if dialog.busy {
        caption("Creating project…", 14).into()
    } else {
        action("Create project", root.map(|_| Manage::Create)).into()
    };
    column![
        root.map(|root| caption(format!("Projects root: {}", root.display()), 13)),
        row![
            input("Group (optional)", &dialog.group, TextField::Group, enabled),
            input("Project name", &dialog.name, TextField::Name, enabled),
        ]
        .spacing(8),
        mode,
        (dialog.mode == CreateMode::Clone).then(|| input(
            "Clone URL or local repository path",
            &dialog.clone_url,
            TextField::CloneUrl,
            enabled
        )),
        optional.map(|label| input(label, &dialog.remote, TextField::Remote, enabled)),
        heading("Agent instructions", 15),
        agents.wrap(),
        dialog
            .error
            .as_ref()
            .map(|error| notice("Could not create project", error)),
        create,
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn move_view(dialog: &MoveDialog, could_write: bool) -> Element<'_, Message> {
    if let Some(result) = &dialog.result {
        return move_result(result, &dialog.rollback, could_write);
    }
    let confirming = dialog
        .draft
        .as_ref()
        .is_some_and(|draft| draft.confirmation.is_some());
    let editing = !confirming && !dialog.planning && !dialog.applying;
    let plan = dialog.draft.as_ref().map(|draft| &draft.data.plan);
    let destination: Option<Element<'_, Message>> = if !editing {
        plan.map(|plan| caption(format!("Destination: {}", plan.to.display()), 14).into())
    } else {
        let picker = pick_list(DestinationMode::ALL, Some(dialog.mode), |mode| {
            Message::Manage(Manage::DestinationMode(mode))
        });
        let fields: Element<'_, Message> = match dialog.mode {
            DestinationMode::GroupAndName => row![
                input("Group (optional)", &dialog.group, TextField::Group, editing),
                input("Project name", &dialog.name, TextField::Name, editing),
            ]
            .spacing(8)
            .into(),
            DestinationMode::Path => input(
                "Absolute destination path",
                &dialog.destination,
                TextField::Destination,
                editing,
            ),
        };
        Some(column![picker, fields].spacing(8).into())
    };
    let from = dialog.from.as_ref().map_or_else(
        || {
            input(
                "Old absolute path",
                &dialog.old_path,
                TextField::OldPath,
                editing,
            )
        },
        |from| caption(format!("Source: {}", from.display()), 14).into(),
    );
    let controls: Element<'_, Message> = match (dialog.applying, confirming) {
        (true, _) => caption("Applying the plan and verifying the result…", 14).into(),
        (false, true) => row![
            action("Apply confirmed plan", could_write.then_some(Manage::Apply))
                .style(button::danger),
            action("Back to plan", Some(Manage::CancelApply)).style(button::secondary),
        ]
        .spacing(7)
        .into(),
        (false, false) => {
            let applicable =
                editing && could_write && dialog.draft.as_ref().is_some_and(MoveDraft::applicable);
            row![
                action(
                    if dialog.planning {
                        "Planning…"
                    } else {
                        "Generate plan"
                    },
                    editing.then_some(Manage::Plan)
                ),
                plan.map(|_| action(
                    "Review and apply…",
                    applicable.then_some(Manage::ReviewApply)
                )),
            ]
            .spacing(7)
            .into()
        }
    };
    let work = dialog.draft.as_ref().is_some_and(|draft| draft.data.work);
    column![
        from,
        destination,
        (confirming && work).then(|| notice("Work project", "This plan affects a checkout with work remotes or unavailable remote information. Review the listed changes before applying.")),
        (confirming && !work).then(|| caption("Apply the selected steps? ForgeBraid saves a journal for rollback.", 14)),
        (!could_write).then(|| caption("Wait for active project operations before applying a move.", 13)),
        controls,
        dialog.error.as_ref().map(|error| notice("Move operation failed", error)),
        dialog.draft.as_ref().map(|draft| plan_view(draft, editing)),
    ].spacing(12).width(Fill).into()
}

fn plan_view(draft: &MoveDraft, editing: bool) -> Element<'_, Message> {
    let plan = &draft.data.plan;
    let blockers = column(
        plan.blockers
            .iter()
            .map(|problem| danger("Blocker", problem)),
    )
    .spacing(5);
    let steps = column(plan.steps.iter().enumerate().map(|(index, step)| {
        let label = step_label(step);
        let title: Element<'_, Message> = if matches!(step, Step::EditFile { .. }) {
            let mut choice = checkbox(draft.included[index]).label(label);
            if editing {
                choice = choice
                    .on_toggle(move |enabled| Message::Manage(Manage::ToggleFile(index, enabled)));
            }
            choice.into()
        } else {
            heading(label, 14).into()
        };
        let details = match step {
            Step::EditFile { edits, .. } => Some(
                column(edits.iter().map(|edit| {
                    caption(
                        display_error(format!(
                            "{}:{}   {} → {}",
                            edit.line, edit.column, edit.old, edit.new
                        )),
                        13,
                    )
                    .into()
                }))
                .spacing(3),
            ),
            Step::RepairWorktrees {
                worktrees,
                worktrees_before,
                ..
            } => Some(
                column(worktrees_before.iter().zip(worktrees).map(|(from, to)| {
                    caption(
                        display_error(format!("{} → {}", from.display(), to.display())),
                        13,
                    )
                    .into()
                }))
                .spacing(3),
            ),
            _ => None,
        };
        container(column![title, details].spacing(5))
            .padding([5, 8])
            .width(Fill)
            .style(container::rounded_box)
            .into()
    }))
    .spacing(6);
    let manual = column(plan.manual.iter().map(|item| {
        column![
            heading(
                display_error(format!(
                    "{}:{}:{}",
                    item.file.display(),
                    item.line,
                    item.column
                )),
                13
            ),
            caption(display_error(&item.reason), 13),
            caption(display_error(&item.excerpt), 12),
        ]
        .spacing(3)
        .into()
    }))
    .spacing(8);
    column![
        heading("Plan", 18),
        blockers,
        plan.steps
            .is_empty()
            .then(|| caption("No automatic steps are needed.", 13)),
        steps,
        heading("Manual checks", 16),
        plan.manual
            .is_empty()
            .then(|| caption("No manual checks recorded.", 13)),
        manual,
    ]
    .spacing(8)
    .into()
}

fn step_label(step: &Step) -> String {
    display_error(match step {
        Step::MoveDirectory { from, to } => {
            format!("Move folder: {} → {}", from.display(), to.display())
        }
        Step::EditFile {
            file, file_after, ..
        } if file != file_after => format!("Edit {} → {}", file.display(), file_after.display()),
        Step::EditFile { file, .. } => format!("Edit {}", file.display()),
        Step::Relink {
            link,
            link_after,
            old,
            new,
        } => {
            let location = if link == link_after {
                link.display().to_string()
            } else {
                format!("{} → {}", link.display(), link_after.display())
            };
            format!("Relink {location}: {} → {}", old.display(), new.display())
        }
        Step::MoveAgentData {
            agent, from, to, ..
        } => {
            format!("Move {agent} data: {} → {}", from.display(), to.display())
        }
        Step::RepairWorktrees {
            repository,
            repository_before,
            ..
        } if repository != repository_before => format!(
            "Repair Git worktrees: {} → {}",
            repository_before.display(),
            repository.display()
        ),
        Step::RepairWorktrees { repository, .. } => {
            format!("Repair Git worktrees in {}", repository.display())
        }
    })
}

fn move_result<'a>(
    result: &'a MoveResult,
    rollback: &'a Rollback,
    could_write: bool,
) -> Element<'a, Message> {
    let rolled_back = matches!(rollback.result, Some(Ok(_)));
    let verified = result.verification.is_ok();
    let problems = column(
        result
            .verification
            .problems
            .iter()
            .map(|problem| danger("Verification", problem)),
    )
    .spacing(5);
    let references = column(
        result
            .verification
            .remaining_references
            .iter()
            .map(|reference| {
                notice(
                    "Still references the old path",
                    format!(
                        "{}:{}:{}\n{}",
                        reference.file.display(),
                        reference.line,
                        reference.column,
                        reference.excerpt
                    ),
                )
            }),
    )
    .spacing(5);
    column![
        heading(
            if rolled_back {
                "Move rolled back"
            } else if verified {
                "Move verified"
            } else {
                "Move applied. Verification found problems."
            },
            20
        ),
        caption(
            display_error(format!(
                "{} → {}",
                result.from.display(),
                result.to.display()
            )),
            14
        ),
        caption(
            display_error(format!("Journal: {}", result.journal.dir.display())),
            13
        ),
        rollback_status(rollback, could_write),
        (!rolled_back).then(|| action(
            "Roll back this move…",
            (!rollback.locked() && could_write)
                .then(|| Manage::ReviewRollback(result.journal.dir.clone()))
        )),
        (!rolled_back).then_some(problems),
        (!rolled_back).then_some(references),
    ]
    .spacing(10)
    .into()
}

fn journal(dialog: &JournalDialog, could_write: bool) -> Element<'_, Message> {
    let lock = dialog.loading || dialog.rollback.locked();
    let list = dialog.list.as_ref().map(|result| match result {
        Ok(list) => {
            let rows = column(list.entries.iter().map(|entry| {
                let summary = &entry.summary;
                let label = if summary.adopt {
                    "Adopted move"
                } else {
                    "Move"
                };
                column![
                    heading(format!("{label} {}", summary.id), 15),
                    caption(
                        display_error(format!(
                            "{} → {}",
                            summary.from.display(),
                            summary.to.display()
                        )),
                        14
                    ),
                    caption(
                        format!(
                            "{} of {} steps recorded as applied · {} recorded as rolled back",
                            summary.applied_steps, summary.total_steps, summary.rolled_back_steps
                        ),
                        12
                    ),
                    action(
                        if entry.can_retry_worktree_repair {
                            "Retry rollback…"
                        } else {
                            "Roll back…"
                        },
                        (!lock && could_write && entry.can_rollback)
                            .then(|| Manage::ReviewRollback(summary.dir.clone()))
                    ),
                    entry
                        .can_retry_worktree_repair
                        .then(|| caption("Retry if worktree repair did not finish.", 12)),
                    rule::horizontal(1),
                ]
                .spacing(5)
                .into()
            }))
            .spacing(10);
            let errors = column(
                list.errors
                    .iter()
                    .map(|error| notice("Unreadable move journal", error)),
            )
            .spacing(5);
            column![
                list.entries
                    .is_empty()
                    .then(|| caption("No move journals found.", 14)),
                rows,
                errors,
            ]
            .spacing(7)
            .into()
        }
        Err(error) => notice("Could not list move journals", error),
    });
    column![
        action(
            if dialog.loading {
                "Loading journals…"
            } else {
                "Refresh journals"
            },
            (!lock).then_some(Manage::Journal)
        ),
        rollback_status(&dialog.rollback, could_write),
        list,
    ]
    .spacing(10)
    .width(Fill)
    .into()
}

fn rollback_status(rollback: &Rollback, could_write: bool) -> Element<'_, Message> {
    let confirmation = rollback.confirmation.as_ref().map(|(target, _)| {
        column![
            notice(
                "Confirm rollback",
                format!("Restore the changes recorded in {}?", target.dir.display())
            ),
            target.work.then(|| notice("Work project", "This rollback affects a checkout with work remotes or unavailable remote information.")),
            row![
                action("Confirm rollback", could_write.then_some(Manage::Rollback))
                    .style(button::danger),
                action("Cancel", Some(Manage::CancelRollback)).style(button::secondary),
            ]
            .spacing(7),
        ]
        .spacing(6)
    });
    let result = rollback.result.as_ref().map(|result| match result {
        Ok(path) => caption(
            display_error(format!("Rollback completed for {}.", path.display())),
            14,
        )
        .into(),
        Err(error) => notice("Rollback failed", error),
    });
    column![
        (!could_write).then(|| caption(
            "Wait for active project operations before rolling back.",
            13
        )),
        confirmation,
        rollback
            .reviewing
            .then(|| caption("Checking which projects the rollback affects…", 14)),
        rollback.busy.then(|| caption("Rolling back the move…", 14)),
        result,
    ]
    .spacing(7)
    .into()
}

fn builds(dialog: &BuildDialog, could_write: bool) -> Element<'_, Message> {
    let info = dialog.info.as_ref().map(|result| match result {
        Ok(info) => {
            let ready = dialog.ready(could_write) && dialog.confirmation.is_none();
            let shown = |label: &str, value: Option<&Path>| {
                caption(
                    display_error(format!(
                        "{label}: {}",
                        value.map_or_else(|| "None".into(), |p| p.display().to_string())
                    )),
                    14,
                )
            };
            let status = &info.status;
            let tools = &status.toolchain;
            column![
                shown("Source", Some(&info.source)),
                (!info.source_exists).then(|| danger(
                    "Source missing",
                    "Set source_dir to a ForgeBraid workspace in the config."
                )),
                shown("Current build", status.current.as_deref()),
                shown("Previous build", status.previous.as_deref()),
                caption(format!("Installed builds: {}", status.builds.len()), 14),
                caption(
                    display_error(format!(
                        "Cargo: {}",
                        tools.cargo.as_deref().unwrap_or("Missing")
                    )),
                    14
                ),
                caption(
                    display_error(format!(
                        "Rust: {}",
                        tools.rustc.as_deref().unwrap_or("Missing")
                    )),
                    14
                ),
                tools
                    .hint()
                    .map(|hint| danger("Rust toolchain missing", hint)),
                status.pending.as_ref().map(|pending| caption(
                    format!(
                        "Build {} is awaiting its first successful start.",
                        pending.id
                    ),
                    13
                )),
                row![
                    action(
                        "Rebuild…",
                        (ready && info.supports(BuildAction::Rebuild))
                            .then_some(Manage::ReviewBuild(BuildAction::Rebuild))
                    ),
                    action(
                        "Roll back to previous build",
                        (ready && info.supports(BuildAction::Rollback))
                            .then_some(Manage::ReviewBuild(BuildAction::Rollback))
                    )
                    .style(button::secondary),
                ]
                .spacing(7),
            ]
            .spacing(8)
            .into()
        }
        Err(error) => notice("Cannot read build status", error),
    });
    let progress = if dialog.loading {
        Some("Checking build status and toolchain…")
    } else if dialog.restarting {
        Some("Starting ForgeBraid…")
    } else {
        dialog.busy.map(|action| match action {
            BuildAction::Rebuild => "Building, testing, and checking the new build…",
            BuildAction::Rollback => "Restoring previous build…",
        })
    };
    let result = dialog.result.as_ref().map(|result| match result {
        Ok(message) => caption(message.as_str(), 14).into(),
        Err(error) => danger("Build operation failed", error),
    });
    let confirmation = dialog.confirmation.map(|(build, _)| {
        let (title, detail, label) = match build {
            BuildAction::Rebuild => (
                "Confirm rebuild",
                "Build from the configured source, run the tests, and install the new build?",
                "Confirm rebuild",
            ),
            BuildAction::Rollback => (
                "Confirm build rollback",
                "Restore the previous build as the active installation?",
                "Confirm rollback",
            ),
        };
        column![
            notice(title, detail),
            row![
                action(
                    label,
                    dialog
                        .ready(could_write)
                        .then_some(Manage::ConfirmBuild(build))
                ),
                action("Cancel", Some(Manage::CancelBuild)).style(button::secondary),
            ]
            .spacing(7),
        ]
        .spacing(6)
    });
    column![
        confirmation,
        info,
        (!could_write).then(|| caption(
            "Wait for active project operations before changing builds or restarting.",
            13
        )),
        progress.map(|label| caption(label, 14)),
        result,
        dialog.restart.as_ref().map(|_| action(
            "Restart now",
            dialog.can_restart(could_write).then_some(Manage::Restart)
        )),
        dialog.log.as_deref().map(|log| column![
            heading("Cargo log", 15),
            scrollable(text(log).font(Font::MONOSPACE).size(12))
                .width(Fill)
                .height(220),
        ]
        .spacing(6)),
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn danger<'a>(title: &'static str, body: impl AsRef<str>) -> Element<'a, Message> {
    column![
        badge(title, Tone::Danger),
        caption(display_error(body.as_ref()), 13)
    ]
    .spacing(4)
    .into()
}
