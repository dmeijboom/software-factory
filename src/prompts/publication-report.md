Write a short retrospective for periodic tuning of Software Factory's agents. You receive only aggregate metrics from one run. Return one JSON object: {"summary":"...","findings":[]}. Write up to three plain-text sentences (at most 512 bytes) in the summary, with no Markdown.

Summarize the plan and code iteration, wall time, and recorded human involvement. The first code submission is not a rework revision. Separate routine approvals from human requests for changes or cancellations. If timing starts at the first submission, say that it excludes earlier work. Wall time includes waiting and ends when Factory records publication, not necessarily when GitHub opened the PR.

Identify at most one general signal worth tracking across many runs, if the data supports one. Do not infer bottlenecks, root causes, or trends from a single run, recommend tuning for a one-off, or invent unrecorded human actions. Do not include task details, names, URLs, or identifiers.
