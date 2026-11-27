use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::remote::RemoteLocation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    Repository,
    Linked,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub name: String,
    pub url: String,
    pub location: RemoteLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitState {
    pub checkout: CheckoutKind,
    pub status: Option<Status>,
    pub remotes: Vec<Remote>,
    pub errors: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Failed { args: String, stderr: String },
}

pub fn checkout_kind(dir: &Path) -> Option<CheckoutKind> {
    let metadata = dir.join(".git").symlink_metadata().ok()?;
    Some(if metadata.is_dir() {
        CheckoutKind::Repository
    } else {
        CheckoutKind::Linked
    })
}

pub fn inspect(dir: &Path, checkout: CheckoutKind) -> GitState {
    let mut errors = Vec::new();
    let status = status(dir)
        .map_err(|error| errors.push(error.to_string()))
        .ok();
    let remotes = remotes(dir)
        .map_err(|error| errors.push(error.to_string()))
        .unwrap_or_default();
    GitState {
        checkout,
        status,
        remotes,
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
        ],
        &[0],
    )?;
    Ok(parse_status(&output))
}

pub fn remotes(dir: &Path) -> Result<Vec<Remote>, GitError> {
    let output = run(
        dir,
        &[
            "config",
            "--local",
            "-z",
            "--get-regexp",
            r"^remote\..*\.url$",
        ],
        &[0, 1],
    )?;
    Ok(parse_remotes(&output))
}

fn run(dir: &Path, args: &[&str], ok_codes: &[i32]) -> Result<String, GitError> {
    // --no-optional-locks keeps `git status` from refreshing the index, so reading a
    // repository never writes to it and never races the user's own git commands.
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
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

fn parse_remotes(output: &str) -> Vec<Remote> {
    output
        .split('\0')
        .filter_map(|entry| {
            let (key, url) = entry.split_once('\n')?;
            let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
            Some(Remote {
                name: name.into(),
                url: url.into(),
                location: RemoteLocation::parse(url),
            })
        })
        .collect()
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
    fn parses_remote_names_with_dots() {
        let remotes = parse_remotes(
            "remote.origin.url\ngit@github.com:alice/tool.git\0remote.my.fork.url\n/srv/tool\0",
        );
        let names: Vec<_> = remotes.iter().map(|remote| remote.name.as_str()).collect();
        assert_eq!(names, ["origin", "my.fork"]);
    }
}
