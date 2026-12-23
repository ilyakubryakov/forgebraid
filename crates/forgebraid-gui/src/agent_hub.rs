use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::instructions::{self, InstructionReport};
use forgebraid_core::hub::launch::{self, LaunchOptions, LaunchPlan, Mode};
use forgebraid_core::hub::live::{self, ProcTable};
use forgebraid_core::hub::memory::{self, MemoryReport};
use forgebraid_core::hub::{self, AgentHomes, SessionOptions, SessionReport, claude};
use forgebraid_core::{Config, Support};

use crate::project_actions::{self, OpenAction, OpenError, display_error};

#[derive(Debug, Clone)]
pub enum OpenRequest {
    Launch(Arc<LaunchPlan>),
    Start(Option<Agent>),
    Attach {
        pid: u32,
        started: u64,
        agent: Agent,
    },
    Recent {
        agent: Agent,
        id: String,
        cwd: Option<PathBuf>,
        uncertain: bool,
    },
    EditFile(PathBuf),
}

pub const LIVE_DETECTION_UNAVAILABLE: &str =
    "Live session detection is not available on this system";
pub const SESSION_MAY_BE_RUNNING: &str =
    "This session might already be running in another terminal.";

pub struct OpenConfirmation {
    pub id: u64,
    pub request: OpenRequest,
    pub shown: Instant,
    pub work: bool,
    pub unknown_live_status: bool,
}

impl OpenRequest {
    pub fn needs_live_confirmation(&self, report: Option<&HubReport>) -> bool {
        matches!(
            self,
            Self::Recent {
                uncertain: true,
                ..
            }
        ) || matches!(self, Self::Launch(plan) if matches!(plan.mode, Mode::Resume(_) | Mode::Continue))
            && report.is_none_or(|report| !report.live_detection_available())
    }

    pub fn run(
        &self,
        project: &Path,
        config: &Config,
        homes: Option<&AgentHomes>,
        accept_unknown_live_status: bool,
    ) -> Result<(), OpenError> {
        match self {
            Self::Attach {
                pid,
                started,
                agent,
            } => {
                let homes = homes.ok_or_else(|| "Cannot verify the live terminal.".to_string())?;
                let procs = ProcTable::read(&homes.proc_root);
                let process = procs
                    .agents
                    .get(pid)
                    .filter(|p| p.agent == *agent && p.start_time == *started)
                    .ok_or_else(|| "Session changed. Refresh the agent list.".to_string())?;
                let sockets = [config.tmux_socket.as_deref(), Some("agents")];
                for socket in sockets {
                    if let Some(pane) = live::tmux_panes(socket)
                        .iter()
                        .find(|pane| pane.pid == *pid || pane.pid == process.ppid)
                        && procs.still_running(*pid, Some(*started))
                        && valid_pane(&pane.pane)
                    {
                        let mut argv = vec!["tmux".into()];
                        if let Some(socket) = socket {
                            argv.extend(["-L".into(), socket.into()]);
                        }
                        argv.extend([
                            "attach-session".into(),
                            "-t".into(),
                            pane.pane.clone().into(),
                        ]);
                        return launch::open_terminal(
                            project,
                            config.terminal.as_deref(),
                            agent.name(),
                            argv,
                        )
                        .map(|_| ())
                        .map_err(|e| display_error(e).into());
                    }
                }
                Err("No matching tmux pane. Return to the original terminal."
                    .to_string()
                    .into())
            }
            Self::Recent { agent, id, cwd, .. } => {
                let checkout = match cwd {
                    Some(dir) => hub::activity::resume_root(project, dir).ok_or_else(|| {
                        "Session folder changed. Refresh the agent list.".to_string()
                    })?,
                    None => project.to_path_buf(),
                };
                let project = checkout.as_path();
                let report = load(project, config, homes)?;
                let index = report
                    .sessions
                    .sessions
                    .iter()
                    .position(|s| {
                        s.interactive
                            && s.agent == *agent
                            && s.id == *id
                            && s.cwd == *cwd
                            && !matches!(
                                s.attribution,
                                hub::Attribution::Shared | hub::Attribution::SlugOnly
                            )
                    })
                    .ok_or_else(|| "This conversation is no longer available.".to_string())?;
                let plan = report
                    .resume_plan(index)
                    .ok_or_else(|| "Cannot prepare this session.".to_string())?
                    .map_err(str::to_owned)?;
                Self::Launch(plan.clone()).run(project, config, homes, accept_unknown_live_status)
            }
            Self::Launch(plan) => {
                if !matches!(plan.mode, Mode::Fresh) {
                    let homes = homes.ok_or_else(|| {
                        OpenError::Other(
                            "Cannot check if the agent session is still running.".into(),
                        )
                    })?;
                    let procs = ProcTable::read(&homes.proc_root);
                    if !accept_unknown_live_status
                        && matches!(procs.support(), Support::Unsupported(_))
                    {
                        return Err(format!(
                            "{LIVE_DETECTION_UNAVAILABLE}. {SESSION_MAY_BE_RUNNING} Refresh the agent hub before trying again."
                        ).into());
                    }
                    if let Mode::Resume(id) = &plan.mode {
                        let mut report = hub::sessions(
                            homes,
                            project,
                            &procs,
                            &SessionOptions {
                                agents: vec![plan.agent],
                                include_non_interactive: true,
                            },
                        );
                        report.retain_running(&procs);
                        unverified_pids(homes, &mut report, &procs);
                        if let Some(session) =
                            report.sessions.iter().find(|session| session.id == *id)
                        {
                            if session.live.is_some() || session.live_unverified {
                                return Err("This session may be running. Return to its terminal or refresh the agent hub.".to_owned().into());
                            }
                        } else {
                            return Err("The session no longer appears for this project. Refresh the agent hub.".to_owned().into());
                        }
                    }
                }
                launch::spawn(plan)
                    .map(|_| ())
                    .map_err(|error| OpenError::Other(display_error(error)))
            }
            Self::Start(agent) => {
                let agent = match agent {
                    Some(agent) => *agent,
                    None => load(project, config, homes)?.most_used_agent(),
                };
                let plan = launch::plan(agent, project, Mode::Fresh, &launch_options(config))
                    .map_err(display_error)?;
                launch::spawn(&plan)
                    .map(|_| ())
                    .map_err(|error| OpenError::Other(display_error(error)))
            }
            Self::EditFile(path) => project_actions::open(path, OpenAction::Editor, config),
        }
    }

    pub fn launches_agent(&self) -> bool {
        !matches!(self, Self::EditFile(_))
    }

    pub fn description(&self, project: &Path) -> String {
        match self {
            Self::Attach { agent, .. } => {
                format!("Reattach to {} in {}?", agent.name(), project.display())
            }
            Self::Recent { agent, cwd, .. } => {
                format!(
                    "Resume {} in {}?",
                    agent.name(),
                    cwd.as_deref().unwrap_or(project).display()
                )
            }
            Self::Launch(plan) => format!(
                "Allow {} to run in {}?",
                plan.agent.name(),
                plan.dir.display()
            ),
            Self::Start(agent) => format!(
                "Allow {} to run in {}?",
                agent.map_or("the most-used agent", Agent::name),
                project.display(),
            ),
            Self::EditFile(path) => format!("Open {} for editing?", path.display()),
        }
    }
}

fn valid_pane(id: &str) -> bool {
    id.strip_prefix('%')
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Debug, Clone)]
pub struct HubReport {
    pub instructions: InstructionReport,
    pub sessions: SessionReport,
    pub memory: MemoryReport,
    pub new_sessions: HashMap<Agent, Result<Arc<LaunchPlan>, String>>,
    resume: Vec<Result<Arc<LaunchPlan>, String>>,
    procs: Arc<ProcTable>,
    unverified: Vec<(usize, u32, u64)>,
}

impl HubReport {
    pub fn live_detection_available(&self) -> bool {
        !matches!(self.procs.support(), Support::Unsupported(_))
    }

    pub fn most_used_agent(&self) -> Agent {
        let interactive: Vec<_> = self
            .sessions
            .sessions
            .iter()
            .filter(|session| session.interactive)
            .collect();
        Agent::ALL
            .into_iter()
            .min_by_key(|agent| {
                let count = interactive
                    .iter()
                    .filter(|session| session.agent == *agent)
                    .count();
                let last = interactive
                    .iter()
                    .position(|session| session.agent == *agent);
                let configured = self
                    .instructions
                    .agents
                    .iter()
                    .any(|status| status.agent == *agent && status.configured);
                let available = self.new_sessions.get(agent).is_some_and(Result::is_ok);
                (
                    std::cmp::Reverse(count),
                    last.unwrap_or(usize::MAX),
                    !available,
                    !configured,
                )
            })
            .unwrap_or(Agent::ClaudeCode)
    }

    pub fn live_count(&self, agent: Agent) -> usize {
        self.sessions
            .live
            .iter()
            .filter(|process| process.agent == agent)
            .map(|process| process.pid)
            .chain(
                self.sessions
                    .sessions
                    .iter()
                    .filter(|session| session.agent == agent)
                    .filter_map(|session| session.live.as_ref().map(|live| live.pid)),
            )
            .chain(self.unverified.iter().filter_map(|&(index, pid, _)| {
                (self.sessions.sessions[index].agent == agent).then_some(pid)
            }))
            .collect::<HashSet<_>>()
            .len()
    }

    pub fn has_live_sessions(&self) -> bool {
        !self.sessions.live.is_empty()
            || !self.unverified.is_empty()
            || self.sessions.sessions.iter().any(|s| s.live.is_some())
    }

    pub fn retain_running(&mut self) {
        self.sessions.retain_running(&self.procs);
        self.unverified.retain(|&(index, pid, start_time)| {
            let running = self.procs.still_running(pid, Some(start_time));
            self.sessions.sessions[index].live_unverified = running;
            running
        });
    }

    pub fn resume_plan(&self, index: usize) -> Option<Result<&Arc<LaunchPlan>, &str>> {
        let session = self.sessions.sessions.get(index)?;
        if session.live.is_some() || session.live_unverified {
            return Some(Err(
                "This session may be running. Return to its terminal to continue.",
            ));
        }
        self.resume
            .get(index)
            .map(|plan| plan.as_ref().map_err(String::as_str))
    }
}

fn unverified_pids(
    homes: &AgentHomes,
    report: &mut SessionReport,
    procs: &ProcTable,
) -> Vec<(usize, u32, u64)> {
    if !report
        .sessions
        .iter()
        .any(|session| session.live_unverified)
    {
        return Vec::new();
    }
    let registry = claude::live_registry(homes, procs);
    report
        .sessions
        .iter_mut()
        .enumerate()
        .filter_map(|(index, session)| {
            if !session.live_unverified {
                return None;
            }
            let entry = registry.iter().find(|entry| entry.session_id == session.id);
            session.live_unverified = entry.is_some();
            entry.map(|entry| (index, entry.pid, entry.start_time))
        })
        .collect()
}

#[derive(Default)]
pub struct HubActivity {
    pub loading: bool,
    pub start_confirmation: Option<u64>,
    pub show_non_interactive: bool,
    pub instructions_open: bool,
    pub memory_open: bool,
    pub details_open: bool,
    pub expanded_drift: Option<usize>,
    pub report: Option<Result<Arc<HubReport>, String>>,
}

pub fn panes(socket: Option<&str>) -> Vec<live::Pane> {
    let mut panes = live::tmux_panes(socket);
    if socket != Some("agents") {
        panes.extend(live::tmux_panes(Some("agents")));
    }
    panes
}
pub fn load(
    path: &Path,
    config: &Config,
    homes: Option<&AgentHomes>,
) -> Result<Arc<HubReport>, String> {
    let homes = homes.ok_or("Cannot find agent homes. Set the home directory and refresh.")?;
    let procs = ProcTable::read(&homes.proc_root);
    let mut sessions = hub::sessions(
        homes,
        path,
        &procs,
        &SessionOptions {
            agents: Vec::new(),
            include_non_interactive: true,
        },
    );
    let procs = if matches!(procs.support(), Support::Unsupported(_)) {
        procs
    } else {
        sessions.annotate_panes(&panes(config.tmux_socket.as_deref()), &procs);
        ProcTable::read(&homes.proc_root)
    };
    sessions.retain_running(&procs);
    Ok(Arc::new(build_report(
        homes,
        sessions,
        procs,
        &launch_options(config),
    )))
}

fn launch_options(config: &Config) -> LaunchOptions {
    LaunchOptions {
        tmux_socket: config.tmux_socket.clone(),
        shell: config
            .launch_via_shell()
            .then(|| std::env::var_os("SHELL").filter(|shell| !shell.is_empty()))
            .flatten()
            .map(PathBuf::from)
            .filter(|shell| launch::usable_shell(shell)),
        terminal: config.terminal.clone(),
    }
}

fn build_report(
    homes: &AgentHomes,
    mut sessions: SessionReport,
    procs: ProcTable,
    options: &LaunchOptions,
) -> HubReport {
    let unverified = unverified_pids(homes, &mut sessions, &procs);
    let path = sessions.project.as_path();
    let plan = |agent, dir, mode| {
        launch::plan(agent, dir, mode, options)
            .map(Arc::new)
            .map_err(display_error)
    };
    let new_sessions = Agent::ALL
        .into_iter()
        .map(|agent| (agent, plan(agent, path, Mode::Fresh)))
        .collect();
    let resume = sessions
        .sessions
        .iter()
        .map(|session| {
            let dir = session
                .cwd
                .as_deref()
                .filter(|cwd| cwd.starts_with(path) && cwd.is_dir())
                .unwrap_or(path);
            plan(session.agent, dir, Mode::Resume(session.id.clone()))
        })
        .collect();
    HubReport {
        instructions: instructions::report(homes, path),
        memory: memory::report(homes, path),
        sessions,
        new_sessions,
        resume,
        procs: Arc::new(procs),
        unverified,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;

    use forgebraid_core::hub::{Attribution, Live, LiveProcess, Session};

    use super::*;

    #[test]
    fn an_exited_pid_disappears_from_live_sessions_and_enables_resume() {
        check_exited_pid(false);
    }

    #[test]
    fn an_exited_pid_releases_claude_sessions_with_an_unverified_registry() {
        check_exited_pid(true);
    }

    #[test]
    fn most_used_agent_prefers_interactive_count_then_recency_then_launch_plan() {
        use forgebraid_core::hub::instructions::AgentStatus;

        let temp = tempfile::tempdir().unwrap();
        let (mut report, _) = live_report(temp.path(), temp.path(), false);
        let claude = report.sessions.sessions[0].clone();
        let codex = Session {
            agent: Agent::Codex,
            ..claude.clone()
        };
        let non_interactive = Session {
            agent: Agent::Antigravity,
            interactive: false,
            ..claude.clone()
        };
        report.sessions.sessions = vec![
            non_interactive.clone(),
            non_interactive.clone(),
            non_interactive,
            codex.clone(),
            claude.clone(),
            claude.clone(),
        ];
        assert_eq!(report.most_used_agent(), Agent::ClaudeCode);
        report.sessions.sessions.pop();
        assert_eq!(report.most_used_agent(), Agent::Codex);
        report.sessions.sessions.swap(3, 4);
        assert_eq!(report.most_used_agent(), Agent::ClaudeCode);

        report.sessions.sessions.clear();
        report.instructions.agents = vec![AgentStatus {
            agent: Agent::Codex,
            configured: true,
            trusted: None,
            trust_level: None,
        }];
        assert_eq!(report.most_used_agent(), Agent::Codex);
        let claude_plan = report.new_sessions.remove(&Agent::ClaudeCode).unwrap();
        assert!(claude_plan.is_ok());
        report.new_sessions.clear();
        report.new_sessions.insert(Agent::ClaudeCode, claude_plan);
        assert_eq!(report.most_used_agent(), Agent::ClaudeCode);
        report.new_sessions.clear();
        assert_eq!(report.most_used_agent(), Agent::Codex);
        report.instructions.agents.clear();
        assert_eq!(report.most_used_agent(), Agent::ClaudeCode);
    }

    pub(crate) fn live_report(
        root: &Path,
        project: &Path,
        live_unverified: bool,
    ) -> (HubReport, PathBuf) {
        let homes = AgentHomes::under(&root.join("home")).with_proc_root(&root.join("proc"));
        let pid_dir = homes.proc_root.join("42");
        fs::create_dir_all(&pid_dir).unwrap();
        fs::write(pid_dir.join("cmdline"), b"claude\0").unwrap();
        fs::write(
            pid_dir.join("stat"),
            "42 (claude) S 7 42 42 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 98765 0 0",
        )
        .unwrap();
        let registry = homes.claude.join("sessions");
        fs::create_dir_all(&registry).unwrap();
        fs::write(
            registry.join("42.json"),
            r#"{"pid":42,"sessionId":"session-id"}"#,
        )
        .unwrap();
        let procs = ProcTable::read(&homes.proc_root);
        let session = Session {
            agent: Agent::ClaudeCode,
            id: "session-id".into(),
            title: None,
            first_prompt: None,
            started: None,
            updated: None,
            cwd: Some(project.to_owned()),
            attribution: Attribution::Exact,
            interactive: true,
            branch: None,
            file: None,
            parent: None,
            subagents: Vec::new(),
            live: (!live_unverified).then_some(Live {
                pid: 42,
                status: None,
                tmux: None,
                attached: None,
                start_time: Some(98765),
            }),
            live_unverified,
        };
        let sessions = SessionReport {
            project: project.to_owned(),
            sessions: vec![session],
            live: vec![LiveProcess {
                agent: Agent::ClaudeCode,
                pid: 42,
                cwd: Some(project.to_owned()),
                session_id: Some("session-id".into()),
                status: None,
                tmux: None,
                attached: None,
                start_time: Some(98765),
            }],
            ambiguous_with: Vec::new(),
            hidden_non_interactive: 0,
        };
        let options = LaunchOptions {
            terminal: Some(vec!["test-terminal".into()]),
            ..LaunchOptions::default()
        };
        let report = build_report(&homes, sessions, procs, &options);
        (report, pid_dir)
    }

    fn check_exited_pid(live_unverified: bool) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let (mut report, pid_dir) = live_report(temp.path(), &project, live_unverified);
        assert!(report.has_live_sessions());
        assert!(report.resume_plan(0).unwrap().is_err());

        fs::remove_dir_all(pid_dir).unwrap();
        report.retain_running();
        assert!(!report.has_live_sessions());
        assert!(report.sessions.live.is_empty());
        assert!(report.sessions.sessions[0].live.is_none());
        assert!(!report.sessions.sessions[0].live_unverified);
        assert_eq!(
            report.resume_plan(0).unwrap().unwrap().mode,
            Mode::Resume("session-id".into())
        );
    }
}
