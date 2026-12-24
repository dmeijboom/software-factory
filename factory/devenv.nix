{ config, ... }:

let
  root = config.devenv.root;
in
{
  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  tasks."factory:build" = {
    cwd = root;
    exec = ''
      cargo build --locked --manifest-path "${toString ./.}/Cargo.toml" --target-dir target
    '';
  };

  processes.factory = {
    cwd = root;
    after = [ "factory:build" ];
    ready.http.get = { port = 8401; path = "/health"; };
    exec = ''
      umask 077
      export FACTORY_CONFIG="''${FACTORY_CONFIG:-''${XDG_CONFIG_HOME:-$HOME/.config}/software-factory/factory.toml}"
      export FABRO_TOKEN_FILE="''${FABRO_TOKEN_FILE:-${config.devenv.state}/factory/fabro-api-token}"
      exec "${root}/target/debug/factory-viewer"
    '';
  };
}
