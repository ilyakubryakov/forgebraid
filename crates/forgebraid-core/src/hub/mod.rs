pub mod activity;
pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod homes;
pub mod instructions;
pub mod launch;
pub mod live;
pub mod memory;
mod read;
mod time;

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::agents::Agent;
use crate::lossy;
pub use homes::AgentHomes;
use live::{Pane, ProcTable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Attribution {
    Exact,
    Subdir,
    SlugOnly,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Live {
    pub pid: u32,
    pub status: Option<String>,
    pub tmux: Option<String>,
    pub attached: Option<bool>,
    #[serde(skip)]
    pub start_time: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub agent: Agent,
    pub id: String,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub started: Option<String>,
    pub updated: Option<String>,
    #[serde(serialize_with = "lossy::option")]
    pub cwd: Option<PathBuf>,
    pub attribution: Attribution,
    pub interactive: bool,
    pub branch: Option<String>,
    #[serde(serialize_with = "lossy::option")]
    pub file: Option<PathBuf>,
    pub parent: Option<String>,
    pub subagents: Vec<String>,
    pub live: Option<Live>,
    pub live_unverified: bool,
}

impl Session {
    fn new(agent: Agent, id: String, attribution: Attribution) -> Self {
        Self {
            agent,
            id,
            title: None,
            first_prompt: None,
            started: None,
            updated: None,
            cwd: None,
            attribution,
            interactive: true,
            branch: None,
            file: None,
            parent: None,
            subagents: Vec::new(),
            live: None,
            live_unverified: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveProcess {
    pub agent: Agent,
    pub pid: u32,
    #[serde(serialize_with = "lossy::option")]
    pub cwd: Option<PathBuf>,
    pub session_id: Option<String>,
    pub status: Option<String>,
    pub tmux: Option<String>,
    pub attached: Option<bool>,
    #[serde(skip)]
    pub start_time: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionOptions {
    pub agents: Vec<Agent>,
    pub include_non_interactive: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionReport {
    #[serde(serialize_with = "lossy::path")]
    pub project: PathBuf,
    pub sessions: Vec<Session>,
    pub live: Vec<LiveProcess>,
    #[serde(serialize_with = "lossy::paths")]
    pub ambiguous_with: Vec<PathBuf>,
    pub hidden_non_interactive: usize,
}

impl SessionReport {
    pub fn retain_running(&mut self, procs: &ProcTable) {
        self.live
            .retain(|process| procs.still_running(process.pid, process.start_time));
        for session in &mut self.sessions {
            if session
                .live
                .as_ref()
                .is_some_and(|live| !procs.still_running(live.pid, live.start_time))
            {
                session.live = None;
            }
        }
    }

    pub fn annotate_panes(&mut self, panes: &[Pane], procs: &ProcTable) {
        let attached = |pid: u32| {
            let parent = procs.agents.get(&pid).map(|process| process.ppid);
            panes
                .iter()
                .find(|pane| pane.pid == pid || Some(pane.pid) == parent)
                .map(|pane| pane.attached)
        };
        for process in &mut self.live {
            process.attached = attached(process.pid);
        }
        for session in &mut self.sessions {
            if let Some(live) = &mut session.live {
                live.attached = attached(live.pid);
            }
        }
    }
}

pub fn sessions(
    homes: &AgentHomes,
    project: &Path,
    procs: &ProcTable,
    options: &SessionOptions,
) -> SessionReport {
    let wanted = |agent: Agent| options.agents.is_empty() || options.agents.contains(&agent);
    let mut report = SessionReport {
        project: project.to_owned(),
        sessions: Vec::new(),
        live: Vec::new(),
        ambiguous_with: Vec::new(),
        hidden_non_interactive: 0,
    };
    let mut registry = Vec::new();
    if wanted(Agent::ClaudeCode) {
        let found = claude::sessions(homes, project);
        report.sessions.extend(found.sessions);
        report.ambiguous_with = found.ambiguous_with;
        registry = claude::live_registry(homes, procs);
        for session in &mut report.sessions {
            if let Some(entry) = registry.iter().find(|entry| entry.session_id == session.id) {
                if entry.verified {
                    session.live = Some(entry.live());
                } else {
                    session.live_unverified = true;
                }
            }
        }
    }
    if wanted(Agent::Codex) {
        report
            .sessions
            .extend(codex::sessions(homes, project, procs));
    }
    if wanted(Agent::Antigravity) {
        report
            .sessions
            .extend(antigravity::sessions(homes, project, procs));
    }
    if !options.include_non_interactive {
        let before = report.sessions.len();
        report.sessions.retain(|session| session.interactive);
        report.hidden_non_interactive = before - report.sessions.len();
    }
    report.sessions.sort_by(cmp_session);
    report.live = live_processes(project, procs, &registry, &report.sessions, &wanted);
    report
}

fn cmp_session(a: &Session, b: &Session) -> std::cmp::Ordering {
    b.updated
        .cmp(&a.updated)
        .then_with(|| a.agent.cmp(&b.agent))
        .then_with(|| a.id.cmp(&b.id))
}

fn live_processes(
    project: &Path,
    procs: &ProcTable,
    registry: &[claude::RegistryEntry],
    sessions: &[Session],
    wanted: &dyn Fn(Agent) -> bool,
) -> Vec<LiveProcess> {
    procs
        .agents
        .values()
        .filter(|process| wanted(process.agent))
        .filter(|process| {
            process
                .cwd
                .as_deref()
                .is_some_and(|cwd| attribute(cwd, project).is_some())
        })
        .map(|process| {
            let entry = registry
                .iter()
                .find(|entry| entry.pid == process.pid && entry.verified);
            let session = sessions.iter().find(|session| {
                session.agent == process.agent
                    && session
                        .live
                        .as_ref()
                        .is_some_and(|live| live.pid == process.pid)
            });
            LiveProcess {
                agent: process.agent,
                pid: process.pid,
                cwd: process.cwd.clone(),
                session_id: entry
                    .map(|entry| entry.session_id.clone())
                    .or_else(|| session.map(|session| session.id.clone())),
                status: entry.and_then(|entry| entry.status.clone()),
                tmux: entry.and_then(|entry| entry.tmux.clone()),
                attached: None,
                start_time: Some(process.start_time),
            }
        })
        .collect()
}

fn attribute(cwd: &Path, project: &Path) -> Option<Attribution> {
    let (cwd, project) = (normalize(cwd)?, normalize(project)?);
    if cwd == project {
        Some(Attribution::Exact)
    } else if cwd.starts_with(&project) {
        Some(Attribution::Subdir)
    } else {
        None
    }
}

fn normalize(path: &Path) -> Option<PathBuf> {
    if !path.has_root() {
        return None;
    }
    path.ancestors().find_map(|existing| {
        let real = crate::platform::canonicalize(existing).ok()?;
        let rest = path.strip_prefix(existing).ok()?;
        lexical(&real.join(rest))
    })
}

fn lexical(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normal.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            Component::Normal(part) => normal.push(part),
        }
    }
    path.has_root().then_some(normal)
}

fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = bytes
                .get(index + 1..index + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    // `file:///C:/x` holds the Windows path `C:/x`; a host share (`file:////host/x`)
    // would be opened over the network, so it is not followed.
    if cfg!(windows) {
        if decoded.get(2) == Some(&b':') && decoded[1].is_ascii_alphabetic() {
            decoded.remove(0);
        } else if matches!(decoded.get(1), Some(b'/' | b'\\')) {
            return None;
        }
    }
    let path = PathBuf::from(crate::platform::os_string_from_vec(decoded));
    Some(match path.to_str() {
        Some(text) if text.len() > 1 => {
            let trimmed = text.trim_end_matches('/');
            if cfg!(windows) && trimmed.len() == 2 && trimmed.ends_with(':') {
                PathBuf::from(format!("{trimmed}/"))
            } else {
                PathBuf::from(trimmed)
            }
        }
        _ => path,
    })
}

pub fn os_strings<S: serde::Serializer>(
    values: &[std::ffi::OsString],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(values.iter().map(|value| value.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            file_uri_path("file:///home/u/My%20Project/").unwrap(),
            PathBuf::from("/home/u/My Project")
        );
        assert_eq!(
            file_uri_path("file:///home/u/%D0%BF%D1%80").unwrap(),
            PathBuf::from("/home/u/пр")
        );
        assert!(file_uri_path("https://example.com/x").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_file_uris_name_drives_and_never_hosts() {
        assert_eq!(
            file_uri_path("file:///C:/Users/a%20b/").unwrap(),
            PathBuf::from("C:/Users/a b")
        );
        assert_eq!(file_uri_path("file:///C:/").unwrap(), PathBuf::from("C:/"));
        assert!(file_uri_path("file:////host/share/x").is_none());
    }

    #[test]
    fn attribution_by_path_components() {
        let project = Path::new("/p/app");
        assert_eq!(attribute(project, project), Some(Attribution::Exact));
        assert_eq!(
            attribute(Path::new("/p/app/sub"), project),
            Some(Attribution::Subdir)
        );
        assert_eq!(attribute(Path::new("/p/app2"), project), None);
        assert_eq!(attribute(Path::new("/p/app/../other"), project), None);
        assert_eq!(
            attribute(Path::new("/p/./app/sub/.."), project),
            Some(Attribution::Exact)
        );
        assert_eq!(attribute(Path::new("p/app"), project), None);
        let escaped = file_uri_path("file:///p/app/../other").unwrap();
        assert_eq!(attribute(&escaped, project), None);
    }

    // Windows resolves `..` in a path before following links, as `lexical` does.
    #[cfg(unix)]
    #[test]
    fn existing_paths_resolve_dot_dot_after_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let project = root.join("p/app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(root.join("other/sub")).unwrap();
        std::fs::create_dir_all(root.join("other/app")).unwrap();
        crate::platform::symlink(root.join("other/sub"), root.join("p/link")).unwrap();
        assert_eq!(attribute(&root.join("p/link/../app"), &project), None);
        assert_eq!(
            attribute(&root.join("p/link/../app"), &root.join("other/app")),
            Some(Attribution::Exact)
        );
        assert_eq!(
            attribute(&root.join("p/link/../gone"), &root.join("other")),
            Some(Attribution::Subdir)
        );
        assert_eq!(
            attribute(&root.join("p/gone/../app/x"), &project),
            Some(Attribution::Subdir)
        );
    }
}
