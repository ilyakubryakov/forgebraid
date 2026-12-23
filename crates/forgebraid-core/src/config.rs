use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::platform::dirs;
use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects_root: Option<PathBuf>,
    /// Saved project roots to switch between. `projects_root` stays the active one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_roots: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub personal_remotes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_roots: Option<Vec<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_remote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmux_socket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_via_shell: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor_in_terminal: Option<bool>,
}

const KEYS: &[&str] = &[
    "projects_root",
    "additional_roots",
    "personal_remotes",
    "reference_roots",
    "source_dir",
    "upstream_remote",
    "tmux_socket",
    "launch_via_shell",
    "terminal",
    "editor",
    "editor_in_terminal",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub key: &'static str,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("cannot update {path}: {message}")]
    Edit { path: PathBuf, message: String },
    #[error("{0} was changed since it was loaded: reload the settings and try again")]
    Changed(PathBuf),
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let read = |source| ConfigError::Read {
            path: path.to_owned(),
            source,
        };
        let bytes = match std::fs::metadata(path) {
            Ok(metadata)
                if !metadata.is_file()
                    && !crate::platform::is_char_device(&metadata.file_type()) =>
            {
                return Err(read(std::io::Error::other("not a regular file")));
            }
            Ok(metadata) if metadata.is_file() => {
                crate::atomic::read_regular(path).map_err(read)?
            }
            _ => std::fs::read(path).map_err(read)?,
        };
        let text = String::from_utf8(bytes)
            .map_err(|error| read(std::io::Error::new(std::io::ErrorKind::InvalidData, error)))?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let dangling = path.ancestors().skip(1).find(|ancestor| {
                    ancestor
                        .symlink_metadata()
                        .is_ok_and(|metadata| metadata.file_type().is_symlink())
                        && std::fs::metadata(ancestor).is_err()
                });
                match dangling {
                    Some(link) => Err(ConfigError::Read {
                        path: link.to_owned(),
                        source: std::io::Error::other("a dangling symlink in the config path"),
                    }),
                    None => Ok(Self::default()),
                }
            }
            _ => Self::load(path),
        }
    }

    /// Writes the config to `path`, keeping comments, key order and formatting of the
    /// keys already there; values that did not change are left as written. A
    /// symlinked config is written at its target, so files managed from a dotfiles
    /// folder stay links.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.write(path, None)
    }

    /// Like [`Config::save`], but refuses with [`ConfigError::Changed`] when the file no
    /// longer holds `loaded`, so an edit made by hand meanwhile is not overwritten.
    pub fn save_over(&self, path: &Path, loaded: &Config) -> Result<(), ConfigError> {
        self.write(path, Some(loaded))
    }

    fn write(&self, path: &Path, loaded: Option<&Config>) -> Result<(), ConfigError> {
        let edit = |message: String| ConfigError::Edit {
            path: path.to_owned(),
            message,
        };
        let target = resolve_target(path)?;
        let parent = match target.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        std::fs::create_dir_all(&parent).map_err(|source| ConfigError::Write {
            path: parent.clone(),
            source,
        })?;
        let _lock = crate::atomic::DirLock::take(&parent).map_err(|source| ConfigError::Write {
            path: parent.clone(),
            source,
        })?;
        if target.symlink_metadata().is_ok() {
            crate::atomic::check_replaceable(&target).map_err(edit)?;
        }
        let current = read_existing(&target)?;
        let on_disk: Config =
            toml::from_str(current.as_deref().unwrap_or_default()).map_err(|source| {
                ConfigError::Parse {
                    path: target.clone(),
                    source,
                }
            })?;
        if loaded.is_some_and(|loaded| *loaded != on_disk) {
            return Err(ConfigError::Changed(target));
        }
        if on_disk == *self && current.is_some() {
            return Ok(());
        }
        let mut document: toml_edit::DocumentMut =
            current
                .as_deref()
                .unwrap_or_default()
                .parse()
                .map_err(|error: toml_edit::TomlError| edit(error.to_string()))?;
        let fresh = toml_edit::ser::to_document(self).map_err(|error| edit(error.to_string()))?;
        let mut removed = Vec::new();
        for key in KEYS {
            match fresh.get(key) {
                Some(item) => match document.get_mut(key) {
                    Some(existing) if same_value(key, existing, item) => {}
                    Some(existing) => {
                        let mut item = item.clone();
                        if let (Some(old), Some(new)) = (existing.as_value(), item.as_value_mut()) {
                            if let (Some(old), Some(new_array)) = (old.as_array(), new.as_array()) {
                                *new = toml_edit::Value::Array(merge_array(old, new_array));
                            }
                            *new.decor_mut() = old.decor().clone();
                        }
                        *existing = item;
                    }
                    None => {
                        document.insert(key, item.clone());
                    }
                },
                None => {
                    let unchanged = document
                        .get(key)
                        .and_then(|existing| read_key(key, existing))
                        .is_some_and(|alone| alone == Config::default());
                    if !unchanged {
                        removed.push(*key);
                    }
                }
            }
        }
        for key in removed {
            remove_keeping_context(&mut document, key);
        }
        let text = document.to_string();
        let reread: Config = toml::from_str(&text).map_err(|error| edit(error.to_string()))?;
        if &reread != self {
            return Err(edit(
                "the written config would read back differently".into(),
            ));
        }
        crate::atomic::write_atomically(
            &target,
            text.as_bytes(),
            current.as_deref().map(str::as_bytes),
            Some(path),
        )
        .map_err(|error| match error {
            crate::atomic::WriteError::Changed => ConfigError::Changed(target.clone()),
            crate::atomic::WriteError::Io(source) => ConfigError::Write {
                path: target.clone(),
                source,
            },
        })
    }

    /// Values that would make an action fail later, reported per key so a settings
    /// screen can show them next to the field.
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut report =
            |key: &'static str, message: String| problems.push(Problem { key, message });
        if let Some(root) = &self.projects_root
            && let root = expand_home(root)
            && !root.is_dir()
        {
            report(
                "projects_root",
                format!("{} is not a folder", root.display()),
            );
        }
        for (index, root) in self.additional_roots.iter().enumerate() {
            if root.as_os_str().is_empty() {
                report("additional_roots", "a saved root has no path".into());
                continue;
            }
            if self.additional_roots[..index]
                .iter()
                .any(|earlier| same_root(earlier, root))
            {
                report(
                    "additional_roots",
                    format!("{} is listed twice", root.display()),
                );
                continue;
            }
            let root = expand_home(root);
            if !root.is_dir() {
                report(
                    "additional_roots",
                    format!("{} is not a folder", root.display()),
                );
            }
        }
        for pattern in &self.personal_remotes {
            if let Err(message) = personal_pattern(pattern) {
                report("personal_remotes", message);
            }
        }
        if let Some(roots) = &self.reference_roots {
            for root in roots {
                let root = expand_home(root);
                if root.symlink_metadata().is_err() {
                    report(
                        "reference_roots",
                        format!("{} does not exist", root.display()),
                    );
                }
            }
        }
        if let Some(dir) = &self.source_dir {
            let dir = expand_home(dir);
            if !dir.join("Cargo.toml").is_file() {
                report("source_dir", format!("{} has no Cargo.toml", dir.display()));
            }
        }
        if let Some(remote) = &self.upstream_remote
            && remote.trim().is_empty()
        {
            report("upstream_remote", "the remote name is empty".into());
        }
        if let Some(socket) = &self.tmux_socket
            && (socket.is_empty() || socket.contains('/'))
        {
            report("tmux_socket", "use a socket name without `/`".into());
        }
        if let Some(terminal) = &self.terminal
            && let Some(message) = argv_problem(terminal, crate::hub::launch::TERMINAL_PLACEHOLDERS)
        {
            report("terminal", message);
        }
        if let Some(editor) = &self.editor {
            let program_is_placeholder = editor
                .first()
                .is_some_and(|program| crate::editor::PLACEHOLDERS.contains(&program.as_str()));
            if let Some(message) = argv_problem(editor, crate::editor::PLACEHOLDERS) {
                report("editor", message);
            } else if program_is_placeholder {
                report("editor", "the first word must be the editor program".into());
            }
        }
        problems
    }

    pub fn default_path() -> Option<PathBuf> {
        dirs::config_file()
    }

    pub fn data_dir() -> Option<PathBuf> {
        dirs::data_dir()
    }

    pub fn cache_dir() -> Option<PathBuf> {
        dirs::cache_dir()
    }

    pub fn resolved_source_dir(&self, built_from: &Path) -> PathBuf {
        match &self.source_dir {
            Some(dir) => expand_home(dir),
            None => built_from.to_owned(),
        }
    }

    pub fn state_dir() -> Option<PathBuf> {
        dirs::state_dir()
    }

    pub fn resolved_projects_root(&self) -> Option<PathBuf> {
        match &self.projects_root {
            Some(root) => Some(expand_home(root)),
            None => Self::default_projects_root(),
        }
    }

    /// The root used when `projects_root` is not set.
    pub fn default_projects_root() -> Option<PathBuf> {
        home_dir().map(|home| home.join("Projects"))
    }

    /// The saved roots as written, each listed once: an explicit `projects_root` that
    /// is not among `additional_roots` comes first, then `additional_roots` in order.
    /// The default root is not listed; see [`Config::default_projects_root`].
    pub fn saved_roots(&self) -> Vec<PathBuf> {
        let active = self.projects_root.iter().filter(|active| {
            !self
                .additional_roots
                .iter()
                .any(|saved| same_root(saved, active))
        });
        let mut roots: Vec<PathBuf> = Vec::new();
        for root in active.chain(&self.additional_roots) {
            if !root.as_os_str().is_empty() && !roots.iter().any(|saved| same_root(saved, root)) {
                roots.push(root.clone());
            }
        }
        roots
    }

    pub fn resolved_additional_roots(&self) -> Vec<PathBuf> {
        self.additional_roots
            .iter()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| expand_home(p))
            .collect()
    }

    /// Whether `root` is the root the catalogue is read from.
    pub fn is_active_root(&self, root: &Path) -> bool {
        self.resolved_projects_root()
            .is_some_and(|active| active == expand_home(root))
    }

    /// Adds `root` to the saved roots unless it is already there, is the active root or
    /// is the default root, which is always on offer. Returns whether the list changed.
    pub fn add_root(&mut self, root: PathBuf) -> bool {
        if root.as_os_str().is_empty()
            || self
                .saved_roots()
                .iter()
                .any(|saved| same_root(saved, &root))
            || Self::default_projects_root().is_some_and(|default| default == expand_home(&root))
        {
            return false;
        }
        self.additional_roots.push(root);
        true
    }

    /// Makes `root` the active root (`None` is the default root). The root that was
    /// active stays in the saved roots, so switching back is one step.
    pub fn switch_projects_root(&mut self, root: Option<PathBuf>) {
        let root = root.filter(|root| !root.as_os_str().is_empty());
        if let Some(previous) = self.projects_root.take()
            && !previous.as_os_str().is_empty()
            && !self
                .additional_roots
                .iter()
                .any(|saved| same_root(saved, &previous))
            && Self::default_projects_root().is_none_or(|default| default != expand_home(&previous))
        {
            self.additional_roots.insert(0, previous);
        }
        self.projects_root = root;
    }

    /// The configured (or default) reference roots, plus the tags file, which holds
    /// absolute project paths a move has to rewrite.
    pub fn resolved_reference_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = match &self.reference_roots {
            Some(roots) => roots.iter().map(|root| expand_home(root)).collect(),
            None => home_dir()
                .map(|home| dirs::default_reference_roots(&home))
                .unwrap_or_default(),
        };
        if let Some(tags) = crate::tags::default_path().filter(|tags| tags.is_file())
            && !roots.iter().any(|root| tags.starts_with(root))
        {
            roots.push(tags);
        }
        roots
    }

    pub fn launch_via_shell(&self) -> bool {
        self.launch_via_shell.unwrap_or(true)
    }

    pub fn ownership(&self, location: &RemoteLocation) -> Ownership {
        match location {
            RemoteLocation::Local { .. } => Ownership::Local,
            RemoteLocation::Hosted { host, path } => {
                if self
                    .personal_remotes
                    .iter()
                    .any(|pattern| matches_personal(pattern, host, path))
                {
                    Ownership::Personal
                } else {
                    Ownership::Work
                }
            }
            RemoteLocation::Unknown { .. } => Ownership::Work,
        }
    }
}

/// Checks a `personal_remotes` pattern and returns it in the form remotes are matched
/// in: `host`, `host/owner` or `host/group/subgroup`, an IPv6 host without brackets,
/// no trailing slash.
pub fn personal_pattern(input: &str) -> Result<String, String> {
    let form = |what: &str| {
        format!(
            "{what:?}: write a host or host/owner, e.g. github.com/alice or gitlab.example.org/team/sub"
        )
    };
    let pattern = input.trim().trim_end_matches('/');
    if pattern.is_empty() {
        return Err("an empty pattern matches nothing".into());
    }
    if pattern.contains("://")
        || pattern.contains('@')
        || pattern
            .chars()
            .any(|character| character.is_whitespace() || character == '\\')
    {
        return Err(form(input.trim()));
    }
    let (host, rest) = pattern.split_at(pattern.find('/').unwrap_or(pattern.len()));
    let host = match host.strip_prefix('[') {
        Some(inner) => inner
            .strip_suffix(']')
            .filter(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
            .ok_or_else(|| form(input.trim()))?,
        None if host.contains(':') => {
            if host.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(form(input.trim()));
            }
            host
        }
        None => host,
    };
    if host.is_empty() || rest.split('/').skip(1).any(str::is_empty) {
        return Err(form(input.trim()));
    }
    Ok(format!("{}{rest}", host.to_ascii_lowercase()))
}

fn argv_problem(argv: &[String], placeholders: &[&str]) -> Option<String> {
    if argv.first().is_none_or(|program| program.trim().is_empty()) {
        return Some("the command is empty".into());
    }
    argv.iter()
        .find(|part| {
            !placeholders.contains(&part.as_str())
                && placeholders
                    .iter()
                    .any(|placeholder| part.contains(placeholder))
        })
        .map(|part| {
            format!(
                "{part:?} embeds a placeholder: use {} as a whole argument",
                placeholders.join(", ")
            )
        })
}

fn resolve_target(path: &Path) -> Result<PathBuf, ConfigError> {
    match crate::platform::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if path.symlink_metadata().is_ok() {
                return Err(ConfigError::Edit {
                    path: path.to_owned(),
                    message: "the config is a dangling symlink".into(),
                });
            }
            Ok(std::path::absolute(path).unwrap_or_else(|_| path.to_owned()))
        }
        Err(source) => Err(ConfigError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

fn read_existing(target: &Path) -> Result<Option<String>, ConfigError> {
    match crate::atomic::read_regular(target).and_then(|bytes| {
        String::from_utf8(bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Read {
            path: target.to_owned(),
            source,
        }),
    }
}

fn read_key(key: &str, item: &toml_edit::Item) -> Option<Config> {
    let mut probe = toml_edit::DocumentMut::new();
    probe.insert(key, item.clone());
    toml::from_str::<Config>(&probe.to_string()).ok()
}

fn same_value(key: &str, existing: &toml_edit::Item, fresh: &toml_edit::Item) -> bool {
    matches!((read_key(key, existing), read_key(key, fresh)), (Some(a), Some(b)) if a == b)
}

/// Keeps the entries the user already had, with their comments, in the order of the
/// new array. toml_edit stores the comment written after an entry's comma at the start
/// of the next entry's prefix (or of the array's trailing text), followed by any
/// standalone comment lines and the indentation of that next entry; the prefix is
/// split back into those parts so each comment stays with its own entry. Standalone
/// lines above a removed entry go with it, unless a blank line separates them: those
/// move to the end of the array.
fn merge_array(old: &toml_edit::Array, new: &toml_edit::Array) -> toml_edit::Array {
    struct Parts<'a> {
        after_previous: &'a str,
        lead: &'a str,
        indent: &'a str,
    }
    fn parts(text: &str) -> Parts<'_> {
        let Some(first) = text.find('\n') else {
            return Parts {
                after_previous: "",
                lead: "",
                indent: text,
            };
        };
        let last = text.rfind('\n').unwrap_or(first);
        Parts {
            after_previous: &text[..=first],
            lead: &text[first + 1..=last],
            indent: &text[last + 1..],
        }
    }
    fn prefix(value: &toml_edit::Value) -> &str {
        value
            .decor()
            .prefix()
            .and_then(|prefix| prefix.as_str())
            .unwrap_or_default()
    }
    struct Entry<'a> {
        value: &'a toml_edit::Value,
        lead: &'a str,
        indent: &'a str,
        after: &'a str,
    }
    let values: Vec<&toml_edit::Value> = old.iter().collect();
    // Without a trailing comma, the text between the last entry and `]` is that
    // entry's suffix rather than the array's trailing text.
    let mut trailing_text = old.trailing().as_str().unwrap_or_default().to_owned();
    if !old.trailing_comma()
        && let Some(suffix) = values
            .last()
            .and_then(|last| last.decor().suffix())
            .and_then(|suffix| suffix.as_str())
            .filter(|suffix| suffix.contains('\n'))
    {
        trailing_text.insert_str(0, suffix);
    }
    let trailing = parts(&trailing_text);
    let multiline = values.iter().any(|value| prefix(value).contains('\n'))
        || !trailing.after_previous.is_empty();
    let header = match values.first() {
        Some(first) => parts(prefix(first)).after_previous.to_owned(),
        None => format!("{}{}", trailing.after_previous, trailing.lead),
    };
    let footer = if values.is_empty() { "" } else { trailing.lead };
    let indent = values
        .first()
        .map_or("  ", |value| parts(prefix(value)).indent)
        .to_owned();
    let mut entries: Vec<Option<Entry>> = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let own = parts(prefix(value));
            Some(Entry {
                value,
                lead: own.lead,
                indent: own.indent,
                after: match values.get(index + 1) {
                    Some(next) => parts(prefix(next)).after_previous,
                    None => trailing.after_previous,
                },
            })
        })
        .collect();
    let mut merged = toml_edit::Array::new();
    let mut previous_after = header.clone();
    for (index, wanted) in new.iter().enumerate() {
        let reused = entries.iter_mut().find_map(|slot| {
            let matches = slot.as_ref().is_some_and(|entry| {
                entry.value.as_str().is_some() && entry.value.as_str() == wanted.as_str()
            });
            if matches { slot.take() } else { None }
        });
        let (mut value, lead, own_indent, after) = match reused {
            Some(entry) => (
                entry.value.clone(),
                entry.lead,
                entry.indent.to_owned(),
                entry.after,
            ),
            None => (
                wanted.clone(),
                "",
                indent.clone(),
                if multiline { "\n" } else { "" },
            ),
        };
        let own_indent = match (multiline, index) {
            (true, _) => own_indent,
            (false, 0) => String::new(),
            (false, _) => " ".to_owned(),
        };
        let break_before_lead = if !lead.is_empty() && !previous_after.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        value.decor_mut().set_prefix(format!(
            "{previous_after}{break_before_lead}{lead}{own_indent}"
        ));
        let suffix_has_text = value
            .decor()
            .suffix()
            .and_then(|suffix| suffix.as_str())
            .is_some_and(|suffix| suffix.contains('\n') || suffix.contains('#'));
        if value.decor().suffix().is_none() || suffix_has_text {
            value.decor_mut().set_suffix("");
        }
        merged.push_formatted(value);
        previous_after = after.to_owned();
    }
    let mut kept = String::new();
    for entry in entries.into_iter().flatten() {
        if let Some(end) = blank_line_end(entry.lead) {
            kept.push_str(&entry.lead[..end]);
        }
    }
    let trailing = if merged.is_empty() {
        format!("{header}{kept}{footer}{}", trailing.indent)
    } else {
        format!("{previous_after}{kept}{footer}{}", trailing.indent)
    };
    merged.set_trailing(trailing);
    merged.set_trailing_comma(old.trailing_comma() && !merged.is_empty());
    *merged.decor_mut() = old.decor().clone();
    merged
}

/// The end of the last line holding nothing but whitespace (`\r` included).
fn blank_line_end(text: &str) -> Option<usize> {
    let mut end = None;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            if text[start..index].trim().is_empty() {
                end = Some(index + 1);
            }
            start = index + 1;
        }
    }
    end
}

/// Comment lines above a key belong to it in toml_edit, so removing the key would
/// also remove a file header or a section comment. What is separated from the key by a
/// blank line is moved to whatever follows; the lines right above it go with it.
fn remove_keeping_context(document: &mut toml_edit::DocumentMut, key: &str) {
    let prefix = document
        .as_table()
        .key(key)
        .and_then(|key| key.leaf_decor().prefix())
        .and_then(|prefix| prefix.as_str())
        .map(str::to_owned)
        .unwrap_or_default();
    let next = {
        let keys: Vec<String> = document.iter().map(|(name, _)| name.to_owned()).collect();
        keys.iter()
            .position(|name| name == key)
            .and_then(|index| keys.get(index + 1).cloned())
    };
    if document.remove(key).is_none() {
        return;
    }
    let kept = match blank_line_end(&prefix) {
        Some(end) => &prefix[..end],
        None => "",
    };
    if kept.is_empty() {
        return;
    }
    match next.and_then(|name| document.key_mut(&name)) {
        Some(mut next) => {
            let decor = next.leaf_decor_mut();
            let old = decor
                .prefix()
                .and_then(|prefix| prefix.as_str())
                .unwrap_or_default()
                .to_owned();
            decor.set_prefix(format!("{kept}{old}"));
        }
        None => {
            let trailing = document.trailing().as_str().unwrap_or_default().to_owned();
            document.set_trailing(format!("{kept}{trailing}"));
        }
    }
}

fn matches_personal(pattern: &str, host: &str, path: &str) -> bool {
    let pattern = pattern.trim().trim_end_matches('/');
    let (pattern_host, pattern_owner) = match pattern.split_once('/') {
        Some((host, owner)) => (host, Some(owner)),
        None => (pattern, None),
    };
    if !pattern_host.eq_ignore_ascii_case(host) {
        return false;
    }
    match pattern_owner {
        None => true,
        Some(owner) => path
            .strip_prefix(owner)
            .is_some_and(|rest| rest.starts_with('/')),
    }
}

pub fn home_dir() -> Option<PathBuf> {
    dirs::home_dir()
}

fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    }
}

/// Whether two roots name the same folder once `~` is expanded. Symlinks are not
/// followed, so this stays cheap and works for folders that do not exist yet.
pub fn same_root(left: &Path, right: &Path) -> bool {
    expand_home(left) == expand_home(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additional_roots_default_to_empty_and_round_trip_with_comments() {
        assert!(Config::default().additional_roots.is_empty());
        assert!(
            toml::from_str::<Config>("projects_root = \"~/Code\"\n")
                .unwrap()
                .additional_roots
                .is_empty()
        );
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        let play = dir.path().join("play");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&play).unwrap();
        let before = format!(
            "# Header\nprojects_root = {:?} # active\nadditional_roots = [\n  {:?}, # client work\n]\ntmux_socket = \"a\"\n",
            work.display().to_string(),
            work.display().to_string(),
        );
        let after = save_text(&before, |config| {
            assert!(config.add_root(play.clone()));
            assert!(!config.add_root(play.clone()));
            assert!(!config.add_root(work.clone()));
        });
        assert!(after.starts_with("# Header\n"), "{after}");
        assert!(after.contains("# active"), "{after}");
        assert!(after.contains("# client work"), "{after}");
        assert!(after.ends_with("tmux_socket = \"a\"\n"), "{after}");
        let config: Config = toml::from_str(&after).unwrap();
        assert_eq!(config.additional_roots, [work.clone(), play.clone()]);
        assert!(config.problems().is_empty(), "{:?}", config.problems());

        let emptied = save_text(&after, |config| config.additional_roots.clear());
        assert!(!emptied.contains("additional_roots"), "{emptied}");
        assert!(emptied.contains("# active"), "{emptied}");
        let added = save_text("tmux_socket = \"a\"\n", |config| {
            config.additional_roots.push(work.clone())
        });
        assert!(added.starts_with("tmux_socket = \"a\"\n"), "{added}");
        assert!(added.contains("additional_roots"), "{added}");
    }

    #[test]
    fn switching_the_active_root_keeps_every_saved_root() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let mut config = Config {
            projects_root: Some(first.clone()),
            additional_roots: vec![second.clone()],
            ..Config::default()
        };
        assert_eq!(config.saved_roots(), [first.clone(), second.clone()]);
        assert!(config.is_active_root(&first));
        assert!(!config.is_active_root(&second));

        config.switch_projects_root(Some(second.clone()));
        assert_eq!(config.projects_root.as_ref(), Some(&second));
        assert_eq!(config.additional_roots, [first.clone(), second.clone()]);
        assert_eq!(config.saved_roots(), [first.clone(), second.clone()]);
        assert!(config.is_active_root(&second));

        config.switch_projects_root(Some(first.clone()));
        assert_eq!(config.additional_roots, [first.clone(), second.clone()]);
        config.switch_projects_root(None);
        assert!(config.projects_root.is_none());
        assert_eq!(config.saved_roots(), [first.clone(), second.clone()]);
        assert_eq!(
            config.resolved_projects_root(),
            Config::default_projects_root()
        );
    }

    #[test]
    fn saved_roots_that_are_missing_empty_or_repeated_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let config = Config {
            additional_roots: vec![
                real.clone(),
                dir.path().join("missing"),
                file,
                PathBuf::new(),
                real.join(""),
            ],
            ..Config::default()
        };
        let messages: Vec<String> = config
            .problems()
            .into_iter()
            .filter(|problem| problem.key == "additional_roots")
            .map(|problem| problem.message)
            .collect();
        assert_eq!(messages.len(), 4, "{messages:?}");
        assert!(messages[0].contains("missing"), "{messages:?}");
        assert!(messages[1].ends_with("is not a folder"), "{messages:?}");
        assert!(messages[2].contains("no path"), "{messages:?}");
        assert!(messages[3].contains("listed twice"), "{messages:?}");
        assert_eq!(config.saved_roots().len(), 3);
    }

    fn hosted(host: &str, path: &str) -> RemoteLocation {
        RemoteLocation::Hosted {
            host: host.into(),
            path: path.into(),
        }
    }

    #[test]
    fn owner_pattern_matches_whole_path_segment() {
        let config = Config {
            personal_remotes: vec!["github.com/alice".into(), "git.example.org".into()],
            ..Config::default()
        };
        assert_eq!(
            config.ownership(&hosted("github.com", "alice/tool")),
            Ownership::Personal
        );
        assert_eq!(
            config.ownership(&hosted("GitHub.com", "alice/group/tool")),
            Ownership::Personal
        );
        assert_eq!(
            config.ownership(&hosted("github.com", "Alice/tool")),
            Ownership::Work
        );
        assert_eq!(
            config.ownership(&hosted("github.com", "alicecorp/tool")),
            Ownership::Work
        );
        assert_eq!(
            config.ownership(&hosted("git.example.org", "anyone/tool")),
            Ownership::Personal
        );
        assert_eq!(
            config.ownership(&hosted("gitlab.com", "alice/tool")),
            Ownership::Work
        );
    }

    #[test]
    fn unknown_remotes_count_as_work() {
        let config = Config::default();
        assert_eq!(
            config.ownership(&RemoteLocation::Unknown {
                url: "weird".into()
            }),
            Ownership::Work
        );
    }

    #[test]
    fn save_leaves_unchanged_values_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = "terminal = [\n  \"kitty\", # my terminal\n  \"-d\",\n  \"{dir}\",\n]\ntmux_socket = 'agents' # sock\n";
        std::fs::write(&path, text).unwrap();
        let mut config = Config::load(&path).unwrap();
        config.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        config.launch_via_shell = Some(false);
        config.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with(text), "{saved}");
    }

    #[test]
    fn removing_a_key_keeps_the_header_and_drops_only_its_own_comment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# Header of file\n\n# root\nprojects_root = \"~/x\"\ntmux_socket = \"a\"\n",
        )
        .unwrap();
        let mut config = Config::load(&path).unwrap();
        config.projects_root = None;
        config.save(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Header of file\n\ntmux_socket = \"a\"\n"
        );
        std::fs::write(
            &path,
            "tmux_socket = \"a\"\n\n# footer\n\nterminal = [\"t\"]\n",
        )
        .unwrap();
        let mut config = Config::load(&path).unwrap();
        config.terminal = None;
        config.save(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "tmux_socket = \"a\"\n\n# footer\n\n"
        );
    }

    #[test]
    fn save_over_refuses_a_file_changed_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "tmux_socket = \"a\"\n").unwrap();
        let loaded = Config::load(&path).unwrap();
        let mut edited = loaded.clone();
        edited.launch_via_shell = Some(false);
        std::fs::write(&path, "tmux_socket = \"b\"\n").unwrap();
        assert!(matches!(
            edited.save_over(&path, &loaded),
            Err(ConfigError::Changed(_))
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "tmux_socket = \"b\"\n"
        );
        let fresh = Config::load(&path).unwrap();
        edited.tmux_socket = fresh.tmux_socket.clone();
        edited.save_over(&path, &fresh).unwrap();
        let missing = dir.path().join("new.toml");
        edited.save_over(&missing, &Config::default()).unwrap();
        std::fs::write(&path, "future_key = 1\n").unwrap();
        assert!(matches!(edited.save(&path), Err(ConfigError::Parse { .. })));
    }

    fn save_text(before: &str, change: impl FnOnce(&mut Config)) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, before).unwrap();
        let mut config = Config::load(&path).unwrap();
        change(&mut config);
        config.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        text
    }

    #[test]
    fn changed_arrays_keep_the_comments_of_kept_entries() {
        let before = "personal_remotes = [\n  \"github.com/alice\", # mine\n  \"git.example.org\", # home\n]\n";
        let appended = save_text(before, |config| {
            config.personal_remotes.push("code.example.net".into())
        });
        assert_eq!(
            appended,
            "personal_remotes = [\n  \"github.com/alice\", # mine\n  \"git.example.org\", # home\n  \"code.example.net\",\n]\n"
        );
        let removed = save_text(before, |config| {
            config.personal_remotes.remove(0);
        });
        assert!(
            removed.contains("\"git.example.org\", # home\n]"),
            "{removed}"
        );
        assert!(!removed.contains("alice"), "{removed}");
        let reordered = save_text(before, |config| config.personal_remotes.reverse());
        assert!(reordered.contains("# home"), "{reordered}");
        let inline = save_text("terminal = [\"kitty\", \"-d\"] # term\n", |config| {
            config.terminal.as_mut().unwrap().push("{dir}".into())
        });
        assert_eq!(inline, "terminal = [\"kitty\", \"-d\", \"{dir}\"] # term\n");
    }

    #[test]
    fn array_comments_follow_their_entries_through_edits() {
        let header = save_text(
            "reference_roots = [ # add search roots here\n]\n",
            |config| config.reference_roots = Some(vec!["~/a".into()]),
        );
        assert!(header.contains("# add search roots here"), "{header}");
        let before = "personal_remotes = [\n  \"a.example\", # a\n  # about b\n  \"b.example\",\n  \"c.example\",\n  # footer\n]\n";
        let dropped_a = save_text(before, |config| {
            config.personal_remotes.remove(0);
        });
        assert!(
            dropped_a.contains("# about b\n  \"b.example\""),
            "{dropped_a}"
        );
        assert!(dropped_a.contains("# footer\n]"), "{dropped_a}");
        assert!(!dropped_a.contains("# a\n"), "{dropped_a}");
        let dropped_b = save_text(before, |config| {
            config.personal_remotes.remove(1);
        });
        assert!(!dropped_b.contains("about b"), "{dropped_b}");
        assert!(dropped_b.contains("\"a.example\", # a\n"), "{dropped_b}");
        let separated =
            "personal_remotes = [\n  \"a.example\",\n  # general note\n\n  \"b.example\",\n]\n";
        let kept = save_text(separated, |config| {
            config.personal_remotes.remove(1);
        });
        assert!(kept.contains("# general note"), "{kept}");
    }

    // FIFOs exist only on Unix; Windows device names are covered in atomic.rs.
    #[cfg(unix)]
    #[test]
    fn a_retargeted_symlink_or_a_pipe_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo.toml");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: the path is a valid NUL-terminated string.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(Config::load(&fifo).is_err());
        assert!(matches!(
            Config::default().save(&fifo),
            Err(ConfigError::Edit { .. })
        ));
        let gone = dir.path().join("gone");
        crate::platform::symlink(dir.path().join("missing"), &gone).unwrap();
        assert!(Config::load_or_default(&gone.join("config.toml")).is_err());
    }

    #[test]
    fn array_edge_cases_from_review() {
        let no_comma = "personal_remotes = [\n  \"a.example\",\n  \"b.example\"\n  # footer\n]\n";
        let removed = save_text(no_comma, |config| {
            config.personal_remotes.pop();
        });
        assert!(removed.contains("# footer\n]"), "{removed}");
        let appended = save_text(no_comma, |config| {
            config.personal_remotes.push("c.example".into())
        });
        let footer = appended.find("# footer").unwrap();
        assert!(appended.find("c.example").unwrap() < footer, "{appended}");
        let tab_blank =
            "personal_remotes = [\n  \"a.example\",\n  # general\n\t\n  \"b.example\",\n]\n";
        let kept = save_text(tab_blank, |config| {
            config.personal_remotes.remove(1);
        });
        assert!(kept.contains("# general"), "{kept}");
        let mixed =
            "personal_remotes = [\"a.example\", \"b.example\",\n\t# about c\n\t\"c.example\",\n]\n";
        let reordered = save_text(mixed, |config| config.personal_remotes.swap(1, 2));
        assert!(
            !reordered.contains("\"a.example\",\t# about c"),
            "{reordered}"
        );
        assert!(
            reordered.contains("\n\t# about c\n\t\"c.example\""),
            "{reordered}"
        );
    }

    #[test]
    fn a_link_pointed_elsewhere_before_the_rename_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.toml");
        let b = dir.path().join("b.toml");
        std::fs::write(&a, "old").unwrap();
        std::fs::write(&b, "other").unwrap();
        let link = dir.path().join("config.toml");
        crate::platform::symlink(&b, &link).unwrap();
        assert!(matches!(
            crate::atomic::write_atomically(&a, b"new", Some(b"old"), Some(&link)),
            Err(crate::atomic::WriteError::Changed)
        ));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "other");
    }

    #[test]
    fn an_explicit_empty_list_survives_an_unrelated_save() {
        let text = save_text("personal_remotes = [] # fill in later\n", |config| {
            config.tmux_socket = Some("a".into())
        });
        assert!(
            text.starts_with("personal_remotes = [] # fill in later\n"),
            "{text}"
        );
    }

    #[test]
    fn a_save_that_changes_nothing_writes_nothing() {
        let text = save_text("tmux_socket = \"a\"\r\n", |_| {});
        assert_eq!(text, "tmux_socket = \"a\"\r\n");
    }

    #[test]
    fn the_final_check_catches_an_edit_made_during_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "edited meanwhile").unwrap();
        assert!(matches!(
            crate::atomic::write_atomically(&path, b"new", Some(b"as read"), None),
            Err(crate::atomic::WriteError::Changed)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited meanwhile");
        let fresh = dir.path().join("fresh.toml");
        std::fs::write(&fresh, "created meanwhile").unwrap();
        assert!(matches!(
            crate::atomic::write_atomically(&fresh, b"new", None, None),
            Err(crate::atomic::WriteError::Changed)
        ));
        assert_eq!(
            std::fs::read_to_string(&fresh).unwrap(),
            "created meanwhile"
        );
        let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 2);
    }

    #[test]
    fn personal_patterns_are_checked_and_normalised() {
        for (input, normal) in [
            ("github.com/alice", "github.com/alice"),
            (
                "  GitLab.example.org/team/sub/ ",
                "gitlab.example.org/team/sub",
            ),
            ("[2001:db8::1]/Team", "2001:db8::1/Team"),
            ("2001:db8::1/Team", "2001:db8::1/Team"),
            ("git.example.org", "git.example.org"),
        ] {
            assert_eq!(personal_pattern(input).as_deref(), Ok(normal), "{input}");
        }
        for bad in [
            "",
            "ssh://git.example.org/a",
            "git@github.com:alice",
            "github.com:alice/tool",
            "git.example:",
            "[2001:db8::1]:22/Team",
            "[git.example]:Team/Sub",
            "[2001:db8::1",
            "git example.org",
            "github.com/alice bob",
            "host\\owner",
            "host//owner",
        ] {
            assert!(personal_pattern(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parses_config_file() {
        let config: Config = toml::from_str(
            r#"
projects_root = "~/Code"
personal_remotes = ["github.com/alice"]
"#,
        )
        .unwrap();
        assert_eq!(config.personal_remotes, ["github.com/alice"]);
        assert!(!config.resolved_projects_root().unwrap().starts_with("~"));
    }
}
