mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use forgebraid_core::discovery::Marker;
use forgebraid_core::git::{CheckoutKind, GitState};
use forgebraid_core::remote::{Ownership, RemoteLocation};
use forgebraid_core::{Catalogue, Config, Project, ScanOptions, scan};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test User",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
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
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn init(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    git(path, &["init", "-q"]);
}

fn repo(path: &Path) {
    init(path);
    write(&path.join("README.md"), "test\n");
    git(path, &["add", "README.md"]);
    git(path, &["commit", "-q", "-m", "init"]);
}

fn commit(path: &Path, file: &str) {
    write(&path.join(file), file);
    git(path, &["add", file]);
    git(path, &["commit", "-q", "-m", file]);
}

fn config() -> Config {
    Config {
        personal_remotes: vec!["git.example.org/alice".into()],
        ..Config::default()
    }
}

fn catalogue(root: &Path) -> Catalogue {
    scan(root, &config(), &ScanOptions::default()).unwrap()
}

fn names(catalogue: &Catalogue) -> Vec<String> {
    catalogue
        .projects
        .iter()
        .map(|project| project.relative.to_string_lossy().replace('\\', "/"))
        .collect()
}

fn find<'a>(catalogue: &'a Catalogue, relative: &str) -> &'a Project {
    catalogue
        .projects
        .iter()
        .find(|project| project.relative == Path::new(relative))
        .unwrap_or_else(|| panic!("{relative} not in {:?}", names(catalogue)))
}

fn git_state<'a>(catalogue: &'a Catalogue, relative: &str) -> &'a GitState {
    let state = find(catalogue, relative).git.as_ref().unwrap();
    assert!(state.errors.is_empty(), "{relative}: {:?}", state.errors);
    state
}

#[test]
fn paths_with_spaces_and_unicode() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("root with space");
    let project = base.join("группа проектов/проект ✓ 名前");
    repo(&project);
    write(&project.join("файл с пробелом.txt"), "x");
    write(&project.join("README.md"), "changed\n");

    let catalogue = catalogue(&base);
    assert_eq!(names(&catalogue), ["группа проектов/проект ✓ 名前"]);
    let found = &catalogue.projects[0];
    assert_eq!(found.group.as_deref(), Some(Path::new("группа проектов")));
    assert_eq!(found.path, forgebraid_core::canonicalize(&project).unwrap());
    let status = git_state(&catalogue, "группа проектов/проект ✓ 名前")
        .status
        .as_ref()
        .unwrap();
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.changes.untracked, 1);
    assert_eq!(status.changes.unstaged, 1);
}

#[cfg(unix)]
#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "APFS refuses file names that are not valid UTF-8"
)]
fn non_utf8_directory_name_is_scanned() {
    use std::os::unix::ffi::OsStrExt;
    let root = tempfile::tempdir().unwrap();
    let name = std::ffi::OsStr::from_bytes(b"bad\xffname");
    let project = root.path().join(name);
    repo(&project);

    let catalogue = catalogue(root.path());
    assert_eq!(catalogue.projects.len(), 1);
    assert_eq!(catalogue.projects[0].relative, PathBuf::from(name));
    assert!(catalogue.projects[0].git.is_some());
}

#[test]
fn empty_repository_without_commits() {
    let root = tempfile::tempdir().unwrap();
    init(&root.path().join("fresh"));
    write(&root.path().join("fresh/new.txt"), "x");

    let catalogue = catalogue(root.path());
    let state = git_state(&catalogue, "fresh");
    assert_eq!(state.checkout, CheckoutKind::Repository);
    let status = state.status.as_ref().unwrap();
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.head, None);
    assert_eq!(status.upstream, None);
    assert_eq!(status.changes.untracked, 1);
    assert!(state.remotes.is_empty());
    assert_eq!(find(&catalogue, "fresh").ownership, Some(Ownership::Local));
}

#[test]
fn detached_head_has_no_branch_but_has_head() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool);
    commit(&tool, "second.txt");
    let first = git(&tool, &["rev-parse", "HEAD~1"]);
    git(&tool, &["checkout", "-q", "--detach", &first]);

    let catalogue = catalogue(root.path());
    let status = git_state(&catalogue, "tool").status.as_ref().unwrap();
    assert_eq!(status.branch, None);
    assert_eq!(status.head.as_deref(), Some(first.as_str()));
    assert!(status.changes.is_clean());
}

fn ahead_behind_fixture(root: &Path) -> PathBuf {
    let bare = root.join("remotes/tool.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);

    let tool = root.join("projects/tool");
    repo(&tool);
    git(&tool, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&tool, &["push", "-q", "-u", "origin", "main"]);

    let other = root.join("other");
    git(
        root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    commit(&other, "theirs-1.txt");
    commit(&other, "theirs-2.txt");
    git(&other, &["push", "-q", "origin", "main"]);

    git(&tool, &["fetch", "-q", "origin"]);
    commit(&tool, "mine.txt");
    root.join("projects")
}

#[test]
fn upstream_ahead_and_behind_local_bare_remote() {
    let root = tempfile::tempdir().unwrap();
    let projects = ahead_behind_fixture(root.path());

    let catalogue = catalogue(&projects);
    let project = find(&catalogue, "tool");
    let state = git_state(&catalogue, "tool");
    let status = state.status.as_ref().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (Some(1), Some(2)));
    assert_eq!(state.remotes.len(), 1);
    assert!(matches!(
        state.remotes[0].location,
        RemoteLocation::Local { .. }
    ));
    assert_eq!(project.ownership, Some(Ownership::Local));
}

#[test]
fn upstream_that_was_deleted_keeps_upstream_without_counts() {
    let root = tempfile::tempdir().unwrap();
    let projects = ahead_behind_fixture(root.path());
    let tool = projects.join("tool");
    git(&tool, &["update-ref", "-d", "refs/remotes/origin/main"]);

    let catalogue = catalogue(&projects);
    let status = git_state(&catalogue, "tool").status.as_ref().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (None, None));
}

#[test]
fn submodule_is_nested_project() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("sources/library");
    repo(&library);
    let projects = root.path().join("projects");
    let app = projects.join("app");
    repo(&app);
    git(
        &app,
        &[
            "submodule",
            "add",
            "-q",
            library.to_str().unwrap(),
            "deps/library",
        ],
    );
    git(&app, &["commit", "-q", "-m", "add submodule"]);
    write(
        &app.join("deps/library/README.md"),
        "dirty inside submodule\n",
    );

    let catalogue = catalogue(&projects);
    assert_eq!(names(&catalogue), ["app", "app/deps/library"]);
    let submodule = find(&catalogue, "app/deps/library");
    assert_eq!(submodule.nested_in.as_deref(), Some(Path::new("app")));
    assert_eq!(submodule.group, None);
    assert!(submodule.markers.contains(&Marker::Git));
    let sub_state = git_state(&catalogue, "app/deps/library");
    assert_eq!(sub_state.status.as_ref().unwrap().changes.unstaged, 1);

    let app_status = git_state(&catalogue, "app").status.as_ref().unwrap();
    assert!(
        app_status.changes.is_clean(),
        "dirty submodule content is ignored by the parent: {app_status:?}"
    );
}

#[test]
fn submodule_is_not_reported_as_linked_worktree() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("sources/library");
    repo(&library);
    let projects = root.path().join("projects");
    let app = projects.join("app");
    repo(&app);
    git(
        &app,
        &[
            "submodule",
            "add",
            "-q",
            library.to_str().unwrap(),
            "deps/library",
        ],
    );

    let catalogue = catalogue(&projects);
    let checkout = git_state(&catalogue, "app/deps/library").checkout;
    assert_eq!(checkout, CheckoutKind::Submodule);
}

#[test]
fn symlinked_directories_are_not_followed() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside/real");
    repo(&outside);
    write(&root.path().join("outside/loose/Cargo.toml"), "x");
    let projects = root.path().join("projects");
    repo(&projects.join("tool"));
    support::symlink(&outside, projects.join("link-to-repo")).unwrap();
    support::symlink(root.path().join("outside"), projects.join("link-to-group")).unwrap();
    support::symlink(&projects, projects.join("loop")).unwrap();
    support::symlink(&projects, projects.join("tool/loop")).unwrap();

    let catalogue = catalogue(&projects);
    assert_eq!(names(&catalogue), ["tool"]);
    assert!(catalogue.unreadable.is_empty());
}

#[test]
fn symlinked_root_is_resolved() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    repo(&real.join("tool"));
    let link = root.path().join("link");
    support::symlink(&real, &link).unwrap();

    let catalogue = catalogue(&link);
    assert_eq!(
        catalogue.root,
        forgebraid_core::canonicalize(&real).unwrap()
    );
    assert_eq!(names(&catalogue), ["tool"]);
}

#[cfg(unix)]
struct RestoreMode(PathBuf);

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
fn lock(dir: &Path) -> Option<RestoreMode> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let guard = RestoreMode(dir.to_owned());
    if std::fs::read_dir(dir).is_ok() {
        eprintln!("skipped: permissions are not enforced for this user");
        return None;
    }
    Some(guard)
}

#[cfg(unix)]
#[test]
fn unreadable_directory_is_reported_and_scan_continues() {
    let root = tempfile::tempdir().unwrap();
    repo(&root.path().join("tool"));
    write(&root.path().join("locked/inner/Cargo.toml"), "x");
    let locked = root.path().join("locked");
    let Some(_guard) = lock(&locked) else {
        return;
    };

    let catalogue = catalogue(root.path());
    assert_eq!(names(&catalogue), ["tool"]);
    assert_eq!(
        catalogue.unreadable,
        [forgebraid_core::canonicalize(root.path())
            .unwrap()
            .join("locked")]
    );
}

#[cfg(unix)]
#[test]
fn unreadable_git_directory_reports_errors_not_panics() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool);
    let Some(_guard) = lock(&tool.join(".git")) else {
        return;
    };

    let catalogue = catalogue(root.path());
    let project = find(&catalogue, "tool");
    let state = project.git.as_ref().unwrap();
    assert!(state.status.is_none());
    assert!(!state.errors.is_empty());
}

#[test]
fn broken_gitdir_file_reports_errors() {
    let root = tempfile::tempdir().unwrap();
    write(
        &root.path().join("orphan/.git"),
        "gitdir: /nonexistent/worktrees/orphan\n",
    );

    let catalogue = catalogue(root.path());
    let state = find(&catalogue, "orphan").git.as_ref().unwrap();
    assert_eq!(state.checkout, CheckoutKind::Gitfile);
    assert!(state.status.is_none());
    assert!(!state.errors.is_empty());
}

#[test]
fn renamed_files_count_once_and_do_not_shift_records() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool);
    commit(&tool, "old name.txt");
    commit(&tool, "другой.txt");
    git(&tool, &["mv", "old name.txt", "new name ✓.txt"]);
    // `?` cannot be in a Windows file name; `!` starts an ignored-file line instead.
    let lookalike = if cfg!(windows) {
        "! looks like ignored.txt"
    } else {
        "? looks like untracked.txt"
    };
    git(&tool, &["mv", "другой.txt", lookalike]);
    write(&tool.join("README.md"), "modified\n");
    write(&tool.join("fresh.txt"), "x");

    let catalogue = catalogue(root.path());
    let changes = &git_state(&catalogue, "tool")
        .status
        .as_ref()
        .unwrap()
        .changes;
    assert_eq!(changes.staged, 2);
    assert_eq!(changes.unstaged, 1);
    assert_eq!(changes.untracked, 1);
    assert_eq!(changes.conflicted, 0);
}

#[test]
fn merge_conflict_is_counted() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool);
    git(&tool, &["checkout", "-q", "-b", "side"]);
    write(&tool.join("README.md"), "side\n");
    git(&tool, &["commit", "-q", "-am", "side"]);
    git(&tool, &["checkout", "-q", "main"]);
    write(&tool.join("README.md"), "main\n");
    git(&tool, &["commit", "-q", "-am", "main"]);
    let _ = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(&tool)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(["merge", "-q", "side"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();

    let catalogue = catalogue(root.path());
    let changes = &git_state(&catalogue, "tool")
        .status
        .as_ref()
        .unwrap()
        .changes;
    assert_eq!(changes.conflicted, 1);
}

#[test]
fn missing_root_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("does-not-exist");
    let error = scan(&missing, &config(), &ScanOptions::default()).unwrap_err();
    assert!(error.to_string().contains("does-not-exist"), "{error}");
}

#[test]
fn root_that_is_a_file_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file.txt");
    write(&file, "x");
    let error = scan(&file, &config(), &ScanOptions::default()).unwrap_err();
    assert!(error.to_string().contains("not a directory"), "{error}");
}

#[test]
fn root_itself_is_not_listed_even_if_it_is_a_repository() {
    let root = tempfile::tempdir().unwrap();
    repo(root.path());
    repo(&root.path().join("inner"));
    let catalogue = catalogue(root.path());
    assert_eq!(names(&catalogue), ["inner"]);
    assert_eq!(catalogue.projects[0].nested_in, None);
}

#[test]
fn personal_remotes_decide_ownership_and_work_wins() {
    let root = tempfile::tempdir().unwrap();
    let mine = root.path().join("mine");
    repo(&mine);
    git(
        &mine,
        &[
            "remote",
            "add",
            "origin",
            "ssh://git@git.example.org/alice/mine.git",
        ],
    );
    let lookalike = root.path().join("lookalike");
    repo(&lookalike);
    git(
        &lookalike,
        &[
            "remote",
            "add",
            "origin",
            "git@git.example.org:alicecorp/x.git",
        ],
    );
    let mixed = root.path().join("mixed");
    repo(&mixed);
    git(
        &mixed,
        &[
            "remote",
            "add",
            "origin",
            "https://git.example.org/alice/mixed",
        ],
    );
    git(
        &mixed,
        &[
            "remote",
            "add",
            "corp",
            "git@gitlab.example.com:corp/mixed.git",
        ],
    );

    let catalogue = catalogue(root.path());
    assert_eq!(
        find(&catalogue, "mine").ownership,
        Some(Ownership::Personal)
    );
    assert_eq!(
        find(&catalogue, "lookalike").ownership,
        Some(Ownership::Work)
    );
    assert_eq!(find(&catalogue, "mixed").ownership, Some(Ownership::Work));
    assert_eq!(git_state(&catalogue, "mixed").remotes.len(), 2);
}
