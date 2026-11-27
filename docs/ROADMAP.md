# ForgeBraid roadmap to 1.0

Each milestone is done when its acceptance criteria have tests (temporary trees only),
`cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass, a
second agent has reviewed it, and the CLI exposes it. GUI parts are checked by a human.

| # | Milestone | State |
|---|---|---|
| 1 | Discovery and `fbraid list` | done |
| 2 | GUI: catalogue, filters, project card, theming | git actions and references done; hub, move, new and self screens in progress |
| 3 | Agent hub: instruction files and drift, sessions, memory, terminals, cross-review | core and CLI done (`agents`, `sessions`, `memory`, `open`, `review`); second review cycle fixes in progress |
| 4 | Git actions: diff, commit, fetch, `pull --ff-only`, explicit push | core and CLI done |
| 5 | Reference index: who points at a project | core and CLI done |
| 6 | Safe move: plan, apply, verify, rollback, adopt a manual move | core and CLI done, incl. adopt (other machines) and Claude Code data |
| 7 | New project | core and CLI done, incl. Claude memory folder and `--dry-run` |
| 8 | The app as its own project: rebuild, restart, rollback | core and CLI done (`self status|rebuild|rollback|update`, rollback after an unconfirmed start); GUI must confirm its start |
| 9 | Release: docs, packaging, licence (chosen at publication) | README done |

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
