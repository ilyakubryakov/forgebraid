mod support;

mod hub_common;

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::claude;
use forgebraid_core::hub::instructions::{self, FileKind, Relation, Scope, Via};
use forgebraid_core::hub::launch::{self, LaunchOptions, Mode};
use forgebraid_core::hub::memory::{self, Location, Problem};
use hub_common::{Fake, snapshot, write};

#[test]
fn drift_between_instruction_files() {
    let fake = Fake::new();
    let homes = fake.homes();

    let imported = fake.project("imported");
    write(&imported.join("AGENTS.md"), "# Rules\nBe brief.\n");
    write(&imported.join("CLAUDE.md"), "@AGENTS.md\n");
    write(&imported.join("CLAUDE.local.md"), "@AGENTS.override.md\n");
    let report = instructions::report(&homes, &imported);
    assert_eq!(report.drift.len(), 1);
    assert_eq!(
        report.drift[0].relation,
        Relation::Same { via: Via::Import }
    );
    assert!(report.drift[0].left.ends_with("CLAUDE.md"));
    assert_eq!(report.missing_imports.len(), 1);
    assert!(
        report.missing_imports[0]
            .target
            .ends_with("AGENTS.override.md")
    );

    let linked = fake.project("linked");
    write(&linked.join("AGENTS.md"), "shared\n");
    support::symlink("AGENTS.md", linked.join("GEMINI.md")).unwrap();
    let report = instructions::report(&homes, &linked);
    assert_eq!(report.drift.len(), 1);
    assert_eq!(
        report.drift[0].relation,
        Relation::Same { via: Via::Symlink }
    );
    let gemini = report
        .files
        .iter()
        .find(|file| file.path.ends_with("GEMINI.md"))
        .unwrap();
    assert_eq!(gemini.symlink_target.as_deref(), Some("AGENTS.md".as_ref()));
    assert_eq!(gemini.agents, [Agent::Antigravity]);

    let differing = fake.project("differing");
    write(&differing.join("AGENTS.md"), "one\ntwo\nthree\n");
    write(&differing.join("CLAUDE.md"), "one\n2\nthree\n");
    let report = instructions::report(&homes, &differing);
    let Relation::Differ { diff: Some(diff) } = &report.drift[0].relation else {
        panic!("expected a diff: {:?}", report.drift);
    };
    assert!(
        diff.contains("@@ -1,3 +1,3 @@\n one\n-2\n+two\n three\n"),
        "{diff}"
    );
}

#[test]
fn lists_agent_files_and_parses_rule_triggers() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    write(
        &project.join(".agents/rules/style.md"),
        "---\ntrigger: glob\nglob: \"*.rs\"\ndescription: Rust style\n---\nUse rustfmt.\n",
    );
    write(&project.join(".agents/rules/plain.md"), "No frontmatter.\n");
    write(&project.join(".claude/settings.json"), "{}");
    write(
        &project.join(".claude/skills/deploy/SKILL.md"),
        "---\nname: deploy\n---\n",
    );
    write(&project.join(".claude/commands/check.md"), "check\n");
    write(&homes.claude.join("CLAUDE.md"), "global\n");
    write(
        &homes.codex.join("config.toml"),
        &format!(
            "[projects.'{}']\ntrust_level = \"trusted\"\n",
            project.display()
        ),
    );
    let report = instructions::report(&homes, &project);
    let rule = report
        .rules
        .iter()
        .find(|rule| rule.path.ends_with("style.md"))
        .unwrap();
    assert_eq!(rule.trigger.as_deref(), Some("glob"));
    assert_eq!(rule.glob.as_deref(), Some("*.rs"));
    assert_eq!(rule.description.as_deref(), Some("Rust style"));
    let plain = report
        .rules
        .iter()
        .find(|rule| rule.path.ends_with("plain.md"))
        .unwrap();
    assert_eq!(plain.trigger, None);
    let kinds: Vec<(FileKind, Scope)> = report
        .files
        .iter()
        .filter(|file| file.scope != Scope::Ancestor)
        .map(|file| (file.kind, file.scope))
        .collect();
    assert_eq!(
        kinds,
        [
            (FileKind::Settings, Scope::Project),
            (FileKind::Command, Scope::Project),
            (FileKind::Skill, Scope::Project),
            (FileKind::Rule, Scope::Project),
            (FileKind::Rule, Scope::Project),
            (FileKind::Instructions, Scope::Global),
        ]
    );
    let codex = report
        .agents
        .iter()
        .find(|status| status.agent == Agent::Codex)
        .unwrap();
    assert_eq!(codex.trusted, Some(true));
    assert!(!codex.configured);
}

#[test]
fn memory_lint_reports_problems_without_changes() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let dir = claude::project_folder(&homes, &project).join("memory");
    write(
        &dir.join("MEMORY.md"),
        "- [Brief](brief.md) - the brief\n- [Gone](gone.md) - deleted\n- [Dup](dup.md)\n",
    );
    write(
        &dir.join("brief.md"),
        "---\nname: brief\ndescription: Project brief\nmetadata:\n  type: project\n---\nText\n",
    );
    write(&dir.join("dup.md"), "---\nname: brief\n---\nAgain\n");
    write(&dir.join("stray.md"), "no frontmatter\n");
    let before = snapshot(&dir);
    let report = memory::report(&homes, &project);
    assert_eq!(before, snapshot(&dir));
    assert_eq!(report.location, Location::Default);
    assert_eq!(report.index.len(), 3);
    let brief = report
        .files
        .iter()
        .find(|file| file.path.ends_with("brief.md"))
        .unwrap();
    assert_eq!(brief.kind.as_deref(), Some("project"));
    assert!(brief.in_index);
    assert_eq!(
        report.problems,
        [
            Problem::MissingIndexTarget {
                line: 2,
                file: "gone.md".into()
            },
            Problem::NotInIndex {
                file: "stray.md".into()
            },
            Problem::NoFrontmatter {
                file: "stray.md".into()
            },
            Problem::DuplicateName {
                name: "brief".into(),
                files: vec!["brief.md".into(), "dup.md".into()]
            },
        ]
    );
}

#[test]
fn memory_lint_reports_broken_links_and_stale_paths_without_changes() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let dir = claude::project_folder(&homes, &project).join("memory");
    let existing = fake.root().join("projects/app");
    write(
        &dir.join("MEMORY.md"),
        "- [Brief](brief.md) - see [[brief]] and [[gone note]]\n",
    );
    write(
        &dir.join("brief.md"),
        &format!(
            "---\nname: brief\n---\n\
             Links: [ok](brief.md), [web](https://example.org/a/b), [lost](lost.md#part)\n\
             Wiki: [[brief|alias]] [[nowhere]]\n\
             Lives in `{existing}` and ~/Code/moved-away/tool.\n\
             Old copy in /nonexistent-root/old/place, again /nonexistent-root/old/place.\n\
             ```\n[[in code]] /nonexistent-root/in/code\n```\n\
             Inline `[[spanned]]` is code too.\n",
            existing = existing.display()
        ),
    );
    let before = snapshot(&dir);
    let report = memory::report(&homes, &project);
    assert_eq!(before, snapshot(&dir));
    let broken = |file: &str, line: usize, target: &str| Problem::BrokenLink {
        file: file.into(),
        line,
        target: target.into(),
    };
    let stale = |line: usize, path: &str| Problem::PossiblyStalePath {
        file: "brief.md".into(),
        line,
        path: path.into(),
    };
    assert_eq!(
        report.problems,
        [
            broken("MEMORY.md", 1, "gone note"),
            broken("brief.md", 4, "lost.md"),
            broken("brief.md", 5, "nowhere"),
            stale(6, "~/Code/moved-away/tool"),
            stale(7, "/nonexistent-root/old/place"),
        ]
    );
}

#[test]
fn memory_location_override_is_reported() {
    let fake = Fake::new();
    let mut homes = fake.homes();
    let project = fake.project("app");
    write(
        &homes.claude.join("settings.json"),
        "{\"autoMemoryDirectory\": \"/somewhere\"}",
    );
    assert!(matches!(
        memory::report(&homes, &project).location,
        Location::Unknown { .. }
    ));
    std::fs::remove_file(homes.claude.join("settings.json")).unwrap();
    homes.claude_memory_override = true;
    assert!(matches!(
        memory::report(&homes, &project).location,
        Location::Unknown { .. }
    ));
}

#[cfg(not(windows))]
fn fake_shell(fake: &Fake, name: &str) -> std::path::PathBuf {
    let path = fake.root().join("bin").join(name);
    write(&path, "#!/bin/false\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

#[cfg(not(windows))]
fn kitty() -> Option<Vec<String>> {
    Some(
        [
            "kitty", "--class", "{class}", "-d", "{dir}", "-T", "{title}",
        ]
        .map(String::from)
        .to_vec(),
    )
}

// tmux and the shell wrapper do not exist on Windows; its plans are tested in the crate.
#[cfg(not(windows))]
#[test]
fn launch_plans_are_argv_only() {
    let fake = Fake::new();
    let project = fake.project("my.app");
    let zsh = fake_shell(&fake, "zsh");
    let plan = launch::plan(
        Agent::ClaudeCode,
        &project,
        Mode::Resume("abc-123".into()),
        &LaunchOptions {
            tmux_socket: Some("agents".into()),
            shell: Some(zsh.clone()),
            terminal: kitty(),
        },
    )
    .unwrap();
    let dir = project.to_str().unwrap();
    let argv: Vec<&str> = plan.argv.iter().map(|arg| arg.to_str().unwrap()).collect();
    let name = plan.session_name.as_str();
    assert!(name.starts_with("my-app-claude-"), "{name}");
    assert_eq!(name.len(), "my-app-claude-".len() + 6 + 1 + 8);
    assert_eq!(
        argv,
        [
            "kitty",
            "--class",
            launch::APP_ID,
            "-d",
            dir,
            "-T",
            "my.app - Claude Code",
            "tmux",
            "-L",
            "agents",
            "new-session",
            "-A",
            "-s",
            name,
            zsh.to_str().unwrap(),
            "-ic",
            "\"$@\"",
            "fbraid",
            "claude",
            "--resume",
            "abc-123",
        ]
    );

    let plan = launch::plan(
        Agent::Codex,
        &project,
        Mode::Continue,
        &LaunchOptions {
            tmux_socket: None,
            shell: None,
            terminal: Some(vec![
                "alacritty".into(),
                "--working-directory".into(),
                "{dir}".into(),
                "-e".into(),
            ]),
        },
    )
    .unwrap();
    let argv: Vec<&str> = plan.argv.iter().map(|arg| arg.to_str().unwrap()).collect();
    let name = plan.session_name.as_str();
    assert!(name.starts_with("my-app-codex-"), "{name}");
    assert_eq!(
        argv,
        [
            "alacritty",
            "--working-directory",
            dir,
            "-e",
            "tmux",
            "new-session",
            "-A",
            "-s",
            name,
            "codex",
            "resume",
            "--last",
        ]
    );
    assert!(
        launch::plan(
            Agent::Antigravity,
            &project,
            Mode::Resume("$(id)".into()),
            &LaunchOptions::default()
        )
        .is_err()
    );
}

#[cfg(not(windows))]
#[test]
fn tmux_never_sees_the_project_path() {
    let fake = Fake::new();
    for name in ["#(touch x)/#{pane_id}", "a[x];", "trailing;"] {
        let project = fake.project(name);
        let plan = launch::plan(
            Agent::ClaudeCode,
            &project,
            Mode::New,
            &LaunchOptions {
                terminal: kitty(),
                ..LaunchOptions::default()
            },
        )
        .unwrap();
        assert_eq!(plan.dir, project);
        let argv: Vec<String> = plan
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv[4], project.to_str().unwrap());
        let tmux = argv.iter().position(|arg| arg == "tmux").unwrap();
        assert!(!argv[tmux..].iter().any(|arg| arg == "-c"), "{argv:?}");
        for arg in &argv[tmux..] {
            assert!(
                !arg.contains('#') && !arg.ends_with(';') && !arg.contains('['),
                "{arg}"
            );
        }
    }
}

#[cfg(not(windows))]
#[test]
fn shells_are_validated_and_only_posix_shells_wrap() {
    let fake = Fake::new();
    let project = fake.project("app");
    let fish = fake_shell(&fake, "fish");
    let with_shell = |shell: &str| {
        launch::plan(
            Agent::Codex,
            &project,
            Mode::New,
            &LaunchOptions {
                shell: Some(shell.into()),
                terminal: kitty(),
                ..LaunchOptions::default()
            },
        )
    };
    let plan = with_shell(fish.to_str().unwrap()).unwrap();
    let tail: Vec<&str> = plan.argv[plan.argv.len() - 3..]
        .iter()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    assert_eq!(tail, ["-s", plan.session_name.as_str(), "codex"]);
    let semicolon = fake_shell(&fake, "sh;");
    assert!(with_shell(semicolon.to_str().unwrap()).is_err());
    assert!(with_shell("zsh").is_err());
    assert!(with_shell(fake.root().join("bin/missing").to_str().unwrap()).is_err());
    let not_executable = fake.root().join("bin/sh");
    write(&not_executable, "");
    // Windows has no executable bit; any file can be a program there.
    #[cfg(unix)]
    assert!(with_shell(not_executable.to_str().unwrap()).is_err());
}

#[test]
fn terminal_placeholders_must_be_whole_arguments() {
    let fake = Fake::new();
    let project = fake.project("app");
    let embedded = launch::plan(
        Agent::Codex,
        &project,
        Mode::New,
        &LaunchOptions {
            terminal: Some(vec!["foot".into(), "--working-directory={dir}".into()]),
            ..LaunchOptions::default()
        },
    );
    assert!(matches!(
        embedded,
        Err(launch::LaunchError::EmbeddedPlaceholder(_))
    ));
}

#[test]
fn instruction_symlinks_to_secrets_are_not_read() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let auth = homes.codex.join("auth.json");
    write(&auth, "{\"token\": \"TOKEN-SECRET\"}\n@leak.md\n");
    write(&project.join("AGENTS.md"), "rules\n");
    support::symlink(&auth, project.join("CLAUDE.md")).unwrap();
    let report = instructions::report(&homes, &project);
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("TOKEN-SECRET"), "{json}");
    assert!(!json.contains("leak.md"), "{json}");
    assert_eq!(
        report.drift[0].relation,
        Relation::Unreadable {
            path: project.join("CLAUDE.md")
        }
    );
}

#[test]
fn instruction_symlinks_to_dotenv_files_are_not_read() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    write(&project.join(".env"), "API_TOKEN=ENV-SECRET\n");
    write(&project.join("AGENTS.md"), "rules\n");
    support::symlink(project.join(".env"), project.join("CLAUDE.md")).unwrap();
    let report = instructions::report(&homes, &project);
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("ENV-SECRET"), "{json}");
    assert_eq!(
        report.drift[0].relation,
        Relation::Unreadable {
            path: project.join("CLAUDE.md")
        }
    );
}

#[test]
fn memory_of_a_shared_folder_is_marked() {
    let fake = Fake::new();
    let homes = fake.homes();
    let first = fake.project("a_b");
    let second = fake.project("a-b");
    let folder = claude::project_folder(&homes, &first);
    write(&folder.join("memory/MEMORY.md"), "");
    write(
        &folder.join("s.jsonl"),
        &hub_common::jsonl(&[hub_common::claude_user(
            "s",
            &second,
            "2026-01-01T00:00:00Z",
            "x",
        )]),
    );
    assert_eq!(
        memory::report(&homes, &first).shared_with,
        std::slice::from_ref(&second)
    );
    assert_eq!(
        memory::report(&homes, &second).shared_with,
        Vec::<std::path::PathBuf>::new()
    );
}
