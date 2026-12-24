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
            buildFeatures = [ "embedded-workflow" ];
            FACTORY_SUBMIT_BUNDLE_GZ =
              let
                # The graph is executed on Thalassa, not on the submitter's platform.
                bundle = self.packages.x86_64-linux.factory-workflows;
              in
              pkgs.runCommand "factory-submit-bundle.json.gz"
                {
                  nativeBuildInputs = [
                    pkgs.jq
                    pkgs.gzip
                  ];
                }
                ''
                  jq -n --rawfile graph ${bundle}/plan-and-review.fabro \
                    --rawfile config ${bundle}/plan-and-review.toml \
                    --rawfile find ${bundle}/find-ticket.md --rawfile draft ${bundle}/draft-plan.md \
                    --rawfile implement ${bundle}/implement.md --rawfile publish ${bundle}/publish-pr.md \
                    --rawfile ci ${bundle}/pr-ci.md \
                    '{graph: $graph, config: $config, prompts: {"find-ticket.md": $find,
                      "draft-plan.md": $draft, "implement.md": $implement, "publish-pr.md": $publish, "pr-ci.md": $ci}}' \
                    | gzip -n > "$out"
                '';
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
          fabro-runner = pkgs.buildEnv {
            name = "fabro-runner";
            paths = (import ./factory/nix/fabro-tools.nix { inherit pkgs; }).packages ++ [
              pkgs.git
              pkgs.gh
              pkgs.jq
              pkgs.ripgrep
            ];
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
