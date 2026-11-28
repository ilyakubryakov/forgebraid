use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use forgebraid_core::FileIdentity;
use forgebraid_core::references::Report;
use forgebraid_core::remove::RemovePlan;

use crate::management::ProcessCheck;
use crate::project_actions::prompt_ready;

#[derive(Debug, Clone)]
pub enum Message {
    Plan,
    Planned(Result<Arc<Review>, String>),
    AcceptProcessCheck(bool),
    ConfirmWork(bool),
    Trash,
    Finished(Result<Outcome, String>),
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Removed,
    ReviewAgain(Arc<Review>),
}

#[derive(Debug)]
pub struct Review {
    pub plan: RemovePlan,
    pub references: Report,
    pub identity: Option<FileIdentity>,
}

impl Review {
    pub fn matches(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.plan.path == other.plan.path
            && self.plan.blockers == other.plan.blockers
            && self.plan.warnings == other.plan.warnings
            && self.plan.work == other.plan.work
            && self.plan.partial_process_check == other.plan.partial_process_check
            && self.references.references == other.references.references
            && self.references.unreadable == other.references.unreadable
            && self.references.skipped_large == other.references.skipped_large
    }
}

pub struct Dialog {
    pub path: PathBuf,
    pub planning: bool,
    pub removing: bool,
    pub review: Option<Arc<Review>>,
    pub process_check: Option<ProcessCheck>,
    pub confirmed_work: bool,
    pub error: Option<String>,
    pub changed: bool,
    shown: Option<Instant>,
}

impl Dialog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            planning: false,
            removing: false,
            review: None,
            process_check: None,
            confirmed_work: false,
            error: None,
            changed: false,
            shown: None,
        }
    }

    pub fn reset_confirmation(&mut self) {
        self.confirmed_work = false;
        self.process_check = None;
        self.shown = None;
    }

    pub fn show(&mut self, review: Arc<Review>, changed: bool, now: Instant) {
        self.reset_confirmation();
        self.process_check = review.plan.partial_process_check.map(ProcessCheck::new);
        self.review = Some(review);
        self.shown = Some(now);
        self.changed = changed;
    }

    pub fn idle(&self) -> bool {
        !self.planning && !self.removing
    }

    pub fn can_remove(&self) -> bool {
        self.idle()
            && self.review.as_ref().is_some_and(|review| {
                review.plan.path == self.path
                    && review.plan.blockers.is_empty()
                    && (!review.plan.work || self.confirmed_work)
            })
            && self
                .process_check
                .as_ref()
                .is_none_or(|check| check.accepted)
    }

    pub fn ready(&self, now: Instant) -> bool {
        self.can_remove() && self.shown.is_some_and(|shown| prompt_ready(shown, now))
    }
}
