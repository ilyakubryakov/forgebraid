use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::instructions::frontmatter;
use super::{AgentHomes, claude, read, time};
use crate::lossy;

const INDEX_NAME: &str = "MEMORY.md";
const FILE_CAP: u64 = 1024 * 1024;
const SETTINGS_CAP: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Location {
    Default,
    Unknown { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexEntry {
    pub line: usize,
    pub title: String,
    pub file: String,
    pub hook: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryFile {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    pub name: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub modified: Option<String>,
    pub size: u64,
    pub in_index: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    NoIndex,
    MissingIndexTarget { line: usize, file: String },
    NotInIndex { file: String },
    DuplicateName { name: String, files: Vec<String> },
    NoFrontmatter { file: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryReport {
    #[serde(serialize_with = "lossy::path")]
    pub project: PathBuf,
    #[serde(serialize_with = "lossy::path")]
    pub dir: PathBuf,
    pub exists: bool,
    pub location: Location,
    #[serde(serialize_with = "lossy::paths")]
    pub shared_with: Vec<PathBuf>,
    pub index: Vec<IndexEntry>,
    pub files: Vec<MemoryFile>,
    pub problems: Vec<Problem>,
}

pub fn report(homes: &AgentHomes, project: &Path) -> MemoryReport {
    let dir = claude::project_folder(homes, project).join("memory");
    let mut report = MemoryReport {
        project: project.to_owned(),
        exists: dir.is_dir(),
        location: location(homes, project),
        shared_with: claude::folder_shared_with(homes, project),
        dir,
        index: Vec::new(),
        files: Vec::new(),
        problems: Vec::new(),
    };
    if !report.exists {
        return report;
    }
    let index_path = report.dir.join(INDEX_NAME);
    match read::document_text(&index_path, FILE_CAP) {
        Some(text) => report.index = parse_index(&text),
        None => report.problems.push(Problem::NoIndex),
    }
    for entry in &report.index {
        if !entry.file.contains("://") && !report.dir.join(&entry.file).is_file() {
            report.problems.push(Problem::MissingIndexTarget {
                line: entry.line,
                file: entry.file.clone(),
            });
        }
    }
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in memory_files(&report.dir) {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let in_index = report
            .index
            .iter()
            .any(|entry| entry.file.trim_start_matches("./") == file_name);
        if !in_index {
            report.problems.push(Problem::NotInIndex {
                file: file_name.clone(),
            });
        }
        let metadata = std::fs::metadata(&path).ok();
        let fields = read::document_text(&path, FILE_CAP).and_then(|text| frontmatter(&text));
        if fields.is_none() {
            report.problems.push(Problem::NoFrontmatter {
                file: file_name.clone(),
            });
        }
        let fields = fields.unwrap_or_default();
        if let Some(name) = fields.get("name") {
            names.entry(name.clone()).or_default().push(file_name);
        }
        report.files.push(MemoryFile {
            path,
            name: fields.get("name").cloned(),
            description: fields.get("description").cloned(),
            kind: fields
                .get("metadata.type")
                .or_else(|| fields.get("type"))
                .cloned(),
            modified: fields
                .get("modified")
                .or_else(|| fields.get("metadata.modified"))
                .cloned()
                .or_else(|| {
                    metadata
                        .as_ref()
                        .and_then(|metadata| metadata.modified().ok())
                        .and_then(time::system_time)
                }),
            size: metadata.map_or(0, |metadata| metadata.len()),
            in_index,
        });
    }
    for (name, files) in names {
        if files.len() > 1 {
            report.problems.push(Problem::DuplicateName { name, files });
        }
    }
    report
}

fn location(homes: &AgentHomes, project: &Path) -> Location {
    if homes.claude_memory_override {
        return Location::Unknown {
            reason: "memory location is overridden by the environment".into(),
        };
    }
    let settings = [
        homes.claude.join("settings.json"),
        project.join(".claude/settings.json"),
        project.join(".claude/settings.local.json"),
    ];
    for path in settings {
        if read::capped_json(&path, SETTINGS_CAP)
            .is_some_and(|json| json.get("autoMemoryDirectory").is_some())
        {
            return Location::Unknown {
                reason: format!("autoMemoryDirectory is set in {}", path.display()),
            };
        }
    }
    Location::Default
}

fn memory_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "md")
                && path.file_name().is_some_and(|name| name != INDEX_NAME)
        })
        .collect();
    files.sort();
    files
}

pub fn parse_index(text: &str) -> Vec<IndexEntry> {
    text.lines()
        .enumerate()
        .filter_map(|(number, line)| {
            let rest = line
                .trim_start()
                .strip_prefix("- [")
                .or_else(|| line.trim_start().strip_prefix("* ["))?;
            let (title, after) = rest.split_once("](")?;
            let (file, hook) = after.split_once(')')?;
            let hook = hook
                .trim()
                .trim_start_matches(['-', '\u{2014}', '\u{2013}', ':'])
                .trim();
            Some(IndexEntry {
                line: number + 1,
                title: title.to_owned(),
                file: file.trim().to_owned(),
                hook: (!hook.is_empty()).then(|| hook.to_owned()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_index_lines() {
        let entries =
            parse_index("# Memory\n- [Brief](brief.md) - what it is\n* [Other](o.md)\ntext\n");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].line, 2);
        assert_eq!(entries[0].file, "brief.md");
        assert_eq!(entries[0].hook.as_deref(), Some("what it is"));
        assert_eq!(entries[1].hook, None);
    }
}
