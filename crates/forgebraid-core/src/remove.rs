//! Removing a project: always to the system trash, never for good, after a plan that
//! shows what would be lost (uncommitted changes, unpushed commits, stashes, linked
//! worktrees) and refuses while a program works inside the folder.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::git::{self, CheckoutKind};
use crate::remote::Ownership;
use crate::{Config, FileIdentity, Support, lossy, platform};

#[derive(Debug, Clone)]
pub struct RemoveRequest {
    pub path: PathBuf,
    /// The projects root; the root itself and anything above it are never removed.
    pub projects_root: Option<PathBuf>,
    /// The user saw that the process check could not inspect every process of theirs.
    pub accept_partial_process_check: bool,
    /// The plan the user agreed to; removal refuses when the folder or its warnings changed since.
    pub confirmed: Option<RemovePlan>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RemovePlan {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    /// Reasons the folder cannot be removed now.
    pub blockers: Vec<String>,
    /// What would be lost or left behind; removing still needs the user's yes.
    pub warnings: Vec<String>,
    pub work: bool,
    /// Set when the process check could not inspect every process of the user.
    pub partial_process_check: Option<&'static str>,
    #[serde(skip)]
    pub identity: Option<FileIdentity>,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error("{} cannot be removed:\n{}", path.display(), blockers.join("\n"))]
    Blocked {
        path: PathBuf,
        blockers: Vec<String>,
    },
    #[error(
        "the active-process check is incomplete ({0}); stop programs that may work in the folder and confirm to go on"
    )]
    PartialProcessCheck(&'static str),
    #[error("{} changed since the removal was confirmed; review it again", .0.path.display())]
    Changed(Box<RemovePlan>),
    #[error("cannot move {path} to the trash: {message}")]
    Trash { path: PathBuf, message: String },
}

pub fn plan(request: &RemoveRequest, config: &Config) -> RemovePlan {
    let path = platform::canonicalize(&request.path).unwrap_or_else(|_| request.path.clone());
    let mut plan = RemovePlan {
        path: path.clone(),
        identity: platform::file_identity(&path),
        ..RemovePlan::default()
    };
    if !path.is_dir() {
        plan.blockers
            .push(format!("{} is not a folder", path.display()));
        return plan;
    }
    let protected = [
        request
            .projects_root
            .as_ref()
            .map(|root| platform::canonicalize(root).unwrap_or_else(|_| root.clone())),
        crate::config::home_dir(),
    ];
    for root in protected.into_iter().flatten() {
        if root.starts_with(&path) {
            plan.blockers.push(format!(
                "{} holds {}; only a single project can be removed",
                path.display(),
                root.display()
            ));
        }
    }
    if path.parent().is_none() {
        plan.blockers.push("the root of a file system".into());
    }
    let (processes, support) = platform::processes_inside(&path);
    for process in processes {
        plan.blockers.push(format!(
            "process {} ({}) works inside {}",
            process.pid,
            process.command,
            process.cwd.display()
        ));
    }
    match support {
        Support::Full => {}
        Support::Partial(reason) => plan.partial_process_check = Some(reason),
        Support::Unsupported(reason) => plan.blockers.push(format!(
            "the active-process check is not available on this system: {reason}"
        )),
    }
    if let Some(kind) = git::checkout_kind(&path) {
        warn_about_git(&path, kind, config, &mut plan);
    }
    plan
}

impl RemovePlan {
    /// True when this fresh plan is the same folder and adds nothing the user did not see.
    pub fn within(&self, confirmed: &RemovePlan) -> bool {
        self.path == confirmed.path
            && self.identity.is_some()
            && self.identity == confirmed.identity
            && (!self.work || confirmed.work)
            && self
                .warnings
                .iter()
                .all(|warning| confirmed.warnings.contains(warning))
            && (self.partial_process_check.is_none() || confirmed.partial_process_check.is_some())
    }
}

fn warn_about_git(path: &Path, kind: CheckoutKind, config: &Config, plan: &mut RemovePlan) {
    let state = git::inspect(path, kind);
    plan.work = state.ownership(config) == Ownership::Work;
    match &state.status {
        Some(status) => {
            let changes = &status.changes;
            let changed =
                changes.staged + changes.unstaged + changes.untracked + changes.conflicted;
            if changed > 0 {
                plan.warnings.push(format!(
                    "{changed} uncommitted change(s) would only survive in the trash"
                ));
            }
            match (&status.upstream, status.ahead) {
                (Some(upstream), Some(ahead)) if ahead > 0 => plan
                    .warnings
                    .push(format!("{ahead} commit(s) not pushed to {upstream}")),
                (None, _) if status.head.is_some() => plan.warnings.push(
                    "the current branch has no upstream: its commits may exist only here".into(),
                ),
                _ => {}
            }
        }
        None => plan.warnings.push("the git state could not be read".into()),
    }
    let stashes = git_lines(path, &["stash", "list"]);
    if stashes > 0 {
        plan.warnings
            .push(format!("{stashes} stash entr(ies) would go with it"));
    }
    let worktrees = git_lines(path, &["worktree", "list", "--porcelain"]);
    if kind == CheckoutKind::Repository && worktrees > 0 {
        let linked = count_linked_worktrees(path);
        if linked > 0 {
            plan.warnings.push(format!(
                "{linked} linked worktree(s) elsewhere depend on this repository and would break"
            ));
        }
    }
    if kind == CheckoutKind::Worktree {
        plan.warnings.push(
            "this is a linked worktree: its repository keeps a record of it until `git worktree prune`"
                .into(),
        );
    }
    if plan.work {
        plan.warnings
            .push("this is a work project (its remotes are not marked personal)".into());
    }
}

fn git_lines(path: &Path, args: &[&str]) -> usize {
    let mut command = git::command(path);
    command.args(args);
    git::output_with_timeout(command, std::time::Duration::from_secs(60))
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        })
        .unwrap_or(0)
}

fn count_linked_worktrees(path: &Path) -> usize {
    let mut command = git::command(path);
    command.args(["worktree", "list", "--porcelain"]);
    let Ok(output) = git::output_with_timeout(command, std::time::Duration::from_secs(60)) else {
        return 0;
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|worktree| {
            let worktree = platform::canonicalize(worktree).unwrap_or_else(|_| worktree.clone());
            !worktree.starts_with(path)
        })
        .count()
}

/// Plans again and moves the folder to the trash if nothing blocks; a partial process
/// check needs `accept_partial_process_check`. Warnings are the caller's to confirm.
pub fn remove(request: &RemoveRequest, config: &Config) -> Result<RemovePlan, RemoveError> {
    let plan = plan(request, config);
    if !plan.blockers.is_empty() {
        return Err(RemoveError::Blocked {
            path: plan.path.clone(),
            blockers: plan.blockers,
        });
    }
    if let Some(reason) = plan.partial_process_check
        && !request.accept_partial_process_check
    {
        return Err(RemoveError::PartialProcessCheck(reason));
    }
    if let Some(confirmed) = &request.confirmed
        && !plan.within(confirmed)
    {
        return Err(RemoveError::Changed(Box::new(plan)));
    }
    if plan.identity.is_none() || platform::file_identity(&plan.path) != plan.identity {
        return Err(RemoveError::Changed(Box::new(plan)));
    }
    trash_context()
        .delete(&plan.path)
        .map_err(|error| RemoveError::Trash {
            path: plan.path.clone(),
            message: error.to_string(),
        })?;
    Ok(plan)
}

fn trash_context() -> trash::TrashContext {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::default();
    // The default asks Finder through AppleScript, which needs automation consent and times
    // out without a desktop session.
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context
}
