use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::lossy;
use crate::pathforms::{self, Spelled, Style};

pub const MAX_FILE_SIZE: u64 = 4 * 1024 * 1024;
const MAX_EXCERPT: usize = 240;
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".direnv",
    "__pycache__",
    "Cache",
    "cache",
    "CachedData",
    "Code Cache",
    "GPUCache",
    "blob_storage",
    "IndexedDB",
    "Service Worker",
    "Local Storage",
    "Session Storage",
    "chromium",
    "google-chrome",
    "BraveSoftware",
];
const HISTORY_EXTENSIONS: &[&str] = &["jsonl", "log", "history"];
const HISTORY_NAMES: &[&str] = &[
    ".zsh_history",
    ".bash_history",
    ".histfile",
    ".python_history",
    ".node_repl_history",
    "history",
];
const HOME_PREFIXES: &[&str] = &["~", "$HOME", "${HOME}", "%h"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Absolute,
    Home,
    Relative,
    RootRelative,
    Symlink,
    Outgoing,
    FileUrl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    History,
    Inside,
    Unsupported,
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
    pub aliases: Vec<PathBuf>,
    pub roots: Vec<PathBuf>,
    pub projects_root: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub include_inside: bool,
}

impl Search {
    pub fn new(target: PathBuf, roots: Vec<PathBuf>) -> Self {
        Self {
            target,
            aliases: Vec::new(),
            roots,
            projects_root: None,
            home: None,
            include_inside: false,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub references: Vec<Reference>,
    #[serde(skip)]
    pub file_links: std::collections::HashMap<PathBuf, Vec<PathBuf>>,
    #[serde(serialize_with = "lossy::paths")]
    pub unreadable: Vec<PathBuf>,
    #[serde(serialize_with = "lossy::paths")]
    pub skipped_large: Vec<PathBuf>,
    pub files_scanned: usize,
}

#[derive(Default)]
struct Collected {
    history_links: HashSet<PathBuf>,
    file_links: std::collections::HashMap<PathBuf, Vec<PathBuf>>,
    files: Vec<PathBuf>,
    symlinks: Vec<PathBuf>,
    unreadable: Vec<PathBuf>,
    skipped_large: Vec<PathBuf>,
    visited: HashSet<PathBuf>,
}

pub fn aliases_of(target: &Path, written: &[PathBuf]) -> Vec<PathBuf> {
    let mut aliases = Vec::new();
    for prefix in written {
        let prefix = absolute(prefix);
        let Ok(canonical) = crate::platform::canonicalize(&prefix) else {
            continue;
        };
        if canonical != prefix
            && let Ok(rest) = target.strip_prefix(&canonical)
        {
            aliases.push(prefix.join(rest));
        }
    }
    aliases.sort();
    aliases.dedup();
    aliases
}

pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize(path)
    } else {
        std::env::current_dir()
            .map(|dir| normalize(&dir.join(path)))
            .unwrap_or_else(|_| path.to_owned())
    }
}

pub fn find(search: &Search) -> Report {
    let target = absolute(&search.target);
    let mut collected = Collected::default();
    for root in &search.roots {
        let root = absolute(root);
        let root = crate::platform::canonicalize(&root).unwrap_or(root);
        collect(&root, &mut collected, true);
    }
    collected.files.sort();
    collected.files.dedup();
    collected.skipped_large.sort();
    collected.skipped_large.dedup();

    let matcher = Matcher::new(&target, search);
    let is_inside = |path: &Path| matcher.inside(path);
    let (mut references, unreadable_files) = scan_files(
        &collected.files,
        |file| !search.include_inside && is_inside(file),
        |file, bytes| {
            let mut found = matcher.scan_file(file, bytes);
            if collected.history_links.contains(file) {
                for reference in &mut found {
                    reference.kind = Kind::History;
                }
            }
            found
        },
    );
    let failed = Mutex::new(unreadable_files);
    for link in &collected.symlinks {
        if !search.include_inside && is_inside(link) {
            continue;
        }
        match std::fs::read_link(link) {
            Ok(destination) => {
                let base = link.parent().unwrap_or(Path::new("/"));
                let resolved = normalize(&base.join(&destination));
                let points_inside = std::iter::once(&target)
                    .chain(&matcher.aliases)
                    .any(|prefix| pathforms::starts_with(&resolved, prefix, matcher.style.fold));
                if points_inside {
                    references.push(Reference {
                        file: link.clone(),
                        line: 0,
                        column: 0,
                        matched: destination.to_string_lossy().into_owned(),
                        resolves_to: matcher.canonical(&resolved),
                        form: Form::Symlink,
                        kind: if is_inside(link) {
                            Kind::Inside
                        } else {
                            Kind::Text
                        },
                        excerpt: format!("symlink -> {}", destination.to_string_lossy()),
                    });
                }
            }
            Err(_) => failed.lock().unwrap().push(link.clone()),
        }
    }
    sort(&mut references);
    let mut unreadable = collected.unreadable;
    unreadable.extend(failed.into_inner().unwrap());
    unreadable.sort();
    Report {
        references,
        file_links: collected.file_links,
        unreadable,
        skipped_large: collected.skipped_large,
        files_scanned: collected.files.len(),
    }
}

pub fn find_outgoing(project: &Path) -> Report {
    let project = absolute(project);
    let mut collected = Collected::default();
    collect(&project, &mut collected, true);
    collected.files.sort();
    let (references, unreadable) = scan_files(
        &collected.files,
        |_| false,
        |file, bytes| {
            let mut found = outgoing_in_file(&project, file, bytes);
            if collected.history_links.contains(file) {
                for reference in &mut found {
                    reference.kind = Kind::History;
                }
            }
            found
        },
    );
    let mut references = references;
    for link in &collected.symlinks {
        let Ok(destination) = std::fs::read_link(link) else {
            continue;
        };
        if destination.is_absolute() {
            continue;
        }
        let base = link.parent().unwrap_or(Path::new("/"));
        let resolved = crate::platform::canonicalize(base.join(&destination))
            .unwrap_or_else(|_| normalize(&base.join(&destination)));
        if resolved.starts_with(&project) {
            continue;
        }
        references.push(Reference {
            file: link.clone(),
            line: 0,
            column: 0,
            matched: destination.to_string_lossy().into_owned(),
            resolves_to: resolved,
            form: Form::Symlink,
            kind: Kind::Inside,
            excerpt: format!("symlink -> {}", destination.to_string_lossy()),
        });
    }
    sort(&mut references);
    let mut all_unreadable = collected.unreadable;
    all_unreadable.extend(unreadable);
    Report {
        references,
        file_links: collected.file_links,
        unreadable: all_unreadable,
        skipped_large: collected.skipped_large,
        files_scanned: collected.files.len(),
    }
}

fn sort(references: &mut [Reference]) {
    references.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
}

fn scan_files<S, F>(files: &[PathBuf], skip: S, scan: F) -> (Vec<Reference>, Vec<PathBuf>)
where
    S: Fn(&Path) -> bool + Sync,
    F: Fn(&Path, &[u8]) -> Vec<Reference> + Sync,
{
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
                    if skip(file) {
                        continue;
                    }
                    match std::fs::read(file) {
                        Ok(bytes) => {
                            let references = scan(file, &bytes);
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
    (found.into_inner().unwrap(), failed.into_inner().unwrap())
}

fn collect(path: &Path, collected: &mut Collected, is_root: bool) {
    let link = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(_) => {
            collected.unreadable.push(path.to_owned());
            return;
        }
    };
    if link.file_type().is_symlink() {
        if !is_root {
            collected.symlinks.push(path.to_owned());
        }
        if !path.exists() {
            return;
        }
    }
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => {
            collected.unreadable.push(path.to_owned());
            return;
        }
    };
    if metadata.is_file() {
        let file = if link.file_type().is_symlink() {
            let target = crate::platform::canonicalize(path).unwrap_or_else(|_| path.to_owned());
            if is_history(path) {
                collected.history_links.insert(target.clone());
            }
            collected
                .file_links
                .entry(target.clone())
                .or_default()
                .push(path.to_owned());
            target
        } else {
            path.to_owned()
        };
        if metadata.len() > MAX_FILE_SIZE {
            collected.skipped_large.push(file);
        } else {
            collected.files.push(file);
        }
        return;
    }
    if !metadata.is_dir() {
        return;
    }
    if link.file_type().is_symlink() && !is_root {
        return;
    }
    let canonical = crate::platform::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if !collected.visited.insert(canonical) {
        return;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => {
            collected.unreadable.push(path.to_owned());
            return;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            collected.unreadable.push(path.to_owned());
            continue;
        };
        let name = entry.file_name();
        if SKIPPED_DIRS.contains(&name.to_string_lossy().as_ref())
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        collect(&entry.path(), collected, false);
    }
}

struct Matcher {
    target: PathBuf,
    real_target: PathBuf,
    aliases: Vec<PathBuf>,
    absolutes: Vec<(String, PathBuf)>,
    home_rest: Vec<(String, PathBuf)>,
    name: String,
    projects_root: Option<PathBuf>,
    style: Style,
    spelled: Vec<(Spelled, PathBuf)>,
    home_names: Vec<(Vec<String>, PathBuf)>,
    folded_name: String,
}

impl Matcher {
    fn new(target: &Path, search: &Search) -> Self {
        Self::with_style(target, search, Style::of(target))
    }

    fn with_style(target: &Path, search: &Search, style: Style) -> Self {
        let aliases: Vec<PathBuf> = search.aliases.iter().map(|alias| absolute(alias)).collect();
        let written: Vec<PathBuf> = std::iter::once(target.to_owned())
            .chain(aliases.iter().cloned())
            .collect();
        let absolutes = written
            .iter()
            .map(|path| (path.to_string_lossy().into_owned(), path.clone()))
            .collect();
        let home_rest = match search.home.as_deref().map(absolute) {
            Some(home) => {
                let mut homes = vec![home.clone()];
                if let Ok(canonical) = crate::platform::canonicalize(&home)
                    && canonical != home
                {
                    homes.push(canonical);
                }
                written
                    .iter()
                    .flat_map(|path| {
                        homes.iter().filter_map(move |home| {
                            pathforms::strip_prefix(path, home, style.fold)
                                .map(|rest| (rest.to_string_lossy().into_owned(), path.clone()))
                        })
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let (spelled, home_names) = if style.flexible() {
            (
                written
                    .iter()
                    .filter_map(|path| Some((pathforms::spell(path)?, path.clone())))
                    .collect(),
                home_rest
                    .iter()
                    .filter_map(|(rest, path): &(String, PathBuf)| {
                        let names = pathforms::relative_names(Path::new(rest))?;
                        (!names.is_empty()).then(|| (names, path.clone()))
                    })
                    .collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let name = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            style,
            spelled,
            home_names,
            folded_name: pathforms::fold_lower(&name),
            target: target.to_owned(),
            real_target: crate::platform::canonicalize(target)
                .unwrap_or_else(|_| target.to_owned()),
            aliases,
            absolutes,
            home_rest,
            name,
            projects_root: search.projects_root.as_deref().map(absolute),
        }
    }

    fn canonical(&self, path: &Path) -> PathBuf {
        for alias in &self.aliases {
            if let Ok(rest) = path.strip_prefix(alias) {
                return join(&self.target, rest);
            }
        }
        path.to_owned()
    }

    fn inside(&self, path: &Path) -> bool {
        let fold = self.style.fold;
        pathforms::starts_with(path, &self.target, fold)
            || pathforms::starts_with(path, &self.real_target, fold)
    }

    /// `path`, found inside the project by a case-insensitive comparison, with the
    /// project part spelled as the project path is.
    fn respell(&self, path: PathBuf) -> PathBuf {
        if path.starts_with(&self.target) || !self.style.fold {
            return path;
        }
        let depth = self.target.components().count();
        if pathforms::starts_with(&path, &self.target, true) {
            join(
                &self.target,
                &path.components().skip(depth).collect::<PathBuf>(),
            )
        } else {
            path
        }
    }

    fn mentions(&self, text: &str) -> bool {
        let named = if self.style.fold {
            pathforms::fold_lower(text).contains(&self.folded_name)
        } else {
            text.contains(self.name.as_str())
        };
        named || text.contains("file://")
    }

    fn scan_file(&self, file: &Path, bytes: &[u8]) -> Vec<Reference> {
        if self.name.is_empty() {
            return Vec::new();
        }
        let utf16 = matches!(bytes, [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..]);
        let decoded = if utf16 {
            Encoding::decode(bytes).map(|(text, _)| text)
        } else {
            None
        };
        if utf16
            && decoded.is_none()
            && let Some(text) = decode_utf16(bytes)
        {
            if text.contains(self.name.as_str()) {
                return vec![Reference {
                    file: file.to_owned(),
                    line: 0,
                    column: 0,
                    matched: String::new(),
                    resolves_to: self.target.clone(),
                    form: Form::Absolute,
                    kind: Kind::Unsupported,
                    excerpt: "UTF-16 file mentions the project".into(),
                }];
            }
            return Vec::new();
        }
        let text = match decoded {
            Some(text) => Cow::Owned(text),
            None if bytes.iter().take(8192).any(|&byte| byte == 0) => return Vec::new(),
            None => String::from_utf8_lossy(bytes),
        };
        if !self.mentions(&text) {
            return Vec::new();
        }
        let kind = if is_history(file) {
            Kind::History
        } else if self.inside(file) {
            Kind::Inside
        } else {
            Kind::Text
        };
        let base = file.parent().unwrap_or(Path::new("/"));
        let mut found = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if !self.mentions(line) {
                continue;
            }
            let runs = Runs::new(line);
            let mut columns = Columns::new(line);
            for (start, end, resolved, form) in self.matches(line, &runs, base) {
                found.push(Reference {
                    file: file.to_owned(),
                    line: index + 1,
                    column: columns.at(start),
                    matched: line[start..end].to_owned(),
                    resolves_to: resolved,
                    form,
                    kind,
                    excerpt: excerpt(line),
                });
            }
        }
        found
    }

    fn exact_matches(&self, line: &str, runs: &Runs, found: &mut Vec<Match>) {
        let overlaps = |found: &[Match], start: usize, end: usize| {
            found.iter().any(|&(s, e, _, _)| start < e && s < end)
        };
        for (offset, _) in line.match_indices("file://") {
            let after = offset + "file://".len();
            let end = runs.end(line, after);
            let raw = &line[after..end];
            let Some(decoded) = percent_decode(raw) else {
                continue;
            };
            let decoded = PathBuf::from(decoded);
            let resolved = normalize(&decoded);
            let inside = self
                .absolutes
                .iter()
                .any(|(_, written)| resolved.starts_with(written));
            if inside && !overlaps(found, offset, end) {
                found.push((offset, end, self.canonical(&resolved), Form::FileUrl));
            }
        }
        for (literal, written) in &self.absolutes {
            for (start, _) in line.match_indices(literal.as_str()) {
                let run_start = runs.start(start).min(start);
                let prefix = &line[run_start..start];
                let allowed = prefix.is_empty()
                    || (prefix.chars().all(|character| character == '/')
                        && line[..run_start].ends_with(':'));
                let after = start + literal.len();
                if !allowed || continues_name(&line[after..]) {
                    continue;
                }
                let end = runs.end(line, after);
                let resolved = normalize(&PathBuf::from(format!(
                    "{}{}",
                    written.display(),
                    &line[after..end]
                )));
                if resolved.starts_with(written) && !overlaps(found, start, end) {
                    found.push((start, end, self.canonical(&resolved), Form::Absolute));
                }
            }
        }
        for prefix in HOME_PREFIXES {
            for (rest_literal, written) in &self.home_rest {
                let literal = format!("{prefix}/{rest_literal}");
                for (start, _) in line.match_indices(literal.as_str()) {
                    let after = start + literal.len();
                    if runs.start(start) != start || continues_name(&line[after..]) {
                        continue;
                    }
                    let end = runs.end(line, after);
                    let resolved = normalize(&PathBuf::from(format!(
                        "{}{}",
                        written.display(),
                        &line[after..end]
                    )));
                    if resolved.starts_with(written) && !overlaps(found, start, end) {
                        found.push((start, end, self.canonical(&resolved), Form::Home));
                    }
                }
            }
        }
    }

    fn flexible_matches(&self, line: &str, runs: &Runs, found: &mut Vec<Match>) {
        if self.spelled.len() < self.absolutes.len() {
            self.exact_matches(line, runs, found);
        }
        let style = self.style;
        let overlaps = |found: &[Match], start: usize, end: usize| {
            found.iter().any(|&(s, e, _, _)| start < e && s < end)
        };
        let resolve = |written: &Path, rest: &str| {
            let resolved = normalize(&PathBuf::from(format!("{}{rest}", written.display())));
            resolved.starts_with(written).then_some(resolved)
        };
        for (offset, _) in line.match_indices("file://") {
            let after = offset + "file://".len();
            let mut end = runs.end(line, after);
            if style.windows
                && line[end..].starts_with(':')
                && pathforms::drive_before_colon(&line[after..end])
            {
                end = runs.end(line, end + 1);
            }
            let Some((decoded, _)) = pathforms::decode_with_map(&line[after..end]) else {
                continue;
            };
            let start = pathforms::url_path_start(&decoded, style);
            for (spelled, written) in &self.spelled {
                let Some(shape) = pathforms::absolute_at(&decoded, start, spelled, style) else {
                    continue;
                };
                let rest = &decoded[shape.end()..];
                if continues_name(rest) {
                    continue;
                }
                if let Some(resolved) = resolve(written, rest)
                    && !overlaps(found, offset, end)
                {
                    found.push((offset, end, self.canonical(&resolved), Form::FileUrl));
                    break;
                }
            }
        }
        for (spelled, written) in &self.spelled {
            for start in pathforms::absolute_starts(line, spelled.drive) {
                let run_start = runs.start(start).min(start);
                let prefix = &line[run_start..start];
                let allowed = prefix.is_empty()
                    || (prefix.chars().all(|character| character == '/')
                        && line[..run_start].ends_with(':'));
                let slash_drive = matches!(line.as_bytes()[start..],
                    [b'/', letter, b':', ..] if letter.is_ascii_alphabetic());
                if !allowed || (slash_drive && !prefix.is_empty()) {
                    continue;
                }
                let Some(shape) = pathforms::absolute_at(line, start, spelled, style) else {
                    continue;
                };
                let after = shape.end();
                if continues_name(&line[after..]) {
                    continue;
                }
                let end = runs.end(line, after);
                if let Some(resolved) = resolve(written, &line[after..end])
                    && !overlaps(found, start, end)
                {
                    found.push((start, end, self.canonical(&resolved), Form::Absolute));
                }
            }
        }
        for token in pathforms::home_tokens(style) {
            for start in pathforms::token_starts(line, token, style) {
                if runs.start(start) != start {
                    continue;
                }
                for (names, written) in &self.home_names {
                    let Some(shape) = pathforms::home_at(line, start, token, names, style) else {
                        continue;
                    };
                    let after = shape.end();
                    if continues_name(&line[after..]) {
                        continue;
                    }
                    let end = runs.end(line, after);
                    if let Some(resolved) = resolve(written, &line[after..end])
                        && !overlaps(found, start, end)
                    {
                        found.push((start, end, self.canonical(&resolved), Form::Home));
                        break;
                    }
                }
            }
        }
    }

    fn matches(&self, line: &str, runs: &Runs, base: &Path) -> Vec<Match> {
        let mut found: Vec<Match> = Vec::new();
        let overlaps = |found: &[Match], start: usize, end: usize| {
            found.iter().any(|&(s, e, _, _)| start < e && s < end)
        };
        if self.style.flexible() {
            self.flexible_matches(line, runs, &mut found);
        } else {
            self.exact_matches(line, runs, &mut found);
        }
        let windows = self.style.windows;
        let occurrences: Vec<(usize, usize)> = if self.style.fold {
            pathforms::find_folded(line, &self.name)
        } else {
            line.match_indices(self.name.as_str())
                .map(|(start, name)| (start, start + name.len()))
                .collect()
        };
        for (name_start, after) in occurrences {
            if continues_name(&line[after..]) {
                continue;
            }
            let start = runs.start(name_start);
            let end = runs.end(line, after);
            if end - start > MAX_TOKEN || overlaps(&found, start, end) {
                continue;
            }
            let text = &line[start..end];
            let before = &line[..start];
            if text.starts_with('/')
                || (windows && text.starts_with('\\'))
                || text.starts_with('~')
                || text.starts_with('$')
                || text.starts_with('%')
                || before.ends_with(':')
                || before.ends_with("[[")
                || before.ends_with('#')
            {
                continue;
            }
            for (trim_start, candidate) in candidates(text) {
                if !candidate.contains('/') && !(windows && candidate.contains('\\')) {
                    continue;
                }
                let candidate_start = start + trim_start;
                let candidate_end = candidate_start + candidate.len();
                let resolved = normalize(&base.join(candidate));
                if self.inside(&resolved) && lexical_matches_filesystem(base, candidate, &resolved)
                {
                    found.push((
                        candidate_start,
                        candidate_end,
                        self.respell(resolved),
                        Form::Relative,
                    ));
                    break;
                }
                if is_dot_relative(candidate) {
                    continue;
                }
                if let Some(root) = &self.projects_root {
                    let resolved = normalize(&root.join(candidate));
                    if self.inside(&resolved) {
                        found.push((
                            candidate_start,
                            candidate_end,
                            self.respell(resolved),
                            Form::RootRelative,
                        ));
                        break;
                    }
                }
            }
        }
        found.sort_by_key(|&(start, ..)| start);
        found
    }
}

const MAX_TOKEN: usize = 4096;

type Match = (usize, usize, PathBuf, Form);

/// `./x` and `../x`, and on Windows `.\x` and `..\x`.
fn is_dot_relative(candidate: &str) -> bool {
    candidate.starts_with("./")
        || candidate.starts_with("../")
        || (cfg!(windows) && (candidate.starts_with(".\\") || candidate.starts_with("..\\")))
}

/// Whether `candidate`, after any `./`, starts by leaving its folder.
fn leaves_folder(candidate: &str) -> bool {
    let mut rest = candidate;
    loop {
        match rest.strip_prefix("./") {
            Some(after) => rest = after,
            None if cfg!(windows) && rest.starts_with(".\\") => rest = &rest[2..],
            None => break,
        }
    }
    rest.starts_with("../") || (cfg!(windows) && rest.starts_with("..\\"))
}

struct Runs {
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl Runs {
    fn new(line: &str) -> Self {
        let length = line.len();
        let mut starts = vec![0; length + 1];
        let mut ends = vec![0; length + 1];
        let mut run_start = 0;
        let mut previous_path = false;
        for (index, character) in line.char_indices() {
            let path = is_path_char(character);
            if path && !previous_path {
                run_start = index;
            }
            for slot in &mut starts[index..index + character.len_utf8()] {
                *slot = if path {
                    run_start
                } else {
                    index + character.len_utf8()
                };
            }
            previous_path = path;
        }
        starts[length] = if previous_path { run_start } else { length };
        let mut run_end = length;
        let indices: Vec<(usize, char)> = line.char_indices().collect();
        for &(index, character) in indices.iter().rev() {
            if !is_path_char(character) {
                run_end = index;
            }
            for slot in &mut ends[index..index + character.len_utf8()] {
                *slot = run_end;
            }
        }
        ends[length] = length;
        Self { starts, ends }
    }

    fn start(&self, byte: usize) -> usize {
        self.starts[byte]
    }

    fn end(&self, line: &str, byte: usize) -> usize {
        let end = self.ends[byte].max(byte);
        byte + line[byte..end].trim_end_matches(['.', '*']).len()
    }
}

fn candidates(text: &str) -> Vec<(usize, &str)> {
    let mut list = vec![(0, text)];
    let starred = text.trim_start_matches('*');
    let offset = text.len() - starred.len();
    let starred = starred.trim_end_matches('*');
    if starred.len() != text.len() {
        list.push((offset, starred));
    }
    let underscored = starred.trim_start_matches('_');
    let offset2 = offset + (starred.len() - underscored.len());
    let underscored = underscored.trim_end_matches('_');
    if underscored.len() != starred.len() {
        list.push((offset2, underscored));
    }
    list
}

fn outgoing_in_file(project: &Path, file: &Path, bytes: &[u8]) -> Vec<Reference> {
    if bytes.iter().take(8192).any(|&byte| byte == 0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(bytes);
    let parents: &[&str] = if cfg!(windows) {
        &["../", "..\\"]
    } else {
        &["../"]
    };
    if !parents.iter().any(|parent| text.contains(parent)) {
        return Vec::new();
    }
    let base = file.parent().unwrap_or(Path::new("/"));
    let kind = if is_history(file) {
        Kind::History
    } else {
        Kind::Inside
    };
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if !parents.iter().any(|parent| line.contains(parent)) {
            continue;
        }
        let runs = Runs::new(line);
        let mut columns = Columns::new(line);
        let mut last_end = 0;
        let mut offsets: Vec<usize> = parents
            .iter()
            .flat_map(|parent| line.match_indices(parent).map(|(offset, _)| offset))
            .collect();
        offsets.sort_unstable();
        for offset in offsets {
            let start = runs.start(offset);
            if start < last_end {
                continue;
            }
            let end = runs.end(line, offset + 3);
            last_end = end;
            if end - start > MAX_TOKEN {
                continue;
            }
            for (trim_start, candidate) in candidates(&line[start..end]) {
                if !leaves_folder(candidate) {
                    continue;
                }
                let resolved = normalize(&base.join(candidate));
                if resolved.starts_with(project) || !resolved.exists() {
                    break;
                }
                found.push(Reference {
                    file: file.to_owned(),
                    line: index + 1,
                    column: columns.at(start + trim_start),
                    matched: candidate.to_owned(),
                    resolves_to: resolved,
                    form: Form::Outgoing,
                    kind,
                    excerpt: excerpt(line),
                });
                break;
            }
        }
    }
    found
}

fn is_path_char(character: char) -> bool {
    character.is_alphanumeric()
        || matches!(
            character,
            '/' | '-' | '_' | '.' | '~' | '+' | '@' | '%' | '$' | '{' | '}' | '*'
        )
        || (cfg!(windows) && character == '\\')
        || is_combining(character)
}

struct Columns<'a> {
    line: &'a str,
    byte: usize,
    column: usize,
}

impl<'a> Columns<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            line,
            byte: 0,
            column: 1,
        }
    }

    fn at(&mut self, byte: usize) -> usize {
        if byte < self.byte {
            self.byte = 0;
            self.column = 1;
        }
        self.column += self.line[self.byte..byte].chars().count();
        self.byte = byte;
        self.column
    }
}

fn is_combining(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

fn continues_name(rest: &str) -> bool {
    let mut characters = rest.chars();
    match characters.next() {
        Some(character)
            if character.is_alphanumeric()
                || matches!(character, '-' | '_' | '+' | '~' | '@')
                || is_combining(character) =>
        {
            true
        }
        Some('.') => characters
            .next()
            .is_some_and(|next| next.is_alphanumeric() || next == '_' || next == '-'),
        _ => false,
    }
}

fn lexical_matches_filesystem(base: &Path, candidate: &str, lexical: &Path) -> bool {
    if !candidate.contains("..") {
        return true;
    }
    match (
        crate::platform::canonicalize(base.join(candidate)),
        crate::platform::canonicalize(lexical),
    ) {
        (Ok(real), Ok(expected)) => real == expected,
        _ => true,
    }
}

fn decode_utf16(bytes: &[u8]) -> Option<String> {
    let little = match bytes {
        [0xFF, 0xFE, ..] => true,
        [0xFE, 0xFF, ..] => false,
        _ => return None,
    };
    let units: Vec<u16> = bytes[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// How a text file is stored. UTF-16 with a byte order mark is common on Windows, as
/// in PowerShell profiles written by Windows PowerShell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    /// The text of `bytes`, if they are UTF-8, or UTF-16 with a byte order mark that
    /// encodes back to exactly the same bytes.
    pub fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
        let encoding = match bytes {
            [0xFF, 0xFE, ..] => Encoding::Utf16Le,
            [0xFE, 0xFF, ..] => Encoding::Utf16Be,
            _ => {
                return std::str::from_utf8(bytes)
                    .ok()
                    .map(|text| (text.to_owned(), Encoding::Utf8));
            }
        };
        let (units, rest) = bytes[2..].as_chunks::<2>();
        if !rest.is_empty() {
            return None;
        }
        let units: Vec<u16> = units
            .iter()
            .map(|&pair| match encoding {
                Encoding::Utf16Be => u16::from_be_bytes(pair),
                _ => u16::from_le_bytes(pair),
            })
            .collect();
        String::from_utf16(&units).ok().map(|text| (text, encoding))
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Encoding::Utf8 => text.as_bytes().to_vec(),
            Encoding::Utf16Le => [0xFF, 0xFE]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
            Encoding::Utf16Be => [0xFE, 0xFF]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
                .collect(),
        }
    }
}

pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

pub fn percent_encode_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

pub fn percent_encode_unsafe(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for character in path.chars() {
        match character {
            ' ' | '%' | '#' | '?' | '"' | '<' | '>' | '`' | '(' | ')' | '[' | ']' => {
                let mut buffer = [0; 4];
                for byte in character.encode_utf8(&mut buffer).bytes() {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
            other => encoded.push(other),
        }
    }
    encoded
}

pub fn is_history(file: &Path) -> bool {
    let by_extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| HISTORY_EXTENSIONS.contains(&extension));
    let by_name = file
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| HISTORY_NAMES.contains(&name));
    by_extension || by_name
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

fn join(base: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        base.to_owned()
    } else {
        base.join(rest)
    }
}

pub fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if !result.pop() {
                    result.push("..");
                }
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

    const TARGET: &str = "/home/user/Projects/personal/tool";

    fn matcher() -> Matcher {
        let mut search = Search::new(TARGET.into(), vec![]);
        search.projects_root = Some("/home/user/Projects".into());
        search.home = Some("/home/user".into());
        Matcher::new(Path::new(TARGET), &search)
    }

    fn scan(file: &str, text: &str) -> Vec<(String, Form)> {
        matcher()
            .scan_file(Path::new(file), text.as_bytes())
            .into_iter()
            .map(|reference| (reference.matched, reference.form))
            .collect()
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Unix spellings: /home/user is not an absolute path on Windows; windows_forms_are_found covers Windows"
    )]
    fn finds_each_form_once() {
        let found = scan(
            "/home/user/Projects/personal/other/notes.md",
            "see /home/user/Projects/personal/tool/src and ~/Projects/personal/tool.\n\
             [link](../tool/README.md) or personal/tool, not personal/tool-old\n\
             $HOME/Projects/personal/tool ${HOME}/Projects/personal/tool %h/Projects/personal/tool\n\
             file:///home/user/Projects/personal/tool/x **personal/tool**",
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
                ("$HOME/Projects/personal/tool".into(), Form::Home),
                ("${HOME}/Projects/personal/tool".into(), Form::Home),
                ("%h/Projects/personal/tool".into(), Form::Home),
                (
                    "file:///home/user/Projects/personal/tool/x".into(),
                    Form::FileUrl
                ),
                ("personal/tool".into(), Form::RootRelative),
            ]
        );
    }

    #[test]
    fn sibling_relative_without_dot() {
        let found = scan(
            "/home/user/Projects/personal/README.md",
            "[x](tool/README.md) and tool/src",
        );
        assert_eq!(
            found,
            [
                ("tool/README.md".into(), Form::Relative),
                ("tool/src".into(), Form::Relative),
            ]
        );
    }

    #[test]
    fn ignores_look_alikes() {
        let lines = [
            "/home/user/Projects/personal/tool-2 /home/user/Projects/personal/tool.old",
            "/mnt/backup/home/user/Projects/personal/tool/src",
            "https://example.com/home/user/Projects/personal/tool",
            "git@github.com:personal/tool github:personal/tool [[personal/tool]] #personal/tool",
            "/home/user/Projects/personal/tool/../tool-2",
            "../tool and tool alone and /home/user/Projects/personal/tool\u{301}",
        ];
        for line in lines {
            assert!(
                scan("/home/user/Projects/a/notes.md", line).is_empty(),
                "{line}"
            );
        }
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Unix spellings: /home/user is not an absolute path on Windows; windows_forms_are_found covers Windows"
    )]
    fn trailing_punctuation_is_not_part_of_the_path() {
        let found = scan(
            "/x/notes.md",
            "~/Projects/personal/tool… and /home/user/Projects/personal/tool🦀",
        );
        assert_eq!(
            found,
            [
                ("~/Projects/personal/tool".into(), Form::Home),
                ("/home/user/Projects/personal/tool".into(), Form::Absolute),
            ]
        );
    }

    #[test]
    fn marks_history_files() {
        for file in ["/h/.agent/sessions/x.jsonl", "/h/.zsh_history"] {
            let references = matcher().scan_file(Path::new(file), TARGET.as_bytes());
            assert_eq!(references.len(), 1);
            assert_eq!(references[0].kind, Kind::History);
        }
    }

    #[test]
    fn skips_binary_files() {
        let mut bytes = TARGET.as_bytes().to_vec();
        bytes.push(0);
        assert!(matcher().scan_file(Path::new("/x/bin"), &bytes).is_empty());
    }

    #[test]
    fn long_lines_are_linear() {
        let line = "a/tool+".repeat(500_000);
        let started = std::time::Instant::now();
        matcher().scan_file(Path::new("/x/big.txt"), line.as_bytes());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    fn scan_with(style: Style, target: &str, home: &str, file: &str, text: &str) -> Vec<Reference> {
        let mut search = Search::new(target.into(), vec![]);
        search.projects_root = Path::new(target)
            .parent()
            .and_then(Path::parent)
            .map(Path::to_owned);
        search.home = Some(home.into());
        Matcher::with_style(Path::new(target), &search, style)
            .scan_file(Path::new(file), text.as_bytes())
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Unix spellings: /home/user is not an absolute path on Windows; windows_forms_are_found covers Windows"
    )]
    fn a_case_insensitive_volume_matches_every_case() {
        let fold = Style {
            windows: false,
            fold: true,
        };
        let text = "/HOME/user/projects/Personal/TOOL/src ~/projects/personal/Tool\n\
                    file:///home/USER/Projects/personal/tool/x [a](../TOOL/a.md)\n\
                    /home/user/Projects/personal/tool-old /home/user/Projects/personal/toolx";
        let found = scan_with(
            fold,
            TARGET,
            "/home/user",
            "/home/user/Projects/personal/other/notes.md",
            text,
        );
        let summary: Vec<(&str, Form)> = found
            .iter()
            .map(|reference| (reference.matched.as_str(), reference.form))
            .collect();
        assert_eq!(
            summary,
            [
                ("/HOME/user/projects/Personal/TOOL/src", Form::Absolute),
                ("~/projects/personal/Tool", Form::Home),
                ("file:///home/USER/Projects/personal/tool/x", Form::FileUrl),
                ("../TOOL/a.md", Form::Relative),
            ]
        );
        assert_eq!(found[3].resolves_to, Path::new(TARGET).join("a.md"));
        assert_eq!(found[0].resolves_to, Path::new(TARGET).join("src"));
        let exact = scan_with(
            Style {
                windows: false,
                fold: false,
            },
            TARGET,
            "/home/user",
            "/home/user/Projects/personal/other/notes.md",
            text,
        );
        assert!(exact.is_empty(), "{exact:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_forms_are_found() {
        let style = Style {
            windows: true,
            fold: true,
        };
        let target = r"C:\Users\Ann\Projects\personal\tool";
        let lines = [
            (
                r"cd C:\Users\Ann\Projects\personal\tool\src",
                r"C:\Users\Ann\Projects\personal\tool\src",
                Form::Absolute,
            ),
            (
                "x = 'c:/users/ann/projects/personal/tool'",
                "c:/users/ann/projects/personal/tool",
                Form::Absolute,
            ),
            (
                r#"{"p": "C:\\Users\\Ann\\Projects\\personal\\tool\\"}"#,
                r"C:\\Users\\Ann\\Projects\\personal\\tool\\",
                Form::Absolute,
            ),
            (
                "cd /c/Users/Ann/Projects/personal/tool",
                "/c/Users/Ann/Projects/personal/tool",
                Form::Absolute,
            ),
            (
                r#""p": "/c:/Users/Ann/Projects/personal/tool/a.md""#,
                "/c:/Users/Ann/Projects/personal/tool/a.md",
                Form::Absolute,
            ),
            (
                "cd /mnt/c/Users/Ann/Projects/personal/tool/a",
                "/mnt/c/Users/Ann/Projects/personal/tool/a",
                Form::Absolute,
            ),
            (
                "[x](file:///C:/Users/Ann/Projects/personal/tool/a.md)",
                "file:///C:/Users/Ann/Projects/personal/tool/a.md",
                Form::FileUrl,
            ),
            (
                "<file:///c%3A/Users/Ann/Projects/personal/tool>",
                "file:///c%3A/Users/Ann/Projects/personal/tool",
                Form::FileUrl,
            ),
            (
                r"cd ~\Projects\personal\tool",
                r"~\Projects\personal\tool",
                Form::Home,
            ),
            (
                r"cd %USERPROFILE%\Projects\personal\tool",
                r"%USERPROFILE%\Projects\personal\tool",
                Form::Home,
            ),
            (
                r"cd $env:USERPROFILE\Projects\personal\tool",
                r"$env:USERPROFILE\Projects\personal\tool",
                Form::Home,
            ),
            (r"see ..\tool\a.md", r"..\tool\a.md", Form::Relative),
        ];
        for (line, matched, form) in lines {
            let found = scan_with(
                style,
                target,
                r"C:\Users\Ann",
                r"C:\Users\Ann\Projects\personal\other\a.md",
                line,
            );
            let summary: Vec<(&str, Form)> = found
                .iter()
                .map(|reference| (reference.matched.as_str(), reference.form))
                .collect();
            assert_eq!(summary, [(matched, form)], "{line}");
        }
        for line in [
            r"D:\Users\Ann\Projects\personal\tool",
            r"C:\Users\Ann\Projects\personal\tool-old",
            r"\\server\C:\Users\Ann\Projects\personal\tool",
            "/d/Users/Ann/Projects/personal/tool",
            "/home/x/c/Users/Ann/Projects/personal/tool",
        ] {
            let found = scan_with(style, target, r"C:\Users\Ann", r"C:\x\a.md", line);
            assert!(found.is_empty(), "{line}: {found:?}");
        }
        let line = "~\\Projects\\personal\\tool\u{2026} and C:\\Users\\Ann\\Projects\\personal\\tool\u{1F980}, \
                    C:/USERS/ann/Projects/personal/TOOL/x and [r](../Tool/b.md) personal/tool";
        let found = scan_with(
            style,
            target,
            r"C:\Users\Ann",
            r"C:\Users\Ann\Projects\personal\other\a.md",
            line,
        );
        let summary: Vec<(&str, Form)> = found
            .iter()
            .map(|reference| (reference.matched.as_str(), reference.form))
            .collect();
        assert_eq!(
            summary,
            [
                (r"~\Projects\personal\tool", Form::Home),
                (r"C:\Users\Ann\Projects\personal\tool", Form::Absolute),
                ("C:/USERS/ann/Projects/personal/TOOL/x", Form::Absolute),
                ("../Tool/b.md", Form::Relative),
                ("personal/tool", Form::RootRelative),
            ]
        );
        assert_eq!(found[3].resolves_to, Path::new(target).join("b.md"));
    }

    #[test]
    fn utf16_text_with_a_byte_order_mark_is_searched() {
        let text = format!("cd {TARGET}\r\n");
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let bytes = encoding.encode(&text);
            assert_eq!(Encoding::decode(&bytes), Some((text.clone(), encoding)));
            let found = matcher().scan_file(Path::new("/x/profile.ps1"), &bytes);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].kind, Kind::Text);
            assert_eq!(found[0].matched, TARGET);
        }
        let mut odd = Encoding::Utf16Le.encode(&text);
        odd.push(b'x');
        assert_eq!(Encoding::decode(&odd), None);
        let found = matcher().scan_file(Path::new("/x/profile.ps1"), &odd);
        assert_eq!(found[0].kind, Kind::Unsupported);
    }

    #[test]
    fn normalize_keeps_leading_parent_dirs() {
        assert_eq!(normalize(Path::new("../a/./b/..")), Path::new("../a"));
    }
}
