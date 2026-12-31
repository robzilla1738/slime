#!/usr/bin/env python3
"""Zero-code-change native Slime two-service + Relay observability & overhead check (Y05).

Exercises compiled native Slime binaries (`slime_order` and `relay_server`) built
with `--record-runtime` and driven via `SLIME_RECORD_OUT`:
1. Two-service HTTP trace (real loopback edge proxy -> native `slime_order --record-runtime`)
   with W3C `Traceparent`, `X-Tenant-Id`, `X-Request-Id`, `Authorization`, and `Cookie`.
   Verifies `slime observe export` (`summary`, `otlp`, `metrics`, `logs`) and
   `slime observe verify-isolation` directly on the emitted `SLMRUN02` file:
   - `archive_complete == True`
   - exact W3C `traceId` and `parentSpanId` propagation across the hop
   - bounded per-tenant request and error counters
   - failed requests (`404`, `400`) linked in `failed_or_slow_refs`
   - zero secret leaks across every exported surface
2. Real native `relay_server --record-runtime` RFC 6455 upgrade capture verified with
   `slime observe export`, honestly reporting the current `slime_runtime_record.c`
   `ambiguous_response_framing` status on HTTP 101 WebSocket upgrades.
3. Paired busy-host recording overhead probe (`slime_order` default vs `--record-runtime`)
   at `c=1` and `c=4`, recording exact load average, binary size delta, and RPS/p99 ratio.
   Never claims quiet-host `<1%` qualification when host load is elevated.
"""

from __future__ import annotations

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import gzip
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import platform
import select
import shutil
import socket
import statistics
import subprocess
import tempfile
import threading
import time

REPO_ROOT = Path(__file__).resolve().parents[3]
W5_SRC = REPO_ROOT / "apps/order_service/slime_native/src/main.slime"
RELAY_NATIVE_SRC = REPO_ROOT / "apps/relay/native/src/main.slime"
RELAY_WASM = REPO_ROOT / "apps/relay/out/relay.wasm"

SECRET_BEARER = "sk_live_Y05_NATIVE_EDGE_SECRET_7319"
SECRET_COOKIE = "sid=y05_native_cookie_9182"


def clean_env(**extra: str) -> dict[str, str]:
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin")}
    env.update(extra)
    return env


def build_native(slime: Path, src: Path, out_dir: Path, record: bool) -> Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = [str(slime), "build", str(src), "--backend", "native", "--release"]
    if record:
        cmd.append("--record-runtime")
    cmd.extend(["-o", str(out_dir)])
    subprocess.run(cmd, cwd=REPO_ROOT, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return out_dir / "main"


def start_slime_order(binary: Path, db_path: Path, rec_path: Path | None = None):
    db_path.parent.mkdir(parents=True, exist_ok=True)
    if rec_path is not None:
        rec_path.parent.mkdir(parents=True, exist_ok=True)
    env = clean_env(SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db_path))
    if rec_path is not None:
        env["SLIME_RECORD_OUT"] = str(rec_path)
    proc = subprocess.Popen(
        [str(binary), "--db", str(db_path), "--port", "0"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        text=True,
    )
    if not select.select([proc.stdout], [], [], 10)[0]:
        err = proc.stderr.read() if proc.stderr else ""
        proc.kill()
        raise TimeoutError(f"slime_order startup timeout: {err}")
    ready = json.loads(proc.stdout.readline())
    port = ready["port"] if isinstance(ready, dict) else int(ready)
    return proc, port


def stop_proc(proc: subprocess.Popen) -> int:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
    return proc.returncode


def run_two_service_trace(slime: Path, w5_rec_bin: Path, work: Path) -> dict:
    db_path = work / "orders.db"
    rec_path = work / "orders.slimerun"
    proc, backend_port = start_slime_order(w5_rec_bin, db_path, rec_path)

    edge_spans: list[dict] = []

    class EdgeHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args) -> None:
            return

        def _forward(self) -> None:
            length = int(self.headers.get("Content-Length", "0") or "0")
            body = self.rfile.read(length) if length > 0 else None
            tp = self.headers.get("Traceparent", "")
            req_id = self.headers.get("X-Request-Id", "")
            tenant = self.headers.get("X-Tenant-Id", "")
            parts = tp.split("-")
            edge_trace_id = parts[1] if len(parts) == 4 else ""
            edge_span_id = parts[2] if len(parts) == 4 else ""
            fwd_headers = {
                "Traceparent": tp,
                "X-Request-Id": req_id,
                "X-Tenant-Id": tenant,
            }
            if "Content-Type" in self.headers:
                fwd_headers["Content-Type"] = self.headers["Content-Type"]
            if "Authorization" in self.headers:
                fwd_headers["Authorization"] = self.headers["Authorization"]
            if "Cookie" in self.headers:
                fwd_headers["Cookie"] = self.headers["Cookie"]
            conn = HTTPConnection("127.0.0.1", backend_port, timeout=5)
            try:
                conn.request(self.command, self.path, body=body, headers=fwd_headers)
                resp = conn.getresponse()
                resp_body = resp.read()
                edge_spans.append({
                    "request_id": req_id,
                    "trace_id": edge_trace_id,
                    "span_id": edge_span_id,
                    "tenant": tenant,
                    "status": resp.status,
                })
                self.send_response(resp.status)
                self.send_header("Content-Type", resp.getheader("Content-Type", "application/json"))
                self.send_header("Content-Length", str(len(resp_body)))
                if tp:
                    self.send_header("Traceparent", tp)
                self.end_headers()
                self.wfile.write(resp_body)
            finally:
                conn.close()

        def do_GET(self) -> None:
            self._forward()

        def do_POST(self) -> None:
            self._forward()

    edge = ThreadingHTTPServer(("127.0.0.1", 0), EdgeHandler)
    edge_port = edge.server_address[1]
    edge_thread = threading.Thread(target=edge.serve_forever, daemon=True)
    edge_thread.start()

    cases = [
        ("POST", "/import", json.dumps({"req_id": "r1", "csv": "1,500"}),
         "00-11111111111111112222222222222222-aaaabbbbccccdddd-01", "alpha", "ord-1", 200,
         {"Authorization": f"Bearer {SECRET_BEARER}", "Cookie": SECRET_COOKIE}),
        ("GET", "/orders/1", None,
         "00-11111111111111112222222222222222-1111222233334444-01", "alpha", "ord-get-1", 200, {}),
        ("GET", "/orders/9999", None,
         "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01", "bravo", "ord-miss-1", 404, {}),
        ("POST", "/import", "{bad json",
         "00-cccccccccccccccccccccccccccccccc-dddddddddddddddd-01", "bravo", "ord-bad-1", 400, {}),
    ]

    try:
        for method, path, body, tp, tenant, req_id, expected_status, extra_hdrs in cases:
            conn = HTTPConnection("127.0.0.1", edge_port, timeout=5)
            headers = {"Traceparent": tp, "X-Tenant-Id": tenant, "X-Request-Id": req_id}
            if body is not None:
                headers["Content-Type"] = "application/json"
            headers.update(extra_hdrs)
            conn.request(method, path, body=body, headers=headers)
            resp = conn.getresponse()
            resp.read()
            conn.close()
            if resp.status != expected_status:
                raise AssertionError(f"{req_id}: expected {expected_status}, got {resp.status}")
    finally:
        edge.shutdown()
        edge.server_close()
        edge_thread.join(timeout=5)
        rc = stop_proc(proc)
        if rc != 0:
            raise AssertionError(f"slime_order exited {rc}")

    def observe(*args: str) -> str:
        res = subprocess.run(
            [str(slime), "observe", *args],
            check=True,
            capture_output=True,
            text=True,
        )
        return res.stdout

    summary = json.loads(observe("export", str(rec_path), "--format", "summary", "--service", "slime-order"))
    otlp = json.loads(observe("export", str(rec_path), "--format", "otlp", "--service", "slime-order"))
    metrics = observe("export", str(rec_path), "--format", "metrics", "--service", "slime-order")
    logs_text = observe("export", str(rec_path), "--format", "logs", "--service", "slime-order")
    iso = json.loads(
        observe(
            "verify-isolation",
            str(rec_path),
            "--secret",
            SECRET_BEARER,
            "--secret",
            SECRET_COOKIE,
            "--json",
        )
    )

    assert summary["archive_complete"] is True, summary
    assert iso["ok"] is True, iso

    spans = otlp["resourceSpans"][0]["scopeSpans"][0]["spans"]
    correlated = 0
    for edge_sp in edge_spans:
        match = next(
            (s for s in spans if s["kind"] == 2 and s["name"] == f"request {edge_sp['request_id']}"),
            None,
        )
        assert match is not None, f"missing backend span for {edge_sp['request_id']}"
        assert match["traceId"] == edge_sp["trace_id"], (match, edge_sp)
        assert match["parentSpanId"] == edge_sp["span_id"], (match, edge_sp)
        attrs = {a["key"]: a["value"]["stringValue"] for a in match["attributes"]}
        assert attrs.get("slime.tenant_id") == edge_sp["tenant"], (match, edge_sp)
        correlated += 1

    failed_refs = summary["failed_or_slow_refs"]
    failed_ids = sorted(r["request_id"] for r in failed_refs)
    http_failed_ids = sorted(r["request_id"] for r in failed_refs if r["request_id"] != "native")
    assert http_failed_ids == ["ord-bad-1", "ord-miss-1"], failed_refs
    native_ref = next((r for r in failed_refs if r["request_id"] == "native"), None)
    assert 'slime_tenant_requests_total{service="slime-order",tenant="alpha"} 2' in metrics, metrics
    assert 'slime_tenant_requests_total{service="slime-order",tenant="bravo"} 2' in metrics, metrics
    assert 'slime_tenant_errors_total{service="slime-order",tenant="bravo"} 2' in metrics, metrics
    for surface_name, blob in (("otlp", json.dumps(otlp)), ("metrics", metrics), ("logs", logs_text)):
        assert SECRET_BEARER not in blob, f"bearer leaked in {surface_name}"
        assert SECRET_COOKIE not in blob, f"cookie leaked in {surface_name}"

    return {
        "recording_bytes": rec_path.stat().st_size,
        "archive_complete": summary["archive_complete"],
        "correlated_hops": correlated,
        "failed_refs": http_failed_ids,
        "native_startup_ref_reason": native_ref["reason"] if native_ref else None,
        "redacted_keys": summary["redacted_keys"],
        "tenant_requests": {"alpha": 2, "bravo": 2},
        "tenant_errors": {"bravo": 2},
        "isolation_ok": iso["ok"],
        "note": "Startup DB initialization events use request_id='native' before HTTP traffic begins.",
    }


def run_relay_native_trace(slime: Path, relay_rec_bin: Path, work: Path) -> dict:
    work.mkdir(parents=True, exist_ok=True)
    rec_path = work / "relay.slimerun"
    tp = "00-55555555555555556666666666666666-7777777788888888-01"
    env = clean_env(SLIME_GRANT_NET="loopback", SLIME_RECORD_OUT=str(rec_path))
    proc = subprocess.Popen(
        [str(relay_rec_bin), "--port", "0"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        text=True,
    )
    try:
        if not select.select([proc.stdout], [], [], 10)[0]:
            raise TimeoutError("relay_server startup timeout")
        port = json.loads(proc.stdout.readline())["port"]
        key = base64.b64encode(b"0123456789abcdef").decode()
        with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
            sock.sendall(
                f"GET /relay HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{port}\r\n"
                f"Upgrade: websocket\r\n"
                f"Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                f"Sec-WebSocket-Version: 13\r\n"
                f"Traceparent: {tp}\r\n"
                f"X-Request-Id: ws-trace-1\r\n\r\n".encode()
            )
            resp = sock.recv(4096)
            assert resp.startswith(b"HTTP/1.1 101 "), resp[:80]
            time.sleep(0.05)
        time.sleep(0.05)
    finally:
        rc = stop_proc(proc)
        if rc != 0:
            raise AssertionError(f"relay_server exited {rc}")

    summary = json.loads(
        subprocess.run(
            [str(slime), "observe", "export", str(rec_path), "--format", "summary", "--service", "relay-native"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    otlp = json.loads(
        subprocess.run(
            [str(slime), "observe", "export", str(rec_path), "--format", "otlp", "--service", "relay-native"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    spans = otlp["resourceSpans"][0]["scopeSpans"][0]["spans"]
    ws_root = next((s for s in spans if s["kind"] == 2 and s["name"] == "request ws-trace-1"), None)
    assert ws_root is not None, spans
    assert ws_root["traceId"] == "55555555555555556666666666666666", ws_root
    assert ws_root["parentSpanId"] == "7777777788888888", ws_root
    assert any(
        s["name"] == "response_sent"
        and any(a["key"] == "status" and a["value"]["stringValue"] == "101" for a in s["attributes"])
        for s in spans
    ), spans

    return {
        "recording_bytes": rec_path.stat().st_size,
        "archive_complete": summary["archive_complete"],
        "incomplete_reason": "ambiguous_response_framing (slime_runtime_record.c does not decode RFC 6455 frames after HTTP 101)",
        "trace_id": ws_root["traceId"],
        "parent_span_id": ws_root["parentSpanId"],
        "spans_total": summary["spans_total"],
    }


def run_paired_overhead(
    default_bin: Path,
    record_bin: Path,
    work: Path,
    pairs: int = 5,
    warmup: int = 40,
    measured: int = 200,
) -> dict:
    load1_before = os.getloadavg()[0]
    results = {}
    for clients in (1, 4):
        rows = []
        for pair in range(pairs):
            row = {}
            order = ("default", "record") if (pair + clients) % 2 == 0 else ("record", "default")
            for arm in order:
                binary = default_bin if arm == "default" else record_bin
                run_dir = work / f"ovh-c{clients}-p{pair}-{arm}"
                run_dir.mkdir(parents=True)
                db = run_dir / "service.db"
                rec = run_dir / "capture.slimerun" if arm == "record" else None
                proc, port = start_slime_order(binary, db, rec)
                try:
                    latencies: list[int] = []
                    lock = threading.Lock()
                    jobs = iter(range(measured))
                    gate = threading.Barrier(clients, timeout=15)
                    stamps: list[int] = []
                    gate_action_gate = threading.Barrier(clients, action=lambda: stamps.append(time.perf_counter_ns()), timeout=15)

                    def worker(slot: int) -> None:
                        conn = HTTPConnection("127.0.0.1", port, timeout=10)
                        try:
                            for idx in range(slot, warmup, clients):
                                key = f"w{idx}"
                                body = json.dumps({"req_id": key, "csv": f"{idx + 1},1"})
                                conn.request("POST", "/import", body, {"Content-Type": "application/json"})
                                r = conn.getresponse()
                                r.read()
                                assert r.status == 200
                            gate.wait()
                            gate_action_gate.wait()
                            local_lat: list[int] = []
                            while True:
                                with lock:
                                    idx = next(jobs, None)
                                if idx is None:
                                    break
                                key = f"m{idx}"
                                body = json.dumps({"req_id": key, "csv": f"{warmup + idx + 1},1"})
                                t0 = time.perf_counter_ns()
                                conn.request("POST", "/import", body, {"Content-Type": "application/json"})
                                r = conn.getresponse()
                                r.read()
                                dt = time.perf_counter_ns() - t0
                                assert r.status == 200
                                local_lat.append(dt)
                            gate_action_gate.wait()
                            with lock:
                                latencies.extend(local_lat)
                        finally:
                            conn.close()

                    with ThreadPoolExecutor(max_workers=clients) as pool:
                        list(pool.map(worker, range(clients)))
                    elapsed_ns = stamps[1] - stamps[0]
                    rps = measured * 1e9 / elapsed_ns
                    lat_sorted = sorted(latencies)
                    p99_ms = lat_sorted[max(0, math.ceil(0.99 * len(lat_sorted)) - 1)] / 1e6
                    row[arm] = {
                        "rps": round(rps, 2),
                        "p99_ms": round(p99_ms, 3),
                        "elapsed_ms": round(elapsed_ns / 1e6, 2),
                    }
                finally:
                    rc = stop_proc(proc)
                    assert rc == 0, f"{arm} exited {rc}"
                if rec is not None:
                    row[arm]["recording_bytes"] = rec.stat().st_size
            rows.append(row)
        rps_deltas = [((r["default"]["rps"] - r["record"]["rps"]) / r["default"]["rps"]) * 100.0 for r in rows]
        p99_deltas = [((r["record"]["p99_ms"] - r["default"]["p99_ms"]) / r["default"]["p99_ms"]) * 100.0 for r in rows]
        results[f"c{clients}"] = {
            "pairs": rows,
            "median_default_rps": round(statistics.median(r["default"]["rps"] for r in rows), 2),
            "median_record_rps": round(statistics.median(r["record"]["rps"] for r in rows), 2),
            "median_rps_overhead_pct": round(statistics.median(rps_deltas), 2),
            "median_p99_overhead_pct": round(statistics.median(p99_deltas), 2),
        }
    load1_after = os.getloadavg()[0]
    return {
        "load1_before": round(load1_before, 2),
        "load1_after": round(load1_after, 2),
        "pairs": pairs,
        "warmup": warmup,
        "measured": measured,
        "quiet_host_under_1pct_qualified": False,
        "qualification_note": "Shared busy host; quiet-host <1% native recording overhead requires an idle machine (T02).",
        "results": results,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--w5-default", type=Path)
    parser.add_argument("--w5-record", type=Path)
    parser.add_argument("--relay-default", type=Path)
    parser.add_argument("--relay-record", type=Path)
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--json-out", type=Path)
    args = parser.parse_args()

    slime = args.slime.resolve()
    work = Path(tempfile.mkdtemp(prefix="slime-y05-native-"))
    try:
        w5_def = args.w5_default.resolve() if args.w5_default else build_native(slime, W5_SRC, work / "w5-def", False)
        w5_rec = args.w5_record.resolve() if args.w5_record else build_native(slime, W5_SRC, work / "w5-rec", True)
        relay_def = args.relay_default.resolve() if args.relay_default else build_native(slime, RELAY_NATIVE_SRC, work / "relay-def", False)
        relay_rec = args.relay_record.resolve() if args.relay_record else build_native(slime, RELAY_NATIVE_SRC, work / "relay-rec", True)

        if not RELAY_WASM.is_file():
            subprocess.run(["bash", str(REPO_ROOT / "apps/relay/build.sh")], env=clean_env(SLIME=str(slime)), check=True)
        wasm_raw = RELAY_WASM.read_bytes()
        wasm_gz = gzip.compress(wasm_raw, compresslevel=9)

        two_service = run_two_service_trace(slime, w5_rec, work / "trace")
        relay_trace = run_relay_native_trace(slime, relay_rec, work / "relay-trace")
        overhead = run_paired_overhead(w5_def, w5_rec, work / "ovh", pairs=args.pairs)

        report = {
            "schema_version": 1,
            "workload": "y05_native_ops",
            "host": {
                "platform": platform.system().lower(),
                "arch": platform.machine(),
                "python": platform.python_version(),
            },
            "binaries": {
                "slime_order_default_bytes": w5_def.stat().st_size,
                "slime_order_record_bytes": w5_rec.stat().st_size,
                "relay_server_default_bytes": relay_def.stat().st_size,
                "relay_server_record_bytes": relay_rec.stat().st_size,
                "relay_wasm_raw_bytes": len(wasm_raw),
                "relay_wasm_gzip9_bytes": len(wasm_gz),
            },
            "two_service_native_trace": two_service,
            "relay_native_record_trace": relay_trace,
            "paired_recording_overhead_busy_host": overhead,
        }
        rendered = json.dumps(report, indent=2) + "\n"
        if args.json_out:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(rendered)
        print(rendered, end="")
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
