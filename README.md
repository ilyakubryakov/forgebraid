<p align="center">
  <img src="packaging/icons/png/forgebraid-128.png" width="96" alt="ForgeBraid logo">
</p>

<h1 align="center">ForgeBraid</h1>

<p align="center">
  A desktop home for all your repositories and the coding agents that work in them.<br>
  Linux, macOS, Windows. Desktop app <code>forgebraid</code> and CLI <code>fbraid</code>.
</p>

<p align="center">
  <a href="https://github.com/ilyakubryakov/forgebraid/releases/latest">Download</a> ·
  <a href="#what-it-does">What it does</a> ·
  <a href="#install">Install</a> ·
  <a href="#command-line">CLI</a> ·
  <a href="#safety">Safety</a>
</p>

<p align="center">
  <img src="docs/screenshots/linux-agents-dark.png" alt="ForgeBraid on Linux: the project tree and the agents of a work project">
</p>

## Why I built it

I keep a lot of repositories: my own, my employers', forks, experiments. Some push to my
own server, some to GitHub, some to a company GitLab, some nowhere. In most of them I work
with Claude Code or Codex, and every agent keeps its own sessions, memory and instruction
files somewhere else.

After one reorganisation of my projects folder I counted how many places pointed at
project paths: agent data folders keyed by path, shell aliases, systemd units, editor
workspaces, Nix inputs, links between repositories. Moving a folder by hand broke half of
them, and one tool merged two agent folders and lost transcripts.

So I wanted one place that knows every project, tells me which of them are work and which
are mine, shows what each agent did there, and moves a project without breaking anything.
That is ForgeBraid.

## What it does

### Every project in one tree

ForgeBraid walks your projects root and finds repositories, nested repositories, linked
worktrees and plain folders with build or agent files. For each one you see the branch,
uncommitted changes, commits ahead and behind, and where it pushes. Remotes on hosts you
mark as yours are personal, remotes that are local paths are local, everything else is
work: marked in the tree, and a push to it asks first. Search, filter (dirty, ahead, no upstream, work, by agent, by your
own tags) and open anything in your editor, terminal or file manager.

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

### Moving and renaming without breaking links

A move starts with a plan you can read: every file edit with old and new text, every
agent data folder that follows the project, every worktree repair, and everything
ForgeBraid will not touch so you can check it yourself. Applying writes a journal and
backups, verify checks that git and references are fine, and rollback restores the old
state and stops if you edited something since. History (git history, agent transcripts,
logs) is never rewritten.

<p align="center">
  <img src="docs/screenshots/linux-move.png" alt="A move plan: agent config, tags, shell rc, a linked worktree and the Claude Code data folder, all listed before anything changes">
</p>

### Git without leaving the tree

Diff, stage, commit, fetch, fast-forward pull. Push only when you press it, and a push
to a work remote asks for confirmation and names the real destination, including
`pushurl` and `insteadOf` rewrites.

### Removing goes to the trash, after a plan

Remove shows what you would lose first: uncommitted changes, commits on any branch that
are on no remote, stashes, nested repositories, programs still working in the folder,
other projects that point at it. Then the folder goes to the system trash, never deleted
for good.

### The app is its own project

Clone ForgeBraid's source into your projects folder and point `source_dir` at it
(a build from that checkout finds it by itself): the app treats it as one of your
projects. Ask your agent to change it, press **Rebuild and restart**: it builds
into a separate folder, runs the tests, swaps the binary and keeps the previous build
for rollback.

## On every desktop

| Linux | macOS | Windows |
|---|---|---|
| ![Linux](docs/screenshots/linux-agents-dark.png) | ![macOS](docs/screenshots/macos.png) | ![Windows](docs/screenshots/windows.png) |

Light and dark follow the system, with built-in themes on top. A tray icon keeps it one
click away, and closing the window can keep it in the tray (on Linux this needs a
StatusNotifierItem host, such as KDE Plasma or Waybar).

## Install

Packages for every release are on the
[releases page](https://github.com/ilyakubryakov/forgebraid/releases/latest):

| System | Package |
|---|---|
| Debian, Ubuntu | `.deb` |
| Fedora, openSUSE | `.rpm` |
| Arch | `PKGBUILD-bin` from the release |
| Any x86_64 Linux (glibc 2.28+, Wayland or X11) | `x86_64-linux.tar.gz` |
| NixOS, Nix | `nix run github:ilyakubryakov/forgebraid` |
| macOS 12+ (Apple silicon) | `.dmg` |
| Windows 10/11 | `.zip` |

The macOS and Windows builds are not signed. On macOS, after the first launch is
blocked, allow it in System Settings > Privacy & Security > **Open Anyway**. On Windows
SmartScreen may warn: **More info** > **Run anyway**.

Build it yourself with a stable Rust toolchain and `git`:

```sh
cargo build --release
./target/release/forgebraid      # desktop app
./target/release/fbraid --help   # command line
```

## Command line

Everything the app does, the CLI does too, so scripts, launchers and agents can use it.

```sh
fbraid list --tree                        # every project: branch, state, remote, agents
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
fbraid list [--tree] [--json] [--tag NAME]
fbraid edit [PATH] [--dry-run]
fbraid config path|show|check
fbraid tag list|create|colour|rename|delete|add|remove ...
fbraid refs <project> [--root DIR] [--json]
fbraid git -p <project> diff|stage|unstage|commit|fetch|pull|push
fbraid move plan|adopt|apply|verify|rollback ...
fbraid agents|sessions|memory [DIR]
fbraid open claude|codex|antigravity [DIR] [--resume ID | --continue] [--dry-run]
fbraid review [DIR] --reviewer codex [--commit SHA | --uncommitted]
fbraid new group/name [--init] [--agents claude,codex] [--remote URL]
fbraid init [DIR] --agents claude,codex [--dry-run]
fbraid remove DIR [--yes [--confirm ID]] [--accept-partial-process-check]
fbraid self status|rebuild|rollback|update
```

</details>

## Configure

<p align="center">
  <img src="docs/screenshots/linux-settings.png" alt="Settings: theme, tray, editor and terminal choosers, projects folder and personal remotes picked from the catalogue">
</p>

Settings in the app edit `~/.config/forgebraid/config.toml` (on Windows
`%APPDATA%\forgebraid\config.toml`) and keep your comments. Every key is optional;
`fbraid config check` tells you what is wrong.

```toml
projects_root = "~/Projects"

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
