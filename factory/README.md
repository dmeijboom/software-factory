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

The viewer renders plan and revision evidence from Fabro. A reviewed plan uses `review-evidence/plan.json`. Code evidence pairs `revision.json`, which identifies the pinned base and reviewed commit, with `revision.diff` from the same attempt. An oversized patch must fail rather than be truncated and presented as complete.

## Workflows

[`plan-and-review/intake`](nix/fabro/plan-and-review/intake/) is an internal workflow version, not a workflow users need to launch separately. `factory submit` runs it first with the scoped `factory-kaneo` MCP connection. Only after lookup and snapshot validation succeed does the submitter create the pinned review run. It copies one validated `review-evidence/ticket.json` into the run inputs. The receiving workflow starts with the Rust worker's `import-ticket-snapshot` command, which validates the exact ticket and checkout SHA before materializing the snapshot for all subsequent stages. It does not configure Kaneo MCP or re-fetch the ticket.

There is no full `plan-and-review` or PR-review workflow registered for production yet. The future `plan-and-review` must:

1. Use a `RunIntent` pinned to a GitHub commit, draft a plan from the validated ticket, and review it independently against the ticket and ADRs. Allow at most five automatic plan rewrites, without re-fetching the ticket or resetting the budget on human feedback. Wait for human plan approval before implementation.
2. Run the existing [check roster](worker/checks.json) and [review prompts](worker/prompts/checks/) independently against the pinned base and exact candidate commit. Group findings by root cause. Allow three automatic fixes per actionable occurrence and ten attempts per occurrence when a human requests fixes. A verified recurrence starts a new occurrence. Pause after three consecutive automatic revisions dominated by new findings. Check errors, incomplete evidence, no progress, or exhausted attempts require human review rather than a pass.
3. Wait for human approval of the exact reviewed commit before granting GitHub write access. Publish only that commit to the run-owned PR branch. A rejection must not publish the rejected revision.
4. Check CI at the exact PR head and allow up to three locally verified, in-scope repair pushes per approval. Broader repairs return through implementation, independent review, and a fresh approval. Missing, stale, and unresolved checks are not green. Never push the base branch, force-push, merge, or deploy.

Use Fabro's native agents on the Codex subscription, pinned to **GPT‑6.2 Sol**. The [workflow prompts](worker/prompts/workflows/) remain the policy reference. The Rust worker, packaged as `fabro-review-stage`, currently only validates the ticket artifact. The viewer stays out of workflow execution and policy.

See the [Thalassa runbook](../deploy/thalassa/fabro/README.md) for deployment and smoke tests. Run `cargo test --workspace --locked --manifest-path factory/Cargo.toml` to test Factory and the worker. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.
