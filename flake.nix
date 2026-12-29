{
  description = "pawsoul - headless Rust Soulseek daemon with real-time inotify shares, Prometheus/Discord alerts, and slskd-v0 API";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      crane,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        craneLib = crane.mkLib pkgs;

        ui = pkgs.buildNpmPackage {
          pname = "pawsoul-ui";
          version = "0.1.0";
          src = ./ui;
          npmDeps = pkgs.importNpmLock {
            npmRoot = ./ui;
          };
          npmConfigHook = pkgs.importNpmLock.npmConfigHook;
          installPhase = ''
            runHook preInstall
            mkdir -p $out
            cp dist/index.html $out/index.html
            runHook postInstall
          '';
        };

        src = craneLib.cleanCargoSource ./.;

        cargoVendorDir = craneLib.vendorCargoDeps {
          inherit src;
          outputHashes = {
            "git+https://github.com/rv32ima/soulseek-rs?branch=pawsoul#1276d98afb97927e19c44e4780bf0900374d40dc" = "sha256-715ua9Nj8czWpanwSUL0iwRAwC5qM5nH6F6goE6dkts=";
          };
        };

        commonArgs = {
          inherit src cargoVendorDir;
          strictDeps = true;
          preBuild = ''
            mkdir -p ui/dist
            cp ${ui}/index.html ui/dist/index.html
          '';
        };

        cargoArtifacts = craneLib.buildDepsOnly (
          commonArgs
          // {
            preBuild = "";
          }
        );

        pawsoul = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;
            meta = {
              description = "Headless Rust Soulseek daemon with real-time inotify shares and slskd-v0 API";
              mainProgram = "pawsoul";
            };
          }
        );
      in
      {
        checks = {
          inherit pawsoul;
          pawsoul-clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-targets -- --deny warnings";
            }
          );
        };

        packages = {
          default = pawsoul;
          inherit pawsoul ui;
        };

        devShells.default = craneLib.devShell {
          checks = self.checks.${system};
          packages = [
            pkgs.rust-analyzer
            pkgs.sqlite
            pkgs.nodejs_22
          ];
          RUST_LOG = "pawsoul=debug,tower_http=info";
        };
      }
    )
    // {
      nixosModules = {
        default = self.nixosModules.pawsoul;
        pawsoul = import ./nix/module.nix self;
      };
    };
}
