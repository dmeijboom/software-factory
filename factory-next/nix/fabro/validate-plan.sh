#!/bin/bash
set -euo pipefail

[[ $(git rev-parse --verify HEAD) == "${FACTORY_GIT_SHA:?Expected exact commit from the run environment}" && $(git status --porcelain --untracked-files=all) == '?? review-evidence/plan.json' ]] || {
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
