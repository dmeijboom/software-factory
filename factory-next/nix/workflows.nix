{ pkgs, tools }:

let
  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    codexAcp = "env PATH=${tools}/bin:/usr/bin:/bin ${tools}/bin/codex-acp";
    validatePlan = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/validate-plan.sh}";
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${preview} "$out/plan-preview.fabro"
  cp ${./fabro/plan-preview.toml} "$out/plan-preview.toml"
  cp ${../prompts/workflows/plan-preview.md} "$out/plan-preview.md"
''
