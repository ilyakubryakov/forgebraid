use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{AgentHomes, antigravity, claude, codex, read};
use crate::agents::{self, Agent};
use crate::lossy;

const FILE_CAP: u64 = 1024 * 1024;
const DIFF_CELLS: usize = 4_000_000;
const CONTEXT: usize = 3;
pub const ANTIGRAVITY_FILE_CAP: u64 = 24_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Ancestor,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Instructions,
    Local,
    Override,
    Settings,
    Rule,
    RulesConfig,
    Skill,
    Command,
    Subagent,
    OutputStyle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Import {
    pub raw: String,
    #[serde(serialize_with = "lossy::path")]
    pub target: PathBuf,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstructionFile {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    pub agents: Vec<Agent>,
    pub kind: FileKind,
    pub scope: Scope,
    #[serde(serialize_with = "lossy::option")]
    pub symlink_target: Option<PathBuf>,
    pub imports: Vec<Import>,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    #[serde(serialize_with = "lossy::path")]
    pub path: PathBuf,
    pub trigger: Option<String>,
    pub glob: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    Symlink,
    Import,
    Identical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Relation {
    Same {
        via: Via,
    },
    Differ {
        diff: Option<String>,
    },
    Unreadable {
        #[serde(serialize_with = "lossy::path")]
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Drift {
    #[serde(serialize_with = "lossy::path")]
    pub left: PathBuf,
    #[serde(serialize_with = "lossy::path")]
    pub right: PathBuf,
    pub relation: Relation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingImport {
    #[serde(serialize_with = "lossy::path")]
    pub file: PathBuf,
    pub raw: String,
    #[serde(serialize_with = "lossy::path")]
    pub target: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentStatus {
    pub agent: Agent,
    pub configured: bool,
    pub trusted: Option<bool>,
    pub trust_level: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstructionReport {
    #[serde(serialize_with = "lossy::path")]
    pub project: PathBuf,
    pub agents: Vec<AgentStatus>,
    pub files: Vec<InstructionFile>,
    pub drift: Vec<Drift>,
    pub rules: Vec<Rule>,
    pub missing_imports: Vec<MissingImport>,
}

const ALL: &[Agent] = &[Agent::ClaudeCode, Agent::Codex, Agent::Antigravity];

const ROOT_FILES: &[(&str, &[Agent], FileKind)] = &[
    ("CLAUDE.md", &[Agent::ClaudeCode], FileKind::Instructions),
    ("CLAUDE.local.md", &[Agent::ClaudeCode], FileKind::Local),
    ("AGENTS.md", ALL, FileKind::Instructions),
    ("AGENTS.override.md", &[Agent::Codex], FileKind::Override),
    ("GEMINI.md", &[Agent::Antigravity], FileKind::Instructions),
];

const PROJECT_FILES: &[(&str, &[Agent], FileKind)] = &[
    (
        ".claude/CLAUDE.md",
        &[Agent::ClaudeCode],
        FileKind::Instructions,
    ),
    (
        ".claude/AGENTS.md",
        &[Agent::ClaudeCode],
        FileKind::Instructions,
    ),
    (
        ".claude/settings.json",
        &[Agent::ClaudeCode],
        FileKind::Settings,
    ),
    (
        ".claude/settings.local.json",
        &[Agent::ClaudeCode],
        FileKind::Settings,
    ),
    (".codex/config.toml", &[Agent::Codex], FileKind::Settings),
];

const CLAUDE_DIRS: &[(&str, FileKind)] = &[
    ("rules", FileKind::Rule),
    ("commands", FileKind::Command),
    ("agents", FileKind::Subagent),
    ("output-styles", FileKind::OutputStyle),
];

const ANTIGRAVITY_DIRS: &[&str] = &[".agents", ".agent", "_agents", "_agent"];

const DRIFT_PAIRS: &[(&str, &str)] = &[
    ("CLAUDE.md", "AGENTS.md"),
    ("GEMINI.md", "AGENTS.md"),
    ("CLAUDE.md", "GEMINI.md"),
    ("CLAUDE.local.md", "AGENTS.override.md"),
];

pub fn report(homes: &AgentHomes, project: &Path) -> InstructionReport {
    let mut files = Vec::new();
    for &(name, agents, kind) in ROOT_FILES {
        add(
            &mut files,
            homes,
            project.join(name),
            agents,
            kind,
            Scope::Project,
        );
    }
    for &(name, agents, kind) in PROJECT_FILES {
        add(
            &mut files,
            homes,
            project.join(name),
            agents,
            kind,
            Scope::Project,
        );
    }
    let claude_dir = project.join(".claude");
    for &(dir, kind) in CLAUDE_DIRS {
        for path in listed(&claude_dir.join(dir), "md") {
            add(
                &mut files,
                homes,
                path,
                &[Agent::ClaudeCode],
                kind,
                Scope::Project,
            );
        }
    }
    for path in skills(&claude_dir.join("skills")) {
        add(
            &mut files,
            homes,
            path,
            &[Agent::ClaudeCode],
            FileKind::Skill,
            Scope::Project,
        );
    }
    for path in listed(&project.join(".codex/agents"), "toml") {
        add(
            &mut files,
            homes,
            path,
            &[Agent::Codex],
            FileKind::Subagent,
            Scope::Project,
        );
    }
    let mut rules = Vec::new();
    for dir in ANTIGRAVITY_DIRS {
        let base = project.join(dir);
        let antigravity = &[Agent::Antigravity];
        for path in listed(&base.join("rules"), "md") {
            rules.push(rule(&path));
            add(
                &mut files,
                homes,
                path,
                antigravity,
                FileKind::Rule,
                Scope::Project,
            );
        }
        let config = base.join("rules.json");
        add(
            &mut files,
            homes,
            config,
            antigravity,
            FileKind::RulesConfig,
            Scope::Project,
        );
        for path in skills(&base.join("skills")) {
            add(
                &mut files,
                homes,
                path,
                antigravity,
                FileKind::Skill,
                Scope::Project,
            );
        }
    }
    for ancestor in project.ancestors().skip(1) {
        for &(name, agents, kind) in ROOT_FILES {
            add(
                &mut files,
                homes,
                ancestor.join(name),
                agents,
                kind,
                Scope::Ancestor,
            );
        }
    }
    let globals: [(PathBuf, &[Agent], FileKind); 5] = [
        (
            homes.claude.join("CLAUDE.md"),
            &[Agent::ClaudeCode],
            FileKind::Instructions,
        ),
        (
            homes.codex.join("AGENTS.md"),
            &[Agent::Codex],
            FileKind::Instructions,
        ),
        (
            homes.codex.join("AGENTS.override.md"),
            &[Agent::Codex],
            FileKind::Override,
        ),
        (
            homes.gemini.join("GEMINI.md"),
            &[Agent::Antigravity],
            FileKind::Instructions,
        ),
        (
            homes.gemini.join("config/GEMINI.md"),
            &[Agent::Antigravity],
            FileKind::Instructions,
        ),
    ];
    for (path, agents, kind) in globals {
        add(&mut files, homes, path, agents, kind, Scope::Global);
    }

    let missing_imports = files
        .iter()
        .flat_map(|file| {
            file.imports
                .iter()
                .filter(|import| !import.exists)
                .map(|import| MissingImport {
                    file: file.path.clone(),
                    raw: import.raw.clone(),
                    target: import.target.clone(),
                })
        })
        .collect();
    InstructionReport {
        project: project.to_owned(),
        agents: statuses(homes, project),
        drift: drift(homes, project),
        files,
        rules,
        missing_imports,
    }
}

fn statuses(homes: &AgentHomes, project: &Path) -> Vec<AgentStatus> {
    let configured = agents::detect(project);
    Agent::ALL
        .into_iter()
        .map(|agent| {
            let (trusted, trust_level) = match agent {
                Agent::ClaudeCode => (claude::trusted(homes, project), None),
                Agent::Codex => {
                    let level = codex::trust_level(homes, project);
                    (level.as_deref().map(|level| level == "trusted"), level)
                }
                Agent::Antigravity => (antigravity::trusted(homes, project), None),
            };
            AgentStatus {
                agent,
                configured: configured.iter().any(|setup| setup.agent == agent),
                trusted,
                trust_level,
            }
        })
        .collect()
}

fn add(
    files: &mut Vec<InstructionFile>,
    homes: &AgentHomes,
    path: PathBuf,
    agents: &[Agent],
    kind: FileKind,
    scope: Scope,
) {
    let Ok(link) = path.symlink_metadata() else {
        return;
    };
    let symlink_target = link
        .file_type()
        .is_symlink()
        .then(|| std::fs::read_link(&path).ok())
        .flatten();
    let Ok(metadata) = std::fs::metadata(&path) else {
        files.push(InstructionFile {
            path,
            agents: agents.to_vec(),
            kind,
            scope,
            symlink_target,
            imports: Vec::new(),
            size: 0,
        });
        return;
    };
    if !metadata.is_file() {
        return;
    }
    let imports = if path.extension().is_some_and(|ext| ext == "md") {
        read::document_text(&path, FILE_CAP)
            .map(|text| imports(&text, &path, homes))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    files.push(InstructionFile {
        path,
        agents: agents.to_vec(),
        kind,
        scope,
        symlink_target,
        imports,
        size: metadata.len(),
    });
}

fn listed(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    paths.sort();
    paths
}

fn skills(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("SKILL.md"))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    paths
}

fn rule(path: &Path) -> Rule {
    let fields = read::document_text(path, FILE_CAP)
        .and_then(|text| frontmatter(&text))
        .unwrap_or_default();
    Rule {
        path: path.to_owned(),
        trigger: fields.get("trigger").cloned(),
        glob: fields.get("glob").or_else(|| fields.get("globs")).cloned(),
        description: fields.get("description").cloned(),
    }
}

pub fn frontmatter(text: &str) -> Option<BTreeMap<String, String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut fields = BTreeMap::new();
    let mut parent: Option<String> = None;
    for line in lines {
        if line.trim_end() == "---" {
            return Some(fields);
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        let Some((key, value)) = line.trim().split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = unquote(value.trim());
        if indented {
            if let Some(parent) = &parent {
                fields.insert(format!("{parent}.{key}"), value.to_owned());
            }
            continue;
        }
        if value.is_empty() {
            parent = Some(key.to_owned());
        } else {
            parent = None;
            fields.insert(key.to_owned(), value.to_owned());
        }
    }
    None
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

pub fn imports(text: &str, file: &Path, homes: &AgentHomes) -> Vec<Import> {
    let base = file.parent().unwrap_or(Path::new("/"));
    let mut found: Vec<Import> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let line = without_code_spans(line);
        for raw in claude_imports(&line).chain(antigravity_imports(&line)) {
            if found.iter().any(|import| import.raw == raw) {
                continue;
            }
            let target = resolve(&raw, base, &homes.home);
            found.push(Import {
                exists: target.exists(),
                raw,
                target,
            });
        }
    }
    found
}

fn without_code_spans(line: &str) -> String {
    let mut kept = String::with_capacity(line.len());
    for (index, part) in line.split('`').enumerate() {
        if index % 2 == 0 {
            kept.push_str(part);
        } else {
            kept.push(' ');
        }
    }
    kept
}

fn claude_imports(line: &str) -> impl Iterator<Item = String> + '_ {
    line.split_whitespace().filter_map(|token| {
        let path = token.strip_prefix('@')?;
        if path.starts_with('[') {
            return None;
        }
        let path = path.trim_end_matches(['.', ',', ';', ':', ')', '!', '?']);
        let looks_like_path = path.starts_with("~/") || path.contains('/') || path.contains('.');
        (looks_like_path && !path.is_empty()).then(|| path.to_owned())
    })
}

fn antigravity_imports(line: &str) -> impl Iterator<Item = String> + '_ {
    line.match_indices("@[").filter_map(move |(start, _)| {
        let rest = &line[start + 2..];
        let (_, after_label) = rest.split_once("](")?;
        let (path, _) = after_label.split_once(')')?;
        (!path.is_empty()).then(|| path.to_owned())
    })
}

fn resolve(raw: &str, base: &Path, home: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        base.join(raw)
    }
}

fn drift(homes: &AgentHomes, project: &Path) -> Vec<Drift> {
    let present = |name: &str| project.join(name).is_file();
    DRIFT_PAIRS
        .iter()
        .filter(|(left, right)| present(left) && present(right))
        .filter(|(left, right)| {
            !(*left == "CLAUDE.md" && *right == "GEMINI.md" && present("AGENTS.md"))
        })
        .map(|(left, right)| {
            let left = project.join(left);
            let right = project.join(right);
            let relation = relation(homes, &left, &right);
            Drift {
                left,
                right,
                relation,
            }
        })
        .collect()
}

pub fn relation(homes: &AgentHomes, left: &Path, right: &Path) -> Relation {
    let canonical = |path: &Path| crate::platform::canonicalize(path).ok();
    let (left_real, right_real) = (canonical(left), canonical(right));
    if left_real.is_some() && left_real == right_real {
        return Relation::Same { via: Via::Symlink };
    }
    let Some(left_text) = read::document_text(left, FILE_CAP) else {
        return Relation::Unreadable {
            path: left.to_owned(),
        };
    };
    let Some(right_text) = read::document_text(right, FILE_CAP) else {
        return Relation::Unreadable {
            path: right.to_owned(),
        };
    };
    let imports_other = |text: &str, file: &Path, other: &Option<PathBuf>| {
        imports(text, file, homes)
            .iter()
            .any(|import| import.exists && canonical(&import.target) == *other)
    };
    if imports_other(&left_text, left, &right_real) || imports_other(&right_text, right, &left_real)
    {
        return Relation::Same { via: Via::Import };
    }
    if left_text == right_text {
        return Relation::Same {
            via: Via::Identical,
        };
    }
    Relation::Differ {
        diff: unified_diff(
            &left.to_string_lossy(),
            &right.to_string_lossy(),
            &left_text,
            &right_text,
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep(usize, usize),
    Remove(usize),
    Add(usize),
}

pub fn unified_diff(left_name: &str, right_name: &str, left: &str, right: &str) -> Option<String> {
    let a: Vec<&str> = left.lines().collect();
    let b: Vec<&str> = right.lines().collect();
    let width = b.len() + 1;
    if (a.len() + 1).saturating_mul(width) > DIFF_CELLS {
        return None;
    }
    let mut lengths = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i * width + j] = if a[i] == b[j] {
                lengths[(i + 1) * width + j + 1] + 1
            } else {
                lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            ops.push(Op::Keep(i, j));
            i += 1;
            j += 1;
        } else if i < a.len()
            && (j == b.len() || lengths[(i + 1) * width + j] >= lengths[i * width + j + 1])
        {
            ops.push(Op::Remove(i));
            i += 1;
        } else {
            ops.push(Op::Add(j));
            j += 1;
        }
    }
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Keep(..)))
        .map(|(index, _)| index)
        .collect();
    if changed.is_empty() {
        return Some(String::new());
    }
    let mut out = format!("--- {left_name}\n+++ {right_name}\n");
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &index in &changed {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(ops.len());
        match groups.last_mut() {
            Some(last) if start <= last.1 => last.1 = end,
            _ => groups.push((start, end)),
        }
    }
    for (start, end) in groups {
        let hunk = &ops[start..end];
        let (mut a_start, mut b_start) = position(&ops, start, a.len(), b.len());
        let a_count = hunk.iter().filter(|op| !matches!(op, Op::Add(_))).count();
        let b_count = hunk
            .iter()
            .filter(|op| !matches!(op, Op::Remove(_)))
            .count();
        if a_count > 0 {
            a_start += 1;
        }
        if b_count > 0 {
            b_start += 1;
        }
        out.push_str(&format!(
            "@@ -{a_start},{a_count} +{b_start},{b_count} @@\n"
        ));
        for op in hunk {
            match *op {
                Op::Keep(i, _) => out.push_str(&format!(" {}\n", a[i])),
                Op::Remove(i) => out.push_str(&format!("-{}\n", a[i])),
                Op::Add(j) => out.push_str(&format!("+{}\n", b[j])),
            }
        }
    }
    Some(out)
}

fn position(ops: &[Op], index: usize, a_len: usize, b_len: usize) -> (usize, usize) {
    let mut a = 0;
    let mut b = 0;
    for op in &ops[..index] {
        match op {
            Op::Keep(..) => {
                a += 1;
                b += 1;
            }
            Op::Remove(_) => a += 1,
            Op::Add(_) => b += 1,
        }
    }
    (a.min(a_len), b.min(b_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_has_hunks_with_context() {
        let left = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let right = "a\nb\nc\nD\ne\nf\ng\nh\n";
        let diff = unified_diff("L", "R", left, right).unwrap();
        assert_eq!(
            diff,
            "--- L\n+++ R\n@@ -1,7 +1,7 @@\n a\n b\n c\n-d\n+D\n e\n f\n g\n"
        );
        assert_eq!(unified_diff("L", "R", "x\n", "x\n").unwrap(), "");
        let added = unified_diff("L", "R", "", "new\n").unwrap();
        assert!(added.contains("@@ -0,0 +1,1 @@\n+new\n"));
    }

    #[test]
    fn frontmatter_with_nested_keys() {
        let text =
            "---\nname: x\ndescription: \"quoted: yes\"\nmetadata:\n  type: project\n---\nbody\n";
        let fields = frontmatter(text).unwrap();
        assert_eq!(fields["name"], "x");
        assert_eq!(fields["description"], "quoted: yes");
        assert_eq!(fields["metadata.type"], "project");
        assert!(frontmatter("no frontmatter").is_none());
        assert!(frontmatter("---\nname: unterminated\n").is_none());
    }

    #[test]
    fn finds_imports_outside_code() {
        let homes = AgentHomes::under(Path::new("/home/u"));
        let text = "@AGENTS.md\nmail me at a@b, see @~/notes/x.md.\n`@types/node`\n```\n@skip.md\n```\nread @[rules](docs/r.md) and @name\n";
        let found: Vec<PathBuf> = imports(text, Path::new("/p/CLAUDE.md"), &homes)
            .into_iter()
            .map(|import| import.target)
            .collect();
        assert_eq!(
            found,
            [
                Path::new("/p/AGENTS.md"),
                Path::new("/home/u/notes/x.md"),
                Path::new("/p/docs/r.md")
            ]
        );
    }
}
