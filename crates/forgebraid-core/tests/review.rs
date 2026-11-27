use std::os::unix::fs::PermissionsExt;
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

fn fake_agent(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("agent");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        review::history(&store, &std::fs::canonicalize(&project).unwrap()).len(),
        5
    );
}

#[test]
fn work_projects_need_confirmation_and_failures_are_recorded() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), Some("git@gitlab.example.com:corp/tool.git"));
    let agent = fake_agent(root.path(), "echo boom >&2; exit 3");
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
