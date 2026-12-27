"""An accepted reset, a missing accept and an ambiguous port are different outcomes."""
import unittest
from w5_peers import summarize


class PeerTrace(unittest.TestCase):
    def setUp(self):
        self.trace = dict(
            ports=[[str(i), 10000 + i] for i in range(1, 81)],
            accepts=[f"accept slot {10000+i}" for i in range(2, 81)],
            bursts=[dict(fresh=80, firstId=1)],
            failures=[dict(key="burst/ECONNRESET", id=str(i), localPort=10000+i)
                      for i in range(1, 4)],
        )

    def test_attribution(self):
        self.trace["accepts"].append("accept wait 10003")
        self.assertEqual(summarize(self.trace)["outcomes"], dict(
            control_matched=77, failed_absent=1, failed_matched=1, failed_ambiguous=1))

    def test_reject_missing_control(self):
        self.trace["accepts"].pop()
        with self.assertRaises(AssertionError):
            summarize(self.trace)

    def test_reject_wrong_port(self):
        self.trace["failures"][0]["localPort"] += 1
        with self.assertRaises(AssertionError):
            summarize(self.trace)

    def test_reject_duplicate_id(self):
        self.trace["ports"].append(["1", 10001])
        with self.assertRaises(AssertionError):
            summarize(self.trace)


if __name__ == "__main__":
    unittest.main()
