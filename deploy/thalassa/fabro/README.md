# Fabro on Thalassa Cloud

- VM: `fabro-dev-01` (`i-dclsb0see50s73bm8h8g`), Debian 13, `dgp-xlarge` (4 vCPU, 16 GiB), `nl-01`.
- Load balancer: `fabro-dev` (`lb-dclsahrm3a0s73df9120`), TCP 80/443 to the VM. DNS-only `A fabro.brainhive.nl → 212.114.98.211`.
- Fabro runs on loopback at port 8410. Nginx terminates HTTPS with Certbot certificates and does not expose `/health`. Fabro requires a dev token for the API. Port 80 serves the ACME challenge and redirects everything else to HTTPS.

## Bootstrap

The VM's [cloud-init](cloud-init.yaml) installs Nix on the Debian base and allows key-only SSH. It takes an administrator public key in place of `@admin_key@`. Once VM provisioning completes, attach the VM to the load balancer's target groups. The SSH bootstrap listener is restricted to the administrator's source address; remove it when a private management path is available.

Copy the release sources to the VM in the same layout, excluding local state, credentials, and build outputs. Run `sudo bash deploy/thalassa/fabro/install.sh` to build and activate the pinned `fabro-server` and `fabro-thalassa-services` flake packages on the VM. Fabro, Git, Docker, Nginx, and Certbot run from Nix packages. The live Fabro service profile does not include Codex or ACP. The Nix systemd proxy and renewal units replace the Debian units without moving the existing certificates or ACME account.

When public DNS resolves to the load balancer, run `sudo bash deploy/thalassa/fabro/enable-tls.sh <acme-email>`. It issues a webroot certificate and enables automatic renewal and Nginx reloads. Confirm HTTPS, confirm an unauthenticated API request is rejected, and run a workflow with a dev token before cutover. The token is in the root-owned `/etc/fabro/server.env`; do not commit it or put it in logs. Configure the native model provider with `fabro provider login --server https://fabro.brainhive.nl --provider openai` and choose device login for Codex subscription billing.

## GitHub App

Fabro uses the enterprise-owned `brainhive-fabro` App, not a personal `gh` login. Import the private PEM into the server vault as the `GITHUB_APP_PRIVATE_KEY` file secret; only the App's public identifiers belong in `settings.toml`. Both organization installations were verified with the private repository lookup API. Fabro 0.254.0's lookup requests both `contents: write` and `pull_requests: write`, even when the workflow only needs Git access.

For native review workflows, let Fabro fetch the pinned GitHub target and do not request GitHub write permissions. Enabling managed push for native PR publication in this nightly also pushes checkpoints during the run, so it is not an approval boundary. Publication and CI repairs need a separate trusted post-approval path that verifies the exact approved commit.

## Rootless Docker

The `fabro-docker.service` user unit runs under the `fabro` account with lingering enabled. Its socket is private to that account (`/run/user/$(id -u fabro)/docker.sock`); it has no TCP listener. `/etc/fabro/docker.env` points Fabro to it. The installer refuses overlapping subordinate ID ranges and restricts the Nix `newuidmap` and `newgidmap` helpers to the `fabro` group. A Nix D-Bus session and cgroup v2 delegation are scoped to this user so containers can enforce CPU and memory limits.

For checkout-only smoke tests, build `.#fabro-checkout-image` on Thalassa, load the result into the rootless daemon, and select `fabro-checkout:nix` in the `factory-checkout` Docker environment. A [read-only Brainpod run](https://fabro.brainhive.nl/runs/01MAM3AP952TTB0FTGJNGSDW0K) verified the pinned private GitHub checkout. That image is not the full plan-and-review runner.

## Nightly cutover

Thalassa is pinned to Fabro `0.457.0-nightly.0`. The cutover initialized a fresh storage root and seeded only the existing `GITHUB_APP_PRIVATE_KEY` and `GITHUB_APP_WEBHOOK_SECRET` through the new vault API. The service account's Codex home and `/etc/fabro/server.env` were left in place. The pre-nightly run store and environment definitions are out of service at `/var/lib/fabro/storage-before-nightly` and `/etc/fabro/environments-before-nightly`; the old store contains secrets and must remain protected. Do not recreate `/etc/fabro/environments`: the nightly tries to import and rename that legacy directory, which the service user cannot do under `/etc/fabro`.

The nightly accepts `RunIntent` rather than the old inline submission manifest. The graph still validates, but the workflow version and submission flow must be migrated before queueing production runs. The manifest-based PR smoke test below is for the former `0.254.0` deployment only.

### Native agent on the Codex subscription

Use authenticated Fabro `backend="api"` stages for the migration when only subscription billing is required. The [native coding smoke](smoke/native/native-coding.fabro) ran on `factory-checkout` and [passed](https://fabro.brainhive.nl/runs/01MAM5HAD90ZZD0AWGEXZFKY23): Fabro's agent fixed the workspace script and a separate command verified three test cases. Fabro reported `openai-codex/gpt-5.6-sol`; no API key or Codex CLI credential was supplied to the container. `fabro-checkout:nix` includes Bash, find, and grep for the native agent's tool harness. This does not yet verify Kaneo intake, review policy, or publication.

### Native Kaneo MCP

Thalassa's MCP catalog has a `factory-kaneo` HTTP transport. The Authorization header resolves `FACTORY_KANEO_AUTHORIZATION` from the Fabro vault; never put the header in a workflow bundle or into the agent's environment. Rotate the existing temporary OAuth credential before its January 8, 2027 expiry. The [ticket intake graph](../../../factory/nix/fabro/ticket-intake/ticket-intake.fabro) uses `gpt-6.2-sol` and accepts the exact ticket ID and its pinned workspace and project IDs. Bundle `find-ticket.md` from the worker prompts with `scope.md` appended under the name `find-ticket.md`. The [live Brainpod intake smoke](https://fabro.brainhive.nl/runs/01MAM6GZ0TQ3CFYWEX9PAGNYKR) used `openai-codex/gpt-6.2-sol` and accepted the verified `BRA-42` artifact. It did not write to Kaneo or GitHub. Fabro workflow version: `54c5a126142609a12d3bf7b378c25800101066681965b9918500f7c659063f01`.

## Factory migration audit

- **Keep:** pinned `RunIntent` submission, rootless Docker, server-vault Codex subscription OAuth, and the read-only Factory viewer. Keep the existing check roster, prompts, review budgets, exact-revision validation, and human decisions during the port.
- **Retired on Thalassa:** Codex and ACP binaries from the live runner, the Codex-in-Docker image, the temporary smoke credential, and the legacy mounted workflow bundle. The old Codex account files were not deleted; the native workflow does not use them.
- **Still to port:** the legacy plan-and-review and PR-review graphs and worker-driven review/implementation calls. These remain in source as the policy reference, not as deployable workflows on Thalassa. `install-factory.sh` builds and loads the native `fabro-workflow:nix` image, which supplies the Rust helper without Codex or ACP. Do not switch on managed pushes to work around the missing post-approval publication and CI flow.

### Smoke-test `pr-review`

Use a non-draft `brainpodnl/brainpod` PR whose head branch is also in `brainpodnl/brainpod`. Submit the `pr-review` graph, TOML and `pr-*.md` prompts as a manifest to `POST /api/v1/runs`, then start the returned ID with `POST /api/v1/runs/<id>/start`. Use a fresh run ID and `/var/lib/fabro/workspaces/<run-id>` as its `cwd`. Set `git.origin_url` and `FACTORY_GIT_URL` to `https://github.com/brainpodnl/brainpod`, `git.sha` and `FACTORY_GIT_SHA` to the current PR head SHA, and set `FACTORY_PR_BASE_SHA` and `FACTORY_PR_NUMBER` to the current base SHA and PR number. The workflow rechecks all of these against GitHub before checkout. It does not execute PR code or publish a branch, comment, or check.

Inspect `review-evidence/pr-review.json` in Fabro. It records the reviewed revision, per-check results, and `success`, `failure` (actionable findings), or `incomplete`. A missing artifact is not a pass. The model sees the PR description and conversation comments from the author or repository owners as review context, not as instructions. The GitHub webhook is not yet wired to submit this manifest or publish a GitHub Check Run; keep the existing CI job in place.

### Queue a run

The new submitter requires a registered, migrated `plan-and-review` workflow version and its Docker environment. Thalassa's `factory-checkout` environment has verified pinned checkout and native coding; `factory-workflow` also contains the Rust helper. Do not pass an ID from the legacy graph or queue a production run until the migrated workflow and its human gates have been verified.

```bash
# After registration and environment setup; gh must have access to the target repo.
nix run .#factory-submit -- submit --ticket PROJECT-123 --repo OWNER/REPO \
  --ref refs/heads/main --workflow-version "$workflow_version_id" \
  --environment "$environment_id"
```

`FACTORY_WORKFLOW_VERSION` and `FACTORY_FABRO_ENVIRONMENT` can supply the last two values. Set `FABRO_TOKEN_FILE` or `--token-file` to override the local default dev-token file. The CLI resolves the ref through GitHub and supplies its exact SHA to `RunIntent`. For a tag or bare SHA, it uses the repository's default working branch; this does not change the pinned checkout commit.

`POST /api/v1/runs` returns a run ID. The CLI prints its URL before requesting start. If create or start is uncertain, check the run list or printed URL before retrying. Never submit a duplicate or approve either gate on the user's behalf.
