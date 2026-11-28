use std::path::{Path, PathBuf};

use iced::alignment::Vertical;
use iced::widget::{checkbox, column, container, pick_list, row, space, tooltip};
use iced::{Element, Fill, Font};

use crate::app::{
    App, DiscardTarget, EDITOR_INPUT, ListField, Message, Pending, Settings,
    SettingsMessage as Edit, TextField, ToggleField,
};
use crate::theme::ThemeChoice;

use super::design::*;

pub(super) fn view<'a>(app: &App, draft: &'a Settings) -> Element<'a, Message> {
    if let Some(target) = draft.discard {
        let close_window = matches!(target, DiscardTarget::Window(_));
        return container(
            column![
                row![
                    Icon::Conflict.draw(TITLE, |theme| theme.extended_palette().warning.base.color),
                    heading("Discard unsaved settings?", TITLE)
                ]
                .spacing(8)
                .align_y(Vertical::Center),
                caption(
                    if close_window {
                        "Your settings edits will be lost when the window closes."
                    } else {
                        "Your settings edits will be lost when you leave Settings."
                    },
                    BODY,
                ),
                row![
                    action(Icon::Back, "Keep editing")
                        .style(primary)
                        .on_press(Message::Settings(Edit::KeepEditing)),
                    action(
                        Icon::Remove,
                        if close_window {
                            "Discard and close"
                        } else {
                            "Discard changes"
                        }
                    )
                    .style(destructive)
                    .on_press(Message::Settings(Edit::Discard)),
                ]
                .spacing(8),
            ]
            .spacing(12)
            .padding(24),
        )
        .center(Fill)
        .into();
    }

    let config = &draft.config;
    let path = draft
        .path
        .as_deref()
        .map_or_else(|| "No config path".into(), path_text);
    let edit = draft.editable();
    let idle = draft.pending == Pending::Idle;
    let reference_roots = config.reference_roots.as_ref();
    let project_hint = app.root_override().map(|path| {
        inline_path(
            format!("This launch uses --root {}", path.display()),
            tooltip::Position::Bottom,
        )
    });
    let theme = pick_list(
        ThemeChoice::options(app.theme_file.is_some()),
        Some(app.theme_choice),
        Message::Theme,
    )
    .text_size(SMALL)
    .text_line_height(PICKER_LINE)
    .style(picker_style)
    .padding([8, 8]);
    let body = column![
        group("Appearance", row![heading("Theme", BODY), theme]
            .spacing(12).align_y(Vertical::Center).into()),
        group("Editor and terminal", column![
            field(draft, "Editor command", "editor", "Use $VISUAL or $EDITOR", &draft.editor, TextField::Editor),
            caption("Use {path} as a whole argument to place the path. Otherwise ForgeBraid appends it.", SMALL),
            checkbox(config.editor_in_terminal.unwrap_or(config.editor.is_none()))
                .label("Open editor in terminal")
                .text_size(BODY)
                .on_toggle_maybe(edit.then_some(|enabled| Message::Settings(Edit::Toggle(ToggleField::EditorInTerminal, enabled)))),
            issues(draft, "editor_in_terminal"),
            field(draft, "Terminal command", "terminal", "kitty", &draft.terminal, TextField::Terminal),
            caption("Use {dir}, {title} and {class} as whole arguments. ForgeBraid appends the command to run.", SMALL),
            field(draft, "Tmux socket", "tmux_socket", "Default socket", config.tmux_socket.as_deref().unwrap_or(""), TextField::TmuxSocket),
            checkbox(config.launch_via_shell())
                .label("Launch agents through an interactive shell")
                .text_size(BODY)
                .on_toggle_maybe(edit.then_some(|enabled| Message::Settings(Edit::Toggle(ToggleField::LaunchViaShell, enabled)))),
        ].spacing(8).into()),
        group("Catalogue", column![
            path_field(draft, "Projects folder", "projects_root", "Default projects folder", config.projects_root.as_deref(), TextField::ProjectsRoot),
            project_hint,
            list(draft, "Personal remotes", "personal_remotes", "Host or host/owner, e.g. github.com/alice", ListField::PersonalRemotes, config.personal_remotes.iter().cloned()),
        ].spacing(12).into()),
        group("Reference search", column![
            checkbox(reference_roots.is_none())
                .label("Use default reference locations")
                .text_size(BODY)
                .on_toggle_maybe(edit.then_some(|enabled| Message::Settings(Edit::Toggle(ToggleField::DefaultReferenceRoots, enabled)))),
            reference_roots.map(|roots| list(draft, "Reference locations", "reference_roots", "Path to a folder or file", ListField::ReferenceRoots, roots.iter().map(PathBuf::as_path).map(path_text))),
        ].spacing(8).into()),
        group("ForgeBraid builds", column![
            path_field(draft, "Source folder", "source_dir", "Source used for this build", config.source_dir.as_deref(), TextField::SourceDir),
            field(draft, "Upstream remote", "upstream_remote", "Default upstream", config.upstream_remote.as_deref().unwrap_or(""), TextField::UpstreamRemote),
        ].spacing(12).into()),
    ].spacing(16);
    column![
        container(
            row![
                heading("Settings", TITLE),
                space::horizontal(),
                header_action(Icon::Rollback, "Revert")
                    .on_press_maybe(idle.then_some(Message::Settings(Edit::Revert))),
                header_action(Icon::Back, "Cancel").on_press_maybe(
                    (draft.pending != Pending::Saving).then_some(Message::Settings(Edit::Cancel))
                ),
                header_action(Icon::Save, "Save")
                    .style(primary_header)
                    .on_press_maybe(draft.can_save().then_some(Message::Settings(Edit::Save))),
            ]
            .spacing(8)
            .align_y(Vertical::Center)
        )
        .width(Fill)
        .padding([8, 16])
        .style(surface),
        separator(),
        scroll_area(
            container(
                column![
                    inline_path(path, tooltip::Position::Bottom),
                    match draft.pending {
                        Pending::Idle => None,
                        Pending::Loading =>
                            Some(status_line(Icon::Pending, "Loading settings…", BODY)),
                        Pending::Saving =>
                            Some(status_line(Icon::Pending, "Saving settings…", BODY)),
                    },
                    draft
                        .error
                        .as_ref()
                        .map(|error| error_notice("Config file", error)),
                    draft.changed_on_disk.then(|| action(
                        Icon::Refresh,
                        "Reload and keep my edits"
                    )
                    .on_press_maybe(idle.then_some(Message::Settings(Edit::ReloadKeepEdits)))),
                    draft
                        .validation_error
                        .as_ref()
                        .map(|error| error_notice("Settings check failed", error)),
                    (!edit && idle && draft.path.is_some()).then(|| caption(
                        "Check the config file, then select Revert to reload it.",
                        SMALL
                    )),
                    (draft.pending != Pending::Loading).then_some(body),
                ]
                .spacing(16)
            )
            .padding(24)
            .width(Fill)
            .max_width(760)
        )
        .width(Fill)
        .height(Fill),
    ]
    .height(Fill)
    .into()
}

fn group<'a>(label: &'static str, body: Element<'a, Message>) -> Element<'a, Message> {
    column![separator(), heading(label, SECTION), body]
        .spacing(8)
        .width(Fill)
        .into()
}

fn path_text(path: &Path) -> String {
    path.display().to_string()
}

fn path_field<'a>(
    draft: &'a Settings,
    label: &'static str,
    key: &'static str,
    placeholder: &'static str,
    value: Option<&Path>,
    field_kind: TextField,
) -> Element<'a, Message> {
    field(
        draft,
        label,
        key,
        placeholder,
        &value.map(path_text).unwrap_or_default(),
        field_kind,
    )
}

fn field<'a>(
    draft: &'a Settings,
    label: &'static str,
    key: &'static str,
    placeholder: &'static str,
    value: &str,
    field: TextField,
) -> Element<'a, Message> {
    let mut entry = input(placeholder, value).font(Font::MONOSPACE);
    if matches!(field, TextField::Editor) {
        entry = entry.id(EDITOR_INPUT);
    }
    if draft.editable() {
        entry = entry.on_input(move |value| Message::Settings(Edit::Text(field, value)));
    }
    column![heading(label, BODY), entry, issues(draft, key)]
        .spacing(4)
        .into()
}

fn list<'a>(
    draft: &'a Settings,
    label: &'static str,
    key: &'static str,
    placeholder: &'static str,
    field: ListField,
    items: impl Iterator<Item = String>,
) -> Element<'a, Message> {
    let edit = draft.editable();
    let rows = column(items.enumerate().map(|(index, value)| {
        let mut entry = input(placeholder, &value).font(Font::MONOSPACE);
        if edit {
            entry = entry.on_input(move |value| Message::Settings(Edit::Item(field, index, value)));
        }
        row![
            entry,
            action(Icon::Remove, "Remove")
                .on_press_maybe(edit.then_some(Message::Settings(Edit::Remove(field, index)))),
        ]
        .spacing(8)
        .align_y(Vertical::Center)
        .into()
    }))
    .spacing(4);
    column![
        row![
            heading(label, BODY),
            space::horizontal(),
            action(Icon::Stage, "Add")
                .on_press_maybe(edit.then_some(Message::Settings(Edit::Add(field)))),
        ]
        .align_y(Vertical::Center),
        caption(placeholder, SMALL),
        rows,
        issues(draft, key),
    ]
    .spacing(4)
    .into()
}

fn issues<'a>(draft: &'a Settings, key: &'static str) -> Element<'a, Message> {
    column(draft.problems_for(key).map(|problem| {
        container(
            row![
                Icon::Conflict.draw(BODY, |theme| Tone::Warning.pair(theme).text),
                mono(problem),
            ]
            .spacing(8)
            .align_y(Vertical::Center),
        )
        .padding([4, 8])
        .width(Fill)
        .style(|theme| {
            let pair = Tone::Warning.pair(theme);
            container::Style::default()
                .background(pair.color)
                .color(pair.text)
        })
        .into()
    }))
    .spacing(4)
    .into()
}
