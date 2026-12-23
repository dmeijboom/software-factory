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
  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    inherit checkoutStage planAgent;
    validatePlan = "${env} ${path} ${worker} validate-plan";
  };
  review = pkgs.replaceVars ./fabro/code-review.fabro.in {
    captureRevision = "${env} ${path} ${worker} capture-revision";
  };
  args = "${tools}/bin/codex ${../worker/prompts/checks} ${../worker/checks.json}";
  planAndReview = pkgs.replaceVars ./fabro/plan-and-review.fabro.in {
    inherit checkoutStage planAgent runStage args;
  };
  draftPrompt = pkgs.writeText "draft-plan.md" (builtins.replaceStrings
    [ "review-evidence/plan.json" "## Ticket brief" ]
    [ "review-evidence/plan-draft.json" ''
      If `review-evidence/plan.json` and `review-evidence/plan-checks.json` exist, read them as the previous draft and its independent checks. Address the actionable findings and any human feedback supplied by Fabro. Do not edit either of those files; write only the new draft, even if the plan needs no changes.

      ## Ticket brief'' ]
    (builtins.readFile ../worker/prompts/workflows/plan-preview.md));
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${planAndReview} "$out/plan-and-review.fabro"
  cp ${draftPrompt} "$out/draft-plan.md"
  cp ${./fabro/plan-and-review.toml} "$out/plan-and-review.toml"
  cp ${../worker/prompts/workflows/implement.md} "$out/implement.md"
  cp ${review} "$out/code-review.fabro"
  cp ${./fabro/code-review.toml} "$out/code-review.toml"
  cp ${preview} "$out/plan-preview.fabro"
  cp ${./fabro/plan-preview.toml} "$out/plan-preview.toml"
  cp ${../worker/prompts/workflows/plan-preview.md} "$out/plan-preview.md"
''
