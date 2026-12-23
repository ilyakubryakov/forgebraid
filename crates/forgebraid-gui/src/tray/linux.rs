use std::sync::Arc;

use ksni::menu::{StandardItem, SubMenu};
use ksni::{Icon, MenuItem, OfflineReason, Tray, TrayMethods};
use tokio::sync::{Notify, mpsc, watch};

use super::{Action, Event, ICON_SIZE, RECENT_LABEL, RecentProject};

const SYMBOLIC_RGBA: &[u8; (ICON_SIZE * ICON_SIZE * 4) as usize] =
    include_bytes!("../../../../packaging/icons/forgebraid-symbolic.rgba");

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
            data: SYMBOLIC_RGBA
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbolic_tray_and_coloured_linux_window_share_the_braid_mask() {
        let item = Item {
            events: mpsc::unbounded_channel().0,
            recent: Vec::new(),
            offline: Arc::new(Notify::new()),
        };
        assert!(item.icon_name().is_empty());
        let icons = item.icon_pixmap();
        let icon = &icons[0];
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.data.len(), 64 * 64 * 4);
        for (tray, window) in icon
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(super::super::ICON_RGBA.as_chunks::<4>().0)
        {
            assert_eq!(tray[0], window[3]);
            if tray[0] != 0 {
                assert_eq!(tray[1..], [255, 255, 255]);
            }
        }
        let alpha = |x: usize, y: usize| icon.data[(y * 64 + x) * 4];
        for (x, y) in [(12, 9), (12, 55), (52, 9), (52, 55), (32, 32)] {
            assert_eq!(alpha(x, y), 255);
        }
        for (x, y) in [(0, 0), (32, 8), (32, 56), (26, 36), (38, 28)] {
            assert_eq!(alpha(x, y), 0);
        }
    }
}
