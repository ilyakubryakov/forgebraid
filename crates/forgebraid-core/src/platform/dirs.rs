//! Where ForgeBraid keeps its files and which files outside projects it searches by
//! default. A set `XDG_*` variable wins everywhere; otherwise Unix uses the XDG
//! fallbacks under the home folder, and Windows `%APPDATA%` for the configuration and
//! `%LOCALAPPDATA%` for the rest.

use std::path::{Path, PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

fn env_dir(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn config_file() -> Option<PathBuf> {
    let base = env_dir("XDG_CONFIG_HOME").or_else(default_config_base)?;
    Some(base.join("forgebraid").join("config.toml"))
}

pub fn data_dir() -> Option<PathBuf> {
    app_dir("XDG_DATA_HOME", ".local/share", "data")
}

pub fn cache_dir() -> Option<PathBuf> {
    app_dir("XDG_CACHE_HOME", ".cache", "cache")
}

pub fn state_dir() -> Option<PathBuf> {
    app_dir("XDG_STATE_HOME", ".local/state", "state")
}

#[cfg(not(windows))]
fn default_config_base() -> Option<PathBuf> {
    home_dir().map(|home| home.join(".config"))
}

#[cfg(not(windows))]
fn app_dir(variable: &str, fallback: &str, _kind: &str) -> Option<PathBuf> {
    let base = env_dir(variable).or_else(|| home_dir().map(|home| home.join(fallback)))?;
    Some(base.join("forgebraid"))
}

#[cfg(windows)]
fn default_config_base() -> Option<PathBuf> {
    env_dir("APPDATA").or_else(|| home_dir().map(|home| home.join("AppData").join("Roaming")))
}

#[cfg(windows)]
fn local_app_data() -> Option<PathBuf> {
    env_dir("LOCALAPPDATA").or_else(|| home_dir().map(|home| home.join("AppData").join("Local")))
}

#[cfg(windows)]
fn app_dir(variable: &str, _fallback: &str, kind: &str) -> Option<PathBuf> {
    match env_dir(variable) {
        Some(base) => Some(base.join("forgebraid")),
        None => Some(local_app_data()?.join("forgebraid").join(kind)),
    }
}

/// Files and folders under the home folder that often hold project paths.
#[cfg(not(windows))]
const HOME_REFERENCE_ROOTS: &[&str] = &[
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

#[cfg(windows)]
const HOME_REFERENCE_ROOTS: &[&str] = &[
    ".gitconfig",
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".codex\\config.toml",
    ".claude\\settings.json",
    ".claude.json",
    ".gemini\\antigravity-cli\\settings.json",
    ".gemini\\antigravity-cli\\cache\\last_conversations.json",
    ".gemini\\config",
    "Documents\\PowerShell\\Microsoft.PowerShell_profile.ps1",
    "Documents\\WindowsPowerShell\\Microsoft.PowerShell_profile.ps1",
];

/// Under `%APPDATA%` and `%LOCALAPPDATA%` on Windows.
#[cfg(windows)]
const ROAMING_REFERENCE_ROOTS: &[&str] = &["Code\\User", "Cursor\\User", "VSCodium\\User"];
#[cfg(windows)]
const LOCAL_REFERENCE_ROOTS: &[&str] =
    &["Packages\\Microsoft.WindowsTerminal_8wekyb3d8bbwe\\LocalState\\settings.json"];

/// The default places searched for references to project paths, only those that exist.
pub fn default_reference_roots(home: &Path) -> Vec<PathBuf> {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut roots: Vec<PathBuf> = HOME_REFERENCE_ROOTS
        .iter()
        .map(|relative| home.join(relative))
        .collect();
    #[cfg(windows)]
    {
        let roaming = env_dir("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        let local = env_dir("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        roots.extend(
            ROAMING_REFERENCE_ROOTS
                .iter()
                .map(|relative| roaming.join(relative)),
        );
        roots.extend(
            LOCAL_REFERENCE_ROOTS
                .iter()
                .map(|relative| local.join(relative)),
        );
    }
    roots.retain(|path| path.exists());
    roots
}
