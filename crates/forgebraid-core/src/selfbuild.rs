use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::lossy;

pub const BINARIES: &[&str] = &["fbraid", "forgebraid"];
const BUILD_TIMEOUT: Duration = Duration::from_secs(3600);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Builder {
    pub source: PathBuf,
    pub install_root: PathBuf,
    pub target_dir: PathBuf,
    pub cargo: PathBuf,
    pub run_tests: bool,
}

#[derive(Debug, Serialize)]
pub struct Installed {
    pub id: String,
    #[serde(serialize_with = "lossy::path")]
    pub dir: PathBuf,
    #[serde(serialize_with = "lossy::option")]
    pub previous: Option<PathBuf>,
    pub dirty_source: bool,
}

#[derive(Debug, Serialize)]
pub struct Status {
    #[serde(serialize_with = "lossy::option")]
    pub current: Option<PathBuf>,
    #[serde(serialize_with = "lossy::option")]
    pub previous: Option<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub builds: Vec<PathBuf>,
    pub toolchain: Toolchain,
}

#[derive(Debug, Serialize)]
pub struct Toolchain {
    pub cargo: Option<String>,
    pub rustc: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("{0} is not the ForgeBraid source (no workspace with forgebraid-core)")]
    NotSource(PathBuf),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{step} failed:\n{output}")]
    Step { step: String, output: String },
    #[error("{step} did not finish within {seconds} seconds")]
    Timeout { step: String, seconds: u64 },
    #[error("the new build does not start: {0}")]
    Unhealthy(String),
    #[error("there is no previous build to roll back to")]
    NoPrevious,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io {
        path: path.to_owned(),
        source,
    }
}

pub fn is_source(dir: &Path) -> bool {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
    manifest.contains("[workspace]") && dir.join("crates/forgebraid-core/Cargo.toml").is_file()
}

pub fn current_link(install_root: &Path) -> PathBuf {
    install_root.join("current")
}

pub fn previous_link(install_root: &Path) -> PathBuf {
    install_root.join("previous")
}

impl Builder {
    pub fn rebuild(&self) -> Result<Installed, BuildError> {
        if !is_source(&self.source) {
            return Err(BuildError::NotSource(self.source.clone()));
        }
        let dirty_source = crate::git::status(&self.source)
            .map(|status| !status.changes.is_clean())
            .unwrap_or(false);
        self.cargo_step("build", &["build", "--release", "--locked", "--bins"])?;
        if self.run_tests {
            self.cargo_step("test", &["test", "--release", "--locked"])?;
        }

        let id = build_id();
        let builds = self.install_root.join("builds");
        let staging = builds.join(format!(".{id}.partial"));
        let dir = builds.join(&id);
        std::fs::create_dir_all(&staging).map_err(io(&staging))?;
        let release = self.target_dir.join("release");
        for binary in BINARIES {
            let built = release.join(binary);
            if built.is_file() {
                let installed = staging.join(binary);
                std::fs::copy(&built, &installed).map_err(io(&installed))?;
            }
        }
        if let Err(error) = health_check(&staging) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
        std::fs::rename(&staging, &dir).map_err(io(&dir))?;

        let current = current_link(&self.install_root);
        let previous = std::fs::read_link(&current).ok();
        if let Some(old) = &previous {
            swap_link(&previous_link(&self.install_root), old)?;
        }
        swap_link(&current, &dir)?;
        Ok(Installed {
            id,
            dir,
            previous,
            dirty_source,
        })
    }

    fn cargo_step(&self, step: &str, args: &[&str]) -> Result<(), BuildError> {
        let mut command = Command::new(&self.cargo);
        command
            .current_dir(&self.source)
            .args(args)
            .arg("--target-dir")
            .arg(&self.target_dir);
        let output =
            crate::git::output_with_timeout(command, BUILD_TIMEOUT).map_err(
                |error| match error {
                    crate::git::GitError::Timeout(seconds) => BuildError::Timeout {
                        step: step.to_owned(),
                        seconds,
                    },
                    other => BuildError::Step {
                        step: step.to_owned(),
                        output: other.to_string(),
                    },
                },
            )?;
        if output.status.success() {
            Ok(())
        } else {
            let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stdout));
            Err(BuildError::Step {
                step: step.to_owned(),
                output: tail(&text, 4000),
            })
        }
    }
}

pub fn health_check(dir: &Path) -> Result<(), BuildError> {
    let cli = dir.join("fbraid");
    if !cli.is_file() {
        return Err(BuildError::Unhealthy("fbraid is missing".into()));
    }
    for binary in BINARIES {
        let path = dir.join(binary);
        if !path.is_file() {
            continue;
        }
        let make = || {
            let mut command = Command::new(&path);
            command.arg("--version");
            command
        };
        let output = run_retrying(make, CHECK_TIMEOUT)
            .map_err(|error| BuildError::Unhealthy(format!("{binary}: {error}")))?;
        if !output.status.success() {
            return Err(BuildError::Unhealthy(format!(
                "{binary} --version exited with {}",
                output.status
            )));
        }
    }
    Ok(())
}

pub fn rollback(install_root: &Path) -> Result<PathBuf, BuildError> {
    let previous =
        std::fs::read_link(previous_link(install_root)).map_err(|_| BuildError::NoPrevious)?;
    if !previous.is_dir() {
        return Err(BuildError::NoPrevious);
    }
    let current = current_link(install_root);
    let now = std::fs::read_link(&current).ok();
    swap_link(&current, &previous)?;
    match now {
        Some(now) => swap_link(&previous_link(install_root), &now)?,
        None => {
            let _ = std::fs::remove_file(previous_link(install_root));
        }
    }
    Ok(previous)
}

pub fn status(install_root: &Path, cargo: &Path) -> Status {
    let mut builds: Vec<PathBuf> = std::fs::read_dir(install_root.join("builds"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_dir()
                        && !path
                            .file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
                })
                .collect()
        })
        .unwrap_or_default();
    builds.sort();
    Status {
        current: std::fs::read_link(current_link(install_root)).ok(),
        previous: std::fs::read_link(previous_link(install_root)).ok(),
        builds,
        toolchain: Toolchain {
            cargo: version(cargo),
            rustc: version(Path::new("rustc")),
        },
    }
}

fn run_retrying(
    make: impl Fn() -> Command,
    timeout: Duration,
) -> Result<std::process::Output, crate::git::GitError> {
    let mut attempts = 0;
    loop {
        match crate::git::output_with_timeout(make(), timeout) {
            // A binary written a moment ago can still be open in a child that another
            // thread is forking; exec then fails with ETXTBSY until that child execs.
            Err(crate::git::GitError::Spawn(error))
                if error.raw_os_error() == Some(libc::ETXTBSY) && attempts < 50 =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

fn version(program: &Path) -> Option<String> {
    let make = || {
        let mut command = Command::new(program);
        command.arg("--version");
        command
    };
    let output = run_retrying(make, CHECK_TIMEOUT).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn swap_link(link: &Path, target: &Path) -> Result<(), BuildError> {
    let parent = link.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    let temporary = parent.join(format!(
        ".{}.{}",
        link.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temporary);
    std::os::unix::fs::symlink(target, &temporary).map_err(io(&temporary))?;
    std::fs::rename(&temporary, link).map_err(io(link))
}

fn build_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{:09}", now.as_secs(), now.subsec_nanos())
}

fn tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        text.to_owned()
    } else {
        text.chars().skip(count - limit).collect()
    }
}
