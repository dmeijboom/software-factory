# Fabro on Brainpod

Production pod: `deer-smile`. Open [Fabro](https://fe41e7490b.edge.brainpod.io/) and sign in to Brainpod, then to Fabro with the deployment's `FABRO_DEV_TOKEN`. A pod administrator can retrieve it from the `fabro` app's environment in Brainpod; do not share it in chat, logs, or source control. The `edge` route uses Brainpod auth; Fabro only supports dev tokens and GitHub OAuth natively, not Pocket ID.

## Run with Codex

The production smoke test passed for Fabro's local runner, but Codex 0.179.0's `bubblewrap` sandbox could not create a namespace in Brainpod. The example below is for retesting after that runtime limitation is resolved. For local execution in the meantime, configure a Fabro model provider and use an API-backed agent node.

1. In Fabro **Settings → Secrets**, add a token secret named `CODEX_API_KEY` from a dedicated OpenAI API key. Don't use a personal Codex session or bake a credential into the image.
2. Use [`examples/codex/`](examples/codex/) as a workflow bundle and select the `local` environment and a trusted repository. The manifest injects the key into that workflow's environment; only run it against trusted code. No model key is needed for Fabro itself on an ACP-only workflow.
3. Run the example to verify Codex can authenticate, execute a shell tool, and write a file with its own sandbox enabled. Do not relax Codex's sandbox or change Brainpod's runtime to make the smoke test pass.

Fabro runs unprivileged in the Brainpod workload. The `local` environment shares that workload with the Fabro server and its storage; it is not per-run isolation. Docker and Daytona are disabled, and only one workflow runs at a time.

## Update the deployment

```sh
brainpod --pod deer-smile image build fabro deploy/brainpod/fabro --tag <new-tag>
```

Update the pinned `image` digest in `resources.json`. For an existing deployment, update the app spec while preserving the deployed `SESSION_SECRET` and `FABRO_DEV_TOKEN` entries; those are omitted from this repository. For a fresh install, generate a random 32-byte hex `SESSION_SECRET` and `FABRO_DEV_TOKEN` with prefix `fabro_dev_` plus a separate random 32-byte hex value before creating resources. Validate the draft and deploy with `brainpod --pod deer-smile deploy --wait`. Keep the persistent disk; the image seeds `settings.toml` only when it does not exist on that disk.
