# Changelog

[ForgeBraid](README.md) / [Documentation](docs/README.md) / Releases

[Current release](#110) · [1.0.0](#100) · [Release procedure](docs/RELEASE.md)

## 1.1.0

- Follow the OniNix Control Center palette as it changes. Use a transparent braid
  in the Linux dock and a symbolic tray icon that works with monochrome panels.
- Fix the Nix package build and install both launcher and CLI with their runtime dependencies.
- Find projects with favorites, recent projects, attention and active-agent filters,
  tags and a keyboard command palette. Save several roots and switch between them.
- Inspect local changes and the last interactive session in Overview. Reattach to a live
  tmux pane or resume a conversation by ID. Browse a combined session history in Agents.
- Install Fleetwright from the desktop on Linux and macOS. View roles, tasks, pending
  questions, usage and knowledge. Confirm before starting work or changing the lead.
- Restore visible patch rows in two-axis scrolling views. Keep filenames visible in
  the patch sidebar and mark tabs with arrows.
- Browse Git history, file patches, branches, linked worktrees and stashes. Request
  independent reviews in the desktop app. Open supported forge links in a browser.
- Start a Rust, Python, Node.js, Go or C project from a template. Review the impact of
  a move or archive before selecting edits. Find advanced preferences in Settings.
- Protect project creation from destination races and linked ignore files. Keep completed
  rollbacks from affecting later moves. Handle large Git inputs and detached review targets.

## 1.0.0

First public release.

What is in it:

- one tree of every project under your projects root, with git state and where each
  one pushes; personal, work and local remotes, and work projects marked;
- the agent hub for Claude Code, Codex and Antigravity: instruction files and their
  drift, past and running sessions, memory, Start, Continue and Resume in your terminal,
  cross-review by a second agent;
- moving and renaming a project with a plan of every edit, a journal, verify and
  rollback, including agent data folders, worktrees and references from other projects;
- git actions, new projects, setting up agents in existing ones, your own tags;
- removal to the system trash after a plan of what would be lost;
- the app rebuilding itself from its own source with tests and a rollback;
- Linux, macOS and Windows, a tray icon, built-in and system themes.

Packages: `.deb`, `.rpm`, an AUR `PKGBUILD-bin` and a tarball for x86_64 Linux, a `.dmg`
for Apple silicon, a `.zip` for Windows, and the Nix flake. The macOS build is signed ad hoc.
Windows binaries are unsigned. Known limitations are listed in
[CHANGELOG.md](https://github.com/ilyakubryakov/forgebraid/blob/main/CHANGELOG.md#known-limitations).

Since 1.0.0-rc.3:

- The desktop app opens the project and tab it showed last.
- Releases: a stable tag (`vX.Y.Z`) is published on GitHub by CI, with the notes from
  this file and every package; release candidates stay on the maintainer's server. The
  Linux release job no longer fails on the notices folder, and the three release jobs
  no longer race to create the release.
- `cargo xtask demo DIR [--home-name NAME]`: a made-up world of projects, agent sessions
  and memory for screenshots and trying the app without touching your own data.
- README with screenshots on Linux, macOS and Windows.

## 1.0.0-rc.3

- `fbraid remove` and Remove in the app: a symbolic link is refused instead of trashing
  the folder it points at; a folder outside the projects root is refused; the plan names
  every git checkout inside the folder with its own warnings, and counts commits on any
  local branch that are on no remote branch, not only the current one. Nested
  checkouts are found at any depth, hidden and dependency folders included.
- `fbraid remove --yes` on a plan with warnings needs `--confirm PLAN_ID`, the id the plan
  printed: warnings that appear after the review are never accepted silently.
- Moves: applying a plan a second time names the folder that is gone instead of
  reporting another filesystem.
- CI: the Windows job fails the run like the Linux and macOS jobs.
- Settings has a Back button. Escape and selecting a project also leave Settings, with
  a confirmation for unsaved config edits. Window, theme and built-in editor preferences
  apply immediately.
- Open the project context menu from a tree row or project header. The Menu key and
  Shift+F10 open it for the selected project. The menu includes opening tools, launching
  agents, tags, Git actions, references and file operations.
- Rename uses the move plan and journal, with a destination in the current parent folder.
  Remove shows a plan with Git warnings, active-process checks and incoming references
  before sending the folder to the system trash. Work projects need an extra confirmation.
  Agent data outside the folder stays in place.

- `fbraid remove DIR`: moves a project to the system trash, never deletes it for good.
  Without `--yes` it only shows the plan: uncommitted changes, unpushed commits or a branch
  without upstream, stashes, linked worktrees elsewhere, work ownership, and processes in
  the folder. The projects root and the home folder are refused.
- Desktop tray on Linux, macOS, and Windows, with Open, Settings, Rescan, Recent projects,
  and Quit. Close to tray is optional and off by default. Linux uses StatusNotifierItem
  over D-Bus without GTK.
- Settings: every config key editable in the desktop app; `Config::save` keeps comments
  and layout and writes a symlinked config at its target; `fbraid config path|show|check`.
- Editor: `editor` and `editor_in_terminal` keys, "Open in editor" and `fbraid edit`;
  without an editor set, `$VISUAL` or `$EDITOR` opens in the terminal.
- Project tree: the catalogue as folders, groups and nested repositories, in the app's
  sidebar and with `fbraid list --tree`.
- Desktop app redesign: a resizable sidebar with the project tree, tabs for the project,
  an icon set (Lucide) tinted from the theme, the app logo, clear Start, Continue and
  Resume buttons for agent sessions.
- Settings with choosers: detected editors and terminals, tmux sockets in use, folder
  pickers, personal remotes ticked from the hosts and namespaces in the catalogue.
- Built-in editor for instruction, memory, config and changed files, with syntax
  highlighting; a file changed on disk is never overwritten, the user's version can be
  kept as a private copy in the state folder.
- Agents in existing projects: projects with no agent set up are marked, and
  `fbraid init` (or the app) writes the missing instruction files, the personal-layer
  `.gitignore` lines and the Claude Code memory folder, keeping every existing file.
- Tags: create your own tags with a colour, assign them to projects, filter by them;
  `fbraid tag list|create|colour|rename|delete|add|remove`, `fbraid list --tag`. Tags
  follow a project through a safe move.
- Moves: the journal lock covers the live checks, and a busy lock is retried briefly
  (a child process could hold it until it started).
- Terminals per system: macOS starts kitty.app through `open -n -a` (a clear error names
  kitty and the `terminal` key when it is missing); Windows opens a new Windows Terminal
  window running the agent directly, with `;` escaped for `wt.exe` and `.cmd` agents and
  editors resolved through `PATHEXT`. Editor and terminal choices per system, with iTerm2
  and Ghostty on macOS marked as not supported yet. `fbraid edit --dry-run` prints a
  PowerShell line on Windows.
- macOS: the desktop app reads `PATH` from the login shell at start, so git and the agents
  are found when it is opened from the Finder.
- References on Windows and case-insensitive volumes: every spelling of a project path
  is found (`C:\a`, `c:/a`, `C:\\a` escaped, `/c/a` and `/mnt/c/a`, `file:///C:/a` and
  `file:///c%3A/a`, `~`, `%USERPROFILE%`, `$env:USERPROFILE`), letter case ignored where
  the volume ignores it, and a move rewrites each in the style it was written in. UTF-16
  files with a byte order mark (PowerShell profiles) are searched and edited. Claude Code
  folders whose names differ only in case are found; when there are several, the plan
  lists them for the user to merge.
- Windows: moves check the processes working in the project (their working folder,
  program file and open file handles), and a folder Windows refuses to rename because
  a program has it open gets a clear message.
- Live agent sessions on macOS and Windows: running Claude Code, Codex and Antigravity
  processes are found through the system's process interface, with start times against
  PID reuse. Lock file holders are not visible there, so a Codex session is live when
  its command line resumes it, and the check reports itself as partial.
- Self rebuild on Windows: builds are switched with directory junctions (no privilege
  needed), and copying or starting a new binary waits for an antivirus scan.

## 1.0.0-rc.2

- Moves: one move or rollback at a time per journal folder (an exclusive lock on the
  folder), journals created atomically, rollback reverses only the steps its own journal
  started, journal folders synced to disk; a busy journal is its own error.
- Desktop app: live sessions re-checked only while the project card is on screen, closing
  blocked during rebuilds, build rollbacks and restarts, finished worktree repairs no longer
  offered again, a clear message for a busy journal.
- Docs: `self update` and every config key, the cross-machine scope of moves, known
  limitations.

## 1.0.0-rc.1

First release candidate. The command line and the library are complete for the first
release; the desktop app is waiting for a hands-on check.

### Catalogue and git

- `fbraid list`: every project under the projects root, found by git, agent and build
  markers; groups, nested repositories, worktrees and submodules; remotes classified as
  personal, work or local by their effective fetch and push URLs.
- `fbraid git`: diff, stage, unstage, commit, fetch, fast-forward pull and push. Pushes to
  work remotes need a confirmation that names the real destination; the confirmed commit is
  what gets pushed.
- Reading never writes: git runs without optional locks and fsmonitor; credentials are
  removed from URLs and error messages.

### Agent hub

- `fbraid agents`, `sessions`, `memory`, `open` for Claude Code, Codex and Antigravity:
  instruction files and drift, past and live sessions with titles, memory with lint, new and
  resumed sessions in kitty with tmux.
- `fbraid review`: a second agent reviews a change in a disposable copy of the repository,
  up to three cycles per series, with reports kept per project.
- Agent data is only read; secrets, `/proc` and non-document files behind symlinks are
  refused.

### Safe move

- `fbraid move plan|apply|verify|rollback`: every reference (absolute, home, `$HOME`,
  relative, file URLs, symlinks, outgoing relative paths), worktree repair and the Claude
  Code data folder, with a journal, backups, atomic edits and a rollback that stops at newer
  edits. History is never edited; Codex trust, lock files, hard links, files of other users
  and synced folders become manual checks.
- `fbraid move adopt`: finish a move made by hand or on another machine through file sync.

### Projects and the app itself

- `fbraid new`: a project with git or a clone, agent instruction files, the Claude memory
  folder and an optional remote; `--dry-run` shows what it would create.
- `fbraid self status|rebuild|rollback|update`: rebuild the app from its own source with
  tests and a start check, keep the previous build, roll back automatically when a new build
  never confirms its start, fast-forward the source from upstream.

### Desktop app

- Catalogue with search and filters, project card with git actions and references, the
  agent hub, move and adopt dialogs, new project, build management, system and custom
  themes with a live palette file.

### Known limitations

- Moves across machines: run `fbraid move adopt` on each other machine yourself and pause
  file sync while applying; ForgeBraid does not pause it or collect reports.
- Agent hub: a Claude Code folder whose name is cut at 200 characters can be attributed to
  the wrong project when the other project is unknown to Claude; a Claude process that
  replaced itself after the process snapshot can still show as live until the next
  refresh; an Antigravity WAL file closed during a read can leave one session list empty;
  stale paths are also reported from non-document files linked from `MEMORY.md`.
- Not in 1.0: hosting API adapters and the OS keyring (no tokens are stored), a project
  index with stable ids and favourites, ACP, offering changes upstream, installing
  the toolchain, the "waiting for input" state, handing drift merges to an agent.
- The check for programs working inside a moved folder cannot see processes the system
  protects (hardened services on Linux; on macOS everything an app without Full Disk
  Access may not inspect). The plan lists that, and applying or rolling back asks for an
  explicit confirmation (`--accept-partial-process-check` in the CLI); a check that cannot
  run at all blocks the move.
- Windows and macOS builds are unsigned: the system warns on first launch.
- Removing a project reads git state the way `fbraid list` does: with git older than
  2.45 a partial clone may fetch a missing object, and `git status` may run a clean
  filter (Git LFS) that writes to the repository's own store. A repository whose git
  folder lives elsewhere (`--separate-git-dir`) is not checked for linked worktrees that
  would lose it.
