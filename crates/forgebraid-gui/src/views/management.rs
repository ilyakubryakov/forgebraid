use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::create::{self, Template};
use forgebraid_core::moves::{Manual, Plan, Step};
use iced::widget::{button, checkbox, column, container, pick_list, row, tooltip};
use iced::{Element, Fill};

use crate::app::{App, Message, OPERATION_SCROLL};
use crate::management::{
    BuildAction, BuildDialog, CreateMode, DestinationMode, JournalDialog, Message as Manage,
    MoveDialog, MoveDraft, MoveResult, MoveStage, MoveStep, NewDialog, ProcessCheck, Rollback,
    Screen, TextField,
};
use crate::project_actions::display_error;

use super::design;
use super::design::{
    BODY, CHIP_ICON, Face, Icon, PICKER_LINE, SECTION, SMALL, TITLE, Tone, badge, caption,
    destructive, empty, error_notice, foreground, header_action, heading, inline_path,
    labeled_action, mono, notice, outlined, picker_style, primary, quiet, scroll_area, separator,
    status_line, surface,
};

pub(super) fn view<'a>(app: &'a App, screen: &'a Screen) -> Element<'a, Message> {
    let could_write = !app.has_project_operations();
    let root = app
        .snapshot
        .as_ref()
        .map(|snapshot| snapshot.catalogue.root.as_path());
    let (title, content) = match screen {
        Screen::Move(dialog) => (
            if dialog.adopt {
                "Adopt moved folder"
            } else if dialog.rename {
                "Rename project"
            } else if dialog.archive {
                "Archive project"
            } else {
                "Move project"
            },
            move_view(dialog, root, could_write),
        ),
        Screen::Remove(dialog) => (
            "Remove project",
            super::removal::view(dialog, could_write && !app.scanning),
        ),
        Screen::New(dialog) => ("New project", new_project(dialog, root)),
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
    let template_section: Option<Element<'_, Message>> =
        (dialog.mode != CreateMode::Clone).then(|| {
            let picker: Element<'_, Message> = if enabled {
                pick_list(Template::ALL, Some(dialog.template), |template| {
                    Message::Manage(Manage::Template(template))
                })
                .text_size(SMALL)
                .text_line_height(PICKER_LINE)
                .padding([8, 8])
                .style(picker_style)
                .into()
            } else {
                caption(dialog.template.to_string(), BODY).into()
            };
            let preview_files = (dialog.template != Template::None).then(|| {
                let sample_name = if dialog.name.trim().is_empty() {
                    "app"
                } else {
                    dialog.name.trim()
                };
                let files: Vec<String> = create::template_files(sample_name, dialog.template)
                    .into_iter()
                    .map(|(path, _)| path.display().to_string())
                    .collect();
                mono(format!("Creates in new folder: {}", files.join(", ")))
            });
            column![
                caption("Project template", SMALL),
                row![picker, caption(dialog.template.summary(), SMALL)]
                    .spacing(8)
                    .align_y(iced::Center)
                    .wrap(),
                preview_files,
            ]
            .spacing(4)
            .into()
        });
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
        column![caption("Repository setup", SMALL), mode].spacing(4),
        template_section,
        (dialog.mode == CreateMode::Clone).then(|| {
            column![
                input(
                    "Clone URL or local repository path",
                    &dialog.clone_url,
                    TextField::CloneUrl,
                    enabled
                ),
                caption("Cloned repositories keep their own project files.", SMALL),
            ]
            .spacing(4)
        }),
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

fn move_view<'a>(
    dialog: &'a MoveDialog,
    root: Option<&Path>,
    could_write: bool,
) -> Element<'a, Message> {
    let header = wizard_bar(dialog, could_write);
    let body = if let Some(result) = &dialog.result {
        move_result(result, dialog.draft.as_ref(), &dialog.rollback, could_write)
    } else if let Some(draft) = &dialog.draft
        && (dialog.applying || draft.confirmation.is_some())
    {
        review_apply_stage(dialog, draft, could_write)
    } else {
        let editing = !dialog.planning && !dialog.applying && !dialog.rollback.locked();
        match (dialog.stage(), dialog.draft.as_ref()) {
            (MoveStage::Impact, Some(draft)) => impact_stage(dialog, draft, editing, could_write),
            (MoveStage::Edits, Some(draft)) => edits_stage(dialog, draft, editing, could_write),
            _ => destination_stage(dialog, root, editing),
        }
    };
    column![header, body].spacing(12).width(Fill).into()
}

fn wizard_bar(dialog: &MoveDialog, could_write: bool) -> Element<'_, Message> {
    let current = dialog.stage();
    let editing = !dialog.planning
        && !dialog.applying
        && !dialog.rollback.locked()
        && dialog.result.is_none()
        && !dialog
            .draft
            .as_ref()
            .is_some_and(|draft| draft.confirmation.is_some());
    let has_draft = dialog.draft.is_some();
    let applicable = dialog.draft.as_ref().is_some_and(MoveDraft::applicable);
    let items = MoveStage::ALL.into_iter().map(move |stage| {
        let active = stage == current;
        let completed = stage.number() < current.number();
        let icon = if !active && completed {
            Icon::Confirm
        } else {
            stage_icon(stage)
        };
        let label = format!("{}. {}", stage.number(), stage.label());
        if active {
            return badge(icon, label, Tone::Accent);
        }
        let target = if !editing {
            None
        } else {
            match stage {
                MoveStage::Destination => Some(Manage::MoveStep(MoveStep::Destination)),
                MoveStage::Impact if has_draft => Some(Manage::MoveStep(MoveStep::Impact)),
                MoveStage::Edits if has_draft => Some(Manage::MoveStep(MoveStep::Edits)),
                MoveStage::ReviewApply if could_write && applicable => Some(Manage::ReviewApply),
                _ => None,
            }
        };
        match target {
            Some(message) => labeled_action(icon, label, CHIP_ICON, Face::Panel)
                .on_press(Message::Manage(message))
                .into(),
            None => badge(
                icon,
                label,
                if completed {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
            ),
        }
    });
    container(row(items).spacing(6).align_y(iced::Center).wrap())
        .padding([8, 10])
        .width(Fill)
        .style(surface)
        .into()
}

fn stage_icon(stage: MoveStage) -> Icon {
    match stage {
        MoveStage::Destination => Icon::Move,
        MoveStage::Impact => Icon::Conflict,
        MoveStage::Edits => Icon::Plan,
        MoveStage::ReviewApply => Icon::Review,
        MoveStage::Verification => Icon::Verify,
    }
}

fn route_header<'a>(plan: &'a Plan, editing: bool) -> Element<'a, Message> {
    container(
        column![
            inline_path(
                format!("Source: {}", plan.from.display()),
                tooltip::Position::Bottom
            ),
            inline_path(
                format!("Destination: {}", plan.to.display()),
                tooltip::Position::Bottom
            ),
            editing.then(|| {
                action(
                    Icon::Back,
                    "Change destination",
                    Some(Manage::MoveStep(MoveStep::Destination)),
                )
                .style(quiet)
            }),
        ]
        .spacing(4),
    )
    .padding([8, 10])
    .width(Fill)
    .style(surface)
    .into()
}

fn destination_stage<'a>(
    dialog: &'a MoveDialog,
    root: Option<&Path>,
    editing: bool,
) -> Element<'a, Message> {
    let from: Element<'a, Message> = dialog.from.as_ref().map_or_else(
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
    let destination: Element<'a, Message> = if dialog.rename {
        let parent = dialog.from.as_deref().and_then(Path::parent);
        column![
            parent.map(|parent| inline_path(
                format!("Parent folder: {}", parent.display()),
                tooltip::Position::Bottom
            )),
            input("New project name", &dialog.name, TextField::Name, editing),
        ]
        .spacing(8)
        .into()
    } else {
        let picker: Element<'a, Message> = if editing {
            pick_list(DestinationMode::ALL, Some(dialog.mode), |mode| {
                Message::Manage(Manage::DestinationMode(mode))
            })
            .text_size(SMALL)
            .text_line_height(PICKER_LINE)
            .padding([8, 8])
            .style(picker_style)
            .into()
        } else {
            caption(dialog.mode.to_string(), BODY).into()
        };
        let fields: Element<'a, Message> = match dialog.mode {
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
        column![picker, fields].spacing(8).into()
    };
    let preview = root
        .and_then(|root| dialog.preview_destination(root))
        .filter(|target| dialog.from.as_ref() != Some(target))
        .map(|target| {
            inline_path(
                format!("Target path: {}", target.display()),
                tooltip::Position::Bottom,
            )
        });
    let controls: Element<'a, Message> = if dialog.planning {
        status_line(
            Icon::Pending,
            "Generating plan (scanning references, Git worktrees, and agent data)…",
            BODY,
        )
    } else {
        row![
            action(Icon::Plan, "Generate plan", editing.then_some(Manage::Plan)).style(
                if dialog.draft.is_some() {
                    quiet
                } else {
                    primary
                }
            ),
            dialog.draft.as_ref().map(|_| {
                action(
                    Icon::Review,
                    "Return to impact",
                    editing.then_some(Manage::MoveStep(MoveStep::Impact)),
                )
                .style(primary)
            }),
        ]
        .spacing(8)
        .wrap()
        .into()
    };
    column![
        dialog.archive.then(|| caption(
            "Archive moves this project into the archive group using a full move plan, verification, and rollback journal.",
            BODY
        )),
        dialog
            .archive_notice
            .as_deref()
            .map(|note| notice("Archive destination", note)),
        from,
        destination,
        preview,
        caption(
            "Generate a plan to inspect risks, manual checks, and every file edit before anything moves.",
            SMALL
        ),
        dialog
            .error
            .as_ref()
            .map(|error| error_notice("Move operation failed", error)),
        controls,
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn impact_stage<'a>(
    dialog: &'a MoveDialog,
    draft: &'a MoveDraft,
    editing: bool,
    could_write: bool,
) -> Element<'a, Message> {
    let plan = &draft.data.plan;
    let summary = draft.impact_summary();
    let has_risks = summary.blockers > 0 || summary.has_work_risk || summary.has_process_check;
    let badges = row![
        badge(
            if summary.blockers > 0 {
                Icon::Error
            } else {
                Icon::Verify
            },
            plural(summary.blockers, "blocker", "blockers"),
            if summary.blockers > 0 {
                Tone::Danger
            } else {
                Tone::Success
            },
        ),
        summary
            .has_work_risk
            .then(|| badge(Icon::Work, "Work project", Tone::Warning)),
        summary.has_process_check.then(|| badge(
            Icon::Conflict,
            "Process check incomplete",
            Tone::Warning
        )),
        badge(
            Icon::Review,
            plural(summary.manual_checks, "manual check", "manual checks"),
            if summary.manual_checks > 0 {
                Tone::Warning
            } else {
                Tone::Neutral
            },
        ),
        badge(
            Icon::Editor,
            format!(
                "{}/{} file edits ({})",
                summary.included_file_edits,
                summary.file_edit_steps,
                plural(summary.included_replacements, "match", "matches")
            ),
            if summary.file_edit_steps > 0 {
                Tone::Accent
            } else {
                Tone::Neutral
            },
        ),
        (summary.relinks > 0).then(|| badge(
            Icon::References,
            plural(summary.relinks, "symlink", "symlinks"),
            Tone::Neutral,
        )),
        (summary.agent_data_moves > 0).then(|| badge(
            Icon::Agent,
            plural(
                summary.agent_data_moves,
                "agent data move",
                "agent data moves"
            ),
            Tone::Neutral,
        )),
        (summary.worktree_repairs > 0).then(|| badge(
            Icon::Git,
            plural(
                summary.worktree_repairs,
                "worktree repair",
                "worktree repairs"
            ),
            Tone::Neutral,
        )),
    ]
    .spacing(6)
    .align_y(iced::Center)
    .wrap();

    let blockers = column(
        plan.blockers
            .iter()
            .map(|problem| danger("Blocker", problem)),
    )
    .spacing(6);
    let automatic_note = if plan.steps.is_empty() {
        "No automatic steps are needed.".to_owned()
    } else {
        format!(
            "Automatic steps: {}, {} of {} selected ({}).",
            plural(summary.required_steps, "required step", "required steps"),
            summary.included_file_edits,
            plural(summary.file_edit_steps, "file edit", "file edits"),
            plural(summary.included_replacements, "replacement", "replacements"),
        )
    };
    let applicable = editing && could_write && draft.applicable();
    column![
        route_header(plan, editing),
        dialog
            .error
            .as_ref()
            .map(|error| error_notice("Move operation failed", error)),
        heading("Impact summary", SECTION),
        badges,
        heading("Risks and blockers", SECTION),
        (!has_risks).then(|| status_line(
            Icon::Verify,
            "No blockers or elevated risks detected.",
            SMALL
        )),
        (!plan.blockers.is_empty()).then_some(blockers),
        draft.data.work.then(|| notice(
            "Work project",
            "This plan affects a checkout with work remotes or unavailable remote information. Review risks, manual checks, and file edits carefully before applying.",
        )),
        draft
            .process_check
            .as_ref()
            .map(|check| process_check_notice(check, "", None, false)),
        heading(
            if summary.manual_checks > 0 {
                format!("Manual checks ({})", summary.manual_checks)
            } else {
                "Manual checks".to_owned()
            },
            SECTION
        ),
        manual_checks_list(draft.manual_checks()),
        separator(),
        caption(automatic_note, BODY),
        (!could_write).then(|| caption(
            "Wait for active project operations before applying a move.",
            SMALL
        )),
        row![
            action(
                Icon::Plan,
                "Inspect full edits",
                editing.then_some(Manage::MoveStep(MoveStep::Edits))
            )
            .style(outlined),
            action(
                Icon::Review,
                "Review and apply…",
                applicable.then_some(Manage::ReviewApply)
            )
            .style(primary),
            action(
                Icon::Refresh,
                "Regenerate plan",
                editing.then_some(Manage::Plan)
            )
            .style(quiet),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn edits_stage<'a>(
    dialog: &'a MoveDialog,
    draft: &'a MoveDraft,
    editing: bool,
    could_write: bool,
) -> Element<'a, Message> {
    let plan = &draft.data.plan;
    let summary = draft.impact_summary();
    let required_steps: Vec<Element<'a, Message>> = plan
        .steps
        .iter()
        .filter(|step| !matches!(step, Step::EditFile { .. }))
        .map(|step| {
            let label = step_label(step);
            let details = match step {
                Step::RepairWorktrees {
                    worktrees,
                    worktrees_before,
                    ..
                } if !worktrees_before.is_empty() => Some(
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
            container(column![heading(label, BODY), details].spacing(4))
                .padding([6, 8])
                .width(Fill)
                .style(surface)
                .into()
        })
        .collect();

    let file_edit_steps: Vec<Element<'a, Message>> = plan
        .steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            let Step::EditFile { edits, .. } = step else {
                return None;
            };
            let label = step_label(step);
            let mut choice = checkbox(draft.included[index]).label(label);
            if editing {
                choice = choice
                    .on_toggle(move |enabled| Message::Manage(Manage::ToggleFile(index, enabled)));
            }
            let edit_lines = column(edits.iter().map(|edit| {
                mono(display_error(format!(
                    "{}:{}   {} → {}",
                    edit.line, edit.column, edit.old, edit.new
                )))
                .into()
            }))
            .spacing(4);
            Some(
                container(
                    column![
                        row![
                            choice,
                            badge(
                                Icon::Editor,
                                plural(edits.len(), "edit", "edits"),
                                if draft.included[index] {
                                    Tone::Accent
                                } else {
                                    Tone::Neutral
                                }
                            ),
                        ]
                        .spacing(8)
                        .align_y(iced::Center)
                        .wrap(),
                        edit_lines,
                    ]
                    .spacing(6),
                )
                .padding([6, 8])
                .width(Fill)
                .style(surface)
                .into(),
            )
        })
        .collect();

    let applicable = editing && could_write && draft.applicable();
    column![
        route_header(plan, editing),
        dialog
            .error
            .as_ref()
            .map(|error| error_notice("Move operation failed", error)),
        (summary.blockers > 0 || summary.manual_checks > 0).then(|| {
            row![
                (summary.blockers > 0).then(|| badge(
                    Icon::Error,
                    plural(summary.blockers, "blocker", "blockers"),
                    Tone::Danger
                )),
                (summary.manual_checks > 0).then(|| badge(
                    Icon::Review,
                    plural(summary.manual_checks, "manual check", "manual checks"),
                    Tone::Warning
                )),
            ]
            .spacing(6)
            .align_y(iced::Center)
            .wrap()
        }),
        plan.steps
            .is_empty()
            .then(|| empty("No automatic steps are needed.", SMALL)),
        (!required_steps.is_empty()).then(|| {
            column![
                heading(
                    format!("Required steps ({})", required_steps.len()),
                    SECTION
                ),
                column(required_steps).spacing(6),
            ]
            .spacing(8)
        }),
        (!plan.steps.is_empty()).then(|| {
            let bulk_actions: Option<Element<'a, Message>> =
                (summary.file_edit_steps > 0 && editing).then(|| {
                    row![
                        action(
                            Icon::Confirm,
                            "Select all edits",
                            (summary.included_file_edits < summary.file_edit_steps)
                                .then_some(Manage::ToggleAllFiles(true))
                        )
                        .style(quiet),
                        action(
                            Icon::Close,
                            "Skip all edits",
                            (summary.included_file_edits > 0)
                                .then_some(Manage::ToggleAllFiles(false))
                        )
                        .style(quiet),
                    ]
                    .spacing(6)
                    .wrap()
                    .into()
                });
            let edits_body: Element<'a, Message> = if file_edit_steps.is_empty() {
                empty("No automatic file edits are needed.", SMALL)
            } else {
                column(file_edit_steps).spacing(8).into()
            };
            column![
                row![
                    heading(
                        format!(
                            "Full file edits ({} of {} selected · {})",
                            summary.included_file_edits,
                            summary.file_edit_steps,
                            plural(summary.included_replacements, "match", "matches")
                        ),
                        SECTION
                    ),
                    bulk_actions,
                ]
                .spacing(8)
                .align_y(iced::Center)
                .wrap(),
                edits_body,
            ]
            .spacing(8)
        }),
        (!could_write).then(|| caption(
            "Wait for active project operations before applying a move.",
            SMALL
        )),
        row![
            action(
                Icon::Back,
                "Back to impact",
                editing.then_some(Manage::MoveStep(MoveStep::Impact))
            )
            .style(quiet),
            action(
                Icon::Review,
                "Review and apply…",
                applicable.then_some(Manage::ReviewApply)
            )
            .style(primary),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn review_apply_stage<'a>(
    dialog: &'a MoveDialog,
    draft: &'a MoveDraft,
    could_write: bool,
) -> Element<'a, Message> {
    let plan = &draft.data.plan;
    let summary = draft.impact_summary();
    let selected_steps = column(
        plan.steps
            .iter()
            .enumerate()
            .filter(|(index, _)| draft.included[*index])
            .map(|(_, step)| {
                let text = match step {
                    Step::EditFile { edits, .. } => {
                        format!(
                            "{} ({})",
                            step_label(step),
                            plural(edits.len(), "edit", "edits")
                        )
                    }
                    _ => step_label(step),
                };
                mono(text).into()
            }),
    )
    .spacing(4);
    let controls: Element<'a, Message> = if dialog.applying {
        status_line(
            Icon::Verify,
            "Applying the plan and verifying the result…",
            BODY,
        )
    } else {
        row![
            action(
                Icon::Confirm,
                "Apply confirmed plan",
                (could_write && draft.can_confirm()).then_some(Manage::Apply)
            )
            .style(destructive),
            action(Icon::Back, "Back to plan", Some(Manage::CancelApply)).style(quiet),
        ]
        .spacing(8)
        .wrap()
        .into()
    };
    column![
        route_header(plan, false),
        heading("Review and apply", SECTION),
        row![
            badge(
                Icon::Plan,
                plural(summary.required_steps, "required step", "required steps"),
                Tone::Neutral,
            ),
            badge(
                Icon::Editor,
                format!(
                    "{} of {} selected",
                    summary.included_file_edits,
                    plural(summary.file_edit_steps, "file edit", "file edits")
                ),
                Tone::Accent,
            ),
            (summary.skipped_file_edits > 0).then(|| badge(
                Icon::Conflict,
                format!("{} skipped", summary.skipped_file_edits),
                Tone::Warning,
            )),
            (summary.manual_checks > 0).then(|| badge(
                Icon::Review,
                plural(summary.manual_checks, "manual check", "manual checks"),
                Tone::Warning,
            )),
        ]
        .spacing(6)
        .align_y(iced::Center)
        .wrap(),
        draft.data.work.then(|| notice(
            "Work project",
            "This plan affects a checkout with work remotes or unavailable remote information. Review the listed changes before applying.",
        )),
        (!draft.data.work).then(|| caption(
            "Apply the selected steps? ForgeBraid saves a journal for rollback.",
            BODY
        )),
        (summary.skipped_file_edits > 0).then(|| notice(
            "Skipped file edits",
            format!(
                "{} unchecked; those files will remain untouched and may still reference the old path.",
                plural(
                    summary.skipped_file_edits,
                    "file edit was",
                    "file edits were"
                )
            ),
        )),
        (summary.manual_checks > 0).then(|| notice(
            "Manual checks still required",
            format!(
                "{} cannot be applied automatically and must be handled by hand.",
                plural(summary.manual_checks, "manual check", "manual checks")
            ),
        )),
        draft
            .process_check
            .as_ref()
            .filter(|_| !dialog.applying)
            .map(|check| process_check_notice(
                check,
                "I stopped programs that may work in this folder (file sync, editors); apply anyway",
                Some(Manage::AcceptApplyProcessCheck),
                could_write,
            )),
        (!could_write).then(|| caption(
            "Wait for active project operations before applying a move.",
            SMALL
        )),
        controls,
        separator(),
        heading("Selected steps to apply", BODY),
        selected_steps,
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn manual_location(item: &Manual) -> String {
    display_error(if item.line == 0 && item.column == 0 {
        item.file.display().to_string()
    } else {
        format!("{}:{}:{}", item.file.display(), item.line, item.column)
    })
}

fn manual_checks_list<'a>(items: impl Iterator<Item = &'a Manual>) -> Element<'a, Message> {
    let mut items = items.peekable();
    if items.peek().is_none() {
        return empty("No manual checks recorded.", SMALL);
    }
    column(items.map(|item| {
        container(
            column![
                heading(manual_location(item), 13),
                caption(display_error(&item.reason), SMALL),
                (!item.excerpt.is_empty()).then(|| mono(display_error(&item.excerpt))),
            ]
            .spacing(4),
        )
        .padding([6, 8])
        .width(Fill)
        .style(surface)
        .into()
    }))
    .spacing(8)
    .into()
}

fn plural(count: usize, singular: &'static str, plural: &'static str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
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
    draft: Option<&'a MoveDraft>,
    rollback: &'a Rollback,
    could_write: bool,
) -> Element<'a, Message> {
    let rolled_back = matches!(rollback.result, Some(Ok(_)));
    let verified = result.verification.is_ok();
    let manual_count = draft.map_or(0, |draft| draft.manual_checks().count());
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
            badge(
                if rolled_back {
                    Icon::Rollback
                } else if verified {
                    Icon::Verify
                } else {
                    Icon::Error
                },
                if rolled_back {
                    "Rolled back"
                } else if verified {
                    "Verified"
                } else {
                    "Needs attention"
                },
                if rolled_back {
                    Tone::Neutral
                } else if verified {
                    Tone::Success
                } else {
                    Tone::Danger
                },
            ),
        ]
        .spacing(8)
        .align_y(iced::Center)
        .wrap(),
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
        (!rolled_back).then(|| {
            row![
                badge(
                    if result.verification.problems.is_empty() {
                        Icon::Verify
                    } else {
                        Icon::Error
                    },
                    plural(result.verification.problems.len(), "problem", "problems"),
                    if result.verification.problems.is_empty() {
                        Tone::Success
                    } else {
                        Tone::Danger
                    },
                ),
                badge(
                    Icon::References,
                    plural(
                        result.verification.remaining_references.len(),
                        "remaining reference",
                        "remaining references"
                    ),
                    if result.verification.remaining_references.is_empty() {
                        Tone::Success
                    } else {
                        Tone::Warning
                    },
                ),
                (manual_count > 0).then(|| badge(
                    Icon::Review,
                    plural(manual_count, "manual check", "manual checks"),
                    Tone::Warning,
                )),
            ]
            .spacing(6)
            .align_y(iced::Center)
            .wrap()
        }),
        (!rolled_back && verified && manual_count == 0).then(|| status_line(
            Icon::Verify,
            "Destination, Git state, worktrees, and references verified.",
            SMALL
        )),
        (!rolled_back && !result.verification.problems.is_empty()).then_some(problems),
        (!rolled_back && !result.verification.remaining_references.is_empty())
            .then_some(references),
        draft
            .filter(|_| !rolled_back && manual_count > 0)
            .map(|draft| {
                column![
                    heading("Manual checks to finish", BODY),
                    manual_checks_list(draft.manual_checks()),
                ]
                .spacing(6)
            }),
        separator(),
        heading("Journal rollback", SECTION),
        rollback_status(rollback, could_write),
        (!rolled_back).then(|| {
            action(
                Icon::Rollback,
                "Roll back this move…",
                (!rollback.locked() && could_write)
                    .then(|| Manage::ReviewRollback(result.journal.dir.clone())),
            )
            .style(outlined)
        }),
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn manual_location_omits_zero_line_and_column_for_folder_level_checks() {
        let folder_item = Manual {
            file: PathBuf::from("/tmp/projects/demo"),
            line: 0,
            column: 0,
            reason: "synced folder".into(),
            excerpt: String::new(),
        };
        assert_eq!(manual_location(&folder_item), "/tmp/projects/demo");

        let file_item = Manual {
            file: PathBuf::from("/tmp/projects/demo/Cargo.lock"),
            line: 12,
            column: 5,
            reason: "lock file".into(),
            excerpt: "path = ...".into(),
        };
        assert_eq!(
            manual_location(&file_item),
            "/tmp/projects/demo/Cargo.lock:12:5"
        );
    }

    #[test]
    fn plural_formats_singular_and_plural_counts() {
        assert_eq!(plural(0, "blocker", "blockers"), "0 blockers");
        assert_eq!(plural(1, "blocker", "blockers"), "1 blocker");
        assert_eq!(plural(3, "blocker", "blockers"), "3 blockers");
    }
}
