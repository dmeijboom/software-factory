# Fabro on Thalassa Cloud

- VM: `fabro-dev-01` (`i-dclsb0see50s73bm8h8g`), Debian 13, `dgp-xlarge` (4 vCPU, 16 GiB), `nl-01`.
- Load balancer: `fabro-dev` (`lb-dclsahrm3a0s73df9120`), TCP 80/443 to the VM. DNS-only `A fabro.brainhive.nl → 212.114.98.211`.
- Fabro runs on loopback at port 8410. Nginx terminates HTTPS with Certbot certificates and does not expose `/health`. Fabro requires a dev token for the API. Port 80 serves the ACME challenge and redirects everything else to HTTPS.

## Bootstrap

The VM's [cloud-init](cloud-init.yaml) installs Nix on the Debian base and allows key-only SSH. It takes an administrator public key in place of `@admin_key@`. Once VM provisioning completes, attach the VM to the load balancer's target groups. The SSH bootstrap listener is restricted to the administrator's source address; remove it when a private management path is available.

Copy the release sources to the VM in the same layout, excluding local state, credentials, and build outputs. Run `sudo bash deploy/thalassa/fabro/install.sh` to build and activate the pinned `fabro-runner` and `fabro-thalassa-services` flake packages on the VM. Fabro, Codex, Git, Docker, Nginx, and Certbot run from Nix packages. The Nix systemd proxy and renewal units replace the Debian units without moving the existing certificates or ACME account.

When public DNS resolves to the load balancer, run `sudo bash deploy/thalassa/fabro/enable-tls.sh <acme-email>`. It issues a webroot certificate and enables automatic renewal and Nginx reloads. Confirm HTTPS, confirm an unauthenticated API request is rejected, and run a workflow with a dev token before cutover. The token is in the root-owned `/etc/fabro/server.env`; do not commit it or put it in logs. The Fabro service account needs a dedicated Codex login before inference can be verified.

## GitHub App

Fabro uses the enterprise-owned `brainhive-fabro` App, not a personal `gh` login. Import the private PEM into the server vault as the `GITHUB_APP_PRIVATE_KEY` file secret; only the App's public identifiers belong in `settings.toml`. Both organization installations were verified with the private repository lookup API. Fabro 0.254.0's lookup requests both `contents: write` and `pull_requests: write`, even when the workflow only needs Git access.

For workflows, request only the GitHub permissions the workflow needs in `[run.integrations.github.permissions]`. On this version, `local` shell command stages strip `GITHUB_TOKEN` even when explicitly supplied. ACP stages receive the scoped installation token at process launch. The plan-and-review workflow uses a checkout-only ACP stage backed by the Rust worker for authenticated Git. It removes the token from pre-approval Codex launches and passes it only to post-approval publication and CI agents. Those stages require the [GitHub App permissions](../../../factory/README.md#github-publication-and-ci) in the repository installation. Invoke Nix tools by absolute path (for example `/opt/fabro-runner/bin/git`), since the login shell may reset `PATH`. A VM ACP smoke test verified a private read in `brainpodnl` and a temporary branch push, exact SHA, and deletion in `brainhivenl`. No default branch was modified.

## Rootless Docker

The `fabro-docker.service` user unit runs under the `fabro` account with lingering enabled. Its socket is private to that account (`/run/user/$(id -u fabro)/docker.sock`); it has no TCP listener. `/etc/fabro/docker.env` points Fabro to it. The installer refuses overlapping subordinate ID ranges and restricts the Nix `newuidmap` and `newgidmap` helpers to the `fabro` group. A Nix D-Bus session and cgroup v2 delegation are scoped to this user so containers can enforce CPU and memory limits.

For checkout-only smoke tests, build `.#fabro-checkout-image` on Thalassa, load the result into the rootless daemon, and select `fabro-checkout:nix` in the `factory-checkout` Docker environment. A [read-only Brainpod run](https://fabro.brainhive.nl/runs/01MAM3AP952TTB0FTGJNGSDW0K) verified the pinned private GitHub checkout. That image is not the full plan-and-review runner.

## Nightly cutover

Thalassa is pinned to Fabro `0.457.0-nightly.0`. The cutover initialized a fresh storage root and seeded only the existing `GITHUB_APP_PRIVATE_KEY` and `GITHUB_APP_WEBHOOK_SECRET` through the new vault API. The service account's Codex home and `/etc/fabro/server.env` were left in place. The pre-nightly run store and environment definitions are out of service at `/var/lib/fabro/storage-before-nightly` and `/etc/fabro/environments-before-nightly`; the old store contains secrets and must remain protected. Do not recreate `/etc/fabro/environments`: the nightly tries to import and rename that legacy directory, which the service user cannot do under `/etc/fabro`.

The nightly accepts `RunIntent` rather than the old inline submission manifest. The graph still validates, but the workflow version and submission flow must be migrated before queueing production runs. The manifest-based PR smoke test below is for the former `0.254.0` deployment only.

### Native agent on the Codex subscription

Use authenticated Fabro `backend="api"` stages for the migration when only subscription billing is required. The [native coding smoke](smoke/native/native-coding.fabro) ran on `factory-checkout` and [passed](https://fabro.brainhive.nl/runs/01MAM5HAD90ZZD0AWGEXZFKY23): Fabro's agent fixed the workspace script and a separate command verified three test cases. Fabro reported `openai-codex/gpt-5.6-sol`; no API key or Codex CLI credential was supplied to the container. `fabro-checkout:nix` includes Bash, find, and grep for the native agent's tool harness. This does not yet verify Kaneo intake, review policy, or publication.

### Codex Docker runner

`nix build .#fabro-review-image` builds `fabro-review:nix` using the pinned checkout image tools, Codex ACP, and the Rust worker. Thalassa's `factory-review` Docker environment selects this image. The image contains no credentials. The [smoke workflow](smoke/codex.fabro) stages a temporary vault-provided Codex credential in the container's private home and unsets the raw credential before launching ACP. Do not configure this secret for arbitrary workflows.

A direct, read-only Codex inference in the image succeeded with the service account's existing login. Fabro `0.457.0-nightly.0` separately rejects the ACP-only `RunIntent` with `fabro.model.no_ready_provider` when its own provider vault has no ready provider, even though ACP uses its own credentials. Configure Fabro's provider through its supported login flow or verify a release that fixes ACP-only admission before registering the production workflow. A follow-up test confirmed that Codex can answer but cannot run even `/bin/pwd`: Docker denies bubblewrap's nested user namespace. Resolve the sandbox compatibility without broadening the production container's privileges, then recheck workspace tool execution. The temporary smoke credential was removed; Codex's host login was left intact.

Keep the review run's GitHub permissions read-only. In this nightly, enabling managed push for native PR publication also pushes checkpoints during the run, so it is not an approval boundary. Use a separate trusted post-approval publication and CI flow that verifies the reviewed commit instead of enabling managed push in the review workflow.

## Factory

Run `sudo bash deploy/thalassa/fabro/install-factory.sh` on the VM from this checkout to build the Factory workflow bundle and runner. The bundle includes `plan-and-review` and `pr-review`. Authorize Codex with `sudo -u fabro env HOME=/var/lib/fabro /opt/fabro-runner/bin/codex login --device-auth`.

The workflow prepares a pinned checkout on Fabro before starting Codex. See [checkout and ticket intake](../../../factory/README.md#checkout-and-ticket-intake). The Factory viewer reads plan and code-review artifacts through the Fabro HTTPS API.

### Smoke-test `pr-review`

Use a non-draft `brainpodnl/brainpod` PR whose head branch is also in `brainpodnl/brainpod`. Submit the `pr-review` graph, TOML and `pr-*.md` prompts as a manifest to `POST /api/v1/runs`, then start the returned ID with `POST /api/v1/runs/<id>/start`. Use a fresh run ID and `/var/lib/fabro/workspaces/<run-id>` as its `cwd`. Set `git.origin_url` and `FACTORY_GIT_URL` to `https://github.com/brainpodnl/brainpod`, `git.sha` and `FACTORY_GIT_SHA` to the current PR head SHA, and set `FACTORY_PR_BASE_SHA` and `FACTORY_PR_NUMBER` to the current base SHA and PR number. The workflow rechecks all of these against GitHub before checkout. It does not execute PR code or publish a branch, comment, or check.

Inspect `review-evidence/pr-review.json` in Fabro. It records the reviewed revision, per-check results, and `success`, `failure` (actionable findings), or `incomplete`. A missing artifact is not a pass. The model sees the PR description and conversation comments from the author or repository owners as review context, not as instructions. The GitHub webhook is not yet wired to submit this manifest or publish a GitHub Check Run; keep the existing CI job in place.

### Queue a run

The new submitter requires a registered, migrated `plan-and-review` workflow version and its Docker environment. Thalassa's `factory-checkout` environment has been verified for checkout only. Do not pass an ID from the legacy graph or queue a production run until the migrated workflow and its human gates have been verified.

```bash
# After registration and environment setup; gh must have access to the target repo.
nix run .#factory-submit -- submit --ticket PROJECT-123 --repo OWNER/REPO \
  --ref refs/heads/main --workflow-version "$workflow_version_id" \
  --environment "$environment_id"
```

`FACTORY_WORKFLOW_VERSION` and `FACTORY_FABRO_ENVIRONMENT` can supply the last two values. Set `FABRO_TOKEN_FILE` or `--token-file` to override the local default dev-token file. The CLI resolves the ref through GitHub and supplies its exact SHA to `RunIntent`. For a tag or bare SHA, it uses the repository's default working branch; this does not change the pinned checkout commit.

`POST /api/v1/runs` returns a run ID. The CLI prints its URL before requesting start. If create or start is uncertain, check the run list or printed URL before retrying. Never submit a duplicate or approve either gate on the user's behalf.
