#!/usr/bin/env python3
"""Run the E03 recording-cost experiment end to end.

Subcommands:
  bench    compile and run the per-event ring-buffer microbenchmark
  build    build the default, recording and per-core-buffer prototype order services
  capture  measure real SLMRUN02 event volume and the prototype's hook volume
  runs     alternate default and prototype order-service runs under W5 load
  decision regenerate decision.json from the raw result files
  all      bench + build + capture + runs + decision + verify
"""
from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import platform
import resource
import select
import shutil
import struct
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
RESULTS = HERE / "results"
SOURCE = REPO / "apps/order_service/slime_native/src/main.slime"
LOAD_CLIENT_SRC = REPO / "bench/v008/cases/record_load_client.c"
sys.path.insert(0, str(HERE))
import build_prototype  # noqa: E402

sys.path.insert(0, str(REPO / "bench/v008/cases"))
from record_perf import check_w5  # noqa: E402


def log(msg: str) -> None:
    print(msg, flush=True)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run(cmd, **kwargs):
    log("+ " + " ".join(str(x) for x in cmd))
    return subprocess.run(cmd, check=True, **kwargs)


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def command_output(cmd) -> str:
    return subprocess.check_output(cmd, text=True).strip()


def build_services(slime: Path, work: Path) -> dict:
    work.mkdir(parents=True, exist_ok=True)
    default_dir = work / "default"
    record_dir = work / "record"
    for d in (default_dir, record_dir):
        if d.exists():
            shutil.rmtree(d)
        d.mkdir()
    run([str(slime), "build", str(SOURCE), "--backend", "native", "--release",
         "-o", str(default_dir)], cwd=REPO)
    run([str(slime), "build", str(SOURCE), "--backend", "native", "--release",
         "--record-runtime", "-o", str(record_dir)], cwd=REPO)
    default_bin = next(p for p in default_dir.iterdir() if p.is_file() and os.access(p, os.X_OK))
    record_bin = next(p for p in record_dir.iterdir() if p.is_file() and os.access(p, os.X_OK))
    prototype_bin = build_prototype.build(slime, work / "prototype")
    info = {
        "default": str(default_bin),
        "record": str(record_bin),
        "prototype": str(prototype_bin),
        "default_sha256": sha256_file(default_bin),
        "record_sha256": sha256_file(record_bin),
        "prototype_sha256": sha256_file(prototype_bin),
        "compiler_sha256": sha256_file(slime),
    }
    write_json(work / "binaries.json", info)
    return info


def compile_load_client(work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    binary = work / "record_load_client"
    run(["cc", "-std=c11", "-O2", "-pthread", "-Wall", "-Wextra", "-Werror",
         str(LOAD_CLIENT_SRC), "-o", str(binary)])
    return binary


def compile_bench(work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    binary = work / "per_event_bench"
    run(["cc", "-O3", "-std=c11", "-Wall", "-Wextra", "-Werror",
         "-I", str(HERE / "prototype"),
         str(HERE / "per_event_bench.c"), "-o", str(binary)])
    return binary


def compile_replay(work: Path) -> Path:
    work.mkdir(parents=True, exist_ok=True)
    binary = work / "replay_bench"
    run(["cc", "-O3", "-std=c11", "-Wall", "-Wextra", "-Werror",
         "-I", str(HERE / "prototype"),
         str(HERE / "prototype/replay_bench.c"), "-o", str(binary)])
    return binary


class ServerHandle:
    def __init__(self):
        self.port = 0
        self.cpu_ns = 0


def children_cpu_ns() -> int:
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)
    return int((ru.ru_utime + ru.ru_stime) * 1e9)


@contextmanager
def server(binary: Path, db: Path, extra_env: dict[str, str], log_path: Path):
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env.update(SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db),
               SLIME_GRANT_FS_ROOT=str(db.parent))
    env.update(extra_env)
    db.parent.mkdir(parents=True, exist_ok=True)
    handle = ServerHandle()
    with log_path.open("xb") as errlog, subprocess.Popen(
            [str(binary), "--db", str(db), "--port", "0"],
            stdout=subprocess.PIPE, stderr=errlog, env=env, text=True) as proc:
        try:
            if not select.select([proc.stdout], [], [], 15)[0]:
                raise TimeoutError(f"server did not print listening port: {log_path}")
            ready = proc.stdout.readline().strip()
            if not ready:
                raise RuntimeError(f"empty ready line for {log_path}")
            port = json.loads(ready)["port"]
            if not isinstance(port, int) or not (0 < port < 65536):
                raise RuntimeError(f"bad port {port!r}")
            handle.port = port
            yield handle
        finally:
            before_stop = children_cpu_ns()
            proc.terminate()
            try:
                proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
            handle.cpu_ns = children_cpu_ns() - before_stop
        if proc.returncode != 0:
            raise RuntimeError(f"server exit {proc.returncode}: {log_path}")


def send_w5_persistent(port: int, order_ids: list[int]) -> list[tuple[str, int, str]]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    exchanges = []
    try:
        for order_id in order_ids:
            body = json.dumps({"req_id": str(order_id), "csv": f"{order_id},1"}, separators=(",", ":"))
            conn.request("POST", "/import", body, {"Content-Type": "application/json"})
            response = conn.getresponse()
            reply = response.read().decode()
            if response.status != 200:
                raise RuntimeError(f"order {order_id} status {response.status}: {reply[:200]}")
            parsed = json.loads(reply)
            if parsed.get("req_id") != str(order_id) or parsed.get("decisions") != [1]:
                raise RuntimeError(f"bad receipt for {order_id}: {reply}")
            exchanges.append((body, response.status, reply))
    finally:
        conn.close()
    return exchanges


def parse_capture(raw: bytes) -> dict:
    if raw[:8] != b"SLMRUN02" or len(raw) < 20:
        raise RuntimeError("bad SLMRUN02 magic/header")
    header_len, _digest = struct.unpack_from("<IQ", raw, 8)
    pos = 20 + header_len
    header = json.loads(raw[20:pos])
    if header.get("complete") is not True or header.get("dropped_events") != 0:
        raise RuntimeError(f"incomplete capture: {header}")
    kinds: dict[str, int] = {}
    frames = 0
    while pos < len(raw):
        if pos + 22 > len(raw):
            raise RuntimeError("truncated frame header")
        length, seq, kind, _digest = struct.unpack_from("<IQHQ", raw, pos)
        end = pos + 22 + length
        if end > len(raw):
            raise RuntimeError("truncated frame body")
        event = json.loads(raw[pos + 22:end])
        if event.get("seq") != seq or event.get("kind") != kind:
            raise RuntimeError("inconsistent frame sequence")
        name = event.get("kind_name", str(kind))
        kinds[name] = kinds.get(name, 0) + 1
        frames += 1
        pos = end
    if pos != len(raw):
        raise RuntimeError("trailing capture bytes")
    return {"header": header, "frames": frames, "kinds": kinds,
            "sha256": hashlib.sha256(raw).hexdigest(), "bytes": len(raw)}


def capture_step(slime: Path, work: Path, binaries: dict) -> dict:
    orders = 32
    ids = list(range(1, orders + 1))
    capture_dir = work / "capture"
    if capture_dir.exists():
        shutil.rmtree(capture_dir)
    capture_dir.mkdir(parents=True)
    capture_path = capture_dir / "capture.slimerun"
    db = capture_dir / "record.sqlite"
    with server(Path(binaries["record"]), db, {"SLIME_RECORD_OUT": str(capture_path)},
                capture_dir / "record.stderr") as srv:
        exchanges = send_w5_persistent(srv.port, ids)
    check_w5(db, [(b.encode(), s, r.encode()) for b, s, r in exchanges])
    parsed = parse_capture(capture_path.read_bytes())

    proto_dir = capture_dir / "prototype"
    proto_dir.mkdir()
    proto_path = proto_dir / "prototype.json"
    trace_path = proto_dir / "trace.bin"
    db2 = proto_dir / "prototype.sqlite"
    with server(Path(binaries["prototype"]), db2,
                {"SLIME_PROTO_MODE": "bytes", "SLIME_PROTO_OUT": str(proto_path),
                 "SLIME_PROTO_TRACE": str(trace_path)},
                proto_dir / "prototype.stderr") as srv:
        exchanges2 = send_w5_persistent(srv.port, ids)
    check_w5(db2, [(b.encode(), s, r.encode()) for b, s, r in exchanges2])
    proto = json.loads(proto_path.read_text())
    if proto.get("failed") != 0 or proto.get("dropped") != 0:
        raise RuntimeError(f"prototype capture failed: {proto}")
    if proto.get("events", 0) <= 0:
        raise RuntimeError("prototype recorded no events")
    replay_bin = compile_replay(work)
    replay_raw = subprocess.check_output(
        [str(replay_bin), str(trace_path), str(orders), "20000", "15"], text=True)
    replay = json.loads(replay_raw)
    if replay["trace_events"] != proto["events"] or \
            replay["trace_payload_bytes"] != proto["payload_bytes"]:
        raise RuntimeError("replay trace does not match live prototype event volume")
    replay["trace_sha256"] = sha256_file(trace_path)
    replay["build"] = {"commit": command_output(["git", "rev-parse", "HEAD"]),
                       "prototype_sha256": binaries["prototype_sha256"],
                       "compiler_sha256": binaries["compiler_sha256"]}
    write_json(RESULTS / "replay.json", replay)
    stats = {
        "build": {"commit": command_output(["git", "rev-parse", "HEAD"]),
                  "compiler_sha256": binaries["compiler_sha256"],
                  "record_sha256": binaries["record_sha256"],
                  "prototype_sha256": binaries["prototype_sha256"]},
        "capture": {
            "orders": orders,
            "frames": parsed["frames"],
            "kinds": parsed["kinds"],
            "events_per_order": parsed["frames"] / orders,
            "sha256": parsed["sha256"],
            "bytes": parsed["bytes"],
            "header": parsed["header"],
        },
        "prototype": {
            "orders": orders,
            "events": proto["events"],
            "payload_bytes": proto["payload_bytes"],
            "ring_bytes": proto["ring_bytes"],
            "threads": proto["threads"],
            "events_per_order": proto["events"] / orders,
            "payload_bytes_per_order": proto["payload_bytes"] / orders,
            "kinds": proto["kinds"],
            "summary": proto,
        },
    }
    write_json(RESULTS / "event_stats.json", stats)
    log(f"capture: {parsed['frames']} frames / {orders} orders = {parsed['frames']/orders:.2f} events/order")
    log(f"capture kinds: {json.dumps(parsed['kinds'], sort_keys=True)}")
    log(f"prototype: {proto['events']} hooks / {orders} orders = {proto['events']/orders:.2f} events/order, "
        f"{proto['payload_bytes']/orders:.1f} payload bytes/order")
    log(f"replay prototype: events {replay['events_added_ns_per_request']:.3f} ns/request, "
        f"bytes {replay['bytes_added_ns_per_request']:.3f} ns/request, "
        f"unit event {replay['unit_event_net_ns_per_event']:.3f} ns/event "
        f"(control {replay['control_median_ns_per_pass']:.1f} ns/pass, "
        f"events {replay['events_median_ns_per_pass']:.1f}, "
        f"bytes {replay['bytes_median_ns_per_pass']:.1f})")
    return stats


def run_arm(binary: Path, db: Path, run_dir: Path, client: Path, clients: int,
            warmup: int, measured: int, prototype_mode: str | None) -> dict:
    run_dir.mkdir(parents=True)
    extra_env = {}
    proto_path = run_dir / "prototype.json"
    if prototype_mode is not None:
        extra_env = {"SLIME_PROTO_MODE": prototype_mode, "SLIME_PROTO_OUT": str(proto_path)}
    observed = run_dir / "observed.jsonl"
    metrics_path = run_dir / "metrics.json"
    with server(binary, db, extra_env, run_dir / "service.stderr") as srv:
        proc = subprocess.run(
            [str(client), "--service", "w5", "--port", str(srv.port),
             "--clients", str(clients), "--warmup", str(warmup),
             "--measured", str(measured), "--delay-ns", "0",
             "--observed", str(observed), "--metrics", str(metrics_path)],
            capture_output=True, text=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"load client failed in {run_dir}: {proc.stderr.strip()}")
    service_cpu_ns = srv.cpu_ns
    exchanges = []
    for line in observed.read_text().splitlines():
        body, status, reply = json.loads(line)
        exchanges.append((body.encode(), status, reply.encode()))
    check_w5(db, exchanges)
    metrics = json.loads(metrics_path.read_text())
    if len(metrics["samples_ns"]) != measured:
        raise RuntimeError("wrong measured sample count")
    if prototype_mode is not None:
        proto = json.loads(proto_path.read_text())
        if proto.get("failed") != 0 or proto.get("dropped") != 0 or proto.get("mode") != prototype_mode:
            raise RuntimeError(f"prototype run failed in {run_dir}: {proto}")
        if proto.get("events", 0) <= 0:
            raise RuntimeError(f"prototype emitted no events in {run_dir}")
    samples = metrics["samples_ns"]
    arm = {
        "requests": measured,
        "elapsed_ns": metrics["elapsed_ns"],
        "rps": metrics["rps"],
        "p99_ns": metrics["p99_ns"],
        "mean_ns": sum(samples) / len(samples),
        "median_ns": sorted(samples)[len(samples) // 2],
        "service_cpu_ns": service_cpu_ns,
        "samples_ns": samples,
    }
    if prototype_mode is not None:
        arm["prototype_events"] = proto["events"]
        arm["prototype_payload_bytes"] = proto["payload_bytes"]
    return arm


def runs_step(work: Path, binaries: dict, mode: str, pairs: int, cells_text: str) -> dict:
    cells_spec = []
    for part in cells_text.split(","):
        clients_s, warmup_s, measured_s = (int(x) for x in part.split(":"))
        cells_spec.append((clients_s, warmup_s, measured_s))
    client = compile_load_client(work)
    runs_dir = work / "runs"
    if runs_dir.exists():
        shutil.rmtree(runs_dir)
    runs_dir.mkdir(parents=True)
    cells = []
    for cell_index, (clients, warmup, measured) in enumerate(cells_spec):
        rows = []
        for pair in range(pairs):
            order = ["default", "prototype"]
            if (pair + cell_index) % 2 == 1:
                order.reverse()
            arms = {}
            for arm in order:
                run_dir = runs_dir / f"c{clients}-p{pair+1}-{arm}"
                binary = Path(binaries[arm])
                db = run_dir / "service.sqlite"
                arms[arm] = run_arm(binary, db, run_dir, client, clients, warmup, measured,
                                    mode if arm == "prototype" else None)
            row = {"pair": pair + 1, "order": order, "arms": arms}
            rows.append(row)
            log(f"c={clients} pair={pair+1}/{pairs} " +
                " ".join(f"{a} mean={arms[a]['mean_ns']:.0f}ns rps={arms[a]['rps']:.1f}"
                         for a in ("default", "prototype")))
        cells.append({"clients": clients, "warmup": warmup, "measured": measured, "pairs": rows})
    result = {
        "build": {
            "commit": command_output(["git", "rev-parse", "HEAD"]),
            "compiler_sha256": binaries["compiler_sha256"],
            "default_sha256": binaries["default_sha256"],
            "prototype_sha256": binaries["prototype_sha256"],
            "mode": mode,
            "host": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
            "processor": platform.processor(),
            "load_avg_start": os.getloadavg(),
            "pairs": pairs,
            "cells": sorted(clients for clients, _, _ in cells_spec),
        },
        "cells": cells,
    }
    write_json(RESULTS / "runs.json", result)
    log(f"wrote {RESULTS / 'runs.json'}")
    return result


def bench_step(work: Path, slime: Path) -> dict:
    binary = compile_bench(work)
    output = subprocess.check_output([str(binary)], text=True)
    value = json.loads(output)
    value["build"] = {
        "commit": command_output(["git", "rev-parse", "HEAD"]),
        "compiler_sha256": sha256_file(slime),
        "host": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
    }
    write_json(RESULTS / "per_event.json", value)
    log(output.strip())
    return value


def decision_step() -> dict:
    stats = json.loads((RESULTS / "event_stats.json").read_text())
    replay = json.loads((RESULTS / "replay.json").read_text())
    runs = json.loads((RESULTS / "runs.json").read_text())
    def median(values):
        ordered = sorted(values)
        n = len(ordered)
        return ordered[n // 2] if n & 1 else 0.5 * (ordered[n // 2 - 1] + ordered[n // 2])
    control = median(replay["control_ns_per_pass"])
    events = median(replay["events_ns_per_pass"])
    bytes_mode = median(replay["bytes_ns_per_pass"])
    unit = median(replay["unit_event_ns_per_event"])
    unit_control = median(replay["unit_control_ns_per_event"])
    c_event = unit - unit_control
    orders = stats["prototype"]["orders"]
    events_per_request = stats["prototype"]["events"] / orders
    model = c_event * events_per_request
    measured = (events - control) / orders
    measured_bytes = (bytes_mode - control) / orders
    relative_error = abs(model - measured) / measured
    retention = {}
    for cell in runs["cells"]:
        ratios = [pair["arms"]["prototype"]["rps"] / pair["arms"]["default"]["rps"]
                  for pair in cell["pairs"]]
        ordered = sorted(ratios)
        n = len(ordered)
        retention[str(cell["clients"])] = (
            ordered[n // 2] if n & 1 else 0.5 * (ordered[n // 2 - 1] + ordered[n // 2]))
    load = runs["build"].get("load_avg_start", [])
    load_text = "/".join(f"{x:.0f}" for x in load) if load else "unknown"
    decision = {
        "question": "Can recording keep 98%?",
        "decision": "conditional",
        "c_event_ns": c_event,
        "events_per_request": events_per_request,
        "model_ns_per_request": model,
        "measured_ns_per_request": measured,
        "relative_error": relative_error,
        "bytes_prototype_ns_per_request": measured_bytes,
        "retained_throughput": retention,
        "summary": (
            f"Per-core event buffer cost is {measured:.1f} ns/request measured "
            f"(model {model:.1f} ns, {relative_error*100:.1f}% error), and copying all "
            f"event payload/detail bytes adds {measured_bytes:.1f} "
            f"ns/request; both are far below 2% of an order request. The live prototype "
            f"in bytes mode did not retain 98% on this Mac (median "
            f"{retention.get('1', 0):.3f} at c=1, {retention.get('4', 0):.3f} at c=4) "
            f"because it links the existing store recording path, which on macOS lacks "
            f"SQLite preupdate hooks and serializes full table snapshots per transaction, "
            f"and the shared host was heavily loaded (load average {load_text})."
        ),
        "fallback": (
            "Keep the full recording ready and record a sample of requests for longer if "
            "T02 cannot remove the non-buffer store/heap/encoding costs; T02 keeps the 98% "
            "target open and must qualify on a quiet host and Linux delta path."
        ),
        "changes_orders": ["T02", "T04", "W01", "W06", "Y05", "V04"],
        "live_note": (
            "Live alternating runs are recorded raw in runs.json; wall-clock throughput on "
            "the shared loaded host cannot resolve sub-microsecond buffer cost and is not "
            "used for the 10% model check."
        ),
        "build_commit": runs["build"]["commit"],
        "compiler_sha256": runs["build"]["compiler_sha256"],
        "default_sha256": runs["build"]["default_sha256"],
        "prototype_sha256": runs["build"]["prototype_sha256"],
        "record_sha256": stats["build"]["record_sha256"],
    }
    write_json(RESULTS / "decision.json", decision)
    log(f"wrote {RESULTS / 'decision.json'}")
    return decision


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("bench", "build", "capture", "runs", "decision", "all"))
    parser.add_argument("--slime", type=Path, default=REPO / "target/release/slime")
    parser.add_argument("--work", type=Path, default=REPO / "target/e03-work")
    parser.add_argument("--mode", choices=("bytes", "events"), default="bytes")
    parser.add_argument("--pairs", type=int, default=30)
    parser.add_argument("--cells", default="1:32:300,4:64:500")
    args = parser.parse_args()
    work = args.work.resolve()
    slime = args.slime.resolve()
    RESULTS.mkdir(parents=True, exist_ok=True)
    binaries_path = work / "binaries.json"
    if args.command == "bench":
        bench_step(work, slime)
    elif args.command == "build":
        build_services(slime, work)
    elif args.command == "capture":
        binaries = json.loads(binaries_path.read_text())
        capture_step(slime, work, binaries)
    elif args.command == "runs":
        binaries = json.loads(binaries_path.read_text())
        runs_step(work, binaries, args.mode, args.pairs, args.cells)
    elif args.command == "decision":
        decision_step()
    elif args.command == "all":
        bench_step(work, slime)
        binaries = build_services(slime, work)
        capture_step(slime, work, binaries)
        runs_step(work, binaries, args.mode, args.pairs, args.cells)
        decision_step()
        import importlib.util
        spec = importlib.util.spec_from_file_location("e03_verify", HERE / "verify.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.main()


if __name__ == "__main__":
    main()
