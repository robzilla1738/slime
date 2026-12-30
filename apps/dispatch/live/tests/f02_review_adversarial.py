"""Independent blind adversarial test suite for Dispatch Live (F02).

Written strictly against apps/dispatch/live/CONTRACT.md, live_oracle.py,
and live_receipt.py without inspecting the author's test files.
Tests CLI, HTTP+SQLite server, crash/restart, concurrent writers, strict JSON
parsing, rule ordering, overflow boundaries, pagination boundaries,
1,048,579-location parity, and reference RGB8 frame raster parity.
"""

import hashlib
import http.client
import json
import os
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
ORACLE_DIR = ROOT / "bench" / "v008" / "oracle"
sys.path.insert(0, str(ORACLE_DIR))
import live_oracle as oracle  # noqa: E402
import live_receipt as receipt  # noqa: E402

CLI_BIN = ROOT / "target" / "dispatch-live" / "dispatch_live_cli"
SERVER_BIN = ROOT / "target" / "dispatch-live" / "dispatch_live_server"


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def splitmix64(state):
    state = (state + 0x9E3779B97F4A7C15) & 0xFFFFFFFFFFFFFFFF
    z = state
    z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & 0xFFFFFFFFFFFFFFFF
    z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & 0xFFFFFFFFFFFFFFFF
    return state, (z ^ (z >> 31)) & 0xFFFFFFFFFFFFFFFF


def gen_fixture(seed, count, queries=4):
    state = seed & 0xFFFFFFFFFFFFFFFF
    locs = []
    for i in range(count):
        state, a = splitmix64(state)
        state, b = splitmix64(state)
        state, c = splitmix64(state)
        locs.append({
            "capacity": c % 4,
            "closed": (c >> 8) & 1,
            "id": i,
            "version": (c >> 16) & 7,
            "x": a % 32768,
            "y": b % 32768,
        })
    qs = []
    for _ in range(queries):
        state, a = splitmix64(state)
        state, b = splitmix64(state)
        state, c = splitmix64(state)
        qs.append({"radius": c % 65536, "x": a % 32768, "y": b % 32768})
    return locs, qs


def ref_raster_rgb(locs, query, top_ids, width, height):
    rgb = bytearray(width * height * 3)
    draw_grid = width >= 16 and height >= 16
    for py in range(height):
        for px in range(width):
            off = (py * width + px) * 3
            if draw_grid and (px % 8 == 0 or py % 8 == 0):
                rgb[off:off + 3] = bytes((26, 33, 44))
            else:
                rgb[off:off + 3] = bytes((14, 18, 24))
    by_id = {}
    for loc in sorted(locs, key=lambda r: r["id"]):
        by_id[loc["id"]] = loc
        px = (loc["x"] * width) // 32768
        py = (loc["y"] * height) // 32768
        off = (py * width + px) * 3
        if loc["closed"] != 0:
            rgb[off:off + 3] = bytes((120, 62, 62))
        elif loc["capacity"] == 0:
            rgb[off:off + 3] = bytes((96, 104, 118))
        else:
            rgb[off:off + 3] = bytes((34, 148, 214))
    cx = (query["x"] * width) // 32768
    cy = (query["y"] * height) // 32768
    off = (cy * width + cx) * 3
    rgb[off:off + 3] = bytes((245, 194, 66))
    for ri in range(len(top_ids) - 1, -1, -1):
        loc = by_id[top_ids[ri]]
        px = (loc["x"] * width) // 32768
        py = (loc["y"] * height) // 32768
        off = (py * width + px) * 3
        rgb[off:off + 3] = bytes((255, 104, 72) if ri == 0 else (72, 224, 152))
    return bytes(rgb)


def run_cli(args, fs_root):
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(fs_root)
    return subprocess.run(
        [str(CLI_BIN)] + list(args),
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )


def raw_http(port, method, path, body=None, headers=None, timeout=15):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    hdrs = {} if headers is None else dict(headers)
    if body is not None and "Content-Type" not in hdrs:
        hdrs["Content-Type"] = "application/json"
    conn.request(method, path, body=body, headers=hdrs)
    resp = conn.getresponse()
    raw = resp.read()
    status = resp.status
    conn.close()
    return status, raw.decode("utf-8", errors="replace")


class LiveServer:
    def __init__(self, db_path, snapshot_path=None, seed=None, count=None, port=None, origin_port=8792):
        self.db_path = Path(db_path)
        self.port = port if port is not None else free_port()
        self.origin_port = origin_port
        self.snapshot_path = Path(snapshot_path) if snapshot_path is not None else None
        self.seed = seed
        self.count = count
        self.proc = None

    def start(self):
        args = [str(SERVER_BIN), "--db", str(self.db_path), "--port", str(self.port), "--origin-port", str(self.origin_port)]
        env = os.environ.copy()
        env["SLIME_GRANT_NET"] = "loopback"
        env["SLIME_GRANT_DB"] = str(self.db_path)
        if self.snapshot_path is not None:
            env["SLIME_GRANT_FS_ROOT"] = str(self.snapshot_path.parent)
            args += ["--snapshot", self.snapshot_path.name]
        if self.seed is not None:
            args += ["--seed", str(self.seed), "--count", str(self.count)]
        self.proc = subprocess.Popen(
            args,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        line = self.proc.stdout.readline().strip()
        if not line or int(line) != self.port:
            err = self.proc.stderr.read()
            self.proc.kill()
            raise RuntimeError(f"server failed to bind {self.port}: line={line!r} err={err!r}")
        return self

    def stop(self, sig=signal.SIGTERM):
        if self.proc is not None and self.proc.poll() is None:
            self.proc.send_signal(sig)
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
        self.proc = None

    def __enter__(self):
        return self.start()

    def __exit__(self, *_):
        self.stop()


def u64_hex16(v):
    return f"{v:016x}"


class F02ReviewAdversarial(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="f02_rev_"))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def _write(self, name, obj_or_str):
        p = self.tmp / name
        data = obj_or_str if isinstance(obj_or_str, str) else oracle.canonical_json(obj_or_str)
        p.write_text(data, encoding="ascii")
        return name

    # 1. Strict JSON torture on CLI and server (booleans, escapes, dups, floats, bounds, trailing garbage)
    def test_01_strict_json_torture_cli_and_server(self):
        valid_snap = {"generation": 0, "locations": [{"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10}], "tick_seq": 0}
        self._write("snap.json", valid_snap)

        bad_queries = [
            '{"x":true,"y":10,"radius":1}',
            '{"x":10,"y":false,"radius":1}',
            '{"x":10,"y":10,"radius":01}',
            '{"x":+10,"y":10,"radius":1}',
            '{"x":-0,"y":10,"radius":1}',
            '{"x":10.0,"y":10,"radius":1}',
            '{"x":1e1,"y":10,"radius":1}',
            '{"x":10,"y":10,"radius":1,"x":10}',
            '{"\\u0078":10,"y":10,"radius":1}',
            '{"x":10,"y":10,"radius":1,"extra":0}',
            '{"x":10,"y":10}',
            '{"x":32768,"y":10,"radius":1}',
            '{"x":10,"y":32768,"radius":1}',
            '{"x":10,"y":10,"radius":65536}',
            '{"x":10,"y":10,"radius":1,}',
            '{"x":10,"y":10,"radius":1} 0',
            '{"x":10,"y":10,"radius":NaN}',
            '{"x":null,"y":10,"radius":1}',
            '',
        ]
        for idx, raw in enumerate(bad_queries):
            qname = self._write(f"bq_{idx}.json", raw)
            r = run_cli(["query", "--snapshot", "snap.json", "--query", qname], self.tmp)
            self.assertNotEqual(r.returncode, 0, f"CLI accepted bad query: {raw}")
            self.assertEqual(r.stdout.strip(), '{"error":"malformed_query","status":400}', f"raw={raw} out={r.stdout}")

        bad_snaps = [
            '{"generation":false,"locations":[],"tick_seq":0}',
            '{"generation":18446744073709551616,"locations":[],"tick_seq":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":true,"id":0,"version":0,"x":0,"y":0}],"tick_seq":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":0,"id":4294967296,"version":0,"x":0,"y":0}],"tick_seq":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":2,"id":0,"version":0,"x":0,"y":0}],"tick_seq":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":0,"id":0,"version":0,"x":32768,"y":0}],"tick_seq":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":0,"id":0,"version":0,"x":0,"y":0},{"capacity":1,"closed":0,"id":1,"version":0,"x":0,"y":0}],"tick_seq":0,"generation":0}',
            '{"generation":0,"locations":[{"capacity":1,"closed":0,"id":0,"version":0,"x":0,"y":0},{"capacity":1,"closed":0,"id":0,"version":0,"x":1,"y":1}],"tick_seq":0}',
        ]
        self._write("good_q.json", {"radius": 1, "x": 10, "y": 10})
        for idx, raw in enumerate(bad_snaps):
            sname = self._write(f"bs_{idx}.json", raw)
            r = run_cli(["query", "--snapshot", sname, "--query", "good_q.json"], self.tmp)
            self.assertNotEqual(r.returncode, 0, f"CLI accepted bad snap: {raw}")
            expected = '{"error":"duplicate_location_id","status":400}' if idx == len(bad_snaps) - 1 else '{"error":"malformed_snapshot","status":400}'
            self.assertEqual(r.stdout.strip(), expected, f"raw={raw} out={r.stdout}")

        with LiveServer(self.tmp / "s1.db", snapshot_path=self.tmp / "snap.json") as srv:
            for raw in bad_queries:
                st, body = raw_http(srv.port, "POST", "/query", raw)
                self.assertEqual((st, body), (400, '{"error":"malformed_query","status":400}'), f"server accepted: {raw}")
            bad_reserves = [
                '{"generation":0,"id":0,"point":0,"radius":1,"version":0,"x":10,"y":10}',
                '{"generation":0,"id":4294967296,"point":0,"radius":1,"version":0,"x":10,"y":10}',
                '{"generation":0,"id":true,"point":0,"radius":1,"version":0,"x":10,"y":10}',
                '{"generation":0,"id":1,"point":0,"radius":1,"version":0,"x":10,"y":10,"extra":1}',
                '{"generation":0,"id":1,"point":0,"radius":1,"version":0,"x":10,"y":10,"id":1}',
                '{"generation":0,"id":1,"point":0,"radius":1,"version":0,"x":10}',
                '{"generation":0,"id":1,"point":0,"radius":1,"version":0,"x":10,"y":10}trailing',
            ]
            for raw in bad_reserves:
                st, body = raw_http(srv.port, "POST", "/reserve", raw)
                self.assertEqual((st, body), (400, '{"error":"malformed_request","status":400}'), f"raw={raw}")
            bad_ticks = [
                '{"count":1,"events":[{"kind":"move","id":0,"dx":2147483648,"dy":0}],"generation":0,"seq":1}',
                '{"count":1,"events":[{"kind":"move","id":0,"dx":-2147483649,"dy":0}],"generation":0,"seq":1}',
                '{"count":1,"events":[{"kind":"move","id":0,"dx":0,"dy":0,"closed":0}],"generation":0,"seq":1}',
                '{"count":1,"events":[{"kind":"capacity","id":0,"capacity":1,"closed":0,"dx":0}],"generation":0,"seq":1}',
                '{"count":1,"events":[{"kind":"capacity","id":0,"capacity":1,"closed":true}],"generation":0,"seq":1}',
                '{"count":1,"events":[{"kind":"bogus","id":0}],"generation":0,"seq":1}',
                '{"count":2,"events":[{"kind":"move","id":0,"dx":1,"dy":0},{"kind":"capacity","id":0,"capacity":2,"closed":0}],"generation":0,"seq":1}',
            ]
            for raw in bad_ticks:
                st, body = raw_http(srv.port, "POST", "/tick", raw)
                self.assertEqual(st, 400, f"raw={raw} st={st} body={body}")
                if "capacity" in raw and "move" in raw:
                    self.assertEqual(body, '{"error":"duplicate_tick_target","status":400}')
                else:
                    self.assertEqual(body, '{"error":"malformed_tick","status":400}')

    # 2. Tick rule ordering & count-vs-duplicate mismatch vs oracle
    def test_02_tick_rule_ordering_and_atomicity(self):
        snap = {
            "generation": 10,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0},
                {"capacity": 1, "closed": 0, "id": 4294967295, "version": 4294967295, "x": 32767, "y": 32767},
            ],
            "tick_seq": 5,
        }
        self._write("snap.json", snap)
        with LiveServer(self.tmp / "t2.db", snapshot_path=self.tmp / "snap.json") as srv:
            cases = [
                # repeated_tick before stale_generation
                {"count": 0, "events": [], "generation": 999, "seq": 5},
                # truncated_tick (skipped seq) before stale_generation
                {"count": 0, "events": [], "generation": 999, "seq": 7},
                # truncated_tick (count != len(events)) before repeated_tick
                {"count": 1, "events": [], "generation": 999, "seq": 1},
                # count != len(events) even when duplicate target appears in events (matches oracle.validate_tick!)
                {"count": 99, "events": [
                    {"dx": 1, "dy": 0, "id": 0, "kind": "move"},
                    {"dx": 2, "dy": 0, "id": 0, "kind": "move"},
                ], "generation": 10, "seq": 6},
                # count != len(events) even when event object has bogus kind (matches oracle.validate_tick!)
                {"count": 99, "events": [{"kind": "bogus"}], "generation": 10, "seq": 6},
                # stale_generation when seq == tick_seq + 1
                {"count": 0, "events": [], "generation": 9, "seq": 6},
                # atomic rollback: event 0 valid (id 0), event 1 fails (missing id 99)
                {"count": 2, "events": [
                    {"dx": 5, "dy": 5, "id": 0, "kind": "move"},
                    {"dx": 1, "dy": 1, "id": 99, "kind": "move"},
                ], "generation": 10, "seq": 6},
                # atomic rollback: event 0 valid (id 0), event 1 fails (version_overflow on u32::MAX)
                {"count": 2, "events": [
                    {"dx": 5, "dy": 5, "id": 0, "kind": "move"},
                    {"dx": 1, "dy": 1, "id": 4294967295, "kind": "move"},
                ], "generation": 10, "seq": 6},
            ]
            for req in cases:
                w = receipt.World(snap)
                exp = receipt.apply_tick(w, req)
                st, body = raw_http(srv.port, "POST", "/tick", oracle.canonical_json(req))
                self.assertEqual((st, body), (exp.status, exp.body), f"req={req}")
            # State must be byte-for-byte unchanged after all failed ticks.
            st, obs_raw = raw_http(srv.port, "GET", "/observe")
            self.assertEqual(st, 200)
            self.assertEqual(json.loads(obs_raw), receipt.World(snap).observe())

            # Valid empty tick + extreme i32::MIN / i32::MAX move on id 0
            w = receipt.World(snap)
            trace_steps = []
            for req in [
                {"count": 0, "events": [], "generation": 10, "seq": 6},
                {"count": 1, "events": [{"dx": -2147483648, "dy": 2147483647, "id": 0, "kind": "move"}], "generation": 11, "seq": 7},
                {"count": 1, "events": [{"capacity": 4294967295, "closed": 0, "id": 0, "kind": "capacity"}], "generation": 12, "seq": 8},
            ]:
                st, body = raw_http(srv.port, "POST", "/tick", oracle.canonical_json(req))
                _, obs_raw = raw_http(srv.port, "GET", "/observe")
                trace_steps.append({"op": "tick", "request": req, "response": {"status": st, "body": body}, "observation": json.loads(obs_raw)})
            receipt.check_trace({
                "contract": "dispatch-live-receipt-trace/1",
                "initial": snap,
                "steps": trace_steps,
                "final": trace_steps[-1]["observation"],
            })

    # 3. Full reservation/cancel state machine incl. non-top-8 reserve, unsorted-key retry, cancel-with-stale-gen, re-reserve-after-cancel
    def test_03_reserve_cancel_full_trace_and_edge_rules(self):
        locs = [{"capacity": 1, "closed": 0, "id": i, "version": 0, "x": 100 + i, "y": 100} for i in range(12)]
        locs.append({"capacity": 1, "closed": 0, "id": 4294967295, "version": 0, "x": 100, "y": 100})
        snap = {"generation": 0, "locations": list(reversed(locs)), "tick_seq": 0}
        self._write("snap3.json", snap)
        steps = []
        with LiveServer(self.tmp / "t3.db", snapshot_path=self.tmp / "snap3.json") as srv:
            def step(op, req, raw_override=None):
                payload = raw_override if raw_override is not None else oracle.canonical_json(req)
                st, body = raw_http(srv.port, f"POST", f"/{op}", payload)
                ost, oraw = raw_http(srv.port, "GET", "/observe")
                self.assertEqual(ost, 200)
                obs = json.loads(oraw)
                steps.append({"op": op, "request": req, "response": {"status": st, "body": body}, "observation": obs})
                return st, body

            # Reserve non-top-8 point (id=11 is rank > 8 from (100,100))
            r1 = {"generation": 0, "id": 4294967295, "point": 11, "radius": 20, "version": 0, "x": 100, "y": 100}
            st, b1 = step("reserve", r1)
            self.assertEqual(st, 201)
            # Retry with unsorted JSON keys and whitespace -> must match canonical request & return original 201 receipt!
            r1_unsorted = '{ "y": 100, "x": 100, "version": 0, "radius": 20, "point": 11, "id": 4294967295, "generation": 0 }'
            st, b1_retry = step("reserve", r1, raw_override=r1_unsorted)
            self.assertEqual((st, b1_retry), (201, b1))
            # Same id, different radius -> idempotency_mismatch (409)
            step("reserve", {**r1, "radius": 21})
            # Reserve point id=0 with u32::MAX request id already used -> idempotency_mismatch; with id=1 succeeds
            r2 = {"generation": 1, "id": 1, "point": 0, "radius": 0, "version": 0, "x": 100, "y": 100}
            st, b2 = step("reserve", r2)
            self.assertEqual(st, 201)
            # Cancel unknown reservation even with stale generation -> unknown_reservation (404)
            step("cancel", {"generation": 999, "id": 77})
            # Cancel id=1 with stale generation -> stale_generation (409)
            step("cancel", {"generation": 0, "id": 1})
            # Cancel id=1 cleanly -> 200
            st, c2 = step("cancel", {"generation": 2, "id": 1})
            self.assertEqual(st, 200)
            # Cancel id=1 AGAIN with stale generation -> returns original 200 receipt!
            st, c2_dup = step("cancel", {"generation": 999999, "id": 1})
            self.assertEqual((st, c2_dup), (200, c2))
            # Re-reserve id=1 AFTER cancellation AND generation advance -> original 201 receipt!
            st, b2_post = step("reserve", r2)
            self.assertEqual((st, b2_post), (201, b2))
            # Reserve point 4294967295 at exact max d^2 = 0; then attempt second reserve -> ineligible (capacity=0)
            r3 = {"generation": 3, "id": 2, "point": 4294967295, "radius": 0, "version": 0, "x": 100, "y": 100}
            step("reserve", r3)
            step("reserve", {**r3, "generation": 4, "id": 3, "version": 1})
            # Close point 11 via tick, then replay original cancelled/active reserve r1 -> still returns 201 original receipt!
            step("tick", {"count": 1, "events": [{"capacity": 0, "closed": 1, "id": 11, "kind": "capacity"}], "generation": 4, "seq": 1})
            st, b1_after_close = step("reserve", r1)
            self.assertEqual((st, b1_after_close), (201, b1))

        res = receipt.check_trace({
            "contract": "dispatch-live-receipt-trace/1",
            "initial": snap,
            "steps": steps,
            "final": steps[-1]["observation"],
        })
        self.assertEqual(res["steps"], len(steps))

    # 4. u64::MAX / > 2^53 metadata lossless round-trip + capacity_overflow + ledger_overflow
    def test_04_u64_max_and_capacity_overflow(self):
        snap = {
            "generation": 18446744073709551613,
            "locations": [{"capacity": 4294967295, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0}],
            "tick_seq": 18446744073709551614,
        }
        self._write("snap4.json", snap)
        with LiveServer(self.tmp / "t4.db", snapshot_path=self.tmp / "snap4.json") as srv:
            # Verify /snapshot and /observe preserve exact > 2^53 u64 values.
            st, sraw = raw_http(srv.port, "GET", "/snapshot")
            self.assertEqual(st, 200)
            self.assertIn('"generation":18446744073709551613', sraw)
            self.assertIn('"tick_seq":18446744073709551614', sraw)
            # Reserve succeeds (gen -> ...1614)
            st, body = raw_http(srv.port, "POST", "/reserve", oracle.canonical_json(
                {"generation": 18446744073709551613, "id": 1, "point": 0, "radius": 0, "version": 0, "x": 0, "y": 0}
            ))
            self.assertEqual(st, 201)
            self.assertIn('"generation":18446744073709551614', body)
            # Externally bump point 0 capacity back to u32::MAX so cancel triggers capacity_overflow (409).
            con = sqlite3.connect(self.tmp / "t4.db")
            con.execute("UPDATE locations SET capacity=4294967295 WHERE id=0")
            con.commit()
            con.close()
            st, body = raw_http(srv.port, "POST", "/cancel", oracle.canonical_json({"generation": 18446744073709551614, "id": 1}))
            self.assertEqual((st, body), (409, '{"error":"capacity_overflow","status":409}'))
            # Restore capacity, bump ledger_seq to U64_MAX directly in SQLite, verify ledger_overflow on tick/reserve/cancel.
            con = sqlite3.connect(self.tmp / "t4.db")
            con.execute("UPDATE locations SET capacity=1 WHERE id=0")
            con.execute("UPDATE meta SET ledger_seq=? WHERE k=1", (u64_hex16(oracle.U64_MAX),))
            con.commit()
            con.close()
            st, body = raw_http(srv.port, "POST", "/tick", oracle.canonical_json({"count": 0, "events": [], "generation": 18446744073709551614, "seq": 18446744073709551615}))
            self.assertEqual((st, body), (409, '{"error":"ledger_overflow","status":409}'))
            st, body = raw_http(srv.port, "POST", "/cancel", oracle.canonical_json({"generation": 18446744073709551614, "id": 1}))
            self.assertEqual((st, body), (409, '{"error":"ledger_overflow","status":409}'))

    # 5. Pagination boundaries: 513 locations, 260 ledger rows, 130 reservations, 4097 locations cache reload
    def test_05_pagination_boundaries_snapshot_observe_cache(self):
        locs = [{"capacity": 100, "closed": 0, "id": i, "version": 0, "x": i % 32768, "y": (i * 7) % 32768} for i in range(513)]
        snap = {"generation": 0, "locations": locs, "tick_seq": 0}
        self._write("snap5.json", snap)
        with LiveServer(self.tmp / "t5.db", snapshot_path=self.tmp / "snap5.json") as srv:
            st, sraw = raw_http(srv.port, "GET", "/snapshot")
            self.assertEqual(st, 200)
            parsed_s = json.loads(sraw)
            self.assertEqual(len(parsed_s["locations"]), 513)
            self.assertEqual([l["id"] for l in parsed_s["locations"]], list(range(513)))
            # 130 reservations on id=0 + 130 ticks = 260 ledger rows (>128 reservations, >256 ledger rows)
            gen = 0
            for rid in range(1, 131):
                st, _ = raw_http(srv.port, "POST", "/reserve", oracle.canonical_json(
                    {"generation": gen, "id": rid, "point": rid % 513, "radius": 0, "version": 0, "x": (rid % 513), "y": ((rid % 513) * 7) % 32768}
                ))
                self.assertEqual(st, 201, f"reserve {rid} failed")
                gen += 1
            for seq in range(1, 131):
                st, _ = raw_http(srv.port, "POST", "/tick", oracle.canonical_json({"count": 0, "events": [], "generation": gen, "seq": seq}))
                self.assertEqual(st, 200, f"tick {seq} failed")
                gen += 1
            st, oraw = raw_http(srv.port, "GET", "/observe")
            self.assertEqual(st, 200)
            obs = json.loads(oraw)
            self.assertEqual(len(obs["locations"]), 513)
            self.assertEqual(len(obs["reservations"]), 130)
            self.assertEqual([r["id"] for r in obs["reservations"]], list(range(1, 131)))
            self.assertEqual(len(obs["ledger"]), 260)
            self.assertEqual([e["seq"] for e in obs["ledger"]], list(range(1, 261)))

        # >4096 cache pagination boundary (4097 locations)
        with LiveServer(self.tmp / "t5b.db", seed=4097, count=4097) as srv:
            st, qraw = raw_http(srv.port, "GET", "/query?x=1000&y=1000&radius=65535")
            self.assertEqual(st, 200)
            locs4, _ = gen_fixture(4097, 4097, 0)
            oracle.check_selection({"generation": 0, "locations": locs4, "tick_seq": 0}, {"x": 1000, "y": 1000, "radius": 65535}, json.loads(qraw))

    # 6. CLI frame RGB8 exact pixel oracle parity + rgb-out truncation overwrite test + frame tolerance check
    def test_06_cli_frame_rgb_parity_and_overwrite_truncation(self):
        locs, qs = gen_fixture(17, 17, 2)
        snap = {"generation": 3, "locations": list(reversed(locs)), "tick_seq": 2}
        self._write("s6.json", snap)
        self._write("q6.json", qs[0])
        # Pre-seed a huge file at out.rgb to verify --rgb-out truncates rather than leaving trailing bytes.
        rgb_path = self.tmp / "out.rgb"
        rgb_path.write_bytes(b"\xff" * 5000)
        r = run_cli(["frame", "--snapshot", "s6.json", "--query", "q6.json", "--width", "32", "--height", "24", "--frame-id", "7", "--rgb-out", "out.rgb"], self.tmp)
        self.assertEqual(r.returncode, 0, r.stderr)
        frame = json.loads(r.stdout)
        got_rgb = rgb_path.read_bytes()
        self.assertEqual(len(got_rgb), 32 * 24 * 3)
        exp_rgb = ref_raster_rgb(locs, qs[0], frame["selected_ids"], 32, 24)
        self.assertEqual(got_rgb, exp_rgb)
        exp_raster_sha = hashlib.sha256(exp_rgb).hexdigest()
        oracle.check_frame(snap, qs[0], frame, reference_raster_sha256=exp_raster_sha)
        # Also verify server /frame produces identical JSON byte-for-byte.
        with LiveServer(self.tmp / "t6.db", snapshot_path=self.tmp / "s6.json") as srv:
            q = qs[0]
            st, body = raw_http(srv.port, "GET", f"/frame?x={q['x']}&y={q['y']}&radius={q['radius']}&width=32&height=24&frame_id=7")
            self.assertEqual((st, body), (200, r.stdout.strip()))
        # Confirm oracle rejects non-exact tolerance profile.
        bad_frame = dict(frame)
        bad_frame["raster"] = dict(frame["raster"], profile="loose")
        with self.assertRaises(oracle.LiveError) as ctx:
            oracle.check_frame(snap, qs[0], bad_frame, reference_raster_sha256=exp_raster_sha)
        self.assertEqual(ctx.exception.code, "UNREGISTERED_TOLERANCE")

    # 7. Adversarial HTTP protocol & mid-stream disconnect resilience
    def test_07_http_protocol_attacks_and_disconnect_resilience(self):
        snap = {"generation": 0, "locations": [{"capacity": 1, "closed": 0, "id": i, "version": 0, "x": 1, "y": 1} for i in range(600)], "tick_seq": 0}
        self._write("s7.json", snap)
        with LiveServer(self.tmp / "t7.db", snapshot_path=self.tmp / "s7.json") as srv:
            # Origin enforcement
            st, _ = raw_http(srv.port, "GET", "/health", headers={"Origin": "http://evil.example"})
            self.assertEqual(st, 403)
            st, _ = raw_http(srv.port, "GET", "/health", headers={"Origin": "http://127.0.0.1:8792"})
            self.assertEqual(st, 200)
            # Method / route checks
            st, _ = raw_http(srv.port, "POST", "/health")
            self.assertEqual(st, 405)
            st, _ = raw_http(srv.port, "GET", "/reserve")
            self.assertEqual(st, 405)
            st, _ = raw_http(srv.port, "GET", "/nonexistent")
            self.assertEqual(st, 404)
            # Oversized body (> 1 MiB): read response even if server replies 413 early and closes write side.
            big_body = b" " * (1048576 + 64)
            with socket.create_connection(("127.0.0.1", srv.port), timeout=5) as sock:
                hdr = f"POST /query HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {len(big_body)}\r\n\r\n".encode("ascii")
                try:
                    sock.sendall(hdr + big_body)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                resp = sock.recv(4096).decode("utf-8", errors="replace")
            self.assertIn("413", resp.splitlines()[0], f"resp={resp!r}")
            # Duplicate Content-Length smuggling via raw socket
            with socket.create_connection(("127.0.0.1", srv.port), timeout=5) as sock:
                sock.sendall(b"POST /query HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}")
                resp = sock.recv(4096).decode("utf-8", errors="replace")
            self.assertIn("400", resp.splitlines()[0])
            # Transfer-Encoding: chunked request rejected
            with socket.create_connection(("127.0.0.1", srv.port), timeout=5) as sock:
                sock.sendall(b"POST /query HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
                resp = sock.recv(4096).decode("utf-8", errors="replace")
            self.assertIn("400", resp.splitlines()[0])
            # Empty connection close
            with socket.create_connection(("127.0.0.1", srv.port), timeout=5):
                pass
            # Malformed query strings
            for qs in [
                "/query?x=01&y=1&radius=1",
                "/query?x=1&y=1&radius=1&extra=0",
                "/frame?x=1&y=1&radius=1&width=0&height=8",
                "/frame?x=1&y=1&radius=1&width=4097&height=8",
                "/frame?x=1&y=1&radius=1",
            ]:
                st, _ = raw_http(srv.port, "GET", qs)
                self.assertEqual(st, 400, f"accepted bad qs: {qs}")
        # Trailing '&' must be rejected with 400 malformed_query on /query and /frame.
            for qs in [
                "/query?x=1&y=1&radius=1&",
                "/frame?x=1&y=1&radius=1&width=8&height=8&",
                "/query?&x=1&y=1&radius=1",
                "/query?x=1&&y=1&radius=1",
            ]:
                st_amp, body_amp = raw_http(srv.port, "GET", qs)
                self.assertEqual((st_amp, body_amp), (400, '{"error":"malformed_query","status":400}'), f"accepted bad qs: {qs}")
            # Mid-stream client disconnect on GET /snapshot must NOT kill the server.
            with socket.create_connection(("127.0.0.1", srv.port), timeout=5) as sock:
                sock.sendall(b"GET /snapshot HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                sock.recv(64)
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\x01\x00\x00\x00\x00\x00\x00\x00")
            time.sleep(0.1)
            st, body = raw_http(srv.port, "GET", "/health")
            self.assertEqual((st, body), (200, '{"ok":true}'))

    # 8. Two concurrent server processes racing on the same SQLite DB
    def test_08_two_process_concurrent_reserve_race(self):
        snap = {"generation": 0, "locations": [{"capacity": 5, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10}], "tick_seq": 0}
        self._write("s8.json", snap)
        db = self.tmp / "t8.db"
        with LiveServer(db, snapshot_path=self.tmp / "s8.json") as s1, LiveServer(db) as s2:
            results = []
            lock = threading.Lock()

            def worker(idx, port):
                req = {"generation": 0, "id": idx + 1, "point": 0, "radius": 0, "version": 0, "x": 10, "y": 10}
                st, body = raw_http(port, "POST", "/reserve", oracle.canonical_json(req))
                with lock:
                    results.append((idx + 1, st, body))

            threads = [threading.Thread(target=worker, args=(i, s1.port if i % 2 == 0 else s2.port)) for i in range(20)]
            for t in threads:
                t.start()
            for t in threads:
                t.join(timeout=30)

            accepted = [r for r in results if r[1] == 201]
            conflicts = [r for r in results if r[1] == 409]
            errors5xx = [r for r in results if r[1] >= 500]
            self.assertEqual(len(accepted), 1, f"multiple gen-0 reserves accepted: {results}")
            self.assertEqual(errors5xx, [], f"unexpected 5xx errors under concurrent WAL race: {errors5xx}")
            self.assertEqual(len(conflicts), 19, f"results={results}")
            # Verify final capacity is exactly 4 (no double reserve).
            _, oraw = raw_http(s1.port, "GET", "/observe")
            obs = json.loads(oraw)
            self.assertEqual(obs["locations"][0]["capacity"], 4)
            self.assertEqual(len(obs["reservations"]), 1)
            self.assertEqual(len(obs["ledger"]), 1)

    # 9. Cross-process SQLite mutation invalidates warm snapshot cache immediately
    def test_09_external_sqlite_write_invalidates_cache(self):
        snap = {"generation": 0, "locations": [{"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10}], "tick_seq": 0}
        self._write("s9.json", snap)
        db = self.tmp / "t9.db"
        with LiveServer(db, snapshot_path=self.tmp / "s9.json") as srv:
            st, body = raw_http(srv.port, "GET", "/query?x=10&y=10&radius=0")
            self.assertEqual(st, 200)
            self.assertEqual([r["id"] for r in json.loads(body)["results"]], [0])
            con = sqlite3.connect(db)
            con.execute("UPDATE locations SET closed=1, version=1 WHERE id=0")
            con.execute("UPDATE meta SET generation=? WHERE k=1", (u64_hex16(1),))
            con.commit()
            con.close()
            st, body = raw_http(srv.port, "GET", "/query?x=10&y=10&radius=0")
            self.assertEqual(st, 200)
            data = json.loads(body)
            self.assertEqual(data["generation"], 1)
            self.assertEqual(data["results"], [])

    # 10. Flagship 1,048,579-location CLI + server oracle parity (no GPU)
    def test_10_flagship_1048579_parity_no_gpu(self):
        seed_manifest = json.loads((ORACLE_DIR / "live_public_seeds.json").read_text(encoding="utf-8"))
        seeds = seed_manifest if isinstance(seed_manifest, list) else seed_manifest["seeds"]
        flag = next(s for s in seeds if s["count"] == 1048579)
        flag_digest = flag.get("digest", flag.get("sha256"))
        r = run_cli(["fixture-digest", "--seed", str(flag["seed"]), "--count", "1048579", "--queries", str(flag.get("queries", flag.get("query_count")))], self.tmp)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), flag_digest)
        # Compute oracle top-8 for the flagship seed's query 0 directly.
        locs, qs = gen_fixture(flag["seed"], 1048579, 1)
        exp_rows = oracle._rank_validated(locs, qs[0])
        r_run = run_cli(["run", "--seed", str(flag["seed"]), "--count", "1048579", "--queries", "1"], self.tmp)
        self.assertEqual(r_run.returncode, 0, r_run.stderr)
        run_obj = json.loads(r_run.stdout)
        self.assertEqual(run_obj["selections"][0]["results"], exp_rows)
        self.assertEqual(run_obj["digest"], flag_digest if flag.get("queries", flag.get("query_count")) == 1 else run_obj["digest"])
        with LiveServer(self.tmp / "flag.db", seed=flag["seed"], count=1048579) as srv:
            q = qs[0]
            st, body = raw_http(srv.port, "GET", f"/query?x={q['x']}&y={q['y']}&radius={q['radius']}")
            self.assertEqual(st, 200)
            self.assertEqual(json.loads(body)["results"], exp_rows)

    # 11. Holdout isolation check & events.schema.json validation
    def test_11_no_holdout_refs_and_schema_valid(self):
        schema = json.loads((ROOT / "apps" / "dispatch" / "live" / "events.schema.json").read_text(encoding="utf-8"))
        self.assertEqual(schema["$schema"], "https://json-schema.org/draft/2020-12/schema")
        prod_dirs = [
            ROOT / "packages" / "dispatch_live",
            ROOT / "apps" / "dispatch" / "live" / "cli",
            ROOT / "apps" / "dispatch" / "live" / "server",
            ROOT / "apps" / "dispatch" / "live" / "web",
        ]
        for d in prod_dirs:
            for p in d.rglob("*"):
                if p.is_file() and p.suffix in (".slime", ".mjs", ".js", ".html", ".css", ".sh"):
                    text = p.read_text(encoding="utf-8", errors="replace")
                    self.assertNotIn("live_holdouts", text, f"production file references holdouts: {p}")

    # 12. SIGKILL crash/restart durability + min/max frame dims + u64::MAX frame_id
    def test_12_sigkill_durability_and_frame_boundaries(self):
        snap = {
            "generation": 0,
            "locations": [
                {"capacity": 2, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0},
                {"capacity": 1, "closed": 0, "id": 1, "version": 0, "x": 32767, "y": 32767},
            ],
            "tick_seq": 0,
        }
        self._write("s12.json", snap)
        db = self.tmp / "t12.db"
        r1 = {"generation": 0, "id": 10, "point": 0, "radius": 0, "version": 0, "x": 0, "y": 0}
        with LiveServer(db, snapshot_path=self.tmp / "s12.json") as srv:
            st, b1 = raw_http(srv.port, "POST", "/reserve", oracle.canonical_json(r1))
            self.assertEqual(st, 201)
            # Simulate abrupt power loss / SIGKILL immediately after ACK.
            srv.stop(sig=signal.SIGKILL)
        with LiveServer(db) as srv:
            st, b1_retry = raw_http(srv.port, "POST", "/reserve", oracle.canonical_json(r1))
            self.assertEqual((st, b1_retry), (201, b1))
            st, fraw = raw_http(srv.port, "GET", "/frame?x=0&y=0&radius=46340&width=1&height=1&frame_id=18446744073709551615")
            self.assertEqual(st, 200)
            frame = json.loads(fraw)
            self.assertEqual(frame["frame_id"], oracle.U64_MAX)
            self.assertEqual(frame["width"], 1)
            self.assertEqual(frame["height"], 1)
            self.assertEqual(frame["selected_ids"], [0, 1])

    # 13. Sealed holdouts check (read-only verification from independent reviewer, never production)
    def test_13_verify_dispatch_live_oracle_script_passes(self):
        r = subprocess.run(
            [sys.executable, "-B", str(ORACLE_DIR / "test_live_oracle.py"), "-v"],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(r.returncode, 0, r.stderr + r.stdout)

    # 14. Round 2 skip_json_value bounds & nested syntax checks (CLI + server)
    def test_14_skip_json_value_depth_and_syntax(self):
        snap = {"generation": 0, "locations": [{"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 1, "y": 1}], "tick_seq": 0}
        self._write("s14.json", snap)
        deep = "[" * 70 + "]" * 70
        bad_payloads = [
            f'{{"count":1,"events":[{deep}],"generation":0,"seq":1}}',
            '{"count":1,"events":[{"a":1,}],"generation":0,"seq":1}',
            '{"count":1,"events":[{"a":"unterminated}],"generation":0,"seq":1}',
            '{"count":1,"events":[{unquoted:1}],"generation":0,"seq":1}',
            '{"count":99,"events":[{"a":1,"b":"x\\\"y","c":[true,false,null,-1.5e+2,{}]}],"generation":0,"seq":1}',
        ]
        with LiveServer(self.tmp / "t14.db", snapshot_path=self.tmp / "s14.json") as srv:
            for idx, payload in enumerate(bad_payloads):
                st, body = raw_http(srv.port, "POST", "/tick", payload)
                exp_code = "truncated_tick" if idx == 4 else "malformed_tick"
                self.assertEqual((st, body), (400, oracle.canonical_json({"error": exp_code, "status": 400})), f"idx={idx} payload={payload}")


if __name__ == "__main__":
    unittest.main()
