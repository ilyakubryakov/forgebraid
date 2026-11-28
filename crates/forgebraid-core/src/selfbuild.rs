use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::lossy;

pub const BINARIES: &[&str] = &["fbraid", "forgebraid"];
const BUILD_TIMEOUT: Duration = Duration::from_secs(3600);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(600);
const PENDING_NAME: &str = "pending";
pub const RESTART_GRACE: Duration = Duration::from_secs(600);
pub const RUSTUP_URL: &str = "https://rustup.rs";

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
    pub log: String,
}

#[derive(Debug, Serialize)]
pub struct Status {
    #[serde(serialize_with = "lossy::option")]
    pub current: Option<PathBuf>,
    #[serde(serialize_with = "lossy::option")]
    pub previous: Option<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub builds: Vec<PathBuf>,
    pub pending: Option<Pending>,
    pub toolchain: Toolchain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pending {
    pub id: String,
    #[serde(serialize_with = "lossy::path")]
    pub dir: PathBuf,
    pub switched_at_ms: u64,
}

impl Pending {
    pub fn age(&self) -> Duration {
        Duration::from_millis(now_ms().saturating_sub(self.switched_at_ms))
    }
}

#[derive(Debug, Serialize)]
pub struct Toolchain {
    pub cargo: Option<String>,
    pub rustc: Option<String>,
}

impl Toolchain {
    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.cargo.is_none() {
            missing.push("cargo");
        }
        if self.rustc.is_none() {
            missing.push("rustc");
        }
        missing
    }

    pub fn hint(&self) -> Option<String> {
        let missing = self.missing();
        (!missing.is_empty()).then(|| {
            format!(
                "{} not found: rebuilding the app needs the Rust toolchain; \
                 install it from {RUSTUP_URL}, then open a new terminal",
                missing.join(" and ")
            )
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("{0} is not the ForgeBraid source (no workspace with forgebraid-core)")]
    NotSource(PathBuf),
    #[error(
        "this build was installed from a package and knows no source folder: set source_dir in the config to a ForgeBraid checkout"
    )]
    NoSource,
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

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("{0} is not the root of a git checkout")]
    NotCheckout(PathBuf),
    #[error("the source has uncommitted changes; commit or stash them first")]
    Dirty,
    #[error("HEAD is detached; check out your local branch first")]
    Detached,
    #[error("remote {0} does not exist in the source")]
    NoSuchRemote(String),
    #[error("cannot tell the default branch of {0}")]
    NoDefaultBranch(String),
    #[error(
        "local branch {branch} has diverged from {upstream}, so it cannot be fast-forwarded. \
         Nothing was changed: merge or rebase it yourself, or ask an agent to help"
    )]
    Diverged { branch: String, upstream: String },
    #[error(transparent)]
    Git(#[from] crate::git::GitError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Updated {
    pub branch: String,
    pub upstream: String,
    pub from: String,
    pub to: String,
    pub local_ahead: bool,
}

impl Updated {
    pub fn changed(&self) -> bool {
        self.from != self.to
    }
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

pub fn pending_marker(install_root: &Path) -> PathBuf {
    install_root.join(PENDING_NAME)
}

/// The file name of a binary on this system (`fbraid.exe` on Windows).
pub fn binary_file(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

pub fn current_binary(install_root: &Path, name: &str) -> PathBuf {
    current_link(install_root).join(binary_file(name))
}

pub fn restart_command(install_root: &Path, name: &str, args: &[OsString]) -> Vec<OsString> {
    let mut argv = vec![current_binary(install_root, name).into_os_string()];
    argv.extend(args.iter().cloned());
    argv
}

pub fn pending(install_root: &Path) -> Option<Pending> {
    let text = std::fs::read_to_string(pending_marker(install_root)).ok()?;
    let mut lines = text.lines();
    let id = lines.next()?.trim();
    let switched_at_ms = lines.next()?.trim().parse().ok()?;
    if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
        return None;
    }
    Some(Pending {
        id: id.to_owned(),
        dir: install_root.join("builds").join(id),
        switched_at_ms,
    })
}

fn write_pending(install_root: &Path, id: &str) -> Result<(), BuildError> {
    let marker = pending_marker(install_root);
    let temporary = install_root.join(format!(".{PENDING_NAME}.{}", std::process::id()));
    std::fs::write(&temporary, format!("{id}\n{}\n", now_ms())).map_err(io(&temporary))?;
    std::fs::rename(&temporary, &marker).map_err(io(&marker))
}

fn clear_pending(install_root: &Path) -> Result<(), BuildError> {
    let marker = pending_marker(install_root);
    match std::fs::remove_file(&marker) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(io(&marker)(error)),
        _ => Ok(()),
    }
}

pub fn mark_started(install_root: &Path, running_build_dir: &Path) -> Result<bool, BuildError> {
    let Some(pending) = pending(install_root) else {
        return Ok(false);
    };
    if !same_dir(&pending.dir, running_build_dir) {
        return Ok(false);
    }
    clear_pending(install_root)?;
    Ok(true)
}

pub fn recover(install_root: &Path, grace: Duration) -> Option<PathBuf> {
    let pending = pending(install_root)?;
    if pending.age() < grace {
        return None;
    }
    let still_current = read_build_link(&current_link(install_root))
        .is_ok_and(|current| same_dir(&current, &pending.dir));
    if !still_current {
        let _ = clear_pending(install_root);
        return None;
    }
    match rollback(install_root) {
        Ok(previous) => Some(previous),
        Err(BuildError::NoPrevious) => {
            let _ = clear_pending(install_root);
            None
        }
        Err(_) => None,
    }
}

fn same_dir(left: &Path, right: &Path) -> bool {
    let canonical =
        |path: &Path| crate::platform::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    canonical(left) == canonical(right)
}

impl Builder {
    pub fn rebuild(&self) -> Result<Installed, BuildError> {
        if self.source.as_os_str().is_empty() {
            return Err(BuildError::NoSource);
        }
        if !is_source(&self.source) {
            return Err(BuildError::NotSource(self.source.clone()));
        }
        let dirty_source = crate::git::status(&self.source)
            .map(|status| !status.changes.is_clean())
            .unwrap_or(false);
        let mut log = self.cargo_step("build", &["build", "--release", "--locked", "--bins"])?;
        if self.run_tests {
            log.push_str(&self.cargo_step("test", &["test", "--release", "--locked"])?);
        }
        let log = tail(&log, 20_000);

        let id = build_id();
        let builds = self.install_root.join("builds");
        let staging = builds.join(format!(".{id}.partial"));
        let dir = builds.join(&id);
        std::fs::create_dir_all(&staging).map_err(io(&staging))?;
        let release = self.target_dir.join("release");
        for binary in BINARIES {
            let built = release.join(binary_file(binary));
            if built.is_file() {
                let installed = staging.join(binary_file(binary));
                retry_busy(|| std::fs::copy(&built, &installed)).map_err(io(&installed))?;
            }
        }
        if let Err(error) = health_check(&staging) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
        retry_busy(|| std::fs::rename(&staging, &dir)).map_err(io(&dir))?;

        let current = current_link(&self.install_root);
        let previous = read_build_link(&current).ok();
        if let Some(old) = &previous {
            point_link(&previous_link(&self.install_root), old)?;
        }
        point_link(&current, &dir)?;
        write_pending(&self.install_root, &id)?;
        Ok(Installed {
            id,
            dir,
            previous,
            dirty_source,
            log,
        })
    }

    fn cargo_step(&self, step: &str, args: &[&str]) -> Result<String, BuildError> {
        let make = || {
            let mut command = crate::platform::command(&self.cargo);
            command
                .current_dir(&self.source)
                .args(args)
                .arg("--target-dir")
                .arg(&self.target_dir);
            command
        };
        let output = run_retrying(make, BUILD_TIMEOUT).map_err(|error| match error {
            crate::git::GitError::Timeout(seconds) => BuildError::Timeout {
                step: step.to_owned(),
                seconds,
            },
            other => BuildError::Step {
                step: step.to_owned(),
                output: other.to_string(),
            },
        })?;
        let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stdout));
        if output.status.success() {
            Ok(text)
        } else {
            Err(BuildError::Step {
                step: step.to_owned(),
                output: tail(&text, 4000),
            })
        }
    }
}

pub fn health_check(dir: &Path) -> Result<(), BuildError> {
    let cli = dir.join(binary_file("fbraid"));
    if !cli.is_file() {
        return Err(BuildError::Unhealthy("fbraid is missing".into()));
    }
    for binary in BINARIES {
        let path = dir.join(binary_file(binary));
        if !path.is_file() {
            continue;
        }
        let make = || {
            let mut command = crate::platform::command(&path);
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
        read_build_link(&previous_link(install_root)).map_err(|_| BuildError::NoPrevious)?;
    if !previous.is_dir() {
        return Err(BuildError::NoPrevious);
    }
    let current = current_link(install_root);
    let now = read_build_link(&current).ok();
    point_link(&current, &previous)?;
    match now {
        Some(now) => point_link(&previous_link(install_root), &now)?,
        None => {
            let _ = remove_link(&previous_link(install_root));
        }
    }
    clear_pending(install_root)?;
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
        current: read_build_link(&current_link(install_root)).ok(),
        previous: read_build_link(&previous_link(install_root)).ok(),
        builds,
        pending: pending(install_root),
        toolchain: Toolchain {
            cargo: version(cargo),
            rustc: version(Path::new("rustc")),
        },
    }
}

pub fn update(source: &Path, remote: &str) -> Result<Updated, UpdateError> {
    let toplevel = git_text(source, &["rev-parse", "--show-toplevel"])
        .map_err(|_| UpdateError::NotCheckout(source.to_owned()))?;
    if !same_dir(Path::new(&toplevel), source) {
        return Err(UpdateError::NotCheckout(source.to_owned()));
    }
    let status = crate::git::status(source)?;
    let changes = &status.changes;
    if changes.staged + changes.unstaged + changes.conflicted > 0 {
        return Err(UpdateError::Dirty);
    }
    let branch = status.branch.ok_or(UpdateError::Detached)?;
    if remote.starts_with('-')
        || !crate::git::remotes(source)?
            .iter()
            .any(|known| known.name == remote)
    {
        return Err(UpdateError::NoSuchRemote(remote.to_owned()));
    }
    git_text_within(
        source,
        &["fetch", "--quiet", "--no-recurse-submodules", "--", remote],
        UPDATE_TIMEOUT,
    )?;
    let default = default_branch(source, remote)?;
    let upstream = format!("{remote}/{default}");
    let from = git_text(source, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let target = git_text(
        source,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/remotes/{upstream}^{{commit}}"),
        ],
    )?;
    let updated = |to: &str, local_ahead: bool| Updated {
        branch: branch.clone(),
        upstream: upstream.clone(),
        from: from.clone(),
        to: to.to_owned(),
        local_ahead,
    };
    if from == target {
        return Ok(updated(&from, false));
    }
    if is_ancestor(source, &target, &from)? {
        return Ok(updated(&from, true));
    }
    if !is_ancestor(source, &from, &target)? {
        return Err(UpdateError::Diverged { branch, upstream });
    }
    git_text_within(
        source,
        &["merge", "--ff-only", "--quiet", "--no-edit", &target],
        UPDATE_TIMEOUT,
    )?;
    let to = git_text(source, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok(updated(&to, false))
}

fn default_branch(source: &Path, remote: &str) -> Result<String, UpdateError> {
    let head = format!("refs/remotes/{remote}/HEAD");
    if let Ok(target) = git_text(source, &["symbolic-ref", "--quiet", &head])
        && let Some(branch) = target.strip_prefix(&format!("refs/remotes/{remote}/"))
    {
        return Ok(branch.to_owned());
    }
    let listing = git_text_within(
        source,
        &["ls-remote", "--symref", "--", remote, "HEAD"],
        UPDATE_TIMEOUT,
    )?;
    listing
        .lines()
        .find_map(|line| {
            let (reference, name) = line.strip_prefix("ref: ")?.split_once('\t')?;
            (name == "HEAD").then_some(reference.strip_prefix("refs/heads/")?)
        })
        .map(str::to_owned)
        .ok_or_else(|| UpdateError::NoDefaultBranch(remote.to_owned()))
}

fn is_ancestor(source: &Path, ancestor: &str, descendant: &str) -> Result<bool, UpdateError> {
    let mut command = crate::git::command(source);
    command.args(["merge-base", "--is-ancestor", ancestor, descendant]);
    let output = crate::git::output_with_timeout(command, crate::git::READ_TIMEOUT)?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(git_failure("merge-base --is-ancestor", &output).into()),
    }
}

fn git_text(dir: &Path, args: &[&str]) -> Result<String, crate::git::GitError> {
    git_text_within(dir, args, crate::git::READ_TIMEOUT)
}

fn git_text_within(
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, crate::git::GitError> {
    let mut command = crate::git::command(dir);
    command.args(args);
    let output = crate::git::output_with_timeout(command, timeout)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end_matches('\n')
            .to_owned())
    } else {
        Err(git_failure(&args.join(" "), &output))
    }
}

fn git_failure(args: &str, output: &std::process::Output) -> crate::git::GitError {
    crate::git::GitError::Failed {
        args: args.to_owned(),
        stderr: crate::remote::redact_url(String::from_utf8_lossy(&output.stderr).trim()),
    }
}

/// How long a file written a moment ago may stay busy: on Linux a child that another
/// thread is forking can hold it open (ETXTBSY) until that child execs; on Windows an
/// antivirus scan opens every new executable.
const BUSY_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 10 } else { 1 });

fn transiently_busy(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION};
        if [ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION]
            .iter()
            .any(|&code| error.raw_os_error() == Some(code as i32))
        {
            return true;
        }
    }
    crate::platform::is_text_file_busy(error)
}

fn retry_busy<T>(mut operation: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let started = std::time::Instant::now();
    loop {
        match operation() {
            Err(error) if transiently_busy(&error) && started.elapsed() < BUSY_WAIT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

fn run_retrying(
    make: impl Fn() -> Command,
    timeout: Duration,
) -> Result<std::process::Output, crate::git::GitError> {
    let started = std::time::Instant::now();
    loop {
        match crate::git::output_with_timeout(make(), timeout) {
            Err(crate::git::GitError::Spawn(error))
                if transiently_busy(&error) && started.elapsed() < BUSY_WAIT =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

fn version(program: &Path) -> Option<String> {
    let make = || {
        let mut command = crate::platform::command(program);
        command.arg("--version");
        command
    };
    let output = run_retrying(make, CHECK_TIMEOUT).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Where the `current` or `previous` link points.
pub fn read_build_link(link: &Path) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    return crate::platform::read_junction(link);
    #[cfg(not(windows))]
    std::fs::read_link(link)
}

fn remove_link(link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return crate::platform::remove_junction(link);
    #[cfg(not(windows))]
    std::fs::remove_file(link)
}

/// Points the `current` or `previous` link at a build folder without a moment when the
/// link is missing: a new symlink is renamed over the old one, and on Windows, where
/// symlinks need a privilege, a directory junction is retargeted in place.
pub fn point_link(link: &Path, target: &Path) -> Result<(), BuildError> {
    let parent = link.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    #[cfg(windows)]
    return crate::platform::point_junction(link, target).map_err(io(link));
    #[cfg(not(windows))]
    {
        let temporary = parent.join(format!(
            ".{}.{}",
            link.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temporary);
        crate::platform::symlink(target, &temporary).map_err(io(&temporary))?;
        std::fs::rename(&temporary, link).map_err(io(link))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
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
