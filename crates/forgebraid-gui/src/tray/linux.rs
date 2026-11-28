use std::sync::Arc;

use ksni::menu::{StandardItem, SubMenu};
use ksni::{Icon, MenuItem, OfflineReason, Tray, TrayMethods};
use tokio::sync::{Notify, mpsc, watch};

use super::{Action, Event, ICON_RGBA, ICON_SIZE, RECENT_LABEL, RecentProject};

pub(super) async fn run(
    events: mpsc::UnboundedSender<Event>,
    mut recent: watch::Receiver<Vec<RecentProject>>,
) {
    let offline = Arc::new(Notify::new());
    let item = Item {
        events: events.clone(),
        recent: recent.borrow_and_update().clone(),
        offline: offline.clone(),
    };
    let Ok(handle) = item.spawn().await else {
        let _ = events.send(Event::Availability(false));
        return;
    };
    let _ = events.send(Event::Availability(true));
    let update_menu = async {
        while recent.changed().await.is_ok() {
            let projects = recent.borrow_and_update().clone();
            if handle.update(|item| item.recent = projects).await.is_none() {
                break;
            }
        }
    };
    tokio::select! {
        _ = offline.notified() => {}
        _ = update_menu => {}
    };
    let _ = events.send(Event::Availability(false));
    handle.shutdown().await;
}

struct Item {
    events: mpsc::UnboundedSender<Event>,
    recent: Vec<RecentProject>,
    offline: Arc<Notify>,
}

impl Item {
    fn emit(&self, action: Action) {
        let _ = self.events.send(Event::Action(action));
    }
}

impl Tray for Item {
    fn id(&self) -> String {
        "forgebraid".into()
    }

    fn title(&self) -> String {
        "ForgeBraid".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![Icon {
            width: ICON_SIZE as i32,
            height: ICON_SIZE as i32,
            data: ICON_RGBA
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[red, green, blue, alpha]| [alpha, red, green, blue])
                .collect(),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.emit(Action::Toggle);
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.offline.notify_one();
        false
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut menu: Vec<_> = Action::MENU
            .into_iter()
            .map(|(action, label)| item(label.into(), action))
            .collect();
        menu.extend([
            SubMenu {
                label: RECENT_LABEL.into(),
                enabled: !self.recent.is_empty(),
                submenu: self
                    .recent
                    .iter()
                    .map(|project| {
                        item(
                            project.label.replace('_', "__"),
                            Action::Recent(project.path.clone()),
                        )
                    })
                    .collect(),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            item("Quit".into(), Action::Quit),
        ]);
        menu
    }
}

fn item(label: String, action: Action) -> MenuItem<Item> {
    StandardItem {
        label,
        activate: Box::new(move |tray: &mut Item| tray.emit(action.clone())),
        ..Default::default()
    }
    .into()
}
