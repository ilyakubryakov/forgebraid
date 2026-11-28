use super::*;

use std::fs;
use std::io::ErrorKind;

use forgebraid_core::create::{self, InitAgents, Plan};
use forgebraid_core::git;
use forgebraid_core::remote::Ownership;

#[derive(Debug, Clone)]
pub enum InitMessage {
    Open(PathBuf),
    Toggle(Agent, bool),
    Planned(u64, Result<Arc<InitPreview>, String>),
    Confirm(u64),
    ConfirmWork(u64),
    Finished(u64, Result<(), String>),
    ReviewAgain,
    Cancel,
}

#[derive(Debug)]
pub struct InitPreview {
    pub plan: Plan,
    pub extends_gitignore: bool,
    work: bool,
}

#[derive(Debug)]
pub enum InitPhase {
    Choosing,
    Planning,
    Review(Arc<InitPreview>, Option<Instant>),
    Writing,
}

pub struct InitDialog {
    pub path: PathBuf,
    pub name: String,
    pub agents: Vec<Agent>,
    pub work: bool,
    pub id: u64,
    pub phase: InitPhase,
    pub error: Option<String>,
}

impl App {
    pub fn can_initialize_agents(&self, path: &Path) -> bool {
        !self.scanning
            && self.without_agents(path)
            && self.activity(path).git_busy.is_none()
            && !self.activity(path).hub.loading
            && !self.activity(path).opening
    }

    pub(super) fn initializing_agents(&self) -> bool {
        self.init_dialog
            .as_ref()
            .is_some_and(|dialog| matches!(dialog.phase, InitPhase::Writing))
    }

    pub(super) fn update_init_agents(&mut self, message: InitMessage) -> Task<Message> {
        match message {
            InitMessage::Open(path) => {
                if self.init_dialog.is_none()
                    && self.can_initialize_agents(&path)
                    && let Some(project) = self.visible_card_project().filter(|p| p.path == path)
                {
                    self.init_dialog = Some(InitDialog {
                        name: catalogue::name(project).into_owned(),
                        work: ProjectKind::of(project) == ProjectKind::Work,
                        path,
                        agents: vec![Agent::ClaudeCode, Agent::Codex],
                        id: 0,
                        phase: InitPhase::Choosing,
                        error: None,
                    });
                    return self.plan_init_agents();
                }
            }
            InitMessage::Toggle(agent, enabled) => {
                if let Some(dialog) = &mut self.init_dialog
                    && !matches!(dialog.phase, InitPhase::Writing)
                {
                    if enabled == dialog.agents.contains(&agent) {
                        return Task::none();
                    }
                    if enabled {
                        dialog.agents.push(agent);
                    } else {
                        dialog.agents.retain(|item| *item != agent);
                    }
                    return self.plan_init_agents();
                }
            }
            InitMessage::Planned(id, result) => {
                if let Some(dialog) = &mut self.init_dialog
                    && dialog.id == id
                    && matches!(dialog.phase, InitPhase::Planning)
                {
                    match result {
                        Ok(preview) => {
                            dialog.work |= preview.work;
                            dialog.phase = InitPhase::Review(preview, None);
                        }
                        Err(error) => {
                            dialog.phase = InitPhase::Choosing;
                            dialog.error = Some(display_error(error));
                        }
                    }
                }
            }
            InitMessage::Confirm(id) | InitMessage::ConfirmWork(id) => {
                if self.close_warning.is_none() {
                    return self
                        .confirm_init_agents(id, matches!(message, InitMessage::ConfirmWork(_)));
                }
            }
            InitMessage::Finished(id, result) => {
                if let Some(dialog) = &mut self.init_dialog
                    && dialog.id == id
                    && matches!(dialog.phase, InitPhase::Writing)
                {
                    if let Some(activity) = self.activity.get_mut(&dialog.path) {
                        activity.hub.report = None;
                    }
                    match result {
                        Ok(()) => self.init_dialog = None,
                        Err(error) => {
                            dialog.phase = InitPhase::Choosing;
                            dialog.error = Some(display_error(error));
                        }
                    }
                    return self.rescan_catalogue();
                }
            }
            InitMessage::ReviewAgain => {
                if self.init_dialog.as_ref().is_some_and(|dialog| {
                    matches!(dialog.phase, InitPhase::Choosing) && dialog.error.is_some()
                }) {
                    return self.plan_init_agents();
                }
            }
            InitMessage::Cancel if !self.initializing_agents() => {
                self.init_dialog = None;
                return self.load_visible_hub();
            }
            InitMessage::Cancel => {}
        }
        Task::none()
    }

    fn plan_init_agents(&mut self) -> Task<Message> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Task::none();
        };
        let id = self.confirmation_id();
        let Some(dialog) = &mut self.init_dialog else {
            return Task::none();
        };
        dialog.id = id;
        dialog.error = None;
        if dialog.agents.is_empty() {
            dialog.phase = InitPhase::Choosing;
            return Task::none();
        }
        dialog.phase = InitPhase::Planning;
        let request = dialog.request(self.agent_homes.as_ref());
        Task::perform(
            worker::run("plan agent initialization", move || {
                preview(&request, &snapshot).map(Arc::new)
            }),
            move |result| {
                Message::InitAgents(InitMessage::Planned(id, result.and_then(|result| result)))
            },
        )
    }

    fn confirm_init_agents(&mut self, id: u64, confirmed_work: bool) -> Task<Message> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Task::none();
        };
        let Some(dialog) = self.init_dialog.as_mut().filter(|dialog| dialog.id == id) else {
            return Task::none();
        };
        let InitPhase::Review(preview, shown) = &mut dialog.phase else {
            return Task::none();
        };
        let now = Instant::now();
        match (dialog.work, confirmed_work, *shown) {
            (false, false, None) => {}
            (true, false, None) => {
                *shown = Some(now);
                return Task::none();
            }
            (true, true, Some(shown)) if project_actions::prompt_ready(shown, now) => {}
            _ => return Task::none(),
        }
        let reviewed = Arc::clone(preview);
        let request = dialog.request(self.agent_homes.as_ref());
        dialog.phase = InitPhase::Writing;
        Task::perform(
            worker::run("initialize AI agents", move || {
                initialize(&request, &reviewed, &snapshot, confirmed_work)
            }),
            move |result| {
                Message::InitAgents(InitMessage::Finished(id, result.and_then(|result| result)))
            },
        )
    }
}

impl InitDialog {
    fn request(&self, homes: Option<&AgentHomes>) -> InitAgents {
        InitAgents {
            dir: self.path.clone(),
            agents: self.agents.clone(),
            claude_home: homes.map(|homes| homes.claude.clone()),
        }
    }
}

fn preview(request: &InitAgents, snapshot: &Snapshot) -> Result<InitPreview, String> {
    let work = in_work_checkout(&request.dir, snapshot);
    let actual = forgebraid_core::canonicalize(&request.dir).map_err(|error| error.to_string())?;
    if actual != request.dir {
        return Err("The project path has changed. Refresh the catalogue and try again.".into());
    }
    let gitignore = request.dir.join(".gitignore");
    let existing_gitignore = match fs::symlink_metadata(&gitignore) {
        Ok(metadata) if metadata.is_file() => {
            fs::read_to_string(&gitignore)
                .map_err(|error| format!("{}: {error}", gitignore.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.nlink() != 1 {
                    return Err("The project's .gitignore has multiple hard links.".into());
                }
            }
            true
        }
        Ok(_) => return Err("The project's .gitignore must be a regular file.".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(format!("{}: {error}", gitignore.display())),
    };
    let plan = create::init_agents_plan(request).map_err(|error| error.to_string())?;
    Ok(InitPreview {
        extends_gitignore: existing_gitignore && plan.files.contains(&gitignore),
        work,
        plan,
    })
}

fn initialize(
    request: &InitAgents,
    reviewed: &InitPreview,
    snapshot: &Snapshot,
    confirmed_work: bool,
) -> Result<(), String> {
    let current = preview(request, snapshot)?;
    if !confirmed_work && current.work {
        return Err("The project is in a work repository. Review and confirm the work repository warning before writing.".into());
    }
    if current.extends_gitignore != reviewed.extends_gitignore
        || current.plan.files != reviewed.plan.files
        || current.plan.folders != reviewed.plan.folders
        || current.plan.kept != reviewed.plan.kept
    {
        return Err(
            "The initialization plan has changed. Review the plan again before writing.".into(),
        );
    }
    create::init_agents(request)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn in_work_checkout(dir: &Path, snapshot: &Snapshot) -> bool {
    dir.ancestors()
        .take_while(|path| path.starts_with(&snapshot.catalogue.root))
        .find(|path| git::checkout_kind(path).is_some())
        .is_some_and(|checkout| checkout_has_work_remotes(checkout, &snapshot.config))
}

pub(super) fn checkout_has_work_remotes(checkout: &Path, config: &Config) -> bool {
    git::remotes(checkout).map_or(true, |remotes| {
        remotes
            .iter()
            .flat_map(git::Remote::locations)
            .any(|location| config.ownership(location) == Ownership::Work)
    })
}

#[cfg(test)]
mod tests;
