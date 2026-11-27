use super::*;

use forgebraid_core::moves::{self, Journal};
use forgebraid_core::remote::Ownership;

use crate::management::{
    BuildAction, BuildCompletion, BuildDialog, BuildInfo, DestinationMode, JournalDialog,
    Message as Operation, MoveDialog, MoveDraft, NewDialog, Screen, TextField,
};

pub const OPERATION_SCROLL: &str = "operation";

impl App {
    pub fn management_operation(&self) -> Option<&'static str> {
        match self.management.as_ref()? {
            Screen::Move(dialog) if dialog.applying => Some("Applying and verifying a move"),
            Screen::Move(dialog) if dialog.rollback.busy => Some("Rolling back a move"),
            Screen::Journal(dialog) if dialog.rollback.busy => Some("Rolling back a move"),
            Screen::New(dialog) if dialog.busy => Some("Creating a project"),
            Screen::Builds(dialog) if dialog.restarting => Some("Restarting ForgeBraid"),
            Screen::Builds(dialog) => match dialog.busy {
                Some(BuildAction::Rebuild) => Some("Rebuilding ForgeBraid"),
                Some(BuildAction::Rollback) => Some("Rolling back the ForgeBraid build"),
                None => None,
            },
            _ => None,
        }
    }

    pub fn can_leave_management(&self) -> bool {
        self.management_operation().is_none()
            && !match &self.management {
                Some(Screen::Move(dialog)) => dialog.planning,
                Some(Screen::Journal(dialog)) => dialog.loading,
                Some(Screen::Builds(dialog)) => dialog.loading,
                _ => false,
            }
    }

    fn open_management(&mut self, screen: Screen) -> Task<Message> {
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
                Operation::Move(path) => self.open_move(path),
                Operation::Adopt if self.snapshot.is_some() => {
                    self.open_management(Screen::Move(MoveDialog {
                        adopt: true,
                        mode: DestinationMode::Path,
                        ..MoveDialog::default()
                    }))
                }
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
                | Operation::CancelRollback
                | Operation::Rollback
                | Operation::RolledBack(_)
        ) {
            return self.update_rollback(message);
        }
        let could_write = !self.has_project_operations();
        match self.management.as_mut() {
            Some(Screen::Move(dialog)) => {
                if let Some(snapshot) = self.snapshot.as_ref() {
                    let path = match &message {
                        Operation::Applied(Ok(result)) => Some(result.to.clone()),
                        _ => None,
                    };
                    let apply_completed = matches!(message, Operation::Applied(_));
                    let task = update_move(dialog, message, snapshot, could_write);
                    if let Some(path) = path {
                        return Task::batch([task, self.rescan_and_select(path)]);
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
                        match dialog.request(&snapshot.root) {
                            Ok(mut request) => {
                                request.claude_home = forgebraid_core::hub::AgentHomes::from_env()
                                    .filter(|homes| !homes.claude_memory_override)
                                    .map(|homes| homes.claude);
                                dialog.busy = true;
                                dialog.error = None;
                                return run(
                                    "create project",
                                    move || management::create_project(request),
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
                Operation::Journal
                    if !dialog.loading
                        && !dialog.rollback.busy
                        && dialog.rollback.confirmation.is_none() =>
                {
                    dialog.loading = true;
                    return load_journals();
                }
                _ => {}
            },
            Some(Screen::Builds(dialog)) => {
                return update_builds(dialog, message, self.args.clone(), config, could_write);
            }
            None => {}
        }
        Task::none()
    }

    fn open_move(&mut self, path: PathBuf) -> Task<Message> {
        let Some(project) = self.selected().filter(|project| project.path == path) else {
            return Task::none();
        };
        let group = project
            .relative
            .parent()
            .map_or_else(String::new, |group| group.to_string_lossy().into_owned());
        self.open_management(Screen::Move(MoveDialog {
            from: Some(path),
            group,
            name: catalogue::name(project).into_owned(),
            ..MoveDialog::default()
        }))
    }

    fn update_rollback(&mut self, message: Operation) -> Task<Message> {
        let could_write = !self.has_project_operations();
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
                        .find(|entry| entry.can_rollback && entry.journal.dir == *path)
                        .map(|entry| entry.journal.dir.as_path()),
                    _ => None,
                };
                (&mut dialog.rollback, target)
            }
            _ => return Task::none(),
        };
        match message {
            Operation::ReviewRollback(path) if !rollback.busy && target == Some(path.as_path()) => {
                rollback.confirmation = Some((path, Instant::now()));
                rollback.result = None;
                return scroll_to_top();
            }
            Operation::CancelRollback if !rollback.busy => rollback.confirmation = None,
            Operation::Rollback if !rollback.busy && could_write => {
                if rollback
                    .confirmation
                    .as_ref()
                    .is_some_and(|(_, shown)| project_actions::prompt_ready(*shown, Instant::now()))
                    && let Some((dir, _)) = rollback.confirmation.take()
                {
                    rollback.busy = true;
                    return run(
                        "rollback move",
                        move || {
                            let journal = Journal { dir };
                            let plan = journal.plan().map_err(display_error)?;
                            if !management::journal_is_fully_applied(&journal, &plan) {
                                return Err("Rollback requires a journal with every step still recorded as applied.".into());
                            }
                            moves::rollback(&journal).map_err(display_error)?;
                            Ok(if plan.adopt { plan.to } else { plan.from })
                        },
                        Operation::RolledBack,
                    );
                }
            }
            Operation::RolledBack(result) => {
                rollback.busy = false;
                let path = result.as_ref().ok().cloned();
                rollback.result = Some(result);
                let journals = if let Some(Screen::Journal(dialog)) = self.management.as_mut() {
                    dialog.loading = true;
                    load_journals()
                } else {
                    Task::none()
                };
                let scan = if let Some(path) = path {
                    self.rescan_and_select(path)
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

fn update_move(
    dialog: &mut MoveDialog,
    message: Operation,
    snapshot: &Snapshot,
    could_write: bool,
) -> Task<Message> {
    let editing = !dialog.planning
        && !dialog.applying
        && !dialog.rollback.busy
        && dialog.rollback.confirmation.is_none()
        && dialog.result.is_none()
        && !dialog
            .draft
            .as_ref()
            .is_some_and(|draft| draft.confirmation.is_some());
    match message {
        Operation::Text(field, value) if editing => dialog.set_text(field, value),
        Operation::DestinationMode(mode) if editing => {
            dialog.mode = mode;
            dialog.invalidate();
        }
        Operation::Plan if editing => {
            match dialog.request(&snapshot.root, &snapshot.written_root, &snapshot.config) {
                Ok(request) => {
                    dialog.invalidate();
                    dialog.planning = true;
                    let config = snapshot.config.clone();
                    let group_root = (dialog.mode == DestinationMode::GroupAndName)
                        .then(|| snapshot.root.clone());
                    let known_work = snapshot
                        .projects
                        .iter()
                        .filter(|project| project.ownership == Some(Ownership::Work))
                        .map(|project| project.path.clone())
                        .collect::<Vec<_>>();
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
                Ok(plan) => dialog.draft = Some(MoveDraft::new(plan)),
                Err(error) => dialog.error = Some(error),
            }
        }
        Operation::ToggleFile(index, enabled) if editing => {
            if let Some(draft) = dialog.draft.as_mut() {
                draft.toggle(index, enabled);
            }
        }
        Operation::ReviewApply if editing && could_write => {
            if let Some(draft) = dialog.draft.as_mut().filter(|draft| draft.applicable()) {
                draft.confirmation = Some(Instant::now());
                return scroll_to_top();
            }
        }
        Operation::CancelApply if !dialog.applying => {
            if let Some(draft) = dialog.draft.as_mut() {
                draft.confirmation = None;
            }
        }
        Operation::Apply if !dialog.applying && could_write => {
            if let Some(draft) = dialog.draft.as_mut().filter(|draft| {
                draft
                    .confirmation
                    .is_some_and(|shown| project_actions::prompt_ready(shown, Instant::now()))
                    && draft.applicable()
            }) {
                match management::journal_root() {
                    Ok(root) => {
                        dialog.applying = true;
                        dialog.error = None;
                        draft.confirmation = None;
                        let plan = draft.selected_plan();
                        let data = Arc::clone(&draft.data);
                        let config = snapshot.config.clone();
                        return run(
                            "apply move",
                            move || {
                                management::apply(&plan, &data.request, &root, &config, data.work)
                            },
                            Operation::Applied,
                        );
                    }
                    Err(error) => dialog.error = Some(error),
                }
            }
        }
        Operation::Applied(result) => {
            dialog.applying = false;
            match result {
                Ok(result) => dialog.result = Some(result),
                Err(error) => dialog.error = Some(error),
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
) -> Task<Message> {
    match message {
        Operation::BuildStatus(result) => {
            dialog.loading = false;
            dialog.info = Some(result);
        }
        Operation::Rebuild | Operation::RollbackBuild
            if could_write && !dialog.loading && dialog.busy.is_none() && !dialog.restarting =>
        {
            let rebuild = matches!(message, Operation::Rebuild);
            if let Some(Ok(info)) = &dialog.info
                && (rebuild && info.can_rebuild() || !rebuild && info.status.previous.is_some())
            {
                let info = Arc::clone(info);
                let action = if rebuild {
                    BuildAction::Rebuild
                } else {
                    BuildAction::Rollback
                };
                dialog.busy = Some(action);
                dialog.result = None;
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
        Operation::BuildFinished(completion) => {
            dialog.busy = None;
            dialog.info = Some(completion.info.clone());
            match &completion.result {
                Ok((message, path)) => {
                    dialog.result = Some(Ok(display_error(message)));
                    dialog.restart = Some(path.clone());
                }
                Err(error) => dialog.result = Some(Err(display_error(error))),
            }
        }
        Operation::Restart if could_write && !dialog.restarting && dialog.busy.is_none() => {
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
        Operation::RestartFailed(error) => {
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
    Task::perform(worker::run(operation, work), move |result| {
        Message::Manage(complete(
            result.and_then(|result| result).map_err(display_error),
        ))
    })
}

fn scroll_to_top() -> Task<Message> {
    snap_to(OPERATION_SCROLL, RelativeOffset::START)
}
