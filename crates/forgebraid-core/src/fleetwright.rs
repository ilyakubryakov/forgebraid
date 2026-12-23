mod install;
mod tasks;

pub use install::{REVISION, detect, install};
pub(crate) use tasks::path_warnings;
pub use tasks::{Task, related_tasks};

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

pub const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));
const UNSUPPORTED: &str = "Fleetwright for Windows is coming soon.";
const OUTPUT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Fleet {
    pub root: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub lead: String,
    pub reviewers: Vec<String>,
    pub agents: Vec<String>,
    pub task_permissions: String,
    pub worker_permissions: BTreeMap<String, String>,
    pub budgets: Vec<String>,
    pub tasks: Vec<Task>,
    pub warnings: Vec<String>,
    pub questions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Console,
    Launch {
        agent: String,
        new: bool,
    },
    SetLead(String),
    Diff(String),
    Usage,
    Decisions(String),
    Search(String),
    RefreshBudget,
    Index,
    Import,
    Review {
        author: String,
        reviewer: String,
        context: String,
    },
    Delegate {
        worker: String,
        permissions: String,
        title: String,
        brief: String,
    },
}

type Result<T, E = String> = std::result::Result<T, E>;

fn tool_path() -> OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if cfg!(target_os = "macos") {
        let mut dirs: Vec<_> = std::env::split_paths(&path).collect();
        let pos = dirs
            .iter()
            .position(|dir| dir == Path::new("/usr/bin"))
            .unwrap_or(dirs.len());
        let extra = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        let missing: Vec<_> = extra
            .into_iter()
            .filter(|dir| dir.is_dir() && !dirs[..pos].contains(dir))
            .collect();
        dirs.splice(pos..pos, missing);
        return std::env::join_paths(dirs).unwrap_or(path);
    }
    path
}

pub fn has_tmux() -> bool {
    crate::platform::which_in("tmux", Some(&tool_path())).is_some()
}

pub const TMUX_REQUIRED: &str = "Install tmux to launch Fleetwright agent sessions.";

fn execute(mut cmd: Command, seconds: u64) -> Result<String> {
    if !SUPPORTED {
        return Err(UNSUPPORTED.into());
    }
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    if cmd.get_program() == "git" {
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
    }
    cmd.env("PATH", tool_path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    let timeout = Duration::from_secs(seconds);
    #[cfg(unix)]
    let output = crate::platform::run_killable_limited(cmd, timeout, OUTPUT_LIMIT as u64 + 1);
    #[cfg(not(unix))]
    let output = crate::platform::run_killable(cmd, timeout);
    let output = output
        .map_err(|e| format!("Cannot run Fleetwright command: {e}"))?
        .ok_or_else(|| format!("Fleetwright timed out after {seconds}s."))?;
    if output.stdout.len() > OUTPUT_LIMIT || output.stderr.len() > OUTPUT_LIMIT {
        let detail = "Output exceeded 2 MiB. Open the Fleetwright console for details.";
        return if output.status.success() {
            Ok(format!("Command completed. {detail}"))
        } else {
            Err(format!("Fleetwright ({}). {detail}", output.status))
        };
    }
    let text = |raw: &[u8]| crate::remote::redact_url(String::from_utf8_lossy(raw).trim());
    if !output.status.success() {
        let detail = if output.stderr.is_empty() {
            text(&output.stdout)
        } else {
            text(&output.stderr)
        };
        return Err(format!(
            "Fleetwright ({}) {}",
            output.status,
            detail.chars().take(1200).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn provider(agent: &str, interactive: bool) -> Result<()> {
    if matches!(agent, "claude" | "codex" | "agy") || (interactive && agent == "opencode") {
        Ok(())
    } else {
        Err("Select a supported Fleetwright agent.".into())
    }
}

fn strings(data: &Value) -> Vec<String> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

// The CLI wrappers call initialize_cli(), which can chmod the state directory.
// Invoke the same report entry points without initialization on passive refresh.
const REPORT: &str = r#"
import json, sys
sys.path.insert(0,sys.argv.pop(1))
report = sys.argv.pop(1)
if report == "roles":
    from fleetwright import roles
    project = roles.project_root(sys.argv[1])
    data = roles.role_status(*roles.lead(), project)
    data["worker_permissions"] = {name: roles.task_permission(name, project)[0] or "native"
                                  for name in roles.PEERS}
    print(json.dumps(data))
elif report == "budget":
    from fleetwright.budget import main
    sys.exit(main())
elif report == "roots":
    from fleetwright import launcher, roles
    print(json.dumps({"roles":str(roles.project_root(".")), "launcher":str(launcher.current_project())}))
elif report == "ledger":
    from fleetwright import ledger
    from pathlib import Path
    db = ledger.DB
    if not db.is_file():
        print('{"asks":[]}')
    elif Path(str(db)+"-wal").exists():
        if not Path(str(db)+"-shm").is_file():
            sys.exit("Fleetwright ledger is recovering. Check questions in the console.")
        sys.exit(ledger.main())
    else:
        # Even mode=ro can create SQLite sidecars on an idle WAL database.
        import sqlite3, time
        conn = sqlite3.connect(db.resolve().as_uri()+"?mode=ro&immutable=1", uri=True)
        asks = []
        if conn.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='asks'").fetchone():
            asks = conn.execute("SELECT 1 FROM asks WHERE status='open' AND expires>? LIMIT 8",
                                (time.time(),)).fetchall()
        print(json.dumps({"asks": asks}))
"#;

impl Fleet {
    fn report(&self, report: &str, args: &[&str], project: Option<&Path>) -> Result<Value> {
        let mut cmd = crate::command("python3");
        cmd.current_dir(if report == "roots" {
            project.ok_or("Missing Fleetwright project.")?
        } else {
            &self.root
        })
        .args(["-I", "-B", "-c", REPORT])
        .arg(self.root.join("lib"))
        .arg(report)
        .args(args);
        if let Some(project) = project {
            cmd.arg(project);
        }
        let text = execute(cmd, 10)?;
        serde_json::from_str(&text).map_err(|_| format!("Invalid Fleetwright {report} JSON."))
    }

    fn roles(&self, project: &Path) -> Result<Value> {
        let roles = self.report("roles", &[], Some(project))?;
        if !roles["choices"].is_array() || !roles["reviewers"].is_array() {
            return Err("Incompatible Fleetwright roles response.".into());
        }
        Ok(roles)
    }

    fn checkout_roles(&self, project: &Path) -> Result<Value> {
        crate::git_ops::ensure_checkout_root(project).map_err(|e| e.to_string())?;
        let roles = self.roles(project)?;
        if roles["task_permission_project"].as_str().map(Path::new) != Some(project) {
            return Err("The Fleetwright project changed. Refresh before continuing.".into());
        }
        Ok(roles)
    }

    pub fn check_launch_root(&self, project: &Path) -> Result<()> {
        let path = crate::canonicalize(project).map_err(|e| e.to_string())?;
        let roots = self.report("roots", &[], Some(&path))?;
        validate_roots(&path, &roots)
    }

    pub fn pending_questions(&self) -> Result<usize> {
        self.report("ledger", &["summary"], None)
            .map(|data| data["asks"].as_array().map_or(0, Vec::len))
    }

    pub fn snapshot(&self, project: &Path) -> Result<Snapshot> {
        let path = crate::canonicalize(project).map_err(|e| e.to_string())?;
        let roles = self.roles(&path)?;
        let mut snapshot = Snapshot {
            lead: roles["lead"].as_str().unwrap_or_default().into(),
            task_permissions: roles["task_permissions"]
                .as_str()
                .unwrap_or("native")
                .into(),
            reviewers: strings(&roles["reviewers"]),
            worker_permissions: serde_json::from_value(roles["worker_permissions"].clone())
                .map_err(|_| "Invalid Fleetwright worker permissions.")?,
            agents: roles["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| row["installed"] == true)
                .filter_map(|row| row["agent"].as_str().map(str::to_owned))
                .collect(),
            ..Default::default()
        };
        if !has_tmux() {
            snapshot.warnings.push(TMUX_REQUIRED.into());
        }
        match tasks::collect(&path, &mut snapshot.warnings) {
            Ok(tasks) => snapshot.tasks = tasks,
            Err(warning) => snapshot.warnings.push(warning),
        }
        match self.report("budget", &["--cached", "--json"], None) {
            Ok(data) => snapshot.budgets = budgets(&data),
            Err(warning) => snapshot.warnings.push(warning),
        }
        match self.pending_questions() {
            Ok(count) => snapshot.questions = count,
            Err(warning) => snapshot.warnings.push(warning),
        }
        Ok(snapshot)
    }

    fn bin(&self, tool: &str) -> PathBuf {
        self.root.join("bin").join(tool)
    }

    pub fn terminal(&self, action: &Action) -> Result<Vec<OsString>> {
        if !SUPPORTED {
            return Err(UNSUPPORTED.into());
        }
        let mut argv: Vec<OsString> = Vec::new();
        if cfg!(target_os = "macos") {
            let mut path = OsString::from("PATH=");
            path.push(tool_path());
            argv.extend(["/usr/bin/env".into(), path]);
        }
        match action {
            Action::Console => argv.push(self.bin("agent-console").into()),
            Action::Launch { agent, new } => {
                provider(agent, true)?;
                argv.extend([
                    OsString::from(self.bin("agent")),
                    "--once".into(),
                    agent.into(),
                ]);
                if *new {
                    argv.push("--new".into());
                }
            }
            _ => return Err("This action does not open a terminal.".into()),
        }
        Ok(argv)
    }

    pub fn run(&self, project: &Path, action: &Action) -> Result<String> {
        let project = crate::canonicalize(project).map_err(|e| e.to_string())?;
        let command = |tool: &str| {
            let mut cmd = crate::command(self.bin(tool));
            cmd.current_dir(&project).env("FLEETWRIGHT_DIR", &self.root);
            cmd
        };
        let report = |tool: &str, args: &[&str], seconds| {
            let mut cmd = command(tool);
            cmd.args(args);
            execute(cmd, seconds)
        };
        match action {
            Action::SetLead(agent) => {
                provider(agent, true)?;
                report("agent-console", &["set", agent], 30)
            }
            Action::Usage => report(
                "agent-ledger",
                &["usage", "--by", "agent", "--days", "7"],
                30,
            ),
            Action::Decisions(scope) => {
                let mut cmd = command("fleet-search");
                cmd.arg("decisions");
                if !scope.trim().is_empty() {
                    cmd.arg(format!("--scope={}", scope.trim()));
                }
                execute(cmd, 30)
            }
            Action::Search(query) => {
                if query.trim().is_empty() {
                    return Err("Enter a search term.".into());
                }
                report(
                    "fleet-search",
                    &["query", "--source", "vault", "--no-save", "--", query],
                    30,
                )
            }
            Action::RefreshBudget => report("agent-budget", &["--short"], 90),
            Action::Index => report("fleet-search", &["index"], 1800),
            Action::Import => report("agent-ledger", &["import"], 1800),
            Action::Diff(id) => {
                if !related_tasks(&project)?.iter().any(|task| task.id == *id) {
                    return Err("No such task in the selected project.".into());
                }
                report("agent-task", &["diff", id], 60)
            }
            Action::Review {
                author,
                reviewer,
                context,
            } => {
                provider(author, false)?;
                provider(reviewer, false)?;
                if author == reviewer {
                    return Err("Select an independent reviewer.".into());
                }
                let roles = self.checkout_roles(&project)?;
                let mut cmd = command("agent-console");
                review(&mut cmd, &roles, &project, author, reviewer, context)?;
                execute(cmd, 1800)
            }
            Action::Delegate {
                worker,
                permissions,
                title,
                brief,
            } => {
                provider(worker, false)?;
                if brief.trim().is_empty() {
                    return Err("Enter a task brief.".into());
                }
                let roles = self.checkout_roles(&project)?;
                let mut cmd = command("agent-console");
                delegation(&mut cmd, &roles, worker, permissions)?;
                let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
                file.write_all(brief.as_bytes())
                    .map_err(|e| e.to_string())?;
                cmd.args(["--", "--repo"])
                    .arg(&project)
                    .arg("--brief")
                    .arg(file.path())
                    .arg(format!("--title={title}"));
                execute(cmd, 3900)
            }
            _ => Err("Open this action in a terminal.".into()),
        }
    }
}

fn validate_roots(project: &Path, roots: &Value) -> Result<()> {
    for key in ["roles", "launcher"] {
        let target = roots[key]
            .as_str()
            .ok_or("Fleetwright did not report its project root.")?;
        if Path::new(target) != project {
            return Err(format!(
                "Fleetwright would open {target} instead of {}. Select the matching project.",
                project.display()
            ));
        }
    }
    Ok(())
}

fn installed(roles: &Value, agent: &str) -> bool {
    roles["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|entry| entry["agent"] == agent && entry["installed"] == true)
}

fn review(
    cmd: &mut Command,
    roles: &Value,
    project: &Path,
    author: &str,
    reviewer: &str,
    context: &str,
) -> Result<()> {
    // Fleetwright's suggested reviewers exclude the current lead, even when
    // somebody else authored the change. Pin only the explicit recipient.
    if !installed(roles, reviewer) || author == reviewer {
        return Err("The independent reviewer is no longer available. Refresh Fleetwright.".into());
    }
    cmd.args([
        "review",
        "--author",
        author,
        "--eligible",
        reviewer,
        "--",
        "--repo",
    ])
    .arg(project)
    .args(["--worktree", "--", context]);
    Ok(())
}

fn delegation(cmd: &mut Command, roles: &Value, worker: &str, permissions: &str) -> Result<()> {
    if !installed(roles, worker) {
        return Err("The selected worker is no longer installed. Refresh Fleetwright.".into());
    }
    if roles["worker_permissions"][worker].as_str() != Some(permissions) {
        return Err(
            "The worker permissions changed. Refresh Fleetwright before delegating.".into(),
        );
    }
    let lead = roles["lead"].as_str().unwrap_or_default();
    if lead != worker && lead != "opencode" {
        return Err("The selected worker does not match the lead. Refresh Fleetwright.".into());
    }
    cmd.args([
        "task",
        "--eligible",
        worker,
        "--expect-lead",
        lead,
        "--expect-worker",
        worker,
        "--permissions",
        permissions,
    ]);
    if lead == "opencode" {
        cmd.args(["--worker", worker]);
    }
    Ok(())
}

fn budgets(data: &Value) -> Vec<String> {
    let mut result = Vec::new();
    for row in data["subscriptions"].as_array().into_iter().flatten() {
        if let (Some(agent), Some(used)) = (row["agent"].as_str(), row["used"].as_u64()) {
            let stale = if row["stale"] == true { " (stale)" } else { "" };
            result.push(format!("{agent} {used}%{stale}"));
        }
    }
    for row in data["local"].as_array().into_iter().flatten() {
        if let Some(name) = row["node"].as_str() {
            let models = strings(&row["listed"]);
            result.push(if models.is_empty() {
                format!("{name} {}", row["status"].as_str().unwrap_or("unknown"))
            } else {
                format!("{name} listed: {}", models.join(", "))
            });
        }
    }
    result
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn delegated_jobs_pin_the_recipient_and_permission_preset() {
        let mut cmd = crate::command("agent-console");
        let mut roles = json!({"worker_permissions":{"codex":"workspace"},"lead":"agy","choices":[{"agent":"codex","installed":true}]});
        assert!(delegation(&mut cmd, &roles, "codex", "workspace").is_err());
        roles["lead"] = json!("opencode");
        assert!(delegation(&mut cmd, &roles, "codex", "native").is_err());
        delegation(&mut cmd, &roles, "codex", "workspace").unwrap();
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "task",
                "--eligible",
                "codex",
                "--expect-lead",
                "opencode",
                "--expect-worker",
                "codex",
                "--permissions",
                "workspace",
                "--worker",
                "codex"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn review_preserves_context_as_one_argument_and_limits_the_recipient() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut cmd = crate::command("/bin/sh");
        cmd.args(["-c", r#"printf '%s\n' "$@""#, "agent-console"]);
        let mut roles = json!({"lead":"claude","reviewers":["codex","agy"],"choices":[{"agent":"claude","installed":false},{"agent":"codex","installed":true}]});
        assert!(review(&mut cmd, &roles, dir, "agy", "claude", "").is_err());
        assert!(review(&mut cmd, &roles, dir, "codex", "codex", "").is_err());
        roles["choices"][0]["installed"] = json!(true);
        review(
            &mut cmd,
            &roles,
            &dir.canonicalize().unwrap(),
            "agy",
            "claude",
            "--flag $(false)",
        )
        .unwrap();
        let result = execute(cmd, 10).unwrap();
        assert_eq!(
            result.lines().collect::<Vec<_>>(),
            [
                "review",
                "--author",
                "agy",
                "--eligible",
                "claude",
                "--",
                "--repo",
                dir.canonicalize().unwrap().to_str().unwrap(),
                "--worktree",
                "--",
                "--flag $(false)"
            ]
        );
    }

    #[test]
    fn budgets_distinguish_cached_models_and_stale_usage() {
        let data = json!({"subscriptions":[{"agent":"Provider","used":40,"stale":true},{"agent":"Other","used":null}],
        "local":[{"node":"local","listed":["model"]},{"node":"remote","status":"not checked"}]});
        assert_eq!(
            budgets(&data),
            [
                "Provider 40% (stale)",
                "local listed: model",
                "remote not checked"
            ]
        );
    }

    #[test]
    fn rejects_same_reviewer_or_unsupported_provider_before_running_any_tool() {
        let temp = tempfile::tempdir().unwrap();
        let fleet = Fleet {
            root: temp.path().to_path_buf(),
        };
        assert!(
            fleet
                .run(
                    temp.path(),
                    &Action::Review {
                        author: "codex".into(),
                        reviewer: "codex".into(),
                        context: "review".into()
                    }
                )
                .unwrap_err()
                .contains("independent reviewer")
        );
        assert!(
            fleet
                .terminal(&Action::Launch {
                    agent: "--help".into(),
                    new: false
                })
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn launch_uses_explicit_choices_without_changing_the_shared_preference() {
        let temp = tempfile::tempdir().unwrap();
        let fleet = Fleet {
            root: temp.path().to_path_buf(),
        };
        let action = Action::Launch {
            agent: "opencode".into(),
            new: true,
        };
        let args = fleet.terminal(&action).unwrap();
        let args = if cfg!(target_os = "macos") {
            assert_eq!(args[0], "/usr/bin/env");
            let mut path = OsString::from("PATH=");
            path.push(tool_path());
            assert_eq!(args[1], path);
            &args[2..]
        } else {
            &args[..]
        };
        assert_eq!(args[0], temp.path().join("bin/agent").as_os_str());
        assert_eq!(args[1..], ["--once", "opencode", "--new"]);
    }

    #[cfg(unix)]
    #[test]
    fn oversized_output_is_drained_until_the_job_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("report");
        std::fs::write(&path, vec![b'a'; OUTPUT_LIMIT * 2]).unwrap();
        let mut cmd = crate::command("sh");
        cmd.current_dir(temp.path())
            .args(["-c", "cat report && cat report >&2 && touch finished"]);
        assert!(execute(cmd, 10).unwrap().contains("exceeded"));
        assert!(temp.path().join("finished").exists());
    }

    #[test]
    fn launcher_and_role_must_agree_on_the_selected_path() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let child = path.join("nested");
        for mismatch in [
            json!({"roles":child,"launcher":path}),
            json!({"roles":path,"launcher":child}),
            json!({}),
        ] {
            assert!(validate_roots(&child, &mismatch).is_err());
        }
        assert!(validate_roots(&child, &json!({"roles":child,"launcher":child})).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn nested_folders_cannot_delegate_or_request_a_review_of_the_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut git = crate::command("git");
        git.current_dir(root).args(["init", "--template="]);
        execute(git, 10).unwrap();
        let child = root.join("nested");
        std::fs::create_dir(&child).unwrap();
        let fleet = Fleet {
            root: root.to_path_buf(),
        };
        let expected = crate::git_ops::ensure_checkout_root(&child.canonicalize().unwrap())
            .unwrap_err()
            .to_string();
        for action in [
            Action::Review {
                author: "agy".into(),
                reviewer: "claude".into(),
                context: "review".into(),
            },
            Action::Delegate {
                worker: "codex".into(),
                permissions: "workspace".into(),
                title: "test".into(),
                brief: "brief".into(),
            },
        ] {
            assert_eq!(fleet.run(&child, &action).unwrap_err(), expected);
        }
    }
}
