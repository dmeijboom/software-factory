{ pkgs, tools, reviewStage }:

let
  env = "${pkgs.coreutils}/bin/env";
  path = "PATH=${tools}/bin:/usr/bin:/bin";
  worker = "${reviewStage}/bin/fabro-review-stage";
  checkoutStage = "${env} ${path} ${worker} checkout";
  # Fabro 0.254.0 can inject run-scoped credentials into every ACP subprocess.
  agentEnv = "${env} -u GITHUB_TOKEN -u GH_TOKEN -u FACTORY_GITHUB_AUTHORIZATION -u FABRO_DEV_TOKEN -u FABRO_WORKER_TOKEN -u SESSION_SECRET ${path}";
  planAgent = "${agentEnv} INITIAL_AGENT_MODE=workspace-write ${tools}/bin/codex-acp";
  runStage = "${agentEnv} ${worker} stage";
  args = "${tools}/bin/codex ${../worker/prompts/checks} ${../worker/checks.json}";
  planAndReview = pkgs.replaceVars ./fabro/plan-and-review.fabro.in {
    inherit checkoutStage planAgent runStage args;
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${planAndReview} "$out/plan-and-review.fabro"
  cp ${./fabro/plan-and-review.toml} "$out/plan-and-review.toml"
  cp ${../worker/prompts/workflows/draft-plan.md} "$out/draft-plan.md"
  cp ${../worker/prompts/workflows/implement.md} "$out/implement.md"
''
