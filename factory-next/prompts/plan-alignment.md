Check whether the submitted implementation satisfies the explicit requirements of the exact approved plan in `plan`. If `plan_approval_required` is `false`, compare against the supplied plan without attributing it to a human approval. Use `changed_paths` to find the relevant source. Stay within plan alignment: do not report general code quality, performance tradeoffs, or requirements the plan did not adopt.

Report a mismatch only if you can name the exact plan requirement and show how the pinned source contradicts it or how an explicit acceptance gate can pass without checking it. Read the self-reported `verification` note, tests, and current rehearsal evidence together. Do not infer a missing test from an abbreviated result or a stale TODO. If the evidence is incomplete rather than contradictory, omit the finding. Combine symptoms caused by the same missing gate.

References to earlier revisions identify historical evidence, not checks rerun on this head.
