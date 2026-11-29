# Releasing

Release artifacts are built on machines the maintainer controls, not on a hosted CI.

## Linux

Run inside the dev shell, which provides cargo-zigbuild, zig, nfpm and cargo-about:

```sh
nix develop
cargo xtask release --only linux --url https://github.com/<owner>/forgebraid
```

`dist/` then holds:

- `forgebraid-<version>-x86_64-linux.tar.gz`: both binaries, desktop entry, icon, licences;
  built against glibc 2.28 through zig, so it runs on older distributions;
- `.deb` and `.rpm` packages (nfpm, `packaging/linux/nfpm.yaml`);
- `PKGBUILD-bin` for an AUR `forgebraid-bin` package (checksum of the tarball filled in) and
  `PKGBUILD` for a source package (its checksum is filled in after the tag is published);
- `THIRD_PARTY_LICENSES.html`, the licences of every Rust dependency (cargo-about);
- `SHA256SUMS`.

NixOS and Nix users build from the flake: `nix run github:<owner>/forgebraid`, or
`nix profile install`. The package wraps the GUI with the Wayland, xkbcommon and Vulkan
libraries winit loads at run time. A nixpkgs package can be derived from `flake.nix`.

## macOS

`FORGEBRAID_MAC_HOST=<ssh host> cargo xtask release --only macos` copies the committed tree
(HEAD) to a Mac, where `packaging/macos/build.sh` builds both binaries for macOS 12+,
assembles `ForgeBraid.app` (icon, notices), signs it ad hoc and makes
`ForgeBraid-<version>-aarch64-macos.dmg`. On a Mac itself use `FORGEBRAID_MAC_HOST=local`.
The Mac needs rustup's Rust and Xcode or its command line tools; the binaries link only to
system frameworks. The app is not notarised: on first launch use Open from the context
menu, or allow it in System Settings > Privacy & Security.

## Windows

On a Windows machine with rustup's MSVC toolchain and the Visual Studio Build Tools,
`cargo xtask release --only windows` builds `forgebraid.exe` (icon and manifest from the
GUI's build script: per-monitor DPI, long paths, UTF-8 code page, no console window) and
`fbraid.exe`, and makes `ForgeBraid-<version>-x86_64-windows.zip` with the licence and
notices. The executables are not signed, so SmartScreen may warn on first start.
`cargo-about` is installed with `cargo install --locked --features cli cargo-about`.

## CI

`.forgejo/workflows/ci.yaml` runs checks on Linux, macOS and Windows runners for every
push, and for a `v*` tag attaches the Linux, macOS and Windows artifacts to a draft release.

## Publishing

Release candidates (`v1.0.0-rc.3`) stay a draft on Forgejo. A stable tag (`vX.Y.Z`) is
published by the `publish-github` job once the three release jobs have attached their
artifacts:

1. the tagged commit is pushed as GitHub's `main` (fast-forward only) together with the
   tag, in one atomic push;
2. a GitHub release is created with the `## X.Y.Z` section of `CHANGELOG.md` as its notes
   and every artifact of the Forgejo release; the job fails if that section is missing;
3. the Forgejo draft is published.

The job can be re-run after a failure: it reuses the GitHub release of the tag and
replaces assets with the same name. The AUR `PKGBUILD-bin` of a stable release points at
the GitHub release.

One-time setup:

- an empty GitHub repository;
- a fine-grained GitHub token limited to that repository with Contents: read and write,
  stored as the Forgejo secret `GH_RELEASE_TOKEN`;
- the Forgejo variable `GH_REPO` set to `owner/name` of the GitHub repository.

Pushing the PKGBUILDs to the AUR and a nixpkgs pull request stay manual. Builds are
unsigned.
