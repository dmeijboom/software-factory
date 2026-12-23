{ pkgs, tools, reviewStage }:

let
  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    planAgent = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/plan-checkout.sh} ${tools}/bin/codex-acp";
    validatePlan = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/validate-plan.sh}";
  };
  review = pkgs.replaceVars ./fabro/code-review.fabro.in {
    captureRevision = "env PATH=${tools}/bin:${pkgs.coreutils}/bin:/usr/bin:/bin /bin/bash ${./fabro/capture-revision.sh}";
  };
  runStage = "env PATH=${tools}/bin:/usr/bin:/bin ${reviewStage}/bin/fabro-review-stage";
  args = "${tools}/bin/codex ${../worker/prompts/checks} ${../worker/checks.json}";
  planAndReview = pkgs.replaceVars ./fabro/plan-and-review.fabro.in {
    inherit runStage args;
    planStage = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/plan-checkout.sh} ${reviewStage}/bin/fabro-review-stage plan ${args}";
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${planAndReview} "$out/plan-and-review.fabro"
  cp ${./fabro/plan-and-review.toml} "$out/plan-and-review.toml"
  cp ${../worker/prompts/workflows/implement.md} "$out/implement.md"
  cp ${review} "$out/code-review.fabro"
  cp ${./fabro/code-review.toml} "$out/code-review.toml"
  cp ${preview} "$out/plan-preview.fabro"
  cp ${./fabro/plan-preview.toml} "$out/plan-preview.toml"
  cp ${../worker/prompts/workflows/plan-preview.md} "$out/plan-preview.md"
''
