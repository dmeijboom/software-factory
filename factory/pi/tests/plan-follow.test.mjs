import assert from "node:assert/strict";
import { setImmediate } from "node:timers/promises";
import test from "node:test";
import register from "../extensions/plan-follow.ts";

function fixture(report = async () => ({ action: "continue", attempt: 1 })) {
  const handlers = {}, commands = {}, tools = {};
  const requests = [], messages = [], notices = [], delays = [];
  let idle = false, status;
  const ctx = {
    cwd: "/worktree", isIdle: () => idle,
    ui: { setStatus(_key, value) { status = value; }, notify(message) { notices.push(message); } },
  };
  register({
    on(event, handler) { handlers[event] = handler; },
    registerCommand(name, command) { commands[name] = command; },
    registerTool(tool) { tools[tool.name] = tool; },
    sendMessage(message, options) { messages.push({ ...message, ...options }); },
  }, report, (_url, { body, signal }) => new Promise((resolve, reject) => {
    requests.push({ ...JSON.parse(body), signal, resolve, reject });
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  }), async (ms) => { delays.push(ms); });
  return {
    requests, messages, notices, delays,
    status: () => status,
    watch: (overrides = {}) => {
      idle = false;
      return tools.factory_watch_review.execute("call", {
        kind: "revision", id: 7, ticket_id: "ticket-1", check_cursor: "queued",
        continue_workflow: true, wake_on_findings: true, ...overrides,
      }, undefined, undefined, ctx);
    },
    planStatus: (resume, overrides = {}) => handlers.tool_result({
      toolName: "mcp__software_factory__get_plan_status",
      input: { ticket_id: "ticket-1", resume_implementation: resume },
      structuredContent: { ticket_id: "ticket-1", version: 3, current_version: 3,
        decision: { status: "approved" }, ...overrides },
    }),
    submitPlan: (previous, version, overrides = {}) => handlers.tool_result({
      toolName: "mcp__software_factory__submit_plan",
      input: { ticket_id: "ticket-1", expected_version: previous },
      structuredContent: { ticket_id: "ticket-1", version, current_version: version },
      ...overrides,
    }),
    beforeSettle: () => handlers.agent_before_settle({ outcome: "completed", entries: [] }, ctx),
    settle: (aborted = false) => { idle = true; handlers.agent_settled({ aborted }, ctx); },
    shutdown: () => handlers.session_shutdown({}, ctx),
    stop: () => commands["factory-follow-stop"].handler("", ctx),
  };
}

const update = (status, rest = {}) => Response.json({ status, ...rest });
const checks = (...statuses) => update("checks_changed", {
  check_cursor: statuses.join(","), checks: statuses.map((status) => ({ kind: "agent", status })),
});

test("review waits outlive the model turn and wake only for meaningful updates", async () => {
  const f = fixture();
  assert.equal((await f.watch()).terminate, true);
  assert.equal(f.requests[0].revision_id, 7);
  assert.match(f.status(), /Revision 7 · Loading/);
  f.settle();
  f.requests[0].resolve(update("pending"));
  await setImmediate();
  assert.equal(f.requests[1].check_cursor, "");
  f.requests[1].resolve(checks("failed", "running"));
  await setImmediate();
  assert.equal(f.status(), "Revision 7 · Checking");
  assert.equal(f.messages.length, 0);
  f.requests[2].resolve(checks("failed", "passed"));
  await setImmediate();
  assert.equal(f.requests[3].check_cursor, "failed,passed");
  assert.match(f.messages[0].content, /finished with findings/);
  assert.match(f.messages[0].content, /post the escalation as a comment on the exact revision/);
  assert.equal(f.messages[0].triggerTurn, true);
  assert.equal(f.requests[3].activity, "fixing");
  assert.equal(f.status(), "Revision 7 · Agent revising");
  f.requests[3].resolve(update("decided"));
  await setImmediate();
  assert.match(f.messages[1].content, /browser decision/);
  assert.match(f.messages[1].content, /run the watch-ci skill on the PR in the same turn/);
  assert.equal(f.status(), undefined);
  assert.equal(f.requests.length, 4);
});

for (const options of [{ wake_on_findings: false }, { continue_workflow: false }]) {
  test(`waits for the browser when ${Object.keys(options)[0]} is disabled`, async () => {
    const f = fixture();
    await f.watch({ kind: "plan", id: 3, ...options });
    assert.equal(f.requests[0].version, 3);
    f.requests[0].resolve(checks("failed"));
    await setImmediate();
    assert.equal(f.messages.length, 0);
    f.requests[1].resolve(update("decided"));
    await setImmediate();
    assert.equal(f.messages.length, 0, "decision waits for the active turn to settle");
    f.settle();
    assert.match(f.messages[0].content, options.continue_workflow === false ? /status-only/ : /authorized/);
    if (options.continue_workflow === false) assert.doesNotMatch(f.messages[0].content, /zero automatic revisions/);
  });
}

test("carries an authorized plan workflow through a replacement and approval", async () => {
  const f = fixture(async (_pi, implementation) => {
    assert.equal(implementation.version, 4);
    return { action: "continue", attempt: 1 };
  });
  await f.watch({ kind: "plan", id: 3 });
  f.settle();
  f.requests[0].resolve(update("decided"));
  await setImmediate();
  f.planStatus(true);
  f.settle();

  f.submitPlan(3, 4);
  await f.watch({ kind: "plan", id: 4, continue_workflow: false });
  assert.equal(f.requests[1].version, 4);
  assert.equal(f.requests[1].wake_on_findings, true);
  f.settle();
  f.requests[1].resolve(update("decided"));
  await setImmediate();
  assert.match(f.messages[1].content, /already authorized factory-submit workflow/);
  assert.match(f.messages[1].content, /resume_implementation=true/);
  assert.doesNotMatch(f.messages[1].content, /status-only/);
  f.planStatus(true, { version: 4, current_version: 4 });
  assert.match((await f.beforeSettle()).entries[0].content, /plan 4/);
});

test("does not inherit authorization from a status-only watch or another plan", async () => {
  for (const [mode, previous] of [[false, 3], [true, 2]]) {
    const f = fixture();
    await f.watch({ kind: "plan", id: 3, continue_workflow: mode });
    f.submitPlan(previous, 4);
    await f.watch({ kind: "plan", id: 4, continue_workflow: false });
    assert.equal(f.requests[1].wake_on_findings, false);
    f.settle();
    f.requests[1].resolve(update("decided"));
    await setImmediate();
    assert.match(f.messages[0].content, /status-only/);
  }
});

test("shows a limit for plans only and still wakes for a human decision", async () => {
  const f = fixture();
  const result = await f.watch({ kind: "plan", id: 3, revision_limit_reached: true });
  assert.equal(f.requests[0].activity, undefined);
  assert.equal(f.requests[0].wake_on_findings, false);
  assert.match(result.content[0].text, /5-revision limit reached/);
  assert.equal(f.status(), "Plan 3 · 5-revision limit reached. Please review manually.");
  f.settle();
  f.requests[0].resolve(checks("failed", "failed"));
  await setImmediate();
  assert.equal(f.status(), "Plan 3 · 5-revision limit reached. Please review manually.");
  assert.equal(f.messages.length, 0);
  f.requests[1].resolve(update("decided"));
  await setImmediate();
  assert.match(f.messages[0].content, /browser decision/);
  assert.match(f.messages[0].content, /If the current decision is changes requested/);
  assert.match(f.messages[0].content, /Code review uses per-finding retry budgets/);
  assert.doesNotMatch(f.messages[0].content, /cumulative ticket budget/);
  assert.equal(f.status(), undefined);

  await f.watch({ id: 8, revision_limit_reached: true });
  assert.equal(f.requests[2].activity, undefined);
  assert.equal(f.requests[2].wake_on_findings, true);
  f.settle();
  assert.match(f.status(), /Revision 8 · Loading/);
  f.requests[2].resolve(checks("failed"));
  await setImmediate();
  assert.match(f.messages[1].content, /finished with findings/);
  f.shutdown();
});

test("code review loads existing checks and status-only watches never claim findings", async () => {
  const f = fixture();
  await f.watch({ continue_workflow: false });
  f.settle();
  assert.equal(f.requests[0].check_cursor, "");
  f.requests[0].resolve(checks("failed"));
  await setImmediate();
  assert.equal(f.status(), "Revision 7 · Review needed");
  assert.equal(f.requests[1].activity, undefined);
  assert.equal(f.messages.length, 0);
  f.requests[1].resolve(checks("passed"));
  await setImmediate();
  assert.equal(f.status(), "Revision 7 · Ready for review");
  f.shutdown();
});

test("retries transient errors, but stops on supersession", async () => {
  const f = fixture();
  await f.watch();
  f.settle();
  f.requests[0].reject(new Error("offline"));
  await setImmediate();
  assert.match(f.status(), /Reconnecting/);
  assert.deepEqual(f.delays, [1000]);
  f.requests[1].resolve(new Response("Superseded review", { status: 409 }));
  await setImmediate();
  assert.equal(f.status(), undefined);
  assert.equal(f.requests.length, 2);
  assert.match(f.notices[0], /Superseded review/);
});

test("replacement, stop, shutdown and interruption cancel the watch", async () => {
  const f = fixture();
  await f.watch();
  await f.watch({ id: 8 });
  assert.equal(f.requests[0].signal.aborted, true);
  f.stop();
  assert.equal(f.requests[1].signal.aborted, true);
  await f.watch();
  f.shutdown();
  assert.equal(f.requests[2].signal.aborted, true);
  await f.watch();
  f.settle(true);
  assert.equal(f.requests[3].signal.aborted, true);
  assert.equal(f.status(), undefined);
  assert.equal(f.messages.length, 0);
});

test("only authorized, current approvals trigger implementation continuation", async () => {
  const actions = [
    { action: "continue", attempt: 1 },
    { action: "paused", reason: "No progress" },
  ];
  const f = fixture(async (_pi, implementation, cwd) => {
    assert.equal(implementation.version, 3);
    assert.equal(cwd, "/worktree");
    return actions.shift();
  });
  f.planStatus(false);
  assert.equal(await f.beforeSettle(), undefined);
  f.planStatus(true, { current_version: 4 });
  assert.equal(await f.beforeSettle(), undefined);
  f.planStatus(true);
  assert.match((await f.beforeSettle()).entries[0].content, /continuation 1/);
  const pause = await f.beforeSettle();
  assert.equal(pause.continue, false);
  assert.match(pause.entries[0].content, /No progress/);
  assert.equal(await f.beforeSettle(), undefined);
});

test("an active review watch suppresses implementation continuation", async () => {
  const f = fixture();
  f.planStatus(true);
  await f.watch();
  assert.equal(await f.beforeSettle(), undefined);
  f.shutdown();
});

test("finishes a check-only workflow without claiming a browser approval", async () => {
  const f = fixture();
  await f.watch({ wake_on_findings: false });
  assert.equal(f.requests[0].wake_on_findings, false);
  f.settle();
  f.requests[0].resolve(update("workflow_finished", { stage: "complete" }));
  await setImmediate();
  assert.equal(f.status(), undefined);
  assert.equal(f.requests.length, 1);
  assert.equal(f.messages.length, 0);
  assert.match(f.notices[0], /Human approval was not required. Nothing was published/);
});
