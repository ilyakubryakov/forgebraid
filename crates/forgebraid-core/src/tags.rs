//! User tags for projects. They live in `tags.toml` in the config folder, keyed by
//! the project's absolute path, so a safe move finds and rewrites them like any other
//! reference to the project (the file is always among the reference roots).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic::{self, WriteError};

pub const FILE_NAME: &str = "tags.toml";
const MAX_NAME: usize = 32;
const RESERVED: &[&str] = &["work", "personal", "local"];
const HEADER: &str = "# Project tags, managed by ForgeBraid (`fbraid tag` or the app).\n\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Colour {
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    Grey,
}

impl Colour {
    pub const ALL: [Colour; 9] = [
        Colour::Red,
        Colour::Orange,
        Colour::Yellow,
        Colour::Green,
        Colour::Teal,
        Colour::Blue,
        Colour::Purple,
        Colour::Pink,
        Colour::Grey,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Colour::Red => "red",
            Colour::Orange => "orange",
            Colour::Yellow => "yellow",
            Colour::Green => "green",
            Colour::Teal => "teal",
            Colour::Blue => "blue",
            Colour::Purple => "purple",
            Colour::Pink => "pink",
            Colour::Grey => "grey",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|colour| colour.name().eq_ignore_ascii_case(name.trim()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tag {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tags {
    #[serde(default)]
    pub tags: BTreeMap<String, Tag>,
    /// Absolute project path to its tag names.
    #[serde(default)]
    pub projects: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid tags file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} was changed while it was being updated; try again")]
    Changed { path: PathBuf },
    #[error("cannot update {path}: {message}")]
    NotWritable { path: PathBuf, message: String },
    #[error(
        "{0:?} is not a valid tag name: use up to 32 characters without commas or control characters"
    )]
    InvalidName(String),
    #[error("{0:?} is reserved for the remote ownership marks")]
    Reserved(String),
    #[error("a tag named {0:?} already exists")]
    Exists(String),
    #[error("there is no tag named {0:?}")]
    Unknown(String),
    #[error("{0} is not an absolute path")]
    NotAbsolute(PathBuf),
}

/// `$XDG_CONFIG_HOME/forgebraid/tags.toml`. Tags belong to the user, not to one
/// config file, so they stay put when the app runs with `--config`.
pub fn default_path() -> Option<PathBuf> {
    crate::Config::default_path().map(|config| config.with_file_name(FILE_NAME))
}

/// A tag name as stored: trimmed, at most 32 characters, no commas or control
/// characters, not one of the ownership marks.
pub fn check_name(name: &str) -> Result<String, TagError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME
        || name
            .chars()
            .any(|character| character.is_control() || character == ',')
    {
        return Err(TagError::InvalidName(name.to_owned()));
    }
    if RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
    {
        return Err(TagError::Reserved(name.to_owned()));
    }
    Ok(name.to_owned())
}

fn key(project: &Path) -> Result<String, TagError> {
    if !project.is_absolute() {
        return Err(TagError::NotAbsolute(project.to_owned()));
    }
    Ok(crate::references::normalize(project)
        .to_string_lossy()
        .into_owned())
}

impl Tags {
    pub fn load(path: &Path) -> Result<Self, TagError> {
        let bytes = match atomic::read_regular(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => {
                return Err(TagError::Read {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let text = String::from_utf8(bytes).map_err(|error| TagError::Read {
            path: path.to_owned(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
        toml::from_str(&text).map_err(|source| TagError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    /// Tag names of a project, in name order.
    pub fn of(&self, project: &Path) -> Vec<&str> {
        key(project)
            .ok()
            .and_then(|key| self.projects.get(&key))
            .map(|names| names.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    pub fn has(&self, project: &Path, name: &str) -> bool {
        self.of(project)
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(name))
    }

    /// The stored spelling of a tag, matched ignoring case.
    pub fn find(&self, name: &str) -> Option<&str> {
        self.tags
            .keys()
            .find(|tag| tag.eq_ignore_ascii_case(name.trim()))
            .map(String::as_str)
    }

    /// How many projects carry each tag.
    pub fn counts(&self) -> BTreeMap<&str, usize> {
        let mut counts: BTreeMap<&str, usize> =
            self.tags.keys().map(|name| (name.as_str(), 0)).collect();
        for names in self.projects.values() {
            for name in names {
                *counts.entry(name.as_str()).or_default() += 1;
            }
        }
        counts
    }

    /// Projects with tags whose folders no longer exist (moved by hand, deleted, or on
    /// a drive that is not mounted); they are reported, never dropped silently.
    pub fn missing_projects(&self) -> Vec<&str> {
        self.projects
            .keys()
            .filter(|path| Path::new(path).symlink_metadata().is_err())
            .map(String::as_str)
            .collect()
    }

    pub fn create(&mut self, name: &str, colour: Option<Colour>) -> Result<String, TagError> {
        let name = check_name(name)?;
        if let Some(existing) = self.find(&name) {
            return Err(TagError::Exists(existing.to_owned()));
        }
        self.tags.insert(name.clone(), Tag { colour });
        Ok(name)
    }

    pub fn set_colour(&mut self, name: &str, colour: Option<Colour>) -> Result<(), TagError> {
        let stored = self
            .find(name)
            .ok_or_else(|| TagError::Unknown(name.to_owned()))?
            .to_owned();
        self.tags.insert(stored, Tag { colour });
        Ok(())
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), TagError> {
        let old = self
            .find(old)
            .ok_or_else(|| TagError::Unknown(old.to_owned()))?
            .to_owned();
        let new = check_name(new)?;
        if let Some(existing) = self.find(&new)
            && existing != old
        {
            return Err(TagError::Exists(existing.to_owned()));
        }
        let tag = self.tags.remove(&old).unwrap_or_default();
        self.tags.insert(new.clone(), tag);
        for names in self.projects.values_mut() {
            if names.remove(&old) {
                names.insert(new.clone());
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, name: &str) -> Result<(), TagError> {
        let stored = self
            .find(name)
            .ok_or_else(|| TagError::Unknown(name.to_owned()))?
            .to_owned();
        self.tags.remove(&stored);
        for names in self.projects.values_mut() {
            names.remove(&stored);
        }
        self.projects.retain(|_, names| !names.is_empty());
        Ok(())
    }

    /// Adds a tag to a project, creating the tag if it does not exist yet.
    pub fn assign(&mut self, project: &Path, name: &str) -> Result<(), TagError> {
        let key = key(project)?;
        let name = match self.find(name) {
            Some(existing) => existing.to_owned(),
            None => self.create(name, None)?,
        };
        self.projects.entry(key).or_default().insert(name);
        Ok(())
    }

    pub fn unassign(&mut self, project: &Path, name: &str) -> Result<(), TagError> {
        let key = key(project)?;
        if let Some(names) = self.projects.get_mut(&key) {
            names.retain(|tag| !tag.eq_ignore_ascii_case(name.trim()));
            if names.is_empty() {
                self.projects.remove(&key);
            }
        }
        Ok(())
    }

    /// Drops the tags of a project that is gone for good.
    pub fn forget(&mut self, project: &str) {
        self.projects.remove(project);
    }
}

/// Loads the tags under a lock, applies `change` and writes the result, so the app and
/// the command line never overwrite each other's changes. Returns the new tags.
pub fn update<T>(
    path: &Path,
    change: impl FnOnce(&mut Tags) -> Result<T, TagError>,
) -> Result<(Tags, T), TagError> {
    let write = |source| TagError::Write {
        path: path.to_owned(),
        source,
    };
    let folder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder).map_err(write)?;
    // Lock the folder of the real file: tags.toml reached through symlinks in different
    // folders is still one file, and its writers must share one lock.
    let target = match crate::platform::canonicalize(path) {
        Ok(real) => real,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::platform::canonicalize(folder)
                .map_err(write)?
                .join(path.file_name().unwrap_or(std::ffi::OsStr::new(FILE_NAME)))
        }
        Err(error) => return Err(write(error)),
    };
    let parent = target.parent().unwrap_or(Path::new("/"));
    let _lock = atomic::DirLock::take(parent).map_err(write)?;
    let current = match atomic::read_regular(&target) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(TagError::Read {
                path: path.to_owned(),
                source,
            });
        }
    };
    if current.is_some() {
        atomic::check_replaceable(&target).map_err(|message| TagError::NotWritable {
            path: path.to_owned(),
            message,
        })?;
    }
    let mut tags = Tags::load(&target)?;
    let value = change(&mut tags)?;
    let text = format!(
        "{HEADER}{}",
        toml::to_string(&tags).map_err(|error| TagError::NotWritable {
            path: path.to_owned(),
            message: error.to_string(),
        })?
    );
    atomic::write_atomically(
        &target,
        text.as_bytes(),
        current.as_deref(),
        current.is_some().then_some(path),
    )
    .map_err(|error| match error {
        WriteError::Changed => TagError::Changed {
            path: path.to_owned(),
        },
        WriteError::Io(source) => write(source),
    })?;
    Ok((tags, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert_eq!(check_name("  rust ").unwrap(), "rust");
        assert_eq!(check_name("Клиенты").unwrap(), "Клиенты");
        for bad in ["", " ", "a,b", "tab\there", &"x".repeat(33)] {
            assert!(
                matches!(check_name(bad), Err(TagError::InvalidName(_))),
                "{bad:?}"
            );
        }
        assert!(matches!(check_name("Work"), Err(TagError::Reserved(_))));
    }

    fn absolute(unix: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!("C:{}", unix.replace('/', "\\")))
        } else {
            PathBuf::from(unix)
        }
    }

    #[test]
    fn create_assign_rename_delete() {
        let mut tags = Tags::default();
        let project = &absolute("/p/personal/tool");
        tags.create("Rust", Some(Colour::Orange)).unwrap();
        assert!(matches!(
            tags.create("rust", None),
            Err(TagError::Exists(_))
        ));
        tags.assign(project, "rust").unwrap();
        tags.assign(project, "gui").unwrap();
        assert_eq!(tags.of(project), ["Rust", "gui"]);
        assert!(tags.has(&absolute("/p/personal/./tool"), "RUST"));
        tags.rename("rust", "Rust lang").unwrap();
        assert_eq!(tags.of(project), ["Rust lang", "gui"]);
        assert_eq!(tags.tags["Rust lang"].colour, Some(Colour::Orange));
        assert!(matches!(
            tags.rename("gui", "rust lang"),
            Err(TagError::Exists(_))
        ));
        tags.delete("gui").unwrap();
        tags.unassign(project, "rust lang").unwrap();
        assert!(tags.projects.is_empty());
        assert_eq!(tags.counts()["Rust lang"], 0);
        assert!(matches!(
            tags.assign(Path::new("relative"), "x"),
            Err(TagError::NotAbsolute(_))
        ));
    }

    #[test]
    fn updates_are_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("forgebraid").join(FILE_NAME);
        let project = dir.path().join("Projects").join("tool");
        std::fs::create_dir_all(&project).unwrap();
        let (tags, ()) = update(&path, |tags| tags.assign(&project, "client")).unwrap();
        assert_eq!(Tags::load(&path).unwrap(), tags);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(HEADER), "{text}");
        assert!(text.contains(&project.display().to_string()), "{text}");
        let (tags, ()) =
            update(&path, |tags| tags.set_colour("client", Some(Colour::Blue))).unwrap();
        assert_eq!(tags.tags["client"].colour, Some(Colour::Blue));
        assert!(tags.missing_projects().is_empty());
        std::fs::remove_dir(&project).unwrap();
        assert_eq!(Tags::load(&path).unwrap().missing_projects().len(), 1);
        let failed = update(&path, |tags| tags.rename("nope", "x"));
        assert!(matches!(failed, Err(TagError::Unknown(_))));
        assert_eq!(Tags::load(&path).unwrap(), tags);
    }
}
