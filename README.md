# Software Factory

Software Factory coordinates agent-assisted development in Git worktrees. **Plan Review** is the first workflow: Pi drafts a plan from a Kaneo ticket, a human reviews that exact version, and Pi waits for the decision and continues in the same worktree.

The `software-factory` binary serves the web UI and the `plan_review` MCP tools. Both processes share one SQLite database. Existing checkouts, MCP registrations, `AGENTS_*` settings, and `.agents/plans.sqlite3` are unchanged by the rename.

## Start all three services

From this checkout, run `devenv up`. It builds Software Factory once and starts `factory-web` (port 8401), `factory-mcp` (port 8402), and `factory-worker` against the same `.agents/plans.sqlite3`. The worker stays idle if no agent runner is configured. Stop any manually started instances first, or set `AGENTS_PORT` and `AGENTS_MCP_PORT` to free ports before running `devenv up`.

## Run Fabro locally with Codex

`devenv up` starts Fabro alongside Factory. To start only Fabro in the background, run `devenv processes start fabro`. Run history, server settings, and automatically generated local credentials live under `.devenv/fabro`; nothing needs to be configured manually.

On dev-01, open `http://dev-01.brain.hive:8410` from a device connected to NetBird. Fabro binds only to dev-01’s NetBird interface; on other hosts, it binds to loopback at `http://127.0.0.1:8410`. The Fabro CLI is signed in automatically. To sign in to the browser on first use, run `fabro-token` from `devenv shell` and paste the token into the login page.

In `devenv shell`, sign in to Codex once if `codex login status` says you are not logged in. Fabro uses the same user's saved Codex login; it doesn't need its own OpenAI provider configuration. Then run a task from a dedicated Git worktree:

```sh
cd /path/to/your/task-worktree
fabro-codex "Fix the duplicate notification and run the relevant tests"
```

This runs the [local Codex workflow](nix/fabro/codex.fabro.in) directly in that worktree. Review the uncommitted changes when it finishes. The workflow does not create checkpoint branches or publish a PR. Fabro's local execution mode is not a host security boundary; run only trusted workflows and repositories.

If a process manager started before Fabro was added is still running, use `devenv shell -- fabro-local` to start Fabro in the foreground without interrupting Factory. Stop it with Ctrl+C before starting a new process manager that includes Fabro.

### Plan a ticket with human review

In a devenv shell, save the ticket title, description, constraints, and acceptance criteria as a Markdown brief. It can be copied from Kaneo; Fabro does not fetch or update the ticket. From the target Git worktree, run:

```sh
fabro-plan /path/to/ticket.md
```

Open the printed Fabro run URL. Codex inspects the worktree read-only and submits a title and Markdown body through the `submit_plan_draft` tool. Factory Next saves the submitted draft only after the agent turn succeeds; chat and progress output are not part of the plan. Fabro runs an independent Codex review of that exact draft against the ticket and ADRs from the starting Git commit. The reviewer uses Factory's ADR rules and judges whether the plan is ready, needs changes, or needs a human decision.

Actionable findings or a check error send the draft back to Codex for up to five automatic revisions per run. A ready verdict, a human decision request, or an exhausted budget pauses for your review. The Fabro gate shows the plan URL and check feedback; an error is not a pass. Type feedback in the Fabro gate to request another draft, choose **Approve plan** to finish, or choose **Reject plan** to stop without approving. Fabro records the rejection as an interview answer and ends the run as failed. Human feedback does not reset the automatic budget. Approval does not implement anything or create a review in the original Factory.

Fabro saves the workflow with each run. After updating the workflow, open a fresh `devenv shell` and start a new `fabro-plan` run; retrying an older run reuses its saved workflow.

`devenv up` starts Factory Next on port 8411. For an already-running process manager that doesn't know about it, run `cargo build --locked --bin factory-next` in a devenv shell and then `factory-next-local`. Publishing and raw draft access are loopback-only; on dev-01, rendered pages are accessible through private NetBird by possession of their unlisted link. Keep links private. Plan drafts are stored in `.devenv/state/factory-next/plans`. The current publishing adapter requires Fabro and Factory Next to run on the same host.

## Start the review server

From this repository:

```sh
nix run .
```

By default this binds only to `127.0.0.1:8401` and stores plans in `.agents/plans.sqlite3`.

### NetBird on dev-01

On dev-01, `devenv up` binds Web to the NetBird IPv4 address resolved from `dev-01.brain.hive`. Open `http://dev-01.brain.hive:8401`; MCP still listens on loopback. Without the OIDC configuration below, the app has no authentication; the Host check is not access control.

If starting Web manually, bind it to the NetBird interface:

```sh
netbird_ip=$(getent ahostsv4 dev-01.brain.hive | awk 'NR == 1 {print $1}')
nix run . -- --bind "$netbird_ip" --review-host dev-01.brain.hive
```

Use the same `--review-host` (`AGENTS_REVIEW_HOST`), `--port` (`AGENTS_PORT`), and `--db` (`AGENTS_DB`) for the web and MCP processes so Pi returns the right URL. `--bind` (`AGENTS_BIND`) only affects the web listener. Make the DB path absolute if Pi starts in another repo.

To also allow a trusted LAN, set `lan_bind` to the server's private LAN IPv4 address in the local Factory config (under `[web]` in `~/.config/software-factory/factory.toml`) and restart `factory-web`. With a non-loopback primary listener, Factory listens on that additional address at the same port and accepts its exact Host and same-origin requests. NetBird remains the canonical review URL, and MCP stays on loopback. Only enable this on a trusted network: LAN clients can read reviews and record decisions without authentication.

### Require Pocket ID for the web UI

Put Factory behind a private HTTPS reverse proxy that preserves the browser's `Host` header. With OIDC enabled, Factory binds only to `127.0.0.1`, so run the proxy on the same host. The certificate must be trusted by the browser. In Pocket ID, create a **public** OIDC client, restrict it to the users or groups allowed to review, and register exactly `https://factory.example.com/auth/callback` as its callback URL. Factory uses authorization code flow with S256 PKCE; no client secret is needed.

Add this to the trusted Factory config (`~/.config/software-factory/factory.toml`):

```toml
[web.oidc]
issuer = "https://id.example.com"
client_id = "<Pocket ID client ID>"
public_url = "https://factory.example.com"
```

Use the issuer URL advertised by Pocket ID and the actual HTTPS origin of Factory (no path). Restart `factory-web` to enable sign-in. Every web route except the sign-in callback requires a session, including downloads and live events. The HTTP/LAN aliases are disabled. Sessions last eight hours and are cleared on restart. OIDC gates access only: recorded decisions still use the server's configured Git reviewer name.

MCP and the worker do not sign in or contact Pocket ID. Give the MCP process the same Factory config and restart it so it returns the HTTPS browser links. When OIDC is on, a plain CLI download of a trace PNG will require a browser session; the Pi publication workflow can fall back to a text summary. Omitting `[web.oidc]` leaves the existing unauthenticated behavior in place.

## Mirror Room chat to Slack

Enable [Incoming Webhooks](https://api.slack.com/messaging/webhooks) in a Slack app and create a webhook for the channel you want. Put the URL in a private file and set `slack_webhook_file = "/absolute/path/to/slack-webhook"` under `[web]` in the trusted `factory.toml`, then restart `factory-web`. Alternatively set `AGENTS_SLACK_WEBHOOK_URL` in the **web server's environment**; it takes precedence over the file. Leave both unset to disable mirroring. Treat the URL as a secret; don't commit it. The webhook's Slack configuration selects the channel.

Factory posts new Room chat activity from the shared database, even when nobody has the Command Room open. Existing events aren't replayed. Delivery is best effort: failures are logged without the webhook URL and aren't retried, and activity while the web server is offline isn't sent. Messages include activity titles, repository and ticket context, and review links when available, so use a channel allowed to see that information. Review links still require access to your Factory host.

## Connect Pi in a ticket workspace

From this checkout, run one reusable MCP server in a second terminal:

```sh
nix run . -- mcp-http --review-host dev-01.brain.hive
```

Omit `--review-host` if the browser also runs on the server. Use the same `--db`, `--port`, and `--review-host` as the web process. The MCP listener is separate: `127.0.0.1:8402` by default, configurable via `--mcp-port` or `AGENTS_MCP_PORT`. It is unauthenticated and loopback-only even when the web UI is reachable over NetBird. Run Pi on the same host, or privately SSH-forward this port; submitted worktrees must be on the MCP server host.

Register it once in Pi, then start Pi normally in any Git worktree:

```sh
pi mcp add plan_review --url http://127.0.0.1:8402/mcp
pi mcp list
pi --skill /absolute/path/to/checkout/pi/skills \
   --extension /absolute/path/to/checkout/pi/extensions/plan-follow.ts
```

If a trusted project already has a local `plan_review` entry, use `pi mcp remove --local plan_review` from that project so the global HTTP entry can take effect. Reload Pi after changing the MCP config. For stdio, use `software-factory mcp`. Nix also keeps `bin/agents` as an alias for old stdio configurations.

Run `/skill:factory-submit <ticket>` in the **Git worktree where the ticket will be implemented**. Open the link Pi posts and approve the plan or request changes. Leave Pi open: the `plan-follow.ts` extension shows the review status in Pi's footer and watches in the background without keeping the model turn running. It wakes Pi for a browser decision or actionable agent findings. The watch uses the same local HTTP service and `AGENTS_MCP_PORT` as the implementation integration. Use `/factory-follow-stop` to stop watching, or rerun the skill in the same worktree after closing or reloading Pi. A status-only watch does not authorize implementation.

Expand **Cancel plan** in the decision card to cancel the current plan, even after approval. Cancellation is final and preserves the previous decision. Pi won’t proceed with a cancelled plan, but cancellation won’t stop or undo work already underway. The ticket workspace still needs its usual Kaneo and GitHub setup.

For plan review, the MCP server exposes `submit_plan`, `get_plan_status`, and `wait_for_review`. Restart the MCP server and reload Pi after upgrading. Each background wait holds its request open for up to 20 seconds and returns early on a decision or a check status change (when passed the latest `check_cursor`). Pi posts the review link immediately and follows check-driven revisions as the watch wakes the agent. On a plan revision, the check receives its previous findings to verify whether they were fixed. Superseded versions are rejected. Submissions are idempotent and revisions must name the current version. `get_plan_status` returns the exact version’s `checks`, including each check’s `kind`, `status`, details, and any findings. Pi can resume a unique pending plan by its Git worktree and use actionable findings to submit a new version while the current one is still pending; this does not replace browser approval. Use **Versions** on a plan or **Revisions** on a code review to browse ten entries per page. Older versions remain readable but cannot record a decision.

Plans are bound to a Git worktree, branch (or detached HEAD), and exact base commit. Existing plans created before Git tracking stay readable, but the skill must submit a Git-based revision before implementation. The review UI displays short repository names and links GitHub remotes as `org/repo`. Checkouts under `github.com/org/repo` also show the GitHub icon, but aren’t linked if no remote is configured.

## Configure the workflow

Factory keeps the familiar **plan → approve plan → implement → agent review → approve revision** sequence unless configured otherwise. Put `[workflow]` in the same trusted `factory.toml` as the reviewer settings:

```toml
[workflow]
stages = ["plan", "approve_plan", "implement", "agent_review", "approve_revision"]
max_automatic_revisions = 3 # Plan review: 0–10; default 5

[workflow.repositories."github:example/service"]
stages = ["implement", "agent_review", "approve_revision"]

[workflow.repositories."github:example/sandbox"]
stages = ["implement", "agent_review"]
max_automatic_revisions = 1
```

Stages may be omitted, but cannot be reordered or repeated. `implement` is required and `approve_plan` requires `plan`. A plan without a browser gate is a draft used for implementation, not a human-approved plan. Plan checks run only for workflows with plan review; `agent_review` controls checks on code revisions. The existing `[builtin_agents]` and `[[workflows]]` options still select and configure reviewers. Absolute checkout selectors take precedence over GitHub selectors, which are matched against the actual local origin.

Set `finding_pickup = "human"` under `[workflow]` or a repository override to wait for a reviewer to select root-cause groups and request changes. This mode requires `approve_revision` when `agent_review` is enabled. The default, `"automatic"`, lets an authorized agent pick up actionable groups within each finding’s retry budget. Code review shows individual checks while they run, then switches live to the grouped findings and passed/skipped totals. Expand a group to see the root-cause summary and links to its source reports. Actionable groups are included in requested changes by default; click × to dismiss an issue across revisions wherever Factory matches its stable ID. A dismissed issue stays out of automatic rework and requested changes until you choose Undo under **Dismissed issues**. A reviewer can also request changes with free-text feedback or approve without selecting groups.

Restart Factory after changing the TOML. New runs freeze their stage list, pickup mode, and plan budget; existing runs keep theirs. Previously saved plans without a workflow record retain the default. Set `max_automatic_revisions = 0` to disable automatic rework on both plans and code. Positive values set only the plan review budget.

Code review records stable issue IDs, occurrences, grouped human decisions, attempts, and revision-level finding counts in SQLite. New findings get three automatic fix attempts. A reviewer’s request to fix a selected finding starts a ten-attempt budget for that occurrence, including the first response to the request. Approving a revision accepts its current findings as-is; it does not grant retries. A verified fix that later recurs keeps its issue ID and starts a fresh three-attempt occurrence. A fix is verified only if it was attempted and the checks that reported it pass without reporting it again. Factory pauses after three consecutive automated revisions where most findings are new or recurring and those introductions equal or outnumber verified fixes. The review shows each finding’s budget and whether the churn guard has paused automation. Upgraded databases seed the latest completed check results; old attempts are not attributed to findings retroactively.

When the agent pauses code rework for a human decision, it posts a comment on the current revision explaining the blocker and the decision needed. A selected final approval waits until scheduled agent checks finish, but findings are advisory to the human reviewer.

Pi uses `start_workflow` for authorized new work. A planless workflow records the Git base and worktree without writing a plan; submit its exact committed revision without a `plan_version_id`. A workflow without `approve_revision` can complete at its committed snapshot **without human approval**. This does not authorize pushing or opening a PR, and no approval image can be published for it. If checks need attention and no automatic rework applies, Factory reports that instead of marking the workflow complete.

At any stage, the harness can create a separate Kaneo ticket and call `record_follow_up` with its stable ID, the stage, and a reason explaining what will not be fixed there. The link is stored on the Factory work item, appears on its plan and code reviews, and can be retrieved with `list_follow_ups` even before the first submission. Follow-ups do not dismiss findings or change review decisions.

## Browse plans

For an example of a reviewer-facing plan with explicit design choices, a Mermaid flow, and verifiable outcomes, see [Separate public and Premium reads](examples/plans/public-and-premium-reads.md).

The home page lists the latest version per ticket. Search by ticket, repository, board, or contributor, and filter by repository, Kaneo board, and decision. Pi snapshots ticket and board metadata when it submits; existing plans without metadata remain readable. Each new version requires the model ID used for the plan. The run summary shows the actual harness and release version (with icons for pi.dev, Claude Code, and Codex CLI), the model, and the requester. The Pi skill passes the version from `pi --version`. Other clients can pass `harness: {name, version}`; when omitted, only recognized native clients may supply the fallback identity. MCP bridge names and versions are stored separately and shown as **MCP client**, not as the harness. Pi also submits its session ID and reasoning level when available. The model comes from the client’s selected model, not from inference about an upstream router. The requester’s `user.name` and `user.email` come from Git config in the submitted worktree. HTTP resolves it on the server host; stdio also requires the MCP process to have been launched in that worktree. The run summary is read-only. Older plans show only what was recorded. Reviews and cancellations are attributed to the web server’s Git `user.name`, read at startup. Without a valid name, the server remains browseable but cannot record decisions. This is attribution, not an individual identity: anyone with web access can act under that configured name.

The plan **Overview** shows automated checks and reviewer feedback above the document. **Agent details** and **Git details** are in the sidebar. The **Changes** tab shows a line-by-line diff of the plan text against its previous version, with long lines wrapped. Plan bodies render Markdown and fenced `mermaid` diagrams. Plans also support collapsed `<details>` blocks with a plain-text `<summary>` on the next line and a blank line before and after the Markdown body. Other raw HTML is displayed as text, external images are blocked, and an invalid diagram stays visible as source. Mermaid (12.4.1) is bundled locally and loaded only when a plan contains a diagram. See `src/assets/mermaid.LICENSE`.

Plan versions can carry **Attachments**, shown below the plan and above reviewer comments. Images open from small thumbnails, Markdown appendices expand in place, and links open only when clicked. **Changes** lists attachments added, removed, or replaced since the preceding version, even if the plan text is unchanged. File contents are snapshotted; a linked page can change. Attachments are for human review and are not sent to automated reviewers. Anyone who can access the review server can view its attachments.

Pass up to 10 entries in `submit_plan.attachments`, with up to 25 MiB of file contents total and up to 64 KiB per Markdown appendix. Names must be unique within the version. Omit the field on revisions to keep the preceding version's attachments. Pass the complete new list to replace it, or `[]` to remove everything.

```json
[
  {"kind":"image","name":"Review mockup.png","media_type":"image/png","base64":"<standard padded base64>"},
  {"kind":"markdown","name":"Accessibility notes.md","content":"## Keyboard navigation\nTab order follows the layout."},
  {"kind":"link","name":"Tracking issue","url":"https://example.com/issue/42"}
]
```

Images support PNG, JPEG, and WebP. Build requests containing image data programmatically rather than pasting encoded bytes into the model context.

To leave a general note, call `add_plan_comment` with the exact plan `version`, `body` (Markdown, up to 4,096 bytes), and the agent’s `harness` identity if the MCP client is a bridge. Read the thread with `list_plan_comments({"version": 7})`. Notes stay on that version and do not change decisions or trigger checks. When code review leads to a new plan version, the Pi skill posts a note on that version linking the source code review and summarizing what changed.

## Review changes locally

Open **Review code** from the plan page. **Overview** shows automated checks followed by agent comments. **Revisions** lists each round by its optional `submit_revision.title` (a single line, up to 120 characters), falling back to the Git commit subject; **Changes** shows the file-by-file diff and patch download. Revision metadata and decisions stay in the sidebar.

To leave a general note, call `add_revision_comment` with the exact `revision_id` from submission, `body` (Markdown, up to 4,096 bytes), and the agent’s `harness` identity if the MCP client is a bridge. Read the thread with `list_revision_comments({"revision_id": 7})`. Comments never change check results or approval state. Use the optional `submit_revision.verification` note only for evidence that automated checks should receive at submission time. Existing evidence stays visible as the first comment.

`submit_revision.attachments` accepts the same image, Markdown, and link entries and limits as plan attachments. They appear in **Links** on the exact revision and stay out of automated checks. Unlike plan attachments, code attachments do not carry forward: resubmit any evidence that still applies. **Changes** lists added, removed, and replaced attachments relative to the preceding revision, regardless of the Git comparison range.

After implementing the current approved plan, the Pi skill submits the clean, committed worktree via `submit_revision`. Pass the actual harness/model metadata, the exact Git HEAD, and the full local ref for the intended PR target, such as `refs/remotes/origin/main`. Software Factory computes the merge base and keeps the base, head, and target reachable under local `refs/software-factory/snapshots/` refs. It does not fetch, push, or open a PR. `get_revision_status` lets another session resume. Pi watches through `factory_watch_review`; other MCP clients can use `wait_for_revision_review`. Restart both the web and MCP servers from the updated checkout, then reload Pi to discover the new tools.

The Pi skill follows check updates and browser decisions for pending code revisions. In the full workflow it can fix concrete in-scope findings and submit a new revision before a human requests changes. At the automatic revision limit, Pi keeps watching for browser feedback without making more edits.

On code reviews, agents must cite the base-to-head change or missed requirement before a finding can trigger rework. Relevant pre-existing issues belong in follow-ups; accepted trade-offs can be omitted. Agents recheck the preceding revision’s actionable findings and summarize verified fixes. Only current findings are shown in the check results; earlier results stay in revision history. Plan and revision Overview tabs update check results live while checks are running; other review content is not refreshed automatically.

The Pi skill checks approval and the published head and target before letting the normal PR workflow proceed. Software Factory does not intercept manual Git pushes. Factory stores the Git commit IDs, not the diff. The web server generates previews and temporary patch downloads from those commits on its host. Code review and retrospective agents receive bounded patches, not a full clone or raw transcript. Keep it private: anyone with web access can read the diffs and record decisions.

After opening a PR, call `record_publication` with the approved `revision_id` and the verified GitHub `pr_url` and `head_sha`. An approved ticket with a recorded PR appears under **Completed**, even if checks have findings. This also works for an existing merged PR: supply the PR head SHA, not the merge commit. Factory does not query GitHub when recording publication. Revision status includes the latest recorded publication under the same plan, so a resumed session can find the PR even after its head advances.

After publishing an approved revision, Pi must run the `watch-ci` skill in the same turn. Publication and the retrospective are not CI completion. Small, in-scope CI/CD repairs can be pushed directly to the existing PR and watched on the new head. Submit substantial repairs as a new Factory revision immediately after verification and before pushing; once approved, update the same PR and resume CI monitoring.

Recording publication starts a separate, non-blocking retrospective once per PR. Open **Retro** on a published item under **Completed** to see its report status, summary, and metrics. Use `list_publication_reports` in MCP to read saved reports across workflows (25 at a time). Each includes plan submissions, code submissions and rework rounds, automatic rework, elapsed wall time, and recorded human approvals, change requests, and cancellations. Elapsed time ends when Factory records publication; backfilled reports without a publication timestamp end at approval and are labeled accordingly. Older workflows without a start timestamp are measured from their first saved submission. Unrecorded human work is not counted.

The report agent uses `review_model` and compares the review trail with a bounded final diff, final check summaries, and verification notes linked on the same head. The worker also reads GitHub checks once at generation time, and only uses them if the PR head matches. Unavailable signals are not treated as failures; no full plan or raw transcript is sent. The retro describes what happened, what the evidence taught us, and one concrete improvement to try. Without an agent runner, Factory saves the metrics and skips the narrative. The phase does not change approvals or post anything to GitHub.

### PR traceability image

`GET /tickets/{ticket_id}/traceability.png` generates a compact, live PNG using the stable ticket ID (not the display key). It shows only the current plan and its latest code revision, with reviewer names, Europe/Amsterdam decision timestamps, the implementation model, and up to eight named code check results for that exact commit. Self-reported checks are labeled separately from Factory agent checks. No feedback text, source, paths, or email addresses are included.

Revision status also returns `traceability_image_url` (`/revisions/{revision_id}/traceability.png`). This endpoint returns `409` unless the exact revision is the latest current human-approved revision. This includes planless revisions when their workflow requires human approval. The Pi skill requires a native GitHub attachment of that PNG when creating a PR; do not expose the private Factory service to GitHub. Reviewer names are configured Git attribution, not authenticated identities. Non-Nix installations need `rsvg-convert` on `PATH` and a fontconfig setup with DejaVu Sans.

## Review a commit or GitHub PR from the CLI

Install just the review CLI with Nix from this checkout:

```sh
nix profile install .#factory-review
factory-review --config /trusted/factory.toml \
  --repo /path/to/checkout --base origin/main --head HEAD --format markdown
```

You can also run it without installing with `nix run .#factory-review -- --base origin/main --head HEAD`. If you already have the full Factory CLI, `software-factory review` still works.

`factory-review` runs Pi directly with the configured reviewers, concurrency limit, and final grouping agent. It needs Git, Pi, and model credentials, but does not open SQLite, start a service, or use a shared worker. The command resolves both revisions and reviews the merge-base-to-head diff from a temporary checkout of the exact head, ignoring working-tree changes. No plan is required; the plan-alignment reviewer is not scheduled.

Use `--format json` for the pinned commit IDs, per-check results, and grouped findings. `--format github-actions` appends Markdown to `GITHUB_STEP_SUMMARY` when set (otherwise it prints it), and emits one warning or notice per group when a source report points to a verified added line. Other groups still appear in the summary. Findings are advisory and do not fail the command. Agent errors, including a failed grouping run, produce a partial report and a nonzero exit status.

To try contextual triage in standalone review, pass `--review-context /trusted/review-decisions.txt`. Use text you trust outside the PR checkout to record the intended behavior, explicit non-goals, and accepted trade-offs. Do not copy untrusted PR text into this file as policy. The grouper can defer a finding only by citing a verbatim excerpt; the finding stays visible as a follow-up. Unchanged groups still use the normal review rules.

For GitHub Actions, install the binary and Pi from trusted sources, supply the review config and credentials from outside the PR checkout, and fetch enough history to resolve the PR's exact base and head SHAs. With those prerequisites in place, the review step can use:

```yaml
- name: Factory code review
  env:
    BASE_SHA: ${{ github.event.pull_request.base.sha }}
    HEAD_SHA: ${{ github.event.pull_request.head.sha }}
  run: |
    factory-review --config "$RUNNER_TEMP/factory.toml" \
      --base "$BASE_SHA" --head "$HEAD_SHA" --format github-actions
```

No PR write permission is needed. Only send source to an approved model provider. Do not execute code or load configuration from an untrusted PR in a job that holds review credentials; do not expose credentials to fork jobs.

## Adopt an existing GitHub PR

On the web **Overview**, select **Adopt GitHub PR** and paste the PR URL. Factory reads the title, description and commit IDs with the host's authenticated GitHub CLI, and fetches the exact PR head and base into a managed checkout next to the database. Keep those checkouts when backing up the database. Use **Sync PR** on the latest review to fetch again. If the head or base changed, Factory opens a new revision and keeps the previous decision on its pinned snapshot. If unchanged, it keeps the current revision and queues any applicable checks that have not yet been recorded. After approving the latest revision, use **View traceability image** or **Download PNG** to manually attach it to the original PR. Factory does not post to GitHub.

Enable private and internal repositories in the trusted `factory.toml` (`~/.config/software-factory/factory.toml` by default), then restart the web server:

```toml
[web]
private_repos = ["owner/repo", "owner/another-repo"]
```

Anyone with web access can adopt and read PRs from those repositories if the host's GitHub credentials permit it. Enable only repositories you intend to share with all web reviewers.

To attach Kaneo context, ask the `factory-submit` skill in Pi to adopt a GitHub PR URL for a Kaneo ticket. Pi reads the ticket, PR discussion, and diff and submits a source-linked summary via `adopt_pull_request`. Use a checkout of the PR’s base repository on the MCP host. The server verifies the locally fetched PR head and pins the supplied target and head commits. It never writes to GitHub or changes the checkout’s current branch.

Adopted revisions are labeled **Adopted from GitHub** in the overview and code review. They have no plan. Factory queues the configured code-review checks for their pinned diff, skipping the built-in plan-alignment check. These are Factory checks, not imported GitHub CI results. Review the pinned diff, approve or request changes locally (leave feedback blank if someone else is picking up the changes), and use **Copy GitHub summary** to paste Markdown into the existing PR. When automated checks have findings, use **Copy Pi review prompt** and paste it into your local Pi session. Pi can use your GitHub CLI login to verify inline placements and ask which findings to include before submitting one GitHub Request changes review. Factory only copies the prompt; it does not post to GitHub. Tickets already using the plan workflow can’t be adopted.

## Continue an implementation from your harness

Start the plan workflow from Pi as above or use MCP from another harness. Software Factory tracks continuation for the exact approved plan and worktree. Pi's `plan-follow.ts` reports when an authorized implementation turn ends without a submitted revision; Factory decides whether to continue in that session, pause, or switch to code review of an existing revision. It pauses after two consecutive unchanged worktree observations or eight automatic continuations. Only a worktree fingerprint is sent, not source or command output. The Pi integration uses the same loopback HTTP service as MCP; set `AGENTS_MCP_PORT` in Pi's environment if it isn't 8402.

Other harnesses can call `report_implementation` with `ticket_id`, `plan_version_id`, `worktree_root`, and `event = "turn_ended"` plus a SHA-256 `progress` fingerprint. Use `event = "blocked"` with a concrete `reason` for a decision that needs the user, and `event = "resume"` to clear a recorded pause after explicit authorization. This does not launch a new harness if Pi has exited or disconnected, and it does not change plan or revision approval rules.

## Run configured agents

Software Factory automatically reads `~/.config/software-factory/factory.toml` at startup. Copy [`examples/factory.toml`](examples/factory.toml) and [`examples/prompts/`](examples/prompts/) into that directory, outside the reviewed checkouts, and edit the example paths and model. Setting `pi` and `pi_agent_dir` enables the built-in checks without any workflow entries. Without a configured runner, agent checks stay off. `--config /absolute/path/to/factory.toml` or `AGENTS_CONFIG` overrides the default location.

Configure an installed Pi with RPC support and give it a dedicated `pi_agent_dir`. Provider API keys explicitly listed under `credential_env` are forwarded from the worker process environment; Pi can also use its dedicated auth configuration. Don’t point it at the implementer’s Pi profile.

With `devenv up`, the dedicated worker claims jobs. If you start Web and MCP manually, the web server runs the worker by default. To run it separately, start `software-factory web --no-worker` and `software-factory worker`. Use the same config and database for all processes.

MCP enqueues runs transactionally for each new plan version or code revision that matches a workflow. Up to five agent checks run concurrently per database by default. Override this with the top-level `max_concurrent_checks` setting; use the same value for all workers sharing a database. A check waits for the same agent’s check on the preceding plan version or revision so it can see any prior findings. Set `repositories = ["github:owner/repo"]` to match a checkout by its GitHub `origin`, or use an absolute checkout path to bind to one exact local Git repository. Both work with linked worktrees. GitHub selectors match the actual repository’s local Git config (case-insensitive), not the repository name supplied in a plan. The origin is editable, not proof of GitHub ownership; use an absolute checkout path if that matters for your trust boundary. If multiple rules for the same agent match, the first rule wins. Built-in and custom agent checks default to 10 minutes (600 seconds), including Group findings. Set `timeout_seconds` on an agent to use a shorter limit. Each new run records the configured profile and prompt. Restart the stack after config changes; queued runs keep their original profile and prompt.

- `on = "plan.submitted"` reviews the exact submitted plan version. Optional `adr_paths` are read from the plan's recorded base commit. Pi gets the plan as input and starts with an empty working directory and no tools. No diff or source checkout is included. Results appear above the plan on **Overview**.
- `on = "revision.submitted"` receives the approved plan, the verification note, and a bounded list of changed paths with statuses, and bounded text patches from the pinned base to head. Path filters apply to both. The input flags incomplete patches when files are too large, non-text, or outside the diff budget. Optional `adr_paths` are read from the revision's recorded target commit. Pi runs in a fresh checkout of the exact submitted head commit, not the current branch or live checkout. Results appear on **Overview**.

Built-in checks run on new plans or code revisions in every submitted repository unless disabled or scoped explicitly. Only submit repositories whose source the configured model provider may receive.

| Built-in agent | When it runs | What it reviews |
| --- | --- | --- |
| `builtin:adr-review` | Every plan in the plan approval stage | Checks the plan against existing architecture decisions and flags decisions the plan should add, update, or supersede. |
| `builtin:plan-alignment` | Every revision | The pinned implementation against the exact approved plan. |
| `builtin:language-go` | Changed paths match `**/*.go` | Material Go issues, using [Effective Go](https://go.dev/doc/effective_go/) as a guide. |
| `builtin:language-rust` | Changed paths match `**/*.rs` | Material Rust issues, using the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/) as a guide. |
| `builtin:language-javascript` | JS/TS changes (`.js`, `.jsx`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`) | JavaScript and TypeScript correctness, with [Effective JavaScript](https://effectivejs.com/) as a guide and live MDN and TypeScript Handbook references. |
| `builtin:language-python` | Changed paths match `**/*.py` or `**/*.pyi` | Python correctness, including runtime behavior, async and resource management, and stub accuracy. |
| `builtin:framework-react` | Same JS/TS paths; ignores changes unrelated to React | React components and hooks, with live [react.dev](https://react.dev/) Learn and API documentation. |
| `builtin:github-workflows` | Changed paths are under `.github/workflows/` | GitHub Actions trigger and job behavior, permissions and trust boundaries, dependency pinning, and deployment safety. |
| `builtin:helm` | Changed paths match chart metadata, templates, or standard values files (including `values-*.yaml` and `values-*.yml`) | [Helm chart best practices](https://helm.sh/docs/chart_best_practices/), including rendered field types, declarative values, and whether documented lifecycle operations match the chart’s workload strategies. |
| `builtin:owasp` | Every revision; only reviews applicable web and API controls | [OWASP Top 10:2025](https://owasp.org/Top10/2025/) and [OWASP ASVS](https://owasp.org/www-project-application-security-verification-standard/) control failures, not general security. |
| `builtin:security-by-design` | Every revision; scoped to the submitted work | Trust boundaries, least privilege, isolation, secure defaults, and failure behavior. |
| `builtin:privacy-by-design` | Every revision; only reviews relevant personal-data changes | Data minimization, purpose, disclosure, retention, and deletion. |

Path globs are repository-relative Git globs. They include tests and deletions and filter the changed-path list before its size limit is applied. A mixed revision can run several checks. Reviewers can still read related files in the pinned checkout. Override `path_globs` under `[builtin_agents.helm]` to cover values files that use a different naming convention.

The built-ins default to `anthropic/claude-sonnet-4-6`, read-only source tools for revision reviews, and no tools for plan reviews. Set `review_model` in the top-level config to choose a shared built-in model. Add only the fields you want to override under `[builtin_agents.<name>]`: `model`, `prompt_file`, `tools`, `timeout_seconds`, `path_globs` (an empty list matches every revision), or `enabled = false`. To restrict a built-in to specific repositories, add explicit workflow rules for its event; these replace its all-repository default. Remove old built-in workflow rules if you want the new default scope.

Code reviewers get the names and focus areas of the other agent checks selected for that revision. They use this to prioritize their own review, not to skip findings or assume another reviewer verified something. Reviews still run in parallel and do not receive peer findings. For a custom agent, set `review_focus` under `[agents.<name>]` to share a short, single-line scope description instead of just its name. The reviewer’s full prompt is not shared with peers.

**Group findings** runs last on plans and code revisions with agent checks. It groups and summarizes structured findings without tools or source access. Configure it under `[builtin_agents.group-findings]` with `model`, `prompt_file`, `timeout_seconds`, or `enabled = false`. Its default model is `openai-codex/gpt-6-luna`. Repository-specific `[[workflows]]` rules use the existing internal ID `builtin:flag-duplicates`; `duplicate_review_model` is still accepted as a fallback. A custom prompt must preserve the [structured output contract](src/prompts/flag-duplicates.md). On plans, grouped results retain the individual check reports; if grouping is disabled or fails, the individual checks are shown as before. On code revisions, ungrouped findings appear as separate groups.

For adopted PRs, **Copy as Markdown** exports one entry per root-cause group plus check status, and **Copy Pi review prompt** drafts at most one inline comment per actionable group at a verified location. Both use the same group summaries and source reports as the review page.

Revision checks distinguish findings that need action before approval from non-blocking follow-ups. A check with only follow-ups passes and does not trigger an automatic revision. Existing findings without a disposition keep their original behavior.

**Pilot: contextual review.** Set `contextual_review = true` at the top level of the trusted TOML and restart the worker. It is off by default. Code and adopted-PR re-reviews receive a bounded history of actual reviewer notes and remembered dismissals from the same review. Generated selections are not policy, and dismissing a group does not accept adjacent risks. When Group findings runs, it can mark a group as a non-blocking follow-up only with a quoted human decision. Plan reviews also receive earlier human notes from the same plan and its preceding code reviews. The grouper does not defer a plan finding that cites an ADR; independent rollout gaps still need their own evidence. Approval rules are unchanged. Put durable constraints in the reviewer notes when requesting changes; a one-off instruction to fix only one finding does not make the others accepted risks.

To retry the current pending plan from the trusted Factory host, run `software-factory retry-plan <version-id>` against the worker’s database. This replaces the saved agent results for that exact version with a new run using its recorded reviewer profiles. It refuses to interrupt queued or running checks and does not change the plan, decision, or rework budget. Reload the plan page to see the rerun.

Follow-up plan and code reviews receive the most recent earlier **Request changes** comment from the same plan or code review history, even if an intervening submission had no human decision. Agents use the comment to interpret the current submission, not to replace the approved plan. A comment doesn’t rerun an existing check.

ADR review reads up to 16 Markdown records from the plan’s recorded base commit. By default it looks in `ADR.md`, `adr/`, `adrs/`, `docs/adr/`, `docs/adrs/`, `docs/architecture/decisions/`, and `docs/decisions/`. To use different locations or select a specific set, add a `plan.submitted` workflow rule for `builtin:adr-review` with explicit `adr_paths`. Each readable record is limited to 32 KiB. Relevant records appear as expandable snapshots under **Links**, even when there are no findings. The check does not change the submitted plan or its attachments.

For other checks, omit `adr_paths` if none are needed. An explicitly configured ADR that cannot be read is a run error, not a submission or approval error.

The OWASP check uses a structured, diff-first prompt with [selected ASVS 5.0.0 requirements](src/prompts/owasp.md#pinned-reference-selected-owasp-asvs-500-requirements) bundled locally. It uses those excerpts for exact requirement citations, names the broader control area otherwise, and does not fetch OWASP documentation during review. A reference does not substitute for code evidence or establish compliance.

The JavaScript and React checks also enable `read_docs` by default. It fetches fixed public documentation pages by topic, without sending repository contents or following redirects. If documentation is unreachable, the reviewers can continue from the checkout. To disable network lookups for either agent, override its `tools` with just the source tools.

The event selects the input automatically; remove the old `input` field when upgrading. Use `tools = []` for plan reviews. For code reviews, enable only the Pi tools you want from `tools = ["read", "grep", "find", "ls"]` or use `tools = []` to disable them all. A Factory extension confines those tools to the temporary checkout; no shell, write tools, or Git metadata are exposed. Tracked symlinks are checked out as link text, and submodules are not fetched. This is a tool-level restriction, not an OS sandbox. Discovered extensions, MCP, and project context are disabled. The model receives the review inputs and any files it reads, so enable only repositories whose contents may be sent to that provider. Run the server with a suitably restricted account. Checks use a shared status: queued, running, passed, failed, skipped, or errored. Running checks update automatically on the review page. Code reviewers report material, evidence-backed findings only; low-severity and informational notes cannot fail code checks. A completed check passes with no findings and fails with findings; errors are shown separately. Review summaries and findings are advisory and do not block human approval after checks finish. Findings support short Markdown paragraphs, lists, and inline code; raw HTML is escaped and links and images are rendered as text. Runs lost to a worker crash are marked errored once their lease expires—not retried silently. There is no endpoint for arbitrary prompts or manually rerunning a check.

After checks finish, expand a check and click the **?** next to a finding. A separate Pi run uses `review_model` to explain the finding as if you’re new to the topic: what the reviewer noticed, why it may matter, and one thing to check next. It receives only the saved finding and its check name, with no tools or access to the full plan or code. The explanation appears inline and does not change the finding or review decision.

## Checks

```sh
nix flake check
nix develop -c cargo clippy --locked --all-targets -- -D warnings
```

The review page bundles [Basecoat’s Vega stylesheet](https://basecoatui.com/installation/) (1.4.5) locally. No frontend build or runtime CDN is needed. See `src/assets/basecoat.LICENSE` and `src/assets/tailwind.LICENSE`.

The GitHub mark is from [Primer Octicons](https://primer.style/foundations/icons/) (see `src/assets/octicons.LICENSE`).

Harness artwork is from [Lobe Icons](https://github.com/lobehub/lobe-icons) (`src/assets/lobe-icons.LICENSE`).
