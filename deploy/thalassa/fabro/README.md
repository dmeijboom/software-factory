# Fabro on Thalassa Cloud

- VM: `fabro-dev-01` (`i-dclsb0see50s73bm8h8g`), Debian 13, `dgp-xlarge` (4 vCPU, 16 GiB), `nl-01`.
- Load balancer: `fabro-dev` (`lb-dclsahrm3a0s73df9120`), TCP 80/443 to the VM. DNS-only `A fabro.brainhive.nl → 212.114.98.211`.
- Fabro runs on loopback at port 8410. Nginx terminates HTTPS with Certbot certificates and does not expose `/health`. Fabro requires a dev token for the API. Port 80 serves the ACME challenge and redirects everything else to HTTPS.

## Bootstrap

The VM's [cloud-init](cloud-init.yaml) installs Debian host services (Nix, Nginx, Certbot) and allows key-only SSH. It takes an administrator public key in place of `@admin_key@`. Once VM provisioning completes, attach the VM to the load balancer's target groups. The SSH bootstrap listener is restricted to the administrator's source address; remove it when a private management path is available.

Copy the release sources to the VM in the same layout, excluding local state, credentials, and build outputs. Run `sudo bash deploy/thalassa/fabro/install.sh` to build the pinned `fabro-runner` flake package and start the service. Fabro, Codex ACP, bubblewrap, and Git come from Nix.

When public DNS resolves to the load balancer, run `sudo bash deploy/thalassa/fabro/enable-tls.sh <acme-email>`. It issues a webroot certificate and enables automatic renewal and Nginx reloads. Confirm HTTPS, confirm an unauthenticated API request is rejected, and run a workflow with a dev token before cutover. The token is in the root-owned `/etc/fabro/server.env`; do not commit it or put it in logs. The Fabro service account needs a dedicated Codex login before inference can be verified.

## GitHub App

Fabro uses the enterprise-owned `brainhive-fabro` App, not a personal `gh` login. Import the private PEM into the server vault as the `GITHUB_APP_PRIVATE_KEY` file secret; only the App's public identifiers belong in `settings.toml`. Both organization installations were verified with the private repository lookup API. Fabro 0.254.0's lookup requests both `contents: write` and `pull_requests: write`, even when the workflow only needs Git access.

For workflows, request only the GitHub permissions the workflow needs in `[run.integrations.github.permissions]`. On this version, `local` shell command stages strip `GITHUB_TOKEN` even when explicitly supplied. ACP stages receive the scoped installation token at process launch. The plan-and-review workflow uses a checkout-only ACP stage backed by the Rust worker for authenticated Git. It removes the token from pre-approval Codex launches and passes it only to post-approval publication and CI agents. Those stages require the [GitHub App permissions](../../../factory/README.md#github-publication-and-ci) in the repository installation. Invoke Nix tools by absolute path (for example `/opt/fabro-runner/bin/git`), since the login shell may reset `PATH`. A VM ACP smoke test verified a private read in `brainpodnl` and a temporary branch push, exact SHA, and deletion in `brainhivenl`. No default branch was modified.

## Nightly cutover

Thalassa is pinned to Fabro `0.457.0-nightly.0`. The cutover initialized a fresh storage root and seeded only the existing `GITHUB_APP_PRIVATE_KEY` and `GITHUB_APP_WEBHOOK_SECRET` through the new vault API. The service account's Codex home and `/etc/fabro/server.env` were left in place. The pre-nightly run store and environment definitions are out of service at `/var/lib/fabro/storage-before-nightly` and `/etc/fabro/environments-before-nightly`; the old store contains secrets and must remain protected. Do not recreate `/etc/fabro/environments`: the nightly tries to import and rename that legacy directory, which the service user cannot do under `/etc/fabro`.

The nightly accepts `RunIntent` rather than the old inline submission manifest. The graph still validates, but the workflow version and submission flow must be migrated before queueing production runs. The following manifest examples are for the former `0.254.0` deployment only.

## Factory

Run `sudo bash deploy/thalassa/fabro/install-factory.sh` on the VM from this checkout to build the Factory workflow bundle and runner. The bundle includes `plan-and-review` and `pr-review`. Authorize Codex with `sudo -u fabro env HOME=/var/lib/fabro /opt/fabro-runner/bin/codex login --device-auth`.

The workflow prepares a pinned checkout on Fabro before starting Codex. See [the Local runner manifest requirements](../../../factory/README.md#plan-checkout-on-the-local-fabro-runner). The Factory viewer reads plan and code-review artifacts through the Fabro HTTPS API.

### Smoke-test `pr-review`

Use a non-draft `brainpodnl/brainpod` PR whose head branch is also in `brainpodnl/brainpod`. Submit the `pr-review` graph, TOML and `pr-*.md` prompts as a manifest to `POST /api/v1/runs`, then start the returned ID with `POST /api/v1/runs/<id>/start`. Use a fresh run ID and `/var/lib/fabro/workspaces/<run-id>` as its `cwd`. Set `git.origin_url` and `FACTORY_GIT_URL` to `https://github.com/brainpodnl/brainpod`, `git.sha` and `FACTORY_GIT_SHA` to the current PR head SHA, and set `FACTORY_PR_BASE_SHA` and `FACTORY_PR_NUMBER` to the current base SHA and PR number. The workflow rechecks all of these against GitHub before checkout. It does not execute PR code or publish a branch, comment, or check.

Inspect `review-evidence/pr-review.json` in Fabro. It records the reviewed revision, per-check results, and `success`, `failure` (actionable findings), or `incomplete`. A missing artifact is not a pass. The model sees the PR description and conversation comments from the author or repository owners as review context, not as instructions. The GitHub webhook is not yet wired to submit this manifest or publish a GitHub Check Run; keep the existing CI job in place.

### Queue a run

Use Pi’s `/skill:factory-submit PROJECT-123 OWNER/REPO refs/heads/main`, or use the `factory` command. Build the client from the same release sources and lockfile as the deployed Thalassa workflow; the binary embeds the rendered Linux graph, config, and prompts. It does not need a local bundle or access to the Fabro host’s filesystem.

```bash
# In the Factory release checkout, with gh authenticated to the target repo:
factory_bin="$(nix build --no-link --print-out-paths .#factory-submit)/bin/factory"
"$factory_bin" submit --ticket PROJECT-123 --repo OWNER/REPO --ref refs/heads/main
```

The CLI defaults to `/home/dmeijboom/git/github.com/dmeijboom/agents/.devenv/state/factory/fabro-api-token`. On other checkouts or machines, override it with `FABRO_TOKEN_FILE` or `--token-file`.

The command resolves and pins the supplied GitHub branch, tag or commit; it does not change a checkout. It sends `POST /api/v1/runs`, then starts only the returned matching run. If a submission or start request has an uncertain result, check the printed run link in Fabro before retrying. Do not submit a duplicate. If a run exists but remains `submitted`, start that same run in Fabro.

Follow the links printed by the command: Factory shows the artifacts; human approvals happen in Fabro. Approving the exact revision in Fabro permits the agent to create or update its GitHub PR. Do not enable auto-approval. No recurring schedule is configured for this workflow.
