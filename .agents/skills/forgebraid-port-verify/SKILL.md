---
name: forgebraid-port-verify
description: Verify ForgeBraid's macOS and Windows ports using native CI or approved native build hosts, with Linux as a baseline. Use for cross-platform regressions, macOS ARM64 or Windows MSVC failures, port acceptance, or requests like "проверь порт на Mac", "прогони тесты Windows", "проверь dmg и zip".
---

# Verify ForgeBraid ports

1. **Pin one revision and choose the targets.** Use the matrix in `.forgejo/workflows/ci.yaml` for Linux, macOS ARM64 and Windows x64 MSVC. A green Linux run is not native port validation. For an authorized manual run, use approved native hosts and disposable checkouts of the same revision. Keep host names, personal paths and credential locations out of this public repo.
2. **Match CI from the workspace root on each native target.**
   ```sh
   cargo fmt --check
   cargo clippy --locked --workspace --all-targets -- -D warnings
   cargo test --locked --workspace --no-fail-fast
   ```
   On Windows PowerShell 5.1, follow the workflow's `$LASTEXITCODE` checks after every native command, including setup. A later successful command must not hide an earlier failure. On a freshly booted Windows VM, an interrupted compiler may be a Windows update; the owner recorded a successful retry with `CARGO_BUILD_JOBS=4` in `ForgeBraid.md`. Report the interruption and retry separately.
3. **Keep host and test state isolated.** Confirm the intended Mac before using it. `port-build-hosts.md` records a mistaken build on a personal laptop rather than the designated build host, a synced source tree that must not be used for builds, and non-interactive SSH credential trouble. Use an isolated checkout or staged source and never test destructive behavior against a real projects root. GUI checks are done by a human, per `AGENTS.md`.
4. **Check packaging only when requested.** Use the native artifact build steps from the workflow. On macOS, set `FORGEBRAID_MAC_HOST=local` for a native run. On Windows, run from the native MSVC checkout.
   ```sh
   cargo xtask release --only macos
   cargo xtask release --only windows
   ```
   These are alternatives, each run only on its named target. Inspect the corresponding DMG or ZIP for both binaries and license notices. Do not push tags or trigger the publishing workflow to verify a port.
5. **Return to the owner.** Give revision, OS/architecture, format/Clippy/test result per target, and packaging or human GUI status separately. Mark unavailable native runs as unverified, not passed.
