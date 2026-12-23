use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::live::ProcTable;
use super::read::{self, str_field};
use super::{AgentHomes, Attribution, Live, Session, attribute, time};
use crate::agents::Agent;

pub const HEAD_CAP: u64 = 1024 * 1024;
pub const TAIL_CAP: u64 = 64 * 1024;
pub(super) const SLUG_LIMIT: usize = 200;
const CLAUDE_JSON_CAP: u64 = 64 * 1024 * 1024;
const REGISTRY_CAP: u64 = 64 * 1024;
const PROMPT_CHARS: usize = 200;
const CWD_SCAN_CAP: u64 = 256 * 1024;

const MACHINE_WRAPPERS: &[&str] = &[
    "system-reminder",
    "task-notification",
    "command-name",
    "command-message",
    "command-args",
    "local-command-stdout",
    "local-command-caveat",
    "user-prompt-submit-hook",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
];
const INTERRUPTED: &str = "[Request interrupted";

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

/// The folder Claude Code keeps for `project`: the one named after its slug, or the
/// only folder whose name is another spelling of it (see [`folders_of`]).
pub fn project_folder(homes: &AgentHomes, project: &Path) -> PathBuf {
    let exact = homes.claude.join("projects").join(slug(project));
    if exact.is_dir() || !spelled_variously(project) {
        return exact;
    }
    match folders_of(homes, project).as_slice() {
        [only] => only.clone(),
        _ => exact,
    }
}

/// Whether Claude Code may have named the folder of `project` after another spelling
/// of its path: on Windows the drive letter is written as the session's working folder
/// had it (`C--x` or `c--x`), and on a case-insensitive volume so is every letter.
pub(super) fn spelled_variously(project: &Path) -> bool {
    cfg!(windows) || crate::pathforms::case_insensitive(project)
}

/// Whether `name` is the folder name `exact` spelled with other letter case where the
/// path of `project` allows it.
pub(super) fn same_slug(name: &str, exact: &str, fold: bool) -> bool {
    let (name, exact) = (name.as_bytes(), exact.as_bytes());
    if fold {
        name.eq_ignore_ascii_case(exact)
    } else if cfg!(windows) {
        name.len() == exact.len()
            && name
                .first()
                .zip(exact.first())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            && name[1..] == exact[1..]
    } else {
        name == exact
    }
}

/// Every existing folder Claude Code keeps for `project`. There can be several on
/// Windows when the folder holding them is case-sensitive: one per spelling of the
/// drive letter. They are never merged automatically.
pub fn folders_of(homes: &AgentHomes, project: &Path) -> Vec<PathBuf> {
    let exact = slug(project);
    if !spelled_variously(project) {
        let folder = homes.claude.join("projects").join(&exact);
        return if folder.is_dir() {
            vec![folder]
        } else {
            Vec::new()
        };
    }
    let fold = crate::pathforms::case_insensitive(project);
    let mut found: Vec<PathBuf> = project_folders(homes)
        .into_iter()
        .filter(|(name, folder)| same_slug(name, &exact, fold) && folder.is_dir())
        .map(|(_, folder)| folder)
        .collect();
    found.sort();
    found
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
    match content {
        Value::String(text) => prompt_text(text),
        Value::Array(blocks) => {
            if blocks
                .iter()
                .any(|block| str_field(block, "type") == Some("tool_result"))
            {
                return None;
            }
            blocks
                .iter()
                .filter(|block| str_field(block, "type") == Some("text"))
                .filter_map(|block| str_field(block, "text"))
                .find_map(prompt_text)
        }
        _ => None,
    }
}

fn prompt_text(text: &str) -> Option<&str> {
    let mut rest = text.trim_start();
    while let Some(after) = strip_wrapper(rest) {
        rest = after.trim_start();
    }
    let wrapped = rest.starts_with(INTERRUPTED) || wrapper_tag(rest).is_some();
    (!rest.is_empty() && !wrapped).then_some(rest)
}

fn strip_wrapper(text: &str) -> Option<&str> {
    let name = wrapper_tag(text)?;
    let close = format!("</{name}>");
    let end = text.find(&close)?;
    Some(&text[end + close.len()..])
}

fn wrapper_tag(text: &str) -> Option<&'static str> {
    let rest = text.strip_prefix('<')?;
    MACHINE_WRAPPERS.iter().copied().find(|name| {
        rest.strip_prefix(name)
            .is_some_and(|after| after.starts_with(['>', ' ']))
    })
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
    let mut file = read::open(path)?;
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
    let prefix = format!("{}-", &exact[..exact.len().min(SLUG_LIMIT)]);
    let fold = spelled_variously(project) && crate::pathforms::case_insensitive(project);
    let mut slug_only = Vec::new();
    let mut other_heads: Option<Vec<String>> = None;
    for (name, folder) in project_folders(homes) {
        let is_exact = same_slug(&name, &exact, fold);
        let is_below = name
            .get(..prefix.len())
            .is_some_and(|head| same_slug(head, &prefix, fold));
        if !is_exact && !is_below {
            continue;
        }
        for file in session_files(&folder) {
            let Ok(transcript) = read_transcript(&file) else {
                continue;
            };
            let attribution = match transcript.cwd() {
                Some(cwd) => match attribute(cwd, project) {
                    Some(attribution) => attribution,
                    None if same_slug(&slug(cwd), &name, fold) && cwd.is_dir() => {
                        if is_exact {
                            push_unique(&mut found.ambiguous_with, cwd.to_owned());
                        }
                        continue;
                    }
                    None if is_exact => Attribution::SlugOnly,
                    None if old_subdir(cwd, project, &name, &exact) => {
                        let heads = other_heads.get_or_insert_with(|| known_heads(homes, project));
                        if hashed_head_is_shared(&name, heads) {
                            Attribution::Shared
                        } else {
                            Attribution::SlugOnly
                        }
                    }
                    None => continue,
                },
                None if is_exact => Attribution::SlugOnly,
                None => continue,
            };
            if is_exact && attribution == Attribution::SlugOnly {
                slug_only.push(found.sessions.len());
            }
            found.sessions.push(session(file, transcript, attribution));
        }
    }
    for known in known_collisions(homes, project, &exact) {
        push_unique(&mut found.ambiguous_with, known);
    }
    if !found.ambiguous_with.is_empty() {
        for index in slug_only {
            found.sessions[index].attribution = Attribution::Shared;
        }
    }
    found.ambiguous_with.sort();
    found
}

pub(super) fn project_folders(homes: &AgentHomes) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(homes.claude.join("projects"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect()
}

pub(super) fn old_subdir(cwd: &Path, project: &Path, folder: &str, exact: &str) -> bool {
    let parts: Vec<&std::ffi::OsStr> = cwd
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect();
    let rest = (folder.len() <= SLUG_LIMIT)
        .then(|| folder.strip_prefix(exact)?.strip_prefix('-'))
        .flatten();
    (1..parts.len()).any(|start| {
        let suffix: PathBuf = parts[start..].iter().collect();
        rest.is_some_and(|rest| slug(&suffix) == rest) || project.join(&suffix).is_dir()
    })
}

fn known_heads(homes: &AgentHomes, project: &Path) -> Vec<String> {
    heads_excluding(&known_projects(homes), project)
}

pub(super) fn heads_excluding(known: &[PathBuf], project: &Path) -> Vec<String> {
    known
        .iter()
        .filter(|known| !known.starts_with(project))
        .map(|known| {
            let mut head = slug(known);
            head.truncate(SLUG_LIMIT);
            head
        })
        .collect()
}

pub(super) fn hashed_head_is_shared(folder: &str, other_heads: &[String]) -> bool {
    if folder.len() <= SLUG_LIMIT {
        return false;
    }
    let head = &folder[..SLUG_LIMIT];
    other_heads.iter().any(|other| {
        head == other
            || head
                .strip_prefix(other.as_str())
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

fn known_collisions(homes: &AgentHomes, project: &Path, exact: &str) -> Vec<PathBuf> {
    known_projects(homes)
        .into_iter()
        .filter(|known| known != project && slug(known) == exact && known.is_dir())
        .collect()
}

pub fn folder_shared_with(homes: &AgentHomes, project: &Path) -> Vec<PathBuf> {
    let exact = slug(project);
    let mut shared = known_collisions(homes, project, &exact);
    for file in session_files(&project_folder(homes, project)) {
        let Ok(reader) = read::open(&file) else {
            continue;
        };
        let mut cwd = None;
        let _ = read::for_each_line(reader, CWD_SCAN_CAP, |record| {
            cwd = str_field(&record, "cwd").map(PathBuf::from);
            cwd.is_none()
        });
        if let Some(cwd) = cwd
            && attribute(&cwd, project).is_none()
            && slug(&cwd) == exact
            && cwd.is_dir()
        {
            push_unique(&mut shared, cwd);
        }
    }
    shared.sort();
    shared
}

fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

pub(super) fn session_files(folder: &Path) -> Vec<PathBuf> {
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
    build_session(file, &transcript, attribution)
}

pub(super) fn build_session(
    file: PathBuf,
    transcript: &Transcript,
    attribution: Attribution,
) -> Session {
    let id = transcript.session_id.clone().unwrap_or_else(|| {
        file.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let mut session = Session::new(Agent::ClaudeCode, id, attribution);
    session.title = transcript.title().map(str::to_owned);
    session.interactive = transcript.interactive();
    session.cwd = transcript.cwd().map(Path::to_owned);
    session.started = transcript.first_timestamp.clone();
    session.updated = transcript.last_timestamp.clone();
    session.first_prompt = transcript.first_prompt.clone();
    session.branch = transcript.branch.clone();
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
    pub verified: bool,
    pub start_time: u64,
}

impl RegistryEntry {
    pub fn live(&self) -> Live {
        Live {
            pid: self.pid,
            status: self.status.clone(),
            tmux: self.tmux.clone(),
            attached: None,
            start_time: Some(self.start_time),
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
    let verified = match recorded_start_matches(json, started, procs.is_native()) {
        Some(false) => return None,
        Some(true) => true,
        None if procs
            .agents
            .get(&pid)
            .is_none_or(|process| process.agent != Agent::ClaudeCode) =>
        {
            return None;
        }
        None => false,
    };
    let text = |key: &str| str_field(json, key).map(str::to_owned);
    Some(RegistryEntry {
        pid,
        session_id: text("sessionId")?,
        cwd: text("cwd").map(PathBuf::from),
        status: text("status"),
        tmux: text("tmux"),
        kind: text("kind"),
        verified,
        start_time: started,
    })
}

/// Above this a Windows `procStartFt` is not a FILETIME; Claude Code itself treats such
/// values as another clock.
const FILETIME_LIMIT: u64 = 300_000_000_000_000_000;

/// Compares the start time Claude Code recorded for its process with the one read here;
/// `None` when nothing comparable was recorded. From procfs both are clock ticks since
/// boot, and a mismatch means the pid was reused. On macOS Claude Code records
/// `ps -o lstart` in UTC, to the second; on Windows it records the creation FILETIME as
/// `procStartFt` and ignores `procStart`. Those formats were read off Claude Code itself
/// rather than a documented contract, so there only a match counts: anything else
/// leaves the session live but unverified instead of hiding it.
fn recorded_start_matches(json: &Value, started: u64, native: bool) -> Option<bool> {
    let text = |key: &str| match json.get(key)? {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    };
    if !native {
        return text("procStart")?
            .parse::<u64>()
            .ok()
            .map(|recorded| recorded == started);
    }
    let matched = if cfg!(windows) {
        text("procStartFt")?
            .parse::<u64>()
            .ok()
            .filter(|&recorded| recorded < FILETIME_LIMIT)
            .is_some_and(|recorded| recorded == started)
    } else {
        super::live::lstart_seconds(&text("procStart")?)
            .is_some_and(|recorded| recorded == started / 1_000_000)
    };
    matched.then_some(true)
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
    fn recorded_start_times_compare_in_each_systems_units() {
        let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(
            recorded_start_matches(&json(r#"{"procStart":"3219"}"#), 3219, false),
            Some(true)
        );
        assert_eq!(
            recorded_start_matches(&json(r#"{"procStart":3220}"#), 3219, false),
            Some(false)
        );
        assert_eq!(recorded_start_matches(&json("{}"), 3219, false), None);
        let native = if cfg!(windows) {
            json(r#"{"procStart":"x","procStartFt":"134087123456789012"}"#)
        } else {
            json(r#"{"procStart":"Sat Nov 28 10:06:12 2026"}"#)
        };
        let started = if cfg!(windows) {
            134_087_123_456_789_012
        } else {
            1_795_860_372_654_321
        };
        assert_eq!(recorded_start_matches(&native, started, true), Some(true));
        assert_eq!(
            recorded_start_matches(&native, started + 2_000_000_000, true),
            None
        );
        assert_eq!(
            recorded_start_matches(&json(r#"{"procStart":"3219"}"#), 3219, true),
            None
        );
    }

    #[test]
    fn prompts_skip_machine_wrappers() {
        assert_eq!(prompt_text("<system-reminder>x</system-reminder>"), None);
        assert_eq!(
            prompt_text("<system-reminder>x</system-reminder>\n real ask"),
            Some("real ask")
        );
        assert_eq!(prompt_text("<user-prompt-submit-hook attr=1>"), None);
        assert_eq!(prompt_text("<div> fix this"), Some("<div> fix this"));
        assert_eq!(
            prompt_text("<my-component> renders twice"),
            Some("<my-component> renders twice")
        );
        assert_eq!(
            prompt_text("<my_widget>x</my_widget> why"),
            Some("<my_widget>x</my_widget> why")
        );
        assert_eq!(
            prompt_text("<command-message>c</command-message><command-args></command-args>"),
            None
        );
        assert_eq!(
            prompt_text("<bash-input>ls</bash-input><bash-stdout>a</bash-stdout> and now?"),
            Some("and now?")
        );
        assert_eq!(prompt_text("[Request interrupted by user]"), None);
        let record = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "text", "text": "<system-reminder>context</system-reminder>"},
            {"type": "text", "text": "the question"},
        ]}});
        assert_eq!(user_prompt(&record), Some("the question"));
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

    #[test]
    fn heads_excluding_detects_shared_long_slug_prefixes() {
        let project = PathBuf::from(format!("/{}/a", "p".repeat(180)));
        let sibling = PathBuf::from(format!("/{}/b", "p".repeat(180)));
        let nested = project.join("sub");
        let heads = heads_excluding(&[project.clone(), nested, sibling.clone()], &project);
        assert_eq!(heads.len(), 1);
        let long_folder = slug(&sibling.join("deep/folder/name/past/limit"));
        assert!(long_folder.len() > SLUG_LIMIT);
        assert!(hashed_head_is_shared(&long_folder, &heads));
        assert!(!hashed_head_is_shared("-short-folder", &heads));
    }
}
