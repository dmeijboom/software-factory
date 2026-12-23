#!/bin/bash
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
