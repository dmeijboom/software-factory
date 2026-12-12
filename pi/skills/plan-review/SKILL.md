---
name: plan-review
description: Draft, revise, or resume a Software Factory plan for a Kaneo ticket. Use browser approval before implementing the plan and again before publishing the committed changes.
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
- **Approved:** call `get_revision_status` for this ticket. If a revision belongs to this plan, resume **Review the code** rather than checking that HEAD is still at the original plan base. Otherwise only start implementation if the repo, root, branch (including detached state), and full HEAD commit match the approved plan. If HEAD or branch differs, stop and ask whether to submit a plan revision for the new base. Recheck the Git metadata and `get_plan_status` immediately before editing. If scope changes, get a revised plan approved before implementing it. Test and commit the work using the project's VCS workflow, then **Submit the code** before publishing.

## Submit for review

Write the complete plan in Markdown with steps, acceptance criteria, and verification. Use repo-relative paths and keep raw Git identifiers out of the plan body. Fenced `mermaid` is supported.

Call `submit_plan` with the current Git metadata. Omit `expected_version` for a new plan; for revisions set it to the saved current version ID. Generate a fresh idempotency key and reuse it only when retrying the same payload. Include `kaneo.ticket_key`, `title`, `url` if known, project ID as `board_id`, and project name as `board_name`; reuse saved metadata if it's still accurate.

Immediately before submitting, run `pi --version` in Pi's shell tool and send `harness: {"name":"pi.dev","version":"<reported Pi version>"}`. Read the current run metadata with `printf 'model=%s/%s\nsession=%s\nreasoning=%s\n' "$PI_PROVIDER" "$PI_MODEL" "$PI_SESSION_ID" "$PI_REASONING_LEVEL"`. Pass the actual provider/model as `agent_model`, and set `agent_session_id` and `agent_reasoning` when available. Don't supply a session file path. If the model is unavailable, stop and ask instead of guessing. The server records the MCP client separately and reads the requester from Git.

After submission, return to **Handle the current decision** for the submitted version. If the response says that version is no longer current, stop and report it. Only human review in the browser counts as approval; never approve the plan yourself.


## Submit the code

Use `submit_revision`, `get_revision_status`, and `wait_for_revision_review` on the same Software Factory MCP server. If any is missing, stop and ask to restart the updated MCP server and reload Pi. Do not bypass code review by pushing directly.

1. Confirm the intended PR target and resolve its full local ref, normally `refs/remotes/origin/<base-branch>`. If unsure, ask rather than guessing. The server uses the local ref and does not fetch.
2. Leave a clean, committed Git worktree. In a colocated Jujutsu workspace, finish the change and advance to an empty working-copy change so Git HEAD points to the exact commit to review; check Git HEAD and `git status` after doing so. Do not push. Record checks as objects with `name` (the command or check name), `status` (`passed`, `failed`, or `skipped`), and optional `details` (a short summary or skip reason, not raw logs or secrets). Report failures and skips honestly.
3. Recheck `get_plan_status` and `get_revision_status`. Call `submit_revision` with `ticket_id`, `plan_version_id`, `worktree_root`, `head_sha`, `target_ref`, `checks`, and a fresh `idempotency_key`. Send the run that produced this revision, not the plan run: use the same Pi harness/version and model/session/reasoning lookup as for `submit_plan`, with the current run's values. Include `expected_revision` equal to the latest `revision_id` if any, even when it belonged to an older plan. Reuse the key only to retry the same payload. Stop on conflicts rather than overwriting another submission.
4. Open **Review the code** for the returned revision. If it is no longer current, stop and report that.

## Review the code

- **Pending:** post the local review URL in chat and wait using `wait_for_revision_review` with the exact `ticket_id` and `revision_id`. Repeat on pending, without sleeping or reposting the link. On an error or supersession, stop and report it. Only a human browser decision counts.
- **Changes requested:** confirm that the current plan is still approved and that the worktree is clean at the reviewed head before editing. Stop if it has drifted and confirm how to reconcile it. Apply feedback within the approved scope, verify the changes, and submit a new revision. For scope changes, return to Plan Review first.
- **Approved:** before pushing or opening a PR, call `get_revision_status` again. Require the exact reviewed revision to be latest and approved with `plan_current_and_approved: true`. Verify the clean worktree and exact head to publish, including the bookmark or branch being pushed. Using the project's authorized remote checks, verify that the intended PR target still points to the reviewed `target_sha`; a stale local tracking ref is not enough. If the head or target changed, or the target cannot be verified, do not publish. If changed, submit a fresh revision against the actual head and target. Otherwise follow the usual Kaneo, PR, and CI workflow, including any required authorization for external writes.
