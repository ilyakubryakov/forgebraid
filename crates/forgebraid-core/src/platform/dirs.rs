//! Where ForgeBraid keeps its files and which files outside projects it searches by
//! default: XDG base directories, with the usual fallbacks under the home folder.

use std::path::PathBuf;

pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

pub fn config_file() -> Option<PathBuf> {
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

pub fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".local").join("state")))?;
    Some(base.join("forgebraid"))
}

fn xdg_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    let base = std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(fallback)))?;
    Some(base.join("forgebraid"))
}

/// Files and folders under the home folder that often hold project paths.
pub const DEFAULT_REFERENCE_ROOTS: &[&str] = &[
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
