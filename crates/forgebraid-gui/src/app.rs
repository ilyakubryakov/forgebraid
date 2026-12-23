mod context_menu;
mod desktop;
mod file_editor;
mod init_agents;
pub use init_agents::{InitMessage, InitPhase};
pub(crate) mod fleet;
mod layout;
pub(crate) mod navigation;
#[cfg(test)]
mod theme_tests;
pub(crate) mod workspace;
pub use file_editor::{EditorDestination, FileEditor, FileMessage, FilePending};
mod operations;
mod removal;
pub use layout::Splitter;
mod settings;
mod tags;
mod tree;

pub use context_menu::{
    MENU_MAX_HEIGHT, MENU_ROW_HEIGHT, MENU_SCROLL, Menu, MenuAction, MenuMessage, MenuRow,
    is_menu_key,
};
pub use tags::{ADD_TAG_INPUT, TagMessage, TagState, TagTarget};

pub use settings::{
    CommandChoice, CommandKind, DiscardTarget, EDITOR_INPUT, FolderField, Pending, Settings,
    SettingsCategory, SettingsMessage, SocketChoice, TextField, ToggleField,
};
pub use tree::{SEARCH, TREE_ROW_HEIGHT, TreeAction};

pub use operations::OPERATION_SCROLL;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use forgebraid_core::agents::Agent;
use forgebraid_core::discovery::Catalogue;
use forgebraid_core::hub::AgentHomes;
use forgebraid_core::references::{self, Report};
use forgebraid_core::tree::{Node, NodeKind, tree_of};
use forgebraid_core::{Config, Project, ScanOptions, scan};
use iced::widget::operation::snap_to;
use iced::widget::scrollable::RelativeOffset;
use iced::widget::text_editor;
use iced::{Size, Subscription, Task, Theme, window};

use crate::Args;
use crate::agent_hub::{self, HubReport, OpenConfirmation, OpenRequest};
use crate::catalogue::{
    self, Filters, GitFilter, GroupFilter, HostingFilter, Placement, ProjectKind,
};
use crate::management;
use crate::project_actions::git_tools;
use crate::project_actions::{
    self, CommitTarget, Confirmation, ConfirmationAction, GitAction, GitCompletion, GitOutcome,
    NetworkAction, OpenAction, ProjectActivity, PushTarget, Revision, display_error,
};
use crate::theme::{self, ThemeChoice};
use crate::tray;
use crate::worker;

pub const LIST_SCROLL: &str = "project-list";
pub const DETAILS_SCROLL: &str = "project-details";
pub const DIFF_SCROLL: &str = "project-diff";

#[derive(Debug, Clone)]
pub enum Message {
    Workspace(workspace::Event),
    Fleet(fleet::Event),
    Refresh,
    Splitter(Splitter),
    LayoutSaved(Result<(), String>),
    File(FileMessage),
    Tags(TagMessage),
    InitAgents(InitMessage),
    NoAgents(bool),
    Scanned(Result<Arc<Snapshot>, String>),
    Search(String),
    Kind(ProjectKind),
    Group(GroupFilter),
    Hosting(HostingFilter),
    GitFilter(GitFilter, bool),
    Agent(Agent, bool),
    Tree(TreeAction),
    FocusSearch,
    Escape,
    ContextMenu(MenuMessage),
    FilterOptions,
    Navigation(navigation::Message),
    Tab(ProjectTab),
    Settings(SettingsMessage),
    ClearFilters,
    Select(PathBuf),
    CopyPath(PathBuf),
    Theme(ThemeChoice),
    ToggleThemePicker,
    SystemTheme(iced::theme::Mode),
    ThemeLoaded(ThemeChoice, Result<Theme, String>),
    Project(PathBuf, ProjectMessage),
    GitFinished(PathBuf, Result<GitCompletion, String>),
    ReferencesFound(PathBuf, u64, Result<Arc<Report>, String>),
    OpenFinished(PathBuf, u64, Result<(), project_actions::OpenError>),
    HubLoaded(PathBuf, u64, Result<Arc<HubReport>, String>),
    CheckLiveSessions,
    RefreshLaunchedAgent(PathBuf, u64),
    Manage(management::Message),
    DismissCreateNotice,
    CloseRequested(window::Id),
    WaitForOperations,
    CloseAnyway(window::Id),
    RestartReady,
    WindowOpened(window::Id),
    WindowResized(window::Id, Size),
    Tray(tray::Event),
    TrayToggleResolved(window::Id, Option<bool>),
    CloseToTray(bool),
    OpenRecent(PathBuf),
    StartupChecked(Result<Option<String>, String>),
}

#[derive(Debug, Clone)]
pub enum ProjectMessage {
    Git(GitAction),
    CloseDiff,
    SelectDiffFile(Option<usize>),
    EditCommit(text_editor::Action),
    SelectPushRemote(String),
    PreparePush(String),
    PrepareCommit,
    PrepareTool(git_tools::Request),
    BranchInput(String),
    StashInput(String),
    Reviewer(Agent),
    ReviewSeries(String),
    ConfirmGit(u64),
    CancelGit,
    FindReferences,
    Open(OpenAction),
    EditFile(PathBuf),
    LoadHub,
    ShowNonInteractive(bool),
    ToggleDrift(usize),
    ToggleInstructions,
    ToggleMemory,
    ToggleDetails,
    HubOpen(OpenRequest),
    ConfirmOpen(u64),
    CancelOpen,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProjectTab {
    #[default]
    Overview,
    Git,
    Agents,
    References,
}

impl ProjectTab {
    pub const ALL: [Self; 4] = [Self::Overview, Self::Git, Self::Agents, Self::References];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Git => "Git",
            Self::Agents => "Agents",
            Self::References => "References",
        }
    }
}

#[derive(Debug)]
pub struct Snapshot {
    pub catalogue: Catalogue,
    without_agents: HashSet<PathBuf>,
    written_root: PathBuf,
    pub config: Config,
    self_source: Option<PathBuf>,
}

impl Clone for Snapshot {
    fn clone(&self) -> Self {
        let Catalogue {
            root,
            projects,
            groups,
            unreadable,
            skipped_symlinks,
        } = &self.catalogue;
        Self {
            catalogue: Catalogue {
                root: root.clone(),
                projects: projects.clone(),
                groups: groups.clone(),
                unreadable: unreadable.clone(),
                skipped_symlinks: skipped_symlinks.clone(),
            },
            without_agents: self.without_agents.clone(),
            written_root: self.written_root.clone(),
            config: self.config.clone(),
            self_source: self.self_source.clone(),
        }
    }
}

pub struct App {
    pub workspace: workspace::Workspace,
    pub fleet: fleet::State,
    args: Args,
    agent_homes: Option<AgentHomes>,
    pub snapshot: Option<Arc<Snapshot>>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub filters: Filters,
    pub tag_state: TagState,
    pub init_dialog: Option<init_agents::InitDialog>,
    pub tree: Vec<Node>,
    pub tree_state: tree::TreeState,
    pub filter_options: bool,
    pub palette: Option<navigation::Palette>,
    pub context_menu: Option<Menu>,
    pub tab: ProjectTab,
    pub settings: Option<Settings>,
    pub file_editor: Option<FileEditor>,
    file_revision: u64,
    layout: layout::Layout,
    desktop: desktop::Desktop,
    conflict_dir: Option<PathBuf>,
    layout_saving: bool,
    layout_save_queued: bool,
    pub layout_error: Option<String>,
    config_revision: u64,
    settings_revision: u64,
    settings_validation: Option<iced::task::Handle>,
    discard_scan: bool,
    placements: Vec<Placement>,
    pub groups: Vec<GroupFilter>,
    pub hosts: Vec<HostingFilter>,
    visible: Vec<usize>,
    selected: Option<usize>,
    selection_cleared: bool,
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
    pub theme_choice: ThemeChoice,
    pub system_theme: iced::theme::Mode,
    pub theme_file: Option<PathBuf>,
    pub control_center_file: Option<PathBuf>,
    file_theme: Option<Theme>,
    pub theme_error: Option<String>,
}

impl App {
    pub fn new(args: Args, theme_file: Option<PathBuf>) -> (Self, Task<Message>) {
        let (state_path, homes) = if cfg!(test) {
            (None, None)
        } else {
            (
                Config::state_dir().map(|path| path.join("gui.json")),
                AgentHomes::from_env(),
            )
        };
        Self::with_state(args, theme_file, state_path, homes)
    }

    fn with_state(
        mut args: Args,
        theme_file: Option<PathBuf>,
        state_path: Option<PathBuf>,
        agent_homes: Option<AgentHomes>,
    ) -> (Self, Task<Message>) {
        if args.config.is_none() && args.default_config.is_none() {
            args.default_config = Config::default_path();
        }
        for path in [&mut args.config, &mut args.default_config]
            .into_iter()
            .flatten()
        {
            if let Ok(absolute) = std::path::absolute(&*path) {
                *path = absolute;
            }
        }
        let (theme_file, mut theme_error) = match theme_file.map(std::path::absolute).transpose() {
            Ok(path) => (path, None),
            Err(error) => (
                None,
                Some(format!("Cannot resolve theme file path: {error}")),
            ),
        };
        let (layout, layout_error) = match layout::Layout::load(state_path.clone()) {
            Ok(layout) => (layout, None),
            Err(error) => (
                layout::Layout::with_path(state_path.clone()),
                Some(format!("Could not read window preferences: {error}")),
            ),
        };
        let (last_project, last_tab) = {
            let preferences = &layout.preferences;
            (preferences.last_project.clone(), preferences.last_tab)
        };
        let saved = layout.preferences.theme.as_deref();
        let control_center_file = state_path
            .as_deref()
            .and_then(|state| theme::control_center_file(state, saved));
        let theme_choice = if args.theme_file.is_some() && theme_file.is_some() {
            ThemeChoice::File
        } else {
            saved
                .and_then(|id| ThemeChoice::from_id(id, theme_file.is_some()))
                .filter(|choice| {
                    *choice != ThemeChoice::ControlCenter || control_center_file.is_some()
                })
                .unwrap_or(if theme_file.is_some() {
                    ThemeChoice::File
                } else if control_center_file.is_some() {
                    ThemeChoice::ControlCenter
                } else {
                    ThemeChoice::System
                })
        };
        let file_theme = match theme_choice {
            ThemeChoice::ControlCenter => control_center_file
                .as_deref()
                .and_then(|path| theme::load_theme(path).ok()),
            ThemeChoice::File => {
                theme_file
                    .as_deref()
                    .and_then(|path| match theme::load_theme(path) {
                        Ok(theme) => Some(theme),
                        Err(error) => {
                            theme_error = Some(format!("{error:#}"));
                            None
                        }
                    })
            }
            _ => None,
        };
        let mut app = Self {
            workspace: Default::default(),
            fleet: Default::default(),
            args,
            agent_homes,
            snapshot: None,
            scanning: false,
            scan_error: None,
            filters: Filters::default(),
            init_dialog: None,
            tag_state: TagState::new(
                (!cfg!(test))
                    .then(forgebraid_core::tags::default_path)
                    .flatten(),
            ),
            tree: Vec::new(),
            tree_state: tree::TreeState::default(),
            filter_options: false,
            palette: None,
            context_menu: None,
            tab: last_tab,
            settings: None,
            file_editor: None,
            file_revision: 0,
            layout,
            desktop: desktop::Desktop::default(),
            conflict_dir: (!cfg!(test))
                .then(Config::state_dir)
                .flatten()
                .map(|dir| dir.join("conflicts")),
            layout_saving: false,
            layout_save_queued: false,
            layout_error,
            config_revision: 0,
            settings_revision: 0,
            settings_validation: None,
            discard_scan: false,
            placements: Vec::new(),
            groups: vec![GroupFilter::All],
            hosts: vec![HostingFilter::All],
            visible: Vec::new(),
            selected: None,
            selection_cleared: false,
            preferred_path: last_project,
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
            theme_choice,
            theme_file,
            control_center_file,
            system_theme: Default::default(),
            file_theme,
            theme_error,
        };
        let task = Task::batch([app.refresh(), app.detect_fleet()]);
        (app, task)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        if self.workspace.switching
            && matches!(
                message,
                Message::Navigation(_)
                    | Message::OpenRecent(_)
                    | Message::Project(..)
                    | Message::Settings(_)
                    | Message::Manage(_)
                    | Message::InitAgents(_)
                    | Message::Tags(TagMessage::Open | TagMessage::EditProject(_))
            )
        {
            return Task::none();
        }
        if self.palette.is_some()
            && matches!(
                message,
                Message::Tray(tray::Event::Action(_))
                    | Message::CloseRequested(_)
                    | Message::OpenRecent(_)
            )
        {
            self.palette = None;
        }
        if self.init_dialog.is_some()
            && matches!(
                message,
                Message::Refresh
                    | Message::Tree(_)
                    | Message::FocusSearch
                    | Message::Select(_)
                    | Message::Tab(_)
                    | Message::Project(..)
                    | Message::Manage(_)
                    | Message::Settings(SettingsMessage::Open | SettingsMessage::OpenEditor)
                    | Message::Tags(TagMessage::Open | TagMessage::EditProject(_))
            )
        {
            return Task::none();
        }
        if self.file_editor.is_some()
            && matches!(
                message,
                Message::Tab(_)
                    | Message::Manage(_)
                    | Message::Tags(TagMessage::Open | TagMessage::EditProject(_))
                    | Message::Settings(SettingsMessage::Open | SettingsMessage::OpenEditor)
            )
        {
            return self.editor_navigation(message);
        }
        match message {
            Message::Workspace(event) => return self.update_workspace(event),
            Message::Fleet(event) => return self.update_fleet(event),
            Message::File(message) => return self.update_file(message),
            Message::Tags(message) => return self.update_tags(message),
            Message::InitAgents(message) => return self.update_init_agents(message),
            Message::Splitter(action) => {
                if self.layout.update(action) {
                    return self.save_layout();
                }
                return Task::none();
            }
            Message::LayoutSaved(result) => {
                self.layout_saving = false;
                self.layout_error = result
                    .err()
                    .map(|error| format!("Could not save window preferences: {error}"));
                return if std::mem::take(&mut self.layout_save_queued) {
                    self.save_layout()
                } else {
                    Task::none()
                };
            }
            Message::CopyPath(path) => return iced::clipboard::write(path.display().to_string()),
            Message::Refresh => {
                self.create_notice = None;
                return self.refresh();
            }
            Message::Scanned(result) => {
                return self.finish_scan(result);
            }
            Message::Search(value) => self.filters.search = value,
            Message::Kind(kind) => self.filters.kind = kind,
            Message::NoAgents(enabled) => self.filters.no_agents = enabled,
            Message::Group(group) => self.filters.group = group,
            Message::Hosting(host) => self.filters.hosting = host,
            Message::GitFilter(filter, enabled) => *self.filters.git_mut(filter) = enabled,
            Message::Agent(agent, true) => {
                if !self.filters.agents.contains(&agent) {
                    self.filters.agents.push(agent);
                }
            }
            Message::Agent(agent, false) => self.filters.agents.retain(|item| *item != agent),
            Message::Tree(action) => return self.update_tree(action),
            Message::FocusSearch => return self.focus_search(),
            Message::ContextMenu(message) => return self.update_context_menu(message),
            Message::Escape => {
                if self.context_menu.is_some() {
                    return self.update_context_menu(MenuMessage::Dismiss);
                }
                if let Some(settings) = &self.settings {
                    return self.update_settings(if settings.discard.is_some() {
                        SettingsMessage::KeepEditing
                    } else {
                        SettingsMessage::Back
                    });
                }
                return Task::none();
            }
            Message::Navigation(action) => return self.navigate(action),
            Message::FilterOptions => {
                self.filter_options = !self.filter_options;
                return Task::none();
            }
            Message::Tab(tab) => {
                self.tab = tab;
                return Task::batch([
                    reset_details_scroll(),
                    self.load_visible_hub(),
                    self.save_last_view(),
                ]);
            }
            Message::Settings(message) => return self.update_settings(message),
            Message::OpenRecent(path) => return self.open_recent(path),
            Message::ClearFilters => self.filters = Filters::default(),
            Message::Select(path) => {
                let next = self
                    .visible
                    .iter()
                    .copied()
                    .find(|&i| self.projects()[i].path == path);
                if next.is_some() {
                    let leaving_settings = self.settings.is_some();
                    if leaving_settings
                        && !self.try_leave_settings(DiscardTarget::Select(path.clone()))
                    {
                        return Task::none();
                    }
                    let changed = next != self.selected;
                    if changed {
                        if self.file_editor.is_some() {
                            return self.editor_navigation(Message::Select(path));
                        }
                        self.selection_changed();
                        self.selected = next;
                    }
                    let remember = self.record_recent(&path);
                    self.remember_selection(path);
                    return Task::batch([
                        if changed {
                            reset_details_scroll()
                        } else {
                            Task::none()
                        },
                        if leaving_settings || changed {
                            self.load_visible_hub()
                        } else {
                            Task::none()
                        },
                        if changed || remember || leaving_settings {
                            self.save_selection(remember)
                        } else {
                            Task::none()
                        },
                    ]);
                }
                return Task::none();
            }
            Message::SystemTheme(mode) => {
                self.system_theme = mode;
                return Task::none();
            }
            Message::ToggleThemePicker => {
                if let Some(settings) = &mut self.settings {
                    settings.theme_picker = !settings.theme_picker;
                }
                return Task::none();
            }
            Message::Theme(choice) => {
                if let Some(settings) = &mut self.settings {
                    settings.theme_picker = false;
                }
                let id = choice.id();
                if self.theme_choice != choice {
                    self.file_theme = None;
                    self.theme_error = None;
                }
                self.theme_choice = choice;
                if self.layout.preferences.theme.as_deref() == Some(id)
                    && self.layout_error.is_none()
                {
                    return Task::none();
                }
                self.layout.preferences.theme = Some(id.to_owned());
                return self.save_layout();
            }
            Message::ThemeLoaded(source, result) => {
                if self.theme_choice == source {
                    match result {
                        Ok(theme) => {
                            self.file_theme = Some(theme);
                            self.theme_error = None;
                        }
                        Err(_) if source == ThemeChoice::ControlCenter => self.file_theme = None,
                        Err(error) => self.theme_error = Some(display_error(error)),
                    }
                }
                return Task::none();
            }
            Message::Project(path, message) => return self.update_project(path, message),
            Message::GitFinished(path, result) => return self.finish_git(path, result),
            Message::ReferencesFound(path, revision, result) => {
                if revision == self.config_revision
                    && let Some(activity) = self.activity.get_mut(&path)
                {
                    activity.finding_references = false;
                    activity.references = Some(result.map_err(display_error));
                }
                return Task::none();
            }
            Message::OpenFinished(path, revision, result) => {
                if let Some(activity) = self.activity.get_mut(&path) {
                    activity.opening = false;
                    let agent = std::mem::take(&mut activity.opening_agent);
                    if revision == self.config_revision {
                        let refresh_hub = agent && result.is_ok();
                        activity.open_error = result.err();
                        if refresh_hub {
                            return Task::future(async move {
                                tokio::time::sleep(Duration::from_secs(2)).await;
                                Message::RefreshLaunchedAgent(path, revision)
                            });
                        }
                    }
                }
                return Task::none();
            }
            Message::RefreshLaunchedAgent(path, revision)
                if revision == self.config_revision
                    && self
                        .init_dialog
                        .as_ref()
                        .is_none_or(|dialog| dialog.path != path) =>
            {
                let summaries = self.refresh_summaries();
                if let Some(activity) = self.activity.get_mut(&path)
                    && !activity.hub.loading
                    && let Some(snapshot) = self.snapshot.as_ref()
                {
                    return Task::batch([
                        summaries,
                        start_hub_load(
                            path,
                            revision,
                            activity,
                            snapshot.config.clone(),
                            self.agent_homes.clone(),
                        ),
                    ]);
                }
                return summaries;
            }
            Message::RefreshLaunchedAgent(..) => return Task::none(),
            Message::HubLoaded(path, revision, result) => {
                if revision == self.config_revision
                    && let Some(activity) = self.activity.get_mut(&path)
                {
                    activity.hub.loading = false;
                    activity.hub.expanded_drift = None;
                    if let Some(id) = activity.hub.start_confirmation.take() {
                        match &result {
                            Ok(report) => {
                                let request = OpenRequest::Start(Some(report.most_used_agent()));
                                activity.pending_open = Some(OpenConfirmation {
                                    id,
                                    request,
                                    shown: Instant::now(),
                                    work: true,
                                    unknown_live_status: false,
                                });
                            }
                            Err(error) => {
                                activity.open_error =
                                    Some(project_actions::OpenError::Other(display_error(error)));
                            }
                        }
                    }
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
            Message::Manage(message) if self.settings.is_none() => {
                return self.update_management(message);
            }
            Message::Manage(_) => return Task::none(),
            Message::DismissCreateNotice => {
                self.create_notice = None;
                return Task::none();
            }
            Message::Tray(event) => return self.update_tray(event),
            Message::TrayToggleResolved(id, minimized) => {
                return self.finish_tray_toggle(id, minimized);
            }
            Message::CloseToTray(enabled) => return self.set_close_to_tray(enabled),
            Message::CloseRequested(id) => return self.close_window(id),
            Message::WaitForOperations => {
                self.close_warning = None;
                return self.load_visible_hub();
            }
            Message::CloseAnyway(id) if self.close_warning == Some(id) && !self.blocks_close() => {
                return self.request_close(id, true);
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
            Message::WindowOpened(id) => return self.window_opened(id),
            Message::WindowResized(id, size) => {
                self.desktop.resized(id, size);
                return Task::none();
            }
            Message::StartupChecked(result) => {
                self.startup_notice = result.unwrap_or_else(|error| Some(display_error(error)));
                return Task::none();
            }
        }

        self.filters_changed()
    }

    fn filters_changed(&mut self) -> Task<Message> {
        self.pinned_path = None;
        self.tree_state.clear_filter_overrides();
        Task::batch([
            snap_to(LIST_SCROLL, RelativeOffset::START),
            self.refresh_selection(),
        ])
    }

    fn refresh_selection(&mut self) -> Task<Message> {
        let previous = self.selected().map(|project| project.path.clone());
        self.rebuild_visible();
        if self.selected().map(|project| project.path.as_path()) == previous.as_deref() {
            Task::none()
        } else {
            self.selection_changed();
            Task::batch([reset_details_scroll(), self.load_visible_hub()])
        }
    }

    pub fn sidebar_width(&self) -> f32 {
        self.layout.width()
    }

    pub fn prefers_builtin_editor(&self) -> bool {
        self.layout.preferences.built_in_editor
    }

    /// The project and tab on screen, so the next start opens them again.
    fn save_last_view(&mut self) -> Task<Message> {
        self.save_selection(false)
    }

    fn save_selection(&mut self, recent_changed: bool) -> Task<Message> {
        // gui.json is JSON: a path that is not UTF-8 is not kept rather than failing the save.
        let project = self
            .selected()
            .map(|project| project.path.clone())
            .filter(|path| path.to_str().is_some());
        let preferences = &mut self.layout.preferences;
        if !recent_changed
            && preferences.last_project == project
            && preferences.last_tab == self.tab
        {
            return Task::none();
        }
        preferences.last_project = project;
        preferences.last_tab = self.tab;
        self.save_layout()
    }

    fn save_layout(&mut self) -> Task<Message> {
        if self.layout_saving {
            self.layout_save_queued = true;
        } else if let Some(task) = self.layout.save() {
            self.layout_saving = true;
            return task;
        }
        Task::none()
    }

    pub fn projects(&self) -> &[Project] {
        self.snapshot
            .as_ref()
            .map_or(&[], |snapshot| &snapshot.catalogue.projects)
    }

    pub fn visible_count(&self) -> usize {
        self.visible.len()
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
        if self.management.is_none()
            && self.init_dialog.is_none()
            && !self.tag_state.managing
            && self.close_warning.is_none()
            && self.settings.is_none()
            && self.file_editor.is_none()
        {
            self.selected()
        } else {
            None
        }
    }

    pub fn without_agents(&self, path: &Path) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.without_agents.contains(path))
    }

    pub fn can_refresh(&self) -> bool {
        !self.scanning
            && !self.workspace.switching
            && !matches!(&self.management, Some(management::Screen::Remove(dialog)) if dialog.removing)
    }

    pub fn has_project_operations(&self) -> bool {
        self.fleet.busy.is_some()
            || self.workspace.switching
            || self.tag_state.saving()
            || self.initializing_agents()
            || self
                .activity
                .values()
                .any(|entry| entry.git_busy.is_some() || entry.opening)
    }

    fn finish_resize(&mut self) -> Task<Message> {
        if self.layout.update(Splitter::Release) {
            self.save_layout()
        } else {
            Task::none()
        }
    }

    fn request_close(&mut self, id: window::Id, confirmed: bool) -> Task<Message> {
        let layout = self.finish_resize();
        if self.confirm_settings_discard(DiscardTarget::Window(id, confirmed))
            || self.confirm_editor_close(id, confirmed)
        {
            self.close_warning = None;
        } else if self.running_operations().is_empty() || (confirmed && !self.blocks_close()) {
            return iced::exit();
        } else {
            self.close_warning = Some(id);
        }
        Task::batch([layout, self.show_close_prompt()])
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
        if self.initializing_agents() {
            running.push("Initializing AI agents".into());
        }
        if self.saving_settings() {
            running.push("Saving settings".into());
        }
        if self.saving_file() {
            running.push("Saving text file".into());
        }
        if self.tag_state.saving() {
            running.push("Saving project tags".into());
        }
        if self.layout_saving {
            running.push("Saving window preferences".into());
        }
        if self.workspace.switching {
            running.push("Switching catalogue".into())
        }
        if let Some(label) = self.fleet.busy {
            running.push(label.to_owned())
        }
        running.sort();
        running
    }

    fn selection_changed(&mut self) {
        self.fleet.pending = None;
        self.context_menu = None;
        self.selection_epoch += 1;
        for activity in self.activity.values_mut() {
            activity.confirmation = None;
            activity.pending_open = None;
            activity.hub.start_confirmation = None;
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

    fn rebuild_catalogue(&mut self) {
        self.placements = catalogue::placements(self.projects());
        self.groups = catalogue::group_options(&self.placements);
        self.update_hosts();
        if !self.groups.contains(&self.filters.group) {
            self.filters.group = GroupFilter::All;
        }
        self.rebuild_visible();
    }

    fn rebuild_visible(&mut self) {
        self.visible =
            catalogue::matching_indices(self.projects(), &self.placements, &self.filters);
        self.filter_collection();
        if self.filters.tags.is_empty()
            && !self.filters.no_agents
            && let Some(path) = &self.pinned_path
            && let Some(index) = self
                .projects()
                .iter()
                .position(|project| &project.path == path)
            && !self.visible.contains(&index)
        {
            self.visible.insert(0, index);
        }
        if (self.filters.no_agents || !self.filters.tags.is_empty())
            && let Some(snapshot) = &self.snapshot
        {
            let projects = &snapshot.catalogue.projects;
            self.visible.retain(|&index| {
                let path = &projects[index].path;
                (!self.filters.no_agents || snapshot.without_agents.contains(path))
                    && self
                        .filters
                        .tags
                        .iter()
                        .all(|tag| self.tag_state.data.tags.has(path, tag))
            });
        }
        if self.filters.collection == catalogue::Collection::Recent {
            self.show_recent();
        } else if let Some(snapshot) = &self.snapshot {
            let paths: HashSet<_> = self
                .visible
                .iter()
                .map(|&index| snapshot.catalogue.projects[index].path.as_path())
                .collect();
            self.tree = tree_of(&snapshot.catalogue, |project| {
                paths.contains(project.path.as_path())
            });
        } else {
            self.tree.clear();
        }
        if self.snapshot.is_some()
            && self
                .preferred_path
                .as_ref()
                .is_some_and(|path| !self.projects().iter().any(|project| &project.path == path))
        {
            self.preferred_path = None;
        }
        if let Some(editor) = &self.file_editor {
            self.selected = editor.project_path.as_ref().and_then(|path| {
                self.projects()
                    .iter()
                    .position(|project| &project.path == path)
            });
            return;
        }
        if self.selection_cleared {
            self.selected = None;
            return;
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
            .or_else(|| {
                self.tree_state
                    .rows(&self.tree, self.filters.is_active())
                    .into_iter()
                    .find_map(|(node, _)| match node.kind {
                        NodeKind::Project(index) => Some(index),
                        _ => None,
                    })
            });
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
        let claude_home = self.agent_homes.as_ref().map(|homes| homes.claude.clone());
        Task::perform(scan_catalogue(args, claude_home), Message::Scanned)
    }

    fn finish_scan(&mut self, result: Result<Arc<Snapshot>, String>) -> Task<Message> {
        self.scanning = false;
        let preserve = std::mem::take(&mut self.scan_preserve_git);
        let queued = std::mem::take(&mut self.rescan);
        let mut scroll = Task::none();
        let mut focused = false;
        if std::mem::take(&mut self.discard_scan) {
            return self.refresh();
        }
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
                    for project in &mut snapshot.catalogue.projects {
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
                        entry.tools.view = None;
                        if !entry.hub.loading && entry.pending_open.is_none() {
                            entry.hub.report = None;
                            entry.hub.expanded_drift = None;
                        }
                    }
                    !entry.commit_message.text().is_empty()
                        || !entry.tools.branch.is_empty()
                        || !entry.tools.stash.is_empty()
                        || entry.git_busy.is_some()
                        || entry.opening
                        || entry.finding_references
                        || entry.hub.loading
                        || snapshot
                            .catalogue
                            .projects
                            .iter()
                            .any(|project| &project.path == path)
                });
                if !queued
                    && let Some(path) = self.focus_after_scan.take()
                    && let Some(project) = snapshot
                        .catalogue
                        .projects
                        .iter()
                        .find(|project| project.path == path)
                {
                    self.tree_state.reveal(&project.relative);
                    self.selection_cleared = false;
                    self.preferred_path = Some(path.clone());
                    self.pinned_path = Some(path);
                    focused = true;
                }
                self.snapshot = Some(snapshot);
                self.prune_recent();
                self.refresh_remote_suggestions();
                self.rebuild_catalogue();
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
            let remember = if focused {
                self.save_last_view()
            } else {
                Task::none()
            };
            Task::batch([
                scroll,
                self.load_visible_hub(),
                self.reload_tags(),
                self.refresh_summaries(),
                remember,
            ])
        }
    }

    fn load_visible_hub(&mut self) -> Task<Message> {
        Task::batch([self.refresh_fleet(false), self.load_hub_if_missing()])
    }

    fn load_hub_if_missing(&mut self) -> Task<Message> {
        if self.tab == ProjectTab::Agents
            && let Some(project) = self.visible_card_project()
            && self.activity(&project.path).hub.report.is_none()
        {
            return self.update_project(project.path.clone(), ProjectMessage::LoadHub);
        }
        Task::none()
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
        if self.management.is_some()
            || self.tag_state.managing
            || self.close_warning.is_some()
            || self.settings.is_some()
            || self.file_editor.is_some()
        {
            return Task::none();
        }
        let Some((snapshot, selected)) = self.snapshot.clone().zip(self.selected) else {
            return Task::none();
        };
        let project = &snapshot.catalogue.projects[selected];
        if project.path != path {
            return Task::none();
        }
        self.create_notice = None;
        let id = match message {
            ProjectMessage::PrepareCommit
            | ProjectMessage::PrepareTool(_)
            | ProjectMessage::HubOpen(_) => self.confirmation_id(),
            _ => 0,
        };
        let git = project.git.as_ref();
        let activity = self.activity.entry(path.clone()).or_default();
        let git_ready = activity.git_busy.is_none() && activity.confirmation.is_none();
        let mut action_to_start = None;
        match message {
            ProjectMessage::Git(action)
                if git_ready
                    && !matches!(
                        action,
                        GitAction::ConfirmedNetwork(_) | GitAction::ConfirmedTool(_)
                    ) =>
            {
                if matches!(action, GitAction::Network(_)) {
                    activity.git_confirmation_epoch = self.selection_epoch;
                }
                action_to_start = Some(action);
            }
            ProjectMessage::Git(_) => {}
            ProjectMessage::PrepareTool(request) => {
                if git_ready
                    && let Some(git) = git
                    && let Some(status) = git.status.as_ref()
                {
                    let files = if request.needs_files() {
                        let Some(Ok(files)) = activity.files.as_ref() else {
                            activity.git_result = Some(Err(
                                "Refresh the changed file list before continuing.".into(),
                            ));
                            return Task::none();
                        };
                        Some(files.clone())
                    } else {
                        None
                    };
                    let action = git_tools::Confirmation {
                        files,
                        request,
                        revision: Revision::from(status),
                        work: git.ownership(&snapshot.config)
                            == forgebraid_core::remote::Ownership::Work,
                    };
                    activity.confirmation = Some(Confirmation::new(
                        id,
                        ConfirmationAction::Tool(Box::new(action)),
                        Instant::now(),
                    ));
                    return reset_details_scroll();
                }
            }
            ProjectMessage::BranchInput(value) => {
                if git_ready {
                    activity.tools.branch = value;
                }
            }
            ProjectMessage::StashInput(value) => {
                if git_ready {
                    activity.tools.stash = value;
                }
            }
            ProjectMessage::ReviewSeries(value) => {
                if git_ready {
                    activity.tools.series = value;
                }
            }
            ProjectMessage::Reviewer(agent) => {
                if git_ready {
                    activity.tools.reviewer = Some(agent);
                }
            }
            ProjectMessage::CloseDiff => activity.diff = None,
            ProjectMessage::SelectDiffFile(index) => {
                if activity
                    .diff
                    .as_ref()
                    .is_some_and(|(_, diff)| index.is_none_or(|index| index < diff.files.len()))
                {
                    activity.diff_file = index;
                    return snap_to(DIFF_SCROLL, RelativeOffset::START);
                }
            }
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
                    activity.git_confirmation_epoch = self.selection_epoch;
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
                    let revision = self.config_revision;
                    let target = path.clone();
                    return Task::perform(
                        worker::run("reference search", move || {
                            Arc::new(project_actions::find_references(
                                target,
                                snapshot.catalogue.root.clone(),
                                snapshot.written_root.clone(),
                                &snapshot.config,
                            ))
                        }),
                        move |result| Message::ReferencesFound(path.clone(), revision, result),
                    );
                }
            }
            ProjectMessage::Open(action) if activity.can_open() => {
                let target = path.clone();
                return start_open(path, self.config_revision, activity, move || {
                    project_actions::open(&target, action, &snapshot.config)
                });
            }
            ProjectMessage::EditFile(file) if activity.can_open() => {
                if activity
                    .files
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .is_some_and(|files| {
                        files.iter().any(|status| {
                            file.strip_prefix(&path).ok() == Some(status.raw_path.as_path())
                                && project_actions::deleted_in_worktree(status)
                        })
                    })
                {
                    return Task::none();
                }
                return self.update_file(FileMessage::Open(file));
            }
            ProjectMessage::LoadHub if !activity.hub.loading && activity.pending_open.is_none() => {
                return start_hub_load(
                    path,
                    self.config_revision,
                    activity,
                    snapshot.config.clone(),
                    self.agent_homes.clone(),
                );
            }
            ProjectMessage::ShowNonInteractive(enabled) => {
                activity.hub.show_non_interactive = enabled
            }
            ProjectMessage::ToggleDetails => activity.hub.details_open ^= true,
            ProjectMessage::ToggleMemory => activity.hub.memory_open ^= true,
            ProjectMessage::ToggleInstructions => activity.hub.instructions_open ^= true,
            ProjectMessage::ToggleDrift(index) => {
                activity.hub.expanded_drift =
                    (activity.hub.expanded_drift != Some(index)).then_some(index);
            }
            ProjectMessage::HubOpen(mut request) if activity.can_open() => {
                let work = ProjectKind::of(project) == ProjectKind::Work;
                let unknown_live_status = request.needs_live_confirmation(
                    activity
                        .hub
                        .report
                        .as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .map(Arc::as_ref),
                );
                if work || unknown_live_status {
                    if work && matches!(request, OpenRequest::Start(None)) {
                        if let Some(Ok(report)) = &activity.hub.report {
                            request = OpenRequest::Start(Some(report.most_used_agent()));
                        } else {
                            activity.open_error = None;
                            activity.hub.start_confirmation = Some(id);
                            if !activity.hub.loading {
                                return start_hub_load(
                                    path,
                                    self.config_revision,
                                    activity,
                                    snapshot.config.clone(),
                                    self.agent_homes.clone(),
                                );
                            }
                            return Task::none();
                        }
                    }
                    activity.open_error = None;
                    activity.pending_open = Some(OpenConfirmation {
                        id,
                        request,
                        shown: Instant::now(),
                        work,
                        unknown_live_status,
                    });
                } else {
                    let target = path.clone();
                    activity.opening_agent = request.launches_agent();
                    let homes = self.agent_homes.clone();
                    return start_open(path, self.config_revision, activity, move || {
                        request.run(&target, &snapshot.config, homes.as_ref(), false)
                    });
                }
            }
            ProjectMessage::ConfirmOpen(id) if !activity.opening => {
                if activity.pending_open.as_ref().is_some_and(|pending| {
                    pending.id == id && project_actions::prompt_ready(pending.shown, Instant::now())
                }) && let Some(pending) = activity.pending_open.take()
                {
                    let target = path.clone();
                    activity.opening_agent = pending.request.launches_agent();
                    let homes = self.agent_homes.clone();
                    return start_open(path, self.config_revision, activity, move || {
                        pending.request.run(
                            &target,
                            &snapshot.config,
                            homes.as_ref(),
                            pending.unknown_live_status,
                        )
                    });
                }
            }
            ProjectMessage::CancelOpen => activity.pending_open = None,
            ProjectMessage::Open(_)
            | ProjectMessage::EditFile(_)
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
            Ok(GitOutcome::Tool(view)) => {
                activity.tools.view = Some(view);
                reset_diff = true;
            }
            Ok(GitOutcome::Files) => {}
            Ok(GitOutcome::Diff(scope, diff)) => {
                activity.diff = Some((scope, diff));
                activity.diff_file = None;
                reset_diff = true;
            }
            Ok(GitOutcome::Done(message)) => activity.git_result = Some(Ok(message)),
            Ok(GitOutcome::Committed(head)) => {
                activity.commit_message = text_editor::Content::new();
                activity.git_result = Some(Ok(format!("Committed {head}.")));
            }
            Ok(GitOutcome::PreparedPush(confirmation)) => {
                if is_selected && activity.git_confirmation_epoch == self.selection_epoch {
                    activity.confirmation = Some(Confirmation::new(
                        id,
                        ConfirmationAction::Push(confirmation),
                        Instant::now(),
                    ));
                }
            }
            Ok(GitOutcome::WorkNetwork(action)) => {
                if is_selected && activity.git_confirmation_epoch == self.selection_epoch {
                    activity.confirmation = Some(Confirmation::new(
                        id,
                        ConfirmationAction::WorkNetwork(action),
                        Instant::now(),
                    ));
                }
            }
            Err(error) => activity.git_result = Some(Err(display_error(error))),
        }
        if let Some(snapshot) = self.snapshot.as_mut() {
            let snapshot = Arc::make_mut(snapshot);
            if let Some(project) = snapshot
                .catalogue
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
        let theme = match self.theme_choice {
            ThemeChoice::File => self.theme_file.as_ref(),
            ThemeChoice::ControlCenter => self.control_center_file.as_ref(),
            _ => None,
        }
        .map_or_else(Subscription::none, |path| {
            let source = self.theme_choice;
            Subscription::run_with((path.clone(), source), |(path, source)| {
                use iced::futures::StreamExt;
                let source = *source;
                theme::watch(path).map(move |result| Message::ThemeLoaded(source, result))
            })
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
            self.file_editor
                .as_ref()
                .filter(|editor| editor.last_edit.is_some())
                .map_or_else(Subscription::none, |_| {
                    iced::time::every(Duration::from_millis(250))
                        .map(|now| Message::File(FileMessage::CheckDraft(now)))
                }),
            iced::system::theme_changes().map(Message::SystemTheme),
            if self.palette.is_some() {
                iced::event::listen_with(navigation::palette_key)
            } else {
                iced::event::listen_with(navigation::shortcut)
            },
            window::close_requests().map(Message::CloseRequested),
            window::resize_events().map(|(id, size)| Message::WindowResized(id, size)),
            self.desktop.tray.subscription().map(Message::Tray),
            iced::time::every(Duration::from_secs(60))
                .map(|_| Message::Workspace(workspace::Event::Tick)),
        ])
    }
}

async fn startup_checked(
    confirm: impl FnOnce() -> Result<Option<String>, String> + Send + 'static,
) -> Message {
    let result = worker::run("confirm startup", confirm).await;
    Message::StartupChecked(result.and_then(|result| result))
}

fn start_hub_load(
    path: PathBuf,
    revision: u64,
    activity: &mut ProjectActivity,
    config: Config,
    homes: Option<AgentHomes>,
) -> Task<Message> {
    activity.hub.loading = true;
    let target = path.clone();
    Task::perform(
        worker::run("load agent hub", move || {
            agent_hub::load(&target, &config, homes.as_ref())
        }),
        move |result| Message::HubLoaded(path.clone(), revision, result.and_then(|result| result)),
    )
}

fn start_open(
    path: PathBuf,
    revision: u64,
    activity: &mut ProjectActivity,
    work: impl FnOnce() -> Result<(), project_actions::OpenError> + Send + 'static,
) -> Task<Message> {
    activity.opening = true;
    activity.open_error = None;
    Task::perform(worker::run("open project", work), move |result| {
        Message::OpenFinished(
            path.clone(),
            revision,
            result
                .map_err(project_actions::OpenError::Other)
                .and_then(|result| result),
        )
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
    activity.git_needs_close_warning = matches!(
        action,
        GitAction::Commit(_) | GitAction::Push(_) | GitAction::ConfirmedTool(_)
    );
    if !matches!(action, GitAction::Tool(_)) {
        activity.tools.view = None;
    }
    activity.git_result = None;
    if matches!(
        action,
        GitAction::Diff(_)
            | GitAction::Tool(_)
            | GitAction::FileDiff(..)
            | GitAction::ConfirmedTool(_)
            | GitAction::Stage(_)
            | GitAction::Unstage(_)
            | GitAction::Commit(_)
            | GitAction::Network(NetworkAction::Pull)
            | GitAction::ConfirmedNetwork(NetworkAction::Pull)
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

async fn scan_catalogue(args: Args, claude_home: Option<PathBuf>) -> Result<Arc<Snapshot>, String> {
    scan_with_timeout(Duration::from_secs(args.scan_timeout_secs), move || {
        load_catalogue(args, claude_home.as_deref())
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
        None => match &args.default_config {
            Some(path) => Config::load_or_default(path)?,
            None => Config::default(),
        },
    })
}

fn load_catalogue(args: Args, claude_home: Option<&Path>) -> Result<Snapshot> {
    let config = load_config(&args)?;
    let root = args
        .root
        .or_else(|| config.resolved_projects_root())
        .context("Pass --root or set projects_root in the config.")?;
    let catalogue = scan(&root, &config, &ScanOptions::default())?;
    let without_agents = catalogue
        .projects
        .iter()
        .filter(|project| forgebraid_core::create::without_agents(project, claude_home))
        .map(|project| project.path.clone())
        .collect();
    let source = config.resolved_source_dir(management::built_from());
    let self_source = forgebraid_core::selfbuild::is_source(&source)
        .then(|| forgebraid_core::canonicalize(source).ok())
        .flatten();
    Ok(Snapshot {
        self_source,
        catalogue,
        without_agents,
        written_root: references::absolute(&root),
        config,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use clap::Parser;

    use super::*;

    pub(crate) fn test_args(root: &Path) -> Args {
        let mut args = Args::parse_from([
            OsStr::new("forgebraid"),
            OsStr::new("--root"),
            root.as_os_str(),
        ]);
        args.default_config = Some(root.join("config.toml"));
        args
    }

    #[test]
    fn live_session_ticks_only_run_for_the_visible_project_card() {
        use management::Message as Manage;

        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        fs::write(&config, "terminal = [\"test-terminal\"]\n").unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join(".project.toml"), "").unwrap();
        let mut args = test_args(temp.path());
        args.config = Some(config);
        let snapshot = load_catalogue(args.clone(), None).unwrap();
        let path = snapshot.catalogue.projects[0].path.clone();
        let (mut app, _) = App::new(args, None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        let base_subscriptions = app.subscription().units();

        let (report, pid_dir) = agent_hub::tests::live_report(temp.path(), &path, false);
        let _ = app.update(Message::Project(path.clone(), ProjectMessage::LoadHub));
        let _ = app.update(Message::HubLoaded(path.clone(), 0, Ok(Arc::new(report))));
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
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_owned();
        let active = root.join("builds/active");
        let previous = root.join("builds/previous");
        fs::create_dir_all(&active).unwrap();
        fs::create_dir_all(&previous).unwrap();
        let exe = previous.join("forgebraid");
        fs::write(&exe, "").unwrap();
        selfbuild::point_link(&selfbuild::current_link(&root), &active).unwrap();
        selfbuild::point_link(&selfbuild::previous_link(&root), &previous).unwrap();
        fs::write(selfbuild::pending_marker(&root), "active\n0\n").unwrap();
        let (mut app, _task) = App::new(test_args(temp.path()), None);
        assert!(app.startup_notice.is_none());
        let _ = app.open_window();
        assert!(
            app.update(Message::WindowOpened(app.desktop.window_id().unwrap()))
                .units()
                > 0
        );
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
            selfbuild::read_build_link(&selfbuild::current_link(temp.path())).unwrap(),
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
            Screen::Move(Box::new(MoveDialog {
                applying: true,
                ..MoveDialog::default()
            })),
            Screen::Move(Box::new(MoveDialog {
                rollback: Rollback {
                    busy: true,
                    ..Rollback::default()
                },
                ..MoveDialog::default()
            })),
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
            default_config: None,
            theme_file: None,
            scan_timeout_secs: 120,
        };
        assert_eq!(
            load_catalogue(args.clone(), None).unwrap().catalogue.root,
            forgebraid_core::canonicalize(configured).unwrap()
        );
        args.root = Some(override_root.clone());
        assert_eq!(
            load_catalogue(args, None).unwrap().catalogue.root,
            forgebraid_core::canonicalize(override_root).unwrap()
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
            forgebraid_core::canonicalize(project).unwrap()
        };
        create_project("beta");
        let gamma = create_project("gamma");

        let args = Args {
            root: Some(root.clone()),
            config: Some(config),
            default_config: None,
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let (mut app, _task) = App::new(args.clone(), None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args.clone(), None).unwrap(),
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
            load_catalogue(args.clone(), None).unwrap(),
        ))));
        assert_eq!(app.selected().unwrap().path, gamma);

        let _ = app.update(Message::Scanned(Err("scan failed".into())));
        assert_eq!(app.selected().unwrap().path, gamma);
        assert_eq!(app.projects().len(), 3);

        fs::remove_dir_all(gamma).unwrap();
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args, None).unwrap(),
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
            default_config: None,
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let original = Arc::new(load_catalogue(args.clone(), None).unwrap());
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
        let latest = runtime.block_on(scan_catalogue(args, None));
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
            default_config: None,
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let mut snapshot = load_catalogue(args.clone(), None).unwrap();
        let alpha = snapshot.catalogue.projects[0].path.clone();
        let beta = snapshot.catalogue.projects[1].path.clone();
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
        snapshot.catalogue.projects[0].git = Some(git.clone());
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
            .git_confirmation_epoch = epoch;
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
            default_config: None,
            theme_file: None,
            scan_timeout_secs: 120,
        };
        let mut snapshot = load_catalogue(args.clone(), None).unwrap();
        let path = snapshot.catalogue.projects[0].path.clone();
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
        snapshot.catalogue.projects[0].git = Some(git.clone());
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
    pub(crate) fn marked_project(root: &Path, relative: &str) -> PathBuf {
        let project = root.join(relative);
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(".project.toml"), "").unwrap();
        forgebraid_core::canonicalize(project).unwrap()
    }

    pub(crate) fn test_scan(app: &mut App) {
        let snapshot = load_catalogue(
            app.args.clone(),
            app.agent_homes.as_ref().map(|homes| homes.claude.as_path()),
        )
        .unwrap();
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
    }

    #[test]
    fn tree_falls_back_to_the_first_project_in_display_order() {
        let dir = tempfile::tempdir().unwrap();
        let first = marked_project(dir.path(), "alpha/tool");
        marked_project(dir.path(), "Zeta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        assert_eq!(app.tree[0].name, "alpha");
        assert_eq!(app.selected().unwrap().path, first);
    }

    #[test]
    fn tree_retains_relative_collapse_state_and_reveals_search_results() {
        let dir = tempfile::tempdir().unwrap();
        let editor = marked_project(dir.path(), "tools/editor");
        marked_project(dir.path(), "tools/formatter");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let row_count = |app: &App| {
            app.tree_state
                .rows(&app.tree, app.filters.is_active())
                .len()
        };
        assert_eq!(row_count(&app), 3);

        let _ = app.update(Message::Tree(TreeAction::Toggle("tools".into())));
        assert_eq!(row_count(&app), 1);
        marked_project(dir.path(), "alpha");
        let _ = app.update(Message::Refresh);
        test_scan(&mut app);
        assert_eq!(row_count(&app), 2);

        let _ = app.update(Message::Search("editor".into()));
        assert_eq!(row_count(&app), 2);
        assert_eq!(app.tree[0].projects, 1);
        let _ = app.update(Message::ClearFilters);
        let _ = app.update(Message::Tree(TreeAction::Click("tools".into())));
        assert_eq!(row_count(&app), 4);
        assert!(
            !app.tree_state.keyboard,
            "a click leaves no keyboard cursor behind"
        );
        let _ = app.update(Message::Tree(TreeAction::Right));
        assert!(app.tree_state.keyboard);
        let _ = app.update(Message::Tree(TreeAction::Enter));
        assert_eq!(app.selected().unwrap().path, editor);
        let _ = app.update(Message::Tree(TreeAction::Left));
        let _ = app.update(Message::Tree(TreeAction::Left));
        assert_eq!(row_count(&app), 2);
    }

    pub(super) fn task_output(task: Task<Message>) -> Message {
        use iced::futures::StreamExt;
        use iced_runtime::Action;
        use iced_runtime::task::into_stream;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut task = into_stream(task).expect("worker task");
            while let Some(action) = task.next().await {
                if let Action::Output(message) = action {
                    return message;
                }
            }
            panic!("Expected a worker result");
        })
    }

    fn edit_settings(app: &mut App, message: SettingsMessage) -> usize {
        let result = task_output(app.update(Message::Settings(message)));
        app.update(result).units()
    }

    #[test]
    fn settings_conflict_keeps_the_draft_and_reapplies_only_edited_fields() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let args = test_args(dir.path());
        let path = args.default_config.clone().unwrap();
        fs::write(
            &path,
            "tmux_socket = \"original\"\neditor = [\"original-editor\"]\n",
        )
        .unwrap();
        let (mut app, _) = App::new(args, None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::TmuxSocket,
            "local".into(),
        )));

        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "'original-editor'".into(),
        )));
        let external = "# External change\ntmux_socket = \"external\"\neditor = [\"edit\"]\n";
        fs::write(&path, external).unwrap();
        edit_settings(&mut app, Edit::Save);
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(draft.config.tmux_socket.as_deref(), Some("local"));
        assert!(
            draft
                .error
                .as_deref()
                .is_some_and(|error| error.contains("changed on disk"))
        );
        assert!(draft.changed_on_disk);
        assert_eq!(draft.pending, Pending::Idle);

        let _ = app.update(Message::Settings(Edit::Text(
            TextField::TmuxSocket,
            "local-edited".into(),
        )));
        assert!(app.settings.as_ref().unwrap().error.is_none());
        edit_settings(&mut app, Edit::ReloadKeepEdits);
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(draft.config.tmux_socket.as_deref(), Some("local-edited"));
        assert_eq!(draft.editor, "edit");
        assert!(!draft.changed_on_disk);
        assert!(draft.can_save());

        edit_settings(&mut app, Edit::Save);
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("# External change"));
        let config = Config::load(&path).unwrap();
        assert_eq!(config.tmux_socket.as_deref(), Some("local-edited"));
        assert_eq!(config.editor.as_deref().unwrap(), ["edit"]);
    }

    #[test]
    fn settings_back_and_escape_leave_clean_preferences_applied() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let _ = marked_project(dir.path(), "alpha");
        let state_path = dir.path().join("gui.json");
        let args = test_args(dir.path());
        let original = "# Config\ntmux_socket = \"original\"\n";
        let config_path = args.default_config.clone().unwrap();
        fs::write(&config_path, original).unwrap();
        let (mut app, _) = App::with_state(args.clone(), None, Some(state_path.clone()), None);
        test_scan(&mut app);
        edit_settings(&mut app, Edit::Open);
        let theme = ThemeChoice::from_id("tokyo-night", false).unwrap();
        let saved_theme = task_output(app.update(Message::Theme(theme)));
        let _ = app.update(saved_theme);
        let saved_editor = task_output(app.update(Message::Settings(Edit::ChooseCommand(
            CommandKind::Editor,
            CommandChoice::BuiltIn,
        ))));
        assert!(matches!(saved_editor, Message::LayoutSaved(_)));
        let _ = app.update(saved_editor);
        let draft = app.settings.as_ref().unwrap();
        assert!(!draft.dirty());
        assert!(!draft.can_save());
        let _ = app.update(Message::Settings(Edit::Back));
        assert!(app.settings.is_none());

        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Escape);
        assert!(app.settings.is_none());
        assert_eq!(fs::read_to_string(config_path).unwrap(), original);
        let (restored, _) = App::with_state(args, None, Some(state_path), None);
        assert_eq!(restored.theme_choice, theme);
        assert!(restored.prefers_builtin_editor());
    }

    #[test]
    fn switching_sidebar_projects_from_settings_prompts_before_selecting() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let alpha = marked_project(dir.path(), "alpha");
        let beta = marked_project(dir.path(), "beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Theme(
            ThemeChoice::from_id("tokyo-night", false).unwrap(),
        ));
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::TmuxSocket,
            "draft".into(),
        )));

        let _ = app.update(Message::Escape);
        assert!(matches!(
            app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Settings)
        ));
        let _ = app.update(Message::Escape);
        assert!(app.settings.as_ref().unwrap().discard.is_none());
        let click = Message::Tree(TreeAction::Click("beta".into()));
        let _ = app.update(click.clone());
        assert!(matches!(
            &app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Select(path)) if path == &beta
        ));
        assert_eq!(app.selected().unwrap().path, alpha);
        let _ = app.update(Message::Settings(Edit::Discard));
        assert!(app.settings.is_none());
        assert_eq!(app.selected().unwrap().path, beta);
        assert_eq!(app.theme_choice.id(), "tokyo-night");

        edit_settings(&mut app, Edit::Open);
        let _ = app.update(click);
        assert!(app.settings.is_none());
    }

    #[test]
    fn settings_cancel_and_window_close_confirm_dirty_edits() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let args = test_args(dir.path());
        let path = args.default_config.clone().unwrap();
        let (mut app, _) = App::new(args, None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "'incomplete".into(),
        )));

        let cancel = app.update(Message::Settings(Edit::Back));
        assert_eq!(cancel.units(), 0);
        assert!(matches!(
            app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Settings)
        ));
        let _ = app.update(Message::Settings(Edit::KeepEditing));
        assert_eq!(app.settings.as_ref().unwrap().editor, "'incomplete");

        let id = window::Id::unique();
        assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
        assert!(
            matches!(app.settings.as_ref().unwrap().discard, Some(DiscardTarget::Window(target, false)) if id == target)
        );
        assert_eq!(app.update(Message::Settings(Edit::Discard)).units(), 1);
        assert!(app.settings.is_none());
        assert!(!path.exists());
    }

    #[test]
    fn close_with_dirty_settings_and_running_git_requires_both_confirmations() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "edit".into(),
        )));
        let activity = app.activity.entry(dir.path().join("tool")).or_default();
        activity.git_busy = Some("Pushing");
        activity.git_needs_close_warning = true;
        let id = window::Id::unique();

        assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
        assert!(matches!(
            app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Window(_, false))
        ));
        assert_eq!(app.update(Message::Settings(Edit::Discard)).units(), 0);
        assert!(app.settings.is_none());
        assert_eq!(app.close_warning, Some(id));
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 1);
    }

    #[test]
    fn close_anyway_after_failed_save_still_protects_the_draft() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "edit".into(),
        )));
        let save = app.update(Message::Settings(Edit::Save));
        let id = window::Id::unique();
        assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
        assert!(app.blocks_close());
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 0);

        let _ = app.update(Message::Settings(Edit::Saved(
            app.settings_revision,
            Err(settings::SaveError::Other("Disk full".into())),
        )));
        drop(save);
        assert!(!app.blocks_close());
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 0);
        assert_eq!(app.close_warning, None);
        assert!(matches!(
            app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Window(_, true))
        ));
        assert_eq!(app.update(Message::Settings(Edit::Discard)).units(), 1);
    }

    #[test]
    fn close_during_revert_does_not_keep_a_stale_discard_prompt() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "edit".into(),
        )));
        assert_eq!(app.update(Message::Settings(Edit::Revert)).units(), 0);
        let revert = app.update(Message::Settings(Edit::Discard));
        let id = window::Id::unique();
        assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
        let loaded = task_output(revert);
        assert_eq!(app.update(loaded).units(), 1);
        assert!(app.settings.is_none());
    }

    #[test]
    fn file_save_conflict_compares_and_saves_a_copy_before_reload() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        fs::write(&path, "old\r\n").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        assert!(app.file_editor.as_ref().unwrap().dirty);

        fs::write(&path, "external\r\n").unwrap();
        let saved = task_output(app.update(Message::File(Edit::Save)));
        let _ = app.update(saved);
        let editor = app.file_editor.as_ref().unwrap();
        assert!(editor.changed_on_disk);
        assert_eq!(editor.content.text(), "xold\n");
        assert_eq!(app.update(Message::File(Edit::Save)).units(), 0);

        let compared = task_output(app.update(Message::File(Edit::Compare)));
        let _ = app.update(compared);
        let _ = app.update(Message::File(Edit::CompareEdit(Action::Edit(
            Change::Insert('!'),
        ))));
        let editor = app.file_editor.as_ref().unwrap();
        assert_eq!(editor.comparison.as_ref().unwrap().text(), "external\n");
        assert_eq!(editor.content.text(), "xold\n");

        let conflicts = path.parent().unwrap().join("state/conflicts");
        app.conflict_dir = Some(conflicts.clone());
        let saved = task_output(app.update(Message::File(Edit::SaveCopy)));
        let _ = app.update(saved);
        let editor = app.file_editor.as_ref().unwrap();
        let saved_path = editor.saved_copy.as_ref().unwrap();
        assert!(saved_path.starts_with(&conflicts), "{saved_path:?}");
        assert_eq!(fs::read_to_string(saved_path).unwrap(), "xold\r\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "external\r\n");
        assert!(editor.changed_on_disk);
        assert!(!editor.can_save_copy());
        assert_eq!(app.update(Message::File(Edit::SaveCopy)).units(), 0);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('y')))));
        let _ = app.update(Message::File(Edit::CheckDraft(
            Instant::now() + Duration::from_secs(1),
        )));
        assert!(app.file_editor.as_ref().unwrap().can_save_copy());
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Backspace))));
        assert_eq!(app.update(Message::File(Edit::Revert)).units(), 0);
        assert!(matches!(
            app.file_editor.as_ref().unwrap().discard,
            Some(EditorDestination::Reload)
        ));
        let _ = app.update(Message::File(Edit::KeepEditing));
        assert_eq!(app.file_editor.as_ref().unwrap().content.text(), "xold\n");
        let _ = app.update(Message::File(Edit::Revert));
        let loaded = task_output(app.update(Message::File(Edit::Discard)));
        let _ = app.update(loaded);
        let editor = app.file_editor.as_ref().unwrap();
        assert_eq!(editor.content.text(), "external\n");
        assert!(!editor.changed_on_disk);
        assert!(editor.comparison.is_none());

        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        let saved = task_output(app.update(Message::File(Edit::Save)));
        let _ = app.update(saved);
        assert!(!app.file_editor.as_ref().unwrap().dirty);
        assert_eq!(fs::read_to_string(&path).unwrap(), "xexternal\r\n");
    }

    #[test]
    fn file_reload_completes_navigation_requested_during_reload() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        let _ = app.update(Message::File(Edit::Revert));
        let reload = app.update(Message::File(Edit::Discard));
        let _ = app.update(Message::Tab(ProjectTab::Git));
        let _ = app.update(task_output(reload));
        assert!(app.file_editor.is_none());
        assert_eq!(app.tab, ProjectTab::Git);
    }

    #[test]
    fn tree_enter_and_selecting_the_same_project_keep_the_editor_open() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let first = marked_project(dir.path(), "alpha");
        let second = marked_project(dir.path(), "beta");
        let path = first.join("notes.md");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let loaded = task_output(app.update(Message::File(Edit::Open(path))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));

        app.tree_state.cursor = Some("beta".into());
        assert_eq!(app.update(Message::Tree(TreeAction::Enter)).units(), 0);
        assert_eq!(app.update(Message::Select(first.clone())).units(), 0);
        assert_eq!(app.selected().unwrap().path, first);
        assert!(app.file_editor.as_ref().unwrap().discard.is_none());

        app.tree_state.cursor = Some("alpha".into());
        app.tree_state.keyboard = true;
        let _ = app.update(Message::Tree(TreeAction::Click("beta".into())));
        assert!(matches!(
            app.file_editor.as_ref().unwrap().discard,
            Some(EditorDestination::Navigate(_))
        ));
        let _ = app.update(Message::File(Edit::KeepEditing));
        assert_eq!(app.tree_state.cursor.as_deref(), Some(Path::new("alpha")));
        assert!(app.tree_state.keyboard);
        assert_eq!(app.selected().unwrap().path, first);

        let _ = app.update(Message::Tree(TreeAction::Click("beta".into())));
        let _ = app.update(Message::File(Edit::Discard));
        assert_eq!(app.selected().unwrap().path, second);
        assert_eq!(app.tree_state.cursor.as_deref(), Some(Path::new("beta")));
    }

    #[test]
    fn editor_keeps_its_project_when_search_changes_until_close() {
        let dir = tempfile::tempdir().unwrap();
        let first = marked_project(dir.path(), "alpha");
        let second = marked_project(dir.path(), "beta");
        let path = first.join("notes.md");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let loaded = task_output(app.update(Message::File(FileMessage::Open(path.clone()))));
        let _ = app.update(loaded);

        let _ = app.update(Message::Search("beta".into()));
        assert_eq!(app.visible_count(), 1);
        assert_eq!(app.tree[0].relative, Path::new("beta"));
        assert_eq!(app.selected().unwrap().path, first);
        assert_eq!(app.file_editor.as_ref().unwrap().path, path);
        let _ = app.update(Message::Refresh);
        test_scan(&mut app);
        assert_eq!(app.selected().unwrap().path, first);

        let _ = app.update(Message::File(FileMessage::Close));
        assert!(app.file_editor.is_none());
        assert_eq!(app.selected().unwrap().path, second);
    }

    #[test]
    fn editor_idle_check_clears_the_badge_when_edits_restore_the_file() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        fs::write(&path, "initial\r\n").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        assert!(app.file_editor.as_ref().unwrap().dirty);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Backspace))));
        let _ = app.update(Message::File(Edit::CheckDraft(
            Instant::now() + Duration::from_secs(1),
        )));
        assert!(!app.file_editor.as_ref().unwrap().dirty);
        assert!(!app.file_editor.as_ref().unwrap().can_save());
        let _ = app.update(Message::File(Edit::Close));
        assert!(app.file_editor.is_none());
    }

    #[test]
    fn window_cannot_close_while_a_file_save_is_pending() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        let save = app.update(Message::File(Edit::Save));

        let id = window::Id::unique();
        assert_eq!(app.update(Message::CloseRequested(id)).units(), 0);
        assert_eq!(app.close_warning, Some(id));
        assert_eq!(app.running_operations(), ["Saving text file"]);
        assert!(app.blocks_close());
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 0);
        assert!(app.file_editor.as_ref().unwrap().discard.is_none());

        let _ = app.update(task_output(save));
        assert!(!app.blocks_close());
        assert_eq!(fs::read_to_string(&path).unwrap(), "xinitial");
        assert_eq!(app.update(Message::CloseAnyway(id)).units(), 1);
    }

    #[test]
    fn unsupported_line_endings_fall_back_to_the_external_editor() {
        use FileMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        for (content, reason) in [
            ("first\r\nsecond\n", "mixes CRLF and LF"),
            ("first\r\r\nsecond\r\n", "extra carriage returns"),
        ] {
            let path = dir.path().join("unsupported.txt");
            fs::write(&path, content).unwrap();
            let (mut app, _) = App::new(test_args(dir.path()), None);
            let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
            let external = app.update(loaded);
            assert_eq!(external.units(), 1);
            let editor = app.file_editor.as_ref().unwrap();
            assert!(editor.file.is_none());
            assert!(editor.external_notice.as_deref().unwrap().contains(reason));
            assert_eq!(fs::read_to_string(path).unwrap(), content);
        }
    }

    #[test]
    fn crlf_paste_can_save_at_the_encoded_size_limit() {
        use FileMessage as Edit;
        use forgebraid_core::textfile::MAX_SIZE;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crlf.txt");
        let initial = "start\r\n";
        fs::write(&path, initial).unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
        let _ = app.update(loaded);
        let pasted = "x".repeat(MAX_SIZE as usize - initial.len() - 2) + "\r\n";
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Paste(
            Arc::new(pasted),
        )))));

        let saved = task_output(app.update(Message::File(Edit::Save)));
        let _ = app.update(saved);
        assert!(app.file_editor.as_ref().unwrap().error.is_none());
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_SIZE);
        assert!(fs::read_to_string(path).unwrap().ends_with("\r\nstart\r\n"));
    }

    #[test]
    fn disappeared_project_file_cannot_be_recreated_by_reloading() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.txt");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));
        fs::remove_file(&path).unwrap();
        let saved = task_output(app.update(Message::File(Edit::Save)));
        let _ = app.update(saved);
        assert!(app.file_editor.as_ref().unwrap().changed_on_disk);

        let _ = app.update(Message::File(Edit::Revert));
        let reload = task_output(app.update(Message::File(Edit::Discard)));
        let _ = app.update(reload);
        let editor = app.file_editor.as_ref().unwrap();
        assert_eq!(editor.content.text(), "xinitial");
        assert!(
            editor
                .error
                .as_deref()
                .unwrap()
                .contains("missing from disk")
        );
        assert!(!editor.can_save());
        assert!(!path.exists());
    }

    #[test]
    fn worktree_deletions_cannot_open_in_the_built_in_editor() {
        use forgebraid_core::git::{ChangeKind, ChangedFile};

        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "tool");
        let relative = PathBuf::from("deleted.txt");
        let path = project.join(&relative);
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);

        for (staged, unstaged) in [('.', 'D'), ('D', '.')] {
            app.activity.entry(project.clone()).or_default().files =
                Some(Ok(Arc::new([ChangedFile {
                    path: relative.display().to_string(),
                    original_path: None,
                    raw_path: relative.clone(),
                    raw_original_path: None,
                    staged,
                    unstaged,
                    kind: ChangeKind::Ordinary,
                }])));
            let edit = app.update(Message::Project(
                project.clone(),
                ProjectMessage::EditFile(path.clone()),
            ));
            assert_eq!(edit.units(), 0);
            assert!(app.file_editor.is_none());
        }
        assert!(!path.exists());
    }

    #[test]
    fn queued_layout_write_persists_the_latest_preferences_after_the_first_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        app.layout = layout::Layout::with_path(Some(path.clone()));
        let _ = app.update(Message::Splitter(Splitter::Press(300.0)));
        let _ = app.update(Message::Splitter(Splitter::Move(350.0)));
        let first_width = app.sidebar_width();
        let first = app.update(Message::Splitter(Splitter::Release));
        assert_eq!(first.units(), 1);
        assert_eq!(app.update(Message::Splitter(Splitter::Reset)).units(), 0);
        let final_width = app.sidebar_width();
        assert_ne!(first_width, final_width);

        let completed = task_output(first);
        assert_eq!(
            layout::Layout::load(Some(path.clone())).unwrap().width(),
            first_width
        );
        let second = app.update(completed);
        assert_eq!(second.units(), 1);
        let _ = app.update(task_output(second));
        assert!(!app.blocks_close());
        assert_eq!(
            layout::Layout::load(Some(path)).unwrap().width(),
            final_width
        );
    }

    #[test]
    fn work_header_resolves_the_agent_before_showing_a_start_confirmation() {
        use forgebraid_core::remote::Ownership;

        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "tool");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let mut snapshot = load_catalogue(
            app.args.clone(),
            app.agent_homes.as_ref().map(|homes| homes.claude.as_path()),
        )
        .unwrap();
        snapshot.catalogue.projects[0].ownership = Some(Ownership::Work);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        assert_eq!(ProjectKind::of(app.selected().unwrap()), ProjectKind::Work);
        let start = || {
            Message::Project(
                project.clone(),
                ProjectMessage::HubOpen(OpenRequest::Start(None)),
            )
        };

        assert_eq!(app.update(start()).units(), 1);
        let activity = app.activity(&project);
        assert!(activity.hub.loading);
        assert!(activity.pending_open.is_none());
        let id = activity.hub.start_confirmation.unwrap();
        assert_eq!(app.update(start()).units(), 0);
        assert_eq!(
            app.update(Message::Project(
                project.clone(),
                ProjectMessage::ConfirmOpen(id)
            ))
            .units(),
            0
        );

        let (mut report, _) = agent_hub::tests::live_report(dir.path(), &project, false);
        report.sessions.sessions[0].agent = Agent::Codex;
        let _ = app.update(Message::HubLoaded(project.clone(), 0, Ok(Arc::new(report))));
        let activity = app.activity(&project);
        let pending = activity.pending_open.as_ref().unwrap();
        assert_eq!(pending.id, id);
        assert!(matches!(
            pending.request,
            OpenRequest::Start(Some(Agent::Codex))
        ));
        assert_eq!(
            pending.request.description(&project),
            format!("Allow Codex to run in {}?", project.display())
        );
        assert!(!activity.opening);
    }

    #[test]
    fn resuming_with_no_live_detection_requires_confirmation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("projects");
        let project = marked_project(&root, "tool");
        let homes = AgentHomes::under(&temp.path().join("home"))
            .with_proc_root(&temp.path().join("missing-proc"));
        let sessions = homes.codex.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("rollout-test.jsonl"),
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "session_meta",
                    "payload": {"id": "session-id", "cwd": project, "source": "cli"},
                })
            ),
        )
        .unwrap();
        fs::write(root.join("config.toml"), "terminal = [\"test-terminal\"]\n").unwrap();
        let (mut app, _) = App::new(test_args(&root), None);
        let snapshot = load_catalogue(app.args.clone(), None).unwrap();
        let report = agent_hub::load(&project, &snapshot.config, Some(&homes)).unwrap();
        assert!(!report.live_detection_available());
        let mut plan = Arc::clone(report.resume_plan(0).unwrap().unwrap());
        Arc::make_mut(&mut plan).argv.clear();
        let request = OpenRequest::Launch(plan);
        assert!(matches!(
            request.run(&project, &snapshot.config, Some(&homes), false),
            Err(project_actions::OpenError::Other(error))
                if error.contains(agent_hub::SESSION_MAY_BE_RUNNING)
        ));
        app.agent_homes = Some(homes);
        let _ = app.update(Message::Scanned(Ok(Arc::new(snapshot))));
        assert_eq!(app.selected().unwrap().path, project);
        app.activity.entry(project.clone()).or_default();
        let _ = app.update(Message::HubLoaded(project.clone(), 0, Ok(report)));
        let open = Message::Project(project.clone(), ProjectMessage::HubOpen(request));
        assert_eq!(app.update(open.clone()).units(), 0);
        let activity = app.activity(&project);
        let pending = activity.pending_open.as_ref().unwrap();
        assert!(pending.unknown_live_status);
        assert!(!pending.work);
        assert!(!activity.opening);

        let cancel = Message::Project(project.clone(), ProjectMessage::CancelOpen);
        let _ = app.update(cancel);
        assert!(app.activity(&project).pending_open.is_none());
        let _ = app.update(open);
        let pending = app
            .activity
            .get_mut(&project)
            .unwrap()
            .pending_open
            .as_mut()
            .unwrap();
        pending.shown -= Duration::from_millis(500);
        let id = pending.id;
        let completed = task_output(app.update(Message::Project(
            project.clone(),
            ProjectMessage::ConfirmOpen(id),
        )));
        let _ = app.update(completed);
        assert!(matches!(
            &app.activity(&project).open_error,
            Some(project_actions::OpenError::Other(error)) if error == "the terminal command is empty"
        ));
    }

    #[test]
    fn file_reload_to_binary_falls_back_after_discarding_the_draft() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, "initial").unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let loaded = task_output(app.update(Message::File(Edit::Open(path.clone()))));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Insert('x')))));

        fs::write(&path, b"binary\0").unwrap();
        assert_eq!(app.update(Message::File(Edit::Revert)).units(), 0);
        let loaded = task_output(app.update(Message::File(Edit::Discard)));
        let external = app.update(loaded);
        assert!(external.units() > 0);
        let editor = app.file_editor.as_ref().unwrap();
        assert!(!editor.dirty);
        assert!(editor.file.is_none());
        assert!(editor.external_notice.is_some());
    }

    #[test]
    fn raw_settings_editor_can_create_the_config_directory() {
        use FileMessage as Edit;
        use iced::widget::text_editor::{Action, Edit as Change};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings").join("config.toml");
        let mut args = test_args(dir.path());
        args.default_config = Some(path.clone());
        let (mut app, _) = App::new(args, None);
        edit_settings(&mut app, SettingsMessage::Open);
        let loaded = task_output(app.update(Message::Settings(SettingsMessage::EditConfig)));
        let _ = app.update(loaded);
        let _ = app.update(Message::File(Edit::Edit(Action::Edit(Change::Paste(
            Arc::new("launch_via_shell = false\n".to_owned()),
        )))));
        let saved = task_output(app.update(Message::File(Edit::Save)));
        let _ = app.update(saved);
        assert_eq!(Config::load(&path).unwrap().launch_via_shell, Some(false));
        assert!(!app.file_editor.as_ref().unwrap().dirty);
    }

    #[test]
    fn settings_toggles_keep_implicit_defaults_and_guard_empty_reference_lists() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        edit_settings(&mut app, Edit::Open);
        for field in [ToggleField::LaunchViaShell, ToggleField::EditorInTerminal] {
            let _ = app.update(Message::Settings(Edit::Toggle(field, false)));
            assert!(app.settings.as_ref().unwrap().can_save());
            let _ = app.update(Message::Settings(Edit::Toggle(field, true)));
            assert!(!app.settings.as_ref().unwrap().can_save());
        }
        let _ = app.update(Message::Settings(Edit::Toggle(
            ToggleField::DefaultReferenceRoots,
            false,
        )));
        let draft = app.settings.as_ref().unwrap();
        assert!(draft.problems_for("reference_roots").next().is_some());
        assert!(!draft.can_save());
        assert_eq!(app.update(Message::Settings(Edit::Save)).units(), 0);
        let _ = app.update(Message::Settings(Edit::Toggle(
            ToggleField::DefaultReferenceRoots,
            true,
        )));
        assert_eq!(app.settings.as_ref().unwrap().config, Config::default());
    }

    #[test]
    fn personal_checklist_toggles_exact_patterns_and_keeps_manual_patterns() {
        use SettingsMessage as Edit;
        use forgebraid_core::remote::{Ownership, RemoteLocation};

        let dir = tempfile::tempdir().unwrap();
        let args = test_args(dir.path());
        let manual = "manual.example/archive";
        Config {
            personal_remotes: vec![manual.into(), "Git.Example/Team/Sub/".into()],
            ..Config::default()
        }
        .save(args.default_config.as_deref().unwrap())
        .unwrap();
        let (mut app, _) = App::new(args, None);
        edit_settings(&mut app, Edit::Open);

        let host = "git.example";
        let team = "git.example/Team";
        let sub = "git.example/Team/Sub";
        for pattern in [host, team, sub] {
            let _ = app.update(Message::Settings(Edit::Personal(pattern.into(), true)));
        }
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(
            draft.config.personal_remotes,
            [manual, "Git.Example/Team/Sub/", host, team]
        );
        assert!(draft.inherits_pattern(sub));
        assert!(!draft.has_pattern("git.example/team/sub"));

        let _ = app.update(Message::Settings(Edit::Personal(
            "GIT.EXAMPLE/".into(),
            false,
        )));
        let draft = app.settings.as_ref().unwrap();
        assert!(draft.has_pattern(team));
        assert!(draft.inherits_pattern(sub));
        let _ = app.update(Message::Settings(Edit::Personal(
            "GIT.EXAMPLE/Team/".into(),
            false,
        )));
        let draft = app.settings.as_ref().unwrap();
        assert!(!draft.inherits_pattern(sub));
        assert!(draft.has_pattern(sub));
        for (url, expected) in [
            ("https://git.example/Team/Sub/repo.git", Ownership::Personal),
            ("https://git.example/Team/repo.git", Ownership::Work),
        ] {
            assert_eq!(
                draft.config.ownership(&RemoteLocation::parse(url)),
                expected
            );
        }
        let _ = app.update(Message::Settings(Edit::Personal(sub.into(), false)));
        assert_eq!(
            app.settings.as_ref().unwrap().config.personal_remotes,
            [manual]
        );
    }

    #[test]
    fn manual_personal_patterns_accept_nested_namespaces_and_ipv6_hosts() {
        use SettingsMessage as Edit;
        use forgebraid_core::remote::{Ownership, RemoteLocation};

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        edit_settings(&mut app, Edit::Open);
        for pattern in ["git.example/Team/Sub/", "[2001:db8::1]/Team/Sub"] {
            let _ = app.update(Message::Settings(Edit::ShowPattern));
            let _ = app.update(Message::Settings(Edit::PatternInput(pattern.into())));
            let validated = task_output(app.update(Message::Settings(Edit::SubmitPattern)));
            let _ = app.update(validated);
            let draft = app.settings.as_ref().unwrap();
            assert!(draft.pattern_error.is_none());
            assert!(draft.problems_for("personal_remotes").next().is_none());
        }
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(
            draft.config.personal_remotes,
            ["git.example/Team/Sub", "2001:db8::1/Team/Sub"]
        );
        assert_eq!(
            draft.config.ownership(&RemoteLocation::parse(
                "ssh://[2001:db8::1]/Team/Sub/repo.git"
            )),
            Ownership::Personal,
        );
        for pattern in [
            "ssh://git.example/Team/Sub",
            "git@git.example/Team",
            "git.example:Team/Sub",
            "git.example:/Team/Sub",
        ] {
            let _ = app.update(Message::Settings(Edit::ShowPattern));
            let _ = app.update(Message::Settings(Edit::PatternInput(pattern.into())));
            let _ = app.update(Message::Settings(Edit::SubmitPattern));
            let draft = app.settings.as_ref().unwrap();
            assert!(draft.pattern_error.is_some(), "{pattern}");
            assert_eq!(draft.config.personal_remotes.len(), 2);
        }
    }

    #[test]
    fn missing_folder_selection_focuses_manual_reference_input_and_reload_keeps_it() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let args = test_args(dir.path());
        let config_path = args.default_config.clone().unwrap();
        Config {
            reference_roots: Some(vec![dir.path().to_owned()]),
            ..Config::default()
        }
        .save(&config_path)
        .unwrap();
        let (mut app, _) = App::new(args, None);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::TmuxSocket,
            "coding".into(),
        )));
        fs::write(config_path, "").unwrap();
        edit_settings(&mut app, Edit::Save);
        assert!(app.settings.as_ref().unwrap().changed_on_disk);
        let field = FolderField::Reference;
        let _ = app.update(Message::Settings(Edit::ChooseFolder(field)));
        let revision = app.settings.as_ref().unwrap().folder_picker.unwrap();
        let result = app.update(Message::Settings(Edit::FolderChosen(revision, field, None)));
        assert_eq!(result.units(), 2);
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(draft.folder_notice, Some(field));
        assert_eq!(draft.reference_input.as_deref(), Some(""));
        assert!(draft.folder_picker.is_none());
        let path = dir.path().join("references");
        fs::create_dir(&path).unwrap();
        let written_path = path.display().to_string();
        let _ = app.update(Message::Settings(Edit::ReferenceInput(
            written_path.clone(),
        )));
        edit_settings(&mut app, Edit::ReloadKeepEdits);
        let draft = app.settings.as_ref().unwrap();
        assert!(draft.config.reference_roots.is_none());
        assert_eq!(
            draft.reference_input.as_deref(),
            Some(written_path.as_str())
        );
        let _ = app.update(Message::Settings(Edit::SubmitReference));
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(
            draft.config.reference_roots.as_deref(),
            Some([path].as_slice())
        );
        assert!(draft.reference_input.is_none());
    }

    #[test]
    fn settings_results_for_old_revisions_are_ignored() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        let old_load = task_output(app.update(Message::Settings(Edit::Open)));
        let _ = app.update(Message::Settings(Edit::Back));
        edit_settings(&mut app, Edit::Open);
        let validation = task_output(app.update(Message::Settings(Edit::Text(
            TextField::ProjectsRoot,
            dir.path().join("missing").display().to_string(),
        ))));
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::ProjectsRoot,
            dir.path().display().to_string(),
        )));
        let _ = app.update(old_load);
        let _ = app.update(validation);
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(draft.config.projects_root.as_deref(), Some(dir.path()));
        assert!(draft.problems_for("projects_root").next().is_none());
    }

    #[test]
    fn invalid_editor_or_terminal_arguments_block_save() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "# Keep this\ntmux_socket = \"coding\"\n";
        fs::write(&path, original).unwrap();
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::TmuxSocket,
            "other".into(),
        )));
        for (field, key) in [
            (TextField::Editor, "editor"),
            (TextField::Terminal, "terminal"),
        ] {
            let _ = app.update(Message::Settings(Edit::Text(
                field,
                "command 'unfinished".into(),
            )));
            let draft = app.settings.as_ref().unwrap();
            assert!(draft.problems_for(key).next().is_some());
            assert!(!draft.can_save());
            assert_eq!(app.update(Message::Settings(Edit::Save)).units(), 0);
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            let _ = app.update(Message::Settings(Edit::Text(
                field,
                "command 'two words'".into(),
            )));
            assert!(app.settings.as_ref().unwrap().can_save());
        }

        assert_eq!(app.update(Message::Settings(Edit::Revert)).units(), 0);
        assert!(matches!(
            app.settings.as_ref().unwrap().discard,
            Some(DiscardTarget::Revert)
        ));
        edit_settings(&mut app, Edit::Discard);
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(draft.config.tmux_socket.as_deref(), Some("coding"));
        assert!(!draft.can_save());
        let _ = app.update(Message::Settings(Edit::Back));
        assert!(app.settings.is_none());
    }

    #[test]
    fn saving_settings_preserves_comments_and_reloads_the_catalogue() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let old_root = dir.path().join("old");
        let new_root = dir.path().join("new");
        let first_project = marked_project(&old_root, "alpha");
        let second_project = marked_project(&new_root, "beta");
        let path = dir.path().join("settings.toml");
        fs::write(
            &path,
            format!(
                "# User preferences\nprojects_root = {:?} # Catalogue location\n",
                old_root.display().to_string(),
            ),
        )
        .unwrap();
        let mut args = test_args(dir.path());
        args.root = None;
        args.config = Some(path.clone());
        let (mut app, _) = App::new(args, None);
        test_scan(&mut app);
        assert_eq!(app.selected().unwrap().path, first_project);
        let prior = app.snapshot.clone().unwrap();

        let _ = app.update(Message::Refresh);
        edit_settings(&mut app, Edit::Open);
        assert_eq!(app.settings.as_ref().unwrap().path.as_ref(), Some(&path));
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::ProjectsRoot,
            new_root.display().to_string(),
        )));
        let _ = app.update(Message::Settings(Edit::Text(
            TextField::Editor,
            "edit 'two words' {path}".into(),
        )));
        let _ = app.update(Message::Settings(Edit::ShowPattern));
        let _ = app.update(Message::Settings(Edit::PatternInput(
            "github.com/alice".into(),
        )));
        let _ = app.update(Message::Settings(Edit::SubmitPattern));
        edit_settings(&mut app, Edit::Save);
        assert!(app.settings.is_none());
        assert!(app.scanning);
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains("# User preferences"));
        assert!(written.contains("# Catalogue location"));
        let config = Config::load(&path).unwrap();
        assert_eq!(
            config.editor.as_deref().unwrap(),
            ["edit", "two words", "{path}"]
        );
        assert_eq!(config.personal_remotes, ["github.com/alice"]);
        assert!(app.snapshot.is_none());

        let _ = app.update(Message::Scanned(Ok(prior)));
        assert!(app.scanning);
        assert!(app.snapshot.is_none());
        test_scan(&mut app);
        assert!(!app.scanning);
        assert_eq!(app.selected().unwrap().path, second_project);
        assert_eq!(app.snapshot.as_ref().unwrap().config, config);
    }

    #[test]
    fn saving_during_a_scan_reclassifies_the_unchanged_root_and_discards_stale_results() {
        use SettingsMessage as Edit;
        use forgebraid_core::git::{CheckoutKind, GitState, Remote};
        use forgebraid_core::remote::{Ownership, RemoteLocation};

        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "tool");
        let mut args = test_args(dir.path());
        args.root = None;
        Config {
            projects_root: Some(dir.path().to_owned()),
            ..Config::default()
        }
        .save(args.default_config.as_deref().unwrap())
        .unwrap();
        let (mut app, _) = App::new(args, None);
        let mut snapshot = load_catalogue(
            app.args.clone(),
            app.agent_homes.as_ref().map(|homes| homes.claude.as_path()),
        )
        .unwrap();
        let url = "https://example.org/alice/tool.git";
        snapshot.catalogue.projects[0].git = Some(GitState {
            checkout: CheckoutKind::Repository,
            remotes: vec![Remote {
                name: "origin".into(),
                url: url.into(),
                location: RemoteLocation::parse(url),
                push_urls: Vec::new(),
                push_locations: Vec::new(),
            }],
            remotes_known: true,
            status: None,
            errors: Vec::new(),
        });
        snapshot.catalogue.projects[0].ownership = Some(Ownership::Work);
        let prior = Arc::new(snapshot);
        let _ = app.update(Message::Scanned(Ok(prior.clone())));
        let _ = app.update(Message::Kind(ProjectKind::Work));
        let _ = app.update(Message::Refresh);
        assert!(app.scanning);
        let _ = app.update(Message::Project(
            project.clone(),
            ProjectMessage::FindReferences,
        ));
        edit_settings(&mut app, Edit::Open);
        let _ = app.update(Message::Settings(Edit::ShowPattern));
        let _ = app.update(Message::Settings(Edit::PatternInput(
            "example.org/alice".into(),
        )));
        let _ = app.update(Message::Settings(Edit::SubmitPattern));
        edit_settings(&mut app, Edit::Save);

        assert_eq!(ProjectKind::of(&app.projects()[0]), ProjectKind::Personal);
        assert_eq!(app.visible_count(), 0);
        assert!(!app.activity(&project).finding_references);
        let _ = app.update(Message::ReferencesFound(
            project.clone(),
            0,
            Err("Old search".into()),
        ));
        assert!(app.activity(&project).references.is_none());

        let fresh_scan = app.update(Message::Scanned(Ok(prior)));
        assert!(app.scanning);
        assert_eq!(ProjectKind::of(&app.projects()[0]), ProjectKind::Personal);
        let fresh = task_output(fresh_scan);
        let _ = app.update(fresh);
        assert!(!app.scanning);
        assert_eq!(
            app.snapshot.as_ref().unwrap().config.personal_remotes,
            ["example.org/alice"]
        );
    }

    #[test]
    fn settings_keeps_custom_reference_rows_and_rejects_an_empty_location() {
        use SettingsMessage as Edit;

        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("references");
        fs::create_dir(&custom).unwrap();
        let args = test_args(dir.path());
        Config {
            reference_roots: Some(vec![custom.clone()]),
            ..Config::default()
        }
        .save(args.default_config.as_deref().unwrap())
        .unwrap();
        let (mut app, _) = App::new(args, None);
        test_scan(&mut app);
        edit_settings(&mut app, Edit::Open);
        for enabled in [true, false] {
            let _ = app.update(Message::Settings(Edit::Toggle(
                ToggleField::DefaultReferenceRoots,
                enabled,
            )));
        }
        let draft = app.settings.as_ref().unwrap();
        assert_eq!(
            draft.config.reference_roots.as_deref(),
            Some([custom].as_slice())
        );
        let _ = app.update(Message::Settings(Edit::RemoveReference(0)));
        let draft = app.settings.as_ref().unwrap();
        assert!(draft.problems_for("reference_roots").next().is_some());
        assert!(!draft.can_save());
    }

    #[test]
    fn missing_editor_offers_editor_settings() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "tool");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let launch = app.update(Message::Project(
            project.clone(),
            ProjectMessage::Open(OpenAction::Editor),
        ));
        assert!(launch.units() > 0);
        assert!(app.activity(&project).opening);
        let _ = app.update(Message::OpenFinished(
            project.clone(),
            0,
            Err(project_actions::OpenError::EditorNotConfigured),
        ));
        assert!(matches!(
            app.activity(&project).open_error,
            Some(project_actions::OpenError::EditorNotConfigured)
        ));
        assert!(!app.activity(&project).opening);
        let focus = edit_settings(&mut app, SettingsMessage::OpenEditor);
        assert!(app.settings.as_ref().unwrap().editable());
        assert_eq!(focus, 1);
        assert_eq!(
            app.settings.as_ref().unwrap().open_choices,
            Some(CommandKind::Editor)
        );
        let _ = app.update(Message::Settings(SettingsMessage::Text(
            TextField::Editor,
            "edit".into(),
        )));
        edit_settings(&mut app, SettingsMessage::Save);
        let _ = app.update(Message::OpenFinished(
            project.clone(),
            0,
            Err(project_actions::OpenError::EditorNotConfigured),
        ));
        assert!(app.activity(&project).open_error.is_none());
    }
}
