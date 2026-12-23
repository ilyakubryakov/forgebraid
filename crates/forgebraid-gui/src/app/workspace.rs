use super::*;
use forgebraid_core::hub::{
    Attribution,
    activity::{self, Cache, Summary},
};
use std::sync::Mutex;

type Reports = HashMap<PathBuf, Summary>;

#[derive(Debug, Clone)]
pub enum Event {
    Tick,
    Summaries(u64, Result<Arc<Reports>, String>),
    Resume(PathBuf, navigation::SessionTarget),
    Root(PathBuf),
    RootSaved(Result<Config, String>),
    Visit(String),
}

#[derive(Default)]
pub struct Workspace {
    cache: Arc<Mutex<Cache>>,
    pub reports: Arc<Reports>,
    loading: bool,
    pub switching: bool,
    pub error: Option<String>,
    pub refreshed: Option<Instant>,
}

pub fn needs_session_picker(summary: &Summary) -> bool {
    summary.live > 1
        || summary.last.as_ref().map_or(summary.live > 0, |session| {
            session.live_unverified
                || matches!(
                    session.attribution,
                    Attribution::Shared | Attribution::SlugOnly
                )
                || session.live.as_ref().map_or(summary.live > 0, |live| {
                    cfg!(windows) || live.attached.is_none() || live.start_time.is_none()
                })
        })
}

impl App {
    pub fn summary(&self, path: &Path) -> Option<&Summary> {
        self.workspace.reports.get(path)
    }

    pub fn resume_recent(&mut self, path: PathBuf) -> Task<Message> {
        if self.visible_card_project().is_none_or(|p| p.path != path) {
            return Task::none();
        }
        let Some(summary) = self.summary(&path) else {
            return self.update(Message::Tab(ProjectTab::Agents));
        };
        let Some(session) = summary.last.as_ref() else {
            return self.update(Message::Tab(ProjectTab::Agents));
        };
        if needs_session_picker(summary) {
            return self.update(Message::Tab(ProjectTab::Agents));
        }
        let request = if let Some(live) = session.live.as_ref() {
            let Some(started) = live
                .start_time
                .filter(|_| !cfg!(windows) && live.attached.is_some())
            else {
                return self.update(Message::Tab(ProjectTab::Agents));
            };
            OpenRequest::Attach {
                agent: session.agent,
                pid: live.pid,
                started,
            }
        } else if summary.live > 0 {
            return self.update(Message::Tab(ProjectTab::Agents));
        } else {
            OpenRequest::Recent {
                agent: session.agent,
                id: session.id.clone(),
                cwd: session.cwd.clone(),
                uncertain: summary.uncertain,
            }
        };
        self.update_project(path, ProjectMessage::HubOpen(request))
    }

    pub(super) fn refresh_summaries(&mut self) -> Task<Message> {
        self.workspace.refreshed = Some(Instant::now());
        let Some(homes) = self.agent_homes.clone() else {
            return Task::none();
        };
        if self.workspace.loading || self.snapshot.is_none() {
            return Task::none();
        }
        let revision = self.config_revision;
        let paths = self
            .projects()
            .iter()
            .map(|p| p.path.clone())
            .collect::<Vec<_>>();
        let socket = self
            .snapshot
            .as_ref()
            .and_then(|s| s.config.tmux_socket.clone());
        let cache = self.workspace.cache.clone();
        self.workspace.loading = true;
        Task::perform(
            worker::run("project activity", move || {
                let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                let mut summaries = activity::summaries(&mut cache, &homes, &paths);
                if !cfg!(windows) && summaries.values().any(|s| s.live > 0) {
                    let procs = forgebraid_core::hub::live::ProcTable::read(&homes.proc_root);
                    let panes = agent_hub::panes(socket.as_deref());
                    for summary in summaries.values_mut() {
                        if let Some(live) = summary.last.as_mut().and_then(|s| s.live.as_mut()) {
                            live.attached = procs.agents.get(&live.pid).and_then(|proc| {
                                panes
                                    .iter()
                                    .find(|p| p.pid == live.pid || p.pid == proc.ppid)
                                    .map(|p| p.attached)
                            });
                        }
                    }
                }
                Arc::new(summaries)
            }),
            move |result| Message::Workspace(Event::Summaries(revision, result)),
        )
    }

    pub(super) fn update_workspace(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Summaries(revision, result) => {
                self.workspace.loading = false;
                if revision != self.config_revision {
                    return self.refresh_summaries();
                }
                match result {
                    Ok(reports) => {
                        self.workspace.reports = reports;
                        return self.refresh_activity_filter();
                    }
                    Err(err) => self.workspace.error = Some(err),
                }
            }
            Event::Tick => {
                let fleet = self.poll_fleet();
                if self.snapshot.is_some()
                    && self.settings.is_none()
                    && self.file_editor.is_none()
                    && self.management.is_none()
                    && self.init_dialog.is_none()
                    && !self.tag_state.managing
                    && self.close_warning.is_none()
                    && self.palette.is_none()
                    && self.fleet.pending.is_none()
                    && self.can_refresh()
                    && !self.has_project_operations()
                    && self.context_menu.is_none()
                    && self.scan_error.is_none()
                    && self.activity.values().all(|a| {
                        a.confirmation.is_none() && a.pending_open.is_none() && a.diff.is_none()
                    })
                    && self.tab != ProjectTab::Git
                {
                    return Task::batch([fleet, self.refresh()]);
                }
                return Task::batch([fleet, self.refresh_summaries()]);
            }
            Event::Resume(path, target) => {
                if self
                    .summary(&path)
                    .and_then(|s| s.last.as_ref())
                    .map(navigation::SessionTarget::from)
                    == Some(target)
                {
                    return self.resume_recent(path);
                }
                return Task::none();
            }
            Event::Root(next) => {
                let Some(snapshot) = &self.snapshot else {
                    return Task::none();
                };
                let Some(config_path) = self
                    .args
                    .config
                    .clone()
                    .or_else(|| self.args.default_config.clone())
                else {
                    return Task::none();
                };
                let original = snapshot.config.clone();
                if self.scanning
                    || self.has_project_operations()
                    || self.args.root.is_some()
                    || self.settings.is_some()
                    || self.file_editor.is_some()
                    || self.management.is_some()
                    || self.init_dialog.is_some()
                    || self.tag_state.managing
                    || self.close_warning.is_some()
                    || original.is_active_root(&next)
                    || (!original.saved_roots().contains(&next)
                        && Config::default_projects_root().as_ref() != Some(&next))
                {
                    return Task::none();
                }
                self.workspace.switching = true;
                self.workspace.error = None;
                self.selection_changed();
                return Task::perform(
                    worker::run("switch catalogue", move || {
                        let mut config = original.clone();
                        config.switch_projects_root(
                            (Config::default_projects_root().as_ref() != Some(&next))
                                .then_some(next),
                        );
                        if !config.resolved_projects_root().is_some_and(|p| p.is_dir()) {
                            return Err("The selected root is unavailable.".to_string());
                        }
                        config
                            .save_over(&config_path, &original)
                            .map_err(display_error)?;
                        Ok(config)
                    }),
                    |result| Message::Workspace(Event::RootSaved(result.and_then(|r| r))),
                );
            }
            Event::RootSaved(result) => {
                if !std::mem::take(&mut self.workspace.switching) {
                    return Task::none();
                }
                match result {
                    Ok(config) => {
                        self.filters = Filters::default();
                        return self.apply_config(config);
                    }
                    Err(err) => self.workspace.error = Some(err),
                }
            }
            Event::Visit(url) => {
                if self
                    .visible_card_project()
                    .and_then(|p| p.git.as_ref())
                    .is_some_and(|git| {
                        git.remotes.iter().any(|remote| {
                            remote
                                .location
                                .web_urls(&remote.url)
                                .iter()
                                .any(|(_, link)| link == &url)
                        })
                    })
                {
                    let mut command = forgebraid_core::command(if cfg!(target_os = "macos") {
                        "open"
                    } else if cfg!(windows) {
                        "explorer.exe"
                    } else {
                        "xdg-open"
                    });
                    command.arg(url);
                    self.workspace.error = project_actions::spawn_detached(command).err();
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests;
