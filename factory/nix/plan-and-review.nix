{ pkgs }:
let
  source = ./fabro/plan-and-review;
  prompts = ../worker/prompts;
  roster = builtins.fromJSON (builtins.readFile ../worker/checks.json);
  ids = map (check: builtins.replaceStrings [ "-" ] [ "_" ] check.id) roster;
  checks = pkgs.lib.concatStringsSep "\n  " (
    pkgs.lib.imap0 (
      i: check:
      let
        id = builtins.elemAt ids i;
        next = if i + 1 == builtins.length ids then "collect" else "select_${builtins.elemAt ids (i + 1)}";
      in
      ''
        select_${id} [shape=diamond, goal_gate=false]
        ${id} [backend="api", permissions="read-only", reasoning_effort="high", timeout="15m", label="Check: ${check.id}", prompt="@prompts/${check.id}.md", output_schema="@schemas/check.json", output_retries=0]
        save_${id} [shape=parallelogram, stdin_source="output.${id}", script="/bin/fabro-review-stage record ${check.id}"]
        select_${id} -> ${id} [condition="context.check_${id}=true"]
        select_${id} -> ${next} [condition="context.check_${id}=false"]
        select_${id} -> invalid_route
        ${id} -> save_${id} -> ${next}
      ''
    ) roster
  );
  graph = pkgs.writeText "plan-and-review.fabro" (
    builtins.replaceStrings [ "@checks@" ] [ "candidate -> select_${builtins.head ids}\n  ${checks}" ] (
      builtins.readFile (source + "/plan-and-review.fabro.in")
    )
  );
  bundlePrompt = name: files: ''
    cp ${pkgs.writeText "${name}.md" (pkgs.lib.concatMapStringsSep "\n\n" builtins.readFile files)} "$out/prompts/${name}.md"
  '';
in
pkgs.runCommand "factory-plan-and-review" { } ''
  mkdir -p "$out/prompts"
  cp ${graph} "$out/plan-and-review.fabro"
  cp ${source}/workflow.toml "$out/"
  cp -r ${source}/schemas "$out/"
  cp ${prompts}/workflows/draft-plan.md "$out/prompts/draft-plan.md"
  ${bundlePrompt "find-ticket" [ (prompts + "/workflows/find-ticket.md") (source + "/kaneo-scope.md") ]}
  ${bundlePrompt "plan-review" [ (source + "/stage-instructions/plan-review.md") (prompts + "/workflows/plan-review.md") (prompts + "/checks/adr-review.md") (prompts + "/checks/check-output.md") ]}
  ${bundlePrompt "implement" [ (prompts + "/workflows/implement.md") (source + "/stage-instructions/implement.md") ]}
  ${bundlePrompt "feedback" [ (prompts + "/workflows/implement.md") (source + "/stage-instructions/implement.md") (source + "/stage-instructions/feedback.md") ]}
  ${bundlePrompt "group" [ (source + "/stage-instructions/group.md") (prompts + "/checks/flag-duplicates.md") ]}
  ${pkgs.lib.concatMapStrings (check: bundlePrompt check.id [ (source + "/stage-instructions/check.md") (prompts + "/checks/${check.prompt}") (prompts + "/checks/check-output.md") (prompts + "/checks/code-review-output.md") ]) roster}
''
