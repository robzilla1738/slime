"""Real CLI recording, typed oracles, source generation and independent tests."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

# Each tuple contains a failing input and expected value, a normal control,
# the original implementation, a fix and two incorrect nontrapping policies.
CASES = {
    "oversell": ((2, 5, 2), (7, 3, 4), "a - b",
                 "if b > a { a } else { a - b }",
                 "a.saturating_sub(b)", "if b > a { b - a } else { a - b }"),
    "wrapping_clock": ((4, 4294967294, 6), (21, 7, 14), "a - b",
                       "a.wrapping_sub(b)", "a.saturating_sub(b)",
                       "if a < b { 4294967295u32 - b + a } else { a - b }"),
    "round_up_pages": ((4294967295, 4096, 1048576), (17, 8, 3), "(a + b - 1u32) / b",
                       "a / b + (if a % b == 0u32 { 0u32 } else { 1u32 })",
                       "a.saturating_add(b - 1u32) / b", "a.wrapping_add(b - 1u32) / b"),
    "midpoint": ((4000000000, 4200000001, 4100000000), (3, 8, 5), "(a + b) / 2u32",
                 "a + (b - a) / 2u32", "a.wrapping_add(b) / 2u32", "a.saturating_add(b) / 2u32"),
    "discount_percent": ((300000000, 25, 75000000), (199, 15, 29), "a * b / 100u32",
                         "(a.to_u64() * b.to_u64() / 100u64).to_u32()",
                         "a.wrapping_mul(b) / 100u32", "a.saturating_mul(b) / 100u32"),
    "no_samples": ((33, 0, 0), (21, 3, 7), "a / b",
                   "if b == 0u32 { 0u32 } else { a / b }",
                   "if b == 0u32 { a } else { a / b }",
                   "if b == 0u32 { 4294967295u32 } else { a / b }"),
    "capped_counter": ((4294967292, 9, 4294967295), (5, 2, 7), "a + b",
                       "a.saturating_add(b)", "a.wrapping_add(b)",
                       "if b > 4294967295u32 - a { a } else { a + b }"),
    "ring_read": ((4, 12, 12), (2, 31, 33), "let v = [b, b+1u32, b+2u32, b+3u32]\n v[a.to_usize()]",
                  "b + a % 4u32", "b + (if a >= 4u32 { 3u32 } else { a })",
                  "if a >= 4u32 { 0u32 } else { b + a }"),
    "empty_tail": ((0, 90, 90), (3, 90, 92), "b + (a - 1u32)",
                   "b + a.saturating_sub(1u32)", "b.saturating_add(a).saturating_sub(1u32)", "if a == 0u32 { 0u32 } else { b + a - 1u32 }"),
    "unsharded": ((23, 0, 23), (27, 5, 2), "a % b",
                  "if b == 0u32 { a } else { a % b }",
                  "if b == 0u32 { 0u32 } else { a % b }",
                  "if b == 0u32 { a % 16u32 } else { a % b }"),
}


def check(cli, directory, name, case):
    directory.mkdir()
    def run(*args, status=0):
        r = subprocess.run([cli, *args], cwd=directory, capture_output=True, text=True, timeout=15)
        assert r.returncode == status, (name, args, r.stdout, r.stderr)
        return r.stdout

    (x, y, expected), (a, b, normal), *bodies = case
    variants = ["original", "fixed", "wrong1", "wrong2"]
    for variant, body in zip(variants, bodies, strict=True):
        text = f"pub fn {name}(a: u32, b: u32) -> u32 {{ {body} }}\n"
        (directory / f"{variant}.slime").write_text(text)
    archive = "failure.slimerun"
    run("run", "original.slime", "--fn", name, "--arg", f"u32:{x}", "--arg", f"u32:{y}",
        "--save-run", archive, status=1)
    assert (directory / archive).is_file()
    oracle = ["--expect", f"u32:{expected}"]
    for variant in variants[2:]:
        src = ["--source", variant + ".slime"]
        without = json.loads(run("prove", archive, *src, "--json", status=3))
        assert without["verdict"] == "no_longer_traps"
        with_oracle = json.loads(run("prove", archive, *src, *oracle, "--json", status=1))
        assert with_oracle["verdict"] == "still_broken"
        run("keep", archive, *src, *oracle, "--name", name, "--out", "bad.slime", status=1)
        assert not (directory / "bad.slime").exists()
    fixed = ["--source", "fixed.slime", *oracle]
    assert json.loads(run("prove", archive, *fixed, "--json"))["verdict"] == "fixed_for_case"
    run("keep", archive, *fixed, "--out", "test.slime", "--name", name)
    guard = (directory / "test.slime").read_text()
    # The original wrong candidate returns exactly 90 on (0, 90). Keep
    # it as a scope control, in addition to the two observable wrong choices.
    if name == "empty_tail":
        shadow = "pub fn empty_tail(a: u32, b: u32) -> u32 { b + a }\n"
        (directory / "shadow.slime").write_text(shadow)
        same = json.loads(run("prove", archive, "--source", "shadow.slime", *oracle, "--json"))
        assert same["verdict"] == "fixed_for_case"
        shadow += guard + f'\ntest "normal" {{ assert empty_tail({a}u32, {b}u32) == {normal}u32 }}\n'
        (directory / "shadow.slime").write_text(shadow)
        for backend in ("vm", "jit"):
            result = json.loads(run("test", "shadow.slime", "--no-record", "--backend", backend,
                                    "--json", status=1))
            assert {t["name"]: t["passed"] for t in result["tests"]} == {name: True, "normal": False}
    for variant in variants:
        text = (directory / f"{variant}.slime").read_text() + guard
        if variant == "fixed":
            text += f'\ntest "control" {{ assert {name}({a}u32, {b}u32) == {normal}u32 }}\n'
        (directory / "check.slime").write_text(text)
        failed = int(variant != "fixed")
        for backend in ("vm", "jit"):
            verdict = json.loads(run("test", "check.slime", "--no-record", "--offline", "--backend",
                                     backend, "--json", status=failed))
            assert verdict["failed"] == failed and verdict["passed"] == (0 if failed else 2)
    print(json.dumps({"case": name, "verified": True, "rejected": 2,
                      "test_sha256": hashlib.sha256(guard.encode()).hexdigest()}), flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    exe = Path(sys.argv[1]).resolve()
    root = Path(tempfile.mkdtemp(prefix="slime-replay-", dir=exe.parent))
    print(json.dumps({"compiler": hashlib.sha256(exe.read_bytes()).hexdigest(),
                      "suite": hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}))
    for key, fixture in CASES.items():
        check(exe, root / key, key, fixture)
