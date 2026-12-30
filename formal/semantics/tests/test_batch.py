"""A wrong sign bit must fail even when the low 31 bits match."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from core_ast import parse
from slime_translate import translate_batch


def cases():
    return [parse(f"(program (fn probe () -> Int {x}))") for x in (0, 7, -1)]


class BatchTests(unittest.TestCase):
    def test_sign_bit_is_observable(self):
        good = translate_batch(cases(), [0, 7, -1])
        wrong = translate_batch(cases(), [0, 7, 2147483647])
        self.assertNotEqual(good, wrong)

    def test_cardinality_and_bounds(self):
        for invalid in ([], [0, 7], [0, 7, -1, 2], [0, 7, 2**31], [0, 7, True]):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                translate_batch(cases(), invalid)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--write-controls":
        root = Path(sys.argv[2])
        root.mkdir(parents=True, exist_ok=True)
        for name, value in (("good", -1), ("wrong", 2147483647)):
            (root / f"{name}.slime").write_text(translate_batch(cases(), [0, 7, value]), encoding="utf-8")
    else:
        unittest.main()
