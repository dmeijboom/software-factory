{ pkgs, tools }:

let
  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    planAgent = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/plan-checkout.sh} ${tools}/bin/codex-acp";
    validatePlan = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/validate-plan.sh}";
  };
  review = pkgs.replaceVars ./fabro/code-review.fabro.in {
    captureRevision = "env PATH=${tools}/bin:${pkgs.coreutils}/bin:/usr/bin:/bin /bin/bash ${./fabro/capture-revision.sh}";
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${review} "$out/code-review.fabro"
  cp ${./fabro/code-review.toml} "$out/code-review.toml"
  cp ${preview} "$out/plan-preview.fabro"
  cp ${./fabro/plan-preview.toml} "$out/plan-preview.toml"
  cp ${../prompts/workflows/plan-preview.md} "$out/plan-preview.md"
''
