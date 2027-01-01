#!/usr/bin/env python3
"""Z05 end-to-end live migration verifier for rust_order -> hybrid (Slime policy) -> slime_order -> upgrade -> rollback.

Runs a live HTTP strangler-fig proxy while cutting traffic between stages on the
EXACT SAME SQLite WAL+FULL database, checking byte-exact receipt replay, shadow
agreement, negative controls, zero dropped/5xx responses, and read-only sqlite3 reconciliation.
"""
from __future__ import annotations

import argparse
from contextlib import closing
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import tempfile
import threading
import time


class StranglerProxy:
    def __init__(self, target_port: int) -> None:
        self._lock = threading.Lock()
        self._target_port = target_port
        self._inflight = 0
        self._drained = threading.Condition(self._lock)
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, fmt: str, *args) -> None:  # quiet
                pass

            def _forward(self) -> None:
                length = int(self.headers.get("Content-Length", "0") or "0")
                body = self.rfile.read(length) if length > 0 else b""
                with proxy._lock:
                    port = proxy._target_port
                    proxy._inflight += 1
                try:
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                    hdrs = {"Connection": "close"}
                    if "Content-Type" in self.headers:
                        hdrs["Content-Type"] = self.headers["Content-Type"]
                    if length > 0:
                        hdrs["Content-Length"] = str(len(body))
                    conn.request(self.command, self.path, body=body if length > 0 else None, headers=hdrs)
                    resp = conn.getresponse()
                    data = resp.read()
                    status = resp.status
                    ctype = resp.getheader("Content-Type", "application/json")
                    conn.close()
                finally:
                    with proxy._lock:
                        proxy._inflight -= 1
                        if proxy._inflight == 0:
                            proxy._drained.notify_all()
                self.send_response(status)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(data)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:
                self._forward()

            def do_POST(self) -> None:
                self._forward()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self._thread.start()

    def cutover(self, new_port: int) -> None:
        with self._lock:
            self._target_port = new_port
            while self._inflight > 0:
                self._drained.wait(timeout=1.0)

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._thread.join(timeout=5)


def start_backend(binary: Path, db_path: Path, extra_env: dict[str, str] | None = None) -> tuple[subprocess.Popen[str], int]:
    env = {"PATH": "/usr/bin:/bin:/opt/homebrew/bin"}
    if extra_env:
        env.update(extra_env)
    proc = subprocess.Popen(
        [
            str(binary),
            "--db", str(db_path),
            "--port", "0",
            "--fault", "none",
            "--capacity", "64",
            "--max-connections", "128",
            "--timeout-ms", "2000",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    assert proc.stdout is not None
    line = proc.stdout.readline().strip()
    if not line:
        err = proc.stderr.read() if proc.stderr else ""
        raise RuntimeError(f"{binary.name} exited before printing port: {err}")
    port = int(json.loads(line)["port"]) if line.startswith("{") else int(line)
    # Wait briefly for /health
    deadline = time.time() + 5.0
    while time.time() < deadline:
        try:
            st, _ = http_json(port, "GET", "/health")
            if st == 200:
                return proc, port
        except OSError:
            time.sleep(0.02)
    raise RuntimeError(f"{binary.name} failed /health on port {port}")


def stop_backend(proc: subprocess.Popen[str]) -> str:
    proc.send_signal(signal.SIGTERM)
    try:
        _, err = proc.communicate(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        _, err = proc.communicate(timeout=5)
    return err or ""


def http_json(port: int, method: str, path: str, payload: dict | None = None, content_type: str = "application/json") -> tuple[int, bytes]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        body = json.dumps(payload).encode("utf-8") if payload is not None else None
        hdrs = {"Connection": "close"}
        if body is not None:
            hdrs["Content-Type"] = content_type
            hdrs["Content-Length"] = str(len(body))
        conn.request(method, path, body=body, headers=hdrs)
        resp = conn.getresponse()
        return resp.status, resp.read()
    finally:
        conn.close()


def parse_summary(stderr: str) -> dict[str, str]:
    m = re.search(
        r"z05_policy_version=(\d+)\s+z05_mode=(\w+)\s+z05_shadow_checks=(\d+)\s+z05_shadow_mismatches=(\d+)",
        stderr,
    )
    if not m:
        raise AssertionError(f"missing z05 summary in stderr: {stderr!r}")
    return {
        "version": m.group(1),
        "mode": m.group(2),
        "checks": m.group(3),
        "mismatches": m.group(4),
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--rust-order", type=Path, required=True)
    ap.add_argument("--hybrid-v1", type=Path, required=True)
    ap.add_argument("--hybrid-v2", type=Path, required=True)
    ap.add_argument("--hybrid-bad", type=Path, required=True)
    ap.add_argument("--slime-order", type=Path, required=True)
    ap.add_argument("--slime", type=Path, default=None, help="Optional slime CLI path to run upgrade-diff --history replay")
    ap.add_argument("--json-out", type=Path, default=None)
    args = ap.parse_args()

    report: dict = {"stages": {}, "shadow_negative_control": {}, "sqlite_audit": {}}

    with tempfile.TemporaryDirectory(prefix="z05-mig-") as td:
        tmp = Path(td)
        db_path = tmp / "orders.sqlite"

        # 0. Start Stage 0 (untouched Rust baseline) behind live strangler proxy
        p0, port0 = start_backend(args.rust_order, db_path)
        proxy = StranglerProxy(port0)
        traffic_stop = threading.Event()
        traffic_errors: list[str] = []
        traffic_ok = 0
        traffic_lock = threading.Lock()

        def health_and_read_loop() -> None:
            nonlocal traffic_ok
            while not traffic_stop.is_set():
                try:
                    st, _ = http_json(proxy.port, "GET", "/health")
                    if st != 200:
                        traffic_errors.append(f"/health status {st}")
                    else:
                        with traffic_lock:
                            traffic_ok += 1
                except Exception as exc:
                    traffic_errors.append(f"/health err: {exc}")
                time.sleep(0.01)

        bg = threading.Thread(target=health_and_read_loop, daemon=True)
        bg.start()

        receipts: dict[str, tuple[dict, bytes]] = {}

        def commit(req_id: str, csv_text: str, expected_decisions: list[int], expected_total: str) -> None:
            payload = {"req_id": req_id, "csv": csv_text}
            st, rb = http_json(proxy.port, "POST", "/import", payload)
            assert st == 200, f"{req_id} failed: {st} {rb!r}"
            doc = json.loads(rb)
            assert doc["req_id"] == req_id and doc["decisions"] == expected_decisions and doc["total_cents"] == expected_total, (
                f"{req_id} mismatch: {doc}"
            )
            receipts[req_id] = (payload, rb)

        def replay_all(stage: str) -> None:
            for req_id, (payload, expected_rb) in receipts.items():
                st1, rb1 = http_json(proxy.port, "POST", "/import", payload)
                assert st1 == 200 and rb1 == expected_rb, f"{stage} POST replay mismatch for {req_id}: {st1} {rb1!r} vs {expected_rb!r}"
                st2, rb2 = http_json(proxy.port, "GET", f"/requests/{req_id}")
                assert st2 == 200 and rb2 == expected_rb, f"{stage} GET replay mismatch for {req_id}: {st2} {rb2!r} vs {expected_rb!r}"

        try:
            # Stage 0: Rust baseline
            commit("s0_init", "70,500\n71,1250\n70,501\n73,-50\n", [1, 1, 4, 3], "1750")
            commit("s0_crlf", "0070,500\r\n72,250\r\n", [2, 1], "2000")
            assert http_json(proxy.port, "POST", "/import", {"req_id": "bad/id", "csv": "1,1\n"})[0] == 400
            report["stages"]["stage0_rust_baseline"] = "PASS"

            # Stage 1 (shadow): hybrid v1 Rust authoritative + Slime shadow checked live
            p1s, port1s = start_backend(args.hybrid_v1, db_path, {"Z05_POLICY": "shadow"})
            proxy.cutover(port1s)
            stop_backend(p0)
            replay_all("stage1_shadow")
            commit("s1_shadow", "74,300\n75,-10\n74,300\n74,301\n", [1, 3, 2, 4], "2300")
            assert http_json(proxy.port, "POST", "/import", {"req_id": "bad id", "csv": "1,1\n"})[0] == 400
            assert http_json(proxy.port, "POST", "/import", {"req_id": "bad_csv", "csv": "1,+5\n"})[0] == 400
            assert http_json(proxy.port, "POST", "/import", {"req_id": "ovf_1", "csv": "999,9223372036854775807\n"})[0] == 422

            # Stage 1 (slime authoritative): live cutover to Slime policy inside Rust service
            p1, port1 = start_backend(args.hybrid_v1, db_path, {"Z05_POLICY": "slime"})
            proxy.cutover(port1)
            sum1s = parse_summary(stop_backend(p1s))
            assert sum1s["version"] == "1" and sum1s["mode"] == "shadow" and int(sum1s["checks"]) > 0 and sum1s["mismatches"] == "0", sum1s
            report["stages"]["stage1_hybrid_v1_shadow"] = sum1s

            replay_all("stage1_slime")
            commit("s1_slime", "76,700\n77,-5\n76,701\n", [1, 3, 4], "3000")
            assert http_json(proxy.port, "POST", "/import", {"req_id": "s1_slime", "csv": "76,701\n"})[0] == 409
            assert http_json(proxy.port, "POST", "/import", {"req_id": "bad_csv_sl", "csv": "18446744073709551616,1\n"})[0] == 400

            # Stage 2 (upgrade v1 -> v2): live cutover to compatible v0.2.0 policy cartridge
            p2, port2 = start_backend(args.hybrid_v2, db_path, {"Z05_POLICY": "slime"})
            proxy.cutover(port2)
            sum1 = parse_summary(stop_backend(p1))
            assert sum1["version"] == "1" and sum1["mode"] == "slime", sum1
            report["stages"]["stage1_hybrid_v1_slime"] = sum1

            replay_all("stage2_v2")
            commit("s2_upgrade", "78,1000\n70,500\n79,-99\n", [1, 2, 3], "4000")

            # Stage 3 (full cutover to pure Slime slime_order) on the EXACT SAME SQLite DB!
            p3, port3 = start_backend(args.slime_order, db_path, {
                "SLIME_GRANT_DB": str(db_path),
                "SLIME_GRANT_NET": "loopback",
            })
            proxy.cutover(port3)
            sum2 = parse_summary(stop_backend(p2))
            assert sum2["version"] == "2" and sum2["mode"] == "slime", sum2
            report["stages"]["stage2_hybrid_v2_slime"] = sum2

            replay_all("stage3_slime_order")
            commit("s3_slime", "80,500\n81,-20\n78,1000\n78,999\n", [1, 3, 2, 4], "4500")
            assert http_json(proxy.port, "POST", "/import", {"req_id": "s3_slime", "csv": "80,501\n"})[0] == 409
            assert http_json(proxy.port, "POST", "/import", {"req_id": "s3_ovf", "csv": "999,9223372036854775807\n"})[0] == 422
            st_o, rb_o = http_json(proxy.port, "GET", "/orders/80")
            assert st_o == 200 and json.loads(rb_o) == {"id": "80", "cents": "500"}, (st_o, rb_o)
            report["stages"]["stage3_pure_slime_order"] = "PASS"

            # Rollback live back to untouched Stage 0 rust_order on the EXACT SAME SQLite DB!
            prb, portrb = start_backend(args.rust_order, db_path)
            proxy.cutover(portrb)
            stop_backend(p3)
            replay_all("rollback_rust")
            commit("rb_rust", "82,250\n80,500\n", [1, 2], "4750")
            report["stages"]["rollback_to_stage0_rust"] = "PASS"
        finally:
            traffic_stop.set()
            bg.join(timeout=5)
            proxy.close()
            if "prb" in locals():
                stop_backend(prb)

        assert not traffic_errors, f"dropped or non-200 live health checks during cutover: {traffic_errors[:5]}"
        report["live_health_checks_ok"] = traffic_ok
        report["live_traffic_errors"] = 0

        # Negative control: invalid Z05_POLICY values must fail closed at startup
        for bad_mode in ("shdow", "RUST", "rust "):
            env = os.environ.copy()
            env["Z05_POLICY"] = bad_mode
            res = subprocess.run(
                [str(args.hybrid_bad), "--db", str(tmp / "invalid_mode.sqlite"), "--port", "0"],
                capture_output=True,
                text=True,
                env=env,
                timeout=5,
                check=False,
            )
            assert res.returncode == 2 and "Z05_POLICY" in res.stderr, (
                f"expected fail-closed exit 2 for Z05_POLICY={bad_mode!r}, got rc={res.returncode} stderr={res.stderr!r}"
            )
        report["invalid_policy_mode_rejected"] = True

        # Negative control: deliberately broken policy_slime_bad in shadow mode (separate DB)
        bad_db = tmp / "bad.sqlite"
        pbad, portbad = start_backend(args.hybrid_bad, bad_db, {"Z05_POLICY": "shadow"})
        st_b, rb_b = http_json(portbad, "POST", "/import", {"req_id": "neg_1", "csv": "5,-10\n"})
        assert st_b == 200 and json.loads(rb_b)["decisions"] == [3], f"shadow mode must keep Rust authoritative: {rb_b!r}"
        sumbad = parse_summary(stop_backend(pbad))
        assert int(sumbad["mismatches"]) >= 1, f"shadow mode missed broken policy_slime_bad: {sumbad}"
        report["shadow_negative_control"] = sumbad

        # Independent read-only sqlite3 reconciliation
        with closing(sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)) as con:
            integrity = con.execute("PRAGMA integrity_check").fetchone()[0]
            assert integrity == "ok", f"integrity_check failed: {integrity}"
            orders = con.execute("SELECT id, cents FROM orders ORDER BY CAST(id AS INTEGER)").fetchall()
            ledger = con.execute("SELECT total FROM ledger WHERE id=1").fetchone()[0]
            reqs = con.execute("SELECT COUNT(*) FROM requests").fetchone()[0]
            assert sum(c for _, c in orders) == ledger == 4750, (orders, ledger)
            assert len({oid for oid, _ in orders}) == len(orders) == 8, orders
            assert reqs == len(receipts) == 7, (reqs, len(receipts))
            report["sqlite_audit"] = {
                "integrity": integrity,
                "order_count": len(orders),
                "request_count": reqs,
                "ledger_total_cents": ledger,
            }

        # Optional real `slime upgrade-diff OLD NEW --history FILE` replay check (policy_slime -> policy_slime_v2)
        slime_bin = args.slime
        if slime_bin is None:
            for cand in (Path(__file__).resolve().parents[2] / "target/release/slime",):
                if cand.is_file():
                    slime_bin = cand
                    break
        if slime_bin is not None:
            mig_dir = Path(__file__).resolve().parent
            hist_file = tmp / "z05_history.jsonl"
            hist_entries = [
                {"id": "v1", "package": "z05_policy", "function": "z05_policy_version", "args": [], "expect": "u32:1"},
            ]
            hist_file.write_text("\n".join(json.dumps(e) for e in hist_entries) + "\n", encoding="utf-8")
            ud = subprocess.run(
                [
                    str(slime_bin), "upgrade-diff",
                    str(mig_dir / "policy_slime"),
                    str(mig_dir / "policy_slime_v2"),
                    "--history", str(hist_file),
                    "--json",
                ],
                capture_output=True, text=True, check=False,
            )
            if ud.returncode != 3:
                raise AssertionError(f"expected exit 3 catching z05_policy_version 1->2 replay change, got rc={ud.returncode}: {ud.stderr}\n{ud.stdout}")
            ud_json = json.loads(ud.stdout)
            assert ud_json.get("breaking") is True, f"expected breaking=true on version bump replay: {ud_json}"
            additive = [c for c in ud_json.get("changes", []) if c.get("item") == "z05_is_valid_order_id"]
            assert additive and all(c.get("breaking") is False for c in additive), f"additive export flagged breaking: {additive}"
            report["upgrade_diff_history"] = {
                "checked": True,
                "exit_code": ud.returncode,
                "breaking_version_bump_caught": True,
                "additive_export_non_breaking": True,
                "cases": len(hist_entries),
                "replay": ud_json.get("replay"),
            }
        else:
            report["upgrade_diff_history"] = {"checked": False, "reason": "no_slime_cli_provided"}

    report["all_passed"] = True
    out = json.dumps(report, indent=2)
    print(out)
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(out + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
