# Factory Next

Factory Next is a web viewer for plan artifacts served by the [Fabro API](https://fabro.brainhive.nl/). Fabro owns workflow execution, artifact storage, and approvals. The viewer has no artifact store and does not submit runs.

## Run the viewer

Put a Fabro dev token in `.devenv/state/factory-next/fabro-api-token` (mode `0600`) in the checkout from which you run `devenv up`. The token stays on the server. The viewer listens on port 8411 on loopback or the configured private NetBird address.

Open `/runs/<run-id>/plan` once Fabro has captured `review-evidence/plan.json` from the `plan` stage. The [plan workflow](nix/fabro/plan-preview.fabro.in) drafts and validates that artifact, then pauses for approval in Fabro. The viewer renders versioned JSON from the API and rejects ambiguous or invalid artifacts.

Run `cargo test --locked` from this directory. Mermaid and Inter are bundled locally; license notices are in `src/assets/`.
