//! Choices for the settings screen: editors and terminals found on this machine,
//! tmux sockets in use, and remote hosts and owners seen in the catalogue.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use crate::Config;
use crate::discovery::Catalogue;
use crate::lossy;
use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: &'static str,
    pub name: &'static str,
    /// The value for the config key (`editor` or `terminal`); `None` means "leave the
    /// key unset" (the built-in terminal of this system: kitty, or Windows Terminal on
    /// Windows).
    pub argv: Option<Vec<String>>,
    /// For editors: whether it runs inside a terminal.
    pub in_terminal: bool,
    #[serde(serialize_with = "lossy::option")]
    pub installed: Option<PathBuf>,
    /// Why ForgeBraid cannot start it yet, for a known program it does not support.
    pub unsupported: Option<&'static str>,
}

struct Known {
    id: &'static str,
    name: &'static str,
    program: &'static str,
    argv: &'static [&'static str],
    in_terminal: bool,
    /// The application bundle on macOS, found in the application folders.
    app: Option<&'static str>,
    unsupported: Option<&'static str>,
}

const fn known(
    id: &'static str,
    name: &'static str,
    program: &'static str,
    argv: &'static [&'static str],
) -> Known {
    Known {
        id,
        name,
        program,
        argv,
        in_terminal: false,
        app: None,
        unsupported: None,
    }
}

impl Known {
    const fn in_terminal(mut self) -> Self {
        self.in_terminal = true;
        self
    }

    const fn app(mut self, bundle: &'static str) -> Self {
        self.app = Some(bundle);
        self
    }

    const fn unsupported(mut self, reason: &'static str) -> Self {
        self.unsupported = Some(reason);
        self
    }
}

#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
const LINUX_EDITORS: &[Known] = &[
    known("code", "Visual Studio Code", "code", &["code"]),
    known("codium", "VSCodium", "codium", &["codium"]),
    known("zed", "Zed", "zed", &["zed"]),
    known("subl", "Sublime Text", "subl", &["subl"]),
    known("cursor", "Cursor", "cursor", &["cursor"]),
    known("idea", "IntelliJ IDEA", "idea", &["idea"]),
    known("rustrover", "RustRover", "rustrover", &["rustrover"]),
    known("kate", "Kate", "kate", &["kate"]),
    known(
        "gnome-text-editor",
        "GNOME Text Editor",
        "gnome-text-editor",
        &["gnome-text-editor"],
    ),
    known("gedit", "gedit", "gedit", &["gedit"]),
    known("emacs", "Emacs", "emacs", &["emacs"]),
    known("nvim", "Neovim", "nvim", &["nvim"]).in_terminal(),
    known("vim", "Vim", "vim", &["vim"]).in_terminal(),
    known("hx", "Helix", "hx", &["hx"]).in_terminal(),
];

/// Applications started from the command line through `open -a`, which opens the path
/// in them whether or not their own command is on `PATH`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACOS_EDITORS: &[Known] = &[
    known(
        "code",
        "Visual Studio Code",
        "code",
        &["open", "-a", "Visual Studio Code"],
    )
    .app("Visual Studio Code.app"),
    known("codium", "VSCodium", "codium", &["open", "-a", "VSCodium"]).app("VSCodium.app"),
    known("zed", "Zed", "zed", &["open", "-a", "Zed"]).app("Zed.app"),
    known(
        "subl",
        "Sublime Text",
        "subl",
        &["open", "-a", "Sublime Text"],
    )
    .app("Sublime Text.app"),
    known("cursor", "Cursor", "cursor", &["open", "-a", "Cursor"]).app("Cursor.app"),
    known(
        "idea",
        "IntelliJ IDEA",
        "idea",
        &["open", "-a", "IntelliJ IDEA"],
    )
    .app("IntelliJ IDEA.app"),
    known(
        "idea-ce",
        "IntelliJ IDEA CE",
        "idea",
        &["open", "-a", "IntelliJ IDEA CE"],
    )
    .app("IntelliJ IDEA CE.app"),
    known(
        "rustrover",
        "RustRover",
        "rustrover",
        &["open", "-a", "RustRover"],
    )
    .app("RustRover.app"),
    known("bbedit", "BBEdit", "bbedit", &["open", "-a", "BBEdit"]).app("BBEdit.app"),
    known("emacs", "Emacs", "emacs", &["open", "-a", "Emacs"]).app("Emacs.app"),
    known("nvim", "Neovim", "nvim", &["nvim"]).in_terminal(),
    known("vim", "Vim", "vim", &["vim"]).in_terminal(),
    known("hx", "Helix", "hx", &["hx"]).in_terminal(),
];

#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_EDITORS: &[Known] = &[
    known("code", "Visual Studio Code", "code", &["code"]),
    known("codium", "VSCodium", "codium", &["codium"]),
    known("cursor", "Cursor", "cursor", &["cursor"]),
    known("zed", "Zed", "zed", &["zed"]),
    known("subl", "Sublime Text", "subl", &["subl"]),
    known("notepad++", "Notepad++", "notepad++", &["notepad++"]),
    known("idea", "IntelliJ IDEA", "idea64", &["idea64"]),
    known("rustrover", "RustRover", "rustrover64", &["rustrover64"]),
    known("notepad", "Notepad", "notepad", &["notepad"]),
    known("nvim", "Neovim", "nvim", &["nvim"]).in_terminal(),
    known("vim", "Vim", "vim", &["vim"]).in_terminal(),
    known("hx", "Helix", "hx", &["hx"]).in_terminal(),
];

// Templates follow the `terminal` rules: placeholders are whole arguments, and the
// command to run is appended. Terminals start in the project folder anyway, so the
// ones that cannot take `{dir}` as a separate argument rely on that.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
const LINUX_TERMINALS: &[Known] = &[
    known("kitty", "kitty", "kitty", &[]),
    known(
        "foot",
        "foot",
        "foot",
        &[
            "foot",
            "--app-id",
            "{class}",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
        ],
    ),
    known(
        "alacritty",
        "Alacritty",
        "alacritty",
        &[
            "alacritty",
            "--class",
            "{class}",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "-e",
        ],
    ),
    known(
        "wezterm",
        "WezTerm",
        "wezterm",
        &[
            "wezterm", "start", "--class", "{class}", "--cwd", "{dir}", "--",
        ],
    ),
    known(
        "ghostty",
        "Ghostty",
        "ghostty",
        &["ghostty", "--working-directory=inherit", "-e"],
    ),
    known(
        "konsole",
        "Konsole",
        "konsole",
        &["konsole", "--workdir", "{dir}", "-e"],
    ),
    known(
        "gnome-terminal",
        "GNOME Terminal",
        "gnome-terminal",
        &[
            "gnome-terminal",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "--",
        ],
    ),
    known("xterm", "xterm", "xterm", &["xterm", "-T", "{title}", "-e"]),
];

// Terminals started through `open` do not inherit the working folder, so each one must
// take the project folder as an argument.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACOS_TERMINALS: &[Known] = &[
    known("kitty", "kitty", "kitty", &[]).app("kitty.app"),
    known("iterm2", "iTerm2", "iterm2", &[])
        .app("iTerm.app")
        .unsupported(
            "iTerm2 can only be scripted through AppleScript, which ForgeBraid does not use yet",
        ),
    known(
        "wezterm",
        "WezTerm",
        "wezterm",
        &[
            "open", "-n", "-a", "WezTerm", "--args", "start", "--cwd", "{dir}", "--",
        ],
    )
    .app("WezTerm.app"),
    known(
        "alacritty",
        "Alacritty",
        "alacritty",
        &[
            "open",
            "-n",
            "-a",
            "Alacritty",
            "--args",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "-e",
        ],
    )
    .app("Alacritty.app"),
    known("ghostty", "Ghostty", "ghostty", &[])
        .app("Ghostty.app")
        .unsupported("Ghostty cannot be given the project folder as a separate argument"),
];

#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_TERMINALS: &[Known] = &[
    known("windows-terminal", "Windows Terminal", "wt", &[]),
    known(
        "wezterm",
        "WezTerm",
        "wezterm",
        &["wezterm", "start", "--cwd", "{dir}", "--"],
    ),
    known(
        "alacritty",
        "Alacritty",
        "alacritty",
        &[
            "alacritty",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "-e",
        ],
    ),
];

#[cfg(target_os = "macos")]
const EDITORS: &[Known] = MACOS_EDITORS;
#[cfg(windows)]
const EDITORS: &[Known] = WINDOWS_EDITORS;
#[cfg(not(any(target_os = "macos", windows)))]
const EDITORS: &[Known] = LINUX_EDITORS;

/// The id of the terminal used when `terminal` is not set.
#[cfg(windows)]
pub const DEFAULT_TERMINAL: &str = "windows-terminal";
#[cfg(not(windows))]
pub const DEFAULT_TERMINAL: &str = "kitty";

#[cfg(target_os = "macos")]
const TERMINALS: &[Known] = MACOS_TERMINALS;
#[cfg(windows)]
const TERMINALS: &[Known] = WINDOWS_TERMINALS;
#[cfg(not(any(target_os = "macos", windows)))]
const TERMINALS: &[Known] = LINUX_TERMINALS;

/// Where macOS applications are usually installed, including the folders nix-darwin
/// and Home Manager link theirs into.
pub(crate) fn application_folders() -> Vec<PathBuf> {
    let mut folders = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/Applications/Nix Apps"),
    ];
    if let Some(home) = crate::config::home_dir() {
        folders.push(home.join("Applications"));
        folders.push(home.join("Applications/Home Manager Apps"));
    }
    folders
}

pub(crate) fn app_bundle(bundle: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    folders
        .iter()
        .map(|folder| folder.join(bundle))
        .find(|candidate| candidate.is_dir())
}

fn choices(
    known: &[Known],
    path: Option<&std::ffi::OsStr>,
    app_folders: &[PathBuf],
    unset_when_empty: bool,
) -> Vec<Choice> {
    let mut choices: Vec<Choice> = known
        .iter()
        .map(|known| Choice {
            id: known.id,
            name: known.name,
            argv: (!(unset_when_empty && known.argv.is_empty()))
                .then(|| known.argv.iter().map(|word| word.to_string()).collect()),
            in_terminal: known.in_terminal,
            installed: which_in(known.program, path)
                .or_else(|| alias_in(known.program, path))
                .or_else(|| known.app.and_then(|bundle| app_bundle(bundle, app_folders))),
            unsupported: known.unsupported,
        })
        .collect();
    choices.sort_by_key(|choice| choice.installed.is_none());
    choices
}

fn app_folders() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        application_folders()
    } else {
        Vec::new()
    }
}

/// Known editors, installed ones first.
pub fn editors() -> Vec<Choice> {
    choices(
        EDITORS,
        std::env::var_os("PATH").as_deref(),
        &app_folders(),
        false,
    )
}

/// Known terminals, installed ones first; the default one has `argv: None`.
pub fn terminals() -> Vec<Choice> {
    choices(
        TERMINALS,
        std::env::var_os("PATH").as_deref(),
        &app_folders(),
        true,
    )
}

/// The known choice whose argv the config holds, if any.
pub fn matching<'a>(choices: &'a [Choice], argv: Option<&Vec<String>>) -> Option<&'a Choice> {
    choices
        .iter()
        .filter(|choice| choice.unsupported.is_none())
        .find(|choice| choice.argv.as_ref() == argv)
}

pub fn which(program: &str) -> Option<PathBuf> {
    which_in(program, std::env::var_os("PATH").as_deref())
}

fn which_in(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    crate::platform::which_in(program, path)
}

/// On Windows, `program.exe` as an app execution alias (Windows Terminal, apps from the
/// Store): a reparse point that cannot be opened as a file, so only its presence counts.
pub(crate) fn alias_in(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    std::env::split_paths(path?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(format!("{program}.exe")))
        .find(|candidate| std::fs::symlink_metadata(candidate).is_ok())
}

/// Sockets in tmux's socket folder (`$TMUX_TMPDIR` or `/tmp`, then `tmux-<uid>`).
pub fn tmux_sockets() -> Vec<String> {
    crate::platform::tmux_sockets()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteSuggestion {
    /// A `personal_remotes` pattern: `host` or `host/owner`.
    pub pattern: String,
    pub host: String,
    pub owner: Option<String>,
    /// Projects with a remote under this pattern.
    pub projects: usize,
    /// Whether the current config already counts it as personal.
    pub personal: bool,
}

/// Every host and every host/owner seen in the catalogue's remotes, most used first,
/// so the user can tick their own instead of typing patterns.
pub fn remote_suggestions(catalogue: &Catalogue, config: &Config) -> Vec<RemoteSuggestion> {
    let mut seen: BTreeMap<(String, Option<String>), std::collections::BTreeSet<usize>> =
        BTreeMap::new();
    for (index, project) in catalogue.projects.iter().enumerate() {
        let Some(git) = &project.git else { continue };
        for remote in &git.remotes {
            for location in remote.locations() {
                let RemoteLocation::Hosted { host, path } = location else {
                    continue;
                };
                let host = host.to_ascii_lowercase();
                seen.entry((host.clone(), None)).or_default().insert(index);
                let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
                for end in 1..segments.len() {
                    seen.entry((host.clone(), Some(segments[..end].join("/"))))
                        .or_default()
                        .insert(index);
                }
            }
        }
    }
    let mut suggestions: Vec<RemoteSuggestion> = seen
        .into_iter()
        .map(|((host, owner), projects)| {
            let pattern = match &owner {
                Some(owner) => format!("{host}/{owner}"),
                None => host.clone(),
            };
            let personal = match &owner {
                Some(owner) => {
                    config.ownership(&RemoteLocation::Hosted {
                        host: host.clone(),
                        path: format!("{owner}/repository"),
                    }) == Ownership::Personal
                }
                None => config.personal_remotes.iter().any(|existing| {
                    existing
                        .trim()
                        .trim_end_matches('/')
                        .eq_ignore_ascii_case(&host)
                }),
            };
            RemoteSuggestion {
                personal,
                pattern,
                host,
                owner,
                projects: projects.len(),
            }
        })
        .collect();
    suggestions.sort_by(|a, b| {
        b.projects
            .cmp(&a.projects)
            .then_with(|| a.pattern.cmp(&b.pattern))
    });
    suggestions
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn finds_installed_programs_first() {
        let dir = tempfile::tempdir().unwrap();
        let hx = dir
            .path()
            .join(format!("hx{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&hx, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hx, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(dir.path().join("zed"), "not executable").unwrap();
        let editors = choices(LINUX_EDITORS, Some(dir.path().as_os_str()), &[], false);
        assert_eq!(editors[0].id, "hx");
        assert_eq!(editors[0].installed.as_deref(), Some(hx.as_path()));
        assert!(editors[0].in_terminal);
        assert!(
            editors
                .iter()
                .skip(1)
                .all(|choice| choice.installed.is_none())
        );
        let terminals = choices(LINUX_TERMINALS, Some(dir.path().as_os_str()), &[], true);
        let kitty = terminals
            .iter()
            .find(|choice| choice.id == "kitty")
            .unwrap();
        assert_eq!(kitty.argv, None);
        assert_eq!(matching(&terminals, None).unwrap().id, "kitty");
    }

    #[test]
    fn terminal_templates_pass_the_config_check() {
        for terminal in [LINUX_TERMINALS, MACOS_TERMINALS, WINDOWS_TERMINALS]
            .into_iter()
            .flatten()
        {
            let config = Config {
                terminal: (!terminal.argv.is_empty())
                    .then(|| terminal.argv.iter().map(|word| word.to_string()).collect()),
                ..Config::default()
            };
            let problems: Vec<_> = config
                .problems()
                .into_iter()
                .filter(|problem| problem.key == "terminal")
                .collect();
            assert!(problems.is_empty(), "{}: {problems:?}", terminal.id);
        }
    }

    #[test]
    fn the_default_terminal_is_known_here() {
        let default = TERMINALS
            .iter()
            .find(|known| known.id == DEFAULT_TERMINAL)
            .unwrap();
        assert!(default.argv.is_empty());
    }

    #[test]
    fn every_system_has_one_default_terminal_and_unique_ids() {
        for (terminals, default) in [
            (LINUX_TERMINALS, "kitty"),
            (MACOS_TERMINALS, "kitty"),
            (WINDOWS_TERMINALS, "windows-terminal"),
        ] {
            let choices = choices(terminals, None, &[], true);
            assert_eq!(matching(&choices, None).unwrap().id, default);
            let defaults: Vec<_> = terminals
                .iter()
                .filter(|known| known.argv.is_empty() && known.unsupported.is_none())
                .collect();
            assert_eq!(defaults.len(), 1);
        }
        for list in [
            LINUX_EDITORS,
            MACOS_EDITORS,
            WINDOWS_EDITORS,
            LINUX_TERMINALS,
            MACOS_TERMINALS,
            WINDOWS_TERMINALS,
        ] {
            let mut ids: Vec<_> = list.iter().map(|known| known.id).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), list.len());
        }
    }

    #[test]
    fn macos_finds_application_bundles_and_marks_unsupported_terminals() {
        let apps = tempfile::tempdir().unwrap();
        std::fs::create_dir(apps.path().join("iTerm.app")).unwrap();
        std::fs::create_dir(apps.path().join("WezTerm.app")).unwrap();
        std::fs::create_dir(apps.path().join("Zed.app")).unwrap();
        let folders = [apps.path().to_owned()];
        let terminals = choices(MACOS_TERMINALS, None, &folders, true);
        let iterm = terminals
            .iter()
            .find(|choice| choice.id == "iterm2")
            .unwrap();
        assert_eq!(iterm.installed, Some(apps.path().join("iTerm.app")));
        assert!(iterm.unsupported.is_some());
        let wezterm = terminals
            .iter()
            .find(|choice| choice.id == "wezterm")
            .unwrap();
        assert_eq!(
            wezterm.argv.as_ref().unwrap()[..4],
            ["open", "-n", "-a", "WezTerm"]
        );
        assert!(wezterm.installed.is_some());
        assert_eq!(matching(&terminals, None).unwrap().id, "kitty");
        let editors = choices(MACOS_EDITORS, None, &folders, false);
        assert_eq!(editors[0].id, "zed");
        assert_eq!(
            editors[0].argv.as_deref(),
            Some(&["open".to_owned(), "-a".into(), "Zed".into()][..])
        );
        assert_eq!(
            app_bundle("Zed.app", &folders),
            Some(apps.path().join("Zed.app"))
        );
        assert_eq!(app_bundle("kitty.app", &folders), None);
    }

    // Unix domain sockets and tmux exist only on Unix.
    #[cfg(unix)]
    #[test]
    fn lists_only_sockets() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let _default = UnixListener::bind(dir.path().join("default")).unwrap();
        let _agents = UnixListener::bind(dir.path().join("agents")).unwrap();
        std::fs::write(dir.path().join("note"), "").unwrap();
        assert_eq!(
            crate::platform::sockets_in(dir.path()),
            ["agents", "default"]
        );
        assert!(crate::platform::sockets_in(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn suggests_every_namespace_level() {
        use crate::discovery::Project;
        use crate::git::{CheckoutKind, GitState, Remote};
        let project = |relative: &str, url: &str| Project {
            path: Path::new("/r").join(relative),
            relative: relative.into(),
            group: None,
            nested_in: None,
            markers: vec![],
            agents: vec![],
            git: Some(GitState {
                checkout: CheckoutKind::Repository,
                status: None,
                remotes: vec![Remote {
                    name: "origin".into(),
                    url: url.into(),
                    location: crate::remote::RemoteLocation::parse(url),
                    push_urls: vec![],
                    push_locations: vec![],
                }],
                remotes_known: true,
                errors: vec![],
            }),
            ownership: None,
        };
        let catalogue = Catalogue {
            root: "/r".into(),
            projects: vec![
                project("a", "git@gitlab.example.org:team/personal/tool.git"),
                project("b", "git@gitlab.example.org:team/work/service.git"),
            ],
            groups: vec![],
            unreadable: vec![],
            skipped_symlinks: vec![],
        };
        let config = Config {
            personal_remotes: vec!["gitlab.example.org/team/personal/".into()],
            ..Config::default()
        };
        let suggestions = remote_suggestions(&catalogue, &config);
        let patterns: Vec<(&str, usize, bool)> = suggestions
            .iter()
            .map(|suggestion| {
                (
                    suggestion.pattern.as_str(),
                    suggestion.projects,
                    suggestion.personal,
                )
            })
            .collect();
        assert_eq!(
            patterns,
            [
                ("gitlab.example.org", 2, false),
                ("gitlab.example.org/team", 2, false),
                ("gitlab.example.org/team/personal", 1, true),
                ("gitlab.example.org/team/work", 1, false),
            ]
        );
    }
}
