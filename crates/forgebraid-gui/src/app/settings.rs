use super::*;

use forgebraid_core::args;
use forgebraid_core::config::{ConfigError, Problem};

pub const EDITOR_INPUT: &str = "settings-editor";

#[derive(Debug, Clone, Copy)]
pub enum TextField {
    ProjectsRoot,
    Editor,
    Terminal,
    TmuxSocket,
    SourceDir,
    UpstreamRemote,
}

#[derive(Debug, Clone, Copy)]
pub enum ToggleField {
    EditorInTerminal,
    LaunchViaShell,
    DefaultReferenceRoots,
}

#[derive(Debug, Clone, Copy)]
pub enum ListField {
    PersonalRemotes,
    ReferenceRoots,
}

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    Open,
    OpenEditor,
    Cancel,
    Revert,
    ReloadKeepEdits,
    KeepEditing,
    Discard,
    Save,
    Loaded(u64, bool, Result<Box<Settings>, String>),
    Validated(u64, Result<Vec<Problem>, String>),
    Saved(u64, Result<Arc<Config>, SaveError>),
    Text(TextField, String),
    Toggle(ToggleField, bool),
    Add(ListField),
    Remove(ListField, usize),
    Item(ListField, usize, String),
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

#[derive(Debug, Clone, Copy)]
pub enum DiscardTarget {
    Settings,
    Window(window::Id),
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub path: Option<PathBuf>,
    pub config: Config,
    pub editor: String,
    pub terminal: String,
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

    fn load(args: &Args) -> Self {
        let path = config_path(args);
        let (original, error) = match load_config(args) {
            Ok(config) if path.is_some() => (Some(config), None),
            Ok(_) => (
                None,
                Some("Restart with --config to choose a settings file.".into()),
            ),
            Err(error) => (None, Some(display_error(error))),
        };
        Self::draft(path, original, error)
    }

    pub fn editable(&self) -> bool {
        self.original.is_some() && self.pending == Pending::Idle && self.discard.is_none()
    }

    fn dirty(&self) -> bool {
        self.original.as_ref().is_some_and(|original| {
            original != &self.config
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
            && self.editor_error.is_none()
            && self.terminal_error.is_none()
            && !self
                .config
                .reference_roots
                .iter()
                .flatten()
                .any(|path| path.as_os_str().is_empty())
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
        self.custom_reference_roots
            .clone_from(&previous.custom_reference_roots);
    }

    fn edit(&mut self, message: SettingsMessage) {
        match message {
            SettingsMessage::Text(field, text) => {
                let value = (!text.trim().is_empty()).then(|| text.clone());
                match field {
                    TextField::ProjectsRoot => self.config.projects_root = value.map(PathBuf::from),
                    TextField::SourceDir => self.config.source_dir = value.map(PathBuf::from),
                    TextField::UpstreamRemote => self.config.upstream_remote = value,
                    TextField::TmuxSocket => self.config.tmux_socket = value,
                    TextField::Editor => update_argv(
                        text,
                        &mut self.editor,
                        &mut self.config.editor,
                        &mut self.editor_error,
                    ),
                    TextField::Terminal => update_argv(
                        text,
                        &mut self.terminal,
                        &mut self.config.terminal,
                        &mut self.terminal_error,
                    ),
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
            SettingsMessage::Add(ListField::PersonalRemotes) => {
                self.config.personal_remotes.push(String::new());
            }
            SettingsMessage::Add(ListField::ReferenceRoots) => {
                if let Some(roots) = &mut self.config.reference_roots {
                    roots.push(PathBuf::new());
                }
            }
            SettingsMessage::Remove(ListField::PersonalRemotes, index) => {
                remove(&mut self.config.personal_remotes, index);
            }
            SettingsMessage::Remove(ListField::ReferenceRoots, index) => {
                if let Some(roots) = &mut self.config.reference_roots {
                    remove(roots, index);
                }
            }
            SettingsMessage::Item(ListField::PersonalRemotes, index, item) => {
                if let Some(value) = self.config.personal_remotes.get_mut(index) {
                    *value = item;
                }
            }
            SettingsMessage::Item(ListField::ReferenceRoots, index, item) => {
                if let Some(value) = self
                    .config
                    .reference_roots
                    .as_mut()
                    .and_then(|roots| roots.get_mut(index))
                {
                    *value = if item.trim().is_empty() {
                        PathBuf::new()
                    } else {
                        item.into()
                    };
                }
            }
            _ => {}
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
                        return iced::widget::operation::focus(EDITOR_INPUT);
                    }
                }
            }
            SettingsMessage::Cancel => {
                if !self.saving_settings()
                    && !self.confirm_settings_discard(DiscardTarget::Settings)
                {
                    self.leave_settings();
                }
            }
            SettingsMessage::KeepEditing => {
                if let Some(draft) = &mut self.settings {
                    draft.discard = None;
                }
            }
            SettingsMessage::Discard => {
                let Some(target) = self.settings.as_ref().and_then(|draft| draft.discard) else {
                    return Task::none();
                };
                self.leave_settings();
                if let DiscardTarget::Window(id) = target {
                    return self.request_close(id);
                }
            }
            SettingsMessage::Revert => return self.load_settings(false),
            SettingsMessage::ReloadKeepEdits => return self.load_settings(true),
            SettingsMessage::Save => return self.save_settings(),
            SettingsMessage::Loaded(revision, keep_edits, result)
                if revision == self.settings_revision =>
            {
                return self.finish_settings_load(keep_edits, result);
            }
            SettingsMessage::Validated(revision, result) if revision == self.settings_revision => {
                if let Some(draft) = &mut self.settings {
                    match result {
                        Ok(problems) => draft.problems = problems,
                        Err(error) => draft.validation_error = Some(error),
                    }
                }
            }
            SettingsMessage::Saved(revision, result) if revision == self.settings_revision => {
                return self.finish_settings_save(result);
            }
            message @ (SettingsMessage::Text(..)
            | SettingsMessage::Toggle(..)
            | SettingsMessage::Add(..)
            | SettingsMessage::Remove(..)
            | SettingsMessage::Item(..)) => {
                if let Some(draft) = &mut self.settings
                    && draft.editable()
                {
                    draft.edit(message);
                    draft.error = None;
                    return self.validate_settings();
                }
            }
            _ => {}
        }
        Task::none()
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
            if draft.discard.is_none() || matches!(target, DiscardTarget::Window(_)) {
                draft.discard = Some(target);
            }
            return true;
        }
        false
    }

    fn leave_settings(&mut self) {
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
            || keep_edits && !draft.changed_on_disk
        {
            return Task::none();
        }
        draft.pending = Pending::Loading;
        let revision = self.next_settings_revision();
        let args = self.args.clone();
        Task::perform(
            worker::run("load settings", move || Box::new(Settings::load(&args))),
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
        loaded.discard = previous.discard;
        let validate = loaded.original.is_some();
        let focus = previous.focus_editor && loaded.editable();
        self.settings = Some(*loaded);
        Task::batch([
            if validate {
                self.validate_settings()
            } else {
                Task::none()
            },
            if focus {
                iced::widget::operation::focus(EDITOR_INPUT)
            } else {
                Task::none()
            },
        ])
    }

    fn validate_settings(&mut self) -> Task<Message> {
        let Some(draft) = &mut self.settings else {
            return Task::none();
        };
        draft.problems.clear();
        draft.validation_error = None;
        let config = draft.config.clone();
        let revision = self.next_settings_revision();
        let (task, handle) = Task::perform(
            async move {
                tokio::time::sleep(Duration::from_millis(180)).await;
                worker::run("validate settings", move || config.problems()).await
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
