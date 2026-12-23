use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::live::ProcTable;
use super::read::{self, str_field};
use super::{AgentHomes, Attribution, Live, Session, attribute, time};
use crate::agents::Agent;

pub const HEAD_CAP: u64 = 256 * 1024;
pub const COMPRESSED_CAP: u64 = HEAD_CAP + 64 * 1024;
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
    let file = read::open(path)?;
    let compressed = path.extension().is_some_and(|ext| ext == "zst");
    rollout_reader(file, compressed)
}

pub fn rollout_reader<R: Read + 'static>(reader: R, compressed: bool) -> io::Result<Box<dyn Read>> {
    if compressed {
        Ok(Box::new(zstd::stream::read::Decoder::new(
            reader.take(COMPRESSED_CAP),
        )?))
    } else {
        Ok(Box::new(reader))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ParsedRollout {
    Matched(Rollout),
    Foreign(PathBuf),
    Invalid,
}

pub fn parse_rollout<R: Read>(reader: R, wanted: impl Fn(&Path) -> bool) -> Option<Rollout> {
    match parse_rollout_classified(reader, wanted) {
        ParsedRollout::Matched(rollout) => Some(rollout),
        ParsedRollout::Foreign(_) | ParsedRollout::Invalid => None,
    }
}

pub(super) fn parse_rollout_classified<R: Read>(
    reader: R,
    mut wanted: impl FnMut(&Path) -> bool,
) -> ParsedRollout {
    let mut rollout: Option<Rollout> = None;
    let mut foreign: Option<PathBuf> = None;
    let mut fallback_prompt: Option<String> = None;
    let mut first = true;
    let _ = read::for_each_line(reader, HEAD_CAP, |line| {
        if std::mem::take(&mut first) {
            let Some(found) = meta(&line) else {
                return false;
            };
            if wanted(&found.cwd) {
                rollout = Some(found);
                return true;
            }
            foreign = Some(found.cwd);
            return false;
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
    });
    if let Some(mut rollout) = rollout {
        if rollout.first_prompt.is_none() {
            rollout.first_prompt = fallback_prompt;
        }
        ParsedRollout::Matched(rollout)
    } else if let Some(cwd) = foreign {
        ParsedRollout::Foreign(cwd)
    } else {
        ParsedRollout::Invalid
    }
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
    let parent = str_field(payload, "parent_thread_id")
        .or_else(|| {
            payload
                .pointer("/source/subagent/thread_spawn/parent_thread_id")
                .and_then(Value::as_str)
        })
        .map(str::to_owned);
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
        let file_modified = std::fs::metadata(&file)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(time::system_time);
        let live = lock_holder(homes, procs, &rollout.id);
        let session = build_session(
            &rollout,
            attribution,
            index.get(&rollout.id),
            file_modified,
            file,
            live,
        );
        sessions.push(session);
    }
    group_subagents(sessions)
}

pub(super) fn build_session(
    rollout: &Rollout,
    attribution: Attribution,
    indexed: Option<&IndexEntry>,
    file_modified: Option<String>,
    file: PathBuf,
    live: Option<Live>,
) -> Session {
    let mut session = Session::new(Agent::Codex, rollout.id.clone(), attribution);
    session.title = indexed
        .and_then(|entry| entry.name.clone())
        .or_else(|| rollout.first_prompt.clone());
    session.first_prompt = rollout.first_prompt.clone();
    session.started = rollout.timestamp.clone();
    session.updated = indexed
        .and_then(|entry| entry.updated.clone())
        .or(file_modified);
    session.interactive = rollout.source != Source::Exec;
    session.cwd = Some(rollout.cwd.clone());
    session.branch = rollout.branch.clone();
    session.parent = rollout
        .parent
        .clone()
        .filter(|_| rollout.source == Source::Subagent);
    session.live = live;
    session.file = Some(file);
    session
}

pub(super) fn lock_holder(homes: &AgentHomes, procs: &ProcTable, id: &str) -> Option<Live> {
    let lock = homes
        .codex
        .join("thread-writer-locks")
        .join(format!("{id}.lock"));
    procs
        .lock_holder(&lock, Agent::Codex)
        .or_else(|| procs.resuming(Agent::Codex, id))
        .map(|pid| Live {
            pid,
            status: None,
            tmux: None,
            attached: None,
            start_time: procs.agents.get(&pid).map(|process| process.start_time),
        })
}

pub(super) fn group_subagents(sessions: Vec<Session>) -> Vec<Session> {
    let parents: HashMap<&str, &str> = sessions
        .iter()
        .filter_map(|session| Some((session.id.as_str(), session.parent.as_deref()?)))
        .collect();
    let known: HashSet<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    let root = |id: &str| -> String {
        let mut seen = HashSet::from([id]);
        let mut current = id;
        while let Some(&parent) = parents
            .get(current)
            .filter(|parent| known.contains(*parent))
        {
            if !seen.insert(parent) {
                return id.to_owned();
            }
            current = parent;
        }
        current.to_owned()
    };
    let roots: Vec<String> = sessions.iter().map(|session| root(&session.id)).collect();
    let (children, mut top): (Vec<_>, Vec<_>) = sessions
        .into_iter()
        .zip(roots)
        .partition(|(session, root)| *root != session.id);
    for (child, root) in children {
        if let Some((parent, _)) = top.iter_mut().find(|(session, _)| session.id == root) {
            parent.subagents.push(child.id);
        }
    }
    top.into_iter().map(|(session, _)| session).collect()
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

    struct Counting<R> {
        inner: R,
        read: std::rc::Rc<std::cell::Cell<u64>>,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let count = self.inner.read(buf)?;
            self.read.set(self.read.get() + count as u64);
            Ok(count)
        }
    }

    #[test]
    fn compressed_bytes_are_capped_past_a_huge_skippable_frame() {
        let size: u32 = 512 * 1024 * 1024;
        let mut header = 0x184D_2A50u32.to_le_bytes().to_vec();
        header.extend_from_slice(&size.to_le_bytes());
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = Counting {
            inner: io::Cursor::new(header).chain(io::repeat(0).take(u64::from(size))),
            read: read.clone(),
        };
        let reader = rollout_reader(source, true).unwrap();
        assert!(parse_rollout(reader, |_| true).is_none());
        assert!(read.get() <= COMPRESSED_CAP, "{}", read.get());
    }

    fn session(id: &str, parent: Option<&str>) -> Session {
        let mut session = Session::new(Agent::Codex, id.into(), crate::hub::Attribution::Exact);
        session.parent = parent.map(str::to_owned);
        session
    }

    #[test]
    fn nested_subagents_group_under_the_root() {
        let grouped = group_subagents(vec![
            session("c", Some("b")),
            session("b", Some("a")),
            session("a", None),
            session("orphan", Some("missing")),
            session("x", Some("y")),
            session("y", Some("x")),
        ]);
        let shape: Vec<(&str, Vec<&str>)> = grouped
            .iter()
            .map(|s| {
                (
                    s.id.as_str(),
                    s.subagents.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("a", vec!["c", "b"]),
                ("orphan", vec![]),
                ("x", vec![]),
                ("y", vec![]),
            ]
        );
    }

    #[test]
    fn stops_reading_foreign_rollouts_after_line_one() {
        let text =
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"a\",\"cwd\":\"/elsewhere\"}}\n";
        assert!(parse_rollout(text.as_bytes(), |cwd| cwd == Path::new("/p")).is_none());
    }

    #[test]
    fn classified_rollout_distinguishes_matched_foreign_and_invalid() {
        let first_line = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"r1\",\"cwd\":\"/elsewhere\",\"source\":\"cli\"}}\n";
        let tail = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"should not read\"}}\n";
        let large_tail = "x".repeat(32 * 1024);
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = Counting {
            inner: io::Cursor::new(format!("{first_line}{large_tail}\n").into_bytes()),
            read: read.clone(),
        };
        assert_eq!(
            parse_rollout_classified(source, |cwd| cwd == Path::new("/p")),
            ParsedRollout::Foreign(PathBuf::from("/elsewhere"))
        );
        assert!(read.get() < 32 * 1024, "{}", read.get());

        let matched_text = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"r2\",\"cwd\":\"/p\",\"source\":\"cli\",\"timestamp\":\"2026-05-01T10:00:00Z\"}}}}\n{tail}"
        );
        let ParsedRollout::Matched(rollout) =
            parse_rollout_classified(matched_text.as_bytes(), |cwd| cwd == Path::new("/p"))
        else {
            panic!("expected matched rollout");
        };
        assert_eq!(rollout.id, "r2");
        assert_eq!(rollout.first_prompt.as_deref(), Some("should not read"));

        let session = build_session(
            &rollout,
            Attribution::Exact,
            Some(&IndexEntry {
                name: Some("Indexed title".into()),
                updated: Some("2026-05-01T12:00:00.000Z".into()),
            }),
            Some("2026-05-01T11:00:00.000Z".into()),
            PathBuf::from("/tmp/rollout-r2.jsonl"),
            None,
        );
        assert_eq!(session.title.as_deref(), Some("Indexed title"));
        assert_eq!(session.updated.as_deref(), Some("2026-05-01T12:00:00.000Z"));
        assert!(session.interactive);

        assert_eq!(
            parse_rollout_classified(b"{\"type\":\"event_msg\"}\n".as_slice(), |_| true),
            ParsedRollout::Invalid
        );
    }
}
