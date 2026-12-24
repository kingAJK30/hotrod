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
              --set HOTROD_BASH ${pkgs.bash}/bin/bash
          '';
          meta.mainProgram = "hotrod";
        };
      });

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc clippy rustfmt bubblewrap ];
        };
      });
    };
}
