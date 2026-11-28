use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLock {
    pub pid: u32,
    pub major: u64,
    pub minor: u64,
    pub inode: u64,
}

#[derive(Debug, Default)]
pub struct ProcTable {
    root: PathBuf,
    unavailable: bool,
    pub agents: BTreeMap<u32, Process>,
    pub locks: Vec<FileLock>,
}

impl ProcTable {
    pub fn read(proc_root: &Path) -> Self {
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

    /// Whether live sessions could be looked for at all. When they could not, a session
    /// without a live process may still be running.
    pub fn support(&self) -> crate::Support {
        if self.unavailable {
            crate::Support::Unsupported("live session detection is unavailable on this system")
        } else {
            crate::Support::Full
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
        let cmdline = self.proc_file(Some(pid), ProcFile::Cmdline, CMDLINE_CAP)?;
        let agent = agent_of(&cmdline)?;
        let (ppid, start_time) = self.stat(pid)?;
        Some(Process {
            pid,
            ppid,
            start_time,
            agent,
            cwd: std::fs::read_link(self.root.join(pid.to_string()).join("cwd")).ok(),
        })
    }

    pub fn stat(&self, pid: u32) -> Option<(u32, u64)> {
        let bytes = self.proc_file(Some(pid), ProcFile::Stat, STAT_CAP)?;
        parse_stat(&String::from_utf8_lossy(&bytes))
    }

    pub fn start_time(&self, pid: u32) -> Option<u64> {
        self.stat(pid).map(|(_, start)| start)
    }

    pub fn lock_holder(&self, lock_file: &Path, agent: Agent) -> Option<u32> {
        let (dev, inode) = crate::platform::identity_of(&std::fs::metadata(lock_file).ok()?);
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
            self.proc_file(Some(pid), ProcFile::Cmdline, CMDLINE_CAP)
                .and_then(|cmdline| agent_of(&cmdline))
                == Some(process.agent)
        })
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
    let name = if matches!(first, b"node" | b"bun") {
        basename(args.next()?)
    } else {
        first
    };
    let name = name
        .strip_prefix(b".")
        .and_then(|rest| rest.strip_suffix(b"-wrapped"))
        .unwrap_or(name);
    match name {
        b"claude" => Some(Agent::ClaudeCode),
        b"codex" | b"codex.js" => Some(Agent::Codex),
        b"agy" => Some(Agent::Antigravity),
        _ => None,
    }
}

fn basename(arg: &[u8]) -> &[u8] {
    arg.rsplit(|&byte| byte == b'/').next().unwrap_or(arg)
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
    let mut command = Command::new("tmux");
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
