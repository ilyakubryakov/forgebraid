# Screenshots

[ForgeBraid](../README.md) / [Documentation](README.md) / Design

The pictures in `docs/screenshots/` are taken on a made-up demo world, never on a real
projects folder. `cargo xtask demo` builds that world: a fake home with Claude Code,
Codex and Antigravity data, about fifteen git projects in varied states, and a ForgeBraid
config and tags file. Every name, host and person in it is invented.

## Keep a consistent frame

Use the same demo repository and scale for related captures. Show the real
window on each platform. For a Linux example on [OniNix](../README.md#oninix),
keep the panel or window frame visible in a wide shot and crop a second
capture to the task. Use a neutral background you can redistribute.
Label the platform and app version. Show [Fleetwright](../README.md#optional-fleetwright-integration)
only when configured, and check the full frame for personal data.

## Build the world

```sh
cargo build -p forgebraid-gui -p forgebraid-cli
cargo xtask demo /tmp/forgebraid-demo
```

The folder must be new or empty, and it should not sit inside another project (the app
shows instruction files from parent folders). Everything is written under it; nothing
outside it is touched. The world is reproducible: the same folder and `--now` give the
same files and commit hashes. Without `--now` the anchor is the current hour, so
"2 hours ago" stays true on the day you take the screenshots. The anchor is printed;
pass it again to rebuild the same world:

```sh
cargo xtask demo /tmp/forgebraid-demo --now 2026-11-29T18:00
```

What it contains:

- `personal/`, `work/`, `oss/` and `experiments/` groups. `work/` projects push to
  `git.acme-corp.example` and are marked as work; `github.com/mirakestrel` and
  `git.kestrel.example` are listed in `personal_remotes`.
- Clean, dirty (staged, modified, untracked), ahead, behind and diverged branches, a
  branch without an upstream, a nested repository (`personal/dotfiles/nvim`), a linked
  worktree (`work/billing-api-hotfix`) and a project without git (`personal/recipe-box`).
- `AGENTS.md`, `CLAUDE.md` and `GEMINI.md` in different combinations: imports,
  identical copies, one pair that drifted (`work/billing-api`), and projects with none.
- Claude Code, Codex and Antigravity sessions with titles and times over the last weeks,
  Claude memory with a broken link, a possibly stale path and a file missing from the
  index, and the tags `client`, `rust` and `weekend`.

Ahead and behind come from local remote-tracking refs, so no server is needed. The demo
git config sets `protocol.allow = never`: Fetch, Pull and Push fail at once instead of
reaching a network.

## Start the app on it

The command prints the environment for the shell it runs in and saves it as
`demo-env.sh` and `demo-env.ps1` in the folder. The variables apply to that shell only.

Linux and macOS (bash or zsh):

```sh
. /tmp/forgebraid-demo/demo-env.sh
target/debug/forgebraid
```

Windows (PowerShell):

```powershell
. C:\path\to\forgebraid-demo\demo-env.ps1
target\debug\forgebraid.exe
```

If the execution policy refuses the script, paste the printed lines instead.

The script points `HOME` (and `USERPROFILE` on Windows), the `XDG_*` folders and
`GIT_CONFIG_GLOBAL` at the demo home, and unsets `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
the Claude memory overrides and `FORGEBRAID_THEME_FILE`, so the app reads only the demo
world. `CARGO_HOME` and `RUSTUP_HOME` keep their real values, so `cargo run` still
works. On macOS start the binary from that shell; an app bundle opened from Finder does
not inherit it. With the home redirected the app uses its built-in theme.

Check it from the CLI in the same shell:

```sh
fbraid list --tree
fbraid sessions ~/Projects/work/billing-api
fbraid memory ~/Projects/personal/tidewatch
fbraid agents ~/Projects/work/billing-api
fbraid tag list
```

## A home that looks like a real one

Paths are on screen (the project header, the status line), so a demo folder such as
`/tmp/forgebraid-demo/home` shows up in the pictures. `--home-name NAME` puts the home
at `DIR/NAME` inside an existing folder instead, and writes everything, the env scripts
included, inside it:

```sh
cargo xtask demo /Users/Shared --home-name mira                 # macOS, no sudo needed
cargo xtask demo C:\Users --home-name mira                      # Windows, as an administrator
```

On Linux `/home` is not writable; run the generator and the app in a private mount
namespace with a folder of your own bound over `/home` (`unshare -Urm`, then
`mount --bind`), so the app sees `/home/mira`.

The app opens the project and tab it showed last (`last_project` and `last_tab` in
`gui.json` in its state folder), so writing that file before the start picks the view
without clicking:

```json
{"sidebar_width": 340, "last_project": "/Users/Shared/mira/Projects/work/billing-api", "last_tab": "Agents"}
```

## Take the pictures

| File | View |
| --- | --- |
| `linux-agents-dark.png` | Agent hub, conversation history and Fleetwright installation |
| `linux-agents.png` | Same window after switching to Catppuccin Latte in the demo profile |
| `linux-overview-dark.png` | Last conversation, Git state and tags of `work/billing-api` |
| `linux-quick-open.png` | Keyboard search for `billing` |
| `linux-git.png` | Staged patch of `internal/webhooks/retry.go` |
| `linux-move.png` | Impact of moving `work/billing-api` to `clients/` (plan only) |
| `linux-settings.png` | Follow OniNix Control Center in the theme picker |
| `macos.png`, `windows.png` | Agent hub with native window frames from the 1.0 release |

For the 1.1 Linux captures, use a private Sway output on Wayland
(`WLR_BACKENDS=headless`) at 1.5x scale. Control the demo with `wayvnc` on a private
Unix socket and `vncdo`. Put only the palette JSON under the demo user's
`$XDG_STATE_HOME/theme/current/quickshell-colors.json` and leave the app theme unset.
Switch the demo's `current` symlink to capture another palette without restarting.
Capture the output with `grim` and use the OniNix screenshot backdrop for the frame
and shadow. The desktop in use stays out of the picture.

On macOS use `screencapture -l <window id>`. On Windows capture the window frame
bounds in the logged-in session. Delete the demo home after the capture session.

---

[Previous: Interface style](STYLE.md) · [All guides](README.md) · [Next: Roadmap](ROADMAP.md)
