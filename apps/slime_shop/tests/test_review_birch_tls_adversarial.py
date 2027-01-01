"""Blind adversarial TLS review tests for Wave 3C (PR #583, reviewer helium-birch).

Written strictly before reading apps/slime_shop/tests/test_product_tls.py.
"""
from __future__ import annotations

import http.client
import os
from pathlib import Path
import signal
import socket
import ssl
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
SLIME_BIN = os.environ.get("SLIME_BIN") or str(
    ROOT / ".slime-local/targets/review-maple/release/slime"
)
SECRET_HEX = "a1" * 32
ADMIN_TOKEN = "admin-token-0123456789abcdef"


def _base_env(grant_dir: Path, db_path: Path) -> dict[str, str]:
    env = os.environ.copy()
    env["SLIME_WEB_SECRET"] = SECRET_HEX
    env["SLIME_ADMIN_TOKEN"] = ADMIN_TOKEN
    env["SLIME_TENANT_A_TOKEN"] = "tenant-a-token-0123456789"
    env["SLIME_TENANT_B_TOKEN"] = "tenant-b-token-0123456789"
    env["SLIME_VIEWER_TOKEN"] = "viewer-token-0123456789"
    env["SLIME_GRANT_NET"] = "loopback"
    env["SLIME_GRANT_DB"] = str(db_path)
    env["SLIME_GRANT_FS_ROOT"] = str(grant_dir)
    return env


def _gen_certs(d: Path) -> tuple[Path, Path, Path, Path]:
    ca_key = d / "ca.key"
    ca_crt = d / "ca.crt"
    srv_key = d / "srv.key"
    srv_csr = d / "srv.csr"
    srv_crt = d / "srv.crt"
    other_key = d / "other.key"
    ext = d / "ext.cnf"
    ca_ext = d / "ca.cnf"
    ca_ext.write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=v3\nprompt=no\n[dn]\nCN=slime-test-ca\n"
        "[v3]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n",
        encoding="utf-8",
    )
    ext.write_text(
        "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid,issuer\n",
        encoding="utf-8",
    )
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(ca_key), "-out", str(ca_crt), "-days", "1", "-config", str(ca_ext)], check=True, capture_output=True)
    subprocess.run(["openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", str(srv_key), "-out", str(srv_csr), "-subj", "/CN=127.0.0.1"], check=True, capture_output=True)
    subprocess.run(["openssl", "x509", "-req", "-in", str(srv_csr), "-CA", str(ca_crt), "-CAkey", str(ca_key), "-CAcreateserial", "-out", str(srv_crt), "-days", "1", "-extfile", str(ext)], check=True, capture_output=True)
    subprocess.run(["openssl", "genrsa", "-out", str(other_key), "2048"], check=True, capture_output=True)
    return ca_crt, srv_crt, srv_key, other_key


class Wave3CReviewBirchTlsAdversarial(unittest.TestCase):
    _bin: Path | None = None
    _build_td: tempfile.TemporaryDirectory[str] | None = None

    @classmethod
    def setUpClass(cls) -> None:
        if "SHOP_PRODUCT_BIN" in os.environ and Path(os.environ["SHOP_PRODUCT_BIN"]).is_file():
            cls._bin = Path(os.environ["SHOP_PRODUCT_BIN"])
            return
        if Path(SLIME_BIN).is_file():
            cls._build_td = tempfile.TemporaryDirectory(prefix="w3c-birch-shop-")
            out = Path(cls._build_td.name) / "out"
            out.mkdir()
            r = subprocess.run(
                [SLIME_BIN, "build", str(ROOT / "apps/slime_shop/product"), "--backend", "native", "--release", "--out", str(out)],
                capture_output=True,
                text=True,
            )
            if r.returncode != 0:
                raise RuntimeError(f"failed building shop_product:\n{r.stdout}{r.stderr}")
            cls._bin = next(p for p in out.iterdir() if p.is_file() and os.access(p, os.X_OK))

    @classmethod
    def tearDownClass(cls) -> None:
        if cls._build_td is not None:
            cls._build_td.cleanup()

    def _https_req(
        self,
        port: int,
        ca_crt: Path,
        method: str,
        path: str,
        *,
        headers: dict[str, str] | None = None,
        body: bytes | None = None,
        tls_max_version: ssl.TLSVersion | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        ctx = ssl.create_default_context(cafile=str(ca_crt))
        if tls_max_version is not None:
            ctx.maximum_version = tls_max_version
        conn = http.client.HTTPSConnection("127.0.0.1", port, context=ctx, timeout=5)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            resp = conn.getresponse()
            hdrs = {k.lower(): v for k, v in resp.getheaders()}
            return resp.status, hdrs, resp.read()
        finally:
            conn.close()

    def test_cli_and_cert_fail_closed_controls(self) -> None:
        assert self._bin is not None
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            db = d / "shop.db"
            _, srv_crt, srv_key, other_key = _gen_certs(d)
            bad_pem = d / "bad.pem"
            bad_pem.write_text("NOT A PEM\n", encoding="utf-8")

            exit2_cases = [
                ["--tls"],
                ["--tls-cert", str(srv_crt)],
                ["--tls-key", str(srv_key)],
                ["--tls", "--tls-cert", "", "--tls-key", ""],
                ["--tls", "--tls-cert", str(srv_crt), "--tls-key", ""],
            ]
            for extra in exit2_cases:
                r = subprocess.run([str(self._bin), "--db", str(db), *extra], env=_base_env(d, db), capture_output=True, text=True, timeout=10)
                self.assertEqual(r.returncode, 2, f"{extra} expected exit 2, got {r.returncode}: {r.stdout}{r.stderr}")

            exit16_cases = [
                ["--tls", "--tls-cert", str(d / "missing.crt"), "--tls-key", str(srv_key)],
                ["--tls", "--tls-cert", str(srv_crt), "--tls-key", str(d / "missing.key")],
                ["--tls", "--tls-cert", str(bad_pem), "--tls-key", str(srv_key)],
                ["--tls", "--tls-cert", str(srv_crt), "--tls-key", str(other_key)],
            ]
            for extra in exit16_cases:
                r = subprocess.run([str(self._bin), "--db", str(db), *extra], env=_base_env(d, db), capture_output=True, text=True, timeout=10)
                self.assertEqual(r.returncode, 16, f"{extra} expected exit 16, got {r.returncode}: {r.stdout}{r.stderr}")

    def test_tls_slowloris_garbage_origin_secure_cookie_and_sigterm(self) -> None:
        assert self._bin is not None
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            db = d / "shop.db"
            ca_crt, srv_crt, srv_key, _ = _gen_certs(d)
            proc = subprocess.Popen(
                [str(self._bin), "--db", str(db), "--tls", "--tls-cert", str(srv_crt), "--tls-key", str(srv_key)],
                env=_base_env(d, db),
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                assert proc.stdout is not None
                port = int(proc.stdout.readline().strip())

                # Plain TCP garbage sent to TLS port must not crash/wedge server
                with socket.create_connection(("127.0.0.1", port), timeout=3) as s:
                    s.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                # Slowloris stall exceeding 3s TLS handshake timeout must clear cleanly
                with socket.create_connection(("127.0.0.1", port), timeout=3) as slow:
                    slow.settimeout(6)
                    try:
                        slow.recv(16)
                    except OSError:
                        pass

                st, _, _ = self._https_req(port, ca_crt, "GET", "/health")
                self.assertEqual(st, 200)

                # Spoofed http:// Origin on state-changing POST MUST be rejected with 403
                st_bad_orig, _, _ = self._https_req(
                    port,
                    ca_crt,
                    "POST",
                    "/session/rotate",
                    headers={
                        "Authorization": f"Bearer {ADMIN_TOKEN}",
                        "Origin": f"http://127.0.0.1:{port}",
                    },
                )
                self.assertEqual(st_bad_orig, 403, f"expected 403 on http:// Origin over TLS, got {st_bad_orig}")

                # GET / issues initial session cookie carrying ; Secure over TLS
                st_home, hdrs_home, _ = self._https_req(port, ca_crt, "GET", "/")
                self.assertEqual(st_home, 200)
                init_cookie = hdrs_home.get("set-cookie", "")
                self.assertIn("Secure", init_cookie, f"expected ; Secure cookie on GET / over TLS, got {init_cookie!r}")
                cookie_kv = init_cookie.split(";", 1)[0]

                # Valid https:// Origin with session cookie rotates cleanly (303) with ; Secure cookie
                st_rot, hdrs_rot, _ = self._https_req(
                    port,
                    ca_crt,
                    "POST",
                    "/session/rotate",
                    headers={
                        "Cookie": cookie_kv,
                        "Origin": f"https://127.0.0.1:{port}",
                    },
                )
                self.assertEqual(st_rot, 303)
                set_cookie = hdrs_rot.get("set-cookie", "")
                self.assertIn("Secure", set_cookie, f"expected ; Secure cookie over TLS, got {set_cookie!r}")

                # TLS 1.2 also succeeds
                st_12, _, _ = self._https_req(port, ca_crt, "GET", "/health", tls_max_version=ssl.TLSVersion.TLSv1_2)
                self.assertEqual(st_12, 200)

                proc.send_signal(signal.SIGTERM)
                _, stderr = proc.communicate(timeout=10)
                self.assertEqual(proc.returncode, 0, f"SIGTERM exit {proc.returncode}: {stderr}")
                self.assertIn('"shutdown"', stderr)
                self.assertIn('"drained"', stderr)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
