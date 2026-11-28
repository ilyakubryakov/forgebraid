use std::fmt;
use std::net::Ipv6Addr;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderField {
    Projects,
    Source,
    Reference,
}

impl FolderField {
    pub fn input_id(self) -> &'static str {
        match self {
            Self::Projects => "settings-projects-folder",
            Self::Source => "settings-source-folder",
            Self::Reference => "settings-reference-folder",
        }
    }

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

pub(super) fn same_pattern(left: &str, right: &str) -> bool {
    fn parts(pattern: &str) -> (&str, &str) {
        let pattern = pattern.trim().trim_end_matches('/');
        pattern.split_once('/').unwrap_or((pattern, ""))
    }
    let (left_host, left_owner) = parts(left);
    let (right_host, right_owner) = parts(right);
    left_host.eq_ignore_ascii_case(right_host) && left_owner == right_owner
}

fn unbracket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

pub(super) fn personal_pattern(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    let (host, suffix) = pattern.split_at(pattern.find('/').unwrap_or(pattern.len()));
    let unbracketed = unbracket_host(host);
    let is_ipv6 = unbracketed.parse::<Ipv6Addr>().is_ok();
    let scp = pattern.split_once(':').is_some_and(|(authority, path)| {
        !authority.contains(['[', '/']) && !path.is_empty() && !is_ipv6
    });
    if host.is_empty() || pattern.contains("://") || pattern.contains('@') || scp {
        None
    } else if is_ipv6 {
        Some(format!("{unbracketed}{suffix}"))
    } else {
        Some(pattern.to_owned())
    }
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
            CommandChoice::Known("kitty"),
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
}
