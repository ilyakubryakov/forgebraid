mod choices;
use choices::SettingsChoices;
pub use choices::{CommandChoice, CommandKind, FolderField, SettingsCategory, SocketChoice};

use super::*;

use forgebraid_core::args;
use forgebraid_core::config::{ConfigError, Problem, same_root};

pub const EDITOR_INPUT: &str = "settings-editor";

#[derive(Debug, Clone, Copy)]
pub enum TextField {
    ProjectsRoot,
    Editor,
    Terminal,
    TmuxSocket,
    SourceDir,
}

#[derive(Debug, Clone, Copy)]
pub enum ToggleField {
    EditorInTerminal,
    LaunchViaShell,
    DefaultReferenceRoots,
}

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    Open,
    OpenEditor,
    EditConfig,
    Back,
    Revert,
    ReloadKeepEdits,
    KeepEditing,
    Discard,
    Save,
    Loaded(u64, bool, Result<Box<Settings>, String>),
    Validated(u64, Result<Validation, String>),
    Saved(u64, Result<Arc<Config>, SaveError>),
    Text(TextField, String),
    OpenChoices(CommandKind),
    ChooseCommand(CommandKind, CommandChoice),
    Socket(SocketChoice),
    Upstream(Option<String>),
    Personal(String, bool),
    ChooseFolder(FolderField),
    FolderChosen(u64, FolderField, Option<PathBuf>),
    /// Opens a settings page. Navigation never touches the draft.
    Category(SettingsCategory),
    /// Makes a saved root (`None` is the default root) the draft's active root.
    UseRoot(Option<PathBuf>),
    RemoveRoot(PathBuf),
    ShowRootInput,
    RootInput(String),
    SubmitRoot,
    ReferenceInput(String),
    SubmitReference,
    Toggle(ToggleField, bool),
    ShowPattern,
    PatternInput(String),
    SubmitPattern,
    CancelPattern,
    RemovePattern(usize),
    RemoveReference(usize),
}

#[derive(Debug, Clone)]
pub struct Validation {
    problems: Vec<Problem>,
    upstreams: Option<(PathBuf, Vec<String>)>,
}

#[derive(Debug, Clone)]
pub enum SaveError {
    Changed,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    Idle,
    Loading,
    Saving,
}

#[derive(Debug, Clone)]
pub enum DiscardTarget {
    Settings,
    Revert,
    EditConfig,
    Window(window::Id, bool),
    Recent(PathBuf),
    Select(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub path: Option<PathBuf>,
    pub config: Config,
    pub editor: String,
    pub terminal: String,
    pub choices: SettingsChoices,
    pub open_choices: Option<CommandKind>,
    pub theme_picker: bool,
    pub editor_choice: CommandChoice,
    pub terminal_choice: CommandChoice,
    pub upstreams: Vec<String>,
    pub upstreams_loading: bool,
    upstream_source: Option<PathBuf>,
    pub folder_picker: Option<u64>,
    pub folder_notice: Option<FolderField>,
    pub category: SettingsCategory,
    pub root_input: Option<String>,
    pub reference_input: Option<String>,
    pub builtin: bool,
    pub new_pattern: Option<String>,
    pub pattern_error: Option<String>,
    problems: Vec<Problem>,
    pub validation_error: Option<String>,
    pub changed_on_disk: bool,
    pub pending: Pending,
    pub discard: Option<DiscardTarget>,
    focus_editor: bool,
    pub error: Option<String>,
    original: Option<Config>,
    editor_error: Option<String>,
    terminal_error: Option<String>,
    custom_reference_roots: Vec<PathBuf>,
}

impl Settings {
    fn draft(path: Option<PathBuf>, original: Option<Config>, error: Option<String>) -> Self {
        let config = original.clone().unwrap_or_default();
        Self {
            path,
            editor: command_text(&config.editor),
            terminal: command_text(&config.terminal),
            choices: SettingsChoices::default(),
            open_choices: None,
            theme_picker: false,
            editor_choice: CommandChoice::Environment,
            terminal_choice: CommandChoice::Known(forgebraid_core::detect::DEFAULT_TERMINAL),
            upstreams: Vec::new(),
            upstreams_loading: false,
            upstream_source: None,
            folder_picker: None,
            folder_notice: None,
            category: SettingsCategory::default(),
            root_input: None,
            reference_input: None,
            builtin: false,
            new_pattern: None,
            pattern_error: None,
            problems: Vec::new(),
            config,
            error,
            original,
            editor_error: None,
            terminal_error: None,
            custom_reference_roots: Vec::new(),
            validation_error: None,
            changed_on_disk: false,
            pending: Pending::Idle,
            discard: None,
            focus_editor: false,
        }
    }

    fn load(args: &Args, builtin: bool) -> Self {
        let path = config_path(args);
        let (original, error) = match load_config(args) {
            Ok(config) if path.is_some() => (Some(config), None),
            Ok(_) => (
                None,
                Some("Restart with --config to choose a settings file.".into()),
            ),
            Err(error) => (None, Some(display_error(error))),
        };
        let mut draft = Self::draft(path, original, error);
        draft.choices = SettingsChoices::load();
        draft.builtin = builtin;
        draft.editor_choice =
            draft
                .choices
                .current(CommandKind::Editor, draft.config.editor.as_ref(), builtin);
        if !builtin && draft.editor_terminal_override() {
            draft.editor_choice = CommandChoice::Custom;
        }
        draft.terminal_choice =
            draft
                .choices
                .current(CommandKind::Terminal, draft.config.terminal.as_ref(), false);
        if let Some(source) = choices::source_path(&draft.config) {
            draft.upstreams = choices::source_remotes(&source);
            draft.upstream_source = Some(source);
        }
        draft
    }

    pub fn editable(&self) -> bool {
        self.original.is_some()
            && self.pending == Pending::Idle
            && self.discard.is_none()
            && self.folder_picker.is_none()
    }

    pub fn dirty(&self) -> bool {
        self.original.as_ref().is_some_and(|original| {
            self.new_pattern
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
                || self.has_pending_reference()
                || self.has_pending_root()
                || original != &self.config
                || self.editor != command_text(&original.editor)
                || self.terminal != command_text(&original.terminal)
        })
    }

    pub fn can_save(&self) -> bool {
        self.editable()
            && self.original.as_ref().is_some_and(|original| {
                original != &self.config
                    && (!self
                        .config
                        .reference_roots
                        .as_ref()
                        .is_some_and(Vec::is_empty)
                        || self.config.reference_roots == original.reference_roots)
            })
            && self
                .new_pattern
                .as_ref()
                .is_none_or(|value| value.trim().is_empty())
            && self.editor_error.is_none()
            && self.terminal_error.is_none()
            && !self.has_pending_reference()
            && !self.has_pending_root()
            && !self
                .config
                .reference_roots
                .iter()
                .flatten()
                .any(|path| path.as_os_str().is_empty())
    }

    fn has_pending_reference(&self) -> bool {
        self.reference_input
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty())
    }

    fn has_pending_root(&self) -> bool {
        self.root_input
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty())
    }

    pub fn problems_for(&self, key: &'static str) -> impl Iterator<Item = &str> {
        let local = match key {
            "editor" => self.editor_error.as_deref(),
            "terminal" => self.terminal_error.as_deref(),
            "reference_roots" => match self.config.reference_roots.as_deref() {
                Some([])
                    if self.original.as_ref().is_some_and(|original| {
                        original.reference_roots.as_ref().is_some_and(Vec::is_empty)
                    }) =>
                {
                    Some(
                        "Only the projects folder is searched. Add a location or use the defaults to search elsewhere.",
                    )
                }
                Some([]) => Some("Add a reference location or use the defaults before saving."),
                Some(roots) if roots.iter().any(|root| root.as_os_str().is_empty()) => {
                    Some("Enter a path for each reference location.")
                }
                _ => None,
            },
            _ => None,
        };
        local.into_iter().chain(
            self.problems
                .iter()
                .filter(move |problem| local.is_none() && problem.key == key)
                .map(|problem| problem.message.as_str()),
        )
    }

    fn reapply(&mut self, previous: &Self) {
        let Some(original) = &previous.original else {
            return;
        };
        macro_rules! retain_edits {
            ($($field:ident),+ $(,)?) => {
                $(if previous.config.$field != original.$field {
                    self.config.$field.clone_from(&previous.config.$field);
                })+
            };
        }
        retain_edits!(
            projects_root,
            additional_roots,
            personal_remotes,
            reference_roots,
            source_dir,
            upstream_remote,
            tmux_socket,
            launch_via_shell,
            editor_in_terminal,
        );
        if previous.config.editor != original.editor || previous.editor_error.is_some() {
            self.edit(SettingsMessage::Text(
                TextField::Editor,
                previous.editor.clone(),
            ));
        }
        if previous.config.terminal != original.terminal || previous.terminal_error.is_some() {
            self.edit(SettingsMessage::Text(
                TextField::Terminal,
                previous.terminal.clone(),
            ));
        }
        self.new_pattern.clone_from(&previous.new_pattern);
        self.reference_input.clone_from(&previous.reference_input);
        self.root_input.clone_from(&previous.root_input);
        self.pattern_error.clone_from(&previous.pattern_error);
        self.editor_choice = self.choices.current(
            CommandKind::Editor,
            self.config.editor.as_ref(),
            self.builtin,
        );
        if !self.builtin && (self.editor_error.is_some() || self.editor_terminal_override()) {
            self.editor_choice = CommandChoice::Custom;
        }
        self.terminal_choice =
            self.choices
                .current(CommandKind::Terminal, self.config.terminal.as_ref(), false);
        if self.terminal_error.is_some() {
            self.terminal_choice = CommandChoice::Custom;
        }
        self.custom_reference_roots
            .clone_from(&previous.custom_reference_roots);
    }

    fn edit(&mut self, message: SettingsMessage) {
        match message {
            SettingsMessage::Text(field, text) => {
                let value = (!text.trim().is_empty()).then(|| text.clone());
                match field {
                    TextField::ProjectsRoot => {
                        self.config.projects_root = value.map(PathBuf::from);
                        if self.folder_notice == Some(FolderField::Projects) {
                            self.folder_notice = None;
                        }
                    }
                    TextField::SourceDir => {
                        self.config.source_dir = value.map(PathBuf::from);
                        if self.folder_notice == Some(FolderField::Source) {
                            self.folder_notice = None;
                        }
                    }
                    TextField::TmuxSocket => self.config.tmux_socket = value,
                    TextField::Editor => {
                        update_argv(
                            text,
                            &mut self.editor,
                            &mut self.config.editor,
                            &mut self.editor_error,
                        );
                        if self.editor_error.is_none()
                            && self
                                .config
                                .editor
                                .as_ref()
                                .and_then(|argv| argv.first())
                                .is_some_and(|program| program == "{path}")
                        {
                            self.editor_error =
                                Some("The first word must be the editor program.".into());
                        }
                    }
                    TextField::Terminal => update_argv(
                        text,
                        &mut self.terminal,
                        &mut self.config.terminal,
                        &mut self.terminal_error,
                    ),
                }
            }
            SettingsMessage::ChooseCommand(kind, choice) => self.choose_command(kind, choice),
            SettingsMessage::Socket(choice) => self.config.tmux_socket = choice.0,
            SettingsMessage::Upstream(remote) => self.config.upstream_remote = remote,
            SettingsMessage::Personal(pattern, enabled) => {
                if !enabled {
                    self.config
                        .personal_remotes
                        .retain(|value| !choices::same_pattern(value, &pattern));
                } else if !self.has_pattern(&pattern) {
                    self.config.personal_remotes.push(pattern);
                }
            }
            SettingsMessage::UseRoot(root) => {
                self.config.switch_projects_root(root);
                if self.folder_notice == Some(FolderField::Projects) {
                    self.folder_notice = None;
                }
            }
            SettingsMessage::RemoveRoot(root) => {
                // The active root always stays on offer, so removing it would do nothing
                // the user can see: switch to another root first.
                let active = self
                    .config
                    .projects_root
                    .as_deref()
                    .is_some_and(|active| same_root(active, &root));
                if !active {
                    self.config
                        .additional_roots
                        .retain(|saved| !same_root(saved, &root));
                }
            }
            SettingsMessage::ShowRootInput => {
                self.root_input = match self.root_input.take() {
                    Some(_) => None,
                    None => Some(String::new()),
                };
                if self.folder_notice == Some(FolderField::Root) {
                    self.folder_notice = None;
                }
            }
            SettingsMessage::RootInput(value) if self.root_input.is_some() => {
                self.root_input = Some(value);
                if self.folder_notice == Some(FolderField::Root) {
                    self.folder_notice = None;
                }
            }
            SettingsMessage::SubmitRoot if self.has_pending_root() => {
                if let Some(value) = self.root_input.take() {
                    self.set_folder(FolderField::Root, PathBuf::from(value.trim()));
                }
            }
            SettingsMessage::ReferenceInput(value) if self.reference_input.is_some() => {
                self.reference_input = Some(value);
                if self.folder_notice == Some(FolderField::Reference) {
                    self.folder_notice = None;
                }
            }
            SettingsMessage::SubmitReference if self.has_pending_reference() => {
                if let Some(value) = self.reference_input.take() {
                    self.set_folder(FolderField::Reference, PathBuf::from(value.trim()));
                }
            }
            SettingsMessage::Toggle(field, enabled) => match field {
                ToggleField::EditorInTerminal => {
                    let explicit = self
                        .original
                        .as_ref()
                        .and_then(|original| original.editor_in_terminal);
                    self.config.editor_in_terminal =
                        toggle_value(explicit, self.config.editor.is_none(), enabled);
                }
                ToggleField::LaunchViaShell => {
                    let explicit = self
                        .original
                        .as_ref()
                        .and_then(|original| original.launch_via_shell);
                    self.config.launch_via_shell = toggle_value(explicit, true, enabled);
                }
                ToggleField::DefaultReferenceRoots if enabled => {
                    self.reference_input = None;
                    if self.folder_notice == Some(FolderField::Reference) {
                        self.folder_notice = None;
                    }
                    if let Some(roots) = self.config.reference_roots.take() {
                        self.custom_reference_roots = roots;
                    }
                }
                ToggleField::DefaultReferenceRoots => {
                    if self.config.reference_roots.is_none() {
                        self.config.reference_roots =
                            Some(std::mem::take(&mut self.custom_reference_roots));
                    }
                }
            },
            SettingsMessage::ShowPattern => {
                self.new_pattern.get_or_insert_with(String::new);
            }
            SettingsMessage::PatternInput(value) => {
                if let Some(pattern) = &mut self.new_pattern {
                    *pattern = value;
                    self.pattern_error = None;
                }
            }
            SettingsMessage::CancelPattern => {
                self.new_pattern = None;
                self.pattern_error = None;
            }
            SettingsMessage::SubmitPattern => {
                if let Some(input) = &self.new_pattern {
                    if let Some(pattern) = choices::personal_pattern(input) {
                        if !self.has_pattern(&pattern) {
                            self.config.personal_remotes.push(pattern);
                        }
                        self.new_pattern = None;
                        self.pattern_error = None;
                    } else {
                        self.pattern_error = Some(
                            "Enter a host or host/namespace such as git.example.org/team/subgroup. Leave out the scheme, login and SCP-style colon."
                                .into(),
                        );
                    }
                }
            }
            SettingsMessage::RemovePattern(index) => {
                remove(&mut self.config.personal_remotes, index)
            }
            SettingsMessage::RemoveReference(index) => {
                if let Some(roots) = &mut self.config.reference_roots {
                    remove(roots, index);
                }
            }
            _ => {}
        }
    }

    fn editor_terminal_override(&self) -> bool {
        let expected = match self.editor_choice {
            CommandChoice::Known(id) => self
                .choices
                .commands(CommandKind::Editor)
                .iter()
                .find(|known| known.id == id)
                .is_some_and(|known| known.in_terminal),
            CommandChoice::Environment => true,
            _ => return false,
        };
        self.config
            .editor_in_terminal
            .unwrap_or(self.config.editor.is_none())
            != expected
    }

    fn choose_command(&mut self, kind: CommandKind, choice: CommandChoice) {
        let (argv, in_terminal) = match choice {
            CommandChoice::Known(id) => {
                let Some(known) = self.choices.commands(kind).iter().find(|known| {
                    known.id == id
                        && known.unsupported.is_none()
                        && (known.installed.is_some()
                            || (kind == CommandKind::Terminal && known.argv.is_none()))
                }) else {
                    return;
                };
                (known.argv.clone(), known.in_terminal)
            }
            CommandChoice::Environment if kind == CommandKind::Editor => (None, true),
            CommandChoice::BuiltIn if kind == CommandKind::Editor => (None, false),
            CommandChoice::Custom => (None, false),
            _ => return,
        };
        self.open_choices = None;
        match kind {
            CommandKind::Editor => {
                self.builtin = choice == CommandChoice::BuiltIn;
                self.editor_choice = choice;
                if !matches!(choice, CommandChoice::BuiltIn | CommandChoice::Custom) {
                    self.config.editor = argv;
                    self.editor = command_text(&self.config.editor);
                    self.editor_error = None;
                    self.config.editor_in_terminal =
                        (in_terminal != self.config.editor.is_none()).then_some(in_terminal);
                }
            }
            CommandKind::Terminal => {
                self.terminal_choice = choice;
                if choice != CommandChoice::Custom {
                    self.config.terminal = argv;
                    self.terminal = command_text(&self.config.terminal);
                    self.terminal_error = None;
                }
            }
        }
    }
}

fn config_path(args: &Args) -> Option<PathBuf> {
    args.config.clone().or_else(|| args.default_config.clone())
}

fn command_text(argv: &Option<Vec<String>>) -> String {
    args::join(argv.as_deref().unwrap_or_default())
}

fn toggle_value(original: Option<bool>, default: bool, enabled: bool) -> Option<bool> {
    (original.is_some() || enabled != default).then_some(enabled)
}

fn remove<T>(items: &mut Vec<T>, index: usize) {
    if index < items.len() {
        items.remove(index);
    }
}

fn update_argv(
    text: String,
    input: &mut String,
    argv: &mut Option<Vec<String>>,
    error: &mut Option<String>,
) {
    match args::split(&text) {
        Ok(words) => {
            *argv = (!words.is_empty()).then_some(words);
            *error = None;
        }
        Err(problem) => *error = Some(problem.to_string()),
    }
    *input = text;
}

impl App {
    pub fn root_override(&self) -> Option<&Path> {
        self.args.root.as_deref()
    }

    pub(super) fn update_settings(&mut self, message: SettingsMessage) -> Task<Message> {
        match message {
            SettingsMessage::Open | SettingsMessage::OpenEditor => {
                if self.close_warning.is_some() || self.management.is_some() {
                    return Task::none();
                }
                let focus = matches!(message, SettingsMessage::OpenEditor);
                if self.settings.is_none() {
                    self.selection_changed();
                    let mut draft = Settings::draft(config_path(&self.args), None, None);
                    draft.focus_editor = focus;
                    self.settings = Some(draft);
                    return self.load_settings(false);
                }
                if focus && let Some(draft) = &mut self.settings {
                    if draft.pending == Pending::Loading {
                        draft.focus_editor = true;
                    } else if draft.editable() {
                        return Self::focus_editor_choice(draft);
                    }
                }
            }
            SettingsMessage::EditConfig => {
                if !self.saving_settings()
                    && !self.confirm_settings_discard(DiscardTarget::EditConfig)
                {
                    return self.edit_config();
                }
            }
            SettingsMessage::Back => {
                if self.try_leave_settings(DiscardTarget::Settings) {
                    return self.load_visible_hub();
                }
            }
            SettingsMessage::KeepEditing => {
                if let Some(draft) = &mut self.settings {
                    draft.discard = None;
                }
            }
            SettingsMessage::Discard => {
                let Some(target) = self
                    .settings
                    .as_mut()
                    .and_then(|draft| draft.discard.take())
                else {
                    return Task::none();
                };
                return self.finish_settings_navigation(target);
            }
            SettingsMessage::Revert => {
                if self.settings.as_ref().is_some_and(|draft| {
                    draft.pending == Pending::Idle && draft.folder_picker.is_none()
                }) && !self.confirm_settings_discard(DiscardTarget::Revert)
                {
                    return self.load_settings(false);
                }
            }
            SettingsMessage::ReloadKeepEdits => return self.load_settings(true),
            SettingsMessage::Save => return self.save_settings(),
            SettingsMessage::Loaded(revision, keep_edits, result)
                if revision == self.settings_revision =>
            {
                return self.finish_settings_load(keep_edits, result);
            }
            SettingsMessage::Validated(revision, result) if revision == self.settings_revision => {
                if let Some(draft) = &mut self.settings {
                    draft.upstreams_loading = false;
                    match result {
                        Ok(Validation {
                            problems,
                            upstreams,
                        }) => {
                            draft.problems = problems;
                            if let Some((source, names)) = upstreams {
                                draft.upstream_source = Some(source);
                                draft.upstreams = names;
                            }
                        }
                        Err(error) => draft.validation_error = Some(error),
                    }
                }
            }
            SettingsMessage::Saved(revision, result) if revision == self.settings_revision => {
                return self.finish_settings_save(result);
            }
            SettingsMessage::OpenChoices(kind) => {
                if let Some(draft) = self.settings.as_mut().filter(|draft| draft.editable()) {
                    draft.open_choices = (draft.open_choices != Some(kind)).then_some(kind);
                }
            }
            SettingsMessage::Category(category) => {
                if let Some(draft) = self
                    .settings
                    .as_mut()
                    .filter(|draft| draft.discard.is_none())
                {
                    draft.show(category);
                }
            }
            SettingsMessage::ChooseFolder(field) => return self.choose_folder(field),
            SettingsMessage::FolderChosen(revision, field, folder) => {
                if let Some(draft) = &mut self.settings
                    && draft.folder_picker == Some(revision)
                {
                    draft.folder_picker = None;
                    if let Some(folder) = folder {
                        draft.set_folder(field, folder);
                        return self.validate_settings();
                    }
                    draft.folder_notice = Some(field);
                    match field {
                        FolderField::Reference => {
                            draft.reference_input.get_or_insert_with(String::new);
                        }
                        FolderField::Root => {
                            draft.root_input.get_or_insert_with(String::new);
                        }
                        FolderField::Projects | FolderField::Source => {}
                    }
                    return Task::batch([
                        self.validate_settings(),
                        iced::widget::operation::focus(field.input_id()),
                    ]);
                }
            }
            message @ (SettingsMessage::Text(..)
            | SettingsMessage::ChooseCommand(..)
            | SettingsMessage::Socket(..)
            | SettingsMessage::Upstream(..)
            | SettingsMessage::Personal(..)
            | SettingsMessage::UseRoot(_)
            | SettingsMessage::RemoveRoot(_)
            | SettingsMessage::ShowRootInput
            | SettingsMessage::RootInput(_)
            | SettingsMessage::SubmitRoot
            | SettingsMessage::ReferenceInput(_)
            | SettingsMessage::SubmitReference
            | SettingsMessage::Toggle(..)
            | SettingsMessage::ShowPattern
            | SettingsMessage::PatternInput(_)
            | SettingsMessage::SubmitPattern
            | SettingsMessage::CancelPattern
            | SettingsMessage::RemovePattern(_)
            | SettingsMessage::RemoveReference(_)) => {
                if let Some(draft) = &mut self.settings
                    && draft.editable()
                {
                    draft.edit(message);
                    draft.error = None;
                    let builtin = draft.builtin;
                    let layout = if self.prefers_builtin_editor() != builtin {
                        self.layout.preferences.built_in_editor = builtin;
                        self.save_layout()
                    } else {
                        Task::none()
                    };
                    return Task::batch([layout, self.validate_settings()]);
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn finish_settings_navigation(&mut self, target: DiscardTarget) -> Task<Message> {
        match target {
            DiscardTarget::Revert => return self.load_settings(false),
            DiscardTarget::EditConfig => return self.edit_config(),
            _ => self.leave_settings(),
        }
        match target {
            DiscardTarget::Window(id, confirmed) => self.request_close(id, confirmed),
            DiscardTarget::Recent(path) => self.open_recent(path),
            DiscardTarget::Select(path) => self.update(Message::Select(path)),
            _ => self.load_visible_hub(),
        }
    }

    pub(super) fn try_leave_settings(&mut self, target: DiscardTarget) -> bool {
        if self.settings.as_ref().is_some_and(|draft| {
            draft.pending == Pending::Saving
                || draft.folder_picker.is_some()
                || draft.discard.is_some()
        }) || self.confirm_settings_discard(target)
        {
            return false;
        }
        self.leave_settings();
        true
    }

    pub(super) fn saving_settings(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|draft| draft.pending == Pending::Saving)
    }

    pub(super) fn confirm_settings_discard(&mut self, target: DiscardTarget) -> bool {
        let Some(draft) = &mut self.settings else {
            return false;
        };
        if draft.pending != Pending::Saving && draft.dirty() {
            if draft.discard.is_none() || matches!(target, DiscardTarget::Window(..)) {
                draft.discard = Some(target);
            }
            return true;
        }
        false
    }

    fn edit_config(&mut self) -> Task<Message> {
        let Some(path) = self.settings.as_ref().and_then(|draft| draft.path.clone()) else {
            return Task::none();
        };
        self.leave_settings();
        self.open_file(path, true)
    }

    fn choose_folder(&mut self, field: FolderField) -> Task<Message> {
        let Some(draft) = self.settings.as_ref().filter(|draft| draft.editable()) else {
            return Task::none();
        };
        let folder = match field {
            FolderField::Projects => self
                .args
                .root
                .clone()
                .or_else(|| draft.config.resolved_projects_root()),
            FolderField::Source => Some(draft.config.resolved_source_dir(management::built_from())),
            FolderField::Root | FolderField::Reference => draft.config.resolved_projects_root(),
        };
        let revision = self.next_settings_revision();
        if let Some(draft) = &mut self.settings {
            draft.folder_picker = Some(revision);
            draft.folder_notice = None;
        }
        Task::perform(
            async move {
                let mut dialog = rfd::AsyncFileDialog::new().set_title(field.title());
                if let Some(folder) = folder {
                    dialog = dialog.set_directory(folder);
                }
                dialog
                    .pick_folder()
                    .await
                    .map(|folder| folder.path().to_owned())
            },
            move |folder| Message::Settings(SettingsMessage::FolderChosen(revision, field, folder)),
        )
    }

    pub(super) fn leave_settings(&mut self) {
        self.settings = None;
        self.next_settings_revision();
    }

    fn next_settings_revision(&mut self) -> u64 {
        if let Some(validation) = self.settings_validation.take() {
            validation.abort();
        }
        self.settings_revision += 1;
        self.settings_revision
    }

    fn load_settings(&mut self, keep_edits: bool) -> Task<Message> {
        let Some(draft) = &mut self.settings else {
            return Task::none();
        };
        if draft.discard.is_some()
            || draft.pending != Pending::Idle
            || draft.folder_picker.is_some()
            || keep_edits && !draft.changed_on_disk
        {
            return Task::none();
        }
        draft.pending = Pending::Loading;
        let revision = self.next_settings_revision();
        let args = self.args.clone();
        let builtin = self.prefers_builtin_editor();
        Task::perform(
            worker::run("load settings", move || {
                Box::new(Settings::load(&args, builtin))
            }),
            move |result| Message::Settings(SettingsMessage::Loaded(revision, keep_edits, result)),
        )
    }

    fn finish_settings_load(
        &mut self,
        keep_edits: bool,
        result: Result<Box<Settings>, String>,
    ) -> Task<Message> {
        let Some(previous) = &mut self.settings else {
            return Task::none();
        };
        previous.pending = Pending::Idle;
        let mut loaded = match result {
            Ok(loaded) if loaded.original.is_some() || previous.original.is_none() => loaded,
            result => {
                previous.error = match result {
                    Ok(loaded) => loaded.error,
                    Err(error) => Some(error),
                };
                return Task::none();
            }
        };
        if keep_edits {
            loaded.reapply(previous);
        }
        loaded.category = previous.category;
        if loaded.dirty() {
            loaded.discard = previous.discard.take();
        } else if let Some(target) = previous.discard.take()
            && !matches!(target, DiscardTarget::Revert)
        {
            return self.finish_settings_navigation(target);
        }
        let validate = loaded.original.is_some();
        let focus = if previous.focus_editor && loaded.editable() {
            Self::focus_editor_choice(&mut loaded)
        } else {
            Task::none()
        };
        self.settings = Some(*loaded);
        self.refresh_remote_suggestions();
        Task::batch([
            if validate {
                self.validate_settings()
            } else {
                Task::none()
            },
            focus,
        ])
    }

    pub(super) fn refresh_remote_suggestions(&mut self) {
        if let Some(draft) = &mut self.settings
            && let Some(snapshot) = &self.snapshot
        {
            draft.choices.remotes =
                forgebraid_core::detect::remote_suggestions(&snapshot.catalogue, &draft.config);
        }
    }

    fn focus_editor_choice(draft: &mut Settings) -> Task<Message> {
        draft.show(SettingsCategory::Tools);
        if draft.editor_choice == CommandChoice::Custom {
            iced::widget::operation::focus(EDITOR_INPUT)
        } else {
            draft.open_choices = Some(CommandKind::Editor);
            Task::none()
        }
    }

    fn validate_settings(&mut self) -> Task<Message> {
        let Some(draft) = &mut self.settings else {
            return Task::none();
        };
        draft.problems.clear();
        draft.validation_error = None;
        let config = draft.config.clone();
        let source = choices::source_path(&config);
        let refresh_source = if source != draft.upstream_source {
            draft.upstreams.clear();
            draft.upstream_source = None;
            source
        } else {
            None
        };
        draft.upstreams_loading = refresh_source.is_some();
        let revision = self.next_settings_revision();
        let (task, handle) = Task::perform(
            async move {
                tokio::time::sleep(Duration::from_millis(180)).await;
                worker::run("validate settings", move || Validation {
                    problems: config.problems(),
                    upstreams: refresh_source.map(|source| {
                        let names = choices::source_remotes(&source);
                        (source, names)
                    }),
                })
                .await
            },
            move |result| Message::Settings(SettingsMessage::Validated(revision, result)),
        )
        .abortable();
        self.settings_validation = Some(handle);
        task
    }

    fn save_settings(&mut self) -> Task<Message> {
        let Some(settings) = &mut self.settings else {
            return Task::none();
        };
        if !settings.can_save() {
            return Task::none();
        }
        let Some((path, original)) = settings.path.clone().zip(settings.original.clone()) else {
            return Task::none();
        };
        let config = settings.config.clone();
        settings.pending = Pending::Saving;
        settings.error = None;
        let revision = self.next_settings_revision();
        Task::perform(
            worker::run("save settings", move || {
                config
                    .save_over(&path, &original)
                    .and_then(|()| Config::load(&path))
            }),
            move |result| {
                let result = match result {
                    Ok(Ok(config)) => Ok(Arc::new(config)),
                    Ok(Err(ConfigError::Changed(_))) => Err(SaveError::Changed),
                    Ok(Err(error)) => Err(SaveError::Other(display_error(error))),
                    Err(error) => Err(SaveError::Other(error)),
                };
                Message::Settings(SettingsMessage::Saved(revision, result))
            },
        )
    }

    fn finish_settings_save(&mut self, result: Result<Arc<Config>, SaveError>) -> Task<Message> {
        let Some(settings) = &mut self.settings else {
            return Task::none();
        };
        settings.pending = Pending::Idle;
        let config = match result {
            Ok(config) => Arc::unwrap_or_clone(config),
            Err(error) => {
                settings.error = Some(match error {
                    SaveError::Changed => {
                        settings.changed_on_disk = true;
                        "Settings changed on disk. Reload and keep your edits, or revert to the file on disk.".into()
                    }
                    SaveError::Other(error) => error,
                });
                return self.validate_settings();
            }
        };

        self.leave_settings();
        self.apply_config(config)
    }

    pub(super) fn apply_config(&mut self, config: Config) -> Task<Message> {
        self.selection_changed();
        self.config_revision += 1;
        for activity in self.activity.values_mut() {
            activity.hub = Default::default();
            activity.references = None;
            activity.finding_references = false;
            if config.editor.is_some()
                && matches!(
                    activity.open_error,
                    Some(project_actions::OpenError::EditorNotConfigured)
                )
            {
                activity.open_error = None;
            }
        }
        let root_changed = self.args.root.is_none()
            && self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.config.resolved_projects_root() != config.resolved_projects_root()
            });
        if root_changed {
            self.snapshot = None;
            self.tree_state = Default::default();
            self.pinned_path = None;
            self.focus_after_scan = None;
        } else if let Some(snapshot) = self.snapshot.as_mut() {
            let snapshot = Arc::make_mut(snapshot);
            snapshot.config = config;
            for project in &mut snapshot.catalogue.projects {
                project.ownership = project
                    .git
                    .as_ref()
                    .map(|git| git.ownership(&snapshot.config));
            }
        }
        self.rebuild_visible();
        self.discard_scan = self.scanning;
        self.rescan_catalogue()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SettingsMessage as Edit;

    #[test]
    fn switching_the_active_root_is_a_draft_edit_that_save_writes_with_comments() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        for root in [&first, &second] {
            std::fs::create_dir_all(root).unwrap();
        }
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            format!(
                "# Mine\nprojects_root = {:?} # active\n",
                first.display().to_string()
            ),
        )
        .unwrap();
        let original = Config::load(&path).unwrap();
        let mut draft = Settings::draft(Some(path.clone()), Some(original.clone()), None);
        assert!(!draft.dirty());

        draft.set_folder(FolderField::Root, second.clone());
        draft.edit(Edit::UseRoot(Some(second.clone())));
        assert!(draft.dirty());
        assert!(draft.can_save());
        assert_eq!(Config::load(&path).unwrap(), original);

        draft.config.save_over(&path, &original).unwrap();
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.projects_root.as_ref(), Some(&second));
        assert_eq!(saved.additional_roots, [first.clone(), second.clone()]);
        assert!(saved.problems().is_empty(), "{:?}", saved.problems());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Mine\n"), "{text}");
        assert!(text.contains("# active"), "{text}");

        draft.edit(Edit::UseRoot(Some(first.clone())));
        assert_eq!(draft.config.projects_root.as_ref(), Some(&first));
        assert_eq!(draft.config.additional_roots, [first, second]);
    }

    #[test]
    fn a_typed_root_guards_the_draft_until_it_is_added_and_survives_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let active = dir.path().join("active");
        let extra = dir.path().join("extra");
        let original = Config {
            projects_root: Some(active.clone()),
            ..Config::default()
        };
        let mut draft = Settings::draft(None, Some(original.clone()), None);
        draft.edit(Edit::RootInput("ignored while hidden".into()));
        assert!(draft.root_input.is_none());
        draft.edit(Edit::ShowRootInput);
        assert_eq!(draft.root_input.as_deref(), Some(""));
        draft.edit(Edit::SubmitRoot);
        assert!(!draft.dirty());

        draft.edit(Edit::RootInput(format!("  {}  ", extra.display())));
        assert!(draft.dirty());
        assert!(!draft.can_save());

        let on_disk = Config {
            tmux_socket: Some("disk".into()),
            ..original.clone()
        };
        let mut reloaded = Settings::draft(None, Some(on_disk), None);
        reloaded.reapply(&draft);
        assert_eq!(reloaded.root_input, draft.root_input);
        assert!(!reloaded.can_save());

        reloaded.edit(Edit::SubmitRoot);
        assert!(reloaded.root_input.is_none());
        assert_eq!(
            reloaded.config.additional_roots,
            std::slice::from_ref(&extra)
        );
        assert_eq!(reloaded.config.tmux_socket.as_deref(), Some("disk"));
        assert!(reloaded.can_save());

        let mut kept = Settings::draft(None, Some(original), None);
        kept.reapply(&reloaded);
        assert_eq!(kept.config.additional_roots, std::slice::from_ref(&extra));

        reloaded.edit(Edit::RemoveRoot(active.clone()));
        assert_eq!(reloaded.config.projects_root.as_ref(), Some(&active));
        reloaded.edit(Edit::UseRoot(Some(extra.clone())));
        assert_eq!(
            reloaded.config.additional_roots,
            [active.clone(), extra.clone()]
        );
        reloaded.edit(Edit::RemoveRoot(extra.clone()));
        assert_eq!(
            reloaded.config.additional_roots,
            [active.clone(), extra.clone()]
        );
        reloaded.edit(Edit::RemoveRoot(active.join("")));
        assert_eq!(reloaded.config.additional_roots, [extra]);
        reloaded.edit(Edit::ShowRootInput);
        reloaded.edit(Edit::ShowRootInput);
        assert!(reloaded.root_input.is_none());
    }
}
