use std::path::Path;

use iced::alignment::Vertical;
use iced::widget::{checkbox, column, combo_box, container, pick_list, row, space, tooltip};
use iced::{Element, Fill, Font};

use crate::app::{
    App, CommandChoice, CommandKind, DiscardTarget, EDITOR_INPUT, FolderField, Message, Pending,
    Settings, SettingsMessage as Edit, SocketChoice, TextField, ToggleField,
};
use crate::theme::ThemeChoice;

use super::design::*;

pub(super) fn view<'a>(app: &'a App, draft: &'a Settings) -> Element<'a, Message> {
    if let Some(target) = &draft.discard {
        let close_window = matches!(target, DiscardTarget::Window(..));
        return container(
            column![
                row![
                    Icon::Conflict.draw(TITLE, |theme| Face::Workspace
                        .role_ink(theme, theme.palette().warning)),
                    heading("Discard unsaved settings?", TITLE)
                ]
                .spacing(8)
                .align_y(Vertical::Center),
                caption(
                    match target {
                        DiscardTarget::Window(..) =>
                            "Your settings edits will be lost when the window closes.",
                        DiscardTarget::Revert =>
                            "Reload the saved settings and discard your edits.",
                        DiscardTarget::EditConfig =>
                            "Your unsaved form edits will be discarded before opening config.toml.",
                        DiscardTarget::Settings
                        | DiscardTarget::Recent(_)
                        | DiscardTarget::Select(_) =>
                            "Your settings edits will be lost when you leave Settings.",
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
    let tmux_settings = !cfg!(windows);
    let idle = draft.pending == Pending::Idle && draft.folder_picker.is_none();
    let reference_roots = config.reference_roots.as_ref();
    let project_hint = app.root_override().map(|path| {
        inline_path(
            format!("This launch uses --root {}", path.display()),
            tooltip::Position::Bottom,
        )
    });
    let body = column![
        group("Appearance", theme_picker(app, draft)),
        group(
            "Window",
            column![
                checkbox(app.close_to_tray())
                    .label("Closing the window keeps ForgeBraid in the tray")
                    .text_size(BODY)
                    .on_toggle_maybe((app.tray_available() == Some(true)).then_some(Message::CloseToTray)),
                match app.tray_available() {
                    Some(true) => None,
                    None => Some(caption("Checking whether the system tray is available.", SMALL)),
                    Some(false) => Some(caption(
                        if cfg!(target_os = "linux") {
                            "No StatusNotifierItem tray is available. Closing the window quits ForgeBraid."
                        } else {
                            "The system tray is unavailable. Closing the window quits ForgeBraid."
                        },
                        SMALL
                    )),
                },
                app.layout_error.as_deref().map(|error| error_notice("Window preferences", error)),
            ].spacing(8).into(),
        ),
        group(
            "Editor and terminal",
            column![
                command_picker(draft, CommandKind::Editor),
                (draft.editor_choice == CommandChoice::Custom).then(|| field(
                    draft,
                    "Advanced / custom command",
                    "editor",
                    "Editor command with optional {path}",
                    &draft.editor,
                    TextField::Editor,
                )),
                (draft.editor_choice != CommandChoice::Custom).then(|| issues(draft, "editor")),
                checkbox(
                    draft.editor_choice != CommandChoice::BuiltIn
                        && config.editor_in_terminal.unwrap_or(config.editor.is_none())
                )
                .label("Open editor in terminal")
                .text_size(BODY)
                .on_toggle_maybe(
                    (edit && draft.editor_choice == CommandChoice::Custom).then_some(|enabled| {
                        Message::Settings(Edit::Toggle(ToggleField::EditorInTerminal, enabled))
                    })
                ),
                draft.builtin.then(|| caption(
                    "External editor for folders and fallback: ".to_owned()
                        + &if draft.editor.is_empty() {
                            "$VISUAL/$EDITOR".into()
                        } else {
                            draft.editor.clone()
                        },
                    SMALL
                )),
                command_picker(draft, CommandKind::Terminal),
                (draft.terminal_choice == CommandChoice::Custom).then(|| field(
                    draft,
                    "Advanced / custom command",
                    "terminal",
                    "Terminal command with optional {dir}, {title}, {class}",
                    &draft.terminal,
                    TextField::Terminal,
                )),
                (draft.terminal_choice != CommandChoice::Custom).then(|| issues(draft, "terminal")),
                tmux_settings.then(|| socket_picker(draft)),
                tmux_settings.then(|| checkbox(config.launch_via_shell())
                    .label("Launch agents through an interactive shell")
                    .text_size(BODY)
                    .on_toggle_maybe(edit.then_some(|enabled| Message::Settings(Edit::Toggle(
                        ToggleField::LaunchViaShell,
                        enabled
                    ))))),
            ]
            .spacing(8)
            .into()
        ),
        group(
            "Catalogue",
            column![
                path_field(
                    draft,
                    "Projects folder",
                    "projects_root",
                    "Default projects folder",
                    config.projects_root.as_deref(),
                    TextField::ProjectsRoot,
                    FolderField::Projects
                ),
                project_hint,
                personal_remotes(draft),
            ]
            .spacing(12)
            .into()
        ),
        group(
            "Reference search",
            column![
                checkbox(reference_roots.is_none())
                    .label("Use default reference locations")
                    .text_size(BODY)
                    .on_toggle_maybe(edit.then_some(|enabled| Message::Settings(Edit::Toggle(
                        ToggleField::DefaultReferenceRoots,
                        enabled
                    )))),
                (reference_roots.is_some() || draft.reference_input.is_some()).then(|| {
                    reference_locations(draft, reference_roots.map_or(&[], Vec::as_slice))
                }),
            ]
            .spacing(8)
            .into()
        ),
        group(
            "ForgeBraid builds",
            column![
                path_field(
                    draft,
                    "Source folder",
                    "source_dir",
                    "Source used for this build",
                    config.source_dir.as_deref(),
                    TextField::SourceDir,
                    FolderField::Source
                ),
                upstream_picker(draft),
            ]
            .spacing(12)
            .into()
        ),
    ]
    .spacing(16);
    column![
        container(
            row![
                header_action(Icon::Back, "Back").on_press_maybe(
                    (draft.pending != Pending::Saving && draft.folder_picker.is_none())
                        .then_some(Message::Settings(Edit::Back))
                ),
                heading("Settings", TITLE),
                header_action(Icon::Editor, "Edit config.toml").on_press_maybe(
                    (idle && draft.path.is_some()).then_some(Message::Settings(Edit::EditConfig))
                ),
                header_action(Icon::Rollback, "Revert")
                    .on_press_maybe(idle.then_some(Message::Settings(Edit::Revert))),
                header_action(Icon::Close, "Cancel").on_press_maybe(
                    (draft.dirty()
                        && draft.pending != Pending::Saving
                        && draft.folder_picker.is_none())
                    .then_some(Message::Settings(Edit::Cancel))
                ),
                header_action(Icon::Save, "Save")
                    .style(primary_header)
                    .on_press_maybe(draft.can_save().then_some(Message::Settings(Edit::Save))),
            ]
            .spacing(8)
            .align_y(Vertical::Center)
            .wrap()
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
                    draft.folder_picker.is_some().then(|| status_line(
                        Icon::Pending,
                        "Choosing a folder…",
                        BODY
                    )),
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
    field: TextField,
    folder: FolderField,
) -> Element<'a, Message> {
    let path = value.map(path_text).unwrap_or_default();
    column![
        heading(label, BODY),
        row![
            text_field(draft, placeholder, &path, field).id(folder.input_id()),
            action(Icon::FolderOpen, "Browse…").on_press_maybe(
                draft
                    .editable()
                    .then_some(Message::Settings(Edit::ChooseFolder(folder)))
            ),
        ]
        .spacing(8)
        .align_y(Vertical::Center),
        folder_notice(draft, folder),
        issues(draft, key),
    ]
    .spacing(4)
    .into()
}

fn folder_notice(draft: &Settings, field: FolderField) -> Option<Element<'static, Message>> {
    (draft.folder_notice == Some(field))
        .then(|| caption("No folder dialog available? Type the path.", SMALL).into())
}

fn field<'a>(
    draft: &'a Settings,
    label: &'static str,
    key: &'static str,
    placeholder: &'static str,
    value: &str,
    field: TextField,
) -> Element<'a, Message> {
    column![
        heading(label, BODY),
        text_field(draft, placeholder, value, field),
        issues(draft, key)
    ]
    .spacing(4)
    .into()
}

fn text_field<'a>(
    draft: &Settings,
    placeholder: &str,
    value: &str,
    field: TextField,
) -> iced::widget::TextInput<'a, Message> {
    let mut entry = input(placeholder, value).font(Font::MONOSPACE);
    if matches!(field, TextField::Editor) {
        entry = entry.id(EDITOR_INPUT);
    }
    if draft.editable() {
        entry = entry.on_input(move |value| Message::Settings(Edit::Text(field, value)));
    }
    entry
}

fn theme_picker<'a>(app: &'a App, draft: &'a Settings) -> Element<'a, Message> {
    let option = |choice: ThemeChoice| {
        let selected = app.theme_choice == choice;
        labeled_action(
            if selected {
                Icon::Confirm
            } else {
                Icon::Settings
            },
            choice.to_string(),
            BODY,
            Face::Panel.selected(selected),
        )
        .width(Fill)
        .on_press(Message::Theme(choice))
        .into()
    };
    let group = |label, choices: Vec<ThemeChoice>| {
        column![
            container(caption(label, SMALL)).padding([4, 8]),
            column(choices.into_iter().map(option)),
        ]
    };
    column![
        heading("Theme", BODY),
        action(Icon::Expanded, app.theme_choice.to_string())
            .width(Fill)
            .style(choice_button_style)
            .on_press(Message::ToggleThemePicker),
        draft.theme_picker.then(|| {
            let choices = column![
                column(ThemeChoice::standard_options(app.theme_file.is_some()).map(option)),
                group(
                    "Dark palettes",
                    ThemeChoice::bundled_options(true).collect()
                ),
                group(
                    "Light palettes",
                    ThemeChoice::bundled_options(false).collect()
                ),
            ];
            container(scroll_area(choices).height(240))
                .width(Fill)
                .style(surface)
        }),
    ]
    .spacing(4)
    .into()
}

fn command_picker(draft: &Settings, kind: CommandKind) -> Element<'_, Message> {
    let (label, selected, icon) = match kind {
        CommandKind::Editor => ("Editor", draft.editor_choice, Icon::Editor),
        CommandKind::Terminal => ("Terminal", draft.terminal_choice, Icon::Terminal),
    };
    let installed = draft.choices.commands(kind);
    let special = [
        (CommandChoice::BuiltIn, "Built-in editor"),
        (CommandChoice::Environment, "$VISUAL/$EDITOR"),
    ];
    let options = special
        .into_iter()
        .filter(|_| kind == CommandKind::Editor)
        .map(|(choice, label)| (choice, label.to_owned(), true))
        .chain(installed.iter().map(|choice| {
            let default = kind == CommandKind::Terminal && choice.argv.is_none();
            let label = match (choice.unsupported, default, choice.installed.is_some()) {
                (Some(_), _, _) => format!("{} (not supported yet)", choice.name),
                (None, true, true) => format!("{} (default)", choice.name),
                (None, true, false) => format!("{} (default, not found)", choice.name),
                (None, false, true) => choice.name.to_owned(),
                (None, false, false) => format!("{} (not found)", choice.name),
            };
            (
                CommandChoice::Known(choice.id),
                label,
                choice.unsupported.is_none() && (choice.installed.is_some() || default),
            )
        }))
        .chain([(CommandChoice::Custom, "Custom…".into(), true)])
        .collect::<Vec<_>>();
    let selected_name = options
        .iter()
        .find(|(choice, _, _)| *choice == selected)
        .map(|(_, label, _)| label.clone())
        .unwrap_or_default();
    column![
        heading(label, BODY),
        action(Icon::Expanded, selected_name)
            .width(Fill)
            .style(choice_button_style)
            .on_press_maybe(
                draft
                    .editable()
                    .then_some(Message::Settings(Edit::OpenChoices(kind)))
            ),
        (draft.open_choices == Some(kind)).then(|| {
            container(
                scroll_area(column(options.into_iter().map(
                    |(choice, label, available)| {
                        labeled_action(
                            if selected == choice {
                                Icon::Confirm
                            } else {
                                icon
                            },
                            label,
                            BODY,
                            Face::Panel.selected(selected == choice),
                        )
                        .width(Fill)
                        .on_press_maybe(
                            (draft.editable() && available)
                                .then_some(Message::Settings(Edit::ChooseCommand(kind, choice))),
                        )
                        .into()
                    },
                )))
                .height(200),
            )
            .width(Fill)
            .style(surface)
        }),
    ]
    .spacing(4)
    .into()
}

fn choice_button_style(
    theme: &iced::Theme,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    let mut style = Face::Panel.button(theme, status);
    let palette = theme.extended_palette();
    style.border = style.border.width(1).color(palette.background.strong.color);
    style
}

fn socket_picker(draft: &Settings) -> Element<'_, Message> {
    let selected = SocketChoice(draft.config.tmux_socket.clone());
    let socket: Element<'_, Message> = if draft.editable() {
        combo_box(
            &draft.choices.sockets,
            "Choose or enter a socket name",
            Some(&selected),
            |choice| Message::Settings(Edit::Socket(choice)),
        )
        .on_input(|value| Message::Settings(Edit::Text(TextField::TmuxSocket, value)))
        .padding(8)
        .size(BODY)
        .width(Fill)
        .into()
    } else {
        input("Default", &selected.to_string()).into()
    };
    column![
        heading("Tmux socket", BODY),
        socket,
        issues(draft, "tmux_socket")
    ]
    .spacing(4)
    .into()
}

#[derive(Clone, PartialEq, Eq)]
enum Upstream {
    Default,
    Remote(String),
    Missing(String),
}

impl std::fmt::Display for Upstream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Default => f.write_str("Default"),
            Self::Remote(name) => f.write_str(name),
            Self::Missing(name) => write!(f, "{name} (not found)"),
        }
    }
}

fn upstream_picker(draft: &Settings) -> Element<'_, Message> {
    let selected = draft
        .config
        .upstream_remote
        .as_ref()
        .map_or(Upstream::Default, |name| {
            if draft.upstreams.contains(name) {
                Upstream::Remote(name.clone())
            } else {
                Upstream::Missing(name.clone())
            }
        });
    let mut options = vec![Upstream::Default];
    options.extend(draft.upstreams.iter().cloned().map(Upstream::Remote));
    if !options.contains(&selected) {
        options.push(selected.clone());
    }
    let picker: Element<'_, Message> = if draft.editable() && !draft.upstreams_loading {
        pick_list(options, Some(selected), |remote| {
            Message::Settings(Edit::Upstream(match remote {
                Upstream::Default => None,
                Upstream::Remote(name) | Upstream::Missing(name) => Some(name),
            }))
        })
        .width(Fill)
        .padding(8)
        .text_size(BODY)
        .text_line_height(PICKER_LINE)
        .style(picker_style)
        .into()
    } else {
        input("Default", &selected.to_string()).into()
    };
    column![
        heading("Upstream remote", BODY),
        picker,
        if draft.upstreams_loading {
            Some(status_line(Icon::Pending, "Reading source remotes…", SMALL))
        } else {
            draft
                .upstreams
                .is_empty()
                .then(|| caption("No remotes found in the source repository.", SMALL).into())
        },
        issues(draft, "upstream_remote"),
    ]
    .spacing(4)
    .into()
}

fn reference_locations<'a>(
    draft: &'a Settings,
    roots: &'a [std::path::PathBuf],
) -> Element<'a, Message> {
    let edit = draft.editable();
    column![
        row![
            heading("Reference locations", BODY),
            space::horizontal(),
            action(Icon::FolderOpen, "Add folder…").on_press_maybe(edit.then_some(
                Message::Settings(Edit::ChooseFolder(FolderField::Reference))
            )),
        ]
        .align_y(Vertical::Center),
        folder_notice(draft, FolderField::Reference),
        draft.reference_input.as_ref().map(|value| {
            row![
                input("Reference folder path", value)
                    .font(Font::MONOSPACE)
                    .id(FolderField::Reference.input_id())
                    .on_input_maybe(
                        edit.then_some(|value| Message::Settings(Edit::ReferenceInput(value)))
                    )
                    .on_submit_maybe(edit.then_some(Message::Settings(Edit::SubmitReference))),
                action(Icon::Stage, "Add path").on_press_maybe(
                    (edit && !value.trim().is_empty())
                        .then_some(Message::Settings(Edit::SubmitReference))
                ),
            ]
            .align_y(Vertical::Center)
            .spacing(8)
        }),
        column(roots.iter().enumerate().map(|(index, path)| {
            row![
                inline_path(path_text(path), tooltip::Position::Bottom),
                space::horizontal(),
                action(Icon::Remove, "Remove").on_press_maybe(
                    edit.then_some(Message::Settings(Edit::RemoveReference(index)))
                ),
            ]
            .spacing(8)
            .align_y(Vertical::Center)
            .into()
        })),
        issues(draft, "reference_roots"),
    ]
    .spacing(4)
    .into()
}

fn personal_remotes(draft: &Settings) -> Element<'_, Message> {
    let edit = draft.editable();
    let suggestions = &draft.choices.remotes;
    let mut owners = std::collections::HashMap::<&str, Vec<_>>::new();
    for suggestion in suggestions
        .iter()
        .filter(|suggestion| suggestion.owner.is_some())
    {
        owners.entry(&suggestion.host).or_default().push(suggestion);
    }
    let checklist =
        column(
            suggestions
                .iter()
                .filter(|suggestion| suggestion.owner.is_none())
                .map(|host| {
                    let all_personal = draft.has_pattern(&host.pattern);
                    let host_toggle = personal_toggle(
                        &host.pattern,
                        format!("{} · {} projects · entire host", host.host, host.projects),
                        all_personal,
                        edit,
                    );
                    let owner_toggles =
                        column(owners.remove(host.host.as_str()).into_iter().flatten().map(
                            |owner| {
                                let inherited = draft.inherits_pattern(&owner.pattern);
                                personal_toggle(
                                    &owner.pattern,
                                    format!(
                                        "{} · {} projects",
                                        owner.owner.as_deref().unwrap_or_default(),
                                        owner.projects
                                    ),
                                    inherited || draft.has_pattern(&owner.pattern),
                                    edit && !inherited,
                                )
                            },
                        ))
                        .spacing(4);
                    column![
                        host_toggle,
                        container(owner_toggles).padding(iced::Padding::ZERO.left(24))
                    ]
                    .spacing(4)
                    .into()
                }),
        )
        .spacing(10);
    let existing = column(
        draft
            .config
            .personal_remotes
            .iter()
            .enumerate()
            .filter(|(_, pattern)| !draft.suggests_pattern(pattern))
            .map(|(index, value)| {
                row![
                    mono(value.as_str()).width(Fill),
                    action(Icon::Remove, "Remove").on_press_maybe(
                        edit.then_some(Message::Settings(Edit::RemovePattern(index)))
                    ),
                ]
                .spacing(8)
                .align_y(Vertical::Center)
                .into()
            }),
    )
    .spacing(4);
    let new_pattern = draft.new_pattern.as_ref().map(|value| {
        let mut field = input("Host or host/namespace", value).font(Font::MONOSPACE);
        if edit {
            field = field
                .on_input(|value| Message::Settings(Edit::PatternInput(value)))
                .on_submit(Message::Settings(Edit::SubmitPattern));
        }
        column![
            row![
                field,
                action(Icon::Stage, "Add")
                    .style(primary)
                    .on_press_maybe(edit.then_some(Message::Settings(Edit::SubmitPattern))),
                action(Icon::Close, "Cancel")
                    .on_press_maybe(edit.then_some(Message::Settings(Edit::CancelPattern))),
            ]
            .align_y(Vertical::Center)
            .spacing(8),
            draft
                .pattern_error
                .as_ref()
                .map(|error| caption(error.as_str(), SMALL)),
        ]
        .spacing(4)
    });
    column![
        row![
            heading("Personal remotes", BODY),
            space::horizontal(),
            action(Icon::Stage, "Add pattern…").on_press_maybe(
                (edit && draft.new_pattern.is_none())
                    .then_some(Message::Settings(Edit::ShowPattern))
            ),
        ]
        .align_y(Vertical::Center),
        suggestions
            .is_empty()
            .then(|| caption("No hosted remotes found in the catalogue.", SMALL)),
        new_pattern,
        checklist,
        existing,
        issues(draft, "personal_remotes"),
    ]
    .spacing(8)
    .into()
}

fn personal_toggle(
    pattern: &str,
    label: String,
    checked: bool,
    enabled: bool,
) -> Element<'static, Message> {
    let pattern = pattern.to_owned();
    checkbox(checked)
        .label(label)
        .text_size(BODY)
        .on_toggle_maybe(
            enabled.then_some(move |checked| {
                Message::Settings(Edit::Personal(pattern.clone(), checked))
            }),
        )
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
