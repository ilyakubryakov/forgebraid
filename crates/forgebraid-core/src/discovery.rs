use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::agents::{self, AgentSetup};
use crate::config::Config;
use crate::git::{self, CheckoutKind, GitState};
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
    pub path: PathBuf,
    pub relative: PathBuf,
    pub group: Option<PathBuf>,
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

#[derive(Debug, Serialize)]
pub struct Catalogue {
    pub root: PathBuf,
    pub projects: Vec<Project>,
    pub unreadable: Vec<PathBuf>,
}

pub fn scan(root: &Path, config: &Config, options: &ScanOptions) -> Result<Catalogue, ScanError> {
    let root = std::fs::canonicalize(root).map_err(|source| ScanError::Root {
        path: root.to_owned(),
        source,
    })?;
    if !root.is_dir() {
        return Err(ScanError::NotADirectory(root));
    }

    let mut walker = Walker {
        root: &root,
        options,
        projects: Vec::new(),
        unreadable: Vec::new(),
    };
    walker.visit_children(&root, 1, None);
    let Walker {
        mut projects,
        unreadable,
        ..
    } = walker;

    if options.inspect_git {
        inspect_all(&mut projects, config);
    }
    projects.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(Catalogue {
        root,
        projects,
        unreadable,
    })
}

struct Walker<'a> {
    root: &'a Path,
    options: &'a ScanOptions,
    projects: Vec<Project>,
    unreadable: Vec<PathBuf>,
}

impl Walker<'_> {
    fn visit_children(&mut self, dir: &Path, depth: usize, enclosing: Option<&Path>) {
        if depth > self.options.max_depth {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => {
                self.unreadable.push(dir.to_owned());
                return;
            }
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_ref())
            })
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            self.visit(&child, depth, enclosing);
        }
    }

    fn visit(&mut self, dir: &Path, depth: usize, enclosing: Option<&Path>) {
        let checkout = git::checkout_kind(dir);
        let is_project = match enclosing {
            None => checkout.is_some() || !markers(dir, None).is_empty(),
            Some(_) => checkout.is_some(),
        };
        if !is_project {
            self.visit_children(dir, depth + 1, enclosing);
            return;
        }

        let relative = dir.strip_prefix(self.root).unwrap_or(dir).to_owned();
        let group = match enclosing {
            None => relative
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_owned),
            Some(_) => None,
        };
        self.projects.push(Project {
            path: dir.to_owned(),
            relative: relative.clone(),
            group,
            nested_in: enclosing.map(Path::to_owned),
            markers: markers(dir, checkout),
            agents: agents::detect(dir),
            git: None,
            ownership: None,
        });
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
        project.ownership = state
            .remotes
            .iter()
            .map(|remote| config.ownership(&remote.location))
            .max()
            .or(Some(Ownership::Local));
        project.git = Some(state);
    }
}
