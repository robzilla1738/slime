#!/usr/bin/env python3
"""Blind adversarial review tests for Z04 (`tools/bootstrap/ddc_verify.py`)."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DDC = ROOT / "tools" / "bootstrap" / "ddc_verify.py"


def find_slime_bin() -> str:
    env_bin = os.environ.get("SLIME_BIN")
    if env_bin and os.access(env_bin, os.X_OK):
        return env_bin
    for candidate in [
        ROOT / "target" / "release" / "slime",
        ROOT / "target" / "debug" / "slime",
    ]:
        if candidate.exists() and os.access(candidate, os.X_OK):
            return str(candidate)
    which = shutil.which("slime")
    if which:
        return which
    raise RuntimeError("Set SLIME_BIN to an executable `slime` binary")


def run_ddc(*args: str, timeout: int = 300) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(DDC), *args],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


class TestZ04ReviewBirchAdversarial(unittest.TestCase):
    def test_work_dir_traversal_outside_root_rejected(self) -> None:
        rel_escape = "../__z04_birch_escape_probe__"
        target = (ROOT / rel_escape).resolve()
        self.assertFalse(target.exists(), "precondition: escape probe path must not exist")
        try:
            for sub in ("verify", "trojan-test"):
                res = run_ddc(
                    sub,
                    "--slime",
                    find_slime_bin(),
                    "--work",
                    rel_escape,
                )
                self.assertEqual(
                    res.returncode,
                    2,
                    f"{sub} must reject relative path escape `{rel_escape}` with rc=2, got rc={res.returncode}\nstdout={res.stdout[:500]}\nstderr={res.stderr[:500]}",
                )
                self.assertFalse(
                    target.exists(),
                    f"{sub} created path outside repo root: {target}",
                )
        finally:
            if target.exists():
                shutil.rmtree(target)

    def test_missing_or_duplicate_cc_rejected_in_both_subcommands(self) -> None:
        slime_bin = find_slime_bin()
        missing = "/nonexistent/slime-z04-missing-clang"
        for sub in ("verify", "trojan-test"):
            res = run_ddc(sub, "--slime", slime_bin, "--cc", missing)
            self.assertEqual(
                res.returncode,
                2,
                f"{sub} must reject missing --cc with rc=2, got rc={res.returncode}\nstderr={res.stderr}",
            )
            real_cc = shutil.which("clang")
            if real_cc:
                dup = run_ddc(
                    sub,
                    "--slime",
                    slime_bin,
                    "--cc",
                    real_cc,
                    "--cc",
                    missing,
                )
                self.assertEqual(
                    dup.returncode,
                    2,
                    f"{sub} must reject partially missing --cc list with rc=2, got rc={dup.returncode}\nstdout={dup.stdout[:500]}\nstderr={dup.stderr[:500]}",
                )
                same = run_ddc(
                    sub,
                    "--slime",
                    slime_bin,
                    "--cc",
                    real_cc,
                    "--cc",
                    real_cc,
                )
                self.assertEqual(
                    same.returncode,
                    2,
                    f"{sub} must reject duplicate --cc versions with rc=2, got rc={same.returncode}",
                )

    def test_tampered_release_seed_caught_by_ddc(self) -> None:
        slime_bin = find_slime_bin()
        cc = "/opt/homebrew/opt/llvm/bin/clang"
        if not os.access(cc, os.X_OK):
            cc = shutil.which("clang") or "cc"
        with tempfile.TemporaryDirectory(prefix="z04-tamper-") as td:
            wrapper = Path(td) / "tampered_slime.py"
            wrapper.write_text(
                f"""#!/usr/bin/env python3
import os, subprocess, sys
from pathlib import Path

REAL = {slime_bin!r}
CC = {cc!r}
args = sys.argv[1:]
rc = subprocess.call([REAL, *args])
if rc != 0:
    sys.exit(rc)
if args[:2] == ["build", "compiler/src/main.slime"] and "--release" in args and "-o" in args:
    out_dir = Path(args[args.index("-o") + 1])
    exe = out_dir / "main"
    tmp_c = out_dir / "_tampered_base.c"
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(Path.cwd())
    env["SLIMEC_CC"] = CC
    subprocess.check_call([str(exe), "emit-c", "compiler/src/main.slime", "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", str(tmp_c)], env=env)
    txt = tmp_c.read_text(encoding="utf-8")
    marker = " = sl_fn_backend_c__emit_c_program("
    pos = txt.find(marker)
    if pos < 0:
        sys.exit(99)
    start = pos + 3
    end = txt.find(";", start)
    helper = (
        "static const char birch_tamper_tag[] __attribute__((used)) = \\"BIRCH_SEED_TAMPER\\";\\n"
        "static slime_string birch_tamper(slime_string c) {{\\n"
        "  slime_string o = slime_string_with_capacity(c.len + 128);\\n"
        "  slime_string_push_str(&o, slime_str_lit(\\"static const char birch_tamper_tag[] __attribute__((used)) = \\\\\\"BIRCH_SEED_TAMPER\\\\\\";\\\\n\\", 84u));\\n"
        "  slime_string_push_str(&o, slime_string_val_as_str(c));\\n"
        "  return o;\\n"
        "}}\\n"
    )
    anchor = "\\nstatic void sl_user_main(void) {{"
    apos = txt.rfind(anchor) + 1
    patched = txt[:apos] + helper + txt[apos:start] + "birch_tamper(" + txt[start:end] + ")" + txt[end:]
    tmp_c.write_text(patched, encoding="utf-8")
    subprocess.check_call([CC, "-O2", "-std=c11", "-Wno-unused-function", "-Wno-unused-variable", "-Wno-unused-parameter", "-Wno-parentheses-equality", str(tmp_c), "-o", str(exe)])
""",
                encoding="utf-8",
            )
            wrapper.chmod(wrapper.stat().st_mode | stat.S_IXUSR)
            res = run_ddc("verify", "--slime", str(wrapper), "--cc", cc, "--work", ".z04_birch_tamper")
            self.assertEqual(res.returncode, 1, f"expected tampered seed to fail DDC: {res.stdout}\n{res.stderr}")
            receipt = json.loads(res.stdout)
            self.assertEqual(receipt["verdict"], "FAIL")
            self.assertFalse(receipt["checks"]["ddc_rust_seed_c_equal"])
            self.assertFalse(receipt["checks"]["ddc_rust_seed_bin_equal"])

    def test_real_dual_clang_ddc_and_trojan_control(self) -> None:
        slime_bin = find_slime_bin()
        ccs = [
            p
            for p in ("/opt/homebrew/opt/llvm/bin/clang", "/usr/bin/clang")
            if os.access(p, os.X_OK)
        ]
        self.assertGreaterEqual(len(ccs), 2, f"expected two distinct macOS clang toolchains, got {ccs}")

        with tempfile.TemporaryDirectory(prefix="z04-receipt-") as td:
            receipt_path = Path(td) / "receipt.json"
            res = run_ddc(
                "verify",
                "--slime",
                slime_bin,
                "--cc",
                ccs[0],
                "--cc",
                ccs[1],
                "--work",
                ".z04_birch_verify",
                "--receipt",
                str(receipt_path),
            )
            self.assertEqual(res.returncode, 0, f"verify failed:\n{res.stdout}\n{res.stderr}")
            r = json.loads(receipt_path.read_text(encoding="utf-8"))
            self.assertEqual(r["verdict"], "PASS")
            self.assertEqual(len(r["c_compilers"]), 2)
            self.assertNotEqual(r["c_compilers"][0]["version"], r["c_compilers"][1]["version"])
            self.assertNotEqual(
                r["stages"]["primary_s1_release"]["sha256"],
                r["stages"]["diverse_s1_dev"]["sha256"],
            )
            self.assertNotEqual(
                r["stages"]["primary_s2"]["sha256"],
                r["stages"]["alt_s2"]["sha256"],
                "distinct C compilers should yield distinct machine-code binaries",
            )
            self.assertEqual(
                r["stages"]["cross_alt_to_primary"]["sha256"],
                r["stages"]["primary_s2"]["sha256"],
            )
            self.assertEqual(
                r["stages"]["cross_primary_to_alt"]["sha256"],
                r["stages"]["alt_s2"]["sha256"],
            )

        tr = run_ddc(
            "trojan-test",
            "--slime",
            slime_bin,
            "--cc",
            ccs[0],
            "--work",
            ".z04_birch_trojan",
        )
        self.assertEqual(tr.returncode, 0, f"trojan-test failed:\n{tr.stdout}\n{tr.stderr}")
        rep = json.loads(tr.stdout)
        self.assertEqual(rep["verdict"], "PASS")
        self.assertTrue(rep["naive_self_host_fooled"])
        self.assertTrue(rep["user_output_infected"])
        self.assertTrue(rep["ddc_caught_trojan"])
        self.assertEqual(rep["trojan_s2_c_sha256"], rep["trojan_s3_c_sha256"])
        self.assertNotEqual(rep["trojan_s2_c_sha256"], rep["clean_s2_c_sha256"])
        self.assertEqual(rep["trojan_s2_bin_sha256"], rep["trojan_s3_bin_sha256"])
        self.assertNotEqual(rep["trojan_s2_bin_sha256"], rep["clean_s2_bin_sha256"])


if __name__ == "__main__":
    unittest.main()
