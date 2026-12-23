import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ADAPTER = Path(__file__).with_name("acp-bridge.py")
SPEC = importlib.util.spec_from_file_location("acp_bridge", ADAPTER)
viewer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(viewer)


class PlanSubmissionTests(unittest.TestCase):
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
                staged.write_text(json.dumps(draft), encoding="utf-8")
                result = json.loads(viewer.publish_draft(staged, handoff, "base"))["context_updates"]
                self.assertEqual(json.loads(call.call_args.args[0].data), draft)
            self.assertEqual(result["response.plan"], url)
            self.assertEqual(viewer.read_handoff(handoff, "base")["id"], result["plan_draft_id"])
            with self.assertRaisesRegex(ValueError, "pinned base"):
                viewer.read_handoff(handoff, "wrong base")


if __name__ == "__main__":
    unittest.main()
