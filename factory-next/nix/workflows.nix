{ pkgs, tools, reviewStage }:

let
  planCheckout = pkgs.writeShellScript "plan-checkout" ''
    set -euo pipefail

    github_read() {
        GIT_TERMINAL_PROMPT=0 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git \
            -c credential.helper= -c http.followRedirects=false \
            -c 'credential.https://github.com.helper=!f() { if [ "$1" = get ] && [ -n "$GITHUB_TOKEN" ]; then printf "%s\n" username=x-access-token "password=$GITHUB_TOKEN"; fi; }; f' \
            "$@"
    }

    checkout() {
        local origin=''${FACTORY_GIT_URL:-} sha=''${FACTORY_GIT_SHA:-} workspace workspaces actual_origin
        if [[ ! $origin =~ ^https://github\.com/[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+$ || ! $sha =~ ^[0-9a-f]{40}$ ]]; then
            echo 'Set FACTORY_GIT_URL to a GitHub HTTPS repository and FACTORY_GIT_SHA to its exact commit.' >&2
            return 1
        fi
        workspace=$(pwd -P)
        if [[ ! -e .git && ! -L .git ]]; then
            if ! workspaces=$(cd -- "''${FABRO_HOME:?FABRO_HOME is required}/workspaces" && pwd -P) ||
                [[ ''${workspace%/*} != "$workspaces" || ! ''${workspace##*/} =~ ^[0-7][0-9A-HJKMNP-TV-Z]{25}$ || ! -O $workspaces || ! -O $workspace ]]; then
                echo 'New checkouts require a Fabro-owned $FABRO_HOME/workspaces/<run-id> directory.' >&2
                return 1
            fi
            # Keep the claim outside the workspace so a lost checkout is not silently recreated.
            if ! mkdir -- "$workspace.checkout-started"; then
                echo 'Checkout was already attempted for this run but its Git workspace is missing. Start a new run to recreate it.' >&2
                return 1
            fi
            github_read clone --quiet --no-checkout -- "$origin" .
            if ! git cat-file -e "$sha^{commit}" 2>/dev/null; then
                github_read fetch --quiet --no-tags origin "$sha"
            fi
            GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -c core.hooksPath=/dev/null checkout --quiet --detach "$sha"
        fi
        if ! actual_origin=$(git config --local --get remote.origin.url) || [[ $(git rev-parse --show-toplevel) != "$workspace" || ''${actual_origin%.git} != "''${origin%.git}" || $(git rev-parse --verify HEAD) != "$sha" ]]; then
            echo 'Existing Fabro workspace does not match the requested repository and pinned commit; it was not changed.' >&2
            return 1
        fi
    }

    checkout
    unset GITHUB_TOKEN
    export INITIAL_AGENT_MODE=workspace-write
    exec "$@"
  '';

  planValidation = pkgs.writeShellScript "validate-plan" ''
    set -euo pipefail

    [[ $(git rev-parse --verify HEAD) == "''${FACTORY_GIT_SHA:?Expected exact commit from the run environment}" && $(git status --porcelain --untracked-files=all) == '?? review-evidence/plan.json' ]] || {
        echo 'Planning must leave the starting commit and all files except the plan unchanged.' >&2
        exit 1
    }
    file=review-evidence/plan.json
    [[ -f $file && ! -L $file ]] || exit 1
    jq -se 'length == 1 and (.[0] |
        type == "object" and keys == ["markdown", "schema_version", "title"]
        and .schema_version == 1
        and (.title | type == "string" and length <= 200 and test("\\S") and (explode | all(. >= 32 and (. < 127 or . > 159) and . != 8232 and . != 8233)))
        and (.markdown | type == "string" and utf8bytelength <= 65536 and test("\\S")))' "$file" >/dev/null
  '';

  revisionCapture = pkgs.writeShellScript "capture-revision" ''
    set -euo pipefail

    limit=$((8 * 1024 * 1024))
    head=$(git rev-parse --verify 'HEAD^{commit}')
    if ! target=$(git rev-parse --verify 'refs/remotes/origin/HEAD^{commit}') || ! base=$(git merge-base "$target" "$head"); then
        echo 'Code review needs origin/HEAD and enough history to find its merge base with HEAD.' >&2
        exit 1
    fi

    patch=$(mktemp)
    trap 'rm -f -- "$patch"' EXIT
    status=0
    git diff --binary --full-index --no-renames --no-ext-diff --no-textconv --no-color --no-relative \
        --ignore-submodules=none --submodule=short --src-prefix=a/ --dst-prefix=b/ "$base" "$head" -- \
        | head -c "$((limit + 1))" > "$patch" || status=$?
    size=$(wc -c < "$patch")
    if ((size > limit)); then
        echo 'Diff exceeds the 8 MiB review limit; no artifacts were written.' >&2
        exit 1
    fi
    if ((status != 0)); then
        echo 'Could not generate the commit diff.' >&2
        exit 1
    fi

    mkdir review-evidence
    mv -- "$patch" review-evidence/revision.diff
    jq -n --arg base "$base" --arg head "$head" --argjson diff_bytes "$size" \
        '{schema_version: 1, $base, $head, $diff_bytes}' > review-evidence/revision.json
  '';

  preview = pkgs.replaceVars ./fabro/plan-preview.fabro.in {
    planAgent = "env PATH=${tools}/bin:/usr/bin:/bin ${planCheckout} ${tools}/bin/codex-acp";
    validatePlan = "env PATH=${tools}/bin:/usr/bin:/bin ${planValidation}";
  };
  review = pkgs.replaceVars ./fabro/code-review.fabro.in {
    captureRevision = "env PATH=${tools}/bin:${pkgs.coreutils}/bin:/usr/bin:/bin ${revisionCapture}";
  };
  runStage = "env PATH=${tools}/bin:/usr/bin:/bin ${reviewStage}/bin/fabro-review-stage";
  args = "${tools}/bin/codex ${../worker/prompts/checks} ${../worker/checks.json}";
  planAndReview = pkgs.replaceVars ./fabro/plan-and-review.fabro.in {
    inherit runStage args;
    planStage = "env PATH=${tools}/bin:/usr/bin:/bin ${planCheckout} ${reviewStage}/bin/fabro-review-stage plan ${args}";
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
