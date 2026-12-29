#!/usr/bin/env python3
"""Mutation controls for the conformance table.

Each control mutates one real case program, proves the verifier rejects the
mutation, then restores the file. Run with a built Slime CLI:

    python3 conformance/test_mutations.py --slime target/release/slime
"""
from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
VERIFY = HERE / "verify.py"


def run_verify(args: list[str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(VERIFY), *args],
        cwd=ROOT, text=True, capture_output=True,
    )


def with_mutation(rel_path: str, mutate, check, slime: str) -> str:
    path = ROOT / rel_path
    original = path.read_text()
    try:
        path.write_text(mutate(original))
        proc = check(slime)
        output = proc.stdout + proc.stderr
        if proc.returncode == 0:
            raise AssertionError(f"mutation unexpectedly passed: {rel_path}\n{output}")
        return output
    finally:
        path.write_text(original)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--slime", default=str(ROOT / "target" / "release" / "slime"))
    args = ap.parse_args()
    slime = str(Path(args.slime).resolve())
    results = []

    # 1-5. `assert false` placed immediately AFTER the real target call must make
    #      runtime verification fail on every backend that claims `works`, which
    #      proves the call path executes there (the old `if let Ok(m) =
    #      Fs.stat("a")` and `arg_count() > 0` gates skipped it silently).
    runtime_rows = [
        ("FsMeta.path_hash", "builtin__FsMeta.path_hash.method.slime", "let h1 = m.path_hash()"),
        ("FsMeta.dev_inode", "builtin__FsMeta.dev_inode.method.slime", "let d1 = m.dev_inode()"),
        ("FsMeta.size", "builtin__FsMeta.size.method.slime", "assert m.size() == 3u64"),
        ("FsMeta.mtime_ns", "builtin__FsMeta.mtime_ns.method.slime", "let t1 = m.mtime_ns()"),
        ("Process.arg", "builtin__Process.arg.cap.slime", "let arg = Process.arg(0u32)"),
    ]
    for name, file, anchor in runtime_rows:
        rel = f"conformance/cases/library/{file}"
        if anchor not in (ROOT / rel).read_text():
            raise AssertionError(f"mutation anchor missing in {rel}: {anchor}")
        out = with_mutation(
            rel,
            lambda s, a=anchor: s.replace(a, a + "\n    assert false", 1),
            lambda exe, n=name: run_verify(["--slime", exe, "--row", f"library.builtin.{n}", "--jobs", "4"]),
            slime,
        )
        failures = re.findall(
            rf"^MISMATCH library\.builtin\.{re.escape(name)}\.(?:cap|method) "
            r"\[(\w+)\]: declared works, observed refused:TRAP_6 ",
            out, re.MULTILINE,
        )
        if sorted(failures) != ["jit", "native", "vm"] or out.count("MISMATCH ") != 3:
            raise AssertionError(out)
        results.append(f"{name}: assert after call failed on VM, JIT and native")

    # 3. Reproduce the reviewer's dead-branch replacement of String.split.
    out = with_mutation(
        "conformance/cases/library/builtin__String.split.method.slime",
        lambda _s: (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if !true { assert s.split(",").len() == 3usize }\n'
            '}\n'
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "constant-false" in out or "gated" in out, out
    results.append("String.split dead branch (!true) -> validation rejected")

    # 4. Reproduce local function shadow / bare call for String.split.
    out = with_mutation(
        "conformance/cases/library/builtin__String.split.method.slime",
        lambda _s: (
            'fn split(a: str, b: str) -> i32 { 1i32 }\n'
            'pub fn main() { assert split("a,b,c", ",") == 1i32 }\n'
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "shadows" in out, out
    results.append("String.split local function shadow -> validation rejected")

    # 5. Dynamic conditional gate around the operation.
    out = with_mutation(
        "conformance/cases/library/builtin__String.split.method.slime",
        lambda _s: (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if s.len() > 0usize { assert s.split(",").len() == 3usize }\n'
            '}\n'
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "gated" in out, out
    results.append("String.split conditional gate -> validation rejected")

    # 6. Exact op.721 signature replaced by local measure_text shadow.
    out = with_mutation(
        "conformance/cases/op/721_desktop_window_measure_text.slime",
        lambda _s: (
            "fn measure_text(a: i32, b: f32, c: u32) -> i32 { 1i32 }\n"
            "pub fn main() { assert measure_text(1i32, 2.0f32, 3u32) == 1i32 }\n"
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "shadows" in out, out
    results.append("op.721 local measure_text shadow -> validation rejected")

    # 10. Constant comparison dead branch (`if 1i32 == 2i32`).
    out = with_mutation(
        "conformance/cases/library/builtin__String.split.method.slime",
        lambda _s: (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    if 1i32 == 2i32 { assert s.split(",").len() == 3usize }\n'
            '}\n'
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "constant-false" in out, out
    results.append("String.split dead branch (1i32 == 2i32) -> validation rejected")

    # 11. Unconditional early return before the operation.
    out = with_mutation(
        "conformance/cases/library/builtin__String.split.method.slime",
        lambda _s: (
            'pub fn main() {\n'
            '    let s = String.from("a,b,c")\n'
            '    return\n'
            '    assert s.split(",").len() == 3usize\n'
            '}\n'
        ),
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "gated" in out, out
    results.append("String.split after early return -> validation rejected")

    # 12. Local `fn close()` shadow for a handle method.
    out = with_mutation(
        "conformance/cases/library/builtin__TlsStream.close.handle.slime",
        lambda _s: "fn close() -> bool { true }\npub fn main() { assert close() }\n",
        lambda _exe: run_verify(["--validate-only"]),
        slime,
    )
    assert "shadows" in out, out
    results.append("TlsStream.close local close() shadow -> validation rejected")

    for line in results:
        print("ok:", line)
    print(f"{len(results)} mutation controls passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
