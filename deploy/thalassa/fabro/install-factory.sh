#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
root=$(realpath "${1:-../../..}")
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/fabro-workflow-image "path:$root#fabro-workflow-image"
uid=$(id -u fabro)
runuser -u fabro -- env DOCKER_HOST="unix:///run/user/$uid/docker.sock" \
    /opt/fabro-host/bin/docker load -i /opt/fabro-workflow-image
