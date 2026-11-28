mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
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

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    config: PathBuf,
}

fn fixture(config_text: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("projects root");
    std::fs::create_dir_all(&root).unwrap();
    let config = dir.path().join("config.toml");
    write(&config, config_text);
    Fixture {
        _dir: dir,
        root,
        config,
    }
}

const PERSONAL: &str = "personal_remotes = [\"git.example.org/alice\"]\n";

fn fbraid(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fbraid"))
        .arg("--config")
        .arg(config)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("XDG_CONFIG_HOME", "/nonexistent")
        .output()
        .expect("fbraid runs")
}

fn list(fixture: &Fixture, extra: &[&str]) -> Output {
    let mut args = vec!["list", "--root", fixture.root.to_str().unwrap()];
    args.extend_from_slice(extra);
    fbraid(&fixture.config, &args)
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn json(fixture: &Fixture) -> Value {
    serde_json::from_str(&stdout(&list(fixture, &["--json"]))).expect("valid JSON")
}

fn project<'a>(catalogue: &'a Value, relative: &str) -> &'a Value {
    catalogue["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| {
            project["relative"]
                .as_str()
                .is_some_and(|text| text.replace('\\', "/") == relative)
        })
        .unwrap_or_else(|| panic!("{relative} missing in {catalogue:#}"))
}

fn line_for<'a>(table: &'a str, name: &str) -> &'a str {
    table
        .lines()
        .find(|line| line.replace('\\', "/").starts_with(name))
        .unwrap_or_else(|| panic!("{name} missing in\n{table}"))
}

fn sample(fixture: &Fixture) {
    let root = &fixture.root;
    repo(
        &root.join("personal/tool ✓"),
        Some("ssh://git@git.example.org/alice/tool.git"),
    );
    write(&root.join("personal/tool ✓/CLAUDE.md"), "x");
    write(&root.join("personal/tool ✓/AGENTS.md"), "x");
    repo(
        &root.join("work/service"),
        Some("git@gitlab.example.com:corp/service.git"),
    );
    write(&root.join("work/service/new.txt"), "x");
    write(&root.join("notes/GEMINI.md"), "x");
}

#[test]
fn json_output_is_valid_and_complete() {
    let fixture = fixture(PERSONAL);
    sample(&fixture);
    let catalogue = json(&fixture);

    assert_eq!(
        catalogue["root"],
        forgebraid_core::canonicalize(&fixture.root)
            .unwrap()
            .to_str()
            .unwrap()
    );
    let names: Vec<String> = catalogue["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["relative"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert_eq!(names, ["notes", "personal/tool ✓", "work/service"]);

    let tool = project(&catalogue, "personal/tool ✓");
    assert_eq!(tool["ownership"], "personal");
    assert_eq!(tool["group"], "personal");
    assert_eq!(tool["git"]["checkout"], "repository");
    assert_eq!(tool["git"]["status"]["branch"], "main");
    assert_eq!(tool["git"]["remotes"][0]["location"]["kind"], "hosted");
    assert_eq!(
        tool["git"]["remotes"][0]["location"]["host"],
        "git.example.org"
    );
    assert_eq!(tool["markers"][0]["kind"], "git");

    let service = project(&catalogue, "work/service");
    assert_eq!(service["ownership"], "work");
    assert_eq!(service["git"]["status"]["changes"]["untracked"], 1);

    let notes = project(&catalogue, "notes");
    assert!(notes["git"].is_null());
    assert!(notes["ownership"].is_null());
    assert_eq!(notes["agents"][0]["agent"], "antigravity");
    assert!(catalogue["unreadable"].as_array().unwrap().is_empty());
}

#[test]
fn table_marks_work_remotes_and_agents() {
    let fixture = fixture(PERSONAL);
    sample(&fixture);
    let table = stdout(&list(&fixture, &[]));

    let header = table.lines().next().unwrap();
    assert!(header.starts_with("PROJECT"), "{table}");
    let tool = line_for(&table, "personal/tool ✓");
    assert!(tool.contains("main"), "{tool}");
    assert!(tool.contains("git.example.org/alice"), "{tool}");
    assert!(!tool.contains("[work]"), "{tool}");
    assert!(tool.contains("no upstream"), "{tool}");
    assert!(tool.ends_with("CX."), "{tool}");

    let service = line_for(&table, "work/service");
    assert!(
        service.contains("gitlab.example.com/corp [work]"),
        "{service}"
    );
    assert!(service.contains("1 untracked"), "{service}");

    let notes = line_for(&table, "notes");
    assert!(notes.contains("no git"), "{notes}");
    assert!(notes.ends_with("..A"), "{notes}");
}

#[test]
fn without_personal_remotes_everything_hosted_is_work() {
    let fixture = fixture("");
    sample(&fixture);
    let catalogue = json(&fixture);
    assert_eq!(project(&catalogue, "personal/tool ✓")["ownership"], "work");
}

#[test]
fn detached_head_and_empty_repository_in_table() {
    let fixture = fixture(PERSONAL);
    let detached = fixture.root.join("detached");
    repo(&detached, None);
    git(&detached, &["checkout", "-q", "--detach"]);
    std::fs::create_dir_all(fixture.root.join("empty")).unwrap();
    git(&fixture.root.join("empty"), &["init", "-q"]);

    let table = stdout(&list(&fixture, &[]));
    let detached = line_for(&table, "detached");
    assert!(detached.contains("(detached)"), "{detached}");
    assert!(detached.contains("clean"), "{detached}");
    let empty = line_for(&table, "empty");
    assert!(empty.contains("main"), "{empty}");
    assert!(empty.contains("clean"), "{empty}");
    assert!(empty.contains("none"), "{empty}");

    let catalogue = json(&fixture);
    assert!(project(&catalogue, "empty")["git"]["status"]["head"].is_null());
    assert!(project(&catalogue, "detached")["git"]["status"]["branch"].is_null());
}

#[test]
fn ahead_and_behind_arrows() {
    let fixture = fixture(PERSONAL);
    let base = fixture.root.parent().unwrap();
    let bare = base.join("tool.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let tool = fixture.root.join("tool");
    repo(&tool, Some(bare.to_str().unwrap()));
    git(&tool, &["push", "-q", "-u", "origin", "main"]);
    let other = base.join("other");
    git(
        base,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    write(&other.join("theirs.txt"), "x");
    git(&other, &["add", "theirs.txt"]);
    git(&other, &["commit", "-q", "-m", "theirs"]);
    git(&other, &["push", "-q"]);
    git(&tool, &["fetch", "-q"]);
    write(&tool.join("mine.txt"), "x");
    git(&tool, &["add", "mine.txt"]);
    git(&tool, &["commit", "-q", "-m", "mine"]);

    let table = stdout(&list(&fixture, &[]));
    let line = line_for(&table, "tool");
    assert!(line.contains("↑1, ↓1"), "{line}");
    assert!(line.contains("local"), "{line}");
}

#[test]
fn gone_upstream_is_not_reported_as_missing_upstream() {
    let fixture = fixture(PERSONAL);
    let base = fixture.root.parent().unwrap();
    let bare = base.join("tool.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let tool = fixture.root.join("tool");
    repo(&tool, Some(bare.to_str().unwrap()));
    git(&tool, &["push", "-q", "-u", "origin", "main"]);
    git(&tool, &["update-ref", "-d", "refs/remotes/origin/main"]);

    let table = stdout(&list(&fixture, &[]));
    let line = line_for(&table, "tool");
    assert!(!line.contains("no upstream"), "{line}");
}

#[test]
fn missing_root_fails_with_message() {
    let fixture = fixture(PERSONAL);
    let missing = fixture.root.join("missing");
    let output = fbraid(
        &fixture.config,
        &["list", "--root", missing.to_str().unwrap()],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing"), "{stderr}");
}

#[test]
fn missing_root_fails_with_json_too() {
    let fixture = fixture(PERSONAL);
    let missing = fixture.root.join("missing");
    let output = fbraid(
        &fixture.config,
        &["list", "--json", "--root", missing.to_str().unwrap()],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn projects_root_from_config_is_used() {
    let fixture = fixture("");
    sample(&fixture);
    let text = format!(
        "projects_root = {:?}\n{PERSONAL}",
        fixture.root.to_str().unwrap()
    );
    write(&fixture.config, &text);
    let output = fbraid(&fixture.config, &["list", "--json"]);
    let catalogue: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(
        project(&catalogue, "personal/tool ✓")["ownership"],
        "personal"
    );
}

#[test]
fn missing_config_file_fails() {
    let fixture = fixture("");
    let missing = fixture.root.join("nope.toml");
    let output = fbraid(
        &missing,
        &["list", "--root", fixture.root.to_str().unwrap()],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("nope.toml"), "{stderr}");
}

#[test]
fn invalid_config_fails() {
    let fixture = fixture("personal_remote = [\"typo\"]\n");
    let output = list(&fixture, &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid config"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn unreadable_directory_warns_on_stderr_and_lists_in_json() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = fixture(PERSONAL);
    repo(&fixture.root.join("tool"), None);
    let locked = fixture.root.join("locked");
    write(&locked.join("inner/Cargo.toml"), "x");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&locked).is_ok();
    let table = (!readable).then(|| list(&fixture, &[]));
    let catalogue = (!readable).then(|| json(&fixture));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (Some(table), Some(catalogue)) = (table, catalogue) else {
        eprintln!("skipped: permissions are not enforced for this user");
        return;
    };

    assert!(stdout(&table).contains("tool"));
    let stderr = String::from_utf8_lossy(&table.stderr);
    assert!(stderr.contains("warning: cannot read"), "{stderr}");
    assert!(stderr.contains("locked"), "{stderr}");
    assert_eq!(catalogue["unreadable"].as_array().unwrap().len(), 1);
}

#[test]
fn symlinked_directory_is_not_listed() {
    let fixture = fixture(PERSONAL);
    let outside = fixture.root.parent().unwrap().join("outside");
    repo(&outside, None);
    repo(&fixture.root.join("tool"), None);
    support::symlink(&outside, fixture.root.join("link")).unwrap();
    let catalogue = json(&fixture);
    assert_eq!(catalogue["projects"].as_array().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "APFS refuses file names that are not valid UTF-8"
)]
fn json_survives_non_utf8_directory_name() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = fixture(PERSONAL);
    repo(&fixture.root.join("tool"), None);
    repo(
        &fixture
            .root
            .join(std::ffi::OsStr::from_bytes(b"bad\xffname")),
        None,
    );
    let catalogue = json(&fixture);
    assert_eq!(catalogue["projects"].as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "APFS refuses file names that are not valid UTF-8"
)]
fn table_survives_non_utf8_directory_name() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = fixture(PERSONAL);
    repo(
        &fixture
            .root
            .join(std::ffi::OsStr::from_bytes(b"bad\xffname")),
        None,
    );
    let table = stdout(&list(&fixture, &[]));
    assert!(table.contains("bad\u{fffd}name"), "{table}");
}

#[test]
fn inherited_git_dir_does_not_leak_into_inspection() {
    let fixture = fixture(PERSONAL);
    repo(
        &fixture.root.join("mine"),
        Some("ssh://git@git.example.org/alice/mine.git"),
    );
    let foreign = fixture.root.parent().unwrap().join("foreign");
    repo(&foreign, Some("git@gitlab.example.com:corp/foreign.git"));

    let output = Command::new(env!("CARGO_BIN_EXE_fbraid"))
        .arg("--config")
        .arg(&fixture.config)
        .args(["list", "--json", "--root", fixture.root.to_str().unwrap()])
        .env("GIT_DIR", foreign.join(".git"))
        .output()
        .unwrap();
    let catalogue: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(project(&catalogue, "mine")["ownership"], "personal");
}
