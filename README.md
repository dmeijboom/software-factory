# Software Factory

Software Factory is the workflow catalog for [LoopForge](https://forge.brainhive.nl/). LoopForge runs the agents, owns the human approvals, and stores the plans, diffs, and review reports. The retired Fabro runtime and viewer are no longer part of this repository.

- [Brainhive Plan and Review](loopforge/full-review.nix) — plan a Kaneo work item, independently review the plan and code, and open a draft PR only after approval.
- [Brainpod Auto Review](loopforge/brainpod-auto-review.nix) — independently review a pinned pull request diff without changing the branch.

See the [LoopForge runbook](loopforge/README.md) for catalog publishing and run verification.

```sh
nix develop --command python3 -B loopforge/test_full_review.py
nix eval --offline --json --file loopforge/full-review.nix
nix eval --offline --json --file loopforge/brainpod-auto-review.nix
```
