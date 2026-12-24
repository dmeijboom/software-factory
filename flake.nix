{
  description = "Software Factory on Fabro";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      toolchainFor =
        pkgs: (rust-overlay.lib.mkRustBin { } pkgs).fromRustupToolchainFile ./rust-toolchain.toml;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          toolchain = toolchainFor pkgs;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain;
            rustc = toolchain;
          };
          factorySrc = pkgs.lib.fileset.toSource {
            root = ./factory;
            fileset = pkgs.lib.fileset.unions [
              ./factory/Cargo.toml
              ./factory/Cargo.lock
              ./factory/src
              ./factory/worker/Cargo.toml
              ./factory/worker/checks.json
              ./factory/worker/prompts
              ./factory/worker/src
              ./factory/worker/tests
            ];
          };
        in
        rec {
          default = factory-submit;
          factory-submit = rustPlatform.buildRustPackage {
            pname = "factory-submit";
            version = (builtins.fromTOML (builtins.readFile ./factory-submit/Cargo.toml)).package.version;
            src = pkgs.lib.fileset.toSource {
              root = ./factory-submit;
              fileset = pkgs.lib.fileset.unions [
                ./factory-submit/Cargo.toml
                ./factory-submit/Cargo.lock
                ./factory-submit/src
              ];
            };
            cargoLock.lockFile = ./factory-submit/Cargo.lock;
            nativeBuildInputs = [ pkgs.makeBinaryWrapper ];
            nativeCheckInputs = [ pkgs.git ];
            postFixup = ''
              wrapProgram "$out/bin/factory" --suffix PATH : ${
                pkgs.lib.makeBinPath [
                  pkgs.git
                  pkgs.gh
                ]
              }
            '';
            meta.mainProgram = "factory";
          };
          fabro-server = pkgs.buildEnv {
            name = "fabro-server";
            paths = [
              (import ./factory/nix/fabro-tools.nix { inherit pkgs; }).fabro
              pkgs.git
              pkgs.gh
              pkgs.jq
              pkgs.ripgrep
            ];
            pathsToLink = [ "/bin" ];
          };
          fabro-runner = pkgs.buildEnv {
            name = "fabro-runner";
            paths = [ fabro-server ] ++ (import ./factory/nix/fabro-tools.nix { inherit pkgs; }).legacyAgentPackages;
            pathsToLink = [ "/bin" ];
          };
          fabro-review-stage = rustPlatform.buildRustPackage {
            pname = "fabro-review-stage";
            version = "0.1.0";
            src = factorySrc;
            cargoLock.lockFile = ./factory/Cargo.lock;
            cargoBuildFlags = [ "--package" "worker" ];
            cargoTestFlags = [ "--package" "worker" ];
            nativeCheckInputs = [ pkgs.git ];
            meta.mainProgram = "fabro-review-stage";
          };
          factory-workflows = import ./factory/nix/workflows.nix {
            inherit pkgs;
            tools = fabro-runner;
            reviewStage = fabro-review-stage;
          };
          factory = rustPlatform.buildRustPackage {
            pname = "factory";
            version = (builtins.fromTOML (builtins.readFile ./factory/Cargo.toml)).package.version;
            src = factorySrc;
            cargoLock.lockFile = ./factory/Cargo.lock;
            cargoBuildFlags = [ "--package" "factory" ];
            cargoTestFlags = [ "--package" "factory" ];
            meta.mainProgram = "factory-viewer";
          };
        }
        // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          fabro-thalassa-services = import ./deploy/thalassa/fabro/packages.nix { inherit pkgs; };
          fabro-checkout-image = import ./deploy/thalassa/fabro/checkout-image.nix { inherit pkgs; };
          fabro-workflow-image = import ./deploy/thalassa/fabro/checkout-image.nix {
            inherit pkgs;
            name = "fabro-workflow";
            extraPackages = [ self.packages.${system}.fabro-review-stage ];
          };
        }
      );

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
        factory = self.packages.${system}.factory;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = [ (toolchainFor pkgs) ];
          };
        }
      );
    };
}
