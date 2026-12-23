# AGENTS.md

Instructions for coding agents (Codex, Claude Code, Antigravity and others) working on this
repository. `CLAUDE.md` imports this file, so there is one source of truth.

## The project

ForgeBraid is a desktop project manager written in Rust (CLI `fbraid`). It finds every project under the user's projects root and shows,
for each one, whether it uses git and where it pushes, which coding agents are set up,
their sessions and memory, and the state of its branches. It manages git, creates new
projects and moves existing ones so that every path, link and cross-reference that points at
them is updated, verified and can be rolled back.

The app ships with its own source as the user's first project: users extend it with their
own coding agent, and the app rebuilds and restarts itself.

Linux, macOS and Windows. Design: [docs/DESIGN.md](docs/DESIGN.md).

## Status

1.1 released; progress and later work in `docs/ROADMAP.md`. Decisions are in
`docs/DESIGN.md`, section "Decisions"; they outrank the rest of that document.

## Personal layer

This repository is public and is read by every user and contributor. Keep it generic.

- Personal instructions live outside git: `CLAUDE.local.md`, `AGENTS.override.md` and
  `docs/local/` are gitignored. Codex uses `AGENTS.override.md` instead of this file, so an
  override must tell the agent to read this file first.
- Never commit personal paths, host names, user or organisation names, tokens, or facts
  about one particular machine. Tests and fixtures use made-up names. The only names in
  git are the author and maintainer credits (`LICENSE`, `Cargo.toml`, packaging metadata).

## Safety

The app works on people's real projects, including their employers' code.

- Tests and development run only on temporary directory trees, never on a real projects root.
- Every operation that changes files outside one project (move, link rewrite) has a plan
  (dry run listing every edit), a journal and a rollback. Uncommitted work in a repository is
  shown, never changed silently.
- Nothing is pushed automatically. Remotes the user did not mark as personal are "work":
  actions on them warn first, and the UI marks those projects.
- Credentials only in the OS keyring, never in config files or command arguments.
- History (git history, agent transcripts, logs) is never rewritten by a move.

## Code

- Rust, Cargo workspace: `forgebraid-core` (discovery, link index, operations),
  `forgebraid-cli` (binary `fbraid`), `forgebraid-gui` (Iced).
  GUI and CLI call the same library.
- Git through the git CLI with machine formats (`--porcelain`, `-z`), not a git library.
- No comments except for non-obvious behaviour; names and structure carry the intent.
- UI text, messages and docs in English.
- Agent terminals open in the user's terminal (kitty with tmux on Linux and macOS, Windows Terminal on Windows); the app does
  not embed a terminal.

## Workflow
Procedure: skill `forgebraid-port-verify`

- Run the relevant tests and `cargo clippy` before calling work done; GUI behaviour is
  checked by a human, not by launching the app from an agent.
- When a second agent is available, it reviews each notable change; fix findings and re-run
  tests, up to three review cycles.
- The work runs like a small team. Role definitions exist for both agents:
  `.claude/agents/*.md` (Claude Code) and `.codex/agents/*.toml` (Codex), same names and
  intent:
  - `analyst` turns a design item into requirements and acceptance criteria;
  - developers (the main agents) build it; the GUI is usually Codex's part;
  - `reviewer` reviews every notable change, `qa` adds edge-case tests and smoke-tests the
    CLI on temporary trees;
  - `pm` checks the definition of done before a step is called finished.
  Keep the two sets of role files in agreement when changing one.

## Commands

```sh
cargo build                                   # whole workspace
cargo test                                    # unit and integration tests (temp trees only)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo run -p forgebraid-cli -- list [--root <dir> | --all-roots] [--tree] [--json]
cargo run -p forgebraid-cli -- edit [PATH] --dry-run
cargo run -p forgebraid-cli -- config path|show|check
cargo run -p forgebraid-cli -- tag list|create|colour|rename|delete|add|remove ...
cargo run -p forgebraid-cli -- refs <project> --root <dir>
cargo run -p forgebraid-cli -- git -p <project> diff|stage|unstage|commit|fetch|pull|push
cargo run -p forgebraid-cli -- git -p <project> history|branches|switch|worktrees|stash ...
cargo run -p forgebraid-cli -- fleetwright status|install
cargo run -p forgebraid-cli -- fleetwright show [DIR] [--json]
cargo run -p forgebraid-cli -- move plan|adopt|apply|verify|rollback ...
cargo run -p forgebraid-cli -- agents|sessions|memory [DIR]
cargo run -p forgebraid-cli -- open claude|codex|antigravity [DIR] --dry-run
cargo run -p forgebraid-cli -- review [DIR] --reviewer codex [--commit SHA|--uncommitted]
cargo run -p forgebraid-cli -- new group/name --init --agents claude,codex [--template rust|python|node|go|c]
cargo run -p forgebraid-cli -- init [DIR] --agents claude,codex --dry-run
cargo run -p forgebraid-cli -- remove DIR            # plan only; --yes [--confirm PLAN_ID] moves it to the trash
cargo run -p forgebraid-cli -- self status|rebuild|rollback|update
cargo run -p forgebraid-gui                    # binary `forgebraid`; checked by a human
cargo xtask demo <empty-dir> [--now TIME]      # made-up world for screenshots (docs/SCREENSHOTS.md)
```

Config: `$XDG_CONFIG_HOME/forgebraid/config.toml` (`projects_root`, `additional_roots`, `personal_remotes`,
for example `["github.com/alice", "git.example.org"]`, `reference_roots`, `tmux_socket`,
`launch_via_shell`, `terminal`, `editor`, `editor_in_terminal`, `source_dir`,
`upstream_remote`); the GUI writes it through `Config::save`, which keeps comments. User tags live in
`$XDG_CONFIG_HOME/forgebraid/tags.toml`. Move journals live in
`$XDG_STATE_HOME/forgebraid/journal`. On Windows, unless `XDG_*` is set, the config folder is
`%APPDATA%\forgebraid` and state, data and cache are `%LOCALAPPDATA%\forgebraid\{state,data,cache}`.
