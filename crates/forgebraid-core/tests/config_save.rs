mod support;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use forgebraid_core::Config;
use forgebraid_core::config::ConfigError;

fn every_key() -> Config {
    Config {
        additional_roots: vec![],
        projects_root: Some("~/Code".into()),
        personal_remotes: vec!["github.com/alice".into(), "git.example.org".into()],
        reference_roots: Some(vec!["~/.config".into(), "/etc/example".into()]),
        source_dir: Some("~/Code/tools/forgebraid".into()),
        upstream_remote: Some("upstream".into()),
        tmux_socket: Some("agents".into()),
        launch_via_shell: Some(false),
        terminal: Some(vec![
            "foot".into(),
            "-D".into(),
            "{dir}".into(),
            "-T".into(),
            "{title}".into(),
        ]),
        editor: Some(vec!["zed".into(), "{path}".into()]),
        editor_in_terminal: Some(false),
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

use support::is_root;

#[test]
fn every_key_round_trips_and_a_second_save_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let config = every_key();
    config.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
    let first = std::fs::read_to_string(&path).unwrap();
    config.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);

    let empty = Config {
        reference_roots: Some(vec![]),
        terminal: Some(vec![]),
        ..Config::default()
    };
    empty.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), empty);
    Config::default().save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.trim().is_empty(), "{text:?}");
    assert_eq!(Config::load(&path).unwrap(), Config::default());
}

#[test]
fn removing_a_key_keeps_the_comments_of_its_neighbours() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let original = "# header\n\n# about the socket\ntmux_socket = \"agents\" # inline\n\n# about the shell\nlaunch_via_shell = true\n\n# trailing note\n";
    std::fs::write(&path, original).unwrap();
    let mut config = Config::load(&path).unwrap();
    config.tmux_socket = None;
    config.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("tmux_socket"), "{text}");
    assert!(!text.contains("# inline"), "{text}");
    assert!(text.starts_with("# header\n"), "{text}");
    assert!(
        text.contains("# about the shell\nlaunch_via_shell = true"),
        "{text}"
    );
    assert!(text.contains("# trailing note"), "{text}");
    assert_eq!(Config::load(&path).unwrap(), config);
}

#[test]
fn odd_whitespace_around_a_changed_key_survives() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "  projects_root\t=   \"~/a\"   # where\nupstream_remote=\"up\"\n",
    )
    .unwrap();
    let mut config = Config::load(&path).unwrap();
    config.projects_root = Some("~/b".into());
    config.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("  projects_root\t=   \"~/b\"   # where\n"),
        "{text:?}"
    );
    assert!(text.contains("upstream_remote=\"up\""), "{text:?}");
}

#[test]
fn a_save_without_changes_leaves_the_file_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let original = "projects_root = '~/Code'\npersonal_remotes = [\n  \"github.com/alice\", # mine\n  \"git.example.org\",\n]\n";
    std::fs::write(&path, original).unwrap();
    let config = Config::load(&path).unwrap();
    config.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn a_file_config_rejects_blocks_the_save_and_stays_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    for original in [
        "projects_root = \"~/Code\"\ncolour = \"blue\"\n",
        "[editor]\nprogram = \"zed\"\n",
        "editor = { program = \"zed\" }\n",
        "tmux_socket = 3\n",
    ] {
        std::fs::write(&path, original).unwrap();
        assert!(toml_edit::DocumentMut::from_str(original).is_ok());
        assert!(Config::load(&path).is_err());
        let error = every_key().save(&path).unwrap_err();
        assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(entries(dir.path()), ["config.toml"]);
    }
}

#[test]
fn inline_tables_and_multiline_arrays_are_rewritten_only_when_changed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let original =
        "terminal = [\n  \"foot\", # the terminal\n  \"-D\", \"{dir}\",\n]\neditor = [ \"zed\" ]\n";
    std::fs::write(&path, original).unwrap();
    let mut config = Config::load(&path).unwrap();
    config.editor = Some(vec!["hx".into()]);
    config.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.starts_with("terminal = [\n  \"foot\", # the terminal\n"),
        "{text}"
    );
    assert!(text.contains("hx"), "{text}");
    assert_eq!(Config::load(&path).unwrap(), config);
}

#[test]
fn save_over_refuses_when_the_file_changed_since_loading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "tmux_socket = \"a\"\n").unwrap();
    let loaded = Config::load(&path).unwrap();
    let mut changed = loaded.clone();
    changed.launch_via_shell = Some(false);

    std::fs::write(&path, "# a comment edit only\ntmux_socket = \"a\"\n").unwrap();
    changed.save_over(&path, &loaded).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# a comment edit only\n"), "{text}");

    let reloaded = Config::load(&path).unwrap();
    std::fs::write(&path, "tmux_socket = \"other\"\n").unwrap();
    let error = changed.save_over(&path, &reloaded).unwrap_err();
    assert!(matches!(error, ConfigError::Changed(_)), "{error}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "tmux_socket = \"other\"\n"
    );

    let fresh = dir.path().join("fresh.toml");
    changed.save_over(&fresh, &Config::default()).unwrap();
    assert_eq!(Config::load(&fresh).unwrap(), changed);
}

#[test]
fn a_header_comment_stays_at_the_top_when_its_key_goes_and_another_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# ForgeBraid settings\n\ntmux_socket = \"a\"\n").unwrap();
    let config = Config {
        editor: Some(vec!["hx".into()]),
        ..Config::default()
    };
    config.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# ForgeBraid settings\n"), "{text:?}");
}

#[test]
fn a_read_only_file_is_refused_and_left_alone() {
    if is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "tmux_socket = \"a\"\n").unwrap();
    support::set_read_only(&path, true);
    let config = Config {
        tmux_socket: Some("b".into()),
        ..Config::default()
    };
    assert!(matches!(config.save(&path), Err(ConfigError::Edit { .. })));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "tmux_socket = \"a\"\n"
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
    support::set_read_only(&path, false);
}

// The read-only attribute of a Windows folder does not stop files being written in it.
#[cfg(unix)]
#[test]
fn a_read_only_folder_fails_cleanly() {
    if is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    let path = locked.join("config.toml");
    std::fs::write(&path, "tmux_socket = \"a\"\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = Config {
        tmux_socket: Some("b".into()),
        ..Config::default()
    }
    .save(&path);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(result, Err(ConfigError::Edit { ref message, .. }) if message.contains("folder")),
        "{result:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "tmux_socket = \"a\"\n"
    );
    assert_eq!(entries(&locked), ["config.toml"]);
}

// Mode 000 has no Windows counterpart short of editing the DACL.
#[cfg(unix)]
#[test]
fn an_unreadable_file_is_not_overwritten() {
    if is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "tmux_socket = \"a\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = Config::default().save(&path);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        matches!(
            result,
            Err(ConfigError::Read { .. } | ConfigError::Edit { .. })
        ),
        "{result:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "tmux_socket = \"a\"\n"
    );
}

#[test]
fn a_chain_of_relative_symlinks_is_written_at_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let real_dir = dir.path().join("dotfiles/forgebraid");
    std::fs::create_dir_all(&real_dir).unwrap();
    let real = real_dir.join("config.toml");
    std::fs::write(&real, "# kept\ntmux_socket = \"a\"\n").unwrap();
    let middle = dir.path().join("middle.toml");
    support::symlink("dotfiles/forgebraid/config.toml", &middle).unwrap();
    let xdg = dir.path().join("xdg/forgebraid");
    std::fs::create_dir_all(&xdg).unwrap();
    let link = xdg.join("config.toml");
    support::symlink("../../middle.toml", &link).unwrap();

    let mut config = Config::load(&link).unwrap();
    config.launch_via_shell = Some(false);
    config.save(&link).unwrap();

    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(middle.symlink_metadata().unwrap().file_type().is_symlink());
    let text = std::fs::read_to_string(&real).unwrap();
    assert!(text.starts_with("# kept\n"), "{text}");
    assert!(text.contains("launch_via_shell = false"), "{text}");
    assert_eq!(entries(&real_dir), ["config.toml"]);
    assert_eq!(entries(&xdg), ["config.toml"]);
}

#[test]
fn a_symlink_loop_is_an_error_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.toml");
    let b = dir.path().join("b.toml");
    support::symlink(&b, &a).unwrap();
    support::symlink(&a, &b).unwrap();
    assert!(every_key().save(&a).is_err());
    assert!(a.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(entries(dir.path()), ["a.toml", "b.toml"]);
}

#[test]
fn unicode_paths_and_values_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Настройки ü/日本 語/config.toml");
    let config = Config {
        projects_root: Some(PathBuf::from("~/Проекты/ä ö")),
        reference_roots: Some(vec!["/tmp/éтест".into()]),
        editor: Some(vec!["редактор".into(), "--titel=Grüße \"q\"".into()]),
        ..Config::default()
    };
    config.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
}

#[test]
fn problems_cover_the_remaining_keys() {
    let dir = tempfile::tempdir().unwrap();
    let dangling = dir.path().join("dangling");
    support::symlink(dir.path().join("gone"), &dangling).unwrap();
    let config = Config {
        projects_root: Some(dir.path().to_owned()),
        reference_roots: Some(vec![dangling, dir.path().join("missing")]),
        upstream_remote: Some("  ".into()),
        tmux_socket: Some(String::new()),
        terminal: Some(vec![]),
        editor_in_terminal: Some(true),
        ..Config::default()
    };
    let problems = config.problems();
    let keys: Vec<&str> = problems.iter().map(|problem| problem.key).collect();
    assert_eq!(
        keys,
        [
            "reference_roots",
            "upstream_remote",
            "tmux_socket",
            "terminal"
        ],
        "{problems:?}"
    );
    assert!(problems[0].message.contains("missing"), "{problems:?}");

    let fine = Config {
        projects_root: Some(dir.path().to_owned()),
        personal_remotes: vec!["github.com/alice/".into()],
        terminal: Some(vec!["kitty".into(), "-d".into(), "{dir}".into()]),
        editor: Some(vec!["e".into(), "{path}".into(), "{path}".into()]),
        editor_in_terminal: Some(true),
        source_dir: Some(dir.path().join("src")),
        ..Config::default()
    };
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/Cargo.toml"), "").unwrap();
    assert!(fine.problems().is_empty(), "{:?}", fine.problems());

    let embedded = Config {
        projects_root: Some(dir.path().to_owned()),
        editor: Some(vec!["e".into(), "--file={path}".into()]),
        terminal: Some(vec!["  ".into()]),
        ..Config::default()
    };
    let keys: Vec<&str> = embedded
        .problems()
        .iter()
        .map(|problem| problem.key)
        .collect();
    assert_eq!(keys, ["terminal", "editor"]);
}
