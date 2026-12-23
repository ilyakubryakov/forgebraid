use super::*;

use forgebraid_core::create::Template;
use forgebraid_core::remote::Ownership;

use crate::management::{
    BuildAction, BuildCompletion, BuildDialog, BuildInfo, DestinationMode, JournalDialog,
    Message as Operation, MoveDialog, MoveDraft, MoveOperationError, MoveStep, NewDialog,
    ProcessCheck, RollbackTarget, Screen, TextField,
};

pub const OPERATION_SCROLL: &str = "operation";

impl App {
    pub fn blocks_close(&self) -> bool {
        self.workspace.switching
            || self.fleet.busy.is_some()
            || self.saving_settings()
            || self.saving_file()
            || self.layout_saving
            || self.tag_state.saving()
            || self.initializing_agents()
            || match self.management.as_ref() {
                Some(Screen::Move(dialog)) => dialog.applying || dialog.rollback.busy,
                Some(Screen::Remove(dialog)) => dialog.removing,
                Some(Screen::Journal(dialog)) => dialog.rollback.busy,
                Some(Screen::New(dialog)) => dialog.busy,
                Some(Screen::Builds(dialog)) => dialog.busy.is_some() || dialog.restarting,
                _ => false,
            }
    }

    pub fn management_operation(&self) -> Option<&'static str> {
        match self.management.as_ref()? {
            Screen::Remove(dialog) if dialog.removing => {
                Some("Moving a project to the system trash")
            }
            Screen::Move(dialog) if dialog.applying => Some("Applying and verifying a move"),
            Screen::Move(dialog) if dialog.rollback.busy => Some("Rolling back a move"),
            Screen::Journal(dialog) if dialog.rollback.busy => Some("Rolling back a move"),
            Screen::New(dialog) if dialog.busy => Some("Creating a project"),
            Screen::Builds(dialog) if dialog.restarting => Some("Restarting ForgeBraid"),
            Screen::Builds(dialog) => dialog.busy.map(BuildAction::progress_label),
            _ => None,
        }
    }

    pub fn can_leave_management(&self) -> bool {
        self.management_operation().is_none()
            && !match &self.management {
                Some(Screen::Move(dialog)) => dialog.planning || dialog.rollback.reviewing,
                Some(Screen::Remove(dialog)) => dialog.planning,
                Some(Screen::Journal(dialog)) => dialog.loading || dialog.rollback.reviewing,
                Some(Screen::Builds(dialog)) => dialog.loading,
                _ => false,
            }
    }

    pub(super) fn open_management(&mut self, screen: Screen) -> Task<Message> {
        self.create_notice = None;
        self.selection_changed();
        self.management = Some(screen);
        scroll_to_top()
    }

    pub(super) fn update_management(&mut self, message: Operation) -> Task<Message> {
        let config = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.config.clone());
        if self.management.is_none() {
            return match message {
                Operation::New if self.snapshot.is_some() => {
                    self.open_management(Screen::New(NewDialog::default()))
                }
                Operation::Move(path) if !self.tag_state.saving() => self.open_move(path, false),
                Operation::Archive(path) if !self.tag_state.saving() => self.open_archive(path),
                Operation::Rename(path) if !self.tag_state.saving() => self.open_move(path, true),
                Operation::Remove(path) => self.open_removal(path),
                Operation::Adopt if self.snapshot.is_some() && !self.tag_state.saving() => self
                    .open_management(Screen::Move(Box::new(MoveDialog {
                        adopt: true,
                        mode: DestinationMode::Path,
                        ..MoveDialog::default()
                    }))),
                Operation::Journal => Task::batch([
                    self.open_management(Screen::Journal(JournalDialog {
                        loading: true,
                        ..JournalDialog::default()
                    })),
                    load_journals(),
                ]),
                Operation::Builds => {
                    let args = self.args.clone();
                    Task::batch([
                        self.open_management(Screen::Builds(BuildDialog {
                            loading: true,
                            ..BuildDialog::default()
                        })),
                        run(
                            "build status",
                            move || {
                                let config = match config {
                                    Some(config) => config,
                                    None => load_config(&args).map_err(display_error)?,
                                };
                                BuildInfo::load(&config)
                            },
                            Operation::BuildStatus,
                        ),
                    ])
                }
                _ => Task::none(),
            };
        }
        if matches!(message, Operation::Back) {
            if self.can_leave_management() {
                self.management = None;
            }
            return Task::none();
        }
        if matches!(
            message,
            Operation::ReviewRollback(_)
                | Operation::RollbackReviewed(_)
                | Operation::AcceptRollbackProcessCheck(_)
                | Operation::CancelRollback
                | Operation::Rollback
                | Operation::RolledBack(_)
        ) {
            return self.update_rollback(message, config);
        }
        let could_write = !self.has_project_operations();
        match self.management.as_mut() {
            Some(Screen::Remove(_)) => {
                if let Operation::Removal(message) = message {
                    return self.update_removal(message);
                }
            }
            Some(Screen::Move(dialog)) => {
                if let Some(snapshot) = self.snapshot.as_ref() {
                    let path = match &message {
                        Operation::Applied(Ok(result)) => {
                            Some((result.from.clone(), result.to.clone()))
                        }
                        _ => None,
                    };
                    let apply_completed = matches!(
                        message,
                        Operation::Applied(Err(MoveOperationError::Other(_)))
                    );
                    let task = update_move(
                        dialog,
                        message,
                        snapshot,
                        could_write,
                        Instant::now(),
                        management::journal_root,
                    );
                    if let Some((from, path)) = path {
                        let shortcuts = self.relocate_shortcuts(&from, Some(&path));
                        return Task::batch([task, shortcuts, self.rescan_and_select(path)]);
                    }
                    if apply_completed {
                        return Task::batch([task, self.rescan_catalogue()]);
                    }
                    return task;
                }
            }
            Some(Screen::New(dialog)) => match message {
                Operation::Text(field, value) if !dialog.busy => {
                    match field {
                        TextField::Group => dialog.group = value,
                        TextField::Name => dialog.name = value,
                        TextField::CloneUrl => dialog.clone_url = value,
                        TextField::Remote => dialog.remote = value,
                        _ => {}
                    }
                    dialog.error = None;
                }
                Operation::CreateMode(mode) if !dialog.busy => {
                    dialog.mode = mode;
                    if mode == management::CreateMode::Empty {
                        dialog.remote.clear();
                    }
                    if mode == management::CreateMode::Clone {
                        dialog.template = Template::None;
                    }
                    dialog.error = None;
                }
                Operation::Template(template)
                    if !dialog.busy && dialog.mode != management::CreateMode::Clone =>
                {
                    dialog.template = template;
                    dialog.error = None;
                }
                Operation::Agent(agent, enabled) if !dialog.busy => {
                    dialog.agents.retain(|choice| *choice != agent);
                    if enabled {
                        dialog.agents.push(agent);
                    }
                }
                Operation::Create if !dialog.busy => {
                    if let Some(snapshot) = &self.snapshot {
                        match dialog.request(&snapshot.catalogue.root) {
                            Ok(mut request) => {
                                let template = dialog.template;
                                request.claude_home = forgebraid_core::hub::AgentHomes::from_env()
                                    .filter(|homes| !homes.claude_memory_override)
                                    .map(|homes| homes.claude);
                                dialog.busy = true;
                                dialog.error = None;
                                return run(
                                    "create project",
                                    move || {
                                        management::create_project_with_template(request, template)
                                    },
                                    Operation::Created,
                                );
                            }
                            Err(error) => dialog.error = Some(error),
                        }
                    }
                }
                Operation::Created(result) => {
                    dialog.busy = false;
                    match result {
                        Ok(created) => {
                            self.create_notice = created.memory_error;
                            self.management = None;
                            return self.rescan_and_select(created.path);
                        }
                        Err(error) => dialog.error = Some(error),
                    }
                }
                _ => {}
            },
            Some(Screen::Journal(dialog)) => match message {
                Operation::JournalsLoaded(result) => {
                    dialog.loading = false;
                    dialog.list = Some(result);
                }
                Operation::Journal if !dialog.loading && !dialog.rollback.locked() => {
                    dialog.loading = true;
                    return load_journals();
                }
                _ => {}
            },
            Some(Screen::Builds(dialog)) => {
                return update_builds(
                    dialog,
                    message,
                    self.args.clone(),
                    config,
                    could_write,
                    Instant::now(),
                );
            }
            None => {}
        }
        Task::none()
    }

    fn open_move(&mut self, path: PathBuf, rename: bool) -> Task<Message> {
        let Some(project) = self.selected().filter(|project| project.path == path) else {
            return Task::none();
        };
        let group = project
            .relative
            .parent()
            .map(|group| {
                group
                    .iter()
                    .map(|s| s.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        self.open_management(Screen::Move(Box::new(MoveDialog {
            from: Some(path),
            rename,
            group,
            name: catalogue::name(project).into_owned(),
            ..MoveDialog::default()
        })))
    }

    fn open_archive(&mut self, path: PathBuf) -> Task<Message> {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Task::none();
        };
        let Some(project) = self.selected().filter(|project| project.path == path) else {
            return Task::none();
        };
        let prefill = management::archive_prefill(&snapshot.catalogue, project);
        self.open_management(Screen::Move(Box::new(MoveDialog {
            from: Some(path),
            archive: true,
            archive_notice: prefill.notice,
            group: prefill.group,
            name: prefill.name,
            ..MoveDialog::default()
        })))
    }

    fn update_rollback(&mut self, message: Operation, config: Option<Config>) -> Task<Message> {
        let could_write = !self.has_project_operations();
        let args = self.args.clone();
        let snapshot = self.snapshot.clone();
        let (rollback, target) = match self.management.as_mut() {
            Some(Screen::Move(dialog)) => {
                let target = dialog
                    .result
                    .as_ref()
                    .map(|result| result.journal.dir.as_path());
                (&mut dialog.rollback, target)
            }
            Some(Screen::Journal(dialog)) if !dialog.loading => {
                let target = match (&message, &dialog.list) {
                    (Operation::ReviewRollback(path), Some(Ok(list))) => list
                        .entries
                        .iter()
                        .find(|entry| entry.can_rollback && entry.summary.dir == *path)
                        .map(|entry| entry.summary.dir.as_path()),
                    _ => None,
                };
                (&mut dialog.rollback, target)
            }
            _ => return Task::none(),
        };
        let context = move || {
            let config = config.map_or_else(|| load_config(&args).map_err(display_error), Ok)?;
            let known_work = snapshot.as_deref().map_or_else(Vec::new, known_work);
            Ok::<_, String>((config, known_work))
        };
        match message {
            Operation::ReviewRollback(path)
                if could_write && !rollback.locked() && target == Some(path.as_path()) =>
            {
                rollback.reviewing = true;
                rollback.result = None;
                return run(
                    "review move rollback",
                    move || {
                        let (config, known_work) = context()?;
                        RollbackTarget::review(path, &config, &known_work)
                    },
                    Operation::RollbackReviewed,
                );
            }
            Operation::RollbackReviewed(result) if rollback.reviewing => {
                rollback.reviewing = false;
                match result {
                    Ok(target) => rollback.confirmation = Some((target, Instant::now())),
                    Err(error) => rollback.result = Some(Err(error)),
                }
                return scroll_to_top();
            }
            Operation::AcceptRollbackProcessCheck(accepted) if !rollback.busy && could_write => {
                if let Some(check) = rollback.process_check.as_mut() {
                    check.accepted = accepted;
                }
            }
            Operation::CancelRollback if !rollback.busy => {
                rollback.confirmation = None;
                rollback.process_check = None;
            }
            Operation::Rollback if could_write && rollback.can_confirm() => {
                if let Some((target, shown)) = rollback.confirmation.as_ref()
                    && project_actions::prompt_ready(*shown, Instant::now())
                {
                    let target = target.clone();
                    let accepted = rollback
                        .process_check
                        .take()
                        .is_some_and(|check| check.accepted);
                    rollback.busy = true;
                    return run_with_error(
                        "rollback move",
                        move || {
                            let (config, known_work) = context()?;
                            target.run(&config, &known_work, accepted)
                        },
                        Operation::RolledBack,
                    );
                }
            }
            Operation::RolledBack(result) if rollback.busy => {
                rollback.busy = false;
                let result = match result {
                    Err(MoveOperationError::PartialProcessCheck(reason)) => {
                        if let Some((_, shown)) = rollback.confirmation.as_mut() {
                            *shown = Instant::now();
                            rollback.process_check = Some(ProcessCheck::new(reason));
                        }
                        return scroll_to_top();
                    }
                    Err(MoveOperationError::Other(error)) => Err(error),
                    Ok(path) => Ok(path),
                };
                let journal = rollback.confirmation.take().map(|(target, _)| target.dir);
                let path = result.as_ref().ok().cloned();
                rollback.result = Some(result);
                let moved = match &self.management {
                    Some(Screen::Move(dialog)) => {
                        dialog.result.as_ref().map(|result| result.to.clone())
                    }
                    Some(Screen::Journal(dialog)) => dialog
                        .list
                        .as_ref()
                        .and_then(|list| list.as_ref().ok())
                        .and_then(|list| {
                            list.entries
                                .iter()
                                .find(|entry| Some(&entry.summary.dir) == journal.as_ref())
                        })
                        .map(|entry| entry.summary.to.clone()),
                    _ => None,
                };
                let journals = if let Some(Screen::Journal(dialog)) = self.management.as_mut() {
                    dialog.loading = true;
                    load_journals()
                } else {
                    Task::none()
                };
                let scan = if let Some(path) = path {
                    let shortcuts = moved
                        .filter(|from| *from != path)
                        .map_or_else(Task::none, |from| {
                            self.relocate_shortcuts(&from, Some(&path))
                        });
                    Task::batch([shortcuts, self.rescan_and_select(path)])
                } else {
                    self.rescan_catalogue()
                };
                return Task::batch([journals, scan]);
            }
            _ => {}
        }
        Task::none()
    }
}

fn known_work(snapshot: &Snapshot) -> Vec<PathBuf> {
    snapshot
        .catalogue
        .projects
        .iter()
        .filter(|project| project.ownership == Some(Ownership::Work))
        .map(|project| project.path.clone())
        .collect()
}

fn update_move(
    dialog: &mut MoveDialog,
    message: Operation,
    snapshot: &Snapshot,
    could_write: bool,
    now: Instant,
    journal_root: impl FnOnce() -> Result<PathBuf, String> + Send + 'static,
) -> Task<Message> {
    let editing = !dialog.planning
        && !dialog.applying
        && !dialog.rollback.locked()
        && dialog.result.is_none()
        && !dialog
            .draft
            .as_ref()
            .is_some_and(|draft| draft.confirmation.is_some());
    match message {
        Operation::Text(field, value) if editing => dialog.set_text(field, value),
        Operation::DestinationMode(mode) if editing && !dialog.rename => {
            dialog.mode = mode;
            dialog.archive_notice = None;
            dialog.invalidate();
        }
        Operation::MoveStep(step) if editing => {
            if step == MoveStep::Destination || dialog.draft.is_some() {
                dialog.step = step;
                return scroll_to_top();
            }
        }
        Operation::Plan if editing => {
            match dialog.request(&snapshot.catalogue.root, &snapshot.written_root) {
                Ok(request) => {
                    dialog.invalidate();
                    dialog.planning = true;
                    let config = snapshot.config.clone();
                    let group_root = (dialog.mode == DestinationMode::GroupAndName)
                        .then(|| snapshot.catalogue.root.clone());
                    let known_work = known_work(snapshot);
                    return run(
                        "plan move",
                        move || {
                            management::PlannedMove::load(
                                request,
                                &config,
                                &known_work,
                                group_root.as_deref(),
                            )
                        },
                        Operation::Planned,
                    );
                }
                Err(error) => dialog.error = Some(error),
            }
        }
        Operation::Planned(result) => {
            dialog.planning = false;
            match result {
                Ok(plan) => {
                    dialog.draft = Some(MoveDraft::new(plan));
                    dialog.step = MoveStep::Impact;
                    return scroll_to_top();
                }
                Err(error) => dialog.error = Some(error),
            }
        }
        Operation::ToggleFile(index, enabled) if editing => {
            if let Some(draft) = dialog.draft.as_mut() {
                draft.toggle(index, enabled);
            }
        }
        Operation::ToggleAllFiles(enabled) if editing => {
            if let Some(draft) = dialog.draft.as_mut() {
                draft.toggle_all_files(enabled);
            }
        }
        Operation::ReviewApply if editing && could_write => {
            if let Some(draft) = dialog.draft.as_mut().filter(|draft| draft.applicable()) {
                draft.confirmation = Some(now);
                return scroll_to_top();
            }
        }
        Operation::AcceptApplyProcessCheck(accepted) if !dialog.applying && could_write => {
            if let Some(draft) = dialog.draft.as_mut()
                && draft.confirmation.is_some()
                && let Some(check) = draft.process_check.as_mut()
            {
                check.accepted = accepted;
            }
        }
        Operation::CancelApply if !dialog.applying => {
            if let Some(draft) = dialog.draft.as_mut() {
                draft.confirmation = None;
                if let Some(check) = draft.process_check.as_mut() {
                    check.accepted = false;
                }
                return scroll_to_top();
            }
        }
        Operation::Apply if !dialog.applying && could_write => {
            if let Some(draft) = dialog.draft.as_mut().filter(|draft| {
                draft
                    .confirmation
                    .is_some_and(|shown| project_actions::prompt_ready(shown, now))
                    && draft.can_confirm()
            }) {
                dialog.applying = true;
                dialog.error = None;
                draft.confirmation = None;
                let plan = draft.selected_plan();
                let request = draft.apply_request();
                if let Some(check) = draft.process_check.as_mut() {
                    check.accepted = false;
                }
                let work = draft.data.work;
                let config = snapshot.config.clone();
                return run_with_error(
                    "apply move",
                    move || {
                        let root = journal_root()?;
                        management::apply(&plan, &request, &root, &config, work)
                    },
                    Operation::Applied,
                );
            }
        }
        Operation::Applied(result) if dialog.applying => {
            dialog.applying = false;
            match result {
                Ok(result) => dialog.result = Some(result),
                Err(MoveOperationError::PartialProcessCheck(reason)) => {
                    if let Some(draft) = dialog.draft.as_mut() {
                        draft.process_check = Some(ProcessCheck::new(reason));
                        draft.confirmation = Some(now);
                    }
                }
                Err(MoveOperationError::Other(error)) => dialog.error = Some(error),
            }
            return scroll_to_top();
        }
        _ => {}
    }
    Task::none()
}

fn update_builds(
    dialog: &mut BuildDialog,
    message: Operation,
    args: Args,
    config: Option<Config>,
    could_write: bool,
    now: Instant,
) -> Task<Message> {
    match message {
        Operation::BuildStatus(result) if dialog.loading => {
            dialog.loading = false;
            dialog.info = Some(result);
        }
        Operation::ReviewBuild(action)
            if dialog.ready(could_write) && dialog.confirmation.is_none() =>
        {
            if matches!(&dialog.info, Some(Ok(info)) if info.supports(action)) {
                dialog.confirmation = Some((action, now));
                return scroll_to_top();
            }
        }
        Operation::CancelBuild => dialog.confirmation = None,
        Operation::ConfirmBuild(action) if dialog.ready(could_write) => {
            if let Some(Ok(info)) = &dialog.info
                && info.supports(action)
                && dialog.confirmation.is_some_and(|(confirmed, shown)| {
                    confirmed == action && project_actions::prompt_ready(shown, now)
                })
            {
                let info = Arc::clone(info);
                dialog.confirmation = None;
                dialog.busy = Some(action);
                dialog.result = None;
                dialog.log = None;
                dialog.restart = None;
                return run(
                    "self build action",
                    move || {
                        let config = match config {
                            Some(config) => config,
                            None => load_config(&args).map_err(display_error)?,
                        };
                        Ok(Arc::new(info.run(action, &config)))
                    },
                    |result| {
                        Operation::BuildFinished(result.unwrap_or_else(|error| {
                            Arc::new(BuildCompletion {
                                info: Err(error.clone()),
                                result: Err(error),
                            })
                        }))
                    },
                );
            }
        }
        Operation::BuildFinished(completion) if dialog.busy.is_some() => {
            dialog.busy = None;
            dialog.info = Some(completion.info.clone());
            match &completion.result {
                Ok(result) => {
                    dialog.result = Some(Ok(display_error(&result.message)));
                    dialog.log.clone_from(&result.log);
                    dialog.restart = Some(result.restart.clone());
                }
                Err(error) => dialog.result = Some(Err(display_error(error))),
            }
        }
        Operation::Restart if dialog.can_restart(could_write) => {
            if let Some(path) = dialog.restart.clone() {
                dialog.restarting = true;
                return Task::perform(worker::run("restart", move || path.restart()), |result| {
                    match result.and_then(|result| result) {
                        Ok(()) => Message::RestartReady,
                        Err(error) => {
                            Message::Manage(Operation::RestartFailed(display_error(error)))
                        }
                    }
                });
            }
        }
        Operation::RestartFailed(error) if dialog.restarting => {
            dialog.restarting = false;
            dialog.restart = None;
            dialog.loading = true;
            dialog.result = Some(Err(error));
            return run(
                "build status",
                move || {
                    let config = match config {
                        Some(config) => config,
                        None => load_config(&args).map_err(display_error)?,
                    };
                    BuildInfo::load(&config)
                },
                Operation::BuildStatus,
            );
        }
        _ => {}
    }
    Task::none()
}

fn load_journals() -> Task<Message> {
    run(
        "read move journals",
        || management::journal_root().and_then(|path| management::list_journals(&path)),
        Operation::JournalsLoaded,
    )
}

fn run<T: Send + 'static>(
    operation: &'static str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    complete: impl Fn(Result<T, String>) -> Operation + Send + 'static,
) -> Task<Message> {
    run_with_error(operation, move || work().map_err(display_error), complete)
}

fn run_with_error<T: Send + 'static, E: From<String> + Send + 'static>(
    operation: &'static str,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
    complete: impl Fn(Result<T, E>) -> Operation + Send + 'static,
) -> Task<Message> {
    Task::perform(worker::run(operation, work), move |result| {
        Message::Manage(complete(
            result
                .map_err(|error| E::from(display_error(error)))
                .and_then(|result| result),
        ))
    })
}

pub(super) fn scroll_to_top() -> Task<Message> {
    snap_to(OPERATION_SCROLL, RelativeOffset::START)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use forgebraid_core::moves::{self, Journal, Manual, Step};

    use super::*;
    use crate::app::tests::{task_output, test_args};
    use crate::management::{BuildSuccess, PlannedMove, RestartTarget};

    fn move_fixture() -> (tempfile::TempDir, Snapshot, MoveDialog, Arc<PlannedMove>) {
        let temp = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(temp.path())
            .unwrap()
            .join("projects");
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(
            root.join("reference.md"),
            format!("See {}\n", source.display()),
        )
        .unwrap();
        let snapshot = Snapshot {
            catalogue: Catalogue {
                root: root.clone(),
                projects: Vec::new(),
                groups: Vec::new(),
                unreadable: Vec::new(),
                skipped_symlinks: Vec::new(),
            },
            without_agents: HashSet::new(),
            written_root: root.clone(),
            config: Config {
                reference_roots: Some(Vec::new()),
                ..Config::default()
            },
            self_source: None,
        };
        let dialog = MoveDialog {
            from: Some(source),
            name: "destination".into(),
            ..MoveDialog::default()
        };
        let mut request = dialog.request(&root, &root).unwrap();
        request.home = None;
        request.agent_homes = None;
        let mut plan = PlannedMove::load(request, &snapshot.config, &[], Some(&root)).unwrap();
        Arc::get_mut(&mut plan)
            .unwrap()
            .plan
            .manual
            .retain(|item| !management::is_partial_process_check(item));
        (temp, snapshot, dialog, plan)
    }

    #[test]
    fn apply_requires_a_review_of_the_unchanged_selection_and_starts_only_once() {
        let (temp, snapshot, mut dialog, plan) = move_fixture();
        let edit = plan
            .plan
            .steps
            .iter()
            .position(|step| matches!(step, Step::EditFile { .. }))
            .unwrap();
        let now = Instant::now();
        let send = |dialog: &mut MoveDialog, operation, could_write, at| {
            let journal = temp.path().join("journal");
            update_move(dialog, operation, &snapshot, could_write, at, move || {
                Ok(journal)
            })
            .units()
        };

        send(&mut dialog, Operation::Plan, true, now);
        send(&mut dialog, Operation::Planned(Ok(plan)), true, now);
        assert_eq!(send(&mut dialog, Operation::Apply, true, now), 0);
        send(&mut dialog, Operation::ReviewApply, true, now);
        assert_eq!(dialog.draft.as_ref().unwrap().confirmation, Some(now));
        let early = now + Duration::from_millis(499);
        assert_eq!(send(&mut dialog, Operation::Apply, true, early), 0);
        send(&mut dialog, Operation::ToggleFile(edit, false), true, early);
        assert!(dialog.draft.as_ref().unwrap().included[edit]);

        send(&mut dialog, Operation::CancelApply, true, early);
        let ready = now + Duration::from_millis(500);
        assert_eq!(send(&mut dialog, Operation::Apply, true, ready), 0);
        send(&mut dialog, Operation::ToggleFile(edit, false), true, ready);
        assert!(!dialog.draft.as_ref().unwrap().included[edit]);
        send(&mut dialog, Operation::ReviewApply, true, ready);
        let ready = ready + Duration::from_millis(500);
        assert_eq!(send(&mut dialog, Operation::Apply, false, ready), 0);
        assert_eq!(send(&mut dialog, Operation::Apply, true, ready), 1);
        assert!(dialog.applying);
        assert!(dialog.draft.as_ref().unwrap().confirmation.is_none());
        assert_eq!(send(&mut dialog, Operation::Apply, true, ready), 0);
    }

    #[test]
    fn partial_check_in_the_plan_requires_a_fresh_acknowledgement() {
        let (temp, snapshot, mut dialog, mut plan) = move_fixture();
        let data = Arc::get_mut(&mut plan).unwrap();
        let reason = "the active-process check is incomplete (protected processes): make sure no program works inside the folder before applying";
        data.plan.manual.push(Manual {
            file: data.plan.from.clone(),
            line: 0,
            column: 0,
            reason: reason.into(),
            excerpt: String::new(),
        });
        dialog.draft = Some(MoveDraft::new(plan));
        let now = Instant::now();
        let ready = now + Duration::from_millis(500);
        let send = |dialog: &mut MoveDialog, operation, at| {
            let journal = temp.path().join("journal");
            update_move(dialog, operation, &snapshot, true, at, move || Ok(journal)).units()
        };
        send(&mut dialog, Operation::ReviewApply, now);
        let check = dialog
            .draft
            .as_ref()
            .unwrap()
            .process_check
            .as_ref()
            .unwrap();
        assert_eq!(check.reason, reason);
        assert!(!check.accepted);
        assert_eq!(send(&mut dialog, Operation::Apply, ready), 0);
        send(&mut dialog, Operation::AcceptApplyProcessCheck(true), ready);
        assert!(dialog.draft.as_ref().unwrap().can_confirm());
        assert!(
            dialog
                .draft
                .as_ref()
                .unwrap()
                .apply_request()
                .accept_partial_process_check
        );
        send(&mut dialog, Operation::CancelApply, ready);
        send(&mut dialog, Operation::ReviewApply, ready);
        assert!(!dialog.draft.as_ref().unwrap().can_confirm());
        assert!(
            !dialog
                .draft
                .as_ref()
                .unwrap()
                .apply_request()
                .accept_partial_process_check
        );
    }

    #[test]
    fn a_late_partial_check_shows_the_reason_and_applies_after_acknowledgement() {
        let (temp, snapshot, mut dialog, plan) = move_fixture();
        let from = plan.plan.from.clone();
        let to = plan.plan.to.clone();
        dialog.draft = Some(MoveDraft::new(plan));
        let now = Instant::now();
        let ready = now + Duration::from_millis(500);
        let send = |dialog: &mut MoveDialog, operation, at| {
            let journal = temp.path().join("journal");
            update_move(dialog, operation, &snapshot, true, at, move || Ok(journal))
        };
        let _ = send(&mut dialog, Operation::ReviewApply, now);
        assert!(
            !dialog
                .draft
                .as_ref()
                .unwrap()
                .apply_request()
                .accept_partial_process_check
        );
        assert_eq!(send(&mut dialog, Operation::Apply, ready).units(), 1);
        assert!(dialog.applying);
        let reason = "some processes are protected";
        let _ = send(
            &mut dialog,
            Operation::Applied(Err(MoveOperationError::PartialProcessCheck(reason))),
            ready,
        );
        assert!(!dialog.applying);
        let check = dialog
            .draft
            .as_ref()
            .unwrap()
            .process_check
            .as_ref()
            .unwrap();
        assert_eq!(check.reason, reason);
        assert!(!check.accepted);
        let retry = ready + Duration::from_millis(500);
        assert_eq!(send(&mut dialog, Operation::Apply, retry).units(), 0);
        assert!(from.is_dir());
        let _ = send(&mut dialog, Operation::AcceptApplyProcessCheck(true), retry);
        let Message::Manage(result @ Operation::Applied(Ok(_))) =
            task_output(send(&mut dialog, Operation::Apply, retry))
        else {
            panic!("Expected a successful move");
        };
        let _ = send(&mut dialog, result, retry);
        assert_eq!(dialog.result.unwrap().to, to);
        assert!(to.is_dir());
        assert!(!from.exists());
    }

    #[test]
    fn journal_rollback_retries_the_same_move_only_after_acknowledgement() {
        fn rollback(app: &mut App) -> &mut management::Rollback {
            let Some(Screen::Journal(dialog)) = app.management.as_mut() else {
                panic!("Expected journal screen");
            };
            &mut dialog.rollback
        }

        let (temp, snapshot, _, data) = move_fixture();
        let plan = &data.plan;
        let journal = Journal::for_plan(&temp.path().join("journal"), plan);
        fs::create_dir_all(&journal.dir).unwrap();
        moves::write_plan(plan, &journal.dir.join("plan.json")).unwrap();
        fs::write(
            journal.dir.join("log.jsonl"),
            "{\"step\":0,\"status\":\"started\"}\n",
        )
        .unwrap();
        fs::rename(&plan.from, &plan.to).unwrap();
        let target = RollbackTarget::review(journal.dir, &snapshot.config, &[]).unwrap();
        let (mut app, _) = App::new(test_args(temp.path()), None);
        app.snapshot = Some(Arc::new(snapshot));
        app.management = Some(Screen::Journal(JournalDialog::default()));
        rollback(&mut app).confirmation =
            Some((target, Instant::now() - Duration::from_millis(500)));
        assert_eq!(app.update_management(Operation::Rollback).units(), 1);
        assert!(rollback(&mut app).busy);
        let reason = "some processes are protected";
        let _ = app.update_management(Operation::RolledBack(Err(
            MoveOperationError::PartialProcessCheck(reason),
        )));
        let check = rollback(&mut app).process_check.as_ref().unwrap();
        assert_eq!(check.reason, reason);
        assert!(!check.accepted);
        rollback(&mut app).confirmation.as_mut().unwrap().1 -= Duration::from_millis(500);
        assert_eq!(app.update_management(Operation::Rollback).units(), 0);
        assert!(plan.to.is_dir());
        let _ = app.update_management(Operation::AcceptRollbackProcessCheck(true));
        let completed = task_output(app.update_management(Operation::Rollback));
        let _ = app.update(completed);
        let rollback = rollback(&mut app);
        assert!(matches!(&rollback.result, Some(Ok(path)) if path == &plan.from));
        assert!(rollback.confirmation.is_none());
        assert!(rollback.process_check.is_none());
        assert!(plan.from.is_dir());
        assert!(!plan.to.exists());
    }

    #[test]
    fn build_confirmation_and_restart_are_gated_by_dialog_state() {
        let temp = tempfile::tempdir().unwrap();
        let args = test_args(temp.path());
        let mut dialog = BuildDialog {
            loading: true,
            ..BuildDialog::default()
        };
        let now = Instant::now();
        let send = |dialog: &mut BuildDialog, operation, could_write, now| {
            update_builds(dialog, operation, args.clone(), None, could_write, now).units()
        };
        let info = BuildInfo::test_info(temp.path());
        let action = BuildAction::Rebuild;
        assert_eq!(
            send(&mut dialog, Operation::ReviewBuild(action), true, now),
            0
        );
        let _ = send(
            &mut dialog,
            Operation::BuildStatus(Ok(info.clone())),
            true,
            now,
        );
        assert_eq!(send(&mut dialog, Operation::Restart, true, now), 0);
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(action), true, now),
            0
        );
        let _ = send(&mut dialog, Operation::ReviewBuild(action), true, now);
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(action), true, now),
            0
        );
        let ready = now + Duration::from_millis(500);
        assert_eq!(
            send(
                &mut dialog,
                Operation::ConfirmBuild(BuildAction::Rollback),
                true,
                ready
            ),
            0
        );
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(action), false, ready),
            0
        );
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(action), true, ready),
            1
        );
        assert_eq!(dialog.busy, Some(action));
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(action), true, ready),
            0
        );
        assert_eq!(send(&mut dialog, Operation::Restart, true, ready), 0);

        let log = "First line\nSecond line\n";
        let _ = send(
            &mut dialog,
            Operation::BuildFinished(Arc::new(BuildCompletion {
                info: Ok(info),
                result: Ok(BuildSuccess {
                    message: "Installed".into(),
                    restart: RestartTarget::test_target(temp.path()),
                    log: Some(log.into()),
                }),
            })),
            true,
            ready,
        );
        assert_eq!(dialog.log.as_deref(), Some(log));
        let rollback = BuildAction::Rollback;
        let _ = send(&mut dialog, Operation::ReviewBuild(rollback), true, ready);
        assert_eq!(dialog.confirmation, Some((rollback, ready)));
        let later = ready + Duration::from_millis(500);
        assert_eq!(send(&mut dialog, Operation::Restart, true, later), 0);
        let _ = send(&mut dialog, Operation::CancelBuild, true, later);
        assert_eq!(
            send(&mut dialog, Operation::ConfirmBuild(rollback), true, later),
            0
        );
        assert_eq!(send(&mut dialog, Operation::Restart, false, later), 0);
        assert_eq!(send(&mut dialog, Operation::Restart, true, later), 1);
        assert!(dialog.restarting);
        assert_eq!(send(&mut dialog, Operation::Restart, true, later), 0);
        assert_eq!(
            send(&mut dialog, Operation::ReviewBuild(rollback), true, later),
            0
        );
        let _ = send(
            &mut dialog,
            Operation::RestartFailed("could not start".into()),
            true,
            later,
        );
        assert!(!dialog.restarting);
        assert!(dialog.loading);
        assert!(dialog.restart.is_none());
        assert_eq!(dialog.log.as_deref(), Some(log));
    }

    #[test]
    fn move_wizard_tracks_stages_explicit_generation_and_bulk_edit_toggles() {
        use crate::management::MoveStage;

        let (temp, snapshot, mut dialog, plan) = move_fixture();
        let now = Instant::now();
        let send = |dialog: &mut MoveDialog, operation, at| {
            let journal = temp.path().join("journal");
            update_move(dialog, operation, &snapshot, true, at, move || Ok(journal))
        };

        assert_eq!(dialog.stage(), MoveStage::Destination);
        assert_eq!(
            send(&mut dialog, Operation::MoveStep(MoveStep::Impact), now).units(),
            0
        );
        assert_eq!(dialog.stage(), MoveStage::Destination);

        // Editing destination keeps generation explicit (no background task started).
        assert_eq!(
            send(
                &mut dialog,
                Operation::Text(TextField::Name, "renamed-dest".into()),
                now
            )
            .units(),
            0
        );
        assert!(dialog.draft.is_none());
        assert!(!dialog.planning);

        let _ = send(&mut dialog, Operation::Planned(Ok(plan)), now);
        assert_eq!(dialog.stage(), MoveStage::Impact);

        let _ = send(&mut dialog, Operation::MoveStep(MoveStep::Edits), now);
        assert_eq!(dialog.stage(), MoveStage::Edits);
        let _ = send(&mut dialog, Operation::ToggleAllFiles(false), now);
        assert_eq!(
            dialog
                .draft
                .as_ref()
                .unwrap()
                .impact_summary()
                .included_file_edits,
            0
        );
        assert!(dialog.draft.as_ref().unwrap().applicable());
        let _ = send(&mut dialog, Operation::ToggleAllFiles(true), now);
        assert_eq!(
            dialog
                .draft
                .as_ref()
                .unwrap()
                .impact_summary()
                .included_file_edits,
            1
        );

        let _ = send(&mut dialog, Operation::ReviewApply, now);
        assert_eq!(dialog.stage(), MoveStage::ReviewApply);
        // Step navigation and bulk toggles are locked while confirming.
        let _ = send(&mut dialog, Operation::MoveStep(MoveStep::Destination), now);
        let _ = send(&mut dialog, Operation::ToggleAllFiles(false), now);
        assert_eq!(dialog.stage(), MoveStage::ReviewApply);
        assert_eq!(
            dialog
                .draft
                .as_ref()
                .unwrap()
                .impact_summary()
                .included_file_edits,
            1
        );

        let _ = send(&mut dialog, Operation::CancelApply, now);
        assert_eq!(dialog.stage(), MoveStage::Edits);

        let _ = send(&mut dialog, Operation::MoveStep(MoveStep::Destination), now);
        assert_eq!(dialog.stage(), MoveStage::Destination);
        assert!(dialog.draft.is_some());
        let _ = send(
            &mut dialog,
            Operation::Text(TextField::Group, "archive".into()),
            now,
        );
        assert!(dialog.draft.is_none());
        assert_eq!(dialog.stage(), MoveStage::Destination);
    }

    #[test]
    fn archive_action_prefills_archive_group_and_uses_explicit_move_flow() {
        use crate::app::tests::{marked_project, test_scan};
        use crate::management::MoveStage;

        let dir = tempfile::tempdir().unwrap();
        let alpha = marked_project(dir.path(), "tools/alpha");
        let already = marked_project(dir.path(), "archive/old");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);

        let _ = app.update(Message::Select(alpha.clone()));
        // Non-selected project path is ignored.
        let _ = app.update(Message::Manage(Operation::Archive(already.clone())));
        assert!(app.management.is_none());

        let _ = app.update(Message::Manage(Operation::Archive(alpha.clone())));
        let Some(Screen::Move(dialog)) = &app.management else {
            panic!("expected move dialog for archive");
        };
        assert!(dialog.archive);
        assert!(!dialog.rename);
        assert!(!dialog.adopt);
        assert_eq!(dialog.mode, DestinationMode::GroupAndName);
        assert_eq!(dialog.group, "archive");
        assert_eq!(dialog.name, "alpha");
        assert!(dialog.archive_notice.is_none());
        assert!(dialog.draft.is_none());
        assert!(!dialog.planning);
        assert_eq!(dialog.stage(), MoveStage::Destination);
        let root = &app.snapshot.as_ref().unwrap().catalogue.root;
        let request = dialog.request(root, root).unwrap();
        assert_eq!(request.from, alpha);
        assert_eq!(request.to, root.join("archive/alpha"));

        let _ = app.update(Message::Manage(Operation::Back));
        let _ = app.update(Message::Select(already.clone()));
        let _ = app.update(Message::Manage(Operation::Archive(already)));
        let Some(Screen::Move(dialog)) = &app.management else {
            panic!("expected move dialog for already archived project");
        };
        assert_eq!(dialog.group, "archive");
        assert_eq!(dialog.name, "old");
        assert!(
            dialog
                .archive_notice
                .as_deref()
                .is_some_and(|note| note.contains("already in the archive group"))
        );
    }

    #[test]
    fn new_project_templates_respect_clone_and_init_in_operations() {
        use crate::app::tests::{marked_project, test_scan};
        use crate::management::CreateMode;

        let dir = tempfile::tempdir().unwrap();
        marked_project(dir.path(), "existing");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);

        let _ = app.update(Message::Manage(Operation::New));
        let _ = app.update(Message::Manage(Operation::Template(Template::Rust)));
        let Some(Screen::New(dialog)) = &app.management else {
            panic!("expected new project dialog");
        };
        assert_eq!(dialog.template, Template::Rust);

        // Switching to Clone clears the template and ignores template selections.
        let _ = app.update(Message::Manage(Operation::CreateMode(CreateMode::Clone)));
        let _ = app.update(Message::Manage(Operation::Template(Template::Python)));
        let Some(Screen::New(dialog)) = &app.management else {
            panic!("expected new project dialog");
        };
        assert_eq!(dialog.template, Template::None);

        // Switching back to Init creates the selected template with Git initialized.
        let _ = app.update(Message::Manage(Operation::CreateMode(CreateMode::Init)));
        let _ = app.update(Message::Manage(Operation::Template(Template::Python)));
        let _ = app.update(Message::Manage(Operation::Text(
            TextField::Name,
            "starter".into(),
        )));
        let created = task_output(app.update(Message::Manage(Operation::Create)));
        let _ = app.update(created);
        assert!(app.management.is_none());
        let root = &app.snapshot.as_ref().unwrap().catalogue.root;
        let starter = root.join("starter");
        assert!(starter.join(".git").is_dir());
        assert!(starter.join("pyproject.toml").is_file());
        assert!(starter.join("src/starter/__init__.py").is_file());
        assert!(starter.join("src/starter/__main__.py").is_file());
    }
}
