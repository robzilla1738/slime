"""A changed body after a braced failure set must count as an edit."""
from pathlib import Path
import sys
import unittest

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
from source_inventory import compare_functions, inspect_source


class FailureSet(unittest.TestCase):
    def test_failed_write_changes_the_cleanup_policy(self):
        original = (TOOLS.parents[1] / "bench/v03/blood/w1_stream_log/main.blood").read_text()
        target = original.replace("st.broken_pipe = true", "st.broken_pipe = false", 1)
        self.assertNotEqual(original, target)
        count = compare_functions(original, original)["original_functions"]
        self.assertGreaterEqual(count, 1)
        self.assertEqual(inspect_source(original, original)["automatic"], count)
        self.assertEqual(inspect_source(original, target)["automatic"], count - 1)


if __name__ == "__main__":
    unittest.main()
