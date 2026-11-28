use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use forgebraid_core::Config;
use forgebraid_core::moves::{self, Journal, Plan, PlanRequest, Step};
use forgebraid_core::references;

#[derive(Subcommand)]
pub enum MoveAction {
    /// Make a plan: every edit, blocker and manual check; changes nothing
    Plan {
        from: PathBuf,
        to: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Where to write the plan file (default: the journal folder)
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Replace an existing file at --out
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Plan the rest of a move that already happened (by hand, or on another machine
    /// through file sync): references, links, worktrees and agent data; changes nothing
    Adopt {
        from: PathBuf,
        to: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Apply a plan file; rolls back by itself if a step fails
    Apply {
        plan: PathBuf,
        #[arg(long, value_name = "DIR")]
        journal: Option<PathBuf>,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Go on when the system hides some of your processes from the check for
        /// programs working in the folder (stop file sync and editors there first)
        #[arg(long)]
        accept_partial_process_check: bool,
    },
    /// Check a finished move: git state, worktrees, references left behind
    Verify {
        plan: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Undo an applied move from its journal; stops at files edited after the move
    Rollback {
        /// Plan id or journal folder
        journal: String,
        #[arg(long, value_name = "DIR")]
        journal_root: Option<PathBuf>,
        /// Go on when the system hides some of your processes from the process check;
        /// a move applied with this flag rolls back with it by itself
        #[arg(long)]
        accept_partial_process_check: bool,
    },
}

pub fn run(action: MoveAction, config: &Config) -> Result<()> {
    let (action, adopt) = match action {
        MoveAction::Adopt {
            from,
            to,
            root,
            out,
            force,
            json,
        } => (
            MoveAction::Plan {
                from,
                to,
                root,
                out,
                force,
                json,
            },
            true,
        ),
        other => (other, false),
    };
    match action {
        MoveAction::Plan {
            from,
            to,
            root,
            out,
            force,
            json,
        } => {
            if let Some(path) = &out
                && path.symlink_metadata().is_ok()
                && !force
            {
                bail!("{} exists; pass --force to replace it", path.display());
            }
            let mut request = request(config, from, to, root);
            request.adopt = adopt;
            let plan = moves::plan(&request)?;
            let path = match out {
                Some(path) => path,
                None => journal_root(None)?
                    .join("plans")
                    .join(format!("{}.json", plan.id)),
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
            }
            if force {
                moves::write_plan(&plan, &path)?;
            } else {
                moves::write_new_plan(&plan, &path)?;
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                print_plan(&plan);
            }
            eprintln!("plan written to {}", path.display());
        }
        MoveAction::Apply {
            plan,
            journal,
            root,
            accept_partial_process_check,
        } => {
            let plan = moves::read_plan(&plan)?;
            for item in &plan.manual {
                eprintln!(
                    "check by hand: {}:{}  {}",
                    item.file.display(),
                    item.line,
                    item.reason
                );
            }
            let mut request = request(config, plan.from.clone(), plan.to.clone(), root);
            request.adopt = plan.adopt;
            request.accept_partial_process_check = accept_partial_process_check;
            let journal = moves::apply(&plan, &request, &journal_root(journal)?)?;
            println!(
                "moved {} -> {}; journal {}",
                plan.from.display(),
                plan.to.display(),
                journal.dir.display()
            );
            println!("run `fbraid move verify` with the same plan to check the result");
        }
        MoveAction::Verify { plan, root, json } => {
            let plan = moves::read_plan(&plan)?;
            let mut request = request(config, plan.from.clone(), plan.to.clone(), root);
            request.adopt = plan.adopt;
            let verification = moves::verify(&plan, &request);
            if json {
                println!("{}", serde_json::to_string_pretty(&verification)?);
            } else {
                for problem in &verification.problems {
                    println!("problem: {problem}");
                }
                for reference in &verification.remaining_references {
                    println!(
                        "still points at the old path: {}:{}:{}  {}",
                        reference.file.display(),
                        reference.line,
                        reference.column,
                        reference.excerpt
                    );
                }
                if verification.is_ok() {
                    println!("ok");
                }
            }
            if !verification.is_ok() {
                bail!("verification found problems");
            }
        }
        MoveAction::Adopt { .. } => unreachable!("adopt is turned into a plan above"),
        MoveAction::Rollback {
            journal,
            journal_root: root,
            accept_partial_process_check,
        } => {
            let dir = if Path::new(&journal).is_dir() {
                PathBuf::from(&journal)
            } else {
                journal_root(root)?.join(&journal)
            };
            moves::rollback_accepting(&Journal { dir: dir.clone() }, accept_partial_process_check)?;
            println!("rolled back {}", dir.display());
        }
    }
    Ok(())
}

fn request(config: &Config, from: PathBuf, to: PathBuf, root: Option<PathBuf>) -> PlanRequest {
    let projects_root = root
        .or_else(|| config.resolved_projects_root())
        .map(|root| references::absolute(&root));
    let mut search_roots: Vec<PathBuf> = projects_root.iter().cloned().collect();
    search_roots.extend(config.resolved_reference_roots());
    PlanRequest {
        from,
        to,
        search_roots,
        projects_root,
        home: forgebraid_core::config::home_dir(),
        agent_homes: forgebraid_core::hub::homes::AgentHomes::from_env(),
        adopt: false,
        accept_partial_process_check: false,
    }
}

fn journal_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    match explicit {
        Some(path) => Ok(path),
        None => Config::state_dir()
            .map(|dir| dir.join("journal"))
            .context("cannot find a state folder; pass --journal"),
    }
}

fn print_plan(plan: &Plan) {
    println!("move {} -> {}", plan.from.display(), plan.to.display());
    for blocker in &plan.blockers {
        println!("BLOCKER: {blocker}");
    }
    for step in &plan.steps {
        match step {
            Step::MoveDirectory { from, to } => {
                println!("move folder {} -> {}", from.display(), to.display())
            }
            Step::EditFile {
                file_after, edits, ..
            } => {
                println!("edit {}", file_after.display());
                for edit in edits {
                    println!(
                        "  {}:{}  {}  ->  {}",
                        edit.line, edit.column, edit.old, edit.new
                    );
                }
            }
            Step::Relink {
                link_after,
                old,
                new,
                ..
            } => println!(
                "relink {}: {} -> {}",
                link_after.display(),
                old.display(),
                new.display()
            ),
            Step::MoveAgentData {
                agent, from, to, ..
            } => {
                println!("move {agent} data {} -> {}", from.display(), to.display())
            }
            Step::RepairWorktrees {
                repository,
                worktrees,
                ..
            } => println!(
                "git worktree repair in {} ({} linked)",
                repository.display(),
                worktrees.len()
            ),
        }
    }
    for item in &plan.manual {
        println!(
            "check by hand: {}:{}  {}  ({})",
            item.file.display(),
            item.line,
            item.excerpt,
            item.reason
        );
    }
}
