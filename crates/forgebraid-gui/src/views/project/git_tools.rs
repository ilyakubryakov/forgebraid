use std::path::Path;

use forgebraid_core::{
    agents::Agent,
    git::GitState,
    git_tools::{Change, LOCK_REASON},
    review::{Outcome, Target},
};
use iced::widget::{column, row, tooltip};
use iced::{Element, Fill};

use super::{action_button, git_actions::diff_content};
use crate::app::{Message, ProjectMessage};
use crate::project_actions::{
    GitAction, ProjectActivity, display_error,
    git_tools::{Confirmation, Query, Request, View},
};
use crate::views::design::*;

pub(super) fn nav<'a>(
    path: &Path,
    activity: &ProjectActivity,
    enabled: bool,
) -> Element<'a, Message> {
    let active = activity.tools.view.as_deref();
    let button = |icon, label: &'static str, query: Option<Query>, selected| {
        let action = query.map_or(GitAction::ChangedFiles, GitAction::Tool);
        action_button(
            path,
            icon,
            label,
            enabled.then_some(ProjectMessage::Git(action)),
        )
        .style(if selected { outlined } else { quiet })
    };
    row![
        button(Icon::Diff, "Changes", None, active.is_none()),
        button(
            Icon::Journal,
            "History",
            Some(Query::History),
            matches!(active, Some(View::History(_) | View::Patch(..)))
        ),
        button(
            Icon::Git,
            "Branches",
            Some(Query::Branches),
            matches!(active, Some(View::Branches(_)))
        ),
        button(
            Icon::NestedRepo,
            "Worktrees",
            Some(Query::Worktrees),
            matches!(active, Some(View::Worktrees(_)))
        ),
        button(
            Icon::Save,
            "Stashes",
            Some(Query::Stashes),
            matches!(active, Some(View::Stashes(_)))
        ),
        button(
            Icon::Review,
            "Reviews",
            Some(Query::Reviews),
            matches!(active, Some(View::Reviews(_) | View::Report(..)))
        ),
    ]
    .spacing(4)
    .wrap()
    .into()
}

pub(super) fn details<'a>(
    path: &'a Path,
    git: &'a GitState,
    activity: &'a ProjectActivity,
    view: &'a View,
    enabled: bool,
    projects: &[forgebraid_core::Project],
) -> Element<'a, Message> {
    let read = move |icon, label: &'static str, query| {
        action_button(
            path,
            icon,
            label,
            enabled.then_some(ProjectMessage::Git(GitAction::Tool(query))),
        )
    };
    let ready = enabled && git.status.is_some();
    let change = move |icon, label: &'static str, change: Change, available| {
        action_button(
            path,
            icon,
            label,
            (ready && available).then_some(ProjectMessage::PrepareTool(Request::Change(change))),
        )
    };
    let clean = git.status.as_ref().is_some_and(|s| s.changes.is_clean());
    let tools = &activity.tools;
    let reviewer = tools.reviewer.unwrap_or(Agent::Codex);
    let select_reviewer = || {
        column![
            row![
                caption("Reviewer", SMALL),
                row(Agent::ALL.into_iter().map(|agent| {
                    action_button(
                        path,
                        Icon::Agent,
                        agent.name(),
                        enabled.then_some(ProjectMessage::Reviewer(agent)),
                    )
                    .style(if reviewer == agent { outlined } else { quiet })
                    .into()
                }))
                .spacing(4)
                .wrap(),
            ]
            .spacing(8)
            .align_y(iced::Center)
            .wrap(),
            input("Review series (defaults to branch)", &tools.series).on_input(move |value| {
                Message::Project(path.to_owned(), ProjectMessage::ReviewSeries(value))
            }),
        ]
        .spacing(4)
    };
    let review = move |label: &'static str, target: Target, available| {
        action_button(
            path,
            Icon::Review,
            label,
            (ready && available).then_some(ProjectMessage::PrepareTool(Request::Review(
                reviewer,
                target,
                tools.series.clone(),
            ))),
        )
    };
    match view {
        View::History(records) => column![
            heading("Recent commits", SECTION),
            records.is_empty().then(|| empty("No commits yet.", BODY)),
            column(records.iter().map(|entry| {
                row![
                    mono(&entry.id[..8]),
                    caption(&entry.date, SMALL),
                    inline_path(display_error(&entry.subject), tooltip::Position::Bottom),
                    read(Icon::Diff, "Show patch", Query::Patch(entry.id.clone())),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            }))
            .spacing(4),
        ]
        .spacing(8)
        .into(),
        View::Patch(id, patch) => column![
            row![
                read(Icon::Back, "History", Query::History),
                mono(id).width(Fill)
            ]
            .spacing(8)
            .align_y(iced::Center),
            select_reviewer(),
            review("Review commit…", Target::Commit(id.clone()), true),
            if patch.is_empty() {
                empty("No patch for this commit.", BODY)
            } else {
                diff_content(patch, 380)
            },
        ]
        .spacing(8)
        .into(),
        View::Branches(branches) => column![
            heading("Local branches", SECTION),
            (!clean).then(|| caption(
                "Save or stash your changes before switching branches.",
                BODY
            )),
            row![
                input("New branch name", &tools.branch).on_input(move |value| Message::Project(
                    path.to_owned(),
                    ProjectMessage::BranchInput(value)
                )),
                change(
                    Icon::New,
                    "Create and switch…",
                    Change::NewBranch(tools.branch.clone()),
                    clean && !tools.branch.trim().is_empty()
                ),
            ]
            .spacing(8)
            .align_y(iced::Center),
            column(branches.iter().map(|branch| {
                row![
                    inline_path(&branch.name, tooltip::Position::Bottom),
                    mono(&branch.head[..8]),
                    branch
                        .current
                        .then(|| badge(Icon::Git, "Current", Tone::Success)),
                    (!branch.current).then(|| change(
                        Icon::Git,
                        "Switch…",
                        Change::Switch {
                            name: branch.name.clone(),
                            head: branch.head.clone()
                        },
                        clean
                    )),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            }))
            .spacing(4),
        ]
        .spacing(8)
        .into(),
        View::Worktrees(list) => column![
            heading("Worktrees", SECTION),
            caption(
                "Protect a linked checkout from pruning. External locks stay in place.",
                SMALL
            ),
            caption(
                "Included commits may still have local edits in the linked checkout.",
                SMALL
            ),
            column(list.iter().map(|tree| {
                let lock = tree.lock.as_deref();
                let can_open = enabled
                    && tree.path != path
                    && projects.iter().any(|project| project.path == tree.path);

                let can_lock =
                    !tree.main && !tree.prunable && (lock.is_none() || lock == Some(LOCK_REASON));
                row![
                    column![
                        heading(tree.branch.as_deref().unwrap_or("Detached HEAD"), BODY),
                        inline_path(tree.path.display().to_string(), tooltip::Position::Bottom),
                        lock.map(|reason| caption(
                            format!("Locked  {}", display_error(reason)),
                            SMALL
                        )),
                    ]
                    .width(Fill),
                    tree.main
                        .then(|| badge(Icon::Project, "Main", Tone::Neutral)),
                    tree.included_in_primary.then(|| badge(
                        Icon::Verify,
                        "In main checkout",
                        Tone::Neutral
                    )),
                    tree.prunable
                        .then(|| badge(Icon::Conflict, "Prunable", Tone::Warning)),
                    can_lock.then(|| change(
                        Icon::Verify,
                        if lock.is_some() {
                            "Unlock…"
                        } else {
                            "Protect…"
                        },
                        Change::Lock {
                            path: tree.path.clone(),
                            locked: lock.is_none()
                        },
                        true
                    )),
                    can_open.then(|| action(Icon::Project, "Open")
                        .on_press(Message::OpenRecent(tree.path.clone()))),
                    icon_action(
                        Icon::Copy,
                        "Copy worktree path",
                        Message::CopyPath(tree.path.clone()),
                        28.0,
                        Face::Workspace
                    ),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            }))
            .spacing(12),
        ]
        .spacing(8)
        .into(),

        View::Stashes(list) => column![
            heading("Stashes", SECTION),
            caption(
                "Save tracked changes. Apply to a clean checkout and keep the original stash.",
                SMALL
            ),
            row![
                input("Optional stash message", &tools.stash).on_input(move |value| {
                    Message::Project(path.to_owned(), ProjectMessage::StashInput(value))
                }),
                change(
                    Icon::Save,
                    "Save stash…",
                    Change::SaveStash(tools.stash.clone()),
                    git.status
                        .as_ref()
                        .is_some_and(|s| s.changes.conflicted == 0
                            && (s.changes.unstaged > 0 || s.changes.staged > 0))
                ),
            ]
            .spacing(8)
            .align_y(iced::Center),
            list.is_empty().then(|| empty("No saved stashes.", BODY)),
            column(list.iter().map(|entry| {
                row![
                    mono(&entry.id[..8]),
                    caption(&entry.date, SMALL),
                    inline_path(display_error(&entry.subject), tooltip::Position::Bottom),
                    change(
                        Icon::Rollback,
                        "Apply…",
                        Change::ApplyStash(entry.id.clone()),
                        clean
                    ),
                ]
                .spacing(8)
                .align_y(iced::Center)
                .into()
            }))
            .spacing(4),
        ]
        .spacing(8)
        .into(),
        View::Reviews(list) => {
            let head = git.status.as_ref().and_then(|s| s.head.as_ref());
            column![
                heading("Independent review", SECTION),
                caption(
                    "Choose a reviewer other than the author. Each series allows three rounds.",
                    BODY
                ),
                select_reviewer(),
                row![
                    head.map(|id| review(
                        "Review latest commit…",
                        Target::Commit(id.clone()),
                        true
                    )),
                    review(
                        "Review uncommitted changes…",
                        Target::Uncommitted,
                        !clean && head.is_some()
                    ),
                ]
                .spacing(8)
                .wrap(),
                separator(),
                heading("Review history", BODY),
                list.is_empty()
                    .then(|| empty("No reviews for this project.", SMALL)),
                column(list.iter().rev().map(|record| {
                    row![
                        heading(record.reviewer.name(), BODY),
                        inline_path(
                            format!(
                                "{} · {} · round {}",
                                display_error(&record.series),
                                record.target.describe(),
                                record.cycle
                            ),
                            tooltip::Position::Bottom
                        ),
                        (record.outcome == Outcome::Failed).then(|| badge(
                            Icon::Error,
                            "Failed",
                            Tone::Danger
                        )),
                        read(Icon::Review, "Report", Query::Report(record.id.clone())),
                    ]
                    .spacing(8)
                    .align_y(iced::Center)
                    .into()
                }))
                .spacing(4),
            ]
            .spacing(8)
            .into()
        }
        View::Report(record, text) => column![
            read(Icon::Back, "Reviews", Query::Reviews),
            heading(
                format!("{} · round {}", record.reviewer.name(), record.cycle),
                SECTION
            ),
            caption(record.target.describe(), SMALL),
            inline_path(
                record.report.display().to_string(),
                tooltip::Position::Bottom
            ),
            (record.outcome == Outcome::Failed)
                .then(|| notice("Review failed", "See the reviewer output below.")),
            mono(text),
        ]
        .spacing(8)
        .into(),
    }
}

pub(super) fn confirmation<'a>(
    path: &Path,
    action: &Confirmation,
) -> (String, Element<'a, Message>, Icon, &'static str) {
    let (summary, description, icon, label) = match &action.request {
        Request::Change(Change::NewBranch(name)) => (
            format!("Create and switch to {name}?"),
            "Create a local branch at the current commit.",
            Icon::Git,
            "Create and switch",
        ),
        Request::Change(Change::Switch { name, head }) => (
            format!("Switch to {name} at {head}?"),
            "Replace tracked files with the selected branch contents.",
            Icon::Git,
            "Switch branch",
        ),
        Request::Change(Change::Lock { path, locked }) => (
            format!(
                "{} {}?",
                if *locked { "Protect" } else { "Unlock" },
                path.display()
            ),
            "This changes Git worktree metadata.",
            Icon::Verify,
            if *locked { "Protect" } else { "Unlock" },
        ),
        Request::Change(Change::SaveStash(message)) => (
            format!("Stash tracked changes? {message}"),
            "Git saves staged and unstaged tracked changes, then removes them from the working tree. Untracked files stay in place.",
            Icon::Save,
            "Save stash",
        ),
        Request::Change(Change::ApplyStash(id)) => (
            format!("Apply stash {id}?"),
            "Conflicts may require manual resolution. The saved stash stays in the list.",
            Icon::Rollback,
            "Apply stash",
        ),
        Request::Review(agent, target, _) => (
            format!("Send {} to {} for review?", target.describe(), agent.name()),
            if *target == Target::Uncommitted {
                "The external reviewer can read the repository copy, including untracked files. Check that the provider may receive all of this content."
            } else {
                "The external reviewer can read the repository copy and its history. Check that the provider may receive this content."
            },
            Icon::Review,
            "Request review",
        ),
    };
    let affected = action.files.as_ref().map(|files| {
        let tracked_only = matches!(action.request, Request::Change(Change::SaveStash(_)));
        let rows = column(
            files
                .iter()
                .filter(|file| {
                    !tracked_only || file.kind != forgebraid_core::git::ChangeKind::Untracked
                })
                .map(|file| {
                    mono(format!(
                        "{}{}  {}",
                        file.staged,
                        file.unstaged,
                        display_error(&file.path)
                    ))
                    .into()
                }),
        );
        scroll_area(rows).height(112)
    });
    let body = column![
        action.work.then(|| notice(
            "Work project",
            "This checkout has work remotes or unknown destinations."
        )),
        mono(path.display().to_string()),
        caption(description, BODY),
        affected,
    ]
    .spacing(8);
    (summary, body.into(), icon, label)
}
