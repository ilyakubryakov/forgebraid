mod operations;

pub use operations::OPERATION_SCROLL;

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use forgebraid_core::agents::Agent;
use forgebraid_core::references::{self, Report};
use forgebraid_core::{Config, Project, ScanOptions, scan};
use iced::widget::operation::snap_to;
use iced::widget::scrollable::RelativeOffset;
use iced::widget::text_editor;
use iced::{Subscription, Task, Theme, window};

use crate::Args;
use crate::agent_hub::{self, HubReport, OpenRequest};
use crate::catalogue::{
    self, Filters, GitFilter, GroupFilter, HostingFilter, Placement, ProjectKind, Sort,
};
use crate::management;
use crate::project_actions::{
    self, CommitTarget, Confirmation, ConfirmationAction, GitAction, GitCompletion, GitOutcome,
    OpenAction, ProjectActivity, PushTarget, Revision, display_error,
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
    HubLoaded(PathBuf, Result<Arc<HubReport>, String>),
    CheckLiveSessions,
    Manage(management::Message),
    DismissCreateNotice,
    CloseRequested(window::Id),
    WaitForOperations,
    CloseAnyway(window::Id),
    RestartReady,
    WindowOpened,
    StartupChecked(Result<Option<String>, String>),
}

#[derive(Debug, Clone)]
pub enum ProjectMessage {
    Git(GitAction),
    CloseDiff,
    EditCommit(text_editor::Action),
    SelectPushRemote(String),
    PreparePush(String),
    PrepareCommit,
    ConfirmGit(u64),
    CancelGit,
    FindReferences,
    Open(OpenAction),
    LoadHub,
    ShowNonInteractive(bool),
    ToggleDrift(usize),
    HubOpen(OpenRequest),
    ConfirmOpen(u64),
    CancelOpen,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    pub projects: Vec<Project>,
    pub unreadable: Vec<PathBuf>,
    written_root: PathBuf,
    pub config: Config,
    self_source: Option<PathBuf>,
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
    pinned_path: Option<PathBuf>,
    selection_epoch: u64,
    next_confirmation: u64,
    scan_preserve_git: HashSet<PathBuf>,
    rescan: bool,
    focus_after_scan: Option<PathBuf>,
    pub management: Option<management::Screen>,
    pub close_warning: Option<window::Id>,
    pub startup_notice: Option<String>,
    pub create_notice: Option<String>,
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
            pinned_path: None,
            selection_epoch: 0,
            next_confirmation: 0,
            scan_preserve_git: HashSet::new(),
            rescan: false,
            focus_after_scan: None,
            management: None,
            close_warning: None,
            startup_notice: None,
            create_notice: None,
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
        let sorting = matches!(message, Message::Sort(_));
        match message {
            Message::Refresh => {
                self.create_notice = None;
                return self.refresh();
            }
            Message::Scanned(result) => {
                return self.finish_scan(result);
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
                        self.selection_changed();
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
                self.theme_error = Some(display_error(error));
                return Task::none();
            }
            Message::Project(path, message) => return self.update_project(path, message),
            Message::GitFinished(path, result) => return self.finish_git(path, result),
            Message::ReferencesFound(path, result) => {
                if let Some(activity) = self.activity.get_mut(&path) {
                    activity.finding_references = false;
                    activity.references = Some(result.map_err(display_error));
                }
                return Task::none();
            }
            Message::OpenFinished(path, result) => {
                if let Some(activity) = self.activity.get_mut(&path) {
                    activity.opening = false;
                    activity.open_error = result.err().map(display_error);
                }
                return Task::none();
            }
            Message::HubLoaded(path, result) => {
                if let Some(activity) = self.activity.get_mut(&path) {
                    activity.hub.loading = false;
                    activity.hub.expanded_drift = None;
                    activity.hub.report = Some(result.map_err(display_error));
                }
                return Task::none();
            }
            Message::CheckLiveSessions => {
                if let Some(report) = self.selected_hub_report() {
                    Arc::make_mut(report).retain_running();
                }
                return Task::none();
            }
            Message::Manage(message) => return self.update_management(message),
            Message::DismissCreateNotice => {
                self.create_notice = None;
                return Task::none();
            }
            Message::CloseRequested(id) => {
                if self.running_operations().is_empty() {
                    return window::close(id);
                }
                self.close_warning = Some(id);
                return Task::none();
            }
            Message::WaitForOperations => {
                self.close_warning = None;
                return Task::none();
            }
            Message::CloseAnyway(id) if self.close_warning == Some(id) && !self.blocks_close() => {
                return window::close(id);
            }
            Message::CloseAnyway(_) => return Task::none(),
            Message::RestartReady => {
                return if matches!(&self.management, Some(management::Screen::Builds(dialog)) if dialog.restarting)
                {
                    iced::exit()
                } else {
                    Task::none()
                };
            }
            Message::WindowOpened => {
                return Task::future(startup_checked(management::confirm_started));
            }
            Message::StartupChecked(result) => {
                self.startup_notice = result.unwrap_or_else(|error| Some(display_error(error)));
                return Task::none();
            }
        }

        let previous = self.selected().map(|project| project.path.clone());
        if !sorting {
            self.pinned_path = None;
        }
        self.rebuild_visible();
        let reset_list = snap_to(LIST_SCROLL, RelativeOffset::START);
        if self.selected().map(|project| project.path.as_path()) == previous.as_deref() {
            reset_list
        } else {
            self.selection_changed();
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

    pub fn self_source(&self) -> Option<&Path> {
        self.snapshot.as_ref()?.self_source.as_deref()
    }

    pub fn selected_group(&self) -> Option<&Path> {
        self.selected
            .and_then(|i| self.placements[i].group.as_deref())
    }

    pub fn activity(&self, path: &Path) -> &ProjectActivity {
        self.activity.get(path).unwrap_or(&self.empty_activity)
    }

    fn selected_hub_report(&mut self) -> Option<&mut Arc<HubReport>> {
        let path = self.visible_card_project()?.path.clone();
        self.activity
            .get_mut(&path)?
            .hub
            .report
            .as_mut()?
            .as_mut()
            .ok()
    }

    pub fn visible_card_project(&self) -> Option<&Project> {
        if self.management.is_none() && self.close_warning.is_none() {
            self.selected()
        } else {
            None
        }
    }

    pub fn can_refresh(&self) -> bool {
        !self.scanning
    }

    pub fn has_project_operations(&self) -> bool {
        self.activity
            .values()
            .any(|entry| entry.git_busy.is_some() || entry.opening)
    }

    pub fn running_operations(&self) -> Vec<String> {
        let mut running = self
            .activity
            .iter()
            .filter_map(|(path, entry)| {
                entry
                    .git_busy
                    .filter(|_| entry.git_needs_close_warning)
                    .map(|label| display_error(format!("{label} in {}", path.display())))
            })
            .collect::<Vec<_>>();
        if let Some(label) = self.management_operation() {
            running.push(label.into());
        }
        running.sort();
        running
    }

    fn selection_changed(&mut self) {
        self.selection_epoch += 1;
        for activity in self.activity.values_mut() {
            activity.confirmation = None;
            activity.pending_open = None;
        }
    }

    fn confirmation_id(&mut self) -> u64 {
        self.next_confirmation += 1;
        self.next_confirmation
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
        if let Some(path) = &self.pinned_path
            && let Some(index) = self
                .projects()
                .iter()
                .position(|project| &project.path == path)
            && !self.visible.contains(&index)
        {
            self.visible.insert(0, index);
        }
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
        self.scan_preserve_git = self
            .activity
            .iter()
            .filter(|(_, activity)| activity.git_busy.is_some())
            .map(|(path, _)| path.clone())
            .collect();
        self.scan_error = None;
        let args = self.args.clone();
        Task::perform(scan_catalogue(args), Message::Scanned)
    }

    fn finish_scan(&mut self, result: Result<Arc<Snapshot>, String>) -> Task<Message> {
        self.scanning = false;
        let preserve = std::mem::take(&mut self.scan_preserve_git);
        let queued = std::mem::take(&mut self.rescan);
        let mut scroll = Task::none();
        match result {
            Ok(mut snapshot) => {
                let previous = self.selected().map(|project| project.path.clone());
                if !preserve.is_empty() {
                    let by_path: HashMap<_, _> = self
                        .projects()
                        .iter()
                        .filter(|project| preserve.contains(&project.path))
                        .map(|project| (&project.path, &project.git))
                        .collect();
                    let snapshot = Arc::make_mut(&mut snapshot);
                    for project in &mut snapshot.projects {
                        if let Some(git) = by_path.get(&project.path) {
                            project.git.clone_from(git);
                            project.ownership = project
                                .git
                                .as_ref()
                                .map(|git| git.ownership(&snapshot.config));
                        }
                    }
                }
                self.activity.retain(|path, entry| {
                    if !preserve.contains(path) {
                        entry.files = None;
                        entry.diff = None;
                    }
                    entry.git_busy.is_some()
                        || entry.opening
                        || entry.finding_references
                        || entry.hub.loading
                        || snapshot
                            .projects
                            .iter()
                            .any(|project| &project.path == path)
                });
                if !queued
                    && let Some(path) = self.focus_after_scan.take()
                    && snapshot.projects.iter().any(|project| project.path == path)
                {
                    self.preferred_path = Some(path.clone());
                    self.pinned_path = Some(path);
                }
                self.snapshot = Some(snapshot);
                self.placements = catalogue::placements(self.projects());
                self.groups = catalogue::group_options(&self.placements);
                self.update_hosts();
                if !self.groups.contains(&self.filters.group) {
                    self.filters.group = GroupFilter::All;
                }
                self.rebuild_visible();
                if self.selected().map(|project| project.path.as_path()) != previous.as_deref() {
                    self.selection_changed();
                    scroll = reset_details_scroll();
                }
            }
            Err(error) => self.scan_error = Some(display_error(error)),
        }
        if queued {
            Task::batch([scroll, self.refresh()])
        } else {
            scroll
        }
    }

    fn rescan_and_select(&mut self, path: PathBuf) -> Task<Message> {
        self.focus_after_scan = Some(path);
        self.rescan_catalogue()
    }

    fn rescan_catalogue(&mut self) -> Task<Message> {
        if self.scanning {
            self.rescan = true;
            Task::none()
        } else {
            self.refresh()
        }
    }

    fn update_project(&mut self, path: PathBuf, message: ProjectMessage) -> Task<Message> {
        if self.management.is_some() || self.close_warning.is_some() {
            return Task::none();
        }
        let Some((snapshot, selected)) = self.snapshot.clone().zip(self.selected) else {
            return Task::none();
        };
        let project = &snapshot.projects[selected];
        if project.path != path {
            return Task::none();
        }
        self.create_notice = None;
        let id = match message {
            ProjectMessage::PrepareCommit | ProjectMessage::HubOpen(_) => self.confirmation_id(),
            _ => 0,
        };
        let git = project.git.as_ref();
        let activity = self.activity.entry(path.clone()).or_default();
        let git_ready = activity.git_busy.is_none() && activity.confirmation.is_none();
        let mut action_to_start = None;
        match message {
            ProjectMessage::Git(action) if git_ready => action_to_start = Some(action),
            ProjectMessage::Git(_) => {}
            ProjectMessage::CloseDiff => activity.diff = None,
            ProjectMessage::EditCommit(action) => {
                if git_ready {
                    activity.commit_message.perform(action);
                }
            }
            ProjectMessage::SelectPushRemote(remote) => {
                if git_ready {
                    activity.push_remote = Some(remote);
                }
            }
            ProjectMessage::PrepareCommit if git_ready => {
                let message = activity.commit_message.text();
                if let Some(status) = git.and_then(|git| git.status.as_ref())
                    && !message.trim().is_empty()
                {
                    let target = CommitTarget {
                        revision: Revision::from(status),
                        message,
                    };
                    activity.confirmation = Some(Confirmation::new(
                        id,
                        ConfirmationAction::Commit(target),
                        Instant::now(),
                    ));
                }
            }
            ProjectMessage::PreparePush(remote) if git_ready => {
                if let Some(status) = git
                    .filter(|git| {
                        git.remotes_known && git.remotes.iter().any(|item| item.name == remote)
                    })
                    .and_then(|git| git.status.as_ref())
                    .filter(|status| status.branch.is_some() && status.head.is_some())
                {
                    activity.push_selection_epoch = self.selection_epoch;
                    action_to_start = Some(GitAction::PreparePush(PushTarget {
                        revision: Revision::from(status),
                        remote,
                    }));
                }
            }
            ProjectMessage::ConfirmGit(id) if activity.git_busy.is_none() => {
                if activity
                    .confirmation
                    .as_ref()
                    .is_some_and(|confirmation| confirmation.accepts(id, Instant::now()))
                {
                    action_to_start = activity
                        .confirmation
                        .take()
                        .map(Confirmation::into_git_action);
                }
            }
            ProjectMessage::PrepareCommit
            | ProjectMessage::PreparePush(_)
            | ProjectMessage::ConfirmGit(_) => {}
            ProjectMessage::CancelGit => activity.confirmation = None,
            ProjectMessage::FindReferences => {
                if !activity.finding_references {
                    activity.finding_references = true;
                    let target = path.clone();
                    return Task::perform(
                        worker::run("reference search", move || {
                            Arc::new(project_actions::find_references(
                                target,
                                snapshot.root.clone(),
                                snapshot.written_root.clone(),
                                &snapshot.config,
                            ))
                        }),
                        move |result| Message::ReferencesFound(path.clone(), result),
                    );
                }
            }
            ProjectMessage::Open(action)
                if !activity.opening && activity.pending_open.is_none() =>
            {
                let target = path.clone();
                let editor = self.editor.clone();
                return start_open(path, activity, move || {
                    project_actions::open(&target, action, editor.as_deref())
                });
            }
            ProjectMessage::LoadHub if !activity.hub.loading && activity.pending_open.is_none() => {
                activity.hub.loading = true;
                let target = path.clone();
                return Task::perform(
                    worker::run("load agent hub", move || {
                        agent_hub::load(&target, &snapshot.config)
                    }),
                    move |result| {
                        Message::HubLoaded(path.clone(), result.and_then(|result| result))
                    },
                );
            }
            ProjectMessage::ShowNonInteractive(enabled) => {
                activity.hub.show_non_interactive = enabled
            }
            ProjectMessage::ToggleDrift(index) => {
                activity.hub.expanded_drift =
                    (activity.hub.expanded_drift != Some(index)).then_some(index);
            }
            ProjectMessage::HubOpen(request)
                if !activity.opening && activity.pending_open.is_none() =>
            {
                if ProjectKind::of(project) == ProjectKind::Work {
                    activity.pending_open = Some((id, request, Instant::now()));
                } else {
                    let editor = self.editor.clone();
                    let target = path.clone();
                    return start_open(path, activity, move || {
                        request.run(&target, editor.as_deref())
                    });
                }
            }
            ProjectMessage::ConfirmOpen(id) if !activity.opening => {
                if activity
                    .pending_open
                    .as_ref()
                    .is_some_and(|(pending, _, shown)| {
                        *pending == id && project_actions::prompt_ready(*shown, Instant::now())
                    })
                    && let Some((_, request, _)) = activity.pending_open.take()
                {
                    let editor = self.editor.clone();
                    let target = path.clone();
                    return start_open(path, activity, move || {
                        request.run(&target, editor.as_deref())
                    });
                }
            }
            ProjectMessage::CancelOpen => activity.pending_open = None,
            ProjectMessage::Open(_)
            | ProjectMessage::LoadHub
            | ProjectMessage::HubOpen(_)
            | ProjectMessage::ConfirmOpen(_) => {}
        }
        if let Some((action, git)) = action_to_start.zip(git) {
            if self.scanning {
                self.scan_preserve_git.insert(path.clone());
            }
            return start_git(
                path,
                git.checkout,
                snapshot.config.clone(),
                action,
                activity,
            );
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
        activity.git_needs_close_warning = false;
        let GitCompletion {
            state,
            files,
            outcome,
        } = match result {
            Ok(completion) => completion,
            Err(error) => {
                activity.git_result = Some(Err(display_error(error)));
                return Task::none();
            }
        };
        let previous = self.selected().map(|project| project.path.clone());
        let is_selected = previous.as_ref() == Some(&path);
        let id = self.confirmation_id();
        let activity = self.activity.entry(path.clone()).or_default();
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
            Ok(GitOutcome::PreparedPush(confirmation)) => {
                if is_selected && activity.push_selection_epoch == self.selection_epoch {
                    activity.confirmation = Some(Confirmation::new(
                        id,
                        ConfirmationAction::Push(confirmation),
                        Instant::now(),
                    ));
                }
            }
            Err(error) => activity.git_result = Some(Err(display_error(error))),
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
        if is_selected {
            self.preferred_path = Some(path.clone());
            self.pinned_path = Some(path.clone());
        }
        self.update_hosts();
        self.rebuild_visible();
        if self.selected().map(|project| project.path.as_path()) != previous.as_deref() {
            self.selection_changed();
            reset_details_scroll()
        } else if reset_diff && is_selected {
            snap_to(DIFF_SCROLL, RelativeOffset::START)
        } else {
            Task::none()
        }
    }

    pub fn theme(&self) -> Option<Theme> {
        self.theme_choice.resolve(self.file_theme.as_ref())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let theme = self
            .theme_file
            .as_ref()
            .map_or_else(Subscription::none, |path| {
                Subscription::run_with(path.clone(), |path| theme::watch(path))
                    .map(Message::ThemeLoaded)
            });
        let hub = self
            .visible_card_project()
            .and_then(|project| self.activity(&project.path).hub.report.as_ref())
            .and_then(|report| report.as_ref().ok())
            .filter(|report| report.has_live_sessions())
            .map_or_else(Subscription::none, |_| {
                iced::time::every(Duration::from_secs(2)).map(|_| Message::CheckLiveSessions)
            });
        Subscription::batch([
            theme,
            hub,
            window::close_requests().map(Message::CloseRequested),
            window::open_events().map(|_| Message::WindowOpened),
        ])
    }
}

async fn startup_checked(
    confirm: impl FnOnce() -> Result<Option<String>, String> + Send + 'static,
) -> Message {
    let result = worker::run("confirm startup", confirm).await;
    Message::StartupChecked(result.and_then(|result| result))
}

fn start_open(
    path: PathBuf,
    activity: &mut ProjectActivity,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Task<Message> {
    activity.opening = true;
    activity.open_error = None;
    Task::perform(worker::run("open project", work), move |result| {
        Message::OpenFinished(path.clone(), result.and_then(|result| result))
    })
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
    activity.git_needs_close_warning = matches!(action, GitAction::Commit(_) | GitAction::Push(_));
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
        .map_err(|error| display_error(format!("{error:#}")))
}

fn load_config(args: &Args) -> Result<Config> {
    Ok(match &args.config {
        Some(path) => Config::load(path)?,
        None => match Config::default_path() {
            Some(path) => Config::load_or_default(&path)?,
            None => Config::default(),
        },
    })
}

fn load_catalogue(args: Args) -> Result<Snapshot> {
    let config = load_config(&args)?;
    let root = args
        .root
        .or_else(|| config.resolved_projects_root())
        .context("Pass --root or set projects_root in the config.")?;
    let catalogue = scan(&root, &config, &ScanOptions::default())?;
    let source = config.resolved_source_dir(management::built_from());
    let self_source = forgebraid_core::selfbuild::is_source(&source)
        .then(|| source.canonicalize().ok())
        .flatten();
    Ok(Snapshot {
        self_source,
        root: catalogue.root,
        written_root: references::absolute(&root),
        projects: catalogue.projects,
        unreadable: catalogue.unreadable,
        config,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use clap::Parser;

    use super::*;

    pub(super) fn test_args(root: &Path) -> Args {
        Args::parse_from([
            OsStr::new("forgebraid"),
            OsStr::new("--root"),
            root.as_os_str(),
        ])
    }

    #[test]
    fn live_session_ticks_only_run_for_the_visible_project_card() {
        use management::Message as Manage;

        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        fs::write(&config, "").unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join(".project.toml"), "").unwrap();
        let mut args = test_args(temp.path());
        args.config = Some(config);
        let snapshot = load_catalogue(args.clone()).unwrap();
        let path = snapshot.projects[0].path.clone();
        let (mut app, _) = App::new(args, None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        let base_subscriptions = app.subscription().units();

        let (report, pid_dir) = agent_hub::tests::live_report(temp.path(), &path, false);
        let _ = app.update(Message::Project(path.clone(), ProjectMessage::LoadHub));
        let _ = app.update(Message::HubLoaded(path.clone(), Ok(Arc::new(report))));
        assert_eq!(app.subscription().units(), base_subscriptions + 1);
        let _ = app.update(Message::CheckLiveSessions);
        assert_eq!(app.subscription().units(), base_subscriptions + 1);

        let _ = app.update(Message::Search("unmatched".into()));
        assert_eq!(app.subscription().units(), base_subscriptions);
        let _ = app.update(Message::ClearFilters);
        assert_eq!(app.subscription().units(), base_subscriptions + 1);

        fs::remove_dir_all(pid_dir).unwrap();
        let _ = app.update(Message::Manage(Manage::New));
        assert_eq!(app.subscription().units(), base_subscriptions);
        let _ = app.update(Message::CheckLiveSessions);
        let _ = app.update(Message::Manage(Manage::Back));
        assert_eq!(app.subscription().units(), base_subscriptions + 1);

        let activity = app.activity.get_mut(&path).unwrap();
        activity.git_busy = Some("Commit");
        activity.git_needs_close_warning = true;
        let _ = app.update(Message::CloseRequested(window::Id::unique()));
        assert_eq!(app.subscription().units(), base_subscriptions);
        let _ = app.update(Message::CheckLiveSessions);
        let _ = app.update(Message::WaitForOperations);
        assert_eq!(app.subscription().units(), base_subscriptions + 1);

        let _ = app.update(Message::CheckLiveSessions);
        assert_eq!(app.subscription().units(), base_subscriptions);
        let report = app.selected_hub_report().unwrap();
        assert!(report.sessions.live.is_empty());
        assert!(report.sessions.sessions[0].live.is_none());
        assert!(report.resume_plan(0).unwrap().is_ok());
    }

    #[test]
    fn rollback_reviews_are_only_accepted_while_reviewing() {
        use management::{JournalDialog, Message as Manage, RollbackTarget, Screen};

        let temp = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(temp.path()), None);
        let target = RollbackTarget {
            dir: temp.path().join("journal"),
            work: false,
        };
        app.management = Some(Screen::Journal(JournalDialog::default()));

        let reviewed = Message::Manage(Manage::RollbackReviewed(Ok(target.clone())));
        assert_eq!(app.update(reviewed.clone()).units(), 0);
        let Some(Screen::Journal(dialog)) = app.management.as_mut() else {
            panic!("Expected the journal screen");
        };
        assert!(dialog.rollback.confirmation.is_none());
        dialog.rollback.reviewing = true;

        assert_eq!(app.update(reviewed.clone()).units(), 1);
        let Some(Screen::Journal(dialog)) = app.management.as_ref() else {
            panic!("Expected the journal screen");
        };
        assert!(!dialog.rollback.reviewing);
        assert_eq!(
            dialog.rollback.confirmation.as_ref().unwrap().0.dir,
            target.dir
        );

        let _ = app.update(Message::Manage(Manage::CancelRollback));
        assert_eq!(app.update(reviewed).units(), 0);
        let Some(Screen::Journal(dialog)) = app.management.as_ref() else {
            panic!("Expected the journal screen");
        };
        assert!(dialog.rollback.confirmation.is_none());
    }

    #[test]
    fn opening_the_window_schedules_startup_confirmation_and_shows_its_result() {
        use forgebraid_core::selfbuild;
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_owned();
        let active = root.join("builds/active");
        let previous = root.join("builds/previous");
        fs::create_dir_all(&active).unwrap();
        fs::create_dir_all(&previous).unwrap();
        let exe = previous.join("forgebraid");
        fs::write(&exe, "").unwrap();
        symlink(&active, selfbuild::current_link(&root)).unwrap();
        symlink(&previous, selfbuild::previous_link(&root)).unwrap();
        fs::write(selfbuild::pending_marker(&root), "active\n0\n").unwrap();
        let (mut app, _task) = App::new(test_args(temp.path()), None);
        assert!(app.startup_notice.is_none());
        assert_eq!(app.update(Message::WindowOpened).units(), 1);
        assert!(app.startup_notice.is_none());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let message = runtime.block_on(startup_checked(move || {
            management::confirm_installed_start(&root, &exe)
        }));
        let _ = app.update(message);
        assert!(
            app.startup_notice
                .unwrap()
                .contains("restored the previous build")
        );
        assert_eq!(
            fs::read_link(selfbuild::current_link(temp.path())).unwrap(),
            previous
        );
    }

    #[test]
    fn close_anyway_waits_for_mutating_workers() {
        use management::{
            BuildAction, BuildDialog, JournalDialog, MoveDialog, NewDialog, Rollback, Screen,
        };

        let temp = tempfile::tempdir().unwrap();
        let (mut app, _task) = App::new(test_args(temp.path()), None);
        let id = window::Id::unique();
        for screen in [
            Screen::Move(MoveDialog {
                applying: true,
                ..MoveDialog::default()
            }),
            Screen::Move(MoveDialog {
                rollback: Rollback {
                    busy: true,
                    ..Rollback::default()
                },
                ..MoveDialog::default()
            }),
            Screen::Journal(JournalDialog {
                rollback: Rollback {
                    busy: true,
                    ..Rollback::default()
                },
                ..JournalDialog::default()
            }),
            Screen::New(NewDialog {
                busy: true,
                ..NewDialog::default()
            }),
            Screen::Builds(BuildDialog {
                busy: Some(BuildAction::Rebuild),
                ..BuildDialog::default()
            }),
            Screen::Builds(BuildDialog {
                busy: Some(BuildAction::Rollback),
                ..BuildDialog::default()
            }),
            Screen::Builds(BuildDialog {
                restarting: true,
                ..BuildDialog::default()
            }),
        ] {
            app.management = Some(screen);
            assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
            assert_eq!(app.close_warning, Some(id));
            assert_eq!(app.running_operations().len(), 1);
            assert_eq!(app.update(Message::CloseAnyway(id)).units(), 0);
            let _ = app.update(Message::WaitForOperations);
            assert!(app.close_warning.is_none());
        }
        let _ = app.update(Message::CloseRequested(id));
        app.management = None;
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 1);
    }

    #[test]
    fn create_notice_clears_on_dismiss_or_the_next_action() {
        let temp = tempfile::tempdir().unwrap();
        let (mut app, _task) = App::new(test_args(temp.path()), None);
        for message in [
            Message::DismissCreateNotice,
            Message::Refresh,
            Message::Manage(management::Message::Journal),
        ] {
            app.create_notice = Some("Memory could not be initialized".into());
            let _ = app.update(message);
            assert!(app.create_notice.is_none());
        }
    }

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
    fn changing_selection_invalidates_the_commit_and_a_pending_push_preflight() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        fs::write(&config, "").unwrap();
        for name in ["alpha", "beta"] {
            let dir = temp.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join(".project.toml"), "").unwrap();
        }
        let args = Args {
            root: Some(temp.path().into()),
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let mut snapshot = load_catalogue(args.clone()).unwrap();
        let alpha = snapshot.projects[0].path.clone();
        let beta = snapshot.projects[1].path.clone();
        let status = forgebraid_core::git::Status {
            branch: Some("main".into()),
            head: Some("012345".into()),
            ..Default::default()
        };
        let git = forgebraid_core::git::GitState {
            checkout: forgebraid_core::git::CheckoutKind::Repository,
            status: Some(status.clone()),
            remotes: Vec::new(),
            remotes_known: true,
            errors: Vec::new(),
        };
        snapshot.projects[0].git = Some(git.clone());
        let (mut app, _) = App::new(args, None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        app.activity
            .entry(alpha.clone())
            .or_default()
            .commit_message = text_editor::Content::with_text("message");
        let _ = app.update(Message::Project(
            alpha.clone(),
            ProjectMessage::PrepareCommit,
        ));
        let id = app.activity(&alpha).confirmation.as_ref().unwrap().id;
        let epoch = app.selection_epoch;
        app.activity
            .entry(alpha.clone())
            .or_default()
            .push_selection_epoch = epoch;
        let _ = app.update(Message::Select(beta));
        let _ = app.update(Message::Select(alpha.clone()));
        let _ = app.update(Message::Project(
            alpha.clone(),
            ProjectMessage::ConfirmGit(id),
        ));
        assert!(app.activity(&alpha).confirmation.is_none());
        assert!(app.activity(&alpha).git_busy.is_none());

        let _ = app.update(Message::GitFinished(
            alpha.clone(),
            Ok(GitCompletion {
                state: git,
                files: Ok(Arc::from([])),
                outcome: Ok(GitOutcome::PreparedPush(
                    crate::project_actions::PushConfirmation {
                        target: PushTarget {
                            revision: Revision::from(&status),
                            remote: "origin".into(),
                        },
                        destinations: vec![],
                    },
                )),
            }),
        ));
        assert!(app.activity(&alpha).confirmation.is_none());
    }

    #[test]
    fn action_refresh_preserves_busy_projects_and_pins_the_acted_on_selection() {
        use forgebraid_core::git::{Changes, CheckoutKind, GitState, Status};
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        fs::write(&config, "").unwrap();
        let path = temp.path().join("project");
        fs::create_dir(&path).unwrap();
        fs::write(path.join(".project.toml"), "").unwrap();
        let args = Args {
            root: Some(temp.path().into()),
            config: Some(config),
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let mut snapshot = load_catalogue(args.clone()).unwrap();
        let path = snapshot.projects[0].path.clone();
        let git = GitState {
            checkout: CheckoutKind::Repository,
            status: Some(Status {
                changes: Changes {
                    staged: 1,
                    ..Changes::default()
                },
                ..Status::default()
            }),
            remotes: Vec::new(),
            remotes_known: true,
            errors: Vec::new(),
        };
        snapshot.projects[0].git = Some(git.clone());
        let snapshot = Arc::new(snapshot);
        let (mut app, _) = App::new(args, None);
        let _ = app.update(Message::Scanned(Ok(snapshot.clone())));
        let _ = app.update(Message::GitFilter(GitFilter::Dirty, true));
        let entry = app.activity.entry(path.clone()).or_default();
        entry.git_busy = Some("Commit");
        entry.git_needs_close_warning = true;
        assert!(app.can_refresh());
        assert_eq!(app.running_operations().len(), 1);
        let window_id = window::Id::unique();
        let _ = app.update(Message::CloseRequested(window_id));
        assert_eq!(app.close_warning, Some(window_id));
        let _ = app.update(Message::WaitForOperations);
        assert!(app.close_warning.is_none());
        let _ = app.update(Message::Refresh);
        assert!(app.scanning);
        let clean = GitState {
            status: Some(Status::default()),
            ..git
        };
        let _ = app.update(Message::GitFinished(
            path.clone(),
            Ok(GitCompletion {
                state: clean,
                files: Ok(Arc::from([])),
                outcome: Ok(GitOutcome::Committed("new-head".into())),
            }),
        ));
        assert!(app.running_operations().is_empty());
        let _ = app.update(Message::Scanned(Ok(snapshot)));
        assert_eq!(app.selected().unwrap().path, path);
        assert!(
            app.selected()
                .unwrap()
                .git
                .as_ref()
                .unwrap()
                .status
                .as_ref()
                .unwrap()
                .changes
                .is_clean()
        );
        let _ = app.update(Message::Search("different".into()));
        assert!(app.selected().is_none());
    }

    #[test]
    fn work_push_confirmation_ignores_a_double_click_and_stale_tokens() {
        use crate::project_actions::PushConfirmation;
        use forgebraid_core::git_ops::Destination;
        use forgebraid_core::remote::Ownership;

        let now = Instant::now();
        let confirmation = Confirmation::new(
            2,
            ConfirmationAction::Push(PushConfirmation {
                target: PushTarget {
                    revision: Revision {
                        branch: Some("main".into()),
                        head: Some("abc123".into()),
                    },
                    remote: "origin".into(),
                },
                destinations: vec![Destination {
                    url: "https://work.example/team/project.git".into(),
                    ownership: Ownership::Work,
                }],
            }),
            now,
        );
        assert!(!confirmation.accepts(2, now + Duration::from_millis(499)));
        assert!(confirmation.accepts(2, now + Duration::from_millis(500)));
        assert!(!confirmation.accepts(1, now + Duration::from_secs(1)));
    }
}
