use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use iced::futures::{SinkExt, Stream};
use iced::theme::Palette;
use iced::theme::palette::{Extended, Pair};
use iced::{Color, Theme, stream};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    System,
    Light,
    Dark,
    Nord,
    SolarizedLight,
    File,
}

impl ThemeChoice {
    const BUILT_INS: [Self; 5] = [
        Self::System,
        Self::Light,
        Self::Dark,
        Self::Nord,
        Self::SolarizedLight,
    ];

    pub fn options(has_file: bool) -> Vec<Self> {
        let mut options = Self::BUILT_INS.to_vec();
        if has_file {
            options.push(Self::File);
        }
        options
    }

    pub fn resolve(self, imported: Option<&Theme>) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
            Self::Nord => Some(Theme::Nord),
            Self::SolarizedLight => Some(Theme::SolarizedLight),
            Self::File => imported.cloned(),
        }
    }
}

impl fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Nord => "Nord",
            Self::SolarizedLight => "Solarized Light",
            Self::File => "Theme file",
        })
    }
}

#[derive(Deserialize)]
struct SemanticRoles {
    background: String,
    foreground: String,
    accent: String,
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

impl SemanticRoles {
    fn into_theme(self) -> Result<Theme> {
        let background = color(&self.background, "background")?;
        let defaults = if iced::theme::palette::is_dark(background) {
            Palette::DARK
        } else {
            Palette::LIGHT
        };
        let selection = optional_color(self.selection, "selection")?;
        let surface = optional_color(self.surface, "surface")?;
        let palette = Palette {
            background,
            text: color(&self.foreground, "foreground")?,
            primary: color(&self.accent, "accent")?,
            success: optional_color(self.success.or(self.green), "success")?
                .unwrap_or(defaults.success),
            warning: optional_color(self.warning.or(self.yellow), "warning")?
                .unwrap_or(defaults.warning),
            danger: optional_color(self.danger.or(self.red), "danger")?.unwrap_or(defaults.danger),
        };
        Ok(Theme::custom_with_fn("Theme file", palette, |palette| {
            let mut extended = Extended::generate(palette);
            if let Some(surface) = surface {
                extended.background.weakest = Pair::new(surface, palette.text);
            }
            if let Some(selection) = selection {
                extended.background.strong = Pair::new(selection, palette.text);
            }
            extended
        }))
    }
}

pub fn load_theme(path: &Path) -> Result<Theme> {
    read_palette(path).with_context(|| format!("Cannot load theme file {}", path.display()))
}

fn read_palette(path: &Path) -> Result<Theme> {
    ensure!(fs::metadata(path)?.is_file(), "Expected a regular file");
    let source = fs::read_to_string(path)?;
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
    roles.into_theme()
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
        let current = dir.path().join("current");
        let path = current.join("palette.toml");
        let next = dir.path().join("next");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let replacement = dir.path().join("replacement");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::create_dir(&replacement).unwrap();
        fs::write(first.join("palette.toml"), TOML).unwrap();
        fs::write(
            second.join("palette.toml"),
            TOML.replace("#AABBCC", "#0000FF"),
        )
        .unwrap();
        fs::write(
            replacement.join("palette.toml"),
            TOML.replace("#AABBCC", "#112244"),
        )
        .unwrap();
        symlink(&first, &current).unwrap();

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

            fs::write(&next, TOML.replace("#AABBCC", "#334455")).unwrap();
            fs::rename(&next, &path).unwrap();
            expect_accent(&mut changes, "#334455").await;

            fs::rename(&second, dir.path().join("old")).unwrap();
            fs::rename(&replacement, &second).unwrap();
            expect_accent(&mut changes, "#112244").await;

            fs::write(
                second.join("palette.toml"),
                TOML.replace("#AABBCC", "#002233"),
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
