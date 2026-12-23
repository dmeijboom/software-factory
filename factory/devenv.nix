{ config, pkgs, ... }:

let
  root = config.devenv.root;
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
    cwd = root;
    after = [ "software-factory:build" ];
    exec = ''
      ${setup}
      exec ./target/debug/software-factory ${args}
    '';
  };
in
{
  packages = with pkgs; [ difftastic fd git gh python314 ripgrep uv ];
  env = {
    UV_PYTHON_DOWNLOADS = "never";
    FACTORY_TRACE_RENDERER = "${pkgs.librsvg}/bin/rsvg-convert";
    FACTORY_TRACE_FONTCONFIG = "${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}";
  };

  tasks."software-factory:build" = {
    cwd = root;
    exec = ''
      cargo build --locked --manifest-path "${toString ./.}/Cargo.toml" --target-dir target --bin software-factory
    '';
  };

  processes = {
    factory-web = factoryProcess (reviewHost + webBind) "web --no-worker";
    factory-mcp = factoryProcess reviewHost "mcp-http";
    factory-worker = factoryProcess "" "worker";
  };
}
