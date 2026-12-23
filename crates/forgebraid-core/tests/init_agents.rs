use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::create::{InitAgents, InitError, init_agents, init_agents_plan};

fn request(dir: &Path, home: &Path, agents: Vec<Agent>) -> InitAgents {
    InitAgents {
        dir: dir.to_owned(),
        agents,
        claude_home: Some(home.to_owned()),
    }
}

#[test]
fn sets_up_missing_files_and_keeps_existing_ones() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("service");
    let home = root.path().join("claude");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("AGENTS.md"), "mine\n").unwrap();
    std::fs::write(project.join(".gitignore"), "target\n").unwrap();
    let request = request(&project, &home, vec![Agent::ClaudeCode, Agent::Codex]);

    let plan = init_agents_plan(&request).unwrap();
    assert!(plan.files.contains(&project.join("CLAUDE.md")));
    assert!(plan.files.contains(&project.join(".gitignore")));
    assert!(plan.kept.contains(&project.join("AGENTS.md")));
    assert!(
        plan.files
            .iter()
            .any(|file| file.ends_with("memory/MEMORY.md"))
    );
    assert!(!project.join("CLAUDE.md").exists(), "a plan writes nothing");

    let created = init_agents(&request).unwrap();
    assert_eq!(
        std::fs::read_to_string(project.join("AGENTS.md")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join(".gitignore")).unwrap(),
        "target\nCLAUDE.local.md\nAGENTS.override.md\n"
    );
    assert_eq!(created.agent_data.len(), 1);
    assert!(created.agent_data[0].starts_with(&home));

    let again = init_agents_plan(&request).unwrap();
    assert!(again.files.is_empty(), "{:?}", again.files);
}

#[test]
fn needs_a_folder_and_an_agent() {
    let root = tempfile::tempdir().unwrap();
    assert!(matches!(
        init_agents(&request(root.path(), root.path(), vec![])),
        Err(InitError::NoAgents)
    ));
    assert!(matches!(
        init_agents(&request(
            &root.path().join("missing"),
            root.path(),
            vec![Agent::Codex]
        )),
        Err(InitError::NotAFolder(_))
    ));
}

#[cfg(unix)]
#[test]
fn init_never_reads_or_writes_through_an_ignore_symlink() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let external = root.path().join("outside");
    let request = request(&project, root.path(), vec![Agent::Codex]);
    std::os::unix::fs::symlink(&external, project.join(".gitignore")).unwrap();
    assert!(init_agents_plan(&request).is_err());
    assert!(init_agents(&request).is_err());
    assert!(!external.exists());
    std::fs::write(&external, "keep").unwrap();
    assert!(init_agents_plan(&request).is_err());
    assert!(init_agents(&request).is_err());
    assert!(!project.join("AGENTS.md").exists());
    assert_eq!(std::fs::read_to_string(external).unwrap(), "keep");
}

#[test]
fn init_refuses_to_edit_a_hard_linked_ignore_file() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let external = root.path().join("outside");
    std::fs::write(&external, "keep").unwrap();
    std::fs::hard_link(&external, project.join(".gitignore")).unwrap();
    let request = request(&project, root.path(), vec![Agent::Codex]);
    assert!(init_agents_plan(&request).is_err());
    assert!(init_agents(&request).is_err());
    assert!(!project.join("AGENTS.md").exists());
    assert_eq!(std::fs::read_to_string(external).unwrap(), "keep");
}
