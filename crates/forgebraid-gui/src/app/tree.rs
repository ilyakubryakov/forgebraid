use super::*;

use forgebraid_core::tree::NodeKind;
use iced::event::Status;
use iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use iced::widget::{operation, scrollable};

pub const SEARCH: &str = "project-search";
pub const TREE_ROW_HEIGHT: f32 = 28.0;

#[derive(Debug, Clone)]
pub enum TreeAction {
    Click(PathBuf),
    Toggle(PathBuf),
    Up,
    Down,
    Left,
    Right,
    Enter,
    AcceptSearch,
    Scroll(scrollable::Viewport),
}

#[derive(Default)]
pub struct TreeState {
    collapsed: HashSet<PathBuf>,
    filter_collapsed: HashSet<PathBuf>,
    pub cursor: Option<PathBuf>,
    pub keyboard: bool,
    viewport: Option<scrollable::Viewport>,
}

impl TreeState {
    fn collapsed(&self, filtering: bool) -> &HashSet<PathBuf> {
        if filtering {
            &self.filter_collapsed
        } else {
            &self.collapsed
        }
    }

    fn set_expanded(&mut self, path: &Path, filtering: bool, expanded: bool) {
        let collapsed = if filtering {
            &mut self.filter_collapsed
        } else {
            &mut self.collapsed
        };
        if expanded {
            collapsed.remove(path);
        } else {
            collapsed.insert(path.to_owned());
        }
    }

    pub fn is_expanded(&self, node: &Node, filtering: bool) -> bool {
        !node.children.is_empty() && !self.collapsed(filtering).contains(&node.relative)
    }

    pub fn rows<'a>(&self, nodes: &'a [Node], filtering: bool) -> Vec<(&'a Node, usize)> {
        fn append<'a>(
            rows: &mut Vec<(&'a Node, usize)>,
            state: &TreeState,
            nodes: &'a [Node],
            filtering: bool,
            depth: usize,
        ) {
            for node in nodes {
                rows.push((node, depth));
                if state.is_expanded(node, filtering) {
                    append(rows, state, &node.children, filtering, depth + 1);
                }
            }
        }
        let mut rows = Vec::new();
        append(&mut rows, self, nodes, filtering, 0);
        rows
    }

    pub fn clear_filter_overrides(&mut self) {
        self.filter_collapsed.clear();
        self.cursor = None;
    }

    pub fn reveal(&mut self, path: &Path) {
        for parent in path.ancestors().skip(1) {
            self.collapsed.remove(parent);
            self.filter_collapsed.remove(parent);
        }
        self.cursor = Some(path.to_owned());
    }

    fn reveal_row(&self, index: usize) -> Task<Message> {
        let Some(viewport) = self.viewport else {
            return Task::none();
        };
        let offset = viewport.absolute_offset().y;
        let height = viewport.bounds().height;
        let top = index as f32 * TREE_ROW_HEIGHT;
        let bottom = top + TREE_ROW_HEIGHT;
        let y = if top < offset {
            top
        } else if bottom > offset + height {
            bottom - height
        } else {
            return Task::none();
        };
        operation::scroll_to(LIST_SCROLL, scrollable::AbsoluteOffset { x: 0.0, y })
    }
}

impl App {
    pub(super) fn focus_search(&self) -> Task<Message> {
        if self.settings.is_some()
            || self.management.is_some()
            || self.close_warning.is_some()
            || self.file_editor.is_some()
            || self.tag_state.managing
            || self.context_menu.is_some()
        {
            Task::none()
        } else {
            operation::focus(SEARCH)
        }
    }

    pub(super) fn update_tree(&mut self, action: TreeAction) -> Task<Message> {
        if let TreeAction::Scroll(viewport) = action {
            self.tree_state.viewport = Some(viewport);
            return Task::none();
        }
        if self.management.is_some() || self.tag_state.managing || self.close_warning.is_some() {
            return Task::none();
        }
        if (self.file_editor.is_some() || self.settings.is_some())
            && !matches!(action, TreeAction::Click(_) | TreeAction::Toggle(_))
        {
            return Task::none();
        }
        let filtering = self.filters.is_active();
        let rows = self.tree_state.rows(&self.tree, filtering);
        if rows.is_empty() {
            return Task::none();
        }
        let pressed = match &action {
            TreeAction::Click(path) | TreeAction::Toggle(path) => Some(path.as_path()),
            _ => None,
        };
        let cursor = pressed
            .or(self.tree_state.cursor.as_deref())
            .or_else(|| self.selected().map(|project| project.relative.as_path()));
        let current =
            cursor.and_then(|path| rows.iter().position(|(node, _)| node.relative == path));
        if pressed.is_some() && current.is_none() {
            return Task::none();
        }

        let mut index = current.unwrap_or(0);
        let (node, depth) = rows[index];
        let expanded = self.tree_state.is_expanded(node, filtering);
        let mut select = false;

        match action {
            TreeAction::Up => index = index.saturating_sub(1),
            TreeAction::Down if current.is_some() => index = (index + 1).min(rows.len() - 1),
            TreeAction::Down => {}
            TreeAction::Left if expanded => {
                self.tree_state
                    .set_expanded(&node.relative, filtering, false);
            }
            TreeAction::Left => {
                if let Some(parent) = rows[..index].iter().rposition(|(_, level)| *level < depth) {
                    index = parent;
                }
            }
            TreeAction::Right if expanded => index += 1,
            TreeAction::Right => {
                self.tree_state
                    .set_expanded(&node.relative, filtering, true);
            }
            TreeAction::Click(_) | TreeAction::Enter
                if matches!(node.kind, NodeKind::Project(_)) =>
            {
                select = true;
            }
            TreeAction::Click(_) | TreeAction::Toggle(_) | TreeAction::Enter => {
                self.tree_state
                    .set_expanded(&node.relative, filtering, !expanded);
            }
            TreeAction::AcceptSearch => {
                if let Some(project) = self.selected()
                    && let Some(next) = rows
                        .iter()
                        .position(|(node, _)| node.relative == project.relative)
                {
                    index = next;
                }
            }
            TreeAction::Scroll(_) => unreachable!(),
        }
        let (node, _) = rows[index];
        if select
            && let NodeKind::Project(index) = node.kind
            && self.file_editor.is_some()
            && self.selected != Some(index)
        {
            return self.editor_navigation(Message::Tree(TreeAction::Click(node.relative.clone())));
        }
        self.tree_state.cursor = Some(node.relative.clone());
        self.tree_state.keyboard = pressed.is_none();
        let scroll = if pressed.is_none() {
            self.tree_state.reveal_row(index)
        } else {
            Task::none()
        };
        if matches!(action, TreeAction::AcceptSearch) {
            // The scrollable cannot take focus, so this only unfocuses the search input.
            return Task::batch([scroll, operation::focus(LIST_SCROLL)]);
        }
        if select && let NodeKind::Project(project) = node.kind {
            let path = self.projects()[project].path.clone();
            return Task::batch([scroll, self.update(Message::Select(path))]);
        }
        scroll
    }
}

pub(super) fn keyboard_message(
    event: iced::Event,
    status: Status,
    _: window::Id,
) -> Option<Message> {
    let iced::Event::Keyboard(KeyEvent::KeyPressed {
        key,
        physical_key,
        modifiers,
        ..
    }) = event
    else {
        return None;
    };
    if modifiers == Modifiers::COMMAND && key.as_ref() == Key::Character("f") {
        return Some(Message::FocusSearch);
    }
    if modifiers == Modifiers::CTRL && key.to_latin(physical_key) == Some('s') {
        return Some(Message::File(FileMessage::Save));
    }
    if modifiers == Modifiers::COMMAND && key.to_latin(physical_key) == Some('w') {
        return Some(Message::File(FileMessage::Close));
    }
    if key == Key::Named(Named::Escape) && modifiers.is_empty() {
        return Some(Message::Escape);
    }
    if status != Status::Ignored || !modifiers.is_empty() {
        return None;
    }
    let action = match key {
        Key::Named(Named::ArrowUp) => TreeAction::Up,
        Key::Named(Named::ArrowDown) => TreeAction::Down,
        Key::Named(Named::ArrowLeft) => TreeAction::Left,
        Key::Named(Named::ArrowRight) => TreeAction::Right,
        Key::Named(Named::Enter) => TreeAction::Enter,
        _ => return None,
    };
    Some(Message::Tree(action))
}

#[cfg(test)]
mod tests {
    use iced::keyboard::{Location, key::Code, key::Physical};

    use super::*;

    fn press(key: Key, code: Code, modifiers: Modifiers, status: Status) -> Option<Message> {
        keyboard_message(
            iced::Event::Keyboard(KeyEvent::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: Physical::Code(code),
                location: Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            }),
            status,
            window::Id::unique(),
        )
    }

    #[test]
    fn editor_close_uses_platform_command_and_leaves_alt_left_alone() {
        let close = |modifiers| {
            press(
                Key::Character("w".into()),
                Code::KeyW,
                modifiers,
                Status::Captured,
            )
        };
        assert!(matches!(
            close(Modifiers::COMMAND),
            Some(Message::File(FileMessage::Close))
        ));
        assert!(close(Modifiers::COMMAND | Modifiers::SHIFT).is_none());
        assert!(close(Modifiers::empty()).is_none());
        assert!(
            press(
                Key::Named(Named::ArrowLeft),
                Code::ArrowLeft,
                Modifiers::ALT,
                Status::Ignored
            )
            .is_none()
        );
    }

    #[test]
    fn tree_shortcuts_ignore_captured_navigation_and_modified_keys() {
        let down = |modifiers, status| {
            press(
                Key::Named(Named::ArrowDown),
                Code::ArrowDown,
                modifiers,
                status,
            )
        };
        assert!(matches!(
            down(Modifiers::empty(), Status::Ignored),
            Some(Message::Tree(TreeAction::Down))
        ));
        assert!(down(Modifiers::empty(), Status::Captured).is_none());
        assert!(down(Modifiers::SHIFT, Status::Ignored).is_none());
        let find = |modifiers| {
            press(
                Key::Character("f".into()),
                Code::KeyF,
                modifiers,
                Status::Captured,
            )
        };
        assert!(matches!(
            find(Modifiers::COMMAND),
            Some(Message::FocusSearch)
        ));
        assert!(find(Modifiers::COMMAND | Modifiers::ALT).is_none());
        assert!(find(Modifiers::empty()).is_none());
    }
}
