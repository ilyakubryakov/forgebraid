pub mod git_tools;
mod terminal;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use forgebraid_core::Config;
use forgebraid_core::config::home_dir;
use forgebraid_core::git::{self, ChangeKind, ChangedFile, CheckoutKind, GitState, Status};
use forgebraid_core::git_ops::{self, Destination, DiffScope, PushRequest};
use forgebraid_core::references::{self, Report, Search};
use forgebraid_core::remote::{Ownership, redact_url};
use iced::widget::text_editor;

use crate::agent_hub::{HubActivity, OpenConfirmation};

pub fn display_error(error: impl std::fmt::Display) -> String {
    redact_url(&error.to_string())
}

#[derive(Debug, Clone)]
pub enum GitAction {
    ChangedFiles,
    FileDiff(DiffScope, ChangedFile),
    Tool(git_tools::Query),
    ConfirmedTool(Box<git_tools::Confirmation>),
    Diff(DiffScope),
    Stage(ChangedFile),
    Unstage(ChangedFile),
    Commit(CommitTarget),
    Network(NetworkAction),
    ConfirmedNetwork(NetworkAction),
    PreparePush(PushTarget),
    Push(PushConfirmation),
}

impl GitAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::FileDiff(..) => "File diff",
            Self::Tool(_) => "Reading Git details",
            Self::ConfirmedTool(action) => match action.request {
                git_tools::Request::Review(..) => "Reviewing in a disposable copy",
                git_tools::Request::Change(..) => "Applying Git operation",
            },
            Self::ChangedFiles => "List changed files",
            Self::Diff(DiffScope::Unstaged) => "Unstaged diff",
            Self::Diff(DiffScope::Staged) => "Staged diff",
            Self::Stage(_) => "Stage",
            Self::Unstage(_) => "Unstage",
            Self::Commit(_) => "Commit",
            Self::Network(action) | Self::ConfirmedNetwork(action) => action.label(),
            Self::PreparePush(_) => "Checking push destinations",
            Self::Push(_) => "Push",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum NetworkAction {
    Fetch,
    Pull,
}

impl NetworkAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::Pull => "Pull",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    pub branch: Option<String>,
    pub head: Option<String>,
}

impl From<&Status> for Revision {
    fn from(status: &Status) -> Self {
        Self {
            branch: status.branch.clone(),
            head: status.head.clone(),
        }
    }
}

impl Revision {
    fn check(&self, path: &Path) -> Result<(), String> {
        let live = git::status(path).map_err(display_error)?;
        if Self::from(&live) != *self {
            return Err(
                "The branch or HEAD changed. Review the refreshed status and confirm again.".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitTarget {
    pub revision: Revision,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    pub revision: Revision,
    pub remote: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushConfirmation {
    pub target: PushTarget,
    pub destinations: Vec<Destination>,
}

impl PushConfirmation {
    pub fn is_work(&self) -> bool {
        self.destinations
            .iter()
            .any(|route| route.ownership == Ownership::Work)
    }
}

#[derive(Debug, Clone)]
pub enum ConfirmationAction {
    Tool(Box<git_tools::Confirmation>),
    WorkNetwork(NetworkAction),
    Commit(CommitTarget),
    Push(PushConfirmation),
}

pub fn prompt_ready(shown: Instant, now: Instant) -> bool {
    now.duration_since(shown) >= Duration::from_millis(500)
}

#[derive(Debug)]
pub struct Confirmation {
    pub id: u64,
    pub action: ConfirmationAction,
    shown_at: Instant,
}

impl Confirmation {
    pub fn new(id: u64, action: ConfirmationAction, shown_at: Instant) -> Self {
        Self {
            id,
            action,
            shown_at,
        }
    }

    pub fn accepts(&self, id: u64, now: Instant) -> bool {
        let work = matches!(&self.action, ConfirmationAction::Push(push) if push.is_work())
            || matches!(
                self.action,
                ConfirmationAction::WorkNetwork(_) | ConfirmationAction::Tool(_)
            );
        self.id == id && (!work || prompt_ready(self.shown_at, now))
    }

    pub fn into_git_action(self) -> GitAction {
        match self.action {
            ConfirmationAction::Tool(action) => GitAction::ConfirmedTool(action),
            ConfirmationAction::WorkNetwork(action) => GitAction::ConfirmedNetwork(action),
            ConfirmationAction::Commit(target) => GitAction::Commit(target),
            ConfirmationAction::Push(target) => GitAction::Push(target),
        }
    }
}

pub fn stage_file(file: &ChangedFile) -> Option<GitAction> {
    file_paths(file, file.unstaged).map(|_| GitAction::Stage(file.clone()))
}

pub fn unstage_file(file: &ChangedFile) -> Option<GitAction> {
    if matches!(file.kind, ChangeKind::Untracked | ChangeKind::Unmerged) {
        return None;
    }
    file_paths(file, file.staged).map(|_| GitAction::Unstage(file.clone()))
}

fn file_paths(file: &ChangedFile, status: char) -> Option<Vec<PathBuf>> {
    if status == '.' || file.raw_path.as_os_str().as_encoded_bytes().ends_with(b"/") {
        return None;
    }
    let mut paths = vec![file.raw_path.clone()];
    if status == 'R' {
        let source = file
            .raw_original_path
            .as_ref()
            .filter(|path| !path.as_os_str().as_encoded_bytes().ends_with(b"/"))?;
        paths.push(source.clone());
    }
    Some(paths)
}

#[derive(Debug, Clone)]
pub enum GitOutcome {
    Tool(Arc<git_tools::View>),
    Files,
    Diff(DiffScope, Arc<Diff>),
    Done(String),
    Committed(String),
    PreparedPush(PushConfirmation),
    WorkNetwork(NetworkAction),
}

#[derive(Debug, Clone)]
pub struct GitCompletion {
    pub state: GitState,
    pub files: Result<Arc<[ChangedFile]>, String>,
    pub outcome: Result<GitOutcome, String>,
}

#[derive(Debug)]
pub struct Diff {
    pub text: String,
    pub files: Vec<DiffFile>,
}

#[derive(Debug)]
pub struct DiffFile {
    pub name: String,
    pub range: Range<usize>,
}

impl Diff {
    fn new(text: String) -> Self {
        let mut files = Vec::<DiffFile>::new();
        let mut offset = 0;
        let starts = text.split_inclusive('\n').filter_map(|line| {
            let start = offset;
            offset += line.len();
            is_diff_file_header(line).then_some(start)
        });
        for start in starts.chain(std::iter::once(text.len())) {
            if let Some(file) = files.last_mut() {
                file.range.end = start;
            }
            if start < text.len() {
                files.push(DiffFile {
                    name: String::new(),
                    range: start..text.len(),
                });
            }
        }
        for file in &mut files {
            let mut lines = text[file.range.clone()].lines();
            let header = lines.next().unwrap_or_default();
            let mut old_path = None;
            let mut new_path = None;
            let mut renamed = None;
            for line in lines.take_while(|line| !line.starts_with("@@")) {
                if let Some(path) = line.strip_prefix("--- ") {
                    old_path = Some(path.trim_end_matches('\t'));
                }
                if let Some(path) = line.strip_prefix("+++ ") {
                    new_path = Some(path.trim_end_matches('\t'));
                }
                if let Some(path) = line
                    .strip_prefix("rename to ")
                    .or_else(|| line.strip_prefix("copy to "))
                {
                    renamed = Some(path);
                }
            }
            let path = new_path
                .filter(|path| *path != "/dev/null")
                .or_else(|| old_path.filter(|path| *path != "/dev/null"))
                .map(diff_path);
            file.name = renamed
                .map(display_git_path)
                .or(path)
                .unwrap_or_else(|| diff_header_path(header));
        }
        Self { text, files }
    }
}

const DIFF_HEADERS: [&str; 3] = ["diff --git ", "diff --cc ", "diff --combined "];

pub fn is_diff_file_header(line: &str) -> bool {
    DIFF_HEADERS.iter().any(|prefix| line.starts_with(prefix))
}

fn diff_header_path(line: &str) -> String {
    if let Some(paths) = line.strip_prefix(DIFF_HEADERS[0]) {
        return git_header_paths(paths, " ")
            .map(|(_, new)| diff_path(new))
            .unwrap_or_else(|| paths.to_owned());
    }
    display_git_path(
        line.strip_prefix(DIFF_HEADERS[1])
            .or_else(|| line.strip_prefix(DIFF_HEADERS[2]))
            .unwrap_or(line),
    )
}

fn git_header_paths<'a>(paths: &'a str, separator: &str) -> Option<(&'a str, &'a str)> {
    if paths.starts_with('"') {
        let mut escaped = false;
        let end = paths.char_indices().skip(1).find_map(|(index, ch)| {
            if std::mem::take(&mut escaped) {
                return None;
            }
            escaped = ch == '\\';
            (ch == '"').then_some(index + 1)
        })?;
        return paths[end..]
            .strip_prefix(separator)
            .map(|new| (&paths[..end], new));
    }
    let mut pairs = paths.match_indices(separator).filter_map(|(index, _)| {
        let new = &paths[index + separator.len()..];
        (new.starts_with("b/") || new.starts_with('"') || &paths[..index] == new)
            .then_some((&paths[..index], new))
    });
    let (first_old, first_new) = pairs.next()?;
    std::iter::once((first_old, first_new))
        .chain(pairs)
        .find(|(old, new)| new.starts_with('"') || old.strip_prefix("a/") == new.strip_prefix("b/"))
        .or(Some((first_old, first_new)))
}

fn display_git_path(path: &str) -> String {
    let decoded = forgebraid_core::git::unquote_path(path);
    if !decoded.chars().any(char::is_control) {
        return decoded;
    }
    let mut text = String::with_capacity(decoded.len());
    for ch in decoded.chars() {
        if ch.is_control() {
            text.extend(ch.escape_default());
        } else {
            text.push(ch);
        }
    }
    text
}

fn diff_path(path: &str) -> String {
    let path = display_git_path(path);
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .map(str::to_owned)
        .unwrap_or(path)
}

pub fn display_diff_header(line: &str) -> Option<String> {
    if let Some(paths) = line.strip_prefix(DIFF_HEADERS[0]) {
        let (old, new) = git_header_paths(paths, " ")?;
        return Some(format!(
            "diff --git {} {}",
            display_git_path(old),
            display_git_path(new)
        ));
    }
    if let Some(paths) = line
        .strip_prefix("Binary files ")
        .and_then(|line| line.strip_suffix(" differ"))
        && let Some((old, new)) = git_header_paths(paths, " and ")
    {
        return Some(format!(
            "Binary files {} and {} differ",
            display_git_path(old),
            display_git_path(new)
        ));
    }
    [
        "diff --cc ",
        "diff --combined ",
        "--- ",
        "+++ ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
    ]
    .into_iter()
    .find_map(|prefix| {
        let path = line.strip_prefix(prefix)?;
        Some(format!(
            "{prefix}{}",
            display_git_path(path.trim_end_matches('\t'))
        ))
    })
}

#[derive(Default)]
pub struct ProjectActivity {
    pub tools: git_tools::State,
    pub git_busy: Option<&'static str>,
    pub git_needs_close_warning: bool,
    pub git_confirmation_epoch: u64,
    pub git_result: Option<Result<String, String>>,
    pub diff: Option<(DiffScope, Arc<Diff>)>,
    pub diff_file: Option<usize>,
    pub commit_message: text_editor::Content,
    pub push_remote: Option<String>,
    pub confirmation: Option<Confirmation>,
    pub files: Option<Result<Arc<[ChangedFile]>, String>>,
    pub finding_references: bool,
    pub references: Option<Result<Arc<Report>, String>>,
    pub open_error: Option<OpenError>,
    pub opening: bool,
    pub opening_agent: bool,
    pub pending_open: Option<OpenConfirmation>,
    pub hub: HubActivity,
}

impl ProjectActivity {
    pub fn can_open(&self) -> bool {
        !self.opening && self.pending_open.is_none() && self.hub.start_confirmation.is_none()
    }
}

pub fn deleted_in_worktree(file: &ChangedFile) -> bool {
    file.kind != ChangeKind::Unmerged
        && (file.unstaged == 'D' || file.staged == 'D' && matches!(file.unstaged, '.' | ' '))
}

pub fn git_action(
    path: &Path,
    checkout: CheckoutKind,
    config: &Config,
    action: GitAction,
) -> GitCompletion {
    let outcome = run_git_action(path, config, action);
    GitCompletion {
        state: git::inspect(path, checkout),
        files: git::changed_files(path)
            .map(Arc::from)
            .map_err(display_error),
        outcome,
    }
}

fn run_git_action(path: &Path, config: &Config, action: GitAction) -> Result<GitOutcome, String> {
    let result = match action {
        GitAction::ConfirmedTool(action) => return git_tools::execute(path, config, *action),
        GitAction::Tool(query) => return git_tools::read(path, query),
        GitAction::FileDiff(scope, file) => {
            return forgebraid_core::git_tools::file_diff(path, &file, scope)
                .map(|diff| GitOutcome::Diff(scope, Arc::new(Diff::new(diff))))
                .map_err(display_error);
        }
        GitAction::ChangedFiles => return Ok(GitOutcome::Files),
        GitAction::Diff(scope) => {
            return git_ops::diff(path, scope)
                .map(|diff| GitOutcome::Diff(scope, Arc::new(Diff::new(diff))))
                .map_err(display_error);
        }
        GitAction::Stage(file) => return change_file(path, &file, true),
        GitAction::Unstage(file) => return change_file(path, &file, false),
        GitAction::Commit(target) => {
            target.revision.check(path)?;
            return git_ops::commit(path, &target.message)
                .map(GitOutcome::Committed)
                .map_err(display_error);
        }
        GitAction::Network(network) | GitAction::ConfirmedNetwork(network) => {
            if matches!(action, GitAction::Network(_))
                && git::remotes(path).map_or(true, |remotes| {
                    remotes
                        .iter()
                        .any(|remote| config.ownership(&remote.location) == Ownership::Work)
                })
            {
                return Ok(GitOutcome::WorkNetwork(network));
            }
            match network {
                NetworkAction::Fetch => git_ops::fetch(path, None).map(|()| "Fetch complete."),
                NetworkAction::Pull => git_ops::pull_ff_only(path).map(|()| "Pull complete."),
            }
        }
        GitAction::PreparePush(target) => return prepare_push(path, config, target),
        GitAction::Push(confirmation) => return push(path, config, &confirmation),
    };
    result
        .map(|message| GitOutcome::Done(message.into()))
        .map_err(display_error)
}

fn change_file(path: &Path, file: &ChangedFile, stage: bool) -> Result<GitOutcome, String> {
    let files = git::changed_files(path).map_err(display_error)?;
    if !files.contains(file) {
        return Err("The selected change is stale. Review the refreshed file list.".into());
    }
    let status = if stage { file.unstaged } else { file.staged };
    let paths = file_paths(file, status).ok_or("This path cannot be changed individually.")?;
    for entry in &paths {
        let full_path = path.join(entry);
        match std::fs::symlink_metadata(&full_path) {
            Ok(metadata) if metadata.is_dir() => {
                // Git pathspecs match directory contents. An existing gitlink is a single entry.
                let gitlink = entry == &file.raw_path
                    && matches!(file.kind, ChangeKind::Ordinary)
                    && (status == 'M' || !stage && status == 'A')
                    && git::checkout_kind(&full_path).is_some()
                    && !files.iter().any(|other| {
                        let other_path = &other.raw_path;
                        other_path != entry && other_path.starts_with(entry)
                    });
                if !gitlink {
                    return Err(
                        "The selected path is a directory. Review the refreshed file list.".into(),
                    );
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Cannot check {}: {error}", entry.display())),
        }
    }
    let message = if stage {
        git_ops::stage(path, &paths).map(|()| "Staged changes.")
    } else {
        git_ops::unstage(path, &paths).map(|()| "Unstaged changes.")
    };
    message
        .map(|message| GitOutcome::Done(message.into()))
        .map_err(display_error)
}

fn prepare_push(path: &Path, config: &Config, target: PushTarget) -> Result<GitOutcome, String> {
    target.revision.check(path)?;
    let destinations =
        git_ops::push_destinations(path, config, &target.remote).map_err(display_error)?;
    Ok(GitOutcome::PreparedPush(PushConfirmation {
        target,
        destinations,
    }))
}

fn push(
    path: &Path,
    config: &Config,
    confirmation: &PushConfirmation,
) -> Result<GitOutcome, String> {
    let target = &confirmation.target;
    target.revision.check(path)?;
    let branch = target
        .revision
        .branch
        .as_deref()
        .ok_or("HEAD is detached.")?;
    let head = target
        .revision
        .head
        .as_deref()
        .ok_or("HEAD has no commit.")?;
    git_ops::push_confirmed(
        path,
        config,
        &PushRequest {
            remote: &target.remote,
            branch: Some(branch),
            set_upstream: false,
            confirm_work: confirmation.is_work(),
        },
        &confirmation.destinations,
        head,
    )
    .map_err(display_error)?;
    Ok(GitOutcome::Done(format!(
        "Pushed {branch} to {}.",
        target.remote
    )))
}

pub fn find_references(
    target: PathBuf,
    root: PathBuf,
    written_root: PathBuf,
    config: &Config,
) -> Report {
    let home = home_dir();
    let written = std::iter::once(written_root)
        .chain(home.iter().cloned())
        .collect::<Vec<_>>();
    let mut roots = vec![root.clone()];
    roots.extend(
        config
            .resolved_reference_roots()
            .into_iter()
            .map(|path| forgebraid_core::canonicalize(&path).unwrap_or(path)),
    );
    references::find(&Search {
        aliases: references::aliases_of(&target, &written),
        target,
        roots,
        projects_root: Some(root),
        home,
        include_inside: false,
    })
}

#[derive(Debug, Clone, Copy)]
pub enum OpenAction {
    Folder,
    Editor,
    Terminal,
}

#[derive(Debug, Clone)]
pub enum OpenError {
    EditorNotConfigured,
    Other(String),
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

pub fn open(path: &Path, action: OpenAction, config: &Config) -> Result<(), OpenError> {
    if matches!(action, OpenAction::Terminal) {
        return terminal::open(path, config);
    }
    if matches!(action, OpenAction::Editor) {
        use forgebraid_core::editor::{self, EditorError};
        return editor::plan(config, path)
            .and_then(|plan| editor::spawn(&plan))
            .map(|_| ())
            .map_err(|error| match error {
                EditorError::NotConfigured => OpenError::EditorNotConfigured,
                error => OpenError::Other(display_error(error)),
            });
    }

    if !path.exists() {
        return Err(display_error(format!("{} no longer exists.", path.display())).into());
    }
    let mut command = forgebraid_core::command(if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    });
    command.arg(path);
    spawn_detached(command).map_err(OpenError::Other)
}

pub fn spawn_detached(mut command: Command) -> Result<(), String> {
    forgebraid_core::detach(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            display_error(format!(
                "Could not launch {}: {error}",
                command.get_program().to_string_lossy()
            ))
        })?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn test_git(path: &Path) -> Command {
        let mut command = Command::new("git");
        for (key, _) in
            std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
        {
            command.env_remove(key);
        }
        command.arg("-C").arg(path);
        command
    }

    fn init_repo(path: &Path) {
        assert!(
            test_git(path)
                .args(["init", "-q", "--template=", "-b", "main"])
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn confirmed_commit_rechecks_both_branch_and_head() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        fs::write(path.join("staged"), "new content").unwrap();
        git_ops::stage(path, &[PathBuf::from("staged")]).unwrap();
        let unborn = Revision::from(&git::status(path).unwrap());

        assert!(
            test_git(path)
                .args(["symbolic-ref", "HEAD", "refs/heads/other"])
                .status()
                .unwrap()
                .success()
        );
        let check = |revision| {
            run_git_action(
                path,
                &Config::default(),
                GitAction::Commit(CommitTarget {
                    revision,
                    message: "should not be committed".into(),
                }),
            )
        };
        assert!(
            check(unborn.clone())
                .unwrap_err()
                .contains("branch or HEAD changed")
        );
        assert!(git::status(path).unwrap().head.is_none());

        assert!(
            test_git(path)
                .args(["symbolic-ref", "HEAD", "refs/heads/main"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            test_git(path)
                .args([
                    "-c",
                    "user.name=Test User",
                    "-c",
                    "user.email=test@invalid.example",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "commit",
                    "-qm",
                    "first commit"
                ])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            check(unborn)
                .unwrap_err()
                .contains("branch or HEAD changed")
        );
    }

    #[test]
    fn diff_indexes_file_paths_without_losing_raw_submodule_output() {
        let text = "Submodule lib abc..def:\n  > Updated lib\n\
                    diff --git a/two words b/two words\n\
                    --- a/two words\t\n\
                    +++ b/two words\t\n\
                    @@ -1 +1 @@\n-old\n+new\n\
                    diff --git a/old b/new\n\
                    rename from old\nrename to new\n\
                    diff --cc merge conflict.txt\n\
                    --- a/merge conflict.txt\n+++ b/merge conflict.txt\n\
                    @@@ -1,1 -1,1 +1,1 @@@\n--old\n++merged\n\
                    diff --combined a/another conflict.txt\n\
                    @@@ -1,1 -1,1 +1,1 @@@\n++other\n\
                    diff --git a/image b/preview.bin b/image b/preview.bin\n\
                    Binary files a/image b/preview.bin and b/image b/preview.bin differ\n\
                    diff --git \"a/with\\t tab.bin\" \"b/with\\t tab.bin\"\n\
                    Binary files differ\n";
        let diff = Diff::new(text.into());
        assert_eq!(diff.text, text);
        assert_eq!(
            diff.files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>(),
            [
                "two words",
                "new",
                "merge conflict.txt",
                "a/another conflict.txt",
                "image b/preview.bin",
                "with\\t tab.bin"
            ]
        );
        assert!(diff.text[diff.files[0].range.clone()].ends_with("+new\n"));
        assert!(diff.text[diff.files[1].range.clone()].ends_with("rename to new\n"));
        assert!(diff.text[diff.files[2].range.clone()].ends_with("++merged\n"));
        assert!(diff.text[diff.files[3].range.clone()].ends_with("++other\n"));
    }

    #[test]
    fn quoted_diff_paths_are_decoded_in_index_and_patch_headers() {
        let old = r#""a/\321\202\320\265\321\201\321\202.txt""#;
        let new = r#""b/\321\204\320\260\320\271\320\273.txt""#;
        let from = old.replace("a/", "");
        let to = new.replace("b/", "");
        let patch = format!(
            "diff --git {old} {new}\nrename from {from}\nrename to {to}\n--- {old}\n+++ {new}\n@@ -1 +1 @@\n-x\n+y\ndiff --cc {to}\n"
        );
        let diff = Diff::new(patch.clone());
        assert_eq!(diff.text, patch);
        assert_eq!(diff.files[0].name, "файл.txt");
        assert_eq!(diff.files[1].name, "файл.txt");
        let headers: Vec<_> = diff.text.lines().filter_map(display_diff_header).collect();
        assert_eq!(
            headers,
            [
                "diff --git a/тест.txt b/файл.txt",
                "rename from тест.txt",
                "rename to файл.txt",
                "--- a/тест.txt",
                "+++ b/файл.txt",
                "diff --cc файл.txt",
            ]
        );
        assert_eq!(
            display_diff_header(&format!("Binary files {old} and {new} differ")).as_deref(),
            Some("Binary files a/тест.txt and b/файл.txt differ")
        );
    }

    #[test]
    fn lists_changes_and_stages_only_the_selected_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        let selected = "two words [file].txt";
        fs::write(path.join(selected), "selected text").unwrap();
        fs::write(path.join("other.txt"), "other text").unwrap();
        let checkout = CheckoutKind::Repository;
        let config = Config::default();
        let listed = git_action(path, checkout, &config, GitAction::ChangedFiles);
        let files = listed.files.unwrap();
        let file = files.iter().find(|file| file.path == selected).unwrap();
        let staged = git_action(path, checkout, &config, stage_file(file).unwrap());
        assert!(matches!(staged.outcome, Ok(GitOutcome::Done(_))));
        let changes = staged.state.status.unwrap().changes;
        assert_eq!((changes.staged, changes.untracked), (1, 1));
        let diff = git_action(path, checkout, &config, GitAction::Diff(DiffScope::Staged));
        assert!(matches!(
            diff.outcome,
            Ok(GitOutcome::Diff(DiffScope::Staged, text)) if text.text.contains("+selected text") && !text.text.contains("other text")
        ));
        let files = staged.files.unwrap();
        let file = files.iter().find(|file| file.path == selected).unwrap();
        let unstaged = git_action(path, checkout, &config, unstage_file(file).unwrap());
        assert!(matches!(unstaged.outcome, Ok(GitOutcome::Done(_))));
        let changes = unstaged.state.status.unwrap().changes;
        assert_eq!((changes.staged, changes.untracked), (0, 2));
        assert_eq!(
            fs::read_to_string(path.join(selected)).unwrap(),
            "selected text"
        );
    }

    #[test]
    fn staging_rejects_a_selected_file_replaced_by_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        let selected = path.join("selected");
        fs::write(&selected, "old file").unwrap();
        let action = stage_file(&git::changed_files(path).unwrap()[0]).unwrap();

        fs::remove_file(&selected).unwrap();
        fs::create_dir(&selected).unwrap();
        fs::write(selected.join("private"), "new file").unwrap();
        let result = git_action(path, CheckoutKind::Repository, &Config::default(), action);
        assert!(matches!(result.outcome, Err(error) if error.contains("stale")));
        assert_eq!(result.state.status.unwrap().changes.staged, 0);
    }

    #[test]
    fn pushurl_equal_to_work_fetch_is_in_the_confirmed_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        let destination = "https://work.example/team/project.git";
        let local = dir.path().join("local.git");
        let configure = |args: &[&str]| {
            assert!(test_git(path).args(args).status().unwrap().success());
        };
        configure(&["remote", "add", "origin", destination]);
        configure(&[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            local.to_str().unwrap(),
        ]);
        configure(&[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            destination,
        ]);

        let target = PushTarget {
            revision: Revision::from(&git::status(path).unwrap()),
            remote: "origin".into(),
        };
        let Ok(GitOutcome::PreparedPush(confirmation)) =
            prepare_push(path, &Config::default(), target)
        else {
            panic!("expected a push confirmation");
        };
        assert!(confirmation.is_work());
        assert_eq!(
            confirmation.destinations,
            [
                Destination {
                    url: local.display().to_string(),
                    ownership: Ownership::Local
                },
                Destination {
                    url: destination.into(),
                    ownership: Ownership::Work
                },
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "APFS refuses file names that are not valid UTF-8"
    )]
    fn stages_and_unstages_a_non_utf8_path_without_touching_its_lossy_alias() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        let raw = Path::new(OsStr::from_bytes(b"file-\xff"));
        let alias = raw.to_string_lossy();
        fs::write(path.join(raw), "raw").unwrap();
        fs::write(path.join(alias.as_ref()), "alias").unwrap();
        let files = git::changed_files(path).unwrap();
        let selected = files.iter().find(|file| file.raw_path == raw).unwrap();
        change_file(path, selected, true).unwrap();
        let files = git::changed_files(path).unwrap();
        let selected = files.iter().find(|file| file.raw_path == raw).unwrap();
        assert_eq!(selected.staged, 'A');
        assert!(
            files
                .iter()
                .any(|file| file.raw_path == Path::new(alias.as_ref())
                    && file.kind == ChangeKind::Untracked)
        );
        change_file(path, selected, false).unwrap();
        assert!(
            git::changed_files(path)
                .unwrap()
                .iter()
                .all(|file| file.kind == ChangeKind::Untracked)
        );
    }

    #[test]
    fn unstage_uses_both_rename_paths_but_leaves_a_copy_source_alone() {
        let mut file = ChangedFile {
            path: "new name".into(),
            original_path: Some("old name".into()),
            raw_path: "new name".into(),
            raw_original_path: Some("old name".into()),
            staged: 'R',
            unstaged: '.',
            kind: ChangeKind::Renamed,
        };
        assert!(stage_file(&file).is_none());
        assert!(unstage_file(&file).is_some());
        assert_eq!(
            file_paths(&file, file.staged).unwrap(),
            [PathBuf::from("new name"), PathBuf::from("old name")]
        );
        file.staged = 'C';
        assert_eq!(
            file_paths(&file, file.staged).unwrap(),
            [PathBuf::from("new name")]
        );
        file.staged = 'R';
        file.raw_original_path = None;
        assert!(unstage_file(&file).is_none());
    }

    #[test]
    fn reference_search_includes_the_projects_root_and_configured_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(dir.path()).unwrap();
        let projects = root.join("projects");
        let external = root.join("external");
        let target = projects.join("group").join("project");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir(&external).unwrap();
        let outside = external.join("notes.md");
        let other = projects.join("other.md");
        for file in [&outside, &other, &target.join("inside.md")] {
            fs::write(file, format!("Project is at {}.\n", target.display())).unwrap();
        }
        let report = find_references(
            target,
            projects.clone(),
            projects,
            &Config {
                reference_roots: Some(vec![external]),
                ..Config::default()
            },
        );
        assert_eq!(
            report
                .references
                .iter()
                .map(|reference| reference.file.as_path())
                .collect::<Vec<_>>(),
            [&outside, &other]
        );
    }

    #[cfg(unix)]
    #[test]
    fn references_match_a_written_root_alias_and_walk_the_canonical_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = forgebraid_core::canonicalize(dir.path())
            .unwrap()
            .join("projects");
        let alias = dir.path().join("projects-link");
        let target = root.join("team/project");
        fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let outside = root.join("another/references.md");
        fs::create_dir(outside.parent().unwrap()).unwrap();
        fs::write(
            &outside,
            format!("{}\nteam/project\n", alias.join("team/project").display()),
        )
        .unwrap();
        fs::write(target.join("inside.md"), format!("{}\n", target.display())).unwrap();
        let config = Config {
            reference_roots: Some(Vec::new()),
            ..Config::default()
        };
        let report = find_references(target, root, alias, &config);
        assert_eq!(report.references.len(), 2);
        assert!(
            report
                .references
                .iter()
                .all(|reference| reference.file == outside)
        );
        assert_eq!(report.references[1].form, references::Form::RootRelative);
    }
}
