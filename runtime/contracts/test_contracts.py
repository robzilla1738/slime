#!/usr/bin/env python3
"""Failing and passing controls for runtime/contracts/check_contracts.py."""
from __future__ import annotations

import pathlib
import shutil
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import check_contracts  # noqa: E402


def expect_failure(name: str, text: str, needle: str, *, run_clang: bool = False, check_binding: bool = False) -> None:
    with tempfile.TemporaryDirectory(prefix="slime-contract-control-") as td:
        path = pathlib.Path(td) / "contracts.h"
        path.write_text(text, encoding="utf-8")
        errors = check_contracts.validate(
            ROOT, contract_path=path, run_clang=run_clang,
            check_binding=check_binding, check_amalgamation=False,
        )
        if not errors:
            raise AssertionError(f"{name}: mutation unexpectedly passed")
        if not any(needle in err for err in errors):
            raise AssertionError(f"{name}: expected error containing {needle!r}, got {errors[:3]}")
        print(f"control FAIL expected: {name}: {errors[0][:100]}")


def main() -> int:
    original = (ROOT / "runtime/slime_runtime_contracts.h").read_text(encoding="utf-8")
    passing = check_contracts.validate(ROOT)
    if passing:
        raise AssertionError(f"baseline contract check failed: {passing[:3]}")
    print("control PASS: baseline contract and binding check")

    # 1. Missing contract for an exported function.
    start = original.index("SLIME_RT_CONTRACT(\n    \"slime-rt-c\",\n    const char *,\n    slime_trap_name,")
    end = original.index(")\n", start) + 2
    expect_failure("missing exported contract", original[:start] + original[end:], "slime_trap_name")

    # 2. Blank ownership for a function with pointers.
    bad = original.replace(
        '"msg=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); '
        'file=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)"',
        '""', 1,
    )
    if bad == original:
        raise AssertionError("mutation 2 did not change header")
    expect_failure("blank ownership", bad, "ownership missing")

    # 3. Pointer parameter left without an ownership clause.
    bad = original.replace(
        '"msg=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership); '
        'file=borrowed_cstr_in (NUL-terminated read-only string valid for this call; caller retains ownership)"',
        '"no pointer parameters or return; all values passed by value"', 1,
    )
    expect_failure("pointer ownership omission", bad, "ownership claims no pointers")

    # 4. Contract for a function that does not exist.
    bogus = original.replace(
        "\n#endif /* SLIME_RUNTIME_CONTRACTS_H */",
        '\nSLIME_RT_CONTRACT(\n    "slime-rt-c",\n    void,\n    slime_bogus_unexported,\n    (void),\n'
        '    "no pointer parameters or return; all values passed by value",\n'
        '    "no error return; never unwinds",\n'
        '    "any thread; pure test entry"\n)\n\n#endif /* SLIME_RUNTIME_CONTRACTS_H */',
    )
    expect_failure("unknown contract symbol", bogus, "unknown exported function")

    # 5. Conflicting C signature is rejected by clang.
    bad_sig = original.replace(
        'SLIME_RT_CONTRACT(\n    "slime-rt-c",\n    const char *,\n    slime_trap_name,',
        'SLIME_RT_CONTRACT(\n    "slime-rt-c",\n    int,\n    slime_trap_name,', 1,
    )
    expect_failure("conflicting C signature", bad_sig, "C declaration check failed", run_clang=True)

    # 6. Stale generated Slime binding is rejected.
    with tempfile.TemporaryDirectory(prefix="slime-binding-control-") as td:
        bdir = pathlib.Path(td) / "bindings"
        shutil.copytree(ROOT / "runtime/slime-rt-bindings", bdir)
        lib = bdir / "src/lib.slime"
        lib.write_text(lib.read_text(encoding="utf-8") + "\n// stale\n", encoding="utf-8")
        errors = check_contracts.validate(
            ROOT, binding_dir=bdir, run_clang=False, check_amalgamation=False,
        )
        if not any("stale" in err for err in errors):
            raise AssertionError(f"stale binding control failed: {errors[:3]}")
        print(f"control FAIL expected: stale Slime binding: {errors[0][:100]}")
    print("all contract controls passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
