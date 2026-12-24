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
          factoryNextSrc = pkgs.lib.fileset.toSource {
            root = ./factory-next;
            fileset = pkgs.lib.fileset.unions [
              ./factory-next/Cargo.toml
              ./factory-next/Cargo.lock
              ./factory-next/src
              ./factory-next/worker/Cargo.toml
              ./factory-next/worker/checks.json
              ./factory-next/worker/prompts
              ./factory-next/worker/src
              ./factory-next/worker/tests
            ];
          };
        in
        rec {
          default = factory;
          factory = rustPlatform.buildRustPackage {
            pname = "factory";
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
                bundle = self.packages.x86_64-linux.factory-next-workflows;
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
            paths = (import ./factory-next/nix/fabro-tools.nix { inherit pkgs; }).packages ++ [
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
            src = factoryNextSrc;
            cargoLock.lockFile = ./factory-next/Cargo.lock;
            cargoBuildFlags = [ "--package" "worker" ];
            cargoTestFlags = [ "--package" "worker" ];
            nativeCheckInputs = [ pkgs.git ];
            meta.mainProgram = "fabro-review-stage";
          };
          factory-next-workflows = import ./factory-next/nix/workflows.nix {
            inherit pkgs;
            tools = fabro-runner;
            reviewStage = fabro-review-stage;
          };
          factory-next = rustPlatform.buildRustPackage {
            pname = "factory-next";
            version = (builtins.fromTOML (builtins.readFile ./factory-next/Cargo.toml)).package.version;
            src = factoryNextSrc;
            cargoLock.lockFile = ./factory-next/Cargo.lock;
            cargoBuildFlags = [ "--package" "factory-next" ];
            cargoTestFlags = [ "--package" "factory-next" ];
            meta.mainProgram = "factory-next";
          };
        }
      );

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
        factory-next = self.packages.${system}.factory-next;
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
