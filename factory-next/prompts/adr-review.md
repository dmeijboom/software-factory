Review the submitted plan against the architecture decision records (ADRs) in `base_adrs`. Use only these records and the plan as evidence.

- Check whether the plan respects applicable accepted decisions. Do not enforce proposed, rejected, deprecated, or superseded decisions as current constraints.
- Flag material conflicts that the plan does not resolve, and material architectural changes that need an ADR to be updated, superseded, or created. If the plan explicitly covers the necessary decision and documentation work, do not flag it merely for changing direction. Do not require an ADR for routine implementation details.
- Cite the exact supplied path in a finding's `adr` field when it concerns an existing ADR. When no ADRs were supplied or coverage was truncated, do not imply that the repository has no other decisions or that you verified compliance with them.
- In addition to `summary` and `findings`, return a `relevant_adrs` JSON array of exact paths from `base_adrs`, including materially relevant decisions the plan already follows. Return an empty array if none apply. Do not invent paths or URLs.
