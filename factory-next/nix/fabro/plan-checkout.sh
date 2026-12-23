#!/bin/bash
set -euo pipefail

github_read() {
    GIT_TERMINAL_PROMPT=0 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git \
        -c credential.helper= -c http.followRedirects=false \
        -c 'credential.https://github.com.helper=!f() { if [ "$1" = get ] && [ -n "$GITHUB_TOKEN" ]; then printf "%s\n" username=x-access-token "password=$GITHUB_TOKEN"; fi; }; f' \
        "$@"
}

checkout() {
    local origin=${FACTORY_GIT_URL:-} sha=${FACTORY_GIT_SHA:-} workspace workspaces actual_origin
    if [[ ! $origin =~ ^https://github\.com/[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+$ || ! $sha =~ ^[0-9a-f]{40}$ ]]; then
        echo 'Set FACTORY_GIT_URL to a GitHub HTTPS repository and FACTORY_GIT_SHA to its exact commit.' >&2
        return 1
    fi
    workspace=$(pwd -P)
    if [[ ! -e .git && ! -L .git ]]; then
        if ! workspaces=$(cd -- "${FABRO_HOME:?FABRO_HOME is required}/workspaces" && pwd -P) ||
            [[ ${workspace%/*} != "$workspaces" || ! ${workspace##*/} =~ ^[0-7][0-9A-HJKMNP-TV-Z]{25}$ || ! -O $workspaces || ! -O $workspace ]]; then
            echo 'New checkouts require a Fabro-owned $FABRO_HOME/workspaces/<run-id> directory.' >&2
            return 1
        fi
        # Keep the claim outside the workspace so a lost checkout is not silently recreated.
        if ! mkdir -- "$workspace.checkout-started"; then
            echo 'Checkout was already attempted for this run but its Git workspace is missing. Start a new run to recreate it.' >&2
            return 1
        fi
        github_read clone --quiet --no-checkout -- "$origin" .
        if ! git cat-file -e "$sha^{commit}" 2>/dev/null; then
            github_read fetch --quiet --no-tags origin "$sha"
        fi
        GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -c core.hooksPath=/dev/null checkout --quiet --detach "$sha"
    fi
    if ! actual_origin=$(git config --local --get remote.origin.url) || [[ $(git rev-parse --show-toplevel) != "$workspace" || ${actual_origin%.git} != "${origin%.git}" || $(git rev-parse --verify HEAD) != "$sha" ]]; then
        echo 'Existing Fabro workspace does not match the requested repository and pinned commit; it was not changed.' >&2
        return 1
    fi
}

checkout
unset GITHUB_TOKEN
export INITIAL_AGENT_MODE=workspace-write
exec "$1"
