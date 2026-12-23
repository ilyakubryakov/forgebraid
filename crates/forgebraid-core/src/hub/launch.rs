use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::agents::Agent;
use crate::lossy;

pub const APP_ID: &str = "forgebraid-agent";
const NAME_LIMIT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Mode {
    New,
    Fresh,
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
    #[error(
        "kitty is required to open terminals on macOS and was not found: install kitty.app, or set `terminal` in the settings to another terminal's command"
    )]
    KittyMissing,
    #[error(
        "Windows Terminal (wt.exe) is required to open terminals and was not found: install Windows Terminal, or set `terminal` in the settings to another terminal's command"
    )]
    WindowsTerminalMissing,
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
        (_, Mode::New | Mode::Fresh) => vec![],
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
    let mut suffix = format!(
        "-{}-{}",
        command_name(agent),
        short_hash(crate::platform::os_str_bytes(dir.as_os_str()), 3)
    );
    match mode {
        Mode::Resume(id) => {
            suffix.push('-');
            suffix.push_str(&short_hash(id.as_bytes(), 4));
        }
        Mode::Continue => suffix.push_str("-continue"),
        Mode::New => {}
        Mode::Fresh => {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            suffix.push_str(&format!("-{:x}", time.as_nanos()));
        }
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
    shell.is_absolute()
        && !crate::platform::os_str_bytes(shell.as_os_str()).ends_with(b";")
        && std::fs::metadata(shell).is_ok_and(|metadata| crate::platform::is_executable(&metadata))
}

fn posix_shell(shell: &Path) -> bool {
    shell
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh"))
}

pub const TERMINAL_PLACEHOLDERS: &[&str] = &["{dir}", "{title}", "{class}"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Os {
    Unix,
    Mac,
    Windows,
}

impl Os {
    pub(crate) const CURRENT: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Unix
    };
}

/// The terminal used when `terminal` is not set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DefaultTerminal {
    Kitty,
    /// kitty started through `open`, which hands the arguments after `--args` to kitty;
    /// `--class` has no effect there.
    KittyApp(PathBuf),
    WindowsTerminal,
}

impl DefaultTerminal {
    pub(crate) fn locate() -> Result<Self, LaunchError> {
        match Os::CURRENT {
            Os::Unix => Ok(Self::Kitty),
            Os::Mac => kitty_app()
                .map(Self::KittyApp)
                .ok_or(LaunchError::KittyMissing),
            Os::Windows => windows_terminal_installed()
                .then_some(Self::WindowsTerminal)
                .ok_or(LaunchError::WindowsTerminalMissing),
        }
    }

    fn argv(&self, dir: &Path, title: &str, class: &str) -> Vec<OsString> {
        let mut argv: Vec<OsString> = match self {
            Self::Kitty => vec!["kitty".into(), "--class".into(), class.into()],
            Self::KittyApp(app) => vec![
                "/usr/bin/open".into(),
                "-n".into(),
                "-a".into(),
                app.into(),
                "--args".into(),
            ],
            Self::WindowsTerminal => {
                return vec![
                    "wt.exe".into(),
                    "-w".into(),
                    "new".into(),
                    "new-tab".into(),
                    "-d".into(),
                    dir.into(),
                    "--title".into(),
                    title.into(),
                ];
            }
        };
        argv.extend(["-d".into(), dir.into(), "-T".into(), title.into()]);
        argv
    }
}

/// The kitty application bundle: the one the `kitty` command on `PATH` belongs to, or
/// one in the usual application folders.
fn kitty_app() -> Option<PathBuf> {
    crate::detect::which("kitty")
        .and_then(|program| crate::platform::canonicalize(program).ok())
        .and_then(|program| {
            program
                .ancestors()
                .find(|folder| {
                    folder
                        .extension()
                        .is_some_and(|extension| extension == "app")
                })
                .map(Path::to_owned)
        })
        .or_else(|| crate::detect::app_bundle("kitty.app", &crate::detect::application_folders()))
}

fn windows_terminal_installed() -> bool {
    crate::detect::alias_in("wt", std::env::var_os("PATH").as_deref()).is_some()
}

/// What a plan depends on besides its arguments, so the plan for every system can be
/// built and tested on any of them.
#[derive(Clone, Copy)]
pub(crate) struct Host {
    pub os: Os,
    pub default_terminal: fn() -> Result<DefaultTerminal, LaunchError>,
    pub which: fn(&str) -> Option<PathBuf>,
}

impl Host {
    pub(crate) fn current() -> Self {
        Self {
            os: Os::CURRENT,
            default_terminal: DefaultTerminal::locate,
            which: crate::detect::which,
        }
    }

    /// The configured terminal template, or the default terminal of this system.
    pub(crate) fn terminal(
        &self,
        terminal: Option<&[String]>,
        dir: &Path,
        title: &str,
        class: &str,
    ) -> Result<Vec<OsString>, LaunchError> {
        match terminal {
            Some(terminal) => terminal_argv(terminal, dir, title, class),
            None => Ok((self.default_terminal)()?.argv(dir, title, class)),
        }
    }

    /// Makes a command line ready for this system. On Windows, bare program names, both
    /// the program and the command a terminal runs from `command_start`, are resolved
    /// with `PATHEXT`: agents and editors are often `.cmd` shims, which `CreateProcess`
    /// does not find by name. Windows Terminal reads `;` in any argument as a command
    /// separator, so it is escaped there.
    pub(crate) fn finish(&self, mut argv: Vec<OsString>, command_start: usize) -> Vec<OsString> {
        if self.os != Os::Windows {
            return argv;
        }
        for index in [0, command_start] {
            if let Some(resolved) = argv
                .get(index)
                .filter(is_bare_program)
                .and_then(|program| program.to_str())
                .and_then(self.which)
            {
                argv[index] = resolved.into();
            }
        }
        if argv.first().is_some_and(is_windows_terminal) {
            for argument in &mut argv[1..] {
                *argument = escape_semicolons(argument);
            }
        }
        argv
    }
}

fn is_bare_program(program: &&OsString) -> bool {
    let bytes = program.as_encoded_bytes();
    !bytes.is_empty() && !bytes.iter().any(|byte| matches!(byte, b'/' | b'\\' | b':'))
}

fn is_windows_terminal(program: &OsString) -> bool {
    let bytes = program.as_encoded_bytes();
    let name = bytes
        .rsplit(|byte| matches!(byte, b'/' | b'\\'))
        .next()
        .unwrap_or_default();
    name.eq_ignore_ascii_case(b"wt") || name.eq_ignore_ascii_case(b"wt.exe")
}

fn escape_semicolons(argument: &OsString) -> OsString {
    let bytes = argument.as_encoded_bytes();
    if !bytes.contains(&b';') {
        return argument.clone();
    }
    let mut escaped = Vec::with_capacity(bytes.len() + 4);
    for &byte in bytes {
        if byte == b';' {
            escaped.push(b'\\');
        }
        escaped.push(byte);
    }
    // SAFETY: the bytes come from an `OsStr` and only ASCII bytes were inserted, next to
    // an ASCII byte, which keeps the encoding valid.
    unsafe { OsString::from_encoded_bytes_unchecked(escaped) }
}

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

/// Plans an agent terminal. On Linux and macOS the agent runs in a tmux session, through
/// the user's shell when one is given. Windows has no tmux: the agent runs directly in a
/// new terminal window, and the socket and shell options do not apply.
pub fn plan(
    agent: Agent,
    dir: &Path,
    mode: Mode,
    options: &LaunchOptions,
) -> Result<LaunchPlan, LaunchError> {
    plan_on(&Host::current(), agent, dir, mode, options)
}

pub(crate) fn plan_on(
    host: &Host,
    agent: Agent,
    dir: &Path,
    mode: Mode,
    options: &LaunchOptions,
) -> Result<LaunchPlan, LaunchError> {
    if !dir.is_dir() {
        return Err(LaunchError::NotADirectory(dir.to_owned()));
    }
    let tmux = host.os != Os::Windows;
    if tmux
        && let Some(shell) = &options.shell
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
    let mut argv = host.terminal(options.terminal.as_deref(), dir, &title, APP_ID)?;
    let command_start = argv.len();
    if tmux {
        argv.push("tmux".into());
        if let Some(socket) = &options.tmux_socket {
            argv.push("-L".into());
            argv.push(socket.into());
        }
        argv.push("new-session".into());
        if mode != Mode::Fresh {
            argv.push("-A".into());
        }
        argv.extend(["-s".into(), session_name.clone().into()]);
        if let Some(shell) = options.shell.as_ref().filter(|shell| posix_shell(shell)) {
            argv.extend([shell.into(), "-ic".into(), "\"$@\"".into(), "fbraid".into()]);
        }
    }
    argv.extend(agent_argv.iter().cloned());
    let argv = host.finish(argv, command_start);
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

pub fn open_terminal(
    dir: &Path,
    terminal: Option<&[String]>,
    title: &str,
    command: Vec<OsString>,
) -> Result<u32, LaunchError> {
    if command.is_empty() {
        return Err(LaunchError::EmptyTerminal);
    }
    let host = Host::current();
    let mut argv = host.terminal(terminal, dir, title, APP_ID)?;
    let start = argv.len();
    argv.extend(command);
    let argv = host.finish(argv, start);
    let program = argv.first().ok_or(LaunchError::EmptyTerminal)?;
    spawn_detached(program, &argv[1..], dir).map_err(|source| LaunchError::Spawn {
        program: program.to_string_lossy().into_owned(),
        source,
    })
}

pub fn spawn(plan: &LaunchPlan) -> Result<u32, LaunchError> {
    let program = plan.argv.first().ok_or(LaunchError::EmptyTerminal)?;
    spawn_detached(program, &plan.argv[1..], &plan.dir).map_err(|source| LaunchError::Spawn {
        program: program.to_string_lossy().into_owned(),
        source,
    })
}

pub(crate) use crate::platform::spawn_detached;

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

    fn host(os: Os, default_terminal: fn() -> Result<DefaultTerminal, LaunchError>) -> Host {
        Host {
            os,
            default_terminal,
            which: |program| (program == "codex").then(|| PathBuf::from(r"C:\npm\codex.cmd")),
        }
    }

    fn strings(argv: &[OsString]) -> Vec<String> {
        argv.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn options(shell: Option<PathBuf>, terminal: Option<Vec<String>>) -> LaunchOptions {
        LaunchOptions {
            tmux_socket: Some("agents".into()),
            shell,
            terminal,
        }
    }

    #[test]
    fn explicit_new_session_never_attaches_to_an_existing_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let host = host(Os::Unix, || panic!("custom terminal"));
        let plan = plan_on(
            &host,
            Agent::Codex,
            temp.path(),
            Mode::Fresh,
            &options(None, Some(vec!["terminal".into()])),
        )
        .unwrap();
        assert!(!strings(&plan.argv).contains(&"-A".to_owned()));
        assert_ne!(
            plan.session_name,
            session_name(Agent::Codex, temp.path(), &Mode::New)
        );
    }

    #[test]
    fn default_terminal_argv_per_system() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path().to_string_lossy().into_owned();
        let mode = || Mode::Resume("abc-1".into());
        let session = session_name(Agent::Codex, project.path(), &mode());
        let title = format!(
            "{} - Codex",
            project.path().file_name().unwrap().to_string_lossy()
        );
        let tmux = ["tmux", "-L", "agents", "new-session", "-A", "-s", &session];
        let agent = ["codex", "resume", "abc-1"];

        let linux = plan_on(
            &host(Os::Unix, || Ok(DefaultTerminal::Kitty)),
            Agent::Codex,
            project.path(),
            mode(),
            &options(None, None),
        )
        .unwrap();
        let mut expected = vec!["kitty", "--class", APP_ID, "-d", &dir, "-T", &title];
        expected.extend(tmux);
        expected.extend(agent);
        assert_eq!(strings(&linux.argv), expected);

        let macos = plan_on(
            &host(Os::Mac, || {
                Ok(DefaultTerminal::KittyApp("/Applications/kitty.app".into()))
            }),
            Agent::Codex,
            project.path(),
            mode(),
            &options(None, None),
        )
        .unwrap();
        let mut expected = vec![
            "/usr/bin/open",
            "-n",
            "-a",
            "/Applications/kitty.app",
            "--args",
            "-d",
            &dir,
            "-T",
            &title,
        ];
        expected.extend(tmux);
        expected.extend(agent);
        assert_eq!(strings(&macos.argv), expected);

        let windows = plan_on(
            &host(Os::Windows, || Ok(DefaultTerminal::WindowsTerminal)),
            Agent::Codex,
            project.path(),
            mode(),
            &options(Some("/bin/zsh".into()), None),
        )
        .unwrap();
        let dir_for_wt = dir.replace(';', r"\;");
        let title_for_wt = title.replace(';', r"\;");
        assert_eq!(
            strings(&windows.argv),
            [
                "wt.exe",
                "-w",
                "new",
                "new-tab",
                "-d",
                &dir_for_wt,
                "--title",
                &title_for_wt,
                r"C:\npm\codex.cmd",
                "resume",
                "abc-1"
            ]
        );
        assert_eq!(strings(&windows.agent_argv), agent);
    }

    #[test]
    fn a_missing_default_terminal_is_a_clear_error() {
        let project = tempfile::tempdir().unwrap();
        for (os, missing) in [
            (Os::Mac, (|| Err(LaunchError::KittyMissing)) as fn() -> _),
            (Os::Windows, || Err(LaunchError::WindowsTerminalMissing)),
        ] {
            let error = plan_on(
                &host(os, missing),
                Agent::ClaudeCode,
                project.path(),
                Mode::New,
                &options(None, None),
            )
            .unwrap_err();
            assert!(error.to_string().contains("`terminal`"), "{error}");
        }
        let custom = plan_on(
            &host(Os::Mac, || Err(LaunchError::KittyMissing)),
            Agent::ClaudeCode,
            project.path(),
            Mode::New,
            &options(None, Some(vec!["my-term".into(), "{dir}".into()])),
        )
        .unwrap();
        assert_eq!(custom.argv[0], "my-term");
    }

    #[test]
    fn windows_terminal_semicolons_are_escaped() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("a;b");
        std::fs::create_dir(&project).unwrap();
        let plan = plan_on(
            &host(Os::Windows, || Ok(DefaultTerminal::WindowsTerminal)),
            Agent::ClaudeCode,
            &project,
            Mode::Continue,
            &options(None, None),
        )
        .unwrap();
        let argv = strings(&plan.argv);
        let dir = project.to_string_lossy().replace(';', r"\;");
        assert_eq!(argv[5], dir);
        assert!(argv[5].ends_with(r"a\;b"), "{}", argv[5]);
        assert_eq!(argv[7], r"a\;b - Claude Code");
        assert!(
            argv.iter().all(|arg| !arg.replace(r"\;", "").contains(';')),
            "{argv:?}"
        );
        assert_eq!(argv[8..], ["claude", "--continue"]);

        let custom = plan_on(
            &host(Os::Windows, || Err(LaunchError::WindowsTerminalMissing)),
            Agent::ClaudeCode,
            &project,
            Mode::New,
            &options(
                None,
                Some(vec![r"C:\Tools\WT.EXE".into(), "-d".into(), "{dir}".into()]),
            ),
        )
        .unwrap();
        assert!(strings(&custom.argv)[2].ends_with(r"a\;b"));
        let other = plan_on(
            &host(Os::Windows, || Err(LaunchError::WindowsTerminalMissing)),
            Agent::ClaudeCode,
            &project,
            Mode::New,
            &options(None, Some(vec!["wezterm".into(), "{dir}".into()])),
        )
        .unwrap();
        assert!(strings(&other.argv)[1].ends_with("a;b"));
        assert!(!strings(&other.argv).contains(&"tmux".to_owned()));
    }

    #[test]
    fn semicolon_escaping_keeps_other_text() {
        assert_eq!(escape_semicolons(&"a;;b".into()), r"a\;\;b");
        assert_eq!(escape_semicolons(&"plain".into()), "plain");
        assert!(is_windows_terminal(&r"C:\x\wt.exe".into()));
        assert!(is_windows_terminal(&"WT".into()));
        assert!(!is_windows_terminal(&"wta.exe".into()));
        assert!(is_bare_program(&&"claude".into()));
        assert!(!is_bare_program(&&r"C:\npm\claude.cmd".into()));
        assert!(!is_bare_program(&&"./claude".into()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_keeps_kitty_without_looking_for_it() {
        assert_eq!(DefaultTerminal::locate().unwrap(), DefaultTerminal::Kitty);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_uses_the_kitty_app_or_explains() {
        match DefaultTerminal::locate() {
            Ok(DefaultTerminal::KittyApp(app)) => assert!(app.is_dir(), "{}", app.display()),
            Ok(other) => panic!("{other:?}"),
            Err(error) => assert!(matches!(error, LaunchError::KittyMissing)),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_windows_terminal_or_explains() {
        match DefaultTerminal::locate() {
            Ok(terminal) => assert_eq!(terminal, DefaultTerminal::WindowsTerminal),
            Err(error) => assert!(matches!(error, LaunchError::WindowsTerminalMissing)),
        }
    }
}
