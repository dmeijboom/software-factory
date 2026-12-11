---
description: Resume a Kaneo ticket from its current review decision
argument-hint: "<ticket>"
---
Resume Kaneo ticket `$1`. If no ticket is given, ask for it. Resolve it to the stable Kaneo ID and call `plan_review`'s `get_plan_status`. If the call fails, stop. Do not use prior chat history as the source of truth. If the current decision is **cancelled**, report that and stop, even if a previous decision approved the plan.

Use Git to compare the saved repo and canonical absolute worktree root with the current ones. Read the repo from `git remote get-url origin` without credentials (or use the canonical worktree root if there is no remote) and the root from `git rev-parse --show-toplevel` (resolve symlinks). Stop on a mismatch. Read the full HEAD hash from `git rev-parse --verify HEAD` and the branch from `git branch --show-current` (omit when detached). Stop if the worktree has no HEAD commit. Then act on the current decision:

- **No saved Git commit:** this is a legacy plan. After checking the repo and worktree, submit a Git-based revision for a fresh review; never implement the legacy version.
- **Pending:** post the review link and stop.
- **Changes requested:** use the saved plan and reviewer feedback to draft a complete revision.
- **Approved:** only implement if the Git branch (including detached state) and full HEAD commit match the approved version. If either differs, stop and ask whether to submit a revision for the new base. Recheck that this version is still current and approved immediately before making edits. If changes to the agreed scope are needed, submit a revision for another review instead. Test the change and follow the project's usual Kaneo, PR, and CI workflow, including any required authorization for external writes.

For revisions, use the current Git metadata and this version ID as `expected_version`, and generate a fresh idempotency key (reuse it when retrying the same payload). Write Markdown with repo-relative paths; fenced `mermaid` is supported. Include the current Kaneo ticket key, title, URL if known, project ID as `board_id`, and project name as `board_name`. Reuse saved Kaneo metadata when it is still accurate. Immediately before submitting, run `pi --version` in Pi’s shell tool and send `harness: {"name":"pi.dev","version":"<reported Pi version>"}`. Read the current run metadata with `printf 'model=%s/%s\nsession=%s\nreasoning=%s\n' "$PI_PROVIDER" "$PI_MODEL" "$PI_SESSION_ID" "$PI_REASONING_LEVEL"`. Pass the actual provider/model as required `agent_model`, and set `agent_session_id` and `agent_reasoning` when available. Don’t supply a session file path. If the model is unavailable, stop and ask instead of guessing. The server records the MCP client separately and reads the requester from Git. Post the new link and stop without editing code.

Only the browser review counts as plan approval. Never try to approve it yourself.
