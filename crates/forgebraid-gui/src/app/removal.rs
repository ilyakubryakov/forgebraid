use super::*;

use forgebraid_core::remove::{self, RemoveError, RemoveRequest};
use forgebraid_core::{canonicalize, file_identity, git};

use crate::management::Screen;
use crate::removal::{Dialog, Message as Remove, Outcome, Review};

impl App {
    pub(super) fn open_removal(&mut self, path: PathBuf) -> Task<Message> {
        if self.scanning
            || self.has_project_operations()
            || self
                .visible_card_project()
                .is_none_or(|project| project.path != path)
        {
            return Task::none();
        }
        Task::batch([
            self.open_management(Screen::Remove(Dialog::new(path))),
            self.update_removal(Remove::Plan),
        ])
    }

    pub(super) fn update_removal(&mut self, message: Remove) -> Task<Message> {
        let could_write = !self.has_project_operations() && !self.scanning;
        let (Some(Screen::Remove(dialog)), Some(snapshot)) =
            (&mut self.management, self.snapshot.clone())
        else {
            return Task::none();
        };
        match message {
            Remove::Plan if dialog.idle() => {
                dialog.planning = true;
                dialog.error = None;
                dialog.changed = false;
                dialog.review = None;
                dialog.reset_confirmation();
                let request = request(dialog, &snapshot);
                return Task::perform(
                    worker::run("plan removal", move || {
                        Arc::new(review(&request, &snapshot))
                    }),
                    |result| removal_message(Remove::Planned(result)),
                );
            }
            Remove::Planned(result) if dialog.planning => {
                dialog.planning = false;
                match result {
                    Ok(review) => dialog.show(review, false, Instant::now()),
                    Err(error) => dialog.error = Some(error),
                }
            }
            Remove::AcceptProcessCheck(accepted) if dialog.idle() => {
                if let Some(check) = &mut dialog.process_check {
                    check.accepted = accepted;
                }
            }
            Remove::ConfirmWork(confirmed) if dialog.idle() => {
                dialog.confirmed_work = confirmed
                    && dialog
                        .review
                        .as_ref()
                        .is_some_and(|review| review.plan.work);
            }
            Remove::Trash if could_write && dialog.ready(Instant::now()) => {
                let Some(previous) = dialog.review.clone() else {
                    return Task::none();
                };
                let request = request(dialog, &snapshot);
                dialog.removing = true;
                dialog.error = None;
                dialog.reset_confirmation();
                return Task::perform(
                    worker::run("move project to the system trash", move || {
                        trash(&request, &snapshot, &previous)
                    }),
                    |result| removal_message(Remove::Finished(result.and_then(|result| result))),
                );
            }
            Remove::Finished(result) if dialog.removing => {
                dialog.removing = false;
                match result {
                    Ok(Outcome::Removed) => {
                        let path = dialog.path.clone();
                        return self.finish_removal(&path);
                    }
                    Ok(Outcome::ReviewAgain(review)) => dialog.show(review, true, Instant::now()),
                    Err(error) => {
                        dialog.review = None;
                        dialog.error = Some(error);
                    }
                }
                return operations::scroll_to_top();
            }
            _ => {}
        }
        Task::none()
    }
    fn finish_removal(&mut self, path: &Path) -> Task<Message> {
        self.management = None;
        self.selection_changed();
        self.selection_cleared = true;
        self.preferred_path = None;
        self.pinned_path = None;
        self.focus_after_scan = None;
        self.tree_state.cursor = None;
        self.tree_state.keyboard = false;
        if let Some(snapshot) = &mut self.snapshot {
            let snapshot = Arc::make_mut(snapshot);
            snapshot
                .catalogue
                .projects
                .retain(|project| !project.path.starts_with(path));
            snapshot
                .without_agents
                .retain(|project| !project.starts_with(path));
        }
        self.prune_recent();
        self.rebuild_catalogue();
        self.rescan_catalogue()
    }
}

fn removal_message(message: Remove) -> Message {
    Message::Manage(management::Message::Removal(message))
}

fn request(dialog: &Dialog, snapshot: &Snapshot) -> RemoveRequest {
    RemoveRequest {
        path: dialog.path.clone(),
        projects_root: Some(snapshot.catalogue.root.clone()),
        accept_partial_process_check: dialog
            .process_check
            .as_ref()
            .is_some_and(|check| check.accepted),
        confirmed: None,
    }
}

fn review(request: &RemoveRequest, snapshot: &Snapshot) -> Review {
    let identity = file_identity(&request.path);
    let canonical_path = canonicalize(&request.path);
    let references = if canonical_path
        .as_ref()
        .is_ok_and(|path| path == &request.path)
    {
        project_actions::find_references(
            request.path.clone(),
            snapshot.catalogue.root.clone(),
            snapshot.written_root.clone(),
            &snapshot.config,
        )
    } else {
        Report::default()
    };
    let config = &snapshot.config;
    let mut warnings = Vec::new();
    let mut work = request
        .path
        .ancestors()
        .skip(1)
        .take_while(|path| path.starts_with(&snapshot.catalogue.root))
        .any(|path| {
            git::checkout_kind(path).is_some()
                && init_agents::checkout_has_work_remotes(path, config)
        });
    if work {
        warnings.push("This folder is inside a work checkout.".into());
    }
    if canonical_path
        .as_ref()
        .is_ok_and(|path| path == &request.path)
    {
        let options = ScanOptions {
            inspect_git: false,
            ..ScanOptions::default()
        };
        match scan(&request.path, config, &options) {
            Ok(catalogue) if catalogue.root == request.path => {
                for project in catalogue.projects.iter().filter(|project| {
                    project
                        .markers
                        .contains(&forgebraid_core::discovery::Marker::Git)
                }) {
                    let nested = remove::plan(
                        &RemoveRequest {
                            path: project.path.clone(),
                            ..request.clone()
                        },
                        config,
                    );
                    work |= nested.work;
                    warnings.extend(
                        nested
                            .warnings
                            .iter()
                            .map(|warning| format!("{}: {warning}", project.relative.display())),
                    );
                }
                if !catalogue.unreadable.is_empty() {
                    warnings.push(format!(
                        "Could not check {} folder(s) for nested Git checkouts.",
                        catalogue.unreadable.len()
                    ));
                }
            }
            Ok(_) => {}
            Err(error) => {
                warnings.push(format!("Could not check for nested Git checkouts: {error}"))
            }
        }
    }
    let mut plan = remove::plan(request, config);
    if plan.path != request.path {
        plan.blockers
            .push("The project path changed. Refresh the catalogue before trying again.".into());
    } else if identity.is_none() || identity != file_identity(&request.path) {
        plan.blockers.push(
            "Could not verify the project folder. Refresh the catalogue before trying again."
                .into(),
        );
    }
    plan.work |= work;
    plan.warnings.extend(warnings);
    Review {
        plan,
        references,
        identity,
    }
}

fn trash(
    request: &RemoveRequest,
    snapshot: &Snapshot,
    previous: &Review,
) -> Result<Outcome, String> {
    let current = review(request, snapshot);
    if !previous.matches(&current) {
        return Ok(Outcome::ReviewAgain(Arc::new(current)));
    }
    let confirmed = RemoveRequest {
        confirmed: Some(previous.plan.clone()),
        ..request.clone()
    };
    match remove::remove(&confirmed, &snapshot.config) {
        Ok(_) => Ok(Outcome::Removed),
        Err(RemoveError::Changed(_)) => Ok(Outcome::ReviewAgain(Arc::new(current))),
        Err(RemoveError::Blocked { blockers, .. }) => {
            let mut current = current;
            current.plan.blockers = blockers;
            Ok(Outcome::ReviewAgain(Arc::new(current)))
        }
        Err(RemoveError::PartialProcessCheck(reason)) => {
            let mut current = current;
            current.plan.partial_process_check = Some(reason);
            Ok(Outcome::ReviewAgain(Arc::new(current)))
        }
        Err(error) => Err(display_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::app::tests::{marked_project, task_output, test_args, test_scan};
    use forgebraid_core::remove::RemovePlan;

    fn dialog(app: &mut App) -> &mut Dialog {
        match &mut app.management {
            Some(Screen::Remove(dialog)) => dialog,
            _ => panic!("expected removal dialog"),
        }
    }

    fn reviewed(removed: &Path, blockers: Vec<String>) -> Arc<Review> {
        Arc::new(Review {
            plan: RemovePlan {
                path: removed.to_owned(),
                blockers,
                work: true,
                partial_process_check: Some("test process visibility"),
                ..RemovePlan::default()
            },
            references: Report::default(),
            identity: file_identity(removed),
        })
    }

    #[test]
    fn removal_requires_fresh_confirmations_and_leaves_selection_clear_after_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "alpha");
        marked_project(dir.path(), "beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(Message::Manage(management::Message::Remove(
            project.clone(),
        )));

        let earlier = Instant::now() - Duration::from_secs(1);
        let _ = app.update(removal_message(Remove::Planned(Ok(reviewed(
            &project,
            vec!["Editor is still running".into()],
        )))));
        let _ = app.update(removal_message(Remove::ConfirmWork(true)));
        let _ = app.update(removal_message(Remove::AcceptProcessCheck(true)));
        assert_eq!(app.update(removal_message(Remove::Trash)).units(), 0);

        dialog(&mut app).show(reviewed(&project, Vec::new()), true, earlier);
        assert!(!dialog(&mut app).confirmed_work);
        assert!(!dialog(&mut app).process_check.as_ref().unwrap().accepted);
        assert_eq!(app.update(removal_message(Remove::Trash)).units(), 0);
        let _ = app.update(removal_message(Remove::ConfirmWork(true)));
        assert_eq!(app.update(removal_message(Remove::Trash)).units(), 0);
        let _ = app.update(removal_message(Remove::AcceptProcessCheck(true)));
        assert_eq!(app.update(removal_message(Remove::Trash)).units(), 1);
        assert_eq!(app.update(removal_message(Remove::Trash)).units(), 0);
        assert!(app.blocks_close());
        assert!(!app.can_leave_management());

        fs::remove_dir_all(&project).unwrap();
        let _ = app.update(removal_message(Remove::Finished(Ok(Outcome::Removed))));
        assert!(app.management.is_none());
        assert!(app.selected().is_none());
        assert_eq!(app.projects().len(), 1);
        test_scan(&mut app);
        assert!(app.selected().is_none());
        assert_eq!(app.projects().len(), 1);
        let path = app.projects()[0].path.clone();
        let _ = app.update(Message::Select(path.clone()));
        assert_eq!(app.selected().unwrap().path, path);
    }

    #[test]
    fn removal_plan_detects_a_work_checkout_created_below_the_project_after_scan() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "alpha");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        Arc::make_mut(app.snapshot.as_mut().unwrap())
            .config
            .reference_roots = Some(vec![dir.path().to_owned()]);
        let nested = marked_project(dir.path(), "alpha/nested");
        for args in [
            &["init", "-q"][..],
            &[
                "remote",
                "add",
                "work",
                "https://work.example/team/nested.git",
            ][..],
        ] {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&nested)
                .output()
                .unwrap();
            assert!(output.status.success());
        }

        let planned =
            task_output(app.update(Message::Manage(management::Message::Remove(project))));
        let _ = app.update(planned);
        let review = dialog(&mut app).review.as_ref().unwrap();
        assert!(review.plan.work);
        assert!(
            review.plan.warnings.iter().any(|warning| {
                warning.starts_with("nested:") && warning.contains("work project")
            })
        );
        assert!(!dialog(&mut app).can_remove());
    }

    #[test]
    fn changed_incoming_references_force_an_updated_removal_plan() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "alpha");
        let other = marked_project(dir.path(), "beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(Message::Manage(management::Message::Remove(
            project.clone(),
        )));
        Arc::make_mut(app.snapshot.as_mut().unwrap())
            .config
            .reference_roots = Some(vec![dir.path().to_owned()]);
        let snapshot = app.snapshot.clone().unwrap();
        let request = request(dialog(&mut app), &snapshot);
        let previous = Arc::new(review(&request, &snapshot));
        fs::write(other.join("README.md"), project.display().to_string()).unwrap();
        let earlier = Instant::now() - Duration::from_secs(1);
        dialog(&mut app).planning = false;
        dialog(&mut app).show(previous.clone(), false, earlier);

        if previous.plan.blockers.is_empty() {
            let _ = app.update(removal_message(Remove::AcceptProcessCheck(true)));
            let changed = task_output(app.update(removal_message(Remove::Trash)));
            let _ = app.update(changed);
            let current = dialog(&mut app);
            assert!(current.changed);
            assert!(
                current
                    .review
                    .as_ref()
                    .unwrap()
                    .references
                    .references
                    .iter()
                    .any(|reference| reference.file == other.join("README.md"))
            );
        } else {
            let current = review(&request, &snapshot);
            assert!(
                current
                    .references
                    .references
                    .iter()
                    .any(|reference| reference.file == other.join("README.md"))
            );
            assert!(!previous.matches(&current));
        }
        assert!(project.is_dir());
    }
}
