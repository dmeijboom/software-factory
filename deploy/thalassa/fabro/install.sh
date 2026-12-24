#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
umask 077
source_locus="$(realpath "${1:-../../..}")"
nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/fabro-runner "path:$source_locus#fabro-runner"
id -u fabro >/dev/null 2>&1 || useradd --system --user-group --home-dir /var/lib/fabro --shell /usr/sbin/nologin fabro
install -d -o fabro -g fabro -m 0700 /var/lib/fabro /var/lib/fabro/.codex
if [[ ! -e /var/lib/fabro/.codex/config.toml ]]; then
    install -m 0600 -o fabro -g fabro codex.toml /var/lib/fabro/.codex/config.toml
fi
install -d -m 0750 -o root -g fabro /etc/fabro
if [[ ! -s /etc/fabro/server.env ]]; then
    printf 'SESSION_SECRET=%s\nFABRO_DEV_TOKEN=fabro_dev_%s\n' "$(openssl rand -hex 32)" "$(openssl rand -hex 32)" > /etc/fabro/server.env
fi
install -m 0640 -o root -g fabro settings.toml /etc/fabro/settings.toml
# Keep the service user's default Fabro settings path in sync with systemd.
ln -sfn /etc/fabro/settings.toml /var/lib/fabro/settings.toml
install -m 0644 fabro.service /etc/systemd/system/fabro.service
bash ./install-host.sh "$source_locus"
systemctl daemon-reload
systemctl reset-failed fabro
systemctl enable fabro
systemctl restart fabro
