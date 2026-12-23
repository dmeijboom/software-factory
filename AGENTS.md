# Software Factory development

- This repository does not use tickets. The user's request is the work item. Do not ask for a ticket ID or create, look up, or update Kaneo tickets for work on this repository.
- Build Software Factory directly in this checkout. Do not require a plan submitted through Software Factory or an approval from its MCP server before editing this repository. Use its ticket and review workflows only when explicitly testing or demonstrating those product features.
- After changing code or configuration that affects a local service, check `devenv processes list` in this checkout. If the `devenv.nix` services are running, rebuild as needed, restart only the affected services with `devenv processes restart <name>`, and verify they are ready and responding before wrapping up. Do not start a stopped environment unless asked.

- For review UI changes, follow [design.md](design.md), including its visual verification checklist.

## Factory architecture

1. Factory and Factory Next are thin layers on top of Fabro. Use Fabro's native features wherever it can do the job; do not reimplement them.
2. Keep workflows as native as possible. Every executable workflow stage is a Codex agent launched by Fabro. Codex calls the worker when it needs a deterministic operation that Fabro does not supply; the worker does not launch agents. Keep human decisions in Fabro's native approval gates. When Fabro cannot provision a pinned checkout, a trusted Rust checkout stage may prepare the shared worktree before Fabro launches Codex with the checkout credentials removed.
3. Keep the Rust worker minimal. Put any necessary workflow glue there, not in Python, Bash, JavaScript, or other scripts, including scripts embedded in Nix or workflow definitions.
4. Factory and Factory Next access Fabro only through its API. Do not use SSH, remote shell commands, or direct filesystem access to the Fabro host as a fallback. The viewer may connect to Pocket ID for user authentication.

## Factory Next: boundaries and next steps

- Focus on [Factory Next](factory-next/README.md). Its Cargo workspace contains only `factory-next` (the Rust/Axum viewer) and `worker` (the Fabro-only helper, built as `fabro-review-stage`). The original `factory/` crate is outside the workspace. Test both members with `cargo test --workspace --locked --manifest-path factory-next/Cargo.toml`.
- Keep the viewer read-only. It renders plans, diffs, and findings over Fabro REST and SSE. Fabro owns run execution, workspace lifecycle, and human decisions. Keep any review policy, budgets, and state that Fabro cannot handle on the worker, never in the viewer. Do not expose checkout credentials to Codex.
- Keep the [worker prompts](factory-next/worker/prompts/) and [check roster](factory-next/worker/checks.json) faithful to the original Factory. Do not silently simplify prompts, remove checks, or drop workflow steps. Plans are written in English, with a two- or three-bullet TL;DR, collapsed blocks for consequential design choices, and visible callouts for decisions that still need a person.
- The agreed first release is [plan-and-review](factory-next/nix/fabro/plan-and-review.fabro.in): pinned checkout → draft and independent plan/ADR review → human plan approval → implementation → independent AI code checks and grouped findings → bounded automatic fixes and re-review → human approval of the exact reviewed commit. Preserve the five automatic plan rewrites, three automatic fixes per finding occurrence, ten attempts for human-requested fixes, and the churn guard. Stop at approval: no push, PR, publication, or CI/CD follow-up in this pass.

### Handoff: what is live and what is next

- The workflows still call the worker directly for plan validation, standalone diff capture, and full review stages. The full workflow's worker still launches Codex for some stages. These are migration items, not patterns to extend.
- As last verified, the viewer is at `https://factory.apps.brain.hive/` over NetBird, behind the existing HTTPS proxy on loopback port `8401`. Fabro on Thalassa is at `https://fabro.brainhive.nl/`. Thalassa has the checkout-enabled **plan-preview** workflow with the restored prompt. The full **plan-and-review** workflow is in this repo but has **not** been installed there. Local Fabro tests with mocked Codex responses verified the review and fix loops, budget exhaustion, and rejection of approval if HEAD moved.
- Next: confirm the live bundle before acting. When deployment is requested, build and install the full workflow using [the Thalassa runbook](deploy/thalassa/fabro/README.md), validate the installed graph, and verify both APIs are healthy. Then, when authorized to run a smoke test, submit a fresh run against a pinned GitHub commit using the [Local Fabro manifest requirements](factory-next/README.md#plan-checkout-on-the-local-fabro-runner). GPD-11 in `brainhivenl/blogfront` was the previous plan-only test; do not assume its saved run uses the new workflow. Verify real Codex output and the review artifacts at each gate. Wait for human decisions rather than approving on the user's behalf. Report what actually ran and what remains unverified.
