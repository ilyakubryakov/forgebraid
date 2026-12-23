use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::git::{self, CheckoutKind};
use crate::pathforms::{self, HomePair, Spelled, Style};
use crate::platform::{self, FileIdentity, Support};
use crate::references::{self, Encoding, Form, Kind, Reference, normalize};

#[cfg(test)]
mod forms_tests;
#[cfg(test)]
use forms_tests::processes_inside;
#[cfg(not(test))]
use platform::processes_inside;

pub const PLAN_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub version: u32,
    pub id: String,
    pub from: PathBuf,
    pub to: PathBuf,
    pub steps: Vec<Step>,
    pub manual: Vec<Manual>,
    pub blockers: Vec<String>,
    pub git_before: Vec<GitSnapshot>,
    #[serde(default)]
    pub adopt: bool,
    #[serde(default)]
    pub from_identity: Option<FileIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    MoveDirectory {
        from: PathBuf,
        to: PathBuf,
    },
    EditFile {
        file: PathBuf,
        file_after: PathBuf,
        before: String,
        after: String,
        edits: Vec<Edit>,
    },
    Relink {
        link: PathBuf,
        link_after: PathBuf,
        old: PathBuf,
        new: PathBuf,
    },
    MoveAgentData {
        agent: String,
        from: PathBuf,
        to: PathBuf,
        #[serde(default)]
        identity: Option<FileIdentity>,
    },
    RepairWorktrees {
        repository: PathBuf,
        repository_before: PathBuf,
        worktrees: Vec<PathBuf>,
        worktrees_before: Vec<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub line: usize,
    pub column: usize,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manual {
    pub file: PathBuf,
    pub line: usize,
    #[serde(default)]
    pub column: usize,
    pub reason: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSnapshot {
    pub path: PathBuf,
    pub path_after: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    #[serde(default)]
    pub changed: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PlanRequest {
    pub from: PathBuf,
    pub to: PathBuf,
    pub search_roots: Vec<PathBuf>,
    pub projects_root: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub agent_homes: Option<crate::hub::homes::AgentHomes>,
    pub adopt: bool,
    /// The user saw that the active-process check could not inspect every process of
    /// theirs and wants to apply anyway. A process found inside the folder, or a check
    /// that cannot run at all, still blocks.
    pub accept_partial_process_check: bool,
}

impl PlanRequest {
    fn prefix_pairs(&self, from: &Path, to: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut pairs = vec![(from.to_owned(), to.to_owned())];
        for written in self.projects_root.iter().chain(self.home.iter()) {
            let written = references::absolute(written);
            let Ok(canonical) = crate::platform::canonicalize(&written) else {
                continue;
            };
            if canonical == written {
                continue;
            }
            if let Ok(rest) = from.strip_prefix(&canonical) {
                let alias_to = match to.strip_prefix(&canonical) {
                    Ok(to_rest) => join_rest(&written, to_rest),
                    Err(_) => to.to_owned(),
                };
                pairs.push((join_rest(&written, rest), alias_to));
            }
        }
        pairs
    }

    fn aliases(&self, target: &Path) -> Vec<PathBuf> {
        let written: Vec<PathBuf> = self
            .projects_root
            .iter()
            .chain(self.home.iter())
            .cloned()
            .collect();
        references::aliases_of(target, &written)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("path is not valid UTF-8: {0}")]
    NotUtf8(PathBuf),
    #[error("plan version {0} is not supported")]
    Version(u32),
    #[error("the plan has blockers:\n{}", .0.join("\n"))]
    Blocked(Vec<String>),
    #[error(
        "the active-process check is incomplete ({0}); stop programs that may work in the folder, such as file sync, and confirm to go on"
    )]
    PartialProcessCheck(&'static str),
    #[error("{0} changed since the plan was made; make a new plan")]
    Changed(PathBuf),
    #[error("edit does not match {file}:{line}:{column}")]
    EditMismatch {
        file: PathBuf,
        line: usize,
        column: usize,
    },
    #[error(transparent)]
    Git(#[from] git::GitError),
    #[error("journal {0}: {1}")]
    Journal(PathBuf, String),
    #[error("rollback stopped: {0} was edited after the move; restore it by hand from {1}")]
    NewerEdit(PathBuf, PathBuf),
    #[error("another move or rollback is running in the journal folder {0}")]
    JournalBusy(PathBuf),
    #[error("the plan contains a step a fresh plan would not make: {0}")]
    Untrusted(String),
    #[error("apply failed: {error}; rollback: {rollback}")]
    Failed { error: String, rollback: String },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> MoveError + '_ {
    move |source| MoveError::Io {
        path: path.to_owned(),
        source,
    }
}

pub fn plan(request: &PlanRequest) -> Result<Plan, MoveError> {
    if request.adopt {
        return plan_adopt(request);
    }
    let from = crate::platform::canonicalize(&request.from).map_err(io(&request.from))?;
    let to = absolute(&request.to)?;
    for path in [&from, &to] {
        if path.to_str().is_none() {
            return Err(MoveError::NotUtf8(path.clone()));
        }
    }
    plan_paths(request, from, to)
}

fn plan_adopt(request: &PlanRequest) -> Result<Plan, MoveError> {
    let to = crate::platform::canonicalize(&request.to).map_err(io(&request.to))?;
    let from = absolute(&request.from)?;
    for path in [&from, &to] {
        if path.to_str().is_none() {
            return Err(MoveError::NotUtf8(path.clone()));
        }
    }
    plan_paths(request, from, to)
}

fn plan_paths(request: &PlanRequest, from: PathBuf, to: PathBuf) -> Result<Plan, MoveError> {
    let adopt = request.adopt;
    let here = if adopt { to.clone() } else { from.clone() };
    let mut blockers = Vec::new();
    if adopt {
        if from.symlink_metadata().is_ok() {
            blockers.push(format!(
                "{} still exists; use a normal move instead",
                from.display()
            ));
        }
        if !to.is_dir() {
            blockers.push(format!("{} is not a folder", to.display()));
        }
    } else if to.exists() {
        blockers.push(format!("destination {} already exists", to.display()));
    }
    if pathforms::starts_with(&to, &from, pathforms::case_insensitive(&from)) {
        blockers.push("destination is inside the folder being moved".into());
    }
    if request.projects_root.as_deref().map(normalize).as_deref() == Some(from.as_path()) {
        blockers.push("cannot move the projects root itself".into());
    }
    if !adopt && !platform::same_filesystem(&from, &to) {
        blockers.push(
            "destination is on another filesystem; copy-verified moves are not supported yet"
                .into(),
        );
    }
    if !adopt && let Some(repository) = inside_other_repository(&to, &from) {
        blockers.push(format!(
            "destination is inside the repository {}; move it there by hand if that is intended",
            repository.display()
        ));
    }
    if !adopt && git::checkout_kind(&from) == Some(CheckoutKind::Submodule) {
        blockers.push(
            "moving a submodule on its own is not supported; use `git mv` in the superproject"
                .into(),
        );
    }
    let (processes, support) = processes_inside(&here);
    for process in processes {
        blockers.push(format!(
            "process {} ({}) works inside {}; close it first",
            process.pid,
            process.command,
            process.cwd.display()
        ));
    }
    blockers.extend(unchecked_processes(support));
    let partial_process_check = match support {
        Support::Partial(reason) => Some(reason),
        _ => None,
    };

    let checkouts = checkouts_inside(&here);
    let mut git_before = Vec::new();
    let mut steps = Vec::new();
    if !adopt {
        steps.push(Step::MoveDirectory {
            from: from.clone(),
            to: to.clone(),
        });
    }
    let after = |path: &Path| {
        if adopt {
            path.to_owned()
        } else {
            map_path(path, &from, &to)
        }
    };
    let before = |path: &Path| {
        if adopt {
            map_path(path, &to, &from)
        } else {
            path.to_owned()
        }
    };
    let mut repairs = Vec::new();
    for (path, kind) in &checkouts {
        if let Ok(status) = git::status(path) {
            let changed = changed_set(path);
            git_before.push(GitSnapshot {
                changed,
                path: before(path),
                path_after: after(path),
                head: status.head,
                branch: status.branch,
                staged: status.changes.staged,
                unstaged: status.changes.unstaged,
                untracked: status.changes.untracked,
            });
        }
        match kind {
            CheckoutKind::Repository => {
                let worktrees = linked_worktrees(path)?;
                if !worktrees.is_empty() {
                    repairs.push(Step::RepairWorktrees {
                        repository: after(path),
                        repository_before: before(path),
                        worktrees: worktrees.iter().map(|worktree| after(worktree)).collect(),
                        worktrees_before: worktrees
                            .iter()
                            .map(|worktree| before(worktree))
                            .collect(),
                    });
                }
            }
            CheckoutKind::Worktree => repairs.push(Step::RepairWorktrees {
                repository: after(path),
                repository_before: before(path),
                worktrees: Vec::new(),
                worktrees_before: Vec::new(),
            }),
            CheckoutKind::Submodule | CheckoutKind::Gitfile => {}
        }
    }

    let report = references::find(&references::Search {
        aliases: request.aliases(&from),
        target: from.clone(),
        roots: request.search_roots.clone(),
        projects_root: request.projects_root.clone(),
        home: request.home.clone(),
        include_inside: true,
    });
    let mut manual = Vec::new();
    if let Some(home) = &request.home {
        for reason in crate::fleetwright::path_warnings(home, &from) {
            manual.push(Manual {
                file: from.clone(),
                line: 0,
                column: 0,
                reason,
                excerpt: String::new(),
            });
        }
    }
    if let Some(reason) = partial_process_check {
        manual.push(Manual {
            file: here.clone(),
            line: 0,
            column: 0,
            reason: format!(
                "the active-process check is incomplete ({reason}): make sure no program \
                 works inside the folder before applying"
            ),
            excerpt: String::new(),
        });
    }
    for (paths, reason) in [
        (&report.unreadable, "could not be read; check it by hand"),
        (
            &report.skipped_large,
            "too large to search; check it by hand",
        ),
    ] {
        for path in paths {
            manual.push(Manual {
                file: path.clone(),
                line: 0,
                column: 0,
                reason: reason.into(),
                excerpt: String::new(),
            });
        }
    }
    let file_links = report.file_links;
    let mut all = report.references;
    if adopt {
        manual.push(Manual {
            file: to.clone(),
            line: 0,
            column: 0,
            reason: "relative paths that leave the moved folder were not checked; the folder was moved before planning".into(),
            excerpt: String::new(),
        });
    } else {
        all.extend(references::find_outgoing(&from).references);
    }
    let module_configs: Vec<PathBuf> = checkouts
        .iter()
        .filter(|(_, kind)| *kind == CheckoutKind::Repository)
        .flat_map(|(path, _)| module_config_files(&path.join(".git").join("modules")))
        .collect();
    if !module_configs.is_empty() {
        let modules = references::find(&references::Search {
            aliases: request.aliases(&from),
            target: from.clone(),
            roots: module_configs,
            projects_root: None,
            home: None,
            include_inside: true,
        });
        all.extend(
            modules
                .references
                .into_iter()
                .filter(|reference| reference.form == Form::Absolute),
        );
    }
    all.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    let mut by_file: Vec<(PathBuf, Vec<Reference>)> = Vec::new();
    for reference in all {
        match by_file.last_mut() {
            Some((file, list)) if *file == reference.file => list.push(reference),
            _ => by_file.push((reference.file.clone(), vec![reference])),
        }
    }
    let context = Context::new(
        request.prefix_pairs(&from, &to),
        &from,
        &to,
        request.home.as_deref().map(references::absolute),
    );
    for (file, list) in by_file {
        let (links, text): (Vec<Reference>, Vec<Reference>) = list
            .into_iter()
            .partition(|reference| reference.form == Form::Symlink);
        for link in links {
            let step = relink(&link, &context);
            let duplicate = steps.iter().any(|existing| {
                matches!((existing, &step), (Step::Relink { link: a, .. }, Step::Relink { link: b, .. }) if a == b)
            });
            if !duplicate {
                steps.push(step);
            }
        }
        if text.is_empty() {
            continue;
        }
        let links = file_links.get(&file).cloned().unwrap_or_default();
        if let Some(step) = plan_file(&file, &links, &text, &context, &mut manual)? {
            steps.push(step);
        }
    }
    if let Some(root) = sync_root(&here).or_else(|| sync_root(&resolve_existing_prefix(&to))) {
        manual.push(Manual {
            file: root.clone(),
            line: 0,
            column: 0,
            reason: if adopt {
                "this folder is synced; make sure the other machines have received the move before applying".into()
            } else {
                "this folder is synced to other machines: pause syncing elsewhere while applying, then run `fbraid move adopt` with the same paths on each other machine".into()
            },
            excerpt: String::new(),
        });
    }
    let from_identity = identity(if adopt { &to } else { &from });
    if let Some(homes) = &request.agent_homes {
        let olds = crate::hub::claude::folders_of(homes, &from);
        let new = crate::hub::claude::project_folder(homes, &to);
        if olds.len() > 1 {
            for old in &olds {
                manual.push(Manual {
                    file: old.clone(),
                    line: 0,
                    column: 0,
                    reason: "Claude Code keeps several folders for this project whose names differ only in case; move and merge them by hand".into(),
                    excerpt: String::new(),
                });
            }
        } else if let Some(old) = olds.into_iter().next()
            && old != new
        {
            let taken = new.symlink_metadata().is_ok()
                || !crate::hub::claude::folders_of(homes, &to).is_empty();
            if taken {
                manual.push(Manual {
                    file: new,
                    line: 0,
                    column: 0,
                    reason: format!(
                        "Claude Code already has a folder for the new path; merge {} into it by hand",
                        old.display()
                    ),
                    excerpt: String::new(),
                });
            } else if let Some(other) = foreign_session(&old, &from, style_fold(&from)) {
                manual.push(Manual {
                    file: old,
                    line: 0,
                    column: 0,
                    reason: format!(
                        "the Claude Code folder is shared with {} (same folder name); move its data by hand",
                        other.display()
                    ),
                    excerpt: String::new(),
                });
            } else {
                steps.push(Step::MoveAgentData {
                    agent: "claude_code".into(),
                    identity: identity(&old),
                    from: old,
                    to: new,
                });
            }
        }
    }
    steps.extend(repairs);

    Ok(Plan {
        version: PLAN_VERSION,
        id: plan_id(),
        from,
        to,
        steps,
        manual,
        blockers,
        git_before,
        adopt,
        from_identity,
    })
}

struct Context<'a> {
    from: &'a Path,
    to: &'a Path,
    prefixes: Vec<(PathBuf, PathBuf)>,
    home: Option<PathBuf>,
    style: Style,
    spelled: Vec<(Spelled, Spelled)>,
    home_pairs: Vec<HomePair>,
}

impl<'a> Context<'a> {
    fn new(
        prefixes: Vec<(PathBuf, PathBuf)>,
        from: &'a Path,
        to: &'a Path,
        home: Option<PathBuf>,
    ) -> Self {
        let style = Style::of(from);
        let spelled = prefixes
            .iter()
            .filter_map(|(old, new)| Some((pathforms::spell(old)?, pathforms::spell(new)?)))
            .collect();
        let home_pairs = match &home {
            Some(home) if style.flexible() => prefixes
                .iter()
                .filter_map(|(old, new)| {
                    let from = pathforms::relative_names(&pathforms::strip_prefix(
                        old, home, style.fold,
                    )?)?;
                    let to = match pathforms::strip_prefix(new, home, style.fold) {
                        Some(rest) => Ok(pathforms::relative_names(&rest)?),
                        None => Err(pathforms::spell(new)?),
                    };
                    (!from.is_empty()).then_some(HomePair { from, to })
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            from,
            to,
            prefixes,
            home,
            style,
            spelled,
            home_pairs,
        }
    }

    fn map(&self, path: &Path) -> PathBuf {
        map_path(path, self.from, self.to)
    }
}

fn relink(reference: &Reference, context: &Context) -> Step {
    let old = PathBuf::from(&reference.matched);
    let link_after = context.map(&reference.file);
    let new = if old.is_absolute() {
        context
            .prefixes
            .iter()
            .find_map(|(from, to)| {
                normalize(&old)
                    .strip_prefix(from)
                    .ok()
                    .map(|rest| join_rest(to, rest))
            })
            .map(|new| keep_link_slash(&reference.matched, new))
            .unwrap_or_else(|| context.map(&reference.resolves_to))
    } else {
        let base = link_after.parent().unwrap_or(Path::new("/"));
        let relative = relative_path(base, &context.map(&reference.resolves_to));
        if reference.matched.ends_with('/') {
            PathBuf::from(format!("{}/", relative.display()))
        } else {
            relative
        }
    };
    Step::Relink {
        link: reference.file.clone(),
        link_after,
        old,
        new,
    }
}

fn keep_link_slash(old: &str, new: PathBuf) -> PathBuf {
    if old.ends_with('/') {
        PathBuf::from(format!("{}/", new.display()))
    } else {
        new
    }
}

fn join_rest(base: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(rest)
    }
}

const LOCK_FILES: &[&str] = &[
    "flake.lock",
    "Cargo.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "poetry.lock",
    "Gemfile.lock",
    "composer.lock",
    "go.sum",
    "npm-shrinkwrap.json",
];

fn special_file(file: &Path) -> Option<&'static str> {
    let name = file.file_name()?.to_str()?;
    if file.ends_with(".codex/config.toml")
        || (name == "config.toml" && file.parent()?.ends_with(".codex"))
    {
        return Some(
            "Codex trust for the new path is confirmed explicitly: open Codex in the new folder and accept it; then remove the old entry",
        );
    }
    if LOCK_FILES.contains(&name) || name.ends_with(".lock") {
        return Some("lock file: regenerate it with its tool after the move instead of editing it");
    }
    None
}

fn sync_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|ancestor| ancestor.join(".stfolder").exists())
        .map(Path::to_owned)
}

fn plan_file(
    file: &Path,
    links: &[PathBuf],
    list: &[Reference],
    context: &Context,
    manual: &mut Vec<Manual>,
) -> Result<Option<Step>, MoveError> {
    let note = |reference: &Reference, reason: &str| Manual {
        file: reference.file.clone(),
        line: reference.line,
        column: reference.column,
        reason: reason.into(),
        excerpt: reference.excerpt.clone(),
    };
    let metadata = std::fs::metadata(file).map_err(io(file))?;
    let blocker = {
        if platform::hard_links(file).map_err(io(file))? > 1 {
            Some("file has several hard links; edit it by hand so they stay linked")
        } else if !platform::owned_by_current_user(&metadata) {
            Some("file belongs to another user; edit it by hand")
        } else {
            special_file(file).or_else(|| links.iter().find_map(|link| special_file(link)))
        }
    };
    if let Some(reason) = blocker {
        manual.extend(
            list.iter()
                .filter(|reference| reference.kind != Kind::History)
                .map(|reference| note(reference, reason)),
        );
        manual.extend(
            list.iter()
                .filter(|reference| reference.kind == Kind::History)
                .map(|reference| note(reference, "history is never edited")),
        );
        return Ok(None);
    }
    let bytes = std::fs::read(file).map_err(io(file))?;
    let Some((text, encoding)) = Encoding::decode(&bytes) else {
        manual.extend(
            list.iter()
                .map(|reference| note(reference, "file is not UTF-8")),
        );
        return Ok(None);
    };
    let text = text.as_str();
    let file_after = map_path(file, context.from, context.to);
    let mut edits = Vec::new();
    for reference in list {
        if reference.kind == Kind::History {
            manual.push(note(reference, "history is never edited"));
            continue;
        }
        if reference.kind == Kind::Unsupported {
            manual.push(note(
                reference,
                "file encoding is not supported; check it by hand",
            ));
            continue;
        }
        match rewrite(reference, &file_after, text, context) {
            Ok(Some(new)) => edits.push(Edit {
                line: reference.line,
                column: reference.column,
                old: reference.matched.clone(),
                new,
            }),
            Ok(None) => {}
            Err(reason) => manual.push(note(reference, reason)),
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    let after = apply_edits(text, &edits).ok_or_else(|| MoveError::EditMismatch {
        file: file.to_owned(),
        line: edits[0].line,
        column: edits[0].column,
    })?;
    Ok(Some(Step::EditFile {
        file: file.to_owned(),
        file_after,
        before: digest(&bytes),
        after: digest(&encoding.encode(&after)),
        edits,
    }))
}

fn rewrite(
    reference: &Reference,
    file_after: &Path,
    _text: &str,
    context: &Context,
) -> Result<Option<String>, &'static str> {
    let matched = reference.matched.as_str();
    let style = context.style;
    // A path this system spells in several ways is rewritten in the way it was written;
    // one it cannot spell (a UNC share) falls back to the exact rewrite below.
    let flexible = if style.flexible() {
        match reference.form {
            Form::Absolute => pathforms::rewrite_absolute(matched, &context.spelled, style),
            Form::Home => pathforms::rewrite_home(matched, &context.home_pairs, style),
            Form::FileUrl => {
                pathforms::rewrite_file_url(matched, &context.spelled, style, |text, encoded| {
                    if encoded {
                        references::percent_encode_path(text)
                    } else {
                        references::percent_encode_unsafe(text)
                    }
                })
            }
            _ => None,
        }
    } else {
        None
    };
    let new = match reference.form {
        _ if flexible.is_some() => flexible.unwrap_or_default(),
        Form::Absolute => {
            let found = context.prefixes.iter().find_map(|(from, to)| {
                let from = from.to_string_lossy();
                matched
                    .strip_prefix(from.as_ref())
                    .filter(|rest| {
                        rest.is_empty()
                            || rest.starts_with('/')
                            || (cfg!(windows) && rest.starts_with('\\'))
                    })
                    .map(|rest| format!("{}{rest}", to.display()))
            });
            match found {
                Some(new) => new,
                None => return Err("absolute path in an unexpected form"),
            }
        }
        Form::Home => {
            let prefix = ["${HOME}", "$HOME", "%h", "~"]
                .into_iter()
                .find(|prefix| matched.starts_with(&format!("{prefix}/")))
                .ok_or("home path in an unexpected form")?;
            let after_home = &matched[prefix.len() + 1..];
            let home = context.home.as_deref().ok_or("home is unknown")?;
            let from_rest = context
                .prefixes
                .iter()
                .filter_map(|(from, _)| from.strip_prefix(home).ok())
                .map(|rest| rest.to_string_lossy().into_owned())
                .find(|rest| {
                    after_home
                        .strip_prefix(rest.as_str())
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
                })
                .ok_or("home path in an unexpected form")?;
            let suffix = &after_home[from_rest.len()..];
            match context.to.strip_prefix(home) {
                Ok(rest) => format!("{prefix}/{}{suffix}", rest.display()),
                Err(_) => format!("{}{suffix}", context.to.display()),
            }
        }
        Form::Relative | Form::Outgoing => {
            let base = file_after.parent().unwrap_or(Path::new("/"));
            let target = if reference.form == Form::Outgoing {
                reference.resolves_to.clone()
            } else {
                context.map(&reference.resolves_to)
            };
            let relative = relative_path(base, &target);
            let relative = relative.to_string_lossy();
            if cfg!(windows) {
                windows_relative(matched, &relative)
            } else if matched.starts_with("./") && !relative.starts_with("../") {
                format!("./{relative}")
            } else {
                relative.into_owned()
            }
        }
        Form::FileUrl => {
            let decoded = matched
                .strip_prefix("file://")
                .and_then(references::percent_decode)
                .ok_or("file URL in an unexpected form")?;
            let found = context.prefixes.iter().find_map(|(from, to)| {
                let from = from.to_string_lossy();
                decoded
                    .strip_prefix(from.as_ref())
                    .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                    .map(|rest| format!("{}{rest}", to.display()))
            });
            let encoded_before = matched.contains('%');
            match found {
                Some(new) if encoded_before => {
                    format!("file://{}", references::percent_encode_path(&new))
                }
                Some(new) => format!("file://{}", references::percent_encode_unsafe(&new)),
                None => return Err("file URL in an unexpected form"),
            }
        }
        Form::RootRelative => {
            return Err("possible reference relative to the projects root; check by hand");
        }
        Form::Symlink => return Err("symlink handled separately"),
    };
    let new = keep_trailing_slash(matched, new);
    Ok((new != matched).then_some(new))
}

/// `relative`, made with `\`, spelled with the separator `old` was written with: `/`,
/// `\` or the escaped `\\`, with its leading `./` and trailing separator.
fn windows_relative(old: &str, relative: &str) -> String {
    let separator = if old.contains("\\\\") {
        "\\\\"
    } else if old.contains('\\') {
        "\\"
    } else {
        "/"
    };
    let mut new = relative.replace('\\', separator);
    let dot = format!(".{separator}");
    if old.starts_with(&dot) && !new.starts_with("..") {
        new = format!("{dot}{new}");
    }
    if old.ends_with(['/', '\\']) && !new.ends_with(separator) {
        new.push_str(separator);
    }
    new
}

fn keep_trailing_slash(old: &str, new: String) -> String {
    if old.ends_with('/') && !new.ends_with('/') {
        format!("{new}/")
    } else {
        new
    }
}

pub fn apply_edits(text: &str, edits: &[Edit]) -> Option<String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let mut ordered: Vec<&Edit> = edits.iter().collect();
    ordered.sort_by_key(|edit| std::cmp::Reverse((edit.line, edit.column)));
    for edit in ordered {
        let line = lines.get_mut(edit.line.checked_sub(1)?)?;
        let start = line
            .char_indices()
            .nth(edit.column.checked_sub(1)?)
            .map(|(index, _)| index)?;
        if !line[start..].starts_with(&edit.old) {
            return None;
        }
        line.replace_range(start..start + edit.old.len(), &edit.new);
    }
    Some(lines.concat())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Started,
    Applied,
    RolledBack,
    Repaired,
}

#[derive(Debug, Serialize, Deserialize)]
struct LogEntry {
    step: usize,
    status: Status,
    #[serde(default)]
    created_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Journal {
    pub dir: PathBuf,
}

impl Journal {
    pub fn for_plan(journal_root: &Path, plan: &Plan) -> Self {
        Self {
            dir: journal_root.join(&plan.id),
        }
    }

    fn backup(&self, step: usize) -> PathBuf {
        self.dir.join("backups").join(step.to_string())
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join("log.jsonl")
    }

    fn append(&self, entry: &LogEntry) -> Result<(), MoveError> {
        use std::io::Write;
        let path = self.log_path();
        let cut_short = std::fs::read(&path)
            .map(|bytes| bytes.last().is_some_and(|&byte| byte != b'\n'))
            .unwrap_or(false);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(io(&path))?;
        let mut line = serde_json::to_string(entry)
            .map_err(|error| MoveError::Journal(path.clone(), error.to_string()))?;
        if cut_short {
            line.insert(0, '\n');
        }
        writeln!(file, "{line}").map_err(io(&path))?;
        file.sync_all().map_err(io(&path))
    }

    fn entries(&self) -> Result<Vec<LogEntry>, MoveError> {
        let path = self.log_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(io(&path)(error)),
        };
        // A crash can leave a cut-off line; rollback checks every step against the file
        // system anyway, so unreadable lines are skipped instead of blocking a rollback.
        Ok(bytes
            .split(|&byte| byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect())
    }

    pub fn plan(&self) -> Result<Plan, MoveError> {
        read_plan(&self.dir.join("plan.json"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct JournalSummary {
    pub id: String,
    pub dir: PathBuf,
    pub from: PathBuf,
    pub to: PathBuf,
    pub adopt: bool,
    pub total_steps: usize,
    pub applied_steps: usize,
    pub rolled_back_steps: usize,
    pub pending_rollback_steps: usize,
    pub has_recorded_steps: bool,
    pub repaired_after_rollback: bool,
}

impl JournalSummary {
    pub fn fully_applied(&self) -> bool {
        self.applied_steps == self.total_steps && self.rolled_back_steps == 0
    }

    pub fn rolled_back(&self) -> bool {
        self.rolled_back_steps > 0
    }
}

impl Journal {
    pub fn summary(&self) -> Result<JournalSummary, MoveError> {
        let plan = self.plan()?;
        let entries = self.entries()?;
        let count = |status: Status| {
            let mut steps: Vec<usize> = entries
                .iter()
                .filter(|entry| entry.status == status)
                .map(|entry| entry.step)
                .collect();
            steps.sort_unstable();
            steps.dedup();
            steps.len()
        };
        Ok(JournalSummary {
            id: plan.id.clone(),
            dir: self.dir.clone(),
            from: plan.from.clone(),
            to: plan.to.clone(),
            adopt: plan.adopt,
            total_steps: plan.steps.len(),
            applied_steps: count(Status::Applied),
            rolled_back_steps: count(Status::RolledBack),
            pending_rollback_steps: pending_rollback(&entries, plan.steps.len()).len(),
            has_recorded_steps: has_recorded_steps(&entries, plan.steps.len()),
            repaired_after_rollback: entries.iter().any(|entry| entry.status == Status::Repaired),
        })
    }
}

pub fn journals(journal_root: &Path) -> Vec<JournalSummary> {
    let mut found: Vec<JournalSummary> = std::fs::read_dir(journal_root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_str().is_some_and(valid_id))
                .filter_map(|entry| Journal { dir: entry.path() }.summary().ok())
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| b.id.cmp(&a.id));
    found
}

pub fn write_new_plan(plan: &Plan, path: &Path) -> Result<(), MoveError> {
    let text = serde_json::to_string_pretty(plan)
        .map_err(|error| MoveError::Journal(path.to_owned(), error.to_string()))?;
    write_new(path, text.as_bytes()).map_err(io(path))
}

pub fn write_plan(plan: &Plan, path: &Path) -> Result<(), MoveError> {
    let text = serde_json::to_string_pretty(plan)
        .map_err(|error| MoveError::Journal(path.to_owned(), error.to_string()))?;
    write_atomic(path, text.as_bytes(), None, None)
}

pub fn read_plan(path: &Path) -> Result<Plan, MoveError> {
    let text = std::fs::read_to_string(path).map_err(io(path))?;
    let plan: Plan = serde_json::from_str(&text)
        .map_err(|error| MoveError::Journal(path.to_owned(), error.to_string()))?;
    if plan.version != PLAN_VERSION {
        return Err(MoveError::Version(plan.version));
    }
    Ok(plan)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|character| character.is_ascii_digit() || character == '-')
}

pub fn check_against_fresh_plan(plan: &Plan, request: &PlanRequest) -> Result<(), MoveError> {
    if !valid_id(&plan.id) {
        return Err(MoveError::Untrusted(format!(
            "invalid plan id {:?}",
            plan.id
        )));
    }
    let fresh = self::plan(request)?;
    if !fresh.blockers.is_empty() {
        return Err(MoveError::Blocked(fresh.blockers));
    }
    if fresh
        .manual
        .iter()
        .any(|item| item.reason.starts_with("Fleetwright ") && !plan.manual.contains(item))
    {
        return Err(MoveError::Untrusted(
            "Fleetwright tasks changed. Generate a new plan.".into(),
        ));
    }
    if fresh.adopt != plan.adopt {
        return Err(MoveError::Untrusted(
            "the plan kind differs from the request".into(),
        ));
    }
    if fresh.from != plan.from || fresh.to != plan.to {
        return Err(MoveError::Untrusted(format!(
            "plan moves {} -> {}, request is {} -> {}",
            plan.from.display(),
            plan.to.display(),
            fresh.from.display(),
            fresh.to.display()
        )));
    }
    let mut position = 0;
    for step in &plan.steps {
        match fresh.steps[position..]
            .iter()
            .position(|fresh| fresh == step)
        {
            Some(offset) => position += offset + 1,
            None => return Err(MoveError::Untrusted(describe(step))),
        }
    }
    for step in &fresh.steps {
        let mandatory = matches!(
            step,
            Step::MoveDirectory { .. } | Step::RepairWorktrees { .. }
        );
        if mandatory && !plan.steps.contains(step) {
            return Err(MoveError::Untrusted(format!(
                "required step missing or changed since planning: {}",
                describe(step)
            )));
        }
    }
    Ok(())
}

fn describe(step: &Step) -> String {
    match step {
        Step::MoveDirectory { from, to } => format!("move {} -> {}", from.display(), to.display()),
        Step::EditFile { file, .. } => format!("edit {}", file.display()),
        Step::Relink { link, .. } => format!("relink {}", link.display()),
        Step::MoveAgentData {
            agent, from, to, ..
        } => {
            format!("move {agent} data {} -> {}", from.display(), to.display())
        }
        Step::RepairWorktrees { repository, .. } => {
            format!("worktree repair in {}", repository.display())
        }
    }
}

pub fn apply(
    plan: &Plan,
    request: &PlanRequest,
    journal_root: &Path,
) -> Result<Journal, MoveError> {
    if plan.version != PLAN_VERSION {
        return Err(MoveError::Version(plan.version));
    }
    let mut blockers = plan.blockers.clone();
    let journal_root = resolve_existing_prefix(&references::absolute(journal_root));
    let moved = resolve_existing_prefix(&plan.from);
    let inside_agent_data = plan.steps.iter().any(|step| {
        matches!(step, Step::MoveAgentData { from, to, .. }
            if journal_root.starts_with(resolve_existing_prefix(from))
                || journal_root.starts_with(from)
                || journal_root.starts_with(to))
    });
    if inside_agent_data
        || journal_root.starts_with(&moved)
        || journal_root.starts_with(&plan.from)
        || journal_root.starts_with(&plan.to)
    {
        blockers.push("the journal folder must be outside the moved folder".into());
    }
    if !plan.adopt && plan.from.is_dir() && !platform::same_filesystem(&plan.from, &plan.to) {
        blockers.push("destination is on another filesystem".into());
    }
    if !blockers.is_empty() {
        blockers.dedup();
        return Err(MoveError::Blocked(blockers));
    }
    // Everything below looks at the live tree, so it runs under the journal lock: a
    // move queued behind another one must see what the first one changed.
    std::fs::create_dir_all(&journal_root).map_err(io(&journal_root))?;
    let _lock = JournalLock::take(&journal_root)?;
    if plan.adopt {
        if plan.from.symlink_metadata().is_ok() {
            blockers.push(format!("{} exists again", plan.from.display()));
        }
        if !plan.to.is_dir() {
            blockers.push(format!("{} is not a folder", plan.to.display()));
        }
    } else {
        if plan.to.symlink_metadata().is_ok() {
            blockers.push(format!("destination {} already exists", plan.to.display()));
        }
        if !plan.from.is_dir() {
            blockers.push(format!("{} no longer exists", plan.from.display()));
        }
    }
    let here = if plan.adopt { &plan.to } else { &plan.from };
    if plan.from_identity.is_some() && identity(here) != plan.from_identity {
        blockers.push(format!(
            "{} is not the folder that was planned; make a new plan",
            here.display()
        ));
    }
    blockers.dedup();
    if !blockers.is_empty() {
        return Err(MoveError::Blocked(blockers));
    }
    for step in &plan.steps {
        if let Step::EditFile { file, before, .. } = step {
            let bytes = std::fs::read(file).map_err(io(file))?;
            if digest(&bytes) != *before {
                return Err(MoveError::Changed(file.clone()));
            }
        }
    }
    check_against_fresh_plan(plan, request)?;

    // The last check before the first change, so the result it acts on is as fresh as
    // possible; the fresh plan above ran its own scan, which does not count.
    let (processes, support) = processes_inside(here);
    let mut busy: Vec<String> = processes
        .into_iter()
        .map(|process| {
            format!(
                "process {} ({}) works inside {}",
                process.pid,
                process.command,
                process.cwd.display()
            )
        })
        .collect();
    busy.extend(unchecked_processes(support));
    if !busy.is_empty() {
        return Err(MoveError::Blocked(busy));
    }
    let partial_accepted = match support {
        Support::Partial(reason) if !request.accept_partial_process_check => {
            return Err(MoveError::PartialProcessCheck(reason));
        }
        Support::Partial(_) => true,
        _ => false,
    };

    let journal = Journal::for_plan(&journal_root, plan);
    match std::fs::create_dir(&journal.dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(MoveError::Journal(
                journal.dir.clone(),
                "this plan was applied before; make a new plan".into(),
            ));
        }
        Err(error) => return Err(io(&journal.dir)(error)),
    }
    std::fs::create_dir(journal.dir.join("backups")).map_err(io(&journal.dir))?;
    if partial_accepted {
        std::fs::write(journal.dir.join(PARTIAL_CHECK_ACCEPTED), b"").map_err(io(&journal.dir))?;
    }
    write_plan(plan, &journal.dir.join("plan.json"))?;
    for (index, step) in plan.steps.iter().enumerate() {
        if let Step::MoveAgentData { from, .. } = step {
            let memory = from.join("memory");
            if memory.is_dir() {
                copy_tree(
                    &memory,
                    &journal.dir.join("backups").join(format!("{index}-memory")),
                )
                .map_err(io(&memory))?;
            }
        }
        if let Step::EditFile { file, before, .. } = step {
            let backup = journal.backup(index);
            let bytes = std::fs::read(file).map_err(io(file))?;
            if digest(&bytes) != *before {
                return Err(MoveError::Changed(file.clone()));
            }
            write_new(&backup, &bytes).map_err(io(&backup))?;
        }
    }
    sync_dir(&journal.dir.join("backups"))?;
    sync_dir(&journal.dir)?;
    sync_dir(&journal_root)?;

    for (index, step) in plan.steps.iter().enumerate() {
        let created_dirs = match step {
            Step::MoveDirectory { to, .. } => missing_parents(to),
            _ => Vec::new(),
        };
        let outcome = journal
            .append(&LogEntry {
                step: index,
                status: Status::Started,
                created_dirs: created_dirs.clone(),
            })
            .and_then(|()| run_step(step, &created_dirs))
            .and_then(|()| {
                journal.append(&LogEntry {
                    step: index,
                    status: Status::Applied,
                    created_dirs: Vec::new(),
                })
            });
        if let Err(error) = outcome {
            let rollback = match rollback_locked(&journal, partial_accepted) {
                Ok(()) => "done".to_owned(),
                Err(rollback_error) => rollback_error.to_string(),
            };
            return Err(MoveError::Failed {
                error: error.to_string(),
                rollback,
            });
        }
    }
    Ok(journal)
}

fn missing_parents(path: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut parent = path.parent();
    while let Some(dir) = parent {
        if dir.exists() {
            break;
        }
        missing.push(dir.to_owned());
        parent = dir.parent();
    }
    missing.reverse();
    missing
}

fn run_step(step: &Step, created_dirs: &[PathBuf]) -> Result<(), MoveError> {
    match step {
        Step::MoveDirectory { from, to } => {
            let mut made = Vec::new();
            let result = (|| {
                for dir in created_dirs {
                    std::fs::create_dir(dir).map_err(io(dir))?;
                    made.push(dir.clone());
                }
                rename_noreplace(from, to).map_err(io(from))
            })();
            if result.is_err() {
                for dir in made.iter().rev() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
            result
        }
        Step::EditFile {
            file_after,
            before,
            after,
            edits,
            ..
        } => {
            let bytes = std::fs::read(file_after).map_err(io(file_after))?;
            if digest(&bytes) != *before {
                return Err(MoveError::Changed(file_after.clone()));
            }
            let (text, encoding) =
                Encoding::decode(&bytes).ok_or_else(|| MoveError::NotUtf8(file_after.clone()))?;
            let new = apply_edits(&text, edits).ok_or_else(|| MoveError::EditMismatch {
                file: file_after.clone(),
                line: edits.first().map_or(0, |edit| edit.line),
                column: edits.first().map_or(0, |edit| edit.column),
            })?;
            let new = encoding.encode(&new);
            if digest(&new) != *after {
                return Err(MoveError::Changed(file_after.clone()));
            }
            write_atomic(file_after, &new, Some(file_after), Some(before))
        }
        Step::Relink {
            link_after,
            old,
            new,
            ..
        } => replace_link(link_after, old, new),
        Step::MoveAgentData {
            from,
            to,
            identity: expected,
            ..
        } => {
            if expected.is_some() && identity(from) != *expected {
                return Err(MoveError::Changed(from.clone()));
            }
            rename_noreplace(from, to).map_err(io(from))
        }
        Step::RepairWorktrees {
            repository,
            worktrees,
            ..
        } => repair(repository, worktrees),
    }
}

/// Marks a journal whose move was applied although the process check was partial;
/// rolling that move back accepts the same.
const PARTIAL_CHECK_ACCEPTED: &str = "partial-process-check-accepted";

pub fn rollback(journal: &Journal) -> Result<(), MoveError> {
    rollback_accepting(journal, false)
}

/// Like [`rollback`]; `accept_partial_process_check` lets it go on when the
/// active-process check cannot inspect every process of the user.
pub fn rollback_accepting(
    journal: &Journal,
    accept_partial_process_check: bool,
) -> Result<(), MoveError> {
    let root = journal.dir.parent().unwrap_or(Path::new("/")).to_owned();
    let _lock = JournalLock::take(&root)?;
    rollback_locked(journal, accept_partial_process_check)
}

struct JournalLock {
    _lock: platform::DirLock,
}

const JOURNAL_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl JournalLock {
    fn take(dir: &Path) -> Result<Self, MoveError> {
        // Neither backend's lock can be released by deleting a file (a flock on the folder
        // itself, or a lock file nobody else can open), so one move or rollback runs at a
        // time per journal folder.
        match platform::DirLock::try_take(dir, JOURNAL_LOCK_WAIT) {
            Ok(Some(lock)) => Ok(Self { _lock: lock }),
            Ok(None) => Err(MoveError::JournalBusy(dir.to_owned())),
            Err(error) => Err(io(dir)(error)),
        }
    }
}

fn has_recorded_steps(entries: &[LogEntry], total: usize) -> bool {
    entries
        .iter()
        .any(|e| e.step < total && matches!(e.status, Status::Started | Status::Applied))
}

fn pending_rollback(entries: &[LogEntry], total: usize) -> Vec<usize> {
    let mut touched: Vec<usize> = entries
        .iter()
        .filter(|entry| matches!(entry.status, Status::Started | Status::Applied))
        .map(|entry| entry.step)
        .filter(|step| *step < total)
        .collect();
    // The record of the step that was running when a crash cut the journal can be lost, so
    // the step after the last recorded one is checked as well.
    let Some(last) = touched.iter().max() else {
        return Vec::new();
    };
    let next = last + 1;
    if next < total {
        touched.push(next);
    }
    touched.sort_unstable();
    touched.dedup();
    let reverted: std::collections::HashSet<_> = entries
        .iter()
        .filter(|e| e.status == Status::RolledBack)
        .map(|e| e.step)
        .collect();
    touched.retain(|step| !reverted.contains(step));
    touched
}

fn check_rollback_location(journal: &Journal, plan: &Plan) -> Result<(), MoveError> {
    let directory = |path: &Path| -> Result<bool, MoveError> {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(MoveError::Changed(path.to_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io(path)(error)),
        }
    };
    let location = match (directory(&plan.from)?, directory(&plan.to)?) {
        (false, true) => &plan.to,
        (true, false) if !plan.adopt => &plan.from,
        _ => {
            return Err(MoveError::Journal(
                journal.dir.clone(),
                format!(
                    "Cannot locate the moved folder unambiguously. Check {} and {} before rollback.",
                    plan.from.display(),
                    plan.to.display()
                ),
            ));
        }
    };
    if plan.from_identity.is_some() && identity(location) != plan.from_identity {
        return Err(MoveError::Journal(
            journal.dir.clone(),
            format!(
                "{} is not the folder that was moved; resolve by hand",
                location.display()
            ),
        ));
    }
    Ok(())
}

fn rollback_locked(journal: &Journal, accept_partial: bool) -> Result<(), MoveError> {
    let plan = journal.plan()?;
    let entries = journal.entries()?;
    if !has_recorded_steps(&entries, plan.steps.len()) {
        return Err(MoveError::Journal(
            journal.dir.clone(),
            "No recorded move steps. Check the folder locations manually.".into(),
        ));
    }
    // The moved folder sits at the destination until its move step is reversed; a
    // program working in it would see files change under it, as with a move.
    let moved = if plan.to.exists() {
        &plan.to
    } else {
        &plan.from
    };
    let (processes, support) = processes_inside(moved);
    let mut blockers: Vec<String> = processes
        .into_iter()
        .map(|process| {
            format!(
                "process {} ({}) works inside {}",
                process.pid,
                process.command,
                process.cwd.display()
            )
        })
        .collect();
    blockers.extend(unchecked_processes(support));
    if !blockers.is_empty() {
        return Err(MoveError::Blocked(blockers));
    }
    if let Support::Partial(reason) = support
        && !accept_partial
        && !journal.dir.join(PARTIAL_CHECK_ACCEPTED).exists()
    {
        return Err(MoveError::PartialProcessCheck(reason));
    }
    let mut created: std::collections::HashMap<usize, Vec<PathBuf>> = Default::default();
    for entry in &entries {
        if !entry.created_dirs.is_empty() {
            created.insert(entry.step, entry.created_dirs.clone());
        }
    }
    let touched = pending_rollback(&entries, plan.steps.len());
    if touched.is_empty()
        && (entries.iter().any(|e| e.status == Status::Repaired)
            || !plan
                .steps
                .iter()
                .any(|step| matches!(step, Step::RepairWorktrees { .. })))
    {
        return Ok(());
    }
    check_rollback_location(journal, &plan)?;
    for &index in touched.iter().rev() {
        let Some(step) = plan.steps.get(index) else {
            return Err(MoveError::Journal(
                journal.dir.clone(),
                format!("journal names step {index}, the plan has fewer"),
            ));
        };
        match step {
            Step::EditFile {
                file_after,
                before,
                after,
                ..
            } => {
                let current = match std::fs::read(file_after) {
                    Ok(current) => Some(current),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => return Err(io(file_after)(error)),
                };
                let backup = journal.backup(index);
                if !backup.exists() {
                    continue;
                }
                match current.as_deref().map(digest) {
                    Some(hash) if hash == *after => {
                        let original = std::fs::read(&backup).map_err(io(&backup))?;
                        if digest(&original) != *before {
                            return Err(MoveError::Journal(
                                backup.clone(),
                                "backup does not match the original; restore by hand".into(),
                            ));
                        }
                        write_atomic(file_after, &original, Some(file_after), Some(after))?;
                    }
                    Some(hash) if hash == *before => {}
                    None if !(file_after.starts_with(&plan.to) && !plan.to.exists()) => {
                        return Err(MoveError::Journal(
                            file_after.clone(),
                            format!(
                                "was removed after the move; its original is in {}",
                                backup.display()
                            ),
                        ));
                    }
                    None => {}
                    Some(_) => return Err(MoveError::NewerEdit(file_after.clone(), backup)),
                }
            }
            Step::MoveDirectory { from, to } => {
                check_rollback_location(journal, &plan)?;
                let moved = to.symlink_metadata().is_ok() && from.symlink_metadata().is_err();
                if moved && plan.from_identity.is_some() && identity(to) != plan.from_identity {
                    return Err(MoveError::Journal(
                        journal.dir.clone(),
                        format!(
                            "{} is not the folder that was moved; resolve by hand",
                            to.display()
                        ),
                    ));
                }
                if moved {
                    rename_noreplace(to, from).map_err(io(to))?;
                } else if to.symlink_metadata().is_ok() {
                    return Err(MoveError::Journal(
                        journal.dir.clone(),
                        format!(
                            "both {} and {} exist; resolve by hand",
                            from.display(),
                            to.display()
                        ),
                    ));
                }
                for dir in created.get(&index).into_iter().flatten().rev() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
            Step::Relink {
                link_after,
                old,
                new,
                ..
            } => match std::fs::read_link(link_after) {
                Ok(current) if current == *new => replace_link(link_after, new, old)?,
                Ok(current) if current == *old => {}
                Err(_) if link_after.symlink_metadata().is_err() && !plan.to.exists() => {}
                Err(_) | Ok(_) => return Err(MoveError::Changed(link_after.clone())),
            },
            Step::MoveAgentData {
                from,
                to,
                identity: expected,
                ..
            } => {
                let at_new = to.symlink_metadata().is_ok();
                let at_old = from.symlink_metadata().is_ok();
                match (at_new, at_old) {
                    (true, false) if expected.is_none() || identity(to) == *expected => {
                        rename_noreplace(to, from).map_err(io(to))?;
                    }
                    (true, true) | (true, false) => {
                        return Err(MoveError::Journal(
                            journal.dir.clone(),
                            format!(
                                "{} is not the folder that was moved, or {} was created again; resolve by hand",
                                to.display(),
                                from.display()
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            Step::RepairWorktrees { .. } => {}
        }
        journal.append(&LogEntry {
            step: index,
            status: Status::RolledBack,
            created_dirs: Vec::new(),
        })?;
    }
    if plan.from.exists() && !plan.to.exists() {
        for step in &plan.steps {
            if let Step::RepairWorktrees {
                repository_before,
                worktrees_before,
                ..
            } = step
            {
                repair(repository_before, worktrees_before)?;
            }
        }
        if plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::RepairWorktrees { .. }))
        {
            journal.append(&LogEntry {
                step: plan.steps.len(),
                status: Status::Repaired,
                created_dirs: Vec::new(),
            })?;
        }
    }
    Ok(())
}

pub use crate::platform::rename_noreplace;

#[derive(Debug, Default, Serialize)]
pub struct Verification {
    pub problems: Vec<String>,
    pub remaining_references: Vec<Reference>,
}

impl Verification {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty() && self.remaining_references.is_empty()
    }
}

pub fn verify(plan: &Plan, request: &PlanRequest) -> Verification {
    let mut result = Verification::default();
    if !plan.to.is_dir() {
        result
            .problems
            .push(format!("{} does not exist", plan.to.display()));
    }
    if plan.from.exists() {
        result
            .problems
            .push(format!("{} still exists", plan.from.display()));
    }
    for snapshot in &plan.git_before {
        let edited_inside = plan
            .steps
            .iter()
            .filter(|step| match step {
                Step::EditFile { file_after, .. }
                | Step::Relink {
                    link_after: file_after,
                    ..
                } => file_after.starts_with(&snapshot.path_after),
                _ => false,
            })
            .count() as u32;
        match git::status(&snapshot.path_after) {
            Ok(status) => {
                let changes = &status.changes;
                let edited: Vec<String> = plan
                    .steps
                    .iter()
                    .filter_map(|step| match step {
                        Step::EditFile { file_after, .. }
                        | Step::Relink {
                            link_after: file_after,
                            ..
                        } => file_after
                            .strip_prefix(&snapshot.path_after)
                            .ok()
                            .map(git_path),
                        _ => None,
                    })
                    .collect();
                let without_edits = |set: Vec<String>| -> Vec<String> {
                    set.into_iter()
                        .filter(|entry| {
                            !entry
                                .split_once(' ')
                                .and_then(|(_, rest)| rest.rsplit_once(' '))
                                .is_some_and(|(path, _)| edited.iter().any(|file| file == path))
                        })
                        .collect()
                };
                let same_files = snapshot.changed.is_empty() && changes.is_clean()
                    || without_edits(changed_set(&snapshot.path_after))
                        == without_edits(snapshot.changed.clone());
                let same = status.head == snapshot.head
                    && status.branch == snapshot.branch
                    && changes.staged == snapshot.staged
                    && changes.untracked == snapshot.untracked
                    && (snapshot.unstaged..=snapshot.unstaged + edited_inside)
                        .contains(&changes.unstaged)
                    && same_files;
                if !same {
                    result.problems.push(format!(
                        "git state of {} differs from before the move",
                        snapshot.path_after.display()
                    ));
                }
            }
            Err(error) => result.problems.push(format!(
                "git cannot read {}: {error}",
                snapshot.path_after.display()
            )),
        }
    }
    let mut worktrees: Vec<PathBuf> = Vec::new();
    for (path, kind) in checkouts_inside(&plan.to) {
        if kind == CheckoutKind::Repository {
            worktrees.extend(linked_worktrees(&path).unwrap_or_default());
        }
    }
    for step in &plan.steps {
        match step {
            Step::RepairWorktrees {
                worktrees: listed, ..
            } => worktrees.extend(listed.iter().cloned()),
            Step::EditFile {
                file_after, after, ..
            } if std::fs::read(file_after)
                .map(|bytes| digest(&bytes))
                .ok()
                .as_deref()
                != Some(after.as_str()) =>
            {
                result.problems.push(format!(
                    "{} changed or disappeared after the move",
                    file_after.display()
                ));
            }
            Step::MoveAgentData {
                to,
                identity: expected,
                ..
            } if !to.is_dir() || (expected.is_some() && identity(to) != *expected) => {
                result.problems.push(format!(
                    "agent data folder {} is missing or not the one that was moved",
                    to.display()
                ));
            }
            Step::Relink {
                link_after, new, ..
            } if std::fs::read_link(link_after).ok().as_deref() != Some(new.as_path()) => {
                result.problems.push(format!(
                    "link {} does not point at {}",
                    link_after.display(),
                    new.display()
                ));
            }
            _ => {}
        }
    }
    worktrees.sort();
    worktrees.dedup();
    for worktree in &worktrees {
        if let Err(error) = git::status(worktree) {
            result.problems.push(format!(
                "worktree {} is broken: {error}",
                worktree.display()
            ));
        }
    }
    let manual: Vec<(&Path, usize, usize)> = plan
        .manual
        .iter()
        .map(|item| (item.file.as_path(), item.line, item.column))
        .collect();
    let report = references::find(&references::Search {
        aliases: request.aliases(&plan.from),
        target: plan.from.clone(),
        roots: request.search_roots.clone(),
        projects_root: request.projects_root.clone(),
        home: request.home.clone(),
        include_inside: true,
    });
    result.remaining_references = report
        .references
        .into_iter()
        .filter(|reference| reference.kind != Kind::History)
        .filter(|reference| {
            let original = map_path_back(&reference.file, &plan.from, &plan.to);
            let listed = |file: &Path| {
                manual.contains(&(file, reference.line, reference.column))
                    || manual.contains(&(file, 0, 0))
            };
            !listed(original.as_path()) && !listed(reference.file.as_path())
        })
        .collect();
    result
}

fn replace_link(link: &Path, expected: &Path, destination: &Path) -> Result<(), MoveError> {
    let current = std::fs::read_link(link).map_err(io(link))?;
    if current != expected {
        return Err(MoveError::Changed(link.to_owned()));
    }
    let temporary = temporary_name(link);
    platform::symlink(destination, &temporary).map_err(io(&temporary))?;
    std::fs::rename(&temporary, link).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        io(link)(error)
    })
}

fn repair(repository: &Path, worktrees: &[PathBuf]) -> Result<(), MoveError> {
    let mut command = git::command(repository);
    command.args(["worktree", "repair"]);
    command.args(worktrees);
    let output = command.output().map_err(git::GitError::Spawn)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(git::GitError::Failed {
            args: "worktree repair".into(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }
        .into())
    }
}

fn linked_worktrees(repository: &Path) -> Result<Vec<PathBuf>, MoveError> {
    let output = git::command(repository)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .map_err(git::GitError::Spawn)?;
    if !output.status.success() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let main = normalize(repository);
    Ok(text
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|path| normalize(path) != main)
        .collect())
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut existing = path.to_owned();
    let mut rest = Vec::new();
    while crate::platform::canonicalize(&existing).is_err() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                existing = parent.to_owned();
            }
            _ => return path.to_owned(),
        }
    }
    let mut resolved = crate::platform::canonicalize(&existing).unwrap_or(existing);
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    resolved
}

fn inside_other_repository(to: &Path, from: &Path) -> Option<PathBuf> {
    let mut existing = to.parent()?;
    while !existing.exists() {
        existing = existing.parent()?;
    }
    let output = git::command(existing)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let toplevel = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim_end());
    (!toplevel.starts_with(from)).then_some(toplevel)
}

fn sync_dir(dir: &Path) -> Result<(), MoveError> {
    // Windows cannot open a folder as a file to flush it; NTFS journals its metadata.
    if cfg!(windows) {
        return std::fs::metadata(dir).map(|_| ()).map_err(io(dir));
    }
    std::fs::File::open(dir)
        .and_then(|folder| folder.sync_all())
        .map_err(io(dir))
}

fn identity(path: &Path) -> Option<FileIdentity> {
    platform::file_identity(path)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    platform::create_private_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
            platform::set_path_mode(&target, 0o600)?;
        }
    }
    Ok(())
}

fn style_fold(path: &Path) -> bool {
    pathforms::case_insensitive(path)
}

fn foreign_session(claude_folder: &Path, project: &Path, fold: bool) -> Option<PathBuf> {
    let entries = std::fs::read_dir(claude_folder).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        {
            continue;
        }
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut head = vec![0; 64 * 1024];
        let read = std::io::Read::read(&mut file, &mut head).unwrap_or(0);
        head.truncate(read);
        for line in head.split(|&byte| byte == b'\n') {
            let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
                continue;
            };
            if let Some(cwd) = record.get("cwd").and_then(|cwd| cwd.as_str()) {
                let cwd = Path::new(cwd);
                if !pathforms::starts_with(cwd, project, fold) {
                    return Some(cwd.to_owned());
                }
                break;
            }
        }
    }
    None
}

fn module_config_files(modules: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![modules.to_owned()];
    while let Some(dir) = stack.pop() {
        let is_git_dir = dir.join("HEAD").is_file() && dir.join("config").is_file();
        if is_git_dir {
            found.push(dir.join("config"));
            let nested = dir.join("modules");
            if nested.is_dir() {
                stack.push(nested);
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

/// A path inside a repository as git prints it, with `/` between its parts on every
/// system.
fn git_path(relative: &Path) -> String {
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn changed_set(repository: &Path) -> Vec<String> {
    let mut changed: Vec<String> = git::changed_files(repository)
        .map(|files| {
            files
                .into_iter()
                .map(|file| {
                    let content = std::fs::read(repository.join(&file.raw_path))
                        .map(|bytes| digest(&bytes))
                        .unwrap_or_default();
                    format!("{}{} {} {content}", file.staged, file.unstaged, file.path)
                })
                .collect()
        })
        .unwrap_or_default();
    changed.sort();
    changed
}

fn checkouts_inside(dir: &Path) -> Vec<(PathBuf, CheckoutKind)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(current) = stack.pop() {
        if let Some(kind) = git::checkout_kind(&current) {
            found.push((current.clone(), kind));
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// A check that did not run fully never counts as "no process inside": the move is
/// blocked until the user can confirm it explicitly.
/// A check that could not run at all blocks the move. A partial one, where the system
/// hides some of the user's processes (hardened services on Linux, apps without Full
/// Disk Access on macOS), is shown in the plan for the user to check instead: blocking
/// on it would refuse every move on an ordinary desktop.
fn unchecked_processes(support: Support) -> Option<String> {
    match support {
        Support::Full | Support::Partial(_) => None,
        Support::Unsupported(reason) => Some(format!(
            "the active-process check is not available on this system: {reason}"
        )),
    }
}

fn absolute(path: &Path) -> Result<PathBuf, MoveError> {
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().map_err(io(path))?.join(path)
    };
    let mut existing = normalize(&joined);
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                existing = parent.to_owned();
            }
            _ => break,
        }
    }
    let mut resolved = crate::platform::canonicalize(&existing).unwrap_or(existing);
    for name in rest.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

pub fn map_path(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rest) if rest.as_os_str().is_empty() => to.to_owned(),
        Ok(rest) => to.join(rest),
        Err(_) => path.to_owned(),
    }
}

fn map_path_back(path: &Path, from: &Path, to: &Path) -> PathBuf {
    map_path(path, to, from)
}

pub fn relative_path(base: &Path, target: &Path) -> PathBuf {
    let base: Vec<Component> = base.components().collect();
    let target: Vec<Component> = target.components().collect();
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut result = PathBuf::new();
    for _ in common..base.len() {
        result.push("..");
    }
    for component in &target[common..] {
        result.push(component);
    }
    if result.as_os_str().is_empty() {
        result.push(".");
    }
    result
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = platform::create_new_private(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn temporary_name(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    parent.join(format!(
        ".{name}.fbraid-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

fn write_atomic(
    path: &Path,
    bytes: &[u8],
    keep_metadata_of: Option<&Path>,
    expected: Option<&str>,
) -> Result<(), MoveError> {
    if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(MoveError::Journal(
            path.to_owned(),
            "refusing to replace a symlink with a file".into(),
        ));
    }
    let original = keep_metadata_of.and_then(|source| std::fs::metadata(source).ok());
    let temporary = temporary_name(path);
    let result = (|| {
        write_new(&temporary, bytes)?;
        if let Some(metadata) = &original {
            std::fs::set_permissions(&temporary, metadata.permissions())?;
            platform::match_group_at(&temporary, metadata)?;
            platform::sync_xattrs(keep_metadata_of.unwrap_or(path), &temporary)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(io(path)(error));
    }
    if let Some(expected) = expected {
        let current = std::fs::read(path).map_err(io(path))?;
        if digest(&current) != expected {
            let _ = std::fs::remove_file(&temporary);
            return Err(MoveError::Changed(path.to_owned()));
        }
    }
    platform::replace_file(&temporary, path).map_err(|error| {
        if !platform::replacement_kept(&error) {
            let _ = std::fs::remove_file(&temporary);
        }
        io(path)(error)
    })
}

fn plan_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{}-{:09}-{}",
        now.as_secs(),
        now.subsec_nanos(),
        std::process::id()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_path(Path::new("/a/b/c"), Path::new("/a/x/y")),
            Path::new("../../x/y")
        );
        assert_eq!(
            relative_path(Path::new("/a"), Path::new("/a/b")),
            Path::new("b")
        );
        assert_eq!(
            relative_path(Path::new("/a"), Path::new("/a")),
            Path::new(".")
        );
    }

    #[test]
    fn edits_apply_right_to_left_on_unicode_lines() {
        let text = "ключ /old/a и /old/b\nnext /old\r\n";
        let edits = [
            Edit {
                line: 1,
                column: 6,
                old: "/old/a".into(),
                new: "/new/longer/a".into(),
            },
            Edit {
                line: 1,
                column: 15,
                old: "/old/b".into(),
                new: "/n/b".into(),
            },
            Edit {
                line: 2,
                column: 6,
                old: "/old".into(),
                new: "/new".into(),
            },
        ];
        assert_eq!(
            apply_edits(text, &edits).unwrap(),
            "ключ /new/longer/a и /n/b\nnext /new\r\n"
        );
        let wrong = [Edit {
            line: 1,
            column: 1,
            old: "/old".into(),
            new: "/new".into(),
        }];
        assert!(apply_edits(text, &wrong).is_none());
    }

    #[test]
    fn map_path_keeps_outside_paths() {
        let from = Path::new("/r/a");
        let to = Path::new("/r/b");
        assert_eq!(map_path(Path::new("/r/a/x"), from, to), Path::new("/r/b/x"));
        assert_eq!(map_path(Path::new("/r/a"), from, to), Path::new("/r/b"));
        assert_eq!(map_path(Path::new("/r/ab"), from, to), Path::new("/r/ab"));
    }
}
