use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Subcommand, ValueEnum};
use forgebraid_core::Config;
use forgebraid_core::agents::Agent;
use forgebraid_core::hub::instructions::{self, Relation, Scope};
use forgebraid_core::hub::launch::{self, LaunchOptions, Mode};
use forgebraid_core::hub::live::{self, ProcTable};
use forgebraid_core::hub::memory::{self, Location, Problem};
use forgebraid_core::hub::{self, AgentHomes, Attribution, SessionOptions};

#[derive(Subcommand)]
pub enum HubCommand {
    /// Agent setup, instruction files and drift between them (read-only)
    Agents {
        #[arg(value_name = "DIR", default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Past and live agent sessions of a project (read-only)
    Sessions {
        #[arg(value_name = "DIR", default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Only sessions and processes that are running now
        #[arg(long)]
        live: bool,
        /// Also show non-interactive sessions (scripts, exec runs)
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, hide = true, value_name = "DIR", default_value = "/proc")]
        proc_root: PathBuf,
    },
    /// Agent memory of a project with lint findings (read-only)
    Memory {
        #[arg(value_name = "DIR", default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Open an agent in a new terminal: a new session, --resume ID or --continue
    Open {
        #[arg(value_enum)]
        agent: AgentArg,
        #[arg(value_name = "DIR", default_value = ".")]
        dir: PathBuf,
        #[arg(long, value_name = "ID", conflicts_with = "continue_last")]
        resume: Option<String>,
        #[arg(long = "continue", id = "continue_last")]
        continue_last: bool,
        /// Print the command instead of starting it
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum AgentArg {
    Claude,
    Codex,
    #[value(alias = "agy")]
    Antigravity,
}

impl From<AgentArg> for Agent {
    fn from(agent: AgentArg) -> Self {
        match agent {
            AgentArg::Claude => Agent::ClaudeCode,
            AgentArg::Codex => Agent::Codex,
            AgentArg::Antigravity => Agent::Antigravity,
        }
    }
}

pub fn run(command: HubCommand, config: &Config) -> Result<()> {
    let homes = AgentHomes::from_env().context("cannot find the home directory")?;
    match command {
        HubCommand::Agents { dir, json } => {
            let project = resolve(&dir)?;
            let report = instructions::report(&homes, &project);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_agents(&report);
            }
        }
        HubCommand::Sessions {
            dir,
            agent,
            live,
            all,
            json,
            proc_root,
        } => {
            let project = resolve(&dir)?;
            let homes = homes.with_proc_root(&proc_root);
            let procs = ProcTable::read(&homes.proc_root);
            let options = SessionOptions {
                agents: agent.map(Agent::from).into_iter().collect(),
                include_non_interactive: all,
            };
            let mut report = hub::sessions(&homes, &project, &procs, &options);
            if live {
                let panes = live::tmux_panes(config.tmux_socket.as_deref());
                report.annotate_panes(&panes, &procs);
            }
            report.retain_running(&procs);
            if live {
                report.sessions.retain(|session| session.live.is_some());
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_sessions(&report, live);
            }
        }
        HubCommand::Memory { dir, json } => {
            let project = resolve(&dir)?;
            let report = memory::report(&homes, &project);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_memory(&report);
            }
        }
        HubCommand::Open {
            agent,
            dir,
            resume,
            continue_last,
            dry_run,
            json,
        } => {
            let project = resolve(&dir)?;
            let mode = match (resume, continue_last) {
                (Some(id), _) => Mode::Resume(id),
                (None, true) => Mode::Continue,
                (None, false) => Mode::New,
            };
            let shell = config
                .launch_via_shell()
                .then(|| std::env::var_os("SHELL").filter(|shell| !shell.is_empty()))
                .flatten()
                .map(PathBuf::from)
                .filter(|shell| {
                    let usable = launch::usable_shell(shell);
                    if !usable {
                        eprintln!(
                            "warning: SHELL={} is not an absolute path to an executable; starting the agent directly",
                            shell.display()
                        );
                    }
                    usable
                });
            let options = LaunchOptions {
                tmux_socket: config.tmux_socket.clone(),
                shell,
                terminal: config.terminal.clone(),
            };
            let plan = launch::plan(agent.into(), &project, mode, &options)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else if dry_run && cfg!(windows) {
                let words: Vec<String> = plan
                    .argv
                    .iter()
                    .map(|arg| forgebraid_core::args::powershell_quote(&arg.to_string_lossy()))
                    .collect();
                println!("& {}", words.join(" "));
            } else if dry_run {
                let words: Vec<String> = plan
                    .argv
                    .iter()
                    .map(|arg| quote(&arg.to_string_lossy()))
                    .collect();
                println!("{}", words.join(" "));
            }
            if !dry_run {
                let pid = launch::spawn(&plan)?;
                if cfg!(windows) {
                    eprintln!("started {} (pid {pid})", plan.agent.name());
                } else {
                    eprintln!(
                        "started {} in tmux session {} (pid {pid})",
                        plan.agent.name(),
                        plan.session_name
                    );
                }
            }
        }
    }
    Ok(())
}

fn resolve(dir: &Path) -> Result<PathBuf> {
    forgebraid_core::canonicalize(dir).with_context(|| format!("cannot resolve {}", dir.display()))
}

fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./=:,@%+".contains(&byte));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

fn shown(path: &Path, project: &Path) -> String {
    path.strip_prefix(project)
        .map(|relative| relative.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

fn agent_label(agent: Agent) -> &'static str {
    launch::command_name(agent)
}

fn print_agents(report: &instructions::InstructionReport) {
    let project = &report.project;
    println!("{:<8} {:<10} TRUST", "AGENT", "SETUP");
    for status in &report.agents {
        let trust = match (&status.trust_level, status.trusted) {
            (Some(level), _) => level.clone(),
            (None, Some(true)) => "trusted".into(),
            (None, Some(false)) => "not trusted".into(),
            (None, None) => "-".into(),
        };
        let setup = if status.configured { "yes" } else { "no" };
        println!("{:<8} {:<10} {trust}", agent_label(status.agent), setup);
    }
    println!();
    println!("FILES");
    for file in &report.files {
        let scope = match file.scope {
            Scope::Project => "project",
            Scope::Ancestor => "ancestor",
            Scope::Global => "global",
        };
        let agents: Vec<&str> = file
            .agents
            .iter()
            .map(|agent| agent_label(*agent))
            .collect();
        let mut line = format!(
            "  {:<8} {}  [{}]",
            scope,
            shown(&file.path, project),
            agents.join(",")
        );
        if let Some(target) = &file.symlink_target {
            line.push_str(&format!(" -> {}", target.display()));
        }
        for import in &file.imports {
            let mark = if import.exists { "" } else { " (missing)" };
            line.push_str(&format!(" @{}{mark}", import.raw));
        }
        println!("{line}");
    }
    if !report.rules.is_empty() {
        println!();
        println!("RULES");
        for rule in &report.rules {
            println!(
                "  {}  trigger={} {}",
                shown(&rule.path, project),
                rule.trigger.as_deref().unwrap_or("-"),
                rule.glob.as_deref().unwrap_or("")
            );
        }
    }
    if !report.drift.is_empty() {
        println!();
        println!("DRIFT");
        for drift in &report.drift {
            let pair = format!(
                "{} ~ {}",
                shown(&drift.left, project),
                shown(&drift.right, project)
            );
            match &drift.relation {
                Relation::Same { via } => println!("  {pair}: same ({via:?})"),
                Relation::Differ { diff: Some(diff) } => {
                    println!("  {pair}: differ");
                    for line in diff.lines() {
                        println!("    {line}");
                    }
                }
                Relation::Differ { diff: None } => println!("  {pair}: differ (too large to diff)"),
                Relation::Unreadable { path } => {
                    println!(
                        "  {pair}: not compared ({} is not readable)",
                        path.display()
                    )
                }
            }
        }
    }
    for missing in &report.missing_imports {
        eprintln!(
            "warning: {} imports missing {}",
            shown(&missing.file, project),
            missing.target.display()
        );
    }
}

fn print_sessions(report: &hub::SessionReport, live_only: bool) {
    for session in &report.sessions {
        let updated = session
            .updated
            .as_deref()
            .map(|time| time.get(..16).unwrap_or(time).replace('T', " "))
            .unwrap_or_else(|| "-".into());
        let mut marks = Vec::new();
        if let Some(live) = &session.live {
            marks.push(match &live.status {
                Some(status) => format!("live:{status}"),
                None => "live".into(),
            });
            if live.attached == Some(false) {
                marks.push("detached".into());
            }
        }
        match session.attribution {
            Attribution::Exact => {}
            Attribution::Subdir => marks.push("subdir".into()),
            Attribution::SlugOnly => marks.push("old path".into()),
            Attribution::Shared => marks.push("shared folder".into()),
        }
        if session.live_unverified {
            marks.push("live?".into());
        }
        if !session.interactive {
            marks.push("non-interactive".into());
        }
        if !session.subagents.is_empty() {
            marks.push(format!("+{} subagents", session.subagents.len()));
        }
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!(" [{}]", marks.join(", "))
        };
        println!(
            "{:<7} {:<16}  {}  {}{marks}",
            agent_label(session.agent),
            updated,
            session.id,
            session.title.as_deref().unwrap_or("(untitled)")
        );
    }
    let unmatched: Vec<&hub::LiveProcess> = report
        .live
        .iter()
        .filter(|process| {
            process
                .session_id
                .as_ref()
                .is_none_or(|id| !report.sessions.iter().any(|session| &session.id == id))
        })
        .collect();
    if live_only || !unmatched.is_empty() {
        for process in unmatched {
            println!(
                "{:<7} running pid {} in {}",
                agent_label(process.agent),
                process.pid,
                process
                    .cwd
                    .as_deref()
                    .map(|cwd| shown(cwd, &report.project))
                    .unwrap_or_default()
            );
        }
    }
    if !report.ambiguous_with.is_empty() {
        let paths: Vec<String> = report
            .ambiguous_with
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        eprintln!(
            "warning: Claude Code keeps these projects in the same folder: {}",
            paths.join(", ")
        );
    }
    if report.hidden_non_interactive > 0 {
        eprintln!(
            "{} non-interactive sessions hidden (--all shows them)",
            report.hidden_non_interactive
        );
    }
}

fn print_memory(report: &memory::MemoryReport) {
    println!("{}", report.dir.display());
    if let Location::Unknown { reason } = &report.location {
        eprintln!("warning: {reason}; this folder may not be the one in use");
    }
    if !report.shared_with.is_empty() {
        let paths: Vec<String> = report
            .shared_with
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        eprintln!(
            "warning: Claude Code keeps this memory in the same folder as {}",
            paths.join(", ")
        );
    }
    if !report.exists {
        println!("  no memory folder");
        return;
    }
    for file in &report.files {
        let name = file
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        println!(
            "  {:<32} {:<10} {}",
            name,
            file.kind.as_deref().unwrap_or("-"),
            file.description.as_deref().unwrap_or("")
        );
    }
    for problem in &report.problems {
        let text = match problem {
            Problem::NoIndex => "no MEMORY.md index".to_owned(),
            Problem::MissingIndexTarget { line, file } => {
                format!("MEMORY.md line {line} points at missing {file}")
            }
            Problem::NotInIndex { file } => format!("{file} is not in MEMORY.md"),
            Problem::DuplicateName { name, files } => {
                format!("name {name:?} is used by {}", files.join(", "))
            }
            Problem::NoFrontmatter { file } => format!("{file} has no frontmatter"),
            Problem::BrokenLink { file, line, target } => {
                format!("{file} line {line} links to missing {target}")
            }
            Problem::PossiblyStalePath { file, line, path } => {
                format!("{file} line {line} mentions {path}, which does not exist (possibly stale)")
            }
        };
        println!("  problem: {text}");
    }
}
