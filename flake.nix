{
  description = "rsdm standalone Rust TTY/TUI display manager and screen locker";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      pkgsFor = system: import nixpkgs { inherit system; };
      stable = builtins.fromJSON (builtins.readFile ./packaging/nix/stable.json);

      # Built from the exact flake source on the user's machine.
      mkUnstable =
        system:
        let
          pkgs = pkgsFor system;
          craneLib = crane.mkLib pkgs;
          commonArgs = {
            pname = "rsdm";
            inherit version;
            src = craneLib.cleanCargoSource ./.;
            strictDeps = true;
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [
              pkgs.pam
              pkgs.wayland
              pkgs.libxkbcommon
              pkgs.libsm
              pkgs.libice
              pkgs.xorgproto
            ];
            cargoExtraArgs = "-p rsdm";
            doCheck = false;
          };
        in
        craneLib.buildPackage (commonArgs // {
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          allowSubstitutes = false;
          postInstall = ''
            install -Dm644 ${./packaging/applications/org.rsdm.SessionManager.desktop} "$out/share/applications/org.rsdm.SessionManager.desktop"
            substituteInPlace "$out/share/applications/org.rsdm.SessionManager.desktop" \
              --replace-fail 'Exec=/usr/bin/rsdm' "Exec=$out/bin/rsdm"
          '';
        });

      # Installs the matching binary from the latest stable GitHub release.
      # autoPatchelf rewrites the generic GNU/Linux interpreter and library
      # references to their Nix store paths; no Rust compilation is involved.
      mkStable =
        system:
        let
          pkgs = pkgsFor system;
          target = "${pkgs.stdenv.hostPlatform.parsed.cpu.name}-unknown-linux-gnu";
        in
        pkgs.stdenvNoCC.mkDerivation {
          pname = "rsdm";
          version = stable.version;
          src = pkgs.fetchurl {
            url = "https://github.com/Frysuni/rsdm/releases/download/v${stable.version}/rsdm-${stable.version}-${target}.tar.gz";
            hash = stable.hashes.${system};
          };
          sourceRoot = ".";
          strictDeps = true;
          nativeBuildInputs = [ pkgs.autoPatchelfHook ];
          buildInputs = [
            pkgs.libxkbcommon
            pkgs.pam
            pkgs.stdenv.cc.cc.lib
            pkgs.wayland
            pkgs.libsm
            pkgs.libice
          ];
          dontConfigure = true;
          dontBuild = true;
          installPhase = ''
            runHook preInstall

            install -Dm755 rsdm "$out/bin/rsdm"
            install -Dm644 LICENSE README.md rsdm.toml -t "$out/share/doc/rsdm"
            cp -r docs "$out/share/doc/rsdm/guide"

            runHook postInstall
          '';
          meta = {
            description = "Standalone Rust TTY/TUI Wayland display manager and screen locker";
            homepage = "https://github.com/Frysuni/rsdm";
            license = pkgs.lib.licenses.gpl3Only;
            mainProgram = "rsdm";
            platforms = systems;
          };
        };
    in
    {
      packages = forAllSystems (system: rec {
        rsdm-unstable = mkUnstable system;
        rsdm-stable = mkStable system;
        default = rsdm-stable;
      });

      apps = forAllSystems (system: rec {
        rsdm = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/rsdm";
          meta.description = "Run the rsdm display manager and screen-locker CLI";
        };
        default = rsdm;
      });

      checks = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          rsdm = self.packages.${system}.rsdm-unstable;
        in {
          module = import ./packaging/nix/check.nix { inherit self nixpkgs system; };
          session-lifecycle = import ./tests/session-lifecycle { inherit pkgs rsdm; };
          session-attach = import ./tests/session-lifecycle/attach.nix { inherit pkgs rsdm; };
          native-niri = import ./tests/session-lifecycle/niri.nix { inherit pkgs rsdm; };
          sway-windows = import ./tests/session-lifecycle/sway.nix { inherit pkgs rsdm; };
          browser-windows = import ./tests/session-lifecycle/browser-windows.nix { inherit pkgs rsdm; };
          flatpak-windows = import ./tests/session-lifecycle/flatpak-windows.nix { inherit pkgs rsdm; };
          media-windows = import ./tests/session-lifecycle/media-windows.nix { inherit pkgs rsdm; };
          session-dbus-quit = import ./tests/session-lifecycle/dbus-quit.nix { inherit pkgs rsdm; };
          session-exit-results = import ./tests/session-lifecycle/exit-results.nix { inherit pkgs rsdm; };
          session-window-groups = import ./tests/session-lifecycle/window-groups.nix { inherit pkgs rsdm; };
          session-xwayland-close = import ./tests/session-lifecycle/xwayland-close.nix { inherit pkgs rsdm; };
          scope-lifetime = import ./tests/session-lifecycle/scope-lifetime.nix { inherit pkgs rsdm; };
          hyprland-windows = import ./tests/session-lifecycle/hyprland.nix { inherit pkgs rsdm; };
          kwin-windows = import ./tests/session-lifecycle/kwin.nix { inherit pkgs rsdm; };
          wayfire-discovery = import ./tests/session-lifecycle/wayfire.nix { inherit pkgs rsdm; };
          wayland-discovery = import ./tests/session-lifecycle/wayland-discovery.nix { inherit pkgs rsdm; };
          native-de-handoff = import ./tests/session-lifecycle/native.nix { inherit pkgs rsdm; };
          native-attached = import ./tests/session-lifecycle/native-attached.nix { inherit pkgs rsdm; };
          native-full-scope = import ./tests/session-lifecycle/native-full-scope.nix { inherit pkgs rsdm; };
          power-lifecycle = import ./tests/session-lifecycle/power.nix { inherit pkgs rsdm; };
          lock-power = import ./tests/session-lifecycle/lock.nix { inherit pkgs rsdm; };
          dm-lifecycle = import ./tests/session-lifecycle/dm.nix { inherit pkgs rsdm; };
          dm-recovery = import ./tests/session-lifecycle/dm-recovery.nix { inherit pkgs rsdm; };
          dm-cancel = import ./tests/session-lifecycle/dm-cancel.nix { inherit pkgs rsdm; };
        });

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rust-analyzer
              rustfmt
              clippy
              pkg-config
              pam
              wayland
              libxkbcommon
              libsm
              libice
              xorgproto
              gcc
              clang
            ];
            shellHook = ''
              export PKG_CONFIG_PATH="${pkgs.pam}/lib/pkgconfig:${pkgs.wayland.dev}/lib/pkgconfig:${pkgs.libxkbcommon.dev}/lib/pkgconfig:${pkgs.libsm.dev}/lib/pkgconfig:${pkgs.libice.dev}/lib/pkgconfig:${pkgs.xorgproto}/share/pkgconfig''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
              export LD_LIBRARY_PATH="${pkgs.wayland}/lib:${pkgs.libxkbcommon}/lib:${pkgs.libsm}/lib:${pkgs.libice}/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        }
      );

      overlays.default = final: _prev: {
        rsdm = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      nixosModules.default = import ./packaging/nix/module.nix self;
      nixosModules.rsdm = self.nixosModules.default;
    };
}
