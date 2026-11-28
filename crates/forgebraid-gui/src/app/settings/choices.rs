use std::fmt;
use std::path::{Path, PathBuf};

use forgebraid_core::Config;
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

#[derive(Debug, Clone, Copy)]
pub enum FolderField {
    Projects,
    Source,
    Reference,
}

impl FolderField {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Projects => "Choose the projects folder",
            Self::Source => "Choose the ForgeBraid source folder",
            Self::Reference => "Add a reference folder",
        }
    }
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
            FolderField::Projects => self.config.projects_root = Some(path),
            FolderField::Source => self.config.source_dir = Some(path),
            FolderField::Reference => {
                let roots = self.config.reference_roots.get_or_insert_with(Vec::new);
                if !roots.contains(&path) {
                    roots.push(path);
                }
            }
        }
        self.error = None;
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
