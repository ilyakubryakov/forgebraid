use forgebraid_core::textfile::{self, MAX_SIZE, TextError, TextFile};

use super::*;

#[derive(Debug, Clone)]
pub enum FileMessage {
    Open(PathBuf),
    Edit(text_editor::Action),
    CheckDraft(Instant),
    Save,
    SaveCopy,
    Compare,
    CompareEdit(text_editor::Action),
    CloseCompare,
    Revert,
    External,
    ConfirmExternal,
    CancelExternal,
    Close,
    KeepEditing,
    Discard,
    Loaded(u64, Result<Arc<TextFile>, FileError>),
    Saved(
        u64,
        Result<Arc<TextFile>, FileError>,
        Option<Result<Box<Config>, String>>,
    ),
    CopySaved(u64, Result<PathBuf, FileError>),
    Compared(u64, Result<Arc<TextFile>, FileError>),
    ExternalOpened(u64, Result<(), String>),
}

#[derive(Debug, Clone)]
pub enum FileError {
    Changed(String),
    External(String),
    Other(String),
}

impl From<TextError> for FileError {
    fn from(error: TextError) -> Self {
        let message = display_error(&error);
        match error {
            TextError::Changed(_) => Self::Changed(message),
            TextError::TooLarge { .. } | TextError::NotText(_) | TextError::MixedLineEndings(_) => {
                Self::External(message)
            }
            _ => Self::Other(message),
        }
    }
}

impl FileError {
    fn message(self) -> String {
        match self {
            Self::Changed(message) | Self::External(message) | Self::Other(message) => message,
        }
    }
}

fn open_text_file(path: &Path, allow_create: bool) -> Result<Arc<TextFile>, FileError> {
    let require_existing = || match path.try_exists() {
        Ok(true) => Ok(()),
        Ok(false) => Err(FileError::Other(format!(
            "{} is missing from disk.",
            path.display()
        ))),
        Err(error) => Err(TextError::Read {
            path: path.to_owned(),
            source: error,
        }
        .into()),
    };
    if !allow_create {
        require_existing()?;
    }
    let file = textfile::open(path)?;
    if !allow_create && file.text.is_empty() {
        require_existing()?;
    }
    // A CRLF pair still present after opening contains a literal carriage return.
    if !file.read_only
        && file.line_ending == textfile::LineEnding::CrLf
        && file.text.contains("\r\n")
    {
        return Err(FileError::External(format!(
            "{} has extra carriage returns before line endings",
            path.display()
        )));
    }
    Ok(Arc::new(file))
}

pub enum EditorDestination {
    Close,
    Navigate(Box<Message>),
    Reload,
    Window(window::Id, bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilePending {
    Idle,
    Loading,
    Comparing,
    Saving,
}

pub struct FileEditor {
    pub path: PathBuf,
    pub file: Option<Arc<TextFile>>,
    pub content: text_editor::Content,
    pub dirty: bool,
    pub(super) last_edit: Option<Instant>,
    pub(super) project_path: Option<PathBuf>,
    pub pending: FilePending,
    pub changed_on_disk: bool,
    pub conflict_detail: Option<String>,
    pub saved_copy: Option<PathBuf>,
    copied_draft: Option<String>,
    pub comparison: Option<text_editor::Content>,
    pub discard: Option<EditorDestination>,
    pub error: Option<String>,
    pub external_notice: Option<String>,
    pub opening_external: bool,
    pub confirm_external: bool,
    work_project: bool,
    return_to_settings: bool,
}

impl FileEditor {
    pub fn can_save(&self) -> bool {
        self.dirty
            && self.pending == FilePending::Idle
            && !self.changed_on_disk
            && self.discard.is_none()
            && self.file.as_ref().is_some_and(|file| !file.read_only)
    }

    pub fn can_resolve_conflict(&self) -> bool {
        self.changed_on_disk
            && self.pending == FilePending::Idle
            && self.discard.is_none()
            && !self.opening_external
    }

    pub fn can_save_copy(&self) -> bool {
        self.can_resolve_conflict() && self.saved_copy.is_none()
    }

    fn modified(&mut self) -> bool {
        if self.last_edit.take().is_some() {
            let text = self.content.text().replace("\r\n", "\n");
            self.dirty = self
                .file
                .as_ref()
                .is_some_and(|file| file.is_modified(&text));
            if self.copied_draft.as_ref().is_some_and(|copy| copy != &text) {
                self.copied_draft = None;
                self.saved_copy = None;
            }
        }
        self.dirty
    }
}

impl App {
    pub(super) fn saving_file(&self) -> bool {
        self.file_editor
            .as_ref()
            .is_some_and(|editor| editor.pending == FilePending::Saving)
    }

    pub(super) fn editor_navigation(&mut self, message: Message) -> Task<Message> {
        if self.saving_file() || self.close_warning.is_some() {
            return Task::none();
        }
        let target = EditorDestination::Navigate(Box::new(message));
        self.leave_or_confirm_editor(target)
    }

    pub(super) fn confirm_editor_close(
        &mut self,
        id: window::Id,
        operations_confirmed: bool,
    ) -> bool {
        if let Some(editor) = &mut self.file_editor
            && editor.pending != FilePending::Saving
            && editor.modified()
        {
            editor.discard = Some(EditorDestination::Window(id, operations_confirmed));
            return true;
        }
        false
    }

    fn leave_or_confirm_editor(&mut self, target: EditorDestination) -> Task<Message> {
        let Some(editor) = &mut self.file_editor else {
            return Task::none();
        };
        if editor.pending == FilePending::Saving || editor.discard.is_some() {
            return Task::none();
        }
        if editor.modified() {
            editor.discard = Some(target);
            return Task::none();
        }
        self.finish_editor_navigation(target)
    }

    fn finish_editor_navigation(&mut self, target: EditorDestination) -> Task<Message> {
        if matches!(target, EditorDestination::Reload) {
            return self.load_file();
        }
        let editor = self.file_editor.take();
        self.file_revision += 1;
        let selection = self.refresh_selection();
        let navigation = match target {
            EditorDestination::Close => {
                if editor.is_some_and(|editor| editor.return_to_settings) {
                    self.update_settings(SettingsMessage::Open)
                } else {
                    Task::none()
                }
            }
            EditorDestination::Navigate(message) => self.update(*message),
            EditorDestination::Window(id, true) => window::close(id),
            EditorDestination::Window(id, false) => self.request_close(id),
            EditorDestination::Reload => unreachable!(),
        };
        Task::batch([selection, navigation])
    }

    pub(super) fn open_file(&mut self, path: PathBuf, return_to_settings: bool) -> Task<Message> {
        let work_project = !return_to_settings
            && self
                .selected()
                .is_some_and(|project| ProjectKind::of(project) == ProjectKind::Work);
        let project_path = self.selected().map(|project| project.path.clone());
        self.selection_changed();
        self.file_editor = Some(FileEditor {
            path,
            file: None,
            content: text_editor::Content::new(),
            dirty: false,
            last_edit: None,
            project_path,
            pending: FilePending::Idle,
            changed_on_disk: false,
            conflict_detail: None,
            saved_copy: None,
            copied_draft: None,
            comparison: None,
            discard: None,
            error: None,
            external_notice: None,
            opening_external: false,
            confirm_external: false,
            work_project,
            return_to_settings,
        });
        self.load_file()
    }

    fn load_file(&mut self) -> Task<Message> {
        let Some(editor) = &mut self.file_editor else {
            return Task::none();
        };
        if editor.pending != FilePending::Idle || editor.opening_external {
            return Task::none();
        }
        editor.pending = FilePending::Loading;
        editor.error = None;
        editor.external_notice = None;
        editor.confirm_external = false;
        editor.comparison = None;
        self.file_revision += 1;
        let revision = self.file_revision;
        let path = editor.path.clone();
        let allow_create = editor.return_to_settings;
        Task::perform(
            worker::run("open text file", move || {
                open_text_file(&path, allow_create)
            }),
            move |result| {
                Message::File(FileMessage::Loaded(
                    revision,
                    result.map_err(FileError::Other).and_then(|result| result),
                ))
            },
        )
    }

    pub(super) fn update_file(&mut self, message: FileMessage) -> Task<Message> {
        if let FileMessage::Open(path) = message {
            if self.settings.is_some()
                || self.management.is_some()
                || self.tag_state.managing
                || self.close_warning.is_some()
            {
                return Task::none();
            }
            return if self
                .file_editor
                .as_ref()
                .is_some_and(|editor| editor.path == path)
            {
                Task::none()
            } else if self.file_editor.is_some() {
                self.editor_navigation(Message::File(FileMessage::Open(path)))
            } else {
                self.open_file(path, false)
            };
        }
        let Some(editor) = &mut self.file_editor else {
            return Task::none();
        };
        match message {
            FileMessage::Edit(action) => {
                let editing = action.is_edit();
                if editor.pending == FilePending::Idle
                    && editor.discard.is_none()
                    && self.close_warning.is_none()
                    && let Some(file) = &editor.file
                    && (!editing || !file.read_only)
                {
                    editor.content.perform(action);
                    if editing {
                        editor.dirty = true;
                        editor.last_edit = Some(Instant::now());
                    }
                }
            }
            FileMessage::CheckDraft(now)
                if editor.pending == FilePending::Idle
                    && editor.last_edit.is_some_and(|last| {
                        now.saturating_duration_since(last) >= Duration::from_millis(250)
                    }) =>
            {
                editor.modified();
            }
            FileMessage::Save if self.close_warning.is_none() => return self.save_file(),
            FileMessage::SaveCopy if self.close_warning.is_none() => {
                editor.modified();
                if editor.can_save_copy() {
                    return self.save_file_copy();
                }
            }
            FileMessage::Compare if editor.can_resolve_conflict() => {
                editor.pending = FilePending::Comparing;
                editor.error = None;
                let revision = self.file_revision;
                let path = editor.path.clone();
                return Task::perform(
                    worker::run("compare text file", move || open_text_file(&path, false)),
                    move |result| {
                        Message::File(FileMessage::Compared(
                            revision,
                            result.map_err(FileError::Other).and_then(|result| result),
                        ))
                    },
                );
            }
            FileMessage::CompareEdit(action) if !action.is_edit() && editor.discard.is_none() => {
                if let Some(content) = &mut editor.comparison {
                    content.perform(action);
                }
            }
            FileMessage::CloseCompare => editor.comparison = None,
            FileMessage::Revert
                if editor.pending == FilePending::Idle && !editor.opening_external =>
            {
                return self.leave_or_confirm_editor(EditorDestination::Reload);
            }
            FileMessage::Close if self.close_warning.is_none() => {
                return self.leave_or_confirm_editor(EditorDestination::Close);
            }
            FileMessage::External
                if editor.pending == FilePending::Idle && editor.discard.is_none() =>
            {
                return self.request_external_file();
            }
            FileMessage::ConfirmExternal if editor.confirm_external => {
                editor.confirm_external = false;
                return self.open_external_file();
            }
            FileMessage::CancelExternal => editor.confirm_external = false,
            FileMessage::KeepEditing => editor.discard = None,
            FileMessage::Discard => {
                if let Some(target) = editor.discard.take() {
                    return self.finish_editor_navigation(target);
                }
            }
            FileMessage::Loaded(revision, result) if revision == self.file_revision => {
                editor.pending = FilePending::Idle;
                let (file, external_notice) = match result {
                    Ok(file) => (Some(file), None),
                    Err(FileError::External(message)) => (None, Some(message)),
                    Err(FileError::Changed(message) | FileError::Other(message)) => {
                        editor.error = Some(message);
                        return Task::none();
                    }
                };
                editor.content =
                    text_editor::Content::with_text(file.as_ref().map_or("", |file| &file.text));
                editor.file = file;
                editor.external_notice = external_notice;
                editor.dirty = false;
                editor.last_edit = None;
                editor.changed_on_disk = false;
                editor.conflict_detail = None;
                editor.saved_copy = None;
                editor.copied_draft = None;
                if let Some(target) = editor.discard.take() {
                    return self.finish_editor_navigation(target);
                }
                if editor.external_notice.is_some() {
                    return self.request_external_file();
                }
            }
            FileMessage::Compared(revision, result) if revision == self.file_revision => {
                editor.pending = FilePending::Idle;
                match result {
                    Ok(file) => {
                        editor.comparison = Some(text_editor::Content::with_text(&file.text));
                    }
                    Err(error) => editor.error = Some(error.message()),
                }
            }
            FileMessage::CopySaved(revision, result) if revision == self.file_revision => {
                editor.pending = FilePending::Idle;
                match result {
                    Ok(path) => {
                        editor.saved_copy = Some(path);
                        editor.copied_draft = Some(editor.content.text().replace("\r\n", "\n"));
                    }
                    Err(error) => editor.error = Some(error.message()),
                }
            }
            FileMessage::Saved(revision, result, config) if revision == self.file_revision => {
                editor.pending = FilePending::Idle;
                match result {
                    Ok(file) => {
                        editor.file = Some(file);
                        editor.dirty = false;
                        editor.last_edit = None;
                        editor.changed_on_disk = false;
                        editor.conflict_detail = None;
                        if let Some(config) = config {
                            match config {
                                Ok(config) => return self.apply_config(*config),
                                Err(error) => {
                                    editor.error = Some(format!(
                                        "Config saved, but ForgeBraid could not load it: {error}"
                                    ))
                                }
                            }
                        }
                    }
                    Err(FileError::Changed(message)) => {
                        editor.error = None;
                        editor.changed_on_disk = true;
                        editor.external_notice = None;
                        editor.conflict_detail = Some(message);
                    }
                    Err(FileError::External(message) | FileError::Other(message)) => {
                        editor.error = Some(message)
                    }
                }
            }
            FileMessage::ExternalOpened(revision, result) if revision == self.file_revision => {
                editor.opening_external = false;
                match result {
                    Ok(()) if editor.external_notice.is_some() => {
                        let notice = editor.external_notice.take().unwrap_or_default();
                        editor.external_notice =
                            Some(format!("{notice}. Opened in the external editor."));
                    }
                    Ok(()) => {}
                    Err(error) => editor.error = Some(error),
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn save_file(&mut self) -> Task<Message> {
        let Some(editor) = self.file_editor.as_mut().filter(|editor| editor.can_save()) else {
            return Task::none();
        };
        let Some(file) = editor.file.clone() else {
            return Task::none();
        };
        let text = editor.content.text().replace("\r\n", "\n");
        if !file.is_modified(&text) {
            editor.dirty = false;
            editor.last_edit = None;
            return Task::none();
        }
        let bytes = text.len()
            + if file.line_ending == textfile::LineEnding::CrLf {
                text.bytes().filter(|&byte| byte == b'\n').count()
            } else {
                0
            };
        if bytes as u64 > MAX_SIZE {
            editor.error =
                Some("The edited file exceeds the built-in editor's 2 MiB limit.".into());
            return Task::none();
        }
        editor.pending = FilePending::Saving;
        editor.error = None;
        let is_config = self
            .args
            .config
            .as_ref()
            .or(self.args.default_config.as_ref())
            == Some(&editor.path);
        let args = self.args.clone();
        let revision = self.file_revision;
        Task::perform(
            worker::run("save text file", move || {
                let result = (|| {
                    if is_config && let Some(parent) = file.path.parent() {
                        std::fs::create_dir_all(parent).map_err(|error| {
                            FileError::Other(format!(
                                "Could not create {}: {error}",
                                parent.display()
                            ))
                        })?;
                    }
                    textfile::save(&file, &text)
                        .map(Arc::new)
                        .map_err(FileError::from)
                })();
                let config = (is_config && result.is_ok())
                    .then(|| load_config(&args).map(Box::new).map_err(display_error));
                (result, config)
            }),
            move |result| {
                let (result, config) =
                    result.unwrap_or_else(|error| (Err(FileError::Other(error)), None));
                Message::File(FileMessage::Saved(revision, result, config))
            },
        )
    }

    fn save_file_copy(&mut self) -> Task<Message> {
        let Some(editor) = &mut self.file_editor else {
            return Task::none();
        };
        let Some(file) = editor.file.clone() else {
            return Task::none();
        };
        let Some(folder) = self.conflict_dir.clone() else {
            editor.error =
                Some("No state folder to keep a copy in: set XDG_STATE_HOME or HOME.".into());
            return Task::none();
        };
        let text = editor.content.text().replace("\r\n", "\n");
        editor.pending = FilePending::Saving;
        editor.error = None;
        let revision = self.file_revision;
        Task::perform(
            worker::run("save text copy", move || {
                textfile::save_copy(&file, &text, &folder).map_err(FileError::from)
            }),
            move |result| {
                Message::File(FileMessage::CopySaved(
                    revision,
                    result.map_err(FileError::Other).and_then(|result| result),
                ))
            },
        )
    }

    fn request_external_file(&mut self) -> Task<Message> {
        if let Some(editor) = &mut self.file_editor
            && editor.work_project
        {
            editor.confirm_external = true;
            return Task::none();
        }
        self.open_external_file()
    }

    fn open_external_file(&mut self) -> Task<Message> {
        let Some(editor) = &mut self.file_editor else {
            return Task::none();
        };
        if editor.opening_external {
            return Task::none();
        }
        editor.opening_external = true;
        editor.error = None;
        let revision = self.file_revision;
        let path = editor.path.clone();
        let args = self.args.clone();
        let snapshot = self.snapshot.clone();
        Task::perform(
            worker::run("open external editor", move || {
                let config = load_config(&args).unwrap_or_else(|_| {
                    snapshot
                        .map(|snapshot| snapshot.config.clone())
                        .unwrap_or_default()
                });
                project_actions::open(&path, OpenAction::Editor, &config).map_err(|error| {
                    match error {
                        project_actions::OpenError::EditorNotConfigured => {
                            "Choose an external editor in Settings or set $VISUAL/$EDITOR.".into()
                        }
                        project_actions::OpenError::Other(error) => error,
                    }
                })
            }),
            move |result| {
                Message::File(FileMessage::ExternalOpened(
                    revision,
                    result.and_then(|result| result),
                ))
            },
        )
    }
}
