---
description: Draft a Kaneo ticket plan and stop for browser review
argument-hint: "<ticket>"
---
Start planning Kaneo ticket `$1`. If no ticket is given, ask for it. Look up the ticket in Kaneo and use its stable ID with the `plan_review` MCP server. Check `get_plan_status` first; if a plan already exists, report its status and link and tell me to use `/plan-resume`. Do not treat other MCP errors as “not found.”

Inspect the repository using Git. Capture `workspace.repo` from `git remote get-url origin` without credentials (or use the canonical worktree root if there is no remote), `workspace.root` from `git rev-parse --show-toplevel` (resolve symlinks), `workspace.commit` from `git rev-parse --verify HEAD`, and `workspace.branch` from `git branch --show-current` (omit when detached). Stop if you can't identify the worktree and a full HEAD commit. Keep absolute paths and raw Git identifiers out of the plan body; use paths relative to the worktree.

Draft the steps, acceptance criteria, and verification in Markdown, with fenced `mermaid` diagrams if useful. Submit the full plan with `submit_plan`, omitting `expected_version`. Generate a fresh idempotency key and reuse it with the same payload if the call needs to be retried. Include the `kaneo` metadata: human-readable `ticket_key`, `title`, ticket `url` if available, `board_id` (the Kaneo project ID), and `board_name` from the project. Immediately before submitting, run `pi --version` in Pi’s shell tool and send `harness: {"name":"pi.dev","version":"<reported Pi version>"}`. Read the current run metadata with `printf 'model=%s/%s\nsession=%s\nreasoning=%s\n' "$PI_PROVIDER" "$PI_MODEL" "$PI_SESSION_ID" "$PI_REASONING_LEVEL"`. Pass the actual provider/model as required `agent_model`, and set `agent_session_id` and `agent_reasoning` when available. Don’t supply a session file path. If the model is unavailable, stop and ask instead of guessing. The server records the MCP client separately and reads the requester from Git; do not supply the requester as a tool argument.

Post the review link in chat and stop. Do not edit code, approve the plan yourself, or continue to implementation.
