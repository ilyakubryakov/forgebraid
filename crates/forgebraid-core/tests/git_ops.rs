use std::path::{Path, PathBuf};
use std::process::Command;

use forgebraid_core::Config;
use forgebraid_core::git;
use forgebraid_core::git_ops::{self, DiffScope, OpError, PushRequest};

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
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    git_out(path, &["init", "-q"]);
    git_out(path, &["config", "user.name", "Test User"]);
    git_out(path, &["config", "user.email", "test@example.invalid"]);
    git_out(path, &["config", "commit.gpgsign", "false"]);
}

fn commit_file(path: &Path, name: &str, text: &str) {
    std::fs::write(path.join(name), text).unwrap();
    git_out(path, &["add", name]);
    git_out(path, &["commit", "-q", "-m", name]);
}

struct Fixture {
    _root: tempfile::TempDir,
    bare: PathBuf,
    work: PathBuf,
}

fn with_remote(url_override: Option<&str>) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let bare = root.path().join("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    git_out(&bare, &["init", "-q", "--bare"]);
    let work = root.path().join("work");
    init(&work);
    commit_file(&work, "a.txt", "a\n");
    let url = url_override.map_or_else(|| bare.to_string_lossy().into_owned(), str::to_owned);
    git_out(&work, &["remote", "add", "origin", &url]);
    Fixture {
        _root: root,
        bare,
        work,
    }
}

#[test]
fn stage_commit_and_diff() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo with space");
    init(&repo);
    commit_file(&repo, "a.txt", "one\n");
    std::fs::write(repo.join("a.txt"), "two\n").unwrap();

    let unstaged = git_ops::diff(&repo, DiffScope::Unstaged).unwrap();
    assert!(unstaged.contains("+two"));
    assert!(matches!(
        git_ops::commit(&repo, "change"),
        Err(OpError::NothingStaged)
    ));

    git_ops::stage(&repo, &["a.txt".into()]).unwrap();
    assert!(
        git_ops::diff(&repo, DiffScope::Staged)
            .unwrap()
            .contains("+two")
    );
    assert!(matches!(
        git_ops::commit(&repo, "  \n"),
        Err(OpError::EmptyMessage)
    ));

    let head = git_ops::commit(&repo, "Change a\n\nBody with 'quotes' and $dollar").unwrap();
    assert_eq!(head.len(), 40);
    let message = git_out(&repo, &["log", "-1", "--format=%B"]);
    assert!(message.contains("Body with 'quotes' and $dollar"));
    assert!(git::status(&repo).unwrap().changes.is_clean());
}

#[test]
fn unstage_works_before_and_after_first_commit() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    init(&repo);
    std::fs::write(repo.join("new.txt"), "x").unwrap();
    git_ops::stage(&repo, &["new.txt".into()]).unwrap();
    git_ops::unstage(&repo, &["new.txt".into()]).unwrap();
    assert!(repo.join("new.txt").exists());
    assert_eq!(git::status(&repo).unwrap().changes.staged, 0);

    commit_file(&repo, "a.txt", "a");
    std::fs::write(repo.join("a.txt"), "b").unwrap();
    git_ops::stage(&repo, &["a.txt".into()]).unwrap();
    git_ops::unstage(&repo, &["a.txt".into()]).unwrap();
    let changes = git::status(&repo).unwrap().changes;
    assert_eq!((changes.staged, changes.unstaged), (0, 1));
}

#[test]
fn push_fetch_and_fast_forward_pull() {
    let fixture = with_remote(None);
    let config = Config::default();
    git_ops::push(
        &fixture.work,
        &config,
        &PushRequest {
            remote: "origin",
            branch: None,
            set_upstream: true,
            confirm_work: false,
        },
    )
    .unwrap();
    let pushed = git_out(&fixture.bare, &["rev-parse", "main"]);
    let local = git_out(&fixture.work, &["rev-parse", "HEAD"]);
    assert_eq!(pushed, local);

    let other = fixture.work.parent().unwrap().join("other");
    git_out(
        fixture.work.parent().unwrap(),
        &["clone", "-q", fixture.bare.to_str().unwrap(), "other"],
    );
    git_out(&other, &["config", "user.name", "Other"]);
    git_out(&other, &["config", "user.email", "other@example.invalid"]);
    commit_file(&other, "b.txt", "b\n");
    git_out(&other, &["push", "-q", "origin", "main"]);

    git_ops::fetch(&fixture.work, Some("origin")).unwrap();
    let status = git::status(&fixture.work).unwrap();
    assert_eq!((status.ahead, status.behind), (Some(0), Some(1)));
    git_ops::pull_ff_only(&fixture.work).unwrap();
    assert!(fixture.work.join("b.txt").exists());
}

#[test]
fn pull_refuses_to_merge_diverged_history() {
    let fixture = with_remote(None);
    let config = Config::default();
    let request = PushRequest {
        remote: "origin",
        branch: None,
        set_upstream: true,
        confirm_work: false,
    };
    git_ops::push(&fixture.work, &config, &request).unwrap();
    let parent = fixture.work.parent().unwrap();
    git_out(
        parent,
        &["clone", "-q", fixture.bare.to_str().unwrap(), "other"],
    );
    let other = parent.join("other");
    git_out(&other, &["config", "user.name", "Other"]);
    git_out(&other, &["config", "user.email", "other@example.invalid"]);
    commit_file(&other, "b.txt", "b\n");
    git_out(&other, &["push", "-q", "origin", "main"]);
    commit_file(&fixture.work, "c.txt", "c\n");
    let before = git_out(&fixture.work, &["rev-parse", "HEAD"]);

    git_ops::fetch(&fixture.work, None).unwrap();
    assert!(git_ops::pull_ff_only(&fixture.work).is_err());
    assert_eq!(git_out(&fixture.work, &["rev-parse", "HEAD"]), before);
}

#[test]
fn push_to_work_remote_needs_confirmation() {
    let fixture = with_remote(Some("git@gitlab.example.com:corp/service.git"));
    let config = Config {
        personal_remotes: vec!["git.example.org/alice".into()],
        ..Config::default()
    };
    let request = PushRequest {
        remote: "origin",
        branch: None,
        set_upstream: false,
        confirm_work: false,
    };
    let error = git_ops::push(&fixture.work, &config, &request).unwrap_err();
    assert!(matches!(error, OpError::WorkRemoteNeedsConfirmation { .. }));
    assert!(matches!(
        git_ops::push(
            &fixture.work,
            &config,
            &PushRequest {
                remote: "missing",
                ..request
            }
        ),
        Err(OpError::NoSuchRemote(_))
    ));
}

#[test]
fn push_checked_refuses_changed_destinations() {
    let fixture = with_remote(None);
    let config = Config::default();
    let confirmed = git_ops::push_destinations(&fixture.work, &config, "origin").unwrap();
    git_out(
        &fixture.work,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "git@gitlab.example.com:corp/x.git",
        ],
    );
    let request = PushRequest {
        remote: "origin",
        branch: None,
        set_upstream: false,
        confirm_work: true,
    };
    assert!(matches!(
        git_ops::push_checked(&fixture.work, &config, &request, &confirmed),
        Err(OpError::DestinationsChanged)
    ));
    let now = git_ops::push_destinations(&fixture.work, &config, "origin").unwrap();
    assert_eq!(now[0].url, "git@gitlab.example.com:corp/x.git");
}

#[test]
fn push_confirmed_pushes_exactly_the_confirmed_commit() {
    let fixture = with_remote(None);
    let config = Config::default();
    let confirmed = git_ops::push_destinations(&fixture.work, &config, "origin").unwrap();
    let head = git_out(&fixture.work, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let request = PushRequest {
        remote: "origin",
        branch: None,
        set_upstream: true,
        confirm_work: false,
    };
    git_ops::push_confirmed(&fixture.work, &config, &request, &confirmed, &head).unwrap();
    assert_eq!(git_out(&fixture.bare, &["rev-parse", "main"]).trim(), head);
    commit_file(&fixture.work, "later.txt", "x");
    assert!(matches!(
        git_ops::push_confirmed(&fixture.work, &config, &request, &confirmed, &head),
        Err(OpError::HeadChanged)
    ));
    assert_eq!(git_out(&fixture.bare, &["rev-parse", "main"]).trim(), head);
}
