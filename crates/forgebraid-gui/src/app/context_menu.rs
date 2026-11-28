use super::*;

use iced::Point;
use iced::keyboard::{Event, Key, Modifiers, key::Named};
use iced::widget::{operation, scrollable};

pub const MENU_SCROLL: &str = "project-context-menu";
pub const MENU_ROW_HEIGHT: f32 = 24.0;
pub const MENU_MAX_HEIGHT: f32 = 484.0;

#[derive(Debug, Clone)]
pub enum MenuMessage {
    Open(PathBuf, Point),
    Dismiss,
    Activate(MenuAction),
    Step(i32),
    Enter,
    Parent,
    Child,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submenu {
    Agents,
    AddTag,
    RemoveTag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    Submenu(Submenu),
    Back,
    Editor,
    Folder,
    Terminal,
    Start(Agent),
    AddTag(String),
    NewTag,
    RemoveTag(String),
    Initialize,
    Fetch,
    Pull,
    GitTab,
    Rename,
    Move,
    References,
    CopyPath,
    Remove,
}

pub struct Menu {
    pub path: PathBuf,
    pub anchor: Point,
    pub submenu: Option<Submenu>,
    pub highlighted: Option<usize>,
}

pub enum MenuRow {
    Heading(&'static str),
    Item {
        label: String,
        action: MenuAction,
        disabled: Option<&'static str>,
    },
}

impl MenuRow {
    fn item(label: impl Into<String>, action: MenuAction, disabled: Option<&'static str>) -> Self {
        Self::Item {
            label: label.into(),
            action,
            disabled,
        }
    }

    fn action(&self) -> Option<&MenuAction> {
        match self {
            Self::Item {
                action,
                disabled: None,
                ..
            } => Some(action),
            _ => None,
        }
    }
}

pub fn is_menu_key(event: &iced::Event) -> bool {
    matches!(event, iced::Event::Keyboard(Event::KeyPressed { key, modifiers, repeat: false, .. })
        if (*key == Key::Named(Named::ContextMenu) && modifiers.is_empty())
            || (*key == Key::Named(Named::F10) && *modifiers == Modifiers::SHIFT))
}

impl App {
    pub fn can_use_project_menu(&self) -> bool {
        self.settings.is_none()
            && self.file_editor.is_none()
            && self.management.is_none()
            && self.close_warning.is_none()
            && self.init_dialog.is_none()
            && !self.tag_state.managing
    }

    pub fn menu_rows(&self, menu: &Menu) -> Vec<MenuRow> {
        use MenuAction as Action;
        use MenuRow::Heading;

        let Some(project) = self
            .projects()
            .iter()
            .find(|project| project.path == menu.path)
        else {
            return Vec::new();
        };
        let activity = self.activity(&menu.path);
        let tags = &self.tag_state.data.tags;
        let assigned = tags.of(&menu.path);
        let addable = tags
            .tags
            .keys()
            .filter(|tag| !assigned.contains(&tag.as_str()));
        let tags_disabled = if self.tag_state.loading() {
            Some("The tag list is loading.")
        } else if self.tag_state.saving() {
            Some("A tag change is being saved.")
        } else if !self.tag_state.can_edit() {
            Some("The tag list is unavailable.")
        } else {
            None
        };
        let open_disabled =
            (!activity.can_open()).then_some("Finish the pending open action first.");
        if let Some(submenu) = menu.submenu {
            let mut rows = vec![MenuRow::item("‹ Back", Action::Back, None)];
            match submenu {
                Submenu::Agents => {
                    rows.push(Heading("Start agent"));
                    let launch_plans = activity
                        .hub
                        .report
                        .as_ref()
                        .and_then(|report| report.as_ref().ok())
                        .map(|report| &report.new_sessions);
                    rows.extend(Agent::ALL.into_iter().map(|agent| {
                        let unavailable = launch_plans
                            .and_then(|plans| plans.get(&agent))
                            .is_some_and(Result::is_err);
                        MenuRow::item(
                            agent.name(),
                            Action::Start(agent),
                            open_disabled.or(unavailable.then_some(
                                "This agent could not be prepared. See the Agents tab for details.",
                            )),
                        )
                    }));
                }
                Submenu::AddTag => {
                    rows.push(Heading("Add tag"));
                    rows.extend(addable.map(|tag| {
                        MenuRow::item(tag.clone(), Action::AddTag(tag.clone()), tags_disabled)
                    }));
                    rows.push(MenuRow::item("New tag…", Action::NewTag, tags_disabled));
                }
                Submenu::RemoveTag => {
                    rows.push(Heading("Remove tag"));
                    rows.extend(assigned.into_iter().map(|tag| {
                        MenuRow::item(tag, Action::RemoveTag(tag.into()), tags_disabled)
                    }));
                }
            }
            return rows;
        }
        let git = project.git.as_ref();
        let git_disabled = if git.is_none() {
            Some("This project is not a Git checkout.")
        } else if activity.git_busy.is_some() || activity.confirmation.is_some() {
            Some("Finish the pending Git action first.")
        } else {
            None
        };
        let fetch_disabled = git_disabled.or(git
            .is_some_and(|git| git.remotes_known && git.remotes.is_empty())
            .then_some("No Git remotes are configured."));
        let pull_disabled = git_disabled.or(git
            .and_then(|git| git.status.as_ref())
            .is_some_and(|status| status.upstream.is_none())
            .then_some("The current branch has no upstream."));
        let init_disabled = if !self.without_agents(&menu.path) {
            Some("This project already has agent setup.")
        } else {
            (!self.can_initialize_agents(&menu.path))
                .then_some("Wait for the project to finish loading or running an operation.")
        };
        let move_disabled = self
            .tag_state
            .saving()
            .then_some("A tag change is being saved.");
        let remove_disabled = if self.scanning {
            Some("Wait for the project scan to finish.")
        } else {
            self.has_project_operations()
                .then_some("Wait for active project operations to finish.")
        };
        let editor_disabled = open_disabled.or((self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.config.editor.is_none())
            && ["VISUAL", "EDITOR"]
                .into_iter()
                .all(|name| std::env::var(name).map_or(true, |line| line.trim().is_empty())))
        .then_some("Choose an external editor in Settings or set VISUAL or EDITOR."));
        vec![
            Heading("Open"),
            MenuRow::item("Editor", Action::Editor, editor_disabled),
            MenuRow::item("Folder", Action::Folder, open_disabled),
            MenuRow::item("Terminal", Action::Terminal, open_disabled),
            MenuRow::item(
                "Start agent",
                Action::Submenu(Submenu::Agents),
                open_disabled,
            ),
            Heading("Organise"),
            MenuRow::item("Add tag", Action::Submenu(Submenu::AddTag), tags_disabled),
            MenuRow::item(
                "Remove tag",
                Action::Submenu(Submenu::RemoveTag),
                tags_disabled.or(assigned.is_empty().then_some("This project has no tags.")),
            ),
            MenuRow::item("Initialize AI agent…", Action::Initialize, init_disabled),
            Heading("Git"),
            MenuRow::item("Fetch", Action::Fetch, fetch_disabled),
            MenuRow::item("Pull (fast-forward only)", Action::Pull, pull_disabled),
            MenuRow::item("Open Git tab", Action::GitTab, None),
            Heading("Files"),
            MenuRow::item("Rename…", Action::Rename, move_disabled),
            MenuRow::item("Move…", Action::Move, move_disabled),
            MenuRow::item(
                "Find references",
                Action::References,
                activity
                    .finding_references
                    .then_some("A reference search is already running."),
            ),
            MenuRow::item("Copy path", Action::CopyPath, None),
            Heading("Danger zone"),
            MenuRow::item("Remove…", Action::Remove, remove_disabled),
        ]
    }

    pub(super) fn update_context_menu(&mut self, message: MenuMessage) -> Task<Message> {
        if matches!(message, MenuMessage::Dismiss) || !self.can_use_project_menu() {
            self.context_menu = None;
            return Task::none();
        }
        if let MenuMessage::Open(path, anchor) = message {
            if self
                .visible
                .iter()
                .any(|&index| self.projects()[index].path == path)
            {
                self.context_menu = Some(Menu {
                    path,
                    anchor,
                    submenu: None,
                    highlighted: None,
                });
            }
            return Task::none();
        }
        let Some(menu) = &self.context_menu else {
            return Task::none();
        };
        let rows = self.menu_rows(menu);
        let highlighted = menu
            .highlighted
            .and_then(|index| rows.get(index))
            .and_then(MenuRow::action);
        let action = match message {
            MenuMessage::Activate(action)
                if rows
                    .iter()
                    .filter_map(MenuRow::action)
                    .any(|item| item == &action) =>
            {
                action
            }
            MenuMessage::Enter => match highlighted {
                Some(action) => action.clone(),
                None => return Task::none(),
            },
            MenuMessage::Child => match highlighted {
                Some(MenuAction::Submenu(submenu)) => MenuAction::Submenu(*submenu),
                _ => return Task::none(),
            },
            MenuMessage::Parent if menu.submenu.is_some() => MenuAction::Back,
            MenuMessage::Step(delta) => {
                let indices: Vec<_> = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| row.action().map(|_| index))
                    .collect();
                if indices.is_empty() {
                    return Task::none();
                }
                let current = menu
                    .highlighted
                    .and_then(|index| indices.iter().position(|&item| item == index));
                let next = current.map_or_else(
                    || if delta < 0 { indices.len() - 1 } else { 0 },
                    |index| (index as i32 + delta).rem_euclid(indices.len() as i32) as usize,
                );
                let index = indices[next];
                if let Some(menu) = self.context_menu.as_mut() {
                    menu.highlighted = Some(index);
                }
                return operation::scroll_to(
                    MENU_SCROLL,
                    scrollable::AbsoluteOffset {
                        x: 0.0,
                        y: ((index as f32 + 1.0) * MENU_ROW_HEIGHT + 8.0 - MENU_MAX_HEIGHT)
                            .max(0.0),
                    },
                );
            }
            _ => return Task::none(),
        };
        match action {
            MenuAction::Submenu(submenu) => self.show_submenu(Some(submenu)),
            MenuAction::Back => self.show_submenu(None),
            _ => {
                let path = menu.path.clone();
                self.context_menu = None;
                self.run_menu_action(path, action)
            }
        }
    }

    fn show_submenu(&mut self, submenu: Option<Submenu>) -> Task<Message> {
        if let Some(menu) = self.context_menu.as_mut() {
            menu.submenu = submenu;
            menu.highlighted = None;
        }
        snap_to(MENU_SCROLL, RelativeOffset::START)
    }

    fn run_menu_action(&mut self, path: PathBuf, action: MenuAction) -> Task<Message> {
        use MenuAction as Action;
        use management::Message as Manage;

        if matches!(action, Action::CopyPath) {
            return self.update(Message::CopyPath(path));
        }
        let selection = path.clone();
        let project = |message| Message::Project(path.clone(), message);
        let (tab, message) = match action {
            Action::Editor => (None, project(ProjectMessage::Open(OpenAction::Editor))),
            Action::Folder => (None, project(ProjectMessage::Open(OpenAction::Folder))),
            Action::Terminal => (None, project(ProjectMessage::Open(OpenAction::Terminal))),
            Action::Start(agent) => (
                None,
                project(ProjectMessage::HubOpen(OpenRequest::Start(Some(agent)))),
            ),
            Action::AddTag(tag) => (
                Some(ProjectTab::Overview),
                Message::Tags(TagMessage::Assign(path, tag)),
            ),
            Action::NewTag => (
                Some(ProjectTab::Overview),
                Message::Tags(TagMessage::EditProject(path)),
            ),
            Action::RemoveTag(tag) => (
                Some(ProjectTab::Overview),
                Message::Tags(TagMessage::Remove(path, tag)),
            ),
            Action::Initialize => (
                Some(ProjectTab::Overview),
                Message::InitAgents(InitMessage::Open(path)),
            ),
            Action::Fetch => (
                Some(ProjectTab::Git),
                project(ProjectMessage::Git(GitAction::Network(
                    NetworkAction::Fetch,
                ))),
            ),
            Action::Pull => (
                Some(ProjectTab::Git),
                project(ProjectMessage::Git(GitAction::Network(NetworkAction::Pull))),
            ),
            Action::GitTab => (None, Message::Tab(ProjectTab::Git)),
            Action::Rename => (None, Message::Manage(Manage::Rename(path))),
            Action::Move => (None, Message::Manage(Manage::Move(path))),
            Action::References => (
                Some(ProjectTab::References),
                project(ProjectMessage::FindReferences),
            ),
            Action::Remove => (None, Message::Manage(Manage::Remove(path))),
            Action::Submenu(_) | Action::Back | Action::CopyPath => unreachable!(),
        };
        let tab = tab.map_or_else(Task::none, |tab| self.update(Message::Tab(tab)));
        let select = self.update(Message::Select(selection));
        Task::batch([tab, select, self.update(message)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{marked_project, task_output, test_args, test_scan};
    use crate::management::{Message as Manage, Screen, TextField};

    #[test]
    fn actions_use_the_context_row_and_rename_only_in_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let alpha = marked_project(dir.path(), "alpha");
        let beta = marked_project(dir.path(), "tools/beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let open = |path| Message::ContextMenu(MenuMessage::Open(path, Point::new(21.0, 40.0)));
        let activate = |action| Message::ContextMenu(MenuMessage::Activate(action));

        let _ = app.update(open(beta.clone()));
        assert_eq!(app.selected().unwrap().path, alpha);
        let _ = app.update(activate(MenuAction::Fetch));
        assert!(app.context_menu.is_some());
        assert_eq!(app.selected().unwrap().path, alpha);

        let _ = app.update(activate(MenuAction::Rename));
        assert!(app.context_menu.is_none());
        assert_eq!(app.selected().unwrap().path, beta);
        let _ = app.update(Message::Manage(Manage::Text(
            TextField::Group,
            "elsewhere".into(),
        )));
        let _ = app.update(Message::Manage(Manage::DestinationMode(
            management::DestinationMode::Path,
        )));
        let _ = app.update(Message::Manage(Manage::Text(
            TextField::Name,
            "renamed".into(),
        )));
        let Some(Screen::Move(dialog)) = &app.management else {
            panic!("expected rename")
        };
        let root = &app.snapshot.as_ref().unwrap().catalogue.root;
        let request = dialog.request(root, root).unwrap();
        assert_eq!(request.from, beta);
        assert_eq!(request.to, beta.with_file_name("renamed"));
        assert!(dialog.rename);
    }

    #[test]
    fn keyboard_navigation_skips_disabled_items_and_closes_on_escape() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "project");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(Message::ContextMenu(MenuMessage::Open(
            project,
            Point::ORIGIN,
        )));
        let _ = app.update(Message::ContextMenu(MenuMessage::Activate(
            MenuAction::Submenu(Submenu::Agents),
        )));
        assert_eq!(
            app.context_menu.as_ref().unwrap().submenu,
            Some(Submenu::Agents)
        );
        let _ = app.update(Message::ContextMenu(MenuMessage::Parent));
        assert!(app.context_menu.as_ref().unwrap().submenu.is_none());
        let _ = app.update(Message::ContextMenu(MenuMessage::Step(-1)));
        let menu = app.context_menu.as_ref().unwrap();
        let rows = app.menu_rows(menu);
        assert_eq!(
            rows[menu.highlighted.unwrap()].action(),
            Some(&MenuAction::Remove)
        );
        let _ = app.update(Message::Escape);
        assert!(app.context_menu.is_none());
    }

    #[test]
    fn context_initialization_works_on_another_row_from_the_agents_tab() {
        let dir = tempfile::tempdir().unwrap();
        marked_project(dir.path(), "alpha");
        let beta = marked_project(dir.path(), "beta");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let _ = app.update(Message::Tab(ProjectTab::Agents));
        let _ = app.update(Message::ContextMenu(MenuMessage::Open(
            beta.clone(),
            Point::ORIGIN,
        )));
        let _ = app.update(Message::ContextMenu(MenuMessage::Activate(
            MenuAction::Initialize,
        )));
        assert_eq!(app.init_dialog.as_ref().unwrap().path, beta);
        assert!(!app.activity(&beta).hub.loading);
    }

    #[test]
    fn context_fetch_and_pull_reuse_the_work_remote_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let project = marked_project(dir.path(), "work");
        let (mut app, _) = App::new(test_args(dir.path()), None);
        test_scan(&mut app);
        let run_git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&project)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
        };
        run_git(&["init", "-q"]);
        run_git(&["remote", "add", "local", "."]);
        let _ = app.update(Message::Refresh);
        test_scan(&mut app);
        // The work remote is added after the scan, before the worker checks live Git state.
        run_git(&[
            "remote",
            "add",
            "work",
            "https://work.example/team/repo.git",
        ]);

        for action in [MenuAction::Fetch, MenuAction::Pull] {
            Arc::make_mut(app.snapshot.as_mut().unwrap())
                .catalogue
                .projects[0]
                .git
                .as_mut()
                .unwrap()
                .status = None;
            let _ = app.update(Message::ContextMenu(MenuMessage::Open(
                project.clone(),
                Point::ORIGIN,
            )));
            let finished = task_output(
                app.update(Message::ContextMenu(MenuMessage::Activate(action.clone()))),
            );
            let _ = app.update(finished);
            assert!(app.context_menu.is_none());
            assert_eq!(app.tab, ProjectTab::Git);
            assert!(app.activity(&project).git_busy.is_none());
            let confirmation = app.activity(&project).confirmation.as_ref().unwrap();
            assert!(matches!(
                (&confirmation.action, action),
                (
                    ConfirmationAction::WorkNetwork(NetworkAction::Fetch),
                    MenuAction::Fetch
                ) | (
                    ConfirmationAction::WorkNetwork(NetworkAction::Pull),
                    MenuAction::Pull
                )
            ));
            let _ = app.update(Message::Project(project.clone(), ProjectMessage::CancelGit));
        }
    }
}
