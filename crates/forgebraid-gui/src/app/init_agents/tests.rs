use super::*;
use crate::app::tests::{marked_project, task_output, test_args};

fn init(app: &mut App, message: InitMessage) -> Task<Message> {
    app.update(Message::InitAgents(message))
}

fn git(project: &Path, args: &[&str]) {
    let result = std::process::Command::new("git")
        .current_dir(project)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
}

#[test]
fn initializes_a_work_project_only_after_review_and_explicit_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("projects");
    let project = marked_project(&root, "team/plain");
    let configured = marked_project(&root, "team/configured");
    fs::write(configured.join("AGENTS.md"), "Existing instructions").unwrap();
    let prior = marked_project(&root, "team/used-before");
    let homes =
        AgentHomes::under(&temp.path().join("home")).with_proc_root(&temp.path().join("proc"));
    let slug = forgebraid_core::hub::claude::slug(&prior);
    fs::create_dir_all(homes.claude.join("projects").join(slug)).unwrap();
    git(&project, &["init", "--quiet"]);
    git(
        &project,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/team/plain.git",
        ],
    );
    fs::write(project.join(".gitignore"), "local.cache").unwrap();

    let (mut app, scan) = App::with_state(test_args(&root), None, None, Some(homes.clone()));
    let _ = app.update(task_output(scan));
    assert_eq!(app.visible_count(), 3);
    assert!(app.without_agents(&project));
    assert!(!app.without_agents(&configured));
    assert!(!app.without_agents(&prior));
    let _ = app.update(Message::NoAgents(true));
    assert_eq!(app.visible_count(), 1);
    let _ = app.update(Message::Kind(ProjectKind::Work));
    assert!(app.filters.is_active());
    assert_eq!(app.visible_count(), 1);
    assert_eq!(app.selected().unwrap().path, project);
    assert_eq!(ProjectKind::of(app.selected().unwrap()), ProjectKind::Work);

    let pending = init(&mut app, InitMessage::Open(project.clone()));
    let dialog = app.init_dialog.as_ref().unwrap();
    let initial = dialog.id;
    assert_eq!(dialog.name, "plain");
    assert_eq!(dialog.agents, [Agent::ClaudeCode, Agent::Codex]);
    assert!(matches!(dialog.phase, InitPhase::Planning));
    assert_eq!(init(&mut app, InitMessage::Confirm(initial)).units(), 0);

    let updated = init(&mut app, InitMessage::Toggle(Agent::Antigravity, true));
    let _ = app.update(task_output(pending));
    let dialog = app.init_dialog.as_ref().unwrap();
    assert_eq!(dialog.agents, Agent::ALL);
    assert!(matches!(dialog.phase, InitPhase::Planning));
    let _ = app.update(task_output(updated));
    let dialog = app.init_dialog.as_ref().unwrap();
    let id = dialog.id;
    let InitPhase::Review(preview, None) = &dialog.phase else {
        panic!("Expected an initialization plan: {:?}", dialog.phase)
    };
    assert!(preview.extends_gitignore);
    assert!(preview.plan.files.contains(&project.join("AGENTS.md")));
    assert!(preview.plan.files.contains(&project.join("CLAUDE.md")));
    let memory = homes
        .claude
        .join("projects")
        .join(forgebraid_core::hub::claude::slug(&project))
        .join("memory");
    assert!(preview.plan.folders.contains(&memory));
    assert!(preview.plan.files.contains(&memory.join("MEMORY.md")));
    assert!(!project.join("AGENTS.md").exists());
    assert!(!memory.exists());
    assert_eq!(init(&mut app, InitMessage::Confirm(initial)).units(), 0);
    assert_eq!(init(&mut app, InitMessage::ConfirmWork(id)).units(), 0);
    assert_eq!(init(&mut app, InitMessage::Confirm(id)).units(), 0);
    assert_eq!(init(&mut app, InitMessage::Confirm(id)).units(), 0);
    assert!(!project.join("AGENTS.md").exists());

    let dialog = app.init_dialog.as_mut().unwrap();
    let InitPhase::Review(_, Some(shown)) = &mut dialog.phase else {
        panic!("Expected the work confirmation")
    };
    *shown -= Duration::from_secs(1);
    let operation = init(&mut app, InitMessage::ConfirmWork(id));
    assert!(app.blocks_close());
    assert_eq!(init(&mut app, InitMessage::ConfirmWork(id)).units(), 0);
    let _ = init(&mut app, InitMessage::Cancel);
    assert!(app.initializing_agents());

    let result = task_output(operation);
    assert!(matches!(
        result,
        Message::InitAgents(InitMessage::Finished(_, Ok(())))
    ));
    let scan = app.update(result);
    assert!(!app.blocks_close());
    assert!(app.init_dialog.is_none());
    assert!(project.join("AGENTS.md").is_file());
    assert_eq!(
        fs::read_to_string(project.join("CLAUDE.md")).unwrap(),
        "@AGENTS.md\n"
    );
    assert_eq!(
        fs::read_to_string(project.join(".gitignore")).unwrap(),
        "local.cache\nCLAUDE.local.md\nAGENTS.override.md\n"
    );
    assert!(memory.join("MEMORY.md").is_file());
    git(&project, &["diff", "--cached", "--exit-code"]);
    let head = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(!head.status.success());
    let _ = app.update(task_output(scan));
    assert!(!app.without_agents(&project));
    assert_eq!(app.visible_count(), 0);
    let _ = app.update(Message::NoAgents(false));
    assert_eq!(app.selected().unwrap().path, project);
    let _ = app.update(Message::Tab(ProjectTab::Agents));
    assert!(app.activity(&project).hub.loading);
}

#[test]
fn previews_kept_files_and_rechecks_the_plan_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let project = marked_project(temp.path(), "tool");
    let (mut app, scan) = App::with_state(test_args(temp.path()), None, None, None);
    let _ = app.update(task_output(scan));
    fs::write(project.join("AGENTS.md"), "Existing instructions").unwrap();
    let plan = init(&mut app, InitMessage::Open(project.clone()));
    let _ = app.update(task_output(plan));
    let dialog = app.init_dialog.as_ref().unwrap();
    let InitPhase::Review(preview, None) = &dialog.phase else {
        panic!("Expected an initialization plan: {:?}", dialog.phase)
    };
    assert_eq!(preview.plan.kept, [project.join("AGENTS.md")]);
    let id = dialog.id;
    fs::write(project.join(".gitignore"), "local.cache\n").unwrap();
    let operation = init(&mut app, InitMessage::Confirm(id));
    let result = task_output(operation);
    assert!(
        matches!(&result, Message::InitAgents(InitMessage::Finished(_, Err(error))) if error.contains("plan has changed"))
    );
    let scan = app.update(result);
    assert!(app.init_dialog.as_ref().unwrap().error.is_some());
    assert_eq!(
        fs::read_to_string(project.join("AGENTS.md")).unwrap(),
        "Existing instructions"
    );
    assert_eq!(
        fs::read_to_string(project.join(".gitignore")).unwrap(),
        "local.cache\n"
    );
    assert!(!project.join("CLAUDE.md").exists());
    let _ = app.update(task_output(scan));
    assert!(!app.without_agents(&project));
    let retry = init(&mut app, InitMessage::ReviewAgain);
    let _ = app.update(task_output(retry));
    assert_eq!(init(&mut app, InitMessage::Confirm(id)).units(), 0);
    let id = app.init_dialog.as_ref().unwrap().id;
    let initialize = init(&mut app, InitMessage::Confirm(id));
    let result = task_output(initialize);
    assert!(matches!(
        result,
        Message::InitAgents(InitMessage::Finished(_, Ok(())))
    ));
    let scan = app.update(result);
    let _ = app.update(task_output(scan));
    assert!(app.init_dialog.is_none());
    assert_eq!(
        fs::read_to_string(project.join("AGENTS.md")).unwrap(),
        "Existing instructions"
    );
    assert!(project.join("CLAUDE.md").is_file());
}

#[test]
fn a_new_work_remote_invalidates_a_non_work_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let project = marked_project(temp.path(), "tool");
    git(&project, &["init", "--quiet"]);
    let (mut app, scan) = App::new(test_args(temp.path()), None);
    let _ = app.update(task_output(scan));

    let plan = init(&mut app, InitMessage::Open(project.clone()));
    let _ = app.update(task_output(plan));
    let dialog = app.init_dialog.as_ref().unwrap();
    assert!(!dialog.work);
    let id = dialog.id;

    git(
        &project,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/team/tool.git",
        ],
    );
    let operation = init(&mut app, InitMessage::Confirm(id));
    let result = task_output(operation);
    assert!(
        matches!(&result, Message::InitAgents(InitMessage::Finished(_, Err(error))) if error.contains("work repository"))
    );
    let scan = app.update(result);
    assert!(!project.join("AGENTS.md").exists());
    let _ = app.update(task_output(scan));
    assert_eq!(ProjectKind::of(app.selected().unwrap()), ProjectKind::Work);
    let plan = init(&mut app, InitMessage::ReviewAgain);
    let _ = app.update(task_output(plan));
    assert!(app.init_dialog.as_ref().unwrap().work);
}

#[test]
fn a_partial_setup_can_be_replanned_and_finished_after_rescan() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("projects");
    let project = marked_project(&root, "tool");
    let homes = AgentHomes::under(&temp.path().join("home"));
    fs::create_dir_all(&homes.claude).unwrap();
    let blocked = homes.claude.join("projects");
    fs::write(&blocked, "A file where the directory should be").unwrap();

    let (mut app, scan) = App::with_state(test_args(&root), None, None, Some(homes.clone()));
    let _ = app.update(task_output(scan));
    let plan = init(&mut app, InitMessage::Open(project.clone()));
    let _ = app.update(task_output(plan));
    let id = app.init_dialog.as_ref().unwrap().id;
    let result = task_output(init(&mut app, InitMessage::Confirm(id)));
    assert!(matches!(
        result,
        Message::InitAgents(InitMessage::Finished(_, Err(_)))
    ));
    let scan = app.update(result);
    assert!(app.init_dialog.as_ref().unwrap().error.is_some());
    assert!(project.join("AGENTS.md").is_file());

    let _ = app.update(task_output(scan));
    assert!(!app.without_agents(&project));
    fs::remove_file(blocked).unwrap();
    let plan = init(&mut app, InitMessage::ReviewAgain);
    let _ = app.update(task_output(plan));
    let dialog = app.init_dialog.as_ref().unwrap();
    let InitPhase::Review(preview, None) = &dialog.phase else {
        panic!("Expected a new plan after partial setup")
    };
    assert!(preview.plan.kept.contains(&project.join("AGENTS.md")));
    let memory = homes
        .claude
        .join("projects")
        .join(forgebraid_core::hub::claude::slug(&project))
        .join("memory/MEMORY.md");
    assert_eq!(preview.plan.files, std::slice::from_ref(&memory));
    let id = dialog.id;
    let result = task_output(init(&mut app, InitMessage::Confirm(id)));
    assert!(matches!(
        result,
        Message::InitAgents(InitMessage::Finished(_, Ok(())))
    ));
    let scan = app.update(result);
    let _ = app.update(task_output(scan));
    assert!(app.init_dialog.is_none());
    assert!(memory.is_file());
}
