use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use iced::Task;
use serde::{Deserialize, Serialize};

use super::Message;

const DEFAULT_WIDTH: f32 = 296.0;
const MIN_WIDTH: f32 = 210.0;
const MAX_WIDTH: f32 = 450.0;

#[derive(Debug, Clone, Copy)]
pub enum Splitter {
    Press(f32),
    Move(f32),
    Release,
    Reset,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    sidebar_width: f32,
    pub built_in_editor: bool,
    pub theme: Option<String>,
    pub close_to_tray: bool,
    pub favorites: BTreeSet<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub last_project: Option<PathBuf>,
    pub last_tab: super::ProjectTab,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            sidebar_width: DEFAULT_WIDTH,
            built_in_editor: false,
            theme: None,
            close_to_tray: false,
            favorites: BTreeSet::new(),
            recent: Vec::new(),
            last_project: None,
            last_tab: super::ProjectTab::default(),
        }
    }
}

impl Preferences {
    pub fn remember(&mut self, path: &Path) -> bool {
        if path.to_str().is_none() || self.recent.first().is_some_and(|first| first == path) {
            return false;
        }
        self.recent.retain(|entry| entry != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(12);
        true
    }

    pub fn relocate(&mut self, from: &Path, to: Option<&Path>) -> bool {
        let mut changed = false;
        let mut relocate = |path: PathBuf| {
            let Ok(tail) = path.strip_prefix(from) else {
                return Some(path);
            };
            changed = true;
            let target = if tail.as_os_str().is_empty() {
                to?.to_owned()
            } else {
                to?.join(tail)
            };
            target.to_str().is_some().then_some(target)
        };
        self.favorites = std::mem::take(&mut self.favorites)
            .into_iter()
            .filter_map(&mut relocate)
            .collect();
        let mut seen = BTreeSet::new();
        self.recent = std::mem::take(&mut self.recent)
            .into_iter()
            .filter_map(&mut relocate)
            .filter(|path| seen.insert(path.clone()))
            .collect();
        self.last_project = self.last_project.take().and_then(relocate);
        changed
    }
}

#[derive(Default)]
pub(super) struct Layout {
    path: Option<PathBuf>,
    pub preferences: Preferences,
    drag: Option<(f32, f32)>,
}

impl Layout {
    pub fn with_path(path: Option<PathBuf>) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }

    pub fn load(path: Option<PathBuf>) -> io::Result<Self> {
        let mut preferences: Preferences = match path.as_deref().map(fs::read) {
            Some(Ok(bytes)) => serde_json::from_slice(&bytes)?,
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => Preferences::default(),
        };
        preferences.sidebar_width = preferences.sidebar_width.clamp(MIN_WIDTH, MAX_WIDTH);
        Ok(Self {
            path,
            preferences,
            ..Self::default()
        })
    }

    pub fn width(&self) -> f32 {
        self.preferences.sidebar_width
    }

    pub fn update(&mut self, splitter: Splitter) -> bool {
        match splitter {
            Splitter::Press(x) => {
                self.drag = Some((x, self.width()));
            }
            Splitter::Move(x) => {
                if let Some((start, width)) = self.drag {
                    self.preferences.sidebar_width =
                        (width + x - start).clamp(MIN_WIDTH, MAX_WIDTH);
                }
            }
            Splitter::Release => {
                return self
                    .drag
                    .take()
                    .is_some_and(|(_, width)| width != self.width());
            }
            Splitter::Reset => {
                self.drag = None;
                self.preferences.sidebar_width = DEFAULT_WIDTH;
                return true;
            }
        }
        false
    }

    pub fn save(&self) -> Option<Task<Message>> {
        let path = self.path.clone()?;
        let preferences = self.preferences.clone();
        Some(Task::perform(
            crate::worker::run("save window preferences", move || {
                save(&path, &preferences).map_err(|error| error.to_string())
            }),
            |result| Message::LayoutSaved(result.and_then(|result| result)),
        ))
    }
}

fn is_regular_file(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(metadata) if metadata.is_symlink() => Err(io::Error::other(format!(
            "{} is a symbolic link. Window preferences can only replace a regular file.",
            path.display()
        ))),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn save(path: &Path, preferences: &Preferences) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let existing = is_regular_file(path)?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, preferences)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    if existing && is_regular_file(path)? {
        temporary.persist(path)?;
    } else {
        temporary.persist_noclobber(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_project_and_tab_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let mut layout = Layout::load(Some(path.clone())).unwrap();
        assert_eq!(layout.preferences.last_project, None);
        layout.preferences.last_project = Some(PathBuf::from("/projects/work/api"));
        layout.preferences.last_tab = super::super::ProjectTab::Agents;
        save(&path, &layout.preferences).unwrap();

        let layout = Layout::load(Some(path)).unwrap();
        assert_eq!(
            layout.preferences.last_project,
            Some(PathBuf::from("/projects/work/api"))
        );
        assert_eq!(
            layout.preferences.last_tab,
            super::super::ProjectTab::Agents
        );
    }

    #[test]
    fn favorites_and_recent_follow_moves_and_removals_without_matching_sibling_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let mut layout = Layout::load(Some(path.clone())).unwrap();
        let old = dir.path().join("app");
        let sibling = dir.path().join("app2");
        let new = dir.path().join("renamed");
        let prefs = &mut layout.preferences;
        prefs
            .favorites
            .extend([old.clone(), old.join("nested"), sibling.clone()]);
        prefs.remember(&old);
        prefs.remember(&old.join("nested"));
        prefs.remember(&new);
        prefs.last_project = Some(old.clone());
        assert!(prefs.relocate(&old, Some(&new)));
        save(&path, prefs).unwrap();

        let mut prefs = Layout::load(Some(path)).unwrap().preferences;
        assert_eq!(prefs.recent, [new.clone(), new.join("nested")]);
        assert_eq!(prefs.favorites.len(), 3);
        assert_eq!(prefs.last_project.as_ref(), Some(&new));
        assert!(prefs.relocate(&new, Some(&old)));
        assert!(prefs.favorites.contains(&old.join("nested")));
        assert!(prefs.relocate(&old, None));
        assert!(prefs.last_project.is_none());
        assert_eq!(prefs.favorites, BTreeSet::from([sibling]));
        assert!(prefs.recent.is_empty());
    }

    #[test]
    fn dragged_width_and_editor_choice_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let mut layout = Layout::load(Some(path.clone())).unwrap();
        layout.update(Splitter::Press(300.0));
        layout.update(Splitter::Move(900.0));
        assert_eq!(layout.width(), MAX_WIDTH);
        assert!(layout.update(Splitter::Release));
        layout.preferences.built_in_editor = true;
        save(&path, &layout.preferences).unwrap();

        let mut layout = Layout::load(Some(path.clone())).unwrap();
        assert_eq!(layout.width(), MAX_WIDTH);
        assert!(layout.preferences.built_in_editor);
        assert!(layout.update(Splitter::Reset));
        save(&path, &layout.preferences).unwrap();
        assert_eq!(Layout::load(Some(path)).unwrap().width(), DEFAULT_WIDTH);
    }

    #[test]
    fn corrupt_preferences_are_reported_and_defaults_can_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        fs::write(&path, r#"{"sidebar_width":"wide""#).unwrap();

        assert!(Layout::load(Some(path.clone())).is_err());
        let defaults = Layout::with_path(Some(path.clone()));
        assert_eq!(defaults.width(), DEFAULT_WIDTH);
        assert!(!defaults.preferences.built_in_editor);
        save(&path, &defaults.preferences).unwrap();
        assert_eq!(Layout::load(Some(path)).unwrap().width(), DEFAULT_WIDTH);
    }

    #[test]
    fn saving_preferences_refuses_to_replace_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let target = dir.path().join("target.json");
        fs::write(&target, "{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("target.json", &path).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file("target.json", &path).unwrap();

        let layout = Layout::load(Some(path.clone())).unwrap();
        let error = save(&path, &layout.preferences).unwrap_err();
        assert!(error.to_string().contains("symbolic link"));
        assert_eq!(fs::read_link(path).unwrap(), Path::new("target.json"));
        assert_eq!(fs::read_to_string(target).unwrap(), "{}");
    }
}
