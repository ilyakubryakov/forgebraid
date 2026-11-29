# Screenshots

The pictures in `docs/screenshots/` are taken on a made-up demo world, never on a real
projects folder. `cargo xtask demo` builds that world: a fake home with Claude Code,
Codex and Antigravity data, about fifteen git projects in varied states, and a ForgeBraid
config and tags file. Every name, host and person in it is invented.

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
| `linux-agents-dark.png` | Agents tab of `work/billing-api`, Catppuccin theme (the README's first picture) |
| `linux-overview-dark.png` | Overview of `work/billing-api`, Catppuccin theme |
| `linux-agents.png` | Agents tab of `work/billing-api`, system light theme |
| `linux-move.png` | Move plan of `work/billing-api` to `clients/` (plan only, do not apply) |
| `linux-settings.png` | Settings |
| `macos.png`, `windows.png` | Agents tab of `work/billing-api` with the system's own window frame |

How they were taken: on Linux in a headless sway (`WLR_BACKENDS=headless`) driven
through wayvnc and `vncdo`, captured with `grim`, so nothing touches the desktop in use;
on macOS `screencapture -l <window id>` of the app window only; on Windows a capture of
the window's frame bounds in the logged-in session. The Linux pictures get rounded
corners and a shadow with ImageMagick; macOS adds its own.

Delete the demo home when done; it is not reused between releases.
