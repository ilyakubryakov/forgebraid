use super::*;
use crate::tray::{Action, Event};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
enum Window {
    Opening(window::Id),
    Visible(window::Id),
    Hidden(window::Id),
}

pub(super) struct Desktop {
    window: Option<Window>,
    size: Size,
    started: bool,
    pub tray: tray::Tray,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            window: None,
            size: Size::new(1200.0, 800.0),
            started: false,
            tray: tray::Tray::new(),
        }
    }
}

impl Desktop {
    pub fn window_id(&self) -> Option<window::Id> {
        self.window.map(|window| match window {
            Window::Opening(id) | Window::Visible(id) | Window::Hidden(id) => id,
        })
    }

    pub fn resized(&mut self, id: window::Id, size: Size) {
        if matches!(self.window, Some(Window::Opening(current) | Window::Visible(current)) if current == id)
            && size.width > 0.0
            && size.height > 0.0
        {
            self.size = size;
        }
    }
}

impl App {
    pub fn boot(args: Args, theme_file: Option<PathBuf>) -> (Self, Task<Message>) {
        let (mut app, scan) = Self::new(args, theme_file);
        let open = app.open_window();
        (app, Task::batch([open, scan]))
    }

    pub(super) fn open_window(&mut self) -> Task<Message> {
        let (id, open) = window::open(crate::window_settings(self.desktop.size));
        self.desktop.window = Some(Window::Opening(id));
        open.map(Message::WindowOpened)
    }

    pub(super) fn window_opened(&mut self, id: window::Id) -> Task<Message> {
        if !matches!(self.desktop.window, Some(Window::Opening(opening)) if id == opening) {
            return Task::none();
        }
        self.desktop.window = Some(Window::Visible(id));
        if std::mem::replace(&mut self.desktop.started, true) {
            return focus(id);
        }
        Task::batch([
            self.desktop.tray.start().map(Message::Tray),
            Task::future(startup_checked(management::confirm_started))
                .chain(iced::system::theme().map(Message::SystemTheme)),
        ])
    }

    fn show_window(&mut self) -> Task<Message> {
        match self.desktop.window {
            Some(Window::Visible(id)) => focus(id),
            Some(Window::Opening(_)) => Task::none(),
            Some(Window::Hidden(_)) | None => self.open_window(),
        }
    }

    pub(super) fn restore_hidden_window(&mut self) -> Task<Message> {
        if matches!(self.desktop.window, Some(Window::Hidden(_))) {
            return self.open_window();
        }
        Task::none()
    }

    pub(super) fn show_close_prompt(&mut self) -> Task<Message> {
        if self.desktop.window.is_some() {
            return self.show_window();
        }
        Task::none()
    }

    fn hide_window(&mut self, id: window::Id) -> Task<Message> {
        self.desktop.window = Some(Window::Hidden(id));
        // Wayland has no window visibility setter. Closing only the window keeps Iced's
        // daemon, the workspace state and in-flight tasks alive on every platform.
        Task::batch([self.finish_resize(), window::close(id)])
    }

    pub(super) fn close_window(&mut self, id: window::Id) -> Task<Message> {
        if self
            .desktop
            .window_id()
            .is_some_and(|current| current != id)
            || matches!(self.desktop.window, Some(Window::Hidden(_)))
        {
            return Task::none();
        }
        if self.tray_available() == Some(true) && self.close_to_tray() {
            return self.hide_window(id);
        }
        self.request_close(id, false)
    }

    pub fn tray_available(&self) -> Option<bool> {
        self.desktop.tray.available
    }

    pub fn close_to_tray(&self) -> bool {
        self.layout.preferences.close_to_tray
    }

    pub(super) fn set_close_to_tray(&mut self, enabled: bool) -> Task<Message> {
        if self.tray_available() != Some(true) {
            return Task::none();
        }
        self.layout.preferences.close_to_tray = enabled;
        self.save_layout()
    }

    pub(super) fn update_tray(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Availability(available) => {
                self.desktop.tray.available = Some(available);
                if !available {
                    return self.restore_hidden_window();
                }
            }
            Event::Action(Action::Toggle) if self.tray_available() == Some(true) => {
                return match self.desktop.window {
                    Some(Window::Visible(id)) => window::is_minimized(id)
                        .map(move |minimized| Message::TrayToggleResolved(id, minimized)),
                    _ => self.show_window(),
                };
            }
            Event::Action(Action::Toggle) => {}
            Event::Action(Action::Open) => return self.show_window(),
            Event::Action(Action::Settings) => {
                if self.close_warning.is_none() && self.can_leave_management() {
                    self.management = None;
                }
                return Task::batch([
                    self.show_window(),
                    self.update(Message::Settings(SettingsMessage::Open)),
                ]);
            }
            Event::Action(Action::Rescan) => return self.update(Message::Refresh),
            Event::Action(Action::Recent(path)) => {
                return Task::batch([self.show_window(), self.update(Message::OpenRecent(path))]);
            }
            Event::Action(Action::Quit) => {
                if let Some(id) = self.desktop.window_id() {
                    return self.request_close(id, false);
                }
            }
        }
        Task::none()
    }

    pub(super) fn finish_tray_toggle(
        &mut self,
        id: window::Id,
        minimized: Option<bool>,
    ) -> Task<Message> {
        if self.tray_available() != Some(true)
            || !matches!(self.desktop.window, Some(Window::Visible(current)) if current == id)
        {
            return Task::none();
        }
        if minimized == Some(true) {
            return focus(id);
        }
        self.hide_window(id)
    }

    pub(super) fn remember_selection(&mut self, path: PathBuf) {
        self.selection_cleared = false;
        if let Some(relative) = self.selected().map(|project| project.relative.clone()) {
            self.desktop.tray.remember(path.clone(), &relative);
        }
        self.preferred_path = Some(path);
    }

    pub(super) fn prune_recent(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        self.desktop.tray.retain(|path| {
            snapshot
                .catalogue
                .projects
                .iter()
                .any(|project| project.path == path)
        });
    }

    pub(super) fn open_recent(&mut self, path: PathBuf) -> Task<Message> {
        let Some(index) = self
            .projects()
            .iter()
            .position(|project| project.path == path)
        else {
            return Task::none();
        };
        if self.init_dialog.is_some()
            || self.close_warning.is_some()
            || !self.can_leave_management()
            || self.tag_state.saving()
            || self.saving_settings()
        {
            return Task::none();
        }
        if self.file_editor.is_some() {
            return self.editor_navigation(Message::OpenRecent(path));
        }
        if self.confirm_settings_discard(DiscardTarget::Recent(path.clone())) {
            return Task::none();
        }
        if self.settings.is_some() {
            self.leave_settings();
        }
        self.management = None;
        let tags = self
            .tag_state
            .managing
            .then(|| self.update(Message::Tags(TagMessage::Close)));
        let filters = if self.visible.contains(&index) {
            Task::none()
        } else {
            self.update(Message::ClearFilters)
        };
        let relative = self.projects()[index].relative.clone();
        self.tree_state.reveal(&relative);
        self.tree_state.cursor = Some(relative);
        Task::batch([
            Task::batch(tags),
            filters,
            self.update(Message::Select(path)),
        ])
    }
}

fn focus(id: window::Id) -> Task<Message> {
    let focus = window::minimize(id, false).chain(window::gain_focus(id));
    #[cfg(target_os = "linux")]
    let focus = focus.chain(window::request_user_attention(
        id,
        Some(window::UserAttention::Informational),
    ));
    focus
}
