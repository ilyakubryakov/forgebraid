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

## macOS and Windows

Being ported; the release task will build them over ssh on a Mac and a Windows machine.

## Publishing

Publishing is a separate, manual step: create the GitHub release for the tag and upload
`dist/`, push the PKGBUILDs to the AUR, open a nixpkgs pull request. Builds are unsigned.
