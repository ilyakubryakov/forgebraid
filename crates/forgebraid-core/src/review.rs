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
    #[error("another review of this project is running ({0} is locked)")]
    Busy(PathBuf),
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

fn valid_ref(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "~^./_-".contains(c))
}

const PROJECT_AGENT_SETTINGS: &[&str] = &[
    ".claude",
    ".codex",
    ".agents",
    ".agent",
    ".gemini",
    ".mcp.json",
    ".vscode",
    "CLAUDE.local.md",
    "AGENTS.override.md",
];

pub fn run(request: &ReviewRequest, config: &Config) -> Result<ReviewRecord, ReviewError> {
    let given = crate::platform::canonicalize(&request.project).map_err(io(&request.project))?;
    match &request.target {
        Target::Commit(value) | Target::Base(value) if !valid_ref(value) => {
            return Err(ReviewError::InvalidCommit(value.clone()));
        }
        _ => {}
    }
    let project = git::checkout_root(&given).unwrap_or(given);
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

    let dir = store_for(&request.store, &project);
    create_private_dir(&dir)?;
    let lock = dir.join(".lock");
    let _guard = take_lock(&lock)?;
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

    let started = now();
    let id = unique_id(&dir, started);
    let report = dir.join(format!("{id}.md"));
    let program = request
        .program
        .clone()
        .unwrap_or_else(|| default_program(request.reviewer));
    let workspace = tempfile::Builder::new()
        .prefix("forgebraid-review-")
        .tempdir()
        .map_err(io(Path::new("temporary folder")))?;
    let copy = workspace.path().join("repository");
    let scratch_report = workspace.path().join("report.md");
    let (outcome, text) = match disposable_copy(&project, &copy, &request.target, head.as_deref()) {
        Err(error) => (
            Outcome::Failed,
            format!("could not prepare a copy: {error}"),
        ),
        Ok(resolved) => {
            let args = argv(request.reviewer, &resolved, &program, &scratch_report);
            let mut command = crate::platform::command(&args[0]);
            command.args(&args[1..]).current_dir(&copy);
            match run_group(command, REVIEW_TIMEOUT) {
                Ok(output) if output.status.success() => (
                    Outcome::Finished,
                    String::from_utf8_lossy(&output.stdout).into_owned(),
                ),
                Ok(output) => (
                    Outcome::Failed,
                    format!(
                        "reviewer exited with {}\n{}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr)
                    ),
                ),
                Err(error) => (Outcome::Failed, error.to_string()),
            }
        }
    };
    let written = std::fs::read_to_string(&scratch_report).unwrap_or_default();
    let body = if written.trim().is_empty() {
        text
    } else {
        written
    };
    write_private(&report, crate::remote::redact_url(&body).as_bytes())?;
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
    write_private(&path, &json)?;
    Ok(record)
}

// The reviewer works in a throwaway clone without the project's own agent settings, so
// neither its flags nor the reviewed repository's configuration can let it change the
// real project.
fn disposable_copy(
    project: &Path,
    copy: &Path,
    target: &Target,
    head: Option<&str>,
) -> Result<Target, String> {
    let git_step = |dir: &Path, args: &[&str], input: Option<&[u8]>| -> Result<Vec<u8>, String> {
        let mut command = git::command(dir);
        command.args(args);
        let output = git::output_with_input(command, input, Duration::from_secs(600))
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    };
    let head = head.ok_or("the checkout has no commit to review")?;
    let resolve = |value: &str| -> Result<String, String> {
        let id = git_step(
            project,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{value}^{{commit}}"),
            ],
            None,
        )?;
        Ok(String::from_utf8_lossy(&id).trim().to_owned())
    };
    let resolved = match target {
        Target::Commit(value) => Target::Commit(resolve(value)?),
        Target::Base(value) => Target::Base(resolve(value)?),
        Target::Uncommitted => Target::Uncommitted,
    };
    let parent = copy.parent().unwrap_or(Path::new("/"));
    let mut command = git::command(parent);
    command
        .args([
            "clone",
            "--quiet",
            "--no-hardlinks",
            "--no-local",
            "--no-checkout",
            "--",
        ])
        .arg(project)
        .arg(copy);
    let cloned = git::output_with_input(command, None, Duration::from_secs(600))
        .map_err(|e| e.to_string())?;
    if !cloned.status.success() {
        return Err(String::from_utf8_lossy(&cloned.stderr).trim().to_owned());
    }
    let ensure_commit = |id: &str| -> Result<(), String> {
        if git_step(copy, &["cat-file", "-e", &format!("{id}^{{commit}}")], None).is_err() {
            git_step(copy, &["fetch", "--quiet", "--no-tags", "origin", id], None)?;
        }
        Ok(())
    };
    ensure_commit(head)?;
    if let Target::Base(value) | Target::Commit(value) = &resolved {
        ensure_commit(value)?;
    }
    git_step(copy, &["checkout", "--quiet", "--detach", head, "--"], None)?;
    if *target == Target::Uncommitted {
        let diff = git_step(
            project,
            &[
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--binary",
                head,
                "--",
            ],
            None,
        )?;
        if !diff.is_empty() {
            git_step(
                copy,
                &["apply", "--index", "--whitespace=nowarn"],
                Some(&diff),
            )?;
        }
        let untracked = git_step(
            project,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            None,
        )?;
        for name in untracked
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
        {
            let relative = crate::platform::path_from_bytes(name);
            let source = project.join(&relative);
            let target = copy.join(&relative);
            if source.is_file() && !source.is_symlink() {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                std::fs::copy(&source, &target).map_err(|error| error.to_string())?;
            }
        }
    }
    let mut list = vec!["ls-files", "-z", "--"];
    list.extend_from_slice(PROJECT_AGENT_SETTINGS);
    let tracked = git_step(copy, &list, None)?;
    if !tracked.is_empty() {
        git_step(
            copy,
            &["update-index", "--skip-worktree", "-z", "--stdin"],
            Some(&tracked),
        )?;
    }
    for name in PROJECT_AGENT_SETTINGS {
        let path = copy.join(name);
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(&path).map_err(|error| error.to_string())?;
        } else if path.symlink_metadata().is_ok() {
            std::fs::remove_file(&path).map_err(|error| error.to_string())?;
        }
    }
    Ok(resolved)
}

fn run_group(command: Command, timeout: Duration) -> Result<std::process::Output, git::GitError> {
    crate::platform::run_killable(command, timeout)?
        .ok_or(git::GitError::Timeout(timeout.as_secs()))
}

fn take_lock(path: &Path) -> Result<std::fs::File, ReviewError> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(io(path))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(ReviewError::Busy(path.to_owned())),
        Err(std::fs::TryLockError::Error(error)) => Err(io(path)(error)),
    }
}

fn create_private_dir(dir: &Path) -> Result<(), ReviewError> {
    crate::platform::create_private_dir_all(dir).map_err(io(dir))?;
    crate::platform::set_path_mode(dir, 0o700).map_err(io(dir))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), ReviewError> {
    use std::io::Write;
    let mut file = crate::platform::create_new_private(path).map_err(io(path))?;
    file.write_all(bytes).map_err(io(path))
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
