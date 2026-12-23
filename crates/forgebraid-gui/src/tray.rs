use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::futures::stream;
use iced::{Subscription, Task};
use tokio::sync::{Mutex, mpsc};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

pub const ICON_SIZE: u32 = 64;
#[cfg(target_os = "linux")]
pub const ICON_RGBA: &[u8; (ICON_SIZE * ICON_SIZE * 4) as usize] =
    include_bytes!("../../../packaging/icons/forgebraid-linux.rgba");
#[cfg(not(target_os = "linux"))]
pub const ICON_RGBA: &[u8; (ICON_SIZE * ICON_SIZE * 4) as usize] =
    include_bytes!("../../../packaging/icons/forgebraid.rgba");
pub const RECENT_LIMIT: usize = 5;
const RECENT_LABEL: &str = "Recent projects";

#[derive(Debug, Clone)]
pub enum Action {
    Toggle,
    Open,
    Settings,
    Rescan,
    Recent(PathBuf),
    Quit,
}

impl Action {
    const MENU: [(Self, &'static str); 3] = [
        (Self::Open, "Open ForgeBraid"),
        (Self::Settings, "Settings"),
        (Self::Rescan, "Rescan projects"),
    ];
}

#[derive(Debug, Clone)]
pub enum Event {
    Availability(bool),
    Action(Action),
}

#[derive(Debug, Clone)]
struct RecentProject {
    path: PathBuf,
    label: String,
}

#[derive(Clone)]
struct Events(Arc<Mutex<mpsc::UnboundedReceiver<Event>>>);

impl Hash for Events {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

pub struct Tray {
    sender: mpsc::UnboundedSender<Event>,
    events: Events,
    recent: Vec<RecentProject>,
    pub available: Option<bool>,
    #[cfg(target_os = "linux")]
    projects: Option<tokio::sync::watch::Sender<Vec<RecentProject>>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    native: Option<native::Native>,
}

impl Tray {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        Self {
            sender,
            events: Events(Arc::new(Mutex::new(receiver))),
            recent: Vec::new(),
            available: None,
            #[cfg(target_os = "linux")]
            projects: None,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native: None,
        }
    }

    pub fn subscription(&self) -> Subscription<Event> {
        Subscription::run_with(self.events.clone(), |events| {
            stream::unfold(events.clone(), |events| async move {
                let event = events.0.lock().await.recv().await?;
                Some((event, events))
            })
        })
    }

    pub fn start(&mut self) -> Task<Event> {
        if cfg!(test) {
            return Task::none();
        }
        #[cfg(target_os = "linux")]
        {
            let (projects, recent) = tokio::sync::watch::channel(self.recent.clone());
            self.projects = Some(projects);
            Task::future(linux::run(self.sender.clone(), recent)).discard()
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            self.native = native::Native::new(self.sender.clone(), &self.recent).ok();
            Task::done(Event::Availability(self.native.is_some()))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = self.sender.send(Event::Availability(false));
            Task::none()
        }
    }

    pub fn remember(&mut self, path: PathBuf, relative: &Path) {
        if self
            .recent
            .first()
            .is_some_and(|project| project.path == path)
        {
            return;
        }
        self.recent.retain(|project| project.path != path);
        self.recent.insert(
            0,
            RecentProject {
                label: relative.display().to_string(),
                path,
            },
        );
        self.recent.truncate(RECENT_LIMIT);
        self.update_menu();
    }

    pub fn retain(&mut self, keep: impl Fn(&Path) -> bool) {
        let count = self.recent.len();
        self.recent.retain(|project| keep(&project.path));
        if self.recent.len() != count {
            self.update_menu();
        }
    }

    #[cfg(test)]
    pub fn recent(&self) -> impl Iterator<Item = &Path> {
        self.recent.iter().map(|project| project.path.as_path())
    }

    fn update_menu(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(projects) = &self.projects {
            let _ = projects.send(self.recent.clone());
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(native) = &self.native {
            native.update_menu(&self.recent);
        }
    }
}
