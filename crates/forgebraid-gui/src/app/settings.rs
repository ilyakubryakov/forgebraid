use super::*;

use forgebraid_core::args;
use forgebraid_core::config::Problem;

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
    Save,
    Text(TextField, String),
    Toggle(ToggleField, bool),
    Add(ListField),
    Remove(ListField, usize),
    Item(ListField, usize, String),
}

pub struct Settings {
    pub path: Option<PathBuf>,
    pub config: Config,
    pub editor: String,
    pub terminal: String,
    pub problems: Vec<Problem>,
    pub error: Option<String>,
    original: Option<Config>,
    editor_error: Option<String>,
    terminal_error: Option<String>,
    custom_reference_roots: Vec<PathBuf>,
}

impl Settings {
    fn load(args: &Args) -> Self {
        let path = args.config.clone().or_else(|| args.default_config.clone());
        let result = load_config(args).map_err(display_error);
        let (original, error) = match result {
            Ok(config) if path.is_some() => (Some(config), None),
            Ok(_) => (
                None,
                Some("Restart with --config to choose a settings file.".into()),
            ),
            Err(error) => (None, Some(error)),
        };
        let config = original.clone().unwrap_or_default();
        Self {
            path,
            editor: args::join(config.editor.as_deref().unwrap_or_default()),
            terminal: args::join(config.terminal.as_deref().unwrap_or_default()),
            problems: config.problems(),
            config,
            error,
            original,
            editor_error: None,
            terminal_error: None,
            custom_reference_roots: Vec::new(),
        }
    }

    pub fn editable(&self) -> bool {
        self.original.is_some()
    }

    pub fn can_save(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|original| original != &self.config)
            && self.editor_error.is_none()
            && self.terminal_error.is_none()
            && !self
                .config
                .reference_roots
                .iter()
                .flatten()
                .any(|path| path.as_os_str().is_empty())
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
                ToggleField::EditorInTerminal => self.config.editor_in_terminal = Some(enabled),
                ToggleField::LaunchViaShell => self.config.launch_via_shell = Some(enabled),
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
            _ => return,
        }
        self.problems = self.config.problems();
        for (key, error) in [
            ("editor", &self.editor_error),
            ("terminal", &self.terminal_error),
        ] {
            if let Some(message) = error {
                self.problems.retain(|problem| problem.key != key);
                self.problems.push(Problem {
                    key,
                    message: message.clone(),
                });
            }
        }
    }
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
                if self.settings.is_none() {
                    self.selection_changed();
                    self.settings = Some(Settings::load(&self.args));
                }
                if matches!(message, SettingsMessage::OpenEditor)
                    && self.settings.as_ref().is_some_and(Settings::editable)
                {
                    return iced::widget::operation::focus(EDITOR_INPUT);
                }
            }
            SettingsMessage::Cancel => self.settings = None,
            SettingsMessage::Revert if self.settings.is_some() => {
                self.settings = Some(Settings::load(&self.args));
            }
            SettingsMessage::Save => return self.save_settings(),
            message => {
                if let Some(settings) = &mut self.settings
                    && settings.editable()
                {
                    settings.edit(message);
                }
            }
        }
        Task::none()
    }

    fn save_settings(&mut self) -> Task<Message> {
        let Some(settings) = &mut self.settings else {
            return Task::none();
        };
        if !settings.can_save() {
            return Task::none();
        }
        let Some((path, original)) = settings.path.as_ref().zip(settings.original.as_ref()) else {
            return Task::none();
        };
        let saved = settings
            .config
            .save_over(path, original)
            .and_then(|()| Config::load(path));
        let config = match saved {
            Ok(config) => config,
            Err(error) => {
                settings.error = Some(match error {
                    forgebraid_core::config::ConfigError::Changed(_) => {
                        "Settings changed on disk. Revert to reload the file before editing again."
                            .into()
                    }
                    error => display_error(error),
                });
                return Task::none();
            }
        };

        self.settings = None;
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
