use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::moves::Step;
use iced::widget::{button, checkbox, column, container, pick_list, row, tooltip};
use iced::{Element, Fill};

use crate::app::{App, Message, OPERATION_SCROLL};
use crate::management::{
    self, BuildAction, BuildDialog, CreateMode, DestinationMode, JournalDialog, Message as Manage,
    MoveDialog, MoveDraft, MoveResult, NewDialog, ProcessCheck, Rollback, Screen, TextField,
};
use crate::project_actions::display_error;

use super::design;
use super::design::{
    BODY, Icon, PICKER_LINE, SECTION, SMALL, TITLE, Tone, badge, caption, destructive, empty,
    error_notice, foreground, header_action, heading, inline_path, mono, notice, picker_style,
    primary, quiet, scroll_area, separator, status_line, surface,
};

pub(super) fn view<'a>(app: &'a App, screen: &'a Screen) -> Element<'a, Message> {
    let could_write = !app.has_project_operations();
    let (title, content) = match screen {
        Screen::Move(dialog) => (
            if dialog.adopt {
                "Adopt moved folder"
            } else if dialog.rename {
                "Rename project"
            } else {
                "Move project"
            },
            move_view(dialog, could_write),
        ),
        Screen::Remove(dialog) => (
            "Remove project",
            super::removal::view(dialog, could_write && !app.scanning),
        ),
        Screen::New(dialog) => (
            "New project",
            new_project(
                dialog,
                app.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.catalogue.root.as_path()),
            ),
        ),
        Screen::Journal(dialog) => ("Move journal", journal(dialog, could_write)),
        Screen::Builds(dialog) => ("ForgeBraid builds", builds(dialog, could_write)),
    };
    let header = container(
        row![
            header_action(Icon::Back, "Back").on_press_maybe(
                app.can_leave_management()
                    .then_some(Message::Manage(Manage::Back))
            ),
            heading(title, TITLE),
        ]
        .align_y(iced::alignment::Vertical::Center)
        .spacing(12),
    )
    .padding([8, 16])
    .width(Fill)
    .style(surface);
    column![
        header,
        separator(),
        scroll_area(container(content).padding(24).max_width(840).width(Fill))
            .id(OPERATION_SCROLL)
            .width(Fill)
            .height(Fill),
    ]
    .height(Fill)
    .into()
}

fn action(
    icon: Icon,
    label: &'static str,
    message: Option<Manage>,
) -> button::Button<'static, Message> {
    design::action(icon, label).on_press_maybe(message.map(Message::Manage))
}

fn input<'a>(
    label: &'static str,
    value: &'a str,
    field: TextField,
    enabled: bool,
) -> Element<'a, Message> {
    let mut input = design::input(label, value);
    if enabled {
        input = input.on_input(move |value| Message::Manage(Manage::Text(field, value)));
    }
    column![caption(label, SMALL), input]
        .spacing(4)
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
        .text_size(SMALL)
        .text_line_height(PICKER_LINE)
        .padding([8, 8])
        .style(picker_style)
        .into()
    } else {
        caption(dialog.mode.to_string(), BODY).into()
    };
    let optional = match dialog.mode {
        CreateMode::Init => Some("Optional origin URL"),
        CreateMode::Clone => Some("Optional publish remote URL"),
        CreateMode::Empty => None,
    };
    let create: Element<'_, Message> = if dialog.busy {
        status_line(Icon::Pending, "Creating project…", BODY)
    } else {
        action(Icon::New, "Create project", root.map(|_| Manage::Create))
            .style(primary)
            .into()
    };
    column![
        root.map(|root| inline_path(
            format!("Projects root: {}", root.display()),
            tooltip::Position::Bottom
        )),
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
        heading("Agent instructions", BODY),
        agents.wrap(),
        dialog
            .error
            .as_ref()
            .map(|error| error_notice("Could not create project", error)),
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
        plan.map(|plan| {
            inline_path(
                format!("Destination: {}", plan.to.display()),
                tooltip::Position::Bottom,
            )
        })
    } else if dialog.rename {
        let parent = dialog.from.as_deref().and_then(Path::parent);
        Some(
            column![
                parent.map(|parent| inline_path(
                    format!("Parent folder: {}", parent.display()),
                    tooltip::Position::Bottom
                )),
                input("New project name", &dialog.name, TextField::Name, editing),
            ]
            .spacing(8)
            .into(),
        )
    } else {
        let picker = pick_list(DestinationMode::ALL, Some(dialog.mode), |mode| {
            Message::Manage(Manage::DestinationMode(mode))
        })
        .text_size(SMALL)
        .text_line_height(PICKER_LINE)
        .padding([8, 8])
        .style(picker_style);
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
        |from| {
            inline_path(
                format!("Source: {}", from.display()),
                tooltip::Position::Bottom,
            )
        },
    );
    let controls: Element<'_, Message> = match (dialog.applying, confirming) {
        (true, _) => status_line(
            Icon::Verify,
            "Applying the plan and verifying the result…",
            BODY,
        ),
        (false, true) => row![
            action(
                Icon::Confirm,
                "Apply confirmed plan",
                (could_write && dialog.draft.as_ref().is_some_and(MoveDraft::can_confirm))
                    .then_some(Manage::Apply)
            )
            .style(destructive),
            action(Icon::Back, "Back to plan", Some(Manage::CancelApply)).style(quiet),
        ]
        .spacing(8)
        .into(),
        (false, false) => {
            let applicable =
                editing && could_write && dialog.draft.as_ref().is_some_and(MoveDraft::applicable);
            row![
                if dialog.planning {
                    status_line(Icon::Pending, "Planning…", BODY)
                } else {
                    action(Icon::Plan, "Generate plan", editing.then_some(Manage::Plan))
                        .style(if plan.is_some() { quiet } else { primary })
                        .into()
                },
                plan.map(|_| action(
                    Icon::Review,
                    "Review and apply…",
                    applicable.then_some(Manage::ReviewApply)
                )
                .style(primary)),
            ]
            .spacing(8)
            .into()
        }
    };
    let work = dialog.draft.as_ref().is_some_and(|draft| draft.data.work);
    let check = dialog
        .draft
        .as_ref()
        .and_then(|draft| draft.process_check.as_ref());
    column![
        from,
        destination,
        (confirming && work).then(|| notice("Work project", "This plan affects a checkout with work remotes or unavailable remote information. Review the listed changes before applying.")),
        (confirming && !work).then(|| caption("Apply the selected steps? ForgeBraid saves a journal for rollback.", BODY)),
        check.filter(|_| !dialog.applying).map(|check| process_check_notice(
            check,
            "I stopped programs that may work in this folder (file sync, editors); apply anyway",
            confirming.then_some(Manage::AcceptApplyProcessCheck),
            could_write,
        )),
        (!could_write).then(|| caption("Wait for active project operations before applying a move.", SMALL)),
        controls,
        dialog.error.as_ref().map(|error| error_notice("Move operation failed", error)),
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
    .spacing(4);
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
            heading(label, BODY).into()
        };
        let details = match step {
            Step::EditFile { edits, .. } => Some(
                column(edits.iter().map(|edit| {
                    mono(display_error(format!(
                        "{}:{}   {} → {}",
                        edit.line, edit.column, edit.old, edit.new
                    )))
                    .into()
                }))
                .spacing(4),
            ),
            Step::RepairWorktrees {
                worktrees,
                worktrees_before,
                ..
            } => Some(
                column(worktrees_before.iter().zip(worktrees).map(|(from, to)| {
                    mono(display_error(format!(
                        "{} → {}",
                        from.display(),
                        to.display()
                    )))
                    .into()
                }))
                .spacing(4),
            ),
            _ => None,
        };
        container(column![title, details].spacing(4))
            .padding([5, 8])
            .width(Fill)
            .into()
    }))
    .spacing(8);
    let mut items = plan
        .manual
        .iter()
        .filter(|item| !management::is_partial_process_check(item))
        .peekable();
    let no_manual_checks = items.peek().is_none();
    let manual = column(items.map(|item| {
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
            caption(display_error(&item.reason), SMALL),
            caption(display_error(&item.excerpt), SMALL),
        ]
        .spacing(4)
        .into()
    }))
    .spacing(8);
    column![
        heading("Plan", SECTION),
        blockers,
        plan.steps
            .is_empty()
            .then(|| empty("No automatic steps are needed.", SMALL)),
        steps,
        heading("Manual checks", SECTION),
        no_manual_checks.then(|| empty("No manual checks recorded.", SMALL)),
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
    .spacing(4);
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
    .spacing(4);
    column![
        row![
            (if rolled_back {
                Icon::Rollback
            } else if verified {
                Icon::Verify
            } else {
                Icon::Error
            })
            .draw(SECTION, foreground),
            heading(
                if rolled_back {
                    "Move rolled back"
                } else if verified {
                    "Move verified"
                } else {
                    "Move applied. Verification found problems."
                },
                SECTION,
            ),
        ]
        .spacing(8)
        .align_y(iced::Center),
        caption(
            display_error(format!(
                "{} → {}",
                result.from.display(),
                result.to.display()
            )),
            14
        ),
        inline_path(
            display_error(format!("Journal: {}", result.journal.dir.display())),
            tooltip::Position::Bottom,
        ),
        rollback_status(rollback, could_write),
        (!rolled_back).then(|| action(
            Icon::Rollback,
            "Roll back this move…",
            (!rollback.locked() && could_write)
                .then(|| Manage::ReviewRollback(result.journal.dir.clone()))
        )),
        (!rolled_back).then_some(problems),
        (!rolled_back).then_some(references),
    ]
    .spacing(8)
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
                    heading(format!("{label} {}", summary.id), BODY),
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
                        Icon::Rollback,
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
                        .then(|| caption("Retry if worktree repair did not finish.", SMALL)),
                    separator(),
                ]
                .spacing(4)
                .into()
            }))
            .spacing(8);
            let errors = column(
                list.errors
                    .iter()
                    .map(|error| error_notice("Unreadable move journal", error)),
            )
            .spacing(4);
            column![
                list.entries
                    .is_empty()
                    .then(|| empty("No move journals found.", BODY)),
                rows,
                errors,
            ]
            .spacing(8)
            .into()
        }
        Err(error) => error_notice("Could not list move journals", error),
    });
    column![
        if dialog.loading {
            status_line(Icon::Pending, "Loading journals…", BODY)
        } else {
            action(
                Icon::Refresh,
                "Refresh journals",
                (!lock).then_some(Manage::Journal),
            )
            .into()
        },
        rollback_status(&dialog.rollback, could_write),
        list,
    ]
    .spacing(8)
    .width(Fill)
    .into()
}

fn rollback_status(rollback: &Rollback, could_write: bool) -> Element<'_, Message> {
    let confirmation = rollback.confirmation.as_ref().filter(|_| !rollback.busy).map(|(target, _)| {
        let check = rollback.process_check.as_ref();
        column![
            notice(
                "Confirm rollback",
                format!("Restore the changes recorded in {}?", target.dir.display())
            ),
            target.work.then(|| notice("Work project", "This rollback affects a checkout with work remotes or unavailable remote information.")),
            check.map(|check| process_check_notice(
                check,
                "I stopped programs that may work in this folder (file sync, editors); roll back anyway",
                Some(Manage::AcceptRollbackProcessCheck),
                could_write,
            )),
            row![
                action(
                    Icon::Rollback,
                    if check.is_some() { "Retry rollback" } else { "Confirm rollback" },
                    (could_write && rollback.can_confirm()).then_some(Manage::Rollback)
                ).style(destructive),
                action(Icon::Close, "Cancel", Some(Manage::CancelRollback)).style(quiet),
            ]
            .spacing(8),
        ]
        .spacing(8)
    });
    let result = rollback.result.as_ref().map(|result| match result {
        Ok(path) => caption(
            display_error(format!("Rollback completed for {}.", path.display())),
            14,
        )
        .into(),
        Err(error) => error_notice("Rollback failed", error),
    });
    column![
        (!could_write).then(|| caption(
            "Wait for active project operations before rolling back.",
            13
        )),
        confirmation,
        rollback.reviewing.then(|| status_line(
            Icon::Review,
            "Checking which projects the rollback affects…",
            BODY
        )),
        rollback
            .busy
            .then(|| status_line(Icon::Pending, "Rolling back the move…", BODY)),
        result,
    ]
    .spacing(8)
    .into()
}

pub(super) fn process_check_notice(
    check: &ProcessCheck,
    label: &'static str,
    acknowledgement: Option<fn(bool) -> Manage>,
    enabled: bool,
) -> Element<'static, Message> {
    column![
        notice("Incomplete active-process check", &check.reason),
        acknowledgement.map(|toggle| {
            let choice = checkbox(check.accepted).label(label);
            if enabled {
                choice.on_toggle(move |accepted| Message::Manage(toggle(accepted)))
            } else {
                choice
            }
        }),
    ]
    .spacing(8)
    .width(Fill)
    .into()
}

fn builds(dialog: &BuildDialog, could_write: bool) -> Element<'_, Message> {
    let info = dialog.info.as_ref().map(|result| match result {
        Ok(info) => {
            let ready = dialog.ready(could_write) && dialog.confirmation.is_none();
            let shown = |label: &str, value: Option<&Path>| {
                inline_path(
                    display_error(format!(
                        "{label}: {}",
                        value.map_or_else(|| "None".into(), |p| p.display().to_string())
                    )),
                    tooltip::Position::Bottom,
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
                caption(format!("Installed builds: {}", status.builds.len()), BODY),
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
                        Icon::Build,
                        "Rebuild…",
                        (ready && info.supports(BuildAction::Rebuild))
                            .then_some(Manage::ReviewBuild(BuildAction::Rebuild))
                    )
                    .style(primary),
                    action(
                        Icon::Rollback,
                        "Roll back to previous build",
                        (ready && info.supports(BuildAction::Rollback))
                            .then_some(Manage::ReviewBuild(BuildAction::Rollback))
                    )
                    .style(quiet),
                ]
                .align_y(iced::Center)
                .spacing(8),
            ]
            .spacing(8)
            .into()
        }
        Err(error) => error_notice("Cannot read build status", error),
    });
    let progress = if dialog.loading {
        Some("Checking build status and toolchain…")
    } else if dialog.restarting {
        Some("Starting ForgeBraid…")
    } else {
        dialog.busy.map(BuildAction::progress_label)
    };
    let result = dialog.result.as_ref().map(|result| match result {
        Ok(message) => caption(message.as_str(), BODY).into(),
        Err(error) => danger("Build operation failed", error),
    });
    let confirmation = dialog.confirmation.map(|(build, _)| {
        let (icon, title, detail) = match build {
            BuildAction::Rebuild => (
                Icon::Build,
                "Confirm rebuild",
                "Build from the configured source, run the tests, and install the new build?",
            ),
            BuildAction::Rollback => (
                Icon::Rollback,
                "Confirm build rollback",
                "Restore the previous build as the active installation?",
            ),
        };
        column![
            notice(title, detail),
            row![
                action(
                    icon,
                    title,
                    dialog
                        .ready(could_write)
                        .then_some(Manage::ConfirmBuild(build))
                )
                .style(if build == BuildAction::Rebuild {
                    primary
                } else {
                    destructive
                }),
                action(Icon::Close, "Cancel", Some(Manage::CancelBuild)).style(quiet),
            ]
            .spacing(8),
        ]
        .spacing(8)
    });
    column![
        confirmation,
        info,
        (!could_write).then(|| caption(
            "Wait for active project operations before changing builds or restarting.",
            13
        )),
        progress.map(|label| status_line(Icon::Pending, label, BODY)),
        result,
        dialog.restart.as_ref().map(|_| action(
            Icon::Refresh,
            "Restart now",
            dialog.can_restart(could_write).then_some(Manage::Restart)
        )
        .style(primary)),
        dialog.log.as_deref().map(|log| column![
            heading("Cargo log", BODY),
            scroll_area(mono(log)).width(Fill).height(220),
        ]
        .spacing(8)),
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn danger<'a>(title: &'static str, body: impl AsRef<str>) -> Element<'a, Message> {
    column![
        badge(Icon::Error, title, Tone::Danger),
        mono(display_error(body.as_ref()))
    ]
    .spacing(4)
    .into()
}
