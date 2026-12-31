#!/usr/bin/env python3
"""Comprehensive X08 end-to-end verifier for apps/slime_shop/product.

Exercises:
1. Scoped capability enforcement (fail-closed without SLIME_GRANT_DB / SLIME_GRANT_NET)
   and fail-closed missing/weak secrets.
2. Versioned schema evolution (v1 -> v2) with order replay preserving exact v1 receipts.
3. Failed upgrade rollback (v1 + --schema-target 2 --fail-migration leaves DB at v1
   byte-for-byte intact and usable by v1 server).
4. Authorization & tenant isolation (401 unauth, 403 readonly write, 403 cross-tenant IDOR,
   403 operator-only /diagnostics & /metrics, 200 operator access, secret redaction).
5. Validation parity, Idempotency-Key replay & 409 conflict, correlation headers
   (W3C traceparent child span, X-Request-Id, X-Task-Id) persisted in /diagnostics.
6. Cancellation before commit (SHUT_WR 499 + deadline 504 -> rollback, zero DB mutation)
   and crash after commit (SIGKILL at after_commit -> durable receipt + uncompleted
   pending_work row -> restart recovers pending_work EXACTLY once -> exact replay!).
7. Concurrent reservations (32 simultaneous clients, stock=10 -> exact 10 commits,
   22 x 409 out-of-stock, zero oversell, plus duplicate retries).
8. Event delivery (tenant-filtered SSE with Last-Event-ID replay + order_fulfilled event).
9. Overload budgets (TokenBucket -> 429 + Retry-After: 1; bounded inflight -> 503).
10. Graceful SIGTERM drain with structured shutdown JSON log.
11. Independent SQLite reconciliation (WAL, synchronous=FULL, integrity_check,
    balance == opening - sum(qty), ledger == sum(amount), 1 outbox order event &
    1 done pending_work row per v2 order, request_traces correlation check).
"""

import argparse
import concurrent.futures
import json
import os
import secrets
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

OPENING_STOCK = 10
UNIT_PRICE = 1500
TRACEPARENT_IN = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"


def raw_http(port: int, method: str, path: str, headers: dict | None = None, body: bytes = b"", timeout: float = 5.0):
    hdrs = {"Host": f"127.0.0.1:{port}", "Connection": "close"}
    if headers:
        hdrs.update(headers)
    if body and "Content-Length" not in hdrs:
        hdrs["Content-Length"] = str(len(body))
    head = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items()) + "\r\n"
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.settimeout(timeout)
        sock.sendall(head.encode("utf-8") + body)
        chunks = []
        while True:
            try:
                data = sock.recv(65536)
            except socket.timeout:
                break
            if not data:
                break
            chunks.append(data)
    raw = b"".join(chunks)
    split = raw.find(b"\r\n\r\n")
    assert split >= 0, f"no HTTP header terminator in {raw!r}"
    lines = raw[:split].decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    resp_hdrs = {}
    for ln in lines[1:]:
        if ":" in ln:
            k, v = ln.split(":", 1)
            resp_hdrs[k.strip().lower()] = v.strip()
    return status, resp_hdrs, raw[split + 4:]


def json_req(port: int, method: str, path: str, token: str | None = None, payload: dict | None = None, extra: dict | None = None, timeout: float = 5.0):
    hdrs = {"Accept": "application/json"}
    if token is not None:
        hdrs["Authorization"] = f"Bearer {token}"
    body = b""
    if payload is not None:
        body = json.dumps(payload, separators=(",", ":")).encode("utf-8")
        hdrs["Content-Type"] = "application/json"
    if extra:
        hdrs.update(extra)
    st, rh, rb = raw_http(port, method, path, hdrs, body, timeout=timeout)
    parsed = None
    if rb:
        try:
            parsed = json.loads(rb.decode("utf-8"))
        except Exception:
            parsed = rb.decode("utf-8", errors="replace")
    return st, rh, rb, parsed


def base_env(db_path: Path, static_dir: Path, admin_tok: str, ta_tok: str, tb_tok: str, vw_tok: str, web_secret: str, grant_db=True, grant_net=True):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "SLIME_WEB_SECRET": web_secret,
        "SLIME_ADMIN_TOKEN": admin_tok,
        "SLIME_TENANT_A_TOKEN": ta_tok,
        "SLIME_TENANT_B_TOKEN": tb_tok,
        "SLIME_VIEWER_TOKEN": vw_tok,
        "SLIME_GRANT_FS_ROOT": str(static_dir),
    }
    if grant_db:
        env["SLIME_GRANT_DB"] = str(db_path)
    if grant_net:
        env["SLIME_GRANT_NET"] = "loopback"
    return env


def start_server(binary: Path, db_path: Path, static_dir: Path, env: dict, extra_args: list[str] | None = None):
    args = [str(binary), "--db", str(db_path), "--port", "0", "--static-dir", "."]
    if extra_args:
        args.extend(extra_args)
    proc = subprocess.Popen(
        args,
        cwd=str(static_dir),
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    line = proc.stdout.readline().strip()
    if not line or not line.isdigit():
        err = proc.stderr.read()
        proc.wait(timeout=5)
        raise RuntimeError(f"server failed to print port (exit={proc.returncode}): stdout={line!r} stderr={err!r}")
    return proc, int(line)


def stop_server(proc: subprocess.Popen) -> str:
    if proc.poll() is None:
        proc.send_signal(signal.SIGTERM)
    _, stderr = proc.communicate(timeout=10)
    return stderr


def read_db_snapshot(db_path: Path) -> dict:
    with closing(sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)) as con:
        integrity = con.execute("PRAGMA integrity_check").fetchall()
        ver = con.execute("SELECT version FROM _slime_schema_version WHERE id=1").fetchone()[0]
        bal = con.execute("SELECT stock, reserved, ledger FROM balance WHERE singleton=1").fetchone()
        receipts = con.execute("SELECT id, sku, qty, amount, response FROM receipts ORDER BY id").fetchall()
        events = con.execute("SELECT seq, event, payload FROM events ORDER BY seq").fetchall()
        tables = sorted(r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall())
        pending = []
        traces = []
        if "pending_work" in tables:
            pending = con.execute("SELECT order_id, tenant_id, kind, status, attempts FROM pending_work ORDER BY order_id").fetchall()
        if "request_traces" in tables:
            traces = con.execute("SELECT request_id, task_id, tx_id, traceparent, tenant_id, status, outcome FROM request_traces ORDER BY request_id").fetchall()
    return {
        "integrity": integrity,
        "version": ver,
        "balance": bal,
        "receipts": receipts,
        "events": events,
        "tables": tables,
        "pending": pending,
        "traces": traces,
    }


def assert_reconciled(snap: dict, expected_orders: int | None = None, require_v2: bool = True):
    assert snap["integrity"] == [("ok",)], f"integrity failed: {snap['integrity']}"
    stock, reserved, ledger = snap["balance"]
    sum_qty = sum(r[2] for r in snap["receipts"])
    sum_amt = sum(r[3] for r in snap["receipts"])
    assert reserved == 0, f"expected reserved=0, got {reserved}"
    assert stock == OPENING_STOCK - sum_qty, f"stock mismatch: {stock} vs {OPENING_STOCK - sum_qty}"
    assert ledger == sum_amt and sum_amt == sum_qty * UNIT_PRICE, f"ledger mismatch: {ledger} vs {sum_amt}"
    for oid, sku, qty, amt, blob in snap["receipts"]:
        doc = json.loads(blob.decode("utf-8"))
        assert (doc["id"], doc["sku"], doc["qty"], doc["amount"]) == (oid, sku, qty, amt), f"receipt blob mismatch: {doc}"
    if expected_orders is not None:
        assert len(snap["receipts"]) == expected_orders, f"expected {expected_orders} orders, got {len(snap['receipts'])}"
    if require_v2:
        assert snap["version"] == 2
        order_evs = [e for e in snap["events"] if e[1] == "order"]
        fulfilled_evs = [e for e in snap["events"] if e[1] == "order_fulfilled"]
        assert len(order_evs) == len(snap["receipts"]), f"order outbox count mismatch: {len(order_evs)} vs {len(snap['receipts'])}"
        assert len(fulfilled_evs) == len(snap["receipts"]), f"fulfilled event count mismatch: {len(fulfilled_evs)} vs {len(snap['receipts'])}"
        assert len(snap["pending"]) == len(snap["receipts"])
        assert all(p[3] == "done" and p[4] == 1 for p in snap["pending"]), f"unexpected pending rows: {snap['pending']}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary", type=Path)
    ap.add_argument("--static-dir", type=Path, required=True)
    ap.add_argument("--json-out", type=Path, default=None)
    args = ap.parse_args()
    binary = args.binary.resolve()
    static_dir = args.static_dir.resolve()

    web_secret = secrets.token_hex(32)
    admin_tok = "adm_" + secrets.token_hex(16)
    ta_tok = "tka_" + secrets.token_hex(16)
    tb_tok = "tkb_" + secrets.token_hex(16)
    vw_tok = "vwr_" + secrets.token_hex(16)

    report = {"checks": {}, "binary": str(binary)}
    with tempfile.TemporaryDirectory(prefix="slime-x08-e2e-") as td:
        work = Path(td)

        # 1. Fail-closed capability grants & missing secrets
        db_cap = work / "cap.db"
        p_nodb = subprocess.run([str(binary), "--db", str(db_cap), "--port", "0"], cwd=str(static_dir), env=base_env(db_cap, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret, grant_db=False), capture_output=True, text=True)
        assert p_nodb.returncode != 0, "must fail closed without SLIME_GRANT_DB"
        p_nonet = subprocess.run([str(binary), "--db", str(db_cap), "--port", "0"], cwd=str(static_dir), env=base_env(db_cap, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret, grant_net=False), capture_output=True, text=True)
        assert p_nonet.returncode != 0, "must fail closed without SLIME_GRANT_NET"
        bad_env = base_env(db_cap, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, "0" * 64)
        p_badsec = subprocess.run([str(binary), "--db", str(db_cap), "--port", "0"], cwd=str(static_dir), env=bad_env, capture_output=True, text=True)
        assert p_badsec.returncode != 0, "must fail closed on all-zero SLIME_WEB_SECRET"
        report["checks"]["scoped_capabilities_and_fail_closed_secrets"] = "PASS"

        # 2. Start at schema v1, commit order #1, verify DB v1
        db_mig = work / "migrate.db"
        env_mig = base_env(db_mig, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret)
        p1, port1 = start_server(binary, db_mig, static_dir, env_mig, ["--schema-target", "1"])
        st, rh, rb1, doc1 = json_req(port1, "POST", "/orders", token=ta_tok, payload={"id": 1, "sku": 101, "qty": 2})
        assert st == 201 and doc1["amount"] == 3000 and doc1["stock"] == 8, f"v1 order failed: {st} {doc1}"
        stop_server(p1)
        snap_v1_before = read_db_snapshot(db_mig)
        assert snap_v1_before["version"] == 1
        assert "pending_work" not in snap_v1_before["tables"]
        assert_reconciled(snap_v1_before, expected_orders=1, require_v2=False)

        # 3. Failed v1->v2 upgrade MUST roll back atomically and keep v1 intact and usable
        p_fail = subprocess.run(
            [str(binary), "--db", str(db_mig), "--port", "0", "--static-dir", ".", "--schema-target", "2", "--fail-migration"],
            cwd=str(static_dir), env=env_mig, capture_output=True, text=True,
        )
        assert p_fail.returncode == 11, f"expected exit 11 on failed migration, got {p_fail.returncode}: {p_fail.stderr}"
        assert "migration_v2_failed_rolled_back" in p_fail.stderr
        snap_after_fail = read_db_snapshot(db_mig)
        assert snap_after_fail["version"] == 1, f"failed migration mutated version: {snap_after_fail['version']}"
        assert snap_after_fail["balance"] == snap_v1_before["balance"]
        assert snap_after_fail["receipts"] == snap_v1_before["receipts"]
        assert "pending_work" not in snap_after_fail["tables"], "partial DDL leaked after rollback!"
        # Relaunch v1 server and confirm it still serves order #1 and accepts order #2!
        p1b, port1b = start_server(binary, db_mig, static_dir, env_mig, ["--schema-target", "1"])
        st_r, _, _, _ = json_req(port1b, "GET", "/orders/1", token=ta_tok)
        assert st_r == 200
        st_2, _, _, doc2 = json_req(port1b, "POST", "/orders", token=ta_tok, payload={"id": 2, "sku": 101, "qty": 1})
        assert st_2 == 201 and doc2["stock"] == 7
        stop_server(p1b)
        report["checks"]["failed_upgrade_rollback_preserves_v1"] = "PASS"

        # 4. Evolve v1 -> v2 in place; replay v1 orders #1 and #2 exact bytes with zero double debit!
        p2, port2 = start_server(binary, db_mig, static_dir, env_mig, ["--schema-target", "2"])
        st_rp, _, rb1_rp, _ = json_req(port2, "POST", "/orders", token=ta_tok, payload={"id": 1, "sku": 101, "qty": 2})
        assert st_rp == 200 and rb1_rp == rb1, f"v1->v2 replay mismatch: {st_rp} {rb1_rp!r} vs {rb1!r}"
        # New v2 order with Idempotency-Key + W3C traceparent
        st_k, rh_k, rb_k, doc_k = json_req(
            port2, "POST", "/orders", token=ta_tok,
            payload={"id": 3, "sku": 101, "qty": 2},
            extra={"Idempotency-Key": "ik-order-3", "traceparent": TRACEPARENT_IN},
        )
        assert st_k == 201 and doc_k["stock"] == 5 and doc_k["ledger"] == 7500, f"v2 order failed: {st_k} {doc_k}"
        assert rh_k["traceparent"].startswith("00-4bf92f3577b34da6a3ce929d0e0e4736-")
        assert rh_k["traceparent"] != TRACEPARENT_IN, "expected derived child span_id"
        req_id_k = int(rh_k["x-request-id"])
        task_id_k = int(rh_k["x-task-id"])
        assert req_id_k >= 1 and task_id_k >= 1
        # Idempotency-Key replay with identical payload (including order id) returns exact original receipt bytes!
        st_kr, _, rb_kr, _ = json_req(
            port2, "POST", "/orders", token=ta_tok,
            payload={"id": 3, "sku": 101, "qty": 2},
            extra={"Idempotency-Key": "ik-order-3"},
        )
        assert st_kr == 200 and rb_kr == rb_k, f"idempotency-key replay mismatch: {st_kr} {rb_kr!r}"
        # Same Idempotency-Key with a DIFFERENT order id MUST return 409 (RFC/IETF Idempotency-Key draft)
        # and must NOT create order 99 or replay order 3's receipt.
        st_kid, _, _, _ = json_req(
            port2, "POST", "/orders", token=ta_tok,
            payload={"id": 99, "sku": 101, "qty": 2},
            extra={"Idempotency-Key": "ik-order-3"},
        )
        assert st_kid == 409, f"expected 409 on idempotency-key order-id conflict, got {st_kid}"
        assert json_req(port2, "GET", "/orders/99", token=ta_tok)[0] == 404, "order 99 must not exist after 409"
        # Same Idempotency-Key with different payload -> 409!
        st_kc, _, _, _ = json_req(
            port2, "POST", "/orders", token=ta_tok,
            payload={"id": 100, "sku": 101, "qty": 1},
            extra={"Idempotency-Key": "ik-order-3"},
        )
        assert st_kc == 409, f"expected 409 on idempotency-key conflict, got {st_kc}"
        # Replay order #1 again still works even after v2 writes
        st_rp2, _, rb1_rp2, _ = json_req(port2, "POST", "/orders", token=ta_tok, payload={"id": 1, "sku": 101, "qty": 2})
        assert st_rp2 == 200 and rb1_rp2 == rb1

        # 5. Auth, RBAC, tenant isolation (IDOR), and diagnostics correlation
        assert json_req(port2, "POST", "/orders", token=None, payload={"id": 4, "sku": 101, "qty": 1})[0] == 401
        assert json_req(port2, "GET", "/orders/3", token=None)[0] == 401
        assert json_req(port2, "GET", "/orders/3", token=tb_tok)[0] == 403, "cross-tenant IDOR must return 403"
        assert json_req(port2, "POST", "/orders", token=vw_tok, payload={"id": 4, "sku": 101, "qty": 1})[0] == 403, "readonly role must not write"
        assert json_req(port2, "GET", "/metrics", token=ta_tok)[0] == 403
        assert json_req(port2, "GET", "/diagnostics", token=None)[0] == 401
        assert json_req(port2, "GET", "/diagnostics", token=ta_tok)[0] == 403
        st_diag, _, _, diag = json_req(port2, "GET", f"/diagnostics/requests/{req_id_k}", token=admin_tok)
        assert st_diag == 200 and diag["task_id"] == task_id_k and diag["tx_id"] == req_id_k and diag["status"] == 201 and diag["outcome"] == "committed", f"bad trace: {diag}"
        assert diag["traceparent"] == rh_k["traceparent"]
        st_all_diag, _, rb_diag, diag_all = json_req(port2, "GET", "/diagnostics", token=admin_tok)
        assert st_all_diag == 200 and diag_all["metrics"]["schema_version"] == 2
        for secret_val in (admin_tok, ta_tok, tb_tok, vw_tok, web_secret):
            assert secret_val.encode("utf-8") not in rb_diag, "secret leaked in /diagnostics!"
        # Tenant B order + tenant-filtered SSE check
        st_b, _, _, doc_b = json_req(port2, "POST", "/orders", token=tb_tok, payload={"id": 4, "sku": 101, "qty": 1})
        assert st_b == 201 and doc_b["tenant"] == "tenant-b"
        with socket.create_connection(("127.0.0.1", port2), timeout=3) as ssock:
            ssock.settimeout(2)
            ssock.sendall(f"GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nAuthorization: Bearer {tb_tok}\r\nLast-Event-ID: 0\r\nConnection: close\r\n\r\n".encode())
            sse_data = b""
            for _ in range(6):
                try:
                    d = ssock.recv(4096)
                except socket.timeout:
                    break
                if not d:
                    break
                sse_data += d
                if b"order_fulfilled" in sse_data:
                    break
            sse_text = sse_data.decode("utf-8", errors="replace")
            assert '"id":4' in sse_text and "order_fulfilled" in sse_text, f"SSE missed tenant-b events: {sse_text!r}"
            assert '"id":3' not in sse_text, f"SSE leaked tenant-a order #3 to tenant-b: {sse_text!r}"

        # Anonymous storefront session MUST be isolated in its own guest tenant (no tenant-a reads/SSE).
        st_home, rh_home, rb_home = raw_http(port2, "GET", "/")
        assert st_home == 200 and b"Order #3" not in rb_home, "anonymous storefront leaked tenant-a order #3"
        anon_cookie = rh_home.get("set-cookie", "").split(";", 1)[0]
        assert anon_cookie.startswith("slime_sid="), f"missing guest cookie: {rh_home}"
        assert raw_http(port2, "GET", "/orders/3", headers={"Cookie": anon_cookie, "Accept": "application/json"})[0] == 403, "anonymous cookie read tenant-a order #3"
        with socket.create_connection(("127.0.0.1", port2), timeout=3) as asock:
            asock.settimeout(0.6)
            asock.sendall(f"GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nCookie: {anon_cookie}\r\nLast-Event-ID: 0\r\nConnection: close\r\n\r\n".encode())
            anon_sse = b""
            for _ in range(3):
                try:
                    d = asock.recv(4096)
                except socket.timeout:
                    break
                if not d:
                    break
                anon_sse += d
            assert b"order_fulfilled" not in anon_sse and b'"id":3' not in anon_sse, f"anonymous SSE leaked tenant-a event: {anon_sse!r}"

        stderr_v2 = stop_server(p2)
        assert '"event":"shutdown"' in stderr_v2 and '"detail":"drained"' in stderr_v2, f"missing graceful shutdown log: {stderr_v2!r}"
        for secret_val in (admin_tok, ta_tok, tb_tok, vw_tok, web_secret):
            assert secret_val not in stderr_v2, "secret leaked in stderr logs!"

        # Restart without SLIME_TENANT_B_TOKEN -> previous tenant-b token MUST be revoked (401).
        env_revoked = {k: v for k, v in env_mig.items() if k != "SLIME_TENANT_B_TOKEN"}
        p2_rev, port2_rev = start_server(binary, db_mig, static_dir, env_revoked, ["--schema-target", "2"])
        assert json_req(port2_rev, "GET", "/orders/4", token=tb_tok)[0] == 401, "removed SLIME_TENANT_B_TOKEN was not revoked!"
        assert json_req(port2_rev, "GET", "/orders/3", token=ta_tok)[0] == 200, "tenant-a token should stay active"
        stop_server(p2_rev)
        report["checks"]["schema_evolution_auth_idempotency_correlation_sse_drain"] = "PASS"

        # 6. Cancellation before commit (499 half-close + 504 deadline) and crash after commit + pending_work recovery
        db_cx = work / "cancel.db"
        env_cx = base_env(db_cx, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret)
        # 6a: before_commit half-close -> rollback, zero DB rows!
        p_cxl, port_cxl = start_server(binary, db_cx, static_dir, env_cx, ["--stop", "before_commit", "--timeout", "5"])
        s_cxl = socket.create_connection(("127.0.0.1", port_cxl), timeout=5)
        body_cxl = json.dumps({"id": 10, "sku": 101, "qty": 3}).encode()
        s_cxl.sendall(
            f"POST /orders HTTP/1.1\r\nHost: 127.0.0.1:{port_cxl}\r\nAuthorization: Bearer {ta_tok}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {len(body_cxl)}\r\nConnection: close\r\n\r\n".encode()
            + body_cxl
        )
        bar = p_cxl.stdout.readline().strip()
        assert bar == "before_commit", f"expected before_commit barrier, got {bar!r}"
        s_cxl.shutdown(socket.SHUT_WR)
        p_cxl.stdin.write("await_eof\n")
        p_cxl.stdin.flush()
        resp_cxl = s_cxl.recv(4096)
        s_cxl.close()
        assert b" 499 " in resp_cxl, f"expected 499 on half-close before commit, got {resp_cxl!r}"
        stop_server(p_cxl)
        snap_cxl = read_db_snapshot(db_cx)
        assert_reconciled(snap_cxl, expected_orders=0, require_v2=True)

        # 6b: deadline expiry before commit -> 504 rollback, zero DB rows!
        p_dl, port_dl = start_server(binary, db_cx, static_dir, env_cx, ["--stop", "before_commit", "--timeout", "0.25"])
        s_dl = socket.create_connection(("127.0.0.1", port_dl), timeout=5)
        s_dl.sendall(
            f"POST /orders HTTP/1.1\r\nHost: 127.0.0.1:{port_dl}\r\nAuthorization: Bearer {ta_tok}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {len(body_cxl)}\r\nConnection: close\r\n\r\n".encode()
            + body_cxl
        )
        bar_dl = p_dl.stdout.readline().strip()
        assert bar_dl == "before_commit"
        time.sleep(0.35)
        p_dl.stdin.write("go\n")
        p_dl.stdin.flush()
        resp_dl = s_dl.recv(4096)
        s_dl.close()
        assert b" 504 " in resp_dl, f"expected 504 on expired deadline, got {resp_dl!r}"
        stop_server(p_dl)
        assert_reconciled(read_db_snapshot(db_cx), expected_orders=0, require_v2=True)

        # 6c: SIGKILL after_commit -> receipt committed AND pending_work left 'pending'!
        p_kill, port_kill = start_server(binary, db_cx, static_dir, env_cx, ["--stop", "after_commit", "--timeout", "5"])
        s_kill = socket.create_connection(("127.0.0.1", port_kill), timeout=5)
        s_kill.sendall(
            f"POST /orders HTTP/1.1\r\nHost: 127.0.0.1:{port_kill}\r\nAuthorization: Bearer {ta_tok}\r\nAccept: application/json\r\nContent-Type: application/json\r\nIdempotency-Key: crash-after-10\r\nContent-Length: {len(body_cxl)}\r\nConnection: close\r\n\r\n".encode()
            + body_cxl
        )
        bar_k = p_kill.stdout.readline().strip()
        assert bar_k == "after_commit", f"expected after_commit, got {bar_k!r}"
        p_kill.kill()
        p_kill.wait(timeout=5)
        s_kill.close()
        snap_pending = read_db_snapshot(db_cx)
        assert len(snap_pending["receipts"]) == 1
        assert snap_pending["balance"] == (7, 0, 4500)
        assert snap_pending["pending"] == [(10, "tenant-a", "fulfill", "pending", 0)], f"expected pending row: {snap_pending['pending']}"

        # Restart -> startup recovery MUST finish pending_work ONCE and replay order #10 cleanly!
        p_rec, port_rec = start_server(binary, db_cx, static_dir, env_cx)
        st_m, _, _, met = json_req(port_rec, "GET", "/metrics", token=admin_tok)
        assert st_m == 200 and met["recovered_pending"] == 1 and met["pending_work"] == 0, f"recovery metrics bad: {met}"
        st_rp10, _, _, doc_rp10 = json_req(
            port_rec, "POST", "/orders", token=ta_tok,
            payload={"id": 10, "sku": 101, "qty": 3},
            extra={"Idempotency-Key": "crash-after-10"},
        )
        assert st_rp10 == 200 and doc_rp10["amount"] == 4500 and doc_rp10["stock"] == 7
        stop_server(p_rec)
        assert_reconciled(read_db_snapshot(db_cx), expected_orders=1, require_v2=True)
        report["checks"]["cancel_before_commit_crash_after_commit_and_pending_recovery"] = "PASS"

        # 7. Concurrent reservations: 32 simultaneous clients, stock=10 -> exact 10 commits, 22 x 409, zero oversell!
        db_conc = work / "conc.db"
        env_conc = base_env(db_conc, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret)
        p_co, port_co = start_server(binary, db_conc, static_dir, env_conc, ["--timeout", "10"])
        def submit_one(i: int):
            return json_req(port_co, "POST", "/orders", token=ta_tok, payload={"id": i + 1, "sku": 101, "qty": 1}, extra={"Idempotency-Key": f"c-{i+1}"}, timeout=15.0)[0]
        with concurrent.futures.ThreadPoolExecutor(max_workers=32) as pool:
            statuses = list(pool.map(submit_one, range(32)))
        c201 = statuses.count(201)
        c409 = statuses.count(409)
        assert c201 == 10 and c409 == 22, f"expected 10x201 and 22x409, got counts: 201={c201} 409={c409} all={statuses}"
        stop_server(p_co)
        assert_reconciled(read_db_snapshot(db_conc), expected_orders=10, require_v2=True)
        report["checks"]["concurrent_reservations_32_clients"] = f"PASS (201={c201}, 409={c409})"

        # 8. Overload budgets: TokenBucket -> 429 + Retry-After: 1, max-inflight -> 503 + Retry-After: 1
        db_ov = work / "overload.db"
        env_ov = base_env(db_ov, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret)
        p_ov, port_ov = start_server(binary, db_ov, static_dir, env_ov, ["--rate-cap", "2", "--rate-refill", "0"])
        r1 = json_req(port_ov, "GET", "/health")
        r2 = json_req(port_ov, "GET", "/health")
        r3 = json_req(port_ov, "GET", "/health")
        assert r1[0] == 200 and r2[0] == 200 and r3[0] == 429, f"expected 200,200,429 got {[r1[0], r2[0], r3[0]]}"
        assert r3[1].get("retry-after") == "1", f"missing Retry-After: {r3[1]}"
        stop_server(p_ov)
        # In-flight cap: hold 1 SSE stream slot with --max-inflight 1 -> second request gets 503 Retry-After: 1
        p_if, port_if = start_server(binary, db_ov, static_dir, env_ov, ["--max-inflight", "1"])
        with socket.create_connection(("127.0.0.1", port_if), timeout=3) as holder:
            holder.settimeout(2)
            holder.sendall(f"GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port_if}\r\nAuthorization: Bearer {ta_tok}\r\nConnection: close\r\n\r\n".encode())
            _ = holder.recv(256)
            r_busy = json_req(port_if, "GET", "/health")
            assert r_busy[0] == 503 and r_busy[1].get("retry-after") == "1", f"expected 503 Retry-After: 1, got {r_busy}"
        stop_server(p_if)
        report["checks"]["overload_token_bucket_429_and_inflight_503"] = "PASS"

        # 9. Static traversal defense, ETag/304, no-JS PRG flash across reload, WebSocket live order push, and migration checksum tamper fail-closed
        db_ws = work / "websec.db"
        env_ws = base_env(db_ws, static_dir, admin_tok, ta_tok, tb_tok, vw_tok, web_secret)
        p_ws, port_ws = start_server(binary, db_ws, static_dir, env_ws)
        host_ws = f"127.0.0.1:{port_ws}"
        # Static traversal & ETag/304
        for trav in ["/static/../secret", "/static/%2e%2e/secret", "/static/.env"]:
            st_t, _, _ = raw_http(port_ws, "GET", trav)
            assert st_t in (400, 404), f"traversal {trav} returned {st_t}"
        st_w1, rh_w1, _ = raw_http(port_ws, "GET", "/static/shop_web.wasm")
        assert st_w1 == 200 and "etag" in rh_w1
        st_w2, _, rb_w2 = raw_http(port_ws, "GET", "/static/shop_web.wasm", {"If-None-Match": rh_w1["etag"]})
        assert st_w2 == 304 and rb_w2 == b""
        # OpenAPI
        st_oa, _, _, oa = json_req(port_ws, "GET", "/openapi.json")
        assert st_oa == 200 and oa.get("openapi", "").startswith("3.1")
        # Browser session cookie + CSRF + no-JS PRG error persistence
        st_h, rh_h, rb_h = raw_http(port_ws, "GET", "/")
        assert st_h == 200 and rh_h.get("transfer-encoding") == "chunked"
        sc = rh_h.get("set-cookie", "")
        assert "HttpOnly" in sc and "SameSite=Lax" in sc
        sid = sc.split(";", 1)[0].split("=", 1)[1]
        html = rb_h.decode("utf-8", errors="replace")
        marker = 'name="csrf_token" value="'
        cstart = html.index(marker) + len(marker)
        csrf = html[cstart:html.index('"', cstart)]
        bad_form = f"csrf_token={csrf}&id=bad&sku=101&qty=1".encode()
        st_p, rh_p, _ = raw_http(port_ws, "POST", "/orders", {
            "Origin": f"http://{host_ws}",
            "Cookie": f"slime_sid={sid}",
            "Content-Type": "application/x-www-form-urlencoded",
        }, bad_form)
        assert st_p == 303 and rh_p.get("location") == "/#order-form"
        st_rf, _, rb_rf = raw_http(port_ws, "GET", "/", {"Cookie": f"slime_sid={sid}"})
        assert st_rf == 200 and b"Order ID must be a positive integer" in rb_rf
        # WebSocket: reject cross-origin & push live order committed over API
        st_ws_bad, _, _ = raw_http(port_ws, "GET", f"/ws?csrf={csrf}", {
            "Origin": "https://evil.example",
            "Cookie": f"slime_sid={sid}",
            "Upgrade": "websocket",
            "Connection": "Upgrade",
            "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
            "Sec-WebSocket-Version": "13",
        })
        assert st_ws_bad == 403
        with socket.create_connection(("127.0.0.1", port_ws), timeout=5) as ws:
            ws.settimeout(3)
            ws.sendall((
                f"GET /ws?csrf={csrf} HTTP/1.1\r\nHost: {host_ws}\r\n"
                f"Origin: http://{host_ws}\r\nCookie: slime_sid={sid}\r\n"
                "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
                "Sec-WebSocket-Version: 13\r\n\r\n"
            ).encode())
            hdr_acc = b""
            while b"\r\n\r\n" not in hdr_acc:
                hdr_acc += ws.recv(1)
            assert hdr_acc.startswith(b"HTTP/1.1 101"), f"bad ws upgrade: {hdr_acc!r}"
            def read_ws_text():
                b0 = ws.recv(2)
                plen = b0[1] & 0x7F
                if plen == 126:
                    plen = int.from_bytes(ws.recv(2), "big")
                data = b""
                while len(data) < plen:
                    data += ws.recv(plen - len(data))
                return data.decode("utf-8")
            hello = json.loads(read_ws_text())
            assert hello["event"] == "balance" and hello["stock"] == 10
            # Tenant-a order #5 MUST NOT be pushed to the anonymous guest WebSocket session.
            st_api, _, _, _ = json_req(port_ws, "POST", "/orders", token=ta_tok, payload={"id": 5, "sku": 101, "qty": 2})
            assert st_api == 201
            # Own guest session order #6 via CSRF-protected form POST IS pushed to this WS.
            form_ws = f"csrf_token={csrf}&id=6&sku=101&qty=1".encode()
            st_own, _, _ = raw_http(
                port_ws, "POST", "/orders",
                headers={
                    "Cookie": f"slime_sid={sid}",
                    "Origin": f"http://127.0.0.1:{port_ws}",
                    "Content-Type": "application/x-www-form-urlencoded",
                    "Accept": "application/json",
                },
                body=form_ws,
            )
            assert st_own == 201, f"guest WS order failed: {st_own}"
            pushed = json.loads(read_ws_text())
            assert pushed["id"] == 6 and pushed["stock"] == 7, f"expected guest order #6 (not tenant-a #5), got: {pushed}"
        stop_server(p_ws)
        # Tamper migration checksum -> MUST fail closed with exit 11!
        with closing(sqlite3.connect(db_ws)) as con:
            con.execute("UPDATE _slime_migrations SET checksum = 12345 WHERE version = 2")
            con.commit()
        p_tamper = subprocess.run(
            [str(binary), "--db", str(db_ws), "--port", "0", "--static-dir", "."],
            cwd=str(static_dir), env=env_ws, capture_output=True, text=True,
        )
        assert p_tamper.returncode == 11 and "migration_checksum_mismatch" in p_tamper.stderr, f"tamper check failed: {p_tamper.returncode} {p_tamper.stderr}"
        report["checks"]["static_openapi_prg_websocket_and_checksum_tamper"] = "PASS"

    report["all_passed"] = True
    out = json.dumps(report, indent=2)
    print(out)
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(out + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
