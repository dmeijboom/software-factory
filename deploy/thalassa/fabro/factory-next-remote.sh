#!/bin/bash
set -euo pipefail

if [[ $(id -u) == 0 ]]; then
    exec runuser -u fabro -- env HOME=/var/lib/fabro FABRO_HOME=/var/lib/fabro \
        PATH=/opt/fabro-runner/bin:/usr/bin:/bin "$0" "$@"
fi

umask 077
case "${1:-}" in
    artifact)
        [[ $# == 3 && $2 =~ ^(plans|revisions)$ && $3 =~ ^[[:alnum:]]{32}$ ]] || exit 2
        file="$FABRO_HOME/plan-handoffs/$2/$3.json"
        [[ -f $file && ! -L $file ]] || exit 4
        exec cat -- "$file"
        ;;
    submit)
        [[ $# == 2 && $2 =~ ^(plan|plan-preview|codex)$ ]] || exit 2
        ;;
    *) exit 2 ;;
esac

mkdir -p "$FABRO_HOME/worktrees"
work=$(mktemp -d "$FABRO_HOME/worktrees/run.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
python3 -c '
import pathlib, shutil, sys, tarfile
root = pathlib.Path(sys.argv[1])
expected = {"request.json", "goal", "source.bundle"}
with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
    for member in archive:
        if member.name not in expected or not member.isfile():
            sys.exit("Invalid workflow upload")
        expected.remove(member.name)
        with (root / member.name).open("wb") as dst:
            shutil.copyfileobj(archive.extractfile(member), dst)
if expected:
    sys.exit("Incomplete workflow upload")
' "$work"
origin=$(jq -er '.origin | select(test("^(https://github[.]com/|git@github[.]com:|ssh://git@github[.]com/)[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$"))' "$work/request.json")
base=$(jq -er '.base | select(test("^[0-9a-f]{40}([0-9a-f]{24})?$"))' "$work/request.json")
viewer=$(jq -er '.viewer | select(test("^http://[a-zA-Z0-9.-]+:8411$"))' "$work/request.json")
object_format=sha1
if [[ ${#base} == 64 ]]; then object_format=sha256; fi
git init --quiet --template= --object-format="$object_format" "$work/checkout"
cd "$work/checkout"
git fetch --quiet --no-tags "$work/source.bundle" HEAD
test "$(git rev-parse --verify FETCH_HEAD)" = "$base"
git switch --quiet --detach "$base"
git remote add origin "$origin"
git config --local user.name 'brainhive-fabro[bot]'
git config --local user.email '372763239+brainhive-fabro[bot]@users.noreply.github.com'
rm -- "$work/source.bundle"
printf 'Prepared commit %s on the Fabro VM.\n' "$base" >&2
if ! codex login status >/dev/null 2>&1; then
    echo 'Codex is not signed in as fabro on the Thalassa VM.' >&2
    exit 1
fi
if [[ $2 == plan ]]; then
    handoff=$(openssl rand -hex 16)
    mkdir -p "$FABRO_HOME/plan-handoffs"
    printf '%s\n' "$viewer" > "$FABRO_HOME/plan-handoffs/$handoff.origin"
    set -- "$2" --input "repo_base=$base" --input "plan_handoff=$handoff"
elif [[ $2 == plan-preview ]]; then
    set -- "$2" --input "repo_base=$base"
else
    set -- "$2"
fi
kind=$1
shift
run_id=$(FABRO_HOME="$FABRO_HOME/factory-next-client" fabro run --server http://127.0.0.1:8410 --detach "/opt/factory-next-workflows/$kind.toml" --goal-file "$work/goal" "$@")
trap - EXIT
printf 'Fabro run: https://fabro.brainhive.nl/runs/%s\nVM worktree: %s\n' "$run_id" "$work/checkout"
if [[ $kind == plan-preview ]]; then
    printf 'Plan preview: %s/runs/%s/plan\n' "$viewer" "$run_id"
fi
