use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use forgebraid_core::Config;
use forgebraid_core::agents::Agent;
use forgebraid_core::hub::instructions::{self, InstructionReport};
use forgebraid_core::hub::launch::{self, LaunchOptions, LaunchPlan, Mode};
use forgebraid_core::hub::live::{self, ProcTable};
use forgebraid_core::hub::memory::{self, MemoryReport};
use forgebraid_core::hub::{self, AgentHomes, SessionOptions, SessionReport, claude};

use crate::project_actions::{self, OpenAction, OpenError, display_error};

#[derive(Debug, Clone)]
pub enum OpenRequest {
    Launch(Arc<LaunchPlan>),
    EditFile(PathBuf),
}

impl OpenRequest {
    pub fn run(&self, project: &Path, config: &Config) -> Result<(), OpenError> {
        match self {
            Self::Launch(plan) => {
                if let Mode::Resume(id) = &plan.mode {
                    let homes = AgentHomes::from_env().ok_or_else(|| {
                        OpenError::Other(
                            "Cannot check if the agent session is still running.".into(),
                        )
                    })?;
                    let procs = ProcTable::read(&homes.proc_root);
                    let mut report = hub::sessions(
                        &homes,
                        project,
                        &procs,
                        &SessionOptions {
                            agents: vec![plan.agent],
                            include_non_interactive: true,
                        },
                    );
                    report.retain_running(&procs);
                    unverified_pids(&homes, &mut report, &procs);
                    if let Some(session) = report.sessions.iter().find(|session| session.id == *id)
                    {
                        if session.live.is_some() || session.live_unverified {
                            return Err("This session may be running. Return to its terminal or refresh the agent hub.".to_owned().into());
                        }
                    } else {
                        return Err("The session no longer appears for this project. Refresh the agent hub.".to_owned().into());
                    }
                }
                launch::spawn(plan)
                    .map(|_| ())
                    .map_err(|error| OpenError::Other(display_error(error)))
            }
            Self::EditFile(path) => project_actions::open(path, OpenAction::Editor, config),
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Launch(plan) => format!(
                "Allow {} to run in {}?",
                plan.agent.name(),
                plan.dir.display()
            ),
            Self::EditFile(path) => format!("Open {} for editing?", path.display()),
        }
    }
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
    pub show_non_interactive: bool,
    pub expanded_drift: Option<usize>,
    pub report: Option<Result<Arc<HubReport>, String>>,
}

pub fn load(path: &Path, config: &Config) -> Result<Arc<HubReport>, String> {
    let homes = AgentHomes::from_env()
        .ok_or("Cannot find agent homes. Set the home directory and refresh.")?;
    let procs = ProcTable::read(&homes.proc_root);
    let mut sessions = hub::sessions(
        &homes,
        path,
        &procs,
        &SessionOptions {
            agents: Vec::new(),
            include_non_interactive: true,
        },
    );
    sessions.annotate_panes(&live::tmux_panes(config.tmux_socket.as_deref()), &procs);
    let procs = ProcTable::read(&homes.proc_root);
    sessions.retain_running(&procs);
    let options = LaunchOptions {
        tmux_socket: config.tmux_socket.clone(),
        shell: config
            .launch_via_shell()
            .then(|| std::env::var_os("SHELL").filter(|shell| !shell.is_empty()))
            .flatten()
            .map(PathBuf::from)
            .filter(|shell| launch::usable_shell(shell)),
        terminal: config.terminal.clone(),
    };
    Ok(Arc::new(build_report(&homes, sessions, procs, &options)))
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
        .map(|agent| (agent, plan(agent, path, Mode::New)))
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
        let report = build_report(&homes, sessions, procs, &LaunchOptions::default());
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
