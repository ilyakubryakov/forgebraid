use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Subcommand;
use forgebraid_core::Config;
use forgebraid_core::selfbuild::{self, Builder};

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
}

fn built_from() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_owned)
        .unwrap_or_default()
}

fn install_root() -> Result<PathBuf> {
    Config::data_dir().context("cannot find a data folder")
}

pub fn run(action: SelfAction, config: &Config) -> Result<()> {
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
                println!(
                    "cargo:    {}",
                    status.toolchain.cargo.as_deref().unwrap_or("missing")
                );
                println!(
                    "rustc:    {}",
                    status.toolchain.rustc.as_deref().unwrap_or("missing")
                );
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
            println!(
                "run binaries from {}",
                selfbuild::current_link(&builder.install_root).display()
            );
        }
        SelfAction::Rollback => {
            let restored = selfbuild::rollback(&install_root()?)?;
            println!("current build is now {}", restored.display());
        }
    }
    Ok(())
}
