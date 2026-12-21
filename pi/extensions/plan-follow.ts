import { createHash } from "node:crypto";
import { lstat, realpath } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

type Implementation = { server: string; ticket: string; version: number | null; paused: boolean };

type Review = {
  kind: "plan" | "revision";
  ticket_id: string;
  id: number;
  check_cursor: string;
  continue_workflow: boolean;
  wake_on_findings: boolean;
  revision_limit_reached?: boolean;
  max_automatic_revisions?: number;
};

type Activity = "fixing" | "waiting";

type Update =
  | { status: "pending" | "decided" }
  | { status: "workflow_finished"; stage: "complete" | "attention" }
  | { status: "checks_changed"; check_cursor: string; checks: { kind: string; status: string }[] };

function factoryUrl(path: string) {
  const port = Number(process.env.AGENTS_MCP_PORT ?? "8402");
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Invalid AGENTS_MCP_PORT.");
  return `http://127.0.0.1:${port}/${path}`;
}

type Action =
  | { action: "continue"; attempt: number }
  | { action: "paused"; reason: string }
  | { action: "review_revision"; revision_id: number };

async function reportTurn(pi: ExtensionAPI, watch: Implementation, cwd: string, signal?: AbortSignal): Promise<Action> {
  const git = async (args: string[]) => {
    const result = await pi.exec("git", args, { cwd, timeout: 5000, signal, maxBuffer: 8 * 1024 * 1024 });
    if (result.code !== 0 || result.killed) throw new Error("Could not inspect the implementation worktree.");
    return result.stdout;
  };
  const worktree = await realpath((await git(["rev-parse", "--show-toplevel"])).trimEnd());
  const hash = createHash("sha256");
  hash.update(await git(["rev-parse", "HEAD"]));
  hash.update(await git(["diff", "--binary", "--no-ext-diff", "--no-textconv", "HEAD", "--"]));
  const untracked = await git(["ls-files", "--others", "--exclude-standard", "-z"]);
  hash.update(untracked);
  for (const path of untracked.split("\0").filter(Boolean).slice(0, 256)) {
    try {
      const stat = await lstat(join(cwd, path));
      hash.update(JSON.stringify([path, stat.size, stat.mtimeMs]));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  const timeout = AbortSignal.timeout(5000);
  const response = await fetch(factoryUrl("implementation"), {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ ticket_id: watch.ticket, plan_version_id: watch.version, worktree_root: worktree,
      event: "turn_ended", progress: hash.digest("hex") }),
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
    redirect: "error",
  });
  if (!response.ok) throw new Error(`Factory declined the implementation update (HTTP ${response.status}).`);
  const action = await response.json() as Action;
  if ((action.action === "continue" && Number.isSafeInteger(action.attempt))
      || (action.action === "paused" && typeof action.reason === "string")
      || (action.action === "review_revision" && Number.isSafeInteger(action.revision_id))) return action;
  throw new Error("Factory did not return an implementation action.");
}

export default function (pi: ExtensionAPI, report = reportTurn, request = fetch, retryDelay = delay) {
  const statusKey = "software-factory";
  let implementation: Implementation | undefined;
  let authorizedPlan: { ticket: string; version: number } | undefined;
  let replacementPlan: typeof authorizedPlan;
  let watch: { controller: AbortController; label: string; phase: string; waiting: string; activity?: Activity; code: boolean; notice?: string; decided?: boolean } | undefined;

  function stop(ctx: ExtensionContext) {
    watch?.controller.abort();
    watch = undefined;
    ctx.ui.setStatus(statusKey, undefined);
  }

  function show(ctx: ExtensionContext, current: NonNullable<typeof watch>, phase: string) {
    current.phase = phase;
    ctx.ui.setStatus(statusKey, `${current.label} · ${phase}`);
  }

  function deliver(ctx: ExtensionContext) {
    if (!watch?.notice || !ctx.isIdle()) return;
    const content = watch.notice;
    if (watch.decided) watch = undefined;
    else {
      watch.notice = undefined;
      if (watch.code) {
        watch.activity = "fixing";
        show(ctx, watch, "Agent revising");
      }
    }
    pi.sendMessage({ customType: "software-factory-review", content, display: false }, { triggerTurn: true });
  }

  async function follow(review: Review, url: string, ctx: ExtensionContext, current: NonNullable<typeof watch>) {
    const { signal } = current.controller;
    const subject = { kind: review.kind, ticket_id: review.ticket_id,
      ...(review.kind === "plan" ? { version: review.id } : { revision_id: review.id }) };
    const authorization = review.continue_workflow
      ? "Continue the already authorized factory-submit workflow; recheck the exact review and worktree before acting. If the current decision is changes requested, address the human feedback. Code review uses per-finding retry budgets; plan review uses its own round budget."
      : "This is a status-only watch. Report the decision without editing or publishing.";
    const { code } = current;
    const resumePlan = !code && review.continue_workflow
      ? " Call get_plan_status with resume_implementation=true. If the exact plan is approved and still current, continue implementation in this turn."
      : "";
    const planLimitReached = !code && review.revision_limit_reached;
    let cursor = code ? "" : review.check_cursor;
    let retryMs = 1000;
    let reported: Activity | undefined;
    try {
      while (!signal.aborted) {
        let update: Update;
        try {
          const activity = current.activity;
          const response = await request(url, {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ ...subject, check_cursor: cursor,
              wake_on_findings: review.continue_workflow && review.wake_on_findings && !planLimitReached,
              activity: activity === "fixing" || activity !== reported ? activity : undefined }),
            signal: AbortSignal.any([signal, AbortSignal.timeout(25_000)]),
            redirect: "error",
          });
          if (response.status >= 500 || response.status === 429) throw new Error(`HTTP ${response.status}`);
          if (!response.ok) {
            const message = await response.text();
            if (!signal.aborted) {
              stop(ctx);
              ctx.ui.notify(`Factory stopped watching ${current.label}: ${message || `HTTP ${response.status}`}`, "warning");
            }
            return;
          }
          update = await response.json() as Update;
          reported = activity;
        } catch {
          if (signal.aborted) return;
          ctx.ui.setStatus(statusKey, `${current.label} · Reconnecting…`);
          await retryDelay(retryMs, undefined, { signal });
          retryMs = Math.min(retryMs * 2, 30_000);
          continue;
        }
        if (signal.aborted) return;
        retryMs = 1000;
        if (update.status === "workflow_finished") {
          stop(ctx);
          ctx.ui.notify(update.stage === "complete"
            ? `${current.label}: workflow complete. Human approval was not required. Nothing was published.`
            : `${current.label}: workflow needs attention. Check the review; nothing was published.`);
          return;
        }
        if (update.status === "decided") {
          ctx.ui.setStatus(statusKey, undefined);
          current.decided = true;
          current.notice = `A browser decision arrived for ${current.label} (${JSON.stringify(subject)}). Fetch its current status and confirm the exact ID before handling the decision. ${authorization}${resumePlan}${code && review.continue_workflow ? " If the revision was approved, follow the publication checks in factory-submit and run the watch-ci skill on the PR in the same turn; do not return to a Factory wait for ordinary CI repairs." : ""}`;
          deliver(ctx);
          return;
        }
        if (update.status === "checks_changed") {
          cursor = update.check_cursor;
          const agents = update.checks.filter((check) => check.kind === "agent");
          const pending = agents.some((check) => check.status === "queued" || check.status === "running");
          const failed = agents.some((check) => check.status === "failed");
          const problems = failed || agents.some((check) => check.status === "errored");
          if (code) current.waiting = problems ? "Review needed" : "Ready for review";
          if (pending && !planLimitReached) {
            current.phase = code ? "Checking" : "Agent checks running";
          } else if (!planLimitReached && review.continue_workflow && review.wake_on_findings && (failed || (code && problems))) {
            current.notice = `Agent checks finished ${failed ? "with findings" : "with errors"} for ${current.label} (${JSON.stringify(subject)}). Fetch its current status and follow the factory-submit skill. Assess concrete findings against the existing scope and ${code ? "per-finding retry budgets and churn status" : "automatic plan revision limit"}. ${code ? "If you pause code rework for a human decision, post the escalation as a comment on the exact revision before rearming with wake_on_findings=false." : "If the plan limit was reached, pass revision_limit_reached=true."} Do not push without approval.`;
            current.phase = code ? "Agent queued" : current.waiting;
            deliver(ctx);
          } else {
            current.phase = current.waiting;
          }
        }
        show(ctx, current, current.phase);
      }
    } catch (error) {
      if (!signal.aborted) {
        stop(ctx);
        ctx.ui.notify(`Factory review watch failed: ${error instanceof Error ? error.message : String(error)}`, "warning");
      }
    }
  }

  pi.registerTool({
    name: "factory_watch_review",
    label: "Watch Factory review",
    description: "Watch the exact pending Factory plan or code revision in the background. After calling this tool, finish the turn; do not poll. This watch replaces any previous review watch in the session.",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["kind", "ticket_id", "id", "check_cursor", "continue_workflow", "wake_on_findings"],
      properties: {
        kind: { type: "string", enum: ["plan", "revision"] },
        ticket_id: { type: "string", minLength: 1 },
        id: { type: "integer", minimum: 1, description: "Exact plan version ID or code revision ID, not its display number." },
        check_cursor: { type: "string" },
        continue_workflow: { type: "boolean", description: "True only for a user-authorized full workflow, not a status-only wait." },
        wake_on_findings: { type: "boolean", description: "False when only a human decision can unblock this review." },
        max_automatic_revisions: { type: "integer", minimum: 0, maximum: 10, description: "Saved plan rework limit, used in the wait message." },
        revision_limit_reached: { type: "boolean", description: "Plan only: true when the automatic plan rework budget is exhausted." },
      },
    } as const,
    async execute(_id, args, signal, _onUpdate, ctx) {
      if (signal?.aborted) throw new Error("Review watch cancelled.");
      let review = args as Review;
      if (!Number.isSafeInteger(review.id)) throw new Error("Invalid review ID.");
      const url = factoryUrl("review-wait");
      if (review.kind === "plan" && replacementPlan?.ticket === review.ticket_id && replacementPlan.version === review.id) {
        review = { ...review, continue_workflow: true };
        replacementPlan = undefined;
      }
      if (review.kind === "plan" && review.continue_workflow) {
        authorizedPlan = { ticket: review.ticket_id, version: review.id };
      }
      stop(ctx);
      const label = `${review.kind === "plan" ? "Plan" : "Revision"} ${review.id}`;
      const code = review.kind === "revision";
      const reason = !code && review.revision_limit_reached ? `${review.max_automatic_revisions ?? 5}-revision limit reached. Please review manually.` : undefined;
      const waiting = code ? "Ready for review" : reason ?? "Awaiting your decision";
      const activity = code && review.continue_workflow && !review.wake_on_findings ? "waiting" : undefined;
      const current: NonNullable<typeof watch> = { controller: new AbortController(), label, waiting, phase: code ? "Loading" : waiting, activity, code };
      watch = current;
      show(ctx, current, current.phase);
      void follow(review, url, ctx, current);
      const text = `${reason ? `${reason} ` : ""}Watching ${label} in the background. End the turn without polling.`;
      return { content: [{ type: "text", text }], details: undefined, terminate: true };
    },
  });

  pi.registerCommand("factory-follow-status", {
    description: "Show the current Software Factory review watch",
    handler: async (_args, ctx) => ctx.ui.notify(watch ? `${watch.label} · ${watch.phase}` : "No Factory review watch is active.", "info"),
  });
  pi.registerCommand("factory-follow-stop", {
    description: "Stop the current Software Factory review watch",
    handler: async (_args, ctx) => {
      authorizedPlan = replacementPlan = undefined;
      stop(ctx);
    },
  });

  pi.on("tool_result", (event) => {
    const match = /^(mcp__(?:plan_review|software_factory))__(get_plan_status|start_workflow|submit_plan)$/.exec(event.toolName);
    if (!match) return;
    const [, server, tool] = match;
    const output = event.structuredContent;
    if (event.isError || !output || typeof output !== "object" || !("ticket_id" in output)) return;
    const { ticket_id: ticket } = output;
    if (typeof ticket !== "string") return;
    if (tool === "start_workflow") {
      const workflow = output.workflow;
      if (workflow && typeof workflow === "object" && "stages" in workflow
          && Array.isArray(workflow.stages) && !workflow.stages.includes("plan")) {
        implementation = { server, ticket, version: null, paused: false };
      }
      return;
    }
    const { version, current_version: current, decision } = output;
    if (tool === "submit_plan") {
      // Inherit only across a successful replacement of the exact authorized plan in this session.
      if (authorizedPlan?.ticket === ticket && event.input.expected_version === authorizedPlan.version
          && typeof version === "number" && version === current && version !== authorizedPlan.version) {
        replacementPlan = { ticket, version };
      }
      return;
    }
    if (event.input.resume_implementation === true && typeof version === "number" && version === current) {
      authorizedPlan = { ticket, version };
    }
    const approved = output.implementation_ready === true || (decision && typeof decision === "object" && "status" in decision && decision.status === "approved");
    if (implementation?.server === server && implementation.ticket === ticket
        && (!approved || version !== implementation.version || current !== version)) implementation = undefined;
    if (event.input.resume_implementation === true && typeof version === "number" && version === current && approved) {
      if (implementation?.ticket !== ticket || implementation.version !== version) {
        implementation = { server, ticket, version, paused: false };
      }
    }
  });

  pi.on("agent_before_settle", async (event, ctx) => {
    const active = implementation;
    if (event.outcome !== "completed" || watch || !active || active.paused) return;
    let action: Action;
    try {
      action = await report(pi, active, ctx.cwd, ctx.signal);
    } catch (error) {
      action = { action: "paused", reason: error instanceof Error ? error.message : "Could not reach Software Factory." };
    }
    if (action.action !== "continue") active.paused = true;
    const content = action.action === "paused"
      ? `Software Factory paused implementation: ${action.reason}`
      : action.action === "review_revision"
        ? `Factory recorded code revision ${action.revision_id}. Follow the factory-submit skill to resume its code review.`
        : `Software Factory continuation ${action.attempt}: ${active.version === null ? "the planless workflow" : `plan ${active.version}`} has no submitted code revision. Resume the remaining approved work in the same worktree, preserving existing changes. Verify the full scope, commit, and submit for review. Investigate test or build failures rather than stopping at a checkpoint. If a scope or permission decision truly blocks work, call ${active.server}__report_implementation with event blocked and the concrete reason.`;
    return {
      entries: [...event.entries, { type: "custom_message" as const, customType: "software-factory-implementation", display: action.action === "paused", content }],
      continue: action.action !== "paused",
    };
  });

  pi.on("agent_settled", (event, ctx) => {
    implementation = replacementPlan = undefined;
    if (event.aborted) stop(ctx);
    else {
      if (watch?.activity === "fixing") {
        watch.activity = "waiting";
        show(ctx, watch, watch.waiting);
      }
      deliver(ctx);
    }
  });
  const reset = (_event: unknown, ctx: ExtensionContext) => {
    authorizedPlan = replacementPlan = undefined;
    stop(ctx);
  };
  pi.on("session_tree", reset);
  pi.on("session_shutdown", reset);
}
