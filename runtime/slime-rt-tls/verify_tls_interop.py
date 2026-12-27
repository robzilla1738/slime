#!/usr/bin/env python3
"""Independent TLS interoperability verifier for runtime/slime-rt-tls (OpenSSL).

Proves real TLS 1.3 handshake + chain + hostname + expiration + live cert rotation
against FOUR independent clients:
  1. `openssl s_client` (-verify_return_error -verify_hostname ...)
  2. `curl` (--cacert ... --resolve ...)
  3. Python `ssl` (CERT_REQUIRED, check_hostname=True)
  4. `slime_tls_connect_fd` (tls_interop_server client)

Tests:
  - valid cert -> PASS on all 4 clients (serial A, epoch 1)
  - wrong hostname -> FAIL on all 4 clients
  - expired cert -> FAIL on all 4 clients
  - untrusted CA -> FAIL on all 4 clients
  - failed rotation (mismatched key) -> server stays alive on valid cert
  - live cert rotation (SIGUSR1, NO restart, same PID & port) -> PASS on all 4 clients (serial B, epoch 2)
"""
from __future__ import annotations

import json
import os
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def run(cmd: list[str], *, check: bool = True, input_bytes: bytes | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, input=input_bytes, capture_output=True, check=check, timeout=10)


def gen_ca(d: Path, name: str, serial: str) -> tuple[Path, Path]:
    key = d / f"{name}.key"
    cert = d / f"{name}.pem"
    run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(key)])
    run([
        "openssl", "req", "-x509", "-new", "-key", str(key), "-sha256", "-days", "2",
        "-set_serial", serial,
        "-subj", f"/CN=Slime Test {name}",
        "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign",
        "-addext", "subjectKeyIdentifier=hash",
        "-out", str(cert),
    ])
    return cert, key


def gen_leaf(
    d: Path, name: str, ca_cert: Path, ca_key: Path, cn: str, san: str, serial: str, *, expired: bool = False
) -> tuple[Path, Path]:
    key = d / f"{name}.key"
    csr = d / f"{name}.csr"
    ext = d / f"{name}.ext"
    cert = d / f"{name}.pem"
    run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", str(key)])
    run(["openssl", "req", "-new", "-key", str(key), "-subj", f"/CN={cn}", "-out", str(csr)])
    ext.write_text(
        f"basicConstraints=CA:FALSE\n"
        f"keyUsage=critical,digitalSignature\n"
        f"extendedKeyUsage=serverAuth\n"
        f"subjectKeyIdentifier=hash\n"
        f"authorityKeyIdentifier=keyid,issuer\n"
        f"subjectAltName={san}\n",
        encoding="utf-8",
    )
    if expired:
        # openssl ca accepts explicit validity dates on both OpenSSL 3 and 4.
        # Keep all CA state in this fixture's private working directory.
        config = d / f"{name}.cnf"
        (d / "index").touch()
        (d / "serial").write_text(f"{int(serial, 0):02X}\n")
        config.write_text(
            "[ca]\ndefault_ca=fixture\n[fixture]\ndatabase=index\nserial=serial\n"
            "new_certs_dir=.\ndefault_md=sha256\npolicy=names\n[names]\ncommonName=supplied\n"
        )
        subprocess.run([
            "openssl", "ca", "-batch", "-notext", "-config", str(config),
            "-cert", str(ca_cert), "-keyfile", str(ca_key),
            "-startdate", "20200101000000Z", "-enddate", "20200102000000Z",
            "-extfile", str(ext), "-in", str(csr), "-out", str(cert),
        ], cwd=d, check=True, timeout=10)
        check = run(["openssl", "verify", "-CAfile", str(ca_cert), str(cert)], check=False)
        if check.returncode == 0 or b"error 10 " not in check.stdout + check.stderr:
            raise RuntimeError("expired certificate fixture did not produce X509_V_ERR_CERT_HAS_EXPIRED")
    else:
        run([
            "openssl", "x509", "-req", "-in", str(csr), "-CA", str(ca_cert), "-CAkey", str(ca_key),
            "-set_serial", serial, "-days", "2", "-sha256",
            "-extfile", str(ext), "-out", str(cert),
        ])
    return cert, key


def wait_port(port_file: Path) -> int:
    for _ in range(100):
        if port_file.exists() and port_file.read_text().strip():
            return int(port_file.read_text().strip())
        time.sleep(0.02)
    raise RuntimeError(f"server did not write {port_file}")


def cert_serial_from_s_client(ca: Path, host: str, port: int) -> tuple[bool, str, str]:
    p = run(
        [
            "openssl", "s_client", "-connect", f"127.0.0.1:{port}",
            "-servername", host, "-CAfile", str(ca),
            "-verify_hostname", host, "-verify_return_error", "-quiet", "-ign_eof",
        ],
        check=False,
        input_bytes=b"GET / HTTP/1.1\r\nHost: " + host.encode() + b"\r\nConnection: close\r\n\r\n",
    )
    out = (p.stdout + p.stderr).decode(errors="replace")
    return p.returncode == 0, out, ""


def cert_serial_via_python(ca: Path, host: str, port: int) -> tuple[bool, str, int]:
    ctx = ssl.create_default_context(cafile=str(ca))
    ctx.check_hostname = True
    ctx.verify_mode = ssl.CERT_REQUIRED
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=3) as raw:
            with ctx.wrap_socket(raw, server_hostname=host) as tls:
                cert = tls.getpeercert()
                serial = cert.get("serialNumber", "")
                tls.sendall(f"GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
                resp = b""
                while True:
                    chunk = tls.recv(4096)
                    if not chunk:
                        break
                    resp += chunk
                body = json.loads(resp.split(b"\r\n\r\n", 1)[1].decode())
                return True, serial, int(body["epoch"])
    except (ssl.SSLError, OSError) as exc:
        if os.environ.get("TLS_DEBUG"):
            print(f"DEBUG python ssl err for {host}:{port}: {exc!r}", file=sys.stderr)
        return False, "", 0


def check_curl(ca: Path, host: str, port: int) -> tuple[bool, str]:
    p = run(
        [
            "curl", "-sS", "--max-time", "4",
            "--cacert", str(ca),
            "--resolve", f"{host}:{port}:127.0.0.1",
            f"https://{host}:{port}/",
        ],
        check=False,
    )
    return p.returncode == 0, (p.stdout + p.stderr).decode(errors="replace")


def check_slime_client(bin_path: Path, ca: Path, host: str, port: int) -> tuple[bool, str]:
    p = run([str(bin_path), "client", str(ca), host, str(port)], check=False)
    return p.returncode == 0, (p.stdout + p.stderr).decode(errors="replace").strip()


def start_server(bin_path: Path, cert: Path, key: Path, port_file: Path, rot_cert: Path, rot_key: Path):
    if port_file.exists():
        port_file.unlink()
    proc = subprocess.Popen(
        [str(bin_path), "server", str(cert), str(key), str(port_file), str(rot_cert), str(rot_key)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        return proc, wait_port(port_file)
    except Exception as error:
        details = stop_server(proc)
        raise RuntimeError(f"{error} (status {proc.returncode}): {details}") from error


def stop_server(proc: subprocess.Popen) -> str:
    proc.terminate()
    try:
        _, err = proc.communicate(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        _, err = proc.communicate()
    return err.decode(errors="replace")


def main() -> int:
    if not __debug__:
        raise RuntimeError("TLS verification requires Python assertions")
    if len(sys.argv) != 2:
        print("usage: verify_tls_interop.py <tls_interop_server_bin>", file=sys.stderr)
        return 2
    bin_path = Path(sys.argv[1]).resolve()

    with tempfile.TemporaryDirectory(prefix="slime_tls_interop_") as td:
        d = Path(td)
        ca1_cert, ca1_key = gen_ca(d, "ca1", "0x01")
        ca2_cert, _ca2_key = gen_ca(d, "ca2", "0x02")
        leaf_a, key_a = gen_leaf(d, "leaf_a", ca1_cert, ca1_key, "localhost", "DNS:localhost,IP:127.0.0.1", "0x11")
        leaf_b, key_b = gen_leaf(d, "leaf_b", ca1_cert, ca1_key, "localhost", "DNS:localhost,IP:127.0.0.1", "0x22")
        leaf_exp, key_exp = gen_leaf(d, "leaf_exp", ca1_cert, ca1_key, "localhost", "DNS:localhost,IP:127.0.0.1", "0x33", expired=True)

        # 1. Main server starts on leaf_a (serial 0x11), will rotate live to leaf_b (serial 0x22).
        port_file = d / "port.txt"
        srv, port = start_server(bin_path, leaf_a, key_a, port_file, leaf_b, key_b)
        try:
            ok_ossl, out_ossl, _ = cert_serial_from_s_client(ca1_cert, "localhost", port)
            assert ok_ossl and '"epoch":1' in out_ossl, f"openssl valid failed: {out_ossl}"
            ok_curl, out_curl = check_curl(ca1_cert, "localhost", port)
            assert ok_curl and '"epoch":1' in out_curl, f"curl valid failed: {out_curl}"
            ok_py, ser_py, ep_py = cert_serial_via_python(ca1_cert, "localhost", port)
            assert ok_py and ep_py == 1 and int(ser_py, 16) == 0x11, f"python valid failed: {ok_py} {ser_py} {ep_py}"
            ok_slime, out_slime = check_slime_client(bin_path, ca1_cert, "localhost", port)
            assert ok_slime and "serial=11" in out_slime, f"slime valid failed: {out_slime}"
            print("[tls-interop] 1. VALID cert (openssl, curl, python ssl, slime_tls): PASS (epoch=1, serial=11)")

            # Drop a verified TLS session before sending HTTP or close_notify.
            # The test server writes a response even after EOF. A process-level
            # SIGPIPE regression will prevent the next verified connection.
            for version in (ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3):
                ctx = ssl.create_default_context(cafile=str(ca1_cert))
                ctx.minimum_version = ctx.maximum_version = version
                with socket.create_connection(("127.0.0.1", port), timeout=3) as raw:
                    with ctx.wrap_socket(raw, server_hostname="localhost") as peer:
                        assert peer.getpeercert()["serialNumber"] == ser_py
                        os.close(peer.detach())
                assert cert_serial_via_python(ca1_cert, "localhost", port) == (True, ser_py, 1)
                assert srv.poll() is None
                print(f"[tls-interop] {version.name} peer disconnect and recovery: PASS")

            # 2. Wrong hostname MUST FAIL on all 4 clients.
            assert not cert_serial_from_s_client(ca1_cert, "wrong.example.com", port)[0]
            assert not check_curl(ca1_cert, "wrong.example.com", port)[0]
            assert not cert_serial_via_python(ca1_cert, "wrong.example.com", port)[0]
            assert not check_slime_client(bin_path, ca1_cert, "wrong.example.com", port)[0]
            print("[tls-interop] 2. WRONG hostname rejected (openssl, curl, python ssl, slime_tls): PASS")

            # 3. Untrusted CA MUST FAIL on all 4 clients.
            assert not cert_serial_from_s_client(ca2_cert, "localhost", port)[0]
            assert not check_curl(ca2_cert, "localhost", port)[0]
            assert not cert_serial_via_python(ca2_cert, "localhost", port)[0]
            assert not check_slime_client(bin_path, ca2_cert, "localhost", port)[0]
            print("[tls-interop] 3. UNTRUSTED CA rejected (openssl, curl, python ssl, slime_tls): PASS")

            # 4. Live cert rotation WITHOUT restart (SIGUSR1, same PID & port!).
            pid_before = srv.pid
            os.kill(srv.pid, signal.SIGUSR1)
            rotated = False
            for _ in range(20):
                time.sleep(0.05)
                ok_py2, ser_py2, ep_py2 = cert_serial_via_python(ca1_cert, "localhost", port)
                if ok_py2 and ep_py2 == 2 and int(ser_py2, 16) == 0x22:
                    rotated = True
                    break
            assert rotated and srv.pid == pid_before, "live cert rotation failed"
            ok_ossl2, out_ossl2, _ = cert_serial_from_s_client(ca1_cert, "localhost", port)
            assert ok_ossl2 and '"epoch":2' in out_ossl2, f"openssl post-rotate failed: {out_ossl2}"
            ok_curl2, out_curl2 = check_curl(ca1_cert, "localhost", port)
            assert ok_curl2 and '"epoch":2' in out_curl2, f"curl post-rotate failed: {out_curl2}"
            ok_slime2, out_slime2 = check_slime_client(bin_path, ca1_cert, "localhost", port)
            assert ok_slime2 and "serial=22" in out_slime2, f"slime post-rotate failed: {out_slime2}"
            print("[tls-interop] 4. LIVE cert rotation (same PID/port, openssl/curl/python/slime): PASS (epoch=2, serial=22)")
        finally:
            stop_server(srv)

        # 5. Failed rotation (mismatched cert + key) MUST keep old valid cert active.
        bad_rot_port_file = d / "bad_rot_port.txt"
        bad_srv, bad_port = start_server(bin_path, leaf_a, key_a, bad_rot_port_file, leaf_b, key_a)
        try:
            os.kill(bad_srv.pid, signal.SIGUSR1)
            time.sleep(0.1)
            ok_stay, ser_stay, ep_stay = cert_serial_via_python(ca1_cert, "localhost", bad_port)
            assert ok_stay and ep_stay == 1 and int(ser_stay, 16) == 0x11, (
                f"bad rotation broke active cert: ok={ok_stay} ep={ep_stay} serial={ser_stay}"
            )
            print("[tls-interop] 5. FAILED rotation keeps active cert live (epoch=1, serial=11): PASS")
        finally:
            bad_err = stop_server(bad_srv)
            assert "ROTATE rc=" in bad_err and "epoch=1" in bad_err, f"unexpected bad rotation log: {bad_err}"

        # 6. Expired cert MUST FAIL on all 4 clients.
        exp_port_file = d / "exp_port.txt"
        exp_srv, exp_port = start_server(bin_path, leaf_exp, key_exp, exp_port_file, leaf_exp, key_exp)
        try:
            assert not cert_serial_from_s_client(ca1_cert, "localhost", exp_port)[0]
            assert not check_curl(ca1_cert, "localhost", exp_port)[0]
            assert not cert_serial_via_python(ca1_cert, "localhost", exp_port)[0]
            assert not check_slime_client(bin_path, ca1_cert, "localhost", exp_port)[0]
            print("[tls-interop] 6. EXPIRED cert rejected (openssl, curl, python ssl, slime_tls): PASS")
        finally:
            stop_server(exp_srv)

    print("ALL TLS INTEROP CHECKS PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
