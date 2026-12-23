#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
root=$(realpath "${1:-../../..}")
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/factory-next-workflows "path:$root#factory-next-workflows"
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/fabro-runner "path:$root#fabro-runner"
