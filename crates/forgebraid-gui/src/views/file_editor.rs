use std::path::Path;

use iced::highlighter;
use iced::widget::{column, container, row, text_editor, tooltip};
use iced::{Element, Fill, Font, Theme};

use crate::app::{EditorDestination, FileEditor, FileMessage as Edit, FilePending, Message};

use super::design::*;

pub(super) fn view(editor: &FileEditor, dark: bool) -> Element<'_, Message> {
    if let Some(destination) = &editor.discard {
        let (detail, confirm) = match destination {
            EditorDestination::Reload => (
                "Reload the file from disk and discard your edits.",
                "Discard and reload",
            ),
            EditorDestination::Window(..) => (
                "Your edits will be lost when ForgeBraid closes.",
                "Discard and close",
            ),
            EditorDestination::Close | EditorDestination::Navigate(_) => (
                "Your edits will be lost when you leave this file.",
                "Discard changes",
            ),
        };
        return container(
            column![
                heading("Discard unsaved file edits?", TITLE),
                inline_path(editor.path.display().to_string(), tooltip::Position::Bottom),
                caption(detail, BODY),
                row![
                    action(Icon::Back, "Keep editing")
                        .style(primary)
                        .on_press(Message::File(Edit::KeepEditing)),
                    action(Icon::Remove, confirm)
                        .style(destructive)
                        .on_press(Message::File(Edit::Discard)),
                ]
                .spacing(8),
            ]
            .padding(24)
            .spacing(12),
        )
        .center(Fill)
        .into();
    }

    let idle = editor.pending == FilePending::Idle;
    let read_only = editor.file.as_ref().is_some_and(|file| file.read_only);
    let contents: Option<Element<'_, Message>> = editor.file.as_ref().map(|file| {
        let syntax_theme = if dark {
            highlighter::Theme::Base16Mocha
        } else {
            highlighter::Theme::InspiredGitHub
        };
        let draft = text_editor(&editor.content)
            .highlight(syntax(&editor.path, &file.text), syntax_theme)
            .font(Font::MONOSPACE)
            .size(BODY)
            .padding(12)
            .style(editor_style)
            .height(Fill)
            .on_action(|action| Message::File(Edit::Edit(action)));
        if let Some(disk) = &editor.comparison {
            row![
                column![heading("Your draft", BODY), draft]
                    .width(Fill)
                    .spacing(4),
                column![
                    heading("Disk version at comparison", BODY),
                    text_editor(disk)
                        .font(Font::MONOSPACE)
                        .size(BODY)
                        .padding(12)
                        .style(editor_style)
                        .height(Fill)
                        .on_action(|action| Message::File(Edit::CompareEdit(action))),
                ]
                .width(Fill)
                .spacing(4),
            ]
            .spacing(8)
            .height(Fill)
            .into()
        } else {
            draft.into()
        }
    });
    column![
        container(
            column![
                row![
                    heading("Editor", SECTION),
                    editor
                        .dirty
                        .then(|| badge(Icon::Dirty, "Modified", Tone::Warning)),
                    inline_path(editor.path.display().to_string(), tooltip::Position::Bottom),
                ]
                .align_y(iced::Center)
                .spacing(8)
                .width(Fill),
                row![
                    action(Icon::Save, "Save (Ctrl+S)")
                        .style(primary)
                        .on_press_maybe(editor.can_save().then_some(Message::File(Edit::Save))),
                    action(
                        Icon::Rollback,
                        if editor.changed_on_disk || editor.file.is_none() {
                            "Reload"
                        } else {
                            "Revert"
                        }
                    )
                    .on_press_maybe(
                        (idle && !editor.opening_external).then_some(Message::File(Edit::Revert))
                    ),
                    action(Icon::Terminal, "Open in external editor").on_press_maybe(
                        (idle && !editor.opening_external && !editor.confirm_external)
                            .then_some(Message::File(Edit::External))
                    ),
                    action(Icon::Close, if cfg!(target_os = "macos") {
                        "Close editor (Cmd+W)"
                    } else {
                        "Close editor (Ctrl+W)"
                    }).on_press_maybe(
                        (editor.pending != FilePending::Saving)
                            .then_some(Message::File(Edit::Close))
                    ),
                ]
                .spacing(6)
                .wrap(),
            ]
            .spacing(8)
        )
        .padding([8, 12])
        .style(surface)
        .width(Fill),
        separator(),
        container(
            column![
                read_only.then(|| notice(
                    "Read-only file",
                    "This file cannot be replaced safely (read-only, hard-linked or in a read-only folder); open it in the external editor"
                )),
                editor
                    .file
                    .as_ref()
                    .filter(|file| file.target != editor.path)
                    .map(|file| {
                        inline_path(
                            format!("Resolved path: {}", file.target.display()),
                            tooltip::Position::Bottom,
                        )
                    }),
                editor.conflict_detail.as_ref().map(|detail| {
                    column![
                        notice("File changed on disk", detail),
                        row![
                            action(Icon::Copy, "Save my version as a copy")
                                .style(primary)
                                .on_press_maybe(
                                    editor.can_save_copy().then_some(Message::File(Edit::SaveCopy))
                                ),
                            action(
                                Icon::Diff,
                                if editor.comparison.is_some() { "Close comparison" } else { "Compare" }
                            ).on_press_maybe(editor.can_resolve_conflict().then_some(Message::File(
                                if editor.comparison.is_some() { Edit::CloseCompare } else { Edit::Compare }
                            ))),
                        ]
                        .spacing(8)
                        .wrap(),
                        editor.saved_copy.as_ref().map(|path| {
                            notice("Copy saved", path.display().to_string())
                        }),
                    ]
                    .spacing(4)
                }),
                editor
                    .error
                    .as_ref()
                    .map(|error| error_notice("Editor", error)),
                editor
                    .external_notice
                    .as_ref()
                    .map(|message| notice("External editor", message)),
                editor.confirm_external.then(|| column![
                    notice("Work project", "Open this file in the external editor?"),
                    row![
                        action(Icon::Confirm, "Confirm")
                            .style(primary)
                            .on_press(Message::File(Edit::ConfirmExternal)),
                        action(Icon::Close, "Cancel").on_press(Message::File(Edit::CancelExternal)),
                    ]
                    .spacing(8),
                ]
                .spacing(4)),
                match editor.pending {
                    FilePending::Loading => Some(status_line(Icon::Pending, "Loading file…", BODY)),
                    FilePending::Comparing =>
                        Some(status_line(Icon::Pending, "Loading disk version…", BODY)),
                    FilePending::Saving => Some(status_line(Icon::Pending, "Saving file…", BODY)),
                    FilePending::Idle if editor.opening_external =>
                        Some(status_line(Icon::Pending, "Opening external editor…", BODY)),
                    FilePending::Idle => None,
                },
                contents,
            ]
            .spacing(8)
        )
        .padding(8)
        .width(Fill)
        .height(Fill),
    ]
    .height(Fill)
    .width(Fill)
    .into()
}

fn syntax(path: &Path, text: &str) -> &'static str {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("md" | "markdown") => "md",
        Some("toml") => "toml",
        Some("json" | "jsonc") => "json",
        Some("yaml" | "yml") => "yaml",
        Some("rs") => "rs",
        Some("fish") => "fish",
        Some("sh" | "bash" | "zsh" | "ksh" | "dash") => "sh",
        _ if matches!(
            name,
            ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile"
        ) =>
        {
            "sh"
        }
        _ => text
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("#!"))
            .and_then(|command| {
                command
                    .split_whitespace()
                    .find_map(|word| match word.rsplit('/').next()? {
                        "fish" => Some("fish"),
                        "sh" | "bash" | "zsh" | "ksh" | "dash" => Some("sh"),
                        _ => None,
                    })
            })
            .unwrap_or("txt"),
    }
}

pub(super) fn dark(theme: Option<Theme>, system: iced::theme::Mode) -> bool {
    theme.map_or(system == iced::theme::Mode::Dark, |theme| {
        iced::theme::palette::is_dark(theme.palette().background)
    })
}
