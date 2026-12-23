mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use forgebraid_core::git;
use forgebraid_core::moves::{self, Journal, MoveError, PlanRequest, Step};

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(dir)
        .args([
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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct World {
    _temp: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
    from: PathBuf,
    to: PathBuf,
    journal: PathBuf,
}

impl World {
    fn request(&self) -> PlanRequest {
        PlanRequest {
            from: self.from.clone(),
            to: self.to.clone(),
            search_roots: vec![self.root.clone(), self.home.join(".config")],
            projects_root: Some(self.root.clone()),
            home: Some(self.home.clone()),
            agent_homes: Some(forgebraid_core::hub::homes::AgentHomes::under(&self.home)),
            adopt: false,
            accept_partial_process_check: true,
        }
    }
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let base = forgebraid_core::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    let root = home.join("Projects");
    let from = root.join(support::native("personal/tool"));
    let to = root.join(support::native("work/new group/tool"));

    std::fs::create_dir_all(&from).unwrap();
    git_out(&from, &["init", "-q"]);
    git_out(&from, &["config", "user.name", "Test User"]);
    git_out(&from, &["config", "user.email", "test@example.invalid"]);
    write(&from.join("README.md"), "tool\n");
    write(
        &from.join(support::native("docs/self.md")),
        &format!(
            "own path {}/src\nsee ../../other/notes.md\n",
            from.display()
        ),
    );
    write(&root.join(support::native("personal/other/notes.md")), "");
    git_out(&from, &["add", "."]);
    git_out(&from, &["commit", "-q", "-m", "init"]);
    git_out(
        &from,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            "../../worktrees/tool-feature",
        ],
    );
    write(&from.join("dirty.txt"), "uncommitted\n");

    write(
        &root.join(support::native("personal/other/notes.md")),
        &format!(
            "abs {from}/README.md\nhome ~/Projects/personal/tool\nrel [r](../tool/README.md)\nmaybe personal/tool\n",
            from = from.display()
        ),
    );
    write(
        &home.join(support::native(".config/app/app.conf")),
        &format!(
            "dir=$HOME/Projects/personal/tool\nurl=file://{}\n",
            from.display()
        ),
    );
    write(
        &home.join(support::native(".config/app/sessions.jsonl")),
        &format!("{{\"cwd\":\"{}\"}}\n", from.display()),
    );
    let claude = home
        .join(support::native(".claude/projects"))
        .join(forgebraid_core::hub::claude::slug(&from));
    write(
        &claude.join(support::native("memory/MEMORY.md")),
        "- [Fact](fact.md) - hook\n",
    );
    write(
        &claude.join("session.jsonl"),
        &format!("{{\"cwd\":\"{}\"}}\n", from.display()),
    );
    std::fs::create_dir_all(root.join("links")).unwrap();
    support::symlink("../personal/tool", root.join(support::native("links/tool"))).unwrap();

    World {
        journal: base.join("journal"),
        _temp: temp,
        base,
        root,
        home,
        from,
        to,
    }
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            if path.ends_with("journal") {
                continue;
            }
            if kind.is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                files.insert(path, format!("link:{}", target.display()).into_bytes());
            } else if kind.is_dir() {
                stack.push(path);
            } else {
                let metadata = std::fs::metadata(&path).unwrap();
                #[cfg(unix)]
                let mut bytes = {
                    use std::os::unix::fs::MetadataExt;
                    format!("file:{:o}:{}:", metadata.mode(), metadata.nlink()).into_bytes()
                };
                #[cfg(not(unix))]
                let mut bytes = format!("file:{}:", metadata.permissions().readonly()).into_bytes();
                bytes.extend(std::fs::read(&path).unwrap());
                files.insert(path.clone(), bytes);
            }
        }
    }
    files
}

fn assert_same(before: &BTreeMap<PathBuf, Vec<u8>>, after: &BTreeMap<PathBuf, Vec<u8>>) {
    let mut differences = Vec::new();
    for (path, bytes) in before {
        match after.get(path) {
            None => differences.push(format!("missing {}", path.display())),
            Some(now) if now != bytes => differences.push(format!(
                "changed {}: {:?} -> {:?}",
                path.display(),
                String::from_utf8_lossy(bytes),
                String::from_utf8_lossy(now)
            )),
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

#[test]
fn plan_apply_verify_and_rollback() {
    let world = world();
    let before = snapshot(&world.base);
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);

    let edited: Vec<_> = plan
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::EditFile { file, .. } => Some(file.strip_prefix(&world.base).unwrap().to_owned()),
            _ => None,
        })
        .collect();
    assert!(edited.contains(&PathBuf::from("home/Projects/personal/other/notes.md")));
    assert!(edited.contains(&PathBuf::from("home/Projects/personal/tool/docs/self.md")));
    assert!(edited.contains(&PathBuf::from("home/.config/app/app.conf")));
    assert!(
        plan.steps
            .iter()
            .any(|step| matches!(step, Step::Relink { .. }))
    );
    assert!(
        plan.steps
            .iter()
            .any(|step| matches!(step, Step::RepairWorktrees { .. }))
    );
    assert!(
        plan.manual
            .iter()
            .any(|item| item.reason.contains("history"))
    );
    assert!(
        plan.manual
            .iter()
            .any(|item| item.reason.contains("projects root"))
    );
    assert_eq!(
        before,
        snapshot(&world.base),
        "planning must not change anything"
    );

    std::fs::create_dir_all(&world.journal).unwrap();
    let plan_path = world.journal.join("plan.json");
    moves::write_plan(&plan, &plan_path).unwrap();
    let plan = moves::read_plan(&plan_path).unwrap();
    let journal = moves::apply(&plan, &world.request(), &world.journal).unwrap();

    assert!(!world.from.exists());
    let notes =
        std::fs::read_to_string(world.root.join(support::native("personal/other/notes.md")))
            .unwrap();
    assert!(notes.contains(&format!("abs {}/README.md", world.to.display())));
    assert!(notes.contains("home ~/Projects/work/new group/tool"));
    assert!(notes.contains("rel [r](../../work/new group/tool/README.md)"));
    assert!(notes.contains("maybe personal/tool"));
    let own = std::fs::read_to_string(world.to.join(support::native("docs/self.md"))).unwrap();
    assert!(own.contains(&format!("own path {}/src", world.to.display())));
    assert!(
        own.contains("see ../../../../personal/other/notes.md"),
        "{own}"
    );
    let conf =
        std::fs::read_to_string(world.home.join(support::native(".config/app/app.conf"))).unwrap();
    assert!(conf.contains("dir=$HOME/Projects/work/new group/tool"));
    let history = std::fs::read_to_string(
        world
            .home
            .join(support::native(".config/app/sessions.jsonl")),
    )
    .unwrap();
    assert!(
        history.contains(&world.from.display().to_string()),
        "history is not edited"
    );
    let link = std::fs::read_link(world.root.join(support::native("links/tool"))).unwrap();
    assert_eq!(link, Path::new("../work/new group/tool"));
    assert!(
        world
            .root
            .join(support::native("links/tool/README.md"))
            .exists()
    );

    let worktree = world.root.join(support::native("worktrees/tool-feature"));
    assert_eq!(
        git::status(&worktree).unwrap().branch.as_deref(),
        Some("feature")
    );
    assert_eq!(
        git::status(&world.to).unwrap().changes.untracked,
        1,
        "uncommitted work survives the move"
    );

    let claude_projects = world.home.join(support::native(".claude/projects"));
    let new_claude = claude_projects.join(forgebraid_core::hub::claude::slug(&world.to));
    assert!(
        new_claude
            .join(support::native("memory/MEMORY.md"))
            .is_file()
    );
    assert!(
        !claude_projects
            .join(forgebraid_core::hub::claude::slug(&world.from))
            .exists()
    );
    let transcript = std::fs::read_to_string(new_claude.join("session.jsonl")).unwrap();
    assert!(
        transcript.contains(&world.from.display().to_string()),
        "transcripts are history"
    );

    let verification = moves::verify(&plan, &request);
    assert!(
        verification.is_ok(),
        "{:?} {:?}",
        verification.problems,
        verification.remaining_references
    );

    moves::rollback_accepting(&journal, true).unwrap();
    assert!(world.from.exists());
    assert!(!world.to.exists());
    assert!(
        !world.root.join("work").exists(),
        "created parents are removed"
    );
    assert_eq!(
        git::status(&worktree).unwrap().branch.as_deref(),
        Some("feature")
    );
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn apply_refuses_files_changed_after_planning() {
    let world = world();
    let plan = moves::plan(&world.request()).unwrap();
    let notes = world.root.join(support::native("personal/other/notes.md"));
    let mut text = std::fs::read_to_string(&notes).unwrap();
    text.push_str("edited later\n");
    std::fs::write(&notes, text).unwrap();
    let error = moves::apply(&plan, &world.request(), &world.journal).unwrap_err();
    assert!(matches!(error, MoveError::Changed(_)), "{error}");
    assert!(world.from.exists());
}

#[test]
fn rollback_stops_at_a_newer_edit_and_resumes() {
    let world = world();
    let before = snapshot(&world.base);
    let plan = moves::plan(&world.request()).unwrap();
    let journal = moves::apply(&plan, &world.request(), &world.journal).unwrap();
    let notes = world.root.join(support::native("personal/other/notes.md"));
    let after = std::fs::read_to_string(&notes).unwrap();
    std::fs::write(&notes, format!("{after}newer\n")).unwrap();

    let error = moves::rollback_accepting(&journal, true).unwrap_err();
    assert!(matches!(error, MoveError::NewerEdit(..)), "{error}");
    assert!(
        world.to.exists(),
        "the folder stays until the conflict is resolved"
    );

    std::fs::write(&notes, after).unwrap();
    moves::rollback_accepting(
        &Journal {
            dir: journal.dir.clone(),
        },
        true,
    )
    .unwrap();
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn blockers_stop_apply() {
    let world = world();
    std::fs::create_dir_all(&world.to).unwrap();
    let plan = moves::plan(&world.request()).unwrap();
    assert!(
        plan.blockers
            .iter()
            .any(|blocker| blocker.contains("already exists"))
    );
    assert!(matches!(
        moves::apply(&plan, &world.request(), &world.journal),
        Err(MoveError::Blocked(_))
    ));
    assert!(world.from.exists());
}

#[test]
fn hand_added_steps_are_refused() {
    let world = world();
    let request = world.request();
    let mut plan = moves::plan(&request).unwrap();
    moves::check_against_fresh_plan(&plan, &request).unwrap();

    let mut subset = plan.clone();
    subset
        .steps
        .retain(|step| !matches!(step, Step::EditFile { file, .. } if file.ends_with("app.conf")));
    moves::check_against_fresh_plan(&subset, &request).unwrap();

    let outside = world.base.join("outside.txt");
    std::fs::write(&outside, "x").unwrap();
    plan.steps.push(Step::EditFile {
        file: outside.clone(),
        file_after: outside,
        before: String::new(),
        after: String::new(),
        edits: Vec::new(),
    });
    assert!(matches!(
        moves::check_against_fresh_plan(&plan, &request),
        Err(MoveError::Untrusted(_))
    ));
}

#[test]
fn adopt_a_folder_that_was_moved_by_hand() {
    let world = world();
    std::fs::create_dir_all(world.to.parent().unwrap()).unwrap();
    std::fs::rename(&world.from, &world.to).unwrap();
    let worktree = world.root.join(support::native("worktrees/tool-feature"));
    assert!(
        git::status(&worktree).is_err(),
        "fixture: the worktree is broken"
    );

    let mut request = world.request();
    request.adopt = true;
    let plan = moves::plan(&request).unwrap();
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
    assert!(plan.adopt);
    assert!(
        !plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::MoveDirectory { .. }))
    );
    let journal = moves::apply(&plan, &request, &world.journal).unwrap();

    let notes =
        std::fs::read_to_string(world.root.join(support::native("personal/other/notes.md")))
            .unwrap();
    assert!(notes.contains(&format!("abs {}/README.md", world.to.display())));
    let own = std::fs::read_to_string(world.to.join(support::native("docs/self.md"))).unwrap();
    assert!(own.contains(&format!("own path {}/src", world.to.display())));
    assert_eq!(
        git::status(&worktree).unwrap().branch.as_deref(),
        Some("feature")
    );
    assert_eq!(
        std::fs::read_link(world.root.join(support::native("links/tool"))).unwrap(),
        Path::new("../work/new group/tool")
    );
    assert!(
        world
            .home
            .join(support::native(".claude/projects"))
            .join(forgebraid_core::hub::claude::slug(&world.to))
            .join(support::native("memory/MEMORY.md"))
            .is_file()
    );
    let verification = moves::verify(&plan, &request);
    assert!(
        verification.is_ok(),
        "{:?} {:?}",
        verification.problems,
        verification.remaining_references
    );

    moves::rollback_accepting(&journal, true).unwrap();
    assert!(
        world.to.exists(),
        "adopt never moves the project folder back"
    );
    let notes =
        std::fs::read_to_string(world.root.join(support::native("personal/other/notes.md")))
            .unwrap();
    assert!(notes.contains(&format!("abs {}/README.md", world.from.display())));
}

#[test]
fn journal_reached_through_a_symlink_inside_the_folder_is_refused() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    std::fs::create_dir_all(world.from.join(".journal")).unwrap();
    let alias = world.base.join("journal-alias");
    support::symlink(world.from.join(".journal"), &alias).unwrap();
    let error = moves::apply(&plan, &request, &alias).unwrap_err();
    assert!(error.to_string().contains("journal"), "{error}");
    assert!(world.from.exists());
}

#[test]
fn abandoned_plan_cannot_roll_back_a_later_move() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let abandoned = Journal::for_plan(&world.journal, &plan);
    std::fs::create_dir_all(&abandoned.dir).unwrap();
    moves::write_plan(&plan, &abandoned.dir.join("plan.json")).unwrap();
    let next = moves::plan(&request).unwrap();
    moves::apply(&next, &request, &world.journal).unwrap();
    for log in ["", "{", "{\"step\":0,\"status\":\"rolled_back\"}\n"] {
        std::fs::write(abandoned.dir.join("log.jsonl"), log).unwrap();
        let before = snapshot(&world.base);
        let summary = abandoned.summary().unwrap();
        assert!(!summary.has_recorded_steps);
        assert_eq!(summary.pending_rollback_steps, 0);
        assert!(matches!(
            moves::rollback_accepting(&abandoned, true),
            Err(MoveError::Journal(..))
        ));
        assert_same(&before, &snapshot(&world.base));
    }
}

#[test]
fn rollback_checks_both_endpoints_before_touching_references() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let journal = moves::apply(&plan, &request, &world.journal).unwrap();
    let third = world.base.join("moved-again");
    std::fs::rename(&world.to, &third).unwrap();
    let before = snapshot(&world.base);
    assert!(matches!(
        moves::rollback_accepting(&journal, true),
        Err(MoveError::Journal(..))
    ));
    assert_same(&before, &snapshot(&world.base));
    std::fs::rename(third, &world.to).unwrap();
    std::fs::create_dir_all(&world.from).unwrap();
    let before = snapshot(&world.base);
    assert!(matches!(
        moves::rollback_accepting(&journal, true),
        Err(MoveError::Journal(..))
    ));
    assert_same(&before, &snapshot(&world.base));
    assert!(journal.summary().unwrap().fully_applied());
}

#[test]
fn completed_partial_rollback_cannot_undo_a_later_move() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    assert!(plan.steps.len() > 2);
    let first = moves::apply(&plan, &request, &world.journal).unwrap();
    moves::rollback_accepting(&first, true).unwrap();
    let log = first.dir.join("log.jsonl");
    // Simulate a failure on the first step, with the extra crash-recovery step checked.
    std::fs::write(
        &log,
        concat!(
            "{\"step\":0,\"status\":\"started\"}\n",
            "{\"step\":1,\"status\":\"rolled_back\"}\n",
            "{\"step\":0,\"status\":\"rolled_back\"}\n",
        ),
    )
    .unwrap();
    assert_eq!(first.summary().unwrap().pending_rollback_steps, 0);
    let next = moves::plan(&request).unwrap();
    moves::apply(&next, &request, &world.journal).unwrap();
    moves::rollback_accepting(&first, true).unwrap();
    assert!(world.to.is_dir());
    assert!(!world.from.exists());
}

#[test]
fn rollback_survives_a_cut_off_journal_line() {
    let world = world();
    let before = snapshot(&world.base);
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let journal = moves::apply(&plan, &request, &world.journal).unwrap();
    let log = journal.dir.join("log.jsonl");
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.truncate(bytes.len() - 7);
    bytes.extend_from_slice(&[0xD0]);
    std::fs::write(&log, bytes).unwrap();
    moves::rollback_accepting(&journal, true).unwrap();
    moves::rollback_accepting(&journal, true).unwrap();
    assert_same(&before, &snapshot(&world.base));
}

#[test]
fn history_behind_a_symlink_is_not_edited() {
    let world = world();
    let shared = world.base.join("shared.data");
    std::fs::write(&shared, format!("{}\n", world.from.display())).unwrap();
    support::symlink(
        &shared,
        world.home.join(support::native(".config/app/extra.jsonl")),
    )
    .unwrap();
    let plan = moves::plan(&world.request()).unwrap();
    assert!(
        !plan.steps.iter().any(
            |step| matches!(step, Step::EditFile { file, .. } if file.ends_with("shared.data"))
        )
    );
}

#[test]
fn verify_notices_an_edited_file_removed_after_the_move() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    moves::apply(&plan, &request, &world.journal).unwrap();
    std::fs::remove_file(world.home.join(support::native(".config/app/app.conf"))).unwrap();
    let verification = moves::verify(&plan, &request);
    assert!(
        verification
            .problems
            .iter()
            .any(|problem| problem.contains("app.conf"))
    );
}

#[test]
fn a_repository_created_around_the_destination_after_planning_blocks_apply() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let parent = world.root.join("work");
    std::fs::create_dir_all(&parent).unwrap();
    git_out(&parent, &["init", "-q"]);
    let error = moves::apply(&plan, &request, &world.journal).unwrap_err();
    assert!(matches!(error, MoveError::Blocked(_)), "{error}");
    assert!(world.from.exists());
}

fn claude_folder(world: &World, path: &Path) -> PathBuf {
    world
        .home
        .join(support::native(".claude/projects"))
        .join(forgebraid_core::hub::claude::slug(path))
}

#[test]
fn a_claude_folder_shared_with_another_project_is_left_for_a_manual_merge() {
    let world = world();
    let folder = claude_folder(&world, &world.from);
    write(
        &folder.join("other.jsonl"),
        &format!(
            "{}\n",
            serde_json::json!({"cwd": world.root.join(support::native("personal/tool_x"))})
        ),
    );
    let plan = moves::plan(&world.request()).unwrap();
    assert!(
        !plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::MoveAgentData { .. }))
    );
    assert!(
        plan.manual
            .iter()
            .any(|item| item.reason.contains("shared with"))
    );
}

#[test]
fn a_journal_inside_the_claude_folder_is_refused() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let journal = claude_folder(&world, &world.from).join("journal");
    let error = moves::apply(&plan, &request, &journal).unwrap_err();
    assert!(matches!(error, MoveError::Blocked(_)), "{error}");
}

#[test]
fn a_folder_replaced_after_an_adopt_plan_blocks_apply() {
    let world = world();
    std::fs::create_dir_all(world.to.parent().unwrap()).unwrap();
    std::fs::rename(&world.from, &world.to).unwrap();
    let mut request = world.request();
    request.adopt = true;
    let plan = moves::plan(&request).unwrap();
    let aside = world.base.join("aside");
    std::fs::rename(&world.to, &aside).unwrap();
    std::fs::create_dir_all(&world.to).unwrap();
    for entry in std::fs::read_dir(&aside).unwrap() {
        let entry = entry.unwrap();
        std::fs::rename(entry.path(), world.to.join(entry.file_name())).unwrap();
    }
    let error = moves::apply(&plan, &request, &world.journal).unwrap_err();
    assert!(matches!(error, MoveError::Blocked(_)), "{error}");
}

#[test]
fn codex_trust_lock_files_and_sync_become_manual_checks() {
    let world = world();
    write(
        &world
            .home
            .join(support::native(".config/.codex/config.toml")),
        &format!(
            "[projects.'{}']\ntrust_level = \"trusted\"\n",
            world.from.display()
        ),
    );
    write(
        &world
            .root
            .join(support::native("personal/other/flake.lock")),
        &format!("{{\"path\":\"{}\"}}\n", world.from.display()),
    );
    std::fs::create_dir_all(world.root.join(".stfolder")).unwrap();
    let plan = moves::plan(&world.request()).unwrap();
    let reasons: Vec<&str> = plan
        .manual
        .iter()
        .map(|item| item.reason.as_str())
        .collect();
    assert!(
        reasons.iter().any(|reason| reason.contains("Codex trust")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|reason| reason.contains("lock file")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|reason| reason.contains("synced")),
        "{reasons:?}"
    );
    assert!(
        !plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::EditFile { file, .. }
        if file.ends_with("config.toml") || file.ends_with("flake.lock")))
    );
}

#[test]
fn a_codex_config_behind_a_symlink_is_still_a_manual_check() {
    let world = world();
    let dotfiles = world.base.join(support::native("dotfiles/codex.toml"));
    write(
        &dotfiles,
        &format!(
            "[projects.'{}']\ntrust_level = \"trusted\"\n",
            world.from.display()
        ),
    );
    std::fs::create_dir_all(world.home.join(support::native(".config/.codex"))).unwrap();
    support::symlink(
        &dotfiles,
        world
            .home
            .join(support::native(".config/.codex/config.toml")),
    )
    .unwrap();
    let plan = moves::plan(&world.request()).unwrap();
    assert!(
        plan.manual
            .iter()
            .any(|item| item.reason.contains("Codex trust"))
    );
    assert!(
        !plan.steps.iter().any(
            |step| matches!(step, Step::EditFile { file, .. } if file.ends_with("codex.toml"))
        )
    );
}

#[test]
fn journals_are_listed_with_their_state() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let journal = moves::apply(&plan, &request, &world.journal).unwrap();
    let listed = moves::journals(&world.journal);
    assert_eq!(listed.len(), 1);
    assert!(listed[0].fully_applied());
    moves::rollback_accepting(&journal, true).unwrap();
    let listed = moves::journals(&world.journal);
    assert!(listed[0].rolled_back());
    assert!(listed[0].repaired_after_rollback);
}

// The lock is held here with flock; the Windows lock file is tested in atomic.rs.
#[cfg(unix)]
#[test]
fn a_journal_in_use_cannot_be_rolled_back_twice_at_once() {
    use std::os::fd::AsRawFd;
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    let journal = moves::apply(&plan, &request, &world.journal).unwrap();
    let holder = std::fs::File::open(&world.journal).unwrap();
    // A git child forked by another test thread can hold apply's lock for a moment,
    // the same reason the journal lock itself retries.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        // SAFETY: flock on a descriptor owned by `holder`, which outlives the call.
        if unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the journal stayed locked"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let error = moves::rollback_accepting(&journal, true).unwrap_err();
    assert!(matches!(error, MoveError::JournalBusy(_)), "{error}");
    assert!(world.to.exists(), "nothing was rolled back");
    drop(holder);
    moves::rollback_accepting(&journal, true).unwrap();
    assert!(world.from.exists());
}

#[test]
fn the_same_plan_cannot_be_applied_twice() {
    let world = world();
    let request = world.request();
    let plan = moves::plan(&request).unwrap();
    moves::apply(&plan, &request, &world.journal).unwrap();
    std::fs::rename(&world.to, &world.from).unwrap();
    let error = moves::apply(&plan, &request, &world.journal).unwrap_err();
    assert!(
        error.to_string().contains("applied before")
            || matches!(
                error,
                MoveError::Changed(_) | MoveError::Untrusted(_) | MoveError::Blocked(_)
            ),
        "{error}"
    );
}
