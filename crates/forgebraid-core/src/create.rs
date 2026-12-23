use std::fmt;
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    #[default]
    None,
    Rust,
    Python,
    Node,
    Go,
    C,
}

impl Template {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Rust,
        Self::Python,
        Self::Node,
        Self::Go,
        Self::C,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Node => "node",
            Self::Go => "go",
            Self::C => "c",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::Node => "Node.js",
            Self::Go => "Go",
            Self::C => "C",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::None => "No starter build or source files",
            Self::Rust => "Cargo.toml, src/main.rs, .gitignore",
            Self::Python => "pyproject.toml, src/<package>/, .gitignore",
            Self::Node => "package.json, src/index.js, .gitignore",
            Self::Go => "go.mod, main.go, .gitignore",
            Self::C => "Makefile, src/main.c, .gitignore",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "rust" | "rs" => Some(Self::Rust),
            "python" | "py" => Some(Self::Python),
            "node" | "nodejs" | "js" => Some(Self::Node),
            "go" | "golang" => Some(Self::Go),
            "c" => Some(Self::C),
            _ => None,
        }
    }
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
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
    #[error("project templates cannot be used with --clone")]
    TemplateWithClone,
}

pub fn template_files(name: &str, template: Template) -> Vec<(PathBuf, String)> {
    let slug = package_slug(name);
    let display = escaped_display(name, &slug);
    match template {
        Template::None => Vec::new(),
        Template::Rust => vec![
            (
                PathBuf::from("Cargo.toml"),
                format!(
                    "[package]\n\
                     name = \"{slug}\"\n\
                     version = \"0.1.0\"\n\
                     edition = \"2024\"\n"
                ),
            ),
            (
                PathBuf::from("src").join("main.rs"),
                format!(
                    "fn main() {{\n\
                     \x20   println!(\"{{}}\", \"Hello from {display}\");\n\
                     }}\n"
                ),
            ),
            (PathBuf::from(".gitignore"), "/target/\n".to_owned()),
        ],
        Template::Python => {
            let package = python_package(&slug);
            vec![
                (
                    PathBuf::from("pyproject.toml"),
                    format!(
                        "[project]\n\
                         name = \"{slug}\"\n\
                         version = \"0.1.0\"\n\
                         requires-python = \">=3.11\"\n"
                    ),
                ),
                (
                    PathBuf::from("src").join(&package).join("__init__.py"),
                    format!("\"\"\"{display} package.\"\"\"\n"),
                ),
                (
                    PathBuf::from("src").join(&package).join("__main__.py"),
                    format!(
                        "def main() -> None:\n\
                         \x20   print(\"Hello from {display}\")\n\n\n\
                         if __name__ == \"__main__\":\n\
                         \x20   main()\n"
                    ),
                ),
                (
                    PathBuf::from(".gitignore"),
                    "__pycache__/\n*.py[cod]\n.venv/\n".to_owned(),
                ),
            ]
        }
        Template::Node => vec![
            (
                PathBuf::from("package.json"),
                format!(
                    "{{\n\
                     \x20 \"name\": \"{slug}\",\n\
                     \x20 \"version\": \"0.1.0\",\n\
                     \x20 \"private\": true,\n\
                     \x20 \"type\": \"module\",\n\
                     \x20 \"scripts\": {{\n\
                     \x20   \"start\": \"node src/index.js\"\n\
                     \x20 }}\n\
                     }}\n"
                ),
            ),
            (
                PathBuf::from("src").join("index.js"),
                format!("console.log(\"Hello from {display}\");\n"),
            ),
            (PathBuf::from(".gitignore"), "node_modules/\n".to_owned()),
        ],
        Template::Go => vec![
            (
                PathBuf::from("go.mod"),
                format!("module {slug}\n\ngo 1.22\n"),
            ),
            (
                PathBuf::from("main.go"),
                format!(
                    "package main\n\n\
                     import \"fmt\"\n\n\
                     func main() {{\n\
                     \tfmt.Println(\"Hello from {display}\")\n\
                     }}\n"
                ),
            ),
            (PathBuf::from(".gitignore"), "bin/\n".to_owned()),
        ],
        Template::C => vec![
            (
                PathBuf::from("Makefile"),
                format!(
                    "CC ?= cc\n\
                     CFLAGS ?= -Wall -Wextra -std=c11\n\
                     TARGET := build/{slug}\n\n\
                     .PHONY: all clean\n\n\
                     all: $(TARGET)\n\n\
                     $(TARGET): src/main.c\n\
                     \tmkdir -p build\n\
                     \t$(CC) $(CFLAGS) -o $@ $<\n\n\
                     clean:\n\
                     \trm -rf build\n"
                ),
            ),
            (
                PathBuf::from("src").join("main.c"),
                format!(
                    "#include <stdio.h>\n\n\
                     int main(void) {{\n\
                     \x20   puts(\"Hello from {display}\");\n\
                     \x20   return 0;\n\
                     }}\n"
                ),
            ),
            (PathBuf::from(".gitignore"), "build/\n".to_owned()),
        ],
    }
}

pub fn plan_project_files(
    name: &str,
    agents: &[Agent],
    template: Template,
) -> Vec<(PathBuf, String)> {
    let mut files = template_files(name, template);
    for (path, content) in plan_files(name, agents) {
        if path == Path::new(".gitignore")
            && let Some((_, existing)) = files.iter_mut().find(|(file, _)| *file == path)
        {
            merge_lines(existing, &content);
            continue;
        }
        if !files.iter().any(|(file, _)| *file == path) {
            files.push((path, content));
        }
    }
    files
}

fn package_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "app".to_owned()
    } else if slug.as_bytes()[0].is_ascii_digit() {
        format!("app-{slug}")
    } else {
        slug
    }
}

fn python_package(slug: &str) -> String {
    let ident = slug.replace('-', "_");
    const KEYWORDS: &[&str] = &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "false", "finally", "for", "from", "global", "if", "import",
        "in", "is", "lambda", "none", "nonlocal", "not", "or", "pass", "raise", "return", "true",
        "try", "while", "with", "yield",
    ];
    if KEYWORDS.contains(&ident.as_str()) {
        format!("{ident}_pkg")
    } else {
        ident
    }
}

fn escaped_display(name: &str, fallback: &str) -> String {
    let cleaned: String = name.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    let source = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let mut out = String::with_capacity(source.len());
    for ch in source.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

fn merge_lines(target: &mut String, extra: &str) {
    let existing: Vec<String> = target.lines().map(|line| line.trim().to_owned()).collect();
    let missing: Vec<&str> = extra
        .lines()
        .filter(|line| !existing.iter().any(|item| item == line.trim()))
        .collect();
    if missing.is_empty() {
        return;
    }
    if !target.is_empty() && !target.ends_with('\n') {
        target.push('\n');
    }
    for line in missing {
        target.push_str(line);
        target.push('\n');
    }
}

fn relative_dirs(files: &[(PathBuf, String)]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for (file, _) in files {
        let mut current = PathBuf::new();
        let Some(parent) = file.parent() else {
            continue;
        };
        for component in parent.components() {
            if let Component::Normal(part) = component {
                current.push(part);
                if !dirs.contains(&current) {
                    dirs.push(current.clone());
                }
            }
        }
    }
    dirs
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

fn validate_with_template(
    request: &NewProject,
    template: Template,
) -> Result<(PathBuf, String), CreateError> {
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
    if template != Template::None && matches!(request.source, Source::Clone(_)) {
        return Err(CreateError::TemplateWithClone);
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

fn remote_name(source: &Source) -> &'static str {
    if matches!(source, Source::Clone(_)) {
        "publish"
    } else {
        "origin"
    }
}

pub fn plan(request: &NewProject) -> Result<Plan, CreateError> {
    plan_with_template(request, Template::None)
}

pub fn plan_with_template(request: &NewProject, template: Template) -> Result<Plan, CreateError> {
    let (path, name) = validate_with_template(request, template)?;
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
            "remote add {} {}",
            remote_name(&request.source),
            crate::remote::redact_url(url)
        ));
    }
    let planned_files = plan_project_files(&name, &request.agents, template);
    plan.folders.extend(
        relative_dirs(&planned_files)
            .into_iter()
            .map(|dir| path.join(dir)),
    );
    plan.files
        .extend(planned_files.into_iter().map(|(file, _)| path.join(file)));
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
    create_with_template(request, Template::None)
}

pub fn create_with_template(
    request: &NewProject,
    template: Template,
) -> Result<Created, CreateError> {
    let (path, name) = validate_with_template(request, template)?;
    let mut created_dirs = CreatedDirs::default();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    created_dirs.prepare(parent)?;
    let parent = std::path::absolute(parent).map_err(|source| CreateError::Io {
        path: parent.to_owned(),
        source,
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".forgebraid-new-")
        .tempdir_in(&parent)
        .map_err(|source| CreateError::Io {
            path: parent.clone(),
            source,
        })?;
    let pending = staging.path().join("project");
    let mut created = build_with_template(request, template, &pending, &name, &parent)?;
    created.path = path.clone();
    if path.symlink_metadata().is_ok() {
        return Err(CreateError::Exists(path));
    }
    let mut index_identity = None;
    if let Some(memory) = claude_memory_dir(request, &path) {
        if memory.symlink_metadata().is_ok() {
            created.kept.push(memory);
        } else {
            let index = create_memory(&memory, &mut created_dirs)?;
            index_identity = crate::file_identity(&index);
            created.agent_data.push(index);
        }
    }
    publish(&pending, path, &created, index_identity)?;
    created_dirs.0.clear();
    Ok(created)
}

fn publish(
    pending: &Path,
    path: PathBuf,
    created: &Created,
    index_identity: Option<crate::FileIdentity>,
) -> Result<(), CreateError> {
    // Only the private staging tree may be removed recursively. A concurrent
    // creator owns the destination, even if its directory is still empty.
    if let Err(source) = crate::platform::rename_noreplace(pending, &path) {
        if let (Some(id), Some(index)) = (index_identity, created.agent_data.first())
            && crate::file_identity(index) == Some(id)
            && crate::atomic::read_regular_limited(index, MEMORY_TEMPLATE.len() as u64)
                .is_ok_and(|bytes| bytes == MEMORY_TEMPLATE.as_bytes())
        {
            let _ = std::fs::remove_file(index);
        }
        return Err(if source.kind() == std::io::ErrorKind::AlreadyExists {
            CreateError::Exists(path)
        } else {
            CreateError::Io { path, source }
        });
    }
    Ok(())
}

#[derive(Default)]
struct CreatedDirs(Vec<(PathBuf, crate::FileIdentity)>);

impl CreatedDirs {
    fn prepare(&mut self, dir: &Path) -> Result<(), CreateError> {
        for path in missing_dirs(Some(dir)) {
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    if let Some(id) = crate::file_identity(&path) {
                        self.0.push((path, id));
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
                Err(source) => return Err(CreateError::Io { path, source }),
            }
        }
        Ok(())
    }
}

impl Drop for CreatedDirs {
    fn drop(&mut self) {
        for (dir, id) in self.0.iter().rev() {
            if crate::file_identity(dir) == Some(*id) {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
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

fn create_memory(dir: &Path, created: &mut CreatedDirs) -> Result<PathBuf, CreateError> {
    created.prepare(dir)?;
    let index = dir.join(MEMORY_INDEX);
    crate::atomic::write_atomically(&index, MEMORY_TEMPLATE.as_bytes(), None, None).map_err(
        |error| CreateError::Io {
            path: index.clone(),
            source: write_error(error),
        },
    )?;
    Ok(index)
}

fn write_error(error: crate::atomic::WriteError) -> std::io::Error {
    match error {
        crate::atomic::WriteError::Io(error) => error,
        crate::atomic::WriteError::Changed => std::io::Error::other("file changed during setup"),
    }
}

fn missing_parents(path: &Path) -> Vec<PathBuf> {
    missing_dirs(path.parent())
}

fn missing_dirs(mut current: Option<&Path>) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    while let Some(dir) = current {
        if dir.as_os_str().is_empty() || dir.exists() {
            break;
        }
        missing.push(dir.to_owned());
        current = dir.parent();
    }
    missing.reverse();
    missing
}

fn ensure_relative_dir(root: &Path, relative: &Path) -> Result<(), CreateError> {
    let mut current = root.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(CreateError::BadPath(relative.to_owned()));
        };
        current.push(part);
        match std::fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let metadata =
                    std::fs::symlink_metadata(&current).map_err(|source| CreateError::Io {
                        path: current.clone(),
                        source,
                    })?;
                if !metadata.is_dir() {
                    return Err(CreateError::Io {
                        path: current,
                        source: std::io::Error::other("not a regular directory"),
                    });
                }
            }
            Err(source) => {
                return Err(CreateError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(())
}

fn build_with_template(
    request: &NewProject,
    template: Template,
    path: &Path,
    name: &str,
    parent: &Path,
) -> Result<Created, CreateError> {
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
            let mut command = git::command(parent);
            command
                .args(["clone", "--quiet", "--origin", "origin", "--", url])
                .arg(path);
            run(command, "clone")?;
            created.git = Some(format!("cloned {}", crate::remote::redact_url(url)));
        }
        Source::Init => {
            std::fs::create_dir(path).map_err(io(path))?;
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
        Source::Empty => std::fs::create_dir(path).map_err(io(path))?,
    }
    for (file, text) in plan_project_files(name, &request.agents, template) {
        if file.as_os_str().is_empty()
            || file
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(CreateError::BadPath(file));
        }
        if let Some(parent) = file.parent()
            && !parent.as_os_str().is_empty()
        {
            ensure_relative_dir(path, parent)?;
        }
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
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut out| std::io::Write::write_all(&mut out, text.as_bytes()))
            .map_err(io(&target))?;
        created.files.push(file);
    }
    if let Some(url) = &request.remote {
        let mut command = git::command(path);
        command.args(["remote", "add", "--", remote_name(&request.source), url]);
        run(command, "remote add")?;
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
                let current = read_ignore(&target).map_err(|source| InitError::Io {
                    path: target.clone(),
                    source,
                })?;
                let existing: Vec<&str> = current.lines().map(str::trim).collect();
                if text.lines().any(|line| !existing.contains(&line.trim())) {
                    crate::atomic::check_replaceable(&target).map_err(|error| InitError::Io {
                        path: target.clone(),
                        source: std::io::Error::other(error),
                    })?;
                    plan.files.push(target);
                } else {
                    plan.kept.push(target);
                }
            }
            Ok(_) => plan.kept.push(target),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => plan.files.push(target),
            Err(source) => {
                return Err(InitError::Io {
                    path: target,
                    source,
                });
            }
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
    let mut files = plan_files(&name, &request.agents);
    files.sort_by_key(|(file, _)| file != Path::new(".gitignore"));
    for (file, text) in files {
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
            let mut created_dirs = CreatedDirs::default();
            created
                .agent_data
                .push(
                    create_memory(&memory, &mut created_dirs).map_err(|error| match error {
                        CreateError::Io { path, source } => InitError::Io { path, source },
                        other => InitError::Io {
                            path: memory.clone(),
                            source: std::io::Error::other(other.to_string()),
                        },
                    })?,
                );
            created_dirs.0.clear();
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

fn read_ignore(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::Error::other("expected a regular .gitignore file"));
    }
    let mut file = crate::platform::open_nofollow(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("expected a regular .gitignore file"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

fn append_missing_lines(path: &Path, text: &str) -> std::io::Result<()> {
    let current = read_ignore(path)?;
    let mut updated = current.clone();
    merge_lines(&mut updated, text);
    if current == updated {
        return Ok(());
    }
    crate::atomic::check_replaceable(path).map_err(std::io::Error::other)?;
    crate::atomic::write_atomically(path, updated.as_bytes(), Some(current.as_bytes()), None)
        .map_err(write_error)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::Marker;
    use crate::{Config, ScanOptions, scan};

    #[test]
    fn failed_publication_keeps_an_empty_destination_claimed_by_another_creator() {
        let temp = tempfile::tempdir().unwrap();
        let pending = temp.path().join("stage");
        let target = temp.path().join("destination");
        std::fs::create_dir(&pending).unwrap();
        std::fs::write(pending.join("AGENTS.md"), "new").unwrap();
        std::fs::create_dir(&target).unwrap();
        let id = crate::file_identity(&target).unwrap();
        assert!(publish(&pending, target.clone(), &Created::default(), None).is_err());
        assert_eq!(crate::file_identity(&target), Some(id));
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        assert!(pending.join("AGENTS.md").exists());
    }

    #[test]
    fn failed_setup_keeps_replaced_parent_directories() {
        let temp = tempfile::tempdir().unwrap();
        let group = temp.path().join("group");
        let mut created = CreatedDirs::default();
        created.prepare(&group).unwrap();
        std::fs::rename(&group, temp.path().join("first")).unwrap();
        std::fs::create_dir(&group).unwrap();
        drop(created);
        assert!(group.exists());
    }

    #[test]
    fn templates_create_discoverable_files_inside_new_folder_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::canonicalize(temp.path()).unwrap();
        let cases = [
            (
                Template::Rust,
                "rust-app",
                "Cargo.toml",
                Path::new("src/main.rs"),
            ),
            (
                Template::Python,
                "py-app",
                "pyproject.toml",
                Path::new("src/py_app/__main__.py"),
            ),
            (
                Template::Node,
                "node-app",
                "package.json",
                Path::new("src/index.js"),
            ),
            (Template::Go, "go-app", "go.mod", Path::new("main.go")),
            (Template::C, "c-app", "Makefile", Path::new("src/main.c")),
        ];
        for (template, name, build_file, source_file) in cases {
            let request = NewProject {
                root: root.clone(),
                relative: PathBuf::from("lab").join(name),
                source: Source::Empty,
                agents: Vec::new(),
                remote: None,
                claude_home: None,
            };
            let planned = plan_with_template(&request, template).unwrap();
            assert!(
                planned
                    .files
                    .iter()
                    .all(|file| file.starts_with(&planned.path))
            );
            assert!(planned.files.contains(&planned.path.join(build_file)));
            assert!(planned.files.contains(&planned.path.join(source_file)));

            let created = create_with_template(&request, template).unwrap();
            assert_eq!(created.path, planned.path);
            assert!(created.path.join(build_file).is_file());
            assert!(created.path.join(source_file).is_file());
            assert!(created.path.join(".gitignore").is_file());
        }

        let catalogue = scan(&root, &Config::default(), &ScanOptions::default()).unwrap();
        assert_eq!(catalogue.projects.len(), cases.len());
        for (_, name, build_file, _) in cases {
            let project = catalogue
                .projects
                .iter()
                .find(|project| project.relative == Path::new("lab").join(name))
                .unwrap();
            assert!(project.markers.contains(&Marker::Build(build_file)));
        }
    }

    #[test]
    fn template_respects_init_merges_gitignore_and_rejects_clone() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::canonicalize(temp.path()).unwrap();
        let init_request = NewProject {
            root: root.clone(),
            relative: PathBuf::from("demo"),
            source: Source::Init,
            agents: vec![Agent::ClaudeCode, Agent::Codex],
            remote: None,
            claude_home: None,
        };
        let planned = plan_with_template(&init_request, Template::Rust).unwrap();
        assert_eq!(planned.git, ["init"]);
        assert_eq!(
            planned
                .files
                .iter()
                .filter(|file| file.file_name().and_then(|name| name.to_str()) == Some(".gitignore"))
                .count(),
            1
        );

        let created = create_with_template(&init_request, Template::Rust).unwrap();
        assert_eq!(created.git.as_deref(), Some("initialised"));
        assert!(created.path.join(".git").is_dir());
        assert!(created.path.join("Cargo.toml").is_file());
        assert!(created.path.join("src/main.rs").is_file());
        assert!(created.path.join("AGENTS.md").is_file());
        assert!(created.path.join("CLAUDE.md").is_file());
        let ignore = std::fs::read_to_string(created.path.join(".gitignore")).unwrap();
        assert!(ignore.contains("/target/"));
        assert!(ignore.contains("CLAUDE.local.md"));
        assert!(ignore.contains("AGENTS.override.md"));

        let clone_request = NewProject {
            root: root.clone(),
            relative: PathBuf::from("cloned"),
            source: Source::Clone(created.path.display().to_string()),
            agents: Vec::new(),
            remote: None,
            claude_home: None,
        };
        assert!(matches!(
            plan_with_template(&clone_request, Template::Python),
            Err(CreateError::TemplateWithClone)
        ));
        assert!(matches!(
            create_with_template(&clone_request, Template::Python),
            Err(CreateError::TemplateWithClone)
        ));
        assert!(!root.join("cloned").exists());

        let cloned = create_with_template(&clone_request, Template::None).unwrap();
        assert!(cloned.path.join(".git").is_dir());
    }

    #[test]
    fn template_sanitizes_tricky_project_names_and_parses_aliases() {
        assert_eq!(Template::parse("RS"), Some(Template::Rust));
        assert_eq!(Template::parse("py"), Some(Template::Python));
        assert_eq!(Template::parse("nodejs"), Some(Template::Node));
        assert_eq!(Template::parse("golang"), Some(Template::Go));
        assert_eq!(Template::parse("c"), Some(Template::C));
        assert_eq!(Template::parse("none"), Some(Template::None));
        assert_eq!(Template::parse("unknown"), None);

        let rust_files = template_files("123 My \"App\" {v1}", Template::Rust);
        assert!(rust_files[0].1.contains("name = \"app-123-my-app-v1\""));
        assert!(
            rust_files[1]
                .1
                .contains("println!(\"{}\", \"Hello from 123 My \\\"App\\\" {v1}\")")
        );

        let py_files = template_files("class", Template::Python);
        assert_eq!(py_files[1].0, Path::new("src/class_pkg/__init__.py"));
        assert_eq!(py_files[2].0, Path::new("src/class_pkg/__main__.py"));
    }

    #[test]
    fn failed_template_creation_rolls_back_project_and_new_parent_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::canonicalize(temp.path()).unwrap();
        let bad_claude_home = root.join("claude-file");
        std::fs::write(&bad_claude_home, "not a directory").unwrap();

        let request = NewProject {
            root: root.clone(),
            relative: PathBuf::from("new-group/sub/demo"),
            source: Source::Init,
            agents: vec![Agent::ClaudeCode],
            remote: None,
            claude_home: Some(bad_claude_home),
        };
        assert!(matches!(
            create_with_template(&request, Template::Rust),
            Err(CreateError::Io { .. })
        ));
        assert!(!root.join("new-group/sub/demo").exists());
        assert!(!root.join("new-group").exists());

        let existing = root.join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::write(existing.join("keep.txt"), "keep").unwrap();
        let exists_request = NewProject {
            root: root.clone(),
            relative: PathBuf::from("existing"),
            source: Source::Empty,
            agents: Vec::new(),
            remote: None,
            claude_home: None,
        };
        assert!(matches!(
            create_with_template(&exists_request, Template::Go),
            Err(CreateError::Exists(_))
        ));
        assert_eq!(
            std::fs::read_to_string(existing.join("keep.txt")).unwrap(),
            "keep"
        );
    }
}
