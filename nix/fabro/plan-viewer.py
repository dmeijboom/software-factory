"""Keep the planner read-only and present its completed draft as a Fabro link."""

import json
import re
import subprocess
import sys
import threading
import urllib.request

LOCAL_API = "http://127.0.0.1:8411/api/plans"
LINK = re.compile(r"(?m)^\s*> https?://[^\s/)]+/plans/([A-Za-z0-9]{32})$")
MAX_PLAN = 64 * 1024


def call_viewer(request):
    with urllib.request.urlopen(request, timeout=5) as response:
        return response.read(MAX_PLAN + 1).decode()


def send(message, stream=sys.stdout):
    stream.write(json.dumps(message) + "\n")
    stream.flush()


def relay(agent):
    prompt_id = None
    session_id = None
    chunks = []
    size = 0

    def forward():
        nonlocal prompt_id
        try:
            for line in sys.stdin:
                message = json.loads(line)
                if message.get("method") == "session/prompt" and prompt_id is None:
                    prompt_id = message["id"]
                    for block in message["params"]["prompt"]:
                        if block.get("type") == "text":
                            # Only resolve links emitted in Fabro's prior-stage summary.
                            # The destination is always the local viewer, not a URL in the prompt.
                            block["text"] = LINK.sub(
                                lambda match: "\n<previous_plan>\n"
                                + call_viewer(f"{LOCAL_API}/{match[1]}")
                                + "\n</previous_plan>",
                                block["text"],
                                count=1,
                            )
                send(message, agent.stdin)
        except (OSError, ValueError, KeyError) as error:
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
            if message.get("result", {}).get("stopReason") == "end_turn":
                try:
                    if size > MAX_PLAN or not chunks:
                        raise ValueError("empty or oversized plan")
                    payload = json.dumps({"markdown": "".join(chunks)}, ensure_ascii=False).encode()
                    url = call_viewer(urllib.request.Request(LOCAL_API, data=payload, headers={"Content-Type": "application/json"})).strip()
                    if not re.fullmatch(r"https?://[^\s/)]+/plans/[A-Za-z0-9]{32}", url):
                        raise ValueError("unexpected plan URL")
                    send({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {
                            "type": "text", "text": url
                        }},
                    }})
                except (OSError, ValueError) as error:
                    message = {"jsonrpc": "2.0", "id": prompt_id, "error": {
                        "code": -32603, "message": f"Could not publish plan: {error}",
                    }}
            prompt_id = session_id = None
            chunks.clear()
            size = 0
        send(message)


with subprocess.Popen(sys.argv[1:], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8") as agent:
    try:
        relay(agent)
    finally:
        if agent.poll() is None:
            agent.terminate()
