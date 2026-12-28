"""Negative controls for matched recording measurements."""
import json
from hashlib import sha256
import struct
import unittest
from unittest.mock import patch

from record_perf import _next_server_port, paired_summary, send_request, timed_checkout
from record_perf_audit import audit_http, checksum, frames
from record_perf_effects import db_scopes, w5_batches

EXCHANGE = b'{"req_id":"1","csv":"1,1"}', 200, b'{"ok":true}'


def archive(events, **overrides):
    header = dict(complete=True, fidelity="exact", policy={"mode": "all"}, redacted_fields=[],
                  dropped_events=0, dropped_bytes=0, excluded_requests=0)
    data = json.dumps(header | overrides).encode()
    raw = b"SLMRUN02" + struct.pack("<IQ", len(data), checksum(data)) + data
    for seq, (kind, name, payload) in enumerate(events, 1):
        handle = dict(gen=1, slot=1, packed=1 << 32 | 1)
        body = json.dumps(dict(seq=seq, kind=kind, kind_name=name, payload=payload,
                               request_id="r", handle=handle)).encode()
        key = struct.pack("<QH", seq, kind)
        raw += struct.pack("<IQHQ", len(body), seq, kind, checksum(key + body)) + body
    return raw


class Controls(unittest.TestCase):
    def test_exchange_coverage(self):
        request = (4, "RequestStart", dict(method="POST", path="/import", body=EXCHANGE[0].decode()))
        heap = dict(allocations=1, allocated_bytes=50, peak_live_bytes=70, live_start_bytes=20,
                    live_end_bytes=60, peak_new_live_bytes=50, new_live_end_bytes=50)
        copies = dict(operations=2, bytes=3)
        payload = dict(status=200, body=EXCHANGE[2].decode(), slime_heap=heap, http_copies=copies)
        reply = (8, "ResponseSent", payload)
        opening = (11, "HandleOpen", dict(handle_kind="NetConn"))
        close = (12, "HandleClose", dict(handle_kind="NetConn"))
        events = [opening, request, reply, close]
        raw = archive(events)
        self.assertEqual(audit_http(frames(raw), "/import", [EXCHANGE])["exchanges"], 1)
        for invalid in [archive(events, dropped_events=1), archive(events, complete=False),
                        archive(events, excluded_requests=1), archive(events * 2),
                        archive([request]), archive([reply, request]), raw[:-1], raw[:-1] + b"!"]:
            with self.assertRaises(ValueError):
                audit_http(frames(invalid), "/import", [EXCHANGE])
        for trace in (events[1:], events[:-1], [opening, request, close, reply]):
            with self.assertRaises(ValueError):
                audit_http(frames(archive(trace)), "/import", [EXCHANGE])
        for change in [dict(slime_heap=None), dict(http_copies=None),
                       dict(slime_heap=heap | dict(peak_live_bytes=71)),
                       dict(slime_heap=heap | dict(allocations=True)),
                       dict(http_copies=dict(operations=4, bytes=3))]:
            bad = [opening, request, (8, "ResponseSent", payload | change), close]
            with self.assertRaises(ValueError):
                audit_http(frames(archive(bad)), "/import", [EXCHANGE])
        for expected in [[EXCHANGE, EXCHANGE], [(EXCHANGE[0], 200, b"wrong")]]:
            with self.assertRaises(ValueError):
                audit_http(frames(raw), "/import", expected)

    def test_sticky_overlap(self):
        def frame(name, rid, **payload):
            return dict(kind_name=name, request_id=rid, payload=payload, seq=1)

        ambiguous = frame("TxOutcome", "", request_scope="overlap")
        trace = [
            frame("HandleOpen", "native", handle_kind="DbConn"),
            frame("RequestStart", "a"), frame("CapCall", "a"),
            frame("RequestStart", "b"), ambiguous, frame("ResponseSent", "a"),
            ambiguous, frame("ResponseSent", "b"),
            frame("RequestStart", "c"), frame("TxOutcome", "c"), frame("ResponseSent", "c"),
            frame("HandleClose", "native", handle_kind="DbConn"),
        ]
        report = db_scopes(trace)
        self.assertEqual(report["events"], dict(native=2, serial=2, overlap=2))
        self.assertEqual(report["ambiguous_events"], 2)
        for index, wrong in [(0, frame("CapCall", "a")), (2, frame("CapCall", "b")),
                             (4, frame("TxOutcome", "")), (6, frame("TxOutcome", "b")),
                             (9, ambiguous), (9, frame("CapCall", "c"))]:
            with self.assertRaises(ValueError):
                db_scopes(trace[:index] + [wrong] + trace[index+1:])

    def test_committed_batch_membership(self):
        def row(key, **values):
            return dict(pk=key, cols={k: dict(t="text" if isinstance(v, str) else "i64", v=v)
                                     for k, v in values.items()})

        exchanges, requests, orders = [], [], []
        for key, total in [("2", "1"), ("1", "2")]:
            csv = f"{key},1"
            receipt = json.dumps(dict(req_id=key, decisions=[1], total_cents=total))
            exchanges.append((json.dumps(dict(req_id=key, csv=csv)).encode(), 200, receipt.encode()))
            digest = sha256((csv + "\n").encode()).hexdigest()
            requests.append(row(key, req_id=key, outcome=receipt, payload_hash=digest))
            orders.append(row(key, id=key, cents=1))
        tables = [dict(table="requests", rows=requests), dict(table="orders", rows=orders),
                  dict(table="ledger", rows=[row("1", id=1, total=2)])]
        tx = 1 << 32 | 7
        handle = dict(packed=tx, gen=1, slot=7)

        def event(kind, **fields):
            data = dict(tx=tx, db_err=0, incomplete=False) if kind != "TxPrestate" else {}
            return dict(kind_name=kind, handle=handle, payload=data | fields)

        opening = event("HandleOpen", handle_kind="DbTx")
        pre = [event("TxPrestate", tables=[dict(table=name, rows=prior)]) for name, prior in (
            ("requests", []), ("ledger", [row("1", id=1, total=0)]), ("orders", []))]
        intent = event("TxCommitIntent", tables=tables)
        commit = event("TxOutcome", outcome="committed")
        close = event("HandleClose", handle_kind="DbTx", outcome="committed")
        valid = [opening, *pre, intent, commit, close]
        self.assertEqual(w5_batches(valid, exchanges), [dict(tx=tx, req_ids=["1", "2"])])
        for i in range(len(valid)):
            for trace in [valid[:i] + valid[i+1:], valid[:i+1] + valid[i:],
                          valid[:i] + [valid[i] | {"handle": None}] + valid[i+1:]]:
                with self.assertRaises(ValueError):
                    w5_batches(trace, exchanges)
        for trace in [valid * 2, [opening, intent, *pre, commit, close],
                      [opening, *pre, intent, commit, event("HandleClose", handle_kind="DbTx", outcome="rolled_back")]]:
            with self.assertRaises(ValueError):
                w5_batches(trace, exchanges)
        previous = pre[1]["payload"]["tables"][0]["rows"][0]["cols"]["total"]
        for bad in [1, False, 0.0]:
            previous["v"] = bad
            with self.assertRaises(ValueError):
                w5_batches(valid, exchanges)
        previous["v"] = 0
        for bad in [True, 1.0, 2]:
            orders[0]["cols"]["cents"]["v"] = bad
            with self.assertRaises(ValueError):
                w5_batches(valid, exchanges)

    def test_shop_diagnostic_matches_original_socket_calls(self):
        phases = [None]
        args = (8080, b'{"id":1,"sku":101,"qty":1}')
        with patch("socket.create_connection") as create:
            sock = create.return_value.__enter__.return_value
            sock.recv.return_value = b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}"
            expected = send_request(*args)
            calls = list(create.mock_calls)
            create.reset_mock()
            self.assertEqual(timed_checkout(*args, phases, 0), expected)
            self.assertEqual(create.mock_calls, calls)
        self.assertEqual(set(phases[0]), {"connect", "setup", "send", "read", "close"})
        self.assertTrue(all(ns >= 0 for ns in phases[0].values()))

    def test_server_ports_rotate_outside_ephemeral_ranges(self):
        ports = [_next_server_port() for _ in range(32)]
        self.assertEqual(len(set(ports)), 32)
        self.assertTrue(all(10000 <= p < 30000 for p in ports))

    def test_paired_budget(self):
        def result(speed, p99):
            row = {"default": dict(rps=100, p99_ns=100), "record": dict(rps=speed, p99_ns=p99)}
            return paired_summary([row]*5)
        self.assertTrue(result(90, 100)["within_10_percent"])
        self.assertFalse(result(90, 100)["within_3_percent"])
        self.assertFalse(result(89, 90)["within_10_percent"])
        self.assertFalse(result(110, 101)["within_10_percent"])


if __name__ == "__main__":
    unittest.main()
