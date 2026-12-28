# Factory workflow: Fabro vs. LoopForge

The shared LoopForge workflow is **Brainhive Plan and Review** (`brainhive-plan-and-review`), owned by **Brainhive Workflows**. Brainpod and Blogfront use the same workflow ID from their own projects and repositories. Published v6 uses the [full-review catalog](README.md#full-review-workflow); the temporary `(Full)` workflow was deleted. Existing Fabro runs stay in Fabro.

## What differs today

| Area | Fabro | LoopForge today |
| --- | --- | --- |
| Ticket intake | Looks up the exact Kaneo ticket, pins the intake snapshot, and passes it through the run. | Enter one exact Kaneo key in the requirement title or description. The intake role reads the ticket and comment thread into `kaneo-ticket.md`; a missing, ambiguous, or incomplete lookup stops planning. Each consuming project needs its own Kaneo MCP binding. |
| Checkout | Submission pins the exact GitHub base SHA before dispatch. | Select the correct project repository and branch. The planner records the checkout SHA and flags a mismatch with an expected SHA, but dispatch does not enforce a preselected commit. |
| Plan and approval | Factory renders the original plan format and independent review evidence; Fabro owns the approval. | The original plan format, including `## TL;DR`, was restored. The plan and review are `plan.md` and `plan-review.md`; approval and feedback use LoopForge's native controls. Older artifacts aren't rewritten. |
| Model and execution | `gpt-6.2-sol` via Fabro's vault-backed Codex subscription integration. | `gpt-6.2-sol` for all 18 roles via the existing Codex account on `dev-01`. Codex CLI 0.180.0 exposed the model and completed a test request; 0.162.0 rejected it. |
| Verification and review | Runs separate verification and independently reviews the exact candidate using the configured check roster. Reviewers work in separate checkouts without candidate write access. Findings are grouped by root cause. | A separate verifier runs commands in an isolated checkout. The full Fabro roster runs applicable checks in isolated checkouts, up to four at once. Dedicated plan and code grouping roles preserve original findings and evidence. |
| Rework and recovery | Actionable plan and code findings route back for repair and re-review, with three automatic attempts per occurrence and up to ten total for human-requested fixes. Verification infrastructure failures have a recovery path. | The engine tracks three automatic repairs per root-cause occurrence, extended to ten total for that occurrence after a human requests fixes. Verification failure goes to a recovery agent; infrastructure blockers pause for a human without consuming the findings budget. |
| Final approval and publication | Records approval of the reviewed SHA and opens a PR after approval. Watches that head and starts a reviewable repair proposal on the first actionable CI failure; it does not push a repair or restart CI. | The checked-in bundle uses a new native LoopForge delivery step. After approval it publishes the saved patch on a run branch, opens a draft PR, and reports CI on that PR head. CI failures are reported, not repaired. The server uses the consuming project's owner's existing GitHub connection; no separate token is needed. |

**GS-12 exposed the rework gap.** The Blogfront reviewer found a reproducible TypeScript failure and submitted `fail`, which stopped the run. With the new bundle, the reviewer should submit `rework` for that failure and report unrelated Earthly and Bazel environment blockers separately. If only infrastructure prevents verification, the reviewer pauses for human help instead of sending the implementer back to change code.

## Connect to LoopForge

- **Browser:** sign in at [forge.brainhive.nl](https://forge.brainhive.nl/). To run a ticket, select the project's repository and the shared **Brainhive Plan and Review** LOOP, then click **Run LOOP**. Confirm preflight shows the right repository and `dev-01` before starting.
- **API key:** while signed in, open **Settings → Access keys → Create access key**. The personal API token starts with `afp_`. Copy it when created, choose a short expiry, and store it in a secret manager or an owner-only file (`0600`). Don't put it in Git, chat, shell history, or workflow prompts. The API token is separate from the Kaneo OAuth token, the GitHub checkout credential, and the runner binding token.
- **REST:** base URL `https://forge.brainhive.nl/api/`. Send the personal token as `Authorization: Bearer …`. A read-only connection check, assuming `LOOPFORGE_TOKEN` was loaded securely:

  ```bash
  printf 'Authorization: Bearer %s\n' "${LOOPFORGE_TOKEN:?Load a LoopForge access key first}" |
    curl --fail-with-body --silent --show-error --header @- \
      'https://forge.brainhive.nl/api/projects'
  ```

- **MCP:** use `https://forge.brainhive.nl/mcp` with Streamable HTTP and the same bearer token. The **Access keys** page also shows the endpoint and client setup instructions.

See the [LoopForge workflow setup](README.md) and the [Fabro workflow](../nix/fabro/plan-and-review/) for their definitions and operating instructions.
