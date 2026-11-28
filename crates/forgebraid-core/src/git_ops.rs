use std::path::{Path, PathBuf};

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
    #[error("remote {remote} pushes to work remote {url}; confirm the push explicitly")]
    WorkRemoteNeedsConfirmation { remote: String, url: String },
    #[error("{project} is not the root of a git checkout (git would act on {toplevel})")]
    NotCheckoutRoot { project: PathBuf, toplevel: String },
    #[error("the branch moved after the push was confirmed; confirm again")]
    HeadChanged,
    #[error("the push destinations changed after they were confirmed; confirm again")]
    DestinationsChanged,
    #[error("no paths given")]
    NoPaths,
    #[error("invalid branch name {0:?}")]
    InvalidBranch(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffScope {
    Unstaged,
    Staged,
}

pub fn diff(dir: &Path, scope: DiffScope) -> Result<String, OpError> {
    ensure_checkout_root(dir)?;
    let mut args = vec![
        "--no-optional-locks",
        "-c",
        "core.quotePath=true",
        "diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    if scope == DiffScope::Staged {
        args.push("--cached");
    }
    Ok(run(dir, &args, &[], None)?)
}

pub fn stage(dir: &Path, paths: &[PathBuf]) -> Result<(), OpError> {
    ensure_paths(paths)?;
    ensure_checkout_root(dir)?;
    run(dir, &["--literal-pathspecs", "add", "--"], paths, None)?;
    Ok(())
}

pub fn unstage(dir: &Path, paths: &[PathBuf]) -> Result<(), OpError> {
    ensure_paths(paths)?;
    ensure_checkout_root(dir)?;
    if git::status(dir)?.head.is_none() {
        run(
            dir,
            &[
                "--literal-pathspecs",
                "rm",
                "--cached",
                "-f",
                "-q",
                "-r",
                "--ignore-unmatch",
                "--",
            ],
            paths,
            None,
        )?;
    } else {
        run(
            dir,
            &["--literal-pathspecs", "reset", "-q", "--"],
            paths,
            None,
        )?;
    }
    Ok(())
}

pub fn commit(dir: &Path, message: &str) -> Result<String, OpError> {
    if message.trim().is_empty() {
        return Err(OpError::EmptyMessage);
    }
    ensure_checkout_root(dir)?;
    let merging = run(
        dir,
        &["rev-parse", "-q", "--verify", "MERGE_HEAD"],
        &[],
        None,
    )
    .is_ok();
    if !merging && git::status(dir)?.changes.staged == 0 {
        return Err(OpError::NothingStaged);
    }
    run(dir, &["commit", "-q", "-F", "-"], &[], Some(message))?;
    Ok(run(dir, &["rev-parse", "HEAD"], &[], None)?
        .trim()
        .to_owned())
}

pub fn fetch(dir: &Path, remote: Option<&str>) -> Result<(), OpError> {
    ensure_checkout_root(dir)?;
    match remote {
        Some(remote) => run(dir, &["fetch", "--quiet", "--", remote], &[], None)?,
        None => run(dir, &["fetch", "--quiet", "--all"], &[], None)?,
    };
    Ok(())
}

pub fn pull_ff_only(dir: &Path) -> Result<(), OpError> {
    ensure_checkout_root(dir)?;
    run(
        dir,
        &["pull", "--quiet", "--ff-only", "--no-recurse-submodules"],
        &[],
        None,
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRequest<'a> {
    pub remote: &'a str,
    pub branch: Option<&'a str>,
    pub set_upstream: bool,
    pub confirm_work: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub url: String,
    pub ownership: Ownership,
}

pub fn push_destinations(
    dir: &Path,
    config: &Config,
    remote: &str,
) -> Result<Vec<Destination>, OpError> {
    let remote = git::remotes(dir)?
        .into_iter()
        .find(|candidate| candidate.name == remote)
        .ok_or_else(|| OpError::NoSuchRemote(remote.to_owned()))?;
    Ok(if remote.push_locations.is_empty() {
        vec![Destination {
            ownership: config.ownership(&remote.location),
            url: remote.url,
        }]
    } else {
        remote
            .push_locations
            .iter()
            .zip(remote.push_urls)
            .map(|(location, url)| Destination {
                ownership: config.ownership(location),
                url,
            })
            .collect()
    })
}

pub fn push_checked(
    dir: &Path,
    config: &Config,
    request: &PushRequest,
    confirmed: &[Destination],
) -> Result<(), OpError> {
    let now = push_destinations(dir, config, request.remote)?;
    if now != confirmed {
        return Err(OpError::DestinationsChanged);
    }
    push(dir, config, request)
}

pub fn push_confirmed(
    dir: &Path,
    config: &Config,
    request: &PushRequest,
    confirmed: &[Destination],
    expected_head: &str,
) -> Result<(), OpError> {
    let head = git::status(dir)?.head;
    if head.as_deref() != Some(expected_head)
        || !expected_head.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err(OpError::HeadChanged);
    }
    if push_destinations(dir, config, request.remote)? != confirmed {
        return Err(OpError::DestinationsChanged);
    }
    push_source(dir, config, request, Some(expected_head))
}

pub fn push(dir: &Path, config: &Config, request: &PushRequest) -> Result<(), OpError> {
    push_source(dir, config, request, None)
}

fn push_source(
    dir: &Path,
    config: &Config,
    request: &PushRequest,
    source: Option<&str>,
) -> Result<(), OpError> {
    ensure_checkout_root(dir)?;
    let remote = git::remotes(dir)?
        .into_iter()
        .find(|remote| remote.name == request.remote)
        .ok_or_else(|| OpError::NoSuchRemote(request.remote.to_owned()))?;
    let destinations: Vec<(&crate::remote::RemoteLocation, &String)> =
        if remote.push_locations.is_empty() {
            vec![(&remote.location, &remote.url)]
        } else {
            remote
                .push_locations
                .iter()
                .zip(&remote.push_urls)
                .collect()
        };
    if !request.confirm_work
        && let Some((_, url)) = destinations
            .iter()
            .find(|(location, _)| config.ownership(location) == Ownership::Work)
    {
        return Err(OpError::WorkRemoteNeedsConfirmation {
            remote: remote.name.clone(),
            url: (*url).clone(),
        });
    }
    let branch = match request.branch {
        Some(branch) => branch.to_owned(),
        None => git::status(dir)?.branch.ok_or(OpError::Detached)?,
    };
    if branch.contains(['*', '?', '[', ':', '^', '~', ' ', '\\'])
        || run(dir, &["check-ref-format", "--branch", &branch], &[], None).is_err()
        || run(
            dir,
            &[
                "rev-parse",
                "-q",
                "--verify",
                &format!("refs/heads/{branch}"),
            ],
            &[],
            None,
        )
        .is_err()
    {
        return Err(OpError::InvalidBranch(branch));
    }
    let mut args = vec!["push", "--quiet", "--no-recurse-submodules"];
    if request.set_upstream {
        args.push("--set-upstream");
    }
    let source = source.map_or_else(|| format!("refs/heads/{branch}"), str::to_owned);
    let refspec = format!("{source}:refs/heads/{branch}");
    args.extend(["--", request.remote, refspec.as_str()]);
    run(dir, &args, &[], None)?;
    Ok(())
}

fn ensure_paths(paths: &[PathBuf]) -> Result<(), OpError> {
    if paths.is_empty() {
        Err(OpError::NoPaths)
    } else {
        Ok(())
    }
}

fn ensure_checkout_root(dir: &Path) -> Result<(), OpError> {
    let toplevel = run(dir, &["rev-parse", "--show-toplevel"], &[], None)?;
    let toplevel = toplevel.trim_end_matches('\n');
    let canonical =
        |path: &Path| crate::platform::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if canonical(Path::new(toplevel)) == canonical(dir) {
        Ok(())
    } else {
        Err(OpError::NotCheckoutRoot {
            project: dir.to_owned(),
            toplevel: toplevel.to_owned(),
        })
    }
}

pub const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

fn run(
    dir: &Path,
    args: &[&str],
    paths: &[PathBuf],
    input: Option<&str>,
) -> Result<String, GitError> {
    let mut command = git::command(dir);
    command
        .args(args)
        .args(paths.iter().map(|path| path.as_os_str()));
    let output = git::output_with_input(command, input.map(str::as_bytes), WRITE_TIMEOUT)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(GitError::Failed {
            args: args.join(" "),
            stderr: crate::remote::redact_url(String::from_utf8_lossy(&output.stderr).trim()),
        })
    }
}
