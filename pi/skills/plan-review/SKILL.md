---
name: plan-review
description: Draft, revise, or resume a Software Factory plan for a Kaneo ticket. Wait for browser review in the ticket's Git worktree before implementing the approved plan.
disable-model-invocation: true
---

# Plan review

Use the ticket argument (ask for it if missing). Resolve it in Kaneo and use the stable ID with the `plan_review` MCP server. Call `get_plan_status` first. Only an explicit “Plan not found” error means there is no plan; stop on other errors. Use the saved plan and decision, not prior chat history.

## Check the worktree

Read `workspace.root` from `git rev-parse --show-toplevel` (resolve symlinks), `workspace.repo` from `git remote get-url origin` without credentials (or the canonical root if there is no remote), `workspace.commit` from `git rev-parse --verify HEAD`, and `workspace.branch` from `git branch --show-current` (omit when detached). Stop if you can't identify the worktree and a full HEAD commit. For an existing plan, stop if the repo or root differs from the saved one.

## Handle the current decision

- **No plan:** inspect the repo, draft a plan, and submit it for review.
- **Cancelled:** report the cancellation and stop, even if a previous decision approved the plan.
- **No saved Git commit:** submit a Git-based revision for fresh review. Never implement a legacy plan.
- **Pending:** post the review link in chat before calling any wait tool, and say you’ll continue when the browser records a decision. Call `wait_for_review` with the stable `ticket_id` and the saved `version` ID (not the display `number`). On `pending`, call it again immediately with the same arguments; the tool itself waits, so don't sleep, repeat the link, or end the turn. On `decided`, call `get_plan_status` again and handle the current decision only if it is still the exact version you waited for. On a tool error or version mismatch, stop and report it; don't silently follow a superseding version.
- **Changes requested:** draft a complete revision using the saved plan and feedback. Submit it and wait for review of the new version. Feedback is input to the revision, not authorization to edit code.
- **Approved:** only implement the saved plan if the repo, root, branch (including detached state), and full HEAD commit match. If the branch or commit differs, stop and ask whether to submit a revision for the new base. Recheck the Git metadata and call `get_plan_status` immediately before editing to ensure the exact same version is still current and approved. If the agreed scope needs to change, submit a revision for fresh review before implementing that change. Test the work and follow the project's usual Kaneo, PR, and CI workflow, including any required authorization for external writes.

## Submit for review

Write the complete plan in Markdown with steps, acceptance criteria, and verification. Use repo-relative paths and keep raw Git identifiers out of the plan body. Fenced `mermaid` is supported.

Call `submit_plan` with the current Git metadata. Omit `expected_version` for a new plan; for revisions set it to the saved current version ID. Generate a fresh idempotency key and reuse it only when retrying the same payload. Include `kaneo.ticket_key`, `title`, `url` if known, project ID as `board_id`, and project name as `board_name`; reuse saved metadata if it's still accurate.

Immediately before submitting, run `pi --version` in Pi's shell tool and send `harness: {"name":"pi.dev","version":"<reported Pi version>"}`. Read the current run metadata with `printf 'model=%s/%s\nsession=%s\nreasoning=%s\n' "$PI_PROVIDER" "$PI_MODEL" "$PI_SESSION_ID" "$PI_REASONING_LEVEL"`. Pass the actual provider/model as `agent_model`, and set `agent_session_id` and `agent_reasoning` when available. Don't supply a session file path. If the model is unavailable, stop and ask instead of guessing. The server records the MCP client separately and reads the requester from Git.

After submission, return to **Handle the current decision** for the submitted version. If the response says that version is no longer current, stop and report it. Only human review in the browser counts as approval; never approve the plan yourself.
