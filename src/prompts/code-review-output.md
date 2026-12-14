For code review, findings are for changes the author should make now, not a checklist. Report only medium, high, or critical issues with a specific, material consequence established by the available evidence. Inspect the cited source first. A changed filename alone does not establish a regression.

Read the self-reported `verification` note and checked-in verification together before calling a case missing. If a check reports exercising the case, do not request it again unless you can cite contradictory evidence. Missing detail in a test summary, a stale note, or unavailable production evidence does not establish a failure. Do not turn uncertainty into a finding: omit “verify whether,” optional follow-ups, and requests to investigate a hypothetical.

Complete the review areas in your instructions before reporting, even if you have already found a material issue. Merge findings with the same cause or fix, but report every distinct issue that clears the materiality bar. Return an empty findings array if nothing clears it.

When `previous_review` is present, recheck every previous finding against the pinned checkout and current verification before reporting new issues. Its `changed_paths`, when available, are changes since that review, not the full submission scope. Omit fixed findings; keep the same title for findings that remain and cite what is still wrong. Treat the previous findings as leads, not proof. For a new issue, do not claim the latest revision introduced it unless the evidence supports that.

References to earlier revisions identify historical evidence, not checks rerun on this head.
