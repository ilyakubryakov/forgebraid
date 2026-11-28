use std::path::{Path, PathBuf};

use iced::alignment::Vertical;
use iced::widget::{checkbox, column, container, pick_list, row, scrollable, space};
use iced::{Element, Fill, Font};

use crate::app::{
    App, EDITOR_INPUT, ListField, Message, Settings, SettingsMessage as Edit, TextField,
    ToggleField,
};
use crate::theme::ThemeChoice;

use super::design::*;

pub(super) fn view<'a>(app: &App, draft: &'a Settings) -> Element<'a, Message> {
    let config = &draft.config;
    let path = draft
        .path
        .as_deref()
        .map_or_else(|| "No config path".into(), path_text);
    let edit = draft.editable();
    let reference_roots = config.reference_roots.as_ref();
    let project_hint = app
        .root_override()
        .map(|path| mono(format!("This launch uses --root {}", path.display())));
    let theme = pick_list(
        ThemeChoice::options(app.theme_file.is_some()),
        Some(app.theme_choice),
        Message::Theme,
    )
    .text_size(SMALL)
    .padding([4, 8]);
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
                action("Revert").on_press(Message::Settings(Edit::Revert)),
                action("Cancel").on_press(Message::Settings(Edit::Cancel)),
                action("Save")
                    .style(primary)
                    .on_press_maybe(draft.can_save().then_some(Message::Settings(Edit::Save))),
            ]
            .spacing(8)
            .align_y(Vertical::Center)
        )
        .width(Fill)
        .padding([8, 16])
        .style(surface),
        separator(),
        scrollable(
            container(
                column![
                    mono(path),
                    draft
                        .error
                        .as_ref()
                        .map(|error| notice("Config file", error)),
                    (!edit && draft.path.is_some()).then(|| caption(
                        "Check the config file, then select Revert to reload it.",
                        SMALL
                    )),
                    body,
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
            action("Remove")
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
            action("Add").on_press_maybe(edit.then_some(Message::Settings(Edit::Add(field)))),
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
    column(
        draft
            .problems
            .iter()
            .filter(|problem| problem.key == key)
            .map(|problem| {
                container(
                    iced::widget::text(&problem.message)
                        .font(Font::MONOSPACE)
                        .size(SMALL)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                )
                .padding([4, 8])
                .width(Fill)
                .style(|theme| {
                    let pair = Tone::Danger.pair(theme);
                    container::Style::default()
                        .background(pair.color)
                        .color(pair.text)
                })
                .into()
            }),
    )
    .spacing(4)
    .into()
}
