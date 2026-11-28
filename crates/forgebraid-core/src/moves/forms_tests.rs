//! A move round trip over every way this system writes a project path: plan, apply,
//! verify and a byte-identical rollback. The active-process check is replaced here
//! only, as it is not available on every system yet.

use std::cell::Cell;
use std::collections::BTreeMap;

use super::*;

thread_local! {
    static NO_PROCESSES: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn processes_inside(dir: &Path) -> (Vec<platform::Process>, Support) {
    if NO_PROCESSES.get() {
        (Vec::new(), Support::Full)
    } else {
        platform::processes_inside(dir)
    }
}

struct Tree {
    _temp: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    root: PathBuf,
    from: PathBuf,
    to: PathBuf,
}

fn tree() -> Tree {
    let temp = tempfile::tempdir().unwrap();
    let base = crate::platform::canonicalize(temp.path()).unwrap();
    let home = base.join("home");
    let root = home.join("Projects");
    let from = root.join("personal").join("tool");
    let to = root.join("work").join("new group").join("tool");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    Tree {
        _temp: temp,
        base,
        home,
        root,
        from,
        to,
    }
}

impl Tree {
    fn request(&self, roots: Vec<PathBuf>) -> PlanRequest {
        PlanRequest {
            from: self.from.clone(),
            to: self.to.clone(),
            search_roots: roots,
            projects_root: Some(self.root.clone()),
            home: Some(self.home.clone()),
            agent_homes: Some(crate::hub::homes::AgentHomes::under(&self.home)),
            adopt: false,
            accept_partial_process_check: false,
        }
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// A path as it is written in a `file://` URL, unencoded except for spaces.
fn url(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    format!("file://{}", path.replace(' ', "%20"))
}

/// A path in a `file://` URL as editors percent-encode it, the drive in lower case.
fn encoded_url(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = match path.split_once(':') {
        Some((drive, rest)) => format!("/{}:{rest}", drive.to_ascii_lowercase()),
        None => path,
    };
    format!("file://{}", references::percent_encode_path(&path))
}

struct Case {
    file: PathBuf,
    before: String,
    after: String,
    encoding: Encoding,
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// Every case is written, moved, checked against its expected text, verified and
/// rolled back; `extra` checks the plan before it is applied.
fn round_trip(tree: &Tree, cases: &[Case], roots: Vec<PathBuf>, extra: impl Fn(&Plan)) {
    for case in cases {
        std::fs::create_dir_all(case.file.parent().unwrap()).unwrap();
        std::fs::write(&case.file, case.encoding.encode(&case.before)).unwrap();
    }
    let before = snapshot(&tree.home);
    let request = tree.request(roots);
    NO_PROCESSES.set(true);
    let plan = plan(&request).unwrap();
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
    extra(&plan);
    let journal = apply(&plan, &request, &tree.base.join("journal")).unwrap();
    for case in cases {
        let file = map_path(&case.file, &tree.from, &tree.to);
        let bytes = std::fs::read(&file).unwrap();
        assert_eq!(
            Encoding::decode(&bytes).unwrap(),
            (case.after.clone(), case.encoding),
            "{}",
            file.display()
        );
    }
    let verification = verify(&plan, &request);
    assert!(verification.is_ok(), "{verification:#?}");
    rollback(&journal).unwrap();
    NO_PROCESSES.set(false);
    let after = snapshot(&tree.home);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    assert!(before == after, "rollback is not byte-identical");
}

#[test]
fn unix_forms_round_trip() {
    unix_round_trip(None);
}

#[test]
fn case_insensitive_unix_forms_round_trip() {
    unix_round_trip(Some(true));
}

fn unix_round_trip(fold: Option<bool>) {
    if cfg!(windows) {
        return;
    }
    pathforms::FORCED_FOLD.set(fold);
    let tree = tree();
    let (from, to) = (text(&tree.from), text(&tree.to));
    let mut notes_before = format!(
        "- {from}/src\n- ~/Projects/personal/tool\n- $HOME/Projects/personal/tool/x\n\
         - [u]({}/README.md)\n- <{}>\n- [r](../personal/tool/README.md)\n",
        url(&from),
        encoded_url(&from)
    );
    let mut notes_after = format!(
        "- {to}/src\n- ~/Projects/work/new group/tool\n- $HOME/Projects/work/new group/tool/x\n\
         - [u]({}/README.md)\n- <{}>\n- [r](../work/new group/tool/README.md)\n",
        url(&to),
        encoded_url(&to)
    );
    if pathforms::case_insensitive(&tree.base) {
        let upper = text(&tree.home).to_uppercase();
        notes_before.push_str(&format!("- {upper}/PROJECTS/Personal/TOOL/a\n"));
        notes_after.push_str(&format!("- {upper}/PROJECTS/work/new group/tool/a\n"));
        notes_before.push_str("- [c](../Personal/Tool/b.md)\n");
        notes_after.push_str("- [c](../work/new group/tool/b.md)\n");
    }
    let cases = [
        Case {
            file: tree.root.join("other/notes.md"),
            before: notes_before,
            after: notes_after,
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree.home.join(".config/profile.ps1"),
            before: format!("Set-Location {from}\r\n$t = \"~/Projects/personal/tool\"\r\n"),
            after: format!("Set-Location {to}\r\n$t = \"~/Projects/work/new group/tool\"\r\n"),
            encoding: Encoding::Utf16Le,
        },
        Case {
            file: tree.from.join("self.md"),
            before: format!("own {from}/src, see ../../other/notes.md\n"),
            after: format!("own {to}/src, see ../../../other/notes.md\n"),
            encoding: Encoding::Utf8,
        },
    ];
    round_trip(
        &tree,
        &cases,
        vec![tree.root.clone(), tree.home.join(".config")],
        |_| {},
    );
    pathforms::FORCED_FOLD.set(None);
}

#[cfg(windows)]
#[test]
fn windows_forms_round_trip() {
    let tree = tree();
    let (from, to) = (text(&tree.from), text(&tree.to));
    let forward = |path: &str| path.replace('\\', "/");
    let escaped = |path: &str| path.replace('\\', "\\\\");
    let lower = |path: &str| path[..1].to_ascii_lowercase() + &path[1..];
    let msys = |path: &str| format!("/{}", lower(&forward(path)).replacen(':', "", 1));
    let upper_home = text(&tree.home).to_uppercase();
    let json = |path: &str| -> String {
        format!(
            "{{\"projects\":{{\"{}\":{{\"a\":1}},\"{}\":{{\"b\":2}},\"{}\":{{\"c\":3}}}}}}\n",
            escaped(path),
            forward(path),
            escaped(&lower(path))
        )
    };
    let (wsl_from, wsl_to) = (format!("/mnt{}", msys(&from)), format!("/mnt{}", msys(&to)));
    let cases = [
        Case {
            file: tree.home.join(".claude.json"),
            before: json(&from),
            after: json(&to),
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree.root.join("other/settings.json"),
            before: "{\"rel\": \"..\\\\personal\\\\tool\\\\x\"}\n".to_owned(),
            after: "{\"rel\": \"..\\\\work\\\\new group\\\\tool\\\\x\"}\n".to_owned(),
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree.root.join("other/app.toml"),
            before: format!(
                "path = '{from}'\nescaped = \"{}\\\\src\"\nforward = \"{}\"\n",
                escaped(&from),
                forward(&from)
            ),
            after: format!(
                "path = '{to}'\nescaped = \"{}\\\\src\"\nforward = \"{}\"\n",
                escaped(&to),
                forward(&to)
            ),
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree.root.join("other/notes.md"),
            before: format!(
                "- {from}\\src\n- {}\\x\n- [u]({}/README.md)\n- <{}>\n\
                 - [r](../personal/tool/README.md) and ..\\personal\\tool\\run.ps1\n\
                 - {upper_home}\\PROJECTS\\Personal\\TOOL\\a\n",
                lower(&from),
                url(&from),
                encoded_url(&from)
            ),
            after: format!(
                "- {to}\\src\n- {}\\x\n- [u]({}/README.md)\n- <{}>\n\
                 - [r](../work/new group/tool/README.md) and ..\\work\\new group\\tool\\run.ps1\n\
                 - {upper_home}\\PROJECTS\\work\\new group\\tool\\a\n",
                lower(&to),
                url(&to),
                encoded_url(&to)
            ),
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree
                .home
                .join("Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1"),
            before: "Set-Location $env:USERPROFILE\\Projects\\personal\\tool\r\n\
                     $t = \"%USERPROFILE%\\Projects\\personal\\tool\\bin\"\r\n\
                     $u = \"${env:USERPROFILE}/projects/personal/tool\"\r\n"
                .to_owned(),
            after: "Set-Location $env:USERPROFILE\\Projects\\work\\new group\\tool\r\n\
                    $t = \"%USERPROFILE%\\Projects\\work\\new group\\tool\\bin\"\r\n\
                    $u = \"${env:USERPROFILE}/projects/work/new group/tool\"\r\n"
                .to_owned(),
            encoding: Encoding::Utf16Le,
        },
        Case {
            file: tree.home.join(".bashrc"),
            before: format!(
                "cd {}\nexport T={wsl_from}/bin\nalias t='cd ~/Projects/personal/tool'\n",
                msys(&from)
            ),
            after: format!(
                "cd {}\nexport T={wsl_to}/bin\nalias t='cd ~/Projects/work/new group/tool'\n",
                msys(&to)
            ),
            encoding: Encoding::Utf8,
        },
        Case {
            file: tree.from.join("self.md"),
            before: format!(
                "own {from}\\src, see ..\\..\\other\\notes.md and ../../other/notes.md\n"
            ),
            after: format!(
                "own {to}\\src, see ..\\..\\..\\other\\notes.md and ../../../other/notes.md\n"
            ),
            encoding: Encoding::Utf8,
        },
    ];
    let codex = tree.home.join(".codex/config.toml");
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    std::fs::write(
        &codex,
        format!(
            "[projects.'{from}']\ntrust_level = \"trusted\"\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
            escaped(&lower(&from))
        ),
    )
    .unwrap();
    let claude = tree
        .home
        .join(".claude/projects")
        .join(lower(&crate::hub::claude::slug(&tree.from)));
    std::fs::create_dir_all(claude.join("memory")).unwrap();
    std::fs::write(claude.join("memory/MEMORY.md"), "- fact\n").unwrap();
    std::fs::write(
        claude.join("session.jsonl"),
        format!("{{\"cwd\":\"{}\"}}\n", escaped(&lower(&from))),
    )
    .unwrap();
    let roots = vec![
        tree.root.clone(),
        tree.home.join("Documents"),
        tree.home.join(".bashrc"),
        tree.home.join(".claude.json"),
        tree.home.join(".codex"),
    ];
    round_trip(&tree, &cases, roots, |plan| {
        let codex_items = plan
            .manual
            .iter()
            .filter(|item| item.file == codex && item.reason.contains("Codex trust"))
            .count();
        assert_eq!(codex_items, 2, "{:#?}", plan.manual);
        let moved: Vec<&Step> = plan
            .steps
            .iter()
            .filter(|step| matches!(step, Step::MoveAgentData { .. }))
            .collect();
        assert!(
            matches!(moved.as_slice(), [Step::MoveAgentData { from, .. }] if *from == claude),
            "{:#?}",
            plan.steps
        );
    });
}

/// Two Claude Code folders for one project exist only where the folder holding them
/// is case-sensitive; Windows allows that per folder, if the system lets the user set it.
#[cfg(windows)]
#[test]
fn colliding_claude_folders_are_left_for_the_user() {
    let tree = tree();
    let projects = tree.home.join(".claude/projects");
    std::fs::create_dir_all(&projects).unwrap();
    let enabled = std::process::Command::new("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&projects)
        .arg("enable")
        .output()
        .is_ok_and(|output| output.status.success());
    if !enabled {
        eprintln!("skipped: this system cannot make a folder case-sensitive");
        return;
    }
    let slug = crate::hub::claude::slug(&tree.from);
    let lower = slug[..1].to_ascii_lowercase() + &slug[1..];
    for name in [&slug, &lower] {
        std::fs::create_dir_all(projects.join(name).join("memory")).unwrap();
    }
    let homes = crate::hub::homes::AgentHomes::under(&tree.home);
    assert_eq!(crate::hub::claude::folders_of(&homes, &tree.from).len(), 2);
    NO_PROCESSES.set(true);
    let plan = plan(&tree.request(vec![tree.root.clone()])).unwrap();
    NO_PROCESSES.set(false);
    assert!(
        !plan
            .steps
            .iter()
            .any(|step| matches!(step, Step::MoveAgentData { .. }))
    );
    let listed = plan
        .manual
        .iter()
        .filter(|item| item.reason.contains("differ only in case"))
        .count();
    assert_eq!(listed, 2, "{:#?}", plan.manual);
}
