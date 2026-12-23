use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use forgebraid_core::{
    Config,
    agents::Agent,
    git::{self, ChangedFile},
    git_tools::{self, Change},
    review::{self, ReviewRecord, Target},
};

use super::{GitOutcome, Revision, display_error};

#[derive(Debug, Clone)]
pub enum Query {
    History,
    Patch(String),
    Branches,
    Worktrees,
    Stashes,
    Reviews,
    Report(String),
}

#[derive(Debug, Clone)]
pub enum Request {
    Change(Change),
    Review(Agent, Target, String),
}

impl Request {
    pub fn needs_files(&self) -> bool {
        matches!(
            self,
            Self::Review(_, Target::Uncommitted, _) | Self::Change(Change::SaveStash(_))
        )
    }
}

#[derive(Debug, Clone)]
pub struct Confirmation {
    pub files: Option<Arc<[ChangedFile]>>,
    pub request: Request,
    pub revision: Revision,
    pub work: bool,
}

#[derive(Debug)]
pub enum View {
    History(Vec<git_tools::Entry>),
    Patch(String, String),
    Branches(Vec<git_tools::Branch>),
    Worktrees(Vec<git_tools::Worktree>),
    Stashes(Vec<git_tools::Entry>),
    Reviews(Vec<ReviewRecord>),
    Report(ReviewRecord, String),
}

#[derive(Default)]
pub struct State {
    pub view: Option<Arc<View>>,
    pub branch: String,
    pub stash: String,
    pub reviewer: Option<Agent>,
    pub series: String,
}

fn history(path: &Path) -> Result<Vec<ReviewRecord>, String> {
    let store = Config::state_dir()
        .ok_or("Cannot find review folder.")?
        .join("reviews");
    let dir = forgebraid_core::canonicalize(path).map_err(display_error)?;
    Ok(review::history(&store, &dir))
}

fn report(record: ReviewRecord) -> Result<View, String> {
    let store = Config::state_dir()
        .ok_or("Cannot find review folder.")?
        .join("reviews");
    if record.id.is_empty()
        || !record
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid review ID.".into());
    }
    let file = review::store_for(&store, &record.project).join(format!("{}.md", record.id));
    if file != record.report || !file.symlink_metadata().map_err(display_error)?.is_file() {
        return Err("Review file is unavailable.".into());
    }
    let mut bytes = Vec::new();
    const LIMIT: u64 = 128 * 1024;
    std::fs::File::open(file)
        .map_err(display_error)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(display_error)?;
    let mut text = display_error(String::from_utf8_lossy(&bytes));
    if bytes.len() as u64 > LIMIT {
        text.push_str("\n… Preview truncated. See the full report on disk.");
    }
    Ok(View::Report(record, text))
}

pub fn read(path: &Path, query: Query) -> Result<GitOutcome, String> {
    let view = match query {
        Query::History => View::History(git_tools::history(path).map_err(display_error)?),
        Query::Branches => View::Branches(git_tools::branches(path).map_err(display_error)?),
        Query::Worktrees => View::Worktrees(git_tools::worktrees(path).map_err(display_error)?),
        Query::Stashes => View::Stashes(git_tools::stashes(path).map_err(display_error)?),
        Query::Patch(id) => {
            let patch = git_tools::patch(path, &id).map_err(display_error)?;
            View::Patch(id, patch)
        }
        Query::Reviews => View::Reviews(history(path)?),
        Query::Report(id) => report(
            history(path)?
                .into_iter()
                .find(|r| r.id == id)
                .ok_or("Review no longer exists.")?,
        )?,
    };
    Ok(GitOutcome::Tool(Arc::new(view)))
}

pub fn execute(path: &Path, config: &Config, action: Confirmation) -> Result<GitOutcome, String> {
    action.revision.check(path)?;
    if let Some(expected) = action.files
        && git::changed_files(path).map_err(display_error)?.as_slice() != expected.as_ref()
    {
        return Err("The file list changed. Refresh and review the current changes.".into());
    }
    match action.request {
        Request::Change(change) => {
            git_tools::apply(path, config, &change, action.work).map_err(display_error)?;
            let message = match change {
                Change::NewBranch(_) | Change::Switch { .. } => "Branch switched.",
                Change::ApplyStash(_) => "Stash applied and kept.",
                Change::SaveStash(_) => "Tracked changes stashed.",
                Change::Lock { locked: true, .. } => "Worktree protected from pruning.",
                Change::Lock { locked: false, .. } => "Worktree unlocked.",
            };
            Ok(GitOutcome::Done(message.into()))
        }
        Request::Review(reviewer, target, series) => {
            let store = Config::state_dir()
                .ok_or("Cannot find review folder.")?
                .join("reviews");
            let request = review::ReviewRequest {
                project: path.to_owned(),
                reviewer,
                target,
                series: (!series.trim().is_empty()).then(|| series.trim().to_owned()),
                program: None,
                store,
                confirm_work: action.work,
                allow_extra_cycle: false,
            };
            let record = review::run(&request, config).map_err(display_error)?;
            Ok(GitOutcome::Tool(Arc::new(report(record)?)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_actions::{Confirmation as Prompt, ConfirmationAction};
    use std::time::{Duration, Instant};

    #[test]
    fn reviewer_requires_a_fresh_deliberate_confirmation() {
        let now = Instant::now();
        let action = Confirmation {
            files: Some(Arc::from([])),
            request: Request::Review(Agent::Codex, Target::Uncommitted, String::new()),
            revision: Revision {
                branch: Some("main".into()),
                head: Some("abc".into()),
            },
            work: true,
        };
        let prompt = Prompt::new(1, ConfirmationAction::Tool(Box::new(action)), now);
        assert!(!prompt.accepts(1, now));
        assert!(!prompt.accepts(2, now + Duration::from_secs(1)));
        assert!(prompt.accepts(1, now + Duration::from_secs(1)));
        assert!(matches!(
            prompt.into_git_action(),
            crate::project_actions::GitAction::ConfirmedTool(..)
        ));
    }
}
