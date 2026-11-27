mod hub_common;

use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::live::ProcTable;
use forgebraid_core::hub::{self, Attribution, SessionOptions, codex};
use hub_common::{Fake, jsonl, snapshot, write};
use serde_json::{Value, json};

fn meta(id: &str, cwd: &Path, source: Value, extra: Value) -> Value {
    let mut payload = json!({
        "id": id,
        "session_id": id,
        "timestamp": "2026-02-01T08:30:00.250Z",
        "cwd": cwd,
        "originator": "codex_cli_rs",
        "cli_version": "0.1.0",
        "source": source,
        "model_provider": "openai",
        "base_instructions": {"text": "x".repeat(30_000)},
        "git": {"branch": "feature", "commit_hash": "abc", "repository_url": "git@example.invalid:a/b.git"},
    });
    if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            payload.insert(key.clone(), value.clone());
        }
    }
    json!({"timestamp": "2026-02-01T08:30:00.250Z", "type": "session_meta", "ordinal": 0, "payload": payload})
}

fn rollout(id: &str, cwd: &Path, source: Value, extra: Value, prompt: &str) -> String {
    jsonl(&[
        meta(id, cwd, source, extra),
        json!({"type": "response_item", "payload": {"type": "message", "role": "user",
               "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /x"}]}}),
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": "older form"}}),
        json!({"type": "event_msg", "payload": {"type": "item_completed",
               "item": {"type": "UserMessage", "content": [{"type": "text", "text": prompt}]}}}),
    ])
}

fn rollout_path(fake: &Fake, day: &str, id: &str, zst: bool) -> std::path::PathBuf {
    let name = format!("rollout-2026-02-01T09-30-00-{id}.jsonl");
    let path = fake
        .home()
        .join(".codex/sessions/2026/02")
        .join(day)
        .join(name);
    if zst {
        let mut text = path.into_os_string();
        text.push(".zst");
        text.into()
    } else {
        path
    }
}

fn codex_only() -> SessionOptions {
    SessionOptions {
        agents: vec![Agent::Codex],
        include_non_interactive: false,
    }
}

#[test]
fn plain_and_compressed_rollouts_read_the_same() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("tool");
    let text = rollout(
        "11111111-aaaa",
        &project,
        json!("cli"),
        json!({}),
        "add a flag",
    );
    let plain = codex::parse_rollout(text.as_bytes(), |_| true).unwrap();
    let compressed = zstd::encode_all(text.as_bytes(), 3).unwrap();
    let decoded = codex::parse_rollout(
        zstd::stream::read::Decoder::new(compressed.as_slice()).unwrap(),
        |_| true,
    )
    .unwrap();
    assert_eq!(plain, decoded);
    assert_eq!(plain.id, "11111111-aaaa");
    assert_eq!(plain.timestamp.as_deref(), Some("2026-02-01T08:30:00.250Z"));
    assert_eq!(plain.first_prompt.as_deref(), Some("add a flag"));
    assert_eq!(plain.branch.as_deref(), Some("feature"));

    let path = rollout_path(&fake, "01", "11111111-aaaa", true);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, compressed).unwrap();
    write(
        &rollout_path(&fake, "02", "22222222-bbbb", false),
        &rollout(
            "22222222-bbbb",
            &project.join("src"),
            json!("cli"),
            json!({}),
            "in src",
        ),
    );
    let report = hub::sessions(&homes, &project, &ProcTable::default(), &codex_only());
    let mut found: Vec<(&str, Attribution, Option<&str>)> = report
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s.attribution, s.title.as_deref()))
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("11111111-aaaa", Attribution::Exact, Some("add a flag")),
            ("22222222-bbbb", Attribution::Subdir, Some("in src")),
        ]
    );
}

#[test]
fn falls_back_to_the_older_user_message_event() {
    let project = Path::new("/p/x");
    let text = jsonl(&[
        meta("a", project, json!("cli"), json!({})),
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": "legacy prompt"}}),
    ]);
    let rollout = codex::parse_rollout(text.as_bytes(), |_| true).unwrap();
    assert_eq!(rollout.first_prompt.as_deref(), Some("legacy prompt"));
}

#[test]
fn subagents_exec_index_and_live_lock() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("tool");
    write(
        &rollout_path(&fake, "01", "parent-1", false),
        &rollout(
            "parent-1",
            &project,
            json!("cli"),
            json!({}),
            "parent prompt",
        ),
    );
    write(
        &rollout_path(&fake, "01", "child-1", false),
        &rollout(
            "child-1",
            &project,
            json!({"subagent": {"thread_spawn": {}}}),
            json!({"parent_thread_id": "parent-1", "session_id": "parent-1", "agent_nickname": "helper"}),
            "child prompt",
        ),
    );
    write(
        &rollout_path(&fake, "01", "child-2", false),
        &rollout(
            "child-2",
            &project,
            json!({"subagent": {"thread_spawn": {"parent_thread_id": "parent-1", "depth": 1}}}),
            json!({}),
            "older child prompt",
        ),
    );
    write(
        &rollout_path(&fake, "01", "exec-1", false),
        &rollout("exec-1", &project, json!("exec"), json!({}), "scripted"),
    );
    write(
        &rollout_path(&fake, "01", "elsewhere-1", false),
        &rollout(
            "elsewhere-1",
            &fake.project("other"),
            json!("cli"),
            json!({}),
            "x",
        ),
    );
    write(
        &homes.codex.join("session_index.jsonl"),
        &jsonl(&[
            json!({"id": "parent-1", "thread_name": "Old name", "updated_at": "2026-02-01T10:00:00Z"}),
            json!({"id": "parent-1", "thread_name": "New name", "updated_at": "2026-02-02T10:00:00Z"}),
        ]),
    );
    fake.process(300, &["codex"], &project, 1);
    fake.hold_lock(300, &homes.codex.join("thread-writer-locks/parent-1.lock"));
    fake.process(301, &["vim"], &project, 2);
    fake.hold_lock(301, &homes.codex.join("thread-writer-locks/exec-1.lock"));

    let procs = ProcTable::read(&fake.proc_root());
    let before = snapshot(&homes.codex);
    let report = hub::sessions(&homes, &project, &procs, &codex_only());
    assert_eq!(before, snapshot(&homes.codex));
    assert_eq!(report.sessions.len(), 1);
    let parent = &report.sessions[0];
    assert_eq!(parent.id, "parent-1");
    assert_eq!(parent.title.as_deref(), Some("New name"));
    assert_eq!(parent.updated.as_deref(), Some("2026-02-02T10:00:00.000Z"));
    assert_eq!(parent.subagents, ["child-1", "child-2"]);
    assert_eq!(parent.live.as_ref().map(|live| live.pid), Some(300));
    assert_eq!(report.hidden_non_interactive, 1);
    assert_eq!(report.live[0].session_id.as_deref(), Some("parent-1"));

    let all = hub::sessions(
        &homes,
        &project,
        &procs,
        &SessionOptions {
            agents: vec![Agent::Codex],
            include_non_interactive: true,
        },
    );
    let exec = all.sessions.iter().find(|s| s.id == "exec-1").unwrap();
    assert!(!exec.interactive);
    assert!(exec.live.is_none());
}

#[test]
fn trust_comes_from_config() {
    let fake = Fake::new();
    let homes = fake.homes();
    let trusted = fake.project("trusted");
    let untrusted = fake.project("untrusted");
    write(
        &homes.codex.join("config.toml"),
        &format!(
            "model = \"x\"\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n[projects.\"{}\"]\ntrust_level = \"untrusted\"\n",
            trusted.display(),
            untrusted.display()
        ),
    );
    assert_eq!(
        codex::trust_level(&homes, &trusted).as_deref(),
        Some("trusted")
    );
    assert_eq!(
        codex::trust_level(&homes, &untrusted).as_deref(),
        Some("untrusted")
    );
    assert_eq!(codex::trust_level(&homes, &fake.project("none")), None);
}

#[test]
fn live_marks_are_dropped_when_the_pid_is_reused_before_reporting() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("tool");
    for id in ["a-1", "b-1"] {
        write(
            &rollout_path(&fake, "01", id, false),
            &rollout(id, &project, json!("cli"), json!({}), "prompt"),
        );
    }
    fake.process(400, &["codex"], &project, 10);
    fake.hold_lock(400, &homes.codex.join("thread-writer-locks/a-1.lock"));
    fake.process(401, &["codex"], &project, 20);
    fake.hold_lock(401, &homes.codex.join("thread-writer-locks/b-1.lock"));
    let procs = ProcTable::read(&fake.proc_root());
    let mut report = hub::sessions(&homes, &project, &procs, &codex_only());
    let live = |report: &hub::SessionReport| -> Vec<(String, u32)> {
        let mut found: Vec<(String, u32)> = report
            .sessions
            .iter()
            .filter_map(|s| Some((s.id.clone(), s.live.as_ref()?.pid)))
            .collect();
        found.sort();
        found
    };
    assert_eq!(live(&report), [("a-1".into(), 400), ("b-1".into(), 401)]);
    assert_eq!(report.live.len(), 2);
    report.retain_running(&procs);
    assert_eq!(live(&report).len(), 2);

    fake.restart(400, &["codex"], &project, 11);
    fake.restart(401, &["vim"], &project, 20);
    report.retain_running(&procs);
    assert!(live(&report).is_empty(), "{:?}", live(&report));
    assert!(report.live.is_empty());
}
