mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

struct Home {
    _dir: tempfile::TempDir,
    home: PathBuf,
    xdg_config: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(dir.path()).unwrap();
        let home = root.join("home dir");
        let xdg_config = root.join("xdg config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&xdg_config).unwrap();
        Self {
            _dir: dir,
            home,
            xdg_config,
        }
    }

    fn default_config(&self) -> PathBuf {
        self.xdg_config.join("forgebraid/config.toml")
    }

    fn write_default_config(&self, text: &str) -> PathBuf {
        let path = self.default_config();
        write(&path, text);
        path
    }

    fn command(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fbraid"));
        command
            .args(args)
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", self.home.join("AppData").join("Roaming"))
            .env("XDG_CONFIG_HOME", &self.xdg_config)
            .env("XDG_STATE_HOME", self.home.join(".local/state"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"))
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(&self.home, args)
            .output()
            .expect("fbraid runs")
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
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

fn json(output: &Output) -> Value {
    serde_json::from_str(&stdout(output)).expect("valid JSON")
}

fn git(dir: &Path, args: &[&str]) {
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
            "user.name=Test User",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    git(path, &["init", "-q"]);
    write(&path.join("README.md"), "test\n");
    git(path, &["add", "README.md"]);
    git(path, &["commit", "-q", "-m", "init"]);
}

#[test]
fn config_path_follows_the_flag_then_xdg_then_home() {
    let home = Home::new();
    let explicit = home.home.join("elsewhere/my config.toml");
    let path = stdout(&home.run(&["--config", explicit.to_str().unwrap(), "config", "path"]));
    assert_eq!(Path::new(path.trim_end()), explicit);

    let path = stdout(&home.run(&["config", "path"]));
    assert_eq!(Path::new(path.trim_end()), home.default_config());

    let output = home
        .command(&home.home, &["config", "path"])
        .env("XDG_CONFIG_HOME", "")
        .output()
        .unwrap();
    let fallback = if cfg!(windows) {
        home.home.join("AppData/Roaming/forgebraid/config.toml")
    } else {
        home.home.join(".config/forgebraid/config.toml")
    };
    assert_eq!(Path::new(stdout(&output).trim_end()), fallback);
}

#[test]
fn config_path_works_even_when_the_config_is_broken() {
    let home = Home::new();
    home.write_default_config("colour = \"blue\"\n");
    let path = stdout(&home.run(&["config", "path"]));
    assert_eq!(Path::new(path.trim_end()), home.default_config());
}

#[test]
fn config_show_prints_toml_and_json_that_read_back() {
    let home = Home::new();
    let text = "# mine\nprojects_root = \"~/Code\"\npersonal_remotes = [\"git.example.org/alice\"]\neditor = [\"zed\", \"{path}\"]\nlaunch_via_shell = false\n";
    home.write_default_config(text);

    let shown = stdout(&home.run(&["config", "show"]));
    let reparsed: toml::Table = toml::from_str(&shown).unwrap();
    let original: toml::Table = toml::from_str(text).unwrap();
    assert_eq!(reparsed, original, "{shown}");

    let value = json(&home.run(&["config", "show", "--json"]));
    assert_eq!(value["projects_root"], "~/Code");
    assert_eq!(value["editor"], serde_json::json!(["zed", "{path}"]));
    assert_eq!(value["launch_via_shell"], false);
    assert!(value.get("tmux_socket").is_none(), "{value}");

    let empty = Home::new();
    assert_eq!(stdout(&empty.run(&["config", "show"])), "");
    assert_eq!(
        json(&empty.run(&["config", "show", "--json"])),
        serde_json::json!({})
    );
}

#[test]
fn config_show_fails_on_a_broken_config() {
    let home = Home::new();
    home.write_default_config("projects_root = [unterminated");
    let output = home.run(&["config", "show"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let output = home.run(&["--config", "/nonexistent/forgebraid.toml", "config", "show"]);
    assert!(!output.status.success());
}

#[test]
fn config_check_exits_one_and_names_each_key() {
    let home = Home::new();
    let root = home.home.join("Projects");
    std::fs::create_dir_all(&root).unwrap();
    home.write_default_config(
        "personal_remotes = [\"git@github.com:alice\", \"git.example.org\"]\ntmux_socket = \"a/b\"\neditor = [\"e\", \"--file={path}\"]\n",
    );
    let output = home.run(&["config", "check"]);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    let keys: Vec<&str> = text
        .lines()
        .map(|line| line.split_once(':').unwrap().0)
        .collect();
    assert_eq!(
        keys,
        ["personal_remotes", "tmux_socket", "editor"],
        "{text}"
    );
}

#[test]
fn config_check_is_quiet_on_a_good_config_and_expands_the_home() {
    let home = Home::new();
    std::fs::create_dir_all(home.home.join("Code")).unwrap();
    home.write_default_config("projects_root = \"~/Code\"\neditor = [\"zed\"]\n");
    let output = home.run(&["config", "check"]);
    assert_eq!(stdout(&output), "");
}

#[test]
fn config_check_reports_a_config_it_cannot_read() {
    let home = Home::new();
    home.write_default_config("projects_root = \"~/Code\"\ncolour = \"blue\"\n");
    let output = home.run(&["config", "check"]);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("colour"), "{text}");
}

#[cfg(not(windows))]
#[test]
fn edit_dry_run_prints_a_shell_safe_command() {
    let home = Home::new();
    let project = home.home.join("it's a project");
    std::fs::create_dir_all(&project).unwrap();
    home.write_default_config("editor = [\"code\", \"--new-window\"]\n");
    let line = stdout(&home.run(&["edit", project.to_str().unwrap(), "--dry-run"]));
    let (cd, command) = line.trim_end().split_once(" && ").unwrap();
    assert_eq!(
        shell_words(cd),
        ["cd", "-P", "--", project.to_str().unwrap()],
        "{line}"
    );
    assert_eq!(
        shell_words(command),
        ["code", "--new-window", project.to_str().unwrap()],
        "{line}"
    );
}

#[cfg(windows)]
#[test]
fn edit_dry_run_prints_a_powershell_safe_command() {
    let home = Home::new();
    let project = home.home.join("it's a project");
    std::fs::create_dir_all(&project).unwrap();
    home.write_default_config("editor = [\"code\", \"--new-window\"]\n");
    let line = stdout(&home.run(&["edit", project.to_str().unwrap(), "--dry-run"]));
    let quoted = project.to_str().unwrap().replace('\'', "''");
    let code = forgebraid_core::detect::which("code")
        .map(|path| path.to_string_lossy().replace('\'', "''"))
        .unwrap_or_else(|| "code".into());
    assert_eq!(
        line.trim_end(),
        format!("Set-Location -LiteralPath '{quoted}'; & '{code}' '--new-window' '{quoted}'")
    );
}

#[cfg(not(windows))]
fn shell_words(line: &str) -> Vec<String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("printf '%s\\0' {line}"))
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_owned)
        .collect()
}

#[test]
fn edit_json_with_a_relative_file_resolves_against_the_working_directory() {
    let home = Home::new();
    let project = home.home.join("proj");
    write(&project.join("docs/notes.md"), "x");
    home.write_default_config("editor = [\"zed\", \"{path}\", \"{path}\"]\n");
    let output = home
        .command(&project, &["edit", "docs/notes.md", "--dry-run", "--json"])
        .output()
        .unwrap();
    let plan = json(&output);
    let file = project.join("docs").join("notes.md");
    assert_eq!(plan["path"], file.to_str().unwrap());
    assert_eq!(plan["dir"], project.join("docs").to_str().unwrap());
    assert_eq!(plan["origin"], "config");
    assert_eq!(plan["in_terminal"], false);
    assert_eq!(
        plan["argv"],
        serde_json::json!(["zed", file.to_str().unwrap(), file.to_str().unwrap()])
    );

    let output = home
        .command(&project, &["edit", "--dry-run", "--json"])
        .output()
        .unwrap();
    let plan = json(&output);
    assert_eq!(plan["path"], project.to_str().unwrap());
    assert_eq!(plan["dir"], project.to_str().unwrap());
}

#[test]
fn edit_falls_back_to_visual_then_editor_in_a_terminal() {
    let home = Home::new();
    let project = home.home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    home.write_default_config("terminal = [\"kitty\", \"--class\", \"{class}\"]\n");
    let run = |visual: Option<&str>, editor: Option<&str>| {
        let mut command = home.command(&project, &["edit", "--dry-run", "--json"]);
        if let Some(visual) = visual {
            command.env("VISUAL", visual);
        }
        if let Some(editor) = editor {
            command.env("EDITOR", editor);
        }
        command.output().unwrap()
    };
    let plan = json(&run(None, Some("nvim -p")));
    assert_eq!(plan["origin"], "environment");
    assert_eq!(plan["in_terminal"], true);
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_str().unwrap())
        .collect();
    assert_eq!(argv[0], "kitty");
    assert!(argv.contains(&"forgebraid-editor"), "{argv:?}");
    assert_eq!(
        argv[argv.len() - 3..],
        ["nvim", "-p", project.to_str().unwrap()]
    );

    let plan = json(&run(Some("'my vi' -R"), Some("nano")));
    let argv = plan["argv"].as_array().unwrap();
    assert_eq!(argv[argv.len() - 3], "my vi");

    let plan = json(&run(Some("   "), Some("nano")));
    let argv = plan["argv"].as_array().unwrap();
    assert_eq!(argv[argv.len() - 2], "nano");

    let output = run(Some("'unterminated"), Some("nano"));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unterminated"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    home.write_default_config("editor_in_terminal = false\n");
    let plan = json(&run(None, Some("nvim")));
    assert_eq!(plan["in_terminal"], false);
    assert_eq!(
        plan["argv"],
        serde_json::json!(["nvim", project.to_str().unwrap()])
    );
}

#[test]
fn edit_errors_name_the_problem() {
    let home = Home::new();
    let project = home.home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let output = home
        .command(&project, &["edit", "--dry-run"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no editor"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    home.write_default_config("editor = [\"zed\"]\n");
    let output = home
        .command(&project, &["edit", "missing.md", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("does not exist"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn list_tree_shows_groups_folders_and_nested_projects() {
    let home = Home::new();
    let root = home.home.join("projects root");
    write(&root.join("work/AGENTS.md"), "shared\n");
    repo(&root.join("work/api"));
    repo(&root.join("work/Web"));
    repo(&root.join("work/api/plugins/extra"));
    repo(&root.join("solo"));
    repo(&root.join("deep/x/y"));
    home.write_default_config("");
    let root_arg = root.to_str().unwrap();

    let value = json(&home.run(&["list", "--root", root_arg, "--tree", "--json"]));
    let nodes = value["tree"].as_array().unwrap();
    let names: Vec<&str> = nodes
        .iter()
        .map(|node| node["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["deep", "solo", "work"]);
    assert_eq!(nodes[0]["kind"]["type"], "folder");
    assert_eq!(nodes[1]["kind"]["type"], "project");
    assert_eq!(nodes[2]["kind"]["type"], "group");
    assert_eq!(nodes[2]["projects"], 3);
    let work_children: Vec<&str> = nodes[2]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["name"].as_str().unwrap())
        .collect();
    assert_eq!(work_children, ["api", "Web"]);
    let api = &nodes[2]["children"][0];
    assert_eq!(api["projects"], 2);
    assert_eq!(api["children"][0]["name"], "plugins");
    assert_eq!(api["children"][0]["kind"]["type"], "folder");
    assert_eq!(
        api["children"][0]["children"][0]["relative"],
        support::native("work/api/plugins/extra")
    );

    let catalogue = &value;
    let index = nodes[1]["kind"]["index"].as_u64().unwrap() as usize;
    assert_eq!(catalogue["projects"][index]["relative"], "solo");

    let table = stdout(&home.run(&["list", "--root", root_arg, "--tree"]));
    let first_cells: Vec<&str> = table
        .lines()
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .map(|line| line.split("  ").next().unwrap_or_default())
        .collect();
    assert!(table.contains("work/ (group)"), "{table}");
    assert!(table.contains("\n  api"), "{table}");
    assert!(table.contains("\n    plugins/"), "{table}");
    assert!(table.contains("\n      extra"), "{table}");
    assert!(first_cells.contains(&"deep/"), "{table}");
}

#[test]
fn list_tree_on_an_empty_root_is_empty() {
    let home = Home::new();
    let root = home.home.join("empty root");
    std::fs::create_dir_all(&root).unwrap();
    let value = json(&home.run(&["list", "--root", root.to_str().unwrap(), "--tree", "--json"]));
    assert_eq!(value["tree"], serde_json::json!([]));
    assert_eq!(value["projects"], serde_json::json!([]));
}
