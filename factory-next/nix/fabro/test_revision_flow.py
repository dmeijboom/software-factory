import unittest
from unittest.mock import patch

import revision_flow as flow


def issue(key="queue|retry|duplicate"):
    return {"key": key, "title": key, "actionable": True, "checks": ["plan-alignment"]}


class RevisionFlowTests(unittest.TestCase):
    def test_budget_is_per_occurrence_and_recurrence_requires_a_verified_fix(self):
        group = issue()
        state = {"issues": {}, "fix_mode": "implement", "churn": 0}
        check = {"name": "plan-alignment", "status": "findings"}
        self.assertEqual(flow.budget(state, [group], [check]), [group["key"]])
        record = state["issues"][group["key"]]
        record["attempts"] = 3
        self.assertEqual(flow.budget(state, [group], [check]), [])
        flow.budget(state, [], [{**check, "status": "error"}])
        self.assertFalse(record["resolved"])
        flow.budget(state, [], [{**check, "status": "passed"}])
        self.assertTrue(record["resolved"])
        self.assertEqual(flow.budget(state, [group], [check]), [group["key"]])
        self.assertEqual(group["attempts"], 0)

    def test_consecutive_churn_is_counted_on_automatic_rounds(self):
        state = {"issues": {}, "fix_mode": "rewrite", "churn": 0}
        for i in range(3):
            flow.budget(state, [issue(f"queue|retry|case-{i}")], [{"name": "plan-alignment", "status": "findings"}])
        self.assertEqual(state["churn"], 3)

    def test_grouping_cannot_drop_or_invent_findings(self):
        checks = [{"name": "alignment", "findings": [{"disposition": "needs_action"}]}]
        with patch.object(flow, "codex_json", return_value={"duplicates": [], "root_causes": [], "summaries": [], "keys": []}):
            with self.assertRaisesRegex(ValueError, "Invalid grouping"):
                flow.group_findings("codex", flow.Path(__file__).parents[2] / "prompts", checks, {})
