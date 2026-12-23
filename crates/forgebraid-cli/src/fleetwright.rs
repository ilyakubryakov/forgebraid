use anyhow::{Error, Result};
use clap::Subcommand;
use forgebraid_core::fleetwright as fw;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum Command {
    /// Show the detected runtime and pinned installer revision
    Status,
    /// Install a verified app-private runtime without scheduling jobs
    Install,
    /// Display project metadata without starting workers or reaping tasks
    Show {
        #[arg(default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

pub fn run(action: Command) -> Result<()> {
    match action {
        Command::Status if !fw::SUPPORTED => println!("Fleetwright for Windows is coming soon."),
        Command::Status => {
            if let Some(fleet) = fw::detect() {
                println!("Fleetwright: {}", fleet.root.display());
            } else {
                println!("Fleetwright is not installed.");
            }
            println!("Installer revision: {}", fw::REVISION);
        }
        Command::Install => {
            println!(
                "Fleetwright: {}",
                fw::install().map_err(Error::msg)?.root.display()
            );
            if !fw::has_tmux() {
                eprintln!("{}", fw::TMUX_REQUIRED);
            }
        }
        Command::Show { project, json } => {
            let fleet =
                fw::detect().ok_or_else(|| anyhow::anyhow!("Fleetwright is unavailable."))?;
            let report = fleet.snapshot(&project).map_err(Error::msg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Lead: {}\nAgents: {}\nReviewers: {}\nPermissions: {}\nOpen questions (up to 8): {}",
                    report.lead,
                    report.agents.join(", "),
                    report.reviewers.join(", "),
                    report.task_permissions,
                    report.questions
                );
                for row in report.budgets {
                    println!("{row}");
                }
                for task in report.tasks {
                    println!(
                        "{}  {}  {}  {}  {}  {}",
                        task.id,
                        task.agent,
                        task.status,
                        task.title,
                        task.review,
                        task.worktree.display()
                    );
                }
                for warning in report.warnings {
                    eprintln!("{warning}");
                }
            }
        }
    }
    Ok(())
}
