use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use forgebraid_core::agents::Agent;
use forgebraid_core::config::home_dir;
use forgebraid_core::create::{self, NewProject, Source, Template};
use forgebraid_core::discovery::PROJECT_FILE;
use forgebraid_core::moves::{
    self, Journal, JournalSummary, Manual, MoveError, Plan, PlanRequest, Step, Verification,
};
use forgebraid_core::remote::{Ownership, RemoteLocation, redact_url};
use forgebraid_core::selfbuild::{self, Builder, Status};
use forgebraid_core::{Catalogue, Config, Project, git};

use crate::project_actions::{display_error, spawn_detached};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DestinationMode {
    #[default]
    GroupAndName,
    Path,
}

impl DestinationMode {
    pub const ALL: [Self; 2] = [Self::GroupAndName, Self::Path];
}

impl fmt::Display for DestinationMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GroupAndName => "Group and name",
            Self::Path => "Absolute path",
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CreateMode {
    Empty,
    #[default]
    Init,
    Clone,
}

impl CreateMode {
    pub const ALL: [Self; 3] = [Self::Empty, Self::Init, Self::Clone];
}

impl fmt::Display for CreateMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "Empty project",
            Self::Init => "Initialize Git",
            Self::Clone => "Clone repository",
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MoveStep {
    #[default]
    Destination,
    Impact,
    Edits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStage {
    Destination,
    Impact,
    Edits,
    ReviewApply,
    Verification,
}

impl MoveStage {
    pub const ALL: [Self; 5] = [
        Self::Destination,
        Self::Impact,
        Self::Edits,
        Self::ReviewApply,
        Self::Verification,
    ];

    pub fn number(self) -> usize {
        match self {
            Self::Destination => 1,
            Self::Impact => 2,
            Self::Edits => 3,
            Self::ReviewApply => 4,
            Self::Verification => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Destination => "Destination",
            Self::Impact => "Impact",
            Self::Edits => "Full edits",
            Self::ReviewApply => "Review & apply",
            Self::Verification => "Verification",
        }
    }
}

pub enum Screen {
    Move(Box<MoveDialog>),
    Remove(crate::removal::Dialog),
    New(NewDialog),
    Journal(JournalDialog),
    Builds(BuildDialog),
}

#[derive(Debug, Clone, Copy)]
pub enum TextField {
    Group,
    Name,
    OldPath,
    Destination,
    CloneUrl,
    Remote,
}

#[derive(Debug, Clone)]
pub enum Message {
    Move(PathBuf),
    Archive(PathBuf),
    Rename(PathBuf),
    Remove(PathBuf),
    Removal(crate::removal::Message),
    Adopt,
    New,
    Journal,
    Builds,
    Back,
    Text(TextField, String),
    DestinationMode(DestinationMode),
    MoveStep(MoveStep),
    CreateMode(CreateMode),
    Template(Template),
    Agent(Agent, bool),
    Plan,
    Planned(Result<Arc<PlannedMove>, String>),
    ToggleFile(usize, bool),
    ToggleAllFiles(bool),
    ReviewApply,
    AcceptApplyProcessCheck(bool),
    CancelApply,
    Apply,
    Applied(Result<Arc<MoveResult>, MoveOperationError>),
    Create,
    Created(Result<CreatedProject, String>),
    JournalsLoaded(Result<Arc<JournalList>, String>),
    ReviewRollback(PathBuf),
    RollbackReviewed(Result<RollbackTarget, String>),
    AcceptRollbackProcessCheck(bool),
    CancelRollback,
    Rollback,
    RolledBack(Result<PathBuf, MoveOperationError>),
    BuildStatus(Result<Arc<BuildInfo>, String>),
    ReviewBuild(BuildAction),
    CancelBuild,
    ConfirmBuild(BuildAction),
    Restart,
    BuildFinished(Arc<BuildCompletion>),
    RestartFailed(String),
}

#[derive(Default)]
pub struct MoveDialog {
    pub from: Option<PathBuf>,
    pub old_path: String,
    pub adopt: bool,
    pub rename: bool,
    pub archive: bool,
    pub archive_notice: Option<String>,
    pub mode: DestinationMode,
    pub group: String,
    pub name: String,
    pub destination: String,
    pub step: MoveStep,
    pub planning: bool,
    pub error: Option<String>,
    pub draft: Option<MoveDraft>,
    pub applying: bool,
    pub result: Option<Arc<MoveResult>>,
    pub rollback: Rollback,
}

impl MoveDialog {
    pub fn set_text(&mut self, field: TextField, value: String) {
        if self.rename && !matches!(field, TextField::Name) {
            return;
        }
        match field {
            TextField::Group => self.group = value,
            TextField::Name => self.name = value,
            TextField::OldPath => self.old_path = value,
            TextField::Destination => self.destination = value,
            _ => return,
        }
        self.archive_notice = None;
        self.invalidate();
    }

    pub fn invalidate(&mut self) {
        self.error = None;
        self.draft = None;
        self.result = None;
        self.rollback = Rollback::default();
        self.step = MoveStep::Destination;
    }

    pub fn stage(&self) -> MoveStage {
        if self.result.is_some() {
            MoveStage::Verification
        } else if self.applying
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.confirmation.is_some())
        {
            MoveStage::ReviewApply
        } else if self.draft.is_none() {
            MoveStage::Destination
        } else {
            match self.step {
                MoveStep::Destination => MoveStage::Destination,
                MoveStep::Impact => MoveStage::Impact,
                MoveStep::Edits => MoveStage::Edits,
            }
        }
    }

    pub fn preview_destination(&self, root: &Path) -> Option<PathBuf> {
        if self.rename {
            let parent = self.from.as_deref()?.parent()?;
            return Some(parent.join(relative_project("", &self.name).ok()?));
        }
        match self.mode {
            DestinationMode::GroupAndName => {
                Some(root.join(relative_project(&self.group, &self.name).ok()?))
            }
            DestinationMode::Path => absolute_input(&self.destination, "").ok(),
        }
    }

    pub fn request(&self, root: &Path, written_root: &Path) -> Result<PlanRequest, String> {
        let from = match &self.from {
            Some(path) => path.clone(),
            None => absolute_input(&self.old_path, "Enter the former project's absolute path.")?,
        };
        let to = if self.rename {
            let parent = from.parent().ok_or("This project has no parent folder.")?;
            parent.join(relative_project("", &self.name)?)
        } else {
            match self.mode {
                DestinationMode::GroupAndName => {
                    root.join(relative_project(&self.group, &self.name)?)
                }
                DestinationMode::Path => {
                    absolute_input(&self.destination, "Enter an absolute destination path.")?
                }
            }
        };
        if from == to {
            return Err("Choose a destination different from the source.".into());
        }
        Ok(PlanRequest {
            from,
            to,
            search_roots: vec![root.to_owned()],
            projects_root: Some(written_root.to_owned()),
            home: home_dir(),
            agent_homes: forgebraid_core::hub::AgentHomes::from_env(),
            adopt: self.adopt,
            accept_partial_process_check: false,
        })
    }
}

fn absolute_input(value: &str, error: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value.trim());
    if path.is_absolute() && !value.contains('\0') {
        Ok(path)
    } else {
        Err(error.into())
    }
}

#[derive(Debug)]
pub struct PlannedMove {
    pub plan: Plan,
    pub request: PlanRequest,
    pub work: bool,
}

impl PlannedMove {
    pub fn load(
        mut request: PlanRequest,
        config: &Config,
        known_work: &[PathBuf],
        group_root: Option<&Path>,
    ) -> Result<Arc<Self>, String> {
        request
            .search_roots
            .extend(config.resolved_reference_roots());
        let mut plan = moves::plan(&request).map_err(display_error)?;
        if let Some(root) = group_root
            && (!plan.to.starts_with(root) || plan.to == root)
        {
            plan.blockers.push("This group resolves outside the projects root. Choose a group inside it or use an absolute destination.".into());
        }
        let work = touches_known_work(&plan, known_work) || has_work_checkout(&plan, config);
        Ok(Arc::new(Self {
            plan,
            request,
            work,
        }))
    }
}

fn touches_known_work(plan: &Plan, known_work: &[PathBuf]) -> bool {
    known_work.iter().any(|work| {
        work.starts_with(&plan.from)
            || work.starts_with(&plan.to)
            || plan.steps.iter().any(|step| touches_checkout(step, work))
    })
}

fn touches_checkout(step: &Step, root: &Path) -> bool {
    match step {
        Step::MoveDirectory { from, to } | Step::MoveAgentData { from, to, .. } => [from, to]
            .iter()
            .any(|path| path.starts_with(root) || root.starts_with(path)),
        Step::EditFile {
            file, file_after, ..
        } => [file, file_after].iter().any(|path| path.starts_with(root)),
        Step::Relink {
            link, link_after, ..
        } => [link, link_after].iter().any(|path| path.starts_with(root)),
        Step::RepairWorktrees {
            repository,
            repository_before,
            worktrees,
            worktrees_before,
        } => [repository_before, repository]
            .into_iter()
            .chain(worktrees_before)
            .chain(worktrees)
            .any(|path| path.starts_with(root)),
    }
}

fn has_work_checkout(plan: &Plan, config: &Config) -> bool {
    let source = if plan.adopt { &plan.to } else { &plan.from };
    plan.git_before
        .iter()
        .map(|snapshot| {
            if plan.adopt {
                &snapshot.path_after
            } else {
                &snapshot.path
            }
        })
        .chain(std::iter::once(source).filter(|path| git::checkout_kind(path).is_some()))
        .any(|path| work_remotes(path, config))
}

fn work_remotes(path: &Path, config: &Config) -> bool {
    git::remotes(path).map_or(true, |remotes| {
        remotes
            .iter()
            .flat_map(|remote| remote.locations())
            .any(|location| config.ownership(location) == Ownership::Work)
    })
}

pub struct MoveDraft {
    pub data: Arc<PlannedMove>,
    pub included: Vec<bool>,
    pub confirmation: Option<Instant>,
    pub process_check: Option<ProcessCheck>,
}

impl MoveDraft {
    pub fn new(data: Arc<PlannedMove>) -> Self {
        let process_check = data
            .plan
            .manual
            .iter()
            .find(|item| is_partial_process_check(item))
            .map(|item| ProcessCheck::new(&item.reason));
        Self {
            included: vec![true; data.plan.steps.len()],
            data,
            confirmation: None,
            process_check,
        }
    }

    pub fn toggle(&mut self, index: usize, enabled: bool) {
        if self.confirmation.is_none()
            && matches!(self.data.plan.steps.get(index), Some(Step::EditFile { .. }))
        {
            self.included[index] = enabled;
        }
    }

    pub fn toggle_all_files(&mut self, enabled: bool) {
        if self.confirmation.is_some() {
            return;
        }
        for (index, step) in self.data.plan.steps.iter().enumerate() {
            if matches!(step, Step::EditFile { .. }) {
                self.included[index] = enabled;
            }
        }
    }

    pub fn manual_checks(&self) -> impl Iterator<Item = &Manual> {
        self.data
            .plan
            .manual
            .iter()
            .filter(|item| !is_partial_process_check(item))
    }

    pub fn impact_summary(&self) -> MoveImpactSummary {
        let mut summary = MoveImpactSummary {
            blockers: self.data.plan.blockers.len(),
            manual_checks: self.manual_checks().count(),
            has_work_risk: self.data.work,
            has_process_check: self.process_check.is_some(),
            ..MoveImpactSummary::default()
        };
        for (index, step) in self.data.plan.steps.iter().enumerate() {
            match step {
                Step::EditFile { edits, .. } => {
                    summary.file_edit_steps += 1;
                    summary.total_replacements += edits.len();
                    if self.included[index] {
                        summary.included_file_edits += 1;
                        summary.included_replacements += edits.len();
                    } else {
                        summary.skipped_file_edits += 1;
                    }
                }
                Step::Relink { .. } => {
                    summary.required_steps += 1;
                    summary.relinks += 1;
                }
                Step::MoveAgentData { .. } => {
                    summary.required_steps += 1;
                    summary.agent_data_moves += 1;
                }
                Step::RepairWorktrees { .. } => {
                    summary.required_steps += 1;
                    summary.worktree_repairs += 1;
                }
                Step::MoveDirectory { .. } => {
                    summary.required_steps += 1;
                }
            }
        }
        summary
    }

    pub fn applicable(&self) -> bool {
        self.data.plan.blockers.is_empty() && self.included.iter().any(|included| *included)
    }

    pub fn can_confirm(&self) -> bool {
        self.applicable()
            && self
                .process_check
                .as_ref()
                .is_none_or(|check| check.accepted)
    }

    pub fn apply_request(&self) -> PlanRequest {
        let mut request = self.data.request.clone();
        request.accept_partial_process_check = self
            .process_check
            .as_ref()
            .is_some_and(|check| check.accepted);
        request
    }

    pub fn selected_plan(&self) -> Plan {
        let mut plan = self.data.plan.clone();
        let mut included = self.included.iter();
        plan.steps.retain(|_| included.next() == Some(&true));
        plan
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveImpactSummary {
    pub blockers: usize,
    pub manual_checks: usize,
    pub has_work_risk: bool,
    pub has_process_check: bool,
    pub required_steps: usize,
    pub file_edit_steps: usize,
    pub included_file_edits: usize,
    pub skipped_file_edits: usize,
    pub total_replacements: usize,
    pub included_replacements: usize,
    pub relinks: usize,
    pub agent_data_moves: usize,
    pub worktree_repairs: usize,
}

pub const DEFAULT_ARCHIVE_GROUP: &str = "archive";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePrefill {
    pub group: String,
    pub name: String,
    pub notice: Option<String>,
}

fn is_visible_segment(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && !part.contains(['/', '\\', '\0', '\n', '\r'])
        && !matches!(part, "node_modules" | "target" | "vendor" | "__pycache__")
}

fn normal_segments(path: &Path) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts)
}

fn existing_archive_group(catalogue: &Catalogue) -> String {
    let candidates = catalogue
        .groups
        .iter()
        .map(|group| group.relative.as_path())
        .chain(
            catalogue
                .projects
                .iter()
                .filter_map(|project| project.relative.parent())
                .filter(|parent| !parent.as_os_str().is_empty()),
        )
        .filter_map(|path| match path.components().next()? {
            Component::Normal(first) => first.to_str(),
            _ => None,
        })
        .filter(|first| {
            first.eq_ignore_ascii_case(DEFAULT_ARCHIVE_GROUP) && is_visible_segment(first)
        });

    let mut found = BTreeSet::new();
    for candidate in candidates {
        if candidate == DEFAULT_ARCHIVE_GROUP {
            return DEFAULT_ARCHIVE_GROUP.to_owned();
        }
        found.insert(candidate);
    }
    found
        .into_iter()
        .next()
        .unwrap_or(DEFAULT_ARCHIVE_GROUP)
        .to_owned()
}

pub fn archive_prefill(catalogue: &Catalogue, project: &Project) -> ArchivePrefill {
    let name = crate::catalogue::name(project).into_owned();
    let archive_root = existing_archive_group(catalogue);
    let segments = normal_segments(&project.relative);
    let current_parent = project
        .relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .and_then(normal_segments)
        .filter(|parts| parts.len() <= 5 && parts.iter().all(|part| is_visible_segment(part)))
        .map(|parts| parts.join("/"))
        .unwrap_or_default();

    if let Some(parts) = segments.as_deref()
        && let Some(first) = parts.first()
        && first.eq_ignore_ascii_case(DEFAULT_ARCHIVE_GROUP)
    {
        if parts.len() == 1 {
            return ArchivePrefill {
                group: String::new(),
                name,
                notice: Some(
                    "This project folder has the same name as the archive group at the projects root. Choose a different archive group before generating a plan."
                        .into(),
                ),
            };
        }
        return ArchivePrefill {
            group: current_parent,
            name,
            notice: Some(
                "This project is already in the archive group. Choose a different group or name if you want to move it."
                    .into(),
            ),
        };
    }

    let archive_is_project = catalogue.projects.iter().any(|other| {
        other.path != project.path
            && normal_segments(&other.relative).is_some_and(|parts| {
                parts.len() == 1 && parts[0].eq_ignore_ascii_case(&archive_root)
            })
    });
    if archive_is_project {
        return ArchivePrefill {
            group: String::new(),
            name,
            notice: Some(format!(
                "Another project already occupies '{archive_root}' at the projects root. Choose another archive group before generating a plan."
            )),
        };
    }

    let target_relative = Path::new(&archive_root).join(&name);
    let collision = catalogue
        .projects
        .iter()
        .any(|other| other.path != project.path && other.relative == target_relative);
    let notice = collision.then(|| {
        format!(
            "A project already exists at '{archive_root}/{name}'. Choose a subgroup or a different name before generating a plan."
        )
    });

    ArchivePrefill {
        group: archive_root,
        name,
        notice,
    }
}

pub fn is_partial_process_check(item: &Manual) -> bool {
    // Core represents this check as an untyped manual item.
    item.line == 0
        && item.column == 0
        && item.excerpt.is_empty()
        && item
            .reason
            .starts_with("the active-process check is incomplete (")
}

pub struct ProcessCheck {
    pub reason: String,
    pub accepted: bool,
}

impl ProcessCheck {
    pub fn new(reason: &str) -> Self {
        Self {
            reason: display_error(reason),
            accepted: false,
        }
    }
}

#[derive(Debug, Clone)]
pub enum MoveOperationError {
    PartialProcessCheck(&'static str),
    Other(String),
}

impl From<String> for MoveOperationError {
    fn from(error: String) -> Self {
        Self::Other(display_error(error))
    }
}

#[derive(Debug)]
pub struct MoveResult {
    pub journal: Journal,
    pub from: PathBuf,
    pub to: PathBuf,
    pub verification: Verification,
}

pub fn apply(
    plan: &Plan,
    request: &PlanRequest,
    root: &Path,
    config: &Config,
    confirmed_work: bool,
) -> Result<Arc<MoveResult>, MoveOperationError> {
    if !confirmed_work && has_work_checkout(plan, config) {
        return Err(MoveOperationError::Other(
            "Work remotes are now configured. Generate a new plan to review the work-project warning."
                .into(),
        ));
    }
    let journal = moves::apply(plan, request, root).map_err(|error| match error {
        MoveError::Failed { .. } => format!(
            "{error}\nJournal: {}",
            Journal::for_plan(root, plan).dir.display()
        )
        .into(),
        _ => move_error(error),
    })?;
    let verification = moves::verify(plan, request);
    Ok(Arc::new(MoveResult {
        journal,
        from: plan.from.clone(),
        to: plan.to.clone(),
        verification,
    }))
}

fn move_error(error: MoveError) -> MoveOperationError {
    match error {
        MoveError::PartialProcessCheck(reason) => MoveOperationError::PartialProcessCheck(reason),
        MoveError::JournalBusy(path) => format!(
            "Another move or rollback is running in this journal folder. Wait for it to finish and try again.\nJournal folder: {}",
            path.display()
        ).into(),
        _ => error.to_string().into(),
    }
}

#[derive(Debug, Default)]
pub struct JournalList {
    pub entries: Vec<JournalEntry>,
    pub errors: Vec<String>,
}

#[derive(Debug)]
pub struct JournalEntry {
    pub summary: JournalSummary,
    pub can_rollback: bool,
    pub can_retry_worktree_repair: bool,
}

#[derive(Default)]
pub struct JournalDialog {
    pub loading: bool,
    pub list: Option<Result<Arc<JournalList>, String>>,
    pub rollback: Rollback,
}

#[derive(Default)]
pub struct Rollback {
    pub reviewing: bool,
    pub confirmation: Option<(RollbackTarget, Instant)>,
    pub process_check: Option<ProcessCheck>,
    pub busy: bool,
    pub result: Option<Result<PathBuf, String>>,
}

impl Rollback {
    pub fn locked(&self) -> bool {
        self.reviewing || self.confirmation.is_some() || self.busy
    }

    pub fn can_confirm(&self) -> bool {
        !self.busy
            && self
                .process_check
                .as_ref()
                .is_none_or(|check| check.accepted)
    }
}

#[derive(Debug, Clone)]
pub struct RollbackTarget {
    pub dir: PathBuf,
    pub work: bool,
}

impl RollbackTarget {
    pub fn review(dir: PathBuf, config: &Config, known_work: &[PathBuf]) -> Result<Self, String> {
        let plan = Journal { dir: dir.clone() }.plan().map_err(display_error)?;
        let work = rollback_affects_work(&plan, config, known_work);
        Ok(Self { dir, work })
    }

    pub fn run(
        self,
        config: &Config,
        known_work: &[PathBuf],
        accept_partial_process_check: bool,
    ) -> Result<PathBuf, MoveOperationError> {
        let journal = Journal { dir: self.dir };
        if !journal_has_log(&journal)? {
            return Err(MoveOperationError::Other(
                "This move journal has no recorded steps.".into(),
            ));
        }
        let plan = journal.plan().map_err(display_error)?;
        let summary = journal.summary().map_err(display_error)?;
        if !summary.has_recorded_steps
            || summary.pending_rollback_steps == 0
                && (summary.repaired_after_rollback || !can_retry_worktree_repair(&plan))
        {
            return Err(MoveOperationError::Other(
                "This move journal has no remaining rollback steps.".into(),
            ));
        }
        if !self.work && rollback_affects_work(&plan, config, known_work) {
            return Err(MoveOperationError::Other(
                "Work remotes are now configured. Review the rollback again to see the work-project warning."
                    .into(),
            ));
        }
        moves::rollback_accepting(&journal, accept_partial_process_check).map_err(move_error)?;
        Ok(if plan.adopt { plan.to } else { plan.from })
    }
}

fn can_retry_worktree_repair(plan: &Plan) -> bool {
    // Core repairs worktrees after writing all rollback records.
    !plan.adopt
        && plan.from.symlink_metadata().is_ok_and(|metadata| {
            metadata.is_dir() && plan.from_identity == forgebraid_core::file_identity(&plan.from)
        })
        && plan
            .to
            .symlink_metadata()
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        && plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::RepairWorktrees { .. }))
}

fn rollback_affects_work(plan: &Plan, config: &Config, known_work: &[PathBuf]) -> bool {
    touches_known_work(plan, known_work)
        || rollback_checkouts(plan)
            .iter()
            .any(|path| work_remotes(path, config))
}

fn rollback_checkouts(plan: &Plan) -> BTreeSet<&Path> {
    let mut checkouts: BTreeSet<_> = plan
        .git_before
        .iter()
        .flat_map(|snapshot| [&snapshot.path, &snapshot.path_after])
        .chain([&plan.from, &plan.to])
        .map(PathBuf::as_path)
        .filter(|path| git::checkout_kind(path).is_some())
        .collect();
    for step in &plan.steps {
        match step {
            Step::EditFile {
                file, file_after, ..
            }
            | Step::Relink {
                link: file,
                link_after: file_after,
                ..
            } => {
                checkouts.extend([file, file_after].into_iter().filter_map(|path| {
                    path.parent()?
                        .ancestors()
                        .find(|ancestor| git::checkout_kind(ancestor).is_some())
                }));
            }
            Step::RepairWorktrees {
                repository,
                repository_before,
                worktrees,
                worktrees_before,
            } => {
                checkouts.extend(
                    [repository, repository_before]
                        .into_iter()
                        .chain(worktrees)
                        .chain(worktrees_before)
                        .map(PathBuf::as_path)
                        .filter(|path| git::checkout_kind(path).is_some()),
                );
            }
            _ => {}
        }
    }
    checkouts
}

pub fn journal_root() -> Result<PathBuf, String> {
    Config::state_dir()
        .map(|path| path.join("journal"))
        .ok_or_else(|| "Cannot find the ForgeBraid state directory.".into())
}

fn journal_has_log(journal: &Journal) -> Result<bool, String> {
    let log = journal.dir.join("log.jsonl");
    match log.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(metadata.len() != 0),
        Ok(_) => Err(display_error(format!(
            "Journal log {} is not a regular file.",
            log.display()
        ))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(display_error(error)),
    }
}

pub fn list_journals(root: &Path) -> Result<Arc<JournalList>, String> {
    let mut list = JournalList::default();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Arc::new(list)),
        Err(error) => return Err(display_error(error)),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                list.errors.push(display_error(error));
                continue;
            }
        };
        let name = entry.file_name();
        if name.is_empty()
            || !name
                .as_encoded_bytes()
                .iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b'-')
        {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => {
                list.errors.push(display_error(error));
                continue;
            }
        };
        if !kind.is_dir() {
            continue;
        }
        let journal = Journal { dir: entry.path() };
        let has_log = match journal_has_log(&journal) {
            Ok(has_log) => has_log,
            Err(error) => {
                list.errors.push(error);
                continue;
            }
        };
        match journal.summary() {
            Ok(summary) if name == OsStr::new(&summary.id) => {
                let can_retry_worktree_repair = has_log
                    && summary.has_recorded_steps
                    && summary.pending_rollback_steps == 0
                    && !summary.repaired_after_rollback
                    && journal
                        .plan()
                        .is_ok_and(|plan| can_retry_worktree_repair(&plan));
                let can_rollback =
                    has_log && summary.pending_rollback_steps > 0 || can_retry_worktree_repair;
                list.entries.push(JournalEntry {
                    summary,
                    can_rollback,
                    can_retry_worktree_repair,
                });
            }
            Ok(_) => list.errors.push(display_error(format!(
                "Journal {} has a mismatched plan ID.",
                journal.dir.display()
            ))),
            Err(error) => list.errors.push(display_error(error)),
        }
    }
    list.entries
        .sort_by(|left, right| right.summary.id.cmp(&left.summary.id));
    Ok(Arc::new(list))
}

#[derive(Default)]
pub struct NewDialog {
    pub group: String,
    pub name: String,
    pub mode: CreateMode,
    pub template: Template,
    pub clone_url: String,
    pub remote: String,
    pub agents: Vec<Agent>,
    pub busy: bool,
    pub error: Option<String>,
}

impl NewDialog {
    pub fn request(&self, root: &Path) -> Result<NewProject, String> {
        let relative = relative_project(&self.group, &self.name)?;
        let source = match self.mode {
            CreateMode::Empty => Source::Empty,
            CreateMode::Init => Source::Init,
            CreateMode::Clone => Source::Clone(git_address(
                &self.clone_url,
                "Enter a clone URL or local repository path.",
            )?),
        };
        if self.mode == CreateMode::Clone && self.template != Template::None {
            return Err("Project templates cannot be used when cloning a repository.".into());
        }
        let remote = match (source == Source::Empty, self.remote.trim().is_empty()) {
            (true, false) => return Err("An optional remote requires Git.".into()),
            (_, true) => None,
            (false, false) => Some(git_address(&self.remote, "Enter a remote address.")?),
        };
        Ok(NewProject {
            root: root.to_owned(),
            relative,
            source,
            agents: self.agents.clone(),
            remote,
            claude_home: None,
        })
    }
}

fn relative_project(group: &str, name: &str) -> Result<PathBuf, String> {
    let group = group.trim();
    let name = name.trim();
    if !is_visible_segment(name) {
        return Err("Enter one visible folder name for the project.".into());
    }
    if !group.is_empty()
        && (!group.split('/').all(is_visible_segment) || group.split('/').count() > 5)
    {
        return Err("Enter a relative group path with up to five visible folders.".into());
    }
    let path = Path::new(group).join(name);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("Use a group and name inside the projects root.".into());
    }
    Ok(path)
}

fn git_address(value: &str, empty: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') || value.contains(['\n', '\r', '\0']) {
        return Err(empty.into());
    }
    if (value.contains("://") && value.contains(['?', '#'])) || redact_url(value) != value {
        return Err(
            "Use a Git address without embedded credentials, query parameters, or fragments."
                .into(),
        );
    }
    if value.contains("::")
        && matches!(RemoteLocation::parse(value), RemoteLocation::Unknown { .. })
        && !Path::new(value).is_absolute()
    {
        return Err("Use a standard Git URL or a local repository path.".into());
    }
    Ok(value.into())
}

#[derive(Debug, Clone)]
pub struct CreatedProject {
    pub path: PathBuf,
    pub memory_error: Option<String>,
}

#[cfg(test)]
pub fn create_project(request: NewProject) -> Result<CreatedProject, String> {
    create_project_with_template(request, Template::None)
}

pub fn create_project_with_template(
    mut request: NewProject,
    template: Template,
) -> Result<CreatedProject, String> {
    if matches!(request.source, Source::Clone(_)) && template != Template::None {
        return Err("Project templates cannot be used when cloning a repository.".into());
    }
    let mut created_dirs = CreatedDirs::default();
    let parent = prepare_parent(
        &request.root,
        request.relative.parent().unwrap_or(Path::new("")),
        &mut created_dirs,
    )?;
    let name = request
        .relative
        .file_name()
        .ok_or("The project name is missing.")?
        .to_owned();
    let destination = parent.join(&name);
    if destination.symlink_metadata().is_ok() {
        return Err(display_error(format!(
            "{} already exists.",
            destination.display()
        )));
    }
    let memory_index = if request.claude_home.is_some() {
        let plan = create::plan_with_template(&request, template).map_err(display_error)?;
        plan.files
            .into_iter()
            .find(|path| !path.starts_with(&plan.path))
    } else {
        None
    };
    request.claude_home = None;
    // Create in a private sibling staging directory so a concurrent creator cannot be overwritten.
    let stage = tempfile::Builder::new()
        .prefix(".forgebraid-new-")
        .tempdir_in(&parent)
        .map_err(display_error)?;
    request.root = stage.path().to_owned();
    request.relative = PathBuf::from(&name);
    let agents = if let Source::Clone(url) = &mut request.source {
        if let RemoteLocation::Local { path } = RemoteLocation::parse(url)
            && !path.is_absolute()
        {
            *url = parent
                .join(path)
                .to_str()
                .ok_or("The local clone path is not UTF-8.")?
                .to_owned();
        }
        std::mem::take(&mut request.agents)
    } else {
        Vec::new()
    };
    let clone_remote = matches!(request.source, Source::Clone(_))
        .then(|| request.remote.take())
        .flatten();
    let created = create::create_with_template(&request, template).map_err(display_error)?;
    if matches!(request.source, Source::Clone(_)) {
        write_clone_templates(&created.path, name.to_string_lossy().as_ref(), &agents)?;
        if let Some(url) = clone_remote {
            add_clone_remote(&created.path, &url)?;
        }
    }
    if request.source == Source::Empty && template == Template::None {
        fs::File::create_new(created.path.join(PROJECT_FILE)).map_err(display_error)?;
    }
    moves::rename_noreplace(&created.path, &destination).map_err(|error| {
        display_error(format!(
            "Could not create {}: {error}",
            destination.display()
        ))
    })?;
    created_dirs.0.clear();
    let memory_error = memory_index.and_then(|index| initialize_memory(&index).err());
    Ok(CreatedProject {
        path: destination,
        memory_error,
    })
}

fn initialize_memory(index: &Path) -> Result<(), String> {
    let memory = index
        .parent()
        .ok_or("The Claude memory folder is missing.")?;
    let parent = memory
        .parent()
        .ok_or("The Claude project data folder is missing.")?;
    if memory.symlink_metadata().is_ok() {
        return Ok(());
    }
    fs::create_dir_all(parent).map_err(display_error)?;
    let staging = tempfile::Builder::new()
        .prefix(".forgebraid-memory-")
        .tempdir_in(parent)
        .map_err(display_error)?;
    let pending = staging.path().join("memory");
    fs::create_dir(&pending).map_err(display_error)?;
    let name = index
        .file_name()
        .ok_or("The Claude memory index name is missing.")?;
    fs::write(pending.join(name), "# Memory\n").map_err(display_error)?;
    match moves::rename_noreplace(&pending, memory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(display_error(format!(
            "Could not initialize {}: {error}",
            index.display()
        ))),
    }
}

#[derive(Default)]
struct CreatedDirs(Vec<PathBuf>);

impl Drop for CreatedDirs {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            let _ = fs::remove_dir(path);
        }
    }
}

fn prepare_parent(
    root: &Path,
    relative: &Path,
    created: &mut CreatedDirs,
) -> Result<PathBuf, String> {
    let mut parent = forgebraid_core::canonicalize(root).map_err(display_error)?;
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err("Use a group path inside the projects root.".into());
        };
        parent.push(part);
        match fs::create_dir(&parent) {
            Ok(()) => created.0.push(parent.clone()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(display_error(error)),
        }
        if !parent.symlink_metadata().map_err(display_error)?.is_dir() {
            return Err(display_error(format!(
                "{} must be a directory, without a symbolic link.",
                parent.display()
            )));
        }
    }
    Ok(parent)
}

fn write_clone_templates(project: &Path, name: &str, agents: &[Agent]) -> Result<(), String> {
    for (relative, template) in create::plan_files(name, agents) {
        let path = project.join(&relative);
        match fs::File::create_new(&path) {
            Ok(mut file) => file.write_all(template.as_bytes()).map_err(display_error)?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if relative == Path::new(".gitignore")
                    && path.symlink_metadata().map_err(display_error)?.is_file()
                {
                    let existing = fs::read_to_string(&path).map_err(display_error)?;
                    let missing = template
                        .lines()
                        .filter(|line| !existing.lines().any(|entry| entry.trim() == *line))
                        .collect::<Vec<_>>();
                    if !missing.is_empty() {
                        let mut writer = fs::OpenOptions::new()
                            .append(true)
                            .open(&path)
                            .map_err(display_error)?;
                        if !existing.is_empty() && !existing.ends_with('\n') {
                            writeln!(writer).map_err(display_error)?;
                        }
                        writeln!(writer, "{}", missing.join("\n")).map_err(display_error)?;
                    }
                }
            }
            Err(error) => return Err(display_error(error)),
        }
    }
    Ok(())
}

fn add_clone_remote(path: &Path, url: &str) -> Result<(), String> {
    let mut command = forgebraid_core::command("git");
    for (key, _) in
        std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
    {
        command.env_remove(key);
    }
    command
        .current_dir(path)
        .args(["remote", "add", "--", "publish", url]);
    let output = git::output_with_timeout(command, forgebraid_core::git_ops::WRITE_TIMEOUT)
        .map_err(display_error)?;
    if !output.status.success() {
        return Err(display_error(format!(
            "Could not add the publish remote: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

#[derive(Debug)]
pub struct BuildInfo {
    pub source: PathBuf,
    pub source_exists: bool,
    pub status: Status,
    install_root: PathBuf,
    cargo: PathBuf,
}

#[derive(Default)]
pub struct BuildDialog {
    pub loading: bool,
    pub info: Option<Result<Arc<BuildInfo>, String>>,
    pub busy: Option<BuildAction>,
    pub confirmation: Option<(BuildAction, Instant)>,
    pub result: Option<Result<String, String>>,
    pub log: Option<String>,
    pub restart: Option<RestartTarget>,
    pub restarting: bool,
}

impl BuildDialog {
    pub fn ready(&self, could_write: bool) -> bool {
        could_write && !self.loading && self.busy.is_none() && !self.restarting
    }

    pub fn can_restart(&self, could_write: bool) -> bool {
        self.ready(could_write) && self.confirmation.is_none() && self.restart.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildAction {
    Rebuild,
    Rollback,
}

impl BuildAction {
    pub fn progress_label(self) -> &'static str {
        match self {
            Self::Rebuild => "Building, testing, and installing ForgeBraid",
            Self::Rollback => "Restoring the previous ForgeBraid build",
        }
    }
}

#[derive(Debug)]
pub struct BuildCompletion {
    pub info: Result<Arc<BuildInfo>, String>,
    pub result: Result<BuildSuccess, String>,
}

#[derive(Debug)]
pub struct BuildSuccess {
    pub message: String,
    pub restart: RestartTarget,
    pub log: Option<String>,
}

/// The checkout this binary was built from. Packaged builds (FORGEBRAID_PACKAGED set
/// at build time) do not embed the build machine's path and have no default source.
pub fn built_from() -> &'static Path {
    if option_env!("FORGEBRAID_PACKAGED").is_some() {
        return Path::new("");
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("GUI crate is in the workspace")
}

impl BuildInfo {
    pub fn load(config: &Config) -> Result<Arc<Self>, String> {
        let source = config.resolved_source_dir(built_from());
        let install_root =
            Config::data_dir().ok_or("Cannot find the ForgeBraid data directory.")?;
        let cargo = PathBuf::from(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        Ok(Arc::new(Self {
            source_exists: selfbuild::is_source(&source),
            status: selfbuild::status(&install_root, &cargo),
            source,
            install_root,
            cargo,
        }))
    }

    pub fn can_rebuild(&self) -> bool {
        self.source_exists
            && self.status.toolchain.cargo.is_some()
            && self.status.toolchain.rustc.is_some()
    }

    pub fn supports(&self, action: BuildAction) -> bool {
        match action {
            BuildAction::Rebuild => self.can_rebuild(),
            BuildAction::Rollback => self.status.previous.is_some(),
        }
    }

    #[cfg(test)]
    pub fn test_info(root: &Path) -> Arc<Self> {
        Arc::new(Self {
            source: root.join("source"),
            source_exists: true,
            status: Status {
                current: Some(root.join("builds/current")),
                previous: Some(root.join("builds/previous")),
                builds: Vec::new(),
                pending: None,
                toolchain: selfbuild::Toolchain {
                    cargo: Some("cargo".into()),
                    rustc: Some("rustc".into()),
                },
            },
            install_root: root.to_owned(),
            cargo: root.join("cargo"),
        })
    }

    pub fn run(&self, action: BuildAction, config: &Config) -> BuildCompletion {
        let result = match action {
            BuildAction::Rebuild => self.rebuild(),
            BuildAction::Rollback => self.rollback(),
        }
        .and_then(|(message, build, log)| {
            let exe = selfbuild::current_binary(&self.install_root, "forgebraid");
            if !exe.is_file() {
                return Err("The active build has no ForgeBraid GUI executable.".into());
            }
            Ok(BuildSuccess {
                message,
                restart: RestartTarget {
                    install_root: self.install_root.clone(),
                    build,
                },
                log,
            })
        });
        BuildCompletion {
            info: Self::load(config),
            result,
        }
    }

    fn rebuild(&self) -> Result<(String, PathBuf, Option<String>), String> {
        let builder = Builder {
            source: self.source.clone(),
            install_root: self.install_root.clone(),
            target_dir: Config::cache_dir()
                .ok_or("Cannot find the ForgeBraid cache directory.")?
                .join("target"),
            cargo: self.cargo.clone(),
            run_tests: true,
        };
        let installed = builder.rebuild().map_err(display_error)?;
        let note = if installed.dirty_source {
            " Includes uncommitted source changes."
        } else {
            ""
        };
        Ok((
            format!(
                "Build, tests, and health check passed. Installed {}.{note}",
                installed.dir.display()
            ),
            installed.dir,
            Some(display_error(installed.log)),
        ))
    }

    fn rollback(&self) -> Result<(String, PathBuf, Option<String>), String> {
        let previous =
            fs::read_link(selfbuild::previous_link(&self.install_root)).map_err(display_error)?;
        if self.status.previous.as_ref() != Some(&previous) {
            return Err(
                "The previous build changed. Review the updated build status and confirm again."
                    .into(),
            );
        }
        let path = selfbuild::rollback(&self.install_root).map_err(display_error)?;
        Ok((format!("Restored build at {}.", path.display()), path, None))
    }
}

#[derive(Debug, Clone)]
pub struct RestartTarget {
    install_root: PathBuf,
    build: PathBuf,
}

impl RestartTarget {
    #[cfg(test)]
    pub fn test_target(root: &Path) -> Self {
        Self {
            install_root: root.to_owned(),
            build: root.join("builds/current"),
        }
    }

    pub fn restart(&self) -> Result<(), String> {
        let current = selfbuild::current_link(&self.install_root)
            .canonicalize()
            .map_err(display_error)?;
        if self.build.canonicalize().map_err(display_error)? != current {
            return Err("The active build changed since the last build operation.".into());
        }
        let args = std::env::args_os().skip(1).collect::<Vec<_>>();
        let argv = selfbuild::restart_command(&self.install_root, "forgebraid", &args);
        let mut command = forgebraid_core::command(&argv[0]);
        command.args(&argv[1..]);
        spawn_detached(command).map_err(|error| {
            if selfbuild::pending(&self.install_root)
                .is_some_and(|pending| pending.dir == self.build)
                && let Some(previous) =
                    selfbuild::recover(&self.install_root, std::time::Duration::ZERO)
            {
                return display_error(format!("{error} Restored {}.", previous.display()));
            }
            error
        })
    }
}

pub fn confirm_started() -> Result<Option<String>, String> {
    let Some(install_root) = Config::data_dir() else {
        return Ok(None);
    };
    let exe = std::env::current_exe().map_err(display_error)?;
    confirm_installed_start(&install_root, &exe)
}

pub(super) fn confirm_installed_start(
    install_root: &Path,
    exe: &Path,
) -> Result<Option<String>, String> {
    let (Ok(builds), Ok(exe)) = (
        install_root.join("builds").canonicalize(),
        exe.canonicalize(),
    ) else {
        return Ok(None);
    };
    let Some(dir) = exe.parent().filter(|dir| dir.starts_with(&builds)) else {
        return Ok(None);
    };
    selfbuild::mark_started(install_root, dir).map_err(display_error)?;
    Ok(
        selfbuild::recover(install_root, selfbuild::RESTART_GRACE).map(|previous| {
            format!(
                "ForgeBraid restored the previous build at {}.",
                previous.display()
            )
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            reference_roots: Some(Vec::new()),
            ..Config::default()
        }
    }

    #[test]
    fn only_an_installed_gui_start_can_confirm_or_recover_a_build() {
        let temp = tempfile::tempdir().unwrap();
        let install_root = temp.path().join("installation");
        let active = install_root.join("builds/active");
        let previous = install_root.join("builds/previous");
        let dev = install_root.join("builds-dev");
        for dir in [&active, &previous, &dev] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("forgebraid"), "").unwrap();
        }
        let current = selfbuild::current_link(&install_root);
        selfbuild::point_link(&current, &active).unwrap();
        selfbuild::point_link(&selfbuild::previous_link(&install_root), &previous).unwrap();
        let pending = selfbuild::pending_marker(&install_root);
        fs::write(&pending, "active\n0\n").unwrap();

        assert_eq!(
            confirm_installed_start(&install_root, &dev.join("forgebraid")).unwrap(),
            None
        );
        assert_eq!(selfbuild::read_build_link(&current).unwrap(), active);
        assert!(pending.is_file());

        assert_eq!(
            confirm_installed_start(&install_root, &current.join("forgebraid")).unwrap(),
            None
        );
        assert_eq!(selfbuild::read_build_link(&current).unwrap(), active);
        assert!(!pending.exists());

        fs::write(&pending, "active\n0\n").unwrap();
        let notice = confirm_installed_start(&install_root, &previous.join("forgebraid")).unwrap();
        assert!(notice.unwrap().contains("restored the previous build"));
        assert_eq!(selfbuild::read_build_link(&current).unwrap(), previous);
        assert!(!pending.exists());
    }

    fn move_request(root: &Path) -> PlanRequest {
        let from = root.join("source");
        fs::create_dir(&from).unwrap();
        PlanRequest {
            from,
            to: root.join("destination"),
            projects_root: Some(root.to_owned()),
            search_roots: vec![root.to_owned()],
            home: None,
            agent_homes: None,
            adopt: false,
            accept_partial_process_check: false,
        }
    }

    #[test]
    fn move_subset_keeps_the_required_steps_and_the_full_original_plan() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        for name in ["one.md", "two.md"] {
            fs::write(root.join(name), format!("See {}\n", request.from.display())).unwrap();
        }
        let data = PlannedMove::load(request, &config(), &[], Some(&root)).unwrap();
        assert_eq!(data.plan.steps.len(), 3);
        let mut draft = MoveDraft::new(data.clone());
        draft.toggle(0, false);
        draft.toggle(usize::MAX, false);
        draft.toggle(1, false);
        assert!(draft.applicable());
        assert_eq!(
            draft.selected_plan().steps,
            [data.plan.steps[0].clone(), data.plan.steps[2].clone()]
        );
        assert_eq!(data.plan.steps.len(), 3);
        draft.confirmation = Some(Instant::now());
        draft.toggle(2, false);
        assert_eq!(draft.selected_plan().steps.len(), 2);
    }

    #[test]
    fn apply_verifies_selected_steps_and_keeps_the_journal_for_rollback() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path())
            .unwrap()
            .join("projects");
        fs::create_dir(&root).unwrap();
        let mut request = move_request(&root);
        request.accept_partial_process_check = true;
        let included = root.join("included.md");
        let skipped = root.join("skipped.md");
        let before = format!("Project: {}\n", request.from.display());
        for file in [&included, &skipped] {
            fs::write(file, &before).unwrap();
        }
        let data = PlannedMove::load(request, &config(), &[], Some(&root)).unwrap();
        let mut draft = MoveDraft::new(data.clone());
        let index = data
            .plan
            .steps
            .iter()
            .position(|step| matches!(step, Step::EditFile { file, .. } if *file == skipped))
            .unwrap();
        draft.toggle(index, false);
        let result = apply(
            &draft.selected_plan(),
            &data.request,
            &temp.path().join("journal"),
            &config(),
            false,
        )
        .unwrap();
        assert!(result.to.is_dir());
        assert!(result.journal.summary().unwrap().fully_applied());
        assert!(
            result
                .verification
                .remaining_references
                .iter()
                .any(|reference| reference.file == skipped)
        );
        assert_eq!(fs::read_to_string(&skipped).unwrap(), before);
        assert!(
            fs::read_to_string(&included)
                .unwrap()
                .contains(result.to.to_str().unwrap())
        );
        moves::rollback_accepting(&result.journal, true).unwrap();
        let summary = result.journal.summary().unwrap();
        assert_eq!(summary.rolled_back_steps, summary.total_steps);
        assert!(result.from.is_dir());
        assert_eq!(fs::read_to_string(included).unwrap(), before);
    }

    #[test]
    fn move_validation_distinguishes_group_paths_and_adoption() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        let mut dialog = MoveDialog {
            from: Some(request.from.clone()),
            name: "source".into(),
            ..MoveDialog::default()
        };
        assert!(
            dialog
                .request(&root, &root)
                .unwrap_err()
                .contains("different")
        );
        dialog.set_text(TextField::Name, "../escape".into());
        assert!(dialog.request(&root, &root).is_err());
        dialog.set_text(TextField::Name, "new name".into());
        dialog.set_text(TextField::Group, "team/sub".into());
        let request = dialog.request(&root, &root).unwrap();
        assert_eq!(request.to, root.join("team/sub/new name"));
        assert!(!request.adopt);

        let mut adopted = MoveDialog {
            adopt: true,
            mode: DestinationMode::Path,
            old_path: root.join("old").to_string_lossy().into_owned(),
            destination: "relative/destination".into(),
            ..MoveDialog::default()
        };
        assert!(adopted.request(&root, &root).is_err());
        adopted.set_text(
            TextField::Destination,
            root.join("source").display().to_string(),
        );
        assert!(adopted.request(&root, &root).unwrap().adopt);
    }

    #[cfg(unix)]
    #[test]
    fn group_mode_blocks_a_destination_through_an_outside_symlink() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let projects = forgebraid_core::canonicalize(temp.path())
            .unwrap()
            .join("projects");
        let outside = temp.path().join("outside");
        fs::create_dir(&projects).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, projects.join("team")).unwrap();

        let mut request = move_request(&projects);
        request.to = projects.join("team/destination");
        let plan = PlannedMove::load(request, &config(), &[], Some(&projects)).unwrap();
        let draft = MoveDraft::new(plan);
        assert!(!draft.applicable());
        assert!(
            draft
                .data
                .plan
                .blockers
                .iter()
                .any(|blocker| blocker.contains("outside the projects root"))
        );
    }

    #[test]
    fn journals_list_valid_applies_and_report_broken_entries() {
        let temp = tempfile::tempdir().unwrap();
        let projects = temp.path().join("projects");
        fs::create_dir(&projects).unwrap();
        let request = move_request(&projects);
        let mut plan = moves::plan(&request).unwrap();
        let root = temp.path().join("journal");
        assert!(list_journals(&root).unwrap().entries.is_empty());
        for id in ["050-1", "100-1", "200-1", "400-1"] {
            let journal = root.join(id);
            fs::create_dir_all(&journal).unwrap();
            plan.id = if id == "400-1" { "999-1" } else { id }.into();
            moves::write_plan(&plan, &journal.join("plan.json")).unwrap();
        }
        fs::write(
            root.join("200-1/log.jsonl"),
            "{\"step\":0,\"status\":\"started\"}\n{\"step\":0,\"status\":\"applied\"}\n",
        )
        .unwrap();
        fs::write(
            root.join("100-1/log.jsonl"),
            "{\"step\":0,\"status\":\"started\"}\n",
        )
        .unwrap();
        fs::create_dir(root.join("300-1")).unwrap();
        fs::create_dir(root.join("plans")).unwrap();
        let listed = list_journals(&root).unwrap();
        assert_eq!(listed.entries.len(), 3);
        assert_eq!(listed.entries[0].summary.dir, root.join("200-1"));
        assert_eq!(listed.entries[1].summary.dir, root.join("100-1"));
        assert!(listed.entries[0].summary.fully_applied());
        let partial = &listed.entries[1];
        assert_eq!(partial.summary.applied_steps, 0);
        assert!(partial.can_rollback);
        assert!(!listed.entries[2].can_rollback);
        assert_eq!(listed.entries[0].summary.from, plan.from);
        assert_eq!(listed.entries[0].summary.to, plan.to);
        assert_eq!(listed.errors.len(), 2);

        fs::rename(&plan.from, &plan.to).unwrap();
        let target = RollbackTarget::review(partial.summary.dir.clone(), &config(), &[]).unwrap();
        assert!(!target.work);
        assert_eq!(target.run(&config(), &[], true).unwrap(), plan.from);
        assert!(plan.from.is_dir());
        assert!(!plan.to.exists());
        assert!(!list_journals(&root).unwrap().entries[1].can_rollback);
    }

    #[test]
    fn rollback_checks_for_work_remotes_at_the_moved_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        let plan = moves::plan(&request).unwrap();
        let journal = Journal::for_plan(&root.join("journal"), &plan);
        fs::create_dir_all(&journal.dir).unwrap();
        moves::write_plan(&plan, &journal.dir.join("plan.json")).unwrap();
        fs::write(
            journal.dir.join("log.jsonl"),
            "{\"step\":0,\"status\":\"started\"}\n",
        )
        .unwrap();
        fs::rename(&plan.from, &plan.to).unwrap();

        let old_review = RollbackTarget::review(journal.dir.clone(), &config(), &[]).unwrap();
        assert!(!old_review.work);
        let dot_git = plan.to.join(".git");
        fs::create_dir_all(dot_git.join("objects")).unwrap();
        fs::create_dir(dot_git.join("refs")).unwrap();
        fs::write(dot_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            dot_git.join("config"),
            "[remote \"origin\"]\nurl = https://example.invalid/team/repo.git\n",
        )
        .unwrap();
        assert!(matches!(
            old_review.run(&config(), &[], false),
            Err(MoveOperationError::Other(error)) if error.contains("Work remotes")
        ));
        assert!(plan.to.exists());
        let review = RollbackTarget::review(journal.dir, &config(), &[]).unwrap();
        assert!(review.work);
        assert_eq!(review.run(&config(), &[], true).unwrap(), plan.from);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "the journal lock is a lock file on Windows, not a lock on the folder"
    )]
    fn rollback_explains_a_journal_lock_and_can_retry_after_release() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let mut request = move_request(&root);
        request.accept_partial_process_check = true;
        let plan = moves::plan(&request).unwrap();
        let journal = moves::apply(&plan, &request, &root.join("journal")).unwrap();
        let target = RollbackTarget::review(journal.dir.clone(), &config(), &[]).unwrap();
        let journal_root = journal.dir.parent().unwrap().to_owned();
        let lock = fs::File::open(&journal_root).unwrap();
        // A child process started during the move can hold the inherited lock for a moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while let Err(error) = lock.try_lock() {
            assert!(std::time::Instant::now() < deadline, "{error:?}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        let Err(MoveOperationError::Other(error)) = target.clone().run(&config(), &[], false)
        else {
            panic!("Expected a journal lock error");
        };
        assert!(error.starts_with("Another move or rollback is running in this journal folder."));
        assert!(error.contains("Wait for it to finish and try again."));
        assert!(error.contains(journal_root.to_str().unwrap()));
        assert!(plan.to.is_dir());

        drop(lock);
        assert_eq!(target.run(&config(), &[], true).unwrap(), plan.from);
    }

    #[test]
    fn a_worktree_repair_retry_requires_the_original_source_and_no_destination() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        let mut plan = moves::plan(&request).unwrap();
        plan.steps.push(Step::RepairWorktrees {
            repository: plan.to.clone(),
            repository_before: plan.from.clone(),
            worktrees: Vec::new(),
            worktrees_before: Vec::new(),
        });
        assert!(can_retry_worktree_repair(&plan));
        fs::rename(&plan.from, &plan.to).unwrap();
        assert!(!can_retry_worktree_repair(&plan));
        fs::rename(&plan.to, root.join("different-path")).unwrap();
        fs::create_dir(&plan.from).unwrap();
        assert!(!can_retry_worktree_repair(&plan));
    }

    #[test]
    fn journals_stop_offering_rollback_after_worktree_repair_completes() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        let mut plan = moves::plan(&request).unwrap();
        plan.steps.push(Step::RepairWorktrees {
            repository: plan.to.clone(),
            repository_before: plan.from.clone(),
            worktrees: Vec::new(),
            worktrees_before: Vec::new(),
        });
        let journal_root = root.join("journal");
        let journal = Journal::for_plan(&journal_root, &plan);
        fs::create_dir_all(&journal.dir).unwrap();
        moves::write_plan(&plan, &journal.dir.join("plan.json")).unwrap();
        let log_path = journal.dir.join("log.jsonl");
        let mut log = fs::File::create(&log_path).unwrap();
        writeln!(log, "{{\"step\":0,\"status\":\"started\"}}").unwrap();
        for step in 0..plan.steps.len() {
            writeln!(log, "{{\"step\":{step},\"status\":\"rolled_back\"}}").unwrap();
        }
        let listed = list_journals(&journal_root).unwrap();
        assert!(listed.entries[0].can_rollback);
        assert!(listed.entries[0].can_retry_worktree_repair);
        let target = RollbackTarget::review(journal.dir.clone(), &config(), &[]).unwrap();

        writeln!(
            log,
            "{{\"step\":{},\"status\":\"repaired\"}}",
            plan.steps.len()
        )
        .unwrap();
        let listed = list_journals(&journal_root).unwrap();
        assert!(listed.entries[0].summary.repaired_after_rollback);
        assert!(!listed.entries[0].can_rollback);
        assert!(!listed.entries[0].can_retry_worktree_repair);
        assert!(matches!(
            target.run(&config(), &[], false),
            Err(MoveOperationError::Other(error))
                if error == "This move journal has no remaining rollback steps."
        ));
    }

    #[test]
    fn new_project_validates_modes_and_creates_a_discoverable_empty_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut dialog = NewDialog {
            name: "notes".into(),
            group: "../outside".into(),
            ..NewDialog::default()
        };
        assert!(dialog.request(root).is_err());
        dialog.group = "team".into();
        dialog.mode = CreateMode::Clone;
        assert!(dialog.request(root).is_err());
        dialog.clone_url = "https://token@example.invalid/team/repo".into();
        let error = dialog.request(root).unwrap_err();
        assert!(!error.contains("token@"));
        dialog.mode = CreateMode::Empty;
        dialog.remote = "git@example.invalid:repo.git".into();
        assert!(dialog.request(root).is_err());
        dialog.remote.clear();
        let path = create_project(dialog.request(root).unwrap()).unwrap().path;
        let catalogue =
            forgebraid_core::scan(root, &config(), &forgebraid_core::ScanOptions::default())
                .unwrap();
        assert_eq!(catalogue.projects[0].path, path);
        assert!(path.join(PROJECT_FILE).is_file());
        assert!(create_project(dialog.request(root).unwrap()).is_err());
    }

    #[test]
    fn claude_memory_is_initialized_for_the_final_project_path() {
        use forgebraid_core::hub::{AgentHomes, claude};

        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let homes = AgentHomes::under(&root.join("agent-data"));
        let dialog = NewDialog {
            group: "team".into(),
            name: "project".into(),
            mode: CreateMode::Empty,
            agents: vec![Agent::ClaudeCode],
            ..NewDialog::default()
        };
        let mut request = dialog.request(&root).unwrap();
        request.claude_home = Some(homes.claude.clone());
        let project = create_project(request).unwrap();
        assert!(project.memory_error.is_none());
        let memory = claude::project_folder(&homes, &project.path).join("memory/MEMORY.md");
        assert_eq!(fs::read_to_string(&memory).unwrap(), "# Memory\n");
        fs::write(&memory, "existing memory").unwrap();
        initialize_memory(&memory).unwrap();
        assert_eq!(fs::read_to_string(memory).unwrap(), "existing memory");
    }

    #[test]
    fn restart_rejects_a_build_that_has_been_replaced_since_confirmation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let previous = root.join("previous-build");
        let active = root.join("active-build");
        fs::create_dir(&previous).unwrap();
        fs::create_dir(&active).unwrap();
        selfbuild::point_link(&selfbuild::current_link(root), &active).unwrap();
        let restart = RestartTarget {
            install_root: root.to_owned(),
            build: previous,
        };
        assert!(
            restart
                .restart()
                .unwrap_err()
                .contains("active build changed")
        );
    }

    #[test]
    fn a_failed_clone_cleans_up_empty_new_group_directories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dialog = NewDialog {
            group: "new/group".into(),
            name: "clone".into(),
            mode: CreateMode::Clone,
            clone_url: root.join("missing").display().to_string(),
            ..NewDialog::default()
        };
        assert!(create_project(dialog.request(root).unwrap()).is_err());
        assert!(!root.join("new").exists());
    }

    #[cfg(unix)]
    #[test]
    fn clone_templates_leave_symlinked_ignore_untouched() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let outside = temp.path().join("external");
        fs::create_dir(&project).unwrap();
        fs::write(&outside, "outside").unwrap();
        symlink(&outside, project.join(".gitignore")).unwrap();
        write_clone_templates(&project, "project", &[Agent::ClaudeCode]).unwrap();
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
        assert!(project.join("AGENTS.md").is_file());
        assert!(project.join("CLAUDE.md").is_file());
    }

    #[test]
    fn a_clone_can_keep_origin_and_add_a_publish_remote() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let origin = create_project(
            NewDialog {
                name: "origin".into(),
                ..NewDialog::default()
            }
            .request(root)
            .unwrap(),
        )
        .unwrap()
        .path;
        let url = "ssh://git@example.invalid/team/publish.git";
        let cloned = create_project(
            NewDialog {
                name: "cloned".into(),
                mode: CreateMode::Clone,
                clone_url: origin.display().to_string(),
                remote: url.into(),
                agents: vec![Agent::Codex],
                ..NewDialog::default()
            }
            .request(root)
            .unwrap(),
        )
        .unwrap()
        .path;
        let remotes = git::remotes(&cloned).unwrap();
        assert!(
            remotes
                .iter()
                .any(|item| item.name == "origin" && item.url == origin.to_string_lossy())
        );
        assert!(
            remotes
                .iter()
                .any(|item| item.name == "publish" && item.url == url)
        );
        assert!(cloned.join("AGENTS.md").is_file());
    }

    #[test]
    fn move_draft_impact_summary_and_bulk_edit_toggle_preserve_required_steps() {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path()).unwrap();
        let request = move_request(&root);
        fs::write(
            root.join("one.md"),
            format!(
                "First {}\nSecond {}\n",
                request.from.display(),
                request.from.display()
            ),
        )
        .unwrap();
        fs::write(
            root.join("two.md"),
            format!("Only {}\n", request.from.display()),
        )
        .unwrap();
        let mut data = PlannedMove::load(request, &config(), &[], Some(&root)).unwrap();
        let inner = Arc::get_mut(&mut data).unwrap();
        inner.work = true;
        inner
            .plan
            .manual
            .retain(|item| !is_partial_process_check(item));
        inner.plan.manual.push(Manual {
            file: root.join("Cargo.lock"),
            line: 4,
            column: 1,
            reason: "lock file".into(),
            excerpt: "path = ...".into(),
        });
        inner.plan.manual.push(Manual {
            file: inner.plan.from.clone(),
            line: 0,
            column: 0,
            reason: "the active-process check is incomplete (test)".into(),
            excerpt: String::new(),
        });

        let mut draft = MoveDraft::new(data);
        let summary = draft.impact_summary();
        assert_eq!(summary.blockers, 0);
        assert_eq!(summary.manual_checks, 1);
        assert!(summary.has_work_risk);
        assert!(summary.has_process_check);
        assert_eq!(summary.required_steps, 1);
        assert_eq!(summary.file_edit_steps, 2);
        assert_eq!(summary.included_file_edits, 2);
        assert_eq!(summary.skipped_file_edits, 0);
        assert_eq!(summary.total_replacements, 3);
        assert_eq!(summary.included_replacements, 3);

        draft.toggle_all_files(false);
        assert!(draft.applicable());
        let summary = draft.impact_summary();
        assert_eq!(summary.included_file_edits, 0);
        assert_eq!(summary.skipped_file_edits, 2);
        assert_eq!(summary.included_replacements, 0);
        assert_eq!(draft.selected_plan().steps.len(), 1);

        draft.confirmation = Some(Instant::now());
        draft.toggle_all_files(true);
        assert_eq!(draft.impact_summary().included_file_edits, 0);

        draft.confirmation = None;
        draft.toggle_all_files(true);
        assert_eq!(draft.impact_summary().included_file_edits, 2);
    }

    #[test]
    fn archive_prefill_handles_normal_casing_already_archived_conflicts_and_collisions() {
        use forgebraid_core::discovery::Group;

        let make_project = |root: &Path, relative: &str| Project {
            path: root.join(relative),
            relative: PathBuf::from(relative),
            group: Path::new(relative)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_owned),
            nested_in: None,
            markers: Vec::new(),
            agents: Vec::new(),
            git: None,
            ownership: None,
        };

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let alpha = make_project(root, "alpha");
        let beta = make_project(root, "tools/beta");
        let catalogue = Catalogue {
            root: root.to_owned(),
            projects: vec![alpha.clone(), beta.clone()],
            groups: Vec::new(),
            unreadable: Vec::new(),
            skipped_symlinks: Vec::new(),
        };
        assert_eq!(
            archive_prefill(&catalogue, &alpha),
            ArchivePrefill {
                group: "archive".into(),
                name: "alpha".into(),
                notice: None,
            }
        );
        assert_eq!(
            archive_prefill(&catalogue, &beta),
            ArchivePrefill {
                group: "archive".into(),
                name: "beta".into(),
                notice: None,
            }
        );

        let titled_catalogue = Catalogue {
            root: root.to_owned(),
            projects: vec![beta.clone(), make_project(root, "Archive/existing")],
            groups: vec![Group {
                relative: PathBuf::from("Archive"),
                agents: Vec::new(),
            }],
            unreadable: Vec::new(),
            skipped_symlinks: Vec::new(),
        };
        assert_eq!(
            archive_prefill(&titled_catalogue, &beta),
            ArchivePrefill {
                group: "Archive".into(),
                name: "beta".into(),
                notice: None,
            }
        );

        let archived = make_project(root, "Archive/2025/old");
        let archived_prefill = archive_prefill(&titled_catalogue, &archived);
        assert_eq!(archived_prefill.group, "Archive/2025");
        assert!(
            archived_prefill
                .notice
                .unwrap()
                .contains("already in the archive group")
        );

        let root_archive = make_project(root, "archive");
        let root_catalogue = Catalogue {
            root: root.to_owned(),
            projects: vec![root_archive.clone(), beta.clone()],
            groups: Vec::new(),
            unreadable: Vec::new(),
            skipped_symlinks: Vec::new(),
        };
        let self_conflict = archive_prefill(&root_catalogue, &root_archive);
        assert_eq!(self_conflict.group, "");
        assert!(
            self_conflict
                .notice
                .unwrap()
                .contains("same name as the archive group")
        );

        let occupied = archive_prefill(&root_catalogue, &beta);
        assert_eq!(occupied.group, "");
        assert!(occupied.notice.unwrap().contains("already occupies"));

        let collision_catalogue = Catalogue {
            root: root.to_owned(),
            projects: vec![beta.clone(), make_project(root, "archive/beta")],
            groups: Vec::new(),
            unreadable: Vec::new(),
            skipped_symlinks: Vec::new(),
        };
        let collision = archive_prefill(&collision_catalogue, &beta);
        assert_eq!(collision.group, "archive");
        assert!(collision.notice.unwrap().contains("already exists"));
    }

    #[test]
    fn create_project_with_template_creates_discoverable_projects_rejects_clone_and_rolls_back() {
        use forgebraid_core::discovery::Marker;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let rust_dialog = NewDialog {
            group: "lab".into(),
            name: "demo-rs".into(),
            mode: CreateMode::Empty,
            template: Template::Rust,
            ..NewDialog::default()
        };
        let rust_path =
            create_project_with_template(rust_dialog.request(root).unwrap(), rust_dialog.template)
                .unwrap()
                .path;
        assert!(rust_path.join("Cargo.toml").is_file());
        assert!(rust_path.join("src/main.rs").is_file());
        assert!(rust_path.join(".gitignore").is_file());
        assert!(!rust_path.join(PROJECT_FILE).exists());

        let py_dialog = NewDialog {
            group: "lab".into(),
            name: "demo-py".into(),
            mode: CreateMode::Init,
            template: Template::Python,
            agents: vec![Agent::ClaudeCode],
            ..NewDialog::default()
        };
        let py_path =
            create_project_with_template(py_dialog.request(root).unwrap(), py_dialog.template)
                .unwrap()
                .path;
        assert!(py_path.join(".git").is_dir());
        assert!(py_path.join("pyproject.toml").is_file());
        assert!(py_path.join("src/demo_py/__init__.py").is_file());
        assert!(py_path.join("src/demo_py/__main__.py").is_file());
        assert!(py_path.join("AGENTS.md").is_file());
        assert!(py_path.join("CLAUDE.md").is_file());
        let ignore = fs::read_to_string(py_path.join(".gitignore")).unwrap();
        assert!(ignore.contains("__pycache__/"));
        assert!(ignore.contains("CLAUDE.local.md"));

        let catalogue =
            forgebraid_core::scan(root, &config(), &forgebraid_core::ScanOptions::default())
                .unwrap();
        assert_eq!(catalogue.projects.len(), 2);
        assert!(
            catalogue
                .projects
                .iter()
                .any(|project| project.path == rust_path
                    && project.markers.contains(&Marker::Build("Cargo.toml")))
        );
        assert!(
            catalogue
                .projects
                .iter()
                .any(|project| project.path == py_path
                    && project.markers.contains(&Marker::Build("pyproject.toml")))
        );

        let clone_dialog = NewDialog {
            group: "fresh-group".into(),
            name: "cloned".into(),
            mode: CreateMode::Clone,
            template: Template::Go,
            clone_url: py_path.display().to_string(),
            ..NewDialog::default()
        };
        assert!(clone_dialog.request(root).is_err());
        let direct_clone = NewProject {
            root: root.to_owned(),
            relative: PathBuf::from("fresh-group/cloned"),
            source: Source::Clone(py_path.display().to_string()),
            agents: Vec::new(),
            remote: None,
            claude_home: None,
        };
        assert!(create_project_with_template(direct_clone, Template::Go).is_err());
        assert!(!root.join("fresh-group").exists());

        // Existing destination leaves it untouched and cleans up any staging directory.
        assert!(
            create_project_with_template(rust_dialog.request(root).unwrap(), rust_dialog.template)
                .is_err()
        );
        assert!(rust_path.join("Cargo.toml").is_file());
    }
}
