mod support;

use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

struct World {
    _temp: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    root: PathBuf,
    config_dir: PathBuf,
    state: PathBuf,
    config: PathBuf,
    journal: PathBuf,
}

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = forgebraid_core::canonicalize(temp.path()).unwrap();
        let home = base.join("home");
        let root = home.join("Projects");
        let config_dir = home.join(".config");
        let state = base.join("state");
        for dir in [&root, &config_dir, &state, &base.join("xdg-config")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let config = base.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "projects_root = {:?}\nreference_roots = [{:?}]\n",
                root.to_str().unwrap(),
                config_dir.to_str().unwrap()
            ),
        )
        .unwrap();
        Self {
            journal: base.join("journal"),
            _temp: temp,
            base,
            home,
            root,
            config_dir,
            state,
            config,
        }
    }

    fn isolate(&self, command: &mut Command) {
        for name in GIT_ENV {
            command.env_remove(name);
        }
        command
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_CONFIG_HOME", self.base.join("xdg-config"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
    }

    fn fbraid(&self, args: &[&dyn AsRefOsStr]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fbraid"));
        self.isolate(&mut command);
        command.arg("--config").arg(&self.config).arg("move");
        for arg in args {
            command.arg(arg.as_os());
        }
        // The machine running the tests has its own protected processes (file sync,
        // session services); they make the process check partial, not the scenario.
        if args
            .first()
            .is_some_and(|action| matches!(action.as_os().to_str(), Some("apply" | "rollback")))
        {
            command.arg("--accept-partial-process-check");
        }
        command
            .current_dir(&self.base)
            .output()
            .expect("fbraid runs")
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.isolate(&mut command);
        let output = command
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.invalid",
                // Detached auto maintenance leaves lock files that come and go in the
                // tree snapshots.
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn repo(&self, dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        self.git(dir, &["init", "-q"]);
        self.git(dir, &["config", "user.name", "Test User"]);
        self.git(dir, &["config", "user.email", "test@example.invalid"]);
        write(&dir.join("README.md"), "readme\n");
        self.git(dir, &["add", "."]);
        self.git(dir, &["commit", "-q", "-m", "init"]);
    }

    fn plan(&self, from: &Path, to: &Path) -> (PathBuf, Value) {
        let out = self.base.join("plans").join("plan.json");
        let output = self.fbraid(&[&"plan", &from, &to, &"--out", &out, &"--json"]);
        let json: Value = serde_json::from_str(&ok(&output)).expect("plan --json is JSON");
        (out, json)
    }

    fn apply(&self, plan: &Path) -> Output {
        self.fbraid(&[&"apply", &plan, &"--journal", &self.journal])
    }

    fn verify(&self, plan: &Path) -> Output {
        self.fbraid(&[&"verify", &plan, &"--json"])
    }

    fn rollback(&self, id: &str) -> Output {
        self.fbraid(&[&"rollback", &id, &"--journal-root", &self.journal])
    }

    fn full_move(&self, from: &Path, to: &Path) -> Value {
        let (plan_path, plan) = self.plan(from, to);
        assert_eq!(plan["blockers"], Value::Array(vec![]), "{plan:#}");
        ok(&self.apply(&plan_path));
        let verification: Value = serde_json::from_str(&ok(&self.verify(&plan_path))).unwrap();
        assert_eq!(verification["problems"], Value::Array(vec![]));
        plan
    }
}

trait AsRefOsStr {
    fn as_os(&self) -> &std::ffi::OsStr;
}

impl AsRefOsStr for &str {
    fn as_os(&self) -> &std::ffi::OsStr {
        std::ffi::OsStr::new(self)
    }
}

impl AsRefOsStr for &Path {
    fn as_os(&self) -> &std::ffi::OsStr {
        self.as_os_str()
    }
}

impl AsRefOsStr for &PathBuf {
    fn as_os(&self) -> &std::ffi::OsStr {
        self.as_os_str()
    }
}

impl AsRefOsStr for PathBuf {
    fn as_os(&self) -> &std::ffi::OsStr {
        self.as_os_str()
    }
}

fn write(path: &Path, text: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn describe(output: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn ok(output: &Output) -> String {
    assert!(output.status.success(), "{}", describe(output));
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn fails(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "expected failure, {}",
        describe(output)
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    File(Vec<u8>, u32),
    Link(PathBuf),
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut files = BTreeMap::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let skipped = ["journal", "plans", "state"]
                .iter()
                .any(|name| path == dir.join(name));
            if skipped || path.file_name().is_some_and(|name| name == "index") {
                continue;
            }
            if kind.is_symlink() {
                files.insert(
                    path.clone(),
                    Entry::Link(std::fs::read_link(&path).unwrap()),
                );
            } else if kind.is_dir() {
                stack.push(path);
            } else {
                #[cfg(unix)]
                let mode = entry.metadata().unwrap().permissions().mode() & 0o7777;
                #[cfg(not(unix))]
                let mode = u32::from(entry.metadata().unwrap().permissions().readonly());
                files.insert(
                    path.clone(),
                    Entry::File(std::fs::read(&path).unwrap(), mode),
                );
            }
        }
    }
    files
}

fn assert_same(before: &BTreeMap<PathBuf, Entry>, after: &BTreeMap<PathBuf, Entry>) {
    let mut differences = Vec::new();
    for (path, entry) in before {
        match after.get(path) {
            None => differences.push(format!("missing {}", path.display())),
            Some(now) if now != entry => differences.push(format!("changed {}", path.display())),
            _ => {}
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            differences.push(format!("new {}", path.display()));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

fn step_kinds(plan: &Value) -> Vec<String> {
    plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn edited_files(plan: &Value) -> Vec<PathBuf> {
    plan["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|step| step["kind"] == "edit_file")
        .map(|step| PathBuf::from(step["file"].as_str().unwrap()))
        .collect()
}

fn journal_dirs(journal: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(journal)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.join("plan.json").is_file())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs
}

fn sha256(path: &Path) -> String {
    let output = Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

fn simple_project(world: &World) -> (PathBuf, PathBuf) {
    let from = world.root.join("personal/tool");
    let to = world.root.join("work/tool");
    world.repo(&from);
    write(&from.join("dirty.txt"), "uncommitted\n");
    write(
        &world.config_dir.join("app/app.conf"),
        format!(
            "dir={}/src\nhome=~/Projects/personal/tool\n",
            from.display()
        ),
    );
    write(
        &world.root.join("personal/notes.md"),
        "[tool](tool/README.md)\n",
    );
    (from, to)
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn full_cycle_with_json_plan_and_rollback_by_id() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let before = snapshot(&world.base);

    let (plan_path, plan) = world.plan(&from, &to);
    assert_eq!(plan["version"], 1);
    assert_eq!(plan["from"], from.to_str().unwrap());
    assert_eq!(plan["to"], to.to_str().unwrap());
    assert_eq!(plan["blockers"], Value::Array(vec![]));
    let id = plan["id"].as_str().unwrap().to_owned();
    assert!(!id.is_empty());
    assert_eq!(step_kinds(&plan)[0], "move_directory");
    let mut edited = edited_files(&plan);
    edited.sort();
    assert_eq!(
        edited,
        [
            world.config_dir.join("app/app.conf"),
            world.root.join("personal/notes.md")
        ]
    );
    let written: Value = serde_json::from_str(&read(&plan_path)).unwrap();
    assert_eq!(written, plan, "--out file equals the --json output");
    assert_same(&before, &snapshot(&world.base));

    let applied = ok(&world.apply(&plan_path));
    assert!(applied.contains(&id), "{applied}");
    assert!(!from.exists());
    assert_eq!(read(&to.join("dirty.txt")), "uncommitted\n");
    assert_eq!(
        read(&world.config_dir.join("app/app.conf")),
        format!("dir={}/src\nhome=~/Projects/work/tool\n", to.display())
    );
    assert_eq!(
        read(&world.root.join("personal/notes.md")),
        "[tool](../work/tool/README.md)\n"
    );

    let verification: Value = serde_json::from_str(&ok(&world.verify(&plan_path))).unwrap();
    assert_eq!(verification["problems"], Value::Array(vec![]));
    assert_eq!(verification["remaining_references"], Value::Array(vec![]));
    let text = ok(&world.fbraid(&[&"verify", &plan_path]));
    assert!(text.contains("ok"), "{text}");

    ok(&world.rollback(&id));
    assert_same(&before, &snapshot(&world.base));
    assert!(!world.root.join("work").exists(), "created parent removed");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn default_journal_lives_in_xdg_state_and_rollback_by_id_finds_it() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let before = snapshot(&world.base);
    let output = world.fbraid(&[&"plan", &from, &to, &"--json"]);
    let plan: Value = serde_json::from_str(&ok(&output)).unwrap();
    let id = plan["id"].as_str().unwrap();
    let plan_path = world
        .state
        .join("forgebraid/journal/plans")
        .join(format!("{id}.json"));
    assert!(plan_path.is_file(), "default plan location");
    ok(&world.fbraid(&[&"apply", &plan_path]));
    assert!(world.state.join("forgebraid/journal").join(id).is_dir());
    ok(&world.fbraid(&[&"rollback", &id]));
    assert_same(&before, &snapshot(&world.base));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn verify_fails_when_a_reference_is_left_behind() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, _) = world.plan(&from, &to);
    ok(&world.apply(&plan_path));
    let late = world.config_dir.join("late.conf");
    write(&late, format!("path={}/README.md\n", from.display()));

    let output = world.verify(&plan_path);
    fails(&output);
    let verification: Value =
        serde_json::from_slice(&output.stdout).expect("verify --json prints JSON before failing");
    let remaining = verification["remaining_references"].as_array().unwrap();
    assert_eq!(remaining.len(), 1, "{verification:#}");
    assert_eq!(remaining[0]["file"], late.to_str().unwrap());

    let text = fails(&world.fbraid(&[&"verify", &plan_path]));
    assert!(text.contains("still points at the old path"), "{text}");
}

#[test]
fn verify_fails_when_the_folder_was_not_moved() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, _) = world.plan(&from, &to);
    let output = world.verify(&plan_path);
    fails(&output);
    let verification: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!verification["problems"].as_array().unwrap().is_empty());
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn rollback_by_journal_folder() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let before = snapshot(&world.base);
    let (plan_path, _) = world.plan(&from, &to);
    ok(&world.apply(&plan_path));
    let dirs = journal_dirs(&world.journal);
    assert_eq!(dirs.len(), 1);
    ok(&world.fbraid(&[&"rollback", &dirs[0]]));
    assert_same(&before, &snapshot(&world.base));

    ok(&world.fbraid(&[&"rollback", &dirs[0]]));
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn rollback_of_an_unknown_id_fails() {
    let world = World::new();
    fails(&world.rollback("no-such-plan"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn apply_twice_is_refused_and_changes_nothing() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, _) = world.plan(&from, &to);
    ok(&world.apply(&plan_path));
    let after_first = snapshot(&world.base);
    fails(&world.apply(&plan_path));
    assert_same(&after_first, &snapshot(&world.base));
    assert_eq!(journal_dirs(&world.journal).len(), 1);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn apply_after_the_destination_appeared_is_refused() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, _) = world.plan(&from, &to);
    write(&to.join("squatter.txt"), "someone else\n");
    let before = snapshot(&world.base);
    let message = fails(&world.apply(&plan_path));
    assert!(message.contains("already exists"), "{message}");
    assert_same(&before, &snapshot(&world.base));
    assert!(from.join("README.md").exists());
}

#[test]
fn plan_for_a_missing_path_fails_without_writing_a_plan() {
    let world = World::new();
    let out = world.base.join("plans/missing.json");
    let output = world.fbraid(&[
        &"plan",
        &world.root.join("nope"),
        &world.root.join("elsewhere"),
        &"--out",
        &out,
        &"--json",
    ]);
    fails(&output);
    assert!(output.stdout.is_empty());
    assert!(!out.exists());
}

#[test]
fn plan_into_itself_is_blocked() {
    let world = World::new();
    let (from, _) = simple_project(&world);
    let (plan_path, plan) = world.plan(&from, &from.join("inner"));
    assert!(!plan["blockers"].as_array().unwrap().is_empty());
    fails(&world.apply(&plan_path));
    assert!(from.join("README.md").exists());
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn project_with_nested_repository_and_submodule() {
    let world = World::new();
    let upstream = world.base.join("upstream/lib");
    world.repo(&upstream);
    let from = world.root.join("personal/super");
    let to = world.root.join("work/deep/super");
    world.repo(&from);
    world.git(
        &from,
        &["submodule", "add", "-q", upstream.to_str().unwrap(), "sub"],
    );
    world.git(&from, &["commit", "-q", "-m", "submodule"]);
    let nested = from.join("vendor/nested");
    world.repo(&nested);
    write(&nested.join("wip.txt"), "wip\n");
    let heads: Vec<String> = [&from, &from.join("sub"), &nested]
        .iter()
        .map(|dir| world.git(dir, &["rev-parse", "HEAD"]))
        .collect();
    let status = world.git(&from, &["status", "--porcelain"]);
    let before = snapshot(&world.base);

    let plan = world.full_move(&from, &to);
    let snapshots = plan["git_before"].as_array().unwrap();
    assert_eq!(snapshots.len(), 3, "{plan:#}");

    let moved: Vec<String> = [&to, &to.join("sub"), &to.join("vendor/nested")]
        .iter()
        .map(|dir| world.git(dir, &["rev-parse", "HEAD"]))
        .collect();
    assert_eq!(heads, moved);
    assert_eq!(world.git(&to, &["status", "--porcelain"]), status);
    assert_eq!(
        world.git(&to.join("vendor/nested"), &["status", "--porcelain"]),
        "?? wip.txt\n"
    );
    world.git(&to, &["submodule", "status"]);

    let id = plan["id"].as_str().unwrap();
    ok(&world.rollback(id));
    assert_same(&before, &snapshot(&world.base));
    assert_eq!(world.git(&from, &["status", "--porcelain"]), status);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn moving_a_linked_worktree_itself() {
    let world = World::new();
    let main = world.root.join("personal/main");
    world.repo(&main);
    let from = world.root.join("trees/feature");
    let to = world.root.join("trees-moved/feature");
    world.git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            from.to_str().unwrap(),
        ],
    );
    let before = snapshot(&world.base);

    let plan = world.full_move(&from, &to);
    assert!(step_kinds(&plan).contains(&"repair_worktrees".to_owned()));
    let list = world.git(&main, &["worktree", "list", "--porcelain"]);
    assert!(
        list.contains(&format!("worktree {}", to.display())),
        "{list}"
    );
    assert!(
        !list.contains(&format!("worktree {}\n", from.display())),
        "{list}"
    );
    assert_eq!(world.git(&to, &["branch", "--show-current"]), "feature\n");

    ok(&world.rollback(plan["id"].as_str().unwrap()));
    let list = world.git(&main, &["worktree", "list", "--porcelain"]);
    assert!(
        list.contains(&format!("worktree {}", from.display())),
        "{list}"
    );
    assert_eq!(world.git(&from, &["branch", "--show-current"]), "feature\n");
    assert_same(&before, &snapshot(&world.base));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn moving_a_main_repository_whose_worktree_is_outside_every_root() {
    let world = World::new();
    let from = world.root.join("personal/main");
    let to = world.root.join("work/main");
    world.repo(&from);
    let outside = world.base.join("elsewhere/feature");
    world.git(
        &from,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            outside.to_str().unwrap(),
        ],
    );
    let before = snapshot(&world.base);

    let plan = world.full_move(&from, &to);
    assert_eq!(
        world.git(&outside, &["branch", "--show-current"]),
        "feature\n"
    );
    assert!(read(&outside.join(".git")).contains(to.to_str().unwrap()));

    ok(&world.rollback(plan["id"].as_str().unwrap()));
    assert_eq!(
        world.git(&outside, &["branch", "--show-current"]),
        "feature\n"
    );
    assert_same(&before, &snapshot(&world.base));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn cyrillic_and_spaces_in_both_paths() {
    let world = World::new();
    let from = world.root.join("личное/мой проект");
    let to = world.root.join("работа/новая папка/мой проект");
    world.repo(&from);
    let conf = world.config_dir.join("путь с пробелом/настройки.conf");
    write(
        &conf,
        format!(
            "a={}/файл.txt\nb=~/Projects/личное/мой проект\nc=file://{}\n",
            from.display(),
            percent_encode(from.to_str().unwrap())
        ),
    );
    let before = snapshot(&world.base);
    let plan = world.full_move(&from, &to);
    assert_eq!(
        read(&conf),
        format!(
            "a={}/файл.txt\nb=~/Projects/работа/новая папка/мой проект\nc=file://{}\n",
            to.display(),
            percent_encode(to.to_str().unwrap())
        )
    );
    ok(&world.rollback(plan["id"].as_str().unwrap()));
    assert_same(&before, &snapshot(&world.base));
}

fn percent_encode(path: &str) -> String {
    path.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn crlf_bom_and_several_references_on_one_line() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let other = world.root.join("personal/other");
    std::fs::create_dir_all(&other).unwrap();
    let crlf = world.config_dir.join("crlf.conf");
    write(
        &crlf,
        format!(
            "x={0}/a\r\ny={0}/b z=~/Projects/personal/tool/c\r\n",
            from.display()
        ),
    );
    let bom = world.config_dir.join("bom.conf");
    write(&bom, format!("\u{feff}{0} и {0}/ещё\n", from.display()));
    let inside = from.join("docs/links.md");
    write(
        &inside,
        format!(
            "[o](../../other/x) [s]({0}/README.md) [p](../README.md) file://{1}/README.md\n",
            from.display(),
            percent_encode(from.to_str().unwrap())
        ),
    );
    std::fs::create_dir_all(other.join("x")).unwrap();
    let before = snapshot(&world.base);

    let plan = world.full_move(&from, &to);
    assert_eq!(
        read(&crlf),
        format!(
            "x={0}/a\r\ny={0}/b z=~/Projects/work/tool/c\r\n",
            to.display()
        )
    );
    assert_eq!(read(&bom), format!("\u{feff}{0} и {0}/ещё\n", to.display()));
    assert_eq!(
        read(&to.join("docs/links.md")),
        format!(
            "[o](../../../personal/other/x) [s]({0}/README.md) [p](../README.md) file://{1}/README.md\n",
            to.display(),
            percent_encode(to.to_str().unwrap())
        )
    );
    ok(&world.rollback(plan["id"].as_str().unwrap()));
    assert_same(&before, &snapshot(&world.base));
}

// Unix modes; Windows has only the read-only attribute.
#[cfg(unix)]
#[test]
fn file_modes_are_preserved() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let script = world.config_dir.join("bin/run.sh");
    write(&script, format!("#!/bin/sh\ncd {}\n", from.display()));
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let read_only = world.config_dir.join("frozen.conf");
    write(&read_only, format!("path={}\n", from.display()));
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o444)).unwrap();
    let before = snapshot(&world.base);

    let plan = world.full_move(&from, &to);
    assert_eq!(read(&script), format!("#!/bin/sh\ncd {}\n", to.display()));
    assert_eq!(mode(&script), 0o755);
    assert_eq!(read(&read_only), format!("path={}\n", to.display()));
    assert_eq!(mode(&read_only), 0o444);

    ok(&world.rollback(plan["id"].as_str().unwrap()));
    assert_same(&before, &snapshot(&world.base));
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn symlinked_file_outside_roots_keeps_its_link() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let source = world.base.join("dotfiles/shell.conf");
    write(&source, format!("cd {}\n", from.display()));
    let link = world.config_dir.join("shell.conf");
    support::symlink(&source, &link).unwrap();

    world.full_move(&from, &to);
    let metadata = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        metadata.file_type().is_symlink(),
        "link was replaced by a regular file; source now reads {:?}",
        read(&source)
    );
    assert_eq!(read(&source), format!("cd {}\n", to.display()));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn symlinked_file_inside_roots_is_edited_once() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let source = world.config_dir.join("real.conf");
    write(&source, format!("cd {}\n", from.display()));
    let link = world.config_dir.join("alias.conf");
    support::symlink("real.conf", &link).unwrap();

    let (plan_path, plan) = world.plan(&from, &to);
    let edited = edited_files(&plan);
    ok(&world.apply(&plan_path));
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "link replaced by a regular file; plan edited {edited:?}"
    );
    assert_eq!(read(&source), format!("cd {}\n", to.display()));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn hard_linked_file_stays_linked() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let twin = world.base.join("dotfiles/twin.conf");
    write(&twin, format!("cd {}\n", from.display()));
    let linked = world.config_dir.join("hard.conf");
    std::fs::hard_link(&twin, &linked).unwrap();

    let (plan_path, plan) = world.plan(&from, &to);
    let mentions_hard_link = plan["manual"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["file"] == linked.to_str().unwrap());
    ok(&world.apply(&plan_path));
    let same_inode =
        forgebraid_core::file_identity(&twin) == forgebraid_core::file_identity(&linked);
    assert!(
        same_inode || mentions_hard_link,
        "hard link broken without warning: {:?} vs {:?}",
        read(&twin),
        read(&linked)
    );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn hand_added_edit_outside_the_roots_is_refused() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, mut plan) = world.plan(&from, &to);
    let victim = world.base.join("outside/secret.txt");
    write(&victim, "keep me\n");
    let edited = world.base.join("outside/edited.tmp");
    write(&edited, "owned\n");
    let after = sha256(&edited);
    plan["steps"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "kind": "edit_file",
            "file": victim,
            "file_after": victim,
            "before": sha256(&victim),
            "after": after,
            "edits": [{"line": 1, "column": 1, "old": "keep me", "new": "owned"}]
        }));
    std::fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).unwrap();
    let before = snapshot(&world.base);

    let message = fails(&world.apply(&plan_path));
    assert!(message.contains("fresh plan"), "{message}");
    assert_eq!(read(&victim), "keep me\n");
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn hand_edited_destination_is_refused() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, mut plan) = world.plan(&from, &to);
    let elsewhere = world.base.join("stolen");
    plan["to"] = Value::from(elsewhere.to_str().unwrap());
    plan["steps"][0]["to"] = Value::from(elsewhere.to_str().unwrap());
    std::fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).unwrap();
    let before = snapshot(&world.base);
    fails(&world.apply(&plan_path));
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn journal_inside_the_moved_folder_is_refused() {
    let world = World::new();
    let (from, to) = simple_project(&world);
    let (plan_path, _) = world.plan(&from, &to);
    let before = snapshot(&world.base);
    let output = world.fbraid(&[&"apply", &plan_path, &"--journal", &from.join(".journal")]);
    let after = snapshot(&world.base);
    let changed: Vec<String> = before
        .iter()
        .filter(|(path, entry)| after.get(*path) != Some(entry))
        .map(|(path, _)| path.display().to_string())
        .collect();
    assert!(
        !output.status.success() && changed.is_empty(),
        "folder moved: {}, changed {changed:?}\n{}",
        to.exists(),
        describe(&output)
    );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "moves are blocked on Windows until the active-process check exists (phase b2)"
)]
fn a_plan_without_its_worktree_repair_is_refused() {
    let world = World::new();
    let from = world.root.join("personal/main");
    let to = world.root.join("work/main");
    world.repo(&from);
    let outside = world.base.join("elsewhere/feature");
    world.git(
        &from,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            outside.to_str().unwrap(),
        ],
    );
    let (plan_path, mut plan) = world.plan(&from, &to);
    plan["steps"]
        .as_array_mut()
        .unwrap()
        .retain(|step| step["kind"] != "repair_worktrees");
    std::fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).unwrap();
    let stderr = String::from_utf8_lossy(&world.apply(&plan_path).stderr).into_owned();
    assert!(stderr.contains("required step"), "{stderr}");
    assert!(
        from.exists(),
        "a plan without the worktree repair is refused before any change"
    );
    let _ = &outside;
}
