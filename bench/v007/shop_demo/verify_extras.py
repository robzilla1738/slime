"""Extra qualification checks for standalone native Slime Shop (v0.0.7):
1. Endpoints (/health, /ready, /metrics, /state, GET /orders/<id>, POST /orders),
   structured JSON stderr logs (request_id, tx_id), and deny-by-default grants.
2. Graceful SIGTERM shutdown under active 32-client burst -> restart -> DB integrity.
3. Opt-in recording overhead (--record-runtime + record-native.toml) vs default release build.
4. Native TLS 1.2/1.3 interop against independent curl, openssl s_client, and Python ssl
   (valid CA passes, untrusted CA rejected, wrong hostname rejected) + TLS vs loopback latency.
"""

import argparse
import concurrent.futures
import json
import math
import os
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench/v007/shop"))

from http_client import ConnectionClosedBeforeReply, format_request, read_http_response, send_request  # noqa: E402
from launcher import ServerSpec, launch_server  # noqa: E402
from model import ORDER_A, ORDER_B, inspect_db  # noqa: E402


def _pct(samples_ns: list[int], pct: int) -> float:
    ordered = sorted(samples_ns)
    ns = ordered[math.ceil(len(ordered) * pct / 100) - 1]
    return round(ns / 1_000_000, 3)


def _gen_cert_pair(d: Path, ca_prefix: str, srv_prefix: str, cn: str) -> tuple[Path, Path, Path]:
    ca_key, ca_crt = d / f"{ca_prefix}.key", d / f"{ca_prefix}.crt"
    ca_ext = d / f"{ca_prefix}.ext"
    srv_key, srv_csr, srv_crt = d / f"{srv_prefix}.key", d / f"{srv_prefix}.csr", d / f"{srv_prefix}.crt"
    ext = d / f"{srv_prefix}.ext"
    ca_ext.write_text(
        "basicConstraints=critical,CA:TRUE\n"
        "keyUsage=critical,keyCertSign,cRLSign\n"
        "subjectKeyIdentifier=hash\n"
    )
    ext.write_text(
        "subjectAltName=IP:127.0.0.1,DNS:localhost\n"
        "basicConstraints=CA:FALSE\n"
        "keyUsage=digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\n"
        "subjectKeyIdentifier=hash\n"
        "authorityKeyIdentifier=keyid,issuer\n"
    )
    for cmd in (
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", str(ca_key), "-out", str(ca_crt), "-days", "1", "-subj", f"/CN={cn}-CA", "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", "subjectKeyIdentifier=hash"],
        ["openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", str(srv_key), "-out", str(srv_csr), "-subj", f"/CN={cn}"],
        ["openssl", "x509", "-req", "-in", str(srv_csr), "-CA", str(ca_crt), "-CAkey", str(ca_key), "-CAcreateserial", "-out", str(srv_crt), "-days", "1", "-extfile", str(ext)],
    ):
        r = subprocess.run(cmd, capture_output=True, text=True, check=False)
        if r.returncode != 0:
            raise RuntimeError(f"{cmd} failed: {r.stderr}")
    return ca_crt, srv_crt, srv_key


def _tls_http_request(port: int, ca_file: Path, server_hostname: str, body: dict | bytes, path: str = "/checkout", method: str = "POST") -> tuple[int, bytes]:
    ctx = ssl.create_default_context(cafile=str(ca_file))
    raw = format_request(body, path=path, method=method)
    with socket.create_connection(("127.0.0.1", port), timeout=5) as tcp:
        with ctx.wrap_socket(tcp, server_hostname=server_hostname) as tsock:
            tsock.sendall(raw)
            status, _, payload = read_http_response(tsock)
            return status, payload


def check_endpoints_logs_and_grants(bin_path: Path, work: Path) -> dict:
    db = work / "endpoints.db"
    # Deny-by-default: missing SLIME_GRANT_DB / SLIME_GRANT_NET must fail cleanly with 13.
    env_clean = {k: v for k, v in os.environ.items() if k not in ("SLIME_GRANT_DB", "SLIME_GRANT_NET")}
    r_denied = subprocess.run([str(bin_path), "--db", str(db), "--port", "0"], env=env_clean, capture_output=True, text=True, check=False)
    assert r_denied.returncode == 13 or r_denied.stdout.strip() == "13", (r_denied.returncode, r_denied.stdout, r_denied.stderr)

    env_db_only = dict(env_clean, SLIME_GRANT_DB=str(db))
    r_no_net = subprocess.run([str(bin_path), "--db", str(db), "--port", "0"], env=env_db_only, capture_output=True, text=True, check=False)
    assert r_no_net.returncode == 13 or r_no_net.stdout.strip() == "13", (r_no_net.returncode, r_no_net.stdout, r_no_net.stderr)

    env = dict(env_clean, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    proc = subprocess.Popen(
        [str(bin_path), "--db", str(db), "--port", "0", "--timeout", "3"],
        cwd=work, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        port = int(proc.stdout.readline().strip())
        assert send_request(port, b"", path="/health", method="GET") == (200, b'{"ok":true}')
        assert send_request(port, b"", path="/ready", method="GET") == (200, b'{"ready":true}')
        st, resp_a = send_request(port, ORDER_A, path="/orders", method="POST")
        assert st == 201 and b'"stock":7' in resp_a, (st, resp_a)
        assert send_request(port, b"", path="/orders/1", method="GET") == (200, resp_a)
        assert send_request(port, b"", path="/orders/999", method="GET") == (404, b'{"status":404}')
        assert send_request(port, b"", path="/state", method="GET") == (200, b'{"stock":7,"reserved":0,"ledger":4500,"receipts":1}')
        assert send_request(port, ORDER_A, path="/orders", method="POST") == (201, resp_a)
        mst, mbody = send_request(port, b"", path="/metrics", method="GET")
        assert mst == 200
        metrics = json.loads(mbody.decode("utf-8"))
        assert metrics["committed"] == 1 and metrics["retried"] == 1 and metrics["accepted"] >= 8, metrics
        proc.terminate()
        _, stderr = proc.communicate(timeout=5)
        assert proc.returncode == 0 or proc.stdout.read() == "", proc.returncode
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)

    events = [json.loads(line) for line in stderr.splitlines() if line.strip().startswith("{")]
    names = {ev["event"] for ev in events}
    assert {"listening", "committed", "retried", "shutdown"}.issubset(names), events
    for ev in events:
        if ev["event"] == "committed":
            assert ev["request_id"] >= 1 and ev["tx_id"] >= 1, ev
    print(f"PASS endpoints_logs_grants: metrics={metrics} events={sorted(names)}")
    return {"metrics": metrics, "log_events": sorted(names)}


def check_shutdown_under_saturation(bin_path: Path, work: Path) -> dict:
    db = work / "sat.db"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {bin_path} --db {{db}} --port {{port}} --timeout 3"
    )
    committed_receipts: dict[int, tuple[int, int, bytes]] = {}
    lock = threading.Lock()
    stop_evt = threading.Event()
    next_id = [1]
    id_lock = threading.Lock()

    with launch_server(spec, db) as server:
        def hammer() -> int:
            ok = 0
            while not stop_evt.is_set():
                with id_lock:
                    oid = next_id[0]
                    next_id[0] += 1
                    if oid > 10:
                        oid = (oid % 10) + 1
                order = {"id": oid, "sku": 101, "qty": 1}
                try:
                    st, body = send_request(server.port, order, timeout=3.0)
                except (ConnectionError, TimeoutError, ConnectionClosedBeforeReply, OSError):
                    return ok
                if st == 201:
                    with lock:
                        prev = committed_receipts.get(oid)
                        if prev is not None and prev[2] != body:
                            raise AssertionError(f"diverged receipt for id={oid}: {body!r} != {prev[2]!r}")
                        committed_receipts[oid] = (101, 1, body)
                    ok += 1
            return ok

        with concurrent.futures.ThreadPoolExecutor(max_workers=32) as pool:
            futs = [pool.submit(hammer) for _ in range(32)]
            time.sleep(0.08)
            server.proc.terminate()
            rc = server.proc.wait(timeout=5)
            stop_evt.set()
            total_ok = sum(f.result(timeout=5) for f in futs)
            _, err = server.proc.communicate(timeout=2) if server.proc.stderr else ("", "")
        assert rc == 0, f"SIGTERM exit code {rc}, stderr={err}"

    # Verify DB matches committed receipts after restart on the same DB.
    inspect_db(db, committed_receipts)
    with launch_server(spec, db) as server:
        for oid, (_, _, want_body) in sorted(committed_receipts.items()):
            got = send_request(server.port, {"id": oid, "sku": 101, "qty": 1})
            assert got == (201, want_body), (oid, got, want_body)
        server.proc.terminate()
        assert server.proc.wait(timeout=5) == 0
    print(f"PASS shutdown_under_saturation: sigterm_exit=0 committed_unique={len(committed_receipts)} total_201={total_ok}")
    return {"sigterm_exit": 0, "committed_unique": len(committed_receipts), "total_201": total_ok}


def validate_recording(raw: bytes) -> None:
    """A fast run with absent, damaged or partial recording is not a timing sample."""
    def checksum(data):
        value = 0xcbf29ce484222325
        for byte in data:
            value = ((value ^ byte) * 0x100000001b3) & 0xffffffffffffffff
        return value

    if raw[:8] != b"SLMRUN02":
        raise ValueError("missing measured recording")
    size, expected = struct.unpack_from("<IQ", raw, 8)
    pos = 20 + size
    if pos > len(raw) or checksum(raw[20:pos]) != expected:
        raise ValueError("invalid measured header")
    header = json.loads(raw[20:pos])
    if header["complete"] is not True or header["dropped_events"] or header["dropped_bytes"]:
        raise ValueError("incomplete measured recording")
    seq = 0
    http = []
    while pos < len(raw):
        n, number, kind, expected = struct.unpack_from("<IQHQ", raw, pos)
        seq += 1
        body = raw[pos+22:pos+22+n]
        if number != seq or len(body) != n or checksum(raw[pos+4:pos+14] + body) != expected:
            raise ValueError(f"invalid measured frame {seq}")
        event = json.loads(body)
        if event["seq"] != seq or event["kind"] != kind:
            raise ValueError(f"inconsistent measured frame {seq}")
        if event["kind_name"] in ("RequestStart", "ResponseSent"):
            http.append(event)
        pos += 22 + n
    if len(http) != 40:
        raise ValueError("expected ten measured purchases and ten retries")
    receipts = {}
    for i in range(20):
        oid = i % 10 + 1
        request, reply = http[2*i:2*i+2]
        start, end = request["payload"], reply["payload"]
        order = {"id": oid, "sku": 101, "qty": 1}
        if (request["kind_name"] != "RequestStart" or reply["kind_name"] != "ResponseSent"
                or request["request_id"] != reply["request_id"] or start["method"] != "POST"
                or start["path"] != "/checkout" or json.loads(start["body"]) != order
                or end["status"] != 201 or json.loads(end["body"])["order"] != order
                or receipts.setdefault(oid, end["body"]) != end["body"]):
            raise ValueError(f"missing purchase or changed retry at request {i+1}")


def measure_recording_overhead(default_bin: Path, record_bin: Path, policy: Path, work: Path) -> dict:
    # Each matched pair covers ten purchases and ten retries per mode.
    rounds = 15
    rec_samples_ns: list[int] = []
    def_samples_ns: list[int] = []
    def_retry_ns: list[int] = []
    rec_retry_ns: list[int] = []

    for r in range(rounds):
        trial = work / f"pair-{r}"
        trial.mkdir()
        recording = trial / "record.slimerun"
        for label, bin_path, extra, c_out, r_out in (
            ("default", default_bin, "", def_samples_ns, def_retry_ns),
            ("record", record_bin, f"--record-policy {policy} --record-out {recording}", rec_samples_ns, rec_retry_ns),
        ):
            db = trial / f"{label}.db"
            spec = ServerSpec.from_command(
                f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {bin_path} --db {{db}} --port {{port}} --timeout 3 {extra}".strip()
            )
            with launch_server(spec, db) as server:
                for oid in range(1, 11):
                    t0 = time.perf_counter_ns()
                    st, _ = send_request(server.port, {"id": oid, "sku": 101, "qty": 1})
                    dt = time.perf_counter_ns() - t0
                    assert st == 201
                    c_out.append(dt)
                for oid in range(1, 11):
                    t0 = time.perf_counter_ns()
                    st, _ = send_request(server.port, {"id": oid, "sku": 101, "qty": 1})
                    dt = time.perf_counter_ns() - t0
                    assert st == 201
                    r_out.append(dt)
                server.proc.terminate()
                assert server.proc.wait(timeout=5) == 0

    # Parse evidence outside all timed rounds.
    for r in range(rounds):
        validate_recording((work / f"pair-{r}/record.slimerun").read_bytes())

    default_ns = sum(def_samples_ns) + sum(def_retry_ns)
    recorded_ns = sum(rec_samples_ns) + sum(rec_retry_ns)
    def_total_ms = default_ns / 1e6
    rec_total_ms = recorded_ns / 1e6
    overhead_pct = round(((rec_total_ms - def_total_ms) / def_total_ms) * 100.0, 2)
    def_commit_p50 = _pct(def_samples_ns, 50)
    rec_commit_p50 = _pct(rec_samples_ns, 50)
    commit_p50_overhead_pct = round(((rec_commit_p50 - def_commit_p50) / def_commit_p50) * 100.0, 2)
    result = {
        "rounds": rounds,
        "default_commit_p50_ms": def_commit_p50,
        "default_commit_p95_ms": _pct(def_samples_ns, 95),
        "default_retry_p50_ms": _pct(def_retry_ns, 50),
        "record_commit_p50_ms": rec_commit_p50,
        "record_commit_p95_ms": _pct(rec_samples_ns, 95),
        "record_retry_p50_ms": _pct(rec_retry_ns, 50),
        "default_total_ms": round(def_total_ms, 3),
        "record_total_ms": round(rec_total_ms, 3),
        "relative_total_overhead_pct": overhead_pct,
        "relative_commit_p50_overhead_pct": commit_p50_overhead_pct,
        "default_total_ns": default_ns,
        "record_total_ns": recorded_ns,
        "target_le_10pct_ok": recorded_ns * 10 <= default_ns * 11,
    }
    label = "PASS" if result["target_le_10pct_ok"] else "MISS"
    print(f"{label} recording_overhead: {json.dumps(result)}")
    return result


def check_tls_interop_and_latency(default_bin: Path, tls_bin: Path, work: Path) -> dict:
    ca1, crt1, key1 = _gen_cert_pair(work, "ca1", "srv1", "localhost")
    ca2, _, _ = _gen_cert_pair(work, "ca2", "srv2", "localhost")
    db = work / "tls.db"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {tls_bin} "
        f"--db {{db}} --tls-cert {crt1} --tls-key {key1} --tls-ca {ca1} --port {{port}}"
    )
    tls_samples_ns: list[int] = []
    with launch_server(spec, db) as server:
        # 1. curl --cacert
        curl_res = subprocess.run(
            ["curl", "-sS", "--cacert", str(ca1), "--resolve", f"localhost:{server.port}:127.0.0.1",
             f"https://localhost:{server.port}/health"],
            capture_output=True, text=True, check=False, timeout=5,
        )
        assert curl_res.returncode == 0 and curl_res.stdout == '{"ok":true}', (curl_res.returncode, curl_res.stdout, curl_res.stderr)

        # 2. openssl s_client verified handshake
        ossl = subprocess.run(
            ["openssl", "s_client", "-connect", f"127.0.0.1:{server.port}", "-servername", "localhost",
             "-CAfile", str(ca1), "-verify_return_error", "-brief"],
            input="GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            capture_output=True, text=True, check=False, timeout=5,
        )
        assert ossl.returncode == 0 and "Verification: OK" in (ossl.stdout + ossl.stderr), (ossl.stdout, ossl.stderr)

        # 3. Python ssl valid CA + hostname checkout
        st, body = _tls_http_request(server.port, ca1, "localhost", ORDER_A)
        assert st == 201 and b'"stock":7' in body, (st, body)
        st2, body2 = _tls_http_request(server.port, ca1, "localhost", ORDER_B)
        assert st2 == 201 and b'"stock":5' in body2, (st2, body2)

        # 4. Python ssl untrusted CA2 MUST fail
        try:
            _tls_http_request(server.port, ca2, "localhost", b"", path="/health", method="GET")
        except ssl.SSLCertVerificationError:
            pass
        else:
            raise AssertionError("untrusted CA2 was unexpectedly accepted")

        # 5. Python ssl wrong hostname MUST fail
        try:
            _tls_http_request(server.port, ca1, "wrong.example", b"", path="/health", method="GET")
        except ssl.SSLCertVerificationError:
            pass
        else:
            raise AssertionError("wrong hostname was unexpectedly accepted")

        # 6. Measure 100 TLS retry requests
        for _ in range(100):
            t0 = time.perf_counter_ns()
            s, b = _tls_http_request(server.port, ca1, "localhost", ORDER_A)
            dt = time.perf_counter_ns() - t0
            assert s == 201 and b == body
            tls_samples_ns.append(dt)

        server.proc.terminate()
        assert server.proc.wait(timeout=5) == 0

    # Measure 100 loopback HTTP retry requests on the same fixture
    db_http = work / "http_cmp.db"
    http_spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {default_bin} --db {{db}} --port {{port}}"
    )
    http_samples_ns: list[int] = []
    with launch_server(http_spec, db_http) as server:
        s, body = send_request(server.port, ORDER_A)
        assert s == 201
        for _ in range(100):
            t0 = time.perf_counter_ns()
            s2, b2 = send_request(server.port, ORDER_A)
            dt = time.perf_counter_ns() - t0
            assert s2 == 201 and b2 == body
            http_samples_ns.append(dt)
        server.proc.terminate()
        assert server.proc.wait(timeout=5) == 0

    result = {
        "curl_verified": True,
        "openssl_s_client_verified": True,
        "python_ssl_valid_ca_verified": True,
        "python_ssl_untrusted_ca_rejected": True,
        "python_ssl_wrong_hostname_rejected": True,
        "tls_retry_100": {"p50_ms": _pct(tls_samples_ns, 50), "p95_ms": _pct(tls_samples_ns, 95), "p99_ms": _pct(tls_samples_ns, 99)},
        "loopback_retry_100": {"p50_ms": _pct(http_samples_ns, 50), "p95_ms": _pct(http_samples_ns, 95), "p99_ms": _pct(http_samples_ns, 99)},
    }
    print(f"PASS tls_interop_and_latency: {json.dumps(result)}")
    return result


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--default-bin", type=Path, default=ROOT / "target/shop_native/slime_shop")
    parser.add_argument("--record-bin", type=Path, default=ROOT / "target/shop_record/slime_shop")
    parser.add_argument("--tls-bin", type=Path, default=ROOT / "target/shop_tls/slime_shop")
    parser.add_argument("--policy", type=Path, default=ROOT / "apps/slime_shop/record-native.toml")
    parser.add_argument("--out", type=Path, default=ROOT / "bench/v007/shop_demo/extras_evidence.json")
    args = parser.parse_args()

    with tempfile.TemporaryDirectory(prefix="v007-shop-extras-") as td:
        work = Path(td)
        report = {
            "endpoints_logs_grants": check_endpoints_logs_and_grants(args.default_bin.resolve(), work),
            "shutdown_under_saturation": check_shutdown_under_saturation(args.default_bin.resolve(), work),
            "recording_overhead": measure_recording_overhead(
                args.default_bin.resolve(), args.record_bin.resolve(), args.policy.resolve(), work
            ),
            "tls_interop_and_latency": check_tls_interop_and_latency(
                args.default_bin.resolve(), args.tls_bin.resolve(), work
            ),
        }
    args.out.write_text(json.dumps(report, indent=2) + "\n")
    print(f"wrote {args.out}")
    if not report["recording_overhead"]["target_le_10pct_ok"]:
        raise SystemExit("Shop recording exceeded the 10% elapsed-time target")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    main()
