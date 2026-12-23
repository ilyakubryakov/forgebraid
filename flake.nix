{
  description = "ForgeBraid: a desktop project manager for git repositories and coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      # winit and wgpu open these at run time instead of linking them.
      runtimeLibraries =
        pkgs: with pkgs; [
          wayland
          libxkbcommon
          vulkan-loader
          libGL
          libx11
          libxcursor
          libxi
          libxrandr
        ];
    in
    {
      packages = forAll (pkgs: rec {
        forgebraid = pkgs.rustPlatform.buildRustPackage {
          pname = "forgebraid";
          version = (builtins.fromTOML (builtins.readFile ./crates/forgebraid-cli/Cargo.toml)).package.version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              ./xtask
              ./packaging
              ./LICENSE
              ./THIRD_PARTY.md
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "forgebraid-cli"
            "-p"
            "forgebraid-gui"
          ];
          cargoTestFlags = [
            "-p"
            "forgebraid-core"
            "-p"
            "forgebraid-cli"
            "-p"
            "forgebraid-gui"
          ];
          nativeBuildInputs = [ pkgs.makeWrapper pkgs.pkg-config ];
          buildInputs = [ pkgs.sqlite pkgs.zstd ];
          nativeCheckInputs = [ pkgs.git ];
          env.FORGEBRAID_PACKAGED = "1";
          # The tests create git repositories and agent folders in temporary trees.
          preCheck = ''
            export HOME=$TMPDIR
            # The Iced layout tests measure glyphs in a sandbox without system fonts.
            export FONTCONFIG_FILE=${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}
            ln -s ${pkgs.dejavu_fonts}/share/fonts "$HOME/.fonts"
          '';
          postInstall = ''
            install -Dm644 packaging/linux/forgebraid.desktop $out/share/applications/forgebraid.desktop
            install -Dm644 packaging/icons/forgebraid-linux.svg $out/share/icons/hicolor/scalable/apps/forgebraid.svg
            install -Dm644 packaging/icons/forgebraid-symbolic.svg $out/share/icons/hicolor/symbolic/apps/forgebraid-symbolic.svg
            install -Dm644 LICENSE $out/share/licenses/forgebraid/LICENSE
            install -Dm644 THIRD_PARTY.md $out/share/doc/forgebraid/THIRD_PARTY.md
            install -Dm644 crates/forgebraid-gui/assets/icons/LICENSE $out/share/doc/forgebraid/notices/lucide-LICENSE
            install -Dm644 crates/forgebraid-gui/assets/icons/LICENSE.feather $out/share/doc/forgebraid/notices/feather-LICENSE
            install -Dm644 crates/forgebraid-gui/assets/themes/LICENSE.omarchy $out/share/doc/forgebraid/notices/omarchy-LICENSE
            install -Dm644 -t $out/share/doc/forgebraid/notices packaging/notices/*
          '';
          postFixup = ''
            wrapProgram $out/bin/forgebraid \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (runtimeLibraries pkgs)} \
              --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.git pkgs.tmux pkgs.python3 ]}
            wrapProgram $out/bin/fbraid --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.git pkgs.tmux pkgs.python3 ]}
          '';
          meta = {
            description = "Desktop project manager for git repositories and coding agents";
            homepage = "https://github.com/ilyakubryakov/forgebraid";
            license = pkgs.lib.licenses.mit;
            mainProgram = "forgebraid";
            platforms = pkgs.lib.platforms.linux;
          };
        };
        default = forgebraid;
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.forgebraid ];
          packages = with pkgs; [
            rustfmt
            clippy
            cargo-zigbuild
            zig
            nfpm
            cargo-about
          ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (runtimeLibraries pkgs);
        };
      });

      apps = forAll (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.forgebraid}/bin/forgebraid";
        };
      });
    };
}
