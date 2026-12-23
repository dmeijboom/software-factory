"""Publish read-only drafts and pass pinned evidence to Fabro’s plan reviewer."""

import json
import re
import subprocess
import sys
import tempfile
import threading
import urllib.request

LOCAL_API = "http://127.0.0.1:8411/api/plans"
LINK = re.compile(r"(?m)^  > (https?://[^\s/)]+/plans/([A-Za-z0-9]{32}))$")
MAX_PLAN = 64 * 1024
PLAN_START = re.compile(r"(?m)^(?:# [^\r\n]+\r?\n[ \t\r\n]*)?## TL;DR[ \t]*\r?$")


def plan_markdown(response):
    start = PLAN_START.search(response)
    if not start:
        raise ValueError("draft is missing its required ## TL;DR heading")
    plan = response[start.start():].strip()
    prefix = response[:start.start()].rstrip().splitlines()
    if prefix and prefix[-1].strip() in ("```markdown", "```md", "```") and plan.endswith("\n```"):
        plan = plan.removesuffix("\n```").rstrip()
    return plan


def call_viewer(request):
    with urllib.request.urlopen(request, timeout=5) as response:
        return response.read(MAX_PLAN + 1).decode()


ADR_PATHS = ("ADR.md", "adr", "adrs", "docs/adr", "docs/adrs", "docs/architecture/decisions", "docs/decisions")
SEVERITIES = {"info", "low", "medium", "high", "critical"}


def git(*args):
    return subprocess.check_output(["git", *args], stderr=subprocess.DEVNULL, timeout=10)


def base_adrs(base):
    files = git("ls-tree", "-r", "-z", "--name-only", base, "--", *ADR_PATHS).split(b"\0")
    paths = [path.decode() for path in files if path.lower().endswith(b".md")]
    records, truncated = [], len(paths) > 16
    for path in paths[:16]:
        ref = f"{base}:{path}"
        if int(git("cat-file", "-s", ref)) > 32 * 1024:
            truncated = True
            continue
        try:
            records.append({"path": path, "text": git("show", ref).decode()})
        except UnicodeDecodeError:
            truncated = True
    return records, truncated


def review_result(text, url, evidence):
    try:
        result = json.loads(text)
        verdict, summary = result["verdict"], result["summary"]
        findings, relevant = result["findings"], result["relevant_adrs"]
        paths = {adr["path"] for adr in evidence["base_adrs"]}
        if (
            verdict not in ("ready", "revise", "human")
            or not isinstance(summary, str) or not summary.strip() or len(summary) > 750
            or not isinstance(findings, list) or len(findings) > 16
            or not isinstance(relevant, list) or any(path not in paths for path in relevant)
        ):
            raise ValueError("Invalid review fields")
        for finding in findings:
            if (
                finding["severity"] not in SEVERITIES
                or not isinstance(finding["title"], str) or not finding["title"].strip() or len(finding["title"]) > 200
                or not isinstance(finding["evidence"], str) or not finding["evidence"].strip() or len(finding["evidence"]) > 2000
                or (finding.get("adr") is not None and finding["adr"] not in paths)
            ):
                raise ValueError("Invalid review finding")
        material = any(f["severity"] in ("medium", "high", "critical") for f in findings)
        if verdict == "ready" and material:
            verdict = "revise"
        if verdict == "revise" and not material:
            raise ValueError("Revision requires an actionable finding")
    except (ValueError, KeyError, TypeError):
        verdict, summary, findings, relevant = "error", "The reviewer did not return valid findings. This is not a pass.", [], []
    status = {
        "ready": "Ready for human review", "revise": "Changes requested by checks",
        "human": "Human decision needed", "error": "Plan check error",
    }[verdict]
    lines = [f"Plan: {url}", f"{status}: {summary}"]
    if not evidence["base_adrs"] or evidence["adr_refs_truncated"]:
        lines.append("ADR coverage is unavailable or incomplete.")
    for finding in findings:
        reference = f" ({finding['adr']})" if finding.get("adr") else ""
        lines.append(f"- {finding['severity']}: {finding['title']}{reference} — {finding['evidence']}")
    feedback = {"verdict": verdict, "summary": summary, "findings": findings, "relevant_adrs": relevant}
    # Fabro merges routing context after its default stage response. Keep machine
    # fields out of the human gate but retain the full review for Codex rework.
    return json.dumps({"context_updates": {
        "response.checks": "\n".join(lines),
        "plan_review_verdict": verdict,
        "plan_review_feedback": feedback,
    }}, ensure_ascii=False)


def send(message, stream=sys.stdout):
    stream.write(json.dumps(message) + "\n")
    stream.flush()


def relay(agent, mode, base, reviewer_cwd):
    prompt_id = None
    session_id = None
    chunks = []
    size = 0
    review_url = evidence = None

    def forward():
        nonlocal prompt_id, session_id, review_url, evidence
        try:
            for line in sys.stdin:
                message = json.loads(line)
                if mode == "review" and message.get("method") == "session/new":
                    message["params"]["cwd"] = reviewer_cwd
                    message["params"]["mcpServers"] = []
                if message.get("method") == "session/prompt" and prompt_id is None:
                    prompt_id = message["id"]
                    session_id = message["params"]["sessionId"]
                    for block in message["params"]["prompt"]:
                        if block.get("type") != "text":
                            continue
                        preamble, _, instructions = block["text"].partition(
                            "\n\nYou are the independent reviewer" if mode == "review"
                            else "\n\nDraft a reviewable Markdown plan"
                        )
                        # Read the planner's stage response, not URLs in the ticket,
                        # reviewer notes, or a previous check's output.
                        _, _, stage = preamble.rpartition("\n## Stage: plan\n")
                        match = LINK.search(stage.split("\n## ", 1)[0])
                        if mode == "review" and match and evidence is None:
                            review_url = match[1]
                            adrs, truncated = base_adrs(base)
                            evidence = {"plan": call_viewer(f"{LOCAL_API}/{match[2]}"), "base_adrs": adrs, "adr_refs_truncated": truncated}
                            block["text"] += "\n\nPinned review evidence:\n" + json.dumps(evidence, ensure_ascii=False)
                        elif mode == "draft" and match and instructions:
                            block["text"] += "\n\n<previous_plan>\n" + call_viewer(f"{LOCAL_API}/{match[2]}") + "\n</previous_plan>"
                    if mode == "review" and evidence is None:
                        raise ValueError("The current plan link is missing")
                send(message, agent.stdin)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            print(f"Plan viewer: {error}", file=sys.stderr, flush=True)
        finally:
            agent.stdin.close()

    threading.Thread(target=forward, daemon=True).start()
    for line in agent.stdout:
        message = json.loads(line)
        if message.get("method") == "session/update":
            params = message["params"]
            update = params["update"]
            if update["sessionUpdate"] == "agent_message_chunk":
                session_id = params["sessionId"]
                content = update.get("content", {})
                if content.get("type") == "text":
                    text = content["text"]
                    size += len(text.encode())
                    if size <= MAX_PLAN:
                        chunks.append(text)
                continue
        if prompt_id is not None and message.get("id") == prompt_id:
            ended = message.get("result", {}).get("stopReason") == "end_turn"
            if ended or (mode == "review" and evidence is not None):
                try:
                    complete = ended and 0 < size <= MAX_PLAN
                    response = "".join(chunks) if complete else ""
                    if mode == "review":
                        reply = review_result(response, review_url, evidence)
                        message = {"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}}
                    else:
                        if not complete:
                            raise ValueError("empty or oversized plan")
                        payload = json.dumps({"markdown": plan_markdown(response)}, ensure_ascii=False).encode()
                        reply = call_viewer(urllib.request.Request(LOCAL_API, data=payload, headers={"Content-Type": "application/json"})).strip()
                        if not re.fullmatch(r"https?://[^\s/)]+/plans/[A-Za-z0-9]{32}", reply):
                            raise ValueError("unexpected plan URL")
                    send({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {
                            "type": "text", "text": reply
                        }},
                    }})
                except (OSError, ValueError) as error:
                    message = {"jsonrpc": "2.0", "id": prompt_id, "error": {
                        "code": -32603, "message": f"Plan {mode} failed: {error}",
                    }}
            prompt_id = session_id = None
            chunks.clear()
            size = 0
        send(message)


if __name__ == "__main__":
    mode, base, *command = sys.argv[1:]
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", base):
        sys.exit("Invalid pinned Git base for plan workflow")
    if mode == "draft" and git("rev-parse", "--verify", "HEAD").decode().strip() != base:
        sys.exit("The planning worktree HEAD moved; start a new run to use its new base")
    with tempfile.TemporaryDirectory(prefix="fabro-plan-review-") as reviewer_cwd:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8") as agent:
            try:
                relay(agent, mode, base, reviewer_cwd)
            finally:
                if agent.poll() is None:
                    agent.terminate()
