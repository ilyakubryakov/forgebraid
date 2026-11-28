mod support;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use forgebraid_core::selfbuild::{self, BuildError, Builder, UpdateError};

fn fake_source(dir: &Path) {
    std::fs::create_dir_all(dir.join("crates/forgebraid-core")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(dir.join("crates/forgebraid-core/Cargo.toml"), "").unwrap();
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake cargo that "builds" both binaries by copying a template that either answers
/// `--version` or fails.
#[cfg(unix)]
fn fake_cargo(dir: &Path, healthy: bool, fail_tests: bool) -> PathBuf {
    let cargo = dir.join("cargo");
    let binary = dir.join("binary-template");
    script(
        &binary,
        if healthy {
            "echo fbraid 0.1.0"
        } else {
            "exit 3"
        },
    );
    script(
        &cargo,
        &format!(
            r#"target=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--target-dir" ]; then target="$2"; shift; fi
  if [ "$1" = "test" ] && [ "{fail}" = "yes" ]; then echo "test failed" >&2; exit 101; fi
  shift
done
mkdir -p "$target/release"
cp "{binary}" "$target/release/fbraid"
cp "{binary}" "$target/release/forgebraid"
"#,
            fail = if fail_tests { "yes" } else { "no" },
            binary = binary.display()
        ),
    );
    cargo
}

/// On Windows the fake cargo is a batch file, and the template binaries are real
/// programs: cargo itself answers `--version`, `whoami` refuses the flag.
#[cfg(windows)]
fn fake_cargo(dir: &Path, healthy: bool, fail_tests: bool) -> PathBuf {
    let cargo = dir.join("cargo.cmd");
    let binary = dir.join("binary-template.exe");
    let source = if healthy {
        PathBuf::from(env!("CARGO"))
    } else {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\whoami.exe")
    };
    std::fs::copy(source, &binary).unwrap();
    std::fs::write(
        &cargo,
        format!(
            "@echo off\r\n\
             setlocal\r\n\
             set \"target=\"\r\n\
             :loop\r\n\
             if \"%~1\"==\"\" goto done\r\n\
             if \"%~1\"==\"--target-dir\" set \"target=%~2\"\r\n\
             if \"%~1\"==\"test\" if \"{fail}\"==\"yes\" (\r\n\
             echo test failed 1>&2\r\n\
             exit /b 101\r\n\
             )\r\n\
             shift\r\n\
             goto loop\r\n\
             :done\r\n\
             mkdir \"%target%\\release\" 2>nul\r\n\
             copy /y \"{binary}\" \"%target%\\release\\fbraid.exe\" >nul\r\n\
             copy /y \"{binary}\" \"%target%\\release\\forgebraid.exe\" >nul\r\n\
             exit /b 0\r\n",
            fail = if fail_tests { "yes" } else { "no" },
            binary = binary.display()
        ),
    )
    .unwrap();
    cargo
}

fn builder(root: &Path, cargo: PathBuf) -> Builder {
    let source = root.join("source");
    fake_source(&source);
    Builder {
        source,
        install_root: root.join("install"),
        target_dir: root.join("target"),
        cargo,
        run_tests: true,
    }
}

#[test]
fn rebuild_swaps_current_and_keeps_previous_then_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), true, false);
    let builder = builder(root.path(), cargo);

    let first = builder.rebuild().unwrap();
    assert!(first.previous.is_none());
    let current = selfbuild::current_link(&builder.install_root);
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), first.dir);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let second = builder.rebuild().unwrap();
    assert_eq!(second.previous.as_deref(), Some(first.dir.as_path()));
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), second.dir);

    let restored = selfbuild::rollback(&builder.install_root).unwrap();
    assert_eq!(restored, first.dir);
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), first.dir);
    assert_eq!(
        selfbuild::read_build_link(&selfbuild::previous_link(&builder.install_root)).unwrap(),
        second.dir
    );
    let status = selfbuild::status(&builder.install_root, &builder.cargo);
    assert_eq!(status.builds.len(), 2);
}

#[test]
fn failing_tests_or_unhealthy_build_leave_current_untouched() {
    let root = tempfile::tempdir().unwrap();
    let good = fake_cargo(root.path(), true, false);
    let mut builder = builder(root.path(), good);
    let installed = builder.rebuild().unwrap();
    let current = selfbuild::current_link(&builder.install_root);

    let failing_dir = root.path().join("failing");
    std::fs::create_dir_all(&failing_dir).unwrap();
    builder.cargo = fake_cargo(&failing_dir, true, true);
    assert!(matches!(builder.rebuild(), Err(BuildError::Step { .. })));
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), installed.dir);

    let broken_dir = root.path().join("broken");
    std::fs::create_dir_all(&broken_dir).unwrap();
    builder.cargo = fake_cargo(&broken_dir, false, false);
    assert!(matches!(builder.rebuild(), Err(BuildError::Unhealthy(_))));
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), installed.dir);
    let status = selfbuild::status(&builder.install_root, &builder.cargo);
    assert_eq!(status.builds.len(), 1, "failed builds leave nothing behind");
}

#[test]
fn refuses_a_folder_that_is_not_the_source() {
    let root = tempfile::tempdir().unwrap();
    let cargo = root.path().join("cargo");
    let builder = Builder {
        source: root.path().to_owned(),
        install_root: root.path().join("install"),
        target_dir: root.path().join("target"),
        cargo,
        run_tests: false,
    };
    assert!(matches!(builder.rebuild(), Err(BuildError::NotSource(_))));
    assert!(matches!(
        selfbuild::rollback(&builder.install_root),
        Err(BuildError::NoPrevious)
    ));
}

#[test]
fn confirmed_start_clears_the_pending_marker() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), true, false);
    let builder = builder(root.path(), cargo);
    let first = builder.rebuild().unwrap();
    let pending = selfbuild::pending(&builder.install_root).unwrap();
    assert_eq!(pending.dir, first.dir);

    assert!(!selfbuild::mark_started(&builder.install_root, root.path()).unwrap());
    assert!(selfbuild::pending(&builder.install_root).is_some());
    let running = selfbuild::current_binary(&builder.install_root, "fbraid");
    assert!(selfbuild::mark_started(&builder.install_root, running.parent().unwrap()).unwrap());
    assert!(selfbuild::pending(&builder.install_root).is_none());
    assert_eq!(
        selfbuild::recover(&builder.install_root, Duration::ZERO),
        None
    );
    assert_eq!(
        selfbuild::read_build_link(&selfbuild::current_link(&builder.install_root)).unwrap(),
        first.dir
    );
}

#[test]
fn unconfirmed_marker_older_than_grace_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), true, false);
    let builder = builder(root.path(), cargo);
    let first = builder.rebuild().unwrap();
    selfbuild::mark_started(&builder.install_root, &first.dir).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let second = builder.rebuild().unwrap();
    assert_eq!(
        selfbuild::status(&builder.install_root, &builder.cargo)
            .pending
            .map(|pending| pending.dir),
        Some(second.dir.clone())
    );

    std::thread::sleep(Duration::from_millis(20));
    let restored = selfbuild::recover(&builder.install_root, Duration::from_millis(10));
    assert_eq!(restored.as_deref(), Some(first.dir.as_path()));
    let current = selfbuild::current_link(&builder.install_root);
    assert_eq!(selfbuild::read_build_link(&current).unwrap(), first.dir);
    assert!(selfbuild::pending(&builder.install_root).is_none());
    assert_eq!(
        selfbuild::recover(&builder.install_root, Duration::ZERO),
        None
    );
}

#[test]
fn fresh_marker_is_left_alone() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), true, false);
    let builder = builder(root.path(), cargo);
    builder.rebuild().unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let second = builder.rebuild().unwrap();
    assert_eq!(
        selfbuild::recover(&builder.install_root, Duration::from_secs(3600)),
        None
    );
    assert_eq!(
        selfbuild::read_build_link(&selfbuild::current_link(&builder.install_root)).unwrap(),
        second.dir
    );
    assert!(selfbuild::pending(&builder.install_root).is_some());
}

#[test]
fn restart_command_runs_the_current_link() {
    let root = support::abs("/install");
    let argv = selfbuild::restart_command(&root, "fbraid", &["list".into()]);
    assert_eq!(
        argv,
        [
            root.join("current")
                .join(selfbuild::binary_file("fbraid"))
                .into_os_string(),
            "list".into()
        ]
    );
}

#[test]
fn toolchain_hint_points_at_rustup() {
    let status = selfbuild::status(
        Path::new("/nonexistent-install"),
        Path::new("/nonexistent/cargo"),
    );
    assert!(status.toolchain.cargo.is_none());
    let hint = status.toolchain.hint().unwrap();
    assert!(hint.contains("cargo") && hint.contains(selfbuild::RUSTUP_URL));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-qm", file]);
    git(dir, &["rev-parse", "HEAD"])
}

struct Repos {
    _dir: tempfile::TempDir,
    upstream: PathBuf,
    source: PathBuf,
}

fn repos() -> Repos {
    let dir = tempfile::tempdir().unwrap();
    let upstream = dir.path().join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    git(&upstream, &["init", "-q"]);
    commit(&upstream, "a.txt", "a\n");
    let source = dir.path().join("source");
    git(
        dir.path(),
        &["clone", "-q", upstream.to_str().unwrap(), "source"],
    );
    git(&source, &["checkout", "-q", "-b", "local"]);
    Repos {
        _dir: dir,
        upstream,
        source,
    }
}

#[test]
fn update_refuses_a_dirty_tree() {
    let repos = repos();
    commit(&repos.upstream, "b.txt", "b\n");
    std::fs::write(repos.source.join("a.txt"), "changed\n").unwrap();
    let head = git(&repos.source, &["rev-parse", "HEAD"]);
    assert!(matches!(
        selfbuild::update(&repos.source, "origin"),
        Err(UpdateError::Dirty)
    ));
    assert_eq!(git(&repos.source, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(repos.source.join("a.txt")).unwrap(),
        "changed\n"
    );
}

#[test]
fn update_fast_forwards_the_local_branch() {
    let repos = repos();
    let upstream_head = commit(&repos.upstream, "b.txt", "b\n");
    let updated = selfbuild::update(&repos.source, "origin").unwrap();
    assert!(updated.changed());
    assert_eq!(updated.branch, "local");
    assert_eq!(updated.upstream, "origin/main");
    assert_eq!(updated.to, upstream_head);
    assert_eq!(git(&repos.source, &["rev-parse", "HEAD"]), upstream_head);
    assert_eq!(git(&repos.source, &["branch", "--show-current"]), "local");

    let again = selfbuild::update(&repos.source, "origin").unwrap();
    assert!(!again.changed() && !again.local_ahead);
    assert!(matches!(
        selfbuild::update(&repos.source, "nowhere"),
        Err(UpdateError::NoSuchRemote(_))
    ));
}

#[test]
fn update_refuses_diverged_history_without_changes() {
    let repos = repos();
    commit(&repos.upstream, "b.txt", "b\n");
    let local_head = commit(&repos.source, "mine.txt", "mine\n");
    let result = selfbuild::update(&repos.source, "origin");
    assert!(
        matches!(&result, Err(UpdateError::Diverged { branch, .. }) if branch == "local"),
        "{result:?}"
    );
    assert!(result.unwrap_err().to_string().contains("agent"));
    assert_eq!(git(&repos.source, &["rev-parse", "HEAD"]), local_head);
    assert_eq!(git(&repos.source, &["status", "--porcelain"]), "");
    assert!(!repos.source.join("b.txt").exists());
}
