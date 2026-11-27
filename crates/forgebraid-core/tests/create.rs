use std::path::Path;
use std::process::Command;

use forgebraid_core::agents::Agent;
use forgebraid_core::create::{self, CreateError, NewProject, Source};

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn request(root: &Path, relative: &str, source: Source) -> NewProject {
    NewProject {
        root: root.to_owned(),
        relative: relative.into(),
        source,
        agents: vec![Agent::ClaudeCode, Agent::Codex],
        remote: None,
    }
}

#[test]
fn init_with_agent_files_and_remote() {
    let root = tempfile::tempdir().unwrap();
    let mut new = request(root.path(), "group/new tool", Source::Init);
    new.remote = Some("git@git.example.org:alice/new-tool.git".into());
    let created = create::create(&new).unwrap();
    let path = root.path().join("group/new tool");
    assert!(path.join(".git").is_dir());
    assert_eq!(
        std::fs::read_to_string(path.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert!(
        std::fs::read_to_string(path.join("AGENTS.md"))
            .unwrap()
            .contains("new tool")
    );
    assert!(
        std::fs::read_to_string(path.join(".gitignore"))
            .unwrap()
            .contains("AGENTS.override.md")
    );
    assert_eq!(created.files.len(), 3);
    assert_eq!(
        git_out(&path, &["remote", "get-url", "origin"]).trim(),
        "git@git.example.org:alice/new-tool.git"
    );
}

#[test]
fn clone_keeps_existing_agent_files() {
    let root = tempfile::tempdir().unwrap();
    let upstream = root.path().join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    git_out(&upstream, &["init", "-q"]);
    std::fs::write(upstream.join("AGENTS.md"), "theirs\n").unwrap();
    std::fs::write(upstream.join(".gitignore"), "target").unwrap();
    git_out(&upstream, &["add", "."]);
    git_out(
        &upstream,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "init",
        ],
    );
    let projects = root.path().join("projects");
    let created = create::create(&request(
        &projects,
        "forks/upstream",
        Source::Clone(upstream.to_string_lossy().into_owned()),
    ))
    .unwrap();
    let path = projects.join("forks/upstream");
    assert_eq!(
        std::fs::read_to_string(path.join("AGENTS.md")).unwrap(),
        "theirs\n"
    );
    assert!(created.kept.contains(&"AGENTS.md".into()));
    assert_eq!(
        std::fs::read_to_string(path.join(".gitignore")).unwrap(),
        "target\nCLAUDE.local.md\nAGENTS.override.md\n"
    );
}

#[test]
fn refuses_bad_paths_and_existing_folders_and_cleans_up() {
    let root = tempfile::tempdir().unwrap();
    for bad in ["../escape", "/abs", "a/../b", ""] {
        assert!(
            matches!(
                create::create(&request(root.path(), bad, Source::Empty)),
                Err(CreateError::BadPath(_))
            ),
            "{bad}"
        );
    }
    std::fs::create_dir_all(root.path().join("taken")).unwrap();
    assert!(matches!(
        create::create(&request(root.path(), "taken", Source::Init)),
        Err(CreateError::Exists(_))
    ));
    let failed = create::create(&request(
        root.path(),
        "new group/broken",
        Source::Clone(
            root.path()
                .join("missing.git")
                .to_string_lossy()
                .into_owned(),
        ),
    ));
    assert!(failed.is_err());
    assert!(!root.path().join("new group").exists());
}
