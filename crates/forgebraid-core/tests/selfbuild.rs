use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use forgebraid_core::selfbuild::{self, BuildError, Builder};

fn fake_source(dir: &Path) {
    std::fs::create_dir_all(dir.join("crates/forgebraid-core")).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(dir.join("crates/forgebraid-core/Cargo.toml"), "").unwrap();
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn fake_cargo(dir: &Path, binary_body: &str, fail_tests: bool) -> PathBuf {
    let cargo = dir.join("cargo");
    let binary = dir.join("binary-template");
    script(&binary, binary_body);
    script(
        &cargo,
        &format!(
            r#"target=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--target-dir" ]; then target="$2"; shift; fi
  if [ "$1" = "test" ] && [ "{fail}" = "yes" ]; then echo "test failed" >&2; exit 101; fi
  shift
done
mkdir -p "$target/release"
cp "{binary}" "$target/release/fbraid"
cp "{binary}" "$target/release/forgebraid"
"#,
            fail = if fail_tests { "yes" } else { "no" },
            binary = binary.display()
        ),
    );
    cargo
}

fn builder(root: &Path, cargo: PathBuf) -> Builder {
    let source = root.join("source");
    fake_source(&source);
    Builder {
        source,
        install_root: root.join("install"),
        target_dir: root.join("target"),
        cargo,
        run_tests: true,
    }
}

#[test]
fn rebuild_swaps_current_and_keeps_previous_then_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), "echo fbraid 0.1.0", false);
    let builder = builder(root.path(), cargo);

    let first = builder.rebuild().unwrap();
    assert!(first.previous.is_none());
    let current = selfbuild::current_link(&builder.install_root);
    assert_eq!(std::fs::read_link(&current).unwrap(), first.dir);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let second = builder.rebuild().unwrap();
    assert_eq!(second.previous.as_deref(), Some(first.dir.as_path()));
    assert_eq!(std::fs::read_link(&current).unwrap(), second.dir);

    let restored = selfbuild::rollback(&builder.install_root).unwrap();
    assert_eq!(restored, first.dir);
    assert_eq!(std::fs::read_link(&current).unwrap(), first.dir);
    assert_eq!(
        std::fs::read_link(selfbuild::previous_link(&builder.install_root)).unwrap(),
        second.dir
    );
    let status = selfbuild::status(&builder.install_root, &builder.cargo);
    assert_eq!(status.builds.len(), 2);
}

#[test]
fn failing_tests_or_unhealthy_build_leave_current_untouched() {
    let root = tempfile::tempdir().unwrap();
    let good = fake_cargo(root.path(), "echo ok", false);
    let mut builder = builder(root.path(), good);
    let installed = builder.rebuild().unwrap();
    let current = selfbuild::current_link(&builder.install_root);

    let failing_dir = root.path().join("failing");
    std::fs::create_dir_all(&failing_dir).unwrap();
    builder.cargo = fake_cargo(&failing_dir, "echo ok", true);
    assert!(matches!(builder.rebuild(), Err(BuildError::Step { .. })));
    assert_eq!(std::fs::read_link(&current).unwrap(), installed.dir);

    let broken_dir = root.path().join("broken");
    std::fs::create_dir_all(&broken_dir).unwrap();
    builder.cargo = fake_cargo(&broken_dir, "exit 3", false);
    assert!(matches!(builder.rebuild(), Err(BuildError::Unhealthy(_))));
    assert_eq!(std::fs::read_link(&current).unwrap(), installed.dir);
    let status = selfbuild::status(&builder.install_root, &builder.cargo);
    assert_eq!(status.builds.len(), 1, "failed builds leave nothing behind");
}

#[test]
fn refuses_a_folder_that_is_not_the_source() {
    let root = tempfile::tempdir().unwrap();
    let cargo = fake_cargo(root.path(), "echo ok", false);
    let builder = Builder {
        source: root.path().to_owned(),
        install_root: root.path().join("install"),
        target_dir: root.path().join("target"),
        cargo,
        run_tests: false,
    };
    assert!(matches!(builder.rebuild(), Err(BuildError::NotSource(_))));
    assert!(matches!(
        selfbuild::rollback(&builder.install_root),
        Err(BuildError::NoPrevious)
    ));
}
