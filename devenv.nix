{ config, pkgs, ... }:

let
  fabro = import ./nix/fabro.nix { inherit config pkgs; };
  reviewHost = ''
    if [[ $(hostname -s) == dev-01 ]]; then
      export AGENTS_REVIEW_HOST="''${AGENTS_REVIEW_HOST:-dev-01.brain.hive}"
    fi
  '';
  webBind = ''
    if [[ ''${AGENTS_REVIEW_HOST:-} == dev-01.brain.hive && -z ''${AGENTS_BIND:-} ]]; then
      AGENTS_BIND=$(getent ahostsv4 dev-01.brain.hive | awk 'NR == 1 { print $1 }')
      if [[ -z $AGENTS_BIND ]]; then
        echo "Could not resolve dev-01.brain.hive to a NetBird IPv4 address" >&2
        exit 1
      fi
      export AGENTS_BIND
    fi
  '';
  factoryProcess = setup: args: {
    cwd = config.devenv.root;
    after = [ "software-factory:build" ];
    exec = ''
      ${setup}
      exec ./target/debug/software-factory ${args}
    '';
  };
in
{
  packages = (with pkgs; [
    difftastic
    fd
    git
    gh
    python314
    ripgrep
    uv
  ]) ++ fabro.packages;

  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  env = fabro.env // {
    UV_PYTHON_DOWNLOADS = "never";
    FACTORY_TRACE_RENDERER = "${pkgs.librsvg}/bin/rsvg-convert";
    FACTORY_TRACE_FONTCONFIG = "${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}";
  };

  tasks."software-factory:build" = {
    cwd = config.devenv.root;
    exec = "cargo build --locked --target-dir target --bin software-factory";
  };

  tasks."factory-next:build" = {
    cwd = config.devenv.root;
    exec = "cargo build --locked --target-dir target --bin factory-next";
  };

  scripts = fabro.scripts // {
    factory-next-local.exec = ''
      set -eu
      umask 077
      host=127.0.0.1
      bind=$host
      if [ "$(hostname -s)" = dev-01 ]; then
        host=dev-01.brain.hive
        bind=$(getent ahostsv4 "$host" | awk 'NR == 1 { print $1 }')
        if [ -z "$bind" ] || ! ip -o -4 addr show dev wt0 | awk -v addr="$bind" 'split($4, ip, "/") && ip[1] == addr { found=1 } END { exit !found }'; then
          echo "Could not resolve $host to this host's NetBird interface." >&2
          exit 1
        fi
      fi
      exec "${config.devenv.root}/target/debug/factory-next" --bind "$bind:8411" \
        --origin "http://$host:8411" --store "${config.devenv.state}/factory-next/plans"
    '';
  };

  processes = fabro.processes // {
    factory-next = {
      cwd = config.devenv.root;
      after = [ "factory-next:build" ];
      ready.http.get = {
        port = 8411;
        path = "/health";
      };
      exec = "exec factory-next-local";
    };
    factory-web = factoryProcess (reviewHost + webBind) "web --no-worker";
    factory-mcp = factoryProcess reviewHost "mcp-http";
    factory-worker = factoryProcess "" "worker";
  };
}
