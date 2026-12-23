# Factory Next

Factory Next is a Rust/Axum web app for the Fabro command room and review artifacts. Fabro owns workflow execution, artifact storage, and approvals. Factory Next is read-only and talks to Fabro over HTTPS. It has no database, Python runtime, SSH flow, or task launcher.

## Start the web app

Run `devenv up` from the repository root or `factory-next/`. The web app listens on `127.0.0.1:8401`, behind the existing private HTTPS proxy for [factory.apps.brain.hive](https://factory.apps.brain.hive/). The proxy must preserve the browser's `Host` header and allow streaming responses. The browser must trust the proxy certificate.

Factory Next reads the existing Pocket ID settings from `~/.config/software-factory/factory.toml`, or `FACTORY_NEXT_CONFIG` if set:

```toml
[web.oidc]
issuer = "https://your-pocket-id-host"
client_id = "your-public-client-id"
public_url = "https://factory.apps.brain.hive"
```

Register `https://factory.apps.brain.hive/auth/callback` on the Pocket ID public client, with access restricted to the intended users or groups. Login uses authorization code flow with S256 PKCE. Sessions are held in memory and cleared on restart.

Put the Fabro dev token in `.devenv/state/factory-next/fabro-api-token` (mode `0600`) or set `FABRO_TOKEN_FILE` to its path. `FABRO_ORIGIN` defaults to `https://fabro.brainhive.nl`. The token never reaches the browser.

## Command Room

The room loads recent runs from Fabro's REST API, then listens to Fabro's global SSE endpoint for changes. Factory Next forwards only refresh signals to the browser. The room also refreshes periodically while the stream reconnects. Select a run to see its available **View plan** and **View code** links. Review and download routes require a Pocket ID session; approvals stay in Fabro.

The [plan workflow](nix/fabro/plan-preview.fabro.in) uses Codex ACP and captures `review-evidence/plan.json`. The [code-review workflow](nix/fabro/code-review.toml) compares the checked-out commit with its merge base against `origin/HEAD`. It captures the exact base and head commit IDs in `revision.json` and the complete Git patch, including binary changes, in `revision.diff`. The Rust worker captures the patch with Git and fails rather than truncating it over 8 MiB. Both artifacts must come from the same Fabro stage attempt.

### Plan and review a change

Use [`plan-and-review.toml`](nix/fabro/plan-and-review.toml) for the full review flow. The `plan-preview` workflow remains available for planning only.

1. Fabro runs the Rust checkout stage, launches Codex directly to draft the plan in that same worktree, and runs a separate independent plan/ADR review. Actionable findings or check errors return to drafting (not checkout) at most five times before human review. Human plan feedback does not replenish that budget.
2. Human plan approval starts implementation. A Fabro stage adapter commits the result in the run workspace and runs each applicable review prompt in its own read-only Codex session against the pinned base and head. It reuses the original Factory prompts and groups findings by root cause. Fabro captures the plan, diff, and findings for Factory Next to display.
3. An actionable occurrence gets three automatic fix attempts. A verified recurrence starts a new occurrence. The churn guard pauses after three consecutive automatic revisions dominated by new findings. Check errors, incomplete evidence, no progress, or exhausted attempts go to human review instead of being reported as a pass. At the Fabro gate, **Fix all actionable findings** grants ten attempts per current occurrence, including the first response to that request; freeform feedback also goes back to implementation without granting a new budget.
4. **Approve exact revision** records the precise reviewed commit in Fabro. It does not push, open a PR, or start CI/CD. Rejection stops the run. The web app never starts an agent, enforces a budget, or writes workflow state.

The worker owns the [check roster](worker/checks.json), [review prompts](worker/prompts/checks/), and [workflow prompts](worker/prompts/workflows/). The review prompts carry over the original Factory wording; Factory Next does not read prompt files from the original application.

The [Fabro worker](worker/) is a separate Rust crate alongside the viewer. The root flake packages it as `fabro-review-stage`. It is not a user-facing command. It keeps checkout-local review state under Git metadata and publishes immutable stage artifacts through Fabro; the Factory Next package does not include it. Repository-specific legacy Pi overrides, individual finding selections, and publication/CI are outside this first pass.

### Plan checkout on the Local Fabro runner

For either planning workflow with the Fabro 0.254.0 manifest API, submit a unique `run_id` and set `cwd` to `/var/lib/fabro/workspaces/<run_id>` (`$FABRO_HOME/workspaces/<run_id>`). In the bundled workflow TOML, set `run.environment.env.FACTORY_GIT_URL` to the clean GitHub HTTPS origin and `run.environment.env.FACTORY_GIT_SHA` to the exact 40-character commit. The manifest's `git.origin_url` and `git.sha` must describe the same repository and commit so Fabro can scope its GitHub App token. Pass these as TOML string values, not substitutions into shell commands.

Fabro runs checkout as its own trusted Rust stage. It clones into the new workspace and checks out that exact commit, or verifies a surviving checkout without changing it. The next stage launches Codex ACP directly in the same worktree with the checkout credentials removed. Plan Preview validates its plan artifact before the human gate; Plan and Review validates and independently reviews the draft before publishing the plan and findings.

Fabro owns resume and checkpoint state. If the checkout disappears, the run's adjacent checkout marker prevents a silent re-clone. Use a new run ID and workspace to start fresh. Neither planning workflow pushes a branch or opens a PR.

Run `cargo test --workspace --locked` from this directory to test the `factory-next` and `worker` crates. They share one lockfile; the original `factory/` crate is outside this workspace. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.
