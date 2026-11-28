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

    let removed = fbraid(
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
