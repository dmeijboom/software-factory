#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
root=$(realpath "${1:-../../..}")
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/factory-next-workflows "path:$root#factory-next-workflows"
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/fabro-runner "path:$root#fabro-runner"
install -D -m 0755 factory-next-remote.sh /usr/local/libexec/factory-next-remote
source /etc/fabro/server.env
install -d -o fabro -g fabro -m 0700 /var/lib/fabro/factory-next-client
runuser -u fabro -- env HOME=/var/lib/fabro FABRO_HOME=/var/lib/fabro/factory-next-client \
    /opt/fabro-runner/bin/fabro auth login --server http://127.0.0.1:8410 --dev-token "$FABRO_DEV_TOKEN"
