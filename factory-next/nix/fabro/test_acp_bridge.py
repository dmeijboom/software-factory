import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import os

ADAPTER = Path(__file__).with_name("acp-bridge.py")
SPEC = importlib.util.spec_from_file_location("acp_bridge", ADAPTER)
viewer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(viewer)


class PlanSubmissionTests(unittest.TestCase):
    def test_publish_requires_a_submission_and_records_its_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            staged, handoff = (Path(directory) / name for name in ("submission.json", "handoff.json"))
            draft = {"title": "Typed title", "markdown": "## A heading in the body"}
            (Path(directory) / "factory-next-origin").write_text("http://viewer\n", encoding="utf-8")
            with patch.dict(os.environ, FABRO_HOME=directory):
                with self.assertRaisesRegex(ValueError, "did not call submit_plan_draft"):
                    viewer.publish_draft(staged, handoff, "base")
                self.assertFalse(handoff.exists())
                staged.write_text(json.dumps(draft), encoding="utf-8")
                result = json.loads(viewer.publish_draft(staged, handoff, "base"))["context_updates"]
                self.assertEqual(viewer.read_plan(result["plan_draft_id"]), "# Typed title\n\n" + draft["markdown"])
            self.assertEqual(result["response.plan"], "http://viewer/plans/" + result["plan_draft_id"])
            self.assertEqual(viewer.read_handoff(handoff, "base")["id"], result["plan_draft_id"])
            with self.assertRaisesRegex(ValueError, "pinned base"):
                viewer.read_handoff(handoff, "wrong base")


if __name__ == "__main__":
    unittest.main()
