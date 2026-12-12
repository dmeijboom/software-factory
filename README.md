# Software Factory

Software Factory coordinates agent-assisted development in Git worktrees. **Plan Review** is the first workflow: Pi drafts a plan from a Kaneo ticket, a human reviews that exact version, and Pi waits for the decision and continues in the same worktree.

The `software-factory` binary serves the web UI and the `plan_review` MCP tools. Both processes share one SQLite database. Existing checkouts, MCP registrations, `AGENTS_*` settings, and `.agents/plans.sqlite3` are unchanged by the rename.

## Start all three services

From this checkout, run `devenv up`. It builds Software Factory once and starts `factory-web` (port 8401), `factory-mcp` (port 8402), and `factory-worker` against the same `.agents/plans.sqlite3`. The worker stays idle if no workflows are configured. Stop any manually started instances first, or set `AGENTS_PORT` and `AGENTS_MCP_PORT` to free ports before running `devenv up`.

## Start the review server

From this repository:

```sh
nix run .
```

By default this binds only to `127.0.0.1:8401` and stores plans in `.agents/plans.sqlite3`.

### NetBird on dev-01

To listen on all IPv4 interfaces, including NetBird:

```sh
nix run . -- --bind 0.0.0.0 --review-host dev-01.brain.hive
```

Open `http://dev-01.brain.hive:8401`. The app has no authentication. `0.0.0.0` also listens on the LAN, and the Host check is not access control. Prefer binding just the NetBird interface:

```sh
netbird_ip=$(getent ahostsv4 dev-01.brain.hive | awk 'NR == 1 {print $1}')
nix run . -- --bind "$netbird_ip" --review-host dev-01.brain.hive
```

Use the same `--review-host` (`AGENTS_REVIEW_HOST`), `--port` (`AGENTS_PORT`), and `--db` (`AGENTS_DB`) for the web and MCP processes so Pi returns the right URL. `--bind` (`AGENTS_BIND`) only affects the web listener. Make the DB path absolute if Pi starts in another repo.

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
pi --skill /absolute/path/to/checkout/pi/skills
```

If a trusted project already has a local `plan_review` entry, use `pi mcp remove --local plan_review` from that project so the global HTTP entry can take effect. Reload Pi after changing the MCP config. For stdio, use `software-factory mcp`. Nix also keeps `bin/agents` as an alias for old stdio configurations.

Run `/skill:plan-review <ticket>` in the **Git worktree where the ticket will be implemented**. It replaces `/plan-start` and `/plan-resume`. Open the link Pi posts and approve the plan or request changes. Leave Pi running: it continues automatically on approval, or submits a revision and waits on the new link when changes are requested. If you interrupt Pi or close the session, run the same skill again in the same worktree to pick up the current decision.

Expand **Cancel plan** in the decision card to cancel the current plan, even after approval. Cancellation is final and preserves the previous decision. Pi won’t proceed with a cancelled plan, but cancellation won’t stop or undo work already underway. The ticket workspace still needs its usual Kaneo and GitHub setup.

For plan review, the MCP server exposes `submit_plan`, `get_plan_status`, and `wait_for_review`. Restart the MCP server and reload Pi after upgrading so the skill can discover the wait tool. The wait tool holds each request open for up to 20 seconds, returns early on a decision, and rejects superseded versions. Submissions are idempotent and revisions must name the current version. Use Version history on a review page to open older versions. They remain readable but cannot record a decision.

Plans are bound to a Git worktree, branch (or detached HEAD), and exact base commit. Existing plans created before Git tracking stay readable, but the skill must submit a Git-based revision before implementation. The review UI displays short repository names and links GitHub remotes as `org/repo`. Checkouts under `github.com/org/repo` also show the GitHub icon, but aren’t linked if no remote is configured.

## Browse plans

The home page lists the latest version per ticket. Search by ticket, repository, board, or contributor, and filter by repository, Kaneo board, and decision. Pi snapshots ticket and board metadata when it submits; existing plans without metadata remain readable. Each new version requires the model ID used for the plan. The run summary shows the actual harness and release version (with icons for pi.dev, Claude Code, and Codex CLI), the model, and the requester. The Pi skill passes the version from `pi --version`. Other clients can pass `harness: {name, version}`; when omitted, only recognized native clients may supply the fallback identity. MCP bridge names and versions are stored separately and shown as **MCP client**, not as the harness. Pi also submits its session ID and reasoning level when available. The model comes from the client’s selected model, not from inference about an upstream router. The requester’s `user.name` and `user.email` come from Git config in the submitted worktree. HTTP resolves it on the server host; stdio also requires the MCP process to have been launched in that worktree. The run summary is read-only. Older plans show only what was recorded. Review and cancellation names are editable, prefilled from the web server’s Git config. The app does not verify identities; anyone with access to it can review or cancel plans.

Plan bodies render Markdown and fenced `mermaid` diagrams. Raw HTML is displayed as text, external images are blocked, and an invalid diagram stays visible as source. Mermaid (12.4.1) is bundled locally and loaded only when a plan contains a diagram. See `src/assets/mermaid.LICENSE`.

## Review changes locally

Once a ticket has a recorded revision, open **Review code** from the overview or its plan page. Both show the latest revision and let you browse earlier rounds from **Revision history**. A revision opens on **Checks**; select **Changes** to see the file-by-file Git diff. Click a file header to collapse or reopen its diff. The info bar opens on **Run**, using the same metadata as Plan Review for the run that submitted this revision. **Snapshot** shows the Git range and change counts, and the decision box stays in the sidebar. Submit checks as `{ "name": "cargo test", "status": "passed", "details": "12 tests passed" }`; supported statuses are `passed`, `failed`, and `skipped`. Only structured check objects are supported. Only the latest pending revision of the current approved plan can receive a decision. Approval requires a readable, non-empty diff.

After implementing the current approved plan, the Pi skill submits the clean, committed worktree via `submit_revision`. Pass the actual harness/model metadata, the exact Git HEAD, and the full local ref for the intended PR target, such as `refs/remotes/origin/main`. Software Factory computes the merge base and keeps the base, head, and target reachable under local `refs/software-factory/snapshots/` refs. It does not fetch, push, or open a PR. `get_revision_status` lets another session resume and `wait_for_revision_review` waits for the browser decision. Restart both the web and MCP servers from the updated checkout, then reload Pi to discover the new tools.

The Pi skill checks approval and the published head and target before letting the normal PR workflow proceed. Software Factory does not intercept manual Git pushes. The web server reads the diff from the recorded worktree on its host. Keep it private: anyone with access to this unauthenticated server can read the diffs and record decisions.

## Run configured agents

Software Factory automatically reads `~/.config/software-factory/factory.toml` at startup. Copy [`examples/factory.toml`](examples/factory.toml) and [`examples/prompts/`](examples/prompts/) into that directory, outside the reviewed checkouts, and edit the example paths and model. A config with workflow definitions enables agent runs automatically; a missing file or a config without workflows leaves them disabled. `--config /absolute/path/to/factory.toml` or `AGENTS_CONFIG` overrides the default location.

Configure an installed Pi with RPC support and give it a dedicated `pi_agent_dir`. Provider API keys explicitly listed under `credential_env` are forwarded from the worker process environment; Pi can also use its dedicated auth configuration. Don’t point it at the implementer’s Pi profile.

With `devenv up`, the dedicated worker claims jobs. If you start Web and MCP manually, the web server runs the worker by default. To run it separately, start `software-factory web --no-worker` and `software-factory worker`. Use the same config and database for all processes.

MCP enqueues runs transactionally when a new revision is submitted. The worker runs at most one at a time per database. Set `repositories = ["github:owner/repo"]` to match a checkout by its GitHub `origin`, or use an absolute checkout path to bind to one exact local Git repository. Both work with linked worktrees. GitHub selectors match the actual repository’s local Git config (case-insensitive), not the repository name supplied in a plan. The origin is editable, not proof of GitHub ownership; use an absolute checkout path if that matters for your trust boundary. If multiple rules for the same agent match, the first rule wins. Each new run records the configured profile and prompt, and uses the revision's pinned diff, approved plan, and explicitly listed ADR files from the recorded target commit. Omit `adr_paths` if none are needed. A configured ADR that cannot be read is a run error. Restart the stack after config changes; queued runs keep their original profile and prompt.

The worker starts a fresh, tool-free Pi RPC session in a temporary directory, with extensions, MCP, and project context disabled. The model receives the review inputs, so enable only repositories whose contents may be sent to that provider. This is not an OS sandbox; run the server with a suitably restricted account. The UI shows queued, running, completed, or errored runs in **Checks**. Refresh the tab to see updates. Results are advisory, and runs lost to a worker crash are marked errored once their lease expires rather than retried silently. There is no arbitrary prompt or manual launch endpoint.

## Checks

```sh
nix flake check
nix develop -c cargo clippy --locked --all-targets -- -D warnings
```

The review page bundles [Basecoat’s Vega stylesheet](https://basecoatui.com/installation/) (1.4.5) locally. No frontend build or runtime CDN is needed. See `src/assets/basecoat.LICENSE` and `src/assets/tailwind.LICENSE`.

The GitHub mark is from [Primer Octicons](https://primer.style/foundations/icons/) (see `src/assets/octicons.LICENSE`).

Harness artwork is from [Lobe Icons](https://github.com/lobehub/lobe-icons) (`src/assets/lobe-icons.LICENSE`).
