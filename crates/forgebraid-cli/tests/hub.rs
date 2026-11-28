use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(dir.path()).unwrap();
        for sub in ["home", "proc", "xdg", "project"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        Self { _dir: dir, root }
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn fbraid(&self, args: &[&str]) -> Output {
        let config = self.root.join("config.toml");
        if !config.exists() {
            write(
                &config,
                "tmux_socket = \"agents\"\nlaunch_via_shell = false\nterminal = [\"my-term\", \"{dir}\"]\n",
            );
        }
        Command::new(env!("CARGO_BIN_EXE_fbraid"))
            .arg("--config")
            .arg(&config)
            .args(args)
            .env("HOME", self.root.join("home"))
            .env("USERPROFILE", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("xdg"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_COWORK_MEMORY_PATH_OVERRIDE")
            .env_remove("CLAUDE_CODE_REMOTE_MEMORY_DIR")
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.fbraid(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn open_dry_run_prints_argv_without_spawning() {
    let sandbox = Sandbox::new();
    let project = sandbox.project();
    let dir = project.to_str().unwrap();
    let plan = sandbox.json(&[
        "open",
        "codex",
        dir,
        "--resume",
        "abc-1",
        "--dry-run",
        "--json",
    ]);
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert_eq!(argv[0], "my-term");
    if cfg!(windows) {
        assert!(!argv.contains(&"tmux"), "{argv:?}");
        assert_eq!(&argv[argv.len() - 2..], ["resume", "abc-1"]);
    } else {
        let tmux = argv.iter().position(|arg| *arg == "tmux").unwrap();
        assert_eq!(&argv[tmux + 1..tmux + 3], ["-L", "agents"]);
        assert_eq!(&argv[argv.len() - 3..], ["codex", "resume", "abc-1"]);
    }
    let name = plan["session_name"].as_str().unwrap();
    assert!(name.starts_with("project-codex-"), "{name}");
    assert_eq!(name.len(), "project-codex-".len() + 6 + 1 + 8);

    let text = sandbox.fbraid(&["open", "claude", dir, "--continue", "--dry-run"]);
    assert!(text.status.success());
    let line = String::from_utf8(text.stdout).unwrap();
    if cfg!(windows) {
        assert!(line.starts_with("& 'my-term' "), "{line}");
        assert!(line.trim_end().ends_with("'--continue'"), "{line}");
    } else {
        assert!(line.starts_with("my-term "), "{line}");
        assert!(line.trim_end().ends_with("claude --continue"), "{line}");
    }

    let bad = sandbox.fbraid(&["open", "agy", dir, "--resume", "--x", "--dry-run"]);
    assert!(!bad.status.success());
}

#[test]
fn open_uses_the_default_terminal_of_the_system() {
    let sandbox = Sandbox::new();
    write(
        &sandbox.root.join("config.toml"),
        "tmux_socket = \"agents\"\nlaunch_via_shell = false\n",
    );
    let project = sandbox.project();
    let output = sandbox.fbraid(&[
        "open",
        "codex",
        project.to_str().unwrap(),
        "--dry-run",
        "--json",
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let expected = if cfg!(windows) { "wt.exe" } else { "kitty" };
        assert!(
            !cfg!(target_os = "linux")
                && stderr.contains(expected)
                && stderr.contains("`terminal`"),
            "{stderr}"
        );
        return;
    }
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    let argv: Vec<&str> = plan["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    if cfg!(windows) {
        assert!(argv[0].to_ascii_lowercase().ends_with("wt.exe"), "{argv:?}");
        assert_eq!(argv[1..4], ["-w", "new", "new-tab"]);
        assert_eq!(argv[5], project.to_str().unwrap().replace(';', "\\;"));
        assert!(!argv.contains(&"tmux"), "{argv:?}");
    } else if cfg!(target_os = "macos") {
        assert_eq!(argv[..3], ["/usr/bin/open", "-n", "-a"]);
        assert!(argv[3].ends_with(".app"), "{argv:?}");
        assert_eq!(argv[4..7], ["--args", "-d", project.to_str().unwrap()]);
        assert!(!argv.contains(&"--class"), "{argv:?}");
    } else {
        assert_eq!(argv[..3], ["kitty", "--class", "forgebraid-agent"]);
    }
    assert!(argv[argv.len() - 1].contains("codex"), "{argv:?}");
}

#[test]
fn sessions_agents_and_memory_read_fake_homes() {
    let sandbox = Sandbox::new();
    let project = sandbox.project();
    let slug: String = project
        .to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let folder = sandbox.root.join("home/.claude/projects").join(&slug);
    let record = serde_json::json!({
        "type": "user", "sessionId": "s-1", "cwd": project, "entrypoint": "cli",
        "timestamp": "2026-05-01T12:00:00Z", "message": {"content": "hello there"}
    });
    write(&folder.join("s-1.jsonl"), &format!("{record}\n"));
    write(
        &folder.join("memory/MEMORY.md"),
        "- [Note](note.md) - a note\n",
    );
    write(&folder.join("memory/note.md"), "---\nname: note\n---\nx\n");
    write(&project.join("AGENTS.md"), "shared\n");
    write(&project.join("CLAUDE.md"), "@AGENTS.md\n");

    let proc_root = sandbox.root.join("proc");
    let sessions = sandbox.json(&[
        "sessions",
        project.to_str().unwrap(),
        "--json",
        "--proc-root",
        proc_root.to_str().unwrap(),
    ]);
    assert_eq!(sessions["sessions"][0]["id"], "s-1");
    assert_eq!(sessions["sessions"][0]["title"], "hello there");

    let agents = sandbox.json(&["agents", project.to_str().unwrap(), "--json"]);
    assert_eq!(agents["drift"][0]["relation"]["kind"], "same");
    assert_eq!(agents["drift"][0]["relation"]["via"], "import");

    let memory = sandbox.json(&["memory", project.to_str().unwrap(), "--json"]);
    assert_eq!(memory["problems"].as_array().unwrap().len(), 0);
    assert_eq!(memory["files"][0]["name"], "note");

    let text = sandbox.fbraid(&[
        "sessions",
        project.to_str().unwrap(),
        "--proc-root",
        proc_root.to_str().unwrap(),
    ]);
    assert!(
        String::from_utf8(text.stdout)
            .unwrap()
            .contains("hello there")
    );
}
