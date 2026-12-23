#!/bin/sh
set -eu
umask 077
mkdir -p "$FABRO_HOME"
if [ ! -e "$FABRO_HOME/settings.toml" ]; then
    cp /usr/local/share/fabro/settings.toml "$FABRO_HOME/settings.toml"
fi
exec fabro server start --foreground --bind "0.0.0.0:${PORT:-32276}"
