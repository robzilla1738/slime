#!/usr/bin/env python3
"""Regression checks for the E05 translator and Core Slime model.

These are tests for the experiment tooling, not production compiler tests.
Each case states the real Slime behavior (check only) and the required model
behavior.  Translation must fail closed: unsupported constructs raise rather
than becoming static/no-op uses.
"""

from __future__ import annotations

import pathlib
import sys
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from core_model import check_program, run_concrete  # noqa: E402
from translate import TranslationError, translate_source  # noqa: E402

N13 = """
fn main() {
    let mut s = String.from("alpha beta alpha beta alpha beta")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let x = v[0]
    s.clear()
    println("{x}")
}
"""

HELPER_RETURN = """
fn pick(s: str) -> str { s }
fn main() {
    let mut o = String.from("alpha beta alpha beta alpha beta")
    let x = pick(o.as_str())
    o.clear()
    println(x)
}
"""

HELPER_RETURN_INTERP = """
fn pick(s: str) -> str { s }
fn main() {
    let mut o = String.from("alpha beta alpha beta alpha beta")
    let x = pick(o.as_str())
    o.clear()
    println("{x}")
}
"""

HELPER_RETURN_VALID = """
fn pick(s: str) -> str { s }
fn main() {
    let mut o = String.from("alpha beta alpha beta alpha beta")
    let x = pick(o.as_str())
    println(x)
    o.clear()
    println(o.len())
}
"""


class TranslateRegressionTests(unittest.TestCase):
    def test_n13_interpolated_view_use_is_translated_and_rejected(self) -> None:
        core = translate_source(N13)
        chk = check_program(core)
        self.assertFalse(
            chk["accepted"],
            "n13 must not be accepted: println(\"{x}\") reads the stale view x",
        )
        self.assertEqual(chk["errors"][0]["code"], "E05_STALE_VIEW")
        conc = run_concrete(core)
        self.assertFalse(conc["ok"], "n13 concrete run must read the stale view")

    def test_helper_return_view_is_preserved_and_rejected(self) -> None:
        core = translate_source(HELPER_RETURN)
        chk = check_program(core)
        self.assertFalse(
            chk["accepted"],
            "a helper returning a borrowed view must not lose the view binding",
        )
        self.assertEqual(chk["errors"][0]["code"], "E05_STALE_VIEW")
        conc = run_concrete(core)
        self.assertFalse(conc["ok"], "the helper-return stale view must fault")

    def test_helper_return_view_with_interpolation_is_rejected(self) -> None:
        core = translate_source(HELPER_RETURN_INTERP)
        chk = check_program(core)
        self.assertFalse(chk["accepted"])
        self.assertEqual(chk["errors"][0]["code"], "E05_STALE_VIEW")

    def test_helper_return_view_valid_read_before_mutation_passes(self) -> None:
        core = translate_source(HELPER_RETURN_VALID)
        chk = check_program(core)
        self.assertTrue(chk["accepted"], chk["errors"])
        conc = run_concrete(core)
        self.assertTrue(conc["ok"], conc["faults"])

    def test_unknown_helper_fails_closed(self) -> None:
        src = """
fn main() {
    let mut o = String.from("alpha beta")
    let x = missing_helper(o.as_str())
    println(x)
}
"""
        with self.assertRaises(TranslationError):
            translate_source(src)

    def test_unsupported_format_spec_fails_closed(self) -> None:
        src = """
fn main() {
    let x = 1
    println("{x:q}")
}
"""
        with self.assertRaises(TranslationError):
            translate_source(src)


if __name__ == "__main__":
    unittest.main()
