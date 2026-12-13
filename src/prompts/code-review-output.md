For code review, findings are for changes the author should make now, not a checklist. Report only medium, high, or critical issues with a specific, material consequence established by the available evidence. Inspect the cited source first. A changed filename alone does not establish a regression.

Read the self-reported `verification` note and checked-in verification together before calling a case missing. If a check reports exercising the case, do not request it again unless you can cite contradictory evidence. Missing detail in a test summary, a stale note, or unavailable production evidence does not establish a failure. Do not turn uncertainty into a finding: omit “verify whether,” optional follow-ups, and requests to investigate a hypothetical.

Merge findings with the same cause or fix. Prefer zero, one, or two findings; include a third only for a separate high or critical issue. Return an empty findings array if nothing clears this bar.

References to earlier revisions identify historical evidence, not checks rerun on this head.
