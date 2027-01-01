#!/usr/bin/env python3
"""End-to-end save-to-running `slime dev --watch` verification harness for Q08."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time


def _read_events(stdout: str) -> list[dict]:
    events: list[dict] = []
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(obj, dict) and "event" in obj:
            events.append(obj)
    return events


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True)
    args = ap.parse_args()
    slime = Path(args.slime).resolve()
    if not slime.is_file():
        raise SystemExit(f"error: missing slime binary: {slime}")

    with tempfile.TemporaryDirectory(prefix="slime_q08_dev_watch_") as td:
        tmp = Path(td)
        src = tmp / "watch_probe.slime"
        orig = "pub fn probe() -> i64 { 100i64 }\n"
        mutated = "pub fn probe() -> i64 { 105i64 }\n"
        src.write_text(orig, encoding="utf-8")

        t0 = time.perf_counter()
        proc = subprocess.Popen(
            [str(slime), "dev", str(src), "--fn", "probe", "--watch", "--max-reloads", "2", "--json"],
            cwd=tmp,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            # Give initial compile/run a moment; fail immediately if binary crashed or exited early.
            time.sleep(0.8)
            if proc.poll() is not None:
                out, err = proc.communicate(timeout=5)
                raise RuntimeError(
                    f"slime dev --watch exited prematurely (rc={proc.returncode}):\nstdout:\n{out}\nstderr:\n{err}"
                )
            src.write_text(mutated, encoding="utf-8")
            time.sleep(0.8)
            if proc.poll() is not None:
                out, err = proc.communicate(timeout=5)
                raise RuntimeError(
                    f"slime dev --watch exited after first mutation (rc={proc.returncode}):\nstdout:\n{out}\nstderr:\n{err}"
                )
            src.write_text(orig, encoding="utf-8")
            out, err = proc.communicate(timeout=20)
        except Exception:
            proc.kill()
            proc.communicate(timeout=5)
            raise

        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        if proc.returncode != 0:
            raise RuntimeError(f"slime dev --watch failed (rc={proc.returncode}):\nstdout:\n{out}\nstderr:\n{err}")

        events = _read_events(out)
        results = [str(e.get("result")) for e in events if e.get("result") is not None]
        if len(events) < 3:
            raise RuntimeError(f"expected >=3 JSON dev events (init + 2 reloads), got {len(events)}:\n{out}")
        if not any("100" in r for r in results[:1]) or not any("105" in r for r in results[1:]) or not any("100" in r for r in results[-1:]):
            raise RuntimeError(f"did not observe live 100 -> 105 -> 100 reload sequence; results={results} events={events}")

        print(json.dumps({
            "status": "Q08_DEV_WATCH_OK",
            "elapsed_ms": elapsed_ms,
            "events": len(events),
            "results": results,
        }, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
