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
    let base = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let mut name = format!("{}-{}", base, command_name(agent));
    if let Mode::Resume(id) = mode {
        name.push('-');
        name.extend(id.chars().take(8));
    }
    let mut sanitised: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect();
    sanitised.truncate(NAME_LIMIT);
    sanitised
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
        Some(terminal) => {
            if terminal.is_empty() {
                return Err(LaunchError::EmptyTerminal);
            }
            let dir_text = dir.to_string_lossy();
            terminal
                .iter()
                .map(|part| {
                    OsString::from(
                        part.replace("{dir}", &dir_text)
                            .replace("{title}", &title)
                            .replace("{class}", APP_ID),
                    )
                })
                .collect()
        }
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
        OsString::from(&session_name),
        "-c".into(),
        dir.into(),
    ]);
    if let Some(shell) = &options.shell {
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
    fn session_names_avoid_tmux_separators() {
        assert_eq!(
            session_name(Agent::ClaudeCode, Path::new("/p/my.app:v2"), &Mode::New),
            "my-app-v2-claude"
        );
        assert_eq!(
            session_name(
                Agent::Antigravity,
                Path::new("/p/x"),
                &Mode::Resume("abcdef123456".into())
            ),
            "x-agy-abcdef12"
        );
    }
}
