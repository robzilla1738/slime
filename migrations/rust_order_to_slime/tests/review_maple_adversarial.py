"""Blind adversarial review tests for Z05 (migrations/rust_order_to_slime)."""
from __future__ import annotations

import http.client
import json
import os
import re
import socket
import sqlite3
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

MIG_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = MIG_DIR.parents[1]
SLIME_BIN = Path(
    os.environ.get(
        "SLIME_BIN",
        str(REPO_ROOT / ".slime-local" / "targets" / "review-cedar" / "release" / "slime"),
    )
)


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _req(port: int, method: str, path: str, body: bytes | None = None) -> tuple[int, dict]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        headers = {"Content-Type": "application/json"} if body is not None else {}
        conn.request(method, path, body=body, headers=headers)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8", errors="replace")
        try:
            doc = json.loads(raw)
        except ValueError:
            doc = {"raw": raw}
        return resp.status, doc
    finally:
        conn.close()


def _wait_ready(port: int, proc: subprocess.Popen[str]) -> None:
    deadline = time.time() + 10.0
    while time.time() < deadline:
        if proc.poll() is not None:
            err = proc.stderr.read() if proc.stderr else ""
            out = proc.stdout.read() if proc.stdout else ""
            raise RuntimeError(f"server exited early rc={proc.returncode} stdout={out!r} stderr={err!r}")
        try:
            st, _ = _req(port, "GET", "/health")
            if st == 200:
                return
        except OSError:
            time.sleep(0.05)
    raise RuntimeError("server did not become ready")


def _stop_proc(proc: subprocess.Popen[str]) -> str:
    if proc.poll() is None:
        proc.terminate()
    try:
        _, stderr = proc.communicate(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        _, stderr = proc.communicate()
    return stderr or ""


def _build_all(out: Path) -> dict[str, Path]:
    env = os.environ.copy()
    env["SLIME"] = str(SLIME_BIN)
    env["SLIME_BIN"] = str(SLIME_BIN)
    for d in ("s0", "s1", "s2", "bad", "s3"):
        (out / d).mkdir(parents=True, exist_ok=True)
    cmds = [
        ["bash", str(REPO_ROOT / "bench/v007/rust_order/build.sh"), str(out / "s0")],
        ["bash", str(MIG_DIR / "stage1_hybrid/build.sh"), str(MIG_DIR / "policy_slime"), str(out / "s1")],
        ["bash", str(MIG_DIR / "stage1_hybrid/build.sh"), str(MIG_DIR / "policy_slime_v2"), str(out / "s2")],
        ["bash", str(MIG_DIR / "stage1_hybrid/build.sh"), str(MIG_DIR / "policy_slime_bad"), str(out / "bad")],
        ["bash", str(REPO_ROOT / "apps/order_service/slime_native/build.sh"), str(out / "s3")],
    ]
    for cmd in cmds:
        res = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=180)
        if res.returncode != 0:
            raise RuntimeError(f"build failed {cmd}: {res.stdout}\n{res.stderr}")
    return {
        "s0": out / "s0/rust_order",
        "s1": out / "s1/rust_order_hybrid",
        "s2": out / "s2/rust_order_hybrid",
        "bad": out / "bad/rust_order_hybrid",
        "s3": out / "s3/slime_order",
    }


def _start_server(bin_path: Path, db: Path, port: int, extra_env: dict[str, str] | None = None) -> subprocess.Popen[str]:
    env = os.environ.copy()
    env["SLIME_GRANT_DB"] = str(db)
    env["SLIME_GRANT_NET"] = "loopback"
    if extra_env:
        env.update(extra_env)
    return subprocess.Popen(
        [
            str(bin_path),
            "--db", str(db),
            "--port", str(port),
            "--fault", "none",
            "--capacity", "64",
            "--max-connections", "128",
            "--timeout-ms", "2000",
        ],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


class TestZ05ReviewMapleAdversarial(unittest.TestCase):
    bins: dict[str, Path]
    tmp: tempfile.TemporaryDirectory[str]

    @classmethod
    def setUpClass(cls) -> None:
        cls.tmp = tempfile.TemporaryDirectory(prefix="z05-maple-")
        cls.bins = _build_all(Path(cls.tmp.name))

    @classmethod
    def tearDownClass(cls) -> None:
        cls.tmp.cleanup()

    def test_policy_packages_pure_no_alloc_and_baseline_untouched(self) -> None:
        for pkg in ("policy_slime", "policy_slime_v2"):
            src = (MIG_DIR / pkg / "src/lib.slime").read_text(encoding="utf-8")
            lib_part = src.split("\ntest ", 1)[0]
            code = "\n".join(line.split("//", 1)[0] for line in lib_part.splitlines())
            self.assertNotRegex(code, r"\btrusted\b")
            self.assertNotRegex(code, r'extern\s+"c"')
            self.assertNotRegex(code, r"\bPtr<|\bMutPtr<")
            self.assertIn("@no_alloc", code)
        diff = subprocess.run(
            ["git", "-C", str(REPO_ROOT), "diff", "--name-only", "origin/v0.1.0/integration..HEAD", "--", "bench/v007/rust_order"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(diff.stdout.strip(), "", "bench/v007/rust_order baseline must remain untouched")

    def test_shadow_mode_serves_rust_and_logs_bad_policy_divergence(self) -> None:
        with tempfile.TemporaryDirectory(prefix="z05-sh-") as td:
            db = Path(td) / "orders.db"
            port = _free_port()
            proc = _start_server(self.bins["bad"], db, port, {"Z05_POLICY": "shadow"})
            _wait_ready(port, proc)
            st, doc = _req(port, "POST", "/import", json.dumps({"req_id": "bad_neg_1", "csv": "10,-50\n"}).encode())
            stderr = _stop_proc(proc)
            # In shadow mode, Rust MUST remain authoritative and reject -50 cents (decision 3).
            self.assertEqual(st, 200, doc)
            self.assertEqual(doc.get("decisions"), [3], f"shadow mode served bad Slime policy: {st} {doc}")
            self.assertEqual(doc.get("total_cents"), "0", doc)
            m = re.search(r"z05_shadow_mismatches=(\d+)", stderr)
            self.assertIsNotNone(m, f"missing shadow mismatch summary in stderr: {stderr!r}")
            self.assertGreaterEqual(int(m.group(1)), 1, f"shadow failed to log bad policy divergence: {stderr!r}")

    def test_typo_in_z05_policy_env_does_not_promote_slime_authoritative(self) -> None:
        with tempfile.TemporaryDirectory(prefix="z05-typo-") as td:
            db = Path(td) / "orders.db"
            port = _free_port()
            # Simulate an operator typo `shdow` intending shadow mode on bad policy.
            proc = _start_server(self.bins["bad"], db, port, {"Z05_POLICY": "shdow"})
            try:
                _wait_ready(port, proc)
            except RuntimeError as exc:
                _ = _stop_proc(proc)
                # Only explicit rejection of invalid Z05_POLICY counts as safe fail-closed.
                self.assertIn("Z05_POLICY", str(exc), f"server exited for unrelated reason: {exc}")
                return
            st, doc = _req(port, "POST", "/import", json.dumps({"req_id": "typo_neg_1", "csv": "10,-50\n"}).encode())
            stderr = _stop_proc(proc)
            # Must NOT silently fall through to PolicyMode::Slime and commit bad decision 1!
            self.assertEqual(
                doc.get("decisions"),
                [3],
                f"Z05_POLICY=shdow silently promoted Slime authoritative: status={st} doc={doc} stderr={stderr!r}",
            )

    def test_full_stage_transitions_overflow_conflicts_and_rollback(self) -> None:
        with tempfile.TemporaryDirectory(prefix="z05-flow-") as td:
            db = Path(td) / "orders.db"

            # Stage 0: commit valid order + verify malformed/negative/idempotency/boundary rules.
            p0 = _free_port()
            proc = _start_server(self.bins["s0"], db, p0)
            _wait_ready(p0, proc)
            st_ok, d_ok = _req(p0, "POST", "/import", json.dumps({"req_id": "r_s0", "csv": "1,500\n2,250\n"}).encode())
            self.assertEqual(st_ok, 200, d_ok)
            self.assertEqual(d_ok, {"req_id": "r_s0", "decisions": [1, 1], "total_cents": "750"})
            st_bad_id, _ = _req(p0, "POST", "/import", json.dumps({"req_id": "bad/id", "csv": "3,10\n"}).encode())
            self.assertEqual(st_bad_id, 400)
            st_ovf, _ = _req(p0, "POST", "/import", json.dumps({"req_id": "r_ovf0", "csv": "9,9223372036854775807\n"}).encode())
            self.assertEqual(st_ovf, 422)
            _ = _stop_proc(proc)

            # Stage 1 (slime authoritative): replay s0 receipt, test duplicate/conflict/negative/i64::MIN/u64::MAX.
            p1 = _free_port()
            proc = _start_server(self.bins["s1"], db, p1, {"Z05_POLICY": "slime"})
            _wait_ready(p1, proc)
            st_rep, d_rep = _req(p1, "GET", "/requests/r_s0")
            self.assertEqual(st_rep, 200)
            self.assertEqual(d_rep, d_ok)
            st_conf, _ = _req(p1, "POST", "/import", json.dumps({"req_id": "r_s0", "csv": "1,999\n"}).encode())
            self.assertEqual(st_conf, 409)
            st_s1, d_s1 = _req(p1, "POST", "/import", json.dumps({"req_id": "r_s1", "csv": "1,500\n1,501\n3,-1\n4,1000\n"}).encode())
            self.assertEqual(st_s1, 200, d_s1)
            self.assertEqual(d_s1, {"req_id": "r_s1", "decisions": [2, 4, 3, 1], "total_cents": "1750"})
            st_edge, d_edge = _req(
                p1,
                "POST",
                "/import",
                json.dumps({"req_id": "r_edge", "csv": "18446744073709551615,-9223372036854775808\r\n"}).encode(),
            )
            self.assertEqual(st_edge, 200, d_edge)
            self.assertEqual(d_edge, {"req_id": "r_edge", "decisions": [3], "total_cents": "1750"})
            st_line65, _ = _req(p1, "POST", "/import", json.dumps({"req_id": "r_65", "csv": "0" * 62 + "1,5\n"}).encode())
            self.assertEqual(st_line65, 400)
            _ = _stop_proc(proc)

            # Stage 2 (v0.2.0 slime): commit another order.
            p2 = _free_port()
            proc = _start_server(self.bins["s2"], db, p2, {"Z05_POLICY": "slime"})
            _wait_ready(p2, proc)
            st_s2, d_s2 = _req(p2, "POST", "/import", json.dumps({"req_id": "r_s2", "csv": "5,250\n"}).encode())
            self.assertEqual(st_s2, 200, d_s2)
            self.assertEqual(d_s2, {"req_id": "r_s2", "decisions": [1], "total_cents": "2000"})
            _ = _stop_proc(proc)

            # Stage 3 (pure slime_order): verify prior receipts + overflow + commit.
            p3 = _free_port()
            proc = _start_server(self.bins["s3"], db, p3)
            _wait_ready(p3, proc)
            for rid, exp in (("r_s0", d_ok), ("r_s1", d_s1), ("r_edge", d_edge), ("r_s2", d_s2)):
                st_r, d_r = _req(p3, "GET", f"/requests/{rid}")
                self.assertEqual(st_r, 200, rid)
                self.assertEqual(d_r, exp, f"receipt mismatch on s3 for {rid}")
            st_ovf3, _ = _req(p3, "POST", "/import", json.dumps({"req_id": "r_ovf3", "csv": "9,9223372036854775807\n"}).encode())
            self.assertEqual(st_ovf3, 422)
            st_s3, d_s3 = _req(p3, "POST", "/import", json.dumps({"req_id": "r_s3", "csv": "6,1000\n"}).encode())
            self.assertEqual(st_s3, 200, d_s3)
            self.assertEqual(d_s3, {"req_id": "r_s3", "decisions": [1], "total_cents": "3000"})
            _ = _stop_proc(proc)

            # Rollback to Stage 0 (untouched Rust) on the exact same DB.
            pr = _free_port()
            proc = _start_server(self.bins["s0"], db, pr)
            _wait_ready(pr, proc)
            st_rb, d_rb = _req(pr, "GET", "/requests/r_s3")
            self.assertEqual(st_rb, 200)
            self.assertEqual(d_rb, d_s3)
            _ = _stop_proc(proc)

            # Independent SQLite integrity & ledger reconciliation.
            conn = sqlite3.connect(str(db))
            try:
                self.assertEqual(conn.execute("PRAGMA integrity_check").fetchone()[0], "ok")
                order_sum = conn.execute("SELECT SUM(cents) FROM orders").fetchone()[0]
                ledger_total = conn.execute("SELECT total FROM ledger").fetchone()[0]
                order_cnt = conn.execute("SELECT COUNT(*) FROM orders").fetchone()[0]
                self.assertEqual(order_cnt, 5)
                self.assertEqual(order_sum, 3000)
                self.assertEqual(ledger_total, 3000)
            finally:
                conn.close()


if __name__ == "__main__":
    unittest.main()
