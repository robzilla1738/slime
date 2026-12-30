#!/usr/bin/env python3
"""Proof-first end-to-end acceptance suite for Dispatch Live scalar product (F02).

Validates the CLI, durable HTTP+SQLite server, replayable receipt trace,
1,048,579-location scalar execution (no GPU), lost-response retry, stale-read
recovery, crash/restart, and canonical failure handling against the separate
F01 wide-integer oracle and independent receipt checker.

Never imports or reads bench/v008/oracle/live_holdouts/.
"""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "bench/v008/oracle"))

import live_oracle as oracle  # noqa: E402
import live_receipt as receipt  # noqa: E402

CLI_BIN = Path(os.environ.get("DISPATCH_LIVE_CLI", ROOT / "target/dispatch-live/dispatch_live_cli"))
SERVER_BIN = Path(os.environ.get("DISPATCH_LIVE_SERVER", ROOT / "target/dispatch-live/dispatch_live_server"))
ORIGIN = "http://127.0.0.1:8792"


def read_port(proc, timeout=30):
    if not select.select([proc.stdout], [], [], timeout)[0]:
        raise TimeoutError(f"server failed to print port within {timeout}s")
    line = proc.stdout.readline().strip()
    assert line, f"server exited early with code {proc.poll()}"
    return int(line)


@contextmanager
def run_server(db, binary=SERVER_BIN, snapshot=None, seed=None, count=None, extra_args=(), origin_port=8792):
    args = [str(binary), "--db", str(db), "--port", "0", "--origin-port", str(origin_port)]
    if snapshot is not None:
        args.extend(["--snapshot", str(snapshot)])
    if seed is not None:
        args.extend(["--seed", str(seed)])
    if count is not None:
        args.extend(["--count", str(count)])
    args.extend(extra_args)
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if snapshot is not None:
        sp = Path(snapshot).resolve()
        env["SLIME_GRANT_FS_ROOT"] = str(sp.parent)
        args[args.index(str(snapshot))] = sp.name
    with subprocess.Popen(args, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            port = read_port(proc)
            assert port > 1024, f"invalid port {port}"
            yield proc, port
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def http_req(port, method, path, body=None, origin=ORIGIN, timeout=30):
    payload = body if (body is None or isinstance(body, (str, bytes))) else oracle.canonical_json(body)
    headers = {"Origin": origin, "Content-Type": "application/json"}
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)) as conn:
        conn.request(method, path, payload, headers)
        with conn.getresponse() as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, raw


def write_snapshot(tmp, snapshot, name="snapshot.json"):
    path = tmp / name
    path.write_text(oracle.canonical_json(snapshot), encoding="ascii")
    return path


class DispatchLiveControlTests(unittest.TestCase):
    """Passing control: F01 oracle and contract files are intact."""

    def test_contract_and_oracle_control(self):
        seeds = json.loads((ROOT / "bench/v008/oracle/live_public_seeds.json").read_text())
        self.assertEqual(len(seeds["seeds"]), 11)
        ex = json.loads((ROOT / "apps/dispatch/live/examples.json").read_text())
        self.assertTrue(receipt.check_trace(ex["trace"]))
        self.assertTrue(oracle.check_selection(ex["snapshot"], ex["query"], ex["selection"]))


class DispatchLiveCliTests(unittest.TestCase):
    """CLI proofs sharing packages/dispatch_live with server and browser."""

    def test_cli_fixture_digests_match_all_public_seeds(self):
        self.assertTrue(CLI_BIN.is_file(), f"missing CLI binary at {CLI_BIN}")
        seeds = json.loads((ROOT / "bench/v008/oracle/live_public_seeds.json").read_text())["seeds"]
        for entry in seeds:
            proc = subprocess.run(
                [
                    str(CLI_BIN),
                    "fixture-digest",
                    "--seed",
                    str(entry["seed"]),
                    "--count",
                    str(entry["count"]),
                    "--queries",
                    str(entry["queries"]),
                ],
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertEqual(proc.returncode, 0, f"{entry['name']}: {proc.stderr}{proc.stdout}")
            self.assertEqual(proc.stdout.strip(), entry["digest"], f"seed mismatch for {entry['name']}")

    def test_cli_query_tick_frame_and_compaction_match_oracle(self):
        self.assertTrue(CLI_BIN.is_file(), f"missing CLI binary at {CLI_BIN}")
        snapshot = {
            "generation": 0,
            "locations": [
                {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
                {"capacity": 2, "closed": 1, "id": 5, "version": 0, "x": 10, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
                {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 0, "y": 0},
                {"capacity": 1, "closed": 0, "id": 4294967295, "version": 0, "x": 32767, "y": 32767},
            ],
            "tick_seq": 0,
        }
        with tempfile.TemporaryDirectory() as work:
            tmp = Path(work).resolve()
            snap_path = write_snapshot(tmp, snapshot)
            for query in [
                {"x": 10, "y": 10, "radius": 1},
                {"x": 0, "y": 0, "radius": 0},
                {"x": 0, "y": 0, "radius": 46340},
                {"x": 0, "y": 0, "radius": 65535},
                {"x": 32767, "y": 32767, "radius": 0},
                {"x": 100, "y": 100, "radius": 0},
            ]:
                qpath = tmp / "query.json"
                qpath.write_text(oracle.canonical_json(query), encoding="ascii")
                env = dict(os.environ, SLIME_GRANT_FS_ROOT=str(tmp))
                proc = subprocess.run(
                    [str(CLI_BIN), "query", "--snapshot", snap_path.name, "--query", qpath.name],
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
                obs = json.loads(proc.stdout.strip())
                self.assertEqual(proc.stdout.strip(), oracle.canonical_json(obs))
                self.assertTrue(oracle.check_selection(snapshot, query, obs))

            # Compact preserves exact input order of eligible IDs (11, 7, 0, 4294967295)
            q_all = tmp / "q_all.json"
            q_all.write_text(oracle.canonical_json({"x": 0, "y": 0, "radius": 65535}), encoding="ascii")
            env = dict(os.environ, SLIME_GRANT_FS_ROOT=str(tmp))
            cproc = subprocess.run(
                [str(CLI_BIN), "compact", "--snapshot", snap_path.name, "--query", q_all.name],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(cproc.returncode, 0, cproc.stderr + cproc.stdout)
            self.assertEqual(json.loads(cproc.stdout.strip()), [11, 7, 0, 4294967295])

            # Reflection tick: id=0 moves (-1, 32768), id=4294967295 moves (i32::MAX, i32::MIN)
            tick = {
                "count": 2,
                "events": [
                    {"dx": -1, "dy": 32768, "id": 0, "kind": "move"},
                    {"dx": 2147483647, "dy": -2147483648, "id": 4294967295, "kind": "move"},
                ],
                "generation": 0,
                "seq": 1,
            }
            tpath = tmp / "tick.json"
            tpath.write_text(oracle.canonical_json(tick), encoding="ascii")
            tproc = subprocess.run(
                [str(CLI_BIN), "tick", "--snapshot", snap_path.name, "--tick", tpath.name],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(tproc.returncode, 0, tproc.stderr + tproc.stdout)
            expected_after = oracle.apply_tick(snapshot, tick)
            self.assertEqual(tproc.stdout.strip(), oracle.canonical_json(expected_after))

            # Frame with rgb8 exact raster output
            raw_rgb = tmp / "frame.rgb"
            q0 = {"x": 10, "y": 10, "radius": 1}
            q0path = tmp / "q0.json"
            q0path.write_text(oracle.canonical_json(q0), encoding="ascii")
            fproc = subprocess.run(
                [
                    str(CLI_BIN),
                    "frame",
                    "--snapshot",
                    snap_path.name,
                    "--query",
                    q0path.name,
                    "--width",
                    "16",
                    "--height",
                    "16",
                    "--frame-id",
                    "42",
                    "--rgb-out",
                    raw_rgb.name,
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(fproc.returncode, 0, fproc.stderr + fproc.stdout)
            frame = json.loads(fproc.stdout.strip())
            self.assertEqual(fproc.stdout.strip(), oracle.canonical_json(frame))
            rgb_bytes = raw_rgb.read_bytes()
            self.assertEqual(len(rgb_bytes), 16 * 16 * 3)
            ref_sha = hashlib.sha256(rgb_bytes).hexdigest()
            self.assertTrue(oracle.check_frame(snapshot, q0, frame, reference_raster_sha256=ref_sha))

    def test_cli_flagship_1048579_no_gpu(self):
        self.assertTrue(CLI_BIN.is_file(), f"missing CLI binary at {CLI_BIN}")
        proc = subprocess.run(
            [str(CLI_BIN), "run", "--seed", "1048579", "--count", "1048579", "--queries", "4"],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        summary = json.loads(proc.stdout.strip())
        self.assertEqual(summary["digest"], "6d2c49763f1d3c2f9ab97d81fb5f4ad918a07524c05c215e2032cd886765a8fc")
        self.assertEqual(summary["count"], 1048579)
        self.assertEqual(len(summary["selections"]), 4)
        # Cross-check all 4 selections independently against the wide-integer Python oracle
        fix = oracle.generate_fixture(1048579, 1048579, 4)
        for q, obs in zip(fix["queries"], summary["selections"]):
            self.assertTrue(oracle.check_selection(fix["snapshot"], q, obs))


class DispatchLiveServerTests(unittest.TestCase):
    """Durable HTTP+SQLite server proofs verified by independent receipt checker."""

    def test_full_trace_idempotency_stale_read_lost_response_and_restart(self):
        self.assertTrue(SERVER_BIN.is_file(), f"missing server binary at {SERVER_BIN}")
        initial = {
            "generation": 0,
            "locations": [
                {"capacity": 1, "closed": 0, "id": 0, "version": 0, "x": 10, "y": 10},
                {"capacity": 0, "closed": 0, "id": 3, "version": 0, "x": 10, "y": 10},
                {"capacity": 1, "closed": 1, "id": 5, "version": 0, "x": 10, "y": 10},
                {"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 9, "y": 10},
                {"capacity": 1, "closed": 0, "id": 11, "version": 0, "x": 11, "y": 10},
            ],
            "tick_seq": 0,
        }
        with tempfile.TemporaryDirectory() as work:
            tmp = Path(work).resolve()
            snap_path = write_snapshot(tmp, initial)
            db = tmp / "live.db"
            steps = []

            def record_step(port, op, req_obj):
                path = {"reserve": "/reserve", "cancel": "/cancel", "tick": "/tick"}[op]
                status, body = http_req(port, "POST", path, req_obj)
                ostatus, obody = http_req(port, "GET", "/observe")
                self.assertEqual(ostatus, 200, obody)
                obs = json.loads(obody)
                self.assertEqual(obody, oracle.canonical_json(obs))
                steps.append({
                    "op": op,
                    "request": req_obj,
                    "response": {"status": status, "body": body},
                    "observation": obs,
                })
                return status, body, obs

            with run_server(db, snapshot=snap_path) as (proc, port):
                # Health & initial query
                self.assertEqual(http_req(port, "GET", "/health")[0], 200)
                st, raw = http_req(port, "GET", "/query?x=10&y=10&radius=1")
                self.assertEqual(st, 200, raw)
                self.assertTrue(oracle.check_selection(initial, {"x": 10, "y": 10, "radius": 1}, json.loads(raw)))

                # Origin check and malformed payloads
                self.assertEqual(http_req(port, "POST", "/reserve", {}, origin="https://evil.invalid")[0], 403)
                for bad in [
                    '{}',
                    '{"generation":0,"id":1,"id":2}',
                    '{"generation":0,"id":01}',
                    '{"generation":0,"id":true}',
                    '{"generation":0,"id":1.0}',
                    '{"generation":0,"id":0}',
                    '{"generation":0,"id":1,"extra":1}',
                ]:
                    st, raw = http_req(port, "POST", "/cancel", bad)
                    self.assertEqual(st, 400, f"{bad} -> {st} {raw}")
                    self.assertEqual(raw, '{"error":"malformed_request","status":400}')

                # 1. Reserve id=0 location (no sentinel allowed!)
                r1 = {"generation": 0, "id": 1, "point": 0, "radius": 1, "version": 0, "x": 10, "y": 10}
                st, body, _ = record_step(port, "reserve", r1)
                self.assertEqual((st, body), (201, '{"generation":1,"id":1,"point":0,"version":1}'))

                # 2. Stale read from client B (still on gen=0)
                r_stale = {"generation": 0, "id": 2, "point": 7, "radius": 1, "version": 0, "x": 10, "y": 10}
                st, body, _ = record_step(port, "reserve", r_stale)
                self.assertEqual((st, body), (409, '{"error":"stale_generation","status":409}'))

                # 3. Rival tries already-full id=0 at fresh gen=1 with stale version 0 -> stale_version
                r_ver = {"generation": 1, "id": 3, "point": 0, "radius": 1, "version": 0, "x": 10, "y": 10}
                st, body, _ = record_step(port, "reserve", r_ver)
                self.assertEqual((st, body), (409, '{"error":"stale_version","status":409}'))

                # 4. Rival tries already-full id=0 at fresh gen=1 & version=1 -> ineligible
                r_inel = {"generation": 1, "id": 4, "point": 0, "radius": 1, "version": 1, "x": 10, "y": 10}
                st, body, _ = record_step(port, "reserve", r_inel)
                self.assertEqual((st, body), (409, '{"error":"ineligible","status":409}'))

                # 5. Idempotency mismatch (same id=1, different x)
                r_mis = {"generation": 1, "id": 1, "point": 0, "radius": 1, "version": 0, "x": 9, "y": 10}
                st, body, _ = record_step(port, "reserve", r_mis)
                self.assertEqual((st, body), (409, '{"error":"idempotency_mismatch","status":409}'))

                # 6. Retry id=1 (simulating lost response recovery!) -> exact original 201 receipt
                st, body, _ = record_step(port, "reserve", r1)
                self.assertEqual((st, body), (201, '{"generation":1,"id":1,"point":0,"version":1}'))

                # 7. Tick moves point 7 by (-10, 0) reflecting -1 -> 1; closes point 11
                t1 = {
                    "count": 2,
                    "events": [
                        {"dx": -10, "dy": 0, "id": 7, "kind": "move"},
                        {"capacity": 1, "closed": 1, "id": 11, "kind": "capacity"},
                    ],
                    "generation": 1,
                    "seq": 1,
                }
                st, body, _ = record_step(port, "tick", t1)
                self.assertEqual((st, body), (200, '{"generation":2,"tick_seq":1}'))

                # 8. Repeated tick & skipped tick & stale generation tick
                st, body, _ = record_step(port, "tick", t1)
                self.assertEqual((st, body), (409, '{"error":"repeated_tick","status":409}'))
                st, body, _ = record_step(port, "tick", {"count": 0, "events": [], "generation": 2, "seq": 3})
                self.assertEqual((st, body), (400, '{"error":"truncated_tick","status":400}'))
                st, body, _ = record_step(port, "tick", {"count": 0, "events": [], "generation": 1, "seq": 2})
                self.assertEqual((st, body), (409, '{"error":"stale_generation","status":409}'))

                # Hard kill (SIGKILL) and restart on same DB!
                proc.kill()
                proc.wait(timeout=5)

            with run_server(db) as (_, port):
                # 9. Cancel reservation id=1 after crash recovery
                c1 = {"generation": 2, "id": 1}
                st, body, _ = record_step(port, "cancel", c1)
                self.assertEqual((st, body), (200, '{"cancelled":true,"generation":3,"id":1,"point":0,"version":2}'))

                # 10. Repeat cancel even with stale generation 0 -> returns original 200 cancel receipt!
                c1_stale = {"generation": 0, "id": 1}
                st, body, _ = record_step(port, "cancel", c1_stale)
                self.assertEqual((st, body), (200, '{"cancelled":true,"generation":3,"id":1,"point":0,"version":2}'))

                # 11. Retry original cancelled reservation id=1 -> still returns original 201 reserve receipt!
                st, body, _ = record_step(port, "reserve", r1)
                self.assertEqual((st, body), (201, '{"generation":1,"id":1,"point":0,"version":1}'))

                # 12. Unknown reservation & unknown location
                st, body, _ = record_step(port, "cancel", {"generation": 3, "id": 999})
                self.assertEqual((st, body), (404, '{"error":"unknown_reservation","status":404}'))
                st, body, _ = record_step(port, "reserve", {"generation": 3, "id": 99, "point": 999, "radius": 1, "version": 0, "x": 10, "y": 10})
                self.assertEqual((st, body), (404, '{"error":"unknown_location","status":404}'))

                # Check frame against oracle
                fst, fraw = http_req(port, "GET", "/frame?x=10&y=10&radius=5&width=8&height=8&frame_id=7")
                self.assertEqual(fst, 200, fraw)
                frame = json.loads(fraw)
                obs = steps[-1]["observation"]
                cur_snap = {"generation": obs["generation"], "locations": obs["locations"], "tick_seq": obs["tick_seq"]}
                self.assertTrue(oracle.check_frame(cur_snap, {"x": 10, "y": 10, "radius": 5}, frame))

            trace = {
                "contract": "dispatch-live-receipt-trace/1",
                "initial": initial,
                "steps": steps,
                "final": steps[-1]["observation"],
            }
            summary = receipt.check_trace(trace)
            self.assertEqual(summary["steps"], len(steps))
            self.assertEqual(summary["generation"], 3)
            self.assertEqual(summary["ledger"], 3)

    def test_server_flagship_1048579_no_gpu(self):
        self.assertTrue(SERVER_BIN.is_file(), f"missing server binary at {SERVER_BIN}")
        with tempfile.TemporaryDirectory() as work:
            db = Path(work) / "flagship.db"
            with run_server(db, seed=1048579, count=1048579) as (_, port):
                fix = oracle.generate_fixture(1048579, 1048579, 4)
                for q in fix["queries"]:
                    st, raw = http_req(port, "GET", f"/query?x={q['x']}&y={q['y']}&radius={q['radius']}", timeout=60)
                    self.assertEqual(st, 200, raw)
                    self.assertTrue(oracle.check_selection(fix["snapshot"], q, json.loads(raw)))
                q0 = fix["queries"][0]
                fst, fraw = http_req(port, "GET", f"/frame?x={q0['x']}&y={q0['y']}&radius={q0['radius']}&width=16&height=16&frame_id=0", timeout=60)
                self.assertEqual(fst, 200, fraw)
                self.assertTrue(oracle.check_frame(fix["snapshot"], q0, json.loads(fraw)))

    def test_server_race_overflows_empty_cache_invalidation_and_frame_parity(self):
        self.assertTrue(SERVER_BIN.is_file(), f"missing server binary at {SERVER_BIN}")
        self.assertTrue(CLI_BIN.is_file(), f"missing CLI binary at {CLI_BIN}")
        with tempfile.TemporaryDirectory() as work:
            tmp = Path(work).resolve()
            # 1. Two-process race on last slot
            snap = {
                "generation": 0,
                "locations": [{"capacity": 1, "closed": 0, "id": 7, "version": 0, "x": 10, "y": 10}],
                "tick_seq": 0,
            }
            sp = write_snapshot(tmp, snap, "race.json")
            rdb = tmp / "race.db"
            with run_server(rdb, snapshot=sp) as (_, left), run_server(rdb) as (_, right):
                gate = threading.Barrier(2)

                def attempt(item):
                    idx, port = item
                    gate.wait(timeout=5)
                    return http_req(port, "POST", "/reserve", {
                        "generation": 0, "id": idx, "point": 7, "radius": 1, "version": 0, "x": 10, "y": 10,
                    })

                with ThreadPoolExecutor(2) as pool:
                    replies = list(pool.map(attempt, [(1, left), (2, right)]))
                self.assertEqual(sorted(s for s, _ in replies), [201, 409], replies)

                # External SQLite write must invalidate left's PRAGMA data_version cache!
                with closing(sqlite3.connect(rdb, timeout=5)) as c:
                    c.execute("UPDATE locations SET capacity=5, version=9 WHERE id=7")
                    c.commit()
                st, raw = http_req(left, "GET", "/observe")
                self.assertEqual(st, 200, raw)
                self.assertEqual(json.loads(raw)["locations"][0]["capacity"], 5)

                # Malformed GET /query and GET /frame matrix (incl. trailing '&')
                for qs in [
                    "x=01&y=10&radius=1",
                    "x=10&y=10&radius=1&x=10",
                    "x=10&y=10",
                    "x=10&y=10&radius=1&extra=0",
                    "x=32768&y=0&radius=0",
                    "x=1&y=1&radius=1&",
                    "&x=1&y=1&radius=1",
                ]:
                    mst, mraw = http_req(left, "GET", f"/query?{qs}")
                    self.assertEqual((mst, mraw), (400, '{"error":"malformed_query","status":400}'), qs)
                mst, mraw = http_req(left, "GET", "/frame?x=1&y=1&radius=1&width=8&height=8&")
                self.assertEqual((mst, mraw), (400, '{"error":"malformed_query","status":400}'))

                # Tick count != len(events) must report truncated_tick before duplicate/event errors
                obs_now = json.loads(raw)
                for bad_tick in [
                    {"count": 99, "events": [{"dx": 1, "dy": 0, "id": 0, "kind": "move"}, {"dx": 2, "dy": 0, "id": 0, "kind": "move"}], "generation": obs_now["generation"], "seq": obs_now["tick_seq"] + 1},
                    {"count": 99, "events": [{"kind": "bogus"}], "generation": obs_now["generation"], "seq": obs_now["tick_seq"] + 1},
                ]:
                    tst, traw = http_req(left, "POST", "/tick", bad_tick)
                    self.assertEqual((tst, traw), (400, '{"error":"truncated_tick","status":400}'), bad_tick)
                    btp = write_snapshot(tmp, bad_tick, "bad_tick.json")
                    cproc = subprocess.run(
                        [str(CLI_BIN), "tick", "--snapshot", sp.name, "--tick", btp.name],
                        env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(tmp)), capture_output=True, text=True, timeout=30,
                    )
                    self.assertNotEqual(cproc.returncode, 0)
                    self.assertEqual(cproc.stdout.strip(), '{"error":"truncated_tick","status":400}', bad_tick)

                # CLI vs server raster.sha256 exact match on current snapshot
                obs = json.loads(raw)
                cur_snap = {"generation": obs["generation"], "locations": obs["locations"], "tick_seq": obs["tick_seq"]}
                cp = write_snapshot(tmp, cur_snap, "cur.json")
                qp = write_snapshot(tmp, {"x": 10, "y": 10, "radius": 1}, "q.json")
                env = dict(os.environ, SLIME_GRANT_FS_ROOT=str(tmp))
                fcli = subprocess.run(
                    [str(CLI_BIN), "frame", "--snapshot", cp.name, "--query", qp.name, "--width", "16", "--height", "16", "--frame-id", "3"],
                    env=env, capture_output=True, text=True, timeout=30,
                )
                self.assertEqual(fcli.returncode, 0, fcli.stderr + fcli.stdout)
                fsrv_st, fsrv_raw = http_req(left, "GET", "/frame?x=10&y=10&radius=1&width=16&height=16&frame_id=3")
                self.assertEqual(fsrv_st, 200, fsrv_raw)
                self.assertEqual(fsrv_raw, fcli.stdout.strip())

            # 2. u64::MAX generation/tick_seq overflow & u32::MAX version/capacity overflow
            max_snap = {
                "generation": oracle.U64_MAX,
                "locations": [{"capacity": oracle.U32_MAX, "closed": 0, "id": 0, "version": oracle.U32_MAX, "x": 10, "y": 10}],
                "tick_seq": oracle.U64_MAX,
            }
            mp = write_snapshot(tmp, max_snap, "max.json")
            mdb = tmp / "max.db"
            with run_server(mdb, snapshot=mp) as (_, port):
                st, raw = http_req(port, "POST", "/reserve", {
                    "generation": oracle.U64_MAX, "id": 1, "point": 0, "radius": 1, "version": oracle.U32_MAX, "x": 10, "y": 10,
                })
                self.assertEqual((st, raw), (409, '{"error":"version_overflow","status":409}'))
                st, raw = http_req(port, "POST", "/tick", {
                    "count": 0, "events": [], "generation": oracle.U64_MAX, "seq": oracle.U64_MAX,
                })
                self.assertEqual((st, raw), (409, '{"error":"repeated_tick","status":409}'))
                st, raw = http_req(port, "POST", "/tick", {
                    "count": 0, "events": [], "generation": oracle.U64_MAX, "seq": oracle.U64_MAX + 1,
                })
                self.assertEqual((st, raw), (400, '{"error":"malformed_tick","status":400}'))

            # 3. Empty snapshot and 0-event tick
            empty_snap = {"generation": 0, "locations": [], "tick_seq": 0}
            ep = write_snapshot(tmp, empty_snap, "empty.json")
            edb = tmp / "empty.db"
            with run_server(edb, snapshot=ep) as (_, port):
                st, raw = http_req(port, "GET", "/query?x=10&y=10&radius=5")
                self.assertEqual(st, 200, raw)
                self.assertEqual(json.loads(raw)["results"], [])
                st, raw = http_req(port, "POST", "/tick", {"count": 0, "events": [], "generation": 0, "seq": 1})
                self.assertEqual((st, raw), (200, '{"generation":1,"tick_seq":1}'))
                st, raw = http_req(port, "GET", "/observe")
                obs = json.loads(raw)
                self.assertEqual(obs["ledger"][0]["kind"], "tick")
                self.assertIsNone(obs["ledger"][0]["point"])
                self.assertEqual(obs["ledger"][0]["tick_seq"], 1)

            # 4. Streamed snapshot across concurrent WAL writer & startup exit codes
            denied_db = tmp / "denied.db"
            r_bad = subprocess.run([str(SERVER_BIN)], capture_output=True, timeout=5)
            self.assertEqual(r_bad.returncode, 2)
            r_denied = subprocess.run(
                [str(SERVER_BIN), "--db", str(denied_db), "--port", "0"],
                env=dict(os.environ, SLIME_GRANT_NET="loopback"),
                capture_output=True,
                timeout=5,
            )
            self.assertEqual(r_denied.returncode, 13)
            self.assertFalse(denied_db.exists())
            with socket.socket() as occ:
                occ.bind(("127.0.0.1", 0))
                occ.listen()
                r_occ = subprocess.run(
                    [str(SERVER_BIN), "--db", str(edb), "--port", str(occ.getsockname()[1])],
                    env=dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(edb)),
                    capture_output=True,
                    timeout=5,
                )
                self.assertEqual(r_occ.returncode, 12)


if __name__ == "__main__":
    unittest.main(verbosity=2)
