#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")"
: "${1:?Usage: enable-tls.sh ACME_EMAIL}"
certbot certonly --non-interactive --agree-tos --email "$1" --webroot \
    --webroot-path /var/www/fabro-acme -d fabro.brainhive.nl
install -m 0644 nginx-https.conf /etc/nginx/sites-available/fabro-https
ln -sfn /etc/nginx/sites-available/fabro-https /etc/nginx/sites-enabled/fabro-https
nginx -t
systemctl reload nginx
install -d /etc/letsencrypt/renewal-hooks/deploy
printf '#!/bin/sh\nexec systemctl reload nginx\n' > /etc/letsencrypt/renewal-hooks/deploy/reload-nginx
chmod 0755 /etc/letsencrypt/renewal-hooks/deploy/reload-nginx
systemctl enable --now certbot.timer
