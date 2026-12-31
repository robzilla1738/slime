"""Check the exact context-history argv under strict Bash, without running a campaign."""

from pathlib import Path
import subprocess
import unittest


class QualifyContextArgs(unittest.TestCase):
    def test_modes_and_literal_cli_path(self):
        script = (Path(__file__).resolve().parents[1] / "qualify.sh").read_text()
        modes = script[script.index("mode="):script.index("esac") + 4]
        invocation, = (
            line.split(" | tee", 1)[0]
            for line in script.splitlines()
            if line.startswith("python3 -B bench/v008/editor/context_history.py ")
        )
        probe = modes + '\nset -- ' + invocation + '\nprintf "%s\\n" "$@"\n'
        expected = ["python3", "-B", "bench/v008/editor/context_history.py", "cli path/*/slime"]
        for args, extra in [([], ["--smoke"]), (["full"], []), (["smoke"], ["--smoke"])]:
            with self.subTest(args=args):
                output = subprocess.check_output(
                    ["/bin/bash", "-euo", "pipefail", "-s", "--", *args],
                    input=probe,
                    text=True,
                    env={"slime": expected[-1]},
                )
                self.assertEqual(output.splitlines(), expected + extra)


if __name__ == "__main__":
    unittest.main()
