use iced::widget::{checkbox, column, tooltip};
use iced::{Element, Fill};

use crate::app::Message;
use crate::management::Message as Manage;
use crate::project_actions::display_error;
use crate::removal::{Dialog, Message as Remove};

use super::design::*;
use super::management::process_check_notice;
use super::project::reference_results;

pub(super) fn view(dialog: &Dialog, could_write: bool) -> Element<'_, Message> {
    let review = dialog.review.as_ref();
    let plan = review.map(|review| &review.plan);
    let idle = dialog.idle();
    column![
        inline_path(dialog.path.display().to_string(), tooltip::Position::Bottom),
        caption("ForgeBraid moves this folder to the system trash. Agent data stored outside this folder stays in place.", BODY),
        dialog.changed.then(|| notice("Removal plan changed", "Review the updated plan before continuing.")),
        dialog.error.as_ref().map(|error| error_notice("Could not remove project", error)),
        (dialog.planning || dialog.removing).then(|| status_line(
            Icon::Pending,
            if dialog.planning { "Checking the project and its references…" } else { "Checking the plan again and moving the folder to the system trash…" },
            BODY,
        )),
        plan.filter(|plan| !plan.blockers.is_empty()).map(|plan| {
            error_notice("Removal blocked", display_error(plan.blockers.join("\n")))
        }),
        plan.filter(|plan| !plan.warnings.is_empty()).map(|plan| {
            notice("Warnings", display_error(plan.warnings.join("\n")))
        }),
        review.map(|review| column![
            heading("Incoming references", SECTION),
            (!review.references.references.is_empty()).then(|| caption("These references stay in place and may break after removal.", BODY)),
            reference_results(&review.references),
        ].spacing(8)),
        plan.filter(|plan| plan.work).map(|_| {
            let confirmation = checkbox(dialog.confirmed_work).label("I confirm removal of this work project.");
            if idle {
                confirmation.on_toggle(|confirmed| message(Remove::ConfirmWork(confirmed)))
            } else {
                confirmation
            }
        }),
        dialog.process_check.as_ref().map(|check| process_check_notice(
            check,
            "I stopped programs that may work in this folder (file sync, editors); remove anyway",
            Some(|accepted| Manage::Removal(Remove::AcceptProcessCheck(accepted))),
            idle,
        )),
        (!could_write).then(|| caption("Wait for active scans and project operations before removing this folder.", SMALL)),
        review.map(|_| action(Icon::Remove, "Move to system trash")
            .style(destructive)
            .on_press_maybe((could_write && dialog.can_remove()).then_some(message(Remove::Trash)))),
        idle.then(|| action(Icon::Refresh, "Refresh plan").on_press(message(Remove::Plan))),
    ]
    .spacing(12)
    .width(Fill)
    .into()
}

fn message(message: Remove) -> Message {
    Message::Manage(Manage::Removal(message))
}
