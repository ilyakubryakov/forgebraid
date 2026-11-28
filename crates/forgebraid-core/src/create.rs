use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::agents::Agent;
use crate::git::{self, GitError};
use crate::hub::claude;
use crate::lossy;

const MEMORY_INDEX: &str = "MEMORY.md";
const MEMORY_TEMPLATE: &str = "# Memory\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Empty,
    Init,
    Clone(String),
}

#[derive(Debug, Clone)]
pub struct NewProject {
    pub root: PathBuf,
    pub relative: PathBuf,
    pub source: Source,
    pub agents: Vec<Agent>,
    pub remote: Option<String>,
    pub claude_home: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    pub git: Vec<String>,
    #[serde(serialize_with = "lossy::paths")]
    pub folders: Vec<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub files: Vec<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub kept: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub struct Created {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    #[serde(serialize_with = "lossy::paths")]
    pub files: Vec<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub kept: Vec<PathBuf>,
    pub git: Option<String>,
    #[serde(serialize_with = "lossy::paths")]
    pub agent_data: Vec<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("{0} must be a relative path inside the projects root, without `..`")]
    BadPath(PathBuf),
    #[error("{0} already exists")]
    Exists(PathBuf),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("a remote needs git: use --init or --clone")]
    RemoteWithoutGit,
}

pub fn plan_files(name: &str, agents: &[Agent]) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    if agents.is_empty() {
        return files;
    }
    files.push((PathBuf::from("AGENTS.md"), agents_template(name)));
    if agents.contains(&Agent::ClaudeCode) {
        files.push((PathBuf::from("CLAUDE.md"), "@AGENTS.md\n".to_owned()));
    }
    files.push((
        PathBuf::from(".gitignore"),
        "CLAUDE.local.md\nAGENTS.override.md\n".to_owned(),
    ));
    files
}

fn agents_template(name: &str) -> String {
    format!(
        "# AGENTS.md\n\n\
         Instructions for coding agents working on {name}. `CLAUDE.md` imports this file, so\n\
         there is one source of truth.\n\n\
         ## The project\n\n\
         Describe what {name} is and who it is for.\n\n\
         ## Code\n\n\
         Languages, layout, conventions.\n\n\
         ## Commands\n\n\
         How to build, test and lint.\n\n\
         ## Personal layer\n\n\
         Personal instructions live outside git: `CLAUDE.local.md` and `AGENTS.override.md`\n\
         are ignored. An `AGENTS.override.md` must tell the agent to read this file first.\n"
    )
}

fn validate(request: &NewProject) -> Result<(PathBuf, String), CreateError> {
    if request.relative.as_os_str().is_empty()
        || request
            .relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(CreateError::BadPath(request.relative.clone()));
    }
    if request.remote.is_some() && request.source == Source::Empty {
        return Err(CreateError::RemoteWithoutGit);
    }
    let path = request.root.join(&request.relative);
    if path.symlink_metadata().is_ok() {
        return Err(CreateError::Exists(path));
    }
    let name = request
        .relative
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok((path, name))
}

pub fn plan(request: &NewProject) -> Result<Plan, CreateError> {
    let (path, name) = validate(request)?;
    let mut plan = Plan {
        path: path.clone(),
        folders: missing_parents(&path),
        ..Plan::default()
    };
    plan.folders.push(path.clone());
    match &request.source {
        Source::Clone(url) => plan
            .git
            .push(format!("clone {}", crate::remote::redact_url(url))),
        Source::Init => plan.git.push("init".into()),
        Source::Empty => {}
    }
    if let Some(url) = &request.remote {
        plan.git.push(format!(
            "remote add origin {}",
            crate::remote::redact_url(url)
        ));
    }
    plan.files.extend(
        plan_files(&name, &request.agents)
            .into_iter()
            .map(|(file, _)| path.join(file)),
    );
    if let Some(memory) = claude_memory_dir(request, &path) {
        if memory.symlink_metadata().is_ok() {
            plan.kept.push(memory);
        } else {
            plan.folders.extend(missing_parents(&memory));
            plan.folders.push(memory.clone());
            plan.files.push(memory.join(MEMORY_INDEX));
        }
    }
    Ok(plan)
}

pub fn create(request: &NewProject) -> Result<Created, CreateError> {
    let (path, name) = validate(request)?;
    let created_parents = missing_parents(&path);
    let result = build(request, &path, &name);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&path);
        for dir in created_parents.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
    result
}

fn claude_memory_dir(request: &NewProject, path: &Path) -> Option<PathBuf> {
    memory_dir_for(request.claude_home.as_deref(), &request.agents, path)
}

fn memory_dir_for(claude_home: Option<&Path>, agents: &[Agent], path: &Path) -> Option<PathBuf> {
    let home = claude_home?;
    if !agents.contains(&Agent::ClaudeCode) {
        return None;
    }
    Some(
        home.join("projects")
            .join(claude::slug(&resolved(path)))
            .join("memory"),
    )
}

fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = crate::platform::canonicalize(existing) {
            return rest.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => return absolute,
        }
    }
}

fn create_memory(dir: &Path) -> Result<PathBuf, CreateError> {
    let created_dirs = missing_parents(dir);
    let dir_was_missing = dir.symlink_metadata().is_err();
    let index = dir.join(MEMORY_INDEX);
    let mut wrote_index = false;
    let result = std::fs::create_dir_all(dir)
        .map_err(|source| CreateError::Io {
            path: dir.to_owned(),
            source,
        })
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&index)
                .and_then(|mut file| {
                    wrote_index = true;
                    std::io::Write::write_all(&mut file, MEMORY_TEMPLATE.as_bytes())
                })
                .map_err(|source| CreateError::Io {
                    path: index.clone(),
                    source,
                })
        });
    if result.is_err() {
        // Only what this call created is removed: an index another process wrote in
        // the meantime, or a folder that already existed, stays.
        if wrote_index {
            let _ = std::fs::remove_file(&index);
        }
        if dir_was_missing {
            let _ = std::fs::remove_dir(dir);
        }
        for created in created_dirs.iter().rev() {
            let _ = std::fs::remove_dir(created);
        }
    }
    result.map(|()| index)
}

fn missing_parents(path: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir.exists() {
            break;
        }
        missing.push(dir.to_owned());
        current = dir.parent();
    }
    missing.reverse();
    missing
}

fn build(request: &NewProject, path: &Path, name: &str) -> Result<Created, CreateError> {
    let io = |path: &Path| {
        let path = path.to_owned();
        move |source| CreateError::Io { path, source }
    };
    let mut created = Created {
        path: path.to_owned(),
        ..Created::default()
    };
    match &request.source {
        Source::Clone(url) => {
            let parent = path.parent().unwrap_or(Path::new("/"));
            std::fs::create_dir_all(parent).map_err(io(parent))?;
            let mut command = git::command(parent);
            command.args(["clone", "--quiet", "--", url]).arg(path);
            run(command, "clone")?;
            created.git = Some(format!("cloned {}", crate::remote::redact_url(url)));
        }
        Source::Init => {
            std::fs::create_dir_all(path).map_err(io(path))?;
            run(
                {
                    let mut command = git::command(path);
                    command.args(["init", "--quiet"]);
                    command
                },
                "init",
            )?;
            created.git = Some("initialised".into());
        }
        Source::Empty => std::fs::create_dir_all(path).map_err(io(path))?,
    }
    for (file, text) in plan_files(name, &request.agents) {
        let target = path.join(&file);
        if target.symlink_metadata().is_ok() {
            if file == Path::new(".gitignore") {
                append_missing_lines(&target, &text).map_err(io(&target))?;
                created.files.push(file);
            } else {
                created.kept.push(file);
            }
            continue;
        }
        std::fs::write(&target, text).map_err(io(&target))?;
        created.files.push(file);
    }
    if let Some(url) = &request.remote {
        let mut command = git::command(path);
        command.args(["remote", "add", "origin", url]);
        run(command, "remote add")?;
    }
    if let Some(memory) = claude_memory_dir(request, path) {
        if memory.symlink_metadata().is_ok() {
            created.kept.push(memory);
        } else {
            created.agent_data.push(create_memory(&memory)?);
        }
    }
    Ok(created)
}

/// Setting up agents in an existing project: instruction files that are missing, the
/// personal-layer lines in `.gitignore` and the Claude Code memory folder. Nothing that
/// exists is replaced; nothing is committed.
#[derive(Debug, Clone)]
pub struct InitAgents {
    pub dir: PathBuf,
    pub agents: Vec<Agent>,
    pub claude_home: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum InitError {
    #[error("{0} is not a folder")]
    NotAFolder(PathBuf),
    #[error("choose at least one agent")]
    NoAgents,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn init_checks(request: &InitAgents) -> Result<(PathBuf, String), InitError> {
    if request.agents.is_empty() {
        return Err(InitError::NoAgents);
    }
    if !request.dir.is_dir() {
        return Err(InitError::NotAFolder(request.dir.clone()));
    }
    let dir = std::path::absolute(&request.dir).unwrap_or_else(|_| request.dir.clone());
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok((dir, name))
}

/// What `init_agents` would do: files to write, `.gitignore` to extend, files kept.
pub fn init_agents_plan(request: &InitAgents) -> Result<Plan, InitError> {
    let (dir, name) = init_checks(request)?;
    let mut plan = Plan {
        path: dir.clone(),
        ..Plan::default()
    };
    for (file, text) in plan_files(&name, &request.agents) {
        let target = dir.join(&file);
        match target.symlink_metadata() {
            Ok(_) if file == Path::new(".gitignore") => {
                let current = std::fs::read_to_string(&target).unwrap_or_default();
                let existing: Vec<&str> = current.lines().map(str::trim).collect();
                if text.lines().any(|line| !existing.contains(&line.trim())) {
                    plan.files.push(target);
                } else {
                    plan.kept.push(target);
                }
            }
            Ok(_) => plan.kept.push(target),
            Err(_) => plan.files.push(target),
        }
    }
    if let Some(memory) = memory_dir_for(
        request.claude_home.as_deref(),
        &request.agents,
        &resolved(&dir),
    ) {
        if memory.symlink_metadata().is_ok() {
            plan.kept.push(memory);
        } else {
            plan.folders.extend(missing_parents(&memory));
            plan.folders.push(memory.clone());
            plan.files.push(memory.join(MEMORY_INDEX));
        }
    }
    Ok(plan)
}

pub fn init_agents(request: &InitAgents) -> Result<Created, InitError> {
    let (dir, name) = init_checks(request)?;
    let io = |path: &Path| {
        let path = path.to_owned();
        move |source| InitError::Io { path, source }
    };
    let mut created = Created {
        path: dir.clone(),
        ..Created::default()
    };
    for (file, text) in plan_files(&name, &request.agents) {
        let target = dir.join(&file);
        if target.symlink_metadata().is_ok() {
            if file == Path::new(".gitignore") {
                append_missing_lines(&target, &text).map_err(io(&target))?;
                created.files.push(file);
            } else {
                created.kept.push(file);
            }
            continue;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut out| std::io::Write::write_all(&mut out, text.as_bytes()))
            .map_err(io(&target))?;
        created.files.push(file);
    }
    if let Some(memory) = memory_dir_for(
        request.claude_home.as_deref(),
        &request.agents,
        &resolved(&dir),
    ) {
        if memory.symlink_metadata().is_ok() {
            created.kept.push(memory);
        } else {
            created
                .agent_data
                .push(create_memory(&memory).map_err(|error| match error {
                    CreateError::Io { path, source } => InitError::Io { path, source },
                    other => InitError::Io {
                        path: memory.clone(),
                        source: std::io::Error::other(other.to_string()),
                    },
                })?);
        }
    }
    Ok(created)
}

/// A project with no agent instruction files and no Claude Code project folder: no agent
/// has been set up or run there (sessions of other agents are not looked up here).
pub fn without_agents(project: &crate::Project, claude_home: Option<&Path>) -> bool {
    project.agents.is_empty()
        && claude_home.is_none_or(|home| {
            !home
                .join("projects")
                .join(claude::slug(&project.path))
                .is_dir()
        })
}

fn append_missing_lines(path: &Path, text: &str) -> std::io::Result<()> {
    let mut current = std::fs::read_to_string(path)?;
    let existing: Vec<&str> = current.lines().map(str::trim).collect();
    let missing: Vec<&str> = text
        .lines()
        .filter(|line| !existing.contains(&line.trim()))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !current.is_empty() && !current.ends_with('\n') {
        current.push('\n');
    }
    for line in missing {
        current.push_str(line);
        current.push('\n');
    }
    std::fs::write(path, current)
}

fn run(command: std::process::Command, what: &str) -> Result<(), GitError> {
    let output = git::output_with_timeout(command, std::time::Duration::from_secs(600))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(GitError::Failed {
            args: what.to_owned(),
            stderr: crate::remote::redact_url(String::from_utf8_lossy(&output.stderr).trim()),
        })
    }
}
