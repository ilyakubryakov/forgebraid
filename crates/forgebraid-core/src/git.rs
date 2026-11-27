use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::config::Config;
use crate::remote::{Ownership, RemoteLocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    Repository,
    Worktree,
    Submodule,
    Gitfile,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

impl Changes {
    pub fn is_clean(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub changes: Changes,
}

impl Status {
    pub fn upstream_gone(&self) -> bool {
        self.upstream.is_some() && self.ahead.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub location: RemoteLocation,
    pub push_urls: Vec<String>,
    pub push_locations: Vec<RemoteLocation>,
}

impl Remote {
    pub fn locations(&self) -> impl Iterator<Item = &RemoteLocation> {
        std::iter::once(&self.location).chain(&self.push_locations)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitState {
    pub checkout: CheckoutKind,
    pub status: Option<Status>,
    pub remotes: Vec<Remote>,
    pub remotes_known: bool,
    pub errors: Vec<String>,
}

impl GitState {
    pub fn ownership(&self, config: &Config) -> Ownership {
        if !self.remotes_known {
            return Ownership::Work;
        }
        self.remotes
            .iter()
            .flat_map(Remote::locations)
            .map(|location| config.ownership(location))
            .max()
            .unwrap_or(Ownership::Local)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Failed { args: String, stderr: String },
}

pub fn checkout_kind(dir: &Path) -> Option<CheckoutKind> {
    let dot_git = dir.join(".git");
    let metadata = std::fs::metadata(&dot_git).ok()?;
    if metadata.is_dir() {
        return Some(CheckoutKind::Repository);
    }
    let text = std::fs::read_to_string(&dot_git).unwrap_or_default();
    let target = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(|target| target.trim().replace('\\', "/"))
        .unwrap_or_default();
    Some(if target.contains("/worktrees/") {
        CheckoutKind::Worktree
    } else if target.contains("/modules/") {
        CheckoutKind::Submodule
    } else {
        CheckoutKind::Gitfile
    })
}

pub fn inspect(dir: &Path, checkout: CheckoutKind) -> GitState {
    let mut errors = Vec::new();
    let status = status(dir)
        .map_err(|error| errors.push(error.to_string()))
        .ok();
    let remotes = remotes(dir).map_err(|error| errors.push(error.to_string()));
    GitState {
        checkout,
        status,
        remotes_known: remotes.is_ok(),
        remotes: remotes.unwrap_or_default(),
        errors,
    }
}

pub fn status(dir: &Path) -> Result<Status, GitError> {
    let output = run(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--ignore-submodules=dirty",
            "--untracked-files=normal",
        ],
        &[0],
    )?;
    Ok(parse_status(&output))
}

pub fn remotes(dir: &Path) -> Result<Vec<Remote>, GitError> {
    let names = run(dir, &["remote"], &[0])?;
    names
        .lines()
        .filter(|name| !name.is_empty())
        .map(|name| {
            let fetch = urls(dir, name, false)?;
            let push = urls(dir, name, true)?;
            let url = fetch.first().cloned().unwrap_or_default();
            let push_urls: Vec<String> = push.into_iter().filter(|push| *push != url).collect();
            Ok(Remote {
                name: name.to_owned(),
                location: RemoteLocation::parse(&url),
                url: redact_url(&url),
                push_locations: push_urls
                    .iter()
                    .map(|url| RemoteLocation::parse(url))
                    .collect(),
                push_urls: push_urls.iter().map(|url| redact_url(url)).collect(),
            })
        })
        .collect()
}

fn urls(dir: &Path, name: &str, push: bool) -> Result<Vec<String>, GitError> {
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.extend(["--", name]);
    Ok(run(dir, &args, &[0])?.lines().map(str::to_owned).collect())
}

pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_owned();
    };
    let is_http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let userinfo = match userinfo.split_once(':') {
        Some((user, _)) if !is_http => format!("{user}:***"),
        _ if is_http => "***".to_owned(),
        _ => userinfo.to_owned(),
    };
    format!("{scheme}://{userinfo}@{host}{path}")
}

const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_QUARANTINE_PATH",
];

pub(crate) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    for name in REPOSITORY_ENV {
        command.env_remove(name);
    }
    command
        .arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

fn run(dir: &Path, args: &[&str], ok_codes: &[i32]) -> Result<String, GitError> {
    // Reads must not write: --no-optional-locks keeps `git status` from refreshing the
    // index, and fsmonitor is off because it can start a daemon or run a configured hook.
    let output = command(dir)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    match output.status.code() {
        Some(code) if ok_codes.contains(&code) => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        _ => Err(GitError::Failed {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }),
    }
}

fn parse_status(output: &str) -> Status {
    let mut status = Status::default();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            parse_header(header, &mut status);
            continue;
        }
        let mut fields = record.splitn(3, ' ');
        match fields.next() {
            Some(kind @ ("1" | "2")) => {
                let xy = fields.next().unwrap_or("..").as_bytes();
                if xy.first().is_some_and(|&x| x != b'.') {
                    status.changes.staged += 1;
                }
                if xy.get(1).is_some_and(|&y| y != b'.') {
                    status.changes.unstaged += 1;
                }
                if kind == "2" {
                    records.next();
                }
            }
            Some("u") => status.changes.conflicted += 1,
            Some("?") => status.changes.untracked += 1,
            _ => {}
        }
    }
    status
}

fn parse_header(header: &str, status: &mut Status) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };
    match key {
        "branch.oid" if value != "(initial)" => status.head = Some(value.into()),
        "branch.head" if value != "(detached)" => status.branch = Some(value.into()),
        "branch.upstream" => status.upstream = Some(value.into()),
        "branch.ab" => {
            for part in value.split(' ') {
                if let Some(count) = part.strip_prefix('+') {
                    status.ahead = count.parse().ok();
                } else if let Some(count) = part.strip_prefix('-') {
                    status.behind = count.parse().ok();
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_records() {
        let output = [
            "# branch.oid 1234abcd",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 M. N... 100644 100644 100644 aaa bbb staged.txt",
            "1 .M N... 100644 100644 100644 aaa bbb changed.txt",
            "2 R. N... 100644 100644 100644 aaa bbb R100 new name.txt",
            "old name.txt",
            "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
            "? new.txt",
            "? another new.txt",
            "",
        ]
        .join("\0");
        let status = parse_status(&output);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.head.as_deref(), Some("1234abcd"));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (Some(2), Some(1)));
        assert_eq!(
            status.changes,
            Changes {
                staged: 2,
                unstaged: 1,
                untracked: 2,
                conflicted: 1,
            }
        );
    }

    #[test]
    fn parses_detached_and_initial_heads() {
        let status = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
        assert_eq!(status.head, None);
        assert_eq!(status.branch, None);
    }

    #[test]
    fn redacts_credentials() {
        assert_eq!(
            redact_url("https://alice:token@git.example.org/a/b.git"),
            "https://***@git.example.org/a/b.git"
        );
        assert_eq!(
            redact_url("https://ghp_token@github.com/a/b"),
            "https://***@github.com/a/b"
        );
        assert_eq!(
            redact_url("ssh://git@git.example.org:22/a/b"),
            "ssh://git@git.example.org:22/a/b"
        );
        assert_eq!(redact_url("git@github.com:a/b"), "git@github.com:a/b");
    }
}
