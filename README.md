<a id="top"></a>

<h1 align="center"><img src="docs/assets/masthead.svg" width="1080" alt="ForgeBraid"></h1>

<p align="center">Find a repository, inspect its changes and resume a coding session.<br>Desktop app and CLI for Linux, macOS and Windows.</p>

<p align="center">
  <a href="https://github.com/ilyakubryakov/forgebraid/releases/latest">Download</a> ·
  <a href="#install">Install</a> ·
  <a href="#coding-agents-per-project">Agents</a> ·
  <a href="#command-line">CLI</a> ·
  <a href="#safety">Safety</a> ·
  <a href="docs/README.md">Guides</a>
</p>

<p align="center">
  <img src="docs/screenshots/linux-agents-dark.png" alt="ForgeBraid on Linux: the project tree and the agents of a work project">
</p>

[OniNix](#oninix) can supply the desktop palette. Connect
[Fleetwright](#optional-fleetwright-integration) on Linux or macOS to search
project decisions and open a terminal session from the same project.

## What it does

Open a folder of projects and ForgeBraid shows which branches need attention, where
they push and what your agents were working on. Select a repository to see the last
conversation alongside staged, unstaged and untracked changes.

| To get started | In ForgeBraid |
| --- | --- |
| Find a project or action | Press **Ctrl+K** (**Cmd+K** on macOS) and type a few letters. |
| Pick up a conversation | Choose **Resume** in Overview or **Reattach** for a verified tmux pane. |
| Review a change | Open **Git**, select a file and inspect the patch or request a second opinion. |
| Switch project folders | Add a root in **Settings > Projects** and switch above the tree. |

![Quick open searching across projects and actions](docs/screenshots/linux-quick-open.png)

### Every project in one tree

Find nested repositories, linked worktrees and plain folders with build or agent files.
Filter by **Favorites**, **Recent**, **Needs attention**, **Active agents** or your own
tags. The desktop shows one root at a time. Run `fbraid list --all-roots` to see them all.

Mark hosts or repository owners as personal in Settings. Local paths are marked local.
Other remotes are marked work, and pushing to one requires confirmation.

<p align="center">
  <img src="docs/screenshots/linux-overview-dark.png" alt="A work project: branch, dirty state, commits ahead, its work remote and tags">
</p>

### Coding agents per project

Claude Code, Codex and Antigravity are first-class:

- which instruction files exist (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`) and where they
  have drifted apart;
- past sessions with titles and times, and the ones running right now (on macOS and
  Windows that check is partial: the system hides some processes);
- **Start**, **Continue** and **Resume** open the agent in your terminal (kitty with tmux,
  Windows Terminal, or your own command);
- Claude Code memory per project, with broken links and stale paths flagged;
- projects without agents are marked, and a plan sets them up (instruction files,
  `.gitignore` lines for the personal layer, the memory folder);
- cross-review: hand the last commit or the uncommitted diff to a second agent.

<p align="center">
  <img src="docs/screenshots/linux-agents.png" alt="Agent hub: sessions, memory and instruction files of a project">
</p>

### Optional Fleetwright integration

In ForgeBraid 1.1 on Linux and macOS, connect [Fleetwright](https://github.com/ilyakubryakov/fleetwright)
with **Install Fleetwright** in **Settings > Fleetwright** or in
**Agents**. Git and Python 3.11+ with SQLite FTS5 and curses are required. Interactive
agent sessions also need tmux and the agent's CLI. On Windows the panel says **Coming soon**.

ForgeBraid checks for a compatible checkout at the absolute path in
`FLEETWRIGHT_DIR`, then looks for one via `agent-console` on `PATH`. It can
also use its own copy. **Install Fleetwright** downloads a pinned revision
from GitHub, verifies its contents and stores it in the ForgeBraid data folder.
Installation needs no administrator privileges and leaves your shell and scheduled jobs alone.

[OniNix 0.5.1](https://github.com/ilyakubryakov/oninix/releases/tag/v0.5.1)
packages an older Fleetwright without `agent-console`. If you only have that
version, choose **Install Fleetwright** here. Your terminal commands stay in place.

In **Agents**, open the lead or choose a new session, inspect worktree tasks and diffs,
request a review, delegate a task, search indexed decisions and check usage. Changing the
Fleetwright lead affects other projects too. Review the recipient, permissions and project
before sending work. After you open the integration, pending questions appear in the project
header and can be handled in the Fleetwright console.

### Preview a move or rename

![A project move starts with a plan. Confirm the selected edits, verify paths and use the journal for rollback if needed.](docs/diagrams/move.svg)

Choose a destination and click **Generate plan**. Read **Impact** for blockers and
manual checks, inspect **Full edits**, then review and confirm. **Archive** suggests
a location under the archive group and follows the same steps.

The plan lists every file edit with old and new text, every
agent data folder that follows the project, every worktree repair, and everything
ForgeBraid will not touch so you can check it yourself. Applying writes a journal and
backups, verify checks that git and references are fine, and rollback restores the old
state and stops if you edited something since. History (git history, agent transcripts,
logs) is never rewritten.

<p align="center">
  <img src="docs/screenshots/linux-move.png" alt="Preview of the files and references affected by moving billing-api">
</p>

### Git without leaving the tree

Open a file diff, inspect recent commits, create or switch branches, and protect linked
worktrees from pruning. Save tracked changes to a stash or apply a stash while keeping it.
Request a review from a second agent in the Git tab. Use the remote links to visit the
repository, issues and pull or merge requests on supported hosts.

Stage, commit, fetch and fast-forward pull. Push only when you press it, and a push
to a work remote asks for confirmation and names the real destination, including
`pushurl` and `insteadOf` rewrites.

![Local Git changes and patch preview](docs/screenshots/linux-git.png)

### Review a removal before moving to trash

Remove shows what you would lose first: uncommitted changes, commits on any branch that
are on no remote, stashes, nested repositories, programs still working in the folder,
other projects that point at it. Then the folder goes to the system trash, never deleted
for good.

### Rebuild from a source checkout

If you work on ForgeBraid itself, set `source_dir` to the checkout. For a self-managed
build, **Rebuild and restart** builds in a separate folder, runs the tests and keeps the
previous binary for rollback. For package installations, use your package manager.

## On every desktop

| Linux · 1.1 | macOS · 1.0 | Windows · 1.0 |
|---|---|---|
| [![Linux capture](docs/screenshots/linux-agents-dark.png)](docs/screenshots/linux-agents-dark.png) | [![macOS capture](docs/screenshots/macos.png)](docs/screenshots/macos.png) | [![Windows capture](docs/screenshots/windows.png)](docs/screenshots/windows.png) |

Light and dark follow the system, with built-in themes on top. A tray icon keeps it one
click away, and closing the window can keep it in the tray (on Linux this needs a
StatusNotifierItem host, such as KDE Plasma or Waybar).

## OniNix

<img src="docs/assets/oninix-relay.svg" width="22" height="22" alt=""> Try the [OniNix repository](https://github.com/ilyakubryakov/oninix) as a sample project. Open a commit in ForgeBraid to inspect its diff.

On [OniNix](https://oninix.k3lmiir.eu/), ForgeBraid follows the active Control Center palette on first launch. Switch palettes
in Control Center and the open window updates automatically. If you already picked
a theme, select **Settings > General > Appearance > Follow OniNix Control Center**
to restore this behavior. Passing `--theme-file` overrides the selection for that launch.

Linux packages include a transparent application icon and a symbolic tray icon.
The OniNix dock can tint the same silhouette to match your desktop.

## Install

Packages for every release are on the
[releases page](https://github.com/ilyakubryakov/forgebraid/releases/latest):

| System | Package |
|---|---|
| Debian, Ubuntu | `.deb` |
| Fedora, openSUSE | `.rpm` |
| Arch | `PKGBUILD-bin` from the release |
| x86_64 Linux (glibc 2.28+, Wayland or X11) | `x86_64-linux.tar.gz` |
| NixOS, Nix | `nix run github:ilyakubryakov/forgebraid` |
| macOS 12+ (Apple silicon) | `.dmg` |
| Windows 10/11 | `.zip` |

The macOS app is signed ad hoc and is not notarized. The Windows build is unsigned. On macOS, after the first launch is
blocked, allow it in System Settings > Privacy & Security > **Open Anyway**. On Windows
SmartScreen may warn: **More info** > **Run anyway**.

### Install and update with Nix

Install the desktop launcher and CLI in your user profile. This tracks the GitHub
`main` branch and builds from source. Run the second command when a new release is
available, then quit ForgeBraid completely (including the tray) and reopen it.

```sh
nix profile add github:ilyakubryakov/forgebraid#forgebraid
nix profile upgrade --refresh forgebraid
```

### Build from source

Use a stable Rust toolchain and `git`. On NixOS, run these commands inside `nix develop`
so the window system libraries are available at runtime.

```sh
cargo build --release
./target/release/forgebraid      # desktop app
./target/release/fbraid --help   # command line
```

## Command line

Use `fbraid` from scripts, launchers and agent sessions. Run `fbraid --help` for details.

```sh
fbraid list --tree                        # branch, state, remote and agents
fbraid list --all-roots
fbraid fleetwright status
fbraid refs ~/Projects/group/tool         # who points at this project
fbraid move plan ~/Projects/old/tool ~/Projects/new/tool --out plan.json
fbraid move apply plan.json               # then: move verify / move rollback
fbraid agents|sessions|memory [DIR]       # the agent hub, read-only
fbraid open claude|codex|antigravity [DIR] [--resume ID | --continue]
fbraid review [DIR] --reviewer codex --uncommitted
fbraid new group/name --init --agents claude,codex
fbraid remove DIR [--yes [--confirm ID]]  # to the trash, after the plan
fbraid self status|rebuild|rollback|update
```

<details>
<summary>All commands</summary>

```sh
fbraid list [--tree] [--json] [--tag NAME] [--all-roots]
fbraid edit [PATH] [--dry-run]
fbraid config path|show|check
fbraid tag list|create|colour|rename|delete|add|remove ...
fbraid refs <project> [--root DIR] [--json]
fbraid git -p <project> diff|stage|unstage|commit|fetch|pull|push
fbraid git -p <project> history|branches|switch|worktrees|stash ...
fbraid fleetwright status|install
fbraid fleetwright show [DIR] [--json]
fbraid move plan|adopt|apply|verify|rollback ...
fbraid agents|sessions|memory [DIR]
fbraid open claude|codex|antigravity [DIR] [--resume ID | --continue] [--dry-run]
fbraid review [DIR] --reviewer codex [--commit SHA | --uncommitted]
fbraid new group/name [--init] [--template rust|python|node|go|c] [--agents claude,codex] [--remote URL]
fbraid init [DIR] --agents claude,codex [--dry-run]
fbraid remove DIR [--yes [--confirm ID]] [--accept-partial-process-check]
fbraid self status|rebuild|rollback|update
```

</details>

## Configure

[OniNix appearance](#oninix) · [Fleetwright setup](#optional-fleetwright-integration) · [Safety](#safety)

<p align="center">
  <img src="docs/screenshots/linux-settings.png" alt="General settings with the active Control Center palette">
</p>

Settings in the app edit `~/.config/forgebraid/config.toml` (on Windows
`%APPDATA%\forgebraid\config.toml`) and keep your comments. Every key is optional;
`fbraid config check` tells you what is wrong.

```toml
projects_root = "~/Projects"
# additional_roots = ["~/OtherProjects"]

# Remotes you own: "host" for every owner on it, "host/owner" for one.
# Everything else is work: marked in the app, and a push to it asks first.
personal_remotes = ["github.com/alice", "git.example.org"]
```

<details>
<summary>All keys</summary>

```toml
# Files and folders searched for references to a project, besides the projects root.
# Default: shell rc files, ~/.config, desktop entries, ~/.local/bin, agent config files.
# reference_roots = ["~/.config", "~/.zshrc"]

# Agent terminals: on Linux kitty with tmux; on macOS kitty.app with tmux through
# `open -n -a kitty`; on Windows a new Windows Terminal window. tmux keys: Linux, macOS.
# tmux_socket = "agents"
# launch_via_shell = true

# Your own terminal: an argv template; {dir}, {title} and {class} are whole arguments,
# the command to run is appended.
# terminal = ["foot", "--app-id", "{class}", "--title", "{title}", "--working-directory", "{dir}"]
# terminal = ["open", "-n", "-a", "WezTerm", "--args", "start", "--cwd", "{dir}", "--"]  # macOS
# terminal = ["wezterm", "start", "--cwd", "{dir}", "--"]                                # Windows

# Editor for "Open in editor" and `fbraid edit`; the path is appended or replaces {path}.
# Without it, $VISUAL or $EDITOR opens in the terminal.
# editor = ["code", "--new-window"]
# editor_in_terminal = false            # true for nvim, hx and other terminal editors

# Where the app's own source lives, if not where it was built from.
# source_dir = "~/Projects/forgebraid"
# upstream_remote = "origin"            # what `fbraid self update` fast-forwards from
```

Tags live in `tags.toml` next to the config; move journals in
`$XDG_STATE_HOME/forgebraid/journal` (Windows: `%LOCALAPPDATA%\forgebraid\state\journal`). On macOS the app reads `PATH` from your login shell
at start, so git and the agents are found when it is opened from the Finder.

</details>

## Safety

ForgeBraid works on real projects, including your employer's code, so:

- reading a repository never writes to it: git runs with `--no-optional-locks`, agent
  data is only read;
- nothing is pushed on its own, and a push to a work remote asks first;
- every change outside one project has a plan, a journal and a rollback;
- history (git, agent transcripts, logs) is never rewritten;
- uncommitted work is shown, never changed silently;
- ForgeBraid stores no credentials, and user names and passwords in remote URLs are
  hidden before anything is shown.

## Develop

The design and its decisions are in [docs/DESIGN.md](docs/DESIGN.md), progress in
[docs/ROADMAP.md](docs/ROADMAP.md), how releases are built in
[docs/RELEASE.md](docs/RELEASE.md). I build it together with coding agents; their shared
instructions are in [AGENTS.md](AGENTS.md).

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Licence

MIT, see [LICENSE](LICENSE). Third-party assets: [THIRD_PARTY.md](THIRD_PARTY.md).

---

[Back to top](#top) · [Documentation](docs/README.md) · [OniNix](https://github.com/ilyakubryakov/oninix) · [Fleetwright](https://github.com/ilyakubryakov/fleetwright)
