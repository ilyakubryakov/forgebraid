use std::path::Path;

use forgebraid_core::git::GitState;
use forgebraid_core::git_ops::DiffScope;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{column, pick_list, row, scrollable, text, text_editor};
use iced::{Element, Fill, Font};

use crate::app::{DIFF_SCROLL, Message, ProjectMessage};
use crate::project_actions::{
    Confirmation, ConfirmationAction, GitAction, ProjectActivity, stage_file, unstage_file,
};

use super::{action_button, caption, heading, mono, section};
use crate::catalogue::remote_address;
use crate::views::notice;
use forgebraid_core::remote::Ownership;

pub(super) fn panel<'a>(
    path: &Path,
    git: &'a GitState,
    activity: &'a ProjectActivity,
) -> Element<'a, Message> {
    let ready = activity.git_busy.is_none();
    let enabled = ready && activity.confirmation.is_none();
    let git_button =
        |label, action| action_button(path, label, enabled.then_some(ProjectMessage::Git(action)));
    let feedback = activity.git_result.as_ref().map(|result| match result {
        Ok(message) => caption(message.as_str(), 13).into(),
        Err(error) => notice("Git action failed", error.as_str()),
    });
    let mut editor = text_editor(&activity.commit_message)
        .placeholder("Commit message")
        .height(84)
        .size(14);
    if enabled {
        let path = path.to_owned();
        editor = editor.on_action(move |action| {
            Message::Project(path.clone(), ProjectMessage::EditCommit(action))
        });
    }

    section(
        "Git actions",
        column![
            row![
                git_button("Unstaged diff", GitAction::Diff(DiffScope::Unstaged)),
                git_button("Staged diff", GitAction::Diff(DiffScope::Staged)),
                git_button("Fetch", GitAction::Fetch),
                git_button("Pull (fast-forward only)", GitAction::Pull),
            ]
            .spacing(6)
            .wrap(),
            activity
                .git_busy
                .map(|action| caption(format!("Still running: {action}…"), 13)),
            feedback,
            activity
                .diff
                .as_ref()
                .map(|(scope, diff)| diff_view(path, *scope, diff)),
            changed_files(path, activity, enabled),
            editor,
            action_button(
                path,
                "Commit",
                (enabled
                    && git.status.is_some()
                    && !activity.commit_message.text().trim().is_empty())
                .then_some(ProjectMessage::PrepareCommit),
            ),
            match &activity.confirmation {
                Some(confirmation) => confirmation_view(path, confirmation, ready),
                None => push_controls(path, git, activity, enabled),
            },
        ]
        .spacing(9)
        .into(),
    )
}

fn diff_view<'a>(path: &Path, scope: DiffScope, diff: &'a str) -> Element<'a, Message> {
    let body: Element<'_, Message> = if diff.is_empty() {
        caption("No changes in this diff.", 13).into()
    } else {
        scrollable(
            text(diff)
                .font(Font::MONOSPACE)
                .size(12)
                .wrapping(Wrapping::None),
        )
        .id(DIFF_SCROLL)
        .direction(Direction::Both {
            vertical: Scrollbar::default(),
            horizontal: Scrollbar::default(),
        })
        .width(Fill)
        .height(260)
        .into()
    };
    column![
        row![
            heading(
                match scope {
                    DiffScope::Unstaged => "Unstaged diff",
                    DiffScope::Staged => "Staged diff",
                },
                14,
            )
            .width(Fill),
            action_button(path, "Close diff", Some(ProjectMessage::CloseDiff)),
        ]
        .spacing(6)
        .align_y(iced::alignment::Vertical::Center),
        body,
    ]
    .spacing(5)
    .into()
}

fn changed_files<'a>(
    path: &Path,
    activity: &'a ProjectActivity,
    enabled: bool,
) -> Element<'a, Message> {
    let list = activity.files.as_ref().map(|result| match result {
        Ok(files) if files.is_empty() => caption("No changed files.", 13).into(),
        Ok(files) => column(files.iter().map(|file| {
            let name = file.original_path.as_ref().map_or_else(
                || file.path.clone(),
                |original| format!("{original} → {}", file.path),
            );
            let file_button = |label, action: Option<GitAction>| {
                action_button(
                    path,
                    label,
                    action.filter(|_| enabled).map(ProjectMessage::Git),
                )
            };
            row![
                mono(format!("{}{}", file.staged, file.unstaged)),
                mono(name).width(Fill),
                file_button("Stage", stage_file(file)),
                file_button("Unstage", unstage_file(file)),
            ]
            .align_y(iced::alignment::Vertical::Center)
            .spacing(6)
            .wrap()
            .into()
        }))
        .spacing(4)
        .into(),
        Err(error) => notice("Could not list changed files", error.as_str()),
    });
    let load = action_button(
        path,
        if activity.files.is_some() {
            "Refresh changed files"
        } else {
            "List changed files"
        },
        enabled.then_some(ProjectMessage::Git(GitAction::ChangedFiles)),
    );
    column![heading("Changed files", 14), load, list]
        .spacing(5)
        .into()
}

fn push_controls<'a>(
    path: &Path,
    git: &'a GitState,
    activity: &'a ProjectActivity,
    enabled: bool,
) -> Element<'a, Message> {
    let options: Vec<_> = git
        .remotes
        .iter()
        .filter(|_| git.remotes_known)
        .map(|remote| remote.name.clone())
        .collect();
    let status = git.status.as_ref();
    let upstream = status.and_then(|status| status.upstream.as_deref());
    let default_remote = upstream
        .and_then(|upstream| {
            options
                .iter()
                .filter(|name| {
                    upstream
                        .strip_prefix(name.as_str())
                        .is_some_and(|suffix| suffix.starts_with('/'))
                })
                .max_by_key(|name| name.len())
        })
        .or_else(|| options.iter().find(|name| name.as_str() == "origin"))
        .or_else(|| options.first());
    let remote = activity
        .push_remote
        .as_ref()
        .filter(|name| options.contains(name))
        .or(default_remote);
    let can_push =
        enabled && status.is_some_and(|status| status.branch.is_some() && status.head.is_some());
    let button = action_button(
        path,
        "Push…",
        remote
            .filter(|_| can_push)
            .map(|name| ProjectMessage::PreparePush(name.clone())),
    );
    let path = path.to_owned();
    row![
        (!options.is_empty()).then(|| {
            pick_list(options.clone(), remote.cloned(), move |remote| {
                Message::Project(path.clone(), ProjectMessage::SelectPushRemote(remote))
            })
            .text_size(13)
            .padding([5, 8])
        }),
        button,
    ]
    .spacing(7)
    .wrap()
    .into()
}

fn confirmation_view<'a>(
    path: &Path,
    confirmation: &'a Confirmation,
    ready: bool,
) -> Element<'a, Message> {
    let (summary, body, label): (_, Element<'_, Message>, _) = match &confirmation.action {
        ConfirmationAction::Push(push) => {
            let target = &push.target;
            let branch = target.revision.branch.as_deref().unwrap_or("Detached HEAD");
            let head = target.revision.head.as_deref().unwrap_or_default();
            let destinations = column(push.destinations.iter().map(|route| {
                let address = remote_address(&route.url);
                if route.ownership == Ownership::Work {
                    notice("Work destination", address)
                } else {
                    mono(address).into()
                }
            }))
            .spacing(3);
            let label = if push.is_work() {
                "Confirm work push"
            } else {
                "Confirm push"
            };
            (
                format!("Push {branch} at {head} to {}?", target.remote),
                destinations.into(),
                label,
            )
        }
        ConfirmationAction::Commit(target) => {
            let branch = target.revision.branch.as_deref().unwrap_or("Detached HEAD");
            let head = target.revision.head.as_deref().unwrap_or("unborn");
            (
                format!("Commit the staged changes on {branch} at {head}?"),
                mono(target.message.as_str()).into(),
                "Confirm commit",
            )
        }
    };
    column![
        heading(summary, 14),
        body,
        row![
            action_button(
                path,
                label,
                ready.then_some(ProjectMessage::ConfirmGit(confirmation.id))
            ),
            action_button(path, "Cancel", Some(ProjectMessage::CancelGit)),
        ]
        .spacing(6),
    ]
    .spacing(6)
    .into()
}
