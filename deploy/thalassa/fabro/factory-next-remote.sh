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
        [[ $# == 2 && $2 =~ ^(plan|codex)$ ]] || exit 2
        ;;
    *) exit 2 ;;
esac

mkdir -p "$FABRO_HOME/worktrees"
work=$(mktemp -d "$FABRO_HOME/worktrees/run.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
python3 -c '
import pathlib, re, shutil, sys, tarfile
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
with (root / "source.bundle").open("rb") as src, (root / "named.bundle").open("wb") as dst:
    # jj clone expects a branch ref; the input bundle contains only HEAD.
    count = 0
    for line in src:
        if line == b"\n":
            dst.write(line)
            break
        line, replaced = re.subn(rb"^([a-f0-9]{40,64}) HEAD\n$", rb"\1 refs/heads/factory-next-input\n", line)
        dst.write(line)
        count += replaced
    if count != 1:
        sys.exit("Bundle did not contain exactly one HEAD")
    shutil.copyfileobj(src, dst)
' "$work"
origin=$(jq -er '.origin | select(test("^(https://github[.]com/|git@github[.]com:|ssh://git@github[.]com/)[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$"))' "$work/request.json")
base=$(jq -er '.base | select(test("^[0-9a-f]{40}([0-9a-f]{24})?$"))' "$work/request.json")
viewer=$(jq -er '.viewer | select(test("^http://[a-zA-Z0-9.-]+:8411$"))' "$work/request.json")
jj git clone --colocate --branch factory-next-input "$work/named.bundle" "$work/checkout" >&2
cd "$work/checkout"
test "$(git rev-parse HEAD)" = "$base"
jj git remote remove origin >&2
jj git remote add origin "$origin" >&2
jj config set --repo user.name '"brainhive-fabro[bot]"'
jj config set --repo user.email '"372763239+brainhive-fabro[bot]@users.noreply.github.com"'
rm -- "$work/source.bundle" "$work/named.bundle"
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
else
    set -- "$2"
fi
kind=$1
shift
run_id=$(FABRO_HOME="$FABRO_HOME/factory-next-client" fabro run --server http://127.0.0.1:8410 --detach "/opt/factory-next-workflows/$kind.toml" --goal-file "$work/goal" "$@")
trap - EXIT
printf 'Fabro run: https://fabro.brainhive.nl/runs/%s\nVM worktree: %s\n' "$run_id" "$work/checkout"
