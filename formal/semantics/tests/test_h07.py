"""Independent examples from slime-fuzz 2b7f98c0, positive program 42."""

from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

from core_interp import interpret
from h07_bridge import project


class H07ProjectionTests(unittest.TestCase):
    source = (HERE / "h07_tasks_42.slime").read_text(encoding="utf-8")

    def test_task_sections(self):
        cases = project(self.source)
        self.assertEqual(interpret(cases["tasks"])["value"], 5567)
        self.assertEqual(interpret(cases["extra_tasks"])["value"], 107)

    def test_new_message_is_observed(self):
        source = self.source.replace("ex_relay(ch, 45u64)", "ex_relay(ch, 50u64)")
        self.assertEqual(interpret(project(source)["extra_tasks"])["value"], 112)

    def test_unknown_operation_requires_new_semantics(self):
        with self.assertRaises(ValueError):
            project(self.source.replace("counter.fetch_add", "counter.swap"))


if __name__ == "__main__":
    unittest.main()
