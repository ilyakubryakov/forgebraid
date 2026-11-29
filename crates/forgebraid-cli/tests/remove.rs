use std::path::Path;
use std::process::{Command, Output};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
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
        .status()
        .unwrap();
    assert!(status.success());
}

fn fbraid(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fbraid"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn plan_id(home: &Path, dir: &str, root: &str) -> String {
    let output = fbraid(home, &["remove", dir, "--root", root, "--json"]);
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    plan["id"].as_str().unwrap().to_owned()
}

fn plan_json(home: &Path, dir: &Path, root: &Path) -> serde_json::Value {
    let output = fbraid(
        home,
        &[
            "remove",
            dir.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--json",
        ],
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_plan_warns_and_only_yes_moves_to_the_trash() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let project = root.join("personal/tool");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("a.txt"), "a").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "init"]);
    std::fs::write(project.join("draft.txt"), "unsaved").unwrap();
    let root_arg = root.to_str().unwrap();
    let project_arg = project.to_str().unwrap();

    let plan = fbraid(&home, &["remove", project_arg, "--root", root_arg]);
    let printed = text(&plan);
    assert!(printed.contains("uncommitted change"), "{printed}");
    assert!(printed.contains("no upstream"), "{printed}");
    assert!(project.exists(), "a plan removes nothing");

    let unconfirmed = fbraid(
        &home,
        &[
            "remove",
            project_arg,
            "--root",
            root_arg,
            "--yes",
            "--accept-partial-process-check",
        ],
    );
    assert!(!unconfirmed.status.success());
    assert!(
        text(&unconfirmed).contains("--confirm"),
        "{}",
        text(&unconfirmed)
    );
    assert!(
        project.exists(),
        "--yes alone never removes a folder with warnings"
    );

    let id = plan_id(&home, project_arg, root_arg);
    let removed = fbraid(
        &home,
        &[
            "remove",
            project_arg,
            "--root",
            root_arg,
            "--yes",
            "--confirm",
            &id,
            "--accept-partial-process-check",
        ],
    );
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!project.exists());
    #[cfg(target_os = "linux")]
    assert!(
        home.join(".local/share/Trash/files/tool/draft.txt")
            .is_file()
    );
}

#[test]
fn the_projects_root_and_home_are_never_removed() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    std::fs::create_dir_all(root.join("group/tool")).unwrap();
    let root_arg = root.to_str().unwrap();
    for target in [&root, &home] {
        let output = fbraid(
            &home,
            &[
                "remove",
                target.to_str().unwrap(),
                "--root",
                root_arg,
                "--yes",
            ],
        );
        assert!(!output.status.success(), "{}", text(&output));
        assert!(target.exists());
    }
    assert!(root.join("group/tool").exists());
}

#[test]
fn a_confirmed_plan_refuses_a_folder_that_changed_since() {
    use forgebraid_core::remove::{RemoveError, RemoveRequest, plan, remove};
    let dir = tempfile::tempdir().unwrap();
    let root = forgebraid_core::canonicalize(dir.path()).unwrap();
    let project = root.join("tool");
    std::fs::create_dir_all(&project).unwrap();
    let config = forgebraid_core::Config::default();
    let request = RemoveRequest {
        path: project.clone(),
        projects_root: Some(root.clone()),
        accept_partial_process_check: true,
        confirmed: None,
    };
    let seen = plan(&request, &config);
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("new.txt"), "x").unwrap();
    let refused = remove(
        &RemoveRequest {
            confirmed: Some(seen.clone()),
            ..request.clone()
        },
        &config,
    );
    assert!(
        matches!(refused, Err(RemoveError::Changed(_))),
        "{refused:?}"
    );
    assert!(project.exists());

    std::fs::rename(&project, root.join("old")).unwrap();
    std::fs::create_dir(&project).unwrap();
    let replaced = remove(
        &RemoveRequest {
            confirmed: Some(seen),
            ..request
        },
        &config,
    );
    assert!(
        matches!(replaced, Err(RemoveError::Changed(_))),
        "{replaced:?}"
    );
    assert!(project.exists());
}

#[cfg(unix)]
#[test]
fn removing_a_symlink_never_trashes_the_folder_it_points_at() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let target = root.join("personal/real");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("a.txt"), "a").unwrap();
    let link = root.join("personal/alias");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let link = link.to_str().unwrap().to_owned();

    for spelling in [
        link.clone(),
        format!("{link}/"),
        format!("{link}/."),
        format!("{link}/x/.."),
    ] {
        let output = fbraid(
            &home,
            &[
                "remove",
                &spelling,
                "--root",
                root.to_str().unwrap(),
                "--yes",
                "--accept-partial-process-check",
            ],
        );
        assert!(!output.status.success(), "{spelling}: {}", text(&output));
        assert!(
            text(&output).contains("blocked:"),
            "{spelling}: {}",
            text(&output)
        );
        assert!(
            target.join("a.txt").is_file(),
            "{spelling} trashed the link target"
        );
    }
}

#[test]
fn the_plan_names_projects_nested_inside_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let group = root.join("personal");
    let nested = [
        "tool",
        "vendor/lib",
        ".hidden/dot",
        "node_modules/dep",
        "a/b/c/d/e/f/deep",
    ];
    for relative in nested {
        let checkout = group.join(relative);
        std::fs::create_dir_all(&checkout).unwrap();
        git(&checkout, &["init", "-q"]);
        std::fs::write(checkout.join("draft.txt"), "unsaved").unwrap();
    }

    let plan = plan_json(&home, &group, &root);
    let warnings: Vec<String> = plan["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning.as_str().unwrap().to_owned())
        .collect();
    for relative in nested {
        let relative = relative.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.starts_with(&format!("{relative}: "))
                    && warning.contains("uncommitted change")),
            "{relative} is not named with its uncommitted change: {warnings:?}"
        );
    }
}

#[test]
fn a_confirmation_does_not_carry_over_to_a_replaced_nested_checkout() {
    use forgebraid_core::remove::{RemoveError, RemoveRequest, plan, remove};
    let dir = tempfile::tempdir().unwrap();
    let root = forgebraid_core::canonicalize(dir.path()).unwrap();
    let group = root.join("group");
    let nested = group.join("tool");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    let config = forgebraid_core::Config::default();
    let request = RemoveRequest {
        path: group.clone(),
        projects_root: Some(root.clone()),
        accept_partial_process_check: true,
        confirmed: None,
    };
    let seen = plan(&request, &config);

    std::fs::rename(&nested, root.join("old-tool")).unwrap();
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    let refused = remove(
        &RemoveRequest {
            confirmed: Some(seen),
            ..request
        },
        &config,
    );
    assert!(
        matches!(refused, Err(RemoveError::Changed(_))),
        "{refused:?}"
    );
    assert!(nested.exists());
}

#[test]
fn the_plan_counts_unpushed_commits_on_other_branches() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let remote = home.join("remote.git");
    let project = root.join("personal/tool");
    std::fs::create_dir_all(&project).unwrap();
    git(&home, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    git(&project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("a.txt"), "a").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "init"]);
    git(
        &project,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&project, &["push", "-q", "-u", "origin", "main"]);
    std::fs::write(project.join("b.txt"), "b").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "local only"]);
    git(
        &project,
        &["checkout", "-q", "-b", "feature", "origin/main"],
    );
    git(
        &project,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );

    let output = fbraid(
        &home,
        &[
            "remove",
            project.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
        ],
    );
    let printed = text(&output);
    assert!(
        printed.contains("1 commit(s) on local branches are on no remote branch"),
        "{printed}"
    );
}

#[test]
fn a_folder_outside_the_projects_root_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let elsewhere = home.join("elsewhere");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();

    let output = fbraid(
        &home,
        &[
            "remove",
            elsewhere.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--yes",
            "--accept-partial-process-check",
        ],
    );
    assert!(!output.status.success());
    assert!(elsewhere.is_dir());
    assert!(
        text(&output).contains("outside the projects root"),
        "{}",
        text(&output)
    );
}

#[test]
fn a_stale_confirmation_is_refused_even_without_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let project = root.join("personal/tool");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("draft.txt"), "unsaved").unwrap();
    let project_arg = project.to_str().unwrap();
    let root_arg = root.to_str().unwrap();
    let id = plan_id(&home, project_arg, root_arg);

    std::fs::rename(&project, root.join("personal/old-tool")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("other.txt"), "other").unwrap();
    let output = fbraid(
        &home,
        &[
            "remove",
            project_arg,
            "--root",
            root_arg,
            "--yes",
            "--confirm",
            &id,
            "--accept-partial-process-check",
        ],
    );
    assert!(!output.status.success(), "{}", text(&output));
    assert!(project.join("other.txt").is_file());
}

#[test]
fn a_linked_worktree_inside_the_removed_folder_is_not_reported_as_broken() {
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let group = root.join("group");
    let repo = group.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            group.join("wt").to_str().unwrap(),
            "-b",
            "wt",
        ],
    );

    let plan = plan_json(&home, &group, &root);
    assert!(
        !plan.to_string().contains("would break"),
        "{}",
        plan["warnings"]
    );
}

#[cfg(unix)]
#[test]
fn a_checkout_in_a_folder_without_lookup_permission_is_still_named() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let group = root.join("group");
    let locked = group.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    git(&locked, &["init", "-q"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();

    let plan = plan_json(&home, &group, &root);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(plan.to_string().contains("locked"), "{}", plan["warnings"]);
}

#[cfg(unix)]
#[test]
fn a_removed_checkout_without_lookup_permission_is_treated_as_work() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let home = forgebraid_core::canonicalize(dir.path()).unwrap();
    let root = home.join("Projects");
    let locked = root.join("group/locked");
    std::fs::create_dir_all(&locked).unwrap();
    git(&locked, &["init", "-q"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
    if locked.join(".git").symlink_metadata().is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: permissions are not enforced for this user (root)");
        return;
    }

    let plan = plan_json(&home, &locked, &root);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(plan["work"], true, "{plan}");
}

#[test]
fn a_confirmation_does_not_carry_over_to_a_replaced_git_folder() {
    use forgebraid_core::remove::{RemoveError, RemoveRequest, plan, remove};
    let dir = tempfile::tempdir().unwrap();
    let root = forgebraid_core::canonicalize(dir.path()).unwrap();
    let project = root.join("tool");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q"]);
    let config = forgebraid_core::Config::default();
    let request = RemoveRequest {
        path: project.clone(),
        projects_root: Some(root.clone()),
        accept_partial_process_check: true,
        confirmed: None,
    };
    let seen = plan(&request, &config);

    std::fs::rename(project.join(".git"), root.join("old-git")).unwrap();
    git(&project, &["init", "-q"]);
    let refused = remove(
        &RemoveRequest {
            confirmed: Some(seen),
            ..request
        },
        &config,
    );
    assert!(
        matches!(refused, Err(RemoveError::Changed(_))),
        "{refused:?}"
    );
    assert!(project.exists());
}
