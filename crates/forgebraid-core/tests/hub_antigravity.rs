mod hub_common;

use std::path::Path;

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::live::ProcTable;
use forgebraid_core::hub::{self, Attribution, SessionOptions, antigravity};
use hub_common::{Fake, jsonl, snapshot, write};
use rusqlite::Connection;
use serde_json::json;

fn create_db(path: &Path) -> Connection {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT, step_count INTEGER,
                last_modified_time TEXT, workspace_uris TEXT, status TEXT, project_id TEXT,
                parent_conversation_id TEXT, nesting_depth INTEGER, killed INTEGER,
                last_user_input_time TEXT);",
        )
        .unwrap();
    connection
}

fn insert(connection: &Connection, id: &str, title: Option<&str>, uris: &[String]) {
    connection
        .execute(
            "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, status)
             VALUES (?1, ?2, 3, '2026-03-04 05:06:07.123456789+00:00', ?3, 'idle')",
            rusqlite::params![id, title, serde_json::to_string(uris).unwrap()],
        )
        .unwrap();
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display()).replace(' ', "%20")
}

fn agy_only() -> SessionOptions {
    SessionOptions {
        agents: vec![Agent::Antigravity],
        include_non_interactive: false,
    }
}

#[test]
fn conversations_map_to_every_workspace() {
    let fake = Fake::new();
    let homes = fake.homes();
    let first = fake.project("web app");
    let second = fake.project("api");
    let db_path = homes.antigravity().join("conversation_summaries.db");
    let connection = create_db(&db_path);
    insert(
        &connection,
        "conv-1",
        Some("Shared work"),
        &[uri(&first), uri(&second)],
    );
    insert(&connection, "conv-2", None, &[uri(&first.join("ui"))]);
    drop(connection);
    write(
        &homes
            .antigravity()
            .join("brain/conv-2/.system_generated/logs/transcript.jsonl"),
        &jsonl(&[
            json!({"step_index": 0, "source": "SYSTEM", "type": "SYSTEM_PROMPT", "content": "x"}),
            json!({"step_index": 1, "source": "USER_EXPLICIT", "type": "USER_INPUT",
                   "created_at": "2026-03-04T05:00:00Z",
                   "content": "<USER_REQUEST>\nstyle the header\n</USER_REQUEST><ADDITIONAL_METADATA>cursor</ADDITIONAL_METADATA>"}),
        ]),
    );
    fake.process(400, &["agy"], &first, 9);
    fake.hold_lock(400, &homes.antigravity().join("presence/conv-1.lock"));

    let procs = ProcTable::read(&fake.proc_root());
    let before = snapshot(&homes.gemini);
    let report = hub::sessions(&homes, &first, &procs, &agy_only());
    assert_eq!(before, snapshot(&homes.gemini));
    let found: Vec<(&str, Attribution, Option<&str>)> = report
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s.attribution, s.title.as_deref()))
        .collect();
    assert_eq!(
        found,
        [
            ("conv-1", Attribution::Exact, Some("Shared work")),
            ("conv-2", Attribution::Subdir, Some("style the header")),
        ]
    );
    assert_eq!(
        report.sessions[0].updated.as_deref(),
        Some("2026-03-04T05:06:07.123Z")
    );
    assert_eq!(report.sessions[0].live.as_ref().map(|l| l.pid), Some(400));
    assert!(report.sessions[1].live.is_none());

    let other = hub::sessions(&homes, &second, &ProcTable::default(), &agy_only());
    let ids: Vec<&str> = other.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["conv-1"]);
}

#[test]
fn missing_database_gives_nothing_and_creates_nothing() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    std::fs::create_dir_all(homes.antigravity()).unwrap();
    let report = hub::sessions(&homes, &project, &ProcTable::default(), &agy_only());
    assert!(report.sessions.is_empty());
    assert!(
        std::fs::read_dir(homes.antigravity())
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn live_wal_database_is_read_through_a_copy() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let db_path = homes.antigravity().join("conversation_summaries.db");
    let writer = create_db(&db_path);
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    insert(&writer, "wal-1", Some("Only in WAL"), &[uri(&project)]);
    let mut wal = db_path.clone().into_os_string();
    wal.push("-wal");
    assert!(Path::new(&wal).exists());

    let before = snapshot(&homes.antigravity());
    let summaries = antigravity::read_summaries(&db_path).unwrap();
    assert_eq!(before, snapshot(&homes.antigravity()));
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].title.as_deref(), Some("Only in WAL"));
    assert_eq!(summaries[0].workspaces, [project]);
    drop(writer);
}

#[test]
fn trust_from_settings() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    write(
        &homes.antigravity().join("settings.json"),
        &json!({"trustedWorkspaces": [uri(&project)]}).to_string(),
    );
    assert_eq!(antigravity::trusted(&homes, &project), Some(true));
    assert_eq!(
        antigravity::trusted(&homes, &fake.project("other")),
        Some(false)
    );
}
