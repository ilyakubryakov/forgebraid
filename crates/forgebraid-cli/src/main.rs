mod fleetwright;
mod git_tools;
mod hub;
mod moving;
mod selfcmd;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use forgebraid_core::agents::Agent;
use forgebraid_core::create;
use forgebraid_core::git::GitState;
use forgebraid_core::git_ops::{self, DiffScope, PushRequest};
use forgebraid_core::references;
use forgebraid_core::remote::Ownership;
use forgebraid_core::review;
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
    /// Install or inspect the optional Fleetwright integration
    Fleetwright {
        #[command(subcommand)]
        action: fleetwright::Command,
    },
    /// List every project under the projects root
    List {
        /// Scan the active and saved roots separately
        #[arg(long, conflicts_with = "root")]
        all_roots: bool,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        #[arg(long, default_value_t = ScanOptions::default().max_depth)]
        max_depth: usize,
        /// Show projects as a folder tree
        #[arg(long)]
        tree: bool,
        /// Only projects with all these tags
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Open a project folder or a file in the configured editor
    Edit {
        #[arg(value_name = "PATH", default_value = ".")]
        path: PathBuf,
        /// Print the command instead of starting it
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// Set up coding agents in an existing project: instruction files, .gitignore lines,
    /// the Claude Code memory folder; existing files are kept
    Init {
        #[arg(value_name = "PROJECT_DIR", default_value = ".")]
        dir: PathBuf,
        /// Agents to set up: claude, codex, antigravity
        #[arg(long, value_delimiter = ',', default_value = "claude,codex")]
        agents: Vec<String>,
        /// Print what would be written, without writing anything
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// Move a project to the system trash, after showing what would be lost
    Remove {
        #[arg(value_name = "PROJECT_DIR")]
        dir: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Remove it; without this only the plan is printed
        #[arg(long)]
        yes: bool,
        /// The id of the plan you reviewed; needed with --yes when the plan has warnings
        #[arg(long, value_name = "PLAN_ID", requires = "yes")]
        confirm: Option<String>,
        /// Go on when the system hides some of your processes from the process check
        #[arg(long)]
        accept_partial_process_check: bool,
        #[arg(long)]
        json: bool,
    },
    /// Your own project tags: create, colour, assign and remove them
    Tag {
        #[command(subcommand)]
        action: TagAction,
    },
    /// The config file: where it is, what it holds, what is wrong with it
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Find every reference to a project's path (read-only)
    Refs {
        #[arg(value_name = "PROJECT_DIR", default_value = ".")]
        project: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Extra files or folders to search, in addition to the configured ones
        #[arg(long, value_name = "PATH")]
        extra: Vec<PathBuf>,
        /// Also list references from inside the project itself
        #[arg(long)]
        inside: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a project in a group: folder, template, git, agent instruction files
    New {
        /// Path under the projects root, e.g. `group/name`
        path: PathBuf,
        #[arg(long, value_name = "DIR")]
        root: Option<PathBuf>,
        /// Initialise a git repository
        #[arg(long, conflicts_with = "clone")]
        init: bool,
        /// Clone this URL instead of starting empty
        #[arg(long, value_name = "URL")]
        clone: Option<String>,
        /// Starter template: none, rust, python, node, go, c
        #[arg(long, value_name = "TEMPLATE", conflicts_with = "clone")]
        template: Option<String>,
        /// Agents to prepare instruction files for: claude, codex, antigravity
        #[arg(long, value_delimiter = ',', default_value = "claude,codex")]
        agents: Vec<String>,
        /// Add this URL as `origin`, or as `publish` when cloning
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// Print the folders and files that would be created, without creating anything
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// The app as its own project: status, rebuild with tests and rollback
    #[command(name = "self")]
    SelfBuild {
        #[command(subcommand)]
        action: selfcmd::SelfAction,
    },
    /// Cross-review: a second agent reviews the last change read-only, up to three cycles
    Review {
        #[arg(value_name = "PROJECT_DIR", default_value = ".")]
        project: PathBuf,
        /// claude, codex or antigravity
        #[arg(long)]
        reviewer: String,
        /// Review this commit (default: HEAD)
        #[arg(long, conflicts_with_all = ["uncommitted", "base"])]
        commit: Option<String>,
        #[arg(long, conflicts_with = "base")]
        uncommitted: bool,
        /// Review the changes against this branch
        #[arg(long)]
        base: Option<String>,
        /// Name of the review series (default: the branch)
        #[arg(long)]
        series: Option<String>,
        #[arg(long)]
        confirm_work: bool,
        #[arg(long)]
        extra_cycle: bool,
        /// Show past reviews instead of running one
        #[arg(long)]
        history: bool,
    },
    /// Move a project safely: plan, apply, verify, rollback
    Move {
        #[command(subcommand)]
        action: moving::MoveAction,
    },
    /// Git actions on one project; nothing is pushed unless asked
    Git {
        #[arg(long, short = 'p', value_name = "DIR", default_value = ".")]
        project: PathBuf,
        #[command(subcommand)]
        action: GitAction,
    },
    #[command(flatten)]
    Hub(hub::HubCommand),
}

#[derive(Subcommand)]
enum TagAction {
    /// Every tag with its colour and project count, or the tags of one project
    List {
        #[arg(value_name = "PROJECT_DIR")]
        project: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Create a tag
    Create {
        name: String,
        /// red, orange, yellow, green, teal, blue, purple, pink or grey
        #[arg(long)]
        colour: Option<String>,
    },
    /// Change or clear a tag's colour
    Colour {
        name: String,
        colour: Option<String>,
    },
    Rename {
        old: String,
        new: String,
    },
    /// Delete a tag and remove it from every project
    Delete {
        name: String,
    },
    /// Add tags to a project (a missing tag is created)
    Add {
        #[arg(value_name = "PROJECT_DIR")]
        project: PathBuf,
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Remove tags from a project
    Remove {
        #[arg(value_name = "PROJECT_DIR")]
        project: PathBuf,
        #[arg(required = true)]
        tags: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the path of the config file in use
    Path,
    /// Print the settings as TOML (or JSON)
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Report values that would make an action fail; exits with 1 if there are any
    Check,
}

#[derive(Subcommand)]
enum GitAction {
    #[command(flatten)]
    Tools(git_tools::Action),
    /// Show unstaged changes, or staged ones with --staged
    Diff {
        #[arg(long)]
        staged: bool,
    },
    /// Stage paths
    Stage {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Unstage paths, keeping the working tree
    Unstage {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Commit what is staged
    Commit {
        #[arg(long, short)]
        message: String,
    },
    /// Fetch one remote or all of them
    Fetch {
        #[arg(long)]
        remote: Option<String>,
    },
    /// Fast-forward the current branch to its upstream
    Pull,
    /// Push a branch; work remotes need --confirm-work
    Push {
        #[arg(long, default_value = "origin")]
        remote: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        set_upstream: bool,
        #[arg(long)]
        confirm_work: bool,
    },
}

fn main() -> Result<()> {
    forgebraid_core::startup();
    let cli = Cli::parse();
    selfcmd::confirm_start();
    let config_path = cli.config.clone().or_else(Config::default_path);
    let command = match cli.command {
        Command::Config { action } => {
            return config_command(action, config_path, || load_config(cli.config.as_deref()));
        }
        command => command,
    };
    let config = load_config(cli.config.as_deref())?;
    match command {
        Command::Fleetwright { action } => fleetwright::run(action)?,
        Command::Tag { action } => tag_command(action)?,
        Command::Remove {
            dir,
            root,
            yes,
            confirm,
            accept_partial_process_check,
            json,
        } => {
            let mut request = forgebraid_core::remove::RemoveRequest {
                path: dir,
                projects_root: root.or_else(|| config.resolved_projects_root()),
                accept_partial_process_check,
                confirmed: None,
            };
            let reviewed = forgebraid_core::remove::plan(&request, &config);
            let confirmed = match &confirm {
                Some(id) => id == &reviewed.id,
                None => reviewed.warnings.is_empty(),
            };
            let removing = yes && reviewed.blockers.is_empty() && confirmed;
            let plan = if removing {
                request.confirmed = Some(reviewed);
                forgebraid_core::remove::remove(&request, &config)?
            } else {
                reviewed
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                for blocker in &plan.blockers {
                    println!("blocked: {blocker}");
                }
                for warning in &plan.warnings {
                    println!("warning: {warning}");
                }
                if let Some(reason) = plan.partial_process_check {
                    println!("process check incomplete: {reason}");
                }
                if removing {
                    println!("moved {} to the trash", plan.path.display());
                } else if plan.blockers.is_empty() && plan.warnings.is_empty() && confirm.is_none()
                {
                    println!(
                        "{} can be moved to the trash: run again with --yes",
                        plan.path.display()
                    );
                } else if plan.blockers.is_empty() {
                    if confirm.is_some() {
                        println!(
                            "the plan changed since plan {}: review it again",
                            confirm.as_deref().unwrap_or_default()
                        );
                    }
                    println!(
                        "{} can be moved to the trash after reviewing the warnings: run again with --yes --confirm {}",
                        plan.path.display(),
                        plan.id
                    );
                }
            }
            if !plan.blockers.is_empty() || (yes && !removing) {
                std::process::exit(1);
            }
        }
        Command::Init {
            dir,
            agents,
            dry_run,
            json,
        } => {
            let request = create::InitAgents {
                dir,
                agents: parse_agents(&agents)?,
                claude_home: forgebraid_core::hub::AgentHomes::from_env().map(|homes| homes.claude),
            };
            if dry_run {
                let plan = create::init_agents_plan(&request)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    for folder in &plan.folders {
                        println!("folder {}", folder.display());
                    }
                    for file in &plan.files {
                        println!("write  {}", file.display());
                    }
                    for kept in &plan.kept {
                        println!("keep   {}", kept.display());
                    }
                }
            } else {
                let created = create::init_agents(&request)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&created)?);
                } else {
                    for file in &created.files {
                        println!("wrote {}", file.display());
                    }
                    for file in &created.kept {
                        println!("kept existing {}", file.display());
                    }
                    for path in &created.agent_data {
                        println!("agent data {}", path.display());
                    }
                }
            }
        }
        Command::List {
            all_roots,
            root,
            max_depth,
            tree,
            tags,
            json,
        } => {
            let root = root
                .or_else(|| config.resolved_projects_root())
                .context("no projects root: pass --root or set projects_root in the config")?;
            let options = ScanOptions {
                max_depth,
                ..ScanOptions::default()
            };
            let mut roots = vec![root];
            if all_roots {
                for other in config.resolved_additional_roots() {
                    if !roots.contains(&other) {
                        roots.push(other)
                    }
                }
            }
            let known = if !tags.is_empty() {
                Some(match forgebraid_core::tags::default_path() {
                    Some(path) => forgebraid_core::tags::Tags::load(&path)?,
                    None => forgebraid_core::tags::Tags::default(),
                })
            } else {
                None
            };
            let mut results = Vec::new();
            for root in roots {
                let mut catalogue = scan(&root, &config, &options)?;
                if let Some(known) = &known {
                    catalogue
                        .projects
                        .retain(|p| tags.iter().all(|t| known.has(&p.path, t)));
                }
                if json {
                    let mut item = serde_json::to_value(&catalogue)?;
                    if tree {
                        item["tree"] =
                            serde_json::to_value(forgebraid_core::tree::tree(&catalogue))?
                    }
                    results.push(item);
                } else {
                    if all_roots {
                        println!("{}", catalogue.root.display())
                    }
                    let rows = if tree {
                        tree_rows(&catalogue)
                    } else {
                        catalogue.projects.iter().map(row).collect()
                    };
                    print_table(&catalogue, rows);
                }
            }
            if json {
                if all_roots {
                    println!("{}", serde_json::to_string_pretty(&results)?);
                } else {
                    println!("{}", serde_json::to_string_pretty(&results[0])?);
                }
            }
        }
        Command::Edit {
            path,
            dry_run,
            json,
        } => {
            let plan = forgebraid_core::editor::plan(&config, &path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else if dry_run {
                let words: Vec<String> = plan
                    .argv
                    .iter()
                    .map(|word| word.to_string_lossy().into_owned())
                    .collect();
                if cfg!(windows) {
                    println!(
                        "{}",
                        forgebraid_core::args::powershell_command(
                            &plan.dir.to_string_lossy(),
                            &words
                        )
                    );
                } else {
                    println!(
                        "cd -P -- {} && {}",
                        forgebraid_core::args::join(&[plan.dir.to_string_lossy()]),
                        forgebraid_core::args::join(&words)
                    );
                }
            }
            if !dry_run {
                forgebraid_core::editor::spawn(&plan)?;
            }
        }
        Command::Config { .. } => unreachable!("handled before the config is required"),
        Command::Refs {
            project,
            root,
            extra,
            inside,
            json,
        } => {
            let target = forgebraid_core::canonicalize(&project)
                .with_context(|| format!("cannot resolve {}", project.display()))?;
            let projects_root = root
                .or_else(|| config.resolved_projects_root())
                .map(|root| references::absolute(&root));
            let home = forgebraid_core::config::home_dir();
            let mut roots: Vec<PathBuf> = projects_root.iter().cloned().collect();
            roots.extend(config.resolved_reference_roots());
            roots.extend(extra);
            let written: Vec<PathBuf> = projects_root.iter().chain(home.iter()).cloned().collect();
            let report = references::find(&references::Search {
                aliases: references::aliases_of(&target, &written),
                target,
                roots,
                projects_root,
                home,
                include_inside: inside,
            });
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for reference in &report.references {
                    let tag = match reference.kind {
                        references::Kind::History => " [history]",
                        references::Kind::Inside => " [inside]",
                        references::Kind::Text => "",
                        references::Kind::Unsupported => " [unsupported encoding]",
                    };
                    let tag = if reference.form == references::Form::RootRelative {
                        format!("{tag} [possible]")
                    } else {
                        tag.to_owned()
                    };
                    println!(
                        "{}:{}:{}{tag}  {}",
                        reference.file.display(),
                        reference.line,
                        reference.column,
                        reference.excerpt
                    );
                }
                eprintln!(
                    "{} references in {} files scanned",
                    report.references.len(),
                    report.files_scanned
                );
                for path in &report.unreadable {
                    eprintln!("warning: cannot read {}", path.display());
                }
                for path in &report.skipped_large {
                    eprintln!("warning: skipped large file {}", path.display());
                }
            }
        }
        Command::Git { project, action } => run_git(&project, &config, action)?,
        Command::Move { action } => moving::run(action, &config)?,
        Command::Review {
            project,
            reviewer,
            commit,
            uncommitted,
            base,
            series,
            confirm_work,
            extra_cycle,
            history,
        } => {
            let store = Config::state_dir()
                .context("cannot find a state folder")?
                .join("reviews");
            if history {
                let project = forgebraid_core::canonicalize(&project)?;
                for record in review::history(&store, &project) {
                    println!(
                        "{}  cycle {} ({})  {:?}  {}  {}",
                        record.id,
                        record.cycle,
                        record.series,
                        record.reviewer,
                        record.target.describe(),
                        record.report.display()
                    );
                }
                return Ok(());
            }
            let reviewer = match reviewer.as_str() {
                "claude" => Agent::ClaudeCode,
                "codex" => Agent::Codex,
                "antigravity" => Agent::Antigravity,
                other => anyhow::bail!("unknown reviewer {other}"),
            };
            let target = match (commit, uncommitted, base) {
                (Some(sha), _, _) => review::Target::Commit(sha),
                (None, true, _) => review::Target::Uncommitted,
                (None, false, Some(branch)) => review::Target::Base(branch),
                (None, false, None) => review::Target::Commit("HEAD".into()),
            };
            let record = review::run(
                &review::ReviewRequest {
                    project,
                    reviewer,
                    target,
                    series,
                    program: None,
                    store,
                    confirm_work,
                    allow_extra_cycle: extra_cycle,
                },
                &config,
            )?;
            println!(
                "cycle {} of {} in series {}: {:?}",
                record.cycle,
                review::MAX_CYCLES,
                record.series,
                record.outcome
            );
            print!(
                "{}",
                std::fs::read_to_string(&record.report).unwrap_or_default()
            );
            println!("\nreport: {}", record.report.display());
            if record.outcome == review::Outcome::Failed {
                anyhow::bail!("the review did not finish");
            }
        }
        Command::SelfBuild { action } => selfcmd::run(action, &config)?,
        Command::New {
            path,
            root,
            init,
            clone,
            template,
            agents,
            remote,
            dry_run,
            json,
        } => {
            let root = root
                .or_else(|| config.resolved_projects_root())
                .context("no projects root: pass --root or set projects_root in the config")?;
            let agents = parse_agents(&agents)?;
            let template = parse_template(template.as_deref())?;
            let source = match (clone, init) {
                (Some(url), _) => create::Source::Clone(url),
                (None, true) => create::Source::Init,
                (None, false) => create::Source::Empty,
            };
            let request = create::NewProject {
                root,
                relative: path,
                source,
                agents,
                remote,
                claude_home: forgebraid_core::hub::AgentHomes::from_env().map(|homes| homes.claude),
            };
            if dry_run {
                let plan = create::plan_with_template(&request, template)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    println!("would create {}", plan.path.display());
                    for step in &plan.git {
                        println!("git: {step}");
                    }
                    for folder in &plan.folders {
                        println!("folder {}", folder.display());
                    }
                    for file in &plan.files {
                        println!("file   {}", file.display());
                    }
                    for kept in &plan.kept {
                        println!("keep existing {}", kept.display());
                    }
                }
                return Ok(());
            }
            let created = create::create_with_template(&request, template)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&created)?);
            } else {
                println!("created {}", created.path.display());
                if let Some(git) = &created.git {
                    println!("git: {git}");
                }
                for file in &created.files {
                    println!("wrote {}", file.display());
                }
                for file in &created.kept {
                    println!("kept existing {}", file.display());
                }
                for path in &created.agent_data {
                    println!("agent data {}", path.display());
                }
            }
        }
        Command::Hub(command) => hub::run(command, &config)?,
    }
    Ok(())
}

fn parse_agents(names: &[String]) -> Result<Vec<Agent>> {
    names
        .iter()
        .filter(|name| !name.is_empty() && name.as_str() != "none")
        .map(|name| match name.as_str() {
            "claude" => Ok(Agent::ClaudeCode),
            "codex" => Ok(Agent::Codex),
            "antigravity" => Ok(Agent::Antigravity),
            other => anyhow::bail!("unknown agent {other}"),
        })
        .collect()
}

fn parse_template(name: Option<&str>) -> Result<create::Template> {
    match name {
        None => Ok(create::Template::None),
        Some(name) => create::Template::parse(name).with_context(|| {
            let names: Vec<&str> = create::Template::ALL
                .iter()
                .map(|template| template.id())
                .collect();
            format!("unknown template {name}; use one of {}", names.join(", "))
        }),
    }
}

fn tag_command(action: TagAction) -> Result<()> {
    use forgebraid_core::tags::{self, Colour, Tags};
    let path = tags::default_path()
        .context("cannot find the config folder: set XDG_CONFIG_HOME or HOME")?;
    let colour = |name: Option<String>| -> Result<Option<Colour>> {
        name.map(|name| {
            Colour::parse(&name).with_context(|| {
                let names: Vec<&str> = Colour::ALL.iter().map(|colour| colour.name()).collect();
                format!("unknown colour {name}; use one of {}", names.join(", "))
            })
        })
        .transpose()
    };
    let project = |dir: &std::path::Path| {
        forgebraid_core::canonicalize(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))
    };
    match action {
        TagAction::List { project: dir, json } => {
            let known = Tags::load(&path)?;
            match dir {
                Some(dir) => {
                    let dir = project(&dir)?;
                    let names = known.of(&dir);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&names)?);
                    } else {
                        for name in names {
                            println!("{name}");
                        }
                    }
                }
                None if json => println!("{}", serde_json::to_string_pretty(&known)?),
                None => {
                    let counts = known.counts();
                    for (name, tag) in &known.tags {
                        let colour = tag.colour.map(Colour::name).unwrap_or("-");
                        println!(
                            "{name}  {colour}  {}",
                            counts.get(name.as_str()).unwrap_or(&0)
                        );
                    }
                    for missing in known.missing_projects() {
                        eprintln!("warning: tagged project not found: {missing}");
                    }
                }
            }
        }
        TagAction::Create {
            name,
            colour: chosen,
        } => {
            let chosen = colour(chosen)?;
            tags::update(&path, |known| known.create(&name, chosen))?;
        }
        TagAction::Colour {
            name,
            colour: chosen,
        } => {
            let chosen = colour(chosen)?;
            tags::update(&path, |known| known.set_colour(&name, chosen))?;
        }
        TagAction::Rename { old, new } => {
            tags::update(&path, |known| known.rename(&old, &new))?;
        }
        TagAction::Delete { name } => {
            tags::update(&path, |known| known.delete(&name))?;
        }
        TagAction::Add {
            project: dir,
            tags: names,
        } => {
            let dir = project(&dir)?;
            tags::update(&path, |known| {
                names.iter().try_for_each(|name| known.assign(&dir, name))
            })?;
        }
        TagAction::Remove {
            project: dir,
            tags: names,
        } => {
            let dir = project(&dir)?;
            tags::update(&path, |known| {
                names.iter().try_for_each(|name| known.unassign(&dir, name))
            })?;
        }
    }
    Ok(())
}

fn config_command(
    action: ConfigAction,
    path: Option<PathBuf>,
    load: impl FnOnce() -> Result<Config>,
) -> Result<()> {
    match action {
        ConfigAction::Path => match path {
            Some(path) => println!("{}", path.display()),
            None => anyhow::bail!("cannot find the config folder: set XDG_CONFIG_HOME or HOME"),
        },
        ConfigAction::Show { json } => {
            let config = load()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&config)?);
            } else {
                print!("{}", toml::to_string(&config)?);
            }
        }
        ConfigAction::Check => {
            let problems: Vec<String> = match load() {
                Ok(config) => config
                    .problems()
                    .into_iter()
                    .map(|problem| format!("{}: {}", problem.key, problem.message))
                    .collect(),
                Err(error) => vec![error.to_string()],
            };
            for problem in &problems {
                println!("{problem}");
            }
            if !problems.is_empty() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn run_git(project: &std::path::Path, config: &Config, action: GitAction) -> Result<()> {
    match action {
        GitAction::Tools(action) => git_tools::run(project, config, action)?,
        GitAction::Diff { staged } => {
            let scope = if staged {
                DiffScope::Staged
            } else {
                DiffScope::Unstaged
            };
            print!("{}", git_ops::diff(project, scope)?);
        }
        GitAction::Stage { paths } => git_ops::stage(project, &paths)?,
        GitAction::Unstage { paths } => git_ops::unstage(project, &paths)?,
        GitAction::Commit { message } => println!("{}", git_ops::commit(project, &message)?),
        GitAction::Fetch { remote } => git_ops::fetch(project, remote.as_deref())?,
        GitAction::Pull => git_ops::pull_ff_only(project)?,
        GitAction::Push {
            remote,
            branch,
            set_upstream,
            confirm_work,
        } => git_ops::push(
            project,
            config,
            &PushRequest {
                remote: &remote,
                branch: branch.as_deref(),
                set_upstream,
                confirm_work,
            },
        )?,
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

fn tree_rows(catalogue: &Catalogue) -> Vec<[String; 5]> {
    fn walk(
        catalogue: &Catalogue,
        nodes: &[forgebraid_core::tree::Node],
        depth: usize,
        rows: &mut Vec<[String; 5]>,
    ) {
        use forgebraid_core::tree::NodeKind;
        for node in nodes {
            let indent = "  ".repeat(depth);
            let mut cells = match node.kind {
                NodeKind::Project(index) => row(&catalogue.projects[index]),
                NodeKind::Group(_) | NodeKind::Folder => [
                    String::new(),
                    String::new(),
                    format!("{} projects", node.projects),
                    String::new(),
                    String::new(),
                ],
            };
            cells[0] = match node.kind {
                NodeKind::Project(_) => format!("{indent}{}", node.name),
                NodeKind::Group(_) => format!("{indent}{}/ (group)", node.name),
                NodeKind::Folder => format!("{indent}{}/", node.name),
            };
            rows.push(cells);
            walk(catalogue, &node.children, depth + 1, rows);
        }
    }
    let mut rows = Vec::new();
    walk(
        catalogue,
        &forgebraid_core::tree::tree(catalogue),
        0,
        &mut rows,
    );
    rows
}

fn print_table(catalogue: &Catalogue, rows: Vec<[String; 5]>) {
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
        _ if status.upstream_gone() => parts.push("upstream gone".into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_new_parses_template_with_init_and_rejects_clone_conflict() {
        let cli = Cli::try_parse_from([
            "fbraid",
            "new",
            "group/demo",
            "--init",
            "--template",
            "rust",
        ])
        .unwrap();
        let Command::New {
            path,
            init,
            clone,
            template,
            ..
        } = cli.command
        else {
            panic!("expected new subcommand");
        };
        assert_eq!(path, PathBuf::from("group/demo"));
        assert!(init);
        assert!(clone.is_none());
        assert_eq!(
            parse_template(template.as_deref()).unwrap(),
            create::Template::Rust
        );

        let empty_cli = Cli::try_parse_from(["fbraid", "new", "demo", "--template", "py"]).unwrap();
        let Command::New { init, template, .. } = empty_cli.command else {
            panic!("expected new subcommand");
        };
        assert!(!init);
        assert_eq!(
            parse_template(template.as_deref()).unwrap(),
            create::Template::Python
        );

        assert!(
            Cli::try_parse_from([
                "fbraid",
                "new",
                "demo",
                "--clone",
                "https://example.invalid/team/repo.git",
                "--template",
                "rust",
            ])
            .is_err()
        );

        assert_eq!(parse_template(None).unwrap(), create::Template::None);
        let error = parse_template(Some("unknown")).unwrap_err().to_string();
        assert!(error.contains("rust"));
        assert!(error.contains("python"));
    }
}
