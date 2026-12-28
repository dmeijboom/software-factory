"""Offline catalog parity and native graph contract checks."""

import glob
import json
from pathlib import Path
import re
import subprocess
import unittest

HERE = Path(__file__).resolve().parent
REVIEW = HERE / "review"
PROMPTS = REVIEW / "prompts"


def load(path):
    return json.loads(path.read_bytes())


def index(items):
    return {item["id"]: item for item in items}


class BrainpodAutoReviewTest(unittest.TestCase):
    def test_only_applicable_isolated_checks_and_terminal_report(self):
        catalog = json.loads(subprocess.check_output([
            "nix", "eval", "--offline", "--json", "--file", str(HERE / "brainpod-auto-review.nix")
        ]))
        workflow = catalog["workflow"]
        nodes = index(workflow["nodes"])
        roles = index(catalog["agents"])
        self.assertEqual(workflow["projectId"], "brainpod")
        self.assertFalse(workflow["shared"])
        expected = set(index(load(REVIEW / "checks.json"))) - {"plan-alignment"}
        self.assertEqual(set(nodes) - {"snapshot", "select", "report"}, expected)
        self.assertEqual(set(roles), {nodes[check]["agentId"] for check in expected})
        for name in expected:
            self.assertTrue(nodes[name]["isolatedReview"])
            self.assertEqual(nodes[name]["type"], "agent")
            self.assertNotIn("rejectTo", nodes[name])
        self.assertEqual(nodes["snapshot"]["review"]["action"], "pr-snapshot")
        self.assertEqual(nodes["report"]["review"]["action"], "report")
        self.assertEqual(nodes["select"]["review"]["checks"], nodes["report"]["review"]["checks"])
        self.assertEqual({(edge["source"], edge["target"]) for edge in workflow["edges"]},
                         {("snapshot", "select")} | {("select", name) for name in expected} |
                         {(name, "report") for name in expected})


class FullReviewTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.catalog = json.loads(subprocess.check_output([
            "nix", "eval", "--offline", "--json", "--file", str(HERE / "full-review.nix")
        ]))
        cls.v4 = load(HERE / "brainhive-plan-and-review.json")
        cls.roster = load(REVIEW / "checks.json")
        cls.checks = [
            {"node": row["id"], **{key: value for key, value in row.items() if key != "prompt"}}
            for row in cls.roster
        ]
        cls.workflow = cls.catalog["workflow"]
        cls.nodes = index(cls.workflow["nodes"])
        cls.agents = index(cls.catalog["agents"])

    def prompt(self, node):
        return self.agents[self.nodes[node]["agentId"]]["prompt"].encode()

    def assert_artifact(self, node, name, path, media_type="application/json"):
        self.assertIn({"name": name, "path": path, "mediaType": media_type, "required": True},
                      self.nodes[node]["artifactOutputs"])

    def test_v4_assets_intake_planner_and_delivery_parity(self):
        for field in ["project", "sandbox", "mcpServers"]:
            self.assertEqual(self.catalog[field], self.v4[field])
        self.assertEqual(self.workflow["id"], self.v4["workflow"]["id"])
        self.assertEqual(self.workflow["name"], self.v4["workflow"]["name"])
        self.assertEqual({role["model"] for role in self.agents.values()}, {"gpt-6.2-sol"})
        self.assertEqual(self.workflow["status"], "draft")
        for field in ["projectId", "shared", "sandboxProfileId"]:
            self.assertEqual(self.workflow[field], self.v4["workflow"][field])
        v4_agents = index(self.v4["agents"])
        self.assertTrue(self.agents.keys().isdisjoint(v4_agents))
        bindings = [node["agentId"] for node in self.nodes.values() if node["type"] == "agent"]
        self.assertCountEqual(bindings, self.agents.keys())
        self.assertEqual(len(self.agents), len(self.catalog["agents"]))
        for node, role in [("kaneo-intake", "brainhive-kaneo-intake"), ("plan", "brainhive-planner")]:
            payload = self.agents[self.nodes[node]["agentId"]]
            self.assertEqual({k: v for k, v in payload.items() if k not in {"id", "name", "model"}},
                             {k: v for k, v in v4_agents[role].items() if k not in {"id", "name", "model"}})
        delivery = index(self.v4["workflow"]["nodes"])["github-delivery"]
        self.assertEqual(self.nodes["github-delivery"], {
            **delivery,
            "githubDelivery": {**delivery["githubDelivery"], "summaryArtifact": "Candidate"},
        })
        self.assertIn("## PR summary", self.nodes["implement"]["nodePrompt"])

    def test_plan_scope_is_part_of_draft_review_and_approval(self):
        draft = self.nodes["plan"]["nodePrompt"]
        self.assertIn("`In scope` and `Out of scope`", draft)
        self.assertIn("Separate manual rollout or backfill from code changes", draft)
        reviewer = self.prompt("plan-review").decode()
        self.assertIn("raise a blocking question with the smallest viable alternative", reviewer)
        self.assertIn("explicit exclusions agreed", self.nodes["approve-plan"]["taskPrompt"])

    def test_plan_uses_loopforge_markdown_with_text_fallback(self):
        draft = self.nodes["plan"]["nodePrompt"]
        self.assertIn("override any inherited instruction to wrap decisions in HTML", draft)
        self.assertIn("standalone fenced `mermaid` block with a short plain-text explanation", draft)

    def test_roster_and_applicability(self):
        selected = self.nodes["check-select"]["review"]
        self.assertEqual(selected, {"action": "select", "source": "implement",
                                    "artifact": "Candidate patch", "decision": "code-decision",
                                    "checks": self.checks})
        self.assertEqual(self.nodes["code-collect"]["review"], {
            "action": "collect", "selector": "check-select", "checks": self.checks, "decision": "code-decision"
        })
        self.assertEqual(self.nodes["code-collect"]["joinRule"], "none_failed_min_one_success")

        # Exercise the generated path patterns, not the LoopForge matcher.
        always = {"plan-alignment", "owasp", "security-by-design", "privacy-by-design"}
        cases = {
            (): set(),
            ("docs/README.md",): set(),
            ("main.go", "crates/factory/src/lib.rs", "pkg/thing.pyi"): {
                "language-go", "language-rust", "language-python"
            },
            ("package.mts",): {"language-javascript"},
            ("MAIN.GO",): {"language-go"},
            ("src/ui/view.tsx",): {"language-javascript", "framework-react"},
            (".github/workflows/nested/lint.yaml",): {"github-workflows"},
            (".github/lint.yaml",): set(),
            ("Chart.lock", "charts/gateway/templates/svc.yml", "charts/gateway/values-test.yaml"): {"helm"},
        }
        for paths, expected in cases.items():
            with self.subTest(paths=paths):
                matched = {
                    check["id"] for check in selected["checks"]
                    if check.get("always") or any(
                        re.match(glob.translate(pattern, recursive=True, include_hidden=True, seps="/"),
                                 path, flags=re.IGNORECASE | re.ASCII)
                        for pattern in check.get("paths", []) for path in paths
                    )
                }
                self.assertEqual(matched, always | expected)

    def test_original_review_prompt_bytes_and_strict_schemas(self):
        def assert_in_order(node, files):
            remaining = self.prompt(node)
            for file in files:
                _, found, remaining = remaining.partition(file.read_bytes())
                self.assertTrue(found, f"{node}: missing unchanged {file}")

        common = PROMPTS / "checks/check-output.md"
        for check in self.roster:
            name = check["id"]
            with self.subTest(check=name):
                assert_in_order(name, [PROMPTS / "checks" / check["prompt"], common,
                                       PROMPTS / "checks/code-review-output.md", REVIEW / "schemas/check.json"])
                self.assert_artifact(name, "Review report", f"{name}.json")
        assert_in_order("plan-review", [PROMPTS / "workflows/plan-review.md", PROMPTS / "checks/adr-review.md",
                                        common, REVIEW / "schemas/plan-review.json"])
        self.assert_artifact("plan-review", "Review report", "plan-review.json")
        for kind in ("plan", "code"):
            group = f"{kind}-group"
            assert_in_order(group, [PROMPTS / "checks/flag-duplicates.md", REVIEW / "schemas/grouping.json"])
            self.assertIn(f"{kind}-collect".encode(), self.prompt(group))
            self.assert_artifact(group, "Grouping", f"{kind}-grouping.json")
            self.assertIn(b"`Grouping input`", self.prompt(group))
            self.assertIn(b"`grouping-input.json`", self.prompt(group))
        for name in [c["id"] for c in self.roster] + ["plan-review", "plan-group", "code-group"]:
            with self.subTest(node=name):
                node = self.nodes[name]
                self.assertIs(node["isolatedReview"], True)
                self.assertEqual(node["maxAttempts"], 2)
                self.assertNotIn("rejectTo", node)
                self.assertIn(b"decision `pass` to mark report delivery", self.prompt(name))

    def test_native_graph_edges(self):
        plain = [
            "kaneo-intake", "plan", "plan-review", "plan-collect", "plan-group", "plan-decision",
            "approve-plan", "implement", "verify",
        ]
        end = ["code-collect", "code-group", "code-decision", "approve-code", "github-delivery"]
        expected = [(a, b, None) for chain in (plain, end) for a, b in zip(chain, chain[1:])]
        expected += [("verify", "check-select", ("verified",)),
                     ("verify", "verification-recovery", ("recover",))]
        for check in self.checks:
            expected += [("check-select", check["node"], (check["id"],)),
                         (check["node"], "code-collect", None)]
        actual = []
        for edge in self.workflow["edges"]:
            self.assertEqual(edge["when"], "success")
            route = edge.get("condition")
            if route is not None:
                self.assertEqual(route["type"], "route")
            actual.append((edge["source"], edge["target"], tuple(route["values"]) if route else None))
        self.assertCountEqual(actual, expected)
        self.assertEqual(len(index(self.workflow["edges"])), len(expected))
        self.assertCountEqual(self.nodes.keys(), {node for a, b, _ in expected for node in (a, b)})
        self.assertEqual(len(self.nodes), len(self.workflow["nodes"]))

    def test_verify_and_recovery_cannot_bypass_review(self):
        self.assert_artifact("implement", "Verification commands", "verification-plan.json")
        self.assert_artifact("implement", "Candidate patch", "candidate.patch", "text/plain")
        self.assertIn(b"`Independent verification`", self.prompt("verification-recovery"))
        self.assertIn(b"`independent-verification.md`", self.prompt("verification-recovery"))
        self.assertEqual(self.nodes["verify"]["review"], {
            "action": "verify", "source": "implement", "artifact": "Verification commands"
        })
        self.assertEqual(self.nodes["verify"]["type"], "review-control")
        self.assertIs(self.nodes["verify"]["isolatedReview"], True)
        self.assertNotIn("artifactOutputs", self.nodes["verify"])
        self.assertIn(b'`{"commands":""}`', self.prompt("implement"))
        self.assertIn(b"git rev-parse --git-path agentflow-baseline", self.prompt("implement"))
        self.assertIn(b'git diff --no-ext-diff --no-textconv --no-renames --binary --full-index "$base" HEAD --',
                      self.prompt("implement"))
        recovery = self.nodes["verification-recovery"]
        self.assertEqual(recovery["type"], "agent")
        self.assertEqual(recovery["review"], {"action": "recovery"})
        self.assertEqual(recovery["rejectTo"], "implement")
        self.assertEqual(recovery["maxReworks"], 3)
        self.assertNotIn("artifactOutputs", recovery)
        for evidence in [(REVIEW / "verification-recovery.md").read_bytes(),
                         b"decision `rework`", b"decision `human`", b"retry from `verify`", b"Never submit `pass`"]:
            self.assertIn(evidence, self.prompt("verification-recovery"))

    def test_native_decisions_and_policy_gates(self):
        self.assertEqual(self.nodes["plan-collect"]["review"], {
            "action": "collect", "plan": True, "checks": [{"id": "plan-review", "node": "plan-review"}],
            "decision": "plan-decision"
        })
        for kind, target, flag in [("plan", "plan", {"plan": True}), ("code", "implement", {})]:
            decision = self.nodes[f"{kind}-decision"]
            gate = self.nodes[f"approve-{kind}"]
            for node in [decision, gate]:
                self.assertEqual(node["rejectTo"], target)
                self.assertNotIn("maxReworks", node)
            self.assertEqual(decision["review"], {
                "action": "decide", "input": f"{kind}-collect", "source": f"{kind}-group", **flag
            })
            self.assertEqual(gate["review"], {"action": "gate", "source": f"{kind}-decision", **flag})
            self.assertEqual(gate["type"], "approval")
            self.assertEqual(gate["approvers"], {"roles": ["owner", "maintainer"]})
            self.assertIn("Fix actionable findings", gate["taskPrompt"])
        self.assertIn("Acknowledge open findings", self.nodes["approve-code"]["taskPrompt"])
        for kind in ("plan", "code"):
            for suffix in ("collect", "decision"):
                node = self.nodes[f"{kind}-{suffix}"]
                self.assertEqual(node["type"], "review-control")
                self.assertNotIn("artifactOutputs", node)
        self.assertEqual(self.nodes["check-select"]["type"], "review-control")


if __name__ == "__main__":
    unittest.main()
