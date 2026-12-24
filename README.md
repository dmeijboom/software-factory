# Software Factory

Software Factory runs ticket-based planning, review, and implementation on Fabro. Human approvals stay in Fabro.

- [`factory-next/`](factory-next/README.md) — the read-only Command Room and review viewer, plus the workflow and runner-side Rust worker.
- [`factory-submit/`](factory-submit/) — the `factory submit` CLI, packaged with the rendered workflow. See the [submission runbook](deploy/thalassa/fabro/README.md#queue-a-run).
- [`pi/skills/factory-submit/`](pi/skills/factory-submit/SKILL.md) — the Pi skill that calls the CLI.

`nix run . -- submit --help` opens the CLI help. `nix build .#factory-next` builds the viewer, or run `devenv up` from the root to start it locally. The live Fabro instance runs on [Thalassa](deploy/thalassa/fabro/README.md).

```sh
cargo test --workspace --locked --manifest-path factory-next/Cargo.toml
cargo test --locked --manifest-path factory-submit/Cargo.toml
```
