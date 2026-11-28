use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use iced::{Event, event, mouse, window};
use serde::{Deserialize, Serialize};

use super::Message;

const DEFAULT_WIDTH: f32 = 296.0;
const MIN_WIDTH: f32 = 210.0;
const MAX_WIDTH: f32 = 450.0;

#[derive(Debug, Clone, Copy)]
pub enum Splitter {
    Press,
    Move(f32),
    Release,
    Reset,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    sidebar_width: f32,
    pub built_in_editor: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            sidebar_width: DEFAULT_WIDTH,
            built_in_editor: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    path: Option<PathBuf>,
    pub preferences: Preferences,
    cursor_x: Option<f32>,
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
            Splitter::Press => {
                self.drag = self.cursor_x.map(|x| (x, self.width()));
            }
            Splitter::Move(x) => {
                self.cursor_x = Some(x);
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

    pub fn save(&self) -> io::Result<()> {
        let Some((path, parent)) = self
            .path
            .as_ref()
            .and_then(|path| path.parent().map(|parent| (path, parent)))
        else {
            return Ok(());
        };
        save(path, parent, &self.preferences)
    }
}

fn save(path: &Path, parent: &Path, preferences: &Preferences) -> io::Result<()> {
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, preferences)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub(super) fn mouse_message(event: Event, _: event::Status, _: window::Id) -> Option<Message> {
    let action = match event {
        Event::Mouse(mouse::Event::CursorMoved { position }) => Splitter::Move(position.x),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        | Event::Window(window::Event::Unfocused) => Splitter::Release,
        _ => return None,
    };
    Some(Message::Splitter(action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_width_and_editor_choice_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui.json");
        let mut layout = Layout::load(Some(path.clone())).unwrap();
        layout.update(Splitter::Move(300.0));
        layout.update(Splitter::Press);
        layout.update(Splitter::Move(900.0));
        assert_eq!(layout.width(), MAX_WIDTH);
        assert!(layout.update(Splitter::Release));
        layout.preferences.built_in_editor = true;
        layout.save().unwrap();

        let mut layout = Layout::load(Some(path.clone())).unwrap();
        assert_eq!(layout.width(), MAX_WIDTH);
        assert!(layout.preferences.built_in_editor);
        assert!(layout.update(Splitter::Reset));
        layout.save().unwrap();
        assert_eq!(Layout::load(Some(path)).unwrap().width(), DEFAULT_WIDTH);
    }
}
