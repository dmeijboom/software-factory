{
  description = "Software Factory — plan review for Pi and Git worktrees";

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
      manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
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
        in
        rec {
          default = software-factory;
          software-factory = rustPlatform.buildRustPackage {
            pname = manifest.package.name;
            inherit (manifest.package) version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./src
                ./tests
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;
            nativeBuildInputs = [ pkgs.pkg-config pkgs.makeBinaryWrapper ];
            TZDIR = "${pkgs.tzdata}/share/zoneinfo";
            nativeCheckInputs = [ pkgs.git pkgs.difftastic pkgs.python3 ];
            FACTORY_TRACE_RENDERER = "${pkgs.librsvg}/bin/rsvg-convert";
            FACTORY_TRACE_FONTCONFIG = "${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}";
            buildInputs = [ pkgs.sqlite ];
            postFixup = ''
              wrapProgram "$out/bin/${manifest.package.name}" --set-default TZDIR "$TZDIR" --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.git pkgs.gh pkgs.ripgrep pkgs.fd pkgs.difftastic ]}
              ln -s ${manifest.package.name} "$out/bin/agents"
            '';
            meta.mainProgram = manifest.package.name;
          };
        }
      );

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.default ];
            packages = [ (toolchainFor pkgs) ];
            inherit (self.packages.${system}.default) FACTORY_TRACE_RENDERER FACTORY_TRACE_FONTCONFIG;
          };
        }
      );
    };
}
