{ pkgs, factoryNext, tools }:

let
  plan = pkgs.replaceVars ./fabro/plan.fabro.in {
    factoryNext = "env PATH=${tools}/bin:/usr/bin:/bin ${factoryNext}/bin/factory-next";
    jj = "${tools}/bin/jj";
    codexCli = "${tools}/bin/codex";
    gh = "${tools}/bin/gh";
    checkPrompts = ../prompts;
    checkManifest = ../checks.json;
  };
  codex = pkgs.replaceVars ./fabro/codex.fabro.in {
    codexAcp = "env PATH=${tools}/bin:/usr/bin:/bin ${tools}/bin/codex-acp";
  };
in
pkgs.runCommand "factory-next-workflows" { } ''
  mkdir -p "$out"
  cp ${plan} "$out/plan.fabro"
  cp ${codex} "$out/codex.fabro"
  cp ${./fabro/plan.toml} "$out/plan.toml"
  cp ${./fabro/codex.toml} "$out/codex.toml"
  cp ${../prompts/workflows}/*.md "$out/"
''
