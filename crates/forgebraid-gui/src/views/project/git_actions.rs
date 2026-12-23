use std::borrow::Cow;
use std::path::Path;

use forgebraid_core::git::GitState;
use forgebraid_core::git_ops::DiffScope;
use iced::widget::scrollable::Direction;
use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, pick_list, row, rule, text, text_editor, tooltip};
use iced::{Element, Fill, Font};

use crate::app::{DIFF_SCROLL, Message, ProjectMessage};
use crate::project_actions::{
    Confirmation, ConfirmationAction, Diff, GitAction, NetworkAction, ProjectActivity,
    display_diff_header, is_diff_file_header, stage_file, unstage_file,
};

use super::{action_button, git_tools};
use crate::catalogue::remote_address;
use crate::views::design::*;
use forgebraid_core::remote::Ownership;

pub(super) fn panel<'a>(
    path: &'a Path,
    git: &'a GitState,
    activity: &'a ProjectActivity,
    projects: &[forgebraid_core::Project],
) -> Element<'a, Message> {
    let ready = activity.git_busy.is_none();
    let enabled = ready && activity.confirmation.is_none();
    let git_button = |icon, label, action| {
        action_button(
            path,
            icon,
            label,
            enabled.then_some(ProjectMessage::Git(action)),
        )
    };
    let feedback = activity.git_result.as_ref().map(|result| match result {
        Ok(message) => caption(message.as_str(), SMALL).into(),
        Err(error) => error_notice("Git action failed", error.as_str()),
    });
    let nav = git_tools::nav(path, activity, enabled);
    let pending = activity
        .git_busy
        .map(|action| status_line(Icon::Pending, format!("Still running: {action}…"), SMALL));
    if let Some(view) = activity.tools.view.as_deref() {
        return column![
            nav,
            pending,
            feedback,
            activity
                .confirmation
                .as_ref()
                .map(|confirmation| confirmation_view(path, confirmation, ready)),
            git_tools::details(path, git, activity, view, enabled, projects),
        ]
        .spacing(8)
        .into();
    }
    let mut editor = text_editor(&activity.commit_message)
        .placeholder("Commit message")
        .height(84)
        .size(BODY)
        .padding(8)
        .style(editor_style);
    if enabled {
        let path = path.to_owned();
        editor = editor.on_action(move |action| {
            Message::Project(path.clone(), ProjectMessage::EditCommit(action))
        });
    }

    column![
        nav,
        row![
            git_button(
                Icon::Diff,
                "Unstaged diff",
                GitAction::Diff(DiffScope::Unstaged)
            ),
            git_button(
                Icon::Diff,
                "Staged diff",
                GitAction::Diff(DiffScope::Staged)
            ),
            git_button(
                Icon::Fetch,
                "Fetch",
                GitAction::Network(NetworkAction::Fetch)
            ),
            git_button(
                Icon::Pull,
                "Pull (fast-forward only)",
                GitAction::Network(NetworkAction::Pull)
            ),
        ]
        .spacing(8)
        .wrap(),
        pending,
        feedback,
        activity.diff.as_ref().map(|(scope, diff)| diff_view(
            path,
            *scope,
            diff,
            activity.diff_file
        )),
        separator(),
        changed_files(path, activity, enabled),
        separator(),
        heading("Commit", SECTION),
        editor,
        activity.confirmation.is_none().then(|| action_button(
            path,
            Icon::Commit,
            "Commit",
            (enabled && git.status.is_some() && !activity.commit_message.text().trim().is_empty())
                .then_some(ProjectMessage::PrepareCommit),
        )
        .style(primary)),
        match &activity.confirmation {
            Some(confirmation) => confirmation_view(path, confirmation, ready),
            None => push_controls(path, git, activity, enabled),
        },
    ]
    .spacing(8)
    .into()
}

fn patch_label(name: &str) -> Cow<'_, str> {
    match name.char_indices().rev().nth(14) {
        Some((offset, last)) => Cow::Owned(format!("…{}", &name[offset + last.len_utf8()..])),
        None => Cow::Borrowed(name),
    }
}

fn diff_view<'a>(
    path: &Path,
    scope: DiffScope,
    diff: &'a Diff,
    selected: Option<usize>,
) -> Element<'a, Message> {
    let body: Element<'_, Message> = if diff.text.is_empty() {
        empty("No changes in this diff.", SMALL)
    } else {
        let file = selected.and_then(|index| diff.files.get(index));
        let patch = file.map_or(diff.text.as_str(), |file| &diff.text[file.range.clone()]);
        let entries = std::iter::once((None, "All files")).chain(
            diff.files
                .iter()
                .enumerate()
                .map(|(index, file)| (Some(index), file.name.as_str())),
        );
        let files = column(entries.map(|(index, name)| {
            let face = Face::Panel.selected(selected == index);
            let file = button(
                row![
                    (if index.is_some() {
                        Icon::File
                    } else {
                        Icon::All
                    })
                    .draw(BODY, move |theme| face.foreground(theme)),
                    container(mono_text(patch_label(name)).wrapping(Wrapping::None))
                        .width(Fill)
                        .clip(true),
                ]
                .spacing(6)
                .height(Fill)
                .align_y(iced::Center),
            )
            .width(Fill)
            .height(28)
            .padding([0, 8])
            .clip(true)
            .style(move |theme, status| face.button(theme, status))
            .on_press(Message::Project(
                path.to_owned(),
                ProjectMessage::SelectDiffFile(index),
            ));
            with_hint(file, mono_text(name), tooltip::Position::Right)
        }))
        .width(Fill);
        let file_list = (!diff.files.is_empty()).then(|| {
            container(scroll_area(files).height(Fill))
                .width(154)
                .height(256)
                .style(surface)
        });
        row![
            file_list,
            (!diff.files.is_empty()).then(|| rule::vertical(1).style(rule::weak)),
            diff_content(patch, 256),
        ]
        .width(Fill)
        .height(256)
        .into()
    };
    column![
        row![
            heading(
                match scope {
                    DiffScope::Unstaged => "Unstaged diff",
                    DiffScope::Staged => "Staged diff",
                },
                SECTION
            )
            .width(Fill),
            action_button(
                path,
                Icon::Close,
                "Close diff",
                Some(ProjectMessage::CloseDiff)
            ),
        ]
        .spacing(8)
        .align_y(iced::alignment::Vertical::Center),
        body,
    ]
    .spacing(4)
    .into()
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Line {
    Added,
    Removed,
    Hunk,
    Context,
}

fn diff_runs(diff: &str) -> Vec<(Line, Cow<'_, str>)> {
    let mut runs = Vec::new();
    let mut hunk_columns = 0;
    let mut start = 0;
    let mut end = 0;
    let mut current = Line::Context;
    for line in diff.split_inclusive('\n') {
        let tone = if line.starts_with("@@") {
            hunk_columns = line.bytes().take_while(|&byte| byte == b'@').count() - 1;
            Line::Hunk
        } else if is_diff_file_header(line) {
            hunk_columns = 0;
            Line::Context
        } else if line
            .as_bytes()
            .get(..hunk_columns)
            .is_some_and(|prefix| prefix.contains(&b'+'))
        {
            Line::Added
        } else if line
            .as_bytes()
            .get(..hunk_columns)
            .is_some_and(|prefix| prefix.contains(&b'-'))
        {
            Line::Removed
        } else {
            Line::Context
        };
        let display_header = (hunk_columns == 0)
            .then(|| display_diff_header(line.strip_suffix('\n').unwrap_or(line)))
            .flatten();
        if (tone != current || display_header.is_some()) && start < end {
            runs.push((current, Cow::Borrowed(&diff[start..end])));
            start = end;
        }
        current = tone;
        end += line.len();
        if let Some(mut header) = display_header {
            if line.ends_with('\n') {
                header.push('\n');
            }
            runs.push((tone, Cow::Owned(header)));
            start = end;
        }
    }
    if start < end {
        runs.push((current, Cow::Borrowed(&diff[start..end])));
    }
    runs
}

pub(super) fn diff_content(diff: &str, height: u32) -> Element<'_, Message> {
    let runs = diff_runs(diff);
    let body = column(runs.into_iter().map(|(line, content)| {
        let content = match content {
            Cow::Borrowed(text) => Cow::Borrowed(text.strip_suffix('\n').unwrap_or(text)),
            Cow::Owned(mut text) => {
                if text.ends_with('\n') {
                    text.pop();
                }
                Cow::Owned(text)
            }
        };
        let content = if content.contains('\t') {
            Cow::Owned(content.replace('\t', "→   "))
        } else {
            content
        };
        container(
            text(content)
                .font(Font::MONOSPACE)
                .size(SMALL)
                .line_height(1.4)
                .wrapping(Wrapping::None),
        )
        .padding([0, 8])
        .width(iced::Shrink)
        .style(move |theme| {
            let pair = match line {
                Line::Added => Tone::Success.pair(theme),
                Line::Removed => Tone::Danger.pair(theme),
                Line::Hunk => Tone::Accent.pair(theme),
                Line::Context => theme.extended_palette().background.base,
            };
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
        })
        .into()
    }))
    .width(iced::Shrink);
    scroll_area(body)
        .id(DIFF_SCROLL)
        .direction(Direction::Both {
            vertical: scrollbar(),
            horizontal: scrollbar(),
        })
        .width(Fill)
        .height(height)
        .into()
}

fn changed_files<'a>(
    path: &Path,
    activity: &'a ProjectActivity,
    enabled: bool,
) -> Element<'a, Message> {
    let list = activity.files.as_ref().map(|result| match result {
        Ok(files) if files.is_empty() => empty("No changed files.", SMALL),
        Ok(files) => column(files.iter().map(|file| {
            let name = file.original_path.as_ref().map_or_else(
                || file.path.clone(),
                |original| format!("{original} → {}", file.path),
            );
            let file_button = |icon, label, action: GitAction| {
                action_button(
                    path,
                    icon,
                    label,
                    enabled.then_some(ProjectMessage::Git(action)),
                )
            };
            let tracked = file.kind != forgebraid_core::git::ChangeKind::Untracked;
            let unstaged = tracked && file.unstaged != '.';
            let staged = tracked && file.staged != '.';
            let file_name = if unstaged || staged {
                let scope = if unstaged {
                    DiffScope::Unstaged
                } else {
                    DiffScope::Staged
                };
                let content = container(mono_text(name.clone()).wrapping(Wrapping::None))
                    .width(Fill)
                    .clip(true);
                let select = button(content)
                    .style(quiet)
                    .padding([4, 0])
                    .width(Fill)
                    .on_press_maybe(enabled.then(|| {
                        Message::Project(
                            path.to_owned(),
                            ProjectMessage::Git(GitAction::FileDiff(scope, file.clone())),
                        )
                    }));
                with_hint(
                    select,
                    mono_text(format!("View diff · {name}")),
                    tooltip::Position::Bottom,
                )
            } else {
                inline_path(name, tooltip::Position::Bottom)
            };
            row![
                mono(format!("{}{}", file.staged, file.unstaged)).width(28),
                file_name,
                (unstaged && staged).then(|| file_button(
                    Icon::Diff,
                    "Staged diff",
                    GitAction::FileDiff(DiffScope::Staged, file.clone())
                )),
                (!crate::project_actions::deleted_in_worktree(file)).then(|| action_button(
                    path,
                    Icon::Editor,
                    "Edit",
                    enabled.then(|| ProjectMessage::EditFile(path.join(&file.raw_path))),
                )),
                stage_file(file).map(|action| file_button(Icon::Stage, "Stage", action)),
                unstage_file(file).map(|action| file_button(Icon::Unstage, "Unstage", action)),
            ]
            .align_y(iced::alignment::Vertical::Center)
            .spacing(8)
            .width(Fill)
            .into()
        }))
        .spacing(4)
        .into(),
        Err(error) => error_notice("Could not list changed files", error.as_str()),
    });
    let load = action_button(
        path,
        if activity.files.is_some() {
            Icon::Refresh
        } else {
            Icon::All
        },
        if activity.files.is_some() {
            "Refresh changed files"
        } else {
            "List changed files"
        },
        enabled.then_some(ProjectMessage::Git(GitAction::ChangedFiles)),
    );
    column![
        row![heading("Changed files", BODY).width(Fill), load].align_y(iced::Center),
        activity
            .files
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .filter(|files| !files.is_empty())
            .map(|_| caption("Select a tracked file to view its diff.", SMALL)),
        list
    ]
    .spacing(4)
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
        Icon::Push,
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
            .text_size(SMALL)
            .text_line_height(PICKER_LINE)
            .style(picker_style)
            .padding([8, 8])
        }),
        button,
    ]
    .spacing(8)
    .wrap()
    .into()
}

fn confirmation_view<'a>(
    path: &Path,
    confirmation: &'a Confirmation,
    ready: bool,
) -> Element<'a, Message> {
    let (summary, body, icon, label): (_, Element<'_, Message>, _, _) = match &confirmation.action {
        ConfirmationAction::Tool(tool) => git_tools::confirmation(path,tool),
        ConfirmationAction::WorkNetwork(action) => (
            format!("{} from a work project?", action.label()),
            caption("This action may contact a remote with a work address or unavailable remote information.", BODY).into(),
            if matches!(action, NetworkAction::Fetch) { Icon::Fetch } else { Icon::Pull },
            "Confirm work remote",
        ),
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
            .spacing(4);
            let label = if push.is_work() {
                "Confirm work push"
            } else {
                "Confirm push"
            };
            (
                format!("Push {branch} at {head} to {}?", target.remote),
                destinations.into(),
                Icon::Push,
                label,
            )
        }
        ConfirmationAction::Commit(target) => {
            let branch = target.revision.branch.as_deref().unwrap_or("Detached HEAD");
            let head = target.revision.head.as_deref().unwrap_or("unborn");
            (
                format!("Commit the staged changes on {branch} at {head}?"),
                mono(target.message.as_str()).into(),
                Icon::Commit,
                "Confirm commit",
            )
        }
    };
    column![
        heading(summary, BODY),
        body,
        row![
            action_button(
                path,
                icon,
                label,
                ready.then_some(ProjectMessage::ConfirmGit(confirmation.id))
            )
            .style(primary),
            action_button(path, Icon::Close, "Cancel", Some(ProjectMessage::CancelGit)),
        ]
        .spacing(8),
    ]
    .spacing(8)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_patch_labels_keep_the_end_of_the_filename() {
        assert_eq!(patch_label("one.rs"), "one.rs");
        assert_eq!(patch_label("src/東京/abcdefghijk.rs"), "…abcdefghijk.rs");
        assert_eq!(patch_label("src/東京/abcdefghij.rs"), "…/abcdefghij.rs");
    }

    #[test]
    fn patch_rows_have_a_finite_visible_width_in_a_two_axis_scroll_area() {
        use iced::advanced::{layout, renderer::Headless, widget::Tree};
        use iced::{Renderer, Size};
        let renderer = iced::futures::executor::block_on(Renderer::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .unwrap();
        let mut patch = diff_content("@@ -1 +1 @@\n-old\n+new\n", 256);
        let mut tree = Tree::new(patch.as_widget());
        let limits = layout::Limits::new(Size::ZERO, Size::new(700.0, 256.0));
        let area = patch.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let rows = &area.children()[0];
        assert_eq!(rows.children().len(), 3);
        for row in rows.children() {
            let size = row.size();
            assert!(
                size.width.is_finite() && size.width > 16.0 && size.height > 0.0,
                "{size:?}"
            );
        }
    }

    #[test]
    fn combined_hunks_read_both_prefix_columns() {
        let diff = concat!(
            "diff --cc conflict.txt\n",
            "@@@ -1,4 -1,4 +1,4 @@@\n",
            "--old\n",
            " +from one parent\n",
            "- absent from one parent\n",
            "  context + with - markers\n",
            "diff --git a/next b/next\n",
            "--- a/next\n",
            "+++ b/next\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
        );
        let runs: Vec<_> = diff_runs(diff)
            .into_iter()
            .filter(|(line, _)| *line != Line::Context)
            .collect();
        assert_eq!(
            runs,
            [
                (Line::Hunk, "@@@ -1,4 -1,4 +1,4 @@@\n".into()),
                (Line::Removed, "--old\n".into()),
                (Line::Added, " +from one parent\n".into()),
                (Line::Removed, "- absent from one parent\n".into()),
                (Line::Hunk, "@@ -1 +1 @@\n".into()),
                (Line::Removed, "-old\n".into()),
                (Line::Added, "+new\n".into()),
            ]
        );
    }
}
