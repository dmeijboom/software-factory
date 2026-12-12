import assert from "node:assert/strict";
import test from "node:test";
import register from "../extensions/plan-follow.ts";

function fixture(report = async () => ({ action: "continue", attempt: 1 })) {
  const handlers = {};
  register({ on(event, handler) { handlers[event] = handler; }, registerCommand() {} }, report);
  const input = { ticket_id: "ticket-1", version: 3, check_cursor: "queued" };
  const tool = (name, structuredContent, options = {}) => handlers.tool_result({
    toolName: `mcp__software_factory__${name}`, input, structuredContent, ...options,
  });
  const submit = () => tool("submit_plan", {
    ...input, current_version: 3, decision: { status: "pending" },
  }, { parentToolCallId: "codemode-call" });
  const settle = (outcome = "completed") => handlers.agent_before_settle({ outcome, entries: [] }, { cwd: "/worktree" });
  return { tool, submit, settle, handlers };
}

test("recovers after submission and after an automated pass while the plan is pending", async () => {
  const { tool, submit, settle } = fixture();
  submit();
  const afterSubmit = await settle();
  assert.equal(afterSubmit.continue, true);
  assert.match(afterSubmit.entries[0].content, /"check_cursor":"queued"/);
  assert.equal(await settle(), undefined, "no infinite loop if the reminder is ignored");
  tool("wait_for_review", { status: "checks_changed", check_cursor: "passed" });
  const afterPass = await settle();
  assert.equal(afterPass.continue, true);
  assert.match(afterPass.entries[0].content, /"check_cursor":"passed"/);
  tool("wait_for_review", { status: "decided" });
  assert.equal(await settle(), undefined);
});

test("a status lookup alone never starts a wait", async () => {
  const { tool, settle } = fixture();
  tool("get_plan_status", { ticket_id: "ticket-1", version: 3, current_version: 3, decision: { status: "pending" } });
  assert.equal(await settle(), undefined);
});

test("stops on tool errors, supersession, and interruption", async () => {
  const { tool, submit, settle, handlers } = fixture();
  submit();
  tool("wait_for_review", undefined, { isError: true });
  assert.equal(await settle(), undefined);
  submit();
  tool("get_plan_status", { ticket_id: "ticket-1", version: 4, current_version: 4, decision: { status: "pending" } });
  assert.equal(await settle(), undefined);
  submit();
  assert.equal(await settle("aborted"), undefined);
  handlers.agent_settled();
  assert.equal(await settle(), undefined);
});


test("an authorized wait continues through decision verification into implementation", async () => {
  const { tool, settle } = fixture();
  const input = { ticket_id: "ticket-1", version: 3, check_cursor: "passed", continue_after_approval: true };
  tool("wait_for_review", { status: "decided" }, { input });
  assert.match((await settle()).entries[0].content, /get_plan_status/);
  assert.equal(await settle(), undefined);
  tool("get_plan_status", { ticket_id: "ticket-1", version: 3, current_version: 3, decision: { status: "approved" } });
  assert.match((await settle()).entries[0].content, /preserving existing changes/);
});

test("an approval without implementation intent never starts implementation", async () => {
  const { tool, submit, settle } = fixture();
  submit();
  tool("wait_for_review", { status: "decided" });
  tool("get_plan_status", { ticket_id: "ticket-1", version: 3, current_version: 3, decision: { status: "approved" } });
  assert.equal(await settle(), undefined);
});

test("does not start implementation on a decision for a superseded or unapproved plan", async () => {
  const { tool, settle } = fixture();
  const input = { ticket_id: "ticket-1", version: 3, check_cursor: "passed", continue_after_approval: true };
  for (const [current_version, status] of [[4, "approved"], [3, "changes_requested"], [3, "cancelled"]]) {
    tool("wait_for_review", { status: "decided" }, { input });
    tool("get_plan_status", { ticket_id: "ticket-1", version: 3, current_version, decision: { status } });
    assert.equal(await settle(), undefined);
  }
});

test("Factory controls whether an approved implementation continues or pauses", async () => {
  const actions = [
    { action: "continue", attempt: 1 },
    { action: "continue", attempt: 2 },
    { action: "paused", reason: "No progress" },
  ];
  const { tool, settle } = fixture(async (_pi, watch, cwd) => {
    assert.equal(watch.version, 3);
    assert.equal(cwd, "/worktree");
    return actions.shift();
  });
  const approved = { ticket_id: "ticket-1", version: 3, current_version: 3, check_cursor: "passed", decision: { status: "approved" } };
  tool("get_plan_status", approved);
  assert.equal(await settle(), undefined);
  tool("get_plan_status", approved, { input: { ticket_id: "ticket-1", resume_implementation: true } });
  assert.match((await settle()).entries[0].content, /continuation 1/);
  assert.match((await settle()).entries[0].content, /continuation 2/);
  const pause = await settle();
  assert.equal(pause.continue, false);
  assert.equal(pause.entries[0].display, true);
  assert.match(pause.entries[0].content, /No progress/);
  assert.equal(await settle(), undefined);
});

test("code-review continuation survives failed and unchanged checks until a browser decision", async () => {
  const { tool, settle } = fixture();
  const input = { ticket_id: "ticket-1", revision_id: 7, check_cursor: "queued" };
  const status = { revision_id: 7, current_revision_id: 7, plan_version_id: 3,
    plan_current_and_approved: true, decision: { status: "pending" }, check_cursor: "queued" };
  tool("submit_revision", status, { input });
  assert.match((await settle()).entries[0].content, /wait_for_revision_review/);
  assert.equal(await settle(), undefined);
  tool("wait_for_revision_review", { ...status, check_cursor: "failed" }, { input });
  const failed = await settle();
  assert.equal(failed.continue, true);
  assert.match(failed.entries[0].content, /"check_cursor":"failed"/);
  tool("wait_for_revision_review", { ...status, check_cursor: "failed" }, { input });
  assert.equal((await settle()).continue, true);
  tool("wait_for_revision_review", { ...status, decision: { status: "approved" } }, { input });
  assert.equal(await settle(), undefined);
});
