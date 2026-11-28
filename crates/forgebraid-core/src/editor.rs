use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::Config;
use crate::hub::launch::{self, Host, LaunchError};
use crate::lossy;

pub const PLACEHOLDERS: &[&str] = &["{path}"];
pub const APP_ID: &str = "forgebraid-editor";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Config,
    Environment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditorPlan {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    #[serde(serialize_with = "lossy::path")]
    pub dir: PathBuf,
    pub origin: Origin,
    pub in_terminal: bool,
    #[serde(serialize_with = "crate::hub::os_strings")]
    pub argv: Vec<OsString>,
}

#[derive(Debug, thiserror::Error)]
pub enum EditorError {
    #[error("no editor: set `editor` in the settings, or $VISUAL or $EDITOR")]
    NotConfigured,
    #[error("the editor command is empty")]
    Empty,
    #[error("the first word of the editor command must be the program, not {{path}}")]
    PlaceholderProgram,
    #[error("editor argument {0:?} embeds a placeholder: use {{path}} as a whole argument")]
    EmbeddedPlaceholder(String),
    #[error("$VISUAL or $EDITOR cannot be split into words: {0}")]
    Environment(crate::args::ArgsError),
    #[error("{0} does not exist")]
    NotFound(PathBuf),
    #[error("cannot read {path}: {source}")]
    Unreadable {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Terminal(#[from] LaunchError),
    #[error("cannot start {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
}

/// Builds the command that opens `path` (a project folder or one file) in the editor.
/// A configured `editor` wins; otherwise `$VISUAL`, then `$EDITOR`, which are
/// terminal editors by convention and so open in a terminal unless
/// `editor_in_terminal = false`.
pub fn plan(config: &Config, path: &Path) -> Result<EditorPlan, EditorError> {
    plan_with_env(&Host::current(), config, path, |name| {
        std::env::var(name).ok()
    })
}

fn plan_with_env(
    host: &Host,
    config: &Config,
    path: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> Result<EditorPlan, EditorError> {
    let metadata = std::fs::metadata(path).map_err(|source| match source.kind() {
        std::io::ErrorKind::NotFound => EditorError::NotFound(path.to_owned()),
        _ => EditorError::Unreadable {
            path: path.to_owned(),
            source,
        },
    })?;
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let dir = if metadata.is_dir() {
        path.clone()
    } else {
        path.parent()
            .map(Path::to_owned)
            .unwrap_or_else(|| path.clone())
    };
    let (editor, origin) = match &config.editor {
        Some(editor) => (editor.clone(), Origin::Config),
        None => {
            let line = ["VISUAL", "EDITOR"]
                .into_iter()
                .filter_map(&env)
                .find(|value| !value.trim().is_empty())
                .ok_or(EditorError::NotConfigured)?;
            (
                crate::args::split(&line).map_err(EditorError::Environment)?,
                Origin::Environment,
            )
        }
    };
    let in_terminal = config
        .editor_in_terminal
        .unwrap_or(origin == Origin::Environment);
    let editor_argv = editor_argv(&editor, &path)?;
    let argv = if in_terminal {
        let title = format!(
            "{} - editor",
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        );
        let mut argv = host.terminal(config.terminal.as_deref(), &dir, &title, APP_ID)?;
        let command_start = argv.len();
        argv.extend(editor_argv);
        host.finish(argv, command_start)
    } else {
        host.finish(editor_argv, 0)
    };
    Ok(EditorPlan {
        path,
        dir,
        origin,
        in_terminal,
        argv,
    })
}

fn editor_argv(editor: &[String], path: &Path) -> Result<Vec<OsString>, EditorError> {
    if editor
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        return Err(EditorError::Empty);
    }
    if PLACEHOLDERS.contains(&editor[0].as_str()) {
        return Err(EditorError::PlaceholderProgram);
    }
    let mut placed = false;
    let mut argv: Vec<OsString> = Vec::with_capacity(editor.len() + 1);
    argv.push(expand_program(&editor[0]));
    for part in &editor[1..] {
        if part == "{path}" {
            placed = true;
            argv.push(path.into());
        } else if part.contains("{path}") {
            return Err(EditorError::EmbeddedPlaceholder(part.clone()));
        } else {
            argv.push(part.into());
        }
    }
    if !placed {
        argv.push(path.into());
    }
    Ok(argv)
}

fn expand_program(program: &str) -> OsString {
    let rest = match program.strip_prefix('~') {
        Some("") => "",
        Some(rest) if rest.starts_with('/') => rest.trim_start_matches('/'),
        _ => return program.into(),
    };
    match crate::config::home_dir() {
        Some(home) if rest.is_empty() => home.into(),
        Some(home) => home.join(rest).into(),
        None => program.into(),
    }
}

pub fn spawn(plan: &EditorPlan) -> Result<u32, EditorError> {
    let program = plan.argv.first().ok_or(EditorError::Empty)?;
    launch::spawn_detached(program, &plan.argv[1..], &plan.dir).map_err(|source| {
        EditorError::Spawn {
            program: program.to_string_lossy().into_owned(),
            source,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::launch::{DefaultTerminal, Os};

    fn linux() -> Host {
        Host {
            os: Os::Unix,
            default_terminal: || Ok(DefaultTerminal::Kitty),
            which: |_| None,
        }
    }

    fn config(editor: Option<&[&str]>, in_terminal: Option<bool>) -> Config {
        Config {
            editor: editor.map(|words| words.iter().map(|word| word.to_string()).collect()),
            editor_in_terminal: in_terminal,
            ..Config::default()
        }
    }

    #[test]
    fn configured_editor_gets_the_path_appended_or_placed() {
        let dir = tempfile::tempdir().unwrap();
        let no_env = |_: &str| None;
        let plan = plan_with_env(
            &linux(),
            &config(Some(&["code", "-n"]), None),
            dir.path(),
            no_env,
        )
        .unwrap();
        assert_eq!(
            plan.argv,
            ["code".into(), "-n".into(), OsString::from(dir.path())]
        );
        assert!(!plan.in_terminal);
        let plan = plan_with_env(
            &linux(),
            &config(Some(&["zed", "{path}", "--wait"]), None),
            dir.path(),
            no_env,
        )
        .unwrap();
        assert_eq!(plan.argv[1], OsString::from(dir.path()));
        assert!(matches!(
            plan_with_env(
                &linux(),
                &config(Some(&["e", "--dir={path}"]), None),
                dir.path(),
                no_env
            ),
            Err(EditorError::EmbeddedPlaceholder(_))
        ));
        assert!(matches!(
            plan_with_env(&linux(), &config(Some(&[""]), None), dir.path(), no_env),
            Err(EditorError::Empty)
        ));
        assert!(matches!(
            plan_with_env(
                &linux(),
                &config(Some(&["{path}"]), None),
                dir.path(),
                no_env
            ),
            Err(EditorError::PlaceholderProgram)
        ));
        let from_env = |_: &str| Some("{path} x".to_owned());
        assert!(matches!(
            plan_with_env(&linux(), &Config::default(), dir.path(), from_env),
            Err(EditorError::PlaceholderProgram)
        ));
    }

    #[test]
    fn environment_editors_open_in_a_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("AGENTS.md");
        std::fs::write(&file, "x").unwrap();
        let env = |name: &str| (name == "EDITOR").then(|| "nvim -p".to_owned());
        let plan = plan_with_env(&linux(), &Config::default(), &file, env).unwrap();
        assert_eq!(plan.origin, Origin::Environment);
        assert!(plan.in_terminal);
        assert_eq!(plan.dir, dir.path());
        assert_eq!(plan.argv[0], "kitty");
        assert!(plan.argv.contains(&APP_ID.into()));
        assert_eq!(
            plan.argv[plan.argv.len() - 3..],
            ["nvim".into(), "-p".into(), OsString::from(&file)]
        );
        let mut custom = config(None, Some(false));
        let plan = plan_with_env(&linux(), &custom, &file, env).unwrap();
        assert_eq!(plan.argv[0], "nvim");
        custom.editor_in_terminal = Some(true);
        custom.terminal = Some(vec!["foot".into(), "--app-id".into(), "{class}".into()]);
        let plan = plan_with_env(&linux(), &custom, &file, env).unwrap();
        assert_eq!(
            plan.argv[..3],
            [OsString::from("foot"), "--app-id".into(), APP_ID.into()]
        );
    }

    #[test]
    fn terminal_editors_use_the_terminal_of_each_system() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes;1.md");
        std::fs::write(&file, "x").unwrap();
        let env = |name: &str| (name == "EDITOR").then(|| "nvim".to_owned());
        let windows = Host {
            os: Os::Windows,
            default_terminal: || Ok(DefaultTerminal::WindowsTerminal),
            which: |program| {
                ["nvim", "code"]
                    .contains(&program)
                    .then(|| PathBuf::from(format!(r"C:\bin\{program}.cmd")))
            },
        };
        let plan = plan_with_env(&windows, &Config::default(), &file, env).unwrap();
        let argv: Vec<String> = plan
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv[..4], ["wt.exe", "-w", "new", "new-tab"]);
        assert_eq!(argv[8], r"C:\bin\nvim.cmd");
        assert_eq!(argv[9], file.to_string_lossy().replace(';', r"\;"));
        assert_eq!(argv[7], r"notes\;1.md - editor");

        let direct = plan_with_env(&windows, &config(Some(&["code"]), None), &file, env).unwrap();
        assert_eq!(
            direct.argv,
            [OsString::from(r"C:\bin\code.cmd"), OsString::from(&file)]
        );

        let macos = Host {
            os: Os::Mac,
            default_terminal: || Err(LaunchError::KittyMissing),
            which: |_| None,
        };
        assert!(matches!(
            plan_with_env(&macos, &Config::default(), &file, env),
            Err(EditorError::Terminal(LaunchError::KittyMissing))
        ));
        let gui = plan_with_env(
            &macos,
            &config(Some(&["open", "-a", "Zed"]), None),
            &file,
            env,
        )
        .unwrap();
        assert_eq!(
            gui.argv,
            [
                "open".into(),
                "-a".into(),
                "Zed".into(),
                OsString::from(&file)
            ]
        );
    }

    // Windows resolves `..` in a path before following links, so there is nothing to
    // leave to the file system there.
    #[cfg(unix)]
    #[test]
    fn dot_dot_is_left_to_the_file_system() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("real/inner")).unwrap();
        std::fs::create_dir_all(dir.path().join("links")).unwrap();
        crate::platform::symlink(dir.path().join("real/inner"), dir.path().join("links/to"))
            .unwrap();
        let through = dir.path().join("links").join("to").join("..");
        let plan =
            plan_with_env(&linux(), &config(Some(&["e"]), None), &through, |_| None).unwrap();
        assert_eq!(plan.argv[1], OsString::from(&through));
        assert_eq!(
            crate::platform::canonicalize(&plan.dir).unwrap(),
            crate::platform::canonicalize(dir.path().join("real")).unwrap()
        );
    }

    #[test]
    fn a_home_relative_program_is_expanded_the_same_way_from_any_source() {
        let Some(home) = crate::config::home_dir() else {
            return;
        };
        assert_eq!(
            expand_program("~/bin/e"),
            home.join("bin/e").into_os_string()
        );
        assert_eq!(
            expand_program("~//bin/e"),
            home.join("bin/e").into_os_string()
        );
        assert_eq!(expand_program("~"), home.into_os_string());
        assert_eq!(expand_program("~other/e"), OsString::from("~other/e"));
        assert_eq!(expand_program("code"), OsString::from("code"));
    }

    #[test]
    fn missing_editor_and_missing_path_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let blank = |_: &str| Some("  ".to_owned());
        assert!(matches!(
            plan_with_env(&linux(), &Config::default(), dir.path(), blank),
            Err(EditorError::NotConfigured)
        ));
        assert!(matches!(
            plan_with_env(
                &linux(),
                &config(Some(&["code"]), None),
                &dir.path().join("gone"),
                blank
            ),
            Err(EditorError::NotFound(_))
        ));
    }
}
