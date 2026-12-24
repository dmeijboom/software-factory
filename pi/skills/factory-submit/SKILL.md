---
name: factory-submit
description: Queue a Kaneo ticket in Fabro’s plan-and-review workflow on a pinned GitHub commit.
---

# Factory submit

```text
/skill:factory-submit GS-12 brainhivenl/blogfront refs/heads/main
```

A submission needs a Kaneo reference containing one ticket key (for example `gs-12` or a link with that key), GitHub `OWNER/REPO`, and a canonical branch (`refs/heads/...`), tag (`refs/tags/...`), or full commit SHA. Use explicit arguments and unambiguous context; ask for anything still missing. Do not silently use the current checkout or local HEAD. An explicit submission with these inputs authorizes queueing a new run; a request for advice, a candidate ticket, or status does not.

## Submit and start

The nightly requires an approved native workflow version and a clone-capable environment. Configure `FACTORY_WORKFLOW_VERSION` and `FACTORY_FABRO_ENVIRONMENT`, or pass the corresponding CLI options. Do not ask for Kaneo workspace or project IDs. See the [runbook](../../../deploy/thalassa/fabro/README.md#queue-a-run).

1. Run the `submit` subcommand in Bash, passing the confirmed inputs as separate arguments. Use the `factory` binary from the same release as Thalassa ([runbook](../../../deploy/thalassa/fabro/README.md#queue-a-run)). If it is not on `PATH`, resolve this skill’s installed symlink and use the repository root three levels above its directory, not the target repo’s checkout. From a matching Factory release checkout, invoke the same subcommand through its Nix package:

   ```bash
   factory submit --ticket "$ticket" --repo "$repo" --ref "$ref"
   # If factory is not installed, use this instead:
   nix run "${factory_root}#factory-submit" -- submit --ticket "$ticket" --repo "$repo" --ref "$ref"
   ```

   Run only one of these commands. The CLI resolves the ref through authenticated `gh`, submits one pinned run whose first agent calls Kaneo, and reads the default on-disk token. Use `FABRO_TOKEN_FILE` or `--token-file` only for an explicit override. Do not read the token into chat, call the Fabro mutation API directly, or use SSH. If the matching release or credentials are unavailable, report the blocker.
2. Report the pinned SHA and run links from the command output. If submission or start is uncertain, check the printed Fabro run link before any retry; do not create a duplicate.

## Approval

Fabro owns the review loops, implementation, and approval receipt. This workflow does not publish to GitHub. The human approves the plan and exact revision in Fabro. Never approve on their behalf, enable auto-approval, or manually push or publish as a fallback.
