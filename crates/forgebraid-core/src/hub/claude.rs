use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::live::ProcTable;
use super::read::{self, str_field};
use super::{AgentHomes, Attribution, Live, Session, attribute, time};
use crate::agents::Agent;

pub const HEAD_CAP: u64 = 1024 * 1024;
pub const TAIL_CAP: u64 = 64 * 1024;
const SLUG_LIMIT: usize = 200;
const CLAUDE_JSON_CAP: u64 = 64 * 1024 * 1024;
const REGISTRY_CAP: u64 = 64 * 1024;
const PROMPT_CHARS: usize = 200;

const WRAPPER_PREFIXES: &[&str] = &[
    "<task-notification>",
    "<command-name>",
    "<local-command-stdout>",
    "<local-command-caveat>",
    "[Request interrupted",
];

pub fn slug(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut slug: String = text
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect();
    if slug.len() > SLUG_LIMIT {
        slug.truncate(SLUG_LIMIT);
        slug.push('-');
        slug.push_str(&base36(java_hash(&text).unsigned_abs()));
    }
    slug
}

fn java_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit))
    })
}

fn base36(mut value: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    loop {
        digits.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

pub fn project_folder(homes: &AgentHomes, project: &Path) -> PathBuf {
    homes.claude.join("projects").join(slug(project))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    pub session_id: Option<String>,
    pub first_cwd: Option<PathBuf>,
    pub relocated_cwd: Option<PathBuf>,
    pub entrypoint: Option<String>,
    pub branch: Option<String>,
    pub first_timestamp: Option<String>,
    pub last_timestamp: Option<String>,
    pub custom_title: Option<String>,
    pub agent_name: Option<String>,
    pub ai_title: Option<String>,
    pub first_prompt: Option<String>,
}

impl Transcript {
    pub fn cwd(&self) -> Option<&Path> {
        self.relocated_cwd.as_deref().or(self.first_cwd.as_deref())
    }

    pub fn title(&self) -> Option<&str> {
        self.custom_title
            .as_deref()
            .or(self.agent_name.as_deref())
            .or(self.ai_title.as_deref())
            .or(self.first_prompt.as_deref())
    }

    pub fn interactive(&self) -> bool {
        self.entrypoint.as_deref() != Some("sdk-cli")
    }

    fn visit(&mut self, record: &Value) {
        let kind = str_field(record, "type").unwrap_or_default();
        let set_last = |slot: &mut Option<String>, key: &str| {
            if let Some(value) = str_field(record, key).filter(|value| !value.is_empty()) {
                *slot = Some(value.to_owned());
            }
        };
        match kind {
            "custom-title" => set_last(&mut self.custom_title, "customTitle"),
            "agent-name" => set_last(&mut self.agent_name, "agentName"),
            "ai-title" => set_last(&mut self.ai_title, "aiTitle"),
            "relocated" => {
                if let Some(cwd) = str_field(record, "relocatedCwd") {
                    self.relocated_cwd = Some(PathBuf::from(cwd));
                }
            }
            "user" | "assistant" | "system" | "attachment" => self.visit_message(kind, record),
            _ => {}
        }
    }

    fn visit_message(&mut self, kind: &str, record: &Value) {
        if self.session_id.is_none() {
            self.session_id = str_field(record, "sessionId").map(str::to_owned);
        }
        if self.first_cwd.is_none() {
            self.first_cwd = str_field(record, "cwd").map(PathBuf::from);
        }
        if self.entrypoint.is_none() {
            self.entrypoint = str_field(record, "entrypoint").map(str::to_owned);
        }
        if let Some(branch) = str_field(record, "gitBranch").filter(|branch| !branch.is_empty()) {
            self.branch = Some(branch.to_owned());
        }
        if let Some(timestamp) = str_field(record, "timestamp").and_then(time::normalize) {
            if self.first_timestamp.is_none() {
                self.first_timestamp = Some(timestamp.clone());
            }
            self.last_timestamp = Some(timestamp);
        }
        if kind == "user" && self.first_prompt.is_none() {
            self.first_prompt = user_prompt(record).map(|text| read::summary(text, PROMPT_CHARS));
        }
    }
}

fn user_prompt(record: &Value) -> Option<&str> {
    let flag = |key: &str| record.get(key).and_then(Value::as_bool).unwrap_or(false);
    if [
        "isMeta",
        "isCompactSummary",
        "isSidechain",
        "isVisibleInTranscriptOnly",
    ]
    .iter()
    .any(|key| flag(key))
        || record.get("toolUseResult").is_some()
    {
        return None;
    }
    let content = record.get("message")?.get("content")?;
    let text = match content {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => {
            if blocks
                .iter()
                .any(|block| str_field(block, "type") == Some("tool_result"))
            {
                return None;
            }
            blocks
                .iter()
                .find(|block| str_field(block, "type") == Some("text"))
                .and_then(|block| str_field(block, "text"))?
        }
        _ => return None,
    };
    let trimmed = text.trim_start();
    if trimmed.is_empty()
        || WRAPPER_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return None;
    }
    Some(text)
}

pub fn parse_transcript<R: Read + Seek>(reader: &mut R, len: u64) -> io::Result<Transcript> {
    let parts = read::head_tail(reader, len, HEAD_CAP, TAIL_CAP)?;
    let mut transcript = Transcript::default();
    for record in read::json_lines(&parts.head) {
        transcript.visit(&record);
    }
    if let Some(tail) = &parts.tail {
        for record in read::json_lines(tail) {
            transcript.visit(&record);
        }
    }
    Ok(transcript)
}

pub fn read_transcript(path: &Path) -> io::Result<Transcript> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    parse_transcript(&mut file, len)
}

#[derive(Debug, Default)]
pub struct ClaudeSessions {
    pub sessions: Vec<Session>,
    pub ambiguous_with: Vec<PathBuf>,
}

pub fn sessions(homes: &AgentHomes, project: &Path) -> ClaudeSessions {
    let mut found = ClaudeSessions::default();
    let exact = slug(project);
    let entries = std::fs::read_dir(homes.claude.join("projects"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok);
    let subdir_prefix = format!("{exact}-");
    for entry in entries {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_exact = name == exact;
        if !is_exact && (exact.len() > SLUG_LIMIT || !name.starts_with(&subdir_prefix)) {
            continue;
        }
        for file in session_files(&entry.path()) {
            let Ok(transcript) = read_transcript(&file) else {
                continue;
            };
            let attribution = match transcript.cwd().and_then(|cwd| attribute(cwd, project)) {
                Some(attribution) => attribution,
                None if !is_exact => continue,
                None => match transcript.cwd() {
                    Some(cwd) if slug(cwd) == exact && cwd.is_dir() => {
                        push_unique(&mut found.ambiguous_with, cwd.to_owned());
                        continue;
                    }
                    _ => Attribution::SlugOnly,
                },
            };
            found.sessions.push(session(file, transcript, attribution));
        }
    }
    for known in known_projects(homes) {
        if known != project && slug(&known) == exact && known.is_dir() {
            push_unique(&mut found.ambiguous_with, known);
        }
    }
    found.ambiguous_with.sort();
    found
}

fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

fn session_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    files
}

fn session(file: PathBuf, transcript: Transcript, attribution: Attribution) -> Session {
    let id = transcript.session_id.clone().unwrap_or_else(|| {
        file.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let mut session = Session::new(Agent::ClaudeCode, id, attribution);
    session.title = transcript.title().map(str::to_owned);
    session.interactive = transcript.interactive();
    session.cwd = transcript.cwd().map(Path::to_owned);
    session.started = transcript.first_timestamp;
    session.updated = transcript.last_timestamp;
    session.first_prompt = transcript.first_prompt;
    session.branch = transcript.branch;
    session.file = Some(file);
    session
}

fn claude_json(homes: &AgentHomes) -> Option<Value> {
    read::capped_json(&homes.claude_json, CLAUDE_JSON_CAP)
}

pub fn known_projects(homes: &AgentHomes) -> Vec<PathBuf> {
    claude_json(homes)
        .as_ref()
        .and_then(|json| json.get("projects"))
        .and_then(Value::as_object)
        .map(|projects| projects.keys().map(PathBuf::from).collect())
        .unwrap_or_default()
}

pub fn trusted(homes: &AgentHomes, project: &Path) -> Option<bool> {
    let json = claude_json(homes)?;
    json.get("projects")?
        .get(project.to_str()?)?
        .get("hasTrustDialogAccepted")?
        .as_bool()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    pub pid: u32,
    pub session_id: String,
    pub cwd: Option<PathBuf>,
    pub status: Option<String>,
    pub tmux: Option<String>,
    pub kind: Option<String>,
}

impl RegistryEntry {
    pub fn live(&self) -> Live {
        Live {
            pid: self.pid,
            status: self.status.clone(),
            tmux: self.tmux.clone(),
            attached: None,
        }
    }
}

pub fn live_registry(homes: &AgentHomes, procs: &ProcTable) -> Vec<RegistryEntry> {
    let Ok(entries) = std::fs::read_dir(homes.claude.join("sessions")) else {
        return Vec::new();
    };
    let mut found: Vec<RegistryEntry> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let pid: u32 = name.to_str()?.strip_suffix(".json")?.parse().ok()?;
            let json = read::capped_json(&entry.path(), REGISTRY_CAP)?;
            registry_entry(pid, &json, procs)
        })
        .collect();
    found.sort_by_key(|entry| entry.pid);
    found
}

fn registry_entry(pid: u32, json: &Value, procs: &ProcTable) -> Option<RegistryEntry> {
    let recorded = json
        .get("pid")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(pid));
    if recorded != u64::from(pid) {
        return None;
    }
    let started = procs.start_time(pid)?;
    let proc_start = json.get("procStart").and_then(|value| match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    });
    match proc_start {
        Some(expected) if expected != started => return None,
        None if procs
            .agents
            .get(&pid)
            .is_none_or(|process| process.agent != Agent::ClaudeCode) =>
        {
            return None;
        }
        _ => {}
    }
    let text = |key: &str| str_field(json, key).map(str::to_owned);
    Some(RegistryEntry {
        pid,
        session_id: text("sessionId")?,
        cwd: text("cwd").map(PathBuf::from),
        status: text("status"),
        tmux: text("tmux"),
        kind: text("kind"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_replaces_every_utf16_unit() {
        assert_eq!(slug(Path::new("/home/u/.local/x")), "-home-u--local-x");
        assert_eq!(slug(Path::new("/a_b")), slug(Path::new("/a-b")));
        assert_eq!(slug(Path::new("/p/проект")), "-p-------");
        assert_eq!(slug(Path::new("/p/\u{1F600}x")), "-p---x");
    }

    #[test]
    fn long_slug_gets_hash_suffix() {
        let long = format!("/{}", "a".repeat(249));
        let slug = slug(Path::new(&long));
        assert_eq!(&slug[..200], format!("-{}", "a".repeat(199)));
        let expected = base36(java_hash(&long).unsigned_abs());
        assert_eq!(slug[201..], expected);
        assert_eq!(&slug[200..201], "-");
    }

    #[test]
    fn java_hash_matches_reference_values() {
        assert_eq!(java_hash(""), 0);
        assert_eq!(java_hash("a"), 97);
        assert_eq!(java_hash("hello"), 99_162_322);
        assert_eq!(java_hash("polygenelubricants"), i32::MIN);
        assert_eq!(base36(i32::MIN.unsigned_abs()), "zik0zk");
        assert_eq!(base36(0), "0");
    }
}
