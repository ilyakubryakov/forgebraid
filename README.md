# ForgeBraid

A desktop project manager for people who keep many repositories and work in them with
coding agents. ForgeBraid finds every project under your projects root and shows, for each
one, its git state, where it pushes (your own hosting or a work remote), which coding agents
are set up (Claude Code, Codex, Antigravity), their sessions and memory. It creates
projects and moves them so that every path, link and reference that points at them is
updated, verified, and can be rolled back.

The app ships with its own source as your first project: extend it with your own coding
agent, and it rebuilds and restarts itself.

Linux first. Windows and macOS later.

- `fbraid`: the command line, for scripts, launchers and agents
- `forgebraid`: the desktop app (Iced)

Both use the same library, `forgebraid-core`.

The desktop tray menu opens ForgeBraid, Settings and recent projects, rescans the
catalogue, and quits the app. A left click toggles the window where supported.
Enable **Closing the window keeps ForgeBraid in the tray** under **Settings > Window**
to keep the app running after closing its window. On Linux this requires a
StatusNotifierItem host, such as KDE Plasma, Waybar, or Quickshell.

Right-click a project row or its header to open the project menu. Use **Menu** or
**Shift+F10** for the selected project. The menu can open an editor, folder, terminal or
agent and gives access to tags, Git, references, rename, move and removal. Rename
uses the move plan and journal in the project's current parent folder. Remove reviews
Git warnings, active processes and incoming references before moving the project to
the system trash. Agent data outside the project folder stays in place.

Use **Back**, **Esc** or a project row to leave Settings. ForgeBraid asks about unsaved
config edits. Theme, window and built-in editor preferences apply immediately.

## Install

- Nix: `nix run github:<owner>/forgebraid` (or `nix profile install`).
- Debian, Ubuntu: the `.deb` from the release page; Fedora, openSUSE: the `.rpm`.
- Arch: `forgebraid-bin` or `forgebraid` from the AUR.
- Any Linux: the `x86_64-linux.tar.gz` (glibc 2.28 or newer).

How releases are made: [docs/RELEASE.md](docs/RELEASE.md).

## Build

You need a Rust toolchain (stable, edition 2024) and `git`.

```sh
cargo build --release
./target/release/fbraid --help
./target/release/forgebraid
```

To put the app in your desktop menu, install the binaries on your `PATH` and copy
`packaging/linux/forgebraid.desktop` to `~/.local/share/applications/`. The window's app id
is `forgebraid`, for window manager rules.

Run the checks:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Configure

`$XDG_CONFIG_HOME/forgebraid/config.toml` (usually `~/.config/forgebraid/config.toml`).
Every key is optional. The desktop app edits it in Settings and keeps your comments and
layout; a symlinked config is written at its target. `fbraid config check` reports values
that would make an action fail.

On macOS the desktop app starts by reading `PATH` from your login shell (`$SHELL -l`, a
few seconds at most), because apps opened from the Finder or the Dock get only the system
folders and would not find git, the agents, kitty or cargo.

```toml
projects_root = "~/Projects"

# Remotes you own. Everything else counts as work: actions on it ask first.
# "host" matches every owner on that host, "host/owner" one owner.
personal_remotes = ["github.com/alice", "git.example.org"]

# Files and folders searched for references to a project, besides the projects root.
# Default: shell rc files, ~/.config, desktop entries, ~/.local/bin, agent config files.
# reference_roots = ["~/.config", "~/.zshrc"]

# Agent terminals by default: on Linux kitty with tmux; on macOS kitty.app with tmux,
# started through `open -n -a kitty` (kitty is required unless `terminal` is set);
# on Windows a new Windows Terminal window (`wt.exe`) running the agent directly.
# The two keys below apply on Linux and macOS only: Windows has no tmux.
# tmux_socket = "agents"
# launch_via_shell = true

# Where the app's own source lives, if not where it was built from.
# source_dir = "~/Projects/forgebraid"
# upstream_remote = "origin"            # what `fbraid self update` fast-forwards from

# Replace the default terminal: an argv template; {dir}, {title} and {class} must be whole
# arguments, and the command to run is appended. For example:
# terminal = ["foot", "--app-id", "{class}", "--title", "{title}", "--working-directory", "{dir}"]
# terminal = ["open", "-n", "-a", "WezTerm", "--args", "start", "--cwd", "{dir}", "--"]  # macOS
# terminal = ["wezterm", "start", "--cwd", "{dir}", "--"]                                # Windows
# macOS apps started through `open` do not inherit the working folder, so pass {dir}.
# On Windows, `;` in arguments for wt.exe is escaped, and agents installed as npm `.cmd`
# shims are found through PATHEXT.

# Editor for "Open in editor" and `fbraid edit`: an argv; the path is appended, or goes where
# a whole {path} argument stands. Without it, $VISUAL or $EDITOR opens in the terminal.
# editor = ["code", "--new-window"]
# editor = ["open", "-a", "Visual Studio Code"]  # macOS, without the `code` command
# editor_in_terminal = false            # true for terminal editors such as nvim or hx
```

## Use

```sh
fbraid list [--tree] [--json]             # every project: branch, state, remote, agents
fbraid edit [PATH] [--dry-run]            # open a project or a file in your editor
fbraid config path|show|check             # where the config is, what it holds, what is wrong
fbraid tag create client --colour blue    # your own tags; also add, remove, rename, delete
fbraid tag add ~/Projects/group/tool client
fbraid list --tag client
fbraid refs ~/Projects/group/tool         # who references this project
fbraid git -p ~/Projects/group/tool diff|stage|unstage|commit|fetch|pull|push
fbraid agents|sessions|memory [DIR]       # agent hub (read-only)
fbraid open claude|codex|antigravity [DIR] [--resume ID | --continue] [--dry-run]
fbraid review [DIR] --reviewer codex [--commit SHA | --uncommitted]   # cross-review
fbraid new group/name --init --agents claude,codex [--remote URL]
fbraid init [DIR] --agents claude,codex [--dry-run]   # set up agents in an existing project
fbraid remove DIR [--yes [--confirm ID]]   # move a project to the trash after showing what would be lost
fbraid self status|rebuild|rollback|update
```

### Moving a project

```sh
fbraid move plan ~/Projects/old/tool ~/Projects/new/tool   # changes nothing
fbraid move apply <plan.json>
fbraid move verify <plan.json>
fbraid move rollback <plan id>
fbraid move adopt <old path> <new path>   # the folder was already moved, by hand or by sync
```

The plan lists every file edit (old and new text), link change, worktree repair and agent
data step, every blocker, and everything it will not touch so you can check it by hand.
You may delete steps from a plan before applying it; you cannot add or change them.

## Safety

ForgeBraid works on real projects, including your employer's code.

- Reading never writes: git runs with `--no-optional-locks` and without fsmonitor; agent
  data folders and transcripts are only read.
- Nothing is pushed automatically. A push to a work remote asks twice and names the real
  destination, including `pushurl` and `insteadOf` rewrites.
- A move has a plan, a journal and a rollback. History (git history, agent transcripts,
  logs, shell history) is never rewritten. Files edited after the move stop the rollback
  instead of being overwritten.
- Credentials are never stored in config files or command arguments, and are removed from
  URLs and error messages before they are shown.

## Develop

The repository is generic and public. Personal agent instructions live outside git:
`CLAUDE.local.md`, `AGENTS.override.md` and `docs/local/` are ignored. Agent instructions:
[AGENTS.md](AGENTS.md). Design and decisions: [docs/DESIGN.md](docs/DESIGN.md). Progress:
[docs/ROADMAP.md](docs/ROADMAP.md).

## Licence

MIT, see [LICENSE](LICENSE). Third-party assets and their licences:
[THIRD_PARTY.md](THIRD_PARTY.md).
