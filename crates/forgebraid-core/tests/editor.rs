use std::ffi::OsString;

use forgebraid_core::Config;
use forgebraid_core::editor::{self, APP_ID, EditorError, Origin};

fn with_editor(words: &[&str]) -> Config {
    Config {
        editor: Some(words.iter().map(|word| word.to_string()).collect()),
        ..Config::default()
    }
}

fn os(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn a_file_opens_with_its_folder_as_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("my project ü");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("AGENTS.md");
    std::fs::write(&file, "x").unwrap();

    let folder_plan = editor::plan(&with_editor(&["code"]), &project).unwrap();
    assert_eq!(folder_plan.path, project);
    assert_eq!(folder_plan.dir, project);
    assert_eq!(folder_plan.origin, Origin::Config);
    assert!(!folder_plan.in_terminal);
    assert_eq!(
        folder_plan.argv,
        [OsString::from("code"), project.clone().into()]
    );

    let file_plan = editor::plan(&with_editor(&["code"]), &file).unwrap();
    assert_eq!(file_plan.path, file);
    assert_eq!(file_plan.dir, project);
    assert_eq!(file_plan.argv[1], OsString::from(&file));
}

#[test]
fn every_path_placeholder_is_filled_and_nothing_is_appended() {
    let dir = tempfile::tempdir().unwrap();
    let plan = editor::plan(
        &with_editor(&["diff", "{path}", "--", "{path}"]),
        dir.path(),
    )
    .unwrap();
    let path = dir.path().to_str().unwrap();
    assert_eq!(plan.argv, os(&["diff", path, "--", path]));
}

#[test]
fn terminal_placeholders_are_not_editor_placeholders() {
    let dir = tempfile::tempdir().unwrap();
    let plan = editor::plan(&with_editor(&["e", "{dir}", "{title}"]), dir.path()).unwrap();
    assert_eq!(
        plan.argv,
        os(&["e", "{dir}", "{title}", dir.path().to_str().unwrap()])
    );
}

#[test]
fn bad_editor_commands_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    for words in [&[][..], &[" "][..], &["", "{path}"][..]] {
        assert!(
            matches!(
                editor::plan(&with_editor(words), dir.path()),
                Err(EditorError::Empty)
            ),
            "{words:?}"
        );
    }
    assert!(matches!(
        editor::plan(&with_editor(&["e", "{path}/x"]), dir.path()),
        Err(EditorError::EmbeddedPlaceholder(part)) if part == "{path}/x"
    ));
}

#[test]
fn in_terminal_uses_the_configured_terminal_with_the_file_folder() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "x").unwrap();
    let mut config = with_editor(&["hx"]);
    config.editor_in_terminal = Some(true);
    let plan = editor::plan(&config, &file).unwrap();
    assert!(plan.in_terminal);
    let dir_str = dir.path().to_str().unwrap();
    let file_str = file.to_str().unwrap();
    assert_eq!(
        plan.argv,
        os(&[
            "kitty",
            "--class",
            APP_ID,
            "-d",
            dir_str,
            "-T",
            "notes.md - editor",
            "hx",
            file_str
        ])
    );

    config.terminal = Some(
        [
            "foot", "-D", "{dir}", "-T", "{title}", "--app-id", "{class}",
        ]
        .map(String::from)
        .to_vec(),
    );
    let plan = editor::plan(&config, &file).unwrap();
    assert_eq!(
        plan.argv,
        os(&[
            "foot",
            "-D",
            dir_str,
            "-T",
            "notes.md - editor",
            "--app-id",
            APP_ID,
            "hx",
            file_str
        ])
    );

    config.terminal = Some(vec!["foot".into(), "--dir={dir}".into()]);
    assert!(matches!(
        editor::plan(&config, &file),
        Err(EditorError::Terminal(_))
    ));
    config.terminal = Some(vec![]);
    assert!(matches!(
        editor::plan(&config, &file),
        Err(EditorError::Terminal(_))
    ));
}

#[test]
fn a_symlinked_folder_counts_as_a_folder_and_is_not_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let plan = editor::plan(&with_editor(&["code"]), &link).unwrap();
    assert_eq!(plan.path, link);
    assert_eq!(plan.dir, link);

    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("gone"), &dangling).unwrap();
    assert!(matches!(
        editor::plan(&with_editor(&["code"]), &dangling),
        Err(EditorError::NotFound(path)) if path == dangling
    ));
}

#[test]
fn the_plan_serialises_for_json_output() {
    let dir = tempfile::tempdir().unwrap();
    let plan = editor::plan(&with_editor(&["code", "-n"]), dir.path()).unwrap();
    let value = serde_json::to_value(&plan).unwrap();
    let path = dir.path().to_str().unwrap();
    assert_eq!(value["origin"], "config");
    assert_eq!(value["in_terminal"], false);
    assert_eq!(value["path"], path);
    assert_eq!(value["dir"], path);
    assert_eq!(value["argv"], serde_json::json!(["code", "-n", path]));
}
