use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use forgebraid_core::agents::Agent;
use forgebraid_core::git::GitState;
use forgebraid_core::remote::Ownership;
use forgebraid_core::{Catalogue, Config, Project, ScanOptions, scan};

#[derive(Parser)]
#[command(
    name = "fbraid",
    version,
    about = "Project manager for git repositories and coding agents"
)]
struct Cli {
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List every project under the projects root
    List {
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long, default_value_t = ScanOptions::default().max_depth)]
        max_depth: usize,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = load_config(cli.config.as_deref())?;
    match cli.command {
        Command::List {
            root,
            max_depth,
            json,
        } => {
            let root = root
                .or_else(|| config.resolved_projects_root())
                .context("no projects root: pass --root or set projects_root in the config")?;
            let options = ScanOptions {
                max_depth,
                ..ScanOptions::default()
            };
            let catalogue = scan(&root, &config, &options)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&catalogue)?);
            } else {
                print_table(&catalogue);
            }
        }
    }
    Ok(())
}

fn load_config(path: Option<&std::path::Path>) -> Result<Config> {
    match path {
        Some(path) => Ok(Config::load(path)?),
        None => match Config::default_path() {
            Some(path) => Ok(Config::load_or_default(&path)?),
            None => Ok(Config::default()),
        },
    }
}

fn print_table(catalogue: &Catalogue) {
    let rows: Vec<[String; 5]> = catalogue.projects.iter().map(row).collect();
    let header = ["PROJECT", "BRANCH", "STATE", "REMOTE", "AGENTS"].map(String::from);
    let mut widths = header.clone().map(|cell| cell.chars().count());
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    for row in std::iter::once(&header).chain(&rows) {
        let line: Vec<String> = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect();
        println!("{}", line.join("  ").trim_end());
    }
    for path in &catalogue.unreadable {
        eprintln!("warning: cannot read {}", path.display());
    }
}

fn row(project: &Project) -> [String; 5] {
    let name = project.relative.display().to_string();
    let Some(git) = &project.git else {
        return [
            name,
            "-".into(),
            "no git".into(),
            "-".into(),
            agents(project),
        ];
    };
    [
        name,
        branch(git),
        state(git),
        remote(project, git),
        agents(project),
    ]
}

fn branch(git: &GitState) -> String {
    match &git.status {
        Some(status) => status.branch.clone().unwrap_or_else(|| "(detached)".into()),
        None => "?".into(),
    }
}

fn state(git: &GitState) -> String {
    let Some(status) = &git.status else {
        return "error".into();
    };
    let mut parts = Vec::new();
    let changes = &status.changes;
    for (count, label) in [
        (changes.conflicted, "conflicts"),
        (changes.staged, "staged"),
        (changes.unstaged, "modified"),
        (changes.untracked, "untracked"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    match (status.ahead, status.behind) {
        (Some(ahead), Some(behind)) => {
            if ahead > 0 {
                parts.push(format!("↑{ahead}"));
            }
            if behind > 0 {
                parts.push(format!("↓{behind}"));
            }
        }
        _ if status.branch.is_some() && !git.remotes.is_empty() => parts.push("no upstream".into()),
        _ => {}
    }
    if parts.is_empty() {
        "clean".into()
    } else {
        parts.join(", ")
    }
}

fn remote(project: &Project, git: &GitState) -> String {
    let Some(first) = git.remotes.first() else {
        return "none".into();
    };
    let mut label = first.location.label();
    if git.remotes.len() > 1 {
        label.push_str(&format!(" +{}", git.remotes.len() - 1));
    }
    match project.ownership {
        Some(Ownership::Work) => format!("{label} [work]"),
        _ => label,
    }
}

fn agents(project: &Project) -> String {
    let found: String = Agent::ALL
        .into_iter()
        .map(|agent| {
            if project.agents.iter().any(|setup| setup.agent == agent) {
                agent.short()
            } else {
                '.'
            }
        })
        .collect();
    found
}
