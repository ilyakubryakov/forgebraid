use std::path::Path;
use std::process::Command;

use forgebraid_core::agents::Agent;
use forgebraid_core::discovery::Marker;
use forgebraid_core::git::CheckoutKind;
use forgebraid_core::remote::Ownership;
use forgebraid_core::{Config, ScanOptions, scan};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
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
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        status.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn repo(path: &Path, remote: Option<&str>) {
    std::fs::create_dir_all(path).unwrap();
    git(path, &["init", "-q"]);
    write(&path.join("README.md"), "test\n");
    git(path, &["add", "README.md"]);
    git(path, &["commit", "-q", "-m", "init"]);
    if let Some(url) = remote {
        git(path, &["remote", "add", "origin", url]);
    }
}

fn config() -> Config {
    Config {
        personal_remotes: vec!["git.example.org/alice".into()],
        ..Config::default()
    }
}

#[test]
fn finds_projects_groups_agents_and_git_state() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path();

    repo(
        &root_path.join("personal/tool"),
        Some("ssh://git@git.example.org/alice/tool.git"),
    );
    write(&root_path.join("personal/tool/CLAUDE.md"), "x");
    write(&root_path.join("personal/tool/AGENTS.md"), "x");
    write(&root_path.join("personal/tool/dirty.txt"), "x");
    write(&root_path.join("personal/tool/crates/a/Cargo.toml"), "x");

    repo(
        &root_path.join("work/service"),
        Some("git@gitlab.example.com:corp/service.git"),
    );
    repo(&root_path.join("work/service/modules/inner"), None);

    write(&root_path.join("notes/GEMINI.md"), "x");
    write(&root_path.join("scratch/readme.txt"), "x");
    write(&root_path.join(".hidden/project/Cargo.toml"), "x");
    write(
        &root_path.join("web/app/node_modules/dep/package.json"),
        "x",
    );
    write(&root_path.join("web/app/package.json"), "x");

    let catalogue = scan(root_path, &config(), &ScanOptions::default()).unwrap();
    let names: Vec<_> = catalogue
        .projects
        .iter()
        .map(|project| project.relative.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(
        names,
        [
            "notes",
            "personal/tool",
            "web/app",
            "work/service",
            "work/service/modules/inner",
        ]
    );

    let tool = &catalogue.projects[1];
    assert_eq!(tool.group.as_deref(), Some(Path::new("personal")));
    assert_eq!(tool.ownership, Some(Ownership::Personal));
    let agents: Vec<_> = tool.agents.iter().map(|setup| setup.agent).collect();
    assert_eq!(agents, [Agent::ClaudeCode, Agent::Codex]);
    let git = tool.git.as_ref().unwrap();
    assert_eq!(git.checkout, CheckoutKind::Repository);
    assert!(git.errors.is_empty(), "{:?}", git.errors);
    let status = git.status.as_ref().unwrap();
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.upstream, None);
    assert!(status.changes.untracked >= 1);

    let notes = &catalogue.projects[0];
    assert!(notes.git.is_none());
    assert_eq!(notes.ownership, None);
    assert_eq!(notes.markers, [Marker::Agent(Agent::Antigravity)]);

    let service = &catalogue.projects[3];
    assert_eq!(service.ownership, Some(Ownership::Work));

    let inner = &catalogue.projects[4];
    assert_eq!(inner.nested_in.as_deref(), Some(Path::new("work/service")));
    assert_eq!(inner.group, None);
    assert_eq!(inner.ownership, Some(Ownership::Local));
}

#[test]
fn linked_worktree_is_reported_as_linked() {
    let root = tempfile::tempdir().unwrap();
    let main = root.path().join("tool");
    repo(&main, None);
    git(
        &main,
        &["worktree", "add", "-q", "-b", "feature", "../tool-feature"],
    );

    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let feature = catalogue
        .projects
        .iter()
        .find(|project| project.relative == Path::new("tool-feature"))
        .unwrap();
    let git = feature.git.as_ref().unwrap();
    assert_eq!(git.checkout, CheckoutKind::Worktree);
    assert_eq!(
        git.status.as_ref().unwrap().branch.as_deref(),
        Some("feature")
    );
}

#[test]
fn scanning_does_not_modify_repositories() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool, None);
    write(&tool.join("README.md"), "changed\n");
    let index = tool.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    let modified = std::fs::metadata(&index).unwrap().modified().unwrap();

    scan(root.path(), &config(), &ScanOptions::default()).unwrap();

    assert_eq!(std::fs::read(&index).unwrap(), before);
    assert_eq!(
        std::fs::metadata(&index).unwrap().modified().unwrap(),
        modified
    );
}

#[test]
fn depth_limit_stops_the_walk() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("a/b/c/Cargo.toml"), "x");
    let shallow = ScanOptions {
        max_depth: 2,
        inspect_git: false,
    };
    let catalogue = scan(root.path(), &config(), &shallow).unwrap();
    assert!(catalogue.projects.is_empty());
}

fn find<'a>(
    catalogue: &'a forgebraid_core::Catalogue,
    relative: &str,
) -> &'a forgebraid_core::Project {
    catalogue
        .projects
        .iter()
        .find(|project| project.relative == Path::new(relative))
        .unwrap_or_else(|| panic!("{relative} not found"))
}

#[test]
fn work_push_url_makes_the_project_work() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool, Some("ssh://git@git.example.org/alice/tool.git"));
    git(
        &tool,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "git@gitlab.example.com:corp/tool.git",
        ],
    );
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let project = find(&catalogue, "tool");
    assert_eq!(project.ownership, Some(Ownership::Work));
    let remote = &project.git.as_ref().unwrap().remotes[0];
    assert_eq!(remote.push_urls, ["git@gitlab.example.com:corp/tool.git"]);
}

#[test]
fn unreadable_git_config_counts_as_work() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool, Some("ssh://git@git.example.org/alice/tool.git"));
    let config_path = tool.join(".git/config");
    let mut text = std::fs::read_to_string(&config_path).unwrap();
    text.push_str("[broken\n");
    std::fs::write(&config_path, text).unwrap();
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let project = find(&catalogue, "tool");
    assert!(!project.git.as_ref().unwrap().remotes_known);
    assert_eq!(project.ownership, Some(Ownership::Work));
}

#[test]
fn credentials_in_remote_urls_are_not_exposed() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(
        &tool,
        Some("https://alice:SECRET@git.example.org/alice/tool.git"),
    );
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let project = find(&catalogue, "tool");
    assert_eq!(project.ownership, Some(Ownership::Personal));
    let text = format!("{project:?}");
    assert!(!text.contains("SECRET"), "{text}");
}

#[test]
fn group_folder_with_agent_files_stays_a_group() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("team/CLAUDE.md"), "shared");
    repo(&root.path().join("team/service"), None);
    write(&root.path().join("solo/AGENTS.md"), "x");
    write(&root.path().join("solo/sub/Cargo.toml"), "x");

    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let names: Vec<_> = catalogue
        .projects
        .iter()
        .map(|project| project.relative.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(names, ["solo", "team/service"]);
    assert_eq!(
        find(&catalogue, "team/service").group.as_deref(),
        Some(Path::new("team"))
    );
    assert_eq!(catalogue.groups.len(), 1);
    assert_eq!(catalogue.groups[0].relative, Path::new("team"));
}

#[test]
fn project_file_marks_a_nested_project() {
    let root = tempfile::tempdir().unwrap();
    repo(&root.path().join("mono"), None);
    write(&root.path().join("mono/apps/site/.project.toml"), "");
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let site = find(&catalogue, "mono/apps/site");
    assert_eq!(site.nested_in.as_deref(), Some(Path::new("mono")));
}

#[test]
fn untracked_files_are_counted_even_when_hidden_by_config() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool, None);
    git(&tool, &["config", "status.showUntrackedFiles", "no"]);
    write(&tool.join("new.txt"), "x");
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let status = find(&catalogue, "tool")
        .git
        .as_ref()
        .unwrap()
        .status
        .clone()
        .unwrap();
    assert_eq!(status.changes.untracked, 1);
}

#[test]
fn push_url_equal_to_a_work_fetch_url_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let tool = root.path().join("tool");
    repo(&tool, Some("git@gitlab.example.com:corp/tool.git"));
    git(
        &tool,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "git@gitlab.example.com:corp/tool.git",
        ],
    );
    git(
        &tool,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "ssh://git@git.example.org/alice/tool.git",
        ],
    );
    let catalogue = scan(root.path(), &config(), &ScanOptions::default()).unwrap();
    let remote = &find(&catalogue, "tool").git.as_ref().unwrap().remotes[0];
    assert_eq!(remote.push_urls.len(), 2, "{:?}", remote.push_urls);
}
