# Software Factory monorepo

- [`factory/`](factory/README.md) — the original Software Factory with Pi, ticket-linked reviews, and standalone code review.
- [`factory-next/`](factory-next/README.md) — the web viewer for plans and commit diffs served by the Fabro API.

Run `devenv up` at the root or in `factory-next/` to start the viewer. Fabro runs on Thalassa. Use the [Factory CLI (`.#factory`)](deploy/thalassa/fabro/README.md#queue-a-run) to submit runs.

```sh
cargo test --locked --manifest-path factory/Cargo.toml
cargo test --workspace --locked --manifest-path factory-next/Cargo.toml
```

The root Nix flake still defaults to the original Factory; `nix build .#factory-next` builds the new service. The root `pi` path still points to the original Factory integration for existing Pi configurations.
