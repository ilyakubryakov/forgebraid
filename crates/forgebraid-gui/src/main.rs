mod app;
mod catalogue;
mod theme;
mod views;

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
    #[arg(
        long,
        value_name = "FILE",
        help = "Watch a JSON or TOML palette (also FORGEBRAID_THEME_FILE)",
        long_help = "Watch a JSON or TOML palette (also FORGEBRAID_THEME_FILE). Set background, foreground, and accent to hex colors such as \"#ABCDEF\". Optional roles are surface, selection, success, warning, and danger."
    )]
    theme_file: Option<PathBuf>,
}

fn main() -> iced::Result {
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
        min_size: Some(Size::new(820.0, 500.0)),
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific {
            application_id: String::from("forgebraid"),
            ..Default::default()
        },
        ..Default::default()
    }
}
