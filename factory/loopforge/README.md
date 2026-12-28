# Brainhive Plan and Review

See [Fabro vs. LoopForge](fabro-comparison.md) for workflow differences and API access instructions. [Full review](#full-review-workflow) is published as v5 of **Brainhive Plan and Review**. The v4 model and workflow details below are retained for existing runs.

[The v4 catalog snapshot](brainhive-plan-and-review.json) defines the original shared workflow, its five Codex roles, the shared native sandbox, and Brainpod's Kaneo MCP binding. `Brainhive Workflows` owns these definitions; application projects reuse the same workflow ID, not copies. The native sandbox uses Bubblewrap on `dev-01`. Configure Codex **Account login** on the runner. Under **Execution machines → Shared projects**, grant the pilot project access to `dev-01`, then set it as that project's default execution machine. For another user's run, check their runner and model authorization separately.

Enter one exact Kaneo ticket key (for example `BRA-42`) and any operator clarifications into the run input. Select a single repository in the consuming project. Intake snapshots the ticket and complete comment thread; missing credentials, ambiguous keys, and incomplete thread reads stop the run before planning. The planner records the run checkout's base SHA and flags discrepancies if a different expected SHA was supplied. This is not Fabro's pre-dispatch SHA pinning.

| Stage | Output / decision |
| --- | --- |
| Look up Kaneo ticket | `kaneo-ticket.md` |
| Draft plan | `plan.md` |
| Independently review plan | `plan-review.md`; send fixable findings back to the planner, or pause for answers |
| Human plan approval | Approve a ready plan or send it back with feedback |
| Implement and test | Local commit, `candidate.md`, `candidate.patch` |
| Independently verify and review | `code-review.md`; send reproducible defects back to the implementer, or pause for blocked verification |
| Human code approval | Approve a verified candidate for publication or send it back for fixes |
| Publish draft PR and watch CI | Draft PR link and CI result in `github-delivery.md` |

Use LoopForge's native approval and rejection controls. The gates are for project owners and maintainers (platform admins retain their built-in override). Cancel to stop a run rather than send it back for rework. The reviewer works in a separate checkout by instruction, not a separately permissioned worker; exact-SHA consistency is checked by the reviewer and approver, not mechanically enforced. The delivery step does not change whatever GitHub access agents already have for checkout.

The reviewers use LoopForge's native `rework` result to send actionable findings upstream; the reviewer runs again after each repair. The automatic loop allows three send-backs to each target, then waits for a person. For an unanswered question, send the plan back with the answer. For a runner or dependency problem, fix the environment and retry the reviewer. Don't approve a blocked review to resume it. There is no external worker or automatic findings grouping. Existing Fabro runs are not migrated. Download private patch and review reports from LoopForge before its retention window expires.

## GitHub delivery

The bundle requires a LoopForge server build with the native `github-delivery` node. The server reuses the consuming project's owner's existing GitHub connection after approval. No additional project token is needed. The connection must be able to push to the repository, open PRs, and read checks and commit statuses. GitHub may require extra permission to publish changes to Actions workflow files.

After code approval, LoopForge applies the saved patch to the selected base branch in a temporary Git repository, pushes a `loopforge/run-*` branch, and opens a draft PR. It stops if the patch no longer applies. No change means no PR. The server watches the PR head for up to an hour, with five minutes for checks to appear. It reports the first failure without pushing a fix or marking the draft ready. Retrying delivery reuses an existing PR rather than opening a duplicate. Keep deployment triggers off the run branch namespace.

## Kaneo setup

Install the Brainpod `mcpServers[]` entry via `PUT /api/mcp-servers` as a project-scoped asset. The shared intake role resolves the `brainhive-kaneo-read` alias in the run's project. Other projects need their own binding with that alias and a separate credential; don't point them at Brainpod's asset ID. Only the intake role needs Kaneo tools for ticket lookup. A write-capable credential is acceptable for this pilot; prefer one restricted to the matching project. The intake prompt only asks for reads, but it does not restrict what the credential can do.

Set the `Authorization: Bearer …` header on the authenticated project MCP asset when installing it; the credential is not part of this bundle. LoopForge masks the header in catalog responses. Do not put it in Git, a prompt, or the runner's service environment: native jobs inherit runner environment variables even when they do not have the MCP binding. Rotate the header using `POST /api/mcp-servers/import`, preserving the project's asset ID and alias. The pilot uses a temporary Kaneo OAuth token expiring January 8, 2027 UTC. Before enabling intake on the published LOOP, smoke-test lookup, comment retrieval, and a missing key that must not reach planning.

## First import

Evaluate `full-review.nix` and use the authenticated LoopForge REST API as the owner of the catalog project. If this is a fresh installation, import `project` via `POST /api/projects` with the intended operator's LoopForge user ID as `ownerId` and `sandbox` via `PUT /api/sandboxes`. Save each `agents[]` entry via `PUT /api/agents` and `workflow` via `PUT /api/workflows`, using the existing workflow revision when updating. Configure the consumer project's Kaneo MCP before publishing. Verify its binding and the shared settings before publishing with `POST /api/workflows/brainhive-plan-and-review/publish`. This is a first-install payload. To update an existing installation, save new revisions of the affected roles and workflow under their existing IDs, then publish the workflow revision. Don't recreate the project, sandbox, or Kaneo binding.

In each consuming project, select **Brainhive Plan and Review** and the project's own repository. The direct run API takes `workflowId`, `projectId`, `repositoryId`, and `input`; use `POST /api/runs/preflight` with the same request before starting. Start a low-risk pilot in a GitHub repository with PR checks and no deployment trigger. Check that implementation waits for plan approval and that no branch or PR appears before code approval or after a rejection. Approve a test candidate and confirm that exactly one draft PR appears with the intended diff and that LoopForge reports its CI result. Exercise a fixable plan finding and a reproducible test failure: each should go back upstream and receive a fresh review. Exercise a missing runner dependency separately: it should wait for a person without spending an implementation rework. Repeat the preflight with the same workflow ID and a second project/repository to check sharing.

## Decision cards

The approval card shows the current change summary, independent check status, unresolved findings, and the next valid action. The plan or committed diff is directly accessible; **Technical evidence** keeps diagnostics and raw reports collapsed. Verification recovery offers **Retry verification**, not approval. These cards reuse the existing evidence and do not generate summary artifacts.

[`patches/review-approval-cards.patch`](patches/review-approval-cards.patch) is the LoopForge server/UI backport for the deployed v0.4.6 full-review source after the localization and native verification retry fixes (previous server image digest `sha256:199bd92e6af098f676e6ec5772a1463f8f5ea4ec457b68baf8da5c343dbb66da`). Apply it to that source and rebuild the server with its embedded frontend. Publish the approval copy and node-prompt updates under the existing workflow ID; do not replace the live roles or the snapshots of in-flight runs.

## Full-review workflow

[`full-review.nix`](full-review.nix) defines the full review workflow published under the original `brainhive-plan-and-review` ID and name. It reads the Fabro roster, prompts, and schemas from their original files. All 18 roles use `gpt-6.2-sol` with the existing dev-01 Codex account. Codex CLI 0.180.0 made the model available. The default dev-01 NixOS boot generation pins runner 0.13.9 and Codex CLI 0.180.0. The separate `(Full)` catalog entry was deleted.

Delivery records actionable failures against the live PR head, but the workflow does not launch a CI repair yet. That still needs a fresh checkout of the failed head without publishing credentials and a proposal-only child workflow.

1. An isolated plan reviewer writes `Review report`. Native collection makes `Grouping input` (`grouping-input.json`), the plan grouping role writes `Grouping`, and native decision applies the findings policy and publishes `Grouped review` (`plan-decision-review.md`). Unanswered blocking questions must go back to planning with an answer, not through approval.
2. The implementer uses the runner's frozen checkout baseline and records the committed candidate, its canonical full patch, and `Verification commands` (`verification-plan.json`). The native verifier runs those commands in an isolated checkout and records `Independent verification` (`independent-verification.md`). Empty commands or a failed check route to recovery, not code review. Recovery sends a confirmed code defect back to implementation; otherwise it pauses for an operator to address the blocker and retry from `verify`, send back to implementation, or stop. Approval is not a recovery action.
3. Native selection uses the full patch to route to the applicable checks, with at most four isolated reviews at a time. Each check must supply a valid `Review report`; unselected checks do not hold the join. Collection, code grouping, and decision produce `code-decision-review.md`. The engine grants three automatic repairs per root-cause occurrence, raised to ten total for that occurrence after a human requests fixes. At either policy gate, send open findings back to request eligible repairs; the engine reserves by occurrence and hands off the complete selection as `review-repair-selection.json`. For blocking plan questions, provide answers in the feedback context instead. At code approval, use `Acknowledge open findings` in the approval context only when accepting remaining actionable findings. Only code approval reaches GitHub delivery.

The workflow requires LoopForge's native `review-control` and isolated-review support on a compatible Linux Bubblewrap runner (runner `0.13.9` or later in the checked local implementation). Verification uses the native terminal runner with no catalog-level wall-clock limit. The runner defaults to stopping a task after 30 minutes without output, so a long silent test can still stall. Local tests exercise a real connected Bubblewrap runner and the native verifier. Long-running behavior, all live reviewer turns, and GitHub delivery have not been smoke-tested for this candidate.

From the repository root, render or test without contacting LoopForge or installing dependencies:

```bash
nix eval --offline --json --file factory/loopforge/full-review.nix
python3 -B factory/loopforge/test_full_review.py  # Python 3.13+
```

The tests check the evaluated catalog, exact source prompt and schema bytes, roster applicability and native graph wiring. They do not execute a run or import, publish, or deploy the candidate.
