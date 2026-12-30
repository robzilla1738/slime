"""Locate latency in native Shop. Diagnostic only, never a release score."""
import argparse
import json
import math
from pathlib import Path
import shlex
import socket
import subprocess
import sys
import tempfile
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench/v007/shop"))
from http_client import format_request, read_http_response
from launcher import ServerSpec, launch_server
from model import LedgerModel


def instrument(source):
    """Sample the server's clock in a private build. Emit only after sending."""
    markers = [
        ("    trace_seq: u64,", "    trace_seq: u64,\n    begin_ns: u64, body_ns: u64, commit_ns: u64,"),
        ("            trace_seq: 0u64,", "            trace_seq: 0u64,\n            begin_ns: 0u64, body_ns: 0u64, commit_ns: 0u64,"),
        ("    let mut stream = s", "    let accepted = Clock.now_ns()\n    let mut stream = s"),
        ('    let _ = pause_at(stop_stage, "before_begin")', '    let start = Clock.now_ns()\n    let _ = pause_at(stop_stage, "before_begin")'),
        ('    let _ = pause_at(stop_stage, "after_begin")', '    let begun = Clock.now_ns()\n    let _ = pause_at(stop_stage, "after_begin")'),
        ("    if should_commit {", "    if should_commit {\n        let ready = Clock.now_ns()"),
        ('                let _ = pause_at(stop_stage, "after_commit")', '''                m.commit_ns = Clock.now_ns() - ready
                m.body_ns = ready - begun
                m.begin_ns = begun - start
                let _ = pause_at(stop_stage, "after_commit")'''),
        ("    let _ = stream.close()", '''    let _ = stream.close()
    let handled = Clock.now_ns() - accepted
    let mut sample = String.new()
    push_u64_dec(mut sample, m.committed)
    sample.push_str(" ")
    push_u64_dec(mut sample, handled)
    sample.push_str(" ")
    push_u64_dec(mut sample, m.begin_ns)
    sample.push_str(" ")
    push_u64_dec(mut sample, m.body_ns)
    sample.push_str(" ")
    push_u64_dec(mut sample, m.commit_ns)
    println(sample.as_str())'''),
    ]
    for before, after in markers:
        if source.count(before) != 1:
            raise ValueError(f"Review probe location {before!r}")
        source = source.replace(before, after)
    return source


def measure(server, order, expected):
    start = perf_counter_ns()
    raw = format_request(order)
    opening = perf_counter_ns()
    with socket.create_connection(("127.0.0.1", server.port), timeout=6) as sock:
        connected = perf_counter_ns()
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.sendall(raw)
        sent = perf_counter_ns()
        status, _, payload = read_http_response(sock)
        received = perf_counter_ns()
    end = perf_counter_ns()
    committed, handled, begin, body, commit = map(int, server.wait_event().split())
    if (status, payload) != expected or committed != order["id"]:
        raise AssertionError((order, status, payload, committed))
    if begin + body + commit > handled:
        raise AssertionError("Inconsistent server clock sample")
    return dict(total=end-start, connect=connected-opening, send=sent-connected,
                receive=received-sent, server=handled, begin=begin, body=body, commit=commit)


def summary(rows):
    def pct(k, fraction):
        return sorted(row[k] for row in rows)[math.ceil(fraction * len(rows)) - 1] / 1e6
    return {k: dict(p50_ms=pct(k, .5), p95_ms=pct(k, .95)) for k in rows[0]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--source", type=Path, default=ROOT / "apps/slime_shop/server/main.slime")
    args = parser.parse_args()
    out = Path(tempfile.mkdtemp(prefix="shop-phases-"))
    print("Retained files", out, flush=True)
    source = out / "main.slime"
    source.write_text(instrument(args.source.read_text()))
    (out / "slime.toml").write_text('[package]\nname = "main"\nedition = "0.4"\n')
    subprocess.run([args.slime.resolve(), "build", source, "--backend", "native", "--release",
                    "-o", out], check=True, stdout=subprocess.DEVNULL)
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {shlex.quote(str(out/'main'))} --db {{db}} --port {{port}}")
    rounds = []
    for index in range(15):
        db = out / f"round-{index}.db"
        model = LedgerModel()
        rows = []
        with launch_server(spec, db) as server:
            for key in range(1, 11):
                order = dict(id=key, sku=101, qty=1)
                rows.append(measure(server, order, model.post(order)))
            server.proc.terminate()
            if server.proc.wait(timeout=5):
                raise RuntimeError("Shop did not exit cleanly")
        model.check(db)
        rounds.append(rows)
    results = dict(all=summary([r for group in rounds for r in group]),
                   warm=summary([r for group in rounds for r in group[1:]]))
    (out / "phases.json").write_text(json.dumps(dict(samples_ns=rounds, summary=results), indent=2))
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
