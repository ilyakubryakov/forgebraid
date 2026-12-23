# ForgeBraid design

[ForgeBraid](../README.md) / [Documentation](README.md) / Design

[Release status](ROADMAP.md) · [Architecture](#architecture) · [Safe move](#safe-move) · [Decisions](#decisions)

The decisions below take precedence over provisional choices.

## Goals

- One place that knows every project under a projects root: git or not, where it pushes,
  which coding agents are set up, what state it is in.
- Coding agents are first-class: their instructions, sessions and memory per project.
- Creating and moving projects is safe: every reference is found, rewritten, verified and
  can be rolled back, across the user's machines.
- Personal use first, but generic: nothing about one user or machine is built in.

## Architecture

- Cargo workspace: `core` (discovery, link index, operations), `cli`, `gui` (Iced). GUI and
  CLI share the library; the CLI also serves desktop shells, launchers and agents.
- Discovery needs no manifest: git, agent instruction files and build files mark a project.
  Folders without markers can be registered explicitly. An optional `.project.toml` keeps
  portable per-project settings.
- The desktop shows one root at a time. Settings store the active and additional roots.
  Favorites and recent projects use absolute paths in `gui.json`. Activity summaries
  reuse session metadata in memory, attributed to the nearest catalogued project.
- Fleetwright is optional on Linux and macOS. A user action installs a verified revision
  in the application data directory. Windows shows availability as coming soon.
  Passive views read task records directly because the Fleetwright list commands can
  reap workers. Confirm agent actions and changes to machine-wide settings separately.
- Git through the git CLI (`--porcelain`, `-z`) to keep the user's ssh, credential helpers,
  `includeIf` and worktrees behaving as usual. `gix` may later speed up reads after
  measurement.
- Hosting providers (GitHub, GitLab, Forgejo/Gitea, Bitbucket) as adapters keyed by host;
  plain git works with any host. Tokens in the OS keyring.
- Agent adapters with one interface: where instructions, memory and sessions live, how to
  start and resume. First: Claude Code, Codex, Antigravity. Investigate ACP (Agent Client
  Protocol) as a shared transport for status and one-shot requests; live work stays in the
  user's terminal.

## Features

### First release

1. **Catalogue.** All projects with search and filters: group, hosting, personal or work,
   agents, dirty tree, ahead/behind, missing upstream, no git.
2. **Project card.** Branch, changes, worktrees, remotes, agents, sessions, incoming
   references. Actions: open folder, editor, terminal; diff, commit, fetch, `pull --ff-only`,
   explicit push.
3. **Agent hub.**
   - Which agents a project is set up for and their instruction files (`AGENTS.md`,
     `CLAUDE.md`, `GEMINI.md`, `.agents/rules/`, `.claude/settings*.json`, local overrides).
   - Drift between instruction files of different agents: show the difference, hand the
     merge to an agent (by meaning, not by renaming).
   - Sessions: live ones (attached, detached, waiting for input) and past ones with titles;
     "new session here" and "resume" per agent.
   - Memory: browse and edit agent memory and linked notes; flag stale entries, broken
     links and duplicates.
   - Cross-review: a second agent reviews the author's last change, up to three cycles,
     report on the card.
4. **New project.** Folder in a group, `git init` or clone, instruction templates for the
   chosen agents, memory folder, optional remote.
5. **Move**: `plan`, `apply`, `verify`, `rollback`, across the user's machines.
6. **The app as its own first project** (see Decisions).

### Later

Copy-verified moves across volumes, creating remotes, CI and PR/MR status, token usage per
project, "agent is waiting" notifications, MCP servers and permissions per project,
extensions without rebuilding.

### Not doing

Global search-and-replace over the home directory; automatic push on move; renaming the
remote repository together with the folder; automatic cleanup of old sessions or
transcripts; rewriting history (git, transcripts, logs).

## Safe move

![A move proceeds from planning to confirmation and verification. The journal and backups support rollback.](diagrams/move.svg)

The plan lists every edit with a diff, and every dependency it cannot handle.

| Where | What |
|---|---|
| Projects and notes | Absolute and relative paths, Markdown links, `file://`. Exclude tags that only look like paths, historical notes and migration markers from automatic edits. |
| Claude Code | Project folder named after the absolute path: compare old and new names, path and inode. Equal names mean skip, collisions need the user. Memory moves as its own step, with a copy. |
| Codex | `[projects]` entries in `config.toml`; trust for the new path is confirmed explicitly. Session logs stay as history. |
| Antigravity | Workspace rules and project entries in its config. |
| Git | `.git` and gitdir both ways, nested repositories, submodules, local remotes, `includeIf gitdir:`; `git worktree move`/`repair` and a check of every checkout. |
| System | Symlinks, shell named directories, `.desktop` files, systemd units, Nix `path:`/`git+file:` inputs and lock files, editors, working directories of open terminals. Files managed by another config repository are edited at their source, with the activation step shown to the user instead of performed. |
| Sync and machines | File sync tools (Syncthing and similar): one writer during the move, affected folders paused; each other machine applies its part and reports back. |

Apply: check plan checksums, collisions and active writers (agent sessions, editors);
journal and original files outside the projects root; atomic steps; rollback stops at a
newer edit. Verify: `HEAD`, index and untracked files match, references resolve, a second
search for the old path finds only history.

Useful without a move: "who references this project" and "adopt a manual move" (a folder
moved by hand is matched by UUID or remote, remaining references are repaired).

## Personal and work remotes

Settings list the user's personal hosts and owners (for example a self-hosted Forgejo, a
GitHub user, a GitLab group). Everything else is work: such projects carry a colour or badge,
and pushes, moves, instruction edits and agent runs with write access ask first.

## Theming

System light and dark mode, built-in themes, import of a theme file. Theme providers may
follow a desktop's live palette (watching the file, including symlink swaps). Stable app id
for window manager rules.

## Decisions

1. GUI toolkit: **Iced** (MIT, pure Rust). Slint was considered: strong visuals, but its
   licence options complicate an open source app that users rebuild.
2. Agent terminals are **external**: kitty with tmux on Linux first, later Windows Terminal
   and iTerm2. No embedded terminal. (1.0: Windows Terminal on Windows, kitty.app on
   macOS; iTerm2 not yet.)
3. **Open source**, published on GitHub under the **MIT** licence (chosen by the owner,
   2026-11-28). Release builds are unsigned for now; signing is a later decision.
4. **Moves across machines** are in the first release.
5. **Personal and work remotes** as above.
6. **Antigravity** is supported from the first release, together with Claude Code and Codex.
7. **The app is its own first project.** The installed app comes with its source and agent
   instructions, listed as the first project. Users extend it with their own agent:
   - the source is a git clone of upstream; the user's changes live on a local branch,
     upstream updates arrive by merge or rebase, an agent helps with conflicts;
   - "Rebuild and restart" builds into a separate directory, runs tests, then swaps the
     binary; the previous build is kept, with one-click rollback and automatic rollback if
     the new build fails to start;
   - the first start checks the toolchain and offers to install it;
   - the repository's agent files are generic; personal rules live in the user's own layer
     (`CLAUDE.local.md`, `AGENTS.override.md`, global agent instructions);
   - a finished feature can be offered upstream as a pull request from a clean branch.
8. Name: **ForgeBraid**; CLI `fbraid` (`braid` is taken on crates.io); crates
   `forgebraid-core`, `forgebraid-cli`, `forgebraid-gui`. A project, its git, agents, memory
   and references are one braid that a move does not cut.

## Provisional choices

Made by the team while building; the owner confirms or changes them.

- Agent sessions: non-interactive runs (Claude `-p`, `codex exec`) are hidden unless asked
  for; sessions started in a subfolder or worktree belong to the project, marked as such.
- Agent memory is browsed and linted in 1.0; editing opens the user's editor.
- Agent terminals: optional tmux socket in the config; agents start through the user's
  interactive shell so shell wrappers apply (argv passed as arguments, never a shell
  string); a setting turns this off.
- Moves: mentions relative to the projects root (`group/name`) are listed for a manual
  check, not rewritten, because tags and notes look the same. A plan file is applied only
  if every step is one a fresh plan of the same move would make; removing steps is allowed.
- Git reads time out after 60 seconds; pushes never recurse into submodules.
- New dependencies: `serde_json`, `sha2`, `zstd`, `rusqlite` (bundled SQLite).
- Cross-review runs the reviewing agent read-only (Codex read-only sandbox, Claude Code with
  read and git read tools only, Antigravity sandboxed); three cycles per series, a fourth
  needs an explicit flag; work projects need a confirmation because their code goes to an
  external agent.
- Deferred past 1.0 (moved to "Later" unless the owner objects): hosting API adapters and
  the OS keyring (1.0 uses plain git and stores no tokens); the SQLite index with a project
  UUID (adopt works from an old and a new path); ACP; offering a
  feature upstream as a pull request; installing the toolchain (1.0 reports what is
  missing and how to install it); the "agent is waiting for input" state; handing a drift
  merge to an agent (1.0 shows the diff).
- User tags (added on the owner's request after the first hands-on look): a plain
  `tags.toml` in the config folder, tag definitions with an optional colour and the tags of
  each project keyed by its absolute path. The file is always among the reference roots,
  so a move rewrites a project's entry with the rest of its references, under the same
  journal and rollback; no separate id is needed. Updates are load, change and write under
  a folder lock, so the app and the CLI do not overwrite each other. "work", "personal"
  and "local" are reserved for the ownership marks.
- Moves across machines in 1.0: the plan runs on one machine; every other machine that
  receives the folder through file sync runs `fbraid move adopt` with the same paths for its
  own references, links and agent data. Pausing the sync tool and reporting back are left
  to the user (the plan says so); automating them comes later.

---

[All guides](README.md) · [Next: Interface style](STYLE.md)
