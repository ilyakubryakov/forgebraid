use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = "reference_roots = []\npersonal_remotes = [\"git.example.org/alice\"]\n";
const WORK_URL: &str = "git@gitlab.example.com:corp/service.git";

fn isolated(command: &mut Command, home: &Path) {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", "/nonexistent");
}

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, CONFIG).unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        Self { dir, config }
    }

    fn base(&self) -> &Path {
        self.dir.path()
    }

    fn home(&self) -> PathBuf {
        self.base().join("home")
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        isolated(&mut command, &self.home());
        let output = command
            .arg("-C")
            .arg(dir)
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn repo(&self, name: &str) -> PathBuf {
        let path = self.base().join(name);
        std::fs::create_dir_all(&path).unwrap();
        self.git(&path, &["init", "-q"]);
        self.git(&path, &["config", "user.name", "Test User"]);
        self.git(&path, &["config", "user.email", "test@example.invalid"]);
        self.git(&path, &["config", "commit.gpgsign", "false"]);
        path
    }

    fn commit_file(&self, repo: &Path, name: &str, text: &str) {
        std::fs::write(repo.join(name), text).unwrap();
        self.git(repo, &["add", "--", name]);
        self.git(repo, &["commit", "-q", "-m", name]);
    }

    fn bare(&self, relative: &str) -> PathBuf {
        let path = self.base().join("hosts").join(relative);
        std::fs::create_dir_all(&path).unwrap();
        self.git(&path, &["init", "-q", "--bare"]);
        path
    }

    /// An ssh stand-in that serves `host:path` from `<base>/hosts/path`, so a remote
    /// with a hosted (work) URL can be pushed to without the network.
    fn fake_ssh(&self, repo: &Path) {
        let script = self.base().join("fake-ssh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor last; do :; done\ncd '{}' && exec sh -c \"$last\"\n",
                self.base().join("hosts").display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let command = script.to_str().unwrap().replace('\\', "/");
        self.git(repo, &["config", "core.sshCommand", &command]);
    }

    fn fbraid(&self, repo: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fbraid"));
        isolated(&mut command, &self.home());
        command
            .arg("--config")
            .arg(&self.config)
            .arg("git")
            .arg("--project")
            .arg(repo)
            .args(args)
            .output()
            .expect("fbraid runs")
    }

    fn head(&self, repo: &Path) -> String {
        self.git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn staged(&self, repo: &Path) -> Vec<String> {
        self.git(repo, &["diff", "--cached", "--name-only", "-z"])
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn failed(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "expected failure, stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn commit_message_with_newlines_and_quotes_is_kept_verbatim() {
    let fixture = Fixture::new();
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "a.txt", "a\n");
    std::fs::write(repo.join("a.txt"), "b\n").unwrap();
    ok(&fixture.fbraid(&repo, &["stage", "a.txt"]));

    let message = "Subject with \"double\" and 'single' quotes, $HOME and `ticks`\n\n\
                   Body line one\n# not a comment\n-- dashes --\n";
    let stdout = ok(&fixture.fbraid(&repo, &["commit", "--message", message]));
    assert_eq!(stdout.trim(), fixture.head(&repo));
    assert_eq!(
        fixture.git(&repo, &["log", "-1", "--format=%B"]).trim_end(),
        message.trim_end()
    );
}

#[test]
fn commit_with_nothing_staged_is_refused() {
    let fixture = Fixture::new();
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "a.txt", "a\n");
    std::fs::write(repo.join("a.txt"), "changed but not staged\n").unwrap();
    let before = fixture.head(&repo);

    let stderr = failed(&fixture.fbraid(&repo, &["commit", "-m", "nothing"]));
    assert!(stderr.contains("nothing is staged"), "{stderr}");
    assert_eq!(fixture.head(&repo), before);
}

#[test]
fn commit_in_empty_repository_with_nothing_staged_is_refused() {
    let fixture = Fixture::new();
    let repo = fixture.repo("empty");
    let stderr = failed(&fixture.fbraid(&repo, &["commit", "-m", "first"]));
    assert!(stderr.contains("nothing is staged"), "{stderr}");
}

#[test]
fn blank_commit_message_is_refused() {
    let fixture = Fixture::new();
    let repo = fixture.repo("tool");
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    ok(&fixture.fbraid(&repo, &["stage", "a.txt"]));
    let stderr = failed(&fixture.fbraid(&repo, &["commit", "-m", " \n\t"]));
    assert!(stderr.contains("commit message is empty"), "{stderr}");
}

#[test]
fn stage_and_unstage_path_with_spaces_and_unicode() {
    let fixture = Fixture::new();
    let repo = fixture.repo("repo with space");
    fixture.commit_file(&repo, "base.txt", "x\n");
    std::fs::create_dir_all(repo.join("sub dir")).unwrap();
    std::fs::write(repo.join("sub dir/file ✓ name.txt"), "x\n").unwrap();
    std::fs::write(repo.join("-leading-dash.txt"), "x\n").unwrap();

    ok(&fixture.fbraid(
        &repo,
        &[
            "stage",
            "--",
            "sub dir/file ✓ name.txt",
            "-leading-dash.txt",
        ],
    ));
    let mut staged = fixture.staged(&repo);
    staged.sort();
    assert_eq!(staged, ["-leading-dash.txt", "sub dir/file ✓ name.txt"]);

    ok(&fixture.fbraid(&repo, &["unstage", "sub dir/file ✓ name.txt"]));
    assert_eq!(fixture.staged(&repo), ["-leading-dash.txt"]);
    assert!(repo.join("sub dir/file ✓ name.txt").exists());
}

#[test]
fn stage_takes_paths_literally() {
    let fixture = Fixture::new();
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "base.txt", "x\n");
    std::fs::write(repo.join("[x].txt"), "x\n").unwrap();
    std::fs::write(repo.join("x.txt"), "x\n").unwrap();
    std::fs::write(repo.join("other.txt"), "x\n").unwrap();

    ok(&fixture.fbraid(&repo, &["stage", "[x].txt"]));
    assert_eq!(fixture.staged(&repo), ["[x].txt"]);

    let output = fixture.fbraid(&repo, &["stage", ":!base.txt"]);
    assert!(!output.status.success());
    assert_eq!(fixture.staged(&repo), ["[x].txt"]);
}

#[test]
fn unstage_in_empty_repository() {
    let fixture = Fixture::new();
    let repo = fixture.repo("empty");
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    ok(&fixture.fbraid(&repo, &["stage", "a.txt", "b.txt"]));

    ok(&fixture.fbraid(&repo, &["unstage", "a.txt"]));
    assert_eq!(fixture.staged(&repo), ["b.txt"]);
    assert!(repo.join("a.txt").exists());
}

#[test]
fn unstage_in_empty_repository_after_editing_the_staged_file() {
    let fixture = Fixture::new();
    let repo = fixture.repo("empty");
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    ok(&fixture.fbraid(&repo, &["stage", "a.txt"]));
    std::fs::write(repo.join("a.txt"), "edited\n").unwrap();

    ok(&fixture.fbraid(&repo, &["unstage", "a.txt"]));
    assert!(fixture.staged(&repo).is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "edited\n"
    );
}

#[test]
fn unstage_of_unstaged_path_behaves_the_same_before_and_after_first_commit() {
    let fixture = Fixture::new();
    let committed = fixture.repo("committed");
    fixture.commit_file(&committed, "base.txt", "x\n");
    std::fs::write(committed.join("new.txt"), "x\n").unwrap();
    ok(&fixture.fbraid(&committed, &["unstage", "new.txt"]));

    let empty = fixture.repo("empty");
    std::fs::write(empty.join("new.txt"), "x\n").unwrap();
    ok(&fixture.fbraid(&empty, &["unstage", "new.txt"]));
}

#[test]
fn diff_shows_unstaged_and_staged_separately() {
    let fixture = Fixture::new();
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "a.txt", "one\n");
    fixture.commit_file(&repo, "b.txt", "one\n");
    std::fs::write(repo.join("a.txt"), "staged change\n").unwrap();
    ok(&fixture.fbraid(&repo, &["stage", "a.txt"]));
    std::fs::write(repo.join("b.txt"), "unstaged change\n").unwrap();

    let unstaged = ok(&fixture.fbraid(&repo, &["diff"]));
    assert!(unstaged.contains("+unstaged change"), "{unstaged}");
    assert!(!unstaged.contains("staged change\n+") && !unstaged.contains("+staged change"));
    let staged = ok(&fixture.fbraid(&repo, &["diff", "--staged"]));
    assert!(staged.contains("+staged change"), "{staged}");
    assert!(!staged.contains("unstaged"), "{staged}");
    assert!(!staged.contains('\u{1b}'), "colour codes in {staged}");
}

#[test]
fn push_to_work_remote_needs_confirm_work() {
    let fixture = Fixture::new();
    let bare = fixture.bare("corp/service.git");
    let repo = fixture.repo("service");
    fixture.commit_file(&repo, "a.txt", "a\n");
    fixture.git(&repo, &["remote", "add", "origin", WORK_URL]);
    fixture.fake_ssh(&repo);

    let stderr = failed(&fixture.fbraid(&repo, &["push"]));
    assert!(stderr.contains("work remote"), "{stderr}");
    assert!(stderr.contains("gitlab.example.com"), "{stderr}");
    assert!(fixture.git(&bare, &["for-each-ref"]).is_empty());

    ok(&fixture.fbraid(&repo, &["push", "--confirm-work", "--set-upstream"]));
    assert_eq!(
        fixture.git(&bare, &["rev-parse", "refs/heads/main"]).trim(),
        fixture.head(&repo)
    );
    assert_eq!(
        fixture
            .git(&repo, &["rev-parse", "--abbrev-ref", "main@{upstream}"])
            .trim(),
        "origin/main"
    );
}

#[test]
fn push_url_to_work_host_needs_confirm_work() {
    let fixture = Fixture::new();
    let bare = fixture.bare("corp/service.git");
    let repo = fixture.repo("service");
    fixture.commit_file(&repo, "a.txt", "a\n");
    fixture.git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "ssh://git@git.example.org/alice/service.git",
        ],
    );
    fixture.git(&repo, &["remote", "set-url", "--push", "origin", WORK_URL]);
    fixture.fake_ssh(&repo);

    let stderr = failed(&fixture.fbraid(&repo, &["push"]));
    assert!(stderr.contains("work remote"), "{stderr}");
    assert!(fixture.git(&bare, &["for-each-ref"]).is_empty());
}

#[test]
fn push_to_unknown_remote_or_detached_head_fails() {
    let fixture = Fixture::new();
    let bare = fixture.bare("local.git");
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "a.txt", "a\n");
    fixture.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);

    let stderr = failed(&fixture.fbraid(&repo, &["push", "--remote", "nope"]));
    assert!(stderr.contains("remote nope does not exist"), "{stderr}");

    fixture.git(&repo, &["checkout", "-q", "--detach"]);
    let stderr = failed(&fixture.fbraid(&repo, &["push"]));
    assert!(stderr.contains("detached"), "{stderr}");

    ok(&fixture.fbraid(&repo, &["push", "--branch", "main"]));
    assert_eq!(
        fixture.git(&bare, &["rev-parse", "refs/heads/main"]).trim(),
        fixture.head(&repo)
    );
}

#[test]
fn fetch_and_pull_fast_forward_then_refuse_diverged_history() {
    let fixture = Fixture::new();
    let bare = fixture.bare("local.git");
    let repo = fixture.repo("tool");
    fixture.commit_file(&repo, "a.txt", "a\n");
    fixture.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    ok(&fixture.fbraid(&repo, &["push", "--set-upstream"]));

    let other = fixture.base().join("other");
    fixture.git(
        fixture.base(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    fixture.git(&other, &["config", "user.name", "Other User"]);
    fixture.git(&other, &["config", "user.email", "other@example.invalid"]);
    fixture.commit_file(&other, "theirs.txt", "1\n");
    fixture.git(&other, &["push", "-q"]);

    ok(&fixture.fbraid(&repo, &["fetch", "--remote", "origin"]));
    assert_eq!(
        fixture.git(&repo, &["rev-parse", "origin/main"]).trim(),
        fixture.head(&other)
    );
    ok(&fixture.fbraid(&repo, &["pull"]));
    assert_eq!(fixture.head(&repo), fixture.head(&other));

    fixture.commit_file(&other, "theirs2.txt", "2\n");
    fixture.git(&other, &["push", "-q"]);
    fixture.commit_file(&repo, "mine.txt", "m\n");
    let mine = fixture.head(&repo);

    ok(&fixture.fbraid(&repo, &["fetch"]));
    let stderr = failed(&fixture.fbraid(&repo, &["pull"]));
    assert!(stderr.to_lowercase().contains("fast-forward"), "{stderr}");
    assert_eq!(fixture.head(&repo), mine);
    assert!(fixture.git(&repo, &["status", "--porcelain"]).is_empty());
    assert!(!repo.join(".git/MERGE_HEAD").exists());
}

#[test]
fn not_a_repository_fails_cleanly() {
    let fixture = Fixture::new();
    let plain = fixture.base().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let stderr = failed(&fixture.fbraid(&plain, &["commit", "-m", "x"]));
    assert!(stderr.contains("not a git repository"), "{stderr}");
}
