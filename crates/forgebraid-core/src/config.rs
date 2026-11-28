use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects_root: Option<PathBuf>,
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
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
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
        let _lock = DirLock::take(&parent).map_err(|source| ConfigError::Write {
            path: parent.clone(),
            source,
        })?;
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
        if current.is_some() {
            check_replaceable(&target).map_err(edit)?;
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
        write_atomically(&target, text.as_bytes(), current.as_deref()).map_err(
            |error| match error {
                WriteError::Changed => ConfigError::Changed(target.clone()),
                WriteError::Io(source) => ConfigError::Write {
                    path: target.clone(),
                    source,
                },
            },
        )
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
        for pattern in &self.personal_remotes {
            let trimmed = pattern.trim();
            if trimmed.is_empty() {
                report(
                    "personal_remotes",
                    "an empty pattern matches nothing".into(),
                );
            } else if trimmed.contains("://") || trimmed.contains('@') || trimmed.contains(':') {
                report(
                    "personal_remotes",
                    format!("{trimmed:?}: write a host or host/owner, e.g. github.com/alice"),
                );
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
        if let Some(editor) = &self.editor
            && let Some(message) = argv_problem(editor, crate::editor::PLACEHOLDERS)
        {
            report("editor", message);
        }
        problems
    }

    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".config")))?;
        Some(base.join("forgebraid").join("config.toml"))
    }

    pub fn data_dir() -> Option<PathBuf> {
        xdg_dir("XDG_DATA_HOME", ".local/share")
    }

    pub fn cache_dir() -> Option<PathBuf> {
        xdg_dir("XDG_CACHE_HOME", ".cache")
    }

    pub fn resolved_source_dir(&self, built_from: &Path) -> PathBuf {
        match &self.source_dir {
            Some(dir) => expand_home(dir),
            None => built_from.to_owned(),
        }
    }

    pub fn state_dir() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".local").join("state")))?;
        Some(base.join("forgebraid"))
    }

    pub fn resolved_projects_root(&self) -> Option<PathBuf> {
        match &self.projects_root {
            Some(root) => Some(expand_home(root)),
            None => home_dir().map(|home| home.join("Projects")),
        }
    }

    pub fn resolved_reference_roots(&self) -> Vec<PathBuf> {
        match &self.reference_roots {
            Some(roots) => roots.iter().map(|root| expand_home(root)).collect(),
            None => home_dir()
                .map(|home| {
                    DEFAULT_REFERENCE_ROOTS
                        .iter()
                        .map(|relative| home.join(relative))
                        .filter(|path| path.exists())
                        .collect()
                })
                .unwrap_or_default(),
        }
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

const DEFAULT_REFERENCE_ROOTS: &[&str] = &[
    ".config",
    ".local/share/applications",
    ".local/bin",
    ".profile",
    ".bashrc",
    ".bash_profile",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".codex/config.toml",
    ".claude/settings.json",
    ".claude.json",
    ".gitconfig",
    ".gemini/antigravity-cli/settings.json",
    ".gemini/antigravity-cli/cache/last_conversations.json",
    ".gemini/config",
];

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
    match std::fs::canonicalize(path) {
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
    match std::fs::read_to_string(target) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::Read {
            path: target.to_owned(),
            source,
        }),
    }
}

/// Replacing the file by rename gives it a new owner and drops its ACL, so a file the
/// user could not write in place, or one owned by someone else, is left alone.
fn check_replaceable(target: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(target).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("the config is not a regular file".into());
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Err("the config file belongs to another user".into());
    }
    let path = std::ffi::CString::new(target.as_os_str().as_bytes())
        .map_err(|_| "the config path holds a NUL byte".to_owned())?;
    // SAFETY: the path is a valid NUL-terminated string.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK) } != 0 {
        return Err("the config file is read-only".into());
    }
    Ok(())
}

struct DirLock {
    _file: std::fs::File,
}

impl DirLock {
    fn take(dir: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open(dir)?;
        // SAFETY: the descriptor is open for the lifetime of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            Ok(Self { _file: file })
        } else {
            Err(std::io::Error::last_os_error())
        }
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
/// new array. toml_edit stores a comment written after an entry's comma in the prefix
/// of the next entry (or in the array's trailing text for the last one), so each
/// entry is first given its own comment back before the array is rebuilt.
fn merge_array(old: &toml_edit::Array, new: &toml_edit::Array) -> toml_edit::Array {
    fn split(text: &str) -> (&str, &str) {
        match text.rfind('\n') {
            Some(newline) => text.split_at(newline + 1),
            None => ("", text),
        }
    }
    fn prefix(value: &toml_edit::Value) -> &str {
        value
            .decor()
            .prefix()
            .and_then(|prefix| prefix.as_str())
            .unwrap_or_default()
    }
    let trailing = old.trailing().as_str().unwrap_or_default();
    let values: Vec<&toml_edit::Value> = old.iter().collect();
    let multiline =
        values.iter().any(|value| prefix(value).contains('\n')) || trailing.contains('\n');
    let header = values.first().map_or("", |value| split(prefix(value)).0);
    let indent = values
        .first()
        .map_or("  ", |value| split(prefix(value)).1)
        .to_owned();
    let mut entries: Vec<Option<(&toml_edit::Value, &str)>> = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let after = match values.get(index + 1) {
                Some(next) => split(prefix(next)).0,
                None => split(trailing).0,
            };
            Some((*value, after))
        })
        .collect();
    let mut merged = toml_edit::Array::new();
    let mut previous_after = header.to_owned();
    for (index, wanted) in new.iter().enumerate() {
        let reused = entries.iter_mut().find_map(|slot| {
            let (value, _) = (*slot)?;
            if value.as_str().is_some() && value.as_str() == wanted.as_str() {
                slot.take()
            } else {
                None
            }
        });
        let (mut value, own_indent, after) = match reused {
            Some((value, after)) => (value.clone(), split(prefix(value)).1.to_owned(), after),
            None => (
                wanted.clone(),
                indent.clone(),
                if multiline { "\n" } else { "" },
            ),
        };
        let own_indent = match (multiline, index) {
            (true, _) => own_indent,
            (false, 0) => String::new(),
            (false, _) => " ".to_owned(),
        };
        value
            .decor_mut()
            .set_prefix(format!("{previous_after}{own_indent}"));
        if value.decor().suffix().is_none() {
            value.decor_mut().set_suffix("");
        }
        merged.push_formatted(value);
        previous_after = after.to_owned();
    }
    let rest = split(trailing).1;
    let trailing = if merged.is_empty() {
        format!("{header}{rest}")
    } else {
        format!("{previous_after}{rest}")
    };
    merged.set_trailing(trailing);
    merged.set_trailing_comma(old.trailing_comma() && !merged.is_empty());
    *merged.decor_mut() = old.decor().clone();
    merged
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
    let kept = match prefix.rfind("\n\n") {
        Some(end) => &prefix[..end + 2],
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

fn umask() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))
                .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
        })
        .unwrap_or(0o022)
}

enum WriteError {
    Changed,
    Io(std::io::Error),
}

impl From<std::io::Error> for WriteError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// `expected` is what was read under the lock; it is compared again right before the
/// rename, so an editor that saved meanwhile is not overwritten (a write landing
/// between that check and the rename is still lost; the lock only covers ForgeBraid).
fn write_atomically(target: &Path, bytes: &[u8], expected: Option<&str>) -> Result<(), WriteError> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mode = std::fs::metadata(target)
        .map(|metadata| metadata.permissions().mode() & 0o7777)
        .unwrap_or(0o666 & !umask());
    let mut file = tempfile::Builder::new()
        .prefix(".config.toml.")
        .tempfile_in(parent)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    if expected.is_some() {
        crate::moves::copy_xattrs(target, file.path());
    }
    file.as_file().sync_all()?;
    match expected {
        Some(expected) => {
            if std::fs::read_to_string(target).ok().as_deref() != Some(expected) {
                return Err(WriteError::Changed);
            }
            file.persist(target).map_err(|error| error.error)?;
        }
        None => match file.persist_noclobber(target) {
            Ok(_) => {}
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(WriteError::Changed);
            }
            Err(error) => return Err(error.error.into()),
        },
    }
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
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

fn xdg_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    let base = std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(fallback)))?;
    Some(base.join("forgebraid"))
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            write_atomically(&path, b"new", Some("as read")),
            Err(WriteError::Changed)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited meanwhile");
        let fresh = dir.path().join("fresh.toml");
        std::fs::write(&fresh, "created meanwhile").unwrap();
        assert!(matches!(
            write_atomically(&fresh, b"new", None),
            Err(WriteError::Changed)
        ));
        assert_eq!(
            std::fs::read_to_string(&fresh).unwrap(),
            "created meanwhile"
        );
        let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 2);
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
