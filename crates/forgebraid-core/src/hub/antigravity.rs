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
}

pub fn read_summaries(db: &Path) -> Result<Vec<Summary>, DbError> {
    if !db.is_file() {
        return Ok(Vec::new());
    }
    if !wal_path(db).exists()
        && let Ok(summaries) = open_read_only(db).and_then(|connection| query(&connection))
    {
        return Ok(summaries);
    }
    read_copy(db)
}

fn wal_path(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

fn open_read_only(db: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        sqlite_uri(db),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

fn sqlite_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri.push_str("?mode=ro");
    uri
}

struct TempCopy(PathBuf);

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn read_copy(db: &Path) -> Result<Vec<Summary>, DbError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let dir = TempCopy(
        std::env::temp_dir().join(format!("forgebraid-agy-{}-{nanos}", std::process::id())),
    );
    std::fs::create_dir(&dir.0)?;
    let copy = dir.0.join(DB_NAME);
    std::fs::copy(db, &copy)?;
    let wal = wal_path(db);
    if wal.exists() {
        std::fs::copy(&wal, wal_path(&copy))?;
    }
    let connection = Connection::open_with_flags(
        &copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let summaries = query(&connection)?;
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

pub fn first_prompt(homes: &AgentHomes, id: &str) -> Option<String> {
    let path = homes
        .antigravity()
        .join("brain")
        .join(id)
        .join(".system_generated/logs/transcript.jsonl");
    let file = std::fs::File::open(path).ok()?;
    let mut prompt = None;
    read::for_each_line(file, TRANSCRIPT_CAP, |line| {
        if str_field(&line, "type") != Some("USER_INPUT") {
            return true;
        }
        let content = str_field(&line, "content").unwrap_or_default();
        let request = match content.split_once("<USER_REQUEST>") {
            Some((_, rest)) => rest.split("</USER_REQUEST>").next().unwrap_or(rest),
            None => content,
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

pub fn sessions(homes: &AgentHomes, project: &Path, procs: &ProcTable) -> Vec<Session> {
    let Ok(summaries) = read_summaries(&homes.antigravity().join(DB_NAME)) else {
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
            let mut session = Session::new(Agent::Antigravity, summary.id.clone(), attribution);
            session.first_prompt = first_prompt(homes, &summary.id);
            session.title = summary.title.or_else(|| session.first_prompt.clone());
            session.updated = summary.last_modified;
            session.cwd = Some(cwd);
            session.parent = summary.parent;
            let lock = homes
                .antigravity()
                .join("presence")
                .join(format!("{}.lock", summary.id));
            session.live = procs.lock_holder(&lock).map(|pid| Live {
                pid,
                status: summary.status.clone(),
                tmux: None,
                attached: None,
            });
            Some(session)
        })
        .collect()
}

pub fn trusted(homes: &AgentHomes, project: &Path) -> Option<bool> {
    let settings = read::capped_json(&homes.antigravity().join("settings.json"), SETTINGS_CAP)?;
    let workspaces = settings.get("trustedWorkspaces")?.as_array()?;
    Some(workspaces.iter().filter_map(Value::as_str).any(|entry| {
        let path = file_uri_path(entry).unwrap_or_else(|| PathBuf::from(entry));
        path == project
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_escapes_reserved_characters() {
        assert_eq!(
            sqlite_uri(Path::new("/tmp/a b?#.db")),
            "file:/tmp/a%20b%3F%23.db?mode=ro"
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
}
