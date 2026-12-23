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
        claude_home: None,
    }
}

fn memory_dir(claude_home: &Path, project: &Path) -> std::path::PathBuf {
    claude_home
        .join("projects")
        .join(forgebraid_core::hub::claude::slug(project))
        .join("memory")
}

#[test]
fn creates_the_claude_memory_folder_under_the_given_home() {
    let base = tempfile::tempdir().unwrap();
    let base = forgebraid_core::canonicalize(base.path()).unwrap();
    let projects = base.join("projects");
    let claude_home = base.join("home/.claude");
    let mut new = request(&projects, "group/tool", Source::Empty);
    new.claude_home = Some(claude_home.clone());
    let created = create::create(&new).unwrap();
    let memory = memory_dir(&claude_home, &projects.join("group/tool"));
    assert_eq!(created.agent_data, [memory.join("MEMORY.md")]);
    assert_eq!(
        std::fs::read_to_string(memory.join("MEMORY.md")).unwrap(),
        "# Memory\n"
    );

    let mut codex_only = request(&projects, "group/other", Source::Empty);
    codex_only.agents = vec![Agent::Codex];
    codex_only.claude_home = Some(claude_home.clone());
    assert!(create::create(&codex_only).unwrap().agent_data.is_empty());
    assert!(!memory_dir(&claude_home, &projects.join("group/other")).exists());
}

#[test]
fn keeps_an_existing_memory_folder() {
    let base = tempfile::tempdir().unwrap();
    let base = forgebraid_core::canonicalize(base.path()).unwrap();
    let projects = base.join("projects");
    let claude_home = base.join("claude");
    let memory = memory_dir(&claude_home, &projects.join("tool"));
    std::fs::create_dir_all(&memory).unwrap();
    std::fs::write(memory.join("MEMORY.md"), "- [Old](old.md)\n").unwrap();
    let mut new = request(&projects, "tool", Source::Empty);
    new.claude_home = Some(claude_home);
    let created = create::create(&new).unwrap();
    assert!(created.agent_data.is_empty());
    assert!(created.kept.contains(&memory));
    assert_eq!(
        std::fs::read_to_string(memory.join("MEMORY.md")).unwrap(),
        "- [Old](old.md)\n"
    );
}

#[test]
fn dry_run_lists_everything_and_creates_nothing() {
    let base = tempfile::tempdir().unwrap();
    let base = forgebraid_core::canonicalize(base.path()).unwrap();
    let projects = base.join("projects");
    let claude_home = base.join("claude");
    let mut new = request(&projects, "group/tool", Source::Init);
    new.claude_home = Some(claude_home.clone());
    new.remote = Some("git@git.example.org:alice/tool.git".into());
    let plan = create::plan(&new).unwrap();
    let path = projects.join("group/tool");
    let memory = memory_dir(&claude_home, &path);
    assert_eq!(plan.path, path);
    assert_eq!(plan.git.len(), 2);
    assert!(plan.folders.contains(&projects));
    assert!(plan.folders.contains(&path));
    assert!(plan.folders.contains(&memory));
    for file in ["AGENTS.md", "CLAUDE.md", ".gitignore"] {
        assert!(plan.files.contains(&path.join(file)), "{file}");
    }
    assert!(plan.files.contains(&memory.join("MEMORY.md")));
    assert!(!projects.exists());
    assert!(!claude_home.exists());
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);

    assert!(matches!(
        create::plan(&request(&projects, "../escape", Source::Empty)),
        Err(CreateError::BadPath(_))
    ));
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
    // Git for Windows checks text files out with CRLF unless the user changed that.
    assert_eq!(
        std::fs::read_to_string(path.join("AGENTS.md"))
            .unwrap()
            .replace("\r\n", "\n"),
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

#[test]
fn clone_and_remote_keeps_origin_and_adds_publish() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    git_out(&source, &["init", "-q"]);
    let mut new = request(root.path(), "copy", Source::Clone("source".into()));
    let publish = "https://git.example.org/team/copy.git";
    new.remote = Some(publish.into());
    let plan = create::plan(&new).unwrap();
    assert_eq!(plan.git[1], format!("remote add publish {publish}"));
    let created = create::create(&new).unwrap();
    let origin = git_out(&created.path, &["remote", "get-url", "origin"]);
    assert_eq!(
        forgebraid_core::canonicalize(origin.trim()).unwrap(),
        forgebraid_core::canonicalize(&source).unwrap()
    );
    assert_eq!(
        git_out(&created.path, &["remote", "get-url", "publish"]).trim(),
        publish
    );
}

#[cfg(unix)]
#[test]
fn clone_refuses_an_ignore_link_to_an_unrelated_file() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    git_out(&source, &["init", "-q"]);
    let outside = root.path().join("elsewhere");
    std::fs::write(&outside, "untouched").unwrap();
    std::os::unix::fs::symlink(&outside, source.join(".gitignore")).unwrap();
    git_out(&source, &["add", "--", ".gitignore"]);
    git_out(
        &source,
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
    let new = request(
        root.path(),
        "copy",
        Source::Clone(source.to_string_lossy().into_owned()),
    );
    assert!(matches!(create::create(&new), Err(CreateError::Io { .. })));
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "untouched");
    assert!(!root.path().join("copy").exists());
}
