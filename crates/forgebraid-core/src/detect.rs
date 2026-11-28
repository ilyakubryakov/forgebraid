//! Choices for the settings screen: editors and terminals found on this machine,
//! tmux sockets in use, and remote hosts and owners seen in the catalogue.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    /// key unset" (kitty is the built-in terminal).
    pub argv: Option<Vec<String>>,
    /// For editors: whether it runs inside a terminal.
    pub in_terminal: bool,
    #[serde(serialize_with = "lossy::option")]
    pub installed: Option<PathBuf>,
}

struct Known {
    id: &'static str,
    name: &'static str,
    program: &'static str,
    argv: &'static [&'static str],
    in_terminal: bool,
}

const EDITORS: &[Known] = &[
    Known {
        id: "code",
        name: "Visual Studio Code",
        program: "code",
        argv: &["code"],
        in_terminal: false,
    },
    Known {
        id: "codium",
        name: "VSCodium",
        program: "codium",
        argv: &["codium"],
        in_terminal: false,
    },
    Known {
        id: "zed",
        name: "Zed",
        program: "zed",
        argv: &["zed"],
        in_terminal: false,
    },
    Known {
        id: "subl",
        name: "Sublime Text",
        program: "subl",
        argv: &["subl"],
        in_terminal: false,
    },
    Known {
        id: "cursor",
        name: "Cursor",
        program: "cursor",
        argv: &["cursor"],
        in_terminal: false,
    },
    Known {
        id: "idea",
        name: "IntelliJ IDEA",
        program: "idea",
        argv: &["idea"],
        in_terminal: false,
    },
    Known {
        id: "rustrover",
        name: "RustRover",
        program: "rustrover",
        argv: &["rustrover"],
        in_terminal: false,
    },
    Known {
        id: "kate",
        name: "Kate",
        program: "kate",
        argv: &["kate"],
        in_terminal: false,
    },
    Known {
        id: "gnome-text-editor",
        name: "GNOME Text Editor",
        program: "gnome-text-editor",
        argv: &["gnome-text-editor"],
        in_terminal: false,
    },
    Known {
        id: "gedit",
        name: "gedit",
        program: "gedit",
        argv: &["gedit"],
        in_terminal: false,
    },
    Known {
        id: "emacs",
        name: "Emacs",
        program: "emacs",
        argv: &["emacs"],
        in_terminal: false,
    },
    Known {
        id: "nvim",
        name: "Neovim",
        program: "nvim",
        argv: &["nvim"],
        in_terminal: true,
    },
    Known {
        id: "vim",
        name: "Vim",
        program: "vim",
        argv: &["vim"],
        in_terminal: true,
    },
    Known {
        id: "hx",
        name: "Helix",
        program: "hx",
        argv: &["hx"],
        in_terminal: true,
    },
];

/// Templates follow the `terminal` rules: placeholders are whole arguments, and the
/// command to run is appended. Terminals start in the project folder anyway, so the
/// ones that cannot take `{dir}` as a separate argument rely on that.
const TERMINALS: &[Known] = &[
    Known {
        id: "kitty",
        name: "kitty",
        program: "kitty",
        argv: &[],
        in_terminal: false,
    },
    Known {
        id: "foot",
        name: "foot",
        program: "foot",
        argv: &[
            "foot",
            "--app-id",
            "{class}",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
        ],
        in_terminal: false,
    },
    Known {
        id: "alacritty",
        name: "Alacritty",
        program: "alacritty",
        argv: &[
            "alacritty",
            "--class",
            "{class}",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "-e",
        ],
        in_terminal: false,
    },
    Known {
        id: "wezterm",
        name: "WezTerm",
        program: "wezterm",
        argv: &[
            "wezterm", "start", "--class", "{class}", "--cwd", "{dir}", "--",
        ],
        in_terminal: false,
    },
    Known {
        id: "ghostty",
        name: "Ghostty",
        program: "ghostty",
        argv: &["ghostty", "--working-directory=inherit", "-e"],
        in_terminal: false,
    },
    Known {
        id: "konsole",
        name: "Konsole",
        program: "konsole",
        argv: &["konsole", "--workdir", "{dir}", "-e"],
        in_terminal: false,
    },
    Known {
        id: "gnome-terminal",
        name: "GNOME Terminal",
        program: "gnome-terminal",
        argv: &[
            "gnome-terminal",
            "--title",
            "{title}",
            "--working-directory",
            "{dir}",
            "--",
        ],
        in_terminal: false,
    },
    Known {
        id: "xterm",
        name: "xterm",
        program: "xterm",
        argv: &["xterm", "-T", "{title}", "-e"],
        in_terminal: false,
    },
];

fn choices(known: &[Known], path: Option<&std::ffi::OsStr>, unset_when_empty: bool) -> Vec<Choice> {
    let mut choices: Vec<Choice> = known
        .iter()
        .map(|known| Choice {
            id: known.id,
            name: known.name,
            argv: (!(unset_when_empty && known.argv.is_empty()))
                .then(|| known.argv.iter().map(|word| word.to_string()).collect()),
            in_terminal: known.in_terminal,
            installed: which_in(known.program, path),
        })
        .collect();
    choices.sort_by_key(|choice| choice.installed.is_none());
    choices
}

/// Known editors, installed ones first.
pub fn editors() -> Vec<Choice> {
    choices(EDITORS, std::env::var_os("PATH").as_deref(), false)
}

/// Known terminals, installed ones first; kitty, the default, has `argv: None`.
pub fn terminals() -> Vec<Choice> {
    choices(TERMINALS, std::env::var_os("PATH").as_deref(), true)
}

/// The known choice whose argv the config holds, if any.
pub fn matching<'a>(choices: &'a [Choice], argv: Option<&Vec<String>>) -> Option<&'a Choice> {
    choices.iter().find(|choice| choice.argv.as_ref() == argv)
}

pub fn which(program: &str) -> Option<PathBuf> {
    which_in(program, std::env::var_os("PATH").as_deref())
}

fn which_in(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path?)
        .map(|dir| dir.join(program))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

/// Sockets in tmux's socket folder (`$TMUX_TMPDIR` or `/tmp`, then `tmux-<uid>`).
pub fn tmux_sockets() -> Vec<String> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let base = std::env::var_os("TMUX_TMPDIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    sockets_in(&base.join(format!("tmux-{uid}")))
}

fn sockets_in(dir: &Path) -> Vec<String> {
    use std::os::unix::fs::FileTypeExt;
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_socket()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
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

    #[test]
    fn finds_installed_programs_first() {
        let dir = tempfile::tempdir().unwrap();
        let hx = dir.path().join("hx");
        std::fs::write(&hx, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hx, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.path().join("zed"), "not executable").unwrap();
        let editors = choices(EDITORS, Some(dir.path().as_os_str()), false);
        assert_eq!(editors[0].id, "hx");
        assert_eq!(editors[0].installed.as_deref(), Some(hx.as_path()));
        assert!(editors[0].in_terminal);
        assert!(
            editors
                .iter()
                .skip(1)
                .all(|choice| choice.installed.is_none())
        );
        let terminals = choices(TERMINALS, Some(dir.path().as_os_str()), true);
        let kitty = terminals
            .iter()
            .find(|choice| choice.id == "kitty")
            .unwrap();
        assert_eq!(kitty.argv, None);
        assert_eq!(matching(&terminals, None).unwrap().id, "kitty");
    }

    #[test]
    fn terminal_templates_pass_the_config_check() {
        for terminal in TERMINALS {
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
    fn lists_only_sockets() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let _default = UnixListener::bind(dir.path().join("default")).unwrap();
        let _agents = UnixListener::bind(dir.path().join("agents")).unwrap();
        std::fs::write(dir.path().join("note"), "").unwrap();
        assert_eq!(sockets_in(dir.path()), ["agents", "default"]);
        assert!(sockets_in(&dir.path().join("missing")).is_empty());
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
