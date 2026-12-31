#!/usr/bin/env python3
"""Blind adversarial review tests for X08 shop_product (reviewer helium-cedar).

Written before reading the author's verifiers. Each case states the contract it
expects; a failure is a product defect, not a test tolerance to relax.

Usage:
  python3 -B apps/slime_shop/product/tests/review_cedar_adversarial.py <shop_product> [-k NAME]
"""
import argparse
import concurrent.futures
import http.client
import json
import os
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

PRICE = 1500
OPENING_STOCK = 10
ADMIN = "op-" + secrets.token_hex(16)
TOK_A = "ta-" + secrets.token_hex(16)
TOK_B = "tb-" + secrets.token_hex(16)
VIEWER = "vw-" + secrets.token_hex(16)
SECRET = secrets.token_hex(32).replace("0", "1")


class Server:
    def __init__(self, binary, workdir, *, tokens=None, extra=()):
        self.binary = binary
        self.workdir = workdir
        self.db = os.path.join(workdir, "shop.db")
        self.static = os.path.join(workdir, "static")
        os.makedirs(self.static, exist_ok=True)
        tokens = {"A": TOK_A, "B": TOK_B, "V": VIEWER} if tokens is None else tokens
        env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
        env.update(
            SLIME_GRANT_NET="loopback",
            SLIME_GRANT_DB=self.db,
            SLIME_GRANT_FS_ROOT=self.static,
            SLIME_WEB_SECRET=SECRET,
            SLIME_ADMIN_TOKEN=ADMIN,
        )
        if tokens.get("A"):
            env["SLIME_TENANT_A_TOKEN"] = tokens["A"]
        if tokens.get("B"):
            env["SLIME_TENANT_B_TOKEN"] = tokens["B"]
        if tokens.get("V"):
            env["SLIME_VIEWER_TOKEN"] = tokens["V"]
        cmd = [binary, "--db", self.db, "--port", "0", "--static-dir", ".", "--timeout", "5", *extra]
        self.proc = subprocess.Popen(cmd, cwd=workdir, env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        line = self.proc.stdout.readline().strip()
        if not line.isdigit():
            err = self.proc.stderr.read() if self.proc.poll() is not None else ""
            raise RuntimeError(f"server did not report a port: {line!r} {err[-2000:]}")
        self.port = int(line)

    def request(self, method, path, body=None, headers=None, timeout=10):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        hdrs = {"Host": f"127.0.0.1:{self.port}"}
        hdrs.update(headers or {})
        data = body.encode() if isinstance(body, str) else body
        conn.request(method, path, body=data, headers=hdrs)
        resp = conn.getresponse()
        payload = resp.read()
        out = (resp.status, {k.lower(): v for k, v in resp.getheaders()}, payload)
        conn.close()
        return out

    def order(self, token, oid, qty, *, sku=101, key=None):
        hdrs = {"Content-Type": "application/json", "Accept": "application/json",
                "Authorization": f"Bearer {token}"}
        if key is not None:
            hdrs["Idempotency-Key"] = key
        return self.request("POST", "/orders", json.dumps({"id": oid, "sku": sku, "qty": qty}), hdrs)

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(5)


def db_rows(path, sql, args=()):
    with sqlite3.connect(f"file:{path}?mode=ro", uri=True) as c:
        return c.execute(sql, args).fetchall()


def anonymous_cookie(srv):
    st, hdrs, _ = srv.request("GET", "/")
    assert st == 200, f"storefront GET / returned {st}"
    cookie = hdrs.get("set-cookie", "")
    return cookie.split(";", 1)[0] if cookie else ""


# ---------- cases ----------

def case_idempotency_key_reuse_with_different_order_id_conflicts(binary, tmp):
    """Reusing an Idempotency-Key with a different order id is a different request: 409, never another order's receipt."""
    srv = Server(binary, tmp)
    try:
        st1, _, b1 = srv.order(TOK_A, 500, 1, key="cedar-key-1")
        assert st1 == 201, f"first order {st1} {b1!r}"
        st2, _, b2 = srv.order(TOK_A, 501, 1, key="cedar-key-1")
        receipt_ids = [r[0] for r in db_rows(srv.db, "SELECT id FROM receipts ORDER BY id")]
        assert st2 == 409, (
            f"key reused for order 501 returned {st2} body={b2!r}; receipts in DB={receipt_ids} "
            "(client is told order 501 succeeded, but no order 501 exists)"
        )
    finally:
        srv.stop()


def case_anonymous_session_cannot_read_bearer_tenant_orders(binary, tmp):
    """An unauthenticated visitor's storefront cookie must not authorize reading tenant-a's bearer-placed orders."""
    srv = Server(binary, tmp)
    try:
        st, _, body = srv.order(TOK_A, 700, 2)
        assert st == 201, f"tenant-a order {st} {body!r}"
        cookie = anonymous_cookie(srv)
        assert cookie, "storefront issued no session cookie"
        st_read, _, b_read = srv.request("GET", "/orders/700", headers={"Cookie": cookie, "Accept": "application/json"})
        assert st_read in (401, 403, 404), (
            f"anonymous storefront cookie read tenant-a order 700: {st_read} {b_read[:200]!r}"
        )
        st_home, _, home = srv.request("GET", "/", headers={"Cookie": cookie})
        assert b"/orders/700" not in home, "anonymous storefront page lists tenant-a order 700"
    finally:
        srv.stop()


def case_removed_token_is_revoked_after_restart(binary, tmp):
    """Credentials come from the environment; restarting without a token must revoke it."""
    srv = Server(binary, tmp)
    try:
        st, _, _ = srv.order(TOK_B, 800, 1)
        assert st == 201, f"tenant-b baseline order {st}"
    finally:
        srv.stop()
    srv2 = Server(binary, tmp, tokens={"A": TOK_A, "B": "", "V": VIEWER})
    try:
        st2, _, b2 = srv2.request("GET", "/orders/800", headers={"Authorization": f"Bearer {TOK_B}", "Accept": "application/json"})
        assert st2 == 401, f"tenant-b token removed from environment still authenticates after restart: {st2} {b2[:200]!r}"
    finally:
        srv2.stop()


def case_controls_idempotency_tenancy_and_validation(binary, tmp):
    """Controls expected to hold: exact replay, payload conflict, cross-tenant id, IDOR, malformed input."""
    srv = Server(binary, tmp)
    try:
        st, _, first = srv.order(TOK_A, 10, 2, key="k-ctl")
        assert st == 201, f"order 10 {st}"
        st, _, again = srv.order(TOK_A, 10, 2, key="k-ctl")
        assert st == 200 and again == first, f"replay {st} not byte-exact"
        st, _, _ = srv.order(TOK_A, 10, 3)
        assert st == 409, f"same id different qty {st}"
        st, _, _ = srv.order(TOK_A, 11, 3, key="k-ctl")
        assert st == 409, f"same key different qty {st}"
        st, _, _ = srv.order(TOK_B, 10, 2)
        assert st == 409, f"tenant-b reusing tenant-a id {st}"
        st, _, _ = srv.request("GET", "/orders/10", headers={"Authorization": f"Bearer {TOK_B}", "Accept": "application/json"})
        assert st == 403, f"tenant-b IDOR {st}"
        st, _, _ = srv.order(VIEWER, 12, 1)
        assert st == 403, f"readonly write {st}"
        st, _, _ = srv.request("GET", "/orders/10", headers={"Accept": "application/json"})
        assert st == 401, f"unauthenticated read {st}"
        bad_bodies = [
            '{"id":13,"sku":101,"qty":1,"qty":5}', '{"id":-1,"sku":101,"qty":1}', '{"id":4294967296,"sku":101,"qty":1}',
            '{"id":14,"sku":101,"qty":0}', '{"id":15,"sku":102,"qty":1}', '{"id":16,"sku":101,"qty":11}',
            '{"id":17,"sku":101,"qty":1,"admin":1}', '{"id":"18","sku":101,"qty":1}', '{"id":19,"sku":101}',
            '{"id":20,"sku":101,"qty":1} trailing', '',
        ]
        for body in bad_bodies:
            st, _, _ = srv.request("POST", "/orders", body, {"Content-Type": "application/json", "Accept": "application/json",
                                                            "Authorization": f"Bearer {TOK_A}"})
            assert 400 <= st < 500, f"malformed order {body!r} returned {st}"
        rows = db_rows(srv.db, "SELECT id, qty, amount FROM receipts ORDER BY id")
        assert rows == [(10, 2, 2 * PRICE)], f"unexpected receipts after rejections: {rows}"
        stock, ledger = db_rows(srv.db, "SELECT stock, ledger FROM balance")[0]
        assert (stock, ledger) == (OPENING_STOCK - 2, 2 * PRICE), f"balance drifted: stock={stock} ledger={ledger}"
    finally:
        srv.stop()


def case_controls_concurrent_reservations_never_oversell(binary, tmp):
    """40 concurrent single-unit orders against 10 units: exactly 10 commits, DB reconciles independently."""
    srv = Server(binary, tmp)
    try:
        def go(i):
            tok = TOK_A if i % 2 == 0 else TOK_B
            for _ in range(20):
                st, _, _ = srv.order(tok, 1000 + i, 1)
                if st not in (429, 503, 504):
                    return st
                time.sleep(0.05)
            return st
        with concurrent.futures.ThreadPoolExecutor(40) as ex:
            statuses = list(ex.map(go, range(40)))
        created = statuses.count(201)
        assert created == OPENING_STOCK, f"created={created} statuses={sorted(statuses)}"
        # 409 inside commit_order_tx or 422 (ERR_QTY_LIMIT) from shared validation once stock reaches 0.
        assert set(statuses) <= {201, 409, 422}, f"unexpected statuses {sorted(set(statuses))}"
        n, qty_sum, amount_sum = db_rows(srv.db, "SELECT COUNT(*), COALESCE(SUM(qty),0), COALESCE(SUM(amount),0) FROM receipts")[0]
        stock, ledger = db_rows(srv.db, "SELECT stock, ledger FROM balance")[0]
        assert (n, qty_sum, amount_sum) == (OPENING_STOCK, OPENING_STOCK, OPENING_STOCK * PRICE)
        assert (stock, ledger) == (0, OPENING_STOCK * PRICE), f"stock={stock} ledger={ledger}"
    finally:
        srv.stop()


def case_controls_static_traversal_blocked(binary, tmp):
    """Static serving stays inside its root under encoded, doubled and absolute traversal forms."""
    srv = Server(binary, tmp)
    try:
        with open(os.path.join(srv.static, "ok.txt"), "w") as f:
            f.write("cedar-ok")
        with open(os.path.join(tmp, "outside-secret.txt"), "w") as f:
            f.write("cedar-outside-secret")
        st, _, body = srv.request("GET", "/static/ok.txt")
        assert st == 200 and body == b"cedar-ok", f"positive static control {st} {body[:80]!r}"
        probes = [
            "/static/../outside-secret.txt", "/static/%2e%2e/outside-secret.txt", "/static/%2E%2E%2Foutside-secret.txt",
            "/static/..%2foutside-secret.txt", "/static/ok.txt/../../outside-secret.txt", "/static//etc/passwd",
            "/static/%2fetc%2fpasswd", "/static/..%5coutside-secret.txt", "/static/%252e%252e/outside-secret.txt",
            "/static/.%2e/outside-secret.txt", "/static/ok.txt%00.wasm",
        ]
        for p in probes:
            st, _, body = srv.request("GET", p)
            assert b"cedar-outside-secret" not in body and b"root:" not in body, f"traversal {p} leaked ({st})"
            assert st in (400, 403, 404), f"traversal {p} returned {st}"
    finally:
        srv.stop()


CASES = [v for k, v in sorted(globals().items()) if k.startswith("case_")]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("-k", default="")
    args = ap.parse_args()
    binary = os.path.abspath(args.binary)
    failed = []
    for case in CASES:
        if args.k and args.k not in case.__name__:
            continue
        tmp = tempfile.mkdtemp(prefix="cedar-x08-")
        try:
            case(binary, tmp)
            print(f"PASS {case.__name__}")
        except Exception as exc:  # report every case, then fail overall
            failed.append(case.__name__)
            print(f"FAIL {case.__name__}: {exc}")
        finally:
            shutil.rmtree(tmp, ignore_errors=True)
    print(json.dumps({"failed": failed, "total": len(CASES)}))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
