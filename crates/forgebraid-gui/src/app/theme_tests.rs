use super::*;

use crate::app::tests::{task_output, test_args};

#[test]
fn bundled_palettes_resolve_and_are_grouped_by_mode() {
    let dark = ThemeChoice::bundled_options(true).collect::<Vec<_>>();
    let light = ThemeChoice::bundled_options(false).collect::<Vec<_>>();
    assert_eq!(dark.len(), 21);
    assert_eq!(light.len(), 6);
    assert!(
        light
            .iter()
            .any(|choice| choice.to_string() == "Catppuccin Latte")
    );
    assert!(light.iter().any(|choice| choice.to_string() == "Rosé Pine"));

    let temp = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(test_args(temp.path()), None);
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for choice in ThemeChoice::standard_options(true).chain(dark).chain(light) {
        assert!(ids.insert(choice.id()));
        assert!(names.insert(choice.to_string()));
        assert_eq!(ThemeChoice::from_id(choice.id(), true), Some(choice));
        if let ThemeChoice::Bundled(_) = choice {
            let _ = app.update(Message::Theme(choice));
            let theme = app.theme().unwrap();
            assert_eq!(theme.to_string(), choice.to_string());
            let extended = theme.extended_palette();
            for pair in [
                extended.background.base,
                extended.background.weakest,
                extended.background.strong,
                extended.primary.weak,
                extended.success.weak,
                extended.warning.weak,
                extended.danger.weak,
            ] {
                let contrast = pair.text.relative_contrast(pair.color);
                assert!(
                    contrast >= 4.5,
                    "{choice}: {pair:?} has contrast {contrast:.2}"
                );
            }
        }
    }
}

#[test]
fn changing_the_theme_in_update_saves_the_choice_and_restores_it_at_startup() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state/gui.json");
    let args = test_args(temp.path());
    let (mut app, _) = App::with_state(args.clone(), None, Some(path.clone()), None);
    assert_eq!(app.theme_choice, ThemeChoice::System);
    let first = ThemeChoice::from_id("tokyo-night", false).unwrap();
    let latest = ThemeChoice::from_id("catppuccin-latte", false).unwrap();
    let save = app.update(Message::Theme(first));
    assert_eq!(app.theme_choice, first);
    assert!(app.theme().unwrap().extended_palette().is_dark);
    assert_eq!(app.update(Message::Theme(latest)).units(), 0);
    assert_eq!(app.theme_choice, latest);
    assert!(!app.theme().unwrap().extended_palette().is_dark);
    let queued = app.update(task_output(save));
    let _ = app.update(task_output(queued));
    assert!(app.layout_error.is_none());
    let (restored, _) = App::with_state(args, None, Some(path), None);
    assert_eq!(restored.theme_choice, latest);
    assert_eq!(restored.theme(), app.theme());
}

#[test]
fn an_explicit_theme_file_overrides_preferences_for_this_launch() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("gui.json");
    let file = temp.path().join("palette.toml");
    std::fs::write(&state, r#"{"theme":"tokyo-night"}"#).unwrap();
    std::fs::write(
        &file,
        "background = \"#202020\"\nforeground = \"#dddddd\"\naccent = \"#8caaee\"\n",
    )
    .unwrap();

    let args = test_args(temp.path());
    let (app, _) = App::with_state(args.clone(), Some(file.clone()), Some(state.clone()), None);
    let saved = ThemeChoice::from_id("tokyo-night", false).unwrap();
    assert_eq!(app.theme_choice, saved);

    let mut args = args;
    args.theme_file = Some(file.clone());
    let (mut app, _) = App::with_state(args, Some(file), Some(state), None);
    assert_eq!(app.theme_choice, ThemeChoice::File);
    assert_eq!(app.theme().unwrap().to_string(), "Theme file");
    assert_eq!(app.update(Message::Theme(saved)).units(), 0);
    assert_eq!(app.theme_choice, saved);
}

#[test]
fn control_center_is_automatic_until_the_user_picks_a_theme() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("forgebraid/gui.json");
    let file = dir.path().join("theme/current/quickshell-colors.json");
    let args = test_args(dir.path());
    let start = || App::with_state(args.clone(), None, Some(state.clone()), None).0;
    let app = start();
    assert_eq!(app.theme_choice, ThemeChoice::System);
    assert!(app.control_center_file.is_none());
    assert!(app.theme_error.is_none());

    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        r##"{
        "background": "#111", "foreground": "#eee", "accent": "#456",
        "windowBackground": "#222", "selection": "#444",
        "statusAvailable": "#393", "statusWarning": "#fa0", "statusUrgent": "#c44"
    }"##,
    )
    .unwrap();
    let mut app = start();
    assert_eq!(app.theme_choice, ThemeChoice::ControlCenter);
    assert_eq!(app.control_center_file.as_ref(), Some(&file));
    assert!(app.layout.preferences.theme.is_none());
    let palette = app.theme().unwrap().palette();
    assert_eq!(palette.primary, "#456".parse().unwrap());
    assert_eq!(palette.success, "#393".parse().unwrap());
    assert_eq!(palette.warning, "#fa0".parse().unwrap());
    assert_eq!(palette.danger, "#c44".parse().unwrap());

    let (from_env, _) =
        App::with_state(args.clone(), Some(file.clone()), Some(state.clone()), None);
    assert_eq!(from_env.theme_choice, ThemeChoice::File);

    let save = app.update(Message::Theme(ThemeChoice::System));
    let _ = app.update(task_output(save));
    assert_eq!(start().theme_choice, ThemeChoice::System);

    let save = app.update(Message::Theme(ThemeChoice::ControlCenter));
    let _ = app.update(task_output(save));
    std::fs::remove_file(&file).unwrap();
    let mut restored = start();
    assert_eq!(restored.theme_choice, ThemeChoice::ControlCenter);
    assert!(restored.theme().is_none());
    assert!(restored.theme_error.is_none());
    let _ = restored.update(Message::ThemeLoaded(
        ThemeChoice::ControlCenter,
        Ok(Theme::Dark),
    ));
    assert_eq!(restored.theme(), Some(Theme::Dark));
    let _ = restored.update(Message::ThemeLoaded(ThemeChoice::File, Ok(Theme::Light)));
    assert_eq!(restored.theme(), Some(Theme::Dark));
    let _ = restored.update(Message::ThemeLoaded(
        ThemeChoice::ControlCenter,
        Err("unavailable".into()),
    ));
    assert!(restored.theme().is_none());
    assert!(restored.theme_error.is_none());
}
