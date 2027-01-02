#!/usr/bin/env python3
"""Independent blind adversarial tests for wave2b-bench-net (Q08, X09, S05, K03, X04).

Authored by rev-gamma strictly before reading author's new test files.
Zero hardcoded machine paths; pass SLIME_BIN / SLIME_NET_FFI_LIB via env if desired.
"""
from __future__ import annotations

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TESTS_DIR = Path(__file__).resolve().parent
Q08_DIR = TESTS_DIR.parent
REPO_ROOT = Q08_DIR.parents[2]
X09_DIR = REPO_ROOT / "bench" / "v010" / "x09"
KMOD_DIR = REPO_ROOT / "packages" / "kernel" / "linux_mod"
MOBILE_DIR = REPO_ROOT / "apps" / "mobile_host"
NET_FFI_MANIFEST = REPO_ROOT / "crates" / "slime-net" / "ffi" / "Cargo.toml"


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _slime_bin() -> Path:
    env_bin = os.environ.get("SLIME_BIN")
    if env_bin:
        return Path(env_bin).resolve()
    return (REPO_ROOT / "target" / "release" / "slime").resolve()


class TestQ08Wait4Isolation(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.run_q08 = _load_module("rev_gamma_run_q08", Q08_DIR / "run_q08.py")

    def test_wait4_rss_isolated_after_large_child(self) -> None:
        if not hasattr(os, "wait4"):
            self.skipTest("platform lacks os.wait4")
        env = os.environ.copy()
        big_code = (
            "buf = bytearray(96 * 1024 * 1024)\n"
            "for i in range(0, len(buf), 4096):\n"
            "    buf[i] = 1\n"
            "print('big_ok', len(buf))\n"
        )
        rc_b, out_b, err_b, ms_b, rss_b = self.run_q08.run_timed(
            [sys.executable, "-c", big_code], Q08_DIR, env
        )
        self.assertEqual(rc_b, 0, msg=err_b)
        self.assertIn("big_ok", out_b)
        self.assertGreaterEqual(rss_b, 64 * 1024 * 1024, msg=f"big_rss={rss_b}")
        self.assertGreater(ms_b, 0.0)

        rc_s, out_s, err_s, _, rss_s = self.run_q08.run_timed(
            [sys.executable, "-c", "print('tiny_ok')"], Q08_DIR, env
        )
        self.assertEqual(rc_s, 0, msg=err_s)
        self.assertEqual(out_s.strip(), "tiny_ok")
        self.assertGreater(rss_s, 0)
        self.assertLess(rss_s, 48 * 1024 * 1024, msg=f"RSS bled from big child: big={rss_b} small={rss_s}")
        self.assertLess(rss_s, int(rss_b * 0.6), msg=f"RSS not isolated: big={rss_b} small={rss_s}")

    def test_wait4_nonzero_signal_and_large_pipes(self) -> None:
        if not hasattr(os, "wait4"):
            self.skipTest("platform lacks os.wait4")
        env = os.environ.copy()

        rc, out, err, _, rss = self.run_q08.run_timed(
            [sys.executable, "-c", "import sys; sys.stdout.write('o'); sys.stderr.write('e'); sys.exit(42)"],
            Q08_DIR,
            env,
        )
        self.assertEqual(rc, 42)
        self.assertEqual(out, "o")
        self.assertEqual(err, "e")
        self.assertGreater(rss, 0)

        rc_sig, _, _, _, rss_sig = self.run_q08.run_timed(
            [sys.executable, "-c", f"import os; os.kill(os.getpid(), {signal.SIGKILL})"],
            Q08_DIR,
            env,
        )
        self.assertEqual(rc_sig, -signal.SIGKILL)
        self.assertGreater(rss_sig, 0)

        pipe_code = (
            "import sys\n"
            "sys.stdout.write('A' * 196608)\n"
            "sys.stderr.write('B' * 196608)\n"
        )
        rc_p, out_p, err_p, _, _ = self.run_q08.run_timed(
            [sys.executable, "-c", pipe_code], Q08_DIR, env
        )
        self.assertEqual(rc_p, 0)
        self.assertEqual(len(out_p), 196608)
        self.assertEqual(len(err_p), 196608)

    def test_run_timed_fails_loudly_without_wait4_or_time_bin(self) -> None:
        env = os.environ.copy()
        with mock.patch.object(self.run_q08, "os") as fake_os:
            fake_os.path = os.path
            fake_os.X_OK = os.X_OK
            fake_os.access.return_value = False
            # Simulate missing os.wait4 attribute.
            del fake_os.wait4
            with self.assertRaises(RuntimeError):
                self.run_q08.run_timed([sys.executable, "-c", "pass"], Q08_DIR, env)


class TestQ08DevWatch(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.dw = _load_module("rev_gamma_verify_dev_watch", Q08_DIR / "verify_dev_watch.py")

    def _make_mock_slime(self, td: Path, script_body: str) -> Path:
        p = td / "mock_slime.py"
        p.write_text("#!/usr/bin/env python3\n" + script_body, encoding="utf-8")
        p.chmod(0o755)
        return p

    def test_max_reload_ms_fail_closed_and_non_finite(self) -> None:
        body = (
            "import json, sys, time\n"
            "from pathlib import Path\n"
            "src = Path(sys.argv[2])\n"
            "print(json.dumps({'event':'ready','result':'100','init_ms':1.0}), flush=True)\n"
            "orig = src.read_text()\n"
            "while src.read_text() == orig: time.sleep(0.01)\n"
            "print(json.dumps({'event':'reload','result':'105','reload_ms':12.5,'swapped':1}), flush=True)\n"
            "mut = src.read_text()\n"
            "while src.read_text() == mut: time.sleep(0.01)\n"
            "print(json.dumps({'event':'reload','result':'100','reload_ms':7.5,'swapped':1}), flush=True)\n"
        )
        with tempfile.TemporaryDirectory(prefix="rg_dw_budget_") as td:
            mock_bin = self._make_mock_slime(Path(td), body)
            for bad_budget in ("0.5", "0", "-1", "nan", "inf"):
                proc = subprocess.run(
                    [
                        sys.executable, "-B", str(Q08_DIR / "verify_dev_watch.py"),
                        "--slime", str(mock_bin),
                        "--max-reload-ms", bad_budget,
                        "--timeout-s", "5",
                    ],
                    capture_output=True, text=True, check=False,
                )
                self.assertNotEqual(
                    proc.returncode, 0,
                    msg=f"budget={bad_budget} should fail closed; stdout={proc.stdout} stderr={proc.stderr}",
                )
                if proc.stdout.strip().startswith("{"):
                    data = json.loads(proc.stdout)
                    self.assertFalse(data["within_budget"], msg=f"budget={bad_budget}: {data}")

    def test_coalesced_json_events_single_pipe_write(self) -> None:
        body = (
            "import os, sys, time\n"
            "from pathlib import Path\n"
            "src = Path(sys.argv[2])\n"
            "line0 = 'note: startup banner\\n{\"event\":\"ready\",\"result\":\"100\",\"init_ms\":1.0}\\n'\n"
            "line1 = '{\"event\":\"reload\",\"result\":\"105\",\"reload_ms\":2.0,\"swapped\":1}\\n'\n"
            "line2 = '{\"event\":\"reload\",\"result\":\"100\",\"reload_ms\":3.0,\"swapped\":1}\\n'\n"
            "os.write(1, (line0 + line1 + line2).encode('utf-8'))\n"
            "time.sleep(2.5)\n"
        )
        with tempfile.TemporaryDirectory(prefix="rg_dw_coal_") as td:
            mock_bin = self._make_mock_slime(Path(td), body)
            report, ok = self.dw.run_watch_probe(mock_bin, max_reload_ms=50.0, timeout_s=1.0)
            self.assertTrue(ok)
            self.assertEqual(report["results"], ["100", "105", "100"])

    def test_bad_reload_sequence_rejected(self) -> None:
        body = (
            "import json, sys, time\n"
            "from pathlib import Path\n"
            "src = Path(sys.argv[2])\n"
            "print(json.dumps({'event':'ready','result':'100','init_ms':1.0}), flush=True)\n"
            "orig = src.read_text()\n"
            "while src.read_text() == orig: time.sleep(0.01)\n"
            "print(json.dumps({'event':'reload','result':'100','reload_ms':1.0,'swapped':1}), flush=True)\n"
            "mut = src.read_text()\n"
            "while src.read_text() == mut: time.sleep(0.01)\n"
            "print(json.dumps({'event':'reload','result':'100','reload_ms':1.0,'swapped':1}), flush=True)\n"
        )
        with tempfile.TemporaryDirectory(prefix="rg_dw_seq_") as td:
            mock_bin = self._make_mock_slime(Path(td), body)
            with self.assertRaises(RuntimeError):
                self.dw.run_watch_probe(mock_bin, timeout_s=5.0)

    def test_real_slime_dev_watch_default_mode(self) -> None:
        slime = _slime_bin()
        if not slime.is_file():
            self.skipTest(f"missing slime binary: {slime}")
        report, ok = self.dw.run_watch_probe(slime, scale_95k=False, timeout_s=20.0)
        self.assertTrue(ok)
        self.assertEqual(report["status"], "Q08_DEV_WATCH_OK")
        self.assertEqual(report["results"], ["100", "105", "100"])


class TestX09NativeCnn(unittest.TestCase):
    def test_native_cnn_checksum_and_error_paths(self) -> None:
        slime = _slime_bin()
        if not slime.is_file():
            self.skipTest(f"missing slime binary: {slime}")
        vx09 = _load_module("rev_gamma_verify_x09", X09_DIR / "verify_x09.py")
        fix_dir = X09_DIR / "fixtures"
        man = json.loads((fix_dir / "manifest.json").read_text(encoding="utf-8"))
        labels = [int(x) for x in man["image_inference"]["labels"]]

        # Independent FP64 reference directly from pinned fixture bytes.
        import numpy as np

        img_path = fix_dir / man["image_inference"]["file"]
        wt_path = fix_dir / man["image_inference"]["weights_file"]
        imgs = np.frombuffer(img_path.read_bytes(), dtype=np.uint8).reshape(32, 32, 32, 3).astype(np.float64) / 255.0
        mean = np.array(man["image_inference"]["norm_mean"], dtype=np.float64)
        std = np.array(man["image_inference"]["norm_std"], dtype=np.float64)
        x = ((imgs - mean) / std).transpose(0, 3, 1, 2)
        w = np.frombuffer(wt_path.read_bytes(), dtype=np.float32).astype(np.float64)
        c1_w = w[0:216].reshape(8, 3, 3, 3)
        c1_b = w[216:224]
        c2_w = w[224:1376].reshape(16, 8, 3, 3)
        c2_b = w[1376:1392]
        fc_w = w[1392:1456].reshape(4, 16)
        fc_b = w[1456:1460]
        xp = np.pad(x, ((0, 0), (0, 0), (1, 1), (1, 1)))
        h1 = np.zeros((32, 8, 32, 32), dtype=np.float64)
        for ky in range(3):
            for kx in range(3):
                h1 += np.einsum("nchw,oc->nohw", xp[:, :, ky:ky + 32, kx:kx + 32], c1_w[:, :, ky, kx])
        h1 = np.maximum(h1 + c1_b[None, :, None, None], 0.0)
        p1 = h1.reshape(32, 8, 16, 2, 16, 2).max(axis=(3, 5))
        p1p = np.pad(p1, ((0, 0), (0, 0), (1, 1), (1, 1)))
        h2 = np.zeros((32, 16, 16, 16), dtype=np.float64)
        for ky in range(3):
            for kx in range(3):
                h2 += np.einsum("nchw,oc->nohw", p1p[:, :, ky:ky + 16, kx:kx + 16], c2_w[:, :, ky, kx])
        h2 = np.maximum(h2 + c2_b[None, :, None, None], 0.0)
        gap = h2.mean(axis=(2, 3))
        cnn_ref = gap @ fc_w.T + fc_b[None, :]

        with tempfile.TemporaryDirectory(prefix="rg_x09_") as td:
            out_dir = Path(td)
            res = vx09.run_slime_native_cnn_probe(slime, man, out_dir, cnn_ref, labels, fix_dir)
            self.assertEqual(res["error_vs_numpy_f64"]["accuracy"], "32/32")
            self.assertLess(float(res["error_vs_numpy_f64"]["max_abs"]), 1.0e-5)
            # Re-run binary directly to confirm deterministic sha256.
            env = os.environ.copy()
            env["SLIME_GRANT_FS_ROOT"] = str(fix_dir.resolve())
            env["SLIME_GRANT_FS_RO"] = "1"
            raw2 = subprocess.check_output(
                [str(out_dir / "x09_native_cnn_b32" / "main")], cwd=fix_dir, env=env, text=True
            ).strip().splitlines()
            bits2 = np.array([int(line.strip()) for line in raw2], dtype=np.uint32)
            self.assertEqual(hashlib.sha256(bits2.tobytes()).hexdigest(), res["output_sha256"])

            # Same-length 1-byte weight corruption must fail.
            bad_fix = out_dir / "bad_fix"
            bad_fix.mkdir()
            (bad_fix / man["image_inference"]["file"]).write_bytes(img_path.read_bytes())
            corrupt_wt = bytearray(wt_path.read_bytes())
            corrupt_wt[15] ^= 0x40  # flip exponent bit of little-endian f32 w[3] (0.0 -> 2.0)
            (bad_fix / man["image_inference"]["weights_file"]).write_bytes(bytes(corrupt_wt))
            with self.assertRaises((AssertionError, subprocess.CalledProcessError)):
                vx09.run_slime_native_cnn_probe(slime, man, out_dir / "bad_run", cnn_ref, labels, bad_fix)

            # Truncated image fixture must fail closed inside native binary.
            trunc_fix = out_dir / "trunc_fix"
            trunc_fix.mkdir()
            (trunc_fix / man["image_inference"]["file"]).write_bytes(img_path.read_bytes()[:-1])
            (trunc_fix / man["image_inference"]["weights_file"]).write_bytes(wt_path.read_bytes())
            with self.assertRaises(subprocess.CalledProcessError):
                vx09.run_slime_native_cnn_probe(slime, man, out_dir / "trunc_run", cnn_ref, labels, trunc_fix)

            # Missing fixture directory / denied path must fail closed.
            missing_fix = out_dir / "nonexistent_dir"
            missing_fix.mkdir()
            with self.assertRaises(subprocess.CalledProcessError):
                vx09.run_slime_native_cnn_probe(slime, man, out_dir / "miss_run", cnn_ref, labels, missing_fix)

        # Missing SLIME_BIN must fail loudly.
        proc = subprocess.run(
            [sys.executable, "-B", str(X09_DIR / "verify_x09.py"), str(Path(td) / "no_such_slime")],
            capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(proc.returncode, 0)


class TestS05AdmissionFfi(unittest.TestCase):
    _tmpdir: tempfile.TemporaryDirectory[str] | None = None
    _bin: Path | None = None

    @classmethod
    def setUpClass(cls) -> None:
        cls._tmpdir = tempfile.TemporaryDirectory(prefix="rg_s05_")
        td = Path(cls._tmpdir.name)
        env_lib = os.environ.get("SLIME_NET_FFI_LIB")
        if env_lib:
            lib_path = Path(env_lib).resolve()
        else:
            target_dir = Path(os.environ.get("CARGO_TARGET_DIR", str(td / "target"))).resolve()
            env = os.environ.copy()
            env["CARGO_TARGET_DIR"] = str(target_dir)
            subprocess.check_call(
                [
                    "cargo", "build", "--locked", "--offline",
                    "--manifest-path", str(NET_FFI_MANIFEST),
                    "--features", "secure-h3",
                ],
                env=env,
            )
            lib_path = target_dir / "debug" / "libslime_net_ffi.a"
        if not lib_path.is_file():
            raise RuntimeError(f"missing slime-net-ffi archive: {lib_path}")

        harness_c = td / "rg_s05_blind.c"
        harness_c.write_text(
            r'''
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    uint64_t max_connections;
    uint64_t max_workers;
    uint64_t connections;
    uint64_t tcp;
    uint64_t udp;
    uint64_t workers;
} Snap;

extern uint32_t slime_cap_net_h3_admission_acquire(uint32_t kind, uint64_t *out);
extern uint32_t slime_cap_net_h3_admission_release(uint64_t handle);
extern uint32_t slime_cap_net_h3_admission_snapshot(Snap *out);
extern uint32_t slime_cap_net_h3_listen(
    const uint8_t *addr, uint64_t addr_len,
    const uint8_t *cert, uint64_t cert_len,
    const uint8_t *key, uint64_t key_len,
    uint64_t *out
);

enum { ERR_WOULD_BLOCK = 4, ERR_INVALID_INPUT = 9, ERR_STALE_HANDLE = 16 };

static void *worker(void *arg) {
    (void)arg;
    for (int i = 0; i < 200; i++) {
        uint64_t h = 0;
        uint32_t kind = (uint32_t)(i & 1);
        uint32_t rc = slime_cap_net_h3_admission_acquire(kind, &h);
        if (rc == 0) {
            assert(h != 0);
            Snap s;
            assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
            assert(s.connections <= s.max_connections);
            assert(slime_cap_net_h3_admission_release(h) == 0);
        } else {
            assert(rc == ERR_WOULD_BLOCK);
            assert(h == 0);
        }
    }
    return NULL;
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *mode = argv[1];
    Snap s;
    memset(&s, 0xaa, sizeof(s));

    if (strcmp(mode, "expect_invalid_cap") == 0) {
        uint64_t h = 123;
        uint32_t rc1 = slime_cap_net_h3_admission_acquire(0, &h);
        uint32_t rc2 = slime_cap_net_h3_admission_snapshot(&s);
        assert(rc1 == ERR_INVALID_INPUT);
        assert(h == 0);
        assert(rc2 == ERR_INVALID_INPUT);
        assert(s.max_connections == 0 && s.connections == 0);
        return 0;
    }

    if (strcmp(mode, "expect_denied") == 0) {
        uint64_t h = 99;
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.max_connections == 0 && s.max_workers == 0 && s.connections == 0);
        assert(slime_cap_net_h3_admission_acquire(0, &h) == ERR_WOULD_BLOCK);
        assert(h == 0);
        assert(slime_cap_net_h3_admission_acquire(1, &h) == ERR_WOULD_BLOCK);
        assert(h == 0);
        return 0;
    }

    if (strcmp(mode, "full") == 0) {
        // Null/misaligned guards
        assert(slime_cap_net_h3_admission_acquire(0, NULL) == ERR_INVALID_INPUT);
        assert(slime_cap_net_h3_admission_snapshot(NULL) == ERR_INVALID_INPUT);
        uint8_t raw[sizeof(Snap) + 8];
        Snap *unaligned = (Snap *)(raw + 1);
        assert(slime_cap_net_h3_admission_snapshot(unaligned) == ERR_INVALID_INPUT);

        // Initial snapshot & release-underflow checks
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.max_connections == 3 && s.max_workers == 3);
        assert(s.connections == 0 && s.tcp == 0 && s.udp == 0 && s.workers == 0);
        assert(slime_cap_net_h3_admission_release(0) == ERR_STALE_HANDLE);
        assert(slime_cap_net_h3_admission_release(999999) == ERR_STALE_HANDLE);
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.connections == 0 && s.tcp == 0 && s.udp == 0);

        // Invalid transport kind
        uint64_t bad = 77;
        assert(slime_cap_net_h3_admission_acquire(2, &bad) == ERR_INVALID_INPUT);
        assert(bad == 0);
        assert(slime_cap_net_h3_admission_acquire(UINT32_MAX, &bad) == ERR_INVALID_INPUT);

        // Exhaust shared budget with mixed TCP + UDP
        uint64_t h1 = 0, h2 = 0, h3 = 0, h4 = 0;
        assert(slime_cap_net_h3_admission_acquire(0, &h1) == 0);
        assert(slime_cap_net_h3_admission_acquire(1, &h2) == 0);
        assert(slime_cap_net_h3_admission_acquire(0, &h3) == 0);
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.connections == 3 && s.tcp == 2 && s.udp == 1);
        assert(slime_cap_net_h3_admission_acquire(0, &h4) == ERR_WOULD_BLOCK && h4 == 0);
        assert(slime_cap_net_h3_admission_acquire(1, &h4) == ERR_WOULD_BLOCK && h4 == 0);

        // HTTP/3 listen must share the exact same AdmissionBudget and fail closed with WouldBlock.
        const uint8_t addr[] = "127.0.0.1:0";
        const uint8_t cert[] = {0x30, 0x02, 0x01, 0x00};
        const uint8_t key[] = {0x30, 0x02, 0x01, 0x00};
        uint64_t listener = 55;
        uint32_t lrc = slime_cap_net_h3_listen(
            addr, sizeof(addr) - 1, cert, sizeof(cert), key, sizeof(key), &listener
        );
        assert(lrc == ERR_WOULD_BLOCK && listener == 0);

        // Release UDP #2, verify double-release fails closed and does not underflow/double-dec.
        assert(slime_cap_net_h3_admission_release(h2) == 0);
        assert(slime_cap_net_h3_admission_release(h2) == ERR_STALE_HANDLE);
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.connections == 2 && s.tcp == 2 && s.udp == 0);

        // Re-acquire produces a strictly new non-recycled handle.
        uint64_t h2_new = 0;
        assert(slime_cap_net_h3_admission_acquire(1, &h2_new) == 0);
        assert(h2_new != h2 && h2_new != h1 && h2_new != h3);
        assert(slime_cap_net_h3_admission_release(h1) == 0);
        assert(slime_cap_net_h3_admission_release(h2_new) == 0);
        assert(slime_cap_net_h3_admission_release(h3) == 0);
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.connections == 0 && s.tcp == 0 && s.udp == 0);
        return 0;
    }

    if (strcmp(mode, "stress") == 0) {
        pthread_t th[8];
        for (int i = 0; i < 8; i++) assert(pthread_create(&th[i], NULL, worker, NULL) == 0);
        for (int i = 0; i < 8; i++) assert(pthread_join(th[i], NULL) == 0);
        assert(slime_cap_net_h3_admission_snapshot(&s) == 0);
        assert(s.connections == 0 && s.tcp == 0 && s.udp == 0 && s.workers == 0);
        return 0;
    }

    return 2;
}
''',
            encoding="utf-8",
        )
        cls._bin = td / "rg_s05_blind"
        cc = shutil.which("cc") or "clang"
        link_flags = [str(lib_path), "-lpthread", "-lm"]
        if sys.platform == "darwin":
            link_flags += ["-framework", "Security", "-framework", "CoreFoundation"]
        else:
            link_flags += ["-ldl"]
        subprocess.check_call([cc, "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", str(harness_c), *link_flags, "-o", str(cls._bin)])

    @classmethod
    def tearDownClass(cls) -> None:
        if cls._tmpdir is not None:
            cls._tmpdir.cleanup()

    def test_invalid_max_connections_rejected(self) -> None:
        assert self._bin is not None
        for bad in ("", "abc", "-1", "0", "257", "999999999999999999999", " 2", "2\n"):
            env = os.environ.copy()
            env["SLIME_GRANT_NET"] = "loopback"
            env["SLIME_H3_MAX_CONNECTIONS"] = bad
            proc = subprocess.run([str(self._bin), "expect_invalid_cap"], env=env, capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, msg=f"bad={bad!r} rc={proc.returncode} err={proc.stderr}")

    def test_unset_grant_denied(self) -> None:
        assert self._bin is not None
        env = os.environ.copy()
        env.pop("SLIME_GRANT_NET", None)
        env["SLIME_H3_MAX_CONNECTIONS"] = "4"
        proc = subprocess.run([str(self._bin), "expect_denied"], env=env, capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)

    def test_shared_budget_exhaustion_underflow_and_listen(self) -> None:
        assert self._bin is not None
        env = os.environ.copy()
        env["SLIME_GRANT_NET"] = "loopback"
        env["SLIME_H3_MAX_CONNECTIONS"] = "3"
        proc = subprocess.run([str(self._bin), "full"], env=env, capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)

    def test_multithreaded_contention_no_leak(self) -> None:
        assert self._bin is not None
        env = os.environ.copy()
        env["SLIME_GRANT_NET"] = "loopback"
        env["SLIME_H3_MAX_CONNECTIONS"] = "4"
        proc = subprocess.run([str(self._bin), "stress"], env=env, capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)


class TestK03KbuildAndX04Swift(unittest.TestCase):
    def test_kbuild_arch_flag_gating(self) -> None:
        expected = {
            "": ("x86_64-unknown-linux-gnu", True),
            "x86_64": ("x86_64-unknown-linux-gnu", True),
            "arm64": ("aarch64-unknown-linux-gnu", False),
            "riscv": ("riscv64-unknown-linux-gnu", False),
            "i386": ("i686-unknown-linux-gnu", False),
            "x86": ("i686-unknown-linux-gnu", False),
        }
        with tempfile.TemporaryDirectory(prefix="rg_kbuild_") as td:
            mk = Path(td) / "probe.mk"
            mk.write_text(
                f"src := {KMOD_DIR}\n"
                f"obj := {td}\n"
                f"include {KMOD_DIR / 'Kbuild'}\n"
                "show:\n\t@echo \"TARGET=$(KERNEL_CORE_TARGET)\"\n\t@echo \"CFLAGS=$(ccflags-y)\"\n",
                encoding="utf-8",
            )
            for arch, (want_target, want_x86_flags) in expected.items():
                out = subprocess.check_output(["make", "-s", "-f", str(mk), f"ARCH={arch}", "show"], text=True)
                lines = dict(line.split("=", 1) for line in out.strip().splitlines())
                self.assertEqual(lines["TARGET"], want_target, msg=f"ARCH={arch!r}: {out}")
                cflags = lines["CFLAGS"].split()
                self.assertIn("-ffreestanding", cflags, msg=f"ARCH={arch!r}: {cflags}")
                self.assertEqual("-mno-red-zone" in cflags, want_x86_flags, msg=f"ARCH={arch!r}: {cflags}")
                self.assertEqual("-mcmodel=kernel" in cflags, want_x86_flags, msg=f"ARCH={arch!r}: {cflags}")

        clang = shutil.which("clang")
        if clang:
            subprocess.check_call([
                clang, "-target", "x86_64-unknown-linux-gnu", "-std=gnu11",
                "-Wall", "-Wextra", "-Werror", "-ffreestanding", "-mno-red-zone", "-mcmodel=kernel",
                "-fsyntax-only", "-x", "c", str(KMOD_DIR / "slime_kmod_abi.h"),
            ])
            subprocess.check_call([
                clang, "-target", "aarch64-unknown-linux-gnu", "-std=gnu11",
                "-Wall", "-Wextra", "-Werror", "-ffreestanding",
                "-fsyntax-only", "-x", "c", str(KMOD_DIR / "slime_kmod_abi.h"),
            ])

    def test_mobile_host_model_swift_parse_and_typecheck(self) -> None:
        if sys.platform != "darwin":
            self.skipTest("requires macOS Xcode iOS Simulator SDK")
        model = MOBILE_DIR / "ios" / "SlimeMobileHost" / "MobileHostModel.swift"
        subprocess.check_call(["xcrun", "swiftc", "-parse", str(model)])

        sdk = subprocess.check_output(["xcrun", "--sdk", "iphonesimulator", "--show-sdk-path"], text=True).strip()
        slime = _slime_bin()
        if not slime.is_file():
            self.skipTest(f"missing slime binary: {slime}")
        with tempfile.TemporaryDirectory(prefix="rg_x04_") as td:
            subprocess.check_call([
                str(slime), "build", str(REPO_ROOT / "packages" / "mobile_core"),
                "--lib", "--release", "--target", "c", "--out", td,
            ])
            swift_files = sorted(str(p) for p in (MOBILE_DIR / "ios" / "SlimeMobileHost").glob("*.swift"))
            subprocess.check_call([
                "xcrun", "swiftc", "-typecheck", "-warnings-as-errors",
                "-target", "arm64-apple-ios17.0-simulator",
                "-sdk", sdk,
                "-parse-as-library",
                "-I", td,
                "-I", str(MOBILE_DIR / "shared"),
                "-import-objc-header", str(MOBILE_DIR / "ios" / "Bridge.h"),
                *swift_files,
            ])


if __name__ == "__main__":
    unittest.main(verbosity=2)
