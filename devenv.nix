{ config, pkgs, ... }:

let
  factoryProcess = args: {
    cwd = config.devenv.root;
    after = [ "software-factory:build" ];
    exec = "exec ./target/debug/software-factory ${args}";
  };
in
{
  packages = with pkgs; [
    git
    python314
    uv
  ];

  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  env.UV_PYTHON_DOWNLOADS = "never";

  tasks."software-factory:build" = {
    cwd = config.devenv.root;
    exec = "cargo build --locked --target-dir target --bin software-factory";
  };

  processes = {
    factory-web = factoryProcess "web --no-worker";
    factory-mcp = factoryProcess "mcp-http";
    factory-worker = factoryProcess "worker";
  };
}
