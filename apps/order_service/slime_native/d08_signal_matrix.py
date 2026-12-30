#!/usr/bin/env python3
"""D08 end-to-end signal, escalation, timeout, reload, and crash-recording matrix
against the native Slime W5 order service."""

from __future__ import annotations

import argparse
import http.client
import json
import os
import select
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import closing
from pathlib import Path


def parse_slimerun_header(path: Path) -> dict:
    raw = path.read_bytes()
    if len(raw) < 20 or raw[:8] != b"SLMRUN02":
        raise AssertionError(f"{path} missing SLMRUN02 magic (size={len(raw)})")
    hdr_len = int.from_bytes(raw[12:16], "little")
    if 20 + hdr_len > len(raw):
        hdr_len = int.from_bytes(raw[16:20], "little")
    if 20 + hdr_len <= len(raw):
        try:
            return json.loads(raw[20 : 20 + hdr_len].decode("utf-8"))
        except Exception:
            pass
    # Fallback scan for the leading JSON object in case of frame-header layout differences.
    start = raw.find(b"{", 20)
    if start < 0:
        raise AssertionError(f"{path} has no JSON header")
    depth = 0
    in_str = False
    esc = False
    for idx in range(start, len(raw)):
        ch = raw[idx]
        if in_str:
            if esc:
                esc = False
            elif ch == 92:
                esc = True
            elif ch == 34:
                in_str = False
        else:
            if ch == 34:
                in_str = True
            elif ch == 123:
                depth += 1
            elif ch == 125:
                depth -= 1
                if depth == 0:
                    return json.loads(raw[start : idx + 1].decode("utf-8"))
    raise AssertionError(f"{path} has truncated JSON header")


def read_port(stdout, timeout_s: float = 5.0) -> int:
    dl = time.monotonic() + timeout_s
    buf = bytearray()
    while b"\n" not in buf:
        rem = dl - time.monotonic()
        if rem <= 0 or not select.select([stdout], [], [], rem)[0]:
            raise TimeoutError("timed out waiting for listener port")
        chunk = os.read(stdout.fileno(), 4096)
        if not chunk:
            raise AssertionError("service exited before printing port")
        buf.extend(chunk)
    return int(json.loads(buf.split(b"\n", 1)[0])["port"])


def parse_events(stderr: bytes, event_name: str) -> list[dict]:
    out = []
    for line in stderr.decode("utf-8", errors="replace").splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                obj = json.loads(line)
                if obj.get("event") == event_name:
                    out.append(obj)
            except json.JSONDecodeError:
                pass
    return out


def inspect_db(db_path: Path) -> tuple[int, int, set[str]]:
    if not db_path.exists():
        return 0, 0, set()
    con = sqlite3.connect(str(db_path), timeout=5.0)
    try:
        chk = con.execute("PRAGMA integrity_check").fetchone()[0]
        if chk != "ok":
            raise AssertionError(f"integrity_check failed: {chk}")
        orders = con.execute("SELECT id, cents FROM orders").fetchall()
        reqs = {r[0] for r in con.execute("SELECT req_id FROM requests").fetchall()}
        ledger = con.execute("SELECT total FROM ledger WHERE id=1").fetchone()
        total = ledger[0] if ledger else 0
        order_sum = sum(c for _, c in orders)
        if total != order_sum:
            raise AssertionError(f"ledger total={total} != sum(orders)={order_sum}")
        if len(orders) != len(reqs):
            raise AssertionError(f"orders={len(orders)} != requests={len(reqs)}")
        return total, len(orders), reqs
    finally:
        con.close()


def start_srv(
    binary: Path,
    db: Path,
    rec_out: Path,
    extra_args: list[str] | None = None,
    extra_env: dict[str, str] | None = None,
) -> tuple[subprocess.Popen, int]:
    env = os.environ.copy()
    env.update(
        {
            "SLIME_GRANT_NET": "loopback",
            "SLIME_GRANT_DB": str(db.parent) + "/",
            "SLIME_GRANT_FS_ROOT": str(db.parent),
            "SLIME_RECORD_OUT": str(rec_out),
        }
    )
    if extra_env:
        env.update(extra_env)
    cmd = [str(binary), "--db", str(db), "--port", "0"]
    if extra_args:
        cmd.extend(extra_args)
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        port = read_port(proc.stdout)
    except Exception:
        proc.kill()
        proc.communicate(timeout=3)
        raise
    return proc, port


def post_import(port: int, req_id: str, oid: int, cents: int, timeout_s: float = 3.0) -> tuple[int, str]:
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=timeout_s)) as conn:
        body = json.dumps({"req_id": req_id, "csv": f"{oid},{cents}"})
        conn.request("POST", "/import", body, {"Content-Type": "application/json"})
        resp = conn.getresponse()
        return resp.status, resp.read().decode("utf-8", errors="replace")


def wait_for_file(path: Path, timeout_s: float = 3.0) -> None:
    dl = time.monotonic() + timeout_s
    while not path.exists():
        if time.monotonic() >= dl:
            raise TimeoutError(f"timed out waiting for {path}")
        time.sleep(0.01)


def finish_and_check(
    proc: subprocess.Popen,
    timeout_s: float,
    expected_code: int,
    expected_reason: str,
    expected_signal: str,
    rec_out: Path,
    expect_complete: bool | None = None,
    expect_timed_out: bool | None = None,
) -> tuple[dict, dict, float]:
    t0 = time.monotonic()
    _, stderr = proc.communicate(timeout=timeout_s)
    elapsed_ms = (time.monotonic() - t0) * 1000.0
    if proc.returncode != expected_code:
        raise AssertionError(
            f"expected exit {expected_code}, got {proc.returncode}; stderr={stderr.decode(errors='replace')}"
        )
    events = parse_events(stderr, "shutdown")
    if not events:
        raise AssertionError(f"missing shutdown JSON event; stderr={stderr.decode(errors='replace')}")
    ev = events[-1]
    assert ev["reason"] == expected_reason, f"stderr reason {ev}"
    assert ev["signal"] == expected_signal, f"stderr signal {ev}"
    assert ev["exit_code"] == expected_code, f"stderr exit_code {ev}"
    if expect_timed_out is not None:
        assert ev["timed_out"] is expect_timed_out, f"stderr timed_out {ev}"
    hdr = parse_slimerun_header(rec_out)
    assert hdr.get("shutdown_reason") == expected_reason, f"slimerun reason {hdr}"
    assert hdr.get("shutdown_signal") == expected_signal, f"slimerun signal {hdr}"
    assert hdr.get("exit_code") == expected_code, f"slimerun exit_code {hdr}"
    if expect_complete is not None:
        assert hdr.get("complete") is expect_complete, f"slimerun complete {hdr}"
    if expect_timed_out is not None:
        assert hdr.get("shutdown_timed_out") is expect_timed_out, f"slimerun timed_out {hdr}"
    return ev, hdr, elapsed_ms


def run_load_and_signal(
    binary: Path,
    work: Path,
    name: str,
    sig: int,
    expected_code: int,
    expected_reason: str,
    expected_signal: str,
    extra_args: list[str] | None = None,
    limit_ms: float = 2000.0,
) -> None:
    d = work / name
    d.mkdir()
    db = d / "order.sqlite"
    rec = d / "run.slimerun"
    proc, port = start_srv(binary, db, rec, extra_args=extra_args)
    acked: set[str] = set()
    errs: list[str] = []
    stop_ev = threading.Event()
    lock = threading.Lock()
    counter = [0]

    def worker() -> None:
        while not stop_ev.is_set():
            with lock:
                counter[0] += 1
                n = counter[0]
            rid = f"{name}_{n}"
            try:
                st, _ = post_import(port, rid, n, 1, timeout_s=2.0)
                if st == 200:
                    with lock:
                        acked.add(rid)
                elif st not in (429, 503):
                    with lock:
                        errs.append(f"{rid}:status={st}")
            except (OSError, http.client.HTTPException):
                if not stop_ev.is_set():
                    errs.append(f"{rid}:transport_before_signal")

    threads = [threading.Thread(target=worker) for _ in range(8)]
    for t in threads:
        t.start()
    dl = time.monotonic() + 2.0
    while len(acked) < 8 and time.monotonic() < dl:
        time.sleep(0.01)
    assert len(acked) >= 8, f"{name}: insufficient load acked={len(acked)}"
    stop_ev.set()
    proc.send_signal(sig)
    ev, hdr, elapsed_ms = finish_and_check(
        proc,
        timeout_s=5.0,
        expected_code=expected_code,
        expected_reason=expected_reason,
        expected_signal=expected_signal,
        rec_out=rec,
        expect_complete=True,
        expect_timed_out=False,
    )
    for t in threads:
        t.join(timeout=3.0)
    assert not errs, f"{name}: unexpected errors {errs}"
    assert elapsed_ms <= limit_ms, f"{name}: shutdown took {elapsed_ms:.1f}ms > {limit_ms}ms"
    total, n_orders, reqs = inspect_db(db)
    missing = acked - reqs
    assert not missing, f"{name}: lost accepted orders: {sorted(missing)[:5]}"
    assert total == n_orders
    print(
        f"PASS {name}: exit={expected_code} reason={ev['reason']} acked={len(acked)} "
        f"committed={n_orders} elapsed_ms={elapsed_ms:.1f} hdr_reason={hdr['shutdown_reason']}"
    )


def run_locked_writer_case(
    binary: Path,
    work: Path,
    name: str,
    signals_to_send: list[int],
    expected_code: int,
    expected_reason: str,
    expected_signal: str,
    extra_args: list[str],
    expect_complete: bool,
    expect_timed_out: bool,
    max_elapsed_ms: float,
) -> None:
    d = work / name
    d.mkdir()
    db = d / "order.sqlite"
    rec = d / "run.slimerun"
    proc, port = start_srv(binary, db, rec, extra_args=extra_args)
    # Seed DB cleanly so tables exist and WAL is active.
    st, _ = post_import(port, "seed", 1, 5)
    assert st == 200
    # Hold an external SQLite IMMEDIATE write lock so run_writer waits legitimately inside begin_write.
    locker = sqlite3.connect(str(db), isolation_level=None, timeout=5.0)
    locker.execute("BEGIN IMMEDIATE")
    req_err: list[str] = []

    def send_blocked() -> None:
        try:
            post_import(port, "blocked", 2, 9, timeout_s=5.0)
        except Exception as exc:
            req_err.append(type(exc).__name__)

    thr = threading.Thread(target=send_blocked)
    thr.start()
    try:
        time.sleep(0.08)
        for idx, sig in enumerate(signals_to_send):
            proc.send_signal(sig)
            if idx + 1 < len(signals_to_send):
                time.sleep(0.03)
        ev, hdr, elapsed_ms = finish_and_check(
            proc,
            timeout_s=5.0,
            expected_code=expected_code,
            expected_reason=expected_reason,
            expected_signal=expected_signal,
            rec_out=rec,
            expect_complete=expect_complete,
            expect_timed_out=expect_timed_out,
        )
    finally:
        try:
            locker.execute("ROLLBACK")
        except sqlite3.Error:
            pass
        locker.close()
        thr.join(timeout=3.0)
    assert elapsed_ms <= max_elapsed_ms, f"{name}: took {elapsed_ms:.1f}ms > {max_elapsed_ms}ms"
    total, n_orders, reqs = inspect_db(db)
    assert "seed" in reqs and "blocked" not in reqs and total == 5 and n_orders == 1, (
        f"{name}: unexpected DB state total={total} n={n_orders} reqs={reqs}"
    )
    print(
        f"PASS {name}: exit={expected_code} reason={ev['reason']} elapsed_ms={elapsed_ms:.1f} "
        f"hdr_complete={hdr.get('complete')} timed_out={ev['timed_out']}"
    )


def run_matrix(binary: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="d08_matrix_") as td:
        work = Path(td)

        # 1. Idle Net.wait + single SIGTERM (W5 default graceful_zero=true -> exit 0)
        d = work / "idle_sigterm_w5_zero"
        d.mkdir()
        rec = d / "run.slimerun"
        proc, port = start_srv(binary, d / "order.sqlite", rec)
        time.sleep(0.05)
        proc.send_signal(signal.SIGTERM)
        ev, _, elapsed_ms = finish_and_check(
            proc, 5.0, 0, "terminate", "terminate", rec, expect_complete=True, expect_timed_out=False
        )
        assert elapsed_ms < 200.0, f"idle Net.wait SIGTERM took {elapsed_ms:.1f}ms"
        print(f"PASS idle_sigterm_w5_zero: exit=0 elapsed_ms={elapsed_ms:.1f} reason={ev['reason']}")

        # 2-4. Load + single SIGTERM / SIGINT / SIGHUP-as-console-close (--signal-exit-codes)
        run_load_and_signal(
            binary, work, "load_sigterm", signal.SIGTERM, 143, "terminate", "terminate",
            extra_args=["--signal-exit-codes"],
        )
        run_load_and_signal(
            binary, work, "load_sigint", signal.SIGINT, 130, "interrupt", "interrupt",
            extra_args=["--signal-exit-codes"],
        )
        run_load_and_signal(
            binary, work, "load_hup_console_close", signal.SIGHUP, 129, "console_close", "console_close",
            extra_args=["--close-on-hup", "--signal-exit-codes"],
        )

        # 5. SIGHUP reload (default): non-fatal while idle and under load, then SIGTERM records reload_count=2
        d = work / "sighup_reload"
        d.mkdir()
        db = d / "order.sqlite"
        rec = d / "run.slimerun"
        proc, port = start_srv(binary, db, rec, extra_args=["--signal-exit-codes"])
        assert post_import(port, "before", 1, 10)[0] == 200
        proc.send_signal(signal.SIGHUP)
        time.sleep(0.05)
        assert proc.poll() is None, "SIGHUP reload must not exit"
        assert post_import(port, "mid", 2, 20)[0] == 200
        proc.send_signal(signal.SIGHUP)
        time.sleep(0.05)
        assert proc.poll() is None, "second SIGHUP reload must not exit"
        assert post_import(port, "after", 3, 30)[0] == 200
        proc.send_signal(signal.SIGTERM)
        _, stderr = proc.communicate(timeout=5.0)
        assert proc.returncode == 143
        reloads = parse_events(stderr, "reload")
        shutdowns = parse_events(stderr, "shutdown")
        assert len(reloads) == 2, f"expected 2 reload events, got {reloads}"
        assert shutdowns[-1]["reload_count"] == 2
        hdr = parse_slimerun_header(rec)
        assert hdr["reload_count"] == 2 and hdr["shutdown_reason"] == "terminate"
        total, n_orders, reqs = inspect_db(db)
        assert total == 60 and n_orders == 3 and reqs == {"before", "mid", "after"}
        print(f"PASS sighup_reload: reloads=2 committed=3 total=60 exit=143")

        # 6. Partial request wait point (ph == 1) + SIGTERM
        d = work / "partial_req_sigterm"
        d.mkdir()
        rec = d / "run.slimerun"
        proc, port = start_srv(binary, d / "order.sqlite", rec, extra_args=["--timeout-ms", "10000"])
        sock = socket.create_connection(("127.0.0.1", port), timeout=2.0)
        try:
            sock.sendall(b"POST /import HTTP/1.1\r\nContent-Length: 50")
            time.sleep(0.05)
            proc.send_signal(signal.SIGTERM)
            _, _, elapsed_ms = finish_and_check(
                proc, 3.0, 0, "terminate", "terminate", rec, expect_complete=True, expect_timed_out=False
            )
        finally:
            sock.close()
        assert elapsed_ms < 250.0, f"partial request blocked shutdown: {elapsed_ms:.1f}ms"
        print(f"PASS partial_req_sigterm: exit=0 elapsed_ms={elapsed_ms:.1f}")

        # 7. fault=pause wait point (ph == 2) + SIGTERM
        d = work / "fault_pause_sigterm"
        d.mkdir()
        db = d / "pause.sqlite"
        rec = d / "run.slimerun"
        proc, port = start_srv(binary, db, rec, extra_args=["--fault", "pause", "--signal-exit-codes"])
        res: list[int] = []
        t = threading.Thread(target=lambda: res.append(post_import(port, "p1", 1, 7)[0]))
        t.start()
        wait_for_file(d / "pause.sqlite.paused")
        proc.send_signal(signal.SIGTERM)
        _, _, elapsed_ms = finish_and_check(
            proc, 5.0, 143, "terminate", "terminate", rec, expect_complete=True, expect_timed_out=False
        )
        t.join(timeout=3.0)
        total, n_orders, _ = inspect_db(db)
        assert total in (0, 7) and n_orders in (0, 1)
        print(f"PASS fault_pause_sigterm: exit=143 elapsed_ms={elapsed_ms:.1f} committed={n_orders}")

        # 8-10. Double signals (with default graceful_zero=true! MUST stay non-zero!)
        run_locked_writer_case(
            binary, work, "double_sigterm", [signal.SIGTERM, signal.SIGTERM],
            143, "terminate_twice", "terminate",
            extra_args=["--busy-timeout-ms", "4000", "--shutdown-timeout-ms", "2000"],
            expect_complete=False, expect_timed_out=False, max_elapsed_ms=400.0,
        )
        run_locked_writer_case(
            binary, work, "double_sigint", [signal.SIGINT, signal.SIGINT],
            130, "interrupt_twice", "interrupt",
            extra_args=["--busy-timeout-ms", "4000", "--shutdown-timeout-ms", "2000"],
            expect_complete=False, expect_timed_out=False, max_elapsed_ms=400.0,
        )
        run_locked_writer_case(
            binary, work, "double_hup_console_close", [signal.SIGHUP, signal.SIGHUP],
            129, "console_close_twice", "console_close",
            extra_args=["--close-on-hup", "--busy-timeout-ms", "4000", "--shutdown-timeout-ms", "2000"],
            expect_complete=False, expect_timed_out=False, max_elapsed_ms=400.0,
        )

        # 11. Shutdown timeout (single SIGTERM while SQLite write lock exceeds limit -> exit 124)
        run_locked_writer_case(
            binary, work, "shutdown_timeout_124", [signal.SIGTERM],
            124, "shutdown_timeout", "terminate",
            extra_args=["--busy-timeout-ms", "4000", "--shutdown-timeout-ms", "150"],
            expect_complete=False, expect_timed_out=True, max_elapsed_ms=500.0,
        )

        # 12. SIGKILL crash survival (.slimerun.live exists, complete=false, exit_code=137, DB intact)
        d = work / "sigkill_crash"
        d.mkdir()
        db = d / "order.sqlite"
        rec = d / "run.slimerun"
        proc, port = start_srv(binary, db, rec)
        assert post_import(port, "keep1", 42, 99)[0] == 200
        time.sleep(0.05)
        proc.send_signal(signal.SIGKILL)
        proc.communicate(timeout=3.0)
        assert proc.returncode == -signal.SIGKILL
        live = Path(str(rec) + ".live")
        target = live if live.exists() else rec
        assert target.exists(), f"neither {live} nor {rec} survived SIGKILL"
        hdr = parse_slimerun_header(target)
        assert hdr.get("complete") is False, f"expected complete=false on SIGKILL: {hdr}"
        assert hdr.get("incomplete_reason") == "unclean_exit_or_killed", hdr
        assert hdr.get("exit_code") == 137, hdr
        total, n_orders, reqs = inspect_db(db)
        assert total == 99 and n_orders == 1 and reqs == {"keep1"}
        print(f"PASS sigkill_crash: rc={proc.returncode} live={target.name} hdr_reason={hdr['incomplete_reason']}")

    print("ALL 12 D08 SIGNAL MATRIX CASES PASSED")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True, help="order_service built with --record-runtime")
    args = parser.parse_args()
    run_matrix(args.binary.resolve())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
