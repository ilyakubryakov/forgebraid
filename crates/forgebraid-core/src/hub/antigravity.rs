use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use super::live::ProcTable;
use super::read::{self, str_field};
use super::{AgentHomes, Attribution, Live, Session, attribute, file_uri_path, time};
use crate::agents::Agent;

const DB_NAME: &str = "conversation_summaries.db";
const TRANSCRIPT_CAP: u64 = 256 * 1024;
const SETTINGS_CAP: u64 = 4 * 1024 * 1024;
const PROMPT_CHARS: usize = 200;
const COPY_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub id: String,
    pub title: Option<String>,
    pub last_modified: Option<String>,
    pub workspaces: Vec<PathBuf>,
    pub status: Option<String>,
    pub parent: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cannot copy database: {0}")]
    Copy(#[from] std::io::Error),
    #[error("the temporary directory {0} is inside an agent home")]
    TempInsideHome(PathBuf),
    #[error("the database copy failed its integrity check")]
    Corrupt,
    #[error("the database kept changing while it was copied")]
    Unstable,
}

pub(super) fn db_path(homes: &AgentHomes) -> PathBuf {
    homes.antigravity().join(DB_NAME)
}

pub fn read_summaries(homes: &AgentHomes) -> Result<Vec<Summary>, DbError> {
    let db = db_path(homes);
    if !db.is_file() {
        return Ok(Vec::new());
    }
    let temp_root = crate::platform::canonicalize(std::env::temp_dir())?;
    let homes_list = [&homes.claude, &homes.codex, &homes.gemini];
    for home in homes_list {
        let home = crate::platform::canonicalize(home).unwrap_or_else(|_| home.clone());
        if temp_root.starts_with(&home) {
            return Err(DbError::TempInsideHome(temp_root));
        }
    }
    match read_copy(&db, &temp_root) {
        Err(DbError::Corrupt) => read_copy(&db, &temp_root),
        result => result,
    }
}

pub(super) fn wal_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

pub(super) fn shm_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-shm");
    PathBuf::from(name)
}

struct TempCopy(PathBuf);

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(temp_root: &Path) -> std::io::Result<TempCopy> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let dir = temp_root.join(format!(
        "forgebraid-agy-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    crate::platform::create_private_dir(&dir)?;
    Ok(TempCopy(dir))
}

fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut source = read::open(from)?;
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::io::copy(&mut source, &mut target)?;
    Ok(())
}

type Fingerprint = Option<(u64, std::time::SystemTime)>;

fn fingerprint(path: &Path) -> Fingerprint {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn copy_stable(db: &Path, copy: &Path, mut before_copy: impl FnMut()) -> Result<(), DbError> {
    let (wal, wal_copy) = (wal_path(db), wal_path(copy));
    for _ in 0..COPY_ATTEMPTS {
        for stale in [copy, wal_copy.as_path()] {
            if stale.exists() {
                std::fs::remove_file(stale)?;
            }
        }
        let before = (fingerprint(db), fingerprint(&wal));
        before_copy();
        copy_file(db, copy)?;
        if wal.exists() {
            copy_file(&wal, &wal_copy)?;
        }
        if before == (fingerprint(db), fingerprint(&wal)) {
            return Ok(());
        }
    }
    Err(DbError::Unstable)
}

fn read_copy(db: &Path, temp_root: &Path) -> Result<Vec<Summary>, DbError> {
    let dir = temp_dir(temp_root)?;
    let copy = dir.0.join(DB_NAME);
    copy_stable(db, &copy, || {})?;
    let connection = Connection::open_with_flags(
        &copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let check: String = connection
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|_| DbError::Corrupt)?;
    if check != "ok" {
        return Err(DbError::Corrupt);
    }
    let summaries = query(&connection).map_err(|error| match error {
        rusqlite::Error::SqliteFailure(..) => DbError::Corrupt,
        other => DbError::Sqlite(other),
    })?;
    drop(connection);
    Ok(summaries)
}

fn query(connection: &Connection) -> rusqlite::Result<Vec<Summary>> {
    let mut statement = connection.prepare("SELECT * FROM conversation_summaries")?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let index = |name: &str| columns.iter().position(|column| column == name);
    let (id, title, modified, workspaces, status, parent) = (
        index("conversation_id"),
        index("title"),
        index("last_modified_time"),
        index("workspace_uris"),
        index("status"),
        index("parent_conversation_id"),
    );
    let mut rows = statement.query([])?;
    let mut summaries = Vec::new();
    while let Some(row) = rows.next()? {
        let text = |column: Option<usize>| -> Option<String> {
            let value = row.get_ref(column?).ok()?;
            let text = match value {
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                    String::from_utf8_lossy(bytes).into_owned()
                }
                ValueRef::Integer(number) => number.to_string(),
                ValueRef::Real(number) => number.to_string(),
                ValueRef::Null => return None,
            };
            (!text.is_empty()).then_some(text)
        };
        let Some(conversation) = text(id) else {
            continue;
        };
        summaries.push(Summary {
            id: conversation,
            title: text(title),
            last_modified: text(modified).and_then(|value| time::normalize(&value)),
            workspaces: text(workspaces)
                .map(|value| workspace_paths(&value))
                .unwrap_or_default(),
            status: text(status),
            parent: text(parent),
        });
    }
    Ok(summaries)
}

fn workspace_paths(json: &str) -> Vec<PathBuf> {
    let Ok(Value::Array(uris)) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    uris.iter()
        .filter_map(Value::as_str)
        .filter_map(file_uri_path)
        .collect()
}

pub(super) fn transcript_path(homes: &AgentHomes, id: &str) -> PathBuf {
    homes
        .antigravity()
        .join("brain")
        .join(id)
        .join(".system_generated/logs/transcript.jsonl")
}

pub fn first_prompt(homes: &AgentHomes, id: &str) -> Option<String> {
    let path = transcript_path(homes, id);
    let file = read::open(&path).ok()?;
    let mut prompt = None;
    read::for_each_line(file, TRANSCRIPT_CAP, |line| {
        if str_field(&line, "type") != Some("USER_INPUT")
            || str_field(&line, "source") != Some("USER_EXPLICIT")
        {
            return true;
        }
        let content = str_field(&line, "content").unwrap_or_default();
        let Some(request) = content
            .split_once("<USER_REQUEST>")
            .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
            .map(|(request, _)| request)
        else {
            return true;
        };
        if request.trim().is_empty() {
            return true;
        }
        prompt = Some(read::summary(request, PROMPT_CHARS));
        false
    })
    .ok()?;
    prompt
}

pub(super) fn live_holder(
    homes: &AgentHomes,
    procs: &ProcTable,
    id: &str,
    status: Option<&str>,
) -> Option<Live> {
    let lock = homes
        .antigravity()
        .join("presence")
        .join(format!("{id}.lock"));
    procs
        .lock_holder(&lock, Agent::Antigravity)
        .map(|pid| Live {
            pid,
            status: status.map(str::to_owned),
            tmux: None,
            attached: None,
            start_time: procs.agents.get(&pid).map(|process| process.start_time),
        })
}

pub(super) fn build_session(
    summary: &Summary,
    attribution: Attribution,
    cwd: PathBuf,
    first_prompt: Option<String>,
    live: Option<Live>,
) -> Session {
    let mut session = Session::new(Agent::Antigravity, summary.id.clone(), attribution);
    session.title = summary.title.clone().or_else(|| first_prompt.clone());
    session.first_prompt = first_prompt;
    session.updated = summary.last_modified.clone();
    session.cwd = Some(cwd);
    session.parent = summary.parent.clone();
    session.live = live;
    session
}

pub fn sessions(homes: &AgentHomes, project: &Path, procs: &ProcTable) -> Vec<Session> {
    let Ok(summaries) = read_summaries(homes) else {
        return Vec::new();
    };
    summaries
        .into_iter()
        .filter_map(|summary| {
            let (attribution, cwd) = summary
                .workspaces
                .iter()
                .filter_map(|workspace| {
                    attribute(workspace, project).map(|found| (found, workspace.clone()))
                })
                .min_by_key(|(found, _)| *found != Attribution::Exact)?;
            let prompt = first_prompt(homes, &summary.id);
            let live = live_holder(homes, procs, &summary.id, summary.status.as_deref());
            Some(build_session(&summary, attribution, cwd, prompt, live))
        })
        .collect()
}

pub fn trusted(homes: &AgentHomes, project: &Path) -> Option<bool> {
    let settings = read::capped_json(&homes.antigravity().join("settings.json"), SETTINGS_CAP)?;
    let workspaces = settings.get("trustedWorkspaces")?.as_array()?;
    Some(workspaces.iter().filter_map(Value::as_str).any(|entry| {
        let path = file_uri_path(entry).unwrap_or_else(|| PathBuf::from(entry));
        attribute(&path, project) == Some(Attribution::Exact)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_retried_while_the_database_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DB_NAME);
        std::fs::write(&db, "v0").unwrap();
        let copy = dir.path().join("copy.db");
        let mut writes = 0;
        copy_stable(&db, &copy, || {
            if writes < 2 {
                writes += 1;
                std::fs::write(&db, "v".repeat(writes + 2)).unwrap();
            }
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "vvvv");
        assert!(!wal_path(&copy).exists());

        std::fs::write(wal_path(&db), "w").unwrap();
        let mut grow = String::from("w");
        let result = copy_stable(&db, &copy, || {
            grow.push('w');
            std::fs::write(wal_path(&db), &grow).unwrap();
        });
        assert!(matches!(result, Err(DbError::Unstable)));
    }

    fn prompt_from(lines: &[serde_json::Value]) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let homes = AgentHomes::under(dir.path());
        let path = homes
            .antigravity()
            .join("brain/c/.system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&path, text).unwrap();
        first_prompt(&homes, "c")
    }

    #[test]
    fn first_prompt_is_an_explicit_user_request() {
        let input = |source: &str, content: &str| serde_json::json!({"source": source, "type": "USER_INPUT", "content": content});
        assert_eq!(
            prompt_from(&[
                input("SYSTEM", "<USER_REQUEST>injected</USER_REQUEST>"),
                input("USER_EXPLICIT", "no request tag"),
                input("USER_EXPLICIT", "<USER_REQUEST>unterminated"),
                input(
                    "USER_EXPLICIT",
                    "<USER_REQUEST> real ask </USER_REQUEST><ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"
                ),
            ])
            .as_deref(),
            Some("real ask")
        );
    }

    #[test]
    fn workspace_list_decodes_each_uri() {
        let paths = workspace_paths(r#"["file:///w/one%20two","file:///w/three","bad"]"#);
        assert_eq!(
            paths,
            [PathBuf::from("/w/one two"), PathBuf::from("/w/three")]
        );
    }

    #[test]
    fn reads_summaries_from_temp_database_and_builds_session() {
        let dir = tempfile::tempdir().unwrap();
        let homes = AgentHomes::under(dir.path());
        std::fs::create_dir_all(homes.antigravity()).unwrap();
        let db = db_path(&homes);
        assert_eq!(
            wal_path(&db).file_name().unwrap(),
            "conversation_summaries.db-wal"
        );
        assert_eq!(
            shm_path(&db).file_name().unwrap(),
            "conversation_summaries.db-shm"
        );

        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT,
                title TEXT,
                last_modified_time TEXT,
                workspace_uris TEXT,
                status TEXT,
                parent_conversation_id TEXT
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            [
                "conv-1",
                "",
                "2026-06-01T09:00:00Z",
                r#"["file:///w/project"]"#,
                "idle",
                "",
            ],
        )
        .unwrap();
        drop(conn);

        let rows = read_summaries(&homes).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "conv-1");
        assert_eq!(rows[0].title, None);
        assert_eq!(
            rows[0].last_modified.as_deref(),
            Some("2026-06-01T09:00:00.000Z")
        );
        assert_eq!(rows[0].workspaces, [PathBuf::from("/w/project")]);

        let session = build_session(
            &rows[0],
            Attribution::Exact,
            PathBuf::from("/w/project"),
            Some("fallback prompt".into()),
            None,
        );
        assert_eq!(session.title.as_deref(), Some("fallback prompt"));
        assert_eq!(session.first_prompt.as_deref(), Some("fallback prompt"));
        assert_eq!(session.updated.as_deref(), Some("2026-06-01T09:00:00.000Z"));
    }
}
