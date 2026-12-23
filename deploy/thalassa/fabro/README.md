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

Factory Next does not submit runs. Use the Fabro API with **repo + ref + Kaneo ticket ID**. Resolve the ref to a full commit SHA before submission. The example runs from a Bash shell with access to the installed bundle; an API client elsewhere can use a copy of the same bundle. Set `RUN_ID` to a fresh ULID, and supply `FABRO_DEV_TOKEN` from your approved secret store. Do not put credentials in the manifest.

```bash
set -euo pipefail
export PATH="/opt/fabro-runner/bin:$PATH"
bundle=/opt/factory-next-workflows
api=https://fabro.brainhive.nl/api/v1
repo=OWNER/REPO
ref=refs/heads/main                # Or refs/tags/TAG or a full commit SHA
ticket=PROJECT-123
sha=RESOLVED_40_CHARACTER_SHA
run_id=${RUN_ID:?Set RUN_ID to a fresh ULID}

umask 077
jq -n --arg id "$run_id" --arg origin "https://github.com/$repo" \
  --arg ref "$ref" --arg sha "$sha" --arg ticket "$ticket" \
  --rawfile graph "$bundle/plan-and-review.fabro" \
  --rawfile config "$bundle/plan-and-review.toml" \
  --rawfile find "$bundle/find-ticket.md" --rawfile draft "$bundle/draft-plan.md" \
  --rawfile implement "$bundle/implement.md" --rawfile publish "$bundle/publish-pr.md" \
  --rawfile ci "$bundle/pr-ci.md" '
  def setenv($key; $value): sub($key + " = \"\""; $key + " = " + ($value | @json));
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
              prompt("pr-ci.md"; $ci)] | from_entries)}}}' > manifest.json

curl -fsS -H 'Content-Type: application/json' \
  -H @<(printf 'Authorization: Bearer %s\n' "${FABRO_DEV_TOKEN:?}") \
  --data-binary @manifest.json "$api/runs" | jq -r .id

# Start the submitted run when ready (this queues it immediately).
curl -fsS -H 'Content-Type: application/json' \
  -H @<(printf 'Authorization: Bearer %s\n' "${FABRO_DEV_TOKEN:?}") \
  --data '{}' "$api/runs/$run_id/start"
```

Follow the run at `https://fabro.brainhive.nl/runs/<RUN_ID>` and view artifacts in [Factory Next](https://factory.apps.brain.hive/). Do not enable auto-approval: approving the exact revision in Fabro permits the agent to create or update its GitHub PR. No recurring schedule is configured for this workflow.
