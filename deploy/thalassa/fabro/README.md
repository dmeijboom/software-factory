# Fabro on Thalassa Cloud

- VM: `fabro-dev-01` (`i-dclsb0see50s73bm8h8g`), Debian 13, `dgp-xlarge` (4 vCPU, 16 GiB), `nl-01`.
- Load balancer: `fabro-dev` (`lb-dclsahrm3a0s73df9120`), TCP 80/443 to the VM. DNS-only `A fabro.brainhive.nl → 212.114.98.211`.
- Fabro runs on loopback at port 8410. Nginx terminates HTTPS with Certbot certificates and does not expose `/health`. Fabro requires a dev token for the API. Port 80 serves the ACME challenge and redirects everything else to HTTPS.

## Bootstrap

The VM's [cloud-init](cloud-init.yaml) installs Debian host services (Nix, Nginx, Certbot) and allows key-only SSH. It takes an administrator public key in place of `@admin_key@`. Once VM provisioning completes, attach the VM to the load balancer's target groups. The SSH bootstrap listener is restricted to the administrator's source address; remove it when a private management path is available.

Copy this directory plus `flake.nix`, `flake.lock`, `factory-next/nix/fabro-tools.nix` and `factory-next/nix/codex-acp/` to the VM in the same layout. Run `sudo bash deploy/thalassa/fabro/install.sh` to build the pinned `fabro-runner` flake package and start the service. Fabro, Codex ACP, bubblewrap, Git, and Jujutsu come from Nix; the package shares its pins with the existing Factory Next devenv.

When public DNS resolves to the load balancer, run `sudo bash deploy/thalassa/fabro/enable-tls.sh <acme-email>`. It issues a webroot certificate and enables automatic renewal and Nginx reloads. Confirm HTTPS, confirm an unauthenticated API request is rejected, and run a workflow with a dev token before cutover. The token is in the root-owned `/etc/fabro/server.env`; do not commit it or put it in logs. The Fabro service account needs a dedicated Codex login before inference can be verified.

## GitHub App

Fabro uses the enterprise-owned `brainhive-fabro` App, not a personal `gh` login. Import the private PEM into the server vault as the `GITHUB_APP_PRIVATE_KEY` file secret; only the App's public identifiers belong in `settings.toml`. Both organization installations were verified with the private repository lookup API. Fabro 0.254.0's lookup requests both `contents: write` and `pull_requests: write`, even when the workflow only needs Git access.

For workflows, request only the GitHub permissions the workflow needs in `[run.integrations.github.permissions]`. On this version, `local` shell command stages strip `GITHUB_TOKEN` even when explicitly supplied. ACP stages receive the scoped installation token at process launch. Use an ACP stage for authenticated Git operations and invoke Nix tools by absolute path (for example `/opt/fabro-runner/bin/jj`), since the login shell may reset `PATH`. A VM ACP smoke test verified a private read in `brainpodnl` and a temporary branch push, exact SHA, and deletion in `brainhivenl`. No default branch was modified.

## Factory Next cutover

Copy the Factory Next sources, prompts, manifest and Nix files along with this deployment directory. From that checkout on the VM run `sudo bash deploy/thalassa/fabro/install-factory-next.sh`. It installs the pinned workflow bundle and SSH helper. The helper submits runs to Fabro's loopback API and serves only named plan and revision artifacts to the dev host over SSH. It keeps an isolated worktree per run, including unpushed commits from the submitted Git bundle.

Run `sudo -u fabro env HOME=/var/lib/fabro /opt/fabro-runner/bin/codex login --device-auth` on the VM to authorize Codex. The local devenv starts only the viewer. The retired `.devenv/fabro` state has been removed; the separate legacy Factory Next plan store is unaffected.
