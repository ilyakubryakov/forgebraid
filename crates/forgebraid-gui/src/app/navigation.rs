use std::path::{Path, PathBuf};

use forgebraid_core::agents::Agent;
use forgebraid_core::hub::Session;
use iced::event::Status;
use iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use iced::widget::{operation, scrollable::RelativeOffset};
use iced::{Task, window};

use super::{
    App, Message as Event, Node, NodeKind, OpenAction, ProjectMessage, ProjectTab, TagMessage, tree,
};
use crate::catalogue::{self, Collection};

pub const INPUT: &str = "command-search";
pub const RESULTS: &str = "command-results";

#[derive(Debug, Clone)]
pub enum Message {
    Collection(Collection),
    Favorite(PathBuf),
    Open,
    Query(String),
    Step(i32),
    Choose(usize),
    Accept,
    Dismiss,
}

pub fn open() -> Event {
    Event::Navigation(Message::Open)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Open,
    Resume,
    Editor,
    Terminal,
    Git,
    Agents,
    Tags,
    Favorite,
}

impl Action {
    fn label(self, favorite: bool) -> &'static str {
        match self {
            Self::Open => "Open project",
            Self::Resume => "Resume last session",
            Self::Editor => "Open in editor",
            Self::Terminal => "Open terminal",
            Self::Git => "View Git changes",
            Self::Agents => "Agent sessions",
            Self::Tags => "Edit tags",
            Self::Favorite if favorite => "Remove from favorites",
            Self::Favorite => "Add to favorites",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTarget {
    agent: Agent,
    id: String,
    cwd: Option<PathBuf>,
    process: Option<(u32, Option<u64>)>,
}

impl From<&Session> for SessionTarget {
    fn from(session: &Session) -> Self {
        Self {
            agent: session.agent,
            id: session.id.clone(),
            cwd: session.cwd.clone(),
            process: session
                .live
                .as_ref()
                .map(|live| (live.pid, live.start_time)),
        }
    }
}

pub struct Choice {
    pub title: String,
    pub detail: String,
    pub action: Action,
    path: PathBuf,
    session: Option<SessionTarget>,
}

pub struct Palette {
    pub query: String,
    pub choices: Vec<Choice>,
    pub selected: usize,
}

fn score(text: &str, term: &str) -> Option<usize> {
    if text == term {
        return Some(0);
    }
    if let Some(position) = text.find(term) {
        return Some(1 + position.min(30));
    }
    let mut chars = text.chars();
    let mut gaps = 0;
    for target in term.chars() {
        gaps += chars.position(|character| character == target)?;
    }
    Some(32 + gaps)
}

impl Palette {
    fn search(app: &App, query: String) -> Self {
        let lower = query.to_lowercase();
        let terms: Vec<_> = lower.split_whitespace().collect();
        let mut matches = Vec::new();
        let recents = &app.layout.preferences.recent;
        for project in app.projects() {
            let path = &project.path;
            let name = project.relative.to_string_lossy();
            let lower = name.to_lowercase();
            let recent = recents
                .iter()
                .position(|p| p == path)
                .map_or(usize::MAX, |i| i + 1);
            let priority = if app
                .selected()
                .is_some_and(|selected| selected.path == *path)
            {
                0
            } else {
                recent
            };
            let last = app
                .summary(path)
                .filter(|s| !super::workspace::needs_session_picker(s))
                .and_then(|summary| summary.last.as_ref());
            let favorite = app.favorite(path);
            for (index, action) in [
                Action::Open,
                Action::Resume,
                Action::Editor,
                Action::Terminal,
                Action::Git,
                Action::Agents,
                Action::Tags,
                Action::Favorite,
            ]
            .into_iter()
            .enumerate()
            {
                if action == Action::Git && project.git.is_none()
                    || action == Action::Resume && last.is_none()
                    || action == Action::Favorite && path.to_str().is_none()
                {
                    continue;
                }
                let session = last.filter(|_| action == Action::Resume);
                let title = if session.is_some_and(|session| {
                    session
                        .live
                        .as_ref()
                        .is_some_and(|live| live.attached.is_some())
                        && !cfg!(windows)
                }) {
                    "Reattach to session"
                } else {
                    action.label(favorite)
                };
                let action_text = if let Some(session) = session {
                    format!(
                        "{title} {} {}",
                        session.agent.name(),
                        session.title.as_deref().unwrap_or_default()
                    )
                    .to_lowercase()
                } else {
                    title.to_lowercase()
                };
                let rank: Option<usize> = terms
                    .iter()
                    .map(|term| {
                        [score(&lower, term), score(&action_text, term)]
                            .into_iter()
                            .flatten()
                            .min()
                    })
                    .sum();
                if let Some(rank) = rank {
                    matches.push((
                        (rank, priority, &project.relative, index),
                        action,
                        title,
                        path,
                        session,
                    ));
                }
            }
        }
        matches.sort_unstable_by_key(|entry| entry.0);
        let choices = matches
            .into_iter()
            .take(80)
            .map(|((_, _, name, _), action, title, path, session)| {
                let mut detail = name.display().to_string();
                if let Some(session) = session {
                    detail.push_str(" · ");
                    detail.push_str(session.agent.name());
                    if let Some(title) = session
                        .title
                        .as_deref()
                        .and_then(|title| title.lines().next())
                    {
                        detail.push_str(" · ");
                        detail.push_str(&super::display_error(title));
                    }
                }
                Choice {
                    title: title.into(),
                    detail,
                    action,
                    path: path.clone(),
                    session: session.map(SessionTarget::from),
                }
            })
            .collect();
        Self {
            query,
            choices,
            selected: 0,
        }
    }
}

impl App {
    pub fn favorite(&self, path: &Path) -> bool {
        self.layout.preferences.favorites.contains(path)
    }

    pub(super) fn record_recent(&mut self, path: &Path) -> bool {
        let changed = self.layout.preferences.remember(path);
        if changed && self.filters.collection == Collection::Recent {
            self.show_recent();
        }
        changed
    }

    pub(super) fn show_recent(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            self.tree.clear();
            return;
        };
        let projects = &snapshot.catalogue.projects;
        let recents = &self.layout.preferences.recent;
        self.visible
            .sort_by_key(|&index| recents.iter().position(|p| *p == projects[index].path));
        self.tree = self
            .visible
            .iter()
            .map(|&index| {
                let project = &projects[index];
                Node {
                    kind: NodeKind::Project(index),
                    relative: project.relative.clone(),
                    name: project.relative.display().to_string(),
                    children: Vec::new(),
                    projects: 1,
                }
            })
            .collect();
    }

    pub fn in_collection(
        &self,
        project: &forgebraid_core::Project,
        collection: Collection,
    ) -> bool {
        match collection {
            Collection::All => true,
            Collection::Favorites => self.favorite(&project.path),
            Collection::Recent => self.layout.preferences.recent.contains(&project.path),
            Collection::Attention => {
                catalogue::git_signals(project).next().is_some()
                    || self
                        .summary(&project.path)
                        .and_then(|summary| summary.last.as_ref())
                        .is_some_and(|session| session.live_unverified)
            }
            Collection::Active => self
                .summary(&project.path)
                .is_some_and(|summary| summary.live > 0),
        }
    }

    pub(super) fn filter_collection(&mut self) {
        if self.filters.collection != Collection::All {
            let mut visible = std::mem::take(&mut self.visible);
            visible.retain(|&index| {
                self.in_collection(&self.projects()[index], self.filters.collection)
            });
            self.visible = visible;
        }
    }

    pub(super) fn refresh_activity_filter(&mut self) -> Task<Event> {
        if matches!(
            self.filters.collection,
            Collection::Attention | Collection::Active
        ) {
            self.refresh_selection()
        } else {
            Task::none()
        }
    }

    pub(super) fn relocate_shortcuts(&mut self, from: &Path, to: Option<&Path>) -> Task<Event> {
        if self.layout.preferences.relocate(from, to) {
            self.save_layout()
        } else {
            Task::none()
        }
    }

    pub(super) fn navigate(&mut self, action: Message) -> Task<Event> {
        if let Message::Collection(collection) = action {
            self.filters.collection = collection;
            return self.filters_changed();
        }
        if !self.can_use_project_menu() || self.context_menu.is_some() || self.workspace.switching {
            self.palette = None;
            return Task::none();
        }
        match action {
            Message::Open => {
                self.palette = Some(Palette::search(self, String::new()));
                return operation::focus(INPUT);
            }
            Message::Favorite(path)
                if path.to_str().is_some() && self.projects().iter().any(|p| p.path == path) =>
            {
                let set = &mut self.layout.preferences.favorites;
                if !set.remove(&path) {
                    set.insert(path);
                }
                let save = self.save_layout();
                if self.filters.collection == Collection::Favorites {
                    return Task::batch([save, self.filters_changed()]);
                }
                return save;
            }
            Message::Dismiss => self.palette = None,
            Message::Query(query) if self.palette.is_some() => {
                self.palette = Some(Palette::search(self, query));
                return operation::snap_to(RESULTS, RelativeOffset::START);
            }
            Message::Step(step) => {
                if let Some(palette) = &mut self.palette {
                    let end = palette.choices.len().saturating_sub(1);
                    palette.selected = palette
                        .selected
                        .saturating_add_signed(step as isize)
                        .min(end);
                    let y = palette.selected as f32 / end.max(1) as f32;
                    return operation::snap_to(RESULTS, RelativeOffset { x: 0.0, y });
                }
            }
            Message::Accept | Message::Choose(_) => {
                let Some(palette) = &self.palette else {
                    return Task::none();
                };
                let index = if let Message::Choose(index) = action {
                    index
                } else {
                    palette.selected
                };
                let Some(choice) = palette.choices.get(index) else {
                    return Task::none();
                };
                let path = choice.path.clone();
                let mut action = choice.action;
                if action == Action::Resume
                    && choice.session
                        != self
                            .summary(&path)
                            .and_then(|summary| summary.last.as_ref())
                            .map(SessionTarget::from)
                {
                    action = Action::Agents;
                }
                self.palette = None;
                return self.execute_choice(path, action);
            }
            _ => {}
        }
        Task::none()
    }

    fn execute_choice(&mut self, path: PathBuf, action: Action) -> Task<Event> {
        if self.tag_state.saving() {
            return Task::none();
        }
        let select = self.open_recent(path.clone());
        if self
            .visible_card_project()
            .is_none_or(|current| current.path != path)
        {
            return select;
        }
        let task = match action {
            Action::Open => self.update(Event::Tab(ProjectTab::Overview)),
            Action::Git => self.update(Event::Tab(ProjectTab::Git)),
            Action::Agents => self.update(Event::Tab(ProjectTab::Agents)),
            Action::Editor => self.update(Event::Project(
                path,
                ProjectMessage::Open(OpenAction::Editor),
            )),
            Action::Terminal => self.update(Event::Project(
                path,
                ProjectMessage::Open(OpenAction::Terminal),
            )),
            Action::Resume => self.resume_recent(path),
            Action::Tags => self.update(Event::Tags(TagMessage::EditProject(path))),
            Action::Favorite => self.navigate(Message::Favorite(path)),
        };
        Task::batch([select, task])
    }
}

pub(super) fn shortcut(event: iced::Event, status: Status, id: window::Id) -> Option<Event> {
    if let iced::Event::Keyboard(KeyEvent::KeyPressed {
        key,
        physical_key,
        modifiers,
        ..
    }) = &event
        && *modifiers == Modifiers::COMMAND
        && key.to_latin(*physical_key) == Some('k')
    {
        return Some(open());
    }
    tree::keyboard_message(event, status, id)
}

pub(super) fn palette_key(event: iced::Event, _: Status, _: window::Id) -> Option<Event> {
    let iced::Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    if !modifiers.is_empty() {
        return None;
    }
    Some(Event::Navigation(match key {
        Key::Named(Named::Escape) => Message::Dismiss,
        Key::Named(Named::ArrowDown) => Message::Step(1),
        Key::Named(Named::ArrowUp) => Message::Step(-1),
        Key::Named(Named::Enter) => Message::Accept,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SettingsMessage;
    use crate::app::tests::{marked_project, test_args, test_scan};
    use iced::keyboard::{
        Location,
        key::{Code, Physical},
    };

    fn event(key: Key, physical: Code, modifiers: Modifiers) -> iced::Event {
        iced::Event::Keyboard(KeyEvent::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(physical),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    #[test]
    fn shortcut_works_in_a_focused_search_and_arrows_do_not_move_the_tree() {
        let id = window::Id::unique();
        assert!(matches!(
            shortcut(
                event(Key::Character("k".into()), Code::KeyK, Modifiers::COMMAND),
                Status::Captured,
                id
            ),
            Some(Event::Navigation(Message::Open))
        ));
        assert!(matches!(
            palette_key(
                event(
                    Key::Named(Named::ArrowDown),
                    Code::ArrowDown,
                    Modifiers::empty()
                ),
                Status::Captured,
                id
            ),
            Some(Event::Navigation(Message::Step(1)))
        ));
        assert!(matches!(
            palette_key(
                event(Key::Named(Named::Escape), Code::Escape, Modifiers::empty()),
                Status::Ignored,
                id
            ),
            Some(Event::Navigation(Message::Dismiss))
        ));
    }

    #[test]
    fn fuzzy_actions_switch_projects_across_filters_and_preserve_settings() {
        let dir = tempfile::tempdir().unwrap();
        let other = marked_project(dir.path(), "other");
        let project = marked_project(dir.path(), "group/renderer");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(Event::Search("other".into()));
        assert_eq!(app.selected().unwrap().path, other);
        let _ = app.update(open());
        let _ = app.navigate(Message::Query("rndrr agnt".into()));
        let palette = app.palette.as_ref().unwrap();
        assert_eq!(palette.choices[0].action, Action::Agents);
        let _ = app.navigate(Message::Accept);
        assert!(app.palette.is_none());
        assert_eq!(app.selected().unwrap().path, project);
        assert_eq!(app.tab, ProjectTab::Agents);
        assert!(!app.filters.is_active());
        let _ = app.update(Event::Settings(SettingsMessage::Open));
        let _ = app.update(open());
        assert!(app.palette.is_none());
        assert!(app.settings.is_some());
    }

    #[test]
    fn palette_never_retargets_a_disappearing_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "alpha");
        let other = marked_project(dir.path(), "beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(open());
        let _ = app.navigate(Message::Query("alpha favorite".into()));
        assert_eq!(app.palette.as_ref().unwrap().choices[0].path, project);
        std::fs::remove_file(project.join(".project.toml")).unwrap();
        test_scan(&mut app);
        let _ = app.navigate(Message::Accept);
        assert!(!app.favorite(&other));
        assert!(!app.favorite(&project));
    }

    #[test]
    fn recent_uses_explicit_selection_order_across_groups_and_combines_with_search() {
        let dir = tempfile::tempdir().unwrap();
        let first = marked_project(dir.path(), "a/tool");
        let second = marked_project(dir.path(), "z/tool");
        marked_project(dir.path(), "middle");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        assert!(app.layout.preferences.recent.is_empty());
        for project in [&second, &first, &second] {
            let _ = app.update(Event::Select(project.clone()));
        }
        let _ = app.navigate(Message::Collection(Collection::Recent));
        assert_eq!(app.visible_count(), 2);
        assert_eq!(app.tree[0].relative, Path::new("z/tool"));
        let _ = app.update(Event::Search("middle".into()));
        assert_eq!(app.visible_count(), 0);
        let _ = app.update(Event::ClearFilters);
        let _ = app.navigate(Message::Favorite(first.clone()));
        let _ = app.navigate(Message::Collection(Collection::Favorites));
        assert_eq!(app.visible_count(), 1);
        assert_eq!(app.selected().unwrap().path, first);
        let _ = app.navigate(Message::Favorite(first));
        assert_eq!(app.visible_count(), 0);
    }
}
