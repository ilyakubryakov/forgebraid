use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::live::ProcTable;
use super::read::{self, str_field};
use super::{AgentHomes, Live, Session, attribute, time};
use crate::agents::Agent;

pub const HEAD_CAP: u64 = 256 * 1024;
const INDEX_CAP: u64 = 32 * 1024 * 1024;
const CONFIG_CAP: u64 = 4 * 1024 * 1024;
const PROMPT_CHARS: usize = 200;
const SESSION_DIRS: &[&str] = &["sessions", "archived_sessions"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollout {
    pub id: String,
    pub timestamp: Option<String>,
    pub cwd: PathBuf,
    pub source: Source,
    pub parent: Option<String>,
    pub branch: Option<String>,
    pub first_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Interactive(String),
    Exec,
    Subagent,
}

pub fn open_rollout(path: &Path) -> io::Result<Box<dyn Read>> {
    let file = File::open(path)?;
    if path.extension().is_some_and(|ext| ext == "zst") {
        Ok(Box::new(zstd::stream::read::Decoder::new(file)?))
    } else {
        Ok(Box::new(file))
    }
}

pub fn parse_rollout<R: Read>(reader: R, wanted: impl Fn(&Path) -> bool) -> Option<Rollout> {
    let mut rollout: Option<Rollout> = None;
    let mut fallback_prompt: Option<String> = None;
    let mut first = true;
    read::for_each_line(reader, HEAD_CAP, |line| {
        if std::mem::take(&mut first) {
            rollout = meta(&line).filter(|meta| wanted(&meta.cwd));
            return rollout.is_some();
        }
        let Some(found) = rollout.as_mut() else {
            return false;
        };
        if str_field(&line, "type") != Some("event_msg") {
            return true;
        }
        let payload = &line["payload"];
        match str_field(payload, "type") {
            Some("item_completed") => {
                let item = &payload["item"];
                if str_field(item, "type") == Some("UserMessage")
                    && let Some(text) = item_text(item)
                {
                    found.first_prompt = Some(read::summary(text, PROMPT_CHARS));
                    return false;
                }
            }
            Some("user_message") if fallback_prompt.is_none() => {
                fallback_prompt = str_field(payload, "message")
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| read::summary(text, PROMPT_CHARS));
            }
            _ => {}
        }
        true
    })
    .ok()?;
    let mut rollout = rollout?;
    if rollout.first_prompt.is_none() {
        rollout.first_prompt = fallback_prompt;
    }
    Some(rollout)
}

fn item_text(item: &Value) -> Option<&str> {
    item.get("content")?
        .as_array()?
        .iter()
        .filter(|block| str_field(block, "type") == Some("text"))
        .filter_map(|block| str_field(block, "text"))
        .find(|text| !text.trim().is_empty())
}

fn meta(line: &Value) -> Option<Rollout> {
    if str_field(line, "type") != Some("session_meta") {
        return None;
    }
    let payload = line.get("payload")?;
    let id = str_field(payload, "id")?.to_owned();
    let source = match payload.get("source") {
        Some(Value::String(source)) if source == "exec" => Source::Exec,
        Some(Value::String(source)) => Source::Interactive(source.clone()),
        Some(Value::Object(object)) if object.contains_key("subagent") => Source::Subagent,
        _ => Source::Interactive(String::new()),
    };
    let parent = str_field(payload, "parent_thread_id").map(str::to_owned);
    let source = if parent.is_some() && str_field(payload, "session_id") != Some(&id) {
        Source::Subagent
    } else {
        source
    };
    Some(Rollout {
        timestamp: str_field(payload, "timestamp").and_then(time::normalize),
        cwd: PathBuf::from(str_field(payload, "cwd")?),
        source,
        parent,
        branch: payload
            .get("git")
            .and_then(|git| str_field(git, "branch"))
            .map(str::to_owned),
        first_prompt: None,
        id,
    })
}

pub fn rollout_files(homes: &AgentHomes) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in SESSION_DIRS {
        collect(&homes.codex.join(dir), 0, &mut files);
    }
    files.sort();
    files
}

fn collect(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth < 4 {
            collect(&path, depth + 1, files);
        } else if kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-")
                && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
            {
                files.push(path);
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexEntry {
    pub name: Option<String>,
    pub updated: Option<String>,
}

pub fn session_index(homes: &AgentHomes) -> HashMap<String, IndexEntry> {
    let mut index: HashMap<String, IndexEntry> = HashMap::new();
    let Ok(bytes) = read::capped(&homes.codex.join("session_index.jsonl"), INDEX_CAP) else {
        return index;
    };
    for line in read::json_lines(&bytes) {
        let Some(id) = str_field(&line, "id") else {
            continue;
        };
        let entry = index.entry(id.to_owned()).or_default();
        if let Some(name) = str_field(&line, "thread_name").filter(|name| !name.is_empty()) {
            entry.name = Some(name.to_owned());
        }
        if let Some(updated) = str_field(&line, "updated_at").and_then(time::normalize) {
            entry.updated = Some(updated);
        }
    }
    index
}

pub fn sessions(homes: &AgentHomes, project: &Path, procs: &ProcTable) -> Vec<Session> {
    let files = rollout_files(homes);
    if files.is_empty() {
        return Vec::new();
    }
    let index = session_index(homes);
    let mut sessions: Vec<Session> = Vec::new();
    for file in files {
        let Ok(reader) = open_rollout(&file) else {
            continue;
        };
        let Some(rollout) = parse_rollout(reader, |cwd| attribute(cwd, project).is_some()) else {
            continue;
        };
        let Some(attribution) = attribute(&rollout.cwd, project) else {
            continue;
        };
        if sessions.iter().any(|session| session.id == rollout.id) {
            continue;
        }
        let indexed = index.get(&rollout.id).cloned().unwrap_or_default();
        let mut session = Session::new(Agent::Codex, rollout.id.clone(), attribution);
        session.title = indexed.name.or_else(|| rollout.first_prompt.clone());
        session.first_prompt = rollout.first_prompt;
        session.started = rollout.timestamp;
        session.updated = indexed.updated.or_else(|| {
            std::fs::metadata(&file)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(time::system_time)
        });
        session.interactive = rollout.source != Source::Exec;
        session.cwd = Some(rollout.cwd);
        session.branch = rollout.branch;
        session.parent = rollout
            .parent
            .filter(|_| rollout.source == Source::Subagent);
        session.live = lock_holder(homes, procs, &session.id);
        session.file = Some(file);
        sessions.push(session);
    }
    group_subagents(sessions)
}

fn lock_holder(homes: &AgentHomes, procs: &ProcTable, id: &str) -> Option<Live> {
    let lock = homes
        .codex
        .join("thread-writer-locks")
        .join(format!("{id}.lock"));
    procs.lock_holder(&lock).map(|pid| Live {
        pid,
        status: None,
        tmux: None,
        attached: None,
    })
}

fn group_subagents(sessions: Vec<Session>) -> Vec<Session> {
    let (children, mut top): (Vec<Session>, Vec<Session>) = sessions
        .into_iter()
        .partition(|session| session.parent.is_some());
    for child in children {
        let parent = child.parent.as_deref().unwrap_or_default();
        match top.iter_mut().find(|session| session.id == parent) {
            Some(parent) => parent.subagents.push(child.id),
            None => top.push(child),
        }
    }
    top
}

pub fn trust_level(homes: &AgentHomes, project: &Path) -> Option<String> {
    let text = read::capped_text(&homes.codex.join("config.toml"), CONFIG_CAP)?;
    let config: toml::Table = toml::from_str(&text).ok()?;
    config
        .get("projects")?
        .get(project.to_str()?)?
        .get("trust_level")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_rollouts_without_meta_first() {
        let text = "{\"type\":\"event_msg\",\"payload\":{}}\n";
        assert!(parse_rollout(text.as_bytes(), |_| true).is_none());
    }

    #[test]
    fn stops_reading_foreign_rollouts_after_line_one() {
        let text =
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"a\",\"cwd\":\"/elsewhere\"}}\n";
        assert!(parse_rollout(text.as_bytes(), |cwd| cwd == Path::new("/p")).is_none());
    }
}
