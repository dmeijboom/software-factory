"""Publish read-only drafts and pass pinned evidence to Fabro’s plan reviewer."""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import urllib.request
from pathlib import Path

LOCAL_API = "http://127.0.0.1:8411/api/plans"
PLAN_URL = re.compile(r"https?://[^\s/)]+/plans/([A-Za-z0-9]{32})")
MAX_PLAN = 64 * 1024
TOOL = {
    "name": "submit_plan_draft",
    "description": "Stage one complete plan draft for human review. Does not edit the repository.",
    "inputSchema": {
        "type": "object",
        "properties": {
            "title": {"type": "string", "minLength": 1, "maxLength": 200},
            "markdown": {"type": "string", "minLength": 1, "maxLength": MAX_PLAN},
        },
        "required": ["title", "markdown"],
        "additionalProperties": False,
    },
}


def validated_draft(draft):
    if not isinstance(draft, dict) or set(draft) != {"title", "markdown"}:
        raise ValueError("Submit exactly title and markdown")
    title, body = draft["title"], draft["markdown"]
    if not isinstance(title, str) or not title.strip() or len(title) > 200 or any(ord(char) < 32 or ord(char) == 127 for char in title) or len(title.splitlines()) != 1:
        raise ValueError("Title must be one nonempty line of at most 200 characters")
    if not isinstance(body, str) or not body.strip():
        raise ValueError("Markdown must not be empty")
    if len(body.encode()) > MAX_PLAN:
        raise ValueError("Plan must not exceed 64 KiB")
    return {"title": title.strip(), "markdown": body}


def submit_draft(path, draft):
    draft = validated_draft(draft)
    try:
        with path.open("x", encoding="utf-8") as file:
            json.dump(draft, file, ensure_ascii=False)
    except FileExistsError:
        if json.loads(path.read_text(encoding="utf-8")) != draft:
            raise ValueError("A different draft was already staged for this turn")


def serve_submission(path):
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        method = request.get("method")
        params = request.get("params", {})
        response = {"jsonrpc": "2.0", "id": request["id"]}
        if method == "initialize":
            response["result"] = {
                "protocolVersion": params.get("protocolVersion", "2025-03-26"),
                "serverInfo": {"name": "factory_plan", "version": "1"},
                "capabilities": {"tools": {}},
            }
        elif method == "tools/list":
            response["result"] = {"tools": [TOOL]}
        elif method == "tools/call" and params.get("name") == TOOL["name"]:
            try:
                submit_draft(path, params.get("arguments"))
                response["result"] = {"content": [{"type": "text", "text": "Draft staged. End the turn without resubmitting it in chat."}]}
            except (OSError, ValueError) as error:
                response["result"] = {"isError": True, "content": [{"type": "text", "text": str(error)}]}
        else:
            response["error"] = {"code": -32601, "message": "Method not found"}
        send(response)


def read_handoff(path, base):
    if not path.exists():
        return None
    draft = json.loads(path.read_text(encoding="utf-8"))
    match = PLAN_URL.fullmatch(draft["url"])
    if draft["base"] != base or not match or match[1] != draft["id"]:
        raise ValueError("Plan handoff does not match the run's pinned base and draft ID")
    return draft


def publish_draft(staged, handoff, base):
    if not staged.is_file():
        raise ValueError("Codex did not call submit_plan_draft with a valid draft")
    payload = staged.read_bytes()
    url = call_viewer(urllib.request.Request(LOCAL_API, data=payload, headers={"Content-Type": "application/json"})).strip()
    match = PLAN_URL.fullmatch(url)
    if not match:
        raise ValueError("Unexpected plan URL")
    draft = {"base": base, "id": match[1], "url": url}
    with tempfile.NamedTemporaryFile(mode="w", dir=handoff.parent, encoding="utf-8", delete_on_close=False) as file:
        json.dump(draft, file)
        file.close()
        os.replace(file.name, handoff)
    return json.dumps({"context_updates": {
        "response.plan": url, "plan_draft_id": draft["id"], "plan_draft_url": url,
    }})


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


def review_result(text, draft, evidence):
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
    lines = [f"Plan: {draft['url']}", f"{status}: {summary}"]
    if not evidence["base_adrs"] or evidence["adr_refs_truncated"]:
        lines.append("ADR coverage is unavailable or incomplete.")
    for finding in findings:
        reference = f" ({finding['adr']})" if finding.get("adr") else ""
        lines.append(f"- {finding['severity']}: {finding['title']}{reference} — {finding['evidence']}")
    feedback = {"draft_id": draft["id"], "verdict": verdict, "summary": summary, "findings": findings, "relevant_adrs": relevant}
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


def relay(agent, mode, base, cwd, handoff):
    prompt_id = None
    session_id = None
    chunks = []
    size = 0
    evidence = None
    draft = read_handoff(handoff, base)
    staged = cwd / "submitted.json"

    def forward():
        nonlocal prompt_id, session_id, evidence
        try:
            for line in sys.stdin:
                message = json.loads(line)
                if message.get("method") == "session/new":
                    if mode == "review":
                        message["params"]["cwd"] = str(cwd)
                        message["params"]["mcpServers"] = []
                    else:
                        message["params"].setdefault("mcpServers", []).append({
                            "name": "factory_plan", "command": sys.executable,
                            "args": [__file__, "submit", str(staged)], "env": [],
                        })
                if message.get("method") == "session/prompt" and prompt_id is None:
                    prompt_id = message["id"]
                    session_id = message["params"]["sessionId"]
                    if mode == "review" and draft is None:
                        raise ValueError("The current plan was not submitted")
                    if draft:
                        plan = call_viewer(f"{LOCAL_API}/{draft['id']}")
                        if mode == "review":
                            adrs, truncated = base_adrs(base)
                            evidence = {"plan": plan, "base_adrs": adrs, "adr_refs_truncated": truncated}
                            context = "Pinned review evidence:\n" + json.dumps(evidence, ensure_ascii=False)
                        else:
                            context = f"<previous_plan>\n{plan}\n</previous_plan>"
                        message["params"]["prompt"].append({"type": "text", "text": context})
                send(message, agent.stdin)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            print(f"Plan viewer: {error}", file=sys.stderr, flush=True)
        finally:
            agent.stdin.close()

    threading.Thread(target=forward, daemon=True).start()
    for line in agent.stdout:
        message = json.loads(line)
        if message.get("method") == "session/update":
            update = message["params"]["update"]
            if update["sessionUpdate"] == "agent_message_chunk":
                content = update.get("content", {})
                if mode == "review" and content.get("type") == "text":
                    text = content["text"]
                    size += len(text.encode())
                    if size <= MAX_PLAN:
                        chunks.append(text)
                continue
        if prompt_id is not None and message.get("id") == prompt_id:
            ended = message.get("result", {}).get("stopReason") == "end_turn"
            if ended or (mode == "review" and evidence is not None):
                try:
                    if mode == "review":
                        response = "".join(chunks) if ended and 0 < size <= MAX_PLAN else ""
                        reply = review_result(response, draft, evidence)
                        message = {"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}}
                    else:
                        reply = publish_draft(staged, handoff, base)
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
    mode, *args = sys.argv[1:]
    if mode == "submit":
        serve_submission(Path(args[0]))
    else:
        base, run_key, *command = args
        if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", base):
            sys.exit("Invalid pinned Git base for plan workflow")
        if not re.fullmatch(r"[0-9a-f]{32}", run_key):
            sys.exit("Invalid plan handoff ID")
        if mode == "draft" and git("rev-parse", "--verify", "HEAD").decode().strip() != base:
            sys.exit("The planning worktree HEAD moved; start a new run to use its new base")
        handoffs = Path(os.environ["FABRO_HOME"]) / "plan-handoffs"
        handoffs.mkdir(mode=0o700, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="fabro-plan-stage-") as stage_cwd:
            with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8") as agent:
                try:
                    relay(agent, mode, base, Path(stage_cwd), handoffs / f"{run_key}.json")
                finally:
                    if agent.poll() is None:
                        agent.terminate()
