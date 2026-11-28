// A GUI binary on Windows: no console window behind the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod agent_hub;
mod app;
mod catalogue;
mod management;
mod project_actions;
mod theme;
mod views;
mod worker;

use std::path::PathBuf;

use clap::Parser;
use iced::{Size, window};

#[derive(Clone, Parser)]
#[command(
    name = "forgebraid",
    version,
    about = "Browse projects, Git status, and coding agents"
)]
pub(crate) struct Args {
    #[arg(long, value_name = "DIR", help = "Override the projects root")]
    root: Option<PathBuf>,
    #[arg(long, value_name = "FILE", help = "Use this ForgeBraid config file")]
    config: Option<PathBuf>,
    #[arg(skip)]
    default_config: Option<PathBuf>,
    #[arg(
        long,
        default_value_t = 120,
        value_parser = clap::value_parser!(u64).range(1..=u32::MAX as u64),
        help = "Project scan timeout in seconds"
    )]
    scan_timeout_secs: u64,
    #[arg(
        long,
        value_name = "FILE",
        help = "Watch a JSON or TOML palette (also FORGEBRAID_THEME_FILE)",
        long_help = "Watch a JSON or TOML palette (also FORGEBRAID_THEME_FILE). Set background, foreground, and accent to hex colors such as \"#ABCDEF\". Optional roles are surface, selection, success, warning, and danger."
    )]
    theme_file: Option<PathBuf>,
}

fn main() -> iced::Result {
    forgebraid_core::startup();
    // SAFETY: no other thread exists yet.
    unsafe { forgebraid_core::import_login_path() };
    let args = Args::parse();
    let theme_file = args.theme_file.clone().or_else(|| {
        std::env::var_os("FORGEBRAID_THEME_FILE")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    });

    iced::application(
        move || app::App::new(args.clone(), theme_file.clone()),
        app::App::update,
        views::view,
    )
    .title("ForgeBraid")
    .window(window_settings())
    .theme(app::App::theme)
    .subscription(app::App::subscription)
    .run()
}

fn window_settings() -> window::Settings {
    window::Settings {
        size: Size::new(1200.0, 800.0),
        exit_on_close_request: false,
        icon: window::icon::from_rgba(
            include_bytes!("../../../packaging/icons/forgebraid.rgba").to_vec(),
            64,
            64,
        )
        .ok(),
        min_size: Some(Size::new(820.0, 500.0)),
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific {
            application_id: String::from("forgebraid"),
            ..Default::default()
        },
        ..Default::default()
    }
}
