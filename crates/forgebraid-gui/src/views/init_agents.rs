use std::path::Path;

use forgebraid_core::agents::Agent;
use iced::widget::{checkbox, column, container, row, space};
use iced::{Element, Fill};

use crate::app::{App, InitMessage, InitPhase, Message};

use super::design::*;

pub(super) fn action_for(app: &App, path: &Path) -> Element<'static, Message> {
    action(Icon::Agent, "Initialize AI agent…")
        .style(primary)
        .on_press_maybe(
            app.can_initialize_agents(path)
                .then(|| Message::InitAgents(InitMessage::Open(path.to_owned()))),
        )
        .into()
}

pub(super) fn dialog(app: &App) -> Element<'_, Message> {
    let dialog = app.init_dialog.as_ref().expect("initialization dialog");
    let writing = matches!(dialog.phase, InitPhase::Writing);
    let confirming_work = matches!(dialog.phase, InitPhase::Review(_, Some(_)));
    let choices =
        column(Agent::ALL.into_iter().map(|agent| {
            checkbox(dialog.agents.contains(&agent))
                .label(agent.name())
                .text_size(BODY)
                .on_toggle_maybe((!writing && !confirming_work).then_some(move |enabled| {
                    Message::InitAgents(InitMessage::Toggle(agent, enabled))
                }))
                .into()
        }))
        .spacing(8);
    let plan: Element<'_, Message> = match &dialog.phase {
        InitPhase::Choosing if dialog.agents.is_empty() => {
            caption("Choose at least one agent.", BODY).into()
        }
        InitPhase::Choosing => space::vertical().height(0).into(),
        InitPhase::Planning => status_line(Icon::Pending, "Preparing the plan…", BODY),
        InitPhase::Writing => status_line(Icon::Pending, "Initializing AI agents…", BODY),
        InitPhase::Review(preview, _) => {
            let plan = &preview.plan;
            let ignore = plan.path.join(".gitignore");
            let files = plan
                .files
                .iter()
                .filter(|file| !preview.extends_gitignore || **file != ignore);
            column![
                paths("Create files", files, &plan.path),
                preview
                    .extends_gitignore
                    .then(|| heading("Extend .gitignore", BODY)),
                paths("Create folders", plan.folders.iter(), &plan.path),
                paths("Keep existing", plan.kept.iter(), &plan.path),
            ]
            .spacing(8)
            .into()
        }
    };
    let confirm = match &dialog.phase {
        InitPhase::Review(_, Some(_)) => Some((
            "Confirm initialization",
            InitMessage::ConfirmWork(dialog.id),
        )),
        InitPhase::Review(_, None) => Some((
            if dialog.work {
                "Continue"
            } else {
                "Confirm initialization"
            },
            InitMessage::Confirm(dialog.id),
        )),
        _ => None,
    };
    let content = column![
        heading("Initialize AI agent", TITLE),
        heading(dialog.name.as_str(), SECTION),
        mono(dialog.path.display().to_string()),
        separator(),
        choices,
        separator(),
        scroll_area(
            column![
                plan,
                dialog
                    .error
                    .as_deref()
                    .map(|error| error_notice("Agent initialization", error)),
            ]
            .spacing(8)
        )
        .height(Fill),
        confirming_work.then(|| notice(
            "Initialize a work project?",
            format!(
                "This writes files into the work repository for {}. Nothing is committed.",
                dialog.name
            ),
        )),
        row![
            space::horizontal(),
            action(Icon::Close, "Cancel")
                .on_press_maybe((!writing).then_some(Message::InitAgents(InitMessage::Cancel))),
            dialog
                .error
                .is_some()
                .then(|| action(Icon::Refresh, "Review plan again")
                    .on_press(Message::InitAgents(InitMessage::ReviewAgain))),
            confirm.map(|(label, message)| action(Icon::Confirm, label)
                .style(primary)
                .on_press(Message::InitAgents(message))),
        ]
        .spacing(8)
        .wrap(),
    ]
    .spacing(12);
    container(
        container(content)
            .padding(20)
            .width(Fill)
            .max_width(600)
            .height(Fill)
            .max_height(520)
            .style(surface),
    )
    .padding(16)
    .center(Fill)
    .into()
}

fn paths<'a>(
    label: &'static str,
    paths: impl Iterator<Item = &'a std::path::PathBuf>,
    project: &Path,
) -> Option<Element<'a, Message>> {
    let mut paths = paths.peekable();
    paths.peek()?;
    Some(
        column![
            heading(label, BODY),
            column(paths.map(|path| {
                mono(
                    path.strip_prefix(project)
                        .unwrap_or(path)
                        .display()
                        .to_string(),
                )
                .into()
            }))
            .spacing(2),
        ]
        .spacing(4)
        .into(),
    )
}
