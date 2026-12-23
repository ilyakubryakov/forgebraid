use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Result, SUPPORTED};

#[derive(Clone, Debug, Default, Serialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub agent: String,
    pub worktree: PathBuf,
    pub missing_worktree: bool,
    pub status: String,
    pub review: String,
}

fn regular_text(path: &Path) -> Result<Option<String>> {
    let metadata = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !metadata.is_file() {
        return Err(format!("Unexpected file type at {}", path.display()));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(2_097_153)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 2_097_152 {
        return Err("Fleetwright record exceeds 2 MiB.".into());
    }
    Ok(Some(text))
}

fn state_dir(home: &Path) -> Result<PathBuf> {
    // agent-task binds to the account config even when the console uses another XDG profile.
    let config = home.join(".config/fleetwright/config.toml");
    let config = match config.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config,
        Err(e) => return Err(e.to_string()),
    };
    let default = home.join(".local/state/fleetwright");
    let Some(text) = regular_text(&config)? else {
        return Ok(default);
    };
    let config = toml::from_str::<toml::Table>(&text).map_err(|_| "Invalid Fleetwright config.")?;
    let Some(raw) = config.get("state_dir") else {
        return Ok(default);
    };
    let path = Path::new(raw.as_str().ok_or("Invalid Fleetwright state directory.")?);
    Ok(home.join(path.strip_prefix("~").unwrap_or(path)))
}

// Both agent-task list and agent-team list reap workers. Passive views must
// never run either CLI or modify the records when the launcher has exited.
pub fn related_tasks(project: &Path) -> Result<Vec<Task>> {
    collect(project, &mut Vec::new())
}

pub(super) fn collect(project: &Path, warnings: &mut Vec<String>) -> Result<Vec<Task>> {
    if !SUPPORTED {
        return Ok(vec![]);
    }
    read_tasks_under(
        &state_dir(&crate::config::home_dir().ok_or("Unknown Fleetwright home.")?)?,
        &project
            .canonicalize()
            .unwrap_or_else(|_| project.to_path_buf()),
        false,
        warnings,
    )
}

pub(crate) fn path_warnings(home: &Path, project: &Path) -> Vec<String> {
    if !SUPPORTED {
        return vec![];
    }
    let mut warnings = Vec::new();
    match state_dir(home).and_then(|state| read_tasks_under(&state, project, true, &mut warnings)) {
        Ok(tasks) => {
            for task in tasks.into_iter().filter(|t| t.status != "discarded") {
                warnings.push(format!(
                    "Fleetwright task {} ({}) uses this path. Check its worktree at {}. Task history stays unchanged.",
                    task.id, task.status, task.worktree.display()
                ));
            }
        }
        Err(e) => warnings.push(format!(
            "Fleetwright task check incomplete. Check task paths manually. {e}"
        )),
    }
    warnings.sort();
    warnings
}

fn json(path: &Path) -> Result<Option<Value>> {
    regular_text(path)?
        .map(|s| {
            serde_json::from_str(&s)
                .map_err(|_| format!("Invalid Fleetwright record at {}", path.display()))
        })
        .transpose()
}

fn reviews(state: &Path, repo: &Path) -> Result<BTreeMap<String, (String, String)>> {
    let key = Sha256::digest(repo.as_os_str().as_encoded_bytes());
    let board = state
        .join("teams")
        .join(format!("{}.json", crate::fleetwright::hex(&key)));
    let Some(data) = json(&board)? else {
        return Ok(BTreeMap::new());
    };
    let mut result = BTreeMap::new();
    for item in data["items"]
        .as_array()
        .ok_or("Invalid Fleetwright team board.")?
    {
        for event in item["reviews"].as_array().into_iter().flatten() {
            if let (Some(task), Some(commit), Some(verdict)) = (
                event["task_id"].as_str(),
                event["commit"].as_str(),
                event["verdict"].as_str(),
            ) {
                result.insert(task.to_owned(), (commit.to_owned(), verdict.to_owned()));
            }
        }
    }
    Ok(result)
}

fn read_tasks_under(
    state: &Path,
    project: &Path,
    nested: bool,
    warnings: &mut Vec<String>,
) -> Result<Vec<Task>> {
    let entries = match fs::read_dir(state.join("tasks")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.to_string()),
    };
    let mut boards = BTreeMap::new();
    let mut result = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                warnings.push(format!("Cannot inspect Fleetwright task directory: {e}"));
                continue;
            }
        };
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|s| {
            s.len() == 12
                && s.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        }) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            warnings.push(format!("Cannot inspect Fleetwright task {id} directory."));
            continue;
        }
        let record = match json(&entry.path().join("task.json")) {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(e) => {
                warnings.push(format!("Skipping Fleetwright task {id}: {e}"));
                continue;
            }
        };
        let field = |key: &str| record[key].as_str().unwrap_or_default();
        let worktree = Path::new(field("worktree"));
        let main = Path::new(field("main_checkout"));
        let repo = Path::new(field("repo"));
        if field("id") != id
            || !worktree.is_absolute()
            || !main.is_absolute()
            || !repo.is_absolute()
        {
            warnings.push(format!(
                "Invalid Fleetwright task {id}. Check its paths manually."
            ));
            continue;
        }
        if ![repo, main, worktree]
            .iter()
            .any(|p| *p == project || (nested && p.starts_with(project)))
        {
            continue;
        }
        let review = if nested {
            String::new()
        } else {
            boards
                .entry(main.to_path_buf())
                .or_insert_with(|| {
                    reviews(state, main).unwrap_or_else(|e| {
                        warnings.push(format!(
                            "Cannot inspect Fleetwright reviews for {}: {e}",
                            main.display()
                        ));
                        BTreeMap::new()
                    })
                })
                .get(id)
                .filter(|(commit, _)| !commit.is_empty() && commit == field("commit"))
                .map(|(_, verdict)| verdict.clone())
                .unwrap_or_default()
        };
        let status = field("status").to_owned();
        result.push((
            record["started"].as_f64().unwrap_or_default(),
            Task {
                id: id.to_owned(),
                title: field("title").to_owned(),
                agent: field("agent").to_owned(),
                worktree: worktree.to_path_buf(),
                missing_worktree: status != "discarded" && !worktree.join(".git").is_file(),
                status,
                review,
            },
        ));
    }
    result.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(result.into_iter().map(|(_, task)| task).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_tasks(state: &Path, project: &Path) -> Result<Vec<Task>> {
        read_tasks_under(state, project, false, &mut Vec::new())
    }

    #[cfg(unix)]
    #[test]
    fn path_warnings_cover_nested_checkouts_and_worktrees_without_changing_tasks() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path();
        let main = base.join("projects/app");
        let worktree = base.join("tasks/feature");
        let dir = base.join(".local/state/fleetwright/tasks/123456abcdef");
        fs::create_dir_all(&dir).unwrap();
        let mut task = json!({
            "id": "123456abcdef", "main_checkout": main, "repo": main,
            "worktree": worktree, "title": "Feature", "status": "running", "agent": "codex"
        });
        let file = dir.join("task.json");
        fs::write(&file, task.to_string()).unwrap();
        for path in [main.as_path(), main.parent().unwrap(), &worktree] {
            let warnings = path_warnings(base, path);
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("123456abcdef (running)"));
        }
        assert!(path_warnings(base, &base.join("sibling")).is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), task.to_string());
        task["status"] = json!("discarded");
        fs::write(file, task.to_string()).unwrap();
        assert!(path_warnings(base, &main).is_empty());
    }

    #[test]
    fn unrelated_broken_records_and_bad_boards_keep_valid_tasks_visible() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let main = state.join("project");
        let worktree = state.join("project-task-123456abcdef");
        let good = state.join("tasks/123456abcdef");
        let bad = state.join("tasks/111111111111");
        fs::create_dir_all(&good).unwrap();
        fs::create_dir_all(&bad).unwrap();
        fs::write(good.join("task.json"),json!({"id":"123456abcdef","main_checkout":main,"repo":main,"worktree":worktree,"title":"Edit","status":"succeeded","commit":"def","agent":"codex"}).to_string()).unwrap();
        fs::write(bad.join("task.json"), b"{").unwrap();
        fs::create_dir_all(state.join("teams")).unwrap();
        let key = crate::fleetwright::hex(&Sha256::digest(main.as_os_str().as_encoded_bytes()));
        fs::write(state.join("teams").join(format!("{key}.json")), b"[]").unwrap();
        let mut warnings = Vec::new();
        let tasks = read_tasks_under(state, &main, false, &mut warnings).unwrap();
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].review.is_empty());
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().any(|msg| msg.contains("111111111111")));
        assert!(warnings.iter().any(|msg| msg.contains("reviews")));
        let nested = read_tasks_under(state, state, true, &mut Vec::new()).unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].id, "123456abcdef");
    }

    #[test]
    fn only_project_tasks_and_matching_revision_reviews_are_shown_without_reaping() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        let main = state.join("project");
        let worktree = state.join("project-task-123456abcdef");
        let dir = state.join("tasks/123456abcdef");
        fs::create_dir_all(&dir).unwrap();
        let record=json!({"id":"123456abcdef","main_checkout":main,"repo":main,"worktree":worktree,"title":"Edit","status":"running","commit":"def","agent":"codex"}).to_string();
        fs::write(dir.join("task.json"), &record).unwrap();
        fs::create_dir(state.join("teams")).unwrap();
        let key = Sha256::digest(main.as_os_str().as_encoded_bytes());
        let board = state
            .join("teams")
            .join(format!("{}.json", crate::fleetwright::hex(&key)));
        let write = |commit: &str| {
            fs::write(&board,json!({"items":[{"reviews":[{"task_id":"123456abcdef","commit":commit,"verdict":"approve"}]}]}).to_string()).unwrap()
        };
        write("abc");
        let rows = read_tasks(state, &main).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].missing_worktree && rows[0].review.is_empty());
        assert_eq!(rows[0].status, "running");
        assert!(read_tasks(state, &state.join("other")).unwrap().is_empty());
        write("def");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join(".git"), "gitdir: ../metadata").unwrap();
        let rows = read_tasks(state, &worktree).unwrap();
        assert_eq!(rows[0].review, "approve");
        assert!(!rows[0].missing_worktree);
        assert_eq!(fs::read_to_string(dir.join("task.json")).unwrap(), record);
        assert!(!dir.join("lock").exists());
    }
}
