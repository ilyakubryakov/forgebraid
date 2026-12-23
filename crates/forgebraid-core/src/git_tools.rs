use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::Config;
use crate::git::{self, ChangedFile};
use crate::git_ops::{DiffScope, OpError, ensure_checkout_root, run};
use crate::remote::Ownership;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Op(#[from] OpError),
    #[error(transparent)]
    Git(#[from] git::GitError),
    #[error("the selected item changed or is unavailable, refresh and try again")]
    Stale,
    #[error("save or stash your changes before this operation")]
    Dirty,
    #[error("no tracked changes to stash")]
    NoChanges,
    #[error("this is a work project, confirm explicitly with --confirm-work")]
    Work,
    #[error("git returned an unsupported record")]
    Record,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub date: String,
    pub subject: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Branch {
    pub name: String,
    pub head: String,
    pub current: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Worktree {
    #[serde(serialize_with = "crate::lossy::path")]
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub lock: Option<String>,
    pub prunable: bool,
    pub included_in_primary: bool,
    pub main: bool,
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn log(dir: &Path, args: &[&str]) -> Result<Vec<Entry>, Error> {
    let output = git::run_bytes(dir, args, &[0])?;
    output
        .split(|&byte| byte == 0)
        .filter(|row| !row.is_empty())
        .map(|row| {
            let text = String::from_utf8_lossy(row);
            let mut fields = text.splitn(3, '\t');
            let id = fields
                .next()
                .filter(|id| oid(id))
                .ok_or(Error::Record)?
                .to_owned();
            let date = fields.next().ok_or(Error::Record)?.to_owned();
            let subject = fields.next().ok_or(Error::Record)?.to_owned();
            Ok(Entry { id, date, subject })
        })
        .collect()
}

pub fn history(dir: &Path) -> Result<Vec<Entry>, Error> {
    ensure_checkout_root(dir)?;
    if git::status(dir)?.head.is_none() {
        return Ok(vec![]);
    }
    log(
        dir,
        &[
            "log",
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--max-count=100",
            "--format=%H%x09%as%x09%s",
            "HEAD",
            "--",
        ],
    )
}

pub fn stashes(dir: &Path) -> Result<Vec<Entry>, Error> {
    ensure_checkout_root(dir)?;
    log(
        dir,
        &[
            "stash",
            "list",
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--format=%H%x09%as%x09%gs",
        ],
    )
}

pub fn branches(dir: &Path) -> Result<Vec<Branch>, Error> {
    ensure_checkout_root(dir)?;
    let output = git::run_bytes(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(HEAD)%09%(objectname)%09%(refname:strip=2)",
            "refs/heads/",
        ],
        &[0],
    )?;
    let text = std::str::from_utf8(&output).map_err(|_| Error::Record)?;
    text.lines()
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let current = parts.next() == Some("*");
            let head = parts
                .next()
                .filter(|id| oid(id))
                .ok_or(Error::Record)?
                .to_owned();
            let name = parts.next().ok_or(Error::Record)?.to_owned();
            Ok(Branch {
                name,
                head,
                current,
            })
        })
        .collect()
}

pub fn worktrees(dir: &Path) -> Result<Vec<Worktree>, Error> {
    ensure_checkout_root(dir)?;
    let output = git::run_bytes(dir, &["worktree", "list", "--porcelain", "-z"], &[0])?;
    let mut list = Vec::new();
    for field in output.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            list.push(Worktree {
                path: crate::platform::path_from_bytes(path),
                head: None,
                branch: None,
                lock: None,
                prunable: false,
                included_in_primary: false,
                main: list.is_empty(),
            });
            continue;
        }
        let item = list.last_mut().ok_or(Error::Record)?;
        let text = String::from_utf8_lossy(field);
        if let Some(head) = text.strip_prefix("HEAD ") {
            item.head = Some(head.to_owned());
        }
        if let Some(branch) = text.strip_prefix("branch refs/heads/") {
            item.branch = Some(branch.to_owned());
        }
        if text == "locked" || text.starts_with("locked ") {
            item.lock = Some(text.strip_prefix("locked ").unwrap_or("").to_owned());
        }
        if text == "prunable" || text.starts_with("prunable ") {
            item.prunable = true;
        }
    }
    if list.len() > 1
        && let Some(base) = list
            .first()
            .and_then(|item| item.head.as_deref())
            .filter(|s| oid(s) && !s.bytes().all(|b| b == b'0'))
    {
        let heads = git::run_bytes(
            dir,
            &[
                "for-each-ref",
                &format!("--merged={base}"),
                "--format=%(objectname)",
                "refs/heads/",
            ],
            &[0],
        )?;
        let merged: std::collections::HashSet<_> = heads.split(|&b| b == b'\n').collect();
        for item in list.iter_mut().skip(1) {
            item.included_in_primary = item
                .head
                .as_ref()
                .is_some_and(|id| oid(id) && merged.contains(id.as_bytes()));
        }
    }
    Ok(list)
}

pub fn patch(dir: &Path, id: &str) -> Result<String, Error> {
    ensure_checkout_root(dir)?;
    if !oid(id) {
        return Err(Error::Stale);
    }
    let bytes = git::run_bytes(
        dir,
        &[
            "show",
            "--format=",
            "--patch",
            "--no-show-signature",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            id,
            "--",
        ],
        &[0],
    )?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn file_diff(dir: &Path, file: &ChangedFile, scope: DiffScope) -> Result<String, Error> {
    ensure_checkout_root(dir)?;
    if !git::changed_files(dir)?.contains(file) {
        return Err(Error::Stale);
    }
    let mut command = git::command(dir);
    command.args([
        "--literal-pathspecs",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotePath=true",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    if scope == DiffScope::Staged {
        command.arg("--cached");
    }
    command.arg("--").arg(&file.raw_path);
    if let Some(original) = &file.raw_original_path {
        command.arg(original);
    }
    let result = git::output_with_timeout(command, git::READ_TIMEOUT)?;
    if !result.status.success() {
        return Err(git::GitError::Failed {
            args: "diff".into(),
            stderr: crate::remote::redact_url(&String::from_utf8_lossy(&result.stderr)),
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

#[derive(Debug, Clone)]
pub enum Change {
    NewBranch(String),
    Switch { name: String, head: String },
    SaveStash(String),
    ApplyStash(String),
    Lock { path: PathBuf, locked: bool },
}

pub const LOCK_REASON: &str = "Protected by ForgeBraid";

pub fn apply(
    dir: &Path,
    config: &Config,
    change: &Change,
    confirm_work: bool,
) -> Result<(), Error> {
    ensure_checkout_root(dir)?;
    if !confirm_work {
        let kind = git::checkout_kind(dir).ok_or(Error::Stale)?;
        if git::inspect(dir, kind).ownership(config) == Ownership::Work {
            return Err(Error::Work);
        }
    }
    match change {
        Change::Switch { name, .. } | Change::NewBranch(name) => {
            if name.starts_with('-')
                || name == "HEAD"
                || name.contains("@{")
                || run(dir, &["check-ref-format", "--branch", name], &[], None).is_err()
            {
                return Err(OpError::InvalidBranch(name.clone()).into());
            }
            if !git::status(dir)?.changes.is_clean() {
                return Err(Error::Dirty);
            }
            let mut args = vec![
                "switch",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                "--no-guess",
            ];
            if let Change::Switch { head, .. } = change {
                if !branches(dir)?
                    .iter()
                    .any(|b| b.name == *name && b.head == *head)
                {
                    return Err(Error::Stale);
                }
            } else {
                args.push("-c");
            }
            args.push(name);
            run(dir, &args, &[], None)?;
        }
        Change::SaveStash(message) => {
            let status = git::status(dir)?;
            if status.changes.staged == 0 && status.changes.unstaged == 0 {
                return Err(Error::NoChanges);
            }
            if status.changes.conflicted > 0 {
                return Err(Error::Dirty);
            }
            let mut args = vec!["stash", "push"];
            if !message.trim().is_empty() {
                args.extend(["-m", message]);
            }
            run(dir, &args, &[], None)?;
        }
        Change::ApplyStash(id) => {
            let status = git::status(dir)?;
            if !status.changes.is_clean() {
                return Err(Error::Dirty);
            }
            if !stashes(dir)?.iter().any(|s| s.id == *id) {
                return Err(Error::Stale);
            }
            run(dir, &["stash", "apply", "--index", id], &[], None)?;
        }
        Change::Lock { path, locked } => {
            let canonical = crate::canonicalize(dir.join(path)).ok();
            let entry = worktrees(dir)?
                .into_iter()
                .find(|entry| {
                    !entry.main
                        && !entry.prunable
                        && (entry.path == *path
                            || canonical
                                .as_ref()
                                .is_some_and(|resolved| entry.path == *resolved))
                        && if *locked {
                            entry.lock.is_none()
                        } else {
                            entry.lock.as_deref() == Some(LOCK_REASON)
                        }
                })
                .ok_or(Error::Stale)?;
            let args: &[&str] = if *locked {
                &["worktree", "lock", "--reason", LOCK_REASON, "--"]
            } else {
                &["worktree", "unlock", "--"]
            };
            run(dir, args, &[entry.path], None)?;
        }
    }
    Ok(())
}
