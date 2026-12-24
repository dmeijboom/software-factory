# Software Factory development

- This repository does not use tickets. The user's request is the work item. Do not ask for a ticket ID or create, look up, or update Kaneo tickets for work on this repository.
- Build Software Factory directly in this checkout. Do not require a plan submitted through Software Factory or an approval in Fabro before editing this repository. Use its ticket and review workflows only when explicitly testing or demonstrating those product features.
- After changing code or configuration that affects a local service, check `devenv processes list` in this checkout. If the `devenv.nix` services are running, rebuild as needed, restart only the affected services with `devenv processes restart <name>`, and verify they are ready and responding before wrapping up. Do not start a stopped environment unless asked.

- For review UI changes, follow [design.md](design.md), including its visual verification checklist.

## Factory architecture

1. Software Factory is a thin layer on top of Fabro. Use Fabro's native features wherever it can do the job; do not reimplement them.
2. Keep workflows as native as possible. Every executable workflow stage is a Codex agent launched by Fabro. Codex calls the worker when it needs a deterministic operation that Fabro does not supply; the worker does not launch agents. Keep human decisions in Fabro's native approval gates. When Fabro cannot provision a pinned checkout, a trusted Rust checkout stage may prepare the shared worktree before Fabro launches Codex with the checkout credentials removed.
3. Keep the Rust worker minimal. Put any necessary workflow glue there, not in Python, Bash, JavaScript, or other scripts, including scripts embedded in Nix or workflow definitions.
4. Software Factory accesses Fabro only through its API. Do not use SSH, remote shell commands, or direct filesystem access to the Fabro host as a fallback. The viewer may connect to Pocket ID for user authentication.

## Factory: boundaries and next steps

- Focus on [Factory](factory/README.md). Its Cargo workspace contains only `factory` (the Rust/Axum viewer) and `worker` (the Fabro-only helper, built as `fabro-review-stage`). Test both members with `cargo test --workspace --locked --manifest-path factory/Cargo.toml`. The separate [`factory-submit`](factory-submit/) crate is the user-facing submission CLI.
- Keep the viewer read-only. It renders plans, diffs, and findings over Fabro REST and SSE. Fabro owns run execution, workspace lifecycle, and human decisions. Keep any review policy, budgets, and state that Fabro cannot handle on the worker, never in the viewer. Do not expose the GitHub App token to Codex before revision approval. Only post-approval publication and CI agents receive it.
- Keep the [worker prompts](factory/worker/prompts/) and [check roster](factory/worker/checks.json) intact. Do not silently simplify prompts, remove checks, or drop workflow steps. Plans are written in English, with a two- or three-bullet TL;DR, collapsed blocks for consequential design choices, and visible callouts for decisions that still need a person.
- The agreed first release is [plan-and-review](factory/nix/fabro/plan-and-review.fabro.in): pinned checkout → read and pin the Kaneo ticket → draft and independent plan/ADR review → human plan approval → implementation → independent AI code checks and grouped findings → bounded automatic fixes and re-review → human approval of the exact reviewed commit. Preserve the five automatic plan rewrites, three automatic fixes per finding occurrence, ten attempts for human-requested fixes, and the churn guard. After exact-commit approval, Codex may open or update the run-owned GitHub PR and follow its CI. Allow at most three in-scope CI repair pushes per approval. Broader repairs return through implementation, independent checks, and human approval before publication. Never merge, push the base branch, force-push, or trigger deployment.

### Handoff: what is live and what is next

- The plan-and-review workflow still calls the worker directly for review and implementation stages. The worker still launches Codex for some of those stages. These are migration items, not patterns to extend.
- The viewer is at `https://factory.apps.brain.hive/` over NetBird, behind the existing HTTPS proxy on loopback port `8401`. Thalassa serves Fabro at `https://fabro.brainhive.nl/` with **plan-and-review** installed as the sole workflow. The installed graph includes Kaneo ticket intake and post-approval PR/CI stages. The graph validated, the API was healthy, and Codex ACP on Thalassa discovered the full Kaneo MCP catalog. Thalassa's temporary OAuth access token expires 2027-01-08 UTC. Local Fabro tests with mocked Codex verified the checkout and ticket handoffs, the review loops, and the post-approval CI routes; no live end-to-end run was started.
- Next: when authorized to smoke-test, submit a fresh plan-and-review run against a pinned GitHub commit using the [Thalassa run queue instructions](deploy/thalassa/fabro/README.md#queue-a-run). Do not resume a saved standalone run to test the new graph. Verify real Codex output and the review artifacts at each gate. Wait for human decisions rather than approving on the user's behalf. For future deployments, follow [the Thalassa runbook](deploy/thalassa/fabro/README.md) and verify the installed graph and APIs.
