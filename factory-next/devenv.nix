{ config, lib, pkgs, ... }:

let
  listen = import ./nix/listen.nix { inherit lib; inherit (config.factoryNext) netbird; };
  fabro = import ./nix/fabro.nix { inherit pkgs listen; };
  root = config.devenv.root;
in
{
  options.factoryNext.netbird = lib.mkOption {
    default = null;
    description = "Optional private NetBird listener on one named development host.";
    type = lib.types.nullOr (lib.types.submodule {
      options = {
        machine = lib.mkOption { type = lib.types.str; };
        host = lib.mkOption { type = lib.types.str; };
        interface = lib.mkOption { type = lib.types.str; };
      };
    });
  };

  config = {
    packages = [ pkgs.git ] ++ fabro.packages;
    languages.rust = {
      enable = true;
      toolchainFile = ./rust-toolchain.toml;
    };
    inherit (fabro) env;

    tasks."factory-next:build" = {
      cwd = root;
      exec = ''
        cargo build --locked --manifest-path "${toString ./.}/Cargo.toml" --target-dir target
      '';
    };

    scripts = fabro.scripts // {
      factory-next-local.exec = ''
        set -eu
        umask 077
        ${listen.selectHost}
        ${listen.resolveBind}
        exec "${root}/target/debug/factory-next" --bind "$review_addr:8411" \
          --workflow-artifacts "${root}/.devenv/fabro/plan-handoffs" \
          --artifact-reader ${fabro.artifactReader} \
          --fabro-plan-reader ${fabro.fabroPlanReader "${config.devenv.state}/factory-next/fabro-api-token"} \
          --legacy-plans "${config.devenv.state}/factory-next/plans"
      '';
    };

    processes = {
      factory-next = {
        cwd = root;
        after = [ "factory-next:build" ];
        ready.http.get = { port = 8411; path = "/health"; };
        exec = "exec factory-next-local";
      };
    };
  };
}
