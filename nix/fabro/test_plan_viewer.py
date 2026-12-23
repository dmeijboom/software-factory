import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ADAPTER = Path(__file__).with_name("plan-viewer.py")
SPEC = importlib.util.spec_from_file_location("plan_viewer", ADAPTER)
viewer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(viewer)


class PlanSubmissionTests(unittest.TestCase):
    def test_stdio_tool_stages_typed_fields_and_is_idempotent(self):
        def request(index, draft):
            return {"jsonrpc": "2.0", "id": index, "method": "tools/call", "params": {
                "name": "submit_plan_draft", "arguments": draft,
            }}

        draft = {"title": "Retry plan", "markdown": "A complete plan with no Markdown headings."}
        requests = [
            {"jsonrpc": "2.0", "id": 0, "method": "tools/list"},
            request(1, {"title": "Missing body"}),
            request(2, draft),
            request(3, draft),
            request(4, {**draft, "markdown": "A different draft"}),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "submission.json"
            result = subprocess.run(
                [sys.executable, str(ADAPTER), "submit", str(path)],
                input="\n".join(map(json.dumps, requests)) + "\n", text=True, capture_output=True, check=True,
            )
            listed, invalid, accepted, retried, conflict = map(json.loads, result.stdout.splitlines())
            self.assertEqual(listed["result"]["tools"], [viewer.TOOL])
            self.assertTrue(invalid["result"]["isError"])
            self.assertNotIn("isError", accepted["result"])
            self.assertEqual(accepted["result"], retried["result"])
            self.assertTrue(conflict["result"]["isError"])
            self.assertEqual(json.loads(path.read_text()), draft)

    def test_publish_requires_a_submission_and_records_its_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            staged, handoff = (Path(directory) / name for name in ("submission.json", "handoff.json"))
            draft = {"title": "Typed title", "markdown": "## A heading in the body"}
            url = "http://viewer/plans/" + "a" * 32
            with patch.object(viewer, "call_viewer", return_value=url) as call:
                with self.assertRaisesRegex(ValueError, "did not call submit_plan_draft"):
                    viewer.publish_draft(staged, handoff, "base")
                call.assert_not_called()
                self.assertFalse(handoff.exists())
                viewer.submit_draft(staged, draft)
                result = json.loads(viewer.publish_draft(staged, handoff, "base"))["context_updates"]
                self.assertEqual(json.loads(call.call_args.args[0].data), draft)
            self.assertEqual(result["response.plan"], url)
            self.assertEqual(viewer.read_handoff(handoff, "base")["id"], result["plan_draft_id"])
            with self.assertRaisesRegex(ValueError, "pinned base"):
                viewer.read_handoff(handoff, "wrong base")


if __name__ == "__main__":
    unittest.main()
