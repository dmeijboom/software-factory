# Factory Next

Factory Next is a thin local review layer for [Fabro](https://fabro.sh/). Fabro owns workflow execution and decisions. Factory Next renders immutable plan and code review artifacts owned by the Fabro workflow. It has no database or private artifact store. It does not depend on the legacy Software Factory, its database, or its MCP server.

## Start

Run `devenv up` from this directory or the monorepo root. It starts only the Factory Next viewer; workflow execution uses [Fabro on Thalassa](https://fabro.brainhive.nl/). The viewer uses its existing loopback or private NetBird listener and reads remote artifacts over SSH on demand. The old local Fabro data was removed; the separate legacy Factory Next plan store is unaffected.

The `fabro-plan` and `fabro-codex` commands require SSH access to the VM from the configured dev host and an authenticated Codex session for the VM's `fabro` user. They send the current Git commit and its history, including unpushed commits, to a dedicated VM worktree. Commit any worktree changes first. The current workflow requires a GitHub origin. The local worktree is not modified.

Build or test without devenv with `cargo build --locked` or `cargo test --locked` from this directory.

### Run a Codex task

```sh
cd /path/to/your/task-worktree
fabro-codex "Fix the duplicate notification and run the relevant tests"
```

This submits the [Codex workflow](nix/fabro/codex.fabro.in) and prints the remote run URL and VM worktree path. This standalone workflow leaves changes uncommitted in that worktree; it does not push or open a PR. Use `fabro-plan` for the reviewed publishing flow.

### Preview a plan directly from Fabro

Run `fabro-plan-preview /path/to/ticket.md` from a clean GitHub worktree. This separate, plan-only workflow runs one direct Codex ACP stage, validates its `review-evidence/plan.json` file, then pauses for approval in Fabro. It does not implement, push, or open a PR. Open the printed Factory Next preview URL once the artifact is captured. The viewer fetches the exact Fabro stage artifact and parses its versioned `schema_version`, `title`, and `markdown` fields. Missing artifacts are not displayed, and ambiguous or invalid artifacts are rejected.

The viewer uses the server-side Fabro token file `.devenv/state/factory-next/fabro-api-token` (mode `0600`). It never sends that token to the browser. The existing plan-to-PR workflow and its legacy artifact transport are unchanged.

### Plan a ticket with human review

In a devenv shell, save the ticket title, description, constraints, and acceptance criteria as a Markdown brief. It can be copied from Kaneo; Fabro does not fetch or update the ticket. From a clean worktree for the ticket, run (save the brief outside the worktree):

```sh
fabro-plan /path/to/ticket.md
```

Open the printed Fabro run URL. Codex inspects the worktree read-only and writes a title and Markdown body to a schema-validated output file. The Rust stage runner publishes it only after Codex succeeds and the draft passes validation; chat and progress output are not part of the plan. Fabro runs an independent Codex review of that exact draft against the ticket and ADRs from the starting Git commit. The reviewer uses Factory's ADR rules and judges whether the plan is ready, needs changes, or needs a human decision.

Actionable findings or a check error send the draft back to Codex for up to five automatic revisions per run. A ready verdict, a human decision request, or an exhausted budget pauses for your review. The Fabro gate shows the plan URL and check feedback; an error is not a pass. Type feedback in the Fabro gate to request another draft, choose **Approve plan** to start implementation, or choose **Reject plan** to stop without approving. Fabro records the rejection as an interview answer and ends the run as failed. Human feedback does not reset the automatic budget.

### Implement and review

Plan approval starts Codex implementation in the VM worktree. The runner records a plain Git commit and reviews the pinned base-to-head changes with the applicable checks from [checks.json](checks.json), then groups the findings. Reviewers run separately under Codex; legacy Pi profiles and custom checks are not imported.

Each reviewed commit gets an immutable Factory Next revision URL with the plan, diff, file source, and findings. An actionable root cause gets three automatic fix attempts per occurrence, with a churn guard and a 12-round run cap. A clean result, exhausted budget, missing evidence, or check failure pauses for **human code review** in Fabro. Type feedback there to request a new revision. **Approve revision** starts a sandboxed Codex stage that uses `gh` to publish the exact approved commit and open a PR against the repository's default branch. The run reports the PR URL only after checking that the open PR points to the approved commit. **Reject revision** publishes nothing and leaves local commits intact. The workflow never auto-merges.

This PR workflow requires a `github.com` origin and a GitHub App configured on the Fabro server with Contents and Pull requests write access for that repo. The publishing agent uses the App's token, not a developer's `gh` login. Customize its PR instructions (including repository-specific image attachments) in [`prompts/workflows/publish.md`](prompts/workflows/publish.md).

Fabro saves the workflow with each run. After upgrading, start a new `fabro-plan` run from a fresh `devenv shell`; older runs do not pass the check manifest to the runner. Previously published links are still readable if the optional legacy artifact directory is available; it is never written to.

### Configure revision checks

Add a prompt under `prompts/` and an entry in `checks.json`; no Rust changes are needed. Give the check a stable `id` and a `prompt` path relative to `prompts/`. Set either `always: true` to review the whole diff or `paths` to a nonempty list of case-sensitive, repository-relative globs. A path-based check runs only when a changed path matches and receives only matching changed files. For example, `**/*.go` matches Go files at any depth, while `docs/*.md` only matches Markdown files directly under `docs/`.

The Fabro workflow pins the manifest and prompt directory from the trusted Factory Next checkout, not from the revision being reviewed. Invalid manifests and missing check prompts fail the code-review stage. Plan readiness and finding grouping are separate workflow steps and are not configured here.

## Boundaries

- The **stage runner** is the `factory-next workflow <stage>` subcommand in [`src/workflow/mod.rs`](src/workflow/mod.rs), not a daemon. A graph node starts a fresh process in the VM checkout. It accepts a prompt over Agent Client Protocol (ACP), runs Codex or reads Git state, and returns validated results and context updates over the same connection. It also writes the review snapshots and records the exact candidate commit. Fabro chooses which node runs next and records human approvals; the stage runner does neither.
- The workflow writes plans and revision snapshots under the VM's `/var/lib/fabro/plan-handoffs/{plans,revisions}`. Factory Next reads those files through the SSH artifact reader; it does not approve changes or write Git commits.
- The VM uses Fabro's local execution provider. This is not a host security boundary; run only trusted workflows and repositories. The viewer stays private on port 8411. If NetBird is configured, keep review links private.

## Bundled assets

Mermaid, highlight.js, and Inter are bundled locally. Their license notices are in `src/assets/`.
