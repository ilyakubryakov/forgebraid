use super::*;
use forgebraid_core::{
    fleetwright::{self as fw, Action, Fleet},
    hub::launch,
};

#[derive(Debug, Clone)]
pub enum Event {
    Detected(Option<Fleet>),
    Install,
    Installed(Result<Fleet, String>),
    Refresh,
    Questions(u64, Option<usize>),
    Loaded(u64, PathBuf, Result<Arc<fw::Snapshot>, String>),
    Choose(Field, String),
    Section(Section),
    Run(PathBuf, Action),
    Confirm(u64),
    Cancel,
    Finished(PathBuf, Result<String, String>),
    Dismiss,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    #[default]
    Tasks,
    Delegate,
    Review,
    Knowledge,
    Usage,
}
#[derive(Debug, Clone, Copy)]
pub enum Field {
    Worker,
    Author,
    Reviewer,
    Title,
    Brief,
    Context,
    Query,
}

#[derive(Default)]
pub struct Form {
    pub section: Section,
    pub worker: String,
    pub author: String,
    pub reviewer: String,
    pub title: String,
    pub brief: String,
    pub context: String,
    pub query: String,
}
pub struct PendingAction {
    pub id: u64,
    pub path: PathBuf,
    pub action: Action,
    pub shown: Instant,
}

#[derive(Default)]
pub struct State {
    pub runtime: Option<Fleet>,
    pub checked: bool,
    pub questions: Option<usize>,
    checking_questions: bool,
    pub install_error: Option<String>,
    pub busy: Option<&'static str>,
    pub pending: Option<PendingAction>,
    revision: u64,
    queued: bool,
    pub loading: Option<PathBuf>,
    pub report: Option<(PathBuf, Result<Arc<fw::Snapshot>, String>)>,
    pub output: Option<(Option<PathBuf>, Result<String, String>)>,
    global_action: bool,
    pub forms: HashMap<PathBuf, Form>,
}

pub fn machine_wide(action: &Action) -> bool {
    matches!(
        action,
        Action::SetLead(_) | Action::Import | Action::Index | Action::RefreshBudget | Action::Usage
    )
}

pub fn confirmation(action: &Action) -> Option<String> {
    Some(match action {
        Action::Delegate {
            worker,
            title,
            permissions,
            ..
        } => format!(
            "Send the brief and allow {worker} with {permissions} permissions to work in a separate Git worktree for “{title}”? This can share project data and use provider credits."
        ),
        Action::Review {
            author, reviewer, ..
        } => format!(
            "Send uncommitted changes including untracked files and project context to {reviewer} for independent review of {author}'s work?"
        ),
        Action::Launch { agent, new } => format!(
            "{} {agent} with Fleetwright? The agent can access project data.",
            if *new {
                "Start a new session with"
            } else {
                "Open or reconnect to"
            }
        ),
        Action::Console => "Open the Fleetwright console in this project?".into(),
        Action::SetLead(agent) => format!(
            "Make {agent} the default Fleetwright lead on this machine? This applies across projects."
        ),
        Action::Import => "Import local transcripts into the Fleetwright usage ledger?".into(),
        Action::Index => {
            "Build the local search index using Fleetwright's configured sources?".into()
        }
        Action::RefreshBudget => "Check subscription usage and configured model endpoints?".into(),
        _ => return None,
    })
}

impl App {
    pub(super) fn detect_fleet(&self) -> Task<Message> {
        if cfg!(test) || !fw::SUPPORTED {
            return Task::none();
        }
        Task::perform(worker::run("detect Fleetwright", fw::detect), |found| {
            Message::Fleet(Event::Detected(found.ok().flatten()))
        })
    }

    pub(super) fn poll_fleet(&mut self) -> Task<Message> {
        if self.tab == ProjectTab::Agents && self.visible_card_project().is_some() {
            return self.refresh_fleet(true);
        }
        let Some(fleet) = self.fleet.runtime.clone() else {
            return Task::none();
        };
        if self.fleet.report.is_none()
            || self.fleet.checking_questions
            || self.fleet.loading.is_some()
        {
            return Task::none();
        }
        self.fleet.checking_questions = true;
        let revision = self.fleet.revision;
        Task::perform(
            worker::run("Fleetwright questions", move || {
                fleet.pending_questions().ok()
            }),
            move |result| Message::Fleet(Event::Questions(revision, result.ok().flatten())),
        )
    }

    pub(super) fn refresh_fleet(&mut self, force: bool) -> Task<Message> {
        let Some(fleet) = self.fleet.runtime.clone() else {
            return Task::none();
        };
        let Some(path) = self.visible_card_project().map(|p| p.path.clone()) else {
            return Task::none();
        };
        if self.fleet.loading.is_some() {
            self.fleet.queued |= force;
            return Task::none();
        }
        if self.tab != ProjectTab::Agents
            || (!force && self.fleet.report.as_ref().is_some_and(|(p, _)| *p == path))
        {
            return Task::none();
        }
        self.fleet.revision += 1;
        let revision = self.fleet.revision;
        self.fleet.loading = Some(path.clone());
        let target = path.clone();
        Task::perform(
            worker::run("Fleetwright status", move || {
                fleet.snapshot(&target).map(Arc::new)
            }),
            move |r| Message::Fleet(Event::Loaded(revision, path.clone(), r.and_then(|r| r))),
        )
    }

    fn fleet_ready(&self, path: &Path) -> bool {
        self.tab == ProjectTab::Agents
            && self.visible_card_project().is_some_and(|p| p.path == path)
            && !self.has_project_operations()
            && self.fleet.runtime.is_some()
    }

    pub(super) fn update_fleet(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Detected(fleet) => {
                self.fleet.checked = true;
                if self.fleet.runtime.is_none() {
                    self.fleet.runtime = fleet
                }
                return self.refresh_fleet(false);
            }
            Event::Install
                if fw::SUPPORTED
                    && self.fleet.checked
                    && self.fleet.runtime.is_none()
                    && !self.has_project_operations()
                    && (self.settings.as_ref().is_some_and(|s| s.discard.is_none())
                        || (self.visible_card_project().is_some()
                            && self.tab == ProjectTab::Agents)) =>
            {
                self.fleet.install_error = None;
                self.fleet.busy = Some("Installing Fleetwright");
                return Task::perform(worker::run("install Fleetwright", fw::install), |r| {
                    Message::Fleet(Event::Installed(r.and_then(|r| r)))
                });
            }
            Event::Installed(result) => {
                self.fleet.busy = None;
                match result {
                    Ok(fleet) => self.fleet.runtime = Some(fleet),
                    Err(error) => self.fleet.install_error = Some(display_error(error)),
                }
                return self.refresh_fleet(true);
            }
            Event::Questions(revision, count) => {
                self.fleet.checking_questions = false;
                if self.fleet.revision == revision {
                    self.fleet.questions = count;
                }
            }
            Event::Refresh => return self.refresh_fleet(true),
            Event::Loaded(rev, path, result) if rev == self.fleet.revision => {
                self.fleet.loading = None;
                if result.is_err() && self.fleet.pending.as_ref().is_some_and(|p| p.path == path) {
                    self.fleet.pending = None;
                }
                self.fleet.questions = result.as_ref().ok().map(|s| s.questions);
                if let Ok(snapshot) = &result {
                    let form = self.fleet.forms.entry(path.clone()).or_default();
                    if snapshot.lead != "opencode" {
                        form.worker = snapshot.lead.clone()
                    }
                    if form.author.is_empty() && snapshot.lead != "opencode" {
                        form.author = snapshot.lead.clone()
                    }
                    if form.reviewer.is_empty() {
                        form.reviewer = snapshot.reviewers.first().cloned().unwrap_or_default()
                    }
                }
                self.fleet.report = Some((path, result));
                let force = std::mem::take(&mut self.fleet.queued);
                return self.refresh_fleet(force);
            }
            Event::Choose(..) | Event::Section(..) => {
                if let Some(project) = self.visible_card_project() {
                    let path = project.path.clone();
                    self.fleet.pending = None;
                    let form = self.fleet.forms.entry(path).or_default();
                    match event {
                        Event::Choose(field, value) => {
                            *match field {
                                Field::Worker => &mut form.worker,
                                Field::Author => &mut form.author,
                                Field::Reviewer => &mut form.reviewer,
                                Field::Title => &mut form.title,
                                Field::Brief => &mut form.brief,
                                Field::Query => &mut form.query,
                                Field::Context => &mut form.context,
                            } = value
                        }
                        Event::Section(section) => form.section = section,
                        _ => unreachable!(),
                    }
                }
            }
            Event::Run(path, action) if self.fleet.pending.is_none() && self.fleet_ready(&path) => {
                if confirmation(&action).is_some() {
                    self.fleet.pending = Some(PendingAction {
                        id: self.confirmation_id(),
                        action,
                        path,
                        shown: Instant::now(),
                    });
                } else {
                    return self.run_fleet(path, action);
                }
            }
            Event::Confirm(id) => {
                if self.fleet.pending.as_ref().is_some_and(|p| {
                    p.id == id
                        && self.fleet_ready(&p.path)
                        && project_actions::prompt_ready(p.shown, Instant::now())
                }) && let Some(p) = self.fleet.pending.take()
                {
                    return self.run_fleet(p.path, p.action);
                }
            }
            Event::Cancel => self.fleet.pending = None,
            Event::Finished(path, result) => {
                self.fleet.busy = None;
                self.fleet.output = Some((
                    (!std::mem::take(&mut self.fleet.global_action)).then_some(path),
                    result
                        .map(|s| display_error(s).chars().take(40000).collect())
                        .map_err(display_error),
                ));
                return Task::batch([self.refresh_fleet(true), self.refresh_summaries()]);
            }
            Event::Dismiss => self.fleet.output = None,
            _ => {}
        }
        Task::none()
    }
    fn run_fleet(&mut self, path: PathBuf, action: Action) -> Task<Message> {
        let Some(fleet) = self.fleet.runtime.clone() else {
            return Task::none();
        };
        let terminal = self
            .snapshot
            .as_ref()
            .and_then(|s| s.config.terminal.clone());
        self.fleet.pending = None;
        self.fleet.output = None;
        self.fleet.global_action = machine_wide(&action);
        self.fleet.busy = Some(match action {
            Action::Delegate { .. } => "Running delegated task",
            Action::Review { .. } => "Reviewing worktree",
            _ => "Running Fleetwright",
        });
        let target = path.clone();
        Task::perform(
            worker::run("Fleetwright", move || {
                if matches!(action, Action::Launch { .. } | Action::Console) {
                    if matches!(action, Action::Launch { .. }) && !fw::has_tmux() {
                        return Err(fw::TMUX_REQUIRED.to_owned());
                    }
                    fleet.check_launch_root(&target)?;
                    let argv = fleet.terminal(&action)?;
                    launch::open_terminal(&target, terminal.as_deref(), "Fleetwright", argv)
                        .map_err(display_error)?;
                    Ok("Opened Fleetwright in the terminal.".into())
                } else {
                    fleet.run(&target, &action)
                }
            }),
            move |r| Message::Fleet(Event::Finished(path.clone(), r.and_then(|r| r))),
        )
    }
}
