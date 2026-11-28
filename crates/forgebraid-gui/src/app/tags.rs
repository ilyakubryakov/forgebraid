use super::*;

use std::collections::BTreeMap;
use std::io::ErrorKind;

use forgebraid_core::tags::{self, Colour, TagError, Tags};

pub const ADD_TAG_INPUT: &str = "add-project-tag";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagTarget {
    Catalogue,
    Project(PathBuf),
}

#[derive(Debug, Clone)]
pub enum TagMessage {
    Open,
    Close,
    Reload,
    Filter(String),
    EditProject(PathBuf),
    Name(TagTarget, String),
    Colour(TagTarget, Option<Colour>),
    Add(TagTarget),
    Assign(PathBuf, String),
    Remove(PathBuf, String),
    StartRename(String),
    RenameName(String),
    Rename,
    SetColour(String, Option<Colour>),
    AskDelete(String),
    Delete,
    Cancel,
    Forget(String),
    Finished(Result<TagResult, String>),
}

#[derive(Default)]
pub struct TagDraft {
    pub name: String,
    pub colour: Option<Colour>,
}

#[derive(Default)]
pub struct TagState {
    path: Option<PathBuf>,
    pub data: Arc<TagData>,
    pub load_error: Option<String>,
    pub update_error: Option<String>,
    pub managing: bool,
    pub create: TagDraft,
    pub rename: Option<(String, String)>,
    pub delete: Option<(String, usize)>,
    project_draft: Option<(PathBuf, TagDraft)>,
    pending: Option<TagJob>,
    reload_queued: bool,
    loaded: bool,
}

#[derive(Debug, Default)]
pub struct TagData {
    pub tags: Tags,
    pub counts: BTreeMap<String, usize>,
    pub missing: Vec<String>,
}

impl TagData {
    fn load(path: &Path) -> Result<Self, TagError> {
        let tags = Tags::load(path)?;
        let counts = tags
            .counts()
            .into_iter()
            .map(|(name, count)| (name.to_owned(), count))
            .collect();
        let missing = tags
            .missing_projects()
            .into_iter()
            .map(str::to_owned)
            .collect();
        Ok(Self {
            tags,
            counts,
            missing,
        })
    }
}

#[derive(Debug, Clone)]
pub struct TagResult {
    data: Result<Arc<TagData>, String>,
    update_error: Option<String>,
}

#[derive(Clone)]
enum TagJob {
    Load,
    Change(TagChange),
}

#[derive(Clone)]
enum TagChange {
    Add(TagTarget, String, Option<Colour>),
    Assign(PathBuf, String),
    Remove(PathBuf, String),
    Rename(String, String),
    SetColour(String, Option<Colour>),
    Delete(String, usize),
    Forget(String),
}

impl TagChange {
    fn apply(&self, tags: &mut Tags, path: &Path) -> Result<(), TagError> {
        let project = match self {
            Self::Add(TagTarget::Project(project), ..)
            | Self::Assign(project, _)
            | Self::Remove(project, _) => Some(project),
            _ => None,
        };
        if let Some(project) = project {
            let metadata = std::fs::metadata(project).map_err(|source| TagError::Read {
                path: project.clone(),
                source,
            })?;
            if !metadata.is_dir() {
                return Err(TagError::NotWritable {
                    path: project.clone(),
                    message: "The project path is no longer a directory.".into(),
                });
            }
        }
        match self {
            Self::Add(target, name, colour) => {
                let name = tags.create(name, *colour)?;
                if let TagTarget::Project(project) = target {
                    tags.assign(project, &name)?;
                }
                Ok(())
            }
            Self::Assign(project, name) => {
                let name = tags
                    .find(name)
                    .ok_or_else(|| TagError::Unknown(name.clone()))?
                    .to_owned();
                tags.assign(project, &name)
            }
            Self::Remove(project, name) => tags.unassign(project, name),
            Self::Rename(old, new) => tags.rename(old, new),
            Self::SetColour(name, colour) => tags.set_colour(name, *colour),
            Self::Delete(name, confirmed_count) => {
                if tags.find(name) != Some(name.as_str())
                    || tags.counts().get(name.as_str()).copied() != Some(*confirmed_count)
                {
                    return Err(TagError::NotWritable {
                        path: path.to_owned(),
                        message:
                            "The tag or its project count changed. Review it and confirm again."
                                .into(),
                    });
                }
                tags.delete(name)
            }
            Self::Forget(project) => match Path::new(project).symlink_metadata() {
                Ok(_) => Err(TagError::NotWritable {
                    path: path.to_owned(),
                    message: format!("The project {project} is present again."),
                }),
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                {
                    tags.forget(project);
                    Ok(())
                }
                Err(source) => Err(TagError::Read {
                    path: PathBuf::from(project),
                    source,
                }),
            },
        }
    }
}

impl TagState {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        Self {
            load_error: path
                .is_none()
                .then(|| "No tags file location is available. Set XDG_CONFIG_HOME or HOME.".into()),
            path,
            ..Self::default()
        }
    }

    pub fn can_edit(&self) -> bool {
        self.loaded && self.load_error.is_none() && self.pending.is_none()
    }

    pub fn saving(&self) -> bool {
        matches!(self.pending, Some(TagJob::Change(_)))
    }

    pub fn loading(&self) -> bool {
        matches!(self.pending, Some(TagJob::Load))
    }

    pub fn project_draft(&self, project: &Path) -> Option<&TagDraft> {
        self.project_draft
            .as_ref()
            .filter(|(path, _)| path == project)
            .map(|(_, draft)| draft)
    }

    fn draft_mut(&mut self, target: TagTarget) -> &mut TagDraft {
        match target {
            TagTarget::Catalogue => &mut self.create,
            TagTarget::Project(project) => {
                if !self
                    .project_draft
                    .as_ref()
                    .is_some_and(|(path, _)| *path == project)
                {
                    self.project_draft = Some((project, TagDraft::default()));
                }
                &mut self.project_draft.as_mut().unwrap().1
            }
        }
    }

    fn start(&mut self, job: TagJob) -> Task<Message> {
        let Some(path) = self.path.clone() else {
            return Task::none();
        };
        self.pending = Some(job.clone());
        Task::perform(
            worker::run("project tags", move || {
                let update_error = match job {
                    TagJob::Load => None,
                    TagJob::Change(change) => tags::update(&path, |tags| change.apply(tags, &path))
                        .err()
                        .map(|error| error.to_string()),
                };
                TagResult {
                    data: TagData::load(&path)
                        .map(Arc::new)
                        .map_err(|error| error.to_string()),
                    update_error,
                }
            }),
            |result| Message::Tags(TagMessage::Finished(result)),
        )
    }
}

impl App {
    pub(super) fn reload_tags(&mut self) -> Task<Message> {
        if self.tag_state.pending.is_some() {
            self.tag_state.reload_queued = true;
            Task::none()
        } else {
            self.tag_state.start(TagJob::Load)
        }
    }

    fn tag_target_visible(&self, target: &TagTarget) -> bool {
        match target {
            TagTarget::Catalogue => self.tag_state.managing,
            TagTarget::Project(path) => self
                .visible_card_project()
                .is_some_and(|project| project.path == *path),
        }
    }

    pub(super) fn update_tags(&mut self, message: TagMessage) -> Task<Message> {
        use TagMessage as Msg;

        match message {
            Msg::Finished(result) => return self.finish_tags(result),
            Msg::Reload => return self.reload_tags(),
            Msg::Filter(name) if self.tag_state.data.tags.tags.contains_key(&name) => {
                if !self.filters.tags.remove(&name) {
                    self.filters.tags.insert(name);
                }
                return self.filters_changed();
            }
            _ if self.settings.is_some()
                || self.management.is_some()
                || self.close_warning.is_some() =>
            {
                return Task::none();
            }
            Msg::Open => {
                self.selection_changed();
                self.tag_state.managing = true;
                return Task::none();
            }
            Msg::Close => {
                self.tag_state.managing = false;
                self.tag_state.rename = None;
                self.tag_state.delete = None;
                return self.load_visible_hub();
            }
            Msg::EditProject(path) if !self.tag_state.managing => {
                if !self
                    .visible
                    .iter()
                    .any(|&index| self.projects()[index].path == path)
                {
                    return Task::none();
                }
                let select = self.update(Message::Select(path));
                let tab = self.update(Message::Tab(ProjectTab::Overview));
                return Task::batch([select, tab])
                    .chain(iced::widget::operation::focus(ADD_TAG_INPUT));
            }
            _ => {}
        }

        if !self.tag_state.can_edit() {
            return Task::none();
        }
        let managing = self.tag_state.managing;
        let change = match message {
            Msg::Name(target, value) if self.tag_target_visible(&target) => {
                self.tag_state.draft_mut(target).name = value;
                self.tag_state.update_error = None;
                return Task::none();
            }
            Msg::Colour(target, colour) if self.tag_target_visible(&target) => {
                self.tag_state.draft_mut(target).colour = colour;
                return Task::none();
            }
            Msg::Add(target) if self.tag_target_visible(&target) => {
                let draft = self.tag_state.draft_mut(target.clone());
                TagChange::Add(target, draft.name.clone(), draft.colour)
            }
            Msg::Assign(path, name)
                if self.tag_target_visible(&TagTarget::Project(path.clone())) =>
            {
                TagChange::Assign(path, name)
            }
            Msg::Remove(path, name)
                if self.tag_target_visible(&TagTarget::Project(path.clone())) =>
            {
                TagChange::Remove(path, name)
            }
            Msg::StartRename(name)
                if managing && self.tag_state.data.tags.tags.contains_key(&name) =>
            {
                self.tag_state.delete = None;
                self.tag_state.rename = Some((name.clone(), name));
                self.tag_state.update_error = None;
                return Task::none();
            }
            Msg::RenameName(value) if managing => {
                if let Some((_, draft)) = &mut self.tag_state.rename {
                    *draft = value;
                }
                self.tag_state.update_error = None;
                return Task::none();
            }
            Msg::Rename if managing => {
                let Some((old, new)) = &self.tag_state.rename else {
                    return Task::none();
                };
                TagChange::Rename(old.clone(), new.clone())
            }
            Msg::SetColour(name, colour) if managing => TagChange::SetColour(name, colour),
            Msg::AskDelete(name)
                if managing && self.tag_state.data.tags.tags.contains_key(&name) =>
            {
                self.tag_state.rename = None;
                self.tag_state.delete = Some((name.clone(), self.tag_state.data.counts[&name]));
                self.tag_state.update_error = None;
                return Task::none();
            }
            Msg::Delete if managing => {
                let Some((name, count)) = self.tag_state.delete.take() else {
                    return Task::none();
                };
                TagChange::Delete(name, count)
            }
            Msg::Forget(path) if managing && self.tag_state.data.missing.contains(&path) => {
                TagChange::Forget(path)
            }
            Msg::Cancel if managing => {
                self.tag_state.rename = None;
                self.tag_state.delete = None;
                return Task::none();
            }
            _ => return Task::none(),
        };
        self.tag_state.update_error = None;
        self.tag_state.start(TagJob::Change(change))
    }

    fn finish_tags(&mut self, result: Result<TagResult, String>) -> Task<Message> {
        let Some(job) = self.tag_state.pending.take() else {
            return Task::none();
        };
        let state = &mut self.tag_state;
        let mut rebuilt = Task::none();
        match result {
            Err(error) => match job {
                TagJob::Load => state.load_error = Some(error),
                TagJob::Change(_) => state.update_error = Some(error),
            },
            Ok(result) => {
                if let TagJob::Change(change) = job {
                    state.update_error = result.update_error;
                    if state.update_error.is_none() {
                        match change {
                            TagChange::Add(target, ..) => {
                                *state.draft_mut(target) = TagDraft::default()
                            }
                            TagChange::Assign(project, _) => {
                                *state.draft_mut(TagTarget::Project(project)) = TagDraft::default();
                            }
                            TagChange::Rename(old, new) => {
                                state.rename = None;
                                if self.filters.tags.remove(&old) {
                                    self.filters.tags.insert(new.trim().to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                match result.data {
                    Ok(data) => {
                        state.loaded = true;
                        if state.load_error.is_some() && state.update_error == state.load_error {
                            state.update_error = None;
                        }
                        state.load_error = None;
                        state.data = data;
                        let defined = &state.data.tags.tags;
                        state.delete = state
                            .delete
                            .take()
                            .filter(|(name, _)| defined.contains_key(name));
                        state.rename = state
                            .rename
                            .take()
                            .filter(|(name, _)| defined.contains_key(name));
                        let filtered = !self.filters.tags.is_empty();
                        self.filters.tags.retain(|name| defined.contains_key(name));
                        if filtered {
                            rebuilt = self.refresh_selection();
                        }
                    }
                    Err(error) => state.load_error = Some(error),
                }
            }
        }
        if std::mem::take(&mut self.tag_state.reload_queued) {
            Task::batch([rebuilt, self.reload_tags()])
        } else {
            rebuilt
        }
    }
}

#[cfg(test)]
mod tests;
