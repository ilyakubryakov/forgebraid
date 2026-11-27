use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use forgebraid_core::Config;
use forgebraid_core::config::home_dir;
use forgebraid_core::git::{self, ChangeKind, ChangedFile, CheckoutKind, GitState, Remote};
use forgebraid_core::git_ops::{self, DiffScope, OpError, PushRequest};
use forgebraid_core::references::{self, Report, Search};
use forgebraid_core::remote::Ownership;
use iced::widget::text_editor;

use crate::catalogue::remote_address;

#[derive(Debug, Clone)]
pub enum GitAction {
    ChangedFiles,
    Diff(DiffScope),
    Stage(ChangedFile),
    Unstage(ChangedFile),
    Commit(String),
    Fetch,
    Pull,
    Push(PushTarget, bool),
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
            Self::Push(..) => "Push",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    pub branch: String,
    pub remote: Remote,
}

impl PushTarget {
    pub fn destinations(&self) -> Vec<String> {
        if self.remote.push_urls.is_empty() {
            vec![remote_address(&self.remote.url)]
        } else {
            self.remote
                .push_urls
                .iter()
                .map(|url| remote_address(url))
                .chain(std::iter::once(self.possible_fetch_destination()))
                .collect()
        }
    }

    fn possible_fetch_destination(&self) -> String {
        format!(
            "{} (may also receive pushes)",
            remote_address(&self.remote.url)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushConfirmation {
    pub target: PushTarget,
    pub work_destination: Option<String>,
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

pub fn file_path_is_lossy(file: &ChangedFile) -> bool {
    std::iter::once(file.path.as_str())
        .chain(file.original_path.as_deref())
        .any(|path| path.contains('\u{fffd}'))
}

fn file_paths(file: &ChangedFile, status: char) -> Option<Vec<PathBuf>> {
    // The status API uses lossy UTF-8. A replacement character can alias a different file.
    if status == '.' || file_path_is_lossy(file) || file.path.ends_with('/') {
        return None;
    }
    let mut paths = vec![PathBuf::from(&file.path)];
    if status == 'R' {
        let source = file
            .original_path
            .as_ref()
            .filter(|path| !path.ends_with('/'))?;
        paths.push(PathBuf::from(source));
    }
    Some(paths)
}

#[derive(Debug, Clone)]
pub enum GitOutcome {
    Files,
    Diff(DiffScope, Arc<str>),
    Done(String),
    Committed(String),
    WorkConfirmation(PushConfirmation),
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
    pub git_result: Option<Result<String, String>>,
    pub diff: Option<(DiffScope, Arc<str>)>,
    pub commit_message: text_editor::Content,
    pub push_remote: Option<String>,
    pub confirmation: Option<PushConfirmation>,
    pub files: Option<Result<Arc<[ChangedFile]>, String>>,
    pub finding_references: bool,
    pub references: Option<Result<Arc<Report>, String>>,
    pub open_error: Option<String>,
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
            .map_err(|error| error.to_string()),
        outcome,
    }
}

fn run_git_action(path: &Path, config: &Config, action: GitAction) -> Result<GitOutcome, String> {
    let result = match action {
        GitAction::ChangedFiles => return Ok(GitOutcome::Files),
        GitAction::Diff(scope) => {
            return git_ops::diff(path, scope)
                .map(|diff| GitOutcome::Diff(scope, Arc::from(diff)))
                .map_err(|error| error.to_string());
        }
        GitAction::Stage(file) => return change_file(path, &file, true),
        GitAction::Unstage(file) => return change_file(path, &file, false),
        GitAction::Commit(message) => {
            return git_ops::commit(path, &message)
                .map(GitOutcome::Committed)
                .map_err(|error| error.to_string());
        }
        GitAction::Fetch => git_ops::fetch(path, None).map(|()| "Fetch complete."),
        GitAction::Pull => git_ops::pull_ff_only(path).map(|()| "Pull complete."),
        GitAction::Push(target, confirm_work) => return push(path, config, target, confirm_work),
    };
    result
        .map(|message| GitOutcome::Done(message.into()))
        .map_err(|error| error.to_string())
}

fn change_file(path: &Path, file: &ChangedFile, stage: bool) -> Result<GitOutcome, String> {
    let files = git::changed_files(path).map_err(|error| error.to_string())?;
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
                let gitlink = entry == Path::new(&file.path)
                    && matches!(file.kind, ChangeKind::Ordinary)
                    && (status == 'M' || !stage && status == 'A')
                    && git::checkout_kind(&full_path).is_some()
                    && !files.iter().any(|other| {
                        let other_path = Path::new(&other.path);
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
        .map_err(|error| error.to_string())
}

fn push(
    path: &Path,
    config: &Config,
    target: PushTarget,
    confirm_work: bool,
) -> Result<GitOutcome, String> {
    let remotes = git::remotes(path).map_err(|error| error.to_string())?;
    if !remotes.contains(&target.remote) {
        return Err("The push remote changed. Review the refreshed remotes and try again.".into());
    }
    // Core omits push URLs equal to the fetch URL even when other push URLs exist.
    if !confirm_work
        && !target.remote.push_urls.is_empty()
        && config.ownership(&target.remote.location) == Ownership::Work
    {
        let work_destination = Some(target.possible_fetch_destination());
        return Ok(GitOutcome::WorkConfirmation(PushConfirmation {
            target,
            work_destination,
        }));
    }
    match git_ops::push(
        path,
        config,
        &PushRequest {
            remote: &target.remote.name,
            branch: Some(&target.branch),
            set_upstream: false,
            confirm_work,
        },
    ) {
        Ok(()) => Ok(GitOutcome::Done(format!(
            "Pushed {} to {}.",
            target.branch, target.remote.name
        ))),
        Err(OpError::WorkRemoteNeedsConfirmation { url, .. }) => {
            Ok(GitOutcome::WorkConfirmation(PushConfirmation {
                target,
                work_destination: Some(remote_address(&url)),
            }))
        }
        Err(error) => Err(error.to_string()),
    }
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
            let mut command = Command::new(program);
            command.args(args);
            command
        }
    };

    let status = command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| {
            format!(
                "Could not launch {}: {error}",
                command.get_program().to_string_lossy()
            )
        })?;
    if !status.success() {
        return Err(format!(
            "{} exited with {status}.",
            command.get_program().to_string_lossy()
        ));
    }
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

    fn init_repo(path: &Path) {
        assert!(
            Command::new("git")
                .arg("init")
                .args(["-q", "--template="])
                .arg(path)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .status()
                .unwrap()
                .success()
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
    fn a_work_push_returns_a_second_confirmation_for_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        init_repo(path);
        let destination = "https://work.example/team/project.git";
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["remote", "add", "origin", destination])
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .status()
                .unwrap()
                .success()
        );
        let target = PushTarget {
            branch: "unborn".into(),
            remote: git::remotes(path).unwrap().remove(0),
        };
        assert!(matches!(
            push(path, &Config::default(), target.clone(), false),
            Ok(GitOutcome::WorkConfirmation(confirmation))
                if confirmation.target == target
                    && confirmation.work_destination.as_deref() == Some(destination)
        ));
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
        file.original_path = Some("bad\u{fffd}name".into());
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
