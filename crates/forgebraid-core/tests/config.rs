mod support;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use forgebraid_core::Config;
use forgebraid_core::config::ConfigError;

const ORIGINAL: &str = r#"# My ForgeBraid settings
projects_root = "~/Code" # where everything lives

# Hosts I own
personal_remotes = ["github.com/alice"]

tmux_socket = "agents"
"#;

#[test]
fn save_keeps_comments_and_layout_of_untouched_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, ORIGINAL).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut config = Config::load(&path).unwrap();
    config.personal_remotes.push("git.example.org".to_owned());
    config.tmux_socket = None;
    config.editor = Some(vec!["code".into(), "--new-window".into()]);
    config.save(&path).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# My ForgeBraid settings\n"), "{text}");
    assert!(
        text.contains("projects_root = \"~/Code\" # where everything lives"),
        "{text}"
    );
    assert!(
        text.contains("# Hosts I own\npersonal_remotes = "),
        "{text}"
    );
    assert!(text.contains("git.example.org"), "{text}");
    assert!(!text.contains("tmux_socket"), "{text}");
    assert_eq!(Config::load(&path).unwrap(), config);
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(leftovers, ["config.toml"]);
}

#[test]
fn save_creates_missing_folders_and_writes_through_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("xdg/forgebraid/config.toml");
    let config = Config {
        terminal: Some(vec!["foot".into(), "-D".into(), "{dir}".into()]),
        editor_in_terminal: Some(true),
        editor: Some(vec!["hx".into()]),
        ..Config::default()
    };
    config.save(&fresh).unwrap();
    assert_eq!(Config::load(&fresh).unwrap(), config);

    let dotfiles = dir.path().join("dotfiles");
    std::fs::create_dir(&dotfiles).unwrap();
    let real = dotfiles.join("forgebraid.toml");
    std::fs::write(&real, ORIGINAL).unwrap();
    let link = dir.path().join("config.toml");
    support::symlink(&real, &link).unwrap();
    let mut changed = Config::load(&link).unwrap();
    changed.launch_via_shell = Some(false);
    changed.save(&link).unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(
        std::fs::read_to_string(&real)
            .unwrap()
            .contains("launch_via_shell = false")
    );

    let dangling = dir.path().join("dangling.toml");
    support::symlink(dir.path().join("gone/x.toml"), &dangling).unwrap();
    assert!(matches!(
        Config::default().save(&dangling),
        Err(ConfigError::Edit { .. })
    ));
}

#[test]
fn save_refuses_a_broken_file_instead_of_replacing_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "projects_root = [unterminated").unwrap();
    assert!(matches!(
        Config::default().save(&path),
        Err(ConfigError::Parse { .. })
    ));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "projects_root = [unterminated"
    );
}

#[test]
fn problems_name_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        projects_root: Some(dir.path().join("missing")),
        personal_remotes: vec![
            "github.com/alice".into(),
            "git@github.com:alice".into(),
            " ".into(),
        ],
        terminal: Some(vec!["kitty".into(), "--directory={dir}".into()]),
        editor: Some(vec![]),
        tmux_socket: Some("a/b".into()),
        source_dir: Some(dir.path().to_owned()),
        ..Config::default()
    };
    let keys: Vec<&str> = config
        .problems()
        .iter()
        .map(|problem| problem.key)
        .collect();
    assert_eq!(
        keys,
        [
            "projects_root",
            "personal_remotes",
            "personal_remotes",
            "source_dir",
            "tmux_socket",
            "terminal",
            "editor"
        ]
    );
    let fine = Config {
        projects_root: Some(dir.path().to_owned()),
        personal_remotes: vec!["git.example.org".into()],
        editor: Some(vec!["zed".into(), "{path}".into()]),
        ..Config::default()
    };
    assert!(fine.problems().is_empty(), "{:?}", fine.problems());
}
