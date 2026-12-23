use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;

use super::live::ProcTable;
use super::{
    AgentHomes, Attribution, Session, antigravity, claude, cmp_session, codex, normalize, read,
    time,
};
use crate::agents::Agent;

const MAX_CACHED_ROLLOUTS: usize = 16_384;
const MAX_CACHED_TRANSCRIPTS: usize = 16_384;
const MAX_CACHED_AGY_PROMPTS: usize = 4_096;
const GITDIR_CAP: u64 = 4096;
const SQLITE_HEADER_BYTES: u64 = 100;
const WAL_HEADER_BYTES: u64 = 32;
const SHM_HEADER_BYTES: u64 = 48;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub last: Option<super::Session>,
    pub live: usize,
    pub uncertain: bool,
}

#[derive(Debug, Default)]
pub struct Cache {
    codex_index: Option<CachedCodexIndex>,
    codex_rollouts: HashMap<PathBuf, CachedRollout>,
    claude_json: Option<CachedClaudeJson>,
    claude_transcripts: HashMap<PathBuf, CachedTranscript>,
    antigravity_db: Option<CachedAntigravityDb>,
    antigravity_prompts: HashMap<PathBuf, CachedPrompt>,
    #[cfg(test)]
    stats: CacheStats,
}

impl Cache {
    fn clear(&mut self) {
        self.codex_index = None;
        self.codex_rollouts.clear();
        self.claude_json = None;
        self.claude_transcripts.clear();
        self.antigravity_db = None;
        self.antigravity_prompts.clear();
    }
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CacheStats {
    codex_index_reads: usize,
    codex_rollout_parses: usize,
    claude_json_reads: usize,
    claude_transcript_parses: usize,
    antigravity_db_reads: usize,
    antigravity_prompt_reads: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ctime: (i64, i64),
    identity: Option<crate::FileIdentity>,
}

#[derive(Debug)]
struct CachedCodexIndex {
    path: PathBuf,
    stamp: FileStamp,
    entries: HashMap<String, codex::IndexEntry>,
}

#[derive(Debug, Clone)]
enum CachedRolloutState {
    Parsed(codex::Rollout),
    Foreign(PathBuf),
    Invalid,
}

#[derive(Debug, Clone)]
struct CachedRollout {
    stamp: FileStamp,
    state: CachedRolloutState,
}

#[derive(Debug)]
struct CachedClaudeJson {
    path: PathBuf,
    stamp: FileStamp,
    projects: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone)]
struct CachedTranscript {
    stamp: FileStamp,
    transcript: claude::Transcript,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbStamp {
    db: FileStamp,
    db_header: Vec<u8>,
    wal: Option<(FileStamp, Vec<u8>)>,
    shm: Option<(FileStamp, Vec<u8>)>,
}

#[derive(Debug)]
struct CachedAntigravityDb {
    path: PathBuf,
    stamp: DbStamp,
    summaries: Vec<antigravity::Summary>,
}

#[derive(Debug, Clone)]
struct CachedPrompt {
    stamp: FileStamp,
    prompt: String,
}

/// Computes activity summaries for every project in `projects` in one batched pass,
/// reusing unchanged session metadata stored in `cache` in memory. Activity rolls up
/// to the closest catalogued ancestor or, for an external worktree outside the
/// catalogue, to the checkout verified by Git's reciprocal links.
pub fn summaries(
    cache: &mut Cache,
    homes: &AgentHomes,
    projects: &[PathBuf],
) -> HashMap<PathBuf, Summary> {
    if projects.is_empty() {
        cache.clear();
        return HashMap::new();
    }

    let mut matcher = ProjectMatcher::new(projects);
    let mut states: Vec<ProjectState> = (0..matcher.entries.len())
        .map(|_| ProjectState::default())
        .collect();

    let procs = ProcTable::read(&homes.proc_root);
    let mut global_uncertain = procs.incomplete_process_list();
    let claude_registry = claude::live_registry(homes, &procs);

    collect_claude(
        cache,
        homes,
        &procs,
        &claude_registry,
        &mut matcher,
        &mut states,
    );
    collect_codex(cache, homes, &procs, &mut matcher, &mut states);
    if !collect_antigravity(cache, homes, &procs, &mut matcher, &mut states) {
        global_uncertain = true;
    }
    hydrate_antigravity_prompts(cache, homes, &mut states);
    collect_live_processes(&procs, &claude_registry, &mut matcher, &mut states);

    let mut out = HashMap::with_capacity(matcher.entries.len());
    for (entry, state) in matcher.entries.into_iter().zip(states) {
        out.insert(
            entry.original,
            Summary {
                last: state.last,
                live: state.live_pids.len(),
                uncertain: global_uncertain || state.uncertain,
            },
        );
    }
    out
}

type RecentFiles<T> = BTreeMap<(Option<SystemTime>, PathBuf), T>;

fn keep_recent<T>(
    files: &mut RecentFiles<T>,
    cap: usize,
    path: PathBuf,
    stamp: FileStamp,
    value: T,
) {
    files.insert((stamp.modified, path), value);
    if files.len() > cap {
        files.pop_first();
    }
}

fn by_path<T>(files: RecentFiles<T>) -> HashMap<PathBuf, T> {
    files
        .into_iter()
        .map(|((_, path), value)| (path, value))
        .collect()
}

#[derive(Default)]
struct ProjectState {
    last: Option<Session>,
    live_pids: HashSet<u32>,
    uncertain: bool,
}

impl ProjectState {
    fn consider_last(&mut self, session: Session) {
        if !session.interactive || session.attribution == Attribution::Shared {
            return;
        }
        let replace = match &self.last {
            None => true,
            Some(current) => cmp_session(&session, current).is_lt(),
        };
        if replace {
            self.last = Some(session);
        }
    }
}

struct ProjectEntry {
    original: PathBuf,
    normalized: Option<PathBuf>,
    is_dir: bool,
}

struct ProjectMatcher {
    entries: Vec<ProjectEntry>,
    by_norm: HashMap<PathBuf, Vec<usize>>,
    worktrees: HashMap<PathBuf, Vec<usize>>,
    external_worktrees: Vec<(PathBuf, Vec<usize>)>,
    norm_cache: HashMap<PathBuf, Option<PathBuf>>,
}

impl ProjectMatcher {
    fn new(projects: &[PathBuf]) -> Self {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        let mut by_norm: HashMap<PathBuf, Vec<usize>> = HashMap::new();
        for project in projects {
            if !seen.insert(project) {
                continue;
            }
            let normalized = normalize(project);
            let index = entries.len();
            if let Some(norm) = &normalized {
                by_norm.entry(norm.clone()).or_default().push(index);
            }
            entries.push(ProjectEntry {
                original: project.clone(),
                normalized,
                is_dir: project.is_dir(),
            });
        }

        let mut candidates: HashMap<PathBuf, Option<Vec<usize>>> = HashMap::new();
        for (norm_repo, indices) in &by_norm {
            for norm_wt in linked_worktrees_of(norm_repo) {
                if !is_uncatalogued_worktree(&norm_wt, &by_norm) {
                    continue;
                }
                match candidates.get_mut(&norm_wt) {
                    None => {
                        candidates.insert(norm_wt, Some(indices.clone()));
                    }
                    Some(existing) if existing.as_deref() == Some(indices.as_slice()) => {}
                    Some(existing) => {
                        *existing = None;
                    }
                }
            }
        }

        let mut worktrees = HashMap::new();
        let mut external_worktrees = Vec::new();
        for (norm_wt, owner) in candidates {
            if let Some(indices) = owner {
                worktrees.insert(norm_wt.clone(), indices.clone());
                external_worktrees.push((norm_wt, indices));
            }
        }
        external_worktrees.sort_by(|a, b| a.0.cmp(&b.0));

        Self {
            entries,
            by_norm,
            worktrees,
            external_worktrees,
            norm_cache: HashMap::new(),
        }
    }

    fn normalize_cached(&mut self, path: &Path) -> Option<PathBuf> {
        if let Some(cached) = self.norm_cache.get(path) {
            return cached.clone();
        }
        let resolved = normalize(path);
        if self.norm_cache.len() < 65_536 {
            self.norm_cache.insert(path.to_owned(), resolved.clone());
        }
        resolved
    }

    fn match_path(&mut self, cwd: &Path) -> Option<(Vec<usize>, Attribution)> {
        let norm = self.normalize_cached(cwd)?;
        self.match_normalized(&norm)
    }

    fn match_normalized(&self, norm: &Path) -> Option<(Vec<usize>, Attribution)> {
        for ancestor in norm.ancestors() {
            if let Some(indices) = self.by_norm.get(ancestor) {
                let attribution = if ancestor == norm {
                    Attribution::Exact
                } else {
                    Attribution::Subdir
                };
                return Some((indices.clone(), attribution));
            }
            if let Some(indices) = self.worktrees.get(ancestor) {
                return Some((indices.clone(), Attribution::Subdir));
            }
        }
        None
    }

    fn matches(&mut self, cwd: &Path) -> bool {
        self.match_path(cwd).is_some()
    }
}

fn is_uncatalogued_worktree(norm_wt: &Path, by_norm: &HashMap<PathBuf, Vec<usize>>) -> bool {
    if norm_wt.parent().is_none() {
        return false;
    }
    if by_norm.keys().any(|project| project.starts_with(norm_wt)) {
        return false;
    }
    if norm_wt
        .ancestors()
        .any(|ancestor| by_norm.contains_key(ancestor))
    {
        return false;
    }
    true
}

/// Resolves the checkout to query again before resuming an attributed session.
pub fn resume_root(project: &Path, cwd: &Path) -> Option<PathBuf> {
    let repo = crate::platform::canonicalize(project).ok()?;
    let cwd = normalize(cwd)?;
    if cwd.starts_with(&repo) {
        return Some(project.to_owned());
    }
    linked_worktrees_of(&repo)
        .into_iter()
        .filter(|root| cwd.starts_with(root) && root.parent().is_some() && !repo.starts_with(root))
        .max_by_key(|root| root.components().count())
}

fn linked_worktrees_of(repo: &Path) -> Vec<PathBuf> {
    let git = repo.join(".git");
    let worktrees_dir = git.join("worktrees");
    let Ok(entries) = std::fs::read_dir(&worktrees_dir) else {
        return Vec::new();
    };
    if ![&git, &worktrees_dir]
        .iter()
        .all(|dir| dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
    {
        return Vec::new();
    }
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Some(worktree) = parse_worktree_entry(&entry.path()) {
            found.push(worktree);
        }
    }
    found
}

fn parse_worktree_entry(meta_dir: &Path) -> Option<PathBuf> {
    let gitdir_file = meta_dir.join("gitdir");
    let text = git_path_text(&gitdir_file)?;
    let dot_git = meta_dir.join(text.trim_end());
    if dot_git.file_name() != Some(OsStr::new(".git")) {
        return None;
    }
    let backlink = git_path_text(&dot_git)?;
    let worktree = crate::platform::canonicalize(dot_git.parent()?).ok()?;
    let target = backlink.trim_end().strip_prefix("gitdir: ")?;
    let target = worktree.join(target);
    if crate::platform::is_pseudo_path(&target)
        || !crate::platform::resolves_to_files(&target)
        || crate::platform::canonicalize(&target).ok()? != meta_dir
    {
        return None;
    }
    Some(worktree)
}

fn git_path_text(path: &Path) -> Option<String> {
    if read::is_secret(path) || crate::platform::is_pseudo_path(path) {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > GITDIR_CAP {
        return None;
    }
    String::from_utf8(read::capped(path, GITDIR_CAP).ok()?).ok()
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    let (ctime, identity) = {
        use std::os::unix::fs::MetadataExt;
        (
            (metadata.ctime(), metadata.ctime_nsec()),
            Some(crate::platform::identity_of(&metadata)),
        )
    };
    #[cfg(not(unix))]
    let identity = crate::platform::identity_following(path);
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        #[cfg(unix)]
        ctime,
        identity,
    })
}

fn read_prefix(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = read::open(path).ok()?;
    read::capped_from(file, limit).ok()
}

fn optional_sidecar_stamp(path: &Path, limit: u64) -> Option<Option<(FileStamp, Vec<u8>)>> {
    if path.symlink_metadata().is_err() {
        return Some(None);
    }
    let stamp = file_stamp(path)?;
    let header = read_prefix(path, limit)?;
    Some(Some((stamp, header)))
}

fn antigravity_db_stamp(db: &Path) -> Option<DbStamp> {
    let db_meta = file_stamp(db)?;
    let db_header = read_prefix(db, SQLITE_HEADER_BYTES)?;
    let wal = optional_sidecar_stamp(&antigravity::wal_path(db), WAL_HEADER_BYTES)?;
    let shm = optional_sidecar_stamp(&antigravity::shm_path(db), SHM_HEADER_BYTES)?;
    Some(DbStamp {
        db: db_meta,
        db_header,
        wal,
        shm,
    })
}

struct ClaudeTarget {
    project_indices: Vec<usize>,
    path: PathBuf,
    normalized: Option<PathBuf>,
    exact: String,
    prefix: String,
    fold: bool,
    ambiguous: bool,
    slug_only: Vec<Session>,
}

impl ClaudeTarget {
    fn new(path: PathBuf, normalized: Option<PathBuf>, project_indices: Vec<usize>) -> Self {
        let exact = claude::slug(&path);
        let prefix = format!("{}-", &exact[..exact.len().min(claude::SLUG_LIMIT)]);
        let fold = claude::spelled_variously(&path) && crate::pathforms::case_insensitive(&path);
        Self {
            project_indices,
            path,
            normalized,
            exact,
            prefix,
            fold,
            ambiguous: false,
            slug_only: Vec::new(),
        }
    }
}

fn refresh_claude_json(cache: &mut Cache, homes: &AgentHomes) {
    let path = &homes.claude_json;
    let Some(stamp) = file_stamp(path) else {
        cache.claude_json = None;
        return;
    };
    let hit = cache
        .claude_json
        .as_ref()
        .is_some_and(|cached| cached.path == *path && cached.stamp == stamp);
    if hit {
        return;
    }
    #[cfg(test)]
    {
        cache.stats.claude_json_reads += 1;
    }
    let projects: Vec<_> = claude::known_projects(homes)
        .into_iter()
        .map(|project| {
            let slug = claude::slug(&project);
            (project, slug)
        })
        .collect();
    cache.claude_json = (!projects.is_empty()).then_some(CachedClaudeJson {
        path: path.clone(),
        stamp,
        projects,
    });
}

fn collect_claude(
    cache: &mut Cache,
    homes: &AgentHomes,
    procs: &ProcTable,
    registry: &[claude::RegistryEntry],
    matcher: &mut ProjectMatcher,
    states: &mut [ProjectState],
) {
    let folders = claude::project_folders(homes);
    if folders.is_empty() {
        cache.claude_transcripts.clear();
        cache.claude_json = None;
        return;
    }

    let mut targets = Vec::new();
    for (idx, entry) in matcher.entries.iter().enumerate() {
        let primary =
            ClaudeTarget::new(entry.original.clone(), entry.normalized.clone(), vec![idx]);
        let alt = entry.normalized.as_ref().and_then(|norm| {
            let norm_slug = claude::slug(norm);
            (!claude::same_slug(&norm_slug, &primary.exact, primary.fold))
                .then(|| ClaudeTarget::new(norm.clone(), Some(norm.clone()), vec![idx]))
        });
        targets.push(primary);
        if let Some(alt) = alt {
            targets.push(alt);
        }
    }
    for (norm_wt, indices) in &matcher.external_worktrees {
        targets.push(ClaudeTarget::new(
            norm_wt.clone(),
            Some(norm_wt.clone()),
            indices.clone(),
        ));
    }

    let mut relevant = Vec::new();
    for (name, folder) in folders {
        let mut matched_targets = Vec::new();
        for (t_idx, target) in targets.iter().enumerate() {
            let is_exact = claude::same_slug(&name, &target.exact, target.fold);
            let is_below = name
                .get(..target.prefix.len())
                .is_some_and(|head| claude::same_slug(head, &target.prefix, target.fold));
            if is_exact || is_below {
                matched_targets.push((t_idx, is_exact));
            }
        }
        if !matched_targets.is_empty() {
            relevant.push((name, folder, matched_targets));
        }
    }

    if relevant.is_empty() {
        cache.claude_transcripts.clear();
        cache.claude_json = None;
        return;
    }

    refresh_claude_json(cache, homes);
    let mut old_transcripts = std::mem::take(&mut cache.claude_transcripts);
    let mut next_transcripts = RecentFiles::new();
    #[cfg(test)]
    let mut transcript_parses = 0usize;

    let known_projects: &[(PathBuf, String)] = cache
        .claude_json
        .as_ref()
        .map_or(&[], |cached| cached.projects.as_slice());

    let entry_slugs: Vec<String> = matcher
        .entries
        .iter()
        .map(|entry| claude::slug(&entry.original))
        .collect();
    for target in &mut targets {
        target.ambiguous = has_known_collision(target, known_projects, &entry_slugs, matcher);
    }

    let mut other_heads_cache: HashMap<usize, Vec<String>> = HashMap::new();

    for (name, folder, matching_targets) in relevant {
        for file in claude::session_files(&folder) {
            let Some(stamp) = file_stamp(&file) else {
                continue;
            };
            let transcript =
                if let Some(cached) = old_transcripts.remove(&file).filter(|c| c.stamp == stamp) {
                    cached.transcript
                } else {
                    #[cfg(test)]
                    {
                        transcript_parses += 1;
                    }
                    let Ok(transcript) = claude::read_transcript(&file) else {
                        continue;
                    };
                    transcript
                };
            keep_recent(
                &mut next_transcripts,
                MAX_CACHED_TRANSCRIPTS,
                file.clone(),
                stamp,
                CachedTranscript {
                    stamp,
                    transcript: transcript.clone(),
                },
            );

            if let Some(cwd) = transcript.cwd() {
                if let Some((matched_projects, attribution)) =
                    claude_owner(cwd, &matching_targets, &targets, matcher)
                {
                    let cwd_slug = claude::slug(cwd);
                    for &(t_idx, is_exact) in &matching_targets {
                        if !is_exact {
                            continue;
                        }
                        let target = &mut targets[t_idx];
                        if !target
                            .project_indices
                            .iter()
                            .any(|idx| matched_projects.contains(idx))
                            && claude::same_slug(&cwd_slug, &name, target.fold)
                            && cwd.is_dir()
                        {
                            target.ambiguous = true;
                        }
                    }
                    for project_idx in matched_projects {
                        let session = claude::build_session(file.clone(), &transcript, attribution);
                        apply_claude_session(
                            session,
                            project_idx,
                            registry,
                            procs,
                            matcher,
                            states,
                        );
                    }
                    continue;
                }

                let cwd_slug = claude::slug(cwd);
                let mut emitted_projects: HashSet<usize> = HashSet::new();
                for &(t_idx, is_exact) in &matching_targets {
                    if !is_exact && has_more_specific_target(t_idx, &matching_targets, &targets) {
                        continue;
                    }
                    let fold = targets[t_idx].fold;
                    if claude::same_slug(&cwd_slug, &name, fold) && cwd.is_dir() {
                        if is_exact {
                            targets[t_idx].ambiguous = true;
                        }
                        continue;
                    }
                    if is_exact {
                        targets[t_idx].slug_only.push(claude::build_session(
                            file.clone(),
                            &transcript,
                            Attribution::SlugOnly,
                        ));
                    } else if claude::old_subdir(
                        cwd,
                        &targets[t_idx].path,
                        &name,
                        &targets[t_idx].exact,
                    ) {
                        let heads = other_heads_cache.entry(t_idx).or_insert_with(|| {
                            let all_known: Vec<PathBuf> = known_projects
                                .iter()
                                .map(|(path, _)| path.clone())
                                .chain(matcher.entries.iter().map(|entry| entry.original.clone()))
                                .collect();
                            claude::heads_excluding(&all_known, &targets[t_idx].path)
                        });
                        let attribution = if claude::hashed_head_is_shared(&name, heads) {
                            Attribution::Shared
                        } else {
                            Attribution::SlugOnly
                        };
                        for &project_idx in &targets[t_idx].project_indices {
                            if !emitted_projects.insert(project_idx) {
                                continue;
                            }
                            let session =
                                claude::build_session(file.clone(), &transcript, attribution);
                            apply_claude_session(
                                session,
                                project_idx,
                                registry,
                                procs,
                                matcher,
                                states,
                            );
                        }
                    }
                }
            } else {
                for &(t_idx, is_exact) in &matching_targets {
                    if is_exact {
                        targets[t_idx].slug_only.push(claude::build_session(
                            file.clone(),
                            &transcript,
                            Attribution::SlugOnly,
                        ));
                    }
                }
            }
        }
    }

    cache.claude_transcripts = by_path(next_transcripts);
    #[cfg(test)]
    {
        cache.stats.claude_transcript_parses += transcript_parses;
    }

    for target in targets {
        if target.ambiguous {
            if !target.slug_only.is_empty() {
                for project_idx in target.project_indices {
                    states[project_idx].uncertain = true;
                }
            }
            continue;
        }
        for session in target.slug_only {
            for &project_idx in &target.project_indices {
                apply_claude_session(
                    session.clone(),
                    project_idx,
                    registry,
                    procs,
                    matcher,
                    states,
                );
            }
        }
    }
}

// A recorded cwd may belong to a different project after a move. Its folder
// must be one that the corresponding per-project Claude scan would inspect.
fn claude_owner(
    cwd: &Path,
    matches: &[(usize, bool)],
    targets: &[ClaudeTarget],
    matcher: &mut ProjectMatcher,
) -> Option<(Vec<usize>, Attribution)> {
    let path = matcher.normalize_cached(cwd)?;
    for ancestor in path.ancestors() {
        if let Some(target) = matches
            .iter()
            .map(|&(idx, _)| &targets[idx])
            .find(|target| target.normalized.as_deref() == Some(ancestor))
        {
            let exact = ancestor == path && matcher.by_norm.contains_key(ancestor);
            return Some((
                target.project_indices.clone(),
                if exact {
                    Attribution::Exact
                } else {
                    Attribution::Subdir
                },
            ));
        }
    }
    None
}

fn has_known_collision(
    target: &ClaudeTarget,
    known_projects: &[(PathBuf, String)],
    entry_slugs: &[String],
    matcher: &mut ProjectMatcher,
) -> bool {
    for (known, known_slug) in known_projects {
        if !claude::same_slug(known_slug, &target.exact, target.fold) || known == &target.path {
            continue;
        }
        let known_norm = matcher.normalize_cached(known);
        if known_norm.is_some() && known_norm == target.normalized {
            continue;
        }
        if known.is_dir() {
            return true;
        }
    }
    for (entry, entry_slug) in matcher.entries.iter().zip(entry_slugs) {
        if entry.original == target.path {
            continue;
        }
        if entry.normalized.is_some() && entry.normalized == target.normalized {
            continue;
        }
        if entry.is_dir && claude::same_slug(entry_slug, &target.exact, target.fold) {
            return true;
        }
    }
    false
}

fn has_more_specific_target(
    t_idx: usize,
    matching_targets: &[(usize, bool)],
    targets: &[ClaudeTarget],
) -> bool {
    let Some(base) = targets[t_idx].normalized.as_deref() else {
        return false;
    };
    matching_targets.iter().any(|&(other_idx, _)| {
        other_idx != t_idx
            && targets[other_idx]
                .normalized
                .as_deref()
                .is_some_and(|other| other != base && other.starts_with(base))
    })
}

fn apply_claude_session(
    mut session: Session,
    project_idx: usize,
    registry: &[claude::RegistryEntry],
    procs: &ProcTable,
    matcher: &mut ProjectMatcher,
    states: &mut [ProjectState],
) {
    if session.attribution == Attribution::Shared {
        states[project_idx].uncertain = true;
        return;
    }
    if let Some(entry) = registry.iter().find(|entry| entry.session_id == session.id) {
        if entry.verified {
            session.live = Some(entry.live());
            states[project_idx].live_pids.insert(entry.pid);
        } else {
            session.live_unverified = true;
            states[project_idx].uncertain = true;
            if unverified_pid_compatible(procs, entry.pid, project_idx, matcher) {
                states[project_idx].live_pids.insert(entry.pid);
            }
        }
    }
    states[project_idx].consider_last(session);
}

fn unverified_pid_compatible(
    procs: &ProcTable,
    pid: u32,
    project_idx: usize,
    matcher: &mut ProjectMatcher,
) -> bool {
    let Some(cwd) = procs
        .agents
        .get(&pid)
        .and_then(|process| process.cwd.as_deref())
    else {
        return true;
    };
    matcher
        .match_path(cwd)
        .is_some_and(|(indices, _)| indices.contains(&project_idx))
}

fn refresh_codex_index(cache: &mut Cache, homes: &AgentHomes) {
    let path = homes.codex.join("session_index.jsonl");
    let Some(stamp) = file_stamp(&path) else {
        cache.codex_index = None;
        return;
    };
    let hit = cache
        .codex_index
        .as_ref()
        .is_some_and(|cached| cached.path == path && cached.stamp == stamp);
    if hit {
        return;
    }
    #[cfg(test)]
    {
        cache.stats.codex_index_reads += 1;
    }
    let entries = codex::session_index(homes);
    cache.codex_index = (!entries.is_empty()).then_some(CachedCodexIndex {
        path,
        stamp,
        entries,
    });
}

// The single-project parser can return partial metadata after a read error.
// Retry that file next time instead of caching an incomplete record.
struct CheckedReader<R> {
    inner: R,
    failed: bool,
}

impl<R: std::io::Read> std::io::Read for CheckedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let result = self.inner.read(buf);
        self.failed |= result.is_err();
        result
    }
}

fn parse_codex_rollout(file: &Path, matcher: &mut ProjectMatcher) -> CachedRolloutState {
    let Ok(reader) = codex::open_rollout(file) else {
        return CachedRolloutState::Invalid;
    };
    let mut reader = CheckedReader {
        inner: reader,
        failed: false,
    };
    let parsed = codex::parse_rollout_classified(&mut reader, |cwd| matcher.matches(cwd));
    if reader.failed {
        return CachedRolloutState::Invalid;
    }
    match parsed {
        codex::ParsedRollout::Matched(rollout) => CachedRolloutState::Parsed(rollout),
        codex::ParsedRollout::Foreign(cwd) => CachedRolloutState::Foreign(cwd),
        codex::ParsedRollout::Invalid => CachedRolloutState::Invalid,
    }
}

fn collect_codex(
    cache: &mut Cache,
    homes: &AgentHomes,
    procs: &ProcTable,
    matcher: &mut ProjectMatcher,
    states: &mut [ProjectState],
) {
    let files = codex::rollout_files(homes);
    if files.is_empty() {
        cache.codex_rollouts.clear();
        cache.codex_index = None;
        return;
    }

    refresh_codex_index(cache, homes);
    let mut old_rollouts = std::mem::take(&mut cache.codex_rollouts);
    let mut next_rollouts = RecentFiles::new();
    #[cfg(test)]
    let mut rollout_parses = 0usize;

    let index = cache.codex_index.as_ref().map(|cached| &cached.entries);
    let has_codex_lock = procs.locks.iter().any(|lock| {
        procs
            .agents
            .get(&lock.pid)
            .is_some_and(|process| process.agent == Agent::Codex)
    });
    let resumed_codex: HashSet<&str> = if procs.is_native() {
        procs
            .agents
            .values()
            .filter(|process| process.agent == Agent::Codex)
            .filter_map(|process| process.resumed.as_deref())
            .collect()
    } else {
        HashSet::new()
    };

    let mut per_project: Vec<Vec<Session>> = (0..states.len()).map(|_| Vec::new()).collect();
    let mut seen_ids: Vec<HashSet<String>> = (0..states.len()).map(|_| HashSet::new()).collect();

    for file in files {
        let Some(stamp) = file_stamp(&file) else {
            continue;
        };
        let state = match old_rollouts.remove(&file) {
            Some(cached) if cached.stamp == stamp => match cached.state {
                CachedRolloutState::Parsed(rollout) => {
                    if matcher.matches(&rollout.cwd) {
                        CachedRolloutState::Parsed(rollout)
                    } else {
                        CachedRolloutState::Foreign(rollout.cwd)
                    }
                }
                CachedRolloutState::Foreign(cwd) => {
                    if matcher.matches(&cwd) {
                        #[cfg(test)]
                        {
                            rollout_parses += 1;
                        }
                        parse_codex_rollout(&file, matcher)
                    } else {
                        CachedRolloutState::Foreign(cwd)
                    }
                }
                CachedRolloutState::Invalid => CachedRolloutState::Invalid,
            },
            _ => {
                #[cfg(test)]
                {
                    rollout_parses += 1;
                }
                parse_codex_rollout(&file, matcher)
            }
        };

        if let CachedRolloutState::Parsed(ref rollout) = state
            && let Some((project_idxs, attribution)) = matcher.match_path(&rollout.cwd)
        {
            let file_modified = stamp.modified.and_then(time::system_time);
            let indexed = index.and_then(|map| map.get(&rollout.id));
            let live = if has_codex_lock || resumed_codex.contains(rollout.id.as_str()) {
                codex::lock_holder(homes, procs, &rollout.id)
            } else {
                None
            };
            for idx in project_idxs {
                if !seen_ids[idx].insert(rollout.id.clone()) {
                    continue;
                }
                let session = codex::build_session(
                    rollout,
                    attribution,
                    indexed,
                    file_modified.clone(),
                    file.clone(),
                    live.clone(),
                );
                if let Some(live) = &session.live {
                    states[idx].live_pids.insert(live.pid);
                }
                per_project[idx].push(session);
            }
        }

        if !matches!(state, CachedRolloutState::Invalid) {
            keep_recent(
                &mut next_rollouts,
                MAX_CACHED_ROLLOUTS,
                file,
                stamp,
                CachedRollout { stamp, state },
            );
        }
    }

    cache.codex_rollouts = by_path(next_rollouts);
    #[cfg(test)]
    {
        cache.stats.codex_rollout_parses += rollout_parses;
    }

    for (idx, sessions) in per_project.into_iter().enumerate() {
        for session in codex::group_subagents(sessions) {
            states[idx].consider_last(session);
        }
    }
}

fn load_antigravity_summaries<'a>(
    cache: &'a mut Cache,
    homes: &AgentHomes,
) -> Result<Cow<'a, [antigravity::Summary]>, ()> {
    let db = antigravity::db_path(homes);
    if !db.is_file() {
        cache.antigravity_db = None;
        return Ok(Cow::Borrowed(&[]));
    }
    let stamp = antigravity_db_stamp(&db);
    let hit = stamp.as_ref().is_some_and(|stamp| {
        cache
            .antigravity_db
            .as_ref()
            .is_some_and(|cached| cached.path == db && &cached.stamp == stamp)
    });
    if !hit {
        #[cfg(test)]
        {
            cache.stats.antigravity_db_reads += 1;
        }
        let summaries = match antigravity::read_summaries(homes) {
            Ok(summaries) => summaries,
            Err(_) => {
                cache.antigravity_db = None;
                return Err(());
            }
        };
        let after = antigravity_db_stamp(&db);
        if let Some(stamp) = stamp
            && after.as_ref() == Some(&stamp)
        {
            cache.antigravity_db = Some(CachedAntigravityDb {
                path: db,
                stamp,
                summaries,
            });
        } else {
            cache.antigravity_db = None;
            return Ok(Cow::Owned(summaries));
        }
    }
    Ok(Cow::Borrowed(
        cache
            .antigravity_db
            .as_ref()
            .map_or(&[], |cached| cached.summaries.as_slice()),
    ))
}

fn collect_antigravity(
    cache: &mut Cache,
    homes: &AgentHomes,
    procs: &ProcTable,
    matcher: &mut ProjectMatcher,
    states: &mut [ProjectState],
) -> bool {
    let Ok(rows) = load_antigravity_summaries(cache, homes) else {
        return false;
    };
    if rows.is_empty() {
        return true;
    }
    let has_agy_lock = procs.locks.iter().any(|lock| {
        procs
            .agents
            .get(&lock.pid)
            .is_some_and(|process| process.agent == Agent::Antigravity)
    });

    for row in rows.iter() {
        let mut matched: HashMap<usize, (Attribution, PathBuf)> = HashMap::new();
        for workspace in &row.workspaces {
            let Some((indices, attribution)) = matcher.match_path(workspace) else {
                continue;
            };
            for idx in indices {
                match matched.get_mut(&idx) {
                    Some((existing_attr, existing_cwd)) => {
                        if attribution == Attribution::Exact && *existing_attr != Attribution::Exact
                        {
                            *existing_attr = attribution;
                            *existing_cwd = workspace.clone();
                        }
                    }
                    None => {
                        matched.insert(idx, (attribution, workspace.clone()));
                    }
                }
            }
        }
        if matched.is_empty() {
            continue;
        }
        let live = if has_agy_lock {
            antigravity::live_holder(homes, procs, &row.id, row.status.as_deref())
        } else {
            None
        };
        for (idx, (attribution, cwd)) in matched {
            if let Some(live) = &live {
                states[idx].live_pids.insert(live.pid);
            }
            let session = antigravity::build_session(row, attribution, cwd, None, live.clone());
            states[idx].consider_last(session);
        }
    }
    true
}

fn hydrate_antigravity_prompts(cache: &mut Cache, homes: &AgentHomes, states: &mut [ProjectState]) {
    let mut old = std::mem::take(&mut cache.antigravity_prompts);
    let mut next: HashMap<PathBuf, CachedPrompt> = HashMap::new();
    #[cfg(test)]
    let mut prompt_reads = 0usize;

    for state in states {
        let Some(last) = state.last.as_mut() else {
            continue;
        };
        if last.agent != Agent::Antigravity {
            continue;
        }
        let path = antigravity::transcript_path(homes, &last.id);
        let Some(stamp) = file_stamp(&path) else {
            continue;
        };
        let prompt = if let Some(cached) = next.get(&path).filter(|c| c.stamp == stamp) {
            cached.prompt.clone()
        } else if let Some(cached) = old.remove(&path).filter(|c| c.stamp == stamp) {
            let prompt = cached.prompt.clone();
            if next.len() < MAX_CACHED_AGY_PROMPTS {
                next.insert(path, cached);
            }
            prompt
        } else {
            #[cfg(test)]
            {
                prompt_reads += 1;
            }
            let Some(prompt) = antigravity::first_prompt(homes, &last.id) else {
                continue;
            };
            if next.len() < MAX_CACHED_AGY_PROMPTS {
                next.insert(
                    path,
                    CachedPrompt {
                        stamp,
                        prompt: prompt.clone(),
                    },
                );
            }
            prompt
        };
        last.first_prompt = Some(prompt);
        if last.title.is_none() {
            last.title = last.first_prompt.clone();
        }
    }

    cache.antigravity_prompts = next;
    #[cfg(test)]
    {
        cache.stats.antigravity_prompt_reads += prompt_reads;
    }
}

fn collect_live_processes(
    procs: &ProcTable,
    registry: &[claude::RegistryEntry],
    matcher: &mut ProjectMatcher,
    states: &mut [ProjectState],
) {
    for process in procs.agents.values() {
        let Some(cwd) = process.cwd.as_deref() else {
            continue;
        };
        if let Some((indices, _)) = matcher.match_path(cwd) {
            for idx in indices {
                states[idx].live_pids.insert(process.pid);
            }
        }
    }

    for entry in registry {
        let Some(cwd) = entry.cwd.as_deref() else {
            continue;
        };
        let Some((indices, _)) = matcher.match_path(cwd) else {
            continue;
        };
        for idx in indices {
            if entry.verified {
                states[idx].live_pids.insert(entry.pid);
            } else {
                states[idx].uncertain = true;
                if unverified_pid_compatible(procs, entry.pid, idx, matcher) {
                    states[idx].live_pids.insert(entry.pid);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rusqlite::Connection;

    use super::*;

    fn test_homes(root: &Path) -> AgentHomes {
        let proc_root = root.join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        AgentHomes::under(&root.join("home")).with_proc_root(&proc_root)
    }

    fn write_claude_transcript(
        homes: &AgentHomes,
        folder_slug: &str,
        file_name: &str,
        lines: &[serde_json::Value],
    ) -> PathBuf {
        let dir = homes.claude.join("projects").join(folder_slug);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name);
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(&path, text).unwrap();
        path
    }

    fn write_codex_rollout(
        homes: &AgentHomes,
        rel: &str,
        id: &str,
        cwd: &Path,
        (source, parent): (serde_json::Value, Option<&str>),
        timestamp: &str,
        prompt: &str,
    ) -> PathBuf {
        let path = homes.codex.join("sessions").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut payload = serde_json::json!({
            "id": id,
            "cwd": cwd.to_string_lossy(),
            "source": source,
            "timestamp": timestamp,
        });
        if let Some(parent) = parent {
            payload["parent_thread_id"] = serde_json::json!(parent);
        }
        let line1 = serde_json::json!({"type": "session_meta", "payload": payload});
        let line2 = serde_json::json!({
            "type": "event_msg",
            "payload": {"type": "user_message", "message": prompt}
        });
        fs::write(&path, format!("{line1}\n{line2}\n")).unwrap();
        path
    }

    fn file_uri(path: &Path) -> String {
        let raw = path.to_string_lossy().replace('\\', "/");
        if raw.starts_with('/') {
            format!("file://{raw}")
        } else {
            format!("file:///{raw}")
        }
    }

    fn init_agy_db(homes: &AgentHomes) -> Connection {
        let db = antigravity::db_path(homes);
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (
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
        conn
    }

    fn insert_agy_row(
        conn: &Connection,
        id: &str,
        title: &str,
        modified: &str,
        workspaces: &[&Path],
        status: &str,
    ) {
        let uris: Vec<String> = workspaces.iter().map(|path| file_uri(path)).collect();
        let json = serde_json::to_string(&uris).unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            [id, title, modified, &json, status, ""],
        )
        .unwrap();
    }

    fn write_agy_transcript(homes: &AgentHomes, id: &str, ask: &str) -> PathBuf {
        let path = antigravity::transcript_path(homes, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = serde_json::json!({
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "content": format!("<USER_REQUEST>{ask}</USER_REQUEST>")
        });
        fs::write(&path, format!("{line}\n")).unwrap();
        path
    }

    fn add_proc(
        homes: &AgentHomes,
        pid: u32,
        cmdline: &[u8],
        start_time: u64,
        #[cfg_attr(not(unix), allow(unused_variables))] cwd: Option<&Path>,
    ) {
        let dir = homes.proc_root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cmdline"), cmdline).unwrap();
        fs::write(
            dir.join("stat"),
            format!(
                "{pid} (agent) S 1 {pid} {pid} 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 {start_time} 0 0"
            ),
        )
        .unwrap();
        #[cfg(unix)]
        if let Some(cwd) = cwd {
            crate::platform::symlink(cwd, dir.join("cwd")).unwrap();
        }
    }

    #[test]
    fn worktree_requires_a_current_reciprocal_link_for_activity_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let repo = root.join("repo");
        let meta = repo.join(".git/worktrees/checkout");
        let checkout = root.join("checkout");
        let cwd = checkout.join("src");
        fs::create_dir_all(&meta).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        fs::write(meta.join("gitdir"), "../../../../checkout/.git\n").unwrap();
        write_codex_rollout(
            &homes,
            "rollout-test.jsonl",
            "session",
            &cwd,
            (serde_json::json!("cli"), None),
            "2026-08-01T10:00:00Z",
            "worktree prompt",
        );
        let mut cache = Cache::default();
        let projects = std::slice::from_ref(&repo);
        assert!(
            summaries(&mut cache, &homes, projects)[&repo]
                .last
                .is_none()
        );
        assert_eq!(resume_root(&repo, &cwd), None);

        fs::write(
            checkout.join(".git"),
            "gitdir: ../repo/.git/worktrees/checkout\n",
        )
        .unwrap();
        let result = summaries(&mut cache, &homes, projects);
        assert_eq!(result[&repo].last.as_ref().unwrap().id, "session");
        assert_eq!(resume_root(&repo, &cwd), Some(checkout.clone()));

        fs::write(checkout.join(".git"), "gitdir: ../repo/.git\n").unwrap();
        assert!(
            summaries(&mut cache, &homes, projects)[&repo]
                .last
                .is_none()
        );
        assert_eq!(resume_root(&repo, &cwd), None);
    }

    #[test]
    fn relocated_claude_transcript_stays_with_its_slug_owner() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let owner = root.join("alpha");
        let foreign = root.join("beta");
        fs::create_dir_all(&owner).unwrap();
        fs::create_dir_all(&foreign).unwrap();
        write_claude_transcript(
            &homes,
            &claude::slug(&owner),
            "relocated.jsonl",
            &[serde_json::json!({
                "type":"user",
                "sessionId":"relocated",
                "cwd":foreign.to_string_lossy(),
                "timestamp":"2026-08-01T10:00:00Z",
                "message":{"content":"relocated transcript"}
            })],
        );
        let mut cache = Cache::default();
        let projects = [owner.clone(), foreign.clone()];
        for entries in [&projects[..1], &projects[..]] {
            let result = summaries(&mut cache, &homes, entries);
            let session = result[&owner].last.as_ref().unwrap();
            assert_eq!(session.id, "relocated");
            assert_eq!(session.attribution, Attribution::SlugOnly);
            assert!(
                result
                    .get(&foreign)
                    .is_none_or(|summary| summary.last.is_none())
            );
        }
    }

    #[test]
    fn failed_session_reads_are_retried_even_if_stamps_do_not_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        // Exercise the read guard on synthetic files without relying on OS permissions.
        let homes = test_homes(&root.join(".ssh"));
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        write_claude_transcript(
            &homes,
            &claude::slug(&project),
            "session.jsonl",
            &[serde_json::json!({"type":"user", "sessionId":"session"})],
        );
        write_codex_rollout(
            &homes,
            "rollout-test.jsonl",
            "session",
            &project,
            (serde_json::json!("cli"), None),
            "2026-08-01T10:00:00Z",
            "test",
        );
        let mut cache = Cache::default();
        for attempt in 1..=2 {
            summaries(&mut cache, &homes, std::slice::from_ref(&project));
            assert!(cache.claude_transcripts.is_empty());
            assert!(cache.codex_rollouts.is_empty());
            assert_eq!(cache.stats.claude_transcript_parses, attempt);
            assert_eq!(cache.stats.codex_rollout_parses, attempt);
        }
    }

    #[test]
    fn bounded_cache_evicts_oldest_by_mtime_regardless_of_discovery_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata");
        fs::write(&path, "").unwrap();
        let mut stamp = file_stamp(&path).unwrap();
        let mut files = RecentFiles::new();
        for seconds in [3, 1, 2] {
            stamp.modified = Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds));
            keep_recent(
                &mut files,
                2,
                dir.path().join(seconds.to_string()),
                stamp,
                seconds,
            );
        }
        assert_eq!(files.into_values().collect::<Vec<_>>(), [2, 3]);
    }

    #[test]
    fn types_satisfy_contract_traits() {
        fn assert_cache<T: Default + std::fmt::Debug + Send>() {}
        fn assert_summary<T: Clone + std::fmt::Debug + Default>() {}
        assert_cache::<Cache>();
        assert_summary::<Summary>();
    }

    #[test]
    fn batched_pass_aggregates_all_agents_and_caches_unchanged_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let alpha = root.join("projects/alpha");
        let beta = root.join("projects/beta");
        let gamma = root.join("projects/gamma");
        for project in [&alpha, &beta, &gamma] {
            fs::create_dir_all(project).unwrap();
        }

        // Alpha: Claude (older) vs Codex (newer interactive) vs Codex exec (newest, non-interactive)
        write_claude_transcript(
            &homes,
            &claude::slug(&alpha),
            "c1.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "claude-alpha",
                "cwd": alpha.to_string_lossy(),
                "timestamp": "2026-08-01T08:00:00Z",
                "message": {"content": "older claude prompt"}
            })],
        );
        write_codex_rollout(
            &homes,
            "2026/08/rollout-alpha-chat.jsonl",
            "codex-alpha",
            &alpha,
            (serde_json::json!("cli"), None),
            "2026-08-01T09:00:00Z",
            "interactive codex prompt",
        );
        write_codex_rollout(
            &homes,
            "2026/08/rollout-alpha-exec.jsonl",
            "codex-exec",
            &alpha,
            (serde_json::json!("exec"), None),
            "2026-08-01T12:00:00Z",
            "scripted run",
        );
        // Subagent of codex-alpha with newer timestamp must group under codex-alpha, not replace it.
        write_codex_rollout(
            &homes,
            "2026/08/rollout-alpha-sub.jsonl",
            "codex-sub",
            &alpha,
            (serde_json::json!({"subagent": {}}), Some("codex-alpha")),
            "2026-08-01T11:00:00Z",
            "subagent task",
        );
        fs::write(
            homes.codex.join("session_index.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                serde_json::json!({"id": "codex-alpha", "thread_name": "Alpha chat", "updated_at": "2026-08-01T10:00:00Z"}),
                serde_json::json!({"id": "codex-sub", "thread_name": "Sub", "updated_at": "2026-08-01T11:30:00Z"}),
                serde_json::json!({"id": "codex-exec", "thread_name": "Exec", "updated_at": "2026-08-01T12:30:00Z"}),
            ),
        )
        .unwrap();

        // Beta: Antigravity (newest, no DB title -> hydrated from transcript) vs Claude sdk-cli (non-interactive)
        write_claude_transcript(
            &homes,
            &claude::slug(&beta),
            "sdk.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "claude-sdk",
                "cwd": beta.to_string_lossy(),
                "entrypoint": "sdk-cli",
                "timestamp": "2026-08-02T15:00:00Z",
                "message": {"content": "automated"}
            })],
        );
        let conn = init_agy_db(&homes);
        insert_agy_row(
            &conn,
            "agy-beta-old",
            "Older agy",
            "2026-08-01T07:00:00Z",
            &[beta.as_path()],
            "idle",
        );
        insert_agy_row(
            &conn,
            "agy-beta-new",
            "",
            "2026-08-02T10:00:00Z",
            &[beta.as_path()],
            "idle",
        );
        drop(conn);
        // Only the winning Antigravity conversation should have its transcript read.
        write_agy_transcript(&homes, "agy-beta-old", "should not be read");
        write_agy_transcript(&homes, "agy-beta-new", "hydrated beta ask");

        // Foreign Codex rollout outside catalogue
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        write_codex_rollout(
            &homes,
            "2026/08/rollout-foreign.jsonl",
            "codex-foreign",
            &outside,
            (serde_json::json!("cli"), None),
            "2026-08-03T10:00:00Z",
            "foreign ask",
        );

        let projects = vec![alpha.clone(), beta.clone(), gamma.clone()];
        let mut cache = Cache::default();
        let first = summaries(&mut cache, &homes, &projects);

        assert_eq!(first.len(), 3);
        let a = &first[&alpha];
        assert!(!a.uncertain);
        assert_eq!(a.live, 0);
        let a_last = a.last.as_ref().unwrap();
        assert_eq!(a_last.agent, Agent::Codex);
        assert_eq!(a_last.id, "codex-alpha");
        assert_eq!(a_last.title.as_deref(), Some("Alpha chat"));
        assert_eq!(a_last.subagents, ["codex-sub"]);

        let b = &first[&beta];
        assert!(!b.uncertain);
        let b_last = b.last.as_ref().unwrap();
        assert_eq!(b_last.agent, Agent::Antigravity);
        assert_eq!(b_last.id, "agy-beta-new");
        assert_eq!(b_last.title.as_deref(), Some("hydrated beta ask"));
        assert_eq!(b_last.first_prompt.as_deref(), Some("hydrated beta ask"));

        let g = &first[&gamma];
        assert_eq!(*g, Summary::default());

        // Single batched pass across all 3 projects.
        assert_eq!(cache.stats.antigravity_db_reads, 1);
        assert_eq!(cache.stats.antigravity_prompt_reads, 1);
        assert_eq!(cache.stats.codex_index_reads, 1);
        assert_eq!(cache.stats.codex_rollout_parses, 4);
        assert_eq!(cache.stats.claude_transcript_parses, 2);

        // Warm refresh: zero re-parses and zero DB re-reads.
        let stats_after_first = cache.stats;
        let second = summaries(&mut cache, &homes, &projects);
        assert_eq!(second, first);
        assert_eq!(cache.stats, stats_after_first);

        // Adding `outside` upgrades the previously foreign Codex rollout with its first_prompt.
        let expanded = vec![alpha.clone(), beta.clone(), gamma.clone(), outside.clone()];
        let third = summaries(&mut cache, &homes, &expanded);
        assert_eq!(
            third[&outside]
                .last
                .as_ref()
                .unwrap()
                .first_prompt
                .as_deref(),
            Some("foreign ask")
        );
        assert_eq!(
            cache.stats.codex_rollout_parses,
            stats_after_first.codex_rollout_parses + 1
        );
        assert_eq!(cache.stats.antigravity_db_reads, 1);
    }

    #[test]
    fn cache_respects_updates_same_size_sqlite_edits_wal_and_prunes_deleted_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let project = root.join("app");
        fs::create_dir_all(&project).unwrap();

        let claude_file = write_claude_transcript(
            &homes,
            &claude::slug(&project),
            "s1.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "c1",
                "cwd": project.to_string_lossy(),
                "timestamp": "2026-08-01T08:00:00Z",
                "message": {"content": "initial"}
            })],
        );
        let codex_file = write_codex_rollout(
            &homes,
            "rollout-1.jsonl",
            "x1",
            &project,
            (serde_json::json!("cli"), None),
            "2026-08-01T09:00:00Z",
            "codex ask",
        );
        fs::write(
            homes.codex.join("session_index.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({"id": "x1", "thread_name": "Old title", "updated_at": "2026-08-01T09:00:00Z"})
            ),
        )
        .unwrap();

        let conn = init_agy_db(&homes);
        insert_agy_row(
            &conn,
            "a1",
            "Title AAAA",
            "2026-08-01T10:00:00Z",
            &[project.as_path()],
            "idle",
        );
        drop(conn);

        let projects = vec![project.clone()];
        let mut cache = Cache::default();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Title AAAA")
        );

        // Same-length in-place SQLite UPDATE must invalidate the DB cache immediately.
        let conn = Connection::open(antigravity::db_path(&homes)).unwrap();
        conn.execute(
            "UPDATE conversation_summaries SET title = 'Title BBBB' WHERE conversation_id = 'a1'",
            [],
        )
        .unwrap();
        drop(conn);
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Title BBBB")
        );
        assert_eq!(cache.stats.antigravity_db_reads, 2);

        // Open WAL connection with uncommitted-to-main-db writes must also invalidate.
        let conn = Connection::open(antigravity::db_path(&homes)).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        conn.execute(
            "UPDATE conversation_summaries SET title = 'Title WAL1' WHERE conversation_id = 'a1'",
            [],
        )
        .unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Title WAL1")
        );
        assert_eq!(cache.stats.antigravity_db_reads, 3);
        conn.execute(
            "UPDATE conversation_summaries SET title = 'Title WAL2' WHERE conversation_id = 'a1'",
            [],
        )
        .unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Title WAL2")
        );
        assert_eq!(cache.stats.antigravity_db_reads, 4);
        drop(conn);

        // Updating session_index.jsonl refreshes Codex without re-parsing the rollout file.
        let parses_before = cache.stats.codex_rollout_parses;
        fs::write(
            homes.codex.join("session_index.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({"id": "x1", "thread_name": "Renamed Codex", "updated_at": "2026-08-02T10:00:00Z"})
            ),
        )
        .unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(res[&project].last.as_ref().unwrap().agent, Agent::Codex);
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Renamed Codex")
        );
        assert_eq!(cache.stats.codex_rollout_parses, parses_before);
        assert_eq!(cache.stats.codex_index_reads, 2);

        // Appending a newer record to Claude transcript re-parses only that file.
        let mut content = fs::read_to_string(&claude_file).unwrap();
        content.push_str(&format!(
            "{}\n{}\n",
            serde_json::json!({"type": "custom-title", "customTitle": "Claude Wins"}),
            serde_json::json!({"type": "assistant", "sessionId": "c1", "timestamp": "2026-08-03T10:00:00Z"})
        ));
        fs::write(&claude_file, content).unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(
            res[&project].last.as_ref().unwrap().agent,
            Agent::ClaudeCode
        );
        assert_eq!(
            res[&project].last.as_ref().unwrap().title.as_deref(),
            Some("Claude Wins")
        );
        assert_eq!(cache.stats.claude_transcript_parses, 2);

        // Deleting files prunes cache entries and clears stale summaries.
        fs::remove_file(&claude_file).unwrap();
        fs::remove_file(&codex_file).unwrap();
        fs::remove_file(antigravity::db_path(&homes)).unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(res[&project], Summary::default());
        assert!(cache.claude_transcripts.is_empty());
        assert!(cache.codex_rollouts.is_empty());
        assert!(cache.antigravity_db.is_none());

        // Empty project list clears remaining cache state.
        assert!(summaries(&mut cache, &homes, &[]).is_empty());
    }

    #[test]
    fn excludes_ambiguous_shared_claude_sessions_and_flags_uncertainty() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let a_underscore = root.join("my_app");
        let a_dash = root.join("my-app");
        let moved = root.join("moved-app");
        for path in [&a_underscore, &a_dash, &moved] {
            fs::create_dir_all(path).unwrap();
        }
        let shared_slug = claude::slug(&a_dash);
        assert_eq!(shared_slug, claude::slug(&a_underscore));

        // Explicit cwd belongs to my_app; cwd-less session is newer but ambiguous (Shared).
        write_claude_transcript(
            &homes,
            &shared_slug,
            "exact.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "exact-id",
                "cwd": a_underscore.to_string_lossy(),
                "timestamp": "2026-08-01T10:00:00Z",
                "message": {"content": "for underscore"}
            })],
        );
        write_claude_transcript(
            &homes,
            &shared_slug,
            "ambig.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "ambig-id",
                "timestamp": "2026-08-02T10:00:00Z",
                "message": {"content": "no cwd"}
            })],
        );

        // Moved project without collision keeps its SlugOnly session and is not uncertain.
        write_claude_transcript(
            &homes,
            &claude::slug(&moved),
            "old.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "moved-id",
                "cwd": root.join("old-gone-app").to_string_lossy(),
                "timestamp": "2026-08-01T11:00:00Z",
                "message": {"content": "before move"}
            })],
        );

        // External collision known only via `.claude.json` also marks cwd-less sessions Shared.
        let known_only = root.join("json-app");
        let known_other = root.join("json_app");
        fs::create_dir_all(&known_only).unwrap();
        fs::create_dir_all(&known_other).unwrap();
        fs::write(
            &homes.claude_json,
            serde_json::json!({
                "projects": {
                    known_other.to_string_lossy().into_owned(): {}
                }
            })
            .to_string(),
        )
        .unwrap();
        write_claude_transcript(
            &homes,
            &claude::slug(&known_only),
            "only-nocwd.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "json-ambig",
                "timestamp": "2026-08-02T10:00:00Z",
                "message": {"content": "shared via claude.json"}
            })],
        );

        let projects = vec![
            a_underscore.clone(),
            a_dash.clone(),
            moved.clone(),
            known_only.clone(),
        ];
        let mut cache = Cache::default();
        let res = summaries(&mut cache, &homes, &projects);

        assert_eq!(res[&a_underscore].last.as_ref().unwrap().id, "exact-id");
        assert!(res[&a_underscore].uncertain);
        assert!(res[&a_dash].last.is_none());
        assert!(res[&a_dash].uncertain);

        assert_eq!(res[&moved].last.as_ref().unwrap().id, "moved-id");
        assert_eq!(
            res[&moved].last.as_ref().unwrap().attribution,
            Attribution::SlugOnly
        );
        assert!(!res[&moved].uncertain);

        assert!(res[&known_only].last.is_none());
        assert!(res[&known_only].uncertain);
        assert_eq!(cache.stats.claude_json_reads, 1);
        let _ = summaries(&mut cache, &homes, &projects);
        assert_eq!(cache.stats.claude_json_reads, 1);
    }

    #[test]
    fn attributes_nested_projects_and_linked_worktrees_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);

        let repo = root.join("projects/repo");
        let nested = repo.join("packages/sub");
        let sibling_wt = root.join("projects/repo-sibling-wt");
        let external_wt = root.join("external/repo-ext-wt");
        let external_wt_sub = external_wt.join("crates/a");
        let hidden_wt = repo.join(".claude/worktrees/feat");
        let reused_wt = root.join("external/reused");
        for path in [
            &repo,
            &nested,
            &sibling_wt,
            &external_wt_sub,
            &hidden_wt,
            &reused_wt,
        ] {
            fs::create_dir_all(path).unwrap();
        }

        // Link sibling_wt (catalogued), external_wt (uncatalogued, relative gitdir), and reused_wt (now standalone repo).
        let sibling_meta = repo.join(".git/worktrees/sib");
        fs::create_dir_all(&sibling_meta).unwrap();
        fs::write(
            sibling_meta.join("gitdir"),
            format!("{}\n", sibling_wt.join(".git").display()),
        )
        .unwrap();
        fs::write(
            sibling_wt.join(".git"),
            format!("gitdir: {}\n", sibling_meta.display()),
        )
        .unwrap();

        let ext_meta = repo.join(".git/worktrees/ext");
        fs::create_dir_all(&ext_meta).unwrap();
        fs::write(
            ext_meta.join("gitdir"),
            "../../../../../external/repo-ext-wt/.git\n",
        )
        .unwrap();
        fs::write(
            external_wt.join(".git"),
            format!("gitdir: {}\n", ext_meta.display()),
        )
        .unwrap();

        let reused_meta = repo.join(".git/worktrees/reused");
        fs::create_dir_all(&reused_meta).unwrap();
        fs::write(
            reused_meta.join("gitdir"),
            format!("{}\n", reused_wt.join(".git").display()),
        )
        .unwrap();
        // Standalone `.git` directory must be rejected by backlink verification.
        fs::create_dir_all(reused_wt.join(".git")).unwrap();

        // Session in nested project belongs only to `nested`.
        write_codex_rollout(
            &homes,
            "rollout-nested.jsonl",
            "nested-id",
            &nested,
            (serde_json::json!("cli"), None),
            "2026-08-05T10:00:00Z",
            "nested work",
        );
        // Session in catalogued sibling worktree belongs only to `sibling_wt`.
        write_codex_rollout(
            &homes,
            "rollout-sibling.jsonl",
            "sibling-id",
            &sibling_wt,
            (serde_json::json!("cli"), None),
            "2026-08-05T11:00:00Z",
            "sibling work",
        );
        // Session in reused standalone repo must NOT be attributed to `repo`.
        write_codex_rollout(
            &homes,
            "rollout-reused.jsonl",
            "reused-id",
            &reused_wt,
            (serde_json::json!("cli"), None),
            "2026-08-05T12:00:00Z",
            "reused repo",
        );
        // Session in uncatalogued external worktree subdir (Claude) rolls up to `repo`.
        write_claude_transcript(
            &homes,
            &claude::slug(&external_wt_sub),
            "ext.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "ext-wt-claude",
                "cwd": external_wt_sub.to_string_lossy(),
                "timestamp": "2026-08-04T10:00:00Z",
                "message": {"content": "external worktree ask"}
            })],
        );
        // Session in hidden `.claude/worktrees/feat` (older) also rolls up to `repo`.
        write_claude_transcript(
            &homes,
            &claude::slug(&hidden_wt),
            "hidden.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "hidden-wt-claude",
                "cwd": hidden_wt.to_string_lossy(),
                "timestamp": "2026-08-03T10:00:00Z",
                "message": {"content": "hidden worktree ask"}
            })],
        );

        let projects = vec![repo.clone(), nested.clone(), sibling_wt.clone()];
        let mut cache = Cache::default();
        let res = summaries(&mut cache, &homes, &projects);

        assert_eq!(res[&nested].last.as_ref().unwrap().id, "nested-id");
        assert_eq!(
            res[&nested].last.as_ref().unwrap().attribution,
            Attribution::Exact
        );
        assert_eq!(res[&sibling_wt].last.as_ref().unwrap().id, "sibling-id");
        assert_eq!(res[&repo].last.as_ref().unwrap().id, "ext-wt-claude");
        assert_eq!(
            res[&repo].last.as_ref().unwrap().attribution,
            Attribution::Subdir
        );
    }

    #[test]
    fn live_agents_deduplicate_and_detect_unverified_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let alpha = root.join("alpha");
        let beta = root.join("beta");
        fs::create_dir_all(&alpha).unwrap();
        fs::create_dir_all(&beta).unwrap();

        write_claude_transcript(
            &homes,
            &claude::slug(&alpha),
            "c-live.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "sess-live",
                "cwd": alpha.to_string_lossy(),
                "timestamp": "2026-08-01T10:00:00Z",
                "message": {"content": "running"}
            })],
        );
        write_claude_transcript(
            &homes,
            &claude::slug(&beta),
            "c-unv.jsonl",
            &[serde_json::json!({
                "type": "user",
                "sessionId": "sess-unv",
                "cwd": beta.to_string_lossy(),
                "timestamp": "2026-08-01T10:00:00Z",
                "message": {"content": "unverified"}
            })],
        );

        // Verified Claude process pid 101 in alpha (matches both proc cwd and registry -> live == 1).
        add_proc(&homes, 101, b"claude\0", 5555, Some(&alpha));
        // Unverified Claude registry pid 202 (no procStart, no cwd link) in beta -> live == 1, uncertain == true.
        add_proc(&homes, 202, b"claude\0", 6666, None);
        let sessions_dir = homes.claude.join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::write(
            sessions_dir.join("101.json"),
            serde_json::json!({
                "pid": 101,
                "sessionId": "sess-live",
                "cwd": alpha.to_string_lossy(),
                "procStart": "5555",
                "status": "busy"
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            sessions_dir.join("202.json"),
            serde_json::json!({
                "pid": 202,
                "sessionId": "sess-unv"
            })
            .to_string(),
        )
        .unwrap();

        let projects = vec![alpha.clone(), beta.clone()];
        let mut cache = Cache::default();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(res[&alpha].live, 1);
        assert!(!res[&alpha].uncertain);
        assert_eq!(
            res[&alpha]
                .last
                .as_ref()
                .and_then(|s| s.live.as_ref())
                .map(|live| live.pid),
            Some(101)
        );
        assert_eq!(res[&beta].live, 1);
        assert!(res[&beta].uncertain);
        assert!(res[&beta].last.as_ref().unwrap().live_unverified);

        // Process exit immediately updates live count on next refresh.
        fs::remove_dir_all(homes.proc_root.join("101")).unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert_eq!(res[&alpha].live, 0);
        assert!(res[&alpha].last.as_ref().unwrap().live.is_none());

        // Corrupt Antigravity DB sets uncertain globally and recovers once replaced.
        let db = antigravity::db_path(&homes);
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        fs::write(&db, b"not a valid sqlite database").unwrap();
        let res = summaries(&mut cache, &homes, &projects);
        assert!(res[&alpha].uncertain);
        assert!(res[&beta].uncertain);
        fs::remove_file(&db).unwrap();
        let conn = init_agy_db(&homes);
        insert_agy_row(
            &conn,
            "a-recovered",
            "Recovered",
            "2026-08-05T10:00:00Z",
            &[alpha.as_path()],
            "idle",
        );
        drop(conn);
        let res = summaries(&mut cache, &homes, &projects);
        assert!(!res[&alpha].uncertain);
        assert_eq!(res[&alpha].last.as_ref().unwrap().id, "a-recovered");

        // Missing proc_root makes live detection unavailable -> uncertain for all projects.
        let missing_proc = homes.clone().with_proc_root(&root.join("no-proc"));
        let res = summaries(&mut cache, &missing_proc, &projects);
        assert!(res[&alpha].uncertain);
        assert!(res[&beta].uncertain);
    }

    #[cfg(unix)]
    #[test]
    fn counts_live_lock_holders_and_worktree_processes_and_refuses_secret_links() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let root = crate::platform::canonicalize(dir.path()).unwrap();
        let homes = test_homes(&root);
        let repo = root.join("repo");
        let ext_wt = root.join("ext-wt");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&ext_wt).unwrap();

        let meta_dir = repo.join(".git/worktrees/ext");
        fs::create_dir_all(&meta_dir).unwrap();
        fs::write(
            meta_dir.join("gitdir"),
            format!("{}\n", ext_wt.join(".git").display()),
        )
        .unwrap();
        fs::write(
            ext_wt.join(".git"),
            format!("gitdir: {}\n", meta_dir.display()),
        )
        .unwrap();

        // Secret symlink in worktrees dir must be refused by read guards.
        let secret = root.join(".env");
        fs::write(&secret, "API_KEY=secret\n").unwrap();
        let bad_meta = repo.join(".git/worktrees/bad");
        fs::create_dir_all(&bad_meta).unwrap();
        crate::platform::symlink(&secret, bad_meta.join("gitdir")).unwrap();

        // Live Codex process running inside uncatalogued external worktree + holding writer lock.
        write_codex_rollout(
            &homes,
            "rollout-wt.jsonl",
            "wt-codex",
            &ext_wt,
            (serde_json::json!("cli"), None),
            "2026-08-01T10:00:00Z",
            "worktree task",
        );
        let lock_dir = homes.codex.join("thread-writer-locks");
        fs::create_dir_all(&lock_dir).unwrap();
        let lock_file = lock_dir.join("wt-codex.lock");
        fs::write(&lock_file, "").unwrap();
        let lock_meta = fs::metadata(&lock_file).unwrap();
        let (major, minor) = super::super::live::split_dev(lock_meta.dev());
        add_proc(&homes, 303, b"codex\0", 7777, Some(&ext_wt));
        fs::write(
            homes.proc_root.join("locks"),
            format!(
                "1: FLOCK ADVISORY WRITE 303 {:02x}:{:02x}:{} 0 EOF\n",
                major,
                minor,
                lock_meta.ino()
            ),
        )
        .unwrap();

        // Separate live Antigravity process holding presence lock with no cwd symlink.
        let conn = init_agy_db(&homes);
        insert_agy_row(
            &conn,
            "agy-live",
            "Live Agy",
            "2026-08-01T09:00:00Z",
            &[repo.as_path()],
            "running",
        );
        drop(conn);
        let agy_lock_dir = homes.antigravity().join("presence");
        fs::create_dir_all(&agy_lock_dir).unwrap();
        let agy_lock = agy_lock_dir.join("agy-live.lock");
        fs::write(&agy_lock, "").unwrap();
        let agy_meta = fs::metadata(&agy_lock).unwrap();
        let (a_major, a_minor) = super::super::live::split_dev(agy_meta.dev());
        add_proc(&homes, 404, b"agy\0", 8888, None);
        let mut locks = fs::read_to_string(homes.proc_root.join("locks")).unwrap();
        locks.push_str(&format!(
            "2: FLOCK ADVISORY WRITE 404 {:02x}:{:02x}:{} 0 EOF\n",
            a_major,
            a_minor,
            agy_meta.ino()
        ));
        fs::write(homes.proc_root.join("locks"), locks).unwrap();

        let projects = vec![repo.clone()];
        let mut cache = Cache::default();
        let res = summaries(&mut cache, &homes, &projects);

        // PID 303 (matched by both worktree cwd and lock -> deduped to 1) + PID 404 (lock) = 2 live.
        assert_eq!(res[&repo].live, 2);
        assert!(!res[&repo].uncertain);
        assert_eq!(res[&repo].last.as_ref().unwrap().id, "wt-codex");
        assert_eq!(
            res[&repo]
                .last
                .as_ref()
                .and_then(|s| s.live.as_ref())
                .map(|live| live.pid),
            Some(303)
        );
    }
}
