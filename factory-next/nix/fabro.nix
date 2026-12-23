{ config, pkgs, listen }:

let
  inherit (pkgs) lib;
  tools = import ./fabro-tools.nix { inherit pkgs; };
  inherit (tools) supported codexAcp;
  fabroEndpoint = ''
    ${listen.selectHost}
    fabro_origin="http://$review_host:8410"
  '';
  randomHex = bytes: ''
    ${pkgs.coreutils}/bin/od -An -v -tx1 -N ${toString bytes} /dev/urandom | ${pkgs.coreutils}/bin/tr -d '[:space:]'
  '';
  codexGraph = pkgs.replaceVars ./fabro/codex.fabro.in {
    codexAcp = "${codexAcp}/bin/codex-acp";
  };
  codexWorkflow = pkgs.runCommand "fabro-codex-workflow" { } ''
    mkdir -p "$out"
    cp ${codexGraph} "$out/codex.fabro"
    cp ${./fabro/codex.toml} "$out/codex.toml"
  '';
  planGraph = pkgs.replaceVars ./fabro/plan.fabro.in {
    factoryNext = lib.escapeShellArg "${config.devenv.root}/target/debug/factory-next";
    jj = "${pkgs.jujutsu}/bin/jj";
    codexCli = "${codexAcp}/bin/codex";
    gh = "${pkgs.gh}/bin/gh";
    checkPrompts = ../prompts;
    checkManifest = ../checks.json;
  };
  planWorkflow = pkgs.runCommand "fabro-plan-workflow" { } ''
    mkdir -p "$out"
    cp ${planGraph} "$out/plan.fabro"
    cp ${./fabro/plan.toml} "$out/plan.toml"
    cp ${../prompts/workflows/plan.md} "$out/plan.md"
    cp ${../prompts/workflows/plan-checks.md} "$out/plan-checks.md"
    cp ${../prompts/workflows/implement.md} "$out/implement.md"
    cp ${../prompts/workflows/publish.md} "$out/publish.md"
    cp ${../prompts/checks/adr-review.md} "$out/adr-review.md"
    cp ${../prompts/review/check-output.md} "$out/check-output.md"
  '';
in
{
  inherit (tools) packages;

  env = lib.optionalAttrs supported {
    FABRO_HOME = "${config.devenv.root}/.devenv/fabro";
    FABRO_NO_UPGRADE_CHECK = "1";
  };

  processes = lib.optionalAttrs supported {
    fabro = {
      cwd = config.devenv.root;
      ready.exec = ''
        ${fabroEndpoint}
        ${pkgs.curl}/bin/curl --fail --silent --max-time 1 "$fabro_origin/health" >/dev/null
      '';
      exec = "exec fabro-local";
    };
  };

  scripts = lib.optionalAttrs supported {
    fabro-local.exec = ''
      set -eu
      umask 077
      mkdir -p "$FABRO_HOME"
      ${fabroEndpoint}
      ${listen.resolveBind}
      sed -e "s|@listen@|$review_addr:8410|g" -e "s|@origin@|$fabro_origin|g" \
        ${./fabro/server.toml} > "$FABRO_HOME/managed-server.toml"
      if [ ! -s "$FABRO_HOME/server.env" ]; then
        session_secret=$(${randomHex 32})
        dev_token=$(${randomHex 32})
        [ "''${#session_secret}" -eq 64 ] && [ "''${#dev_token}" -eq 64 ] || exit 1
        printf 'SESSION_SECRET=%s\nFABRO_DEV_TOKEN=fabro_dev_%s\n' "$session_secret" "$dev_token" > "$FABRO_HOME/server.env.tmp"
        mv "$FABRO_HOME/server.env.tmp" "$FABRO_HOME/server.env"
      fi
      SESSION_SECRET=$(sed -n 's/^SESSION_SECRET=//p' "$FABRO_HOME/server.env")
      FABRO_DEV_TOKEN=$(sed -n 's/^FABRO_DEV_TOKEN=//p' "$FABRO_HOME/server.env")
      export SESSION_SECRET FABRO_DEV_TOKEN
      fabro auth login --server "$fabro_origin" --dev-token "$FABRO_DEV_TOKEN"
      exec fabro server start --foreground --config "$FABRO_HOME/managed-server.toml" \
        --storage-dir "$FABRO_HOME/storage"
    '';
    fabro-token.exec = ''
      if [ ! -s "$FABRO_HOME/server.env" ]; then
        echo "Start Fabro with devenv processes start fabro first." >&2
        exit 1
      fi
      sed -n 's/^FABRO_DEV_TOKEN=//p' "$FABRO_HOME/server.env"
    '';
    fabro-plan.exec = ''
      set -eu
      if [ "$#" -ne 1 ] || [ ! -f "$1" ] || [ ! -s "$1" ]; then
        echo "Usage: fabro-plan /path/to/ticket.md" >&2
        exit 2
      fi
      ticket=$(${pkgs.coreutils}/bin/realpath -- "$1")
      if ! repo_root=$(git rev-parse --show-toplevel 2>/dev/null); then
        echo "Run fabro-plan from the ticket's Git worktree." >&2
        exit 1
      fi
      if ! codex login status >/dev/null 2>&1; then
        echo "Sign in to Codex with codex login before running a task." >&2
        exit 1
      fi
      if ! ${pkgs.curl}/bin/curl --fail --silent --max-time 2 http://127.0.0.1:8411/health >/dev/null; then
        echo "Start Factory Next before drafting a plan." >&2
        exit 1
      fi
      ${fabroEndpoint}
      cd "$repo_root"
      if [ -n "$(git status --porcelain --untracked-files=normal)" ] || [ "$(jj git root 2>/dev/null)" != "$(git rev-parse --path-format=absolute --git-common-dir)" ]; then
        echo "Run fabro-plan in a clean, dedicated colocated Jujutsu worktree." >&2
        exit 1
      fi
      base=$(git rev-parse --verify HEAD)
      handoff=$(${randomHex 16})
      [ "''${#handoff}" -eq 32 ] || exit 1
      origin_file=$(mktemp "$FABRO_HOME/factory-next-origin.XXXXXXXX")
      printf 'http://%s:8411\n' "$review_host" > "$origin_file"
      mv "$origin_file" "$FABRO_HOME/factory-next-origin"
      run_id=$(fabro run --server "$fabro_origin" --detach ${planWorkflow}/plan.toml \
        --input "repo_base=$base" --input "plan_handoff=$handoff" --goal-file "$ticket")
      printf 'Plan run: %s/runs/%s\n' "$fabro_origin" "$run_id"
    '';
    fabro-codex.exec = ''
      set -eu
      if [ "$#" -ne 1 ] || [ -z "$1" ]; then
        echo 'Usage: fabro-codex "Describe the change and how to verify it"' >&2
        exit 2
      fi
      if ! repo_root=$(git rev-parse --show-toplevel 2>/dev/null); then
        echo "Run fabro-codex from a Git worktree." >&2
        exit 1
      fi
      if ! codex login status >/dev/null 2>&1; then
        echo "Sign in to Codex with codex login before running a task." >&2
        exit 1
      fi
      ${fabroEndpoint}
      cd "$repo_root"
      exec fabro run --server "$fabro_origin" ${codexWorkflow}/codex.toml --goal "$1"
    '';
  };
}
