use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Subcommand;
use forgebraid_core::Config;
use forgebraid_core::selfbuild::{self, Builder};

const DEFAULT_UPSTREAM_REMOTE: &str = "origin";

#[derive(Subcommand)]
pub enum SelfAction {
    /// Show the installed builds, the source folder and the toolchain
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Build the source into a separate folder, test it, check it starts, then switch to it
    Rebuild {
        #[arg(long)]
        skip_tests: bool,
    },
    /// Switch back to the previous build
    Rollback,
    /// Fast-forward the source's local branch to upstream; never merges or rebases
    Update,
}

/// The checkout this binary was built from. Packaged builds (FORGEBRAID_PACKAGED set
/// at build time) do not embed the build machine's path and have no default source.
fn built_from() -> PathBuf {
    if option_env!("FORGEBRAID_PACKAGED").is_some() {
        return PathBuf::new();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_owned)
        .unwrap_or_default()
}

fn install_root() -> Result<PathBuf> {
    Config::data_dir().context("cannot find a data folder")
}

pub fn confirm_start() {
    let (Ok(root), Ok(exe)) = (install_root(), std::env::current_exe()) else {
        return;
    };
    if let Some(dir) = exe.parent() {
        let _ = selfbuild::mark_started(&root, dir);
    }
}

pub fn run(action: SelfAction, config: &Config) -> Result<()> {
    if let Ok(root) = install_root()
        && let Some(restored) = selfbuild::recover(&root, selfbuild::RESTART_GRACE)
    {
        eprintln!(
            "the last build was never started successfully; rolled back to {}",
            restored.display()
        );
    }
    let cargo = PathBuf::from(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    match action {
        SelfAction::Status { json } => {
            let status = selfbuild::status(&install_root()?, &cargo);
            let source = config.resolved_source_dir(&built_from());
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!(
                    "source:   {}{}",
                    source.display(),
                    if selfbuild::is_source(&source) {
                        ""
                    } else {
                        " (not found)"
                    }
                );
                let show = |path: &Option<PathBuf>| {
                    path.as_ref()
                        .map_or("none".to_owned(), |path| path.display().to_string())
                };
                println!("current:  {}", show(&status.current));
                println!("previous: {}", show(&status.previous));
                println!("builds:   {}", status.builds.len());
                if let Some(pending) = &status.pending {
                    println!(
                        "pending:  {} (switched {}s ago, not started yet; rolled back after {}s)",
                        pending.id,
                        pending.age().as_secs(),
                        selfbuild::RESTART_GRACE.as_secs()
                    );
                }
                println!(
                    "cargo:    {}",
                    status.toolchain.cargo.as_deref().unwrap_or("missing")
                );
                println!(
                    "rustc:    {}",
                    status.toolchain.rustc.as_deref().unwrap_or("missing")
                );
            }
            if let Some(hint) = status.toolchain.hint() {
                eprintln!("hint: {hint}");
            }
        }
        SelfAction::Rebuild { skip_tests } => {
            let builder = Builder {
                source: config.resolved_source_dir(&built_from()),
                install_root: install_root()?,
                target_dir: Config::cache_dir()
                    .context("cannot find a cache folder")?
                    .join("target"),
                cargo,
                run_tests: !skip_tests,
            };
            let installed = builder.rebuild()?;
            if installed.dirty_source {
                eprintln!("note: the source has uncommitted changes; they are in this build");
            }
            println!("installed {}", installed.dir.display());
            let restart = selfbuild::restart_command(&builder.install_root, "fbraid", &[]);
            println!(
                "restart with {}; the GUI is {}",
                restart[0].to_string_lossy(),
                selfbuild::current_binary(&builder.install_root, "forgebraid").display()
            );
            println!(
                "if the new build is not started within {} minutes, the next `fbraid self` \
                 command rolls back to the previous one",
                selfbuild::RESTART_GRACE.as_secs() / 60
            );
        }
        SelfAction::Rollback => {
            let restored = selfbuild::rollback(&install_root()?)?;
            println!("current build is now {}", restored.display());
        }
        SelfAction::Update => {
            let source = config.resolved_source_dir(&built_from());
            let remote = config
                .upstream_remote
                .as_deref()
                .unwrap_or(DEFAULT_UPSTREAM_REMOTE);
            let updated = selfbuild::update(&source, remote)?;
            if updated.changed() {
                println!(
                    "{} fast-forwarded to {} ({} -> {})",
                    updated.branch,
                    updated.upstream,
                    short(&updated.from),
                    short(&updated.to)
                );
                println!("run `fbraid self rebuild` to build it");
            } else if updated.local_ahead {
                println!(
                    "{} already contains {} and has local commits on top",
                    updated.branch, updated.upstream
                );
            } else {
                println!("{} is up to date with {}", updated.branch, updated.upstream);
            }
        }
    }
    Ok(())
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}
