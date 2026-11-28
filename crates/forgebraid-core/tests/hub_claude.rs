mod support;

mod hub_common;

use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::claude::{self, HEAD_CAP, TAIL_CAP, slug};
use forgebraid_core::hub::live::ProcTable;
use forgebraid_core::hub::{self, AgentHomes, Attribution, SessionOptions};
use hub_common::{Fake, claude_user, jsonl, snapshot, write};
use serde_json::json;

fn options(all: bool) -> SessionOptions {
    SessionOptions {
        agents: vec![Agent::ClaudeCode],
        include_non_interactive: all,
    }
}

#[test]
fn sessions_are_found_by_slug_and_classified() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("group/app");
    let folder = claude::project_folder(&homes, &project);
    let old_cwd = fake.root().join("old/app");
    write(
        &folder.join("aaaa.jsonl"),
        &jsonl(&[claude_user(
            "aaaa",
            &project,
            "2026-01-01T10:00:00.000Z",
            "fix the parser",
        )]),
    );
    write(
        &folder.join("bbbb.jsonl"),
        &jsonl(&[
            claude_user("bbbb", &old_cwd, "2026-01-02T10:00:00.000Z", "old work"),
            json!({"type": "relocated", "relocatedCwd": old_cwd}),
        ]),
    );
    write(
        &folder.join("aaaa/subagents/agent-1.jsonl"),
        &jsonl(&[claude_user(
            "aaaa",
            &project,
            "2026-01-03T10:00:00.000Z",
            "sub",
        )]),
    );
    write(&folder.join("aaaa/subagents/agent-1.meta.json"), "{}");
    let sub = project.join("crates/core");
    std::fs::create_dir_all(&sub).unwrap();
    write(
        &claude::project_folder(&homes, &sub).join("cccc.jsonl"),
        &jsonl(&[claude_user(
            "cccc",
            &sub,
            "2026-01-04T10:00:00.000Z",
            "in a subdir",
        )]),
    );
    let neighbour = fake.project("group/app-tools");
    write(
        &claude::project_folder(&homes, &neighbour).join("dddd.jsonl"),
        &jsonl(&[claude_user(
            "dddd",
            &neighbour,
            "2026-01-05T10:00:00.000Z",
            "other project",
        )]),
    );

    let report = hub::sessions(
        &homes,
        &project,
        &ProcTable::read(&fake.proc_root()),
        &options(false),
    );
    let found: Vec<(&str, Attribution)> = report
        .sessions
        .iter()
        .map(|session| (session.id.as_str(), session.attribution))
        .collect();
    assert_eq!(
        found,
        [
            ("cccc", Attribution::Subdir),
            ("bbbb", Attribution::SlugOnly),
            ("aaaa", Attribution::Exact),
        ]
    );
    assert_eq!(report.sessions[2].title.as_deref(), Some("fix the parser"));
    assert_eq!(
        report.sessions[2].started.as_deref(),
        Some("2026-01-01T10:00:00.000Z")
    );
    assert!(report.ambiguous_with.is_empty());
}

#[test]
fn colliding_projects_are_reported_ambiguous() {
    let fake = Fake::new();
    let homes = fake.homes();
    let first = fake.project("a_b");
    let second = fake.project("a-b");
    assert_eq!(slug(&first), slug(&second));
    let folder = claude::project_folder(&homes, &first);
    write(
        &folder.join("one.jsonl"),
        &jsonl(&[claude_user("one", &first, "2026-01-01T00:00:00Z", "first")]),
    );
    write(
        &folder.join("two.jsonl"),
        &jsonl(&[claude_user(
            "two",
            &second,
            "2026-01-01T00:00:00Z",
            "second",
        )]),
    );
    let mut no_cwd = claude_user("three", &first, "2026-01-01T00:00:00Z", "unknown");
    no_cwd.as_object_mut().unwrap().remove("cwd");
    write(&folder.join("three.jsonl"), &jsonl(&[no_cwd]));
    let gone = fake.root().join("projects/a.b");
    write(
        &folder.join("four.jsonl"),
        &jsonl(&[claude_user("four", &gone, "2026-01-01T00:00:00Z", "gone")]),
    );
    for (project, own) in [(&first, "one"), (&second, "two")] {
        let report = hub::sessions(&homes, project, &ProcTable::default(), &options(false));
        let mut found: Vec<(&str, Attribution)> = report
            .sessions
            .iter()
            .map(|s| (s.id.as_str(), s.attribution))
            .collect();
        found.sort();
        let mut expected = vec![
            ("four", Attribution::Shared),
            (own, Attribution::Exact),
            ("three", Attribution::Shared),
        ];
        expected.sort();
        assert_eq!(found, expected);
    }
    let report = hub::sessions(&homes, &first, &ProcTable::default(), &options(false));
    assert_eq!(report.ambiguous_with, [second]);

    let fake = Fake::new();
    let homes = fake.homes();
    let first = fake.project("x_y");
    let second = fake.project("x.y");
    write(
        &homes.claude_json,
        &json!({"projects": {first.to_str().unwrap(): {}, second.to_str().unwrap(): {}}})
            .to_string(),
    );
    let report = hub::sessions(&homes, &first, &ProcTable::default(), &options(false));
    assert_eq!(report.ambiguous_with, [second]);
}

#[test]
fn renamed_subdirectory_sessions_are_kept_as_old_path() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("group/app");
    let old = fake.root().join("old/app");
    let sub = project.join("crates/core");
    write(
        &claude::project_folder(&homes, &sub).join("sub1.jsonl"),
        &jsonl(&[claude_user(
            "sub1",
            &old.join("crates/core"),
            "2026-01-01T00:00:00Z",
            "old subdir",
        )]),
    );
    let gone_worktree = project.join(".claude/worktrees/agent-1");
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    write(
        &claude::project_folder(&homes, &gone_worktree).join("wt1.jsonl"),
        &jsonl(&[claude_user(
            "wt1",
            &old.join(".claude/worktrees/agent-1"),
            "2026-01-01T00:00:00Z",
            "old worktree",
        )]),
    );
    let old_sibling = fake.root().join("old/app-v1");
    write(
        &claude::project_folder(&homes, &project.with_file_name("app-v1")).join("sib.jsonl"),
        &jsonl(&[claude_user(
            "sib",
            &old_sibling,
            "2026-01-01T00:00:00Z",
            "sibling",
        )]),
    );
    let report = hub::sessions(&homes, &project, &ProcTable::default(), &options(false));
    let mut found: Vec<(&str, Attribution)> = report
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s.attribution))
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("sub1", Attribution::SlugOnly),
            ("wt1", Attribution::SlugOnly)
        ]
    );
}

#[test]
fn subdirectories_of_projects_with_long_slugs_are_found() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project(&format!("{}/app", "deep".repeat(50)));
    assert!(slug(&project).len() > 200);
    let sub = project.join("src");
    std::fs::create_dir_all(&sub).unwrap();
    write(
        &claude::project_folder(&homes, &sub).join("long1.jsonl"),
        &jsonl(&[claude_user("long1", &sub, "2026-01-01T00:00:00Z", "deep")]),
    );
    let other = fake.project(&format!("{}/other", "deep".repeat(50)));
    write(
        &claude::project_folder(&homes, &other).join("long2.jsonl"),
        &jsonl(&[claude_user("long2", &other, "2026-01-01T00:00:00Z", "x")]),
    );
    let report = hub::sessions(&homes, &project, &ProcTable::default(), &options(false));
    let found: Vec<(&str, Attribution)> = report
        .sessions
        .iter()
        .map(|s| (s.id.as_str(), s.attribution))
        .collect();
    assert_eq!(found, [("long1", Attribution::Subdir)]);
}

#[test]
fn old_long_slug_subdirectories_shared_with_a_known_project_are_marked_shared() {
    let fake = Fake::new();
    let homes = fake.homes();
    let long = "deep".repeat(50);
    let project = fake.project(&format!("{long}/app"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    let gone = fake.root().join(format!("projects/{long}/other"));
    let old_src = gone.join("src");
    write(
        &claude::project_folder(&homes, &old_src).join("old1.jsonl"),
        &jsonl(&[claude_user("old1", &old_src, "2026-01-01T00:00:00Z", "x")]),
    );
    let attributions = |homes: &AgentHomes| -> Vec<(String, Attribution)> {
        hub::sessions(homes, &project, &ProcTable::default(), &options(false))
            .sessions
            .iter()
            .map(|s| (s.id.clone(), s.attribution))
            .collect()
    };
    assert_eq!(
        attributions(&homes),
        [("old1".to_string(), Attribution::SlugOnly)]
    );
    write(
        &homes.claude_json,
        &json!({"projects": {project.to_str().unwrap(): {}, gone.to_str().unwrap(): {}}})
            .to_string(),
    );
    assert_eq!(
        attributions(&homes),
        [("old1".to_string(), Attribution::Shared)]
    );
}

#[test]
fn titles_follow_precedence_and_wrappers_are_skipped() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let folder = claude::project_folder(&homes, &project);
    let mut meta = claude_user("t1", &project, "2026-01-01T00:00:00Z", "ignored");
    meta["isMeta"] = json!(true);
    let mut tool = claude_user("t1", &project, "2026-01-01T00:00:01Z", "ignored");
    tool["message"]["content"] = json!([{"type": "tool_result", "content": "x"}]);
    let mut reminder = claude_user("t1", &project, "2026-01-01T00:00:01Z", "");
    reminder["message"]["content"] = json!([
        {"type": "text", "text": "<system-reminder>\nsecret context\n</system-reminder>"}
    ]);
    let records = [
        claude_user(
            "t1",
            &project,
            "2026-01-01T00:00:00Z",
            "<command-name>/clear</command-name>",
        ),
        claude_user(
            "t1",
            &project,
            "2026-01-01T00:00:00Z",
            "<system-reminder>injected</system-reminder>",
        ),
        reminder,
        meta,
        tool,
        claude_user("t1", &project, "2026-01-01T00:00:02Z", "  real\nprompt  "),
        json!({"type": "ai-title", "aiTitle": "First AI title"}),
        json!({"type": "ai-title", "aiTitle": "Second AI title"}),
    ];
    write(&folder.join("t1.jsonl"), &jsonl(&records));
    let mut named = records.to_vec();
    named.push(json!({"type": "agent-name", "agentName": "reviewer"}));
    for record in &mut named {
        if record.get("sessionId").is_some() {
            record["sessionId"] = json!("t2");
        }
    }
    write(&folder.join("t2.jsonl"), &jsonl(&named));
    let mut custom = named.clone();
    custom.push(json!({"type": "custom-title", "customTitle": "My title"}));
    for record in &mut custom {
        if record.get("sessionId").is_some() {
            record["sessionId"] = json!("t3");
        }
    }
    write(&folder.join("t3.jsonl"), &jsonl(&custom));
    let mut plain = vec![claude_user(
        "t4",
        &project,
        "2026-01-01T00:00:00Z",
        "only prompt",
    )];
    let mut sdk = claude_user("t5", &project, "2026-01-01T00:00:00Z", "scripted");
    sdk["entrypoint"] = json!("sdk-cli");
    plain.push(json!({"type": "last-prompt", "lastPrompt": "x"}));
    write(&folder.join("t4.jsonl"), &jsonl(&plain));
    write(&folder.join("t5.jsonl"), &jsonl(&[sdk]));

    let report = hub::sessions(&homes, &project, &ProcTable::default(), &options(false));
    let title = |id: &str| {
        report
            .sessions
            .iter()
            .find(|session| session.id == id)
            .and_then(|session| session.title.clone())
    };
    assert_eq!(title("t1").as_deref(), Some("Second AI title"));
    assert_eq!(title("t2").as_deref(), Some("reviewer"));
    assert_eq!(title("t3").as_deref(), Some("My title"));
    assert_eq!(title("t4").as_deref(), Some("only prompt"));
    let t1 = report.sessions.iter().find(|s| s.id == "t1").unwrap();
    assert_eq!(t1.first_prompt.as_deref(), Some("real prompt"));
    assert!(report.sessions.iter().all(|session| session.id != "t5"));
    assert_eq!(report.hidden_non_interactive, 1);

    let all = hub::sessions(&homes, &project, &ProcTable::default(), &options(true));
    let t5 = all.sessions.iter().find(|s| s.id == "t5").unwrap();
    assert!(!t5.interactive);
}

struct Counting<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.read += count as u64;
        Ok(count)
    }
}

impl<R: Seek> Seek for Counting<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn large_transcripts_are_read_in_bounded_slices() {
    let fake = Fake::new();
    let project = fake.project("app");
    let path = fake.root().join("big.jsonl");
    let head = jsonl(&[claude_user(
        "big",
        &project,
        "2026-01-01T00:00:00Z",
        "start here",
    )]);
    write(&path, &head);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let len: u64 = 200 * 1024 * 1024;
    let tail = format!(
        "\n{}\n",
        json!({"type": "ai-title", "aiTitle": "Tail title"})
    );
    file.set_len(len - tail.len() as u64).unwrap();
    drop(file);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    std::io::Write::write_all(&mut file, tail.as_bytes()).unwrap();
    drop(file);

    let file = std::fs::File::open(&path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), len);
    let mut counting = Counting {
        inner: file,
        read: 0,
    };
    let transcript = claude::parse_transcript(&mut counting, len).unwrap();
    assert!(counting.read <= HEAD_CAP + TAIL_CAP);
    assert_eq!(transcript.first_prompt.as_deref(), Some("start here"));
    assert_eq!(transcript.title(), Some("Tail title"));
}

#[test]
fn corrupt_lines_unicode_separators_and_invalid_utf8() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let folder = claude::project_folder(&homes, &project);
    let mut bytes = b"{not json\n\xff\xfe garbage\n".to_vec();
    bytes.extend_from_slice(
        jsonl(&[claude_user(
            "u1",
            &project,
            "2026-01-01T00:00:00Z",
            "line\u{2028}separator",
        )])
        .as_bytes(),
    );
    let mut broken = format!(
        "{}",
        json!({"type": "custom-title", "customTitle": "Caf__"})
    )
    .into_bytes();
    let at = broken.iter().position(|&b| b == b'_').unwrap();
    broken.splice(at..at + 2, [0xc3, 0x28]);
    bytes.extend_from_slice(&broken);
    bytes.extend_from_slice(b"\n{\"type\":\"ai-title\",\"aiTi");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("u1.jsonl"), bytes).unwrap();

    let report = hub::sessions(&homes, &project, &ProcTable::default(), &options(false));
    assert_eq!(report.sessions.len(), 1);
    let session = &report.sessions[0];
    assert_eq!(session.first_prompt.as_deref(), Some("line separator"));
    assert_eq!(session.title.as_deref(), Some("Caf\u{fffd}("));
}

#[test]
fn live_registry_checks_process_start_and_never_opens_keys() {
    let fake = Fake::new();
    let homes = fake.homes();
    let project = fake.project("app");
    let folder = claude::project_folder(&homes, &project);
    for id in ["live1", "dead1"] {
        write(
            &folder.join(format!("{id}.jsonl")),
            &jsonl(&[claude_user(id, &project, "2026-01-01T00:00:00Z", id)]),
        );
    }
    fake.process(101, &["/usr/bin/claude"], &project, 5000);
    fake.process(102, &["claude", "--resume", "dead1"], &project, 6000);
    let sessions_dir = homes.claude.join("sessions");
    write(
        &sessions_dir.join("101.json"),
        &json!({"pid": 101, "sessionId": "live1", "cwd": project, "procStart": "5000",
                "status": "waiting", "tmux": "app:@1.%2", "kind": "interactive"})
        .to_string(),
    );
    write(
        &sessions_dir.join("102.json"),
        &json!({"pid": 102, "sessionId": "dead1", "procStart": 1234}).to_string(),
    );
    let key = sessions_dir.join("101.deadbeef.key");
    write(&key, "secret");
    #[cfg(unix)]
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o000)).unwrap();
    fake.process(103, &["claude"], &project, 7000);
    write(
        &sessions_dir.join("103.json"),
        &json!({"pid": 103, "sessionId": "maybe1", "status": "busy"}).to_string(),
    );
    write(
        &folder.join("maybe1.jsonl"),
        &jsonl(&[claude_user(
            "maybe1",
            &project,
            "2026-01-01T00:00:00Z",
            "maybe",
        )]),
    );
    fake.process(104, &["claude"], &project, 8000);
    let planted_key = sessions_dir.join("104.cafe.key");
    write(
        &planted_key,
        &json!({"pid": 104, "sessionId": "live1", "procStart": 8000}).to_string(),
    );
    support::symlink(&planted_key, sessions_dir.join("104.json")).unwrap();
    fake.process(105, &["claude"], &project, 9000);
    let environ = fake.proc_root().join("105/environ");
    write(
        &environ,
        &json!({"pid": 105, "sessionId": "live1", "procStart": 9000}).to_string(),
    );
    support::symlink(&environ, sessions_dir.join("105.json")).unwrap();

    let procs = ProcTable::read(&fake.proc_root());
    let before = snapshot(&homes.claude);
    let report = hub::sessions(&homes, &project, &procs, &options(false));
    assert_eq!(before, snapshot(&homes.claude));
    let live1 = report.sessions.iter().find(|s| s.id == "live1").unwrap();
    let live = live1.live.as_ref().unwrap();
    assert_eq!(live.pid, 101);
    assert_eq!(live.status.as_deref(), Some("waiting"));
    assert_eq!(live.tmux.as_deref(), Some("app:@1.%2"));
    let dead1 = report.sessions.iter().find(|s| s.id == "dead1").unwrap();
    assert!(dead1.live.is_none());
    let maybe1 = report.sessions.iter().find(|s| s.id == "maybe1").unwrap();
    assert!(maybe1.live.is_none());
    assert!(maybe1.live_unverified);
    let pids: Vec<(u32, Option<&str>)> = report
        .live
        .iter()
        .map(|process| (process.pid, process.session_id.as_deref()))
        .collect();
    assert_eq!(
        pids,
        [
            (101, Some("live1")),
            (102, None),
            (103, None),
            (104, None),
            (105, None)
        ]
    );
    #[cfg(unix)]
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn missing_homes_give_empty_results() {
    let fake = Fake::new();
    let homes =
        AgentHomes::under(&fake.root().join("nobody")).with_proc_root(&fake.root().join("noproc"));
    let project = fake.project("app");
    let procs = ProcTable::read(&homes.proc_root);
    let report = hub::sessions(&homes, &project, &procs, &SessionOptions::default());
    assert!(report.sessions.is_empty());
    assert!(report.live.is_empty());
    let memory = hub::memory::report(&homes, &project);
    assert!(!memory.exists);
    assert!(memory.problems.is_empty());
    let instructions = hub::instructions::report(&homes, &project);
    assert!(
        instructions
            .files
            .iter()
            .all(|file| file.scope == hub::instructions::Scope::Ancestor)
    );
    assert!(instructions.drift.is_empty());
}
