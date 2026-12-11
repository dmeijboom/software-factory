---
description: Resume a Kaneo ticket from its current review decision
argument-hint: "<ticket>"
---
Resume Kaneo ticket `$1`. If no ticket is given, ask for it. Resolve it to the stable Kaneo ID and call `plan_review`'s `get_plan_status`. If the call fails, stop. Do not use prior chat history as the source of truth.

Compare the saved repo identity, canonical absolute JJ workspace root, and full working-copy change ID to the current workspace (`jj workspace root` and `jj log -r @ --no-graph -T 'change_id'`). Stop on any mismatch; report where I should resume. Then act on the current decision:

- **Pending:** post the review link and stop.
- **Changes requested:** use the saved plan and reviewer feedback to produce a complete revision. Use Markdown (fenced `mermaid` is supported). Include the current Kaneo ticket key, title, URL if known, project ID as `board_id`, and project name as `board_name`. Reuse saved Kaneo metadata when it is still accurate. Set `submitted_by` to `git config --get user.name`; omit it if unset. Submit it with this version ID as `expected_version` and a fresh idempotency key (reuse it if retrying the same payload). Post the new link and stop without editing code.
- **Approved:** implement the exact saved plan in this JJ workspace. Recheck that this version is still current and approved immediately before making edits. If changes to the agreed scope are needed, submit a revision for another review instead. Test the change and follow the project's usual Kaneo, PR, and CI workflow, including any required authorization for external writes.

Only the browser review counts as plan approval. Never try to approve it yourself.
