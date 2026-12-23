//! Removing a project: always to the system trash, never for good, after a plan that
//! shows what would be lost (uncommitted changes, unpushed commits, stashes, linked
//! worktrees) and refuses while a program works inside the folder.

use std::path::{Component, Path, PathBuf};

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
    /// Git checkouts inside the folder, so a confirmation does not carry over to a
    /// checkout put in place of one the user saw.
    #[serde(skip)]
    pub nested: Vec<NestedCheckout>,
    /// Names this plan: what the user confirms with `fbraid remove --yes --confirm`.
    pub id: String,
}

/// What identifies a git checkout inside the removed folder: the folder, its `.git` entry
/// and, for a linked checkout, where the `.git` file points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedCheckout {
    pub path: PathBuf,
    pub identity: Option<FileIdentity>,
    pub git_identity: Option<FileIdentity>,
    pub gitfile: Option<Vec<u8>>,
}

impl NestedCheckout {
    fn of(path: PathBuf) -> Self {
        let git = path.join(".git");
        Self {
            identity: platform::file_identity(&path),
            git_identity: platform::file_identity(&git),
            gitfile: git
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
                .then(|| read_gitfile(&git)),
            path,
        }
    }
}

/// Git itself refuses a `.git` file over 1 MiB, so more is never needed to tell two apart.
fn read_gitfile(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(1 << 20).read_to_end(&mut bytes);
    }
    bytes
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
    let mut plan = plan_without_id(request, config);
    plan.id = plan.fingerprint();
    plan
}

/// Refuses a path whose last part is not the folder's own name (`..`, `.`) or is a
/// link (a symbolic link, a Windows junction): trashing would hit the folder it points at.
fn refuse_indirect(path: &Path) -> Option<String> {
    let lexical: PathBuf = path.components().collect();
    if !matches!(lexical.components().next_back(), Some(Component::Normal(_))) {
        return Some(format!(
            "{} does not end in a folder name; give the folder's own path",
            path.display()
        ));
    }
    let is_link = lexical
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink());
    let itself = platform::file_identity(&lexical);
    let resolves_elsewhere = itself.is_some() && itself != platform::identity_following(&lexical);
    (is_link || resolves_elsewhere).then(|| {
        format!(
            "{} is a link; remove the link itself, or the folder it points at by its own path",
            path.display()
        )
    })
}

fn plan_without_id(request: &RemoveRequest, config: &Config) -> RemovePlan {
    if let Some(blocker) = refuse_indirect(&request.path) {
        return RemovePlan {
            path: request.path.clone(),
            blockers: vec![blocker],
            ..RemovePlan::default()
        };
    }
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
    let projects_root = request
        .projects_root
        .as_ref()
        .map(|root| platform::canonicalize(root).unwrap_or_else(|_| root.clone()));
    if let Some(root) = &projects_root
        && !path.starts_with(root)
    {
        plan.blockers.push(format!(
            "{} is outside the projects root {}",
            path.display(),
            root.display()
        ));
    }
    let home = crate::config::home_dir().map(|home| platform::canonicalize(&home).unwrap_or(home));
    if let Some(home) = &home {
        plan.warnings
            .extend(crate::fleetwright::path_warnings(home, &path));
    }
    let protected = [projects_root.clone(), home];
    for root in protected.into_iter().flatten().chain(
        config
            .resolved_additional_roots()
            .into_iter()
            .map(|root| platform::canonicalize(&root).unwrap_or(root)),
    ) {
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
    if let Some(root) = &projects_root
        && inside_work_checkout(&path, root, config)
    {
        plan.work = true;
        plan.warnings
            .push("this folder is inside a work checkout".into());
    }
    if let Some(kind) = git::checkout_kind(&path) {
        let warnings = warn_about_git(&path, &path, kind, config, &mut plan.work);
        plan.warnings.extend(warnings);
    }
    if plan.blockers.is_empty() {
        warn_about_nested(&path, config, &mut plan);
    }
    plan
}

fn inside_work_checkout(path: &Path, root: &Path, config: &Config) -> bool {
    path.ancestors()
        .skip(1)
        .take_while(|ancestor| ancestor.starts_with(root))
        .any(|ancestor| {
            git::checkout_kind(ancestor).is_some() && has_work_remotes(ancestor, config)
        })
}

/// A checkout whose remotes cannot be read counts as work: the safe side for a warning.
pub fn has_work_remotes(checkout: &Path, config: &Config) -> bool {
    git::remotes(checkout).map_or(true, |remotes| {
        remotes
            .iter()
            .flat_map(git::Remote::locations)
            .any(|location| config.ownership(location) == Ownership::Work)
    })
}

fn warn_about_nested(path: &Path, config: &Config, plan: &mut RemovePlan) {
    let mut checkouts = Vec::new();
    let mut unreadable = 0;
    find_checkouts(path, &mut checkouts, &mut unreadable);
    checkouts.sort();
    checkouts.dedup();
    for checkout in checkouts {
        if checkout == path {
            if git::checkout_kind(path).is_none() {
                plan.work = true;
                plan.warnings.push(
                    "the folder has a .git entry that could not be read; treated as a work project"
                        .into(),
                );
            }
            plan.nested.push(NestedCheckout::of(checkout));
            continue;
        }
        let relative = checkout
            .strip_prefix(path)
            .unwrap_or(&checkout)
            .display()
            .to_string();
        let Some(kind) = git::checkout_kind(&checkout) else {
            plan.work = true;
            plan.warnings.push(format!(
                "{relative}: a git checkout that could not be read; treated as a work project"
            ));
            plan.nested.push(NestedCheckout::of(checkout));
            continue;
        };
        let warnings = warn_about_git(&checkout, path, kind, config, &mut plan.work);
        if warnings.is_empty() {
            plan.warnings
                .push(format!("{relative}: a git checkout inside the folder"));
        }
        plan.warnings.extend(
            warnings
                .into_iter()
                .map(|warning| format!("{relative}: {warning}")),
        );
        plan.nested.push(NestedCheckout::of(checkout));
    }
    if unreadable > 0 {
        plan.warnings.push(format!(
            "could not check {unreadable} folder(s) for nested git checkouts"
        ));
    }
}

/// Every git checkout at or below `root` at any depth, hidden and dependency folders included:
/// unlike the catalogue, removal must not miss one. Links are not followed; a folder is a
/// checkout when it lists a `.git` entry, which needs no lookup permission inside it.
fn find_checkouts(root: &Path, found: &mut Vec<PathBuf>, unreadable: &mut usize) {
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            *unreadable += 1;
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                *unreadable += 1;
                continue;
            };
            if entry.file_name().eq_ignore_ascii_case(".git") {
                found.push(dir.clone());
                continue;
            }
            match entry.file_type() {
                Ok(file_type) if file_type.is_dir() && !file_type.is_symlink() => {
                    pending.push(entry.path())
                }
                Ok(_) => {}
                Err(_) => *unreadable += 1,
            }
        }
    }
}

impl RemovePlan {
    fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        let mut add = |part: &[u8]| {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        };
        add(self.path.as_os_str().as_encoded_bytes());
        add(format!("{:?}", self.identity).as_bytes());
        add(&[u8::from(self.work)]);
        add(format!("{:?}", self.partial_process_check).as_bytes());
        for text in self.blockers.iter().chain(&self.warnings) {
            add(text.as_bytes());
        }
        for checkout in &self.nested {
            add(format!("{checkout:?}").as_bytes());
        }
        hasher
            .finalize()
            .iter()
            .take(6)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// True when this fresh plan is the same folder and adds nothing the user did not see.
    pub fn within(&self, confirmed: &RemovePlan) -> bool {
        self.path == confirmed.path
            && self.identity.is_some()
            && self.identity == confirmed.identity
            && self
                .nested
                .iter()
                .all(|checkout| confirmed.nested.contains(checkout))
            && (!self.work || confirmed.work)
            && self
                .warnings
                .iter()
                .all(|warning| confirmed.warnings.contains(warning))
            && (self.partial_process_check.is_none() || confirmed.partial_process_check.is_some())
    }
}

/// `removed` is the folder going to the trash: linked worktrees inside it go along.
fn warn_about_git(
    path: &Path,
    removed: &Path,
    kind: CheckoutKind,
    config: &Config,
    work: &mut bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let state = git::inspect(path, kind);
    let is_work = state.ownership(config) == Ownership::Work;
    *work |= is_work;
    match &state.status {
        Some(status) => {
            let changes = &status.changes;
            let changed =
                changes.staged + changes.unstaged + changes.untracked + changes.conflicted;
            if changed > 0 {
                warnings.push(format!(
                    "{changed} uncommitted change(s) would only survive in the trash"
                ));
            }
            if status.upstream.is_none() && status.head.is_some() {
                warnings.push(
                    "the current branch has no upstream: its commits may exist only here".into(),
                );
            }
        }
        None => warnings.push("the git state could not be read".into()),
    }
    match unpushed_commits(path) {
        Some(0) => {}
        Some(unpushed) => warnings.push(format!(
            "{unpushed} commit(s) on local branches are on no remote branch"
        )),
        None => warnings.push(
            "could not count the commits on local branches that are on no remote branch".into(),
        ),
    }
    let stashes = git_lines(path, &["stash", "list"]);
    if stashes > 0 {
        warnings.push(format!("{stashes} stash entries would go with it"));
    }
    if kind == CheckoutKind::Repository {
        let linked = count_linked_worktrees(path, removed);
        if linked > 0 {
            warnings.push(format!(
                "{linked} linked worktree(s) elsewhere depend on this repository and would break"
            ));
        }
    }
    if kind == CheckoutKind::Worktree {
        warnings.push(
            "this is a linked worktree: its repository keeps a record of it until `git worktree prune`"
                .into(),
        );
    }
    if is_work {
        warnings.push("this is a work project (its remotes are not marked personal)".into());
    }
    warnings
}

/// Commits reachable from a local branch but from no remote-tracking branch, so a
/// branch other than the current one is counted too.
fn unpushed_commits(path: &Path) -> Option<usize> {
    let mut command = git::command(path);
    command.env("GIT_NO_LAZY_FETCH", "1").args([
        "rev-list",
        "--count",
        "--branches",
        "--not",
        "--remotes",
    ]);
    let output = git::output_with_timeout(command, std::time::Duration::from_secs(60)).ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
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

fn count_linked_worktrees(path: &Path, removed: &Path) -> usize {
    let mut command = git::command(path);
    command.args(["worktree", "list", "--porcelain", "-z"]);
    let Ok(output) = git::output_with_timeout(command, std::time::Duration::from_secs(60)) else {
        return 0;
    };
    String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|worktree| {
            let worktree = platform::canonicalize(worktree).unwrap_or_else(|_| worktree.clone());
            !worktree.starts_with(removed)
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
