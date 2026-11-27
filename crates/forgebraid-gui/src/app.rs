use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use forgebraid_core::agents::Agent;
use forgebraid_core::references::{self, Report};
use forgebraid_core::{Config, Project, ScanOptions, scan};
use iced::widget::operation::snap_to;
use iced::widget::scrollable::RelativeOffset;
use iced::widget::text_editor;
use iced::{Subscription, Task, Theme};

use crate::Args;
use crate::catalogue::{
    self, Filters, GitFilter, GroupFilter, HostingFilter, Placement, ProjectKind, Sort,
};
use crate::project_actions::{
    self, GitAction, GitCompletion, GitOutcome, OpenAction, ProjectActivity, PushConfirmation,
    PushTarget,
};
use crate::theme::{self, ThemeChoice};
use crate::worker;

pub const LIST_SCROLL: &str = "project-list";
pub const DETAILS_SCROLL: &str = "project-details";
pub const DIFF_SCROLL: &str = "project-diff";

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    Scanned(Result<Arc<Snapshot>, String>),
    Search(String),
    Kind(ProjectKind),
    Group(GroupFilter),
    Hosting(HostingFilter),
    GitFilter(GitFilter, bool),
    Agent(Agent, bool),
    Sort(Sort),
    ClearFilters,
    Select(PathBuf),
    Theme(ThemeChoice),
    ThemeLoaded(Result<Theme, String>),
    Project(PathBuf, ProjectMessage),
    GitFinished(PathBuf, Result<GitCompletion, String>),
    ReferencesFound(PathBuf, Result<Arc<Report>, String>),
    OpenFinished(PathBuf, Result<(), String>),
}

#[derive(Debug, Clone)]
pub enum ProjectMessage {
    Git(GitAction),
    CloseDiff,
    EditCommit(text_editor::Action),
    SelectPushRemote(String),
    PreparePush(String),
    ConfirmPush(PushConfirmation),
    CancelPush,
    FindReferences,
    Open(OpenAction),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    pub projects: Vec<Project>,
    pub unreadable: Vec<PathBuf>,
    written_root: PathBuf,
    pub config: Config,
}

pub struct App {
    args: Args,
    pub snapshot: Option<Arc<Snapshot>>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub filters: Filters,
    pub sort: Sort,
    placements: Vec<Placement>,
    pub groups: Vec<GroupFilter>,
    pub hosts: Vec<HostingFilter>,
    visible: Vec<usize>,
    selected: Option<usize>,
    preferred_path: Option<PathBuf>,
    activity: HashMap<PathBuf, ProjectActivity>,
    empty_activity: ProjectActivity,
    pub editor: Option<OsString>,
    pub theme_choice: ThemeChoice,
    pub theme_file: Option<PathBuf>,
    file_theme: Option<Theme>,
    pub theme_error: Option<String>,
}

impl App {
    pub fn new(args: Args, theme_file: Option<PathBuf>) -> (Self, Task<Message>) {
        let (theme_file, mut theme_error) = match theme_file.map(std::path::absolute).transpose() {
            Ok(path) => (path, None),
            Err(error) => (
                None,
                Some(format!("Cannot resolve theme file path: {error}")),
            ),
        };
        let file_theme = theme_file
            .as_deref()
            .and_then(|path| match theme::load_theme(path) {
                Ok(theme) => Some(theme),
                Err(error) => {
                    theme_error = Some(format!("{error:#}"));
                    None
                }
            });
        let mut app = Self {
            args,
            snapshot: None,
            scanning: false,
            scan_error: None,
            filters: Filters::default(),
            sort: Sort::default(),
            placements: Vec::new(),
            groups: vec![GroupFilter::All],
            hosts: vec![HostingFilter::All],
            visible: Vec::new(),
            selected: None,
            preferred_path: None,
            activity: HashMap::new(),
            empty_activity: ProjectActivity::default(),
            editor: project_actions::preferred_editor(),
            theme_choice: if theme_file.is_some() {
                ThemeChoice::File
            } else {
                ThemeChoice::System
            },
            theme_file,
            file_theme,
            theme_error,
        };
        let task = app.refresh();
        (app, task)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Refresh => return self.refresh(),
            Message::Scanned(result) => {
                self.scanning = false;
                match result {
                    Ok(snapshot) => {
                        let previous = self.selected().map(|project| project.path.clone());
                        self.snapshot = Some(snapshot);
                        self.placements = catalogue::placements(self.projects());
                        self.groups = catalogue::group_options(&self.placements);
                        self.update_hosts();
                        if !self.groups.contains(&self.filters.group) {
                            self.filters.group = GroupFilter::All;
                        }
                        if let Some(snapshot) = &self.snapshot {
                            self.activity.retain(|path, activity| {
                                activity.files = None;
                                activity.diff = None;
                                activity.confirmation = None;
                                activity.finding_references
                                    || snapshot
                                        .projects
                                        .iter()
                                        .any(|project| &project.path == path)
                            });
                        }
                        self.rebuild_visible();
                        if self.selected().map(|project| project.path.as_path())
                            != previous.as_deref()
                        {
                            return reset_details_scroll();
                        }
                    }
                    Err(error) => self.scan_error = Some(error),
                }
                return Task::none();
            }
            Message::Search(value) => self.filters.search = value,
            Message::Kind(kind) => self.filters.kind = kind,
            Message::Group(group) => self.filters.group = group,
            Message::Hosting(host) => self.filters.hosting = host,
            Message::GitFilter(filter, enabled) => *self.filters.git_mut(filter) = enabled,
            Message::Agent(agent, true) => {
                if !self.filters.agents.contains(&agent) {
                    self.filters.agents.push(agent);
                }
            }
            Message::Agent(agent, false) => self.filters.agents.retain(|item| *item != agent),
            Message::Sort(sort) => self.sort = sort,
            Message::ClearFilters => self.filters = Filters::default(),
            Message::Select(path) => {
                let next = self
                    .visible
                    .iter()
                    .copied()
                    .find(|&i| self.projects()[i].path == path);
                if next.is_some() {
                    self.preferred_path = Some(path);
                    if next != self.selected {
                        self.selected = next;
                        return reset_details_scroll();
                    }
                }
                return Task::none();
            }
            Message::Theme(choice) => {
                self.theme_choice = choice;
                return Task::none();
            }
            Message::ThemeLoaded(Ok(theme)) => {
                self.file_theme = Some(theme);
                self.theme_error = None;
                return Task::none();
            }
            Message::ThemeLoaded(Err(error)) => {
                self.theme_error = Some(error);
                return Task::none();
            }
            Message::Project(path, message) => return self.update_project(path, message),
            Message::GitFinished(path, result) => return self.finish_git(path, result),
            Message::ReferencesFound(path, result) => {
                if self.projects().iter().any(|project| project.path == path) {
                    let activity = self.activity.entry(path).or_default();
                    activity.finding_references = false;
                    activity.references = Some(result);
                } else {
                    self.activity.remove(&path);
                }
                return Task::none();
            }
            Message::OpenFinished(path, result) => {
                if let Some(activity) = self.activity.get_mut(&path) {
                    activity.open_error = result.err();
                }
                return Task::none();
            }
        }

        let previous = self.selected().map(|project| project.path.clone());
        self.rebuild_visible();
        let reset_list = snap_to(LIST_SCROLL, RelativeOffset::START);
        if self.selected().map(|project| project.path.as_path()) == previous.as_deref() {
            reset_list
        } else {
            Task::batch([reset_list, reset_details_scroll()])
        }
    }

    pub fn projects(&self) -> &[Project] {
        self.snapshot
            .as_ref()
            .map_or(&[], |snapshot| &snapshot.projects)
    }

    pub fn visible(&self) -> impl ExactSizeIterator<Item = (&Project, &Placement)> {
        self.visible
            .iter()
            .map(|&i| (&self.projects()[i], &self.placements[i]))
    }

    pub fn selected(&self) -> Option<&Project> {
        self.selected.map(|i| &self.projects()[i])
    }

    pub fn selected_group(&self) -> Option<&Path> {
        self.selected
            .and_then(|i| self.placements[i].group.as_deref())
    }

    pub fn activity(&self, path: &Path) -> &ProjectActivity {
        self.activity.get(path).unwrap_or(&self.empty_activity)
    }

    pub fn can_refresh(&self) -> bool {
        !self.scanning
            && self
                .activity
                .values()
                .all(|activity| activity.git_busy.is_none())
    }

    fn update_hosts(&mut self) {
        self.hosts = catalogue::hosting_options(self.projects());
        if !self.hosts.contains(&self.filters.hosting) {
            self.filters.hosting = HostingFilter::All;
        }
    }

    fn rebuild_visible(&mut self) {
        self.visible = catalogue::matching_indices(
            self.projects(),
            &self.placements,
            &self.filters,
            self.sort,
        );
        if self
            .preferred_path
            .as_ref()
            .is_some_and(|path| !self.projects().iter().any(|project| &project.path == path))
        {
            self.preferred_path = None;
        }
        self.selected = self
            .preferred_path
            .as_ref()
            .and_then(|path| {
                self.visible
                    .iter()
                    .copied()
                    .find(|&i| &self.projects()[i].path == path)
            })
            .or_else(|| self.visible.first().copied());
        if self.preferred_path.is_none() {
            self.preferred_path = self.selected().map(|project| project.path.clone());
        }
    }

    fn refresh(&mut self) -> Task<Message> {
        if !self.can_refresh() {
            return Task::none();
        }
        self.scanning = true;
        self.scan_error = None;
        let args = self.args.clone();
        Task::perform(scan_catalogue(args), Message::Scanned)
    }

    fn update_project(&mut self, path: PathBuf, message: ProjectMessage) -> Task<Message> {
        let Some((snapshot, selected)) = self.snapshot.as_ref().zip(self.selected) else {
            return Task::none();
        };
        let project = &snapshot.projects[selected];
        if project.path != path {
            return Task::none();
        }
        let git = project.git.as_ref();
        let activity = self.activity.entry(path.clone()).or_default();
        match message {
            ProjectMessage::Git(action) => {
                if let Some(git) = git.filter(|_| {
                    !self.scanning && activity.git_busy.is_none() && activity.confirmation.is_none()
                }) {
                    return start_git(
                        path,
                        git.checkout,
                        snapshot.config.clone(),
                        action,
                        activity,
                    );
                }
            }
            ProjectMessage::CloseDiff => activity.diff = None,
            ProjectMessage::EditCommit(action) => {
                if activity.git_busy.is_none() {
                    activity.commit_message.perform(action);
                }
            }
            ProjectMessage::SelectPushRemote(remote) => {
                if activity.confirmation.is_none() {
                    activity.push_remote = Some(remote);
                }
            }
            ProjectMessage::PreparePush(name) => {
                if !self.scanning && activity.git_busy.is_none() && activity.confirmation.is_none()
                {
                    activity.confirmation = git.filter(|git| git.remotes_known).and_then(|git| {
                        let status = git.status.as_ref()?;
                        status.head.as_ref()?;
                        Some(PushConfirmation {
                            target: PushTarget {
                                branch: status.branch.clone()?,
                                remote: git
                                    .remotes
                                    .iter()
                                    .find(|remote| remote.name == name)?
                                    .clone(),
                            },
                            work_destination: None,
                        })
                    });
                }
            }
            ProjectMessage::ConfirmPush(confirmation) => {
                if let Some(git) = git.filter(|_| !self.scanning && activity.git_busy.is_none())
                    && activity.confirmation.as_ref() == Some(&confirmation)
                {
                    activity.confirmation = None;
                    let action = GitAction::Push(
                        confirmation.target,
                        confirmation.work_destination.is_some(),
                    );
                    return start_git(
                        path,
                        git.checkout,
                        snapshot.config.clone(),
                        action,
                        activity,
                    );
                }
            }
            ProjectMessage::CancelPush => activity.confirmation = None,
            ProjectMessage::FindReferences => {
                if !activity.finding_references {
                    activity.finding_references = true;
                    let target = path.clone();
                    let root = snapshot.root.clone();
                    let written_root = snapshot.written_root.clone();
                    let config = snapshot.config.clone();
                    return Task::perform(
                        worker::run("reference search", move || {
                            Arc::new(project_actions::find_references(
                                target,
                                root,
                                written_root,
                                &config,
                            ))
                        }),
                        move |result| Message::ReferencesFound(path.clone(), result),
                    );
                }
            }
            ProjectMessage::Open(action) => {
                activity.open_error = None;
                let target = path.clone();
                let editor = self.editor.clone();
                return Task::perform(
                    worker::run("open project", move || {
                        project_actions::open(&target, action, editor.as_deref())
                    }),
                    move |result| {
                        Message::OpenFinished(path.clone(), result.and_then(|result| result))
                    },
                );
            }
        }
        Task::none()
    }

    fn finish_git(
        &mut self,
        path: PathBuf,
        result: Result<GitCompletion, String>,
    ) -> Task<Message> {
        let Some(activity) = self.activity.get_mut(&path) else {
            return Task::none();
        };
        activity.git_busy = None;
        let GitCompletion {
            state,
            files,
            outcome,
        } = match result {
            Ok(completion) => completion,
            Err(error) => {
                activity.git_result = Some(Err(error));
                return Task::none();
            }
        };
        activity.files = Some(files);
        let mut reset_diff = false;
        match outcome {
            Ok(GitOutcome::Files) => {}
            Ok(GitOutcome::Diff(scope, diff)) => {
                activity.diff = Some((scope, diff));
                reset_diff = true;
            }
            Ok(GitOutcome::Done(message)) => activity.git_result = Some(Ok(message)),
            Ok(GitOutcome::Committed(head)) => {
                activity.commit_message = text_editor::Content::new();
                activity.git_result = Some(Ok(format!("Committed {head}.")));
            }
            Ok(GitOutcome::WorkConfirmation(confirmation)) => {
                activity.confirmation = Some(confirmation)
            }
            Err(error) => activity.git_result = Some(Err(error)),
        }
        if let Some(snapshot) = self.snapshot.as_mut() {
            let snapshot = Arc::make_mut(snapshot);
            if let Some(project) = snapshot
                .projects
                .iter_mut()
                .find(|project| project.path == path)
            {
                project.ownership = Some(state.ownership(&snapshot.config));
                project.git = Some(state);
            }
        }
        let previous = self.selected().map(|project| project.path.clone());
        self.update_hosts();
        self.rebuild_visible();
        if self.selected().map(|project| project.path.as_path()) != previous.as_deref() {
            reset_details_scroll()
        } else if reset_diff && previous == Some(path) {
            snap_to(DIFF_SCROLL, RelativeOffset::START)
        } else {
            Task::none()
        }
    }

    pub fn theme(&self) -> Option<Theme> {
        self.theme_choice.resolve(self.file_theme.as_ref())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        self.theme_file
            .as_ref()
            .map_or_else(Subscription::none, |path| {
                Subscription::run_with(path.clone(), |path| theme::watch(path))
                    .map(Message::ThemeLoaded)
            })
    }
}

fn reset_details_scroll() -> Task<Message> {
    Task::batch([
        snap_to(DETAILS_SCROLL, RelativeOffset::START),
        snap_to(DIFF_SCROLL, RelativeOffset::START),
    ])
}

fn start_git(
    path: PathBuf,
    checkout: forgebraid_core::git::CheckoutKind,
    config: Config,
    action: GitAction,
    activity: &mut ProjectActivity,
) -> Task<Message> {
    activity.git_busy = Some(action.label());
    activity.git_result = None;
    if matches!(
        action,
        GitAction::Diff(_)
            | GitAction::Stage(_)
            | GitAction::Unstage(_)
            | GitAction::Commit(_)
            | GitAction::Pull
    ) {
        activity.diff = None;
    }
    let target = path.clone();
    Task::perform(
        worker::run("Git action", move || {
            project_actions::git_action(&target, checkout, &config, action)
        }),
        move |result| Message::GitFinished(path.clone(), result),
    )
}

async fn scan_catalogue(args: Args) -> Result<Arc<Snapshot>, String> {
    scan_with_timeout(Duration::from_secs(args.scan_timeout_secs), move || {
        load_catalogue(args)
    })
    .await
}

async fn scan_with_timeout(
    timeout: Duration,
    scan: impl FnOnce() -> Result<Snapshot> + Send + 'static,
) -> Result<Arc<Snapshot>, String> {
    tokio::time::timeout(timeout, worker::run("scan", scan))
        .await
        .map_err(|_| format!("Scan timed out after {timeout:?}. Try Refresh again."))??
        .map(Arc::new)
        .map_err(|error| format!("{error:#}"))
}

fn load_catalogue(args: Args) -> Result<Snapshot> {
    let config = match args.config {
        Some(path) => Config::load(&path)?,
        None => match Config::default_path() {
            Some(path) => Config::load_or_default(&path)?,
            None => Config::default(),
        },
    };
    let root = args
        .root
        .or_else(|| config.resolved_projects_root())
        .context("Pass --root or set projects_root in the config.")?;
    let catalogue = scan(&root, &config, &ScanOptions::default())?;
    Ok(Snapshot {
        root: catalogue.root,
        written_root: references::absolute(&root),
        projects: catalogue.projects,
        unreadable: catalogue.unreadable,
        config,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use clap::Parser;

    use super::*;

    #[test]
    fn loads_explicit_config_and_prefers_the_root_override() {
        let dir = tempfile::tempdir().unwrap();
        let configured = dir.path().join("configured");
        let override_root = dir.path().join("override");
        let config = dir.path().join("config.toml");
        fs::create_dir(&configured).unwrap();
        fs::create_dir(&override_root).unwrap();
        let mut table = toml::Table::new();
        table.insert(
            "projects_root".into(),
            configured.display().to_string().into(),
        );
        fs::write(&config, toml::to_string(&table).unwrap()).unwrap();

        let mut args = Args {
            root: None,
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        assert_eq!(
            load_catalogue(args.clone()).unwrap().root,
            configured.canonicalize().unwrap()
        );
        args.root = Some(override_root.clone());
        assert_eq!(
            load_catalogue(args).unwrap().root,
            override_root.canonicalize().unwrap()
        );
    }

    #[test]
    fn refresh_preserves_selection_by_path_when_project_indices_shift() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let config = root.join("config.toml");
        fs::write(&config, "").unwrap();
        let create_project = |name| {
            let project = root.join(name);
            fs::create_dir(&project).unwrap();
            fs::write(project.join(".project.toml"), "").unwrap();
            project.canonicalize().unwrap()
        };
        create_project("beta");
        let gamma = create_project("gamma");

        let args = Args {
            root: Some(root.clone()),
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let (mut app, _task) = App::new(args.clone(), None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args.clone()).unwrap(),
        ))));
        let _ = app.update(Message::Select(gamma.clone()));
        assert_eq!(app.selected().unwrap().path, gamma);

        let _ = app.update(Message::Search("beta".into()));
        assert_eq!(app.selected().unwrap().path.file_name().unwrap(), "beta");
        let _ = app.update(Message::Search("missing".into()));
        assert!(app.selected().is_none());
        let _ = app.update(Message::ClearFilters);
        assert_eq!(app.selected().unwrap().path, gamma);

        let alpha = create_project("alpha");
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args.clone()).unwrap(),
        ))));
        assert_eq!(app.selected().unwrap().path, gamma);

        let _ = app.update(Message::Scanned(Err("scan failed".into())));
        assert_eq!(app.selected().unwrap().path, gamma);
        assert_eq!(app.projects().len(), 3);

        fs::remove_dir_all(gamma).unwrap();
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args).unwrap(),
        ))));
        assert_eq!(app.selected().unwrap().path, alpha);
    }

    #[test]
    fn startup_uses_the_file_theme_without_waiting_for_the_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let palette = dir.path().join("theme.toml");
        fs::write(
            &palette,
            "background = \"#123456\"\nforeground = \"#FFFFFF\"\naccent = \"#333399\"\n",
        )
        .unwrap();
        let args = Args::try_parse_from(["forgebraid"]).unwrap();
        let (app, _task) = App::new(args, Some(palette));
        assert_eq!(app.theme_choice, ThemeChoice::File);
        assert_eq!(
            app.theme().unwrap().palette().background,
            "#123456".parse().unwrap()
        );
        assert!(app.theme_error.is_none());
    }

    #[test]
    fn scan_timeout_allows_refresh_and_preserves_the_previous_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        fs::write(&config, "").unwrap();
        let args = Args {
            root: Some(dir.path().into()),
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let original = Arc::new(load_catalogue(args.clone()).unwrap());
        let (mut app, _task) = App::new(args.clone(), None);
        let _ = app.update(Message::Scanned(Ok(original.clone())));
        let _ = app.update(Message::Refresh);
        assert!(!app.can_refresh());

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let timed_out = runtime.block_on(scan_with_timeout(Duration::from_millis(10), move || {
            let _ = wait.recv();
            anyhow::bail!("late scan failure");
        }));
        assert!(timed_out.as_ref().unwrap_err().contains("Scan timed out"));
        let _ = app.update(Message::Scanned(timed_out));
        assert!(app.can_refresh());
        assert!(Arc::ptr_eq(app.snapshot.as_ref().unwrap(), &original));
        assert!(app.scan_error.is_some());

        let _ = app.update(Message::Refresh);
        assert!(app.scan_error.is_none());
        let latest = runtime.block_on(scan_catalogue(args));
        assert!(latest.is_ok());
        let _ = app.update(Message::Scanned(latest));
        assert!(app.can_refresh());
        assert!(!Arc::ptr_eq(app.snapshot.as_ref().unwrap(), &original));
        drop(release);
    }

    #[test]
    fn a_first_push_click_cannot_accept_the_work_warning() {
        use forgebraid_core::git::{CheckoutKind, GitState, Remote, Status};
        use forgebraid_core::remote::RemoteLocation;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("project");
        fs::create_dir(&path).unwrap();
        fs::write(path.join(".project.toml"), "").unwrap();
        let config = root.join("config.toml");
        fs::write(&config, "").unwrap();
        let args = Args {
            root: Some(root),
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let mut snapshot = load_catalogue(args.clone()).unwrap();
        let destination = "https://work.example/team/project.git";
        snapshot.projects[0].git = Some(GitState {
            checkout: CheckoutKind::Repository,
            status: Some(Status {
                branch: Some("main".into()),
                head: Some("abc123".into()),
                ..Status::default()
            }),
            remotes: vec![Remote {
                name: "origin".into(),
                url: destination.into(),
                location: RemoteLocation::parse(destination),
                push_urls: Vec::new(),
                push_locations: Vec::new(),
            }],
            remotes_known: true,
            errors: Vec::new(),
        });
        let (mut app, _task) = App::new(args, None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        let send = |app: &mut App, action| app.update(Message::Project(path.clone(), action));
        let _ = send(&mut app, ProjectMessage::PreparePush("origin".into()));
        let first = app.activity(&path).confirmation.clone().unwrap();
        let _first_task = send(&mut app, ProjectMessage::ConfirmPush(first.clone()));
        assert_eq!(app.activity(&path).git_busy, Some("Push"));
        let warning = PushConfirmation {
            target: first.target.clone(),
            work_destination: Some(destination.into()),
        };
        let _ = app.update(Message::GitFinished(
            path.clone(),
            Ok(GitCompletion {
                state: app.selected().unwrap().git.clone().unwrap(),
                files: Ok(Arc::from([])),
                outcome: Ok(GitOutcome::WorkConfirmation(warning.clone())),
            }),
        ));
        let _ = send(&mut app, ProjectMessage::ConfirmPush(first));
        assert!(app.activity(&path).git_busy.is_none());
        assert_eq!(app.activity(&path).confirmation.as_ref(), Some(&warning));
        let _work_task = send(&mut app, ProjectMessage::ConfirmPush(warning));
        assert_eq!(app.activity(&path).git_busy, Some("Push"));
        assert!(app.activity(&path).confirmation.is_none());
    }
}
