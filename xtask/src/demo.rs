//! `cargo xtask demo DIR [--now TIME]`: a made-up developer setup for screenshots.
//!
//! Everything is written under DIR: a home folder with Claude Code, Codex and
//! Antigravity data, a projects root with git repositories in varied states, and a
//! ForgeBraid config and tags file. The environment printed at the end (and saved as
//! `demo-env.sh` and `demo-env.ps1`) points the app at that home only. The same DIR
//! and `--now` give the same world, commit hashes included.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::Result;

const MINUTE: i64 = 60;
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

const OWNER: Person = Person {
    name: "Mira Kestrel",
    email: "mira@kestrel.example",
};
const COLLEAGUE: Person = Person {
    name: "Theo Brandt",
    email: "theo.brandt@acme-corp.example",
};
const PERSONAL_REMOTES: &[&str] = &["github.com/mirakestrel", "git.kestrel.example"];

/// Variables that would send ForgeBraid to the real agent data or theme. Without them
/// the agent folders are found under the demo home.
const CLEARED_ENV: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
    "CLAUDE_CODE_REMOTE_MEMORY_DIR",
    "FORGEBRAID_THEME_FILE",
    "GIT_ALLOW_PROTOCOL",
];

struct Person {
    name: &'static str,
    email: &'static str,
}

type Files<'a> = &'a [(&'a str, &'a str)];

pub fn usage() -> &'static str {
    "cargo xtask demo DIR [--now YYYY-MM-DD[THH:MM[:SS]]] [--home-name NAME]"
}

pub fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let mut dir = None;
    let mut now = None;
    let mut home_name = None;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--now" => now = Some(parse_time(&args.next().ok_or("--now needs a value")?)?),
            "--home-name" => home_name = Some(args.next().ok_or("--home-name needs a value")?),
            _ if dir.is_none() && !arg.starts_with('-') => dir = Some(PathBuf::from(arg)),
            _ => return Err(format!("usage: {}", usage())),
        }
    }
    let dir = dir.ok_or_else(|| format!("usage: {}", usage()))?;
    let now = match now {
        Some(now) => now,
        None => current_hour()?,
    };
    if let Some(name) = &home_name
        && (name.starts_with('.')
            || !matches!(
                Path::new(name).components().collect::<Vec<_>>()[..],
                [std::path::Component::Normal(_)]
            )
            || name.contains(['/', '\\', ':']))
    {
        return Err("--home-name is a plain folder name".into());
    }
    let world = World::create(&dir, home_name.as_deref(), now)?;
    world.build()?;
    world.finish()
}

struct World {
    root: PathBuf,
    home: PathBuf,
    projects: PathBuf,
    now: i64,
    claude_projects: RefCell<Vec<PathBuf>>,
    codex_projects: RefCell<Vec<PathBuf>>,
    codex_index: RefCell<String>,
    antigravity_rows: RefCell<Vec<AntigravityRow>>,
}

struct AntigravityRow {
    id: String,
    title: String,
    modified: i64,
    workspace: String,
    steps: i64,
}

impl World {
    /// Without a home name DIR must be new or empty and the home is DIR/home. With one,
    /// DIR is an existing folder such as /Users/Shared, DIR/NAME must not exist, and
    /// everything, the env scripts included, is written inside DIR/NAME.
    fn create(dir: &Path, home_name: Option<&str>, now: i64) -> Result<Self> {
        let lexical: PathBuf = dir.components().collect();
        if lexical
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(format!("{} is a link; give a real folder", dir.display()));
        }
        if dir
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(format!(
                "{} contains `..`; give a plain path",
                dir.display()
            ));
        }
        let (root, home) = if let Some(name) = home_name {
            let home = canonical(dir)?.join(name);
            if home.symlink_metadata().is_ok() {
                return Err(format!("{} exists; give a new name", home.display()));
            }
            std::fs::create_dir(&home).map_err(|error| io(&home, error))?;
            (home.clone(), home)
        } else {
            if dir.exists() {
                let mut entries = std::fs::read_dir(dir).map_err(|error| io(dir, error))?;
                if entries.next().is_some() {
                    return Err(format!(
                        "{} is not empty; give a new or empty folder",
                        dir.display()
                    ));
                }
            }
            std::fs::create_dir_all(dir).map_err(|error| io(dir, error))?;
            let root = canonical(dir)?;
            let home = root.join("home");
            (root, home)
        };
        Ok(Self {
            projects: home.join("Projects"),
            home,
            root,
            now,
            claude_projects: RefCell::default(),
            codex_projects: RefCell::default(),
            codex_index: RefCell::default(),
            antigravity_rows: RefCell::default(),
        })
    }

    fn inside(&self, path: &Path) -> Result<()> {
        let escapes = path
            .components()
            .any(|component| component == Component::ParentDir);
        if path.starts_with(&self.root) && !escapes {
            Ok(())
        } else {
            Err(format!(
                "refusing to touch {} outside {}",
                path.display(),
                self.root.display()
            ))
        }
    }

    fn write(&self, path: &Path, text: &str) -> Result<()> {
        self.inside(path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
        }
        std::fs::write(path, text).map_err(|error| io(path, error))
    }

    fn write_at(&self, path: &Path, text: &str, time: i64) -> Result<()> {
        self.write(path, text)?;
        let modified = UNIX_EPOCH + Duration::from_secs(u64::try_from(time).unwrap_or_default());
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(modified))
            .map_err(|error| io(path, error))
    }

    fn project(&self, relative: &str) -> PathBuf {
        relative
            .split('/')
            .fold(self.projects.clone(), |path, part| path.join(part))
    }

    fn build(&self) -> Result<()> {
        self.home_files()?;
        self.tidewatch()?;
        self.dotfiles()?;
        self.homelab()?;
        self.recipe_box()?;
        self.blog()?;
        self.billing_api()?;
        self.web_dashboard()?;
        self.infra_terraform()?;
        self.quill_md()?;
        self.lattice_ui()?;
        self.wasm_raytracer()?;
        self.llm_eval_harness()?;
        self.shader_garden()?;
        self.agent_registries()?;
        self.forgebraid_files()
    }

    fn home_files(&self) -> Result<()> {
        self.write(
            &self.home.join(".gitconfig"),
            &format!(
                "[user]\n\tname = {}\n\temail = {}\n[init]\n\tdefaultBranch = main\n[core]\n\tautocrlf = false\n[commit]\n\tgpgsign = false\n[protocol]\n\tallow = never\n",
                OWNER.name, OWNER.email
            ),
        )?;
        self.write(
            &self.home.join(".zshrc"),
            "export EDITOR=nvim\nhash -d tide=~/Projects/personal/tidewatch\nhash -d billing=~/Projects/work/billing-api\nalias dash='cd ~/Projects/work/web-dashboard && npm run dev'\n",
        )?;
        self.write(
            &self.home.join(".claude").join("CLAUDE.md"),
            "# Personal preferences\n\n- Explain the plan before large edits.\n- Run the project's tests before saying a change is done.\n- Prefer small commits with imperative subject lines.\n",
        )?;
        self.write(
            &self.home.join(".codex").join("AGENTS.md"),
            "# Defaults for every repository\n\n- Keep diffs minimal and focused.\n- Never push; leave commits for review.\n",
        )
    }

    fn repo(&self, relative: &str) -> Result<Repo<'_>> {
        let dir = self.project(relative);
        self.inside(&dir)?;
        std::fs::create_dir_all(&dir).map_err(|error| io(&dir, error))?;
        let repo = Repo { world: self, dir };
        repo.git(&["init", "-q", "-b", "main"])?;
        repo.git(&["config", "protocol.allow", "never"])?;
        Ok(repo)
    }

    fn tidewatch(&self) -> Result<()> {
        let repo = self.repo("personal/tidewatch")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/tidewatch.git",
        ])?;
        let agents = "# tidewatch\n\nA terminal tide forecaster written in Rust.\n\n## Commands\n\n- `cargo test` before every commit\n- `cargo clippy --all-targets -- -D warnings`\n\n## Conventions\n\n- Heights are stored in metres; convert only for display.\n- Station data lives under `data/stations/`.\n";
        repo.commit(
            38 * DAY + 2 * HOUR,
            "Initial commit: tide table CLI skeleton",
            &[
                ("Cargo.toml", "[package]\nname = \"tidewatch\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nclap = { version = \"4\", features = [\"derive\"] }\n"),
                ("src/main.rs", "fn main() {\n    println!(\"tidewatch\");\n}\n"),
                ("README.md", "# tidewatch\n\nTide forecasts in your terminal.\n"),
                ("AGENTS.md", agents),
                ("CLAUDE.md", "@AGENTS.md\n"),
                (".gitignore", "/target\n"),
            ],
        )?;
        repo.commit(
            33 * DAY + 5 * HOUR,
            "Parse harmonic constituents from station files",
            &[("src/harmonics.rs", "pub struct Constituent {\n    pub name: String,\n    pub amplitude: f64,\n    pub phase: f64,\n}\n")],
        )?;
        repo.commit(
            27 * DAY + 3 * HOUR,
            "Add --station flag and fuzzy station search",
            &[("src/stations.rs", "pub fn search(query: &str) -> Vec<String> {\n    let _ = query;\n    Vec::new()\n}\n")],
        )?;
        repo.commit(
            20 * DAY + 6 * HOUR,
            "Render a sparkline of the next 48 hours",
            &[("src/render.rs", "pub fn sparkline(heights: &[f64]) -> String {\n    heights.iter().map(|_| '.').collect()\n}\n")],
        )?;
        repo.commit(
            14 * DAY + 2 * HOUR,
            "Cache station metadata in the XDG cache folder",
            &[(
                "src/cache.rs",
                "pub const CACHE_NAME: &str = \"stations.json\";\n",
            )],
        )?;
        repo.git(&["checkout", "-q", "-b", "feature/tide-alerts"])?;
        repo.commit(
            9 * DAY + 4 * HOUR,
            "Sketch desktop notifications for high tides",
            &[(
                "src/alerts.rs",
                "pub struct Alert {\n    pub threshold_m: f64,\n}\n",
            )],
        )?;
        repo.git(&["checkout", "-q", "main"])?;
        repo.publish("main")?;
        repo.commit(
            3 * DAY + 7 * HOUR,
            "Handle stations that report heights in feet",
            &[(
                "src/units.rs",
                "pub fn feet_to_metres(feet: f64) -> f64 {\n    feet * 0.3048\n}\n",
            )],
        )?;
        repo.commit(
            DAY + 3 * HOUR,
            "Add moon phase column to the daily view",
            &[(
                "src/moon.rs",
                "pub fn phase(day: i64) -> f64 {\n    (day as f64 % 29.53) / 29.53\n}\n",
            )],
        )?;
        repo.write(
            "src/main.rs",
            "mod moon;\n\nfn main() {\n    println!(\"tidewatch {}\", env!(\"CARGO_PKG_VERSION\"));\n}\n",
        )?;
        repo.write(
            "notes/ideas.md",
            "- Offline mode with bundled stations\n- Week view with spring/neap marks\n",
        )?;

        let project = repo.dir.clone();
        self.claude(
            &project,
            "main",
            "Add moon phase column to the daily view",
            DAY + 4 * HOUR,
            &[
                ("Add a moon phase column to the daily view, next to the high/low times.", "I'll add a `moon` module with a simple synodic-month approximation and render the phase as an emoji-free glyph so it works in any terminal."),
                ("Looks good. Can you make the column optional with --moon?", "Done: the column is hidden by default and shown with `--moon`. Tests pass."),
            ],
        )?;
        self.claude(
            &project,
            "main",
            "Fix feet to metres conversion for imperial stations",
            3 * DAY + 8 * HOUR,
            &[
                ("Some stations report heights in feet and the chart is way off. Fix the conversion.", "The station files carry a `units` field that we ignore. I'll normalise to metres when parsing and add a regression test with a feet-based station."),
            ],
        )?;
        self.claude(
            &project,
            "feature/tide-alerts",
            "Plan tide alert notifications",
            9 * DAY + 5 * HOUR,
            &[
                ("I want a notification when the tide goes above a threshold. What's the simplest design?", "A small background check every 15 minutes that compares the forecast for the next hour with the threshold, and a desktop notification through the platform notifier. I sketched the types in `src/alerts.rs`."),
            ],
        )?;
        self.memory(
            &project,
            5 * DAY,
            &[
                ("MEMORY.md", "- [Project brief](project-brief.md) - what tidewatch is and who it is for\n- [Data sources](data-sources.md) - where station files come from\n- [Release process](release-process.md) - how a version is cut\n"),
                ("project-brief.md", "---\nname: Project brief\ndescription: What tidewatch is and who it is for\ntype: project\n---\n\nA terminal tide forecaster for sailors and surfers. Offline first, fast start.\n"),
                ("data-sources.md", "---\nname: Data sources\ndescription: Where station files come from\ntype: reference\n---\n\nStation files are generated from public harmonic tables and committed under `data/stations/`.\n"),
                ("release-process.md", "---\nname: Release process\ndescription: How a version is cut\ntype: project\n---\n\nFollow the [release checklist](release-checklist.md) and tag from main.\nThe old checkout at ~/Projects/personal/tide-watch is gone; build from this one.\n"),
            ],
        )?;
        self.codex(
            &project,
            "main",
            "Benchmark the harmonic prediction loop",
            2 * DAY + 6 * HOUR,
            "Benchmark the harmonic prediction loop and suggest the cheapest speedup.",
            "Precomputing the angular speeds per constituent removes most of the trig calls; the loop is about 3x faster on a week of predictions.",
            false,
        )
    }

    fn dotfiles(&self) -> Result<()> {
        let repo = self.repo("personal/dotfiles")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/dotfiles.git",
        ])?;
        repo.commit(
            45 * DAY,
            "Initial dotfiles",
            &[
                (
                    "README.md",
                    "# dotfiles\n\nShell, terminal and editor setup.\n",
                ),
                (".gitignore", "nvim/\n"),
                ("zsh/zshrc", "export EDITOR=nvim\nsetopt autocd\n"),
                (
                    "AGENTS.md",
                    "# dotfiles\n\nPlain config files. Keep secrets out of this repository.\n",
                ),
                ("CLAUDE.md", "@AGENTS.md\n"),
            ],
        )?;
        repo.commit(
            31 * DAY + 4 * HOUR,
            "kitty: switch to a calmer colour scheme",
            &[(
                "kitty/kitty.conf",
                "font_size 12.0\nbackground_opacity 0.96\n",
            )],
        )?;
        repo.commit(
            16 * DAY + 2 * HOUR,
            "Add a flake for the dev shell",
            &[(
                "flake.nix",
                "{\n  description = \"dotfiles dev shell\";\n  outputs = { self }: { };\n}\n",
            )],
        )?;
        repo.commit(
            6 * DAY + 9 * HOUR,
            "zsh: named directories for active projects",
            &[(
                "zsh/zshrc",
                "export EDITOR=nvim\nsetopt autocd\nhash -d tide=~/Projects/personal/tidewatch\n",
            )],
        )?;
        repo.publish("main")?;

        let nested = self.repo("personal/dotfiles/nvim")?;
        nested.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/nvim-config.git",
        ])?;
        nested.commit(
            40 * DAY,
            "Start a Lua config",
            &[("init.lua", "vim.opt.number = true\nrequire(\"plugins\")\n")],
        )?;
        nested.commit(
            22 * DAY + 3 * HOUR,
            "Add LSP setup for Rust and Go",
            &[(
                "lua/plugins.lua",
                "return {\n  \"neovim/nvim-lspconfig\",\n}\n",
            )],
        )?;
        nested.publish("main")?;
        nested.commit(
            2 * DAY + 2 * HOUR,
            "Map <leader>t to run the nearest test",
            &[(
                "lua/keys.lua",
                "vim.keymap.set(\"n\", \"<leader>t\", \":TestNearest<CR>\")\n",
            )],
        )
    }

    fn homelab(&self) -> Result<()> {
        let repo = self.repo("personal/homelab")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "ssh://git@git.kestrel.example/mira/homelab.git",
        ])?;
        repo.commit(
            52 * DAY,
            "Compose files for the home server",
            &[
                ("README.md", "# homelab\n\nServices on the home server, one compose file each.\n"),
                ("compose/grafana.yml", "services:\n  grafana:\n    image: grafana/grafana:11\n"),
                ("CLAUDE.md", "# homelab\n\n- Never print secrets from `.env` files.\n- Validate compose files with `docker compose config` before committing.\n"),
            ],
        )?;
        repo.commit(
            29 * DAY + 5 * HOUR,
            "Put Grafana behind the reverse proxy",
            &[(
                "compose/proxy.yml",
                "services:\n  caddy:\n    image: caddy:2\n",
            )],
        )?;
        repo.commit(
            12 * DAY + 4 * HOUR,
            "Enable hardware transcoding for the media server",
            &[(
                "compose/media.yml",
                "services:\n  media:\n    devices:\n      - /dev/dri:/dev/dri\n",
            )],
        )?;
        repo.publish("main")?;
        repo.upstream(
            "main",
            &[
                (
                    4 * DAY + 3 * HOUR,
                    "Bump Grafana to 11.3",
                    &[(
                        "compose/grafana.yml",
                        "services:\n  grafana:\n    image: grafana/grafana:11.3\n",
                    )],
                ),
                (
                    3 * DAY + 2 * HOUR,
                    "Back up volumes nightly",
                    &[("backup/schedule.txt", "02:30 daily\n")],
                ),
                (
                    DAY + 6 * HOUR,
                    "Add uptime checks",
                    &[(
                        "compose/uptime.yml",
                        "services:\n  uptime:\n    image: louislam/uptime-kuma:1\n",
                    )],
                ),
            ],
        )?;

        let project = repo.dir.clone();
        self.claude(
            &project,
            "main",
            "Move Grafana behind the reverse proxy",
            29 * DAY + 6 * HOUR,
            &[("Put Grafana behind Caddy with its own subdomain.", "Added a `proxy.yml` with a Caddy service and a site block for Grafana; Grafana no longer publishes its port.")],
        )?;
        self.claude(
            &project,
            "main",
            "Debug hardware transcoding in the media server",
            12 * DAY + 5 * HOUR,
            &[("Transcoding falls back to the CPU. Why?", "The container cannot see `/dev/dri`. I passed the device through and added the render group.")],
        )?;
        self.memory(
            &project,
            11 * DAY,
            &[
                ("MEMORY.md", "- [Network layout](network-layout.md) - subnets, DNS and the proxy\n- [Backups](backups.md) - what is backed up and where\n"),
                ("network-layout.md", "---\nname: Network layout\ndescription: Subnets, DNS and the proxy\ntype: reference\n---\n\nServices sit on the `lab` network; Caddy is the only container with published ports.\n"),
                ("backups.md", "---\nname: Backups\ndescription: What is backed up and where\ntype: project\n---\n\nVolumes are archived nightly to the NAS; see [[network-layout]] for addresses.\n"),
                ("old-nas-notes.md", "---\nname: Old NAS notes\ndescription: Notes from before the NAS was replaced\ntype: reference\n---\n\nThe old NAS used RAID 5.\n"),
            ],
        )
    }

    fn recipe_box(&self) -> Result<()> {
        let project = self.project("personal/recipe-box");
        for (file, text) in [
            (
                "package.json",
                "{\n  \"name\": \"recipe-box\",\n  \"private\": true,\n  \"scripts\": { \"dev\": \"vite\" }\n}\n",
            ),
            ("src/index.ts", "export const recipes: string[] = [];\n"),
            (
                "CLAUDE.md",
                "# recipe-box\n\nA small offline recipe collection. Recipes are Markdown files under `recipes/`.\n",
            ),
            (
                "recipes/shakshuka.md",
                "# Shakshuka\n\n- 6 eggs\n- 800 g tomatoes\n",
            ),
        ] {
            self.write(&project.join(file), text)?;
        }
        self.claude(
            &project,
            "",
            "Import recipes from Markdown files",
            9 * DAY + 2 * HOUR,
            &[("Load every recipe in recipes/ and show them in a list.", "I added a loader that reads the Markdown headings as titles and the bullet lists as ingredients.")],
        )
    }

    fn blog(&self) -> Result<()> {
        let repo = self.repo("personal/blog")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/blog.git",
        ])?;
        repo.commit(
            60 * DAY,
            "Start the blog",
            &[
                ("hugo.toml", "title = \"Low Tide Notes\"\nbaseURL = \"https://blog.kestrel.example/\"\n"),
                ("content/posts/hello.md", "+++\ntitle = \"Hello\"\n+++\n\nFirst post.\n"),
                ("AGENTS.md", "# blog\n\nHugo site. Posts live in `content/posts/`; keep front matter in TOML.\n"),
                ("GEMINI.md", "Read @[AGENTS.md](AGENTS.md) first.\n"),
            ],
        )?;
        repo.commit(
            24 * DAY + 3 * HOUR,
            "Post: writing a tide predictor in a weekend",
            &[("content/posts/tide-predictor.md", "+++\ntitle = \"Writing a tide predictor in a weekend\"\n+++\n\nHarmonics are just sums of cosines.\n")],
        )?;
        repo.commit(
            10 * DAY + 2 * HOUR,
            "Fix RSS feed dates",
            &[("layouts/rss.xml", "<rss version=\"2.0\"></rss>\n")],
        )?;
        repo.publish("main")?;
        repo.git(&["checkout", "-q", "-b", "draft/winter-solstice"])?;
        repo.commit(
            DAY + 5 * HOUR,
            "Draft: the longest night",
            &[(
                "content/posts/winter-solstice.md",
                "+++\ntitle = \"The longest night\"\ndraft = true\n+++\n\nOutline.\n",
            )],
        )?;
        repo.write(
            "content/posts/winter-solstice.md",
            "+++\ntitle = \"The longest night\"\ndraft = true\n+++\n\nWhy the earliest sunset is not on the solstice.\n",
        )?;
        repo.write(
            "static/img/solstice-chart.svg",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>\n",
        )?;

        let project = repo.dir.clone();
        self.antigravity(
            &project,
            "Outline the winter solstice post",
            DAY + 4 * HOUR,
            "Help me outline a post about why the earliest sunset is not on the solstice.",
            14,
        )?;
        self.antigravity(
            &project,
            "Fix RSS feed dates",
            10 * DAY + 3 * HOUR,
            "The RSS feed shows every post as published today. Fix it.",
            6,
        )
    }

    fn billing_api(&self) -> Result<()> {
        let repo = self.repo("work/billing-api")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@git.acme-corp.example:platform/billing-api.git",
        ])?;
        let agents = "# billing-api\n\nGo service that issues invoices and collects payments.\n\n## Commands\n\n- `make test` runs unit and integration tests (needs Docker)\n- `make lint` before every push\n\n## Rules\n\n- Money is always an integer number of minor units.\n- Every migration has a down step.\n- Webhook handlers must be idempotent.\n";
        let stale = "# billing-api\n\nGo service that issues invoices and collects payments.\n\n## Commands\n\n- `go test ./...` runs the tests\n\n## Rules\n\n- Money is always an integer number of minor units.\n- Every migration has a down step.\n";
        repo.commit_by(
            &COLLEAGUE,
            34 * DAY + 3 * HOUR,
            "Bootstrap billing service",
            &[
                (
                    "go.mod",
                    "module git.acme-corp.example/platform/billing-api\n\ngo 1.23\n",
                ),
                ("cmd/billing/main.go", "package main\n\nfunc main() {}\n"),
                (
                    "Makefile",
                    "test:\n\tgo test ./...\n\nlint:\n\tgolangci-lint run\n",
                ),
                (
                    "README.md",
                    "# billing-api\n\nInvoices, payments and refunds.\n",
                ),
                ("CLAUDE.md", stale),
                ("AGENTS.md", stale),
            ],
        )?;
        repo.commit(
            26 * DAY + 4 * HOUR,
            "Add invoice_attempts table",
            &[(
                "migrations/0007_invoice_attempts.sql",
                "CREATE TABLE invoice_attempts (id bigserial PRIMARY KEY);\n",
            )],
        )?;
        repo.commit_by(
            &COLLEAGUE,
            19 * DAY + 6 * HOUR,
            "Idempotency keys for refunds",
            &[(
                "internal/refunds/idempotency.go",
                "package refunds\n\nconst HeaderName = \"Idempotency-Key\"\n",
            )],
        )?;
        repo.commit(
            12 * DAY + 2 * HOUR,
            "Document test and lint commands for agents",
            &[("AGENTS.md", agents)],
        )?;
        repo.commit(
            6 * DAY + 5 * HOUR,
            "Compute VAT per line before rounding",
            &[("internal/tax/vat.go", "package tax\n\nfunc LineVAT(net, rateBasisPoints int64) int64 {\n\treturn net * rateBasisPoints / 10000\n}\n")],
        )?;
        repo.publish("main")?;

        let hotfix = self.project("work/billing-api-hotfix");
        self.inside(&hotfix)?;
        repo.git_os(&[
            "worktree".as_ref(),
            "add".as_ref(),
            "-q".as_ref(),
            "-b".as_ref(),
            "hotfix/vat-rounding".as_ref(),
            hotfix.as_os_str(),
            "main".as_ref(),
        ])?;
        let worktree = Repo {
            world: self,
            dir: hotfix.clone(),
        };
        worktree.commit(
            5 * HOUR,
            "Round VAT half-even on invoice totals",
            &[(
                "internal/tax/round.go",
                "package tax\n\nfunc RoundHalfEven(value int64) int64 {\n\treturn value\n}\n",
            )],
        )?;

        repo.git(&["checkout", "-q", "-b", "feature/invoice-retries"])?;
        repo.commit(
            2 * DAY + 4 * HOUR,
            "Retry failed invoice webhooks with backoff",
            &[(
                "internal/webhooks/retry.go",
                "package webhooks\n\nconst MaxAttempts = 5\n",
            )],
        )?;
        repo.publish("feature/invoice-retries")?;
        repo.commit(
            7 * HOUR,
            "Record each webhook attempt",
            &[(
                "internal/webhooks/attempts.go",
                "package webhooks\n\ntype Attempt struct{ Number int }\n",
            )],
        )?;
        repo.write(
            "internal/webhooks/retry.go",
            "package webhooks\n\nconst MaxAttempts = 6\n\nconst BaseDelaySeconds = 30\n",
        )?;
        repo.git(&["add", "internal/webhooks/retry.go"])?;
        repo.write(
            "internal/webhooks/attempts.go",
            "package webhooks\n\ntype Attempt struct {\n\tNumber int\n\tStatus int\n}\n",
        )?;
        repo.write(
            "internal/webhooks/retry_test.go",
            "package webhooks\n\nimport \"testing\"\n\nfunc TestBackoff(t *testing.T) {}\n",
        )?;

        let project = repo.dir.clone();
        self.claude(
            &project,
            "feature/invoice-retries",
            "Retry failed invoice webhooks with backoff",
            2 * HOUR,
            &[
                ("Invoice webhooks fail silently when the receiver is down. Add retries with exponential backoff.", "I'll add a retry loop with a base delay of 30 seconds, doubling up to six attempts, and record every attempt so support can see what happened."),
                ("Make sure a retry never sends a second invoice.", "Each attempt reuses the invoice's idempotency key, and the receiver contract already deduplicates on it. I added a test for a retry after a timeout."),
            ],
        )?;
        self.claude(
            &project,
            "main",
            "Write the migration for invoice_attempts",
            26 * DAY + 5 * HOUR,
            &[("Write a migration for an invoice_attempts table with a down step.", "Added `0007_invoice_attempts.sql` with an index on `invoice_id` and the matching down migration.")],
        )?;
        self.claude(
            &hotfix,
            "hotfix/vat-rounding",
            "Investigate rounding drift in VAT totals",
            6 * HOUR,
            &[("Totals differ by one cent from the accounting export. Find out why.", "Line VAT is rounded half-up while accounting rounds half-even. I put the fix on the hotfix branch with a test built from the reported invoice.")],
        )?;
        self.memory(
            &project,
            8 * DAY,
            &[
                ("MEMORY.md", "- [Payment providers](payment-providers.md) - which provider handles which country\n- [Team conventions](team-conventions.md) - review and release habits\n"),
                ("payment-providers.md", "---\nname: Payment providers\ndescription: Which provider handles which country\ntype: reference\n---\n\nCard payments go through the primary provider; bank transfers through the secondary one.\n"),
                ("team-conventions.md", "---\nname: Team conventions\ndescription: Review and release habits\ntype: feedback\n---\n\nTheo reviews migrations. Releases go out on Tuesdays and Thursdays.\n"),
            ],
        )?;
        self.codex(
            &project,
            "main",
            "Review: idempotency keys for refunds",
            19 * DAY + 2 * HOUR,
            "Review the idempotency key change for refunds and list risks.",
            "Keys are stored without expiry; add a TTL so the table does not grow forever. Otherwise the change is safe.",
            false,
        )?;
        self.codex(
            &project,
            "feature/invoice-retries",
            "Run go vet and summarise",
            3 * HOUR,
            "Run go vet ./... and summarise the findings.",
            "go vet reports no problems.",
            true,
        )
    }

    fn web_dashboard(&self) -> Result<()> {
        let repo = self.repo("work/web-dashboard")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@git.acme-corp.example:web/dashboard.git",
        ])?;
        repo.commit_by(
            &COLLEAGUE,
            41 * DAY,
            "Scaffold the dashboard",
            &[
                ("package.json", "{\n  \"name\": \"@acme/dashboard\",\n  \"private\": true,\n  \"scripts\": { \"dev\": \"vite\", \"test\": \"vitest\" }\n}\n"),
                ("src/App.tsx", "export function App() {\n  return null;\n}\n"),
                ("AGENTS.md", "# web-dashboard\n\nReact + TypeScript. Run `npm test` and `npm run lint` before committing.\nUse the design tokens from `src/tokens.ts`; no raw colours.\n"),
            ],
        )?;
        repo.commit(
            18 * DAY + 3 * HOUR,
            "Revenue chart with date range picker",
            &[(
                "src/RevenueChart.tsx",
                "export function RevenueChart() {\n  return null;\n}\n",
            )],
        )?;
        repo.publish("main")?;
        repo.upstream(
            "main",
            &[
                (2 * DAY + 5 * HOUR, "Upgrade to React 19", &[("package.json", "{\n  \"name\": \"@acme/dashboard\",\n  \"private\": true,\n  \"dependencies\": { \"react\": \"^19.0.0\" }\n}\n")]),
                (DAY + 2 * HOUR, "Fix flaky date range picker test", &[("src/DateRange.test.tsx", "test(\"range\", () => {});\n")]),
            ],
        )?;
        repo.commit(
            4 * HOUR,
            "Migrate charts to the new design tokens",
            &[(
                "src/tokens.ts",
                "export const accent = \"var(--accent)\";\n",
            )],
        )?;

        let project = repo.dir.clone();
        self.codex(
            &project,
            "main",
            "Migrate charts to the new design tokens",
            5 * HOUR,
            "Replace raw colours in the chart components with the design tokens.",
            "Replaced 14 raw colours with tokens and added `accent` to `src/tokens.ts`.",
            false,
        )?;
        self.codex(
            &project,
            "main",
            "Find why the date range picker test is flaky",
            3 * DAY + 4 * HOUR,
            "The date range picker test fails about once in ten runs. Why?",
            "It depends on the current time zone; pinning the test clock to UTC makes it stable.",
            false,
        )?;
        self.antigravity(
            &project,
            "Prototype a dark mode toggle",
            6 * DAY + 3 * HOUR,
            "Prototype a dark mode toggle that follows the system setting by default.",
            21,
        )
    }

    fn infra_terraform(&self) -> Result<()> {
        let repo = self.repo("work/infra-terraform")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@git.acme-corp.example:platform/infra-terraform.git",
        ])?;
        let instructions = "# infra-terraform\n\n- Run `terraform fmt -recursive` and `terraform validate` before committing.\n- Never apply from a laptop; CI applies after review.\n";
        repo.commit_by(
            &COLLEAGUE,
            47 * DAY,
            "Staging VPC and subnets",
            &[
                (
                    "main.tf",
                    "terraform {\n  required_version = \">= 1.9\"\n}\n",
                ),
                ("modules/vpc/main.tf", "variable \"cidr\" {}\n"),
                ("AGENTS.md", instructions),
                ("CLAUDE.md", instructions),
            ],
        )?;
        repo.commit(
            15 * DAY + 4 * HOUR,
            "Tag every resource with its cost centre",
            &[(
                "locals.tf",
                "locals {\n  tags = { cost_centre = \"platform\" }\n}\n",
            )],
        )?;
        repo.commit(
            2 * DAY + 3 * HOUR,
            "Narrow the staging security group",
            &[(
                "modules/vpc/security.tf",
                "# ingress only from the load balancer\n",
            )],
        )?;
        repo.publish("main")?;
        self.claude(
            &repo.dir,
            "main",
            "Review drift in the staging VPC module",
            2 * DAY + 4 * HOUR,
            &[("terraform plan shows changes nobody made. Explain the drift.", "The security group was edited in the console. The plan would revert it; I narrowed the rule in code to match what the team intended.")],
        )
    }

    fn quill_md(&self) -> Result<()> {
        let repo = self.repo("oss/quill-md")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/quill-md.git",
        ])?;
        repo.commit(
            58 * DAY,
            "Fork: fast Markdown to HTML renderer",
            &[
                ("Cargo.toml", "[package]\nname = \"quill-md\"\nversion = \"0.9.2\"\nedition = \"2021\"\n"),
                ("src/lib.rs", "pub fn render(input: &str) -> String {\n    input.to_owned()\n}\n"),
                ("GEMINI.md", "# quill-md\n\nUpstream style: rustfmt defaults, no new dependencies without discussion.\n"),
            ],
        )?;
        repo.commit(
            21 * DAY + 2 * HOUR,
            "Benchmark tables against the reference renderer",
            &[("benches/tables.rs", "fn main() {}\n")],
        )?;
        repo.publish("main")?;
        repo.git(&["checkout", "-q", "-b", "fix/table-alignment"])?;
        repo.commit(
            3 * DAY + 2 * HOUR,
            "Honour column alignment in tables",
            &[(
                "src/table.rs",
                "pub enum Align {\n    Left,\n    Center,\n    Right,\n}\n",
            )],
        )?;
        repo.publish("fix/table-alignment")?;
        repo.commit(
            2 * DAY + HOUR,
            "Add snapshot tests for aligned tables",
            &[("tests/tables.rs", "#[test]\nfn aligned() {}\n")],
        )?;
        self.antigravity(
            &repo.dir,
            "Align table columns in the HTML renderer",
            2 * DAY + 2 * HOUR,
            "Tables ignore the :---: alignment markers. Fix the HTML renderer.",
            17,
        )
    }

    fn lattice_ui(&self) -> Result<()> {
        let repo = self.repo("oss/lattice-ui")?;
        repo.git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:mirakestrel/lattice-ui.git",
        ])?;
        repo.commit(
            70 * DAY,
            "Headless grid layout primitives",
            &[
                (
                    "package.json",
                    "{\n  \"name\": \"lattice-ui\",\n  \"version\": \"0.4.0\"\n}\n",
                ),
                ("src/grid.ts", "export type Track = number | \"auto\";\n"),
            ],
        )?;
        repo.commit(
            35 * DAY + 3 * HOUR,
            "Release 0.4.0",
            &[("CHANGELOG.md", "## 0.4.0\n\n- Subgrid support\n")],
        )?;
        repo.publish("main")
    }

    fn wasm_raytracer(&self) -> Result<()> {
        let repo = self.repo("experiments/wasm-raytracer")?;
        repo.commit(
            25 * DAY,
            "Spheres and a camera",
            &[
                ("Cargo.toml", "[package]\nname = \"wasm-raytracer\"\nversion = \"0.0.1\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n"),
                ("src/lib.rs", "pub mod scene;\n"),
                ("src/scene.rs", "pub struct Sphere {\n    pub radius: f32,\n}\n"),
                ("AGENTS.md", "# wasm-raytracer\n\nExperiment. Build with `wasm-pack build --target web`; speed matters more than tidiness.\n"),
            ],
        )?;
        repo.commit(
            8 * DAY + 3 * HOUR,
            "Bounding volume hierarchy for triangle meshes",
            &[(
                "src/bvh.rs",
                "pub struct Node {\n    pub left: usize,\n    pub right: usize,\n}\n",
            )],
        )?;
        repo.write(
            "src/scene.rs",
            "pub struct Sphere {\n    pub radius: f32,\n    pub material: u8,\n}\n",
        )?;
        repo.write("src/simd.rs", "pub fn dot4(a: [f32; 4], b: [f32; 4]) -> f32 {\n    a.iter().zip(b).map(|(x, y)| x * y).sum()\n}\n")?;
        let project = repo.dir.clone();
        self.codex(
            &project,
            "main",
            "Add a BVH for triangle meshes",
            8 * DAY + 4 * HOUR,
            "The teapot takes 40 seconds to render. Add a BVH.",
            "With a surface area heuristic BVH the teapot renders in 1.2 seconds.",
            false,
        )?;
        self.codex(
            &project,
            "main",
            "Port shading to SIMD",
            20 * HOUR,
            "Port the shading loop to wasm SIMD and measure it.",
            "Started a `simd` module with a 4-wide dot product; the shading loop is next.",
            false,
        )
    }

    fn llm_eval_harness(&self) -> Result<()> {
        let repo = self.repo("experiments/llm-eval-harness")?;
        let gemini = "# llm-eval-harness\n\nPython 3.12 with uv. Run `uv run pytest` and keep fixtures small.\n";
        repo.commit(
            30 * DAY,
            "Harness skeleton with a JSONL task format",
            &[
                ("pyproject.toml", "[project]\nname = \"llm-eval-harness\"\nversion = \"0.1.0\"\nrequires-python = \">=3.12\"\n"),
                ("harness/__init__.py", ""),
                ("GEMINI.md", gemini),
                ("CLAUDE.md", "@GEMINI.md\n"),
            ],
        )?;
        repo.commit(
            7 * DAY + 2 * HOUR,
            "Add pass@k to the report",
            &[(
                "harness/metrics.py",
                "def pass_at_k(n, c, k):\n    return 0.0\n",
            )],
        )?;
        let project = repo.dir.clone();
        self.claude(
            &project,
            "main",
            "Add pass@k to the report",
            7 * DAY + 3 * HOUR,
            &[(
                "Add pass@k with the unbiased estimator to the report.",
                "Implemented the unbiased estimator and a column per k in the Markdown report.",
            )],
        )?;
        self.antigravity(
            &project,
            "Compare prompt templates across models",
            4 * DAY + 5 * HOUR,
            "Compare the three prompt templates on the arithmetic task set and chart the results.",
            32,
        )?;
        self.antigravity(
            &project,
            "Plot latency histograms",
            15 * DAY + 2 * HOUR,
            "Plot a latency histogram per model from the last run.",
            9,
        )
    }

    fn shader_garden(&self) -> Result<()> {
        let repo = self.repo("experiments/shader-garden")?;
        repo.commit(
            44 * DAY,
            "Fragment shader playground",
            &[
                (
                    "package.json",
                    "{\n  \"name\": \"shader-garden\",\n  \"private\": true\n}\n",
                ),
                ("shaders/waves.frag", "void main() {}\n"),
            ],
        )?;
        repo.git(&["branch", "try/sdf-blobs"])?;
        repo.commit(
            37 * DAY + 4 * HOUR,
            "Animated noise field",
            &[("shaders/noise.frag", "void main() {}\n")],
        )
    }

    fn claude_folder(&self, project: &Path) -> PathBuf {
        self.home
            .join(".claude")
            .join("projects")
            .join(claude_slug(project))
    }

    fn claude(
        &self,
        project: &Path,
        branch: &str,
        title: &str,
        ago: i64,
        turns: &[(&str, &str)],
    ) -> Result<()> {
        let id = uuid(&format!("claude {} {title}", project.display()));
        let cwd = json(&project.to_string_lossy());
        let mut time = self.now - ago - jitter(title);
        let mut parent = String::from("null");
        let mut lines = String::new();
        for (index, (prompt, answer)) in turns.iter().enumerate() {
            let user = uuid(&format!("{id} user {index}"));
            let _ = writeln!(
                lines,
                r#"{{"parentUuid":{parent},"isSidechain":false,"userType":"external","cwd":{cwd},"sessionId":"{id}","version":"2.1.4","gitBranch":{},"entrypoint":"cli","type":"user","message":{{"role":"user","content":{}}},"uuid":"{user}","timestamp":"{}"}}"#,
                json(branch),
                json(prompt),
                iso(time),
            );
            time += 47 + 13 * index as i64;
            let assistant = uuid(&format!("{id} assistant {index}"));
            let _ = writeln!(
                lines,
                r#"{{"parentUuid":"{user}","isSidechain":false,"userType":"external","cwd":{cwd},"sessionId":"{id}","version":"2.1.4","gitBranch":{},"entrypoint":"cli","type":"assistant","message":{{"role":"assistant","type":"message","content":[{{"type":"text","text":{}}}]}},"uuid":"{assistant}","timestamp":"{}"}}"#,
                json(branch),
                json(answer),
                iso(time),
            );
            parent = format!("\"{assistant}\"");
            time += 4 * MINUTE + 31 * index as i64;
        }
        let _ = writeln!(
            lines,
            r#"{{"type":"ai-title","aiTitle":{},"sessionId":"{id}"}}"#,
            json(title)
        );
        let file = self.claude_folder(project).join(format!("{id}.jsonl"));
        self.write_at(&file, &lines, time)?;
        push_unique(&self.claude_projects, project);
        Ok(())
    }

    fn memory(&self, project: &Path, ago: i64, files: Files) -> Result<()> {
        let dir = self.claude_folder(project).join("memory");
        for (index, (name, text)) in files.iter().enumerate() {
            let time = self.now - ago + index as i64 * 7 * HOUR;
            self.write_at(&dir.join(name), text, time)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn codex(
        &self,
        project: &Path,
        branch: &str,
        title: &str,
        ago: i64,
        prompt: &str,
        answer: &str,
        exec: bool,
    ) -> Result<()> {
        let id = uuid(&format!("codex {} {title}", project.display()));
        let start = self.now - ago - jitter(title);
        let end = start + 9 * MINUTE + (ago % 7) * MINUTE;
        let (date, clock) = (civil(start), clock(start));
        let git = if branch.is_empty() {
            String::new()
        } else {
            format!(r#","git":{{"branch":{}}}"#, json(branch))
        };
        let source = if exec { "exec" } else { "cli" };
        let mut lines = String::new();
        let _ = writeln!(
            lines,
            r#"{{"timestamp":"{}","type":"session_meta","payload":{{"id":"{id}","timestamp":"{}","cwd":{},"originator":"codex_cli_rs","cli_version":"0.66.0","source":"{source}","model_provider":"openai"{git}}}}}"#,
            iso(start),
            iso(start),
            json(&project.to_string_lossy()),
        );
        let _ = writeln!(
            lines,
            r#"{{"timestamp":"{}","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":{}}}]}}}}"#,
            iso(start + 2),
            json(prompt),
        );
        let _ = writeln!(
            lines,
            r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"user_message","message":{}}}}}"#,
            iso(start + 2),
            json(prompt),
        );
        let _ = writeln!(
            lines,
            r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"agent_message","message":{}}}}}"#,
            iso(end),
            json(answer),
        );
        let (year, month, day) = date;
        let file = self
            .home
            .join(".codex")
            .join("sessions")
            .join(format!("{year:04}"))
            .join(format!("{month:02}"))
            .join(format!("{day:02}"))
            .join(format!(
                "rollout-{year:04}-{month:02}-{day:02}T{}-{id}.jsonl",
                clock.replace(':', "-")
            ));
        self.write_at(&file, &lines, end)?;
        if !exec {
            let _ = writeln!(
                self.codex_index.borrow_mut(),
                r#"{{"id":"{id}","thread_name":{},"updated_at":"{}"}}"#,
                json(title),
                iso(end),
            );
        }
        push_unique(&self.codex_projects, project);
        Ok(())
    }

    fn antigravity(
        &self,
        project: &Path,
        title: &str,
        ago: i64,
        prompt: &str,
        steps: i64,
    ) -> Result<()> {
        let id = uuid(&format!("antigravity {} {title}", project.display()));
        let start = self.now - ago - jitter(title);
        let transcript = self
            .home
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(&id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        let request = format!(
            "<USER_REQUEST>\n{prompt}\n</USER_REQUEST><ADDITIONAL_METADATA>workspace open</ADDITIONAL_METADATA>"
        );
        let text = format!(
            "{{\"step_index\":0,\"source\":\"SYSTEM\",\"type\":\"SYSTEM_PROMPT\",\"content\":\"You are a coding agent.\"}}\n{{\"step_index\":1,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"created_at\":\"{}\",\"content\":{}}}\n",
            iso(start),
            json(&request)
        );
        let modified = start + steps * 41;
        self.write_at(&transcript, &text, modified)?;
        self.antigravity_rows.borrow_mut().push(AntigravityRow {
            id,
            title: title.to_owned(),
            modified,
            workspace: file_uri(project),
            steps,
        });
        Ok(())
    }

    fn agent_registries(&self) -> Result<()> {
        let claude_projects = self.claude_projects.borrow();
        let entries: Vec<String> = claude_projects
            .iter()
            .map(|project| {
                format!(
                    "    {}: {{\"hasTrustDialogAccepted\": true, \"allowedTools\": []}}",
                    json(&project.to_string_lossy())
                )
            })
            .collect();
        self.write(
            &self.home.join(".claude.json"),
            &format!(
                "{{\n  \"numStartups\": 214,\n  \"projects\": {{\n{}\n  }}\n}}\n",
                entries.join(",\n")
            ),
        )?;

        let mut codex = String::from("model = \"gpt-5-codex\"\n");
        for project in self.codex_projects.borrow().iter() {
            let _ = write!(
                codex,
                "\n[projects.{}]\ntrust_level = \"trusted\"\n",
                toml(&project.to_string_lossy())
            );
        }
        let codex_home = self.home.join(".codex");
        self.write(&codex_home.join("config.toml"), &codex)?;
        self.write(
            &codex_home.join("session_index.jsonl"),
            &self.codex_index.borrow(),
        )?;

        let antigravity = self.home.join(".gemini").join("antigravity-cli");
        let rows = self.antigravity_rows.borrow();
        let mut trusted: Vec<String> = rows.iter().map(|row| json(&row.workspace)).collect();
        trusted.dedup();
        self.write(
            &antigravity.join("settings.json"),
            &format!(
                "{{\n  \"trustedWorkspaces\": [{}]\n}}\n",
                trusted.join(", ")
            ),
        )?;
        let db = antigravity.join("conversation_summaries.db");
        self.inside(&db)?;
        let connection = rusqlite::Connection::open(&db).map_err(|error| error.to_string())?;
        connection
            .execute_batch(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT, step_count INTEGER,
                    last_modified_time TEXT, workspace_uris TEXT, status TEXT, project_id TEXT,
                    parent_conversation_id TEXT, nesting_depth INTEGER, killed INTEGER,
                    last_user_input_time TEXT);",
            )
            .map_err(|error| error.to_string())?;
        for row in rows.iter() {
            let modified = format!(
                "{} {}.000000000+00:00",
                date_text(row.modified),
                clock(row.modified)
            );
            connection
                .execute(
                    "INSERT INTO conversation_summaries (conversation_id, title, step_count, last_modified_time, workspace_uris, status, nesting_depth, killed)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'idle', 0, 0)",
                    rusqlite::params![
                        row.id,
                        row.title,
                        row.steps,
                        modified,
                        format!("[{}]", json(&row.workspace)),
                    ],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn forgebraid_files(&self) -> Result<()> {
        let config_dir = self.home.join(".config").join("forgebraid");
        let remotes: Vec<String> = PERSONAL_REMOTES.iter().map(|remote| toml(remote)).collect();
        let references: Vec<String> = [
            self.home.join(".config"),
            self.home.join(".zshrc"),
            self.home.join(".claude.json"),
            self.home.join(".codex").join("config.toml"),
        ]
        .iter()
        .map(|path| toml(&path.to_string_lossy()))
        .collect();
        self.write(
            &config_dir.join("config.toml"),
            &format!(
                "# Demo world made by `cargo xtask demo`.\n\nprojects_root = {}\npersonal_remotes = [{}]\nreference_roots = [{}]\n",
                toml(&self.projects.to_string_lossy()),
                remotes.join(", "),
                references.join(", "),
            ),
        )?;
        let tagged: &[(&str, &[&str])] = &[
            ("personal/blog", &["weekend"]),
            ("personal/recipe-box", &["weekend"]),
            ("personal/tidewatch", &["rust"]),
            ("oss/quill-md", &["rust"]),
            ("experiments/wasm-raytracer", &["rust", "weekend"]),
            ("work/billing-api", &["client"]),
            ("work/infra-terraform", &["client"]),
            ("work/web-dashboard", &["client"]),
        ];
        let mut tags = String::from(
            "# Project tags, managed by ForgeBraid (`fbraid tag` or the app).\n\n[tags.client]\ncolour = \"blue\"\n\n[tags.rust]\ncolour = \"orange\"\n\n[tags.weekend]\ncolour = \"green\"\n\n[projects]\n",
        );
        let mut keyed: Vec<(String, &[&str])> = tagged
            .iter()
            .map(|(relative, names)| {
                (
                    self.project(relative).to_string_lossy().into_owned(),
                    *names,
                )
            })
            .collect();
        keyed.sort();
        for (path, names) in keyed {
            let names: Vec<String> = names.iter().map(|name| toml(name)).collect();
            let _ = writeln!(tags, "{} = [{}]", toml(&path), names.join(", "));
        }
        self.write(&config_dir.join("tags.toml"), &tags)
    }

    fn finish(&self) -> Result<()> {
        let unix = self.unix_env();
        let powershell = self.powershell_env();
        self.write(&self.root.join("demo-env.sh"), &unix)?;
        self.write(&self.root.join("demo-env.ps1"), &powershell)?;
        println!("demo world in {}", self.root.display());
        println!("  projects root  {}", self.projects.display());
        println!("  fake home      {}", self.home.display());
        println!(
            "  anchor time    {} (repeat with --now {}T{})",
            iso(self.now),
            date_text(self.now),
            clock(self.now)
        );
        println!();
        if cfg!(windows) {
            println!("Start ForgeBraid on it from PowerShell (this session only):\n");
            print!("{powershell}");
            println!("forgebraid    # or: cargo run -p forgebraid-gui");
            println!(
                "\nThe same lines are in {}",
                self.root.join("demo-env.ps1").display()
            );
        } else {
            println!("Start ForgeBraid on it from this shell (this session only):\n");
            print!("{unix}");
            println!("forgebraid    # or: cargo run -p forgebraid-gui");
            println!(
                "\nThe same lines are in {}; `. {}` sets them.",
                self.root.join("demo-env.sh").display(),
                shell_quote(&self.root.join("demo-env.sh").to_string_lossy())
            );
        }
        Ok(())
    }

    fn env_values(&self) -> Vec<(&'static str, String)> {
        let path = |path: PathBuf| path.to_string_lossy().into_owned();
        vec![
            ("XDG_CONFIG_HOME", path(self.home.join(".config"))),
            (
                "XDG_STATE_HOME",
                path(self.home.join(".local").join("state")),
            ),
            (
                "XDG_DATA_HOME",
                path(self.home.join(".local").join("share")),
            ),
            ("XDG_CACHE_HOME", path(self.home.join(".cache"))),
            ("GIT_CONFIG_GLOBAL", path(self.home.join(".gitconfig"))),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ]
    }

    fn unix_env(&self) -> String {
        let mut text = String::from(
            "export CARGO_HOME=\"${CARGO_HOME:-$HOME/.cargo}\"\nexport RUSTUP_HOME=\"${RUSTUP_HOME:-$HOME/.rustup}\"\n",
        );
        let _ = writeln!(
            text,
            "export HOME={}",
            shell_quote(&self.home.to_string_lossy())
        );
        for (name, value) in self.env_values() {
            let _ = writeln!(text, "export {name}={}", shell_quote(&value));
        }
        let _ = writeln!(text, "unset {}", CLEARED_ENV.join(" "));
        text
    }

    fn powershell_env(&self) -> String {
        let mut text = String::from(
            "if (-not $env:CARGO_HOME) { $env:CARGO_HOME = Join-Path $env:USERPROFILE '.cargo' }\nif (-not $env:RUSTUP_HOME) { $env:RUSTUP_HOME = Join-Path $env:USERPROFILE '.rustup' }\n",
        );
        let home = powershell_quote(&self.home.to_string_lossy());
        let _ = writeln!(text, "$env:USERPROFILE = {home}\n$env:HOME = {home}");
        for (name, value) in self.env_values() {
            let _ = writeln!(text, "$env:{name} = {}", powershell_quote(&value));
        }
        let cleared: Vec<String> = CLEARED_ENV
            .iter()
            .map(|name| format!("Env:{name}"))
            .collect();
        let _ = writeln!(
            text,
            "Remove-Item {} -ErrorAction SilentlyContinue",
            cleared.join(", ")
        );
        text
    }
}

struct Repo<'w> {
    world: &'w World,
    dir: PathBuf,
}

impl Repo<'_> {
    fn command(&self) -> Command {
        let world = self.world;
        let mut command = Command::new("git");
        // Any inherited GIT_* variable (GIT_CONFIG, GIT_DIR, GIT_TRACE2_EVENT...) could send
        // a write outside the demo folder.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .arg("-C")
            .arg(&self.dir)
            .env("HOME", &world.home)
            .env("XDG_CONFIG_HOME", world.home.join(".config"))
            .env("GIT_CONFIG_GLOBAL", world.home.join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        command
    }

    fn run(&self, mut command: Command, args: &[&std::ffi::OsStr]) -> Result<String> {
        self.world.inside(&self.dir)?;
        let output = command
            .args(args)
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {} in {} failed: {}",
                args.iter()
                    .map(|arg| arg.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" "),
                self.dir.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(|arg| arg.as_ref()).collect();
        self.run(self.command(), &args)
    }

    fn git_os(&self, args: &[&std::ffi::OsStr]) -> Result<String> {
        self.run(self.command(), args)
    }

    fn write(&self, file: &str, text: &str) -> Result<()> {
        let path = file
            .split('/')
            .fold(self.dir.clone(), |path, part| path.join(part));
        self.world.write(&path, text)
    }

    fn commit(&self, ago: i64, message: &str, files: Files) -> Result<()> {
        self.commit_by(&OWNER, ago, message, files)
    }

    fn commit_by(&self, author: &Person, ago: i64, message: &str, files: Files) -> Result<()> {
        for (file, text) in files {
            self.write(file, text)?;
        }
        self.git(&["add", "-A"])?;
        let date = format!("{} +0000", self.world.now - ago - jitter(message));
        let mut command = self.command();
        command
            .env("GIT_AUTHOR_NAME", author.name)
            .env("GIT_AUTHOR_EMAIL", author.email)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_NAME", author.name)
            .env("GIT_COMMITTER_EMAIL", author.email)
            .env("GIT_COMMITTER_DATE", &date);
        self.run(
            command,
            &[
                "commit".as_ref(),
                "-q".as_ref(),
                "-m".as_ref(),
                message.as_ref(),
            ],
        )
        .map(drop)
    }

    /// Marks `branch` as pushed to `origin` as it is now. Only the local remote-tracking
    /// ref is written; nothing is contacted, so later commits show as ahead.
    fn publish(&self, branch: &str) -> Result<()> {
        let tracking = format!("refs/remotes/origin/{branch}");
        self.git(&["update-ref", &tracking, branch])?;
        self.git(&[
            "branch",
            "-q",
            &format!("--set-upstream-to=origin/{branch}"),
            branch,
        ])
        .map(drop)
    }

    /// Commits that exist only on `origin/branch`, as if someone else had pushed them
    /// and they had been fetched: the branch ends up behind its upstream.
    fn upstream(&self, branch: &str, commits: &[(i64, &str, Files)]) -> Result<()> {
        let scratch = "demo-upstream";
        self.git(&["checkout", "-q", "-b", scratch, &format!("origin/{branch}")])?;
        for (ago, message, files) in commits {
            self.commit_by(&COLLEAGUE, *ago, message, files)?;
        }
        self.git(&[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            scratch,
        ])?;
        self.git(&["checkout", "-q", branch])?;
        self.git(&["branch", "-q", "-D", scratch]).map(drop)
    }
}

fn push_unique(list: &RefCell<Vec<PathBuf>>, path: &Path) {
    let mut list = list.borrow_mut();
    if !list.iter().any(|known| known == path) {
        list.push(path.to_owned());
    }
}

fn io(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

fn canonical(dir: &Path) -> Result<PathBuf> {
    let path = std::fs::canonicalize(dir).map_err(|error| io(dir, error))?;
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => Ok(PathBuf::from(rest)),
        _ => Ok(path),
    }
}

/// Claude Code's folder name for a project: every UTF-16 unit that is not an ASCII
/// letter or digit becomes `-`; names over 200 bytes are cut and get a hash suffix.
fn claude_slug(path: &Path) -> String {
    const LIMIT: usize = 200;
    let text = path.to_string_lossy();
    let mut slug: String = text
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect();
    if slug.len() > LIMIT {
        let hash = text.encode_utf16().fold(0i32, |hash, unit| {
            hash.wrapping_shl(5)
                .wrapping_sub(hash)
                .wrapping_add(i32::from(unit))
        });
        slug.truncate(LIMIT);
        slug.push('-');
        slug.push_str(&base36(hash.unsigned_abs()));
    }
    slug
}

fn base36(mut value: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    loop {
        digits.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

fn uuid(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let mut bytes: [u8; 16] = digest[..16].try_into().unwrap_or_default();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Up to 50 minutes, so events do not all fall on the hour; every event is at least
/// two hours before the anchor, so none ends up in the future.
fn jitter(seed: &str) -> i64 {
    let digest = Sha256::digest(seed.as_bytes());
    i64::from(u16::from_le_bytes([digest[0], digest[1]])) % (50 * MINUTE)
}

fn json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(control));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn toml(text: &str) -> String {
    json(text)
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn powershell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let slash = if text.starts_with('/') { "" } else { "/" };
    let mut uri = format!("file://{slash}");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn current_hour() -> Result<i64> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let seconds = i64::try_from(seconds).map_err(|error| error.to_string())?;
    Ok(seconds - seconds % HOUR)
}

/// `YYYY-MM-DD` (taken as 18:00 UTC) or `YYYY-MM-DDTHH:MM[:SS][Z]`, always UTC.
fn parse_time(text: &str) -> Result<i64> {
    let invalid = || format!("--now {text:?}: write YYYY-MM-DD or YYYY-MM-DDTHH:MM (UTC)");
    let text = text.trim().trim_end_matches(['Z', 'z']);
    let (date, time) = text.split_once(['T', 't', ' ']).unwrap_or((text, "18:00"));
    let numbers = |part: &str, separator: char| -> Option<Vec<i64>> {
        part.split(separator)
            .map(|piece| piece.parse::<i64>().ok())
            .collect()
    };
    let date = numbers(date, '-').ok_or_else(invalid)?;
    let time = numbers(time, ':').ok_or_else(invalid)?;
    let (&[year, month, day], [hour, minute, rest @ ..]) = (date.as_slice(), time.as_slice())
    else {
        return Err(invalid());
    };
    let second = rest.first().copied().unwrap_or(0);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(hour)
        || !(0..60).contains(minute)
        || !(0..60).contains(&second)
        || rest.len() > 1
    {
        return Err(invalid());
    }
    Ok(days_from_civil(year, month, day) * DAY + hour * HOUR + minute * MINUTE + second)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil(seconds: i64) -> (i64, i64, i64) {
    let days = seconds.div_euclid(DAY) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn date_text(seconds: i64) -> String {
    let (year, month, day) = civil(seconds);
    format!("{year:04}-{month:02}-{day:02}")
}

fn clock(seconds: i64) -> String {
    let rest = seconds.rem_euclid(DAY);
    format!(
        "{:02}:{:02}:{:02}",
        rest / HOUR,
        rest / MINUTE % 60,
        rest % 60
    )
}

fn iso(seconds: i64) -> String {
    format!("{}T{}.000Z", date_text(seconds), clock(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        let seconds = parse_time("2026-11-29T18:30").unwrap();
        assert_eq!(iso(seconds), "2026-11-29T18:30:00.000Z");
        assert_eq!(
            iso(parse_time("2024-02-29").unwrap()),
            "2024-02-29T18:00:00.000Z"
        );
        assert!(parse_time("2026-13-01").is_err());
        assert!(parse_time("yesterday").is_err());
    }

    #[test]
    fn slugs_match_claude_code() {
        assert_eq!(
            claude_slug(Path::new("/home/user/Projects/work/billing-api")),
            "-home-user-Projects-work-billing-api"
        );
        let long = format!("/{}", "a".repeat(250));
        let slug = claude_slug(Path::new(&long));
        assert!(slug.starts_with(&format!("-{}", "a".repeat(199))));
        assert_eq!(slug.as_bytes()[200], b'-');
    }

    #[test]
    fn uuids_are_stable_and_well_formed() {
        let id = uuid("seed");
        assert_eq!(id, uuid("seed"));
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
    }

    #[test]
    fn refuses_a_folder_that_is_not_empty() {
        let dir = std::env::temp_dir().join(format!("fb-demo-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("keep"), "x").unwrap();
        assert!(World::create(&dir, None, 0).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
