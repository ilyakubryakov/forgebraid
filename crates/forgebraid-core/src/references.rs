use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::lossy;

const MAX_FILE_SIZE: u64 = 4 * 1024 * 1024;
const MAX_EXCERPT: usize = 240;
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", ".direnv", "__pycache__"];
const HISTORY_EXTENSIONS: &[&str] = &["jsonl", "log"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Absolute,
    Home,
    Relative,
    RootRelative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    History,
    Inside,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reference {
    #[serde(serialize_with = "lossy::path")]
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub matched: String,
    #[serde(serialize_with = "lossy::path")]
    pub resolves_to: PathBuf,
    pub form: Form,
    pub kind: Kind,
    pub excerpt: String,
}

#[derive(Debug, Clone)]
pub struct Search {
    pub target: PathBuf,
    pub roots: Vec<PathBuf>,
    pub projects_root: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub include_inside: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub references: Vec<Reference>,
    #[serde(serialize_with = "lossy::paths")]
    pub unreadable: Vec<PathBuf>,
    pub files_scanned: usize,
}

pub fn find(search: &Search) -> Report {
    let target = normalize(&search.target);
    let mut files = Vec::new();
    let mut unreadable = Vec::new();
    for root in &search.roots {
        collect_files(root, &mut files, &mut unreadable);
    }
    files.sort();
    files.dedup();

    let matcher = Matcher::new(&target, search);
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    let failed = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(8);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(index) else {
                        break;
                    };
                    if !search.include_inside && file.starts_with(&target) {
                        continue;
                    }
                    match std::fs::read(file) {
                        Ok(bytes) => {
                            let references = matcher.scan_file(file, &bytes);
                            if !references.is_empty() {
                                found.lock().unwrap().extend(references);
                            }
                        }
                        Err(_) => failed.lock().unwrap().push(file.clone()),
                    }
                }
            });
        }
    });

    let mut references = found.into_inner().unwrap();
    references.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    unreadable.extend(failed.into_inner().unwrap());
    unreadable.sort();
    Report {
        references,
        unreadable,
        files_scanned: files.len(),
    }
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>, unreadable: &mut Vec<PathBuf>) {
    let metadata = match dir.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(_) => {
            unreadable.push(dir.to_owned());
            return;
        }
    };
    if metadata.is_file() {
        if metadata.len() <= MAX_FILE_SIZE {
            files.push(dir.to_owned());
        }
        return;
    }
    if !metadata.is_dir() {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => {
            unreadable.push(dir.to_owned());
            return;
        }
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            let name = entry.file_name();
            if !SKIPPED_DIRS.contains(&name.to_string_lossy().as_ref()) {
                collect_files(&path, files, unreadable);
            }
        } else if kind.is_file()
            && entry
                .metadata()
                .is_ok_and(|metadata| metadata.len() <= MAX_FILE_SIZE)
        {
            files.push(path);
        }
    }
}

struct Matcher {
    target: PathBuf,
    absolute: String,
    home_form: Option<String>,
    name: String,
    projects_root: Option<PathBuf>,
}

impl Matcher {
    fn new(target: &Path, search: &Search) -> Self {
        let home_form = search
            .home
            .as_deref()
            .and_then(|home| target.strip_prefix(home).ok())
            .map(|rest| format!("~/{}", rest.to_string_lossy()));
        Self {
            target: target.to_owned(),
            absolute: target.to_string_lossy().into_owned(),
            home_form,
            name: target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            projects_root: search.projects_root.as_deref().map(normalize),
        }
    }

    fn scan_file(&self, file: &Path, bytes: &[u8]) -> Vec<Reference> {
        if bytes.iter().take(8192).any(|&byte| byte == 0) || self.name.is_empty() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(bytes);
        if !text.contains(self.name.as_str()) {
            return Vec::new();
        }
        let kind = if file.starts_with(&self.target) {
            Kind::Inside
        } else if is_history(file) {
            Kind::History
        } else {
            Kind::Text
        };
        let base = file.parent().unwrap_or(Path::new("/"));
        let mut found = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if !line.contains(self.name.as_str()) {
                continue;
            }
            let mut claimed: Vec<(usize, usize)> = Vec::new();
            let mut push = |start: usize, end: usize, resolved: PathBuf, form: Form| {
                if claimed.iter().any(|&(s, e)| start < e && s < end) {
                    return;
                }
                claimed.push((start, end));
                found.push(Reference {
                    file: file.to_owned(),
                    line: index + 1,
                    column: line[..start].chars().count() + 1,
                    matched: line[start..end].to_owned(),
                    resolves_to: resolved,
                    form,
                    kind,
                    excerpt: excerpt(line),
                });
            };
            for (literal, form) in [
                (Some(self.absolute.as_str()), Form::Absolute),
                (self.home_form.as_deref(), Form::Home),
            ] {
                let Some(literal) = literal else { continue };
                for start in occurrences(line, literal) {
                    let end = token_end(line, start + literal.len());
                    let resolved = PathBuf::from(format!(
                        "{}{}",
                        self.absolute,
                        &line[start + literal.len()..end]
                    ));
                    push(start, end, normalize(&resolved), form);
                }
            }
            for start in occurrences(line, &self.name) {
                let token_start = token_begin(line, start);
                let token_end = token_end(line, start + self.name.len());
                let token = &line[token_start..token_end];
                if token.starts_with('/') || token.starts_with('~') || token.contains("://") {
                    continue;
                }
                if token.starts_with("./") || token.starts_with("../") {
                    let resolved = normalize(&base.join(token));
                    if resolved.starts_with(&self.target) {
                        push(token_start, token_end, resolved, Form::Relative);
                    }
                } else if let Some(root) = &self.projects_root
                    && token.contains('/')
                {
                    let resolved = normalize(&root.join(token));
                    if resolved.starts_with(&self.target) {
                        push(token_start, token_end, resolved, Form::RootRelative);
                    }
                }
            }
        }
        found
    }
}

fn is_history(file: &Path) -> bool {
    file.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| HISTORY_EXTENSIONS.contains(&extension))
}

fn occurrences<'a>(line: &'a str, literal: &'a str) -> impl Iterator<Item = usize> + 'a {
    line.match_indices(literal)
        .map(|(start, _)| start)
        .filter(move |&start| !continues_name(&line[start + literal.len()..]))
}

fn continues_name(rest: &str) -> bool {
    let mut characters = rest.chars();
    match characters.next() {
        Some(character) if character.is_alphanumeric() || matches!(character, '-' | '_') => true,
        Some('.') => characters.next().is_some_and(char::is_alphanumeric),
        _ => false,
    }
}

fn is_path_char(character: char) -> bool {
    !character.is_whitespace()
        && !matches!(
            character,
            '"' | '\''
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '<'
                | '>'
                | '{'
                | '}'
                | ','
                | ';'
                | '|'
                | '='
        )
}

fn token_begin(line: &str, from: usize) -> usize {
    line[..from]
        .char_indices()
        .rev()
        .find(|&(_, character)| !is_path_char(character) || character == ':')
        .map_or(0, |(index, character)| index + character.len_utf8())
}

fn token_end(line: &str, from: usize) -> usize {
    let tail = &line[from..];
    let length = tail
        .char_indices()
        .find(|&(_, character)| !is_path_char(character) || character == ':')
        .map_or(tail.len(), |(index, _)| index);
    let token = &tail[..length];
    from + token.trim_end_matches(['.', '!', '?', '#']).len()
}

fn excerpt(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() <= MAX_EXCERPT {
        line.to_owned()
    } else {
        let cut: String = line.chars().take(MAX_EXCERPT).collect();
        format!("{cut}...")
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher() -> Matcher {
        Matcher::new(
            Path::new("/home/user/Projects/personal/tool"),
            &Search {
                target: "/home/user/Projects/personal/tool".into(),
                roots: vec![],
                projects_root: Some("/home/user/Projects".into()),
                home: Some("/home/user".into()),
                include_inside: false,
            },
        )
    }

    fn scan(file: &str, text: &str) -> Vec<(String, Form)> {
        matcher()
            .scan_file(Path::new(file), text.as_bytes())
            .into_iter()
            .map(|reference| (reference.matched, reference.form))
            .collect()
    }

    #[test]
    fn finds_each_form_once() {
        let found = scan(
            "/home/user/Projects/personal/other/notes.md",
            "see /home/user/Projects/personal/tool/src and ~/Projects/personal/tool.\n\
             [link](../tool/README.md) or personal/tool, not personal/tool-old",
        );
        assert_eq!(
            found,
            [
                (
                    "/home/user/Projects/personal/tool/src".into(),
                    Form::Absolute
                ),
                ("~/Projects/personal/tool".into(), Form::Home),
                ("../tool/README.md".into(), Form::Relative),
                ("personal/tool".into(), Form::RootRelative),
            ]
        );
    }

    #[test]
    fn ignores_longer_names_and_other_paths() {
        assert!(scan(
            "/home/user/Projects/a/notes.md",
            "/home/user/Projects/personal/tool-2 and /home/user/Projects/personal/tool.old and ../tool and tool alone"
        )
        .is_empty());
    }

    #[test]
    fn marks_history_files() {
        let references = matcher().scan_file(
            Path::new("/home/user/.agent/sessions/x.jsonl"),
            br#"{"cwd":"/home/user/Projects/personal/tool"}"#,
        );
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].kind, Kind::History);
        assert_eq!(references[0].matched, "/home/user/Projects/personal/tool");
    }

    #[test]
    fn skips_binary_files() {
        let mut bytes = b"/home/user/Projects/personal/tool".to_vec();
        bytes.push(0);
        assert!(matcher().scan_file(Path::new("/x/bin"), &bytes).is_empty());
    }
}
