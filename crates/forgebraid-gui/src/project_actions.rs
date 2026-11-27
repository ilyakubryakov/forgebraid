use std::ffi::{OsStr, OsString};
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

use crate::agent_hub::{HubActivity, OpenRequest};

pub fn display_error(error: impl std::fmt::Display) -> String {
    redact_url(&error.to_string())
}

#[derive(Debug, Clone)]
pub enum GitAction {
    ChangedFiles,
    Diff(DiffScope),
    Stage(ChangedFile),
    Unstage(ChangedFile),
    Commit(CommitTarget),
    Fetch,
    Pull,
    PreparePush(PushTarget),
    Push(PushConfirmation),
}

impl GitAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ChangedFiles => "List changed files",
            Self::Diff(DiffScope::Unstaged) => "Unstaged diff",
            Self::Diff(DiffScope::Staged) => "Staged diff",
            Self::Stage(_) => "Stage",
            Self::Unstage(_) => "Unstage",
            Self::Commit(_) => "Commit",
            Self::Fetch => "Fetch",
            Self::Pull => "Pull",
            Self::PreparePush(_) => "Checking push destinations",
            Self::Push(_) => "Push",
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
        let work_push = matches!(&self.action, ConfirmationAction::Push(push) if push.is_work());
        self.id == id && (!work_push || prompt_ready(self.shown_at, now))
    }

    pub fn into_git_action(self) -> GitAction {
        match self.action {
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
    Files,
    Diff(DiffScope, Arc<str>),
    Done(String),
    Committed(String),
    PreparedPush(PushConfirmation),
}

#[derive(Debug, Clone)]
pub struct GitCompletion {
    pub state: GitState,
    pub files: Result<Arc<[ChangedFile]>, String>,
    pub outcome: Result<GitOutcome, String>,
}

#[derive(Default)]
pub struct ProjectActivity {
    pub git_busy: Option<&'static str>,
    pub git_needs_close_warning: bool,
    pub push_selection_epoch: u64,
    pub git_result: Option<Result<String, String>>,
    pub diff: Option<(DiffScope, Arc<str>)>,
    pub commit_message: text_editor::Content,
    pub push_remote: Option<String>,
    pub confirmation: Option<Confirmation>,
    pub files: Option<Result<Arc<[ChangedFile]>, String>>,
    pub finding_references: bool,
    pub references: Option<Result<Arc<Report>, String>>,
    pub open_error: Option<String>,
    pub opening: bool,
    pub pending_open: Option<(u64, OpenRequest, Instant)>,
    pub hub: HubActivity,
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
        GitAction::ChangedFiles => return Ok(GitOutcome::Files),
        GitAction::Diff(scope) => {
            return git_ops::diff(path, scope)
                .map(|diff| GitOutcome::Diff(scope, Arc::from(diff)))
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
        GitAction::Fetch => git_ops::fetch(path, None).map(|()| "Fetch complete."),
        GitAction::Pull => git_ops::pull_ff_only(path).map(|()| "Pull complete."),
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
            .map(|path| std::fs::canonicalize(&path).unwrap_or(path)),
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
}

pub fn preferred_editor() -> Option<OsString> {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.to_string_lossy().trim().is_empty())
}

pub fn open(path: &Path, action: OpenAction, editor: Option<&OsStr>) -> Result<(), String> {
    let mut command = match action {
        OpenAction::Folder => Command::new(if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer.exe"
        } else {
            "xdg-open"
        }),
        OpenAction::Editor => {
            let editor = editor.ok_or("Set VISUAL or EDITOR to open a project in an editor.")?;
            let (program, args) = editor_args(editor)?;
            if terminal_editor(&program, &args) {
                return Err("This editor or wrapper may need a terminal. Set VISUAL to a GUI editor executable or open it from your terminal.".into());
            }
            let mut command = Command::new(program);
            command.args(args);
            command
        }
    };

    if !path.exists() {
        return Err(display_error(format!(
            "{} no longer exists.",
            path.display()
        )));
    }
    command.arg(path);
    spawn_detached(command)
}

fn terminal_editor(program: &OsStr, args: &[String]) -> bool {
    let terminal = |program: &OsStr| {
        let name = Path::new(program)
            .file_name()
            .unwrap_or(program)
            .to_string_lossy();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        let name = name
            .trim_start_matches('.')
            .strip_suffix("-wrapped")
            .unwrap_or(name);
        let emacs = name.starts_with("emacs") || name == "emacsclient";
        let terminal_flag = args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-nw" | "-t" | "--no-window-system" | "--tty" | "--terminal" | "--batch" | "-batch"
            )
        });
        let graphical_client = args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-c" | "--create-frame"));
        matches!(
            name,
            "vi" | "vim"
                | "vim.basic"
                | "vim.tiny"
                | "nvim"
                | "nano"
                | "pico"
                | "helix"
                | "hx"
                | "micro"
                | "kak"
                | "kakoune"
                | "ne"
                | "ed"
                | "joe"
                | "mcedit"
                | "notepad-tui"
                | "neovim"
                | "view"
                | "vimdiff"
                | "nvimdiff"
                | "rview"
                | "rvim"
                | "env"
                | "sh"
                | "bash"
                | "zsh"
                | "fish"
                | "dash"
                | "ksh"
        ) || emacs
            && (name.contains("nox") || terminal_flag || name == "emacsclient" && !graphical_client)
    };
    if terminal(program) {
        return true;
    }
    let path = Path::new(program);
    let resolved = if path.components().count() > 1 {
        path.canonicalize().ok()
    } else {
        std::env::var_os("PATH").and_then(|search| {
            std::env::split_paths(&search)
                .map(|dir| dir.join(path))
                .find(|candidate| candidate.is_file())
                .and_then(|candidate| candidate.canonicalize().ok())
        })
    };
    resolved.is_some_and(|path| terminal(path.as_os_str()))
}

pub fn spawn_detached(mut command: Command) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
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

fn editor_args(editor: &OsStr) -> Result<(OsString, Vec<String>), String> {
    let Some(text) = editor.to_str().filter(|_| !Path::new(editor).is_file()) else {
        return Ok((editor.to_owned(), Vec::new()));
    };
    let mut args = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            word.get_or_insert_default().push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            word.get_or_insert_default();
        } else if quote.is_none() && ch.is_whitespace() {
            args.extend(word.take());
        } else {
            word.get_or_insert_default().push(ch);
        }
    }
    if quote.is_some() || escaped {
        return Err("VISUAL or EDITOR contains an unfinished quote or escape.".into());
    }
    args.extend(word);
    let mut args = args.into_iter();
    let program = args
        .next()
        .filter(|arg| !arg.is_empty())
        .ok_or("VISUAL or EDITOR is missing the editor command.")?;
    Ok((program.into(), args.collect()))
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
            Ok(GitOutcome::Diff(DiffScope::Staged, text)) if text.contains("+selected text") && !text.contains("other text")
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
    fn stages_and_unstages_a_non_utf8_path_without_touching_its_lossy_alias() {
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
    fn terminal_editors_are_refused_before_spawning() {
        for editor in ["vim", "nvim", "nano", "helix", "emacs -nw", "micro", "kak"] {
            let dir = tempfile::tempdir().unwrap();
            assert!(
                open(dir.path(), OpenAction::Editor, Some(OsStr::new(editor)))
                    .unwrap_err()
                    .contains("need a terminal")
            );
        }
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
        let projects = dir.path().join("projects");
        let external = dir.path().join("external");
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
        let root = dir.path().canonicalize().unwrap().join("projects");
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

    #[test]
    fn editor_arguments_are_literal_and_allow_quoted_paths() {
        let (program, args) = editor_args(OsStr::new(
            r#""/example/My Editor" --flag 'two words' '$(a command)'"#,
        ))
        .unwrap();
        assert_eq!(program, "/example/My Editor");
        assert_eq!(args, ["--flag", "two words", "$(a command)"]);
        assert!(editor_args(OsStr::new("editor '")).is_err());
    }
}
