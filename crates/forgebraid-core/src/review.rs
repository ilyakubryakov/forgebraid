use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::config::Config;
use crate::git;
use crate::remote::Ownership;

pub const MAX_CYCLES: u32 = 3;
const REVIEW_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    Commit(String),
    Uncommitted,
    Base(String),
}

impl Target {
    pub fn describe(&self) -> String {
        match self {
            Target::Commit(sha) => format!("commit {sha}"),
            Target::Uncommitted => "uncommitted changes".into(),
            Target::Base(branch) => format!("changes against {branch}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewRequest {
    pub project: PathBuf,
    pub reviewer: Agent,
    pub target: Target,
    pub series: Option<String>,
    pub program: Option<PathBuf>,
    pub store: PathBuf,
    pub confirm_work: bool,
    pub allow_extra_cycle: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRecord {
    pub id: String,
    pub project: PathBuf,
    pub reviewer: Agent,
    pub target: Target,
    pub series: String,
    pub cycle: u32,
    pub head: Option<String>,
    pub started: u64,
    pub finished: u64,
    pub outcome: Outcome,
    pub report: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("{0} is a work project: its code would go to an external agent; confirm explicitly")]
    WorkNeedsConfirmation(PathBuf),
    #[error(
        "{series} already had {cycles} review cycles; fix the findings and start a new series, or allow one more"
    )]
    TooManyCycles { series: String, cycles: u32 },
    #[error("invalid commit {0:?}")]
    InvalidCommit(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(#[from] git::GitError),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ReviewError + '_ {
    move |source| ReviewError::Io {
        path: path.to_owned(),
        source,
    }
}

pub fn prompt(target: &Target) -> String {
    let what = match target {
        Target::Commit(sha) => format!("the changes of commit {sha} (see `git show {sha}`)"),
        Target::Uncommitted => {
            "the uncommitted changes (see `git diff HEAD` and untracked files)".into()
        }
        Target::Base(branch) => {
            format!("the changes against {branch} (see `git diff {branch}...HEAD`)")
        }
    };
    format!(
        "You are the reviewer. Review {what} in this repository. Read AGENTS.md first if it \
         exists. Do not edit any file. Look for correctness bugs, safety problems and missing \
         tests. Report each finding with severity, file:line and a concrete failing scenario, \
         most severe first; say plainly when there is nothing to report."
    )
}

pub fn argv(reviewer: Agent, target: &Target, program: &Path, report: &Path) -> Vec<String> {
    let program = program.to_string_lossy().into_owned();
    match reviewer {
        Agent::Codex => {
            let mut args = vec![
                program,
                "exec".into(),
                "-c".into(),
                "sandbox_mode=\"read-only\"".into(),
                "review".into(),
            ];
            match target {
                Target::Commit(sha) => args.extend(["--commit".into(), sha.clone()]),
                Target::Uncommitted => args.push("--uncommitted".into()),
                Target::Base(branch) => args.extend(["--base".into(), branch.clone()]),
            }
            args.extend(["-o".into(), report.to_string_lossy().into_owned()]);
            args
        }
        Agent::ClaudeCode => vec![
            program,
            "--print".into(),
            prompt(target),
            "--allowedTools".into(),
            "Read Grep Glob Bash(git diff:*) Bash(git show:*) Bash(git log:*) Bash(git status:*)"
                .into(),
        ],
        Agent::Antigravity => vec![
            program,
            "--print".into(),
            prompt(target),
            "--sandbox".into(),
        ],
    }
}

fn default_program(reviewer: Agent) -> PathBuf {
    PathBuf::from(match reviewer {
        Agent::ClaudeCode => "claude",
        Agent::Codex => "codex",
        Agent::Antigravity => "agy",
    })
}

pub fn store_for(store: &Path, project: &Path) -> PathBuf {
    store.join(crate::hub::claude::slug(project))
}

pub fn history(store: &Path, project: &Path) -> Vec<ReviewRecord> {
    let dir = store_for(store, project);
    let mut records: Vec<ReviewRecord> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "json")
                })
                .filter_map(|path| std::fs::read(&path).ok())
                .filter_map(|bytes| serde_json::from_slice::<ReviewRecord>(&bytes).ok())
                .filter(|record| record.project == project)
                .collect()
        })
        .unwrap_or_default();
    records.sort_by(|a, b| a.id.cmp(&b.id));
    records
}

pub fn run(request: &ReviewRequest, config: &Config) -> Result<ReviewRecord, ReviewError> {
    let project = std::fs::canonicalize(&request.project).map_err(io(&request.project))?;
    if let Target::Commit(sha) = &request.target
        && (sha.is_empty()
            || sha.starts_with('-')
            || !sha
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "~^./_-".contains(c)))
    {
        return Err(ReviewError::InvalidCommit(sha.clone()));
    }
    if let Some(kind) = git::checkout_kind(&project) {
        let state = git::inspect(&project, kind);
        if state.ownership(config) == Ownership::Work && !request.confirm_work {
            return Err(ReviewError::WorkNeedsConfirmation(project));
        }
    }
    let status = git::status(&project).ok();
    let head = status.as_ref().and_then(|status| status.head.clone());
    let series = request.series.clone().unwrap_or_else(|| {
        status
            .as_ref()
            .and_then(|status| status.branch.clone())
            .unwrap_or_else(|| "detached".into())
    });
    let previous = history(&request.store, &project)
        .into_iter()
        .filter(|record| record.series == series && record.outcome == Outcome::Finished)
        .count() as u32;
    if previous >= MAX_CYCLES && !request.allow_extra_cycle {
        return Err(ReviewError::TooManyCycles {
            series,
            cycles: previous,
        });
    }

    let dir = store_for(&request.store, &project);
    std::fs::create_dir_all(&dir).map_err(io(&dir))?;
    let started = now();
    let id = unique_id(&dir, started);
    let report = dir.join(format!("{id}.md"));
    let program = request
        .program
        .clone()
        .unwrap_or_else(|| default_program(request.reviewer));
    let args = argv(request.reviewer, &request.target, &program, &report);
    let mut command = Command::new(&args[0]);
    command.args(&args[1..]).current_dir(&project);
    let output = git::output_with_timeout(command, REVIEW_TIMEOUT);
    let (outcome, text) = match output {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            (Outcome::Finished, stdout)
        }
        Ok(output) => (
            Outcome::Failed,
            format!(
                "reviewer exited with {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ),
        ),
        Err(error) => (Outcome::Failed, error.to_string()),
    };
    let existing = std::fs::read_to_string(&report).unwrap_or_default();
    if existing.trim().is_empty() {
        std::fs::write(&report, crate::remote::redact_url(&text)).map_err(io(&report))?;
    }
    let record = ReviewRecord {
        id: id.clone(),
        project,
        reviewer: request.reviewer,
        target: request.target.clone(),
        series,
        cycle: previous + 1,
        head,
        started,
        finished: now(),
        outcome,
        report,
    };
    let path = dir.join(format!("{id}.json"));
    let json = serde_json::to_vec_pretty(&record).map_err(|error| ReviewError::Io {
        path: path.clone(),
        source: std::io::Error::other(error),
    })?;
    std::fs::write(&path, json).map_err(io(&path))?;
    Ok(record)
}

fn unique_id(dir: &Path, started: u64) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    let mut counter = 0;
    loop {
        let id = format!("{started}-{nanos:09}-{counter}");
        if !dir.join(format!("{id}.json")).exists() {
            return id;
        }
        counter += 1;
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
