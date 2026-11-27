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
    std::os::unix::fs::symlink("AGENTS.md", linked.join("GEMINI.md")).unwrap();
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
            "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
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

#[test]
fn launch_plans_are_argv_only() {
    let fake = Fake::new();
    let project = fake.project("my.app");
    let plan = launch::plan(
        Agent::ClaudeCode,
        &project,
        Mode::Resume("abc-123".into()),
        &LaunchOptions {
            tmux_socket: Some("agents".into()),
            shell: Some("/bin/zsh".into()),
            terminal: None,
        },
    )
    .unwrap();
    let dir = project.to_str().unwrap();
    let argv: Vec<&str> = plan.argv.iter().map(|arg| arg.to_str().unwrap()).collect();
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
            "my-app-claude-abc-123",
            "-c",
            dir,
            "/bin/zsh",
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
            "my-app-codex",
            "-c",
            dir,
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
