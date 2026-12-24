# Factory

Factory is a Rust/Axum web app for the Fabro command room and review artifacts. Fabro owns workflow execution, artifact storage, and approvals. Factory talks to Fabro over HTTPS and forwards human plan decisions to Fabro’s native approval gate. It has no database, Python runtime, SSH flow, or task launcher.

## Start the web app

Run `devenv up` from the repository root or `factory/`. The web app listens on `127.0.0.1:8401`, behind the existing private HTTPS proxy for [factory.apps.brain.hive](https://factory.apps.brain.hive/). The proxy must preserve the browser's `Host` header and allow streaming responses. The browser must trust the proxy certificate.

Factory reads the existing Pocket ID settings from `~/.config/software-factory/factory.toml`, or `FACTORY_CONFIG` if set:

```toml
[web.oidc]
issuer = "https://your-pocket-id-host"
client_id = "your-public-client-id"
public_url = "https://factory.apps.brain.hive"
```

Register `https://factory.apps.brain.hive/auth/callback` on the Pocket ID public client, with access restricted to the intended users or groups. Login uses authorization code flow with S256 PKCE. Sessions are held in memory and cleared on restart.

Put the Fabro dev token in `.devenv/state/factory/fabro-api-token` (mode `0600`) or set `FABRO_TOKEN_FILE` to its path. `FABRO_ORIGIN` defaults to `https://fabro.brainhive.nl`. The token never reaches the browser.

## Command Room

The room loads recent runs from Fabro's REST API, then listens to Fabro's global SSE endpoint for changes. Factory forwards only refresh signals to the browser. The room also refreshes periodically while the stream reconnects. Select a run to see its available **View plan** and **View code** links. Review and download routes require a Pocket ID session. Anyone granted access to the Factory Pocket ID client can submit a plan decision; restrict that client to authorized reviewers. Fabro records the answer under the configured dev token.

Fabro captures the reviewed plan in `review-evidence/plan.json`. For code review, it captures the pinned base and candidate commit IDs in `revision.json` and their Git patch, including binary changes, in `revision.diff`. The Rust worker fails rather than truncating a patch over 8 MiB. The revision metadata and patch come from the same Fabro stage attempt.

### Plan and review a change

[`plan-and-review.toml`](nix/fabro/plan-and-review.toml) is the workflow for taking a task through planning and code review.

1. Fabro runs the Rust checkout stage, then launches Codex to read the exact ticket using Kaneo MCP. The worker validates and pins the ticket snapshot before Codex drafts a plan in the same worktree. A separate stage reviews it against the pinned ticket and ADRs. Actionable findings or check errors return to drafting at most five times without checking out again or re-fetching the ticket. Human plan feedback does not replenish that budget.
2. On the plan page, **Approve plan** starts implementation. **Reject plan** requires feedback and sends the plan back to drafting via Fabro’s freeform answer. Actions only appear while the plan gate is pending. A Fabro stage adapter commits the result in the run workspace and runs each applicable review prompt in its own read-only Codex session against the pinned base and head. It groups findings by root cause. Fabro captures the plan, diff, and findings for Factory to display.
3. An actionable occurrence gets three automatic fix attempts. A verified recurrence starts a new occurrence. The churn guard pauses after three consecutive automatic revisions dominated by new findings. Check errors, incomplete evidence, no progress, or exhausted attempts go to human review instead of being reported as a pass. At the Fabro gate, **Fix all actionable findings** grants ten attempts per current occurrence, including the first response to that request; freeform feedback also goes back to implementation without granting a new budget.
4. **Approve exact revision** records the precise reviewed commit in Fabro. A separate Codex agent then pushes just that commit to the run-owned `factory/<run-id>` branch and opens or updates the GitHub PR. A rejection stops the run without publishing the rejected commit.
5. A second agent watches PR checks at the exact head SHA and may push up to three locally verified, in-scope fixes. A broader or uncertain fix goes back through implementation, independent review, and a new human approval before it is pushed to the same PR. Missing, stale, or unresolved checks are not green. The workflow never merges, force-pushes, or triggers a deployment. Code review decisions still use Fabro directly.

The workflow pins Codex to [GPT-6.2 Sol](worker/src/codex-model.txt). Plan drafting and independent plan review use **medium** reasoning; implementation, code review, rework, and CI repair use **high**; ticket lookup and PR publication use **low**. Deterministic checkout, validation, and routing steps do not run a model. Fabro’s built-in model label is not the model used by the Codex processes.

The worker owns the [check roster](worker/checks.json), [review prompts](worker/prompts/checks/), and [workflow prompts](worker/prompts/workflows/).

The [Fabro worker](worker/) is a separate Rust crate alongside the viewer. The root flake packages it as `fabro-review-stage`. It is not a user-facing command. It keeps checkout-local review state under Git metadata and publishes immutable stage artifacts through Fabro; the Factory package does not include it. Individual finding selections are outside this first pass.

### Plan checkout on the Local Fabro runner

Use `/skill:factory-submit <ticket> <owner/repo> <ref>` in Pi or `factory submit --ticket <ticket> --repo <owner/repo> --ref <ref>` from the [release package](../deploy/thalassa/fabro/README.md#queue-a-run). The submitter supplies **GitHub repo + Git ref + Kaneo ticket ID**. Resolve the branch, tag, or commit to its exact 40-character commit SHA before submission. With the Fabro 0.254.0 manifest API, submit a unique `run_id` and set `cwd` to `$FABRO_HOME/workspaces/<run_id>` (`/var/lib/fabro/workspaces/<run_id>` on Thalassa). In the workflow TOML, set `run.environment.env.FACTORY_GIT_URL` to the clean HTTPS origin, `FACTORY_GIT_SHA` to the resolved SHA, `FACTORY_GIT_REF` to the canonical branch ref (`refs/heads/...`), tag ref (`refs/tags/...`), or full commit SHA supplied by the user, and `FACTORY_TICKET_ID` to the exact ticket ID. Set the manifest goal to the same ticket ID, not a freeform brief. The manifest's `git.origin_url` and `git.sha` must match the checkout inputs so Fabro can scope its GitHub App token. Pass these as data, not shell arguments.

Fabro checks out the pinned commit, then launches Codex ACP without the checkout credentials. Find Ticket writes `review-evidence/ticket.json` with the ticket ID, title, and description. A missing, ambiguous, or mismatched ticket stops the run before drafting. Planning and independent review use the same validated snapshot.

### Kaneo MCP on the runner

Configure `mcp_servers.factory_kaneo` in the Codex account's host-local configuration. Set `url` to the Kaneo Streamable HTTP endpoint, `enabled = false`, and `required = true`. Authenticate that Codex account using an approved host-local OAuth or secret configuration. Find Ticket enables the full Kaneo MCP catalog for its Codex session only; its prompt still directs it to look up the exact ticket without making changes. Fabro 0.254.0 does not forward `[run.agent.mcps]` to ACP, and records manifest values in `run.created`; never put real credentials in the manifest or generated workflow.

Fabro owns resume and checkpoint state. If the checkout disappears, the run's adjacent checkout marker prevents a silent re-clone. Use a new run ID and workspace to start fresh.

### GitHub publication and CI

The Fabro GitHub App must be installed on the repo with `contents` and `pull_requests` write access and `actions`, `checks`, and `statuses` read access. The worker uses the run token for checkout reads; pre-approval Codex stages do not receive it. The PR and CI agents use the App token from their execution environment, not a personal login or a manifest secret. Enable GitHub Actions for the run-owned PR branch and protect the repository's base branches.

A branch ref targets that branch. A tag or commit targets the default branch only if the pinned base is on it. If the base or run branch can't be verified, the workflow stops rather than publishing to a different branch. CI follows the checks that run on the PR; post-merge deployment is out of scope.

Run `cargo test --workspace --locked` from this directory to test the `factory` and `worker` crates. They share one lockfile. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.
