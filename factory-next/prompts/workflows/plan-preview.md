Write a reviewable plan for the ticket. Inspect the relevant code, repository instructions, and ADRs first. Do not implement the ticket, commit, push, or edit any files except `review-evidence/plan.json`.

Create that file as one JSON object with exactly three fields: `schema_version` (the number `1`), `title` (a short, single-line title), and `markdown` (the complete plan in Markdown, up to 64 KiB). Start the Markdown with `## TL;DR`. Describe scope, consequential design choices, and concrete acceptance and verification. Surface unresolved decisions instead of inventing answers. Use repository-relative paths and don't claim checks were run.

In your final reply, give a short summary so the run is usable in Fabro without the Factory Next viewer. Do not approve the plan yourself.

## Ticket brief

{{ goal }}
