# Fabro on Thalassa Cloud

- VM: `fabro-dev-01` (`i-dclsb0see50s73bm8h8g`), Debian 13, `dgp-xlarge` (4 vCPU, 16 GiB), `nl-01`.
- Load balancer: `fabro-dev` (`lb-dclsahrm3a0s73df9120`), TCP 80/443 to the VM. DNS-only `A fabro.brainhive.nl → 212.114.98.211`.
- Fabro runs on loopback at port 8410. Nginx terminates HTTPS with Certbot certificates and does not expose `/health`. Fabro requires a dev token for the API. Port 80 serves the ACME challenge and redirects everything else to HTTPS.

## Bootstrap

The VM's [cloud-init](cloud-init.yaml) installs Debian host services (Nix, Nginx, Certbot) and allows key-only SSH. It takes an administrator public key in place of `@admin_key@`. Once VM provisioning completes, attach the VM to the load balancer's target groups. The SSH bootstrap listener is restricted to the administrator's source address; remove it when a private management path is available.

Copy this directory plus `flake.nix`, `flake.lock`, `factory-next/nix/fabro-tools.nix` and `factory-next/nix/codex-acp/` to the VM in the same layout. Run `sudo bash deploy/thalassa/fabro/install.sh` to build the pinned `fabro-runner` flake package and start the service. Fabro, Codex ACP, bubblewrap, and Git come from Nix.

When public DNS resolves to the load balancer, run `sudo bash deploy/thalassa/fabro/enable-tls.sh <acme-email>`. It issues a webroot certificate and enables automatic renewal and Nginx reloads. Confirm HTTPS, confirm an unauthenticated API request is rejected, and run a workflow with a dev token before cutover. The token is in the root-owned `/etc/fabro/server.env`; do not commit it or put it in logs. The Fabro service account needs a dedicated Codex login before inference can be verified.

## GitHub App

Fabro uses the enterprise-owned `brainhive-fabro` App, not a personal `gh` login. Import the private PEM into the server vault as the `GITHUB_APP_PRIVATE_KEY` file secret; only the App's public identifiers belong in `settings.toml`. Both organization installations were verified with the private repository lookup API. Fabro 0.254.0's lookup requests both `contents: write` and `pull_requests: write`, even when the workflow only needs Git access.

For workflows, request only the GitHub permissions the workflow needs in `[run.integrations.github.permissions]`. On this version, `local` shell command stages strip `GITHUB_TOKEN` even when explicitly supplied. ACP stages receive the scoped installation token at process launch. The plan-and-review workflow uses a checkout-only ACP stage backed by the Rust worker for authenticated Git. It removes the token from pre-approval Codex launches and passes it only to post-approval publication and CI agents. Those stages require the [GitHub App permissions](../../../factory-next/README.md#github-publication-and-ci) in the repository installation. Invoke Nix tools by absolute path (for example `/opt/fabro-runner/bin/git`), since the login shell may reset `PATH`. A VM ACP smoke test verified a private read in `brainpodnl` and a temporary branch push, exact SHA, and deletion in `brainhivenl`. No default branch was modified.

## Factory Next

Run `sudo bash deploy/thalassa/fabro/install-factory-next.sh` on the VM from this checkout to build the plan-and-review workflow bundle and runner. The bundle contains only this workflow. Authorize Codex with `sudo -u fabro env HOME=/var/lib/fabro /opt/fabro-runner/bin/codex login --device-auth`.

The workflow prepares a pinned checkout on Fabro before starting Codex. See [the Local runner manifest requirements](../../../factory-next/README.md#plan-checkout-on-the-local-fabro-runner). The Factory Next viewer reads plan and code-review artifacts through the Fabro HTTPS API.

### Queue a run

Use Pi’s `/skill:factory-submit PROJECT-123 OWNER/REPO refs/heads/main`, or submit directly with the following Bash recipe. Factory Next is a read-only viewer. Fabro 0.254.0 requires the complete run manifest, not just the installed workflow name.

Set `FACTORY_NEXT_BUNDLE` to a trusted local copy of the exact **rendered** deployment bundle. Use an operator-provided release copy, or build `nix build --no-link --print-out-paths .#factory-next-workflows` on `x86_64-linux` from the exact deployed sources and lockfile, and verify it matches the deployed bundle before using it. The graph contains server-specific Nix store paths; don't use an arbitrary checkout, a fixture, or `plan-and-review.fabro.in`. No direct access to the Fabro host is needed by the submitter.

Set `REPO`, `REF` (canonical branch/tag ref or full SHA), and `TICKET`. Resolve `REF` on GitHub to its exact full commit SHA (peel annotated tags), verify it belongs to `REPO`, and set `SHA`. Provide `FABRO_DEV_TOKEN` from your approved secret store or set `FABRO_TOKEN_FILE` to a protected token file. This recipe requires Bash, curl, jq, Git and Python 3 (only to generate a ULID if `RUN_ID` is unset).

```bash
set +x
set -euo pipefail
umask 077
bundle=${FACTORY_NEXT_BUNDLE:?Set FACTORY_NEXT_BUNDLE to the rendered deployment bundle}
api=https://fabro.brainhive.nl/api/v1
repo=${REPO:?Set REPO to OWNER/REPO}
ref=${REF:?Set REF to the canonical GitHub ref or full SHA}
ticket=${TICKET:?Set TICKET to the exact Kaneo ticket key}
sha=${SHA:?Set SHA to the resolved full commit SHA}
[[ $repo =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ && ! $repo =~ (^|/)\.\.?(/|$) ]]
[[ $sha =~ ^[0-9a-f]{40}$ && $ticket =~ ^[A-Z0-9_-]+-[0-9]+$ && ${#ticket} -le 64 ]]
case "$ref" in
  refs/heads/?*|refs/tags/?*) git check-ref-format "$ref" ;;
  "$sha") ;;
  *) printf 'Expected a canonical ref or the exact commit SHA\n' >&2; exit 1 ;;
esac

run_id=${RUN_ID:-$(python3 - <<'PYTHON'
import secrets
import time

alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
value = (time.time_ns() // 1_000_000 << 80) | secrets.randbits(80)
print("".join(alphabet[(value >> shift) & 31] for shift in range(125, -1, -5)))
PYTHON
)}
[[ $run_id =~ ^[0-7][0-9A-HJKMNP-TV-Z]{25}$ ]]
token=${FABRO_DEV_TOKEN:-}
if [[ -z $token ]]; then
  token=$(<"${FABRO_TOKEN_FILE:?Set FABRO_DEV_TOKEN or FABRO_TOKEN_FILE}")
fi
[[ $token =~ ^fabro_dev_[A-Za-z0-9_-]+$ ]]
fabro_api() {
  curl -q --fail-with-body --silent --show-error --max-time 30 \
    -H @<(printf 'Authorization: Bearer %s\n' "$token") "$@"
}
manifest=$(mktemp)
trap 'rm -f -- "$manifest"' EXIT

jq -n --arg id "$run_id" --arg origin "https://github.com/$repo" \
  --arg ref "$ref" --arg sha "$sha" --arg ticket "$ticket" \
  --rawfile graph "$bundle/plan-and-review.fabro" \
  --rawfile config "$bundle/plan-and-review.toml" \
  --rawfile find "$bundle/find-ticket.md" --rawfile draft "$bundle/draft-plan.md" \
  --rawfile implement "$bundle/implement.md" --rawfile publish "$bundle/publish-pr.md" \
  --rawfile ci "$bundle/pr-ci.md" '
  def setenv($key; $value):
    ($key + " = \"\"") as $placeholder |
    if contains($placeholder) then sub($placeholder; $key + " = " + ($value | @json))
    else error("Missing workflow setting: " + $key) end;
  def prompt($name; $content): {key: $name, value: {content: $content,
    ref: {type: "file_inline", original: $name, from: "plan-and-review.fabro"}}};
  {version: 1, run_id: $id, cwd: ("/var/lib/fabro/workspaces/" + $id),
   git: {origin_url: $origin, sha: $sha, dirty: "clean", push_outcome: {type: "not_attempted"},
         branch: ($ref | if startswith("refs/heads/") then ltrimstr("refs/heads/") else "HEAD" end)},
   goal: {type: "value", text: $ticket},
   target: {identifier: "plan-and-review.toml", path: "plan-and-review.fabro"},
   workflows: {"plan-and-review.fabro": {source: $graph,
     config: {path: "plan-and-review.toml", source: ($config | setenv("FACTORY_GIT_URL"; $origin)
       | setenv("FACTORY_GIT_REF"; $ref) | setenv("FACTORY_GIT_SHA"; $sha) | setenv("FACTORY_TICKET_ID"; $ticket))},
     files: ([prompt("find-ticket.md"; $find), prompt("draft-plan.md"; $draft),
              prompt("implement.md"; $implement), prompt("publish-pr.md"; $publish),
              prompt("pr-ci.md"; $ci)] | from_entries)}}}' > "$manifest"

printf 'Fabro run ID: %s\n' "$run_id" >&2
created=$(fabro_api -H 'Content-Type: application/json' --data-binary @"$manifest" "$api/runs")
jq -e --arg id "$run_id" '.id == $id' <<<"$created" >/dev/null
fabro_api -H 'Content-Type: application/json' --data '{}' "$api/runs/$run_id/start" >/dev/null
fabro_api "$api/runs/$run_id" | jq -e '{id, status: .lifecycle.status.kind}'
```

If either POST fails or times out, check `GET /api/v1/runs/<run-id>` using the printed ID before retrying. Do not retry with a new ULID. If the run exists and is still `submitted`, retry only `/start` for that run; if its state has advanced, do not start it again.

Follow the run at `https://fabro.brainhive.nl/runs/<RUN_ID>` and view artifacts in [Factory Next](https://factory.apps.brain.hive/). Do not enable auto-approval: approving the exact revision in Fabro permits the agent to create or update its GitHub PR. No recurring schedule is configured for this workflow.
