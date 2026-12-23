use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Subcommand;
use forgebraid_core::{
    Config,
    git_tools::{self, Change},
};

#[derive(Subcommand)]
pub enum Action {
    /// List the latest 100 commits, or show the patch for a full commit ID
    History {
        #[arg(long)]
        patch: Option<String>,
        #[arg(long, conflicts_with = "patch")]
        json: bool,
    },
    /// List local branches
    Branches {
        #[arg(long)]
        json: bool,
    },
    /// Switch a clean checkout to a local branch
    Switch {
        name: String,
        #[arg(long)]
        create: bool,
        #[arg(long)]
        confirm_work: bool,
    },
    /// List worktrees or protect one from pruning
    Worktrees {
        /// Protect a linked worktree by path relative to the selected checkout or absolute path
        #[arg(long)]
        lock: Option<PathBuf>,
        /// Remove ForgeBraid protection by path relative to the selected checkout or absolute path
        #[arg(long, conflicts_with = "lock")]
        unlock: Option<PathBuf>,
        #[arg(long, conflicts_with_all = ["lock", "unlock"])]
        json: bool,
        #[arg(long)]
        confirm_work: bool,
    },
    /// List stashes, save tracked changes, or apply by full ID and keep the stash
    Stash {
        #[arg(long)]
        save: Option<String>,
        #[arg(long, conflicts_with = "save")]
        apply: Option<String>,
        #[arg(long, conflicts_with_all = ["save", "apply"])]
        json: bool,
        #[arg(long)]
        confirm_work: bool,
    },
}

fn entries(list: Vec<git_tools::Entry>, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(&list)?);
    } else {
        for entry in list {
            println!("{}  {}  {}", entry.id, entry.date, entry.subject);
        }
    }
    Ok(())
}

pub fn run(dir: &Path, config: &Config, action: Action) -> Result<()> {
    let (change, confirm) = match action {
        Action::History {
            patch: Some(id), ..
        } => {
            print!("{}", git_tools::patch(dir, &id)?);
            return Ok(());
        }
        Action::History { json, .. } => return entries(git_tools::history(dir)?, json),
        Action::Branches { json } => {
            let list = git_tools::branches(dir)?;
            if json {
                println!("{}", serde_json::to_string(&list)?);
            } else {
                for branch in list {
                    println!(
                        "{} {}  {}",
                        if branch.current { "*" } else { " " },
                        branch.name,
                        branch.head
                    );
                }
            }
            return Ok(());
        }
        Action::Switch {
            name,
            create,
            confirm_work,
        } => {
            let change = if create {
                Change::NewBranch(name)
            } else {
                let target = git_tools::branches(dir)?
                    .into_iter()
                    .find(|branch| branch.name == name)
                    .context("unknown local branch")?;
                Change::Switch {
                    name,
                    head: target.head,
                }
            };
            (change, confirm_work)
        }
        Action::Worktrees {
            lock,
            unlock,
            json,
            confirm_work,
        } => {
            let locked = lock.is_some();
            if let Some(path) = lock.or(unlock) {
                (Change::Lock { path, locked }, confirm_work)
            } else {
                let list = git_tools::worktrees(dir)?;
                if json {
                    println!("{}", serde_json::to_string(&list)?);
                } else {
                    for tree in list {
                        println!(
                            "{}  {}{}{}{}",
                            tree.path.display(),
                            tree.branch.as_deref().unwrap_or("(detached)"),
                            if tree.included_in_primary {
                                " [commit in main checkout]"
                            } else {
                                ""
                            },
                            if tree.lock.is_some() { " [locked]" } else { "" },
                            if tree.prunable { " [prunable]" } else { "" }
                        );
                    }
                }
                return Ok(());
            }
        }
        Action::Stash {
            save: Some(message),
            confirm_work,
            ..
        } => (Change::SaveStash(message), confirm_work),
        Action::Stash {
            apply: Some(id),
            confirm_work,
            ..
        } => (Change::ApplyStash(id), confirm_work),
        Action::Stash { json, .. } => return entries(git_tools::stashes(dir)?, json),
    };
    git_tools::apply(dir, config, &change, confirm)?;
    Ok(())
}
