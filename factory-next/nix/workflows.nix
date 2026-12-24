{ pkgs, tools, reviewStage }:

let
  env = "${pkgs.coreutils}/bin/env";
  path = "PATH=${tools}/bin:/usr/bin:/bin";
  worker = "${reviewStage}/bin/fabro-review-stage";
  checkoutStage = "${env} ${path} ${worker} checkout";
  # Fabro 0.254.0 injects the run's App token into ACP subprocesses. Only
  # the post-approval GitHub stages may retain it (checkout uses it for reads).
  stageEnv = "${env} -u GH_TOKEN -u FACTORY_GITHUB_AUTHORIZATION -u FABRO_DEV_TOKEN -u FABRO_WORKER_TOKEN -u SESSION_SECRET";
  agentEnv = "${stageEnv} -u GITHUB_TOKEN ${path}";
  publishEnv = "${stageEnv} ${path}";
  model = pkgs.lib.removeSuffix "\n" (builtins.readFile ../worker/src/codex-model.txt);
  codexConfig = effort: overrides: builtins.replaceStrings [ "\"" ] [ "\\\"" ] (builtins.toJSON ({
    inherit model;
    model_reasoning_effort = effort;
  } // overrides));
  publishConfig = {
    "features.apps" = false;
    "mcp_servers.factory_kaneo.enabled" = false;
    "sandbox_workspace_write.network_access" = true;
    "shell_environment_policy.inherit" = "all";
    "shell_environment_policy.ignore_default_excludes" = true;
    "shell_environment_policy.include_only" = [
      "PATH" "HOME" "TMPDIR" "LANG" "LC_*" "SSL_CERT_*" "NIX_SSL_CERT_FILE"
      "GITHUB_TOKEN" "GH_PROMPT_DISABLED" "FACTORY_GIT_URL" "FACTORY_GIT_REF"
    ];
  };
  publishingAgent = effort: "${publishEnv} GH_PROMPT_DISABLED=1 CODEX_CONFIG='${codexConfig effort publishConfig}' INITIAL_AGENT_MODE=workspace-write ${tools}/bin/codex-acp";
  publishAgent = publishingAgent "low";
  ciAgent = publishingAgent "high";
  publishStage = "${publishEnv} ${worker} stage";
  planAgent = "${agentEnv} CODEX_CONFIG='${codexConfig "medium" { }}' INITIAL_AGENT_MODE=workspace-write ${tools}/bin/codex-acp";
  ticketAgent = "${agentEnv} CODEX_CONFIG='${codexConfig "low" {
    "features.apps" = false;
    "mcp_servers.factory_kaneo.enabled" = true;
  }}' INITIAL_AGENT_MODE=workspace-write ${tools}/bin/codex-acp";
  pinTicket = "${agentEnv} ${worker} pin-ticket";
  runStage = "${agentEnv} ${worker} stage";
  args = "${tools}/bin/codex ${../worker/prompts/checks} ${../worker/checks.json}";
  planAndReview = pkgs.replaceVars ./fabro/plan-and-review.fabro.in {
    inherit checkoutStage ticketAgent pinTicket planAgent runStage publishAgent ciAgent publishStage args;
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${planAndReview} "$out/plan-and-review.fabro"
  cp ${./fabro/plan-and-review.toml} "$out/plan-and-review.toml"
  cp ${../worker/prompts/workflows/find-ticket.md} "$out/find-ticket.md"
  cp ${../worker/prompts/workflows/draft-plan.md} "$out/draft-plan.md"
  cp ${../worker/prompts/workflows/implement.md} "$out/implement.md"
  cp ${../worker/prompts/workflows/publish-pr.md} "$out/publish-pr.md"
  cp ${../worker/prompts/workflows/pr-ci.md} "$out/pr-ci.md"
''
