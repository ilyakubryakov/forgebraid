use std::fs;

use iced::futures::{StreamExt, executor::block_on};
use iced_runtime::{Action as Effect, task::into_stream, window::Action as WindowEffect};

use super::*;
use crate::app::tests::{task_output, test_args};

fn first_effect(task: Task<Message>) -> Effect<Message> {
    block_on(into_stream(task).unwrap().next()).unwrap()
}

fn tray(action: Action) -> Message {
    Message::Tray(Event::Action(action))
}

fn toggle(app: &mut App, minimized: Option<bool>) -> Task<Message> {
    let mut effects = into_stream(app.update(tray(Action::Toggle))).unwrap();
    let Some(Effect::Window(WindowEffect::GetMinimized(_, reply))) = block_on(effects.next())
    else {
        panic!("Expected a query for the window's minimized state");
    };
    reply.send(minimized).unwrap();
    let Some(Effect::Output(message)) = block_on(effects.next()) else {
        panic!("Expected the minimized state to be sent to App::update");
    };
    app.update(message)
}

fn opened_app(root: &Path) -> (App, window::Id) {
    let (mut app, _) = App::new(test_args(root), None);
    let _ = app.open_window();
    let id = app.desktop.window_id().unwrap();
    let _ = app.update(Message::WindowOpened(id));
    let _ = app.update(Message::Tray(Event::Availability(true)));
    (app, id)
}

#[test]
fn close_to_tray_is_opt_in_and_requires_a_tray() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, id) = opened_app(dir.path());
    assert!(!app.close_to_tray());
    assert!(matches!(
        first_effect(app.update(Message::CloseRequested(id))),
        Effect::Exit
    ));

    let _ = app.update(Message::CloseToTray(true));
    assert!(app.close_to_tray());
    assert!(matches!(
        first_effect(app.update(Message::CloseRequested(id))),
        Effect::Window(WindowEffect::Close(closed)) if closed == id
    ));
    let reopen = app.update(Message::Tray(Event::Availability(false)));
    assert!(matches!(
        first_effect(reopen),
        Effect::Window(WindowEffect::Open(next, ..)) if next != id
    ));
    let next = app.desktop.window_id().unwrap();
    let _ = app.update(Message::WindowOpened(next));
    let _ = app.update(Message::CloseToTray(false));
    assert!(app.close_to_tray());
    assert_eq!(app.tray_available(), Some(false));
    assert!(matches!(
        first_effect(app.update(Message::CloseRequested(next))),
        Effect::Exit
    ));
}

#[test]
fn preference_round_trips_through_gui_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gui.json");
    fs::write(&path, "{}").unwrap();
    let args = test_args(dir.path());
    let (mut app, _) = App::with_state(args.clone(), None, Some(path.clone()), None);
    assert!(!app.close_to_tray());
    let _ = app.update(Message::Tray(Event::Availability(true)));
    let saved = task_output(app.update(Message::CloseToTray(true)));
    assert!(matches!(saved, Message::LayoutSaved(Ok(()))));
    let _ = app.update(saved);
    let (app, _) = App::with_state(args, None, Some(path), None);
    assert!(app.close_to_tray());
    assert_eq!(app.tray_available(), None);
    assert!(!dir.path().join("config.toml").exists());
}

#[test]
fn menu_actions_restore_the_window_and_rescan_without_opening_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, id) = opened_app(dir.path());
    let size = Size::new(930.0, 650.0);
    let _ = app.update(Message::WindowResized(id, size));
    assert!(matches!(
        first_effect(toggle(&mut app, None)),
        Effect::Window(WindowEffect::Close(closed)) if closed == id
    ));
    let _ = app.update(Message::Scanned(Err("stub catalogue".into())));
    assert!(!app.scanning);
    assert_eq!(app.update(tray(Action::Rescan)).units(), 1);
    assert!(app.scanning);
    assert!(matches!(app.desktop.window, Some(Window::Hidden(_))));
    assert!(matches!(
        first_effect(app.update(tray(Action::Open))),
        Effect::Window(WindowEffect::Open(next, settings, _)) if next != id && settings.size == size
    ));
    let next = app.desktop.window_id().unwrap();
    assert_eq!(app.update(tray(Action::Toggle)).units(), 0);
    let _ = app.update(Message::WindowOpened(next));
    assert!(app.update(tray(Action::Open)).units() > 0);
    assert!(matches!(
        first_effect(toggle(&mut app, Some(true))),
        Effect::Window(WindowEffect::Minimize(id, false)) if id == next
    ));
    let _ = toggle(&mut app, Some(false));
    app.management = Some(management::Screen::Builds(
        management::BuildDialog::default(),
    ));
    let open_settings = app.update(tray(Action::Settings));
    assert!(open_settings.units() >= 2);
    assert!(app.settings.is_some());
    assert!(app.management.is_none());
    assert!(matches!(app.desktop.window, Some(Window::Opening(_))));
}

#[test]
fn tray_quit_restores_a_hidden_window_for_running_operations() {
    use management::{BuildAction, BuildDialog, MoveDialog, Rollback, Screen};

    let dir = tempfile::tempdir().unwrap();
    for screen in [
        Screen::Move(Box::new(MoveDialog {
            applying: true,
            ..MoveDialog::default()
        })),
        Screen::Move(Box::new(MoveDialog {
            rollback: Rollback {
                busy: true,
                ..Rollback::default()
            },
            ..MoveDialog::default()
        })),
        Screen::Builds(BuildDialog {
            busy: Some(BuildAction::Rebuild),
            ..BuildDialog::default()
        }),
    ] {
        let (mut app, id) = opened_app(dir.path());
        let _ = app.update(Message::CloseToTray(true));
        app.management = Some(screen);
        let _ = app.update(Message::CloseRequested(id));
        assert!(matches!(app.desktop.window, Some(Window::Hidden(_))));
        assert!(app.close_warning.is_none());
        assert!(matches!(
            first_effect(app.update(tray(Action::Quit))),
            Effect::Window(WindowEffect::Open(..))
        ));
        assert_eq!(app.close_warning, Some(id));
        assert!(app.blocks_close());
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 0);

        app.management = None;
        assert!(matches!(
            first_effect(app.update(Message::CloseAnyway(id))),
            Effect::Exit
        ));
    }
}

#[test]
fn tray_quit_preserves_the_settings_draft_until_confirmed() {
    use SettingsMessage as Edit;

    let dir = tempfile::tempdir().unwrap();
    let (mut app, id) = opened_app(dir.path());
    let _ = app.update(Message::CloseToTray(true));
    let loaded = task_output(app.update(Message::Settings(Edit::Open)));
    let _ = app.update(loaded);
    let _ = app.update(Message::Settings(Edit::Text(
        TextField::Editor,
        "custom".into(),
    )));
    let _ = app.update(Message::CloseRequested(id));
    assert!(app.settings.as_ref().unwrap().discard.is_none());
    assert!(matches!(
        first_effect(app.update(tray(Action::Quit))),
        Effect::Window(WindowEffect::Open(..))
    ));
    assert!(matches!(
        app.settings.as_ref().unwrap().discard,
        Some(DiscardTarget::Window(target, false)) if target == id
    ));
    assert!(matches!(
        first_effect(app.update(Message::Settings(Edit::Discard))),
        Effect::Exit
    ));
}

#[test]
fn tray_quit_preserves_the_text_draft_until_confirmed() {
    use FileMessage as Edit;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    fs::write(&path, "original").unwrap();
    let (mut app, id) = opened_app(dir.path());
    let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
    let _ = app.update(loaded);
    let _ = app.update(Message::File(Edit::Edit(text_editor::Action::Edit(
        text_editor::Edit::Insert('x'),
    ))));
    let _ = toggle(&mut app, Some(false));
    assert!(matches!(app.desktop.window, Some(Window::Hidden(_))));
    assert!(matches!(
        first_effect(app.update(tray(Action::Quit))),
        Effect::Window(WindowEffect::Open(..))
    ));
    assert!(matches!(
        app.file_editor.as_ref().unwrap().discard,
        Some(EditorDestination::Window(target, false)) if target == id
    ));
    let mut effects = into_stream(app.update(Message::File(Edit::Discard))).unwrap();
    assert!(block_on(async {
        while let Some(effect) = effects.next().await {
            if matches!(effect, Effect::Exit) {
                return true;
            }
        }
        false
    }));
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
}

#[test]
fn recent_projects_are_bounded_deduplicated_and_reopen_through_filters() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, id) = opened_app(dir.path());
    for index in 0..tray::RECENT_LIMIT + 1 {
        let path = dir.path().join(format!("project {index}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join(".project.toml"), "").unwrap();
    }
    let snapshot = load_catalogue(test_args(dir.path()), None).unwrap();
    let paths: Vec<_> = snapshot
        .catalogue
        .projects
        .iter()
        .map(|project| project.path.clone())
        .collect();
    let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
    for path in &paths {
        let _ = app.update(Message::Select(path.clone()));
    }
    let recent: Vec<_> = app.desktop.tray.recent().collect();
    assert_eq!(recent, paths[1..].iter().rev().collect::<Vec<_>>());
    let target = paths[2].clone();
    let _ = app.update(Message::Search("no matching projects".into()));
    let _ = toggle(&mut app, Some(false));
    let _ = app.update(tray(Action::Recent(target.clone())));
    assert_eq!(app.selected().unwrap().path, target);
    assert!(matches!(app.desktop.window, Some(Window::Opening(next)) if next != id));
    let recent: Vec<_> = app.desktop.tray.recent().collect();
    assert_eq!(recent.first(), Some(&target.as_path()));
    assert_eq!(recent.len(), tray::RECENT_LIMIT);
    assert_eq!(recent.iter().filter(|&&p| p == target).count(), 1);

    fs::remove_dir_all(&target).unwrap();
    let snapshot = load_catalogue(test_args(dir.path()), None).unwrap();
    let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
    assert!(!app.desktop.tray.recent().any(|path| path == target));
}
