use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::config::Config;
use crate::git::{self, GitError};
use crate::remote::Ownership;

#[derive(Debug, thiserror::Error)]
pub enum OpError {
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("commit message is empty")]
    EmptyMessage,
    #[error("nothing is staged")]
    NothingStaged,
    #[error("remote {0} does not exist")]
    NoSuchRemote(String),
    #[error("HEAD is detached; name the branch to push")]
    Detached,
    #[error("remote {remote} ({url}) is a work remote; confirm the push explicitly")]
    WorkRemoteNeedsConfirmation { remote: String, url: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffScope {
    Unstaged,
    Staged,
}

pub fn diff(dir: &Path, scope: DiffScope) -> Result<String, OpError> {
    let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
    if scope == DiffScope::Staged {
        args.push("--cached");
    }
    Ok(run(dir, &args, &[], None)?)
}

pub fn stage(dir: &Path, paths: &[PathBuf]) -> Result<(), OpError> {
    run(dir, &["add", "--"], paths, None)?;
    Ok(())
}

pub fn unstage(dir: &Path, paths: &[PathBuf]) -> Result<(), OpError> {
    if git::status(dir)?.head.is_none() {
        run(dir, &["rm", "--cached", "-q", "-r", "--"], paths, None)?;
    } else {
        run(dir, &["reset", "-q", "--"], paths, None)?;
    }
    Ok(())
}

pub fn commit(dir: &Path, message: &str) -> Result<String, OpError> {
    if message.trim().is_empty() {
        return Err(OpError::EmptyMessage);
    }
    if git::status(dir)?.changes.staged == 0 {
        return Err(OpError::NothingStaged);
    }
    run(dir, &["commit", "-q", "-F", "-"], &[], Some(message))?;
    Ok(run(dir, &["rev-parse", "HEAD"], &[], None)?
        .trim()
        .to_owned())
}

pub fn fetch(dir: &Path, remote: Option<&str>) -> Result<(), OpError> {
    match remote {
        Some(remote) => run(dir, &["fetch", "--quiet", "--", remote], &[], None)?,
        None => run(dir, &["fetch", "--quiet", "--all"], &[], None)?,
    };
    Ok(())
}

pub fn pull_ff_only(dir: &Path) -> Result<(), OpError> {
    run(dir, &["pull", "--quiet", "--ff-only"], &[], None)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRequest<'a> {
    pub remote: &'a str,
    pub branch: Option<&'a str>,
    pub set_upstream: bool,
    pub confirm_work: bool,
}

pub fn push(dir: &Path, config: &Config, request: &PushRequest) -> Result<(), OpError> {
    let remote = git::remotes(dir)?
        .into_iter()
        .find(|remote| remote.name == request.remote)
        .ok_or_else(|| OpError::NoSuchRemote(request.remote.to_owned()))?;
    if config.ownership(&remote.location) == Ownership::Work && !request.confirm_work {
        return Err(OpError::WorkRemoteNeedsConfirmation {
            remote: remote.name,
            url: remote.url,
        });
    }
    let branch = match request.branch {
        Some(branch) => branch.to_owned(),
        None => git::status(dir)?.branch.ok_or(OpError::Detached)?,
    };
    let mut args = vec!["push", "--quiet"];
    if request.set_upstream {
        args.push("--set-upstream");
    }
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    args.extend(["--", request.remote, refspec.as_str()]);
    run(dir, &args, &[], None)?;
    Ok(())
}

fn run(
    dir: &Path,
    args: &[&str],
    paths: &[PathBuf],
    input: Option<&str>,
) -> Result<String, GitError> {
    let mut command = git::command(dir);
    command
        .args(args)
        .args(paths.iter().map(|path| path.as_os_str()))
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(GitError::Failed {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}
