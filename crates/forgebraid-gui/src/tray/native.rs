use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{Action, Event, ICON_RGBA, ICON_SIZE, RECENT_LABEL, RecentProject};

const TRAY_ID: &str = "forgebraid";

pub(super) struct Native {
    icon: TrayIcon,
    actions: Arc<Mutex<HashMap<MenuId, Action>>>,
}

impl Native {
    pub(super) fn new(
        events: mpsc::UnboundedSender<Event>,
        recent: &[RecentProject],
    ) -> anyhow::Result<Self> {
        let (menu, actions) = menu(recent)?;
        let icon = Icon::from_rgba(ICON_RGBA.to_vec(), ICON_SIZE, ICON_SIZE)?;
        // AppKit and Win32 dispatch tray callbacks on Iced's window event loop.
        let icon = TrayIconBuilder::new()
            .with_id(TRAY_ID)
            .with_tooltip("ForgeBraid")
            .with_menu_on_left_click(false)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()?;
        let actions = Arc::new(Mutex::new(actions));
        let menu_actions = actions.clone();
        let menu_events = events.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some(action) = menu_actions.lock().unwrap().get(&event.id).cloned() {
                let _ = menu_events.send(Event::Action(action));
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                id,
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && id.as_ref() == TRAY_ID
            {
                let _ = events.send(Event::Action(Action::Toggle));
            }
        }));
        Ok(Self { icon, actions })
    }

    pub(super) fn update_menu(&self, recent: &[RecentProject]) {
        if let Ok((menu, actions)) = menu(recent) {
            *self.actions.lock().unwrap() = actions;
            self.icon.set_menu(Some(Box::new(menu)));
        }
    }
}

fn menu(recent: &[RecentProject]) -> tray_icon::menu::Result<(Menu, HashMap<MenuId, Action>)> {
    let menu = Menu::new();
    let mut actions = HashMap::new();
    for (action, label) in Action::MENU {
        let item = MenuItem::new(label, true, None);
        menu.append(&item)?;
        actions.insert(item.id().clone(), action);
    }
    let projects = Submenu::new(RECENT_LABEL, !recent.is_empty());
    for project in recent {
        let item = MenuItem::new(project.label.replace('&', "&&"), true, None);
        projects.append(&item)?;
        actions.insert(item.id().clone(), Action::Recent(project.path.clone()));
    }
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[&projects, &PredefinedMenuItem::separator(), &quit])?;
    actions.insert(quit.id().clone(), Action::Quit);
    Ok((menu, actions))
}
