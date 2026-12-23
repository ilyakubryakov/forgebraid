use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iced::futures::{SinkExt, Stream};
use iced::theme::Palette;
use iced::theme::palette::{Extended, Pair};
use iced::{Color, Theme, stream};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeChoice {
    System,
    ControlCenter,
    Light,
    Dark,
    Nord,
    SolarizedLight,
    File,
    Bundled(u8),
}

impl ThemeChoice {
    pub fn standard_options(has_file: bool) -> impl Iterator<Item = Self> {
        [
            Self::System,
            Self::ControlCenter,
            Self::Light,
            Self::Dark,
            Self::Nord,
            Self::SolarizedLight,
        ]
        .into_iter()
        .chain(has_file.then_some(Self::File))
    }

    pub fn bundled_options(dark: bool) -> impl Iterator<Item = Self> {
        BUNDLED
            .iter()
            .enumerate()
            .filter_map(move |(index, theme)| {
                (theme.extended_palette().is_dark == dark).then_some(Self::Bundled(
                    u8::try_from(index).expect("bundled theme index"),
                ))
            })
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ControlCenter => "oninix",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Nord => "iced-nord",
            Self::SolarizedLight => "solarized-light",
            Self::File => "file",
            Self::Bundled(index) => BUNDLED_SOURCES[usize::from(index)].0,
        }
    }

    pub fn from_id(id: &str, has_file: bool) -> Option<Self> {
        Self::standard_options(has_file)
            .find(|choice| choice.id() == id)
            .or_else(|| {
                BUNDLED_SOURCES
                    .iter()
                    .position(|(key, _, _)| *key == id)
                    .map(|index| Self::Bundled(u8::try_from(index).expect("bundled theme index")))
            })
    }

    pub fn resolve(self, imported: Option<&Theme>) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
            Self::Nord => Some(Theme::Nord),
            Self::SolarizedLight => Some(Theme::SolarizedLight),
            Self::File | Self::ControlCenter => imported.cloned(),
            Self::Bundled(index) => BUNDLED.get(usize::from(index)).cloned(),
        }
    }
}

impl fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::System => "System",
            Self::ControlCenter => "Follow OniNix Control Center",
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Nord => "Nord",
            Self::SolarizedLight => "Solarized Light",
            Self::File => "Theme file",
            Self::Bundled(index) => BUNDLED_SOURCES[usize::from(*index)].1,
        })
    }
}

macro_rules! bundled_sources {
    ($($slug:literal => $name:literal),+ $(,)?) => {
        &[$(($slug, $name, include_str!(concat!("../assets/themes/", $slug, ".toml")))),+]
    };
}

const BUNDLED_SOURCES: &[(&str, &str, &str)] = bundled_sources![
    "catppuccin" => "Catppuccin",
    "catppuccin-latte" => "Catppuccin Latte",
    "ethereal" => "Ethereal",
    "everforest" => "Everforest",
    "flexoki-light" => "Flexoki Light",
    "graphite" => "Graphite",
    "gruvbox" => "Gruvbox",
    "hackerman" => "Hackerman",
    "jade-horse" => "Jade Horse",
    "kanagawa" => "Kanagawa",
    "kanagawa-dragon" => "Kanagawa Dragon",
    "kanagawa-lotus" => "Kanagawa Lotus",
    "last-horizon" => "Last Horizon",
    "lumon" => "Lumon",
    "lupine" => "Lupine",
    "matte-black" => "Matte Black",
    "miasma" => "Miasma",
    "nord" => "Nord (Omarchy)",
    "omnissiah" => "Omnissiah",
    "retro-82" => "Retro 82",
    "ristretto" => "Ristretto",
    "rose-pine" => "Rosé Pine",
    "solitude" => "Solitude",
    "starship" => "Starship",
    "tokyo-night" => "Tokyo Night",
    "vantablack" => "Vantablack",
    "white" => "White",
];

static BUNDLED: LazyLock<Vec<Theme>> = LazyLock::new(|| {
    BUNDLED_SOURCES
        .iter()
        .map(|(_, name, source)| {
            let parse = || -> Result<Theme> {
                let mut bundled: BundledRoles = toml::from_str(source)?;
                bundled.roles.foreground = bundled.roles.foreground.or(bundled.white);
                bundled.roles.accent = bundled.roles.accent.or(bundled.blue);
                bundled.roles.into_theme(name, Some(bundled.mode))
            };
            parse().unwrap_or_else(|error| panic!("Invalid bundled theme {name}: {error:#}"))
        })
        .collect()
});

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Dark,
    Light,
}

#[derive(Deserialize)]
struct BundledRoles {
    mode: Mode,
    white: Option<String>,
    blue: Option<String>,
    #[serde(flatten)]
    roles: SemanticRoles,
}

#[derive(Deserialize)]
struct SemanticRoles {
    background: String,
    foreground: Option<String>,
    accent: Option<String>,
    #[serde(alias = "window_background", alias = "windowBackground")]
    surface: Option<String>,
    selection: Option<String>,
    #[serde(alias = "statusAvailable", alias = "status_available")]
    success: Option<String>,
    #[serde(alias = "statusWarning", alias = "status_warning")]
    warning: Option<String>,
    #[serde(alias = "statusUrgent", alias = "status_urgent")]
    danger: Option<String>,
    green: Option<String>,
    yellow: Option<String>,
    red: Option<String>,
}

fn color(value: &str, role: &str) -> Result<Color> {
    ensure!(
        value.strip_prefix('#').is_some_and(|hex| {
            matches!(hex.len(), 3 | 6) && hex.bytes().all(|digit| digit.is_ascii_hexdigit())
        }),
        "Invalid {role} color. Use #RGB or #RRGGBB."
    );
    value
        .parse()
        .with_context(|| format!("Invalid {role} color"))
}

fn optional_color(value: Option<String>, role: &str) -> Result<Option<Color>> {
    value.as_deref().map(|value| color(value, role)).transpose()
}

pub fn ensure_text_contrast(mut pair: Pair) -> Pair {
    if pair.text.relative_contrast(pair.color) < 4.5 {
        pair.text = if Color::WHITE.relative_contrast(pair.color)
            >= Color::BLACK.relative_contrast(pair.color)
        {
            Color::WHITE
        } else {
            Color::BLACK
        };
    }
    pair
}

impl SemanticRoles {
    fn into_theme(self, name: &'static str, mode: Option<Mode>) -> Result<Theme> {
        let background = color(&self.background, "background")?;
        let dark = mode.map_or_else(
            || iced::theme::palette::is_dark(background),
            |mode| matches!(mode, Mode::Dark),
        );
        let defaults = if dark { Palette::DARK } else { Palette::LIGHT };
        let selection = optional_color(self.selection, "selection")?;
        let surface = optional_color(self.surface, "surface")?;
        let palette = Palette {
            background,
            text: color(
                self.foreground
                    .as_deref()
                    .context("Missing foreground color")?,
                "foreground",
            )?,
            primary: color(
                self.accent.as_deref().context("Missing accent color")?,
                "accent",
            )?,
            success: optional_color(self.success.or(self.green), "success")?
                .unwrap_or(defaults.success),
            warning: optional_color(self.warning.or(self.yellow), "warning")?
                .unwrap_or(defaults.warning),
            danger: optional_color(self.danger.or(self.red), "danger")?.unwrap_or(defaults.danger),
        };
        Ok(Theme::custom_with_fn(name, palette, |palette| {
            let mut extended = Extended::generate(palette);
            extended.is_dark = dark;
            if let Some(surface) = surface {
                extended.background.weakest = Pair::new(surface, palette.text);
            }
            if let Some(selection) = selection {
                extended.background.strong = Pair::new(selection, palette.text);
            }
            for pair in [
                &mut extended.background.base,
                &mut extended.background.weakest,
                &mut extended.background.weaker,
                &mut extended.background.weak,
                &mut extended.background.neutral,
                &mut extended.background.strong,
                &mut extended.background.stronger,
                &mut extended.background.strongest,
                &mut extended.primary.base,
                &mut extended.primary.weak,
                &mut extended.primary.strong,
                &mut extended.success.base,
                &mut extended.success.weak,
                &mut extended.success.strong,
                &mut extended.warning.base,
                &mut extended.warning.weak,
                &mut extended.warning.strong,
                &mut extended.danger.base,
                &mut extended.danger.weak,
                &mut extended.danger.strong,
            ] {
                *pair = ensure_text_contrast(*pair);
            }
            extended
        }))
    }
}

pub fn control_center_file(gui_state: &Path, saved: Option<&str>) -> Option<PathBuf> {
    let app_state = gui_state.parent()?;
    if !app_state.is_absolute() || app_state.file_name()? != "forgebraid" {
        return None;
    }
    // Keep the unresolved path so replacing the current symlink changes the palette.
    let path = app_state
        .parent()?
        .join("theme/current/quickshell-colors.json");
    (saved == Some(ThemeChoice::ControlCenter.id()) || path.is_file()).then_some(path)
}

pub fn load_theme(path: &Path) -> Result<Theme> {
    read_palette(path).with_context(|| format!("Cannot load theme file {}", path.display()))
}

fn read_palette(path: &Path) -> Result<Theme> {
    const LIMIT: u64 = 1024 * 1024;
    ensure!(fs::metadata(path)?.is_file(), "Expected a regular file");
    let mut source = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut source)?;
    ensure!(source.len() as u64 <= LIMIT, "Palette exceeds 1 MiB");
    let source = std::str::from_utf8(&source)?;
    let mut content = source.trim_start_matches('\u{feff}').trim_start();
    // Some palette generators write a line comment before the JSON object.
    while content.starts_with("//") {
        content = content
            .split_once('\n')
            .map_or("", |(_, rest)| rest.trim_start());
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let roles: SemanticRoles = if extension.eq_ignore_ascii_case("json") || content.starts_with('{')
    {
        serde_json::from_str(content)?
    } else {
        toml::from_str(content)?
    };
    roles.into_theme("Theme file", None)
}

pub fn watch(path: &Path) -> impl Stream<Item = Result<Theme, String>> + use<> {
    let path = path.to_owned();
    stream::channel(1, async move |mut output| {
        let (notify, mut events) = tokio::sync::mpsc::channel(1);
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if !matches!(event, Ok(event) if matches!(event.kind, EventKind::Access(_))) {
                    let _ = notify.try_send(());
                }
            })
            .ok();
        let mut watching = HashMap::new();
        let mut last = None;

        loop {
            let file = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                if let Some(watcher) = &mut watcher {
                    sync_watches(watcher, &mut watching, &file);
                }
                let result = load_theme(&file).map_err(|error| format!("{error:#}"));
                (watcher, watching, result)
            })
            .await;
            let current = match result {
                Ok((next_watcher, next_watching, current)) => {
                    watcher = next_watcher;
                    watching = next_watching;
                    current
                }
                Err(error) => {
                    let _ = output
                        .send(Err(format!("Theme watcher stopped: {error}")))
                        .await;
                    break;
                }
            };
            if last.as_ref() != Some(&current) {
                if output.send(current.clone()).await.is_err() {
                    break;
                }
                last = Some(current);
            }

            let fallback = Duration::from_secs(3);
            match tokio::time::timeout(fallback, events.recv()).await {
                Ok(Some(())) => tokio::time::sleep(Duration::from_millis(75)).await,
                Ok(None) => tokio::time::sleep(fallback).await,
                Err(_) => {}
            }
        }
    })
}

#[cfg(unix)]
type DirectoryIdentity = (u64, u64);
#[cfg(not(unix))]
type DirectoryIdentity = Option<std::time::SystemTime>;

fn directory_identity(dir: &Path) -> Option<DirectoryIdentity> {
    let metadata = fs::metadata(dir).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        Some(metadata.created().ok())
    }
}

fn sync_watches(
    watcher: &mut RecommendedWatcher,
    watching: &mut HashMap<PathBuf, DirectoryIdentity>,
    path: &Path,
) {
    let needed: HashMap<_, _> = watch_directories(path)
        .into_iter()
        .filter_map(|dir| directory_identity(&dir).map(|identity| (dir, identity)))
        .collect();
    watching.retain(|dir, identity| {
        needed.get(dir) == Some(identity) || {
            let _ = watcher.unwatch(dir);
            false
        }
    });
    for (dir, identity) in needed {
        if let Entry::Vacant(entry) = watching.entry(dir)
            && watcher
                .watch(entry.key(), RecursiveMode::NonRecursive)
                .is_ok()
        {
            entry.insert(identity);
        }
    }
}

fn watch_directories(path: &Path) -> HashSet<PathBuf> {
    let mut dirs = HashSet::new();
    if let Some(parent) = path
        .ancestors()
        .skip(1)
        .find_map(|dir| fs::canonicalize(dir).ok())
    {
        dirs.insert(parent);
    }
    if let Ok(target) = fs::canonicalize(path)
        && let Some(parent) = target.parent()
    {
        dirs.insert(parent.to_owned());
    }
    // A palette path can pass through a symlinked directory that gets replaced atomically.
    for link in path
        .ancestors()
        .filter(|entry| fs::symlink_metadata(entry).is_ok_and(|metadata| metadata.is_symlink()))
    {
        if let Some(parent) = link.parent().and_then(|dir| fs::canonicalize(dir).ok()) {
            dirs.insert(parent);
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = r##"
background = "#112233"
foreground = "#EEE"
accent = "#AABBCC"
window_background = "#223344"
selection = "#334455"
yellow = "#FFCC00"
"##;

    #[test]
    fn reads_toml_semantic_roles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("palette.toml");
        fs::write(&path, TOML).unwrap();

        let theme = load_theme(&path).unwrap();
        let palette = theme.palette();
        assert_eq!(palette.background, Color::from_rgb8(0x11, 0x22, 0x33));
        assert_eq!(palette.text, Color::from_rgb8(0xEE, 0xEE, 0xEE));
        assert_eq!(palette.primary, Color::from_rgb8(0xAA, 0xBB, 0xCC));
        assert_eq!(palette.warning, Color::from_rgb8(0xFF, 0xCC, 0x00));
        assert_eq!(palette.success, Palette::DARK.success);
        assert_eq!(
            theme.extended_palette().background.weakest.color,
            Color::from_rgb8(0x22, 0x33, 0x44)
        );
        assert_eq!(
            theme.extended_palette().background.strong.color,
            Color::from_rgb8(0x33, 0x44, 0x55)
        );
    }

    #[test]
    fn reads_generated_json_without_a_file_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("current");
        fs::write(
            &path,
            r##"// Generated palette
{
    "background": "#FFF",
    "foreground": "#123",
    "accent": "#057",
    "statusUrgent": "#F35",
    "red": "#D47",
    "windowBackground": "#EFE",
    "otherRole": "ignored"
}"##,
        )
        .unwrap();
        let theme = load_theme(&path).unwrap();
        assert_eq!(theme.palette().danger, Color::from_rgb8(0xFF, 0x33, 0x55));
        assert_eq!(theme.palette().success, Palette::LIGHT.success);
        assert_eq!(
            theme.extended_palette().background.weakest.color,
            Color::from_rgb8(0xEE, 0xFF, 0xEE)
        );
    }

    #[test]
    fn reports_malformed_palettes_and_invalid_role_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("palette.json");
        for (source, error) in [
            ("{", "EOF"),
            (r##"{"background":"#fff"}"##, "foreground"),
            (
                r##"{"background":"#fff","foreground":"#éx","accent":"#333"}"##,
                "Invalid foreground color",
            ),
        ] {
            fs::write(&path, source).unwrap();
            let report = format!("{:#}", load_theme(&path).unwrap_err());
            assert!(report.contains(error), "{report}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn watches_file_replacements_and_rebinds_replaced_directories() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("theme/current");
        fs::create_dir(current.parent().unwrap()).unwrap();
        let state = dir.path().join("forgebraid/gui.json");
        let json = r##"{"background":"#111","foreground":"#eee","accent":"#AABBCC"}"##;
        let next = dir.path().join("next");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let replacement = dir.path().join("replacement");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::create_dir(&replacement).unwrap();
        fs::write(first.join("quickshell-colors.json"), json).unwrap();
        fs::write(
            second.join("quickshell-colors.json"),
            json.replace("#AABBCC", "#0000FF"),
        )
        .unwrap();
        fs::write(
            replacement.join("quickshell-colors.json"),
            json.replace("#AABBCC", "#112244"),
        )
        .unwrap();
        symlink(&first, &current).unwrap();
        let path = control_center_file(&state, None).unwrap();
        assert_eq!(path, current.join("quickshell-colors.json"));

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let changes = watch(&path);
            iced::futures::pin_mut!(changes);
            expect_accent(&mut changes, "#AABBCC").await;
            symlink(&second, &next).unwrap();
            fs::rename(&next, &current).unwrap();
            expect_accent(&mut changes, "#0000FF").await;

            fs::write(&next, json.replace("#AABBCC", "#334455")).unwrap();
            fs::rename(&next, &path).unwrap();
            expect_accent(&mut changes, "#334455").await;

            fs::rename(&second, dir.path().join("old")).unwrap();
            fs::rename(&replacement, &second).unwrap();
            expect_accent(&mut changes, "#112244").await;

            fs::write(
                second.join("quickshell-colors.json"),
                json.replace("#AABBCC", "#002233"),
            )
            .unwrap();
            expect_accent(&mut changes, "#002233").await;
        });
    }

    #[cfg(unix)]
    async fn expect_accent(
        changes: &mut (impl Stream<Item = Result<Theme, String>> + Unpin),
        expected: &str,
    ) {
        use iced::futures::StreamExt;

        let theme = tokio::time::timeout(Duration::from_secs(2), changes.next())
            .await
            .expect("filesystem notification")
            .expect("theme stream")
            .expect("valid theme");
        assert_eq!(theme.palette().primary, color(expected, "accent").unwrap());
    }
}
