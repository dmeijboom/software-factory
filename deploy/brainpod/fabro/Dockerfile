FROM ghcr.io/fabro-sh/fabro@sha256:1769ca4b0acaa5950977c417e4129236efda3521be256930615b626319e07725

RUN apk add --no-cache bash bubblewrap curl nodejs npm ripgrep \
 && npm install --global @agentclientprotocol/codex-acp@2.17.0 \
 && npm cache clean --force \
 && codex-acp --version

ENV HOME=/storage/.home
COPY settings.toml /usr/local/share/fabro/settings.toml
COPY --chmod=0755 start.sh /usr/local/bin/brainpod-fabro
CMD ["/usr/local/bin/brainpod-fabro"]
