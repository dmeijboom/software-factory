#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
source_locus="$(realpath "${1:-../../..}")"
uid=$(id -u fabro)
host=/opt/fabro-host/bin

nix --extra-experimental-features 'nix-command flakes' build \
    --out-link /opt/fabro-host "path:$source_locus#fabro-thalassa-services"

# Install only the two privileged mapping helpers, restricted to the Fabro group.
install -d -o root -g fabro -m 0750 /opt/fabro-uidmap
install -o root -g fabro -m 4750 "$host/newuidmap" "$host/newgidmap" /opt/fabro-uidmap/
for kind in uids gids; do
    file=/etc/sub${kind%s}
    if grep -q '^fabro:231072:65536$' "$file"; then
        continue
    fi
    if ! awk -F: '$1 == "fabro" || ($2 < 296608 && $2 + $3 > 231072) {exit 1}' "$file"; then
        printf 'Fabro subordinate ID range is already in use in %s\n' "$file" >&2
        exit 1
    fi
    usermod --add-sub"$kind" 231072-296607 fabro
done

install -d -o fabro -g fabro -m 0700 /var/lib/fabro/.config/systemd/user
user_units=/var/lib/fabro/.config/systemd/user
install -o fabro -g fabro -m 0644 rootless-docker.service "$user_units/fabro-docker.service"
manager_changed=0
for unit in dbus.socket dbus.service; do
    if ! cmp -s "$unit" "$user_units/$unit"; then
        install -o fabro -g fabro -m 0644 "$unit" "$user_units/$unit"
        manager_changed=1
    fi
done
manager="user@$uid.service"
install -d -m 0755 "/etc/systemd/system/$manager.d"
delegate="/etc/systemd/system/$manager.d/50-fabro-docker.conf"
if ! cmp -s docker-delegate.conf "$delegate"; then
    install -m 0644 docker-delegate.conf "$delegate"
    systemctl daemon-reload
    manager_changed=1
fi
if [[ $manager_changed == 1 ]]; then
    systemctl try-restart "$manager"
fi
loginctl enable-linger fabro
systemctl start "$manager"
user_systemctl() {
    runuser -u fabro -- env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR="/run/user/$uid" \
        systemctl --user "$@"
}
user_systemctl daemon-reload
user_systemctl enable --no-reload fabro-docker.service
user_systemctl restart fabro-docker.service
socket="unix:///run/user/$uid/docker.sock"
runuser -u fabro -- env DOCKER_HOST="$socket" "$host/docker" info --format '{{json .SecurityOptions}}' | grep -q rootless
printf 'DOCKER_HOST=%s\n' "$socket" > /etc/fabro/docker.env
chmod 0640 /etc/fabro/docker.env

# Leave the Debian config untouched; switch systemd to the Nix proxy and renewal jobs.
getent passwd www-data >/dev/null
install -d -m 0755 /var/www/fabro-acme /etc/fabro/nginx
install -m 0644 nginx.conf /etc/fabro/nginx.conf
install -m 0644 nginx-http.conf /etc/fabro/nginx/http.conf
if [[ -s /etc/letsencrypt/live/fabro.brainhive.nl/fullchain.pem ]]; then
    install -m 0644 nginx-https.conf /etc/fabro/nginx/https.conf
fi
"$host/nginx" -t -c /etc/fabro/nginx.conf
install -m 0644 nginx.service certbot.service certbot.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable nginx
pid=$(systemctl show -p MainPID --value nginx)
if [[ $(readlink -f "/proc/$pid/exe") == "$(readlink -f "$host/nginx")" ]]; then
    systemctl reload nginx
else
    systemctl restart nginx
fi
systemctl is-active --quiet nginx
if [[ -s /etc/letsencrypt/live/fabro.brainhive.nl/fullchain.pem ]]; then
    systemctl enable --now certbot.timer
fi
