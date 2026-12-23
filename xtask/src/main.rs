//! Release tasks: `cargo xtask release [--out DIR] [--url URL] [--only linux]`.
//! Screenshot world: `cargo xtask demo DIR` (see `demo.rs`).
//!
//! Linux artifacts are built here; the tools come from `nix develop` (cargo-zigbuild,
//! zig, nfpm, cargo-about) or the PATH. Binaries target glibc 2.28 through zig, so the .deb, .rpm and
//! tarball run on older distributions too.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

mod demo;

const GLIBC: &str = "2.28";
const LINUX_TARGETS: &[(&str, &str, &str)] = &[("x86_64-unknown-linux-gnu", "x86_64", "amd64")];
const BINARIES: &[&str] = &["forgebraid", "fbraid"];

type Result<T> = std::result::Result<T, String>;

fn main() {
    if let Err(error) = run(std::env::args().skip(1).collect()) {
        eprintln!("xtask: {error}");
        std::process::exit(1);
    }
}

struct Options {
    out: PathBuf,
    url: String,
    only: Vec<String>,
}

fn run(args: Vec<String>) -> Result<()> {
    let root = workspace_root()?;
    let mut options = Options {
        out: root.join("dist"),
        url: std::env::var("FORGEBRAID_REPO_URL").unwrap_or_default(),
        only: Vec::new(),
    };
    let mut args = args.into_iter();
    let task = args.next().ok_or_else(usage)?;
    if task == "demo" {
        return demo::run(args);
    }
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--out" => options.out = PathBuf::from(value()?),
            "--url" => options.url = value()?,
            "--only" => options.only = value()?.split(',').map(str::to_owned).collect(),
            _ => return Err(usage()),
        }
    }
    match task.as_str() {
        "release" => release(&root, &options),
        _ => Err(usage()),
    }
}

fn usage() -> String {
    format!(
        "usage: cargo xtask release [--out DIR] [--url REPO_URL] [--only linux,macos,windows]\n(macOS: set FORGEBRAID_MAC_HOST to an ssh host, or `local` on a Mac; Windows: run on Windows)\n   or: {}",
        demo::usage()
    )
}

fn workspace_root() -> Result<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| "cannot find the workspace root".into())
}

fn version(root: &Path) -> Result<String> {
    let manifest = std::fs::read_to_string(root.join("crates/forgebraid-cli/Cargo.toml"))
        .map_err(|error| format!("cannot read the CLI manifest: {error}"))?;
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_owned)
        .ok_or_else(|| "no version in crates/forgebraid-cli/Cargo.toml".into())
}

fn wanted(options: &Options, platform: &str) -> bool {
    options.only.is_empty() || options.only.iter().any(|only| only == platform)
}

fn release(root: &Path, options: &Options) -> Result<()> {
    let version = version(root)?;
    std::fs::create_dir_all(&options.out).map_err(|error| error.to_string())?;
    let out = std::path::absolute(&options.out).map_err(|error| error.to_string())?;
    let notices = out.join("notices");
    assemble_notices(root, &notices)?;
    let mut artifacts = Vec::new();
    if wanted(options, "linux") {
        artifacts.extend(linux(root, &version, options, &out, &notices)?);
    }
    if wanted(options, "macos") {
        match std::env::var("FORGEBRAID_MAC_HOST") {
            Ok(host) if !host.is_empty() => {
                artifacts.push(macos(root, &version, &host, &out, &notices)?)
            }
            _ if options.only.iter().any(|only| only == "macos") => {
                return Err("set FORGEBRAID_MAC_HOST to an ssh host that is a Mac".into());
            }
            _ => eprintln!("xtask: skipping macOS, FORGEBRAID_MAC_HOST is not set"),
        }
    }
    if wanted(options, "windows") {
        if cfg!(windows) {
            artifacts.push(windows(root, &version, &out, &notices)?);
        } else if options.only.iter().any(|only| only == "windows") {
            return Err("the Windows build runs on Windows (the CI Windows runner)".into());
        } else {
            eprintln!("xtask: skipping Windows, it is built on Windows");
        }
    }
    let mut sums = String::new();
    for artifact in &artifacts {
        let name = artifact
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _ = writeln!(sums, "{}  {name}", sha256(artifact)?);
    }
    std::fs::write(out.join("SHA256SUMS"), sums).map_err(|error| error.to_string())?;
    println!("artifacts in {}:", out.display());
    for artifact in &artifacts {
        println!("  {}", artifact.display());
    }
    if wanted(options, "linux") {
        println!(
            "  {} (fill in its source checksum after the tag is published)",
            out.join("PKGBUILD").display()
        );
    }
    Ok(())
}

/// Every notice a binary distribution has to carry: ForgeBraid's licence, the bundled
/// assets' licences (icons, palettes, syntaxes, themes), the licence texts of all Rust
/// dependencies (cargo-about) and the NOTICE files Apache-licensed crates ship.
fn assemble_notices(root: &Path, notices: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(notices);
    std::fs::create_dir_all(notices.join("rust-crates")).map_err(|error| error.to_string())?;
    for (from, to) in [
        ("LICENSE", "LICENSE"),
        ("THIRD_PARTY.md", "THIRD_PARTY.md"),
        (
            "crates/forgebraid-gui/assets/icons/LICENSE",
            "lucide-LICENSE",
        ),
        (
            "crates/forgebraid-gui/assets/icons/LICENSE.feather",
            "feather-LICENSE",
        ),
        (
            "crates/forgebraid-gui/assets/themes/LICENSE.omarchy",
            "omarchy-LICENSE",
        ),
        (
            "packaging/notices/two-face-0.4.5-acknowledgements.md",
            "two-face-0.4.5-acknowledgements.md",
        ),
        (
            "packaging/notices/syntect-default-themes.md",
            "syntect-default-themes.md",
        ),
    ] {
        copy(&root.join(from), &notices.join(to))?;
    }
    run_command(
        Command::new("cargo")
            .current_dir(root)
            .args([
                "about",
                "generate",
                "--locked",
                "-c",
                "packaging/about.toml",
                "packaging/about.hbs",
                "-o",
            ])
            .arg(notices.join("THIRD_PARTY_LICENSES.html")),
    )?;
    let metadata = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--locked", "--format-version", "1"])
        .output()
        .map_err(|error| format!("cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(format!("cargo metadata failed with {}", metadata.status));
    }
    let text = String::from_utf8_lossy(&metadata.stdout);
    for manifest in text.split("\"manifest_path\":\"").skip(1) {
        let Some(path) = manifest.split('"').next() else {
            continue;
        };
        let Some(dir) = Path::new(path).parent() else {
            continue;
        };
        if dir.starts_with(root) {
            continue;
        }
        let crate_name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        for candidate in ["NOTICE", "NOTICE.txt", "NOTICE.md"] {
            let notice = dir.join(candidate);
            if notice.is_file() {
                copy(
                    &notice,
                    &notices
                        .join("rust-crates")
                        .join(format!("{crate_name}-{candidate}")),
                )?;
            }
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|error| error.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = to.join(entry.file_name());
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            copy_tree(&entry.path(), &target)?;
        } else {
            copy(&entry.path(), &target)?;
        }
    }
    Ok(())
}

fn linux(
    root: &Path,
    version: &str,
    options: &Options,
    out: &Path,
    notices: &Path,
) -> Result<Vec<PathBuf>> {
    let mut artifacts = Vec::new();
    for (triple, arch, deb_arch) in LINUX_TARGETS {
        let target_dir = root.join("target/dist");
        run_command(
            Command::new("cargo")
                .current_dir(root)
                .env("CARGO_TARGET_DIR", &target_dir)
                .env("FORGEBRAID_PACKAGED", "1")
                .env_remove("LIBSQLITE3_SYS_USE_PKG_CONFIG")
                .env_remove("ZSTD_SYS_USE_PKG_CONFIG")
                .args(["zigbuild", "--locked", "--release", "--target"])
                .arg(format!("{triple}.{GLIBC}"))
                .args(["-p", "forgebraid-cli", "-p", "forgebraid-gui"]),
        )?;
        let bin_dir = target_dir.join(triple).join("release");
        let name = format!("forgebraid-{version}-{arch}-linux");
        let stage = out.join(&name);
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|error| error.to_string())?;
        for binary in BINARIES {
            copy(&bin_dir.join(binary), &stage.join(binary))?;
        }
        copy(
            &root.join("packaging/linux/forgebraid.desktop"),
            &stage.join("forgebraid.desktop"),
        )?;
        copy(
            &root.join("packaging/icons/forgebraid-linux.svg"),
            &stage.join("forgebraid.svg"),
        )?;
        copy(
            &root.join("packaging/icons/forgebraid-symbolic.svg"),
            &stage.join("forgebraid-symbolic.svg"),
        )?;
        copy(&root.join("LICENSE"), &stage.join("LICENSE"))?;
        copy_tree(notices, &stage.join("notices"))?;
        let tarball = out.join(format!("{name}.tar.gz"));
        run_command(
            Command::new("tar")
                .current_dir(out)
                .args(["--owner=0", "--group=0", "--sort=name", "-czf"])
                .arg(&tarball)
                .arg(&name),
        )?;
        std::fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
        artifacts.push(tarball.clone());

        let rpm_arch = if *arch == "x86_64" {
            "x86_64"
        } else {
            "aarch64"
        };
        let rpm_version = version.replace('-', "~");
        for (packager, file) in [
            (
                "deb",
                format!("forgebraid_{}_{deb_arch}.deb", version.replace('-', "~")),
            ),
            ("rpm", format!("forgebraid-{rpm_version}-1.{rpm_arch}.rpm")),
        ] {
            let target = out.join(file);
            let _ = std::fs::remove_file(&target);
            run_command(
                Command::new("nfpm")
                    .current_dir(root)
                    .env("VERSION", version)
                    .env("ARCH", deb_arch)
                    .env("BIN_DIR", &bin_dir)
                    .env("NOTICES", notices)
                    .args([
                        "package",
                        "--config",
                        "packaging/linux/nfpm.yaml",
                        "--packager",
                    ])
                    .arg(packager)
                    .arg("--target")
                    .arg(&target),
            )?;
            artifacts.push(target);
        }

        if *arch == "x86_64" {
            artifacts.push(pkgbuild_bin(root, version, options, out, &tarball)?);
            pkgbuild_source(root, version, options, out)?;
        }
    }
    Ok(artifacts)
}

/// Builds forgebraid.exe (icon and manifest from the GUI's build script) and fbraid.exe
/// on this Windows machine and zips them with the licence notices.
fn windows(root: &Path, version: &str, out: &Path, notices: &Path) -> Result<PathBuf> {
    let target_dir = root.join("target").join("dist");
    run_command(
        Command::new("cargo")
            .current_dir(root)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env("FORGEBRAID_PACKAGED", "1")
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "forgebraid-cli",
                "-p",
                "forgebraid-gui",
            ]),
    )?;
    let name = format!("ForgeBraid-{version}-x86_64-windows");
    let stage = out.join(&name);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|error| error.to_string())?;
    for binary in BINARIES {
        let file = format!("{binary}.exe");
        copy(&target_dir.join("release").join(&file), &stage.join(&file))?;
    }
    copy(&root.join("LICENSE"), &stage.join("LICENSE.txt"))?;
    copy_tree(notices, &stage.join("notices"))?;
    let zip = out.join(format!("{name}.zip"));
    let _ = std::fs::remove_file(&zip);
    run_command(
        Command::new("tar")
            .current_dir(out)
            .args(["-a", "-c", "-f"])
            .arg(&zip)
            .arg(&name),
    )?;
    std::fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
    Ok(zip)
}

/// Builds the .app and .dmg on a Mac over ssh from the committed tree (HEAD), so the
/// build is reproducible from git; uncommitted changes are not part of it.
fn macos(root: &Path, version: &str, host: &str, out: &Path, notices: &Path) -> Result<PathBuf> {
    if host == "local" {
        let output = Command::new("sh")
            .current_dir(root)
            .arg("packaging/macos/build.sh")
            .arg(version)
            .arg(notices)
            .arg(out)
            .stderr(std::process::Stdio::inherit())
            .output()
            .map_err(|error| format!("packaging/macos/build.sh: {error}"))?;
        if !output.status.success() {
            return Err("the macOS build failed".into());
        }
        return String::from_utf8_lossy(&output.stdout)
            .lines()
            .last()
            .map(|line| PathBuf::from(line.trim()))
            .ok_or_else(|| "the macOS build printed no .dmg path".into());
    }
    let remote = "forgebraid-release";
    run_command(Command::new("ssh").args([
        host,
        &format!("rm -rf ~/build/{remote} && mkdir -p ~/build/{remote}/src ~/build/{remote}/notices ~/build/{remote}/out"),
    ]))?;
    pipe(
        Command::new("git")
            .current_dir(root)
            .args(["archive", "--format=tar", "HEAD"]),
        Command::new("ssh").args([host, &format!("tar -xf - -C ~/build/{remote}/src")]),
    )?;
    pipe(
        Command::new("tar")
            .current_dir(notices)
            .args(["-cf", "-", "."]),
        Command::new("ssh").args([host, &format!("tar -xf - -C ~/build/{remote}/notices")]),
    )?;
    let output = Command::new("ssh")
        .args([
            host,
            &format!(
                "cd ~/build/{remote}/src && sh packaging/macos/build.sh {version} ~/build/{remote}/notices ~/build/{remote}/out"
            ),
        ])
        .output()
        .map_err(|error| format!("ssh {host}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "macOS build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let remote_dmg = String::from_utf8_lossy(&output.stdout)
        .lines()
        .last()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let name = Path::new(&remote_dmg)
        .file_name()
        .ok_or_else(|| format!("the macOS build printed no .dmg path: {remote_dmg:?}"))?
        .to_owned();
    let local = out.join(name);
    run_command(
        Command::new("scp")
            .arg("-q")
            .arg(format!("{host}:{remote_dmg}"))
            .arg(&local),
    )?;
    Ok(local)
}

fn pipe(from: &mut Command, to: &mut Command) -> Result<()> {
    use std::process::Stdio;
    let mut producer = from
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{from:?}: {error}"))?;
    let stdout = producer.stdout.take().ok_or("no stdout")?;
    let status = to
        .stdin(stdout)
        .status()
        .map_err(|error| format!("{to:?}: {error}"))?;
    let produced = producer.wait().map_err(|error| error.to_string())?;
    if status.success() && produced.success() {
        Ok(())
    } else {
        Err(format!("{from:?} | {to:?} failed"))
    }
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_owned(), |text, (key, value)| {
            text.replace(&format!("@{key}@"), value)
        })
}

fn pkgbuild_bin(
    root: &Path,
    version: &str,
    options: &Options,
    out: &Path,
    tarball: &Path,
) -> Result<PathBuf> {
    let template = read(&root.join("packaging/arch/PKGBUILD.bin.in"))?;
    let asset = tarball
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let asset_url = if options.url.is_empty() {
        asset.clone()
    } else {
        format!("{}/releases/download/v{version}/{asset}", options.url)
    };
    let text = render(
        &template,
        &[
            ("PKGVER", &version.replace('-', "")),
            ("VERSION", version),
            ("URL", &options.url),
            ("ASSET_URL", &asset_url),
            ("SHA256", &sha256(tarball)?),
        ],
    );
    let path = out.join("PKGBUILD-bin");
    std::fs::write(&path, text).map_err(|error| error.to_string())?;
    Ok(path)
}

/// The source PKGBUILD needs the checksum of the tag's archive on the forge, which only
/// exists after the tag is pushed; the checksum is a placeholder until then.
fn pkgbuild_source(root: &Path, version: &str, options: &Options, out: &Path) -> Result<PathBuf> {
    let template = read(&root.join("packaging/arch/PKGBUILD.in"))?;
    let text = render(
        &template,
        &[
            ("PKGVER", &version.replace('-', "")),
            ("VERSION", version),
            ("URL", &options.url),
            ("SOURCE_SHA256", "FILL-IN-AFTER-THE-TAG-IS-PUBLISHED"),
        ],
    );
    let path = out.join("PKGBUILD");
    std::fs::write(&path, text).map_err(|error| error.to_string())?;
    Ok(path)
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|error| format!("copy {} -> {}: {error}", from.display(), to.display()))
}

fn sha256(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn run_command(command: &mut Command) -> Result<()> {
    let shown = format!("{command:?}");
    let status = command
        .status()
        .map_err(|error| format!("cannot start {shown}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{shown} failed with {status}"))
    }
}
