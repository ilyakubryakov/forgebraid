use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use forgebraid_core::Config;
use forgebraid_core::agents::Agent;
use forgebraid_core::hub::instructions::{self, InstructionReport};
use forgebraid_core::hub::launch::{self, LaunchOptions, LaunchPlan, Mode};
use forgebraid_core::hub::live::{self, ProcTable};
use forgebraid_core::hub::memory::{self, MemoryReport};
use forgebraid_core::hub::{self, AgentHomes, SessionOptions, SessionReport};

use crate::project_actions::{self, OpenAction, display_error};

#[derive(Debug, Clone)]
pub enum OpenRequest {
    Launch(Arc<LaunchPlan>),
    EditFile(PathBuf),
}

impl OpenRequest {
    pub fn run(&self, project: &Path, editor: Option<&OsStr>) -> Result<(), String> {
        match self {
            Self::Launch(plan) => {
                if let Mode::Resume(id) = &plan.mode {
                    let homes = AgentHomes::from_env()
                        .ok_or("Cannot check if the agent session is still running.")?;
                    let procs = ProcTable::read(&homes.proc_root);
                    let report = hub::sessions(
                        &homes,
                        project,
                        &procs,
                        &SessionOptions {
                            agents: vec![plan.agent],
                            include_non_interactive: true,
                        },
                    );
                    if let Some(session) = report.sessions.iter().find(|session| session.id == *id)
                    {
                        if session.live.is_some() || session.live_unverified {
                            return Err("This session may be running. Return to its terminal or refresh the agent hub.".into());
                        }
                    } else {
                        return Err("The session no longer appears for this project. Refresh the agent hub.".into());
                    }
                }
                launch::spawn(plan).map(|_| ()).map_err(display_error)
            }
            Self::EditFile(path) => project_actions::open(path, OpenAction::Editor, editor),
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

#[derive(Debug)]
pub struct HubReport {
    pub instructions: InstructionReport,
    pub sessions: SessionReport,
    pub memory: MemoryReport,
    pub new_sessions: HashMap<Agent, Result<Arc<LaunchPlan>, String>>,
    pub resume: Vec<Result<Arc<LaunchPlan>, String>>,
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
    let plan = |agent, dir, mode| {
        launch::plan(agent, dir, mode, &options)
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
            if session.live.is_some() || session.live_unverified {
                return Err(
                    "This session may be running. Return to its terminal to continue.".into(),
                );
            }
            let dir = session
                .cwd
                .as_deref()
                .filter(|cwd| cwd.starts_with(path) && cwd.is_dir())
                .unwrap_or(path);
            plan(session.agent, dir, Mode::Resume(session.id.clone()))
        })
        .collect();
    Ok(Arc::new(HubReport {
        instructions: instructions::report(&homes, path),
        sessions,
        memory: memory::report(&homes, path),
        new_sessions,
        resume,
    }))
}
