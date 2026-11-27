use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use forgebraid_core::agents::Agent;
use forgebraid_core::{Catalogue, Config, Project, ScanOptions, scan};
use iced::widget::operation::snap_to;
use iced::widget::scrollable::RelativeOffset;
use iced::{Subscription, Task, Theme};

use crate::Args;
use crate::catalogue::{self, Filters, GitFilter, ProjectKind, Sort};
use crate::theme::{self, ThemeChoice};

pub const LIST_SCROLL: &str = "project-list";
pub const DETAILS_SCROLL: &str = "project-details";

#[derive(Debug, Clone)]
pub enum Message {
    Refresh,
    Scanned(Result<Arc<Snapshot>, String>),
    Search(String),
    Kind(ProjectKind),
    GitFilter(GitFilter, bool),
    Agent(Agent, bool),
    Sort(Sort),
    ClearFilters,
    Select(PathBuf),
    Theme(ThemeChoice),
    ThemeLoaded(Result<Theme, String>),
}

#[derive(Debug)]
pub struct Snapshot {
    pub catalogue: Catalogue,
    pub config: Config,
}

pub struct App {
    args: Args,
    pub snapshot: Option<Arc<Snapshot>>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub filters: Filters,
    pub sort: Sort,
    visible: Vec<usize>,
    selected: Option<usize>,
    pub theme_choice: ThemeChoice,
    pub theme_file: Option<PathBuf>,
    file_theme: Option<Theme>,
    pub theme_error: Option<String>,
}

impl App {
    pub fn new(args: Args, theme_file: Option<PathBuf>) -> (Self, Task<Message>) {
        let (theme_file, theme_error) = match theme_file.map(std::path::absolute).transpose() {
            Ok(path) => (path, None),
            Err(error) => (
                None,
                Some(format!("Cannot resolve theme file path: {error}")),
            ),
        };
        let mut app = Self {
            args,
            snapshot: None,
            scanning: false,
            scan_error: None,
            filters: Filters::default(),
            sort: Sort::default(),
            visible: Vec::new(),
            selected: None,
            theme_choice: if theme_file.is_some() {
                ThemeChoice::File
            } else {
                ThemeChoice::System
            },
            theme_file,
            file_theme: None,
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
                        self.rebuild_visible(previous.as_deref());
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
                if next.is_some() && next != self.selected {
                    self.selected = next;
                    return reset_details_scroll();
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
        }

        let previous = self.selected().map(|project| project.path.clone());
        self.rebuild_visible(previous.as_deref());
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
            .map_or(&[], |snapshot| &snapshot.catalogue.projects)
    }

    pub fn visible(&self) -> impl ExactSizeIterator<Item = &Project> {
        self.visible.iter().map(|&i| &self.projects()[i])
    }

    pub fn selected(&self) -> Option<&Project> {
        self.selected.map(|i| &self.projects()[i])
    }

    fn rebuild_visible(&mut self, previous: Option<&Path>) {
        self.visible = catalogue::matching_indices(self.projects(), &self.filters, self.sort);
        self.selected = previous
            .and_then(|path| {
                self.visible
                    .iter()
                    .copied()
                    .find(|&i| self.projects()[i].path == path)
            })
            .or_else(|| self.visible.first().copied());
    }

    fn refresh(&mut self) -> Task<Message> {
        if self.scanning {
            return Task::none();
        }
        self.scanning = true;
        self.scan_error = None;
        let args = self.args.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || load_catalogue(args))
                    .await
                    .map_err(|error| format!("Could not run scan: {error}"))?
                    .map(Arc::new)
                    .map_err(|error| format!("{error:#}"))
            },
            Message::Scanned,
        )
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
    snap_to(DETAILS_SCROLL, RelativeOffset::START)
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
    Ok(Snapshot { catalogue, config })
}

#[cfg(test)]
mod tests {
    use std::fs;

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
        };
        assert_eq!(
            load_catalogue(args.clone()).unwrap().catalogue.root,
            configured.canonicalize().unwrap()
        );
        args.root = Some(override_root.clone());
        assert_eq!(
            load_catalogue(args).unwrap().catalogue.root,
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
        };
        let (mut app, _task) = App::new(args.clone(), None);
        let _ = app.update(Message::Scanned(Ok(Arc::new(
            load_catalogue(args.clone()).unwrap(),
        ))));
        let _ = app.update(Message::Select(gamma.clone()));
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
}
