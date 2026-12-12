import { createHash } from "node:crypto";
import { lstat, realpath } from "node:fs/promises";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

type Watch = {
  server: string;
  ticket: string;
  version: number;
  cursor: string;
  reminded: boolean;
  phase: "pending" | "decided" | "approved";
  implement: boolean;
};

type RevisionWatch = {
  server: string;
  ticket: string;
  id: number;
  cursor: string;
  reminded: boolean;
};

type Action =
  | { action: "continue"; attempt: number }
  | { action: "paused"; reason: string }
  | { action: "review_revision"; revision_id: number };

async function reportTurn(pi: ExtensionAPI, watch: Watch, cwd: string, signal?: AbortSignal): Promise<Action> {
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
  const port = Number(process.env.AGENTS_MCP_PORT ?? "8402");
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Invalid AGENTS_MCP_PORT.");
  const timeout = AbortSignal.timeout(5000);
  const response = await fetch(`http://127.0.0.1:${port}/implementation`, {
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

export default function (pi: ExtensionAPI, report = reportTurn) {
  let watch: Watch | undefined;
  let revisionWatch: RevisionWatch | undefined;

  pi.registerCommand("factory-follow-status", {
    description: "Show whether Software Factory continuation is loaded",
    handler: (_args, ctx) => {
      ctx.ui.notify(revisionWatch ? `Software Factory continuation is active for code revision ${revisionWatch.id}.` : watch ? `Software Factory continuation is active for plan ${watch.version}.` : "Software Factory continuation is loaded; no plan is active in this turn.", "info");
    },
  });

  pi.on("tool_result", (event) => {
    const match = /^(mcp__(?:plan_review|software_factory))__(submit_plan|get_plan_status|wait_for_review|submit_revision|wait_for_revision_review)$/.exec(event.toolName);
    if (!match) return;
    const [, server, tool] = match;
    const result = event.structuredContent;
    const output = result && typeof result === "object" && !Array.isArray(result) ? result : {};

    if (tool === "submit_revision" || tool === "wait_for_revision_review") {
      const ticket = event.input.ticket_id;
      const id = tool === "submit_revision" ? output.revision_id : event.input.revision_id;
      const currentWatch = revisionWatch?.server === server && revisionWatch.ticket === ticket && revisionWatch.id === id;
      if (event.isError) {
        if (currentWatch) revisionWatch = undefined;
        return;
      }
      if (watch?.server === server && watch.ticket === ticket && watch.version === output.plan_version_id) watch = undefined;
      const decision = output.decision;
      const pending = decision && typeof decision === "object" && !Array.isArray(decision) && decision.status === "pending";
      if (pending && typeof ticket === "string" && typeof id === "number" && output.revision_id === id
          && output.current_revision_id === id && output.plan_current_and_approved === true
          && typeof output.check_cursor === "string") {
        revisionWatch = { server, ticket, id, cursor: output.check_cursor, reminded: false };
      } else if (currentWatch) revisionWatch = undefined;
      return;
    }

    if (tool === "wait_for_review") {
      const { ticket_id: ticket, version, check_cursor: cursor, continue_after_approval: implement } = event.input;
      if (watch && (watch.server !== server || watch.ticket !== ticket || watch.version !== version)) return;
      if (event.isError || (output.status === "decided" && implement !== true)) {
        watch = undefined;
      } else if (typeof ticket === "string" && typeof version === "number") {
        const next = output.status === "checks_changed" ? output.check_cursor
          : output.status === "pending" ? cursor : undefined;
        if (output.status === "decided") {
          watch = { server, ticket, version, cursor: "", phase: "decided", implement: true, reminded: false };
        } else if (typeof next === "string") {
          watch = { server, ticket, version, cursor: next, phase: "pending", implement: implement === true, reminded: false };
        }
      }
      return;
    }

    if (event.isError) {
      if (watch?.server === server && watch.ticket === event.input.ticket_id) watch = undefined;
      return;
    }
    const { ticket_id: ticket, version, current_version: current, check_cursor: cursor, decision } = output;
    const status = decision && typeof decision === "object" && !Array.isArray(decision) ? decision.status : undefined;
    if (tool === "get_plan_status" && event.input.resume_implementation === true && status === "approved"
        && typeof ticket === "string" && typeof version === "number" && version === current
        && typeof cursor === "string") {
      if (watch?.server === server && watch.ticket === ticket && watch.version !== version) {
        watch = undefined;
      } else if (watch?.phase !== "approved" || watch.server !== server || watch.ticket !== ticket) {
        watch = { server, ticket, version, cursor, phase: "approved", implement: true, reminded: false };
      }
      return;
    }
    if (tool === "submit_plan" && status === "pending" && typeof ticket === "string" && typeof version === "number"
        && version === current && typeof cursor === "string") {
      watch = { server, ticket, version, cursor, phase: "pending", implement: watch?.server === server && watch.ticket === ticket && watch.implement, reminded: false };
    } else if (watch?.server === server && watch.ticket === ticket) {
      if (version !== watch.version || current !== version) watch = undefined;
      else if (status === "approved" && watch.implement) {
        if (watch.phase !== "approved") watch = { ...watch, phase: "approved", reminded: false };
      } else if (status !== "pending" || watch.phase !== "pending") watch = undefined;
      else if (typeof cursor === "string") watch.cursor = cursor;
    }
  });

  pi.on("agent_before_settle", async (event, ctx) => {
    if (event.outcome !== "completed") return;
    if (revisionWatch) {
      if (revisionWatch.reminded) return;
      revisionWatch.reminded = true;
      const { server, ticket, id, cursor } = revisionWatch;
      return {
        entries: [...event.entries, {
          type: "custom_message" as const,
          customType: "software-factory-code-review",
          display: false,
          content: `Software Factory code revision ${id} is still pending. Follow Review the code in the plan-review skill: address concrete, in-scope findings if authorized to implement, submit a corrected revision when verified, and otherwise keep waiting for the browser decision. Continue now with ${server}__wait_for_revision_review using ${JSON.stringify({ ticket_id: ticket, revision_id: id, check_cursor: cursor })} if not acting on a finding. Do not stop just because the automated checks finished, and do not push without approval.`,
        }],
        continue: true,
      };
    }
    if (!watch || watch.reminded) return;
    const { server, ticket, version, cursor, phase, implement } = watch;
    if (phase === "approved") {
      let action: Action;
      try {
        action = await report(pi, watch, ctx.cwd, ctx.signal);
      } catch (error) {
        action = { action: "paused", reason: error instanceof Error ? error.message : "Could not reach Software Factory." };
      }
      if (action.action !== "continue") watch.reminded = true;
      const content = action.action === "paused"
        ? `Software Factory paused implementation: ${action.reason}`
        : action.action === "review_revision"
        ? `Factory recorded code revision ${action.revision_id}. Follow the plan-review skill to resume its code review.`
        : `Software Factory continuation ${action.attempt}: approved plan ${version} has no submitted code revision. Resume the remaining approved work in the same worktree, preserving existing changes. Verify the full scope, commit, and submit for review. Investigate test or build failures rather than stopping at a checkpoint. If a scope or permission decision truly blocks work, call ${server}__report_implementation with event blocked and the concrete reason.`;
      return {
        entries: [...event.entries, { type: "custom_message" as const, customType: "software-factory-implementation", display: action.action === "paused", content }],
        continue: action.action !== "paused",
      };
    }
    watch.reminded = true;
    const lookup = JSON.stringify({ ticket_id: ticket });
    const content = phase === "pending"
      ? `This Software Factory plan is still pending browser review, even if its checks passed or failed. Continue now with ${server}__wait_for_review using ${JSON.stringify({ ticket_id: ticket, version, check_cursor: cursor, continue_after_approval: implement })}. Report check changes, handle actionable findings, and keep waiting for the browser decision. Do not repost the same review link or end the turn on an automated result.`
      : `A browser decision arrived for plan version ${version}. Fetch ${server}__get_plan_status using ${lookup} and verify the exact version and decision. If it is approved and current, continue the authorized plan-review workflow. Otherwise handle the decision without editing code.`;
    // Another final response alone never rearms the guard.
    return {
      entries: [...event.entries, {
        type: "custom_message" as const,
        customType: "software-factory-plan-follow",
        display: false,
        content,
      }],
      continue: true,
    };
  });

  pi.on("agent_settled", () => { watch = undefined; revisionWatch = undefined; });
}
