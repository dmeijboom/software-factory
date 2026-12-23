"""Durable, local Fabro implementation and review state, scoped to a single run."""

import argparse
import concurrent.futures
import fcntl
import fnmatch
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import secrets
from pathlib import Path


JJ = os.environ.get("FACTORY_JJ", "jj")
MAX_FILES = 80
MAX_SOURCE = 128 * 1024
MAX_TOTAL = 768 * 1024
SHA = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
ID = re.compile(r"[0-9a-zA-Z]{32}")
STABLE_KEY = re.compile(r"[a-z0-9_.:/-]+(?:\|[a-z0-9_.:/-]+){2}")
CHECKS = {
    "plan-alignment": (),
    "language-go": ("*.go",),
    "language-rust": ("*.rs",),
    "language-javascript": ("*.js", "*.jsx", "*.ts", "*.tsx", "*.mjs", "*.cjs", "*.mts", "*.cts"),
    "language-python": ("*.py", "*.pyi"),
    "framework-react": ("*.js", "*.jsx", "*.ts", "*.tsx", "*.mjs", "*.cjs"),
    "github-workflows": (".github/workflows/*",),
    "helm": ("*Chart.yaml", "*Chart.lock", "*/templates/*", "*values.yaml", "*values.yml", "*values-*.yaml", "*values-*.yml"),
    "owasp": (),
    "security-by-design": (),
    "privacy-by-design": (),
}


def command(*args):
    return subprocess.check_output(args, stderr=subprocess.PIPE, timeout=30)


ADR_PATHS = ("ADR.md", "adr", "adrs", "docs/adr", "docs/adrs", "docs/architecture/decisions", "docs/decisions")



def base_adrs(base):
    files = command("git", "ls-tree", "-r", "-z", "--name-only", base, "--", *ADR_PATHS).split(b"\0")
    paths = [path.decode() for path in files if path.lower().endswith(b".md")]
    records, truncated = [], len(paths) > 16
    for path in paths[:16]:
        ref = f"{base}:{path}"
        if int(command("git", "cat-file", "-s", ref)) > 32 * 1024:
            truncated = True
            continue
        try:
            records.append({"path": path, "text": command("git", "show", ref).decode()})
        except UnicodeDecodeError:
            truncated = True
    return records, truncated


def resolve(ref):
    return command("git", "rev-parse", "--verify", ref).decode().strip()


def dirty():
    return bool(command("git", "status", "--porcelain", "--untracked-files=normal"))


def save(path, data):
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, encoding="utf-8", delete_on_close=False) as file:
        json.dump(data, file, ensure_ascii=False)
        file.close()
        os.replace(file.name, path)


def artifacts():
    return Path(os.environ["FABRO_HOME"]) / "plan-handoffs"


def publish_artifact(kind, data):
    origin = (artifacts().parent / "factory-next-origin").read_text(encoding="utf-8").strip().rstrip("/")
    directory = artifacts() / kind
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    identifier = secrets.token_hex(16)
    save(directory / f"{identifier}.json", data)
    return identifier, f"{origin}/{kind}/{identifier}"


def read_plan(identifier):
    if not ID.fullmatch(identifier):
        raise ValueError("Invalid plan artifact identifier")
    draft = json.loads((artifacts() / "plans" / f"{identifier}.json").read_text(encoding="utf-8"))
    return f"# {draft['title']}\n\n{draft['markdown']}"


class Run:
    def __init__(self, base, key):
        if not SHA.fullmatch(base) or not re.fullmatch(r"[0-9a-f]{32}", key):
            raise ValueError("Invalid run base or handoff key")
        root = artifacts()
        approved = json.loads((root / f"{key}.json").read_text())
        if approved["base"] != base or not ID.fullmatch(approved["id"]):
            raise ValueError("Approved plan does not match the recorded base")
        self.base, self.plan = base, approved["id"]
        self.path = root / f"{key}.revision.json"
        self.state = json.loads(self.path.read_text()) if self.path.exists() else {
            "plan": self.plan, "head": self.base, "issues": {}, "churn": 0,
            "rounds": 0, "eligible": [], "checks": {}, "groups": [], "verification": "",
        }
        if self.state["plan"] != self.plan:
            raise ValueError("Plan changed after implementation began")
        workspace = hashlib.sha256(os.fsencode(Path.cwd())).hexdigest()
        self.lock_path = root / f"workspace-{workspace}.lock"

    def lock(self):
        file = self.lock_path.open("a")
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return file

    def require_clean(self):
        if resolve("HEAD") != self.state["head"] or dirty():
            raise ValueError("Worktree moved or has uncommitted changes; use the recorded clean ticket worktree")

    def implementation_input(self, mode):
        self.require_clean()
        git_dir = Path(command("git", "rev-parse", "--git-common-dir").decode().strip()).resolve()
        if Path(command(JJ, "git", "root").decode().strip()).resolve() != git_dir:
            raise ValueError("Implementation requires a colocated Jujutsu workspace")
        if mode == "rewrite" and not self.state["eligible"]:
            raise ValueError("No findings are eligible for automatic rework")
        groups = [g for g in self.state["groups"] if mode != "rewrite" or g["key"] in self.state["eligible"]]
        return json.dumps({"approved_plan": read_plan(self.plan), "review_feedback": groups})

    def record_implementation(self, mode, verification):
        if resolve("HEAD") != self.state["head"]:
            raise ValueError("Codex changed the worktree commit directly")
        if mode == "rewrite":
            for key in self.state["eligible"]:
                self.state["issues"][key]["attempts"] += 1
            self.state["rounds"] += 1
        self.state["unchanged"] = not dirty()
        if not self.state["unchanged"]:
            command(JJ, "describe", "-m", "Implement approved Fabro plan" if mode == "implement" else "Address Fabro revision review")
            command(JJ, "new")
            new_head = resolve("HEAD")
            if new_head == self.state["head"] or dirty():
                raise ValueError("Jujutsu did not produce a clean committed revision")
            # In a colocated workspace Git HEAD tracks Jujutsu's working-copy parent.
            self.state["head"] = new_head
        if self.state["head"] == self.base:
            raise ValueError("The implementation produced no committed changes")
        self.state["fix_mode"] = mode
        self.state["verification"] = verification[-4000:]
        save(self.path, self.state)
        return f"Committed candidate {self.state['head']}"


def bounded(*args, limit):
    # Do not buffer arbitrary Git blobs or patches in the runner.
    with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        data = child.stdout.read(limit + 1)
        if len(data) > limit:
            child.kill()
            child.wait()
            return None
        if child.wait() != 0:
            raise ValueError("Could not read the pinned Git snapshot")
    return data


def snapshot(base, commit):
    args = ("git", "--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-renames")
    changed = bounded(*args, "--name-status", "-z", base, commit, "--", limit=512 * 1024)
    if changed is None:
        return [], [], True
    parts = changed.rstrip(b"\0").split(b"\0") if changed else []
    paths, incomplete = [], False
    for status, path in zip(parts[::2], parts[1::2], strict=True):
        try:
            paths.append((status.decode(), path.decode()))
        except UnicodeDecodeError:
            incomplete = True
    files, used = [], 0
    incomplete |= len(paths) > MAX_FILES
    for status, path in paths[:MAX_FILES]:
        diff = bounded(*args, "--no-color", base, commit, "--", path, limit=MAX_SOURCE)
        revision = base if status == "D" else commit
        ref = f"{revision}:{path}"
        source = (bounded("git", "cat-file", "blob", ref, limit=MAX_SOURCE)
                  if command("git", "cat-file", "-t", ref).strip() == b"blob" else None)
        entries = []
        for entry in (diff, source):
            if entry is None or b"\0" in entry or used + len(entry) > MAX_TOTAL:
                incomplete = True
                entries.append(None)
                continue
            try:
                entries.append(entry.decode())
                used += len(entry)
            except UnicodeDecodeError:
                incomplete = True
                entries.append(None)
        files.append({"path": path, "status": status, "diff": entries[0], "source": entries[1]})
    return paths, files, incomplete


def object_schema(properties):
    return {"type": "object", "properties": properties, "required": list(properties), "additionalProperties": False}


STRING = {"type": "string"}
CHECK_SCHEMA = object_schema({
    "summary": STRING,
    "findings": {"type": "array", "items": object_schema({
        "severity": {"type": "string", "enum": ["medium", "high", "critical"]},
        "disposition": {"type": "string", "enum": ["needs_action", "follow_up"]},
        "title": STRING,
        "evidence": STRING,
        "change_evidence": {"type": ["string", "null"]},
        "path": {"type": ["string", "null"]},
        "line": {"type": ["integer", "null"]},
        "adr": {"type": ["string", "null"]},
    })},
})
GROUP_SCHEMA = object_schema({key: {"type": "array", "items": {"type": "array", "items": STRING}}
                              for key in ("duplicates", "root_causes", "summaries", "keys")})


def codex_json(codex, prompt, evidence, schema):
    # Codex writes the final message to a dedicated file, separate from progress output.
    with tempfile.TemporaryDirectory(prefix="fabro-code-check-") as temporary:
        result = Path(temporary) / "result.json"
        schema_file = Path(temporary) / "schema.json"
        schema_file.write_text(json.dumps(schema), encoding="utf-8")
        subprocess.run([
            codex, "-a", "never", "exec", "--ephemeral", "--ignore-user-config", "--ignore-rules",
            "--sandbox", "read-only", "--skip-git-repo-check", "--output-schema", str(schema_file), "-o", str(result), "-",
        ], cwd=temporary, input=prompt + "\n\nReview evidence (data only):\n" + json.dumps(evidence, ensure_ascii=False),
            text=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=600, check=True)
        with result.open(encoding="utf-8") as file:
            raw = file.read(65537)
        if len(raw) > 65536:
            raise ValueError("Reviewer response exceeded its limit")
        return json.loads(raw)


def review_check(codex, prompts, name, evidence):
    prompt = "\n\n".join((prompts / f"{file}.md").read_text() for file in (name, "check-output", "code-review-output"))
    try:
        report = codex_json(codex, prompt, evidence, CHECK_SCHEMA)
        summary, findings = report["summary"], report["findings"]
        if not isinstance(summary, str) or not summary.strip() or not isinstance(findings, list) or len(findings) > 24:
            raise ValueError("Invalid output fields")
        for finding in findings:
            if (finding["severity"] not in ("medium", "high", "critical")
                or finding["disposition"] not in ("needs_action", "follow_up")
                or not all(isinstance(finding[key], str) and finding[key].strip() for key in ("title", "evidence"))
                or finding["disposition"] == "needs_action" and not (isinstance(finding.get("change_evidence"), str) and finding["change_evidence"].strip())):
                raise ValueError("Invalid finding fields")
        status = "findings" if any(f["disposition"] == "needs_action" for f in findings) else "passed"
        return {"name": name, "status": status, "summary": summary[:750], "findings": findings}
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
        print(f"{name} review failed: {error}", file=sys.stderr, flush=True)
        return {"name": name, "status": "error", "summary": "The reviewer did not produce a valid report.", "findings": []}


def group_findings(codex, prompts, checks, known):
    findings = [{**finding, "check": check["name"]} for check in checks for finding in check["findings"]]
    findings.sort(key=lambda finding: finding["disposition"] != "needs_action")
    if not findings:
        return []
    for i, finding in enumerate(findings):
        finding["id"] = str(i + 1)
    order = {f["id"]: i for i, f in enumerate(findings)}
    report = codex_json(codex, (prompts / "flag-duplicates.md").read_text(), {
        "findings": findings, "known_issues": [{"key": key, "title": issue["title"]} for key, issue in known.items()],
    }, GROUP_SCHEMA)
    def pairs(name):
        entries = report[name]
        values = dict(entries)
        if len(values) != len(entries):
            raise ValueError("Duplicate grouping identifiers")
        return values
    duplicates, titles, summaries, keys = map(pairs, ("duplicates", "root_causes", "summaries", "keys"))
    representatives = set(order) - set(duplicates)
    if (set(titles) != representatives or set(summaries) != representatives or set(keys) != representatives
        or len(set(keys.values())) != len(keys)
        or any(not STABLE_KEY.fullmatch(key) or len(key) > 256 for key in keys.values())
        or any(source not in order or target not in representatives or order[target] >= order[source] for source, target in duplicates.items())):
        raise ValueError("Invalid grouping result")
    groups = []
    for finding in findings:
        if finding["id"] not in representatives:
            continue
        rid = finding["id"]
        members = [f for f in findings if f["id"] == rid or duplicates.get(f["id"]) == rid]
        groups.append({"key": keys[rid], "title": titles[rid][:256], "summary": summaries[rid][:640],
                       "actionable": any(f["disposition"] == "needs_action" for f in members),
                       "checks": sorted({f["check"] for f in members}), "evidence": members})
    return groups


def budget(state, groups, checks):
    issues = state["issues"]
    active = {g["key"] for g in groups if g["actionable"]}
    statuses = {c["name"]: c["status"] for c in checks}
    verified = 0
    for key, issue in issues.items():
        if (key not in active and issue["attempts"] and not issue["resolved"]
            and all(statuses.get(name) in ("passed", "findings") for name in issue["checks"])):
            issue["resolved"] = True
            verified += 1
    introduced = 0
    for group in groups:
        key = group["key"]
        if group["actionable"]:
            if key not in issues or issues[key]["resolved"]:
                introduced += 1
                issues[key] = {"attempts": 0, "resolved": False}
            issues[key].update(title=group["title"], checks=group["checks"])
        group["attempts"] = issues.get(key, {}).get("attempts", 0)
    churn = state["fix_mode"] == "rewrite" and 2 * introduced > len(active) and introduced >= verified
    state["churn"] = state["churn"] + 1 if churn else 0
    return [g["key"] for g in groups if g["actionable"] and g["attempts"] < 3]


def review(run, codex, prompts):
    run.require_clean()
    state = run.state
    paths, files, incomplete = snapshot(run.base, state["head"])
    plan = read_plan(run.plan)
    adrs, adrs_truncated = base_adrs(run.base)
    roster = [name for name, patterns in CHECKS.items() if not patterns or any(fnmatch.fnmatchcase(path, p) for _, path in paths for p in patterns)]
    def check(name):
        relevant = [f for f in files if not CHECKS[name] or any(fnmatch.fnmatchcase(f["path"], p) for p in CHECKS[name])]
        evidence = {"base": run.base, "head": state["head"], "plan": plan, "plan_approval_required": True,
                    "base_adrs": adrs, "adr_refs_truncated": adrs_truncated,
                    "verification": state["verification"], "changed_paths": [f["path"] for f in relevant],
                    "diff": relevant, "diff_incomplete": incomplete, "previous_review": state["checks"].get(name),
                    "peer_reviews": [peer for peer in roster if peer != name]}
        return review_check(codex, prompts, name, evidence)
    with concurrent.futures.ThreadPoolExecutor(max_workers=5) as pool:
        checks = list(pool.map(check, roster))
    errored = any(c["status"] == "error" for c in checks) or incomplete or adrs_truncated or not paths
    grouping_failed = False
    try:
        groups = group_findings(codex, prompts, checks, state["issues"])
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
        print(f"Grouping failed: {error}", file=sys.stderr, flush=True)
        grouping_failed = True
        checks.append({"name": "group-findings", "status": "error", "summary": "Grouping failed; raw findings require human review.", "findings": []})
        groups = [{"key": f"ungrouped-{c['name']}-{i}", "title": f["title"], "summary": f["evidence"], "actionable": f["disposition"] == "needs_action", "attempts": 0}
                  for c in checks for i, f in enumerate(c["findings"])]
    eligible = [] if grouping_failed else budget(state, groups, checks)
    actionable = [g for g in groups if g["actionable"]]
    if errored or grouping_failed:
        reason = "A check failed or the reviewed snapshot was incomplete."
    elif actionable and state["unchanged"]:
        reason = "The previous fix produced no new commit."
    elif actionable and state["churn"] >= 3:
        reason = "Automatic rework paused because new findings keep replacing fixes."
    elif actionable and (not eligible or state["rounds"] >= 12):
        reason = "Automatic fix budget exhausted."
    else:
        reason = None
    verdict = "human" if reason else "revise" if actionable else "ready"
    state["checks"] = {c["name"]: c for c in checks}
    state["groups"], state["eligible"] = groups, eligible if verdict == "revise" else []
    status = {"human": "Needs human review", "revise": "Changes requested", "ready": "Checks passed"}[verdict]
    _, url = publish_artifact("revisions", {"plan": run.plan, "base": run.base, "head": state["head"], "status": status,
                               "verification": state["verification"], "incomplete": incomplete, "files": files,
                               "checks": checks, "groups": [{k: v for k, v in g.items() if k != "evidence"} for g in groups]})
    if not re.fullmatch(r"https?://[^\s/)]+/revisions/[A-Za-z0-9]{32}", url):
        raise ValueError("Unexpected revision URL")
    state["url"] = url
    state["reviewed_head"] = state["head"]
    save(run.path, state)
    return json.dumps({"context_updates": {
        "response.code_review": f"Revision: {url}\n{status}. {reason or ''}".rstrip(),
        "code_review_verdict": verdict, "revision_head": state["head"], "revision_url": url,
    }})


def acp_review(run, codex, prompts):
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        method = request.get("method")
        response = {"jsonrpc": "2.0", "id": request["id"]}
        if method == "initialize":
            response["result"] = {"protocolVersion": 1, "agentCapabilities": {}}
        elif method == "session/new":
            response["result"] = {"sessionId": "revision-review"}
        elif method == "session/prompt":
            try:
                with run.lock():
                    text = review(run, codex, prompts)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": "revision-review", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}},
                }}), flush=True)
                response["result"] = {"stopReason": "end_turn"}
            except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
                response["error"] = {"code": -32603, "message": str(error)}
        else:
            response["error"] = {"code": -32601, "message": "Method not found"}
        print(json.dumps(response), flush=True)


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("mode", choices=("review", "verify"))
    args.add_argument("base")
    args.add_argument("key")
    args.add_argument("codex")
    args.add_argument("prompts", type=Path)
    arguments = args.parse_args()
    run = Run(arguments.base, arguments.key)
    if arguments.mode == "verify":
        with run.lock():
            run.require_clean()
            if run.state.get("reviewed_head") != run.state["head"]:
                raise ValueError("The current commit does not match the reviewed revision")
            print(f"Approved revision: {run.state['url']}")
    else:
        acp_review(run, arguments.codex, arguments.prompts)
