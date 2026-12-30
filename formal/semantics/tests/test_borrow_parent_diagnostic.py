"""Keep distinct H04 ownership refusals bound to their checked causes."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from h04_refusals import refusals


class BorrowParentDiagnostic(unittest.TestCase):
    def test_parent_assignment_and_task_escape_have_distinct_codes(self):
        witnesses = refusals()
        self.assertEqual(witnesses["refusal_borrow_parent"].diagnostic, "C0202")
        self.assertEqual(witnesses["refusal_borrow_parent"].refusal, "E0404")
        self.assertEqual(witnesses["refusal_str_in_task"].refusal, "E0409")


if __name__ == "__main__":
    unittest.main()
