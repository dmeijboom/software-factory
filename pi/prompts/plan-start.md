---
description: Draft a Kaneo ticket plan and stop for browser review
argument-hint: "<ticket>"
---
Start planning Kaneo ticket `$1`. If no ticket is given, ask for it. Look up the ticket in Kaneo and use its stable ID with the `plan_review` MCP server. Check `get_plan_status` first; if a plan already exists, report its status and link and tell me to use `/plan-resume`. Do not treat other MCP errors as “not found.”

Inspect the repository in the current JJ workspace. Record the repository identity (the origin URL without credentials, or the canonical root if there is no remote), canonical absolute `jj workspace root`, and full working-copy change ID (`jj log -r @ --no-graph -T 'change_id'`). Draft the steps, acceptance criteria, and verification. Submit the full plan with `submit_plan`, omitting `expected_version`. Generate a fresh idempotency key and reuse it with the same payload if the tool call needs to be retried.

Use Markdown for the plan, with fenced `mermaid` diagrams if useful. Include the `kaneo` metadata: human-readable `ticket_key`, `title`, ticket `url` if available, `board_id` (the Kaneo project ID), and `board_name` from the project. Set `submitted_by` to `git config --get user.name` in this workspace; omit unknown values rather than guessing. Do not send an email address.

Post the review link in chat and stop. Do not edit code, approve the plan yourself, or continue to implementation.
