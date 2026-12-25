{
  description = "Hotrod, a local-first desktop agent for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      each = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = each (pkgs: {
        # nix run .#tasks: the task list, in a VM, against the model on this computer
        tasks = import ./tests/tasks { inherit pkgs; hotrod = self.packages.${pkgs.stdenv.hostPlatform.system}.default; };

        # One file per program that runs on any Linux, with an installer. bubblewrap comes from the system.
        portable = let static = pkgs.pkgsStatic; in static.rustPlatform.buildRustPackage {
          pname = "hotrod-portable";
          inherit (self.packages.${pkgs.stdenv.hostPlatform.system}.default) version src;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ static.aws-lc static.sqlite ];
          doCheck = false;
          postInstall = ''
            rm $out/bin/hotrod-test-escape
            dir=hotrod-${self.packages.${pkgs.stdenv.hostPlatform.system}.default.version}-${pkgs.stdenv.hostPlatform.system}
            mkdir -p $dir
            cp $out/bin/hotrod $out/bin/hotrod-daemon ${./contrib/hotrod.service} ${./contrib/install.sh} ${./LICENSE} $dir/
            for f in hotrod.service install.sh LICENSE; do mv $dir/*-$f $dir/$f; done
            chmod 755 $dir/install.sh
            rm -r $out/bin
            tar --sort=name --owner=0 --group=0 --mtime= -czf $out/$dir.tar.gz $dir
          '';
        };

        # The graphical client. Separate, because the service and the terminal client need no GTK.
        overlay = pkgs.rustPlatform.buildRustPackage {
          pname = "hotrod-overlay";
          inherit (self.packages.${pkgs.stdenv.hostPlatform.system}.default) version src;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" "hotrod-overlay" ];
          cargoTestFlags = [ "-p" "hotrod-overlay" ];
          nativeBuildInputs = [ pkgs.pkg-config pkgs.wrapGAppsHook4 ];
          buildInputs = [ pkgs.gtk4 pkgs.libadwaita pkgs.gtk4-layer-shell pkgs.adwaita-icon-theme pkgs.aws-lc pkgs.sqlite ];
          postInstall = "install -Dm644 ${./contrib/io.github.kingajk30.Hotrod.desktop} $out/share/applications/io.github.kingajk30.Hotrod.desktop";
          meta.mainProgram = "hotrod-overlay";
        };

        default = pkgs.rustPlatform.buildRustPackage {
          pname = "hotrod";
          version = "0.1.0";
          src = nixpkgs.lib.fileset.toSource {
            root = ./.;
            fileset = nixpkgs.lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = [ pkgs.makeWrapper pkgs.pkg-config ];
          # Nixpkgs links these from its own copies instead of the bundled ones.
          buildInputs = [ pkgs.aws-lc pkgs.sqlite ];
          # The sandbox tests need user namespaces, which the Nix build sandbox does not offer. Run them with `cargo test`.
          cargoTestFlags = [ "-p" "hotrod-core" ];
          postInstall = ''
            rm $out/bin/hotrod-test-escape
            wrapProgram $out/bin/hotrod-daemon \
              --set HOTROD_BWRAP ${pkgs.bubblewrap}/bin/bwrap \
              --set HOTROD_BASH ${pkgs.bash}/bin/bash \
              --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.poppler-utils pkgs.unzip ]}
          '';
          meta.mainProgram = "hotrod";
        };
      });

      apps = each (pkgs: {
        daemon = { type = "app"; program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/hotrod-daemon"; meta.description = "The Hotrod service"; };
      });

      # The portable download on other distributions, by hand: nix build .#other-linux.x86_64-linux.debian13x86_64 -L
      other-linux.x86_64-linux = import ./tests/vm/other-linux.nix { pkgs = nixpkgs.legacyPackages.x86_64-linux; portable = self.packages.x86_64-linux.portable; };

      checks = each (pkgs: {
        password = import ./tests/vm/password.nix { inherit pkgs; hotrod = self.packages.${pkgs.stdenv.hostPlatform.system}.default; };
        desktop = import ./tests/vm/desktop.nix { inherit pkgs; hotrod = self.packages.${pkgs.stdenv.hostPlatform.system}.default; };
        portable = import ./tests/vm/portable.nix { inherit pkgs; portable = self.packages.${pkgs.stdenv.hostPlatform.system}.portable; };
      });

      nixosModules.default = import ./nix/nixos.nix self;
      homeModules.default = import ./nix/home-manager.nix self;

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc clippy rustfmt bubblewrap git poppler-utils unzip pkg-config gtk4 libadwaita gtk4-layer-shell ];
        };
      });
    };
}
