# Factory Next

Factory Next is a web viewer for plan and code-review artifacts served by the [Fabro API](https://fabro.brainhive.nl/). Fabro owns workflow execution, artifact storage, and approvals. The viewer has no artifact store and does not submit runs.

## Run the viewer

Put a Fabro dev token in `.devenv/state/factory-next/fabro-api-token` (mode `0600`) in the checkout from which you run `devenv up`. The token stays on the server. The viewer listens on port 8411 on loopback or the configured private NetBird address.

Open `/runs/<run-id>/plan` once Fabro has captured `review-evidence/plan.json` from the `plan` stage. The [plan workflow](nix/fabro/plan-preview.fabro.in) drafts and validates that artifact, then pauses for approval in Fabro. The viewer renders versioned JSON from the API and rejects ambiguous or invalid artifacts.

Run `cargo test --locked` from this directory. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.

## Review code

Run the [code-review workflow](nix/fabro/code-review.toml) in Fabro on the branch or commit to review. The checkout needs `refs/remotes/origin/HEAD` pointing to the default branch and enough history to find its merge base with `HEAD`. The capture stage records those exact base and head commit IDs in `review-evidence/revision.json` and writes the complete commit-to-commit Git patch (including binary changes) to `review-evidence/revision.diff`. Uncommitted files are not included. If the patch exceeds 8 MiB, the stage fails without publishing a partial patch.

Open `/runs/<run-id>/revision` in Factory Next to see the comparison or download the patch. Both files must come from the same Fabro stage attempt. Approve or reject the revision in Fabro; this workflow does not modify the repository, push, or open a PR.
