{ config, pkgs, listen }:

let
  inherit (pkgs) lib stdenv;
  platform = stdenv.hostPlatform.system;
  releases = {
    x86_64-linux = {
      target = "x86_64-unknown-linux-musl";
      hash = "27ff7a930950a322fcd5debdba7e35f63e999179169ccbaadbe502090094d7b0";
    };
    aarch64-linux = {
      target = "aarch64-unknown-linux-musl";
      hash = "1c3e7f25410f14d2407782b1effebc450138a65e3b5e844937c5edb6474c8731";
    };
    aarch64-darwin = {
      target = "aarch64-apple-darwin";
      hash = "cc77fad7a34ceefb4d2ee1e7f56a4f3fb1aeaf993069437e6a309ddcf9f53f10";
    };
  };
  supported = builtins.hasAttr platform releases;
  release = releases.${platform};
  fabroEndpoint = ''
    ${listen.selectHost}
    fabro_origin="http://$review_host:8410"
  '';
  randomHex = bytes: ''
    ${pkgs.coreutils}/bin/od -An -v -tx1 -N ${toString bytes} /dev/urandom | ${pkgs.coreutils}/bin/tr -d '[:space:]'
  '';
  codexAcp = pkgs.buildNpmPackage {
    pname = "codex-acp";
    version = "2.17.0";
    src = ./codex-acp;
    npmDepsHash = "sha256-zO9FNmnQc3gQsQpR01R6LWCNmvAPjdFOqJZ6QDVm0lE=";
    npmFlags = [ "--ignore-scripts" ];
    dontNpmBuild = true;
    nativeBuildInputs = [ pkgs.makeWrapper ] ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.autoPatchelfHook ];
    buildInputs = lib.optionals stdenv.hostPlatform.isLinux [ stdenv.cc.cc.lib ];
    installPhase = ''
      runHook preInstall
      mkdir -p "$out/lib/codex-acp"
      cp -r node_modules "$out/lib/codex-acp/"
      makeWrapper ${pkgs.nodejs}/bin/node "$out/bin/codex-acp" \
        --add-flags "$out/lib/codex-acp/node_modules/@agentclientprotocol/codex-acp/dist/index.js"
      makeWrapper ${pkgs.nodejs}/bin/node "$out/bin/codex" \
        --add-flags "$out/lib/codex-acp/node_modules/@openai/codex/bin/codex.js"
      runHook postInstall
    '';
  };
  codexGraph = pkgs.replaceVars ./fabro/codex.fabro.in {
    codexAcp = "${codexAcp}/bin/codex-acp";
  };
  codexWorkflow = pkgs.runCommand "fabro-codex-workflow" { } ''
    mkdir -p "$out"
    cp ${codexGraph} "$out/codex.fabro"
    cp ${./fabro/codex.toml} "$out/codex.toml"
  '';
  checkPrompts = pkgs.runCommand "factory-next-check-prompts" { } ''
    mkdir -p "$out"
    cp ${../prompts}/{checks,frameworks,integrations,languages,review}/*.md "$out/"
  '';
  planGraph = pkgs.replaceVars ./fabro/plan.fabro.in {
    factoryNext = lib.escapeShellArg "${config.devenv.root}/target/debug/factory-next";
    jj = "${pkgs.jujutsu}/bin/jj";
    codexCli = "${codexAcp}/bin/codex";
    inherit checkPrompts;
  };
  planWorkflow = pkgs.runCommand "fabro-plan-workflow" { } ''
    mkdir -p "$out"
    cp ${planGraph} "$out/plan.fabro"
    cp ${./fabro/plan.toml} "$out/plan.toml"
    cp ${../prompts/workflows/plan.md} "$out/plan.md"
    cp ${../prompts/workflows/plan-checks.md} "$out/plan-checks.md"
    cp ${../prompts/workflows/implement.md} "$out/implement.md"
    cp ${checkPrompts}/adr-review.md "$out/adr-review.md"
    cp ${checkPrompts}/check-output.md "$out/check-output.md"
  '';
in
{
  packages = lib.optionals supported [
    (stdenv.mkDerivation rec {
      pname = "fabro";
      version = "0.254.0";
      src = pkgs.fetchurl {
        url = "https://github.com/fabro-sh/fabro/releases/download/v${version}/fabro-${release.target}.tar.gz";
        sha256 = release.hash;
      };
      dontStrip = true;
      installPhase = ''
        install -Dm755 fabro "$out/bin/fabro"
      '';
    })
    codexAcp
    pkgs.jujutsu
  ] ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.bubblewrap ];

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
