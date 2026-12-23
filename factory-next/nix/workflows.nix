{ pkgs, factoryNext, tools }:

let
  plan = pkgs.replaceVars ./fabro/plan.fabro.in {
    factoryNext = "env PATH=${tools}/bin:/usr/bin:/bin ${factoryNext}/bin/factory-next";
    codexCli = "${tools}/bin/codex";
    gh = "${tools}/bin/gh";
    checkPrompts = ../prompts;
    checkManifest = ../checks.json;
  };
  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    codexAcp = "env PATH=${tools}/bin:/usr/bin:/bin ${tools}/bin/codex-acp";
    validatePlan = "env PATH=${tools}/bin:/usr/bin:/bin /bin/bash ${./fabro/validate-plan.sh}";
  };
  codex = pkgs.replaceVars ./fabro/codex.fabro.in {
    codexAcp = "env PATH=${tools}/bin:/usr/bin:/bin ${tools}/bin/codex-acp";
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${plan} "$out/plan.fabro"
  cp ${preview} "$out/plan-preview.fabro"
  cp ${./fabro/plan-preview.toml} "$out/plan-preview.toml"
  cp ${codex} "$out/codex.fabro"
  cp ${./fabro/plan.toml} "$out/plan.toml"
  cp ${./fabro/codex.toml} "$out/codex.toml"
  cp ${../prompts/workflows}/*.md "$out/"
  cp ${../prompts/checks/adr-review.md} "$out/adr-review.md"
  cp ${../prompts/review/check-output.md} "$out/check-output.md"
''
