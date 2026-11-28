use std::ffi::OsString;
use std::path::{Path, PathBuf};

use forgebraid_core::Config;
use forgebraid_core::detect::{self, DEFAULT_TERMINAL};
use forgebraid_core::hub::launch::{LaunchError, TERMINAL_PLACEHOLDERS, usable_shell};

use super::{OpenError, display_error, spawn_detached};

const APP_ID: &str = "forgebraid-terminal";

pub(super) fn open(path: &Path, config: &Config) -> Result<(), OpenError> {
    if !path.is_dir() {
        return Err(display_error(LaunchError::NotADirectory(path.to_owned())).into());
    }
    let title = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let argv = match &config.terminal {
        Some(template) => configured_terminal(template, path, &title),
        None => default_terminal(path, &title),
    }
    .map_err(display_error)?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| display_error(LaunchError::EmptyTerminal))?;
    let mut command = forgebraid_core::command(program);
    command.args(args).current_dir(path);
    spawn_detached(command).map_err(OpenError::Other)
}

fn configured_terminal(
    template: &[String],
    path: &Path,
    title: &str,
) -> Result<Vec<OsString>, LaunchError> {
    if template
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        return Err(LaunchError::EmptyTerminal);
    }
    let mut argv = template
        .iter()
        .map(|word| match word.as_str() {
            "{dir}" => Ok(path.into()),
            "{title}" => Ok(title.into()),
            "{class}" => Ok(APP_ID.into()),
            _ if TERMINAL_PLACEHOLDERS
                .iter()
                .any(|placeholder| word.contains(placeholder)) =>
            {
                Err(LaunchError::EmbeddedPlaceholder(word.clone()))
            }
            _ => Ok(word.into()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    argv.push(default_shell());
    Ok(resolve_windows_terminal(argv))
}

fn default_shell() -> OsString {
    if cfg!(windows) {
        std::env::var_os("COMSPEC")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "cmd.exe".into())
    } else {
        std::env::var_os("SHELL")
            .map(PathBuf::from)
            .filter(|path| usable_shell(path))
            .map(PathBuf::into_os_string)
            .unwrap_or_else(|| "sh".into())
    }
}

fn default_terminal(path: &Path, title: &str) -> Result<Vec<OsString>, LaunchError> {
    let installed = || {
        detect::terminals()
            .into_iter()
            .find(|choice| choice.id == DEFAULT_TERMINAL)
            .and_then(|choice| choice.installed)
    };
    if cfg!(windows) {
        let executable = installed().ok_or(LaunchError::WindowsTerminalMissing)?;
        Ok(resolve_windows_terminal(vec![
            executable.into(),
            "-w".into(),
            "new".into(),
            "new-tab".into(),
            "-d".into(),
            path.into(),
            "--title".into(),
            title.into(),
        ]))
    } else if cfg!(target_os = "macos") {
        let kitty = installed().ok_or(LaunchError::KittyMissing)?;
        let resolved = forgebraid_core::canonicalize(&kitty).unwrap_or(kitty);
        let mut argv = if let Some(app) = resolved
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
        {
            vec![
                "/usr/bin/open".into(),
                "-n".into(),
                "-a".into(),
                app.into(),
                "--args".into(),
            ]
        } else {
            vec![resolved.into()]
        };
        argv.extend(["-d".into(), path.into(), "-T".into(), title.into()]);
        Ok(argv)
    } else {
        Ok(vec![
            "kitty".into(),
            "--class".into(),
            APP_ID.into(),
            "-d".into(),
            path.into(),
            "-T".into(),
            title.into(),
        ])
    }
}

#[cfg(not(windows))]
fn resolve_windows_terminal(argv: Vec<OsString>) -> Vec<OsString> {
    argv
}

#[cfg(windows)]
fn resolve_windows_terminal(mut argv: Vec<OsString>) -> Vec<OsString> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let program = Path::new(&argv[0]);
    if program.components().count() == 1
        && let Some(executable) = program.to_str().and_then(detect::which)
    {
        argv[0] = executable.into();
    }
    let name = Path::new(&argv[0]).file_name();
    if name
        .is_some_and(|name| name.eq_ignore_ascii_case("wt") || name.eq_ignore_ascii_case("wt.exe"))
    {
        for argument in &mut argv[1..] {
            let mut escaped = Vec::new();
            for unit in argument.encode_wide() {
                if unit == u16::from(b';') {
                    escaped.push(u16::from(b'\\'));
                }
                escaped.push(unit);
            }
            *argument = OsString::from_wide(&escaped);
        }
    }
    argv
}
