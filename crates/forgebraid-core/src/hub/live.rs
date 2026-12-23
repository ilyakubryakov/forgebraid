use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::read;
use crate::agents::Agent;

const CMDLINE_CAP: u64 = 64 * 1024;
const LOCKS_CAP: u64 = 4 * 1024 * 1024;
const STAT_CAP: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub start_time: u64,
    pub agent: Agent,
    pub cwd: Option<PathBuf>,
    /// The session named on the command line (`codex resume <id>`), when there is one.
    pub resumed: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLock {
    pub pid: u32,
    pub major: u64,
    pub minor: u64,
    pub inode: u64,
}

/// Where the table comes from: a procfs tree (Linux, and tests everywhere) or the
/// system's own process interface (macOS and Windows).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Source {
    #[default]
    Procfs,
    Native,
}

#[derive(Debug, Default)]
pub struct ProcTable {
    root: PathBuf,
    source: Source,
    unavailable: bool,
    skipped: bool,
    pub agents: BTreeMap<u32, Process>,
    pub locks: Vec<FileLock>,
}

impl ProcTable {
    /// Reads the process table. On macOS and Windows the default root
    /// ([`crate::platform::PROC_ROOT`]) means the system's process list.
    pub fn read(proc_root: &Path) -> Self {
        #[cfg(any(target_os = "macos", windows))]
        if proc_root == Path::new(crate::platform::PROC_ROOT) {
            return Self::read_native();
        }
        let mut table = ProcTable {
            root: proc_root.to_owned(),
            ..ProcTable::default()
        };
        match std::fs::read_dir(proc_root) {
            Ok(entries) => {
                for entry in entries.filter_map(Result::ok) {
                    let Some(pid) = entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    if let Some(process) = table.agent_process(pid) {
                        table.agents.insert(pid, process);
                    }
                }
            }
            Err(_) => table.unavailable = true,
        }
        if let Some(bytes) = table.proc_file(None, ProcFile::Locks, LOCKS_CAP) {
            table.locks = parse_locks(&String::from_utf8_lossy(&bytes));
        }
        table
    }

    #[cfg(any(target_os = "macos", windows))]
    fn read_native() -> Self {
        let mut table = ProcTable {
            source: Source::Native,
            ..ProcTable::default()
        };
        let Some((processes, skipped)) = crate::platform::user_processes() else {
            table.unavailable = true;
            return table;
        };
        table.skipped = skipped;
        for info in processes {
            let Some(agent) = agent_of(&info.cmdline) else {
                continue;
            };
            let Some((_, start_time)) = crate::platform::process_stat(info.pid) else {
                continue;
            };
            table.agents.insert(
                info.pid,
                Process {
                    pid: info.pid,
                    ppid: info.ppid,
                    start_time,
                    agent,
                    cwd: crate::platform::process_cwd(info.pid),
                    resumed: (agent == Agent::Codex)
                        .then(|| resumed_session(&info.cmdline))
                        .flatten(),
                },
            );
        }
        table
    }

    /// Whether the table comes from the system's process interface rather than procfs;
    /// start times are then in that system's units (see [`ProcTable::start_time`]).
    pub fn is_native(&self) -> bool {
        self.source == Source::Native
    }

    pub(super) fn incomplete_process_list(&self) -> bool {
        self.unavailable || self.skipped
    }

    /// Whether live sessions could be looked for at all. When they could not, a session
    /// without a live process may still be running.
    pub fn support(&self) -> crate::Support {
        if self.unavailable {
            crate::Support::Unsupported("live session detection is unavailable on this system")
        } else if self.skipped {
            crate::Support::Partial(
                "some of this user's processes could not be inspected, so a session they run \
                 may show as not live",
            )
        } else if self.is_native() {
            crate::Support::Partial(
                "this system does not show which process holds a lock file, so Codex and \
                 Antigravity sessions are live only when their command line names them",
            )
        } else {
            crate::Support::Full
        }
    }

    fn cmdline(&self, pid: u32) -> Option<Vec<u8>> {
        match self.source {
            Source::Procfs => self.proc_file(Some(pid), ProcFile::Cmdline, CMDLINE_CAP),
            #[cfg(any(target_os = "macos", windows))]
            Source::Native => crate::platform::process_cmdline(pid),
            #[cfg(not(any(target_os = "macos", windows)))]
            Source::Native => None,
        }
    }

    fn proc_file(&self, pid: Option<u32>, file: ProcFile, cap: u64) -> Option<Vec<u8>> {
        let dir = match pid {
            Some(pid) => self.root.join(pid.to_string()),
            None => self.root.clone(),
        };
        let name = match file {
            ProcFile::Cmdline => "cmdline",
            ProcFile::Stat => "stat",
            ProcFile::Locks => "locks",
        };
        read::capped_from(File::open(dir.join(name)).ok()?, cap).ok()
    }

    fn agent_process(&self, pid: u32) -> Option<Process> {
        let cmdline = self.cmdline(pid)?;
        let agent = agent_of(&cmdline)?;
        let (ppid, start_time) = self.stat(pid)?;
        Some(Process {
            pid,
            ppid,
            start_time,
            agent,
            cwd: std::fs::read_link(self.root.join(pid.to_string()).join("cwd")).ok(),
            resumed: None,
        })
    }

    /// The parent and the start time of a running process: clock ticks since boot from
    /// procfs, microseconds since the epoch on macOS, a FILETIME on Windows.
    pub fn stat(&self, pid: u32) -> Option<(u32, u64)> {
        match self.source {
            Source::Procfs => {
                let bytes = self.proc_file(Some(pid), ProcFile::Stat, STAT_CAP)?;
                parse_stat(&String::from_utf8_lossy(&bytes))
            }
            #[cfg(any(target_os = "macos", windows))]
            Source::Native => crate::platform::process_stat(pid),
            #[cfg(not(any(target_os = "macos", windows)))]
            Source::Native => None,
        }
    }

    pub fn start_time(&self, pid: u32) -> Option<u64> {
        self.stat(pid).map(|(_, start)| start)
    }

    pub fn lock_holder(&self, lock_file: &Path, agent: Agent) -> Option<u32> {
        let (dev, inode) = crate::platform::identity_following(lock_file)?;
        let (major, minor) = split_dev(dev);
        self.locks
            .iter()
            .filter(|lock| lock.inode == inode && lock.major == major && lock.minor == minor)
            .map(|lock| lock.pid)
            .find(|&pid| self.same_agent_still_running(pid, agent))
    }

    pub fn still_running(&self, pid: u32, start_time: Option<u64>) -> bool {
        let snapshot = self.agents.get(&pid);
        let Some(expected) = start_time.or(snapshot.map(|process| process.start_time)) else {
            return false;
        };
        if self.start_time(pid) != Some(expected) {
            return false;
        }
        snapshot.is_none_or(|process| {
            self.cmdline(pid).and_then(|cmdline| agent_of(&cmdline)) == Some(process.agent)
        })
    }

    /// The running `agent` process whose command line resumes session `id`, for systems
    /// where lock file holders cannot be seen.
    pub fn resuming(&self, agent: Agent, id: &str) -> Option<u32> {
        if !self.is_native() {
            return None;
        }
        self.agents
            .values()
            .filter(|process| process.agent == agent && process.resumed.as_deref() == Some(id))
            .map(|process| process.pid)
            .find(|&pid| self.same_agent_still_running(pid, agent))
    }

    fn same_agent_still_running(&self, pid: u32, agent: Agent) -> bool {
        self.agents.get(&pid).is_some_and(|process| {
            process.agent == agent && self.start_time(pid) == Some(process.start_time)
        })
    }
}

#[derive(Clone, Copy)]
enum ProcFile {
    Cmdline,
    Stat,
    Locks,
}

pub fn split_dev(dev: u64) -> (u64, u64) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major, minor)
}

pub fn agent_of(cmdline: &[u8]) -> Option<Agent> {
    let mut args = cmdline.split(|&byte| byte == 0);
    let first = basename(args.next()?);
    let name = if program_is(first, b"node") || program_is(first, b"bun") {
        basename(args.next()?)
    } else {
        first
    };
    let name = name
        .strip_prefix(b".")
        .and_then(|rest| rest.strip_suffix(b"-wrapped"))
        .unwrap_or(name);
    if program_is(name, b"claude") {
        Some(Agent::ClaudeCode)
    } else if program_is(name, b"codex") || program_is(name, b"codex.js") {
        Some(Agent::Codex)
    } else if program_is(name, b"agy") {
        Some(Agent::Antigravity)
    } else {
        None
    }
}

/// The program name without its folder and, on Windows, without `.exe` and in lower
/// case, as file names there are case-insensitive.
fn basename(arg: &[u8]) -> &[u8] {
    let name = arg
        .rsplit(|&byte| byte == b'/' || (cfg!(windows) && byte == b'\\'))
        .next()
        .unwrap_or(arg);
    if cfg!(windows) {
        let length = name.len();
        if length > 4 && name[length - 4..].eq_ignore_ascii_case(b".exe") {
            return &name[..length - 4];
        }
    }
    name
}

fn program_is(name: &[u8], wanted: &[u8]) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(wanted)
    } else {
        name == wanted
    }
}

/// The session id after a `resume` argument (`codex resume <id>`,
/// `codex exec resume <id>`); flags such as `--last` name none.
pub fn resumed_session(cmdline: &[u8]) -> Option<String> {
    let mut args = cmdline.split(|&byte| byte == 0).skip(1);
    args.by_ref().find(|arg| *arg == b"resume")?;
    let id = args.next()?;
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        && id[0] != b'-';
    valid.then(|| String::from_utf8_lossy(id).into_owned())
}

/// Seconds since the epoch from `ps -o lstart` output in the C locale and UTC, as
/// Claude Code records `procStart` on macOS: `Sat Nov 28 10:06:12 2026`.
pub fn lstart_seconds(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [_, month, day, time, year] = fields.as_slice() else {
        return None;
    };
    let month = MONTHS.iter().position(|name| name == month)? as i64 + 1;
    let day: i64 = day.parse().ok().filter(|day| (1..=31).contains(day))?;
    let year: i64 = year.parse().ok().filter(|year| *year >= 1970)?;
    let mut clock = time.split(':').map(|part| part.parse::<i64>().ok());
    let (hours, minutes, seconds) = (clock.next()??, clock.next()??, clock.next()??);
    if clock.next().is_some() || hours > 23 || minutes > 59 || seconds > 60 {
        return None;
    }
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + day_of_year;
    let days = era * 146_097 + of_cycle - 719_468;
    u64::try_from(days * 86_400 + hours * 3600 + minutes * 60 + seconds).ok()
}

pub fn parse_stat(text: &str) -> Option<(u32, u64)> {
    let after = &text[text.rfind(')')? + 1..];
    let fields: Vec<&str> = after.split_whitespace().collect();
    let ppid = fields.get(1)?.parse().ok()?;
    let start_time = fields.get(19)?.parse().ok()?;
    Some((ppid, start_time))
}

pub fn parse_locks(text: &str) -> Vec<FileLock> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(1) != Some(&"FLOCK") || fields.get(3) != Some(&"WRITE") {
                return None;
            }
            let pid = fields.get(4)?.parse().ok()?;
            let mut device = fields.get(5)?.split(':');
            let major = u64::from_str_radix(device.next()?, 16).ok()?;
            let minor = u64::from_str_radix(device.next()?, 16).ok()?;
            let inode = device.next()?.parse().ok()?;
            Some(FileLock {
                pid,
                major,
                minor,
                inode,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pane {
    pub session: String,
    pub attached: bool,
    pub window: String,
    pub pane: String,
    pub pid: u32,
    pub command: String,
}

pub fn parse_panes(text: &str) -> Vec<Pane> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.rsplitn(6, '|');
            let command = fields.next()?.to_owned();
            let pid = fields.next()?.parse().ok()?;
            let pane = fields.next()?.to_owned();
            let window = fields.next()?.to_owned();
            let attached = fields.next()?.parse::<u32>().ok()? > 0;
            let session = fields.next()?.to_owned();
            Some(Pane {
                session,
                attached,
                window,
                pane,
                pid,
                command,
            })
        })
        .collect()
}

pub fn tmux_panes(socket: Option<&str>) -> Vec<Pane> {
    let mut command = crate::platform::command("tmux");
    if let Some(socket) = socket {
        command.arg("-L").arg(socket);
    }
    command.args([
        "list-panes",
        "-a",
        "-F",
        "#{session_name}|#{session_attached}|#{window_id}|#{pane_id}|#{pane_pid}|#{pane_current_command}",
    ]);
    match command.output() {
        Ok(output) if output.status.success() => {
            parse_panes(&String::from_utf8_lossy(&output.stdout))
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_process_table_is_reported_as_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = ProcTable::read(&dir.path().join("proc"));
        assert!(missing.agents.is_empty());
        assert!(matches!(missing.support(), crate::Support::Unsupported(_)));
        assert_eq!(ProcTable::read(dir.path()).support(), crate::Support::Full);
    }

    #[test]
    fn recognises_agents_by_argv0() {
        assert_eq!(
            agent_of(b"/usr/bin/claude\0--resume\0x"),
            Some(Agent::ClaudeCode)
        );
        assert_eq!(
            agent_of(b"/nix/store/abc/bin/.claude-wrapped\0"),
            Some(Agent::ClaudeCode)
        );
        assert_eq!(
            agent_of(b"node\0/opt/codex/bin/codex.js\0"),
            Some(Agent::Codex)
        );
        assert_eq!(agent_of(b"agy\0"), Some(Agent::Antigravity));
        assert_eq!(agent_of(b"codex-code-mode-host\0"), None);
        assert_eq!(agent_of(b"socat\0claude\0"), None);
        assert_eq!(agent_of(b"/opt/Codex Desktop/codex-app\0"), None);
        if cfg!(windows) {
            assert_eq!(
                agent_of(b"C:\\Users\\a\\.local\\bin\\Claude.EXE\0"),
                Some(Agent::ClaudeCode)
            );
            assert_eq!(
                agent_of(b"C:\\Program Files\\nodejs\\node.exe\0C:\\npm\\codex.js\0"),
                Some(Agent::Codex)
            );
        }
    }

    #[test]
    fn resumed_sessions_come_from_the_command_line() {
        assert_eq!(
            resumed_session(b"codex\0resume\0a0199-b_c\0").as_deref(),
            Some("a0199-b_c")
        );
        assert_eq!(
            resumed_session(b"node\0/x/codex.js\0exec\0resume\0id1\0").as_deref(),
            Some("id1")
        );
        assert_eq!(resumed_session(b"codex\0resume\0--last\0"), None);
        assert_eq!(resumed_session(b"codex\0resume\0"), None);
        assert_eq!(resumed_session(b"resume\0x\0"), None);
        assert_eq!(resumed_session(b"codex\0resume\0a b\0"), None);
    }

    #[test]
    fn lstart_is_read_as_utc_seconds() {
        assert_eq!(lstart_seconds("Thu Jan  1 00:00:00 1970"), Some(0));
        assert_eq!(
            lstart_seconds("Sat Nov 28 10:06:12 2026"),
            Some(1_795_860_372)
        );
        assert_eq!(
            lstart_seconds("Thu Feb 29 23:59:59 2024"),
            Some(1_709_251_199)
        );
        assert_eq!(lstart_seconds("3219"), None);
        assert_eq!(lstart_seconds("Sat Foo 28 10:06:12 2026"), None);
        assert_eq!(lstart_seconds("Sat Nov 28 25:06:12 2026"), None);
    }

    #[test]
    fn stat_fields_after_command_name() {
        let stat = "42 (we ird) name) S 7 42 42 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 98765 0 0";
        assert_eq!(parse_stat(stat), Some((7, 98765)));
    }

    #[test]
    fn locks_and_panes() {
        let locks = parse_locks(
            "1: FLOCK  ADVISORY  WRITE 12 00:2b:777 0 EOF\n2: -> FLOCK ADVISORY WRITE 13 00:2b:777 0 EOF\n3: POSIX ADVISORY WRITE 14 fd:01:9 0 EOF\n",
        );
        assert_eq!(
            locks,
            [FileLock {
                pid: 12,
                major: 0,
                minor: 0x2b,
                inode: 777
            }]
        );
        let panes = parse_panes("my|proj|1|@3|%5|4242|claude\nbad line\n");
        assert_eq!(panes.len(), 1);
        assert_eq!(panes[0].session, "my|proj");
        assert!(panes[0].attached);
        assert_eq!(panes[0].pid, 4242);
    }
}
