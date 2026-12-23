use super::*;
use crate::app::fleet::{Event as FleetEvent, Field};
use crate::app::tests::{marked_project, task_output, test_args, test_scan};
use crate::catalogue::Collection;
use forgebraid_core::fleetwright::{self as fw, Action, Fleet};
use forgebraid_core::hub::{Live, Session};

fn catalogue(root: &Path) -> (App, PathBuf, PathBuf) {
    let a = marked_project(root, "alpha");
    let b = marked_project(root, "beta");
    let (mut app, _) = App::new(test_args(root), None);
    test_scan(&mut app);
    (app, a, b)
}

fn session(path: &Path) -> Session {
    Session {
        agent: Agent::Codex,
        id: "session-a".into(),
        title: Some("Review a patch".into()),
        first_prompt: None,
        started: None,
        updated: None,
        cwd: Some(path.to_owned()),
        attribution: Attribution::Exact,
        interactive: true,
        branch: None,
        file: None,
        parent: None,
        subagents: vec![],
        live: None,
        live_unverified: false,
    }
}

fn report(app: &mut App, path: &Path, summary: Summary) {
    let reports = Arc::new(HashMap::from([(path.to_owned(), summary)]));
    let _ = app.update_workspace(Event::Summaries(app.config_revision, Ok(reports)));
}

#[test]
fn active_projects_refresh_only_from_the_current_config() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _, b) = catalogue(dir.path());
    let _ = app.navigate(navigation::Message::Collection(Collection::Active));
    assert_eq!(app.visible_count(), 0);
    report(
        &mut app,
        &b,
        Summary {
            live: 2,
            ..Summary::default()
        },
    );
    assert_eq!(app.selected().unwrap().path, b);
    app.config_revision += 1;
    let _ = app.update_workspace(Event::Summaries(
        app.config_revision - 1,
        Ok(Arc::default()),
    ));
    assert_eq!(app.summary(&b).unwrap().live, 2);
    report(&mut app, &b, Summary::default());
    assert_eq!(app.visible_count(), 0);
    assert!(app.selected().is_none());
}

#[test]
fn shared_and_unverified_sessions_require_a_manual_choice() {
    let dir = tempfile::tempdir().unwrap();
    let mut last = session(dir.path());
    for attribution in [Attribution::SlugOnly, Attribution::Shared] {
        last.attribution = attribution;
        assert!(needs_session_picker(&Summary {
            last: Some(last.clone()),
            ..Default::default()
        }));
    }
    let mut last = session(dir.path());
    last.live_unverified = true;
    assert!(needs_session_picker(&Summary {
        last: Some(last),
        ..Default::default()
    }));
}

#[test]
fn stale_session_clicks_cannot_resume_a_replacement_or_different_project() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, a, b) = catalogue(dir.path());
    let mut last = session(&a);
    last.live = Some(Live {
        pid: 123,
        start_time: Some(111),
        attached: Some(false),
        tmux: Some("alpha".into()),
        status: None,
    });
    let old = navigation::SessionTarget::from(&last);
    last.live.as_mut().unwrap().start_time = Some(222);
    let current = navigation::SessionTarget::from(&last);
    report(
        &mut app,
        &a,
        Summary {
            last: Some(last),
            live: 1,
            uncertain: false,
        },
    );
    assert_eq!(
        app.update_workspace(Event::Resume(a.clone(), old)).units(),
        0
    );
    let _ = app.update(Message::Select(b));
    assert_eq!(
        app.update_workspace(Event::Resume(a.clone(), current))
            .units(),
        0
    );
    assert!(!app.activity(&a).opening);
    assert!(app.activity(&a).pending_open.is_none());
}

#[test]
fn uncertain_resume_needs_confirmation_and_a_second_live_agent_requires_selection() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, a, _) = catalogue(dir.path());
    let last = session(&a);
    report(
        &mut app,
        &a,
        Summary {
            last: Some(last.clone()),
            live: 0,
            uncertain: true,
        },
    );
    let _ = app.resume_recent(a.clone());
    let pending = app.activity(&a).pending_open.as_ref().unwrap();
    assert!(pending.unknown_live_status);
    assert!(matches!(&pending.request, OpenRequest::Recent {id, ..} if id == &last.id));
    let _ = app.update_workspace(Event::Tick);
    assert!(!app.scanning);
    let _ = app.update(Message::Project(a.clone(), ProjectMessage::CancelOpen));
    report(
        &mut app,
        &a,
        Summary {
            last: Some(last),
            live: 2,
            uncertain: false,
        },
    );
    let _ = app.resume_recent(a.clone());
    assert_eq!(app.tab, ProjectTab::Agents);
    assert!(!app.activity(&a).opening);
    assert!(app.activity(&a).pending_open.is_none());
}

#[test]
fn automatic_rescan_waits_for_palette_and_git_work() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _, _) = catalogue(dir.path());
    let _ = app.update(navigation::open());
    let _ = app.update_workspace(Event::Tick);
    assert!(!app.scanning);
    let _ = app.navigate(navigation::Message::Dismiss);
    let _ = app.update(Message::Tab(ProjectTab::Git));
    let _ = app.update_workspace(Event::Tick);
    assert!(!app.scanning);
    let _ = app.update(Message::Tab(ProjectTab::Overview));
    let _ = app.update_workspace(Event::Tick);
    assert!(app.scanning);
}

fn roots(root: &Path) -> (App, PathBuf, PathBuf) {
    let first = root.join("first");
    let next = root.join("second");
    marked_project(&first, "alpha");
    marked_project(&next, "beta");
    let path = root.join("config.toml");
    Config {
        projects_root: Some(first),
        additional_roots: vec![next.clone()],
        ..Config::default()
    }
    .save(&path)
    .unwrap();
    let mut args = test_args(root);
    args.root = None;
    let (mut app, _) = App::new(args, None);
    test_scan(&mut app);
    (app, next, path)
}

#[test]
fn switching_saved_roots_blocks_other_writes_then_clears_previous_search() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, next, path) = roots(dir.path());
    let _ = app.update(Message::Search("alpha".into()));
    assert_eq!(
        app.update_workspace(Event::Root(dir.path().into())).units(),
        0
    );
    let task = app.update_workspace(Event::Root(next.clone()));
    assert!(app.blocks_close());
    assert_eq!(
        app.update(Message::Settings(SettingsMessage::Open)).units(),
        0
    );
    assert!(app.settings.is_none());
    let _ = app.update(task_output(task));
    assert!(!app.workspace.switching);
    assert!(!app.filters.is_active());
    assert_eq!(Config::load(&path).unwrap().projects_root, Some(next));
    test_scan(&mut app);
    assert_eq!(app.selected().unwrap().relative, Path::new("beta"));
}

#[test]
fn external_config_edits_abort_a_root_switch_without_losing_selection() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, next, path) = roots(dir.path());
    let mut external = Config::load(&path).unwrap();
    external.tmux_socket = Some("custom".into());
    external.save(&path).unwrap();
    let task = app.update_workspace(Event::Root(next));
    let _ = app.update(task_output(task));
    assert!(app.workspace.error.is_some());
    assert!(!app.workspace.switching);
    assert_eq!(Config::load(&path).unwrap(), external);
    assert_eq!(app.selected().unwrap().relative, Path::new("alpha"));
}

#[test]
fn install_requires_detection_and_only_one_job_can_start_on_supported_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _, _) = catalogue(dir.path());
    let _ = app.update(Message::Tab(ProjectTab::Agents));
    assert_eq!(app.update_fleet(FleetEvent::Install).units(), 0);
    let _ = app.update_fleet(FleetEvent::Detected(None));
    // Check scheduling only. Never poll the installer or download anything.
    let task = app.update_fleet(FleetEvent::Install);
    assert_eq!(task.units() > 0, fw::SUPPORTED);
    assert_eq!(app.blocks_close(), fw::SUPPORTED);
    drop(task);
    assert_eq!(app.update_fleet(FleetEvent::Install).units(), 0);
    if fw::SUPPORTED {
        let _ = app.update_fleet(FleetEvent::Installed(Err("offline".into())));
        assert_eq!(app.fleet.install_error.as_deref(), Some("offline"));
        assert!(!app.blocks_close());
        assert!(app.fleet.runtime.is_none());
    }
}

#[test]
fn fleet_confirmation_is_bound_to_the_project_and_current_brief() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, a, b) = catalogue(dir.path());
    let _ = app.update_fleet(FleetEvent::Detected(Some(Fleet {
        root: dir.path().to_owned(),
    })));
    let _ = app.update(Message::Tab(ProjectTab::Agents));
    let action = Action::Delegate {
        worker: "codex".into(),
        permissions: "workspace".into(),
        title: "Test".into(),
        brief: "Check changes".into(),
    };
    let _ = app.update_fleet(FleetEvent::Run(b.clone(), action.clone()));
    assert!(app.fleet.pending.is_none());
    let _ = app.update_fleet(FleetEvent::Run(a.clone(), action.clone()));
    let old = app.fleet.pending.as_ref().unwrap().id;
    let _ = app.update_fleet(FleetEvent::Choose(Field::Brief, "Updated".into()));
    assert!(app.fleet.pending.is_none());
    assert_eq!(app.update_fleet(FleetEvent::Confirm(old)).units(), 0);
    let _ = app.update_fleet(FleetEvent::Run(a.clone(), action));
    let id = app.fleet.pending.as_ref().unwrap().id;
    assert_ne!(old, id);
    let _ = app.update(Message::Select(b));
    assert!(app.fleet.pending.is_none());
    assert_eq!(app.update_fleet(FleetEvent::Confirm(id)).units(), 0);
    assert!(app.fleet.busy.is_none());
    assert_eq!(app.fleet.forms[&a].brief, "Updated");
}

#[test]
fn stale_fleet_status_cannot_replace_the_latest_load_or_another_projects_form() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, a, b) = catalogue(dir.path());
    let _ = app.update_fleet(FleetEvent::Detected(Some(Fleet {
        root: dir.path().to_owned(),
    })));
    let _ = app.update(Message::Tab(ProjectTab::Agents));
    assert_eq!(app.fleet.loading.as_ref(), Some(&a));
    let _ = app.update(Message::Select(b.clone()));
    let _ = app.update_fleet(FleetEvent::Loaded(1, a.clone(), Err("first".into())));
    assert_eq!(app.fleet.loading.as_ref(), Some(&b));
    let _ = app.update_fleet(FleetEvent::Loaded(1, a, Ok(Arc::default())));
    assert_eq!(app.fleet.loading.as_ref(), Some(&b));
    let snapshot = fw::Snapshot {
        lead: "codex".into(),
        ..fw::Snapshot::default()
    };
    let _ = app.update_fleet(FleetEvent::Loaded(2, b.clone(), Ok(Arc::new(snapshot))));
    assert!(app.fleet.loading.is_none());
    assert_eq!(app.fleet.forms[&b].worker, "codex");
    assert_eq!(app.fleet.report.as_ref().unwrap().0, b);
}
