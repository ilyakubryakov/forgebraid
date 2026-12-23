use std::fmt;
use std::path::{Path, PathBuf};

use forgebraid_core::Config;
use forgebraid_core::config::same_root;
use forgebraid_core::detect::{self, Choice, RemoteSuggestion};
use iced::widget::combo_box;

use super::{Settings, management};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Editor,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandChoice {
    Known(&'static str),
    BuiltIn,
    Environment,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketChoice(pub Option<String>);

impl fmt::Display for SocketChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_deref().unwrap_or("Default"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderField {
    Projects,
    Root,
    Source,
    Reference,
}

impl FolderField {
    pub fn input_id(self) -> &'static str {
        match self {
            Self::Projects => "settings-projects-folder",
            Self::Root => "settings-root-folder",
            Self::Source => "settings-source-folder",
            Self::Reference => "settings-reference-folder",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Projects => "Choose the projects folder",
            Self::Root => "Add a project root",
            Self::Source => "Choose the ForgeBraid source folder",
            Self::Reference => "Add a reference folder",
        }
    }
}

/// The pages of the settings screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsCategory {
    #[default]
    General,
    Projects,
    Tools,
    References,
    Fleetwright,
    Advanced,
}

impl SettingsCategory {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Projects,
        Self::Tools,
        Self::References,
        Self::Fleetwright,
        Self::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Projects => "Projects",
            Self::Tools => "Editor and terminal",
            Self::References => "Reference search",
            Self::Fleetwright => "Fleetwright",
            Self::Advanced => "Advanced",
        }
    }

    /// The config keys edited on this page, so its tab can flag their problems.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::General | Self::Fleetwright => &[],
            Self::Projects => &["projects_root", "additional_roots", "personal_remotes"],
            Self::Tools => &["editor", "terminal"],
            Self::References => &["reference_roots"],
            Self::Advanced => &[
                "projects_root",
                "tmux_socket",
                "source_dir",
                "upstream_remote",
            ],
        }
    }
}

/// One row of the project root choices: the default root or a saved one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootChoice {
    /// The path as written in the config. `None` is the default root.
    pub path: Option<PathBuf>,
    /// Where the catalogue would be read from.
    pub resolved: Option<PathBuf>,
    /// Whether the draft has this root as `projects_root`.
    pub active: bool,
    /// Whether the saved config already uses this root.
    pub saved_active: bool,
}

#[derive(Debug, Clone)]
pub struct SettingsChoices {
    editors: Vec<Choice>,
    terminals: Vec<Choice>,
    pub sockets: combo_box::State<SocketChoice>,
    pub remotes: Vec<RemoteSuggestion>,
}

impl Default for SettingsChoices {
    fn default() -> Self {
        Self {
            editors: Vec::new(),
            terminals: Vec::new(),
            sockets: combo_box::State::new(vec![SocketChoice(None)]),
            remotes: Vec::new(),
        }
    }
}

impl SettingsChoices {
    pub(super) fn load() -> Self {
        let sockets = std::iter::once(SocketChoice(None)).chain(
            detect::tmux_sockets()
                .into_iter()
                .map(|name| SocketChoice(Some(name))),
        );
        Self {
            editors: detect::editors(),
            terminals: detect::terminals(),
            sockets: combo_box::State::new(sockets.collect()),
            remotes: Vec::new(),
        }
    }

    pub fn commands(&self, kind: CommandKind) -> &[Choice] {
        match kind {
            CommandKind::Editor => &self.editors,
            CommandKind::Terminal => &self.terminals,
        }
    }

    pub(super) fn current(
        &self,
        kind: CommandKind,
        argv: Option<&Vec<String>>,
        builtin: bool,
    ) -> CommandChoice {
        if builtin {
            CommandChoice::BuiltIn
        } else if kind == CommandKind::Editor && argv.is_none() {
            CommandChoice::Environment
        } else {
            detect::matching(self.commands(kind), argv).map_or(CommandChoice::Custom, |choice| {
                CommandChoice::Known(choice.id)
            })
        }
    }
}

impl Settings {
    pub(super) fn set_folder(&mut self, field: FolderField, path: PathBuf) {
        match field {
            FolderField::Projects => self.config.switch_projects_root(Some(path)),
            FolderField::Root => {
                self.root_input = None;
                self.config.add_root(path);
            }
            FolderField::Source => self.config.source_dir = Some(path),
            FolderField::Reference => {
                self.reference_input = None;
                let roots = self.config.reference_roots.get_or_insert_with(Vec::new);
                if !roots.contains(&path) {
                    roots.push(path);
                }
            }
        }
        self.error = None;
        self.folder_notice = None;
    }

    /// The default root followed by the saved roots, in a stable order.
    pub fn root_choices(&self) -> Vec<RootChoice> {
        let choice = |path: Option<PathBuf>| RootChoice {
            resolved: Config {
                projects_root: path.clone(),
                ..Config::default()
            }
            .resolved_projects_root(),
            active: uses_root(&self.config, path.as_deref()),
            saved_active: self
                .original
                .as_ref()
                .is_some_and(|original| uses_root(original, path.as_deref())),
            path,
        };
        std::iter::once(None)
            .chain(self.config.saved_roots().into_iter().map(Some))
            .map(choice)
            .collect()
    }

    /// Opens a settings page and closes the pickers of the page left behind.
    pub(super) fn show(&mut self, category: SettingsCategory) {
        if self.category != category {
            self.category = category;
            self.open_choices = None;
            self.theme_picker = false;
        }
    }

    pub fn has_problems(&self, category: SettingsCategory) -> bool {
        category
            .keys()
            .iter()
            .any(|key| self.problems_for(key).next().is_some())
    }

    pub fn suggests_pattern(&self, pattern: &str) -> bool {
        self.choices
            .remotes
            .iter()
            .any(|suggestion| same_pattern(pattern, &suggestion.pattern))
    }

    pub fn has_pattern(&self, pattern: &str) -> bool {
        self.config
            .personal_remotes
            .iter()
            .any(|value| same_pattern(value, pattern))
    }

    pub fn inherits_pattern(&self, pattern: &str) -> bool {
        let mut parent = pattern;
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            if self.has_pattern(prefix) {
                return true;
            }
            parent = prefix;
        }
        false
    }
}

fn uses_root(config: &Config, root: Option<&Path>) -> bool {
    match (config.projects_root.as_deref(), root) {
        (None, None) => true,
        (Some(active), Some(root)) => same_root(active, root),
        _ => false,
    }
}

pub(super) fn same_pattern(left: &str, right: &str) -> bool {
    fn parts(pattern: &str) -> (&str, &str) {
        let pattern = pattern.trim().trim_end_matches('/');
        pattern.split_once('/').unwrap_or((pattern, ""))
    }
    let (left_host, left_owner) = parts(left);
    let (right_host, right_owner) = parts(right);
    left_host.eq_ignore_ascii_case(right_host) && left_owner == right_owner
}

pub(super) fn personal_pattern(pattern: &str) -> Option<String> {
    forgebraid_core::config::personal_pattern(pattern).ok()
}

pub(super) fn source_path(config: &Config) -> Option<PathBuf> {
    (!cfg!(test) || config.source_dir.is_some())
        .then(|| config.resolved_source_dir(management::built_from()))
}

pub(super) fn source_remotes(source: &Path) -> Vec<String> {
    if !source.is_dir() {
        return Vec::new();
    }
    let mut remotes: Vec<_> = forgebraid_core::git::remotes(source)
        .unwrap_or_default()
        .into_iter()
        .map(|remote| remote.name)
        .collect();
    remotes.sort();
    remotes.dedup();
    remotes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SettingsMessage as Edit;

    #[test]
    fn command_choices_keep_defaults_and_preserve_custom_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let choice = |id, argv, in_terminal| Choice {
            id,
            name: id,
            argv: Some(argv),
            in_terminal,
            installed: Some(dir.path().join(id)),
            unsupported: None,
        };
        let custom_editor = vec!["my-editor".into(), "two words".into()];
        let custom_terminal = vec!["my-terminal".into(), "--".into()];
        let mut draft = Settings::draft(
            None,
            Some(Config {
                editor: Some(custom_editor.clone()),
                terminal: Some(custom_terminal.clone()),
                editor_in_terminal: Some(true),
                ..Config::default()
            }),
            None,
        );
        draft.choices = SettingsChoices {
            editors: vec![
                choice("vim", vec!["vim".into()], true),
                choice("code", vec!["code".into()], false),
            ],
            terminals: detect::terminals(),
            ..SettingsChoices::default()
        };
        for kind in [CommandKind::Editor, CommandKind::Terminal] {
            draft.edit(Edit::ChooseCommand(kind, CommandChoice::Custom));
        }
        assert_eq!(draft.config.editor.as_ref(), Some(&custom_editor));
        assert_eq!(draft.config.terminal.as_ref(), Some(&custom_terminal));
        draft.edit(Edit::ChooseCommand(
            CommandKind::Editor,
            CommandChoice::BuiltIn,
        ));
        assert!(draft.builtin);
        assert_eq!(draft.config.editor.as_ref(), Some(&custom_editor));
        assert_eq!(draft.config.editor_in_terminal, Some(true));

        draft.edit(Edit::ChooseCommand(
            CommandKind::Terminal,
            CommandChoice::Known(detect::DEFAULT_TERMINAL),
        ));
        assert!(draft.config.terminal.is_none());
        for (selected, argv, in_terminal) in [
            (
                CommandChoice::Known("vim"),
                Some(vec!["vim".to_owned()]),
                Some(true),
            ),
            (
                CommandChoice::Known("code"),
                Some(vec!["code".to_owned()]),
                None,
            ),
            (CommandChoice::Environment, None, None),
        ] {
            draft.edit(Edit::ChooseCommand(CommandKind::Editor, selected));
            assert_eq!(draft.config.editor, argv);
            assert_eq!(draft.config.editor_in_terminal, in_terminal);
            assert!(!draft.builtin);
        }
    }

    #[test]
    fn root_choices_offer_the_default_and_every_saved_root_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let mut draft = Settings::draft(
            None,
            Some(Config {
                projects_root: Some(first.clone()),
                additional_roots: vec![second.clone(), second.join("")],
                ..Config::default()
            }),
            None,
        );
        let rows = |draft: &Settings| -> Vec<(Option<PathBuf>, bool, bool)> {
            draft
                .root_choices()
                .into_iter()
                .map(|choice| (choice.path, choice.active, choice.saved_active))
                .collect()
        };
        assert_eq!(
            rows(&draft),
            [
                (None, false, false),
                (Some(first.clone()), true, true),
                (Some(second.clone()), false, false),
            ]
        );
        assert_eq!(draft.root_choices()[1].resolved.as_ref(), Some(&first));

        draft.edit(Edit::UseRoot(Some(second.clone())));
        assert_eq!(
            rows(&draft),
            [
                (None, false, false),
                (Some(first.clone()), false, true),
                (Some(second.clone()), true, false),
            ]
        );
        draft.edit(Edit::UseRoot(None));
        assert!(draft.config.projects_root.is_none());
        assert_eq!(rows(&draft)[0], (None, true, false));
        assert_eq!(rows(&draft).len(), 3);
    }

    #[test]
    fn folder_choices_add_roots_once_and_browsing_keeps_the_previous_root() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let third = dir.path().join("third");
        let mut draft = Settings::draft(
            None,
            Some(Config {
                projects_root: Some(first.clone()),
                ..Config::default()
            }),
            None,
        );
        draft.root_input = Some("typed".into());
        for _ in 0..2 {
            draft.set_folder(FolderField::Root, second.clone());
        }
        draft.set_folder(FolderField::Root, first.clone());
        assert!(draft.root_input.is_none());
        assert_eq!(draft.config.additional_roots, std::slice::from_ref(&second));
        assert_eq!(draft.config.projects_root.as_ref(), Some(&first));

        draft.set_folder(FolderField::Projects, third.clone());
        assert_eq!(draft.config.projects_root.as_ref(), Some(&third));
        assert_eq!(draft.config.additional_roots, [first, second]);
    }

    #[test]
    fn pages_flag_the_problems_of_their_own_keys() {
        let mut draft = Settings::draft(None, Some(Config::default()), None);
        assert!(
            SettingsCategory::ALL
                .iter()
                .all(|category| !draft.has_problems(*category))
        );
        draft.edit(Edit::Text(
            crate::app::TextField::Terminal,
            "term 'unfinished".into(),
        ));
        for category in SettingsCategory::ALL {
            assert_eq!(
                draft.has_problems(category),
                category == SettingsCategory::Tools,
                "{category:?}"
            );
        }
        draft.open_choices = Some(CommandKind::Editor);
        draft.theme_picker = true;
        draft.show(SettingsCategory::Tools);
        assert_eq!(draft.category, SettingsCategory::Tools);
        assert!(draft.open_choices.is_none());
        assert!(!draft.theme_picker);
    }
}
