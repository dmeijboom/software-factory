# Factory Next

Factory Next is a thin local review layer for [Fabro](https://fabro.sh/). Fabro owns workflow execution and decisions. Factory Next stores and renders immutable plan drafts and code review snapshots. It does not depend on the legacy Software Factory, its database, or its MCP server.

## Start

Run `devenv up` from this directory or the monorepo root. Either starts only Factory Next and Fabro. The default UI and API listen on loopback. A host-specific private listener can be enabled by the enclosing devenv configuration.

Build or test without devenv with `cargo build --locked` or `cargo test --locked` from this directory.

## Run Fabro locally with Codex

`devenv up` starts Fabro alongside Factory Next. To start only Fabro in the background, run `devenv processes start fabro`. Run history, server settings, and automatically generated local credentials live under `.devenv/fabro`; nothing needs to be configured manually.

Open `http://127.0.0.1:8410` on the same host, or use the private hostname configured by the enclosing devenv module. The Fabro CLI is signed in automatically. To sign in to the browser on first use, run `fabro-token` from `devenv shell` and paste the token into the login page.

In `devenv shell`, sign in to Codex once if `codex login status` says you are not logged in. Fabro uses the same user's saved Codex login; it doesn't need its own OpenAI provider configuration. Then run a task from a dedicated Git worktree:

```sh
cd /path/to/your/task-worktree
fabro-codex "Fix the duplicate notification and run the relevant tests"
```

This runs the [local Codex workflow](nix/fabro/codex.fabro.in) directly in that worktree. Review the uncommitted changes when it finishes. The workflow does not create checkpoint branches or publish a PR. Fabro's local execution mode is not a host security boundary; run only trusted workflows and repositories.

If a process manager started before Fabro was added is still running, use `devenv shell -- fabro-local` to start Fabro in the foreground without interrupting Factory. Stop it with Ctrl+C before starting a new process manager that includes Fabro.

### Plan a ticket with human review

In a devenv shell, save the ticket title, description, constraints, and acceptance criteria as a Markdown brief. It can be copied from Kaneo; Fabro does not fetch or update the ticket. From a clean, dedicated colocated Jujutsu worktree for the ticket, run (save the brief outside the worktree):

```sh
fabro-plan /path/to/ticket.md
```

Open the printed Fabro run URL. Codex inspects the worktree read-only and submits a title and Markdown body through the `submit_plan_draft` tool. Factory Next saves the submitted draft only after the agent turn succeeds; chat and progress output are not part of the plan. Fabro runs an independent Codex review of that exact draft against the ticket and ADRs from the starting Git commit. The reviewer uses Factory's ADR rules and judges whether the plan is ready, needs changes, or needs a human decision.

Actionable findings or a check error send the draft back to Codex for up to five automatic revisions per run. A ready verdict, a human decision request, or an exhausted budget pauses for your review. The Fabro gate shows the plan URL and check feedback; an error is not a pass. Type feedback in the Fabro gate to request another draft, choose **Approve plan** to start implementation, or choose **Reject plan** to stop without approving. Fabro records the rejection as an interview answer and ends the run as failed. Human feedback does not reset the automatic budget.

### Implement and review

Plan approval starts Codex implementation in that worktree. The runner records a local Git commit with Jujutsu and reviews the pinned base-to-head changes with the original built-in checks, including plan alignment, applicable language/framework checks, and the grouping prompt. Reviewers run separately under Codex; legacy Pi profiles and custom checks are not imported.

Each reviewed commit gets an immutable Factory Next revision URL with the plan, diff, file source, and findings. An actionable root cause gets three automatic fix attempts per occurrence, with a churn guard and a 12-round run cap. A clean result, exhausted budget, missing evidence, or check failure pauses for **human code review** in Fabro. Type feedback there to request a new revision; **Approve revision** verifies the exact Git head and ends the run. **Reject revision** ends the run without approval and leaves local commits intact. Nothing is pushed, published as a PR, or edited through the viewer.

Fabro saves the workflow with each run. After updating the workflow, open a fresh `devenv shell` and start a new `fabro-plan` run; retrying an older run reuses its saved workflow.

`devenv up` starts Factory Next on port 8411. For an already-running process manager that doesn't know about it, run `devenv tasks run factory-next:build` in a devenv shell and then `factory-next-local`. Publishing and raw draft access are loopback-only. When a private NetBird listener is configured, rendered pages are accessible to anyone on that private network who has their unlisted link. Keep links private. Plan drafts and revision snapshots are stored in `.devenv/state/factory-next/plans` and its `revisions` subdirectory. The current publishing adapter requires Fabro and Factory Next to run on the same host.

## Boundaries

- The same Rust binary owns both the MCP submission tool (`factory-next submit-tool`) and the HTTP API. The Python ACP bridge wires the tool into Codex and forwards the staged draft to Axum only after a successful turn.
- `POST /api/plans` accepts a JSON `title` and `markdown` and returns the viewer URL as plain text with status `201`. Publishing and raw draft access are served on loopback only.
- `GET /plans/{id}` renders the stored draft. `GET /revisions/{id}` renders a bounded, stored diff and source snapshot for an exact commit. There is no listing, edit, or approval endpoint. A viewer URL is an unlisted access link, not an authenticated user session; keep it private.

## Bundled assets

Mermaid, highlight.js, and Inter are bundled locally. Their license notices are in `src/assets/`.
