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
    use std::os::unix::ffi::OsStrExt;
    let mut suffix = format!(
        "-{}-{}",
        command_name(agent),
        short_hash(dir.as_os_str().as_bytes(), 3)
    );
    match mode {
        Mode::Resume(id) => {
            suffix.push('-');
            suffix.push_str(&short_hash(id.as_bytes(), 4));
        }
        Mode::Continue => suffix.push_str("-continue"),
        Mode::New => {}
    }
    let base = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let mut base = tmux_safe(&base);
    base.truncate(NAME_LIMIT.saturating_sub(suffix.len()));
    base + &suffix
}

fn short_hash(bytes: &[u8], len: usize) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)[..len]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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

pub fn usable_shell(shell: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    shell.is_absolute()
        && !shell.as_os_str().as_bytes().ends_with(b";")
        && std::fs::metadata(shell)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn posix_shell(shell: &Path) -> bool {
    shell
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh"))
}

pub const TERMINAL_PLACEHOLDERS: &[&str] = &["{dir}", "{title}", "{class}"];

pub(crate) fn terminal_argv(
    terminal: &[String],
    dir: &Path,
    title: &str,
    class: &str,
) -> Result<Vec<OsString>, LaunchError> {
    if terminal.is_empty() {
        return Err(LaunchError::EmptyTerminal);
    }
    terminal
        .iter()
        .map(|part| match part.as_str() {
            "{dir}" => Ok(dir.into()),
            "{title}" => Ok(title.into()),
            "{class}" => Ok(class.into()),
            _ if TERMINAL_PLACEHOLDERS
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
        Some(terminal) => terminal_argv(terminal, dir, &title, APP_ID)?,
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
        session_name.clone().into(),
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
    let program = plan.argv.first().ok_or(LaunchError::EmptyTerminal)?;
    spawn_detached(program, &plan.argv[1..], &plan.dir).map_err(|source| LaunchError::Spawn {
        program: program.to_string_lossy().into_owned(),
        source,
    })
}

/// Starts a program in its own process group with no stdio and reaps it from a
/// thread, so a long-running app does not collect zombies.
pub(crate) fn spawn_detached(
    program: &OsString,
    args: &[OsString],
    dir: &Path,
) -> std::io::Result<u32> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let id = child.id();
    std::thread::spawn(move || child.wait());
    Ok(id)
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
        assert_eq!(resumed.len(), "x-agy-".len() + 6 + 1 + 8);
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
        assert!(
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        );
    }

    #[test]
    fn threads_sharing_an_id_prefix_get_different_sessions() {
        let dir = Path::new("/p/app");
        assert_ne!(
            session_name(Agent::Codex, dir, &Mode::New),
            session_name(Agent::Codex, dir, &Mode::Continue)
        );
        let thread = |id: &str| session_name(Agent::Codex, dir, &Mode::Resume(id.into()));
        assert_ne!(
            thread("019a2b3c-0000-7000-8000-000000000001"),
            thread("019a2b3c-0000-7000-8000-000000000002")
        );
        assert_ne!(thread("a.b"), thread("a-b"));
    }

    #[test]
    fn placeholders_must_be_whole_arguments() {
        let dir = Path::new("/p/x");
        let argv = terminal_argv(
            &["t".into(), "{dir}".into(), "{class}".into()],
            dir,
            "T",
            APP_ID,
        )
        .unwrap();
        assert_eq!(argv, ["t", "/p/x", APP_ID]);
        assert!(matches!(
            terminal_argv(&["t".into(), "--cwd={dir}".into()], dir, "T", APP_ID),
            Err(LaunchError::EmbeddedPlaceholder(_))
        ));
        assert!(matches!(
            terminal_argv(&[], dir, "T", APP_ID),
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
