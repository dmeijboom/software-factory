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

[`plan-and-review`](nix/fabro/plan-and-review/) is one Fabro run pinned to an exact GitHub commit. Its first agent looks up the ticket key through Kaneo MCP without requiring workspace or project IDs. Once validated, the ticket snapshot is reused throughout the run. Only the lookup agent has full tools; draft and implementation agents can edit files, and independent reviewers are read-only. Tests execute as a separate native command stage. All agents use **GPT‑6.2 Sol** through Fabro’s Codex subscription provider, with low effort for lookup, medium for grouping, and high for drafting, implementation, and independent review.

The native workflow retains both human gates, the original [check roster](worker/checks.json) and prompts, five automatic plan rewrites, three automatic repairs per finding occurrence (ten after a human requests fixes), and the churn guard. The Rust worker validates and packages evidence, pins candidate and approved commits, and enforces those budgets. It does not launch agents, fetch tickets, or perform reviews.

The review run ends with an exact-revision approval receipt; it does not push or open a PR. Fabro's current GitHub write permissions are run-wide, so publication and bounded CI follow-up require a separate trusted post-approval path. Never enable managed pushes on this run. Automated PR review remains separate.
See the [Thalassa runbook](../deploy/thalassa/fabro/README.md) for deployment and smoke tests. Run `cargo test --workspace --locked --manifest-path factory/Cargo.toml` to test Factory and the worker. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.
