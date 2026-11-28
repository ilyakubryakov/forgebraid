//! Release tasks: `cargo xtask release [--out DIR] [--url URL] [--only linux]`.
//!
//! Linux artifacts are built here; the tools come from `nix develop` (cargo-zigbuild,
//! zig, nfpm, cargo-about) or the PATH. Binaries target glibc 2.28 through zig, so the .deb, .rpm and
//! tarball run on older distributions too.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    "usage: cargo xtask release [--out DIR] [--url REPO_URL] [--only linux]".into()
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
    let licences = options.out.join("THIRD_PARTY_LICENSES.html");
    run_command(
        Command::new("cargo")
            .current_dir(root)
            .args([
                "about",
                "generate",
                "-c",
                "packaging/about.toml",
                "packaging/about.hbs",
                "-o",
            ])
            .arg(&licences),
    )?;
    let mut artifacts = vec![licences.clone()];
    if wanted(options, "linux") {
        artifacts.extend(linux(root, &version, options, &licences)?);
    }
    for platform in ["macos", "windows"] {
        if wanted(options, platform) && !options.only.is_empty() {
            return Err(format!("{platform} builds are not wired in yet"));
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
    std::fs::write(options.out.join("SHA256SUMS"), sums).map_err(|error| error.to_string())?;
    println!("artifacts in {}:", options.out.display());
    for artifact in &artifacts {
        println!("  {}", artifact.display());
    }
    Ok(())
}

fn linux(root: &Path, version: &str, options: &Options, licences: &Path) -> Result<Vec<PathBuf>> {
    let mut artifacts = Vec::new();
    for (triple, arch, deb_arch) in LINUX_TARGETS {
        let target_dir = root.join("target/dist");
        run_command(
            Command::new("cargo")
                .current_dir(root)
                .env("CARGO_TARGET_DIR", &target_dir)
                .args(["zigbuild", "--locked", "--release", "--target"])
                .arg(format!("{triple}.{GLIBC}"))
                .args(["-p", "forgebraid-cli", "-p", "forgebraid-gui"]),
        )?;
        let bin_dir = target_dir.join(triple).join("release");
        let name = format!("forgebraid-{version}-{arch}-linux");
        let stage = options.out.join(&name);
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
            &root.join("packaging/icons/forgebraid.svg"),
            &stage.join("forgebraid.svg"),
        )?;
        copy(&root.join("LICENSE"), &stage.join("LICENSE"))?;
        copy(&root.join("THIRD_PARTY.md"), &stage.join("THIRD_PARTY.md"))?;
        copy(licences, &stage.join("THIRD_PARTY_LICENSES.html"))?;
        let tarball = options.out.join(format!("{name}.tar.gz"));
        run_command(
            Command::new("tar")
                .current_dir(&options.out)
                .args(["--owner=0", "--group=0", "--sort=name", "-czf"])
                .arg(&tarball)
                .arg(&name),
        )?;
        std::fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
        artifacts.push(tarball.clone());

        for packager in ["deb", "rpm"] {
            run_command(
                Command::new("nfpm")
                    .current_dir(root)
                    .env("VERSION", version)
                    .env("ARCH", deb_arch)
                    .env("BIN_DIR", &bin_dir)
                    .env("LICENSES", licences)
                    .args([
                        "package",
                        "--config",
                        "packaging/linux/nfpm.yaml",
                        "--packager",
                    ])
                    .arg(packager)
                    .arg("--target")
                    .arg(&options.out),
            )?;
        }
        artifacts.extend(newest_with_extension(
            &options.out,
            &["deb", "rpm"],
            version,
        )?);

        if *arch == "x86_64" {
            artifacts.push(pkgbuild_bin(root, version, options, &tarball)?);
            artifacts.push(pkgbuild_source(root, version, options)?);
        }
    }
    Ok(artifacts)
}

fn newest_with_extension(dir: &Path, extensions: &[&str], version: &str) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let matches_extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extensions.contains(&extension));
        let version_variants = [
            version.to_owned(),
            version.replace('-', "~"),
            version.replace('-', "_"),
        ];
        if matches_extension
            && version_variants
                .iter()
                .any(|variant| name.contains(variant.as_str()))
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn render(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_owned(), |text, (key, value)| {
            text.replace(&format!("@{key}@"), value)
        })
}

fn pkgbuild_bin(root: &Path, version: &str, options: &Options, tarball: &Path) -> Result<PathBuf> {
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
    let path = options.out.join("PKGBUILD-bin");
    std::fs::write(&path, text).map_err(|error| error.to_string())?;
    Ok(path)
}

/// The source PKGBUILD needs the checksum of the tag's archive on the forge, which only
/// exists after the tag is pushed; the checksum is a placeholder until then.
fn pkgbuild_source(root: &Path, version: &str, options: &Options) -> Result<PathBuf> {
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
    let path = options.out.join("PKGBUILD");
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
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|error| format!("sha256sum: {error}"))?;
    if !output.status.success() {
        return Err(format!("sha256sum failed for {}", path.display()));
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| "sha256sum printed nothing".into())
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
