use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::agents::Agent;
use crate::lossy;

pub const APP_ID: &str = "forgebraid-agent";
const NAME_LIMIT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Mode {
    New,
    Resume(String),
    Continue,
}

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub tmux_socket: Option<String>,
    pub shell: Option<PathBuf>,
    pub terminal: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchPlan {
    pub agent: Agent,
    pub mode: Mode,
    #[serde(serialize_with = "lossy::path")]
    pub dir: PathBuf,
    pub title: String,
    pub session_name: String,
    #[serde(serialize_with = "super::os_strings")]
    pub agent_argv: Vec<OsString>,
    #[serde(serialize_with = "super::os_strings")]
    pub argv: Vec<OsString>,
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(
        "terminal argument {0:?} embeds a placeholder: use {{dir}}, {{title}} or {{class}} as a whole argument"
    )]
    EmbeddedPlaceholder(String),
    #[error("{0} is not an absolute path to an executable shell")]
    InvalidShell(PathBuf),
    #[error(
        "invalid session id {0:?}: use letters, digits, '.', '_' or '-', not starting with '-'"
    )]
    InvalidId(String),
    #[error("{0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("the terminal command is empty")]
    EmptyTerminal,
    #[error("cannot start {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
}

pub fn command_name(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "claude",
        Agent::Codex => "codex",
        Agent::Antigravity => "agy",
    }
}

pub fn agent_argv(agent: Agent, mode: &Mode) -> Result<Vec<OsString>, LaunchError> {
    if let Mode::Resume(id) = mode {
        validate_id(id)?;
    }
    let args: Vec<&str> = match (agent, mode) {
        (_, Mode::New) => vec![],
        (Agent::ClaudeCode, Mode::Resume(id)) => vec!["--resume", id],
        (Agent::ClaudeCode, Mode::Continue) => vec!["--continue"],
        (Agent::Codex, Mode::Resume(id)) => vec!["resume", id],
        (Agent::Codex, Mode::Continue) => vec!["resume", "--last"],
        (Agent::Antigravity, Mode::Resume(id)) => vec!["--conversation", id],
        (Agent::Antigravity, Mode::Continue) => vec!["-c"],
    };
    Ok(std::iter::once(command_name(agent))
        .chain(args)
        .map(OsString::from)
        .collect())
}

fn validate_id(id: &str) -> Result<(), LaunchError> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(LaunchError::InvalidId(id.to_owned()))
    }
}

pub fn session_name(agent: Agent, dir: &Path, mode: &Mode) -> String {
    use sha2::{Digest, Sha256};
    use std::os::unix::ffi::OsStrExt;
    let digest = Sha256::digest(dir.as_os_str().as_bytes());
    let hash: String = digest[..3]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut suffix = format!("-{}-{hash}", command_name(agent));
    if let Mode::Resume(id) = mode {
        suffix.push('-');
        suffix.extend(id.chars().take(8));
    }
    let base = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let mut base = tmux_safe(&base);
    base.truncate(NAME_LIMIT.saturating_sub(suffix.len()));
    base + &tmux_safe(&suffix)
}

fn tmux_safe(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect()
}

pub fn tmux_literal(value: &std::ffi::OsStr) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut escaped = Vec::with_capacity(value.len());
    for &byte in value.as_bytes() {
        escaped.push(byte);
        if byte == b'#' {
            escaped.push(b'#');
        }
    }
    OsString::from_vec(escaped)
}

pub fn usable_shell(shell: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    shell.is_absolute()
        && std::fs::metadata(shell)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn posix_shell(shell: &Path) -> bool {
    shell
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh"))
}

const PLACEHOLDERS: &[&str] = &["{dir}", "{title}", "{class}"];

fn terminal_argv(
    terminal: &[String],
    dir: &Path,
    title: &str,
) -> Result<Vec<OsString>, LaunchError> {
    if terminal.is_empty() {
        return Err(LaunchError::EmptyTerminal);
    }
    terminal
        .iter()
        .map(|part| match part.as_str() {
            "{dir}" => Ok(dir.into()),
            "{title}" => Ok(title.into()),
            "{class}" => Ok(APP_ID.into()),
            _ if PLACEHOLDERS
                .iter()
                .any(|placeholder| part.contains(placeholder)) =>
            {
                Err(LaunchError::EmbeddedPlaceholder(part.clone()))
            }
            _ => Ok(part.into()),
        })
        .collect()
}

pub fn plan(
    agent: Agent,
    dir: &Path,
    mode: Mode,
    options: &LaunchOptions,
) -> Result<LaunchPlan, LaunchError> {
    if !dir.is_dir() {
        return Err(LaunchError::NotADirectory(dir.to_owned()));
    }
    if let Some(shell) = &options.shell
        && !usable_shell(shell)
    {
        return Err(LaunchError::InvalidShell(shell.clone()));
    }
    let agent_argv = agent_argv(agent, &mode)?;
    let session_name = session_name(agent, dir, &mode);
    let title = format!(
        "{} - {}",
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string()),
        agent.name()
    );
    let mut argv: Vec<OsString> = match &options.terminal {
        Some(terminal) => terminal_argv(terminal, dir, &title)?,
        None => vec![
            "kitty".into(),
            "--class".into(),
            APP_ID.into(),
            "-d".into(),
            dir.into(),
            "-T".into(),
            title.clone().into(),
        ],
    };
    argv.push("tmux".into());
    if let Some(socket) = &options.tmux_socket {
        argv.push("-L".into());
        argv.push(socket.into());
    }
    argv.extend([
        "new-session".into(),
        "-A".into(),
        "-s".into(),
        tmux_literal(session_name.as_ref()),
        "-c".into(),
        tmux_literal(dir.as_os_str()),
    ]);
    if let Some(shell) = options.shell.as_ref().filter(|shell| posix_shell(shell)) {
        argv.extend([shell.into(), "-ic".into(), "\"$@\"".into(), "fbraid".into()]);
    }
    argv.extend(agent_argv.iter().cloned());
    Ok(LaunchPlan {
        agent,
        mode,
        dir: dir.to_owned(),
        title,
        session_name,
        agent_argv,
        argv,
    })
}

pub fn spawn(plan: &LaunchPlan) -> Result<u32, LaunchError> {
    use std::os::unix::process::CommandExt;
    let program = plan.argv.first().ok_or(LaunchError::EmptyTerminal)?;
    let child = Command::new(program)
        .args(&plan.argv[1..])
        .current_dir(&plan.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|source| LaunchError::Spawn {
            program: program.to_string_lossy().into_owned(),
            source,
        })?;
    Ok(child.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_ids_cannot_be_flags_or_shell() {
        assert!(agent_argv(Agent::ClaudeCode, &Mode::Resume("--dangerous".into())).is_err());
        assert!(agent_argv(Agent::Codex, &Mode::Resume("a;rm".into())).is_err());
        assert!(agent_argv(Agent::Codex, &Mode::Resume(String::new())).is_err());
        assert_eq!(
            agent_argv(Agent::Codex, &Mode::Resume("0199-ab".into())).unwrap(),
            ["codex", "resume", "0199-ab"]
        );
    }

    #[test]
    fn session_names_avoid_tmux_separators_and_collisions() {
        let name = session_name(Agent::ClaudeCode, Path::new("/p/my.app:v2"), &Mode::New);
        assert!(name.starts_with("my-app-v2-claude-"), "{name}");
        assert_eq!(name.len(), "my-app-v2-claude-".len() + 6);
        let resumed = session_name(
            Agent::Antigravity,
            Path::new("/p/x"),
            &Mode::Resume("abcdef123456".into()),
        );
        assert!(resumed.starts_with("x-agy-"), "{resumed}");
        assert!(resumed.ends_with("-abcdef12"), "{resumed}");
        assert_ne!(
            session_name(Agent::ClaudeCode, Path::new("/p/a/app"), &Mode::New),
            session_name(Agent::ClaudeCode, Path::new("/p/b/app"), &Mode::New)
        );
        assert_eq!(
            session_name(Agent::ClaudeCode, Path::new("/p/a/app"), &Mode::New),
            session_name(Agent::ClaudeCode, Path::new("/p/a/app"), &Mode::New)
        );
        let long = format!("/p/{}", "n".repeat(300));
        let name = session_name(
            Agent::Codex,
            Path::new(&long),
            &Mode::Resume("0123456789".into()),
        );
        assert_eq!(name.len(), NAME_LIMIT);
        assert!(name.ends_with("-01234567"), "{name}");
    }

    #[test]
    fn tmux_formats_are_escaped() {
        assert_eq!(
            tmux_literal("/p/#(touch x)/#{pane_id}".as_ref()),
            "/p/##(touch x)/##{pane_id}"
        );
    }

    #[test]
    fn placeholders_must_be_whole_arguments() {
        let dir = Path::new("/p/x");
        let argv =
            terminal_argv(&["t".into(), "{dir}".into(), "{class}".into()], dir, "T").unwrap();
        assert_eq!(argv, ["t", "/p/x", APP_ID]);
        assert!(matches!(
            terminal_argv(&["t".into(), "--cwd={dir}".into()], dir, "T"),
            Err(LaunchError::EmbeddedPlaceholder(_))
        ));
        assert!(matches!(
            terminal_argv(&[], dir, "T"),
            Err(LaunchError::EmptyTerminal)
        ));
    }

    #[test]
    fn only_posix_shells_get_the_wrapper() {
        assert!(posix_shell(Path::new("/bin/zsh")));
        assert!(!posix_shell(Path::new("/usr/bin/fish")));
        assert!(!usable_shell(Path::new("zsh")));
        assert!(!usable_shell(Path::new("/nonexistent/zsh")));
    }
}
