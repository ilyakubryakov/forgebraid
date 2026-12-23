# ForgeBraid roadmap

[ForgeBraid](../README.md) / [Documentation](README.md) / Delivery

## 1.1 and beyond

- Released in 1.1: faster project navigation and session summaries, Git tools and reviews,
  saved roots, templates, archive and a guided move, grouped settings and optional
  Fleetwright integration on Linux and macOS. Automatic OniNix palette changes and
  transparent Linux icons.
- Next minor update: consider explicit batch fetch with per-remote consent and automatic
  move plan previews. Applying a move will still require a reviewed plan and confirmation.
- Windows integration depends on Fleetwright support for Windows.

## 1.0 milestones

Each milestone is done when its acceptance criteria have tests (temporary trees only),
`cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass, a
second agent has reviewed it, and the CLI exposes it. GUI parts are checked by a human.

| # | Milestone | State |
|---|---|---|
| 1 | [Discovery and `fbraid list`](#1-discovery) | done |
| 2 | [GUI: catalogue, filters, project card, theming, hub, move, new, builds](#2-gui) | done; checked by the owner on Linux, tested on macOS and Windows |
| 3 | [Agent hub: instruction files and drift, sessions, memory, terminals, cross-review](#3-agent-hub) | done; three review cycles |
| 4 | [Git actions: diff, commit, fetch, `pull --ff-only`, explicit push](#4-git-actions) | done |
| 5 | [Reference index: who points at a project](#5-reference-index) | done |
| 6 | [Safe move: plan, apply, verify, rollback, adopt a manual move](#6-safe-move) | done; three review cycles |
| 7 | [New project](#7-new-project) | done |
| 8 | [The app as its own project: rebuild, restart, rollback](#8-self-project) | done |
| 9 | [Release: docs, packaging, licence](#9-release) | done: MIT licence, README with screenshots, CHANGELOG, notices; deb, rpm, AUR, tarball, Nix flake, dmg and Windows zip built by CI; stable tags published on GitHub |

## 1. Discovery

- Projects found by git, agent and build markers; groups; nested repositories; linked
  worktrees; remotes classified as personal, work or local.
- Reading never writes to a repository (`--no-optional-locks`).

## 2. GUI

- Catalogue with search and filters (ownership, dirty, ahead/behind, no upstream, agent).
- Project card with git state, remotes, agents; actions wired as milestones land.
- System light/dark, built-in themes, live palette file; stable app id.

## 3. Agent hub

- Instruction files per agent, drift between `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`.
- Sessions of Claude Code, Codex and Antigravity per project: past ones with title and time,
  live ones from running processes; resume and new session in an external terminal.
- Agent memory per project: list, open, flag broken links.
- Agent data folders are parameters, so tests use fake ones; transcripts are never changed.

## 4. Git actions

- Diff, stage and commit, fetch, `pull --ff-only`; push only on explicit request, with a
  warning for work remotes.

## 5. Reference index

- Find every reference to a project path: other projects' text files, agent configs and
  data folders, shell and desktop files; absolute, `~/` and relative forms.
- Classify history (transcripts, logs, git history) as never edited.

## 6. Safe move

- `fbraid move plan` lists every edit with a diff and every dependency it cannot handle.
- `apply` checks the plan, writes a journal and backups outside the projects root, applies
  atomic steps; `rollback` restores and stops at a newer edit; `verify` checks git state and
  that references resolve.
- Cross-machine: the plan is a file another machine can apply for its own part.

## 7. New project

- Folder in a group, `git init` or clone, agent instruction templates, optional remote.

## 8. Self project

- The app finds its own source as a project; "Rebuild and restart" builds into a separate
  directory, runs tests, swaps the binary, keeps the previous build for rollback.

## 9. Release

- MIT licence, third-party notices in every package, README, CHANGELOG.
- CI builds Linux (deb, rpm, tarball, AUR PKGBUILDs), macOS (dmg) and Windows (zip) for a
  `v*` tag; a stable tag is published on GitHub with its CHANGELOG section.

---

[Previous: Screenshots](SCREENSHOTS.md) · [All guides](README.md) · [Next: Release procedure](RELEASE.md)
