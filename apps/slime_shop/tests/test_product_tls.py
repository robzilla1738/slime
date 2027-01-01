#!/usr/bin/env python3
"""Focused live HTTPS/TLS end-to-end test for apps/slime_shop/product (X08)."""

import argparse
import json
import os
import secrets
import signal
import socket
import sqlite3
import ssl
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path


def run_openssl(args: list[str], cwd: Path) -> None:
    res = subprocess.run(
        ["openssl", *args],
        cwd=str(cwd),
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(f"openssl {' '.join(args)} failed: {res.stderr}")


def make_certs(cert_dir: Path) -> dict[str, Path]:
    ca_key = cert_dir / "ca.key"
    ca_crt = cert_dir / "ca.pem"
    wrong_key = cert_dir / "wrong_ca.key"
    wrong_crt = cert_dir / "wrong_ca.pem"
    srv_key = cert_dir / "srv.key"
    srv_csr = cert_dir / "srv.csr"
    srv_crt = cert_dir / "srv.pem"
    ext = cert_dir / "srv.ext"

    ext.write_text(
        "basicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\n"
        "subjectKeyIdentifier=hash\n"
        "authorityKeyIdentifier=keyid,issuer\n"
        "subjectAltName=IP:127.0.0.1,DNS:localhost\n",
        encoding="utf-8",
    )
    run_openssl(["genrsa", "-out", str(ca_key), "2048"], cert_dir)
    run_openssl(
        ["req", "-x509", "-new", "-nodes", "-key", str(ca_key), "-sha256", "-days", "2",
         "-subj", "/CN=Slime Test CA",
         "-addext", "basicConstraints=critical,CA:TRUE",
         "-addext", "keyUsage=critical,keyCertSign,cRLSign",
         "-addext", "subjectKeyIdentifier=hash",
         "-out", str(ca_crt)],
        cert_dir,
    )
    run_openssl(["genrsa", "-out", str(wrong_key), "2048"], cert_dir)
    run_openssl(
        ["req", "-x509", "-new", "-nodes", "-key", str(wrong_key), "-sha256", "-days", "2",
         "-subj", "/CN=Slime Wrong CA",
         "-addext", "basicConstraints=critical,CA:TRUE",
         "-addext", "keyUsage=critical,keyCertSign,cRLSign",
         "-addext", "subjectKeyIdentifier=hash",
         "-out", str(wrong_crt)],
        cert_dir,
    )
    run_openssl(["genrsa", "-out", str(srv_key), "2048"], cert_dir)
    run_openssl(
        ["req", "-new", "-key", str(srv_key), "-subj", "/CN=127.0.0.1", "-out", str(srv_csr)],
        cert_dir,
    )
    run_openssl(
        ["x509", "-req", "-in", str(srv_csr), "-CA", str(ca_crt), "-CAkey", str(ca_key),
         "-CAcreateserial", "-out", str(srv_crt), "-days", "2", "-sha256", "-extfile", str(ext)],
        cert_dir,
    )
    bad_pem = cert_dir / "bad.pem"
    bad_key = cert_dir / "bad.key"
    bad_pem.write_text("not a certificate\n", encoding="utf-8")
    bad_key.write_text("not a key\n", encoding="utf-8")
    return {
        "ca": ca_crt,
        "wrong_ca": wrong_crt,
        "cert": srv_crt,
        "key": srv_key,
        "bad_cert": bad_pem,
        "bad_key": bad_key,
    }


def make_env(db_path: Path, static_dir: Path, toks: dict[str, str], web_secret: str) -> dict[str, str]:
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "SLIME_GRANT_NET": "loopback",
        "SLIME_GRANT_DB": str(db_path),
        "SLIME_GRANT_FS_ROOT": str(static_dir),
        "SLIME_WEB_SECRET": web_secret,
        "SLIME_ADMIN_TOKEN": toks["admin"],
        "SLIME_TENANT_A_TOKEN": toks["a"],
        "SLIME_TENANT_B_TOKEN": toks["b"],
    }


def decode_chunked(body: bytes) -> bytes:
    out = bytearray()
    pos = 0
    while True:
        end = body.find(b"\r\n", pos)
        if end < 0:
            break
        size_s = body[pos:end].split(b";", 1)[0].strip()
        size = int(size_s, 16)
        pos = end + 2
        if size == 0:
            break
        out.extend(body[pos:pos + size])
        pos += size + 2
    return bytes(out)


def https_req(
    port: int,
    ctx: ssl.SSLContext,
    method: str,
    path: str,
    headers: dict[str, str] | None = None,
    body: bytes = b"",
    timeout: float = 5.0,
) -> tuple[int, dict[str, str], bytes, str]:
    hdrs = {"Host": f"127.0.0.1:{port}", "Connection": "close"}
    if headers:
        hdrs.update(headers)
    if body and "Content-Length" not in hdrs:
        hdrs["Content-Length"] = str(len(body))
    head = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items()) + "\r\n"
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as raw_sock:
        with ctx.wrap_socket(raw_sock, server_hostname="127.0.0.1") as tls_sock:
            tls_sock.settimeout(timeout)
            tls_ver = tls_sock.version() or ""
            tls_sock.sendall(head.encode("utf-8") + body)
            chunks = []
            while True:
                try:
                    data = tls_sock.recv(65536)
                except socket.timeout:
                    break
                if not data:
                    break
                chunks.append(data)
    raw = b"".join(chunks)
    split = raw.find(b"\r\n\r\n")
    assert split >= 0, f"missing HTTP header terminator in {raw!r}"
    lines = raw[:split].decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    resp_hdrs: dict[str, str] = {}
    for ln in lines[1:]:
        if ":" in ln:
            k, v = ln.split(":", 1)
            resp_hdrs[k.strip().lower()] = v.strip()
    resp_body = raw[split + 4:]
    if resp_hdrs.get("transfer-encoding", "").lower() == "chunked":
        resp_body = decode_chunked(resp_body)
    return status, resp_hdrs, resp_body, tls_ver


def start_server(binary: Path, db_path: Path, static_dir: Path, env: dict[str, str], extra: list[str]):
    proc = subprocess.Popen(
        [str(binary), "--db", str(db_path), "--port", "0", "--static-dir", ".", *extra],
        cwd=str(static_dir),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdout is not None
    line = proc.stdout.readline().strip()
    if not line.isdigit():
        err = proc.stderr.read() if proc.stderr is not None else ""
        proc.wait(timeout=5)
        raise RuntimeError(f"failed to start (exit={proc.returncode}): stdout={line!r} stderr={err!r}")
    return proc, int(line)


def stop_server(proc: subprocess.Popen) -> tuple[int, str]:
    if proc.poll() is None:
        proc.send_signal(signal.SIGTERM)
    _, stderr = proc.communicate(timeout=10)
    return proc.returncode, stderr


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("binary", type=Path)
    args = ap.parse_args()
    binary = args.binary.resolve()

    web_secret = secrets.token_hex(32).replace("0", "1")
    toks = {
        "admin": "adm_" + secrets.token_hex(16),
        "a": "tka_" + secrets.token_hex(16),
        "b": "tkb_" + secrets.token_hex(16),
    }

    with tempfile.TemporaryDirectory(prefix="slime-x08-tls-") as td:
        work = Path(td)
        static_dir = work / "static"
        static_dir.mkdir()
        certs = make_certs(work)
        db_neg = work / "neg.db"
        env_neg = make_env(db_neg, static_dir, toks, web_secret)

        # 1. Negative CLI/cert controls
        exit2_cases = [
            ["--tls"],
            ["--tls", "--tls-cert", str(certs["cert"])],
            ["--tls", "--tls-key", str(certs["key"])],
            ["--tls-cert", str(certs["cert"])],
            ["--tls-key", str(certs["key"])],
        ]
        for flags in exit2_cases:
            p = subprocess.run(
                [str(binary), "--db", str(db_neg), "--port", "0", *flags],
                cwd=str(static_dir), env=env_neg, capture_output=True, text=True,
            )
            assert p.returncode == 2, f"expected exit 2 for {flags}, got {p.returncode}: {p.stderr}"

        exit16_cases = [
            ["--tls", "--tls-cert", str(work / "missing.pem"), "--tls-key", str(certs["key"])],
            ["--tls", "--tls-cert", str(certs["cert"]), "--tls-key", str(work / "missing.key")],
            ["--tls", "--tls-cert", str(certs["bad_cert"]), "--tls-key", str(certs["bad_key"])],
        ]
        for flags in exit16_cases:
            p = subprocess.run(
                [str(binary), "--db", str(db_neg), "--port", "0", *flags],
                cwd=str(static_dir), env=env_neg, capture_output=True, text=True,
            )
            assert p.returncode == 16, f"expected exit 16 for {flags}, got {p.returncode}: {p.stderr}"
        print("PASS negative_cli_and_cert_controls")

        # 2. Live HTTPS server verification
        db_tls = work / "tls.db"
        env_tls = make_env(db_tls, static_dir, toks, web_secret)
        tls_flags = ["--tls", "--tls-cert", str(certs["cert"]), "--tls-key", str(certs["key"])]
        srv, port = start_server(binary, db_tls, static_dir, env_tls, tls_flags)

        good_ctx = ssl.create_default_context(cafile=str(certs["ca"]))
        good_ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        wrong_ctx = ssl.create_default_context(cafile=str(certs["wrong_ca"]))
        wrong_ctx.minimum_version = ssl.TLSVersion.TLSv1_2

        try:
            # Untrusted CA must fail verification
            try:
                https_req(port, wrong_ctx, "GET", "/health")
                raise AssertionError("wrong CA must fail TLS verification")
            except ssl.SSLCertVerificationError:
                pass

            # Health & readiness over verified TLS 1.2/1.3 with correlation & security headers
            st, hdrs, body, tls_ver = https_req(port, good_ctx, "GET", "/health")
            assert st == 200 and json.loads(body) == {"ok": True}, (st, body)
            assert tls_ver in ("TLSv1.2", "TLSv1.3"), f"unexpected TLS version {tls_ver}"
            assert hdrs.get("x-content-type-options") == "nosniff"
            assert hdrs.get("x-frame-options") == "DENY"
            assert "content-security-policy" in hdrs
            assert "traceparent" in hdrs and "x-request-id" in hdrs and "x-task-id" in hdrs

            st_r, _, body_r, _ = https_req(port, good_ctx, "GET", "/ready")
            assert st_r == 200 and json.loads(body_r) == {"ready": True}, (st_r, body_r)

            # Storefront sets Secure, HttpOnly, SameSite=Lax cookie in TLS mode
            st_h, hdrs_h, body_h, _ = https_req(port, good_ctx, "GET", "/")
            assert st_h == 200 and b"Slime Shop" in body_h
            sc = hdrs_h.get("set-cookie", "")
            assert "slime_sid=" in sc and "Secure" in sc and "HttpOnly" in sc and "SameSite=Lax" in sc, f"bad Set-Cookie: {sc!r}"
            sid = sc.split(";", 1)[0].split("=", 1)[1]
            html = body_h.decode("utf-8")
            marker = 'name="csrf_token" value="'
            cstart = html.index(marker) + len(marker)
            csrf = html[cstart:html.index('"', cstart)]

            # Reject http:// Origin on HTTPS cookie POST; accept https:// Origin + valid CSRF
            form = f"csrf_token={csrf}&id=2&sku=101&qty=1".encode("utf-8")
            st_bad_orig, _, _, _ = https_req(
                port, good_ctx, "POST", "/orders",
                {"Origin": f"http://127.0.0.1:{port}", "Cookie": f"slime_sid={sid}",
                 "Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"},
                form,
            )
            assert st_bad_orig == 403, f"expected 403 for http:// Origin on TLS server, got {st_bad_orig}"

            # Unauthenticated & cross-tenant controls
            payload = json.dumps({"id": 1, "sku": 101, "qty": 2}, separators=(",", ":")).encode("utf-8")
            st_u, _, _, _ = https_req(
                port, good_ctx, "POST", "/orders",
                {"Content-Type": "application/json", "Accept": "application/json"}, payload,
            )
            assert st_u == 401, st_u

            # Authenticated Bearer POST + idempotent replay
            hdrs_a = {
                "Authorization": f"Bearer {toks['a']}",
                "Content-Type": "application/json",
                "Accept": "application/json",
                "Idempotency-Key": "tls-ik-1",
            }
            st1, _, b1, _ = https_req(port, good_ctx, "POST", "/orders", hdrs_a, payload)
            doc1 = json.loads(b1)
            assert st1 == 201 and doc1["amount"] == 3000 and doc1["stock"] == 8, (st1, doc1)

            st2, _, b2, _ = https_req(port, good_ctx, "POST", "/orders", hdrs_a, payload)
            assert st2 == 200 and b2 == b1, (st2, b2, b1)

            st_idor, _, _, _ = https_req(
                port, good_ctx, "GET", "/orders/1",
                {"Authorization": f"Bearer {toks['b']}", "Accept": "application/json"},
            )
            assert st_idor == 403, st_idor

            # Same-origin https:// cookie POST succeeds
            st_ok_orig, _, b_ok_orig, _ = https_req(
                port, good_ctx, "POST", "/orders",
                {"Origin": f"https://127.0.0.1:{port}", "Cookie": f"slime_sid={sid}",
                 "Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"},
                form,
            )
            assert st_ok_orig == 201 and json.loads(b_ok_orig)["id"] == 2, (st_ok_orig, b_ok_orig)

            # SSE over HTTPS receives tenant-a event only
            with socket.create_connection(("127.0.0.1", port), timeout=5) as raw_sse:
                with good_ctx.wrap_socket(raw_sse, server_hostname="127.0.0.1") as tsse:
                    tsse.settimeout(2)
                    tsse.sendall(
                        f"GET /events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
                        f"Authorization: Bearer {toks['a']}\r\nLast-Event-ID: 0\r\n"
                        "Connection: close\r\n\r\n".encode("utf-8")
                    )
                    sse_buf = b""
                    for _ in range(6):
                        try:
                            chunk = tsse.recv(4096)
                        except socket.timeout:
                            break
                        if not chunk:
                            break
                        sse_buf += chunk
                        if b"order_fulfilled" in sse_buf:
                            break
                    sse_txt = sse_buf.decode("utf-8", errors="replace")
                    assert '"id":1' in sse_txt and "order_fulfilled" in sse_txt, sse_txt
                    assert '"id":2' not in sse_txt, sse_txt
        finally:
            rc, stderr = stop_server(srv)
        assert rc == 0, f"expected clean SIGTERM exit 0, got {rc}: {stderr}"
        assert '"event":"shutdown"' in stderr and '"detail":"drained"' in stderr, stderr
        for sec in (*toks.values(), web_secret):
            assert sec not in stderr, "secret leaked in stderr"

        # Independent SQLite reconciliation
        with closing(sqlite3.connect(f"file:{db_tls}?mode=ro", uri=True)) as con:
            assert con.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
            assert con.execute("SELECT stock, reserved, ledger FROM balance WHERE singleton=1").fetchone() == (7, 0, 4500)
            assert con.execute("SELECT COUNT(*) FROM receipts").fetchone()[0] == 2
        print(f"PASS live_https_e2e ({tls_ver})")

        # 3. Rate limit returns proper HTTP 429 over TLS
        db_rl = work / "rl.db"
        env_rl = make_env(db_rl, static_dir, toks, web_secret)
        srv_rl, port_rl = start_server(
            binary, db_rl, static_dir, env_rl, [*tls_flags, "--rate-cap", "1", "--rate-refill", "0"]
        )
        try:
            r1 = https_req(port_rl, good_ctx, "GET", "/health")
            r2 = https_req(port_rl, good_ctx, "GET", "/health")
            assert r1[0] == 200 and r2[0] == 429 and r2[1].get("retry-after") == "1", (r1[0], r2[0], r2[1])
        finally:
            rc_rl, _ = stop_server(srv_rl)
        assert rc_rl == 0
        print("PASS tls_rate_limit_429")

    print("ALL_PRODUCT_TLS_CHECKS_PASSED")


if __name__ == "__main__":
    main()
