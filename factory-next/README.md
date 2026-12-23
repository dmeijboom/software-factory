# Factory Next

Factory Next is a thin local review layer for [Fabro](https://fabro.sh/). Fabro owns workflow execution and decisions. Factory Next renders immutable plan and code review artifacts owned by the Fabro workflow. It has no database or private artifact store. It does not depend on the legacy Software Factory, its database, or its MCP server.

## Start

Run `devenv up` from this directory or the monorepo root. Either starts only Factory Next and Fabro. The default viewer listens on loopback. A host-specific private listener can be enabled by the enclosing devenv configuration.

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

Open the printed Fabro run URL. Codex inspects the worktree read-only and writes a title and Markdown body to a schema-validated output file. The Rust stage runner publishes it only after Codex succeeds and the draft passes validation; chat and progress output are not part of the plan. Fabro runs an independent Codex review of that exact draft against the ticket and ADRs from the starting Git commit. The reviewer uses Factory's ADR rules and judges whether the plan is ready, needs changes, or needs a human decision.

Actionable findings or a check error send the draft back to Codex for up to five automatic revisions per run. A ready verdict, a human decision request, or an exhausted budget pauses for your review. The Fabro gate shows the plan URL and check feedback; an error is not a pass. Type feedback in the Fabro gate to request another draft, choose **Approve plan** to start implementation, or choose **Reject plan** to stop without approving. Fabro records the rejection as an interview answer and ends the run as failed. Human feedback does not reset the automatic budget.

### Implement and review

Plan approval starts Codex implementation in that worktree. The runner records a local Git commit with Jujutsu and reviews the pinned base-to-head changes with the applicable checks from [checks.json](checks.json), then groups the findings. Reviewers run separately under Codex; legacy Pi profiles and custom checks are not imported.

Each reviewed commit gets an immutable Factory Next revision URL with the plan, diff, file source, and findings. An actionable root cause gets three automatic fix attempts per occurrence, with a churn guard and a 12-round run cap. A clean result, exhausted budget, missing evidence, or check failure pauses for **human code review** in Fabro. Type feedback there to request a new revision. **Approve revision** starts a sandboxed Codex stage that uses `gh` to publish the exact approved commit and open a PR against the repository's default branch. The run reports the PR URL only after checking that the open PR points to the approved commit. **Reject revision** publishes nothing and leaves local commits intact. The workflow never auto-merges.

This PR workflow requires a `github.com` origin and a GitHub App configured on the Fabro server with Contents and Pull requests write access for that repo. The publishing agent uses the App's token, not a developer's `gh` login. Customize its PR instructions (including repository-specific image attachments) in [`prompts/workflows/publish.md`](prompts/workflows/publish.md).

Fabro saves the workflow with each run. After upgrading, start a new `fabro-plan` run from a fresh `devenv shell`; older runs do not pass the check manifest to the runner. Previously published links are still readable if the optional legacy artifact directory is available; it is never written to.

### Configure revision checks

Add a prompt under `prompts/` and an entry in `checks.json`; no Rust changes are needed. Give the check a stable `id` and a `prompt` path relative to `prompts/`. Set either `always: true` to review the whole diff or `paths` to a nonempty list of case-sensitive, repository-relative globs. A path-based check runs only when a changed path matches and receives only matching changed files. For example, `**/*.go` matches Go files at any depth, while `docs/*.md` only matches Markdown files directly under `docs/`.

The Fabro workflow pins the manifest and prompt directory from the trusted Factory Next checkout, not from the revision being reviewed. Invalid manifests and missing check prompts fail the code-review stage. Plan readiness and finding grouping are separate workflow steps and are not configured here.

## Boundaries

- Fabro runs `factory-next workflow` stages using the existing Rust binary. The runner invokes Codex CLI and returns the stage result to Fabro over ACP. No MCP registration, Python workflow adapter, or extra binary is required. Fabro still owns workflow routing and human approval.
- The workflow writes plans and Git-backed review snapshots under `$FABRO_HOME/plan-handoffs/{plans,revisions}` (by default under `.devenv/fabro`). These are workflow-managed files, not Fabro's native artifact API. Factory Next reads those files to render `/plans/{id}` and `/revisions/{id}`; it does not persist workflow state, approve changes, or write Git commits.
- Fabro and Factory Next currently run on the same host. The viewer listens on port 8411. If NetBird is configured, anyone on that private network with an unlisted link can open the rendered page. Keep links private.

## Bundled assets

Mermaid, highlight.js, and Inter are bundled locally. Their license notices are in `src/assets/`.
