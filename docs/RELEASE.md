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

Publishing is a separate, manual step: create the GitHub release for the tag and upload
`dist/`, push the PKGBUILDs to the AUR, open a nixpkgs pull request. Builds are unsigned.
