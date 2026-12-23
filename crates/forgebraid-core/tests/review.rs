use std::path::{Path, PathBuf};
use std::process::Command;

use forgebraid_core::Config;
use forgebraid_core::agents::Agent;
use forgebraid_core::review::{self, Outcome, ReviewError, ReviewRequest, Target};

fn git_out(dir: &Path, args: &[&str]) {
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
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A reviewer stand-in: a shell script on Unix, a batch file on Windows.
fn fake_agent(dir: &Path, unix: &str, windows: &str) -> PathBuf {
    if cfg!(windows) {
        let path = dir.join("agent.cmd");
        std::fs::write(&path, format!("@echo off\r\n{windows}\r\n")).unwrap();
        return path;
    }
    let path = dir.join("agent");
    std::fs::write(&path, format!("#!/bin/sh\n{unix}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn project(root: &Path, remote: Option<&str>) -> PathBuf {
    let project = root.join("tool");
    std::fs::create_dir_all(&project).unwrap();
    git_out(&project, &["init", "-q"]);
    std::fs::write(project.join("a.txt"), "a").unwrap();
    git_out(&project, &["add", "."]);
    git_out(&project, &["commit", "-qm", "init"]);
    if let Some(url) = remote {
        git_out(&project, &["remote", "add", "origin", url]);
    }
    project
}

fn request(project: &Path, program: PathBuf, store: PathBuf) -> ReviewRequest {
    ReviewRequest {
        project: project.to_owned(),
        reviewer: Agent::ClaudeCode,
        target: Target::Uncommitted,
        series: None,
        program: Some(program),
        store,
        confirm_work: false,
        allow_extra_cycle: false,
    }
}

#[test]
fn stores_reports_and_limits_cycles() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), None);
    let args_file = root.path().join("args");
    let agent = fake_agent(
        root.path(),
        &format!(
            "printf '%s\\n' \"$@\" > {}; echo 'no findings'",
            args_file.display()
        ),
        &format!("echo %* > \"{}\"\r\necho no findings", args_file.display()),
    );
    let store = root.path().join("store");
    let request = request(&project, agent, store.clone());
    let config = Config::default();

    for cycle in 1..=3 {
        let record = review::run(&request, &config).unwrap();
        assert_eq!(record.cycle, cycle);
        assert_eq!(record.outcome, Outcome::Finished);
        assert_eq!(record.series, "main");
        assert!(
            std::fs::read_to_string(&record.report)
                .unwrap()
                .contains("no findings")
        );
    }
    let args = std::fs::read_to_string(&args_file).unwrap();
    assert!(args.contains("--print"));
    assert!(args.contains("Do not edit any file"));
    assert!(matches!(
        review::run(&request, &config),
        Err(ReviewError::TooManyCycles { cycles: 3, .. })
    ));
    let mut extra = request.clone();
    extra.allow_extra_cycle = true;
    assert_eq!(review::run(&extra, &config).unwrap().cycle, 4);
    let mut other = request.clone();
    other.series = Some("second".into());
    assert_eq!(review::run(&other, &config).unwrap().cycle, 1);
    assert_eq!(
        review::history(&store, &forgebraid_core::canonicalize(&project).unwrap()).len(),
        5
    );
}

#[test]
fn work_projects_need_confirmation_and_failures_are_recorded() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), Some("git@gitlab.example.com:corp/tool.git"));
    let agent = fake_agent(
        root.path(),
        "echo boom >&2; exit 3",
        "echo boom 1>&2\r\nexit /b 3",
    );
    let mut request = request(&project, agent, root.path().join("store"));
    let config = Config::default();
    assert!(matches!(
        review::run(&request, &config),
        Err(ReviewError::WorkNeedsConfirmation(_))
    ));
    request.confirm_work = true;
    let record = review::run(&request, &config).unwrap();
    assert_eq!(record.outcome, Outcome::Failed);
    assert!(
        std::fs::read_to_string(&record.report)
            .unwrap()
            .contains("boom")
    );
    request.target = Target::Commit("--upload-pack=x".into());
    assert!(matches!(
        review::run(&request, &config),
        Err(ReviewError::InvalidCommit(_))
    ));
}

#[test]
fn codex_review_arguments() {
    let args = review::argv(
        Agent::Codex,
        &Target::Commit("abc123".into()),
        Path::new("codex"),
        Path::new("/r/out.md"),
    );
    assert_eq!(
        args,
        [
            "codex",
            "exec",
            "-c",
            "sandbox_mode=\"read-only\"",
            "review",
            "--commit",
            "abc123",
            "-o",
            "/r/out.md"
        ]
    );
}

#[test]
fn the_reviewer_works_on_a_copy_without_project_agent_settings() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), None);
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    std::fs::write(project.join(".claude/settings.json"), "{}").unwrap();
    std::fs::write(project.join("a.txt"), "changed").unwrap();
    std::fs::write(project.join("new.txt"), "untracked").unwrap();
    let seen = root.path().join("seen");
    let agent = fake_agent(
        root.path(),
        &format!(
            "pwd > {seen}; cat a.txt new.txt >> {seen}; ls -a >> {seen}; echo vandal > a.txt; rm -rf .git; echo done",
            seen = seen.display()
        ),
        &format!(
            "cd > \"{seen}\"\r\ntype a.txt new.txt >> \"{seen}\"\r\ndir /a /b >> \"{seen}\"\r\necho vandal> a.txt\r\nrmdir /s /q .git\r\necho done",
            seen = seen.display()
        ),
    );
    let request = request(&project, agent, root.path().join("store"));
    let record = review::run(&request, &Config::default()).unwrap();
    assert_eq!(record.outcome, Outcome::Finished);
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(!seen.starts_with(&project.display().to_string()), "{seen}");
    assert!(
        seen.contains("changed") && seen.contains("untracked"),
        "{seen}"
    );
    assert!(!seen.contains(".claude"), "{seen}");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "changed"
    );
    assert!(project.join(".git").is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&record.report)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "reports are private");
    }
}

#[test]
fn a_subfolder_of_a_work_repository_needs_confirmation() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), Some("git@gitlab.example.com:corp/tool.git"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    let agent = fake_agent(root.path(), "echo ok", "echo ok");
    let request = request(&project.join("src"), agent, root.path().join("store"));
    assert!(matches!(
        review::run(&request, &Config::default()),
        Err(ReviewError::WorkNeedsConfirmation(_))
    ));
}

#[test]
fn branch_names_are_validated() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), None);
    let agent = fake_agent(root.path(), "echo ok", "echo ok");
    let mut request = request(&project, agent, root.path().join("store"));
    request.target = Target::Base("audit;notes".into());
    assert!(matches!(
        review::run(&request, &Config::default()),
        Err(ReviewError::InvalidCommit(_))
    ));
}

#[test]
#[cfg(unix)]
fn review_preserves_trailing_spaces_in_checkout_names() {
    let root = tempfile::tempdir().unwrap();
    let sibling = project(root.path(), None);
    let selected = root.path().join("tool ");
    std::fs::rename(sibling, &selected).unwrap();
    project(root.path(), Some("https://work.example/org/protected.git"));
    std::fs::write(selected.join("a.txt"), "chosen").unwrap();
    let agent = fake_agent(root.path(), "cat a.txt", "");
    let record = review::run(
        &request(&selected, agent, root.path().join("reports")),
        &Config::default(),
    )
    .unwrap();
    assert!(
        std::fs::read_to_string(record.report)
            .unwrap()
            .contains("chosen")
    );
}

#[test]
fn copy_preserves_staged_files_without_synthetic_setting_deletions() {
    let root = tempfile::tempdir().unwrap();
    let repo = project(root.path(), None);
    std::fs::create_dir(repo.join(".codex")).unwrap();
    std::fs::write(repo.join(".codex/config.toml"), "# private").unwrap();
    git_out(&repo, &["add", "."]);
    git_out(&repo, &["commit", "-qm", "settings"]);
    std::fs::write(repo.join("new.txt"), "add").unwrap();
    git_out(&repo, &["add", "new.txt"]);
    std::fs::write(repo.join("a.txt"), "edit").unwrap();
    git_out(&repo, &["config", "diff.noprefix", "true"]);
    git_out(&repo, &["config", "diff.external", "no-such-helper"]);
    git_out(&repo, &["config", "color.ui", "always"]);
    let agent = fake_agent(
        root.path(),
        "test ! -e .codex || exit 1\ngit diff HEAD --name-only",
        "if exist .codex exit /b 1\r\ngit diff HEAD --name-only",
    );
    let req = request(&repo, agent, root.path().join("store"));
    let record = review::run(&req, &Config::default()).unwrap();
    let report = std::fs::read_to_string(record.report).unwrap();
    assert_eq!(record.outcome, Outcome::Finished, "{report}");
    assert_eq!(report.lines().collect::<Vec<_>>(), ["a.txt", "new.txt"]);
}

#[test]
fn detached_head_and_local_base_are_resolved_in_the_source_checkout() {
    let root = tempfile::tempdir().unwrap();
    let repo = project(root.path(), None);
    git_out(&repo, &["checkout", "--detach", "-q"]);
    std::fs::write(repo.join("a.txt"), "edit").unwrap();
    git_out(&repo, &["commit", "-am", "detached"]);
    let agent = fake_agent(
        root.path(),
        "echo \"$2\"; git log -1 --format=%s",
        "echo %2\r\ngit log -1 --format=%%s",
    );
    let mut req = request(&repo, agent, root.path().join("store"));
    req.target = Target::Base("main".into());
    let record = review::run(&req, &Config::default()).unwrap();
    let report = std::fs::read_to_string(record.report).unwrap();
    assert_eq!(record.outcome, Outcome::Finished, "{report}");
    assert!(report.contains("detached"), "{report}");
    assert!(!report.contains("against main"), "{report}");
    assert!(report.contains("against "), "{report}");
}

#[test]
fn review_lock_is_released_by_closing_the_handle() {
    let root = tempfile::tempdir().unwrap();
    let repo = project(root.path(), None);
    let agent = fake_agent(root.path(), "echo ok", "echo ok");
    let req = request(&repo, agent, root.path().join("store"));
    let dir = review::store_for(&req.store, &forgebraid_core::canonicalize(&repo).unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let file = std::fs::File::create(dir.join(".lock")).unwrap();
    file.try_lock().unwrap();
    assert!(matches!(
        review::run(&req, &Config::default()),
        Err(ReviewError::Busy(_))
    ));
    drop(file);
    assert_eq!(
        review::run(&req, &Config::default()).unwrap().outcome,
        Outcome::Finished
    );
}
