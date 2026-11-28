use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::agents::{self, AgentSetup};
use crate::config::Config;
use crate::git::{self, CheckoutKind, GitState};
use crate::lossy;
use crate::remote::Ownership;

pub const BUILD_FILES: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "deno.json",
    "pyproject.toml",
    "setup.py",
    "go.mod",
    "flake.nix",
    "default.nix",
    "Makefile",
    "CMakeLists.txt",
    "meson.build",
    "build.gradle",
    "build.gradle.kts",
    "pom.xml",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "Package.swift",
];

pub const PROJECT_FILE: &str = ".project.toml";

const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "vendor", "__pycache__"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "file", rename_all = "snake_case")]
pub enum Marker {
    Git,
    ProjectFile,
    Agent(agents::Agent),
    Build(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Project {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    #[serde(serialize_with = "lossy::path")]
    pub relative: PathBuf,
    #[serde(serialize_with = "lossy::option")]
    pub group: Option<PathBuf>,
    #[serde(serialize_with = "lossy::option")]
    pub nested_in: Option<PathBuf>,
    pub markers: Vec<Marker>,
    pub agents: Vec<AgentSetup>,
    pub git: Option<GitState>,
    pub ownership: Option<Ownership>,
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub max_depth: usize,
    pub inspect_git: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_depth: 5,
            inspect_git: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("projects root {0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("cannot read projects root {path}: {source}")]
    Root {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Group {
    #[serde(serialize_with = "lossy::path")]
    pub relative: PathBuf,
    pub agents: Vec<AgentSetup>,
}

#[derive(Debug, Serialize)]
pub struct Catalogue {
    #[serde(serialize_with = "lossy::path")]
    pub root: PathBuf,
    pub projects: Vec<Project>,
    pub groups: Vec<Group>,
    #[serde(serialize_with = "lossy::paths")]
    pub unreadable: Vec<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub skipped_symlinks: Vec<PathBuf>,
}

pub fn scan(root: &Path, config: &Config, options: &ScanOptions) -> Result<Catalogue, ScanError> {
    let root = crate::platform::canonicalize(root).map_err(|source| ScanError::Root {
        path: root.to_owned(),
        source,
    })?;
    if !root.is_dir() {
        return Err(ScanError::NotADirectory(root));
    }
    std::fs::read_dir(&root).map_err(|source| ScanError::Root {
        path: root.clone(),
        source,
    })?;

    let mut walker = Walker {
        root: &root,
        options,
        found: Found::default(),
    };
    walker.visit_children(&root, 1, None);
    let Found {
        mut projects,
        mut groups,
        unreadable,
        skipped_symlinks,
    } = walker.found;

    if options.inspect_git {
        inspect_all(&mut projects, config);
    }
    projects.sort_by(|a, b| a.relative.cmp(&b.relative));
    groups.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(Catalogue {
        root,
        projects,
        groups,
        unreadable,
        skipped_symlinks,
    })
}

#[derive(Default)]
struct Found {
    projects: Vec<Project>,
    groups: Vec<Group>,
    unreadable: Vec<PathBuf>,
    skipped_symlinks: Vec<PathBuf>,
}

impl Found {
    fn append(&mut self, other: Found) {
        self.projects.extend(other.projects);
        self.groups.extend(other.groups);
        self.unreadable.extend(other.unreadable);
        self.skipped_symlinks.extend(other.skipped_symlinks);
    }
}

struct Walker<'a> {
    root: &'a Path,
    options: &'a ScanOptions,
    found: Found,
}

impl Walker<'_> {
    fn visit_children(&mut self, dir: &Path, depth: usize, enclosing: Option<&Path>) {
        if depth > self.options.max_depth {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => {
                self.found.unreadable.push(dir.to_owned());
                return;
            }
        };
        let mut children = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_ref()) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                children.push(entry.path());
            } else if kind.is_symlink() && entry.path().is_dir() {
                self.found.skipped_symlinks.push(entry.path());
            }
        }
        children.sort();
        for child in children {
            self.visit(&child, depth, enclosing);
        }
    }

    fn visit(&mut self, dir: &Path, depth: usize, enclosing: Option<&Path>) {
        let checkout = git::checkout_kind(dir);
        if enclosing.is_some() {
            if checkout.is_some() || dir.join(PROJECT_FILE).is_file() {
                self.add_project(dir, checkout, enclosing);
            } else {
                self.visit_children(dir, depth + 1, enclosing);
            }
            return;
        }
        if checkout.is_some() || dir.join(PROJECT_FILE).is_file() {
            self.add_project(dir, checkout, None);
            return;
        }
        let found = markers(dir, None);
        if found.is_empty() {
            self.visit_children(dir, depth + 1, None);
            return;
        }
        if found
            .iter()
            .any(|marker| matches!(marker, Marker::Build(_)))
        {
            self.add_project(dir, None, None);
            return;
        }

        // A folder with only agent files and no git is a project only if no repository
        // lives below it; otherwise it is a group that shares those instructions.
        let mut below = Walker {
            root: self.root,
            options: self.options,
            found: Found::default(),
        };
        below.visit_children(dir, depth + 1, None);
        let holds_repositories = below
            .found
            .projects
            .iter()
            .any(|project| project.markers.contains(&Marker::Git));
        if holds_repositories {
            let agents = agents::detect(dir);
            if !agents.is_empty() {
                self.found.groups.push(Group {
                    relative: self.relative(dir),
                    agents,
                });
            }
            self.found.append(below.found);
        } else {
            self.add_project(dir, None, None);
        }
    }

    fn relative(&self, dir: &Path) -> PathBuf {
        dir.strip_prefix(self.root).unwrap_or(dir).to_owned()
    }

    fn add_project(
        &mut self,
        dir: &Path,
        checkout: Option<CheckoutKind>,
        enclosing: Option<&Path>,
    ) {
        let relative = self.relative(dir);
        let group = match enclosing {
            None => relative
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_owned),
            Some(_) => None,
        };
        self.found.projects.push(Project {
            path: dir.to_owned(),
            relative: relative.clone(),
            group,
            nested_in: enclosing.map(Path::to_owned),
            markers: markers(dir, checkout),
            agents: agents::detect(dir),
            git: None,
            ownership: None,
        });
        let depth = relative.components().count();
        self.visit_children(dir, depth + 1, Some(&relative));
    }
}

fn markers(dir: &Path, checkout: Option<CheckoutKind>) -> Vec<Marker> {
    let mut found = Vec::new();
    if checkout.is_some() {
        found.push(Marker::Git);
    }
    if dir.join(PROJECT_FILE).is_file() {
        found.push(Marker::ProjectFile);
    }
    found.extend(
        agents::detect(dir)
            .into_iter()
            .map(|setup| Marker::Agent(setup.agent)),
    );
    found.extend(
        BUILD_FILES
            .iter()
            .filter(|file| dir.join(file).is_file())
            .map(|file| Marker::Build(file)),
    );
    found
}

fn inspect_all(projects: &mut [Project], config: &Config) {
    let workers = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(8);
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, GitState)>> = Mutex::new(Vec::new());
    let shared: &[Project] = projects;
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(project) = shared.get(index) else {
                        break;
                    };
                    if let Some(checkout) = git::checkout_kind(&project.path) {
                        let state = git::inspect(&project.path, checkout);
                        results.lock().unwrap().push((index, state));
                    }
                }
            });
        }
    });
    for (index, state) in results.into_inner().unwrap() {
        let project = &mut projects[index];
        project.ownership = Some(state.ownership(config));
        project.git = Some(state);
    }
}
