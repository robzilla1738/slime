#!/usr/bin/env python3
"""End-to-end save-to-running `slime dev --watch` verification harness for Q08.

Waits on real JSON event lines (`ready` -> `reload` -> `reload`) instead of blind sleeps.
With `--scale-95k`, generates a 95,001-line program and enforces `--max-reload-ms`
(default 50.0 ms, matching the A29 live-reload bar) fail-closed while always printing
the measured JSON result.
"""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import selectors
import subprocess
import tempfile
import time

REPO_ROOT = Path(__file__).resolve().parents[3]


def _default_slime_bin() -> str:
    env_bin = os.environ.get("SLIME_BIN")
    if env_bin:
        return env_bin
    return str(REPO_ROOT / "target" / "release" / "slime")


def _build_source(scale_95k: bool) -> tuple[str, str, int]:
    probe_orig = "pub fn probe() -> i64 { 100i64 }\n"
    probe_mut = "pub fn probe() -> i64 { 105i64 }\n"
    if not scale_95k:
        return probe_orig, probe_mut, probe_orig.count("\n")
    chunks = [probe_orig]
    for i in range(1900):
        chunks.append(f"fn f_{i}(x: i64) -> i64 {{\n")
        for k in range(47):
            chunks.append(f"    let v{k} = x + {k}i64\n")
        chunks.append("    v46\n}\n")
    orig = "".join(chunks)
    mutated = orig.replace(probe_orig, probe_mut, 1)
    line_count = orig.count("\n")
    if line_count < 95_000:
        raise RuntimeError(f"expected >=95000 lines, generated {line_count}")
    return orig, mutated, line_count


def _parse_event_line(raw: bytes) -> dict | None:
    stripped = raw.decode("utf-8", errors="replace").strip()
    if not stripped.startswith("{"):
        return None
    try:
        obj = json.loads(stripped)
    except json.JSONDecodeError:
        return None
    return obj if isinstance(obj, dict) and "event" in obj else None


def _read_event(proc: subprocess.Popen[bytes], buf: bytearray, timeout_s: float) -> dict:
    assert proc.stdout is not None
    fd = proc.stdout.fileno()
    sel = selectors.DefaultSelector()
    sel.register(fd, selectors.EVENT_READ)
    deadline = time.monotonic() + timeout_s
    try:
        while True:
            while (nl := buf.find(b"\n")) != -1:
                line = bytes(buf[:nl])
                del buf[: nl + 1]
                obj = _parse_event_line(line)
                if obj is not None:
                    return obj
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError(f"timed out waiting for slime dev JSON event after {timeout_s:.1f}s")
            if not sel.select(timeout=rem):
                raise TimeoutError(f"timed out waiting for slime dev JSON event after {timeout_s:.1f}s")
            chunk = os.read(fd, 4096)
            if not chunk:
                if buf:
                    tail = bytes(buf)
                    buf.clear()
                    obj = _parse_event_line(tail)
                    if obj is not None:
                        return obj
                rc = proc.wait(timeout=2)
                err = proc.stderr.read().decode("utf-8", errors="replace") if proc.stderr is not None else ""
                raise RuntimeError(f"slime dev --watch closed stdout early (rc={rc}):\n{err}")
            buf.extend(chunk)
    finally:
        sel.close()


def run_watch_probe(
    slime: Path,
    *,
    scale_95k: bool = False,
    max_reload_ms: float | None = None,
    timeout_s: float = 30.0,
) -> tuple[dict, bool]:
    if not slime.is_file():
        raise SystemExit(f"error: missing slime binary: {slime}")
    if max_reload_ms is not None and (not math.isfinite(max_reload_ms) or max_reload_ms <= 0.0):
        raise ValueError(f"max_reload_ms must be finite and > 0, got {max_reload_ms!r}")

    orig, mutated, line_count = _build_source(scale_95k)
    with tempfile.TemporaryDirectory(prefix="slime_q08_dev_watch_") as td:
        tmp = Path(td)
        src = tmp / "watch_probe.slime"
        src.write_text(orig, encoding="utf-8")

        t0 = time.perf_counter()
        proc = subprocess.Popen(
            [str(slime), "dev", str(src), "--fn", "probe", "--watch", "--max-reloads", "2", "--json"],
            cwd=tmp,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        events: list[dict] = []
        buf = bytearray()
        try:
            ev0 = _read_event(proc, buf, timeout_s)
            events.append(ev0)
            if ev0.get("event") != "ready":
                raise RuntimeError(f"expected ready event, got {ev0}")
            src.write_text(mutated, encoding="utf-8")
            ev1 = _read_event(proc, buf, timeout_s)
            events.append(ev1)
            if ev1.get("event") != "reload":
                raise RuntimeError(f"expected first reload event, got {ev1}")
            src.write_text(orig, encoding="utf-8")
            ev2 = _read_event(proc, buf, timeout_s)
            events.append(ev2)
            if ev2.get("event") != "reload":
                raise RuntimeError(f"expected second reload event, got {ev2}")
            err = proc.stderr.read().decode("utf-8", errors="replace") if proc.stderr is not None else ""
            rc = proc.wait(timeout=10)
        except Exception:
            proc.kill()
            proc.communicate(timeout=5)
            raise
        finally:
            if proc.stdout is not None:
                proc.stdout.close()
            if proc.stderr is not None:
                proc.stderr.close()

        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        if rc != 0:
            raise RuntimeError(f"slime dev --watch failed (rc={rc}):\nstderr:\n{err}\nevents:\n{events}")

    results = [str(e.get("result")) for e in events if e.get("result") is not None]
    if len(results) != 3 or results[0] != "100" or results[1] != "105" or results[2] != "100":
        raise RuntimeError(f"did not observe live 100 -> 105 -> 100 reload sequence; results={results} events={events}")

    init_ms = float(events[0].get("init_ms", 0.0))
    reload_ms = [float(e["reload_ms"]) for e in events[1:]]
    if not math.isfinite(init_ms) or init_ms < 0.0:
        raise RuntimeError(f"invalid non-finite/negative init_ms: {init_ms!r}")
    if not all(math.isfinite(v) and v >= 0.0 for v in reload_ms):
        raise RuntimeError(f"invalid non-finite/negative reload_ms: {reload_ms!r}")
    worst_reload_ms = max(reload_ms)
    within_budget = max_reload_ms is None or worst_reload_ms <= max_reload_ms
    report = {
        "status": "Q08_DEV_WATCH_OK" if within_budget else "Q08_DEV_WATCH_OVER_BUDGET",
        "scale_95k": scale_95k,
        "lines": line_count,
        "elapsed_ms": elapsed_ms,
        "init_ms": init_ms,
        "reload_ms": reload_ms,
        "worst_reload_ms": worst_reload_ms,
        "max_reload_ms": max_reload_ms,
        "within_budget": within_budget,
        "swapped": [int(e.get("swapped", 0)) for e in events[1:]],
        "events": len(events),
        "results": results,
    }
    return report, within_budget


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", default=_default_slime_bin())
    ap.add_argument("--scale-95k", action="store_true")
    ap.add_argument("--max-reload-ms", type=float, default=None)
    ap.add_argument("--timeout-s", type=float, default=30.0)
    args = ap.parse_args()

    budget = args.max_reload_ms
    if args.scale_95k and budget is None:
        budget = 50.0
    report, within_budget = run_watch_probe(
        Path(args.slime).resolve(),
        scale_95k=args.scale_95k,
        max_reload_ms=budget,
        timeout_s=args.timeout_s,
    )
    print(json.dumps(report, indent=2))
    return 0 if within_budget else 1


if __name__ == "__main__":
    raise SystemExit(main())
