"""Reject plausible rehashed-or-mutated boundary observations."""
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from boundary import BACKENDS, cases, invalid, predictions, source, verify


class BoundaryControls(unittest.TestCase):
    def test_altered_observations(self):
        _, _, *params = next(cases(True))
        code = source(*params)
        expected = list(predictions(*params))
        line = code[:code.index("total +=")].count("\n") + 1
        report = dict(calls=[[fn, x] for fn, x, _ in expected],
                      diagnostics=[dict(code="E0405", severity="error",
                                        primary_span=dict(start_line=line, start_col=9))],
                      results={k: [n for _, _, n in expected] for k in BACKENDS})
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "sample.slime").write_text(code)
            (folder / "sample_invalid.slime").write_text(invalid(code))

            def check(data):
                (folder / "sample.json").write_text(json.dumps(data))
                verify(folder, "sample", code, expected)

            check(report)
            for mutate in (
                lambda r: r["results"].pop("vm"),
                lambda r: r["results"]["web"].pop(),
                lambda r: r["results"]["jit"].__setitem__(1, 0),
                lambda r: r["results"]["native"].append(1),
                lambda r: r["diagnostics"][0].update(code="E0301"),
                lambda r: r["diagnostics"][0]["primary_span"].update(start_col=7),
                lambda r: r["calls"].reverse(),
            ):
                edited = deepcopy(report)
                mutate(edited)
                with self.assertRaises(ValueError):
                    check(edited)
            (folder / "sample_invalid.slime").write_text(code)
            with self.assertRaises(ValueError):
                check(report)


if __name__ == "__main__":
    unittest.main()
