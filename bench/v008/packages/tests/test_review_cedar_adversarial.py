"""Blind adversarial review tests for Q06 ecosystem packages and auditor (helium-cedar)."""
from __future__ import annotations

import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

PKG_BENCH = Path(__file__).resolve().parents[1]
REPO_ROOT = PKG_BENCH.parents[2]
if str(PKG_BENCH) not in sys.path:
    sys.path.insert(0, str(PKG_BENCH))

import ecosystem_audit  # noqa: E402


def _slime_bin() -> Path:
    env = os.environ.get("SLIME_BIN")
    if env:
        return Path(env)
    raise unittest.SkipTest("SLIME_BIN not set")


def _write_fake_slime(path: Path, body: str) -> Path:
    path.write_text("#!/usr/bin/env python3\n" + body, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IEXEC)
    return path


def _make_pkg(root: Path, name: str, toml_extra: str, lib_src: str) -> Path:
    p = root / "packages" / name
    (p / "src").mkdir(parents=True, exist_ok=True)
    (p / "slime.toml").write_text(
        f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "0.5"\n{toml_extra}\n'
        f'[lib]\npath = "src/lib.slime"\n',
        encoding="utf-8",
    )
    (p / "src" / "lib.slime").write_text(lib_src, encoding="utf-8")
    return p


class ReviewCedarQ06AdversarialTests(unittest.TestCase):
    def test_cron_field_step_larger_than_hi_does_not_underflow(self):
        slime = _slime_bin()
        with tempfile.TemporaryDirectory(prefix="cedar-q06-cron-") as td:
            tmp = Path(td)
            (tmp / "src").mkdir()
            (tmp / "slime.toml").write_text(
                '[package]\nname = "cron_probe"\nversion = "0.1.0"\nedition = "0.5"\n\n'
                '[dependencies]\n'
                f'cron_field = {{ path = "{(REPO_ROOT / "packages/cron_field").resolve()}" }}\n',
                encoding="utf-8",
            )
            (tmp / "src" / "main.slime").write_text(
                """
use cron_field.{CronField}

pub fn main() -> i32 {
    let mut m = CronField.minute()
    match m.add_step(0u32, 5u32, 10u32) {
        Ok(_) => {}
        Err(_) => { return 1i32 }
    }
    if !m.matches(0u32) || m.matches(5u32) {
        return 2i32
    }
    let mut w = CronField.minute()
    match w.add_wildcard(100u32) {
        Ok(_) => {}
        Err(_) => { return 3i32 }
    }
    if !w.matches(0u32) || w.matches(1u32) {
        return 4i32
    }
    0i32
}
""",
                encoding="utf-8",
            )
            proc = subprocess.run(
                [str(slime), "run", "."],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"cron_field add_step/add_wildcard trapped on step > hi:\nstdout={proc.stdout}\nstderr={proc.stderr}",
            )

    def test_new_packages_edge_cases_in_consumer(self):
        slime = _slime_bin()
        pkgs = [
            "base32_rfc4648",
            "bit_set",
            "bloom_filter",
            "fixed_q16",
            "ip_cidr",
            "stats_online",
            "test_prng",
        ]
        deps = "\n".join(
            f'{n} = {{ path = "{(REPO_ROOT / "packages" / n).resolve()}" }}' for n in pkgs
        )
        with tempfile.TemporaryDirectory(prefix="cedar-q06-edge-") as td:
            tmp = Path(td)
            (tmp / "src").mkdir()
            (tmp / "slime.toml").write_text(
                f'[package]\nname = "edge_probe"\nversion = "0.1.0"\nedition = "0.5"\n\n[dependencies]\n{deps}\n',
                encoding="utf-8",
            )
            (tmp / "src" / "main.slime").write_text(
                """
use base32_rfc4648.{Quantum8, decode_quantum, decode_symbol, encode_quantum}
use bit_set.{BitSet256}
use bloom_filter.{Bloom256}
use fixed_q16.{Q16}
use ip_cidr.{Ipv4Cidr, ipv4_pack, prefix_mask}
use stats_online.{OnlineStats}
use test_prng.{Rng}

pub fn main() -> i32 {
    // base32: lowercase rejected, '=' at c0/c1 rejected, gap padding rejected.
    if decode_symbol(97u8).is_ok() { return 1i32 }
    if encode_quantum(0u8, 0u8, 0u8, 0u8, 0u8, 6u32).is_ok() { return 2i32 }
    let gap = Quantum8 { c0: 65u8, c1: 65u8, c2: 61u8, c3: 65u8, c4: 61u8, c5: 61u8, c6: 61u8, c7: 61u8 }
    if decode_quantum(gap).is_ok() { return 3i32 }

    // bit_set: 0, 63, 64, 127, 128, 255 boundaries and out-of-range.
    let mut bs = BitSet256.empty()
    if !bs.insert(63u32) || !bs.insert(127u32) || bs.remove(256u32) || bs.contains(300u32) { return 4i32 }
    if bs.len() != 2u32 { return 5i32 }

    // bloom_filter: empty contains nothing, insert/contains for 0 and max u64.
    let mut bf = Bloom256.new()
    if bf.contains(0u64) { return 6i32 }
    bf.insert(0u64)
    bf.insert(0xFFFFFFFFFFFFFFFFu64)
    if !bf.contains(0u64) || !bf.contains(0xFFFFFFFFFFFFFFFFu64) { return 7i32 }

    // fixed_q16: saturation on extreme inputs and div-by-zero safety.
    if Q16.from_ratio(1i32, 0i32).is_some() { return 8i32 }
    let lo = Q16 { raw: -2147483648i32 }
    if lo.div_checked(Q16 { raw: -1i32 }).is_none() { return 9i32 }
    if lo.mul_sat(lo).raw != 2147483647i32 { return 10i32 }
    if Q16.from_int(-40000i32).raw != -2147483648i32 { return 11i32 }

    // ip_cidr: /0, /32, /33, 172.15 vs 172.16 vs 172.31 vs 172.32.
    if prefix_mask(33u8).is_some() { return 12i32 }
    let all = match Ipv4Cidr.new(ipv4_pack(1u8, 2u8, 3u8, 4u8), 0u8) { Some(n) => n, None => { return 13i32 } }
    if all.network != 0u32 || all.broadcast() != 0xFFFFFFFFu32 || !all.contains(0xDEADBEEFu32) { return 14i32 }
    let host = match Ipv4Cidr.new(ipv4_pack(10u8, 1u8, 2u8, 3u8), 32u8) { Some(n) => n, None => { return 15i32 } }
    if host.broadcast() != host.network || host.contains(ipv4_pack(10u8, 1u8, 2u8, 4u8)) { return 16i32 }
    if Ipv4Cidr.is_rfc1918(ipv4_pack(172u8, 15u8, 0u8, 1u8)) { return 17i32 }
    if !Ipv4Cidr.is_rfc1918(ipv4_pack(172u8, 16u8, 0u8, 1u8)) { return 18i32 }
    if !Ipv4Cidr.is_rfc1918(ipv4_pack(172u8, 31u8, 255u8, 255u8)) { return 19i32 }
    if Ipv4Cidr.is_rfc1918(ipv4_pack(172u8, 32u8, 0u8, 1u8)) { return 20i32 }

    // stats_online: 0, 1, and negative values.
    let mut st = OnlineStats.new()
    if st.variance_pop().is_some() || st.variance_sample().is_some() { return 21i32 }
    st.push(-3.0f64)
    if st.variance_sample().is_some() || !st.variance_pop().is_some() { return 22i32 }
    st.push(3.0f64)
    if st.mean != 0.0f64 || st.min_val != -3.0f64 || st.max_val != 3.0f64 { return 23i32 }

    // test_prng: seed 0 and bounded(0/1/3).
    let mut r = Rng.seed(0u64)
    if r.next_bounded(0u64) != 0u64 || r.next_bounded(1u64) != 0u64 { return 24i32 }
    if r.next_bounded(3u64) >= 3u64 { return 25i32 }
    0i32
}
""",
                encoding="utf-8",
            )
            proc = subprocess.run(
                [str(slime), "run", "."],
                cwd=tmp,
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"consumer edge-case probe failed:\nstdout={proc.stdout}\nstderr={proc.stderr}",
            )

    def test_auditor_fails_closed_when_verify_fails(self):
        with tempfile.TemporaryDirectory(prefix="cedar-q06-ver-") as td:
            root = Path(td)
            _make_pkg(root, "stealth", "", "pub fn ok() -> i32 { 1i32 }\n")
            fake = _write_fake_slime(
                root / "fake_slime.py",
                """
import sys
if sys.argv[1] == "verify":
    print("verify crashed", file=sys.stderr)
    sys.exit(1)
sys.exit(0)
""",
            )
            report, code = ecosystem_audit.run_audit(root, fake, strict_trusted=True)
            entry = report["packages"][0]
            self.assertTrue(
                code != 0 or not entry["grant_free"],
                f"audit silently treated failed `slime verify` as grant_free=True and exit 0: {entry}",
            )

    def test_auditor_fails_closed_on_non_json_test_output(self):
        with tempfile.TemporaryDirectory(prefix="cedar-q06-tst-") as td:
            root = Path(td)
            _make_pkg(
                root,
                "badjson",
                "",
                'pub fn ok() -> i32 { 1i32 }\ntest "t" { assert ok() == 1i32 }\n',
            )
            fake = _write_fake_slime(
                root / "fake_slime.py",
                """
import json, sys
if sys.argv[1] == "verify":
    print(json.dumps({"total_trusted_packages": 0, "total_extern_c": 0, "total_raw_ptrs": 0, "total_obligations": 0}))
    sys.exit(0)
if sys.argv[1] == "test":
    print("not valid json")
    sys.exit(0)
sys.exit(0)
""",
            )
            report, code = ecosystem_audit.run_audit(root, fake)
            self.assertNotEqual(code, 0, "non-JSON `slime test --json` output must not pass")
            self.assertFalse(report["packages"][0]["test_ok"])

    def test_auditor_rejects_trusted_pkg_with_comment_only_obligation_and_failing_test(self):
        with tempfile.TemporaryDirectory(prefix="cedar-q06-trust-") as td:
            root = Path(td)
            _make_pkg(
                root,
                "tricky_trust",
                'trusted = true\n',
                '// @slime-obligation(fake)\npub fn ok() -> i32 { 1i32 }\ntest "t" { assert false }\n',
            )
            fake = _write_fake_slime(
                root / "fake_slime.py",
                """
import json, sys
if sys.argv[1] == "verify":
    print(json.dumps({"total_trusted_packages": 1, "total_extern_c": 1, "total_raw_ptrs": 0, "total_obligations": 0}))
    sys.exit(0)
if sys.argv[1] == "test":
    print(json.dumps({"executed": 1, "passed": 0, "failed": 1}))
    sys.exit(1)
sys.exit(0)
""",
            )
            report, code = ecosystem_audit.run_audit(root, fake, strict_trusted=True)
            entry = report["packages"][0]
            self.assertNotEqual(code, 0)
            self.assertFalse(
                entry["trusted_self_verified"],
                f"trusted package with failing test and comment-only @slime-obligation was marked verified: {entry}",
            )

    def test_auditor_detects_manifest_capabilities_list(self):
        with tempfile.TemporaryDirectory(prefix="cedar-q06-caplist-") as td:
            root = Path(td)
            _make_pkg(
                root,
                "caplist",
                'capabilities = ["Net"]\n',
                "pub fn ok() -> i32 { 1i32 }\n",
            )
            fake = _write_fake_slime(
                root / "fake_slime.py",
                """
import json, sys
if sys.argv[1] == "verify":
    print(json.dumps({"total_trusted_packages": 0, "total_extern_c": 0, "total_raw_ptrs": 0, "total_obligations": 0}))
    sys.exit(0)
sys.exit(0)
""",
            )
            report, _ = ecosystem_audit.run_audit(root, fake)
            entry = report["packages"][0]
            self.assertFalse(
                entry["grant_free"],
                f"package declaring `capabilities = [\"Net\"]` was misclassified grant_free=True: {entry}",
            )


if __name__ == "__main__":
    unittest.main()
