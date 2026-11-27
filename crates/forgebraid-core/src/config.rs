use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub projects_root: Option<PathBuf>,
    #[serde(default)]
    pub personal_remotes: Vec<String>,
    pub reference_roots: Option<Vec<PathBuf>>,
    pub source_dir: Option<PathBuf>,
    pub upstream_remote: Option<String>,
    pub tmux_socket: Option<String>,
    pub launch_via_shell: Option<bool>,
    pub terminal: Option<Vec<String>>,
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
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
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
