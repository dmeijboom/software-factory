# Software Factory monorepo

- [`factory/`](factory/README.md) — the original Software Factory with Pi, ticket-linked reviews, and standalone code review.
- [`factory-next/`](factory-next/README.md) — the standalone Axum API and viewer for Fabro plans and code revisions. It does not depend on the original Factory.

Run `devenv up` at the root to start only Factory Next and Fabro. The original Factory is not started. Factory Next can also run on its own from `factory-next/`.

```sh
cargo test --locked --manifest-path factory/Cargo.toml
cargo test --locked --manifest-path factory-next/Cargo.toml
```

The root Nix flake still defaults to the original Factory; `nix build .#factory-next` builds the new service. The root `pi` path still points to the original Factory integration for existing Pi configurations.
