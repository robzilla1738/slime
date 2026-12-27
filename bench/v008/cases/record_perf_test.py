"""Negative controls for matched recording measurements."""
import json
from hashlib import sha256
import struct
import unittest
from unittest.mock import patch

from record_perf import paired_summary, send_request, timed_checkout
from record_perf_audit import audit_http, checksum, frames
from record_perf_effects import db_scopes, w5_batches

EXCHANGE = b'{"req_id":"1","csv":"1,1"}', 200, b'{"ok":true}'


def archive(events, **overrides):
    header = dict(complete=True, fidelity="exact", policy={"mode": "all"}, redacted_fields=[],
                  dropped_events=0, dropped_bytes=0, excluded_requests=0)
    data = json.dumps(header | overrides).encode()
    raw = b"SLMRUN02" + struct.pack("<IQ", len(data), checksum(data)) + data
    for seq, (kind, name, payload) in enumerate(events, 1):
        body = json.dumps(dict(seq=seq, kind=kind, kind_name=name, payload=payload, request_id="r")).encode()
        key = struct.pack("<QH", seq, kind)
        raw += struct.pack("<IQHQ", len(body), seq, kind, checksum(key + body)) + body
    return raw


class Controls(unittest.TestCase):
    def test_exchange_coverage(self):
        request = (4, "RequestStart", dict(method="POST", path="/import", body=EXCHANGE[0].decode()))
        reply = (8, "ResponseSent", dict(status=200, body=EXCHANGE[2].decode()))
        events = [request, reply]
        raw = archive(events)
        self.assertEqual(audit_http(frames(raw), "/import", [EXCHANGE])["exchanges"], 1)
        for invalid in [archive(events, dropped_events=1), archive(events, complete=False),
                        archive(events, excluded_requests=1), archive(events * 2),
                        archive([request]), archive([reply, request]), raw[:-1], raw[:-1] + b"!"]:
            with self.assertRaises(ValueError):
                audit_http(frames(invalid), "/import", [EXCHANGE])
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
        intent = dict(kind_name="TxCommitIntent", payload=dict(tx=7, tables=tables, incomplete=False))
        commit = dict(kind_name="TxOutcome", payload=dict(tx=7, outcome="committed"))
        self.assertEqual(w5_batches([intent, commit], exchanges), [dict(tx=7, req_ids=["1", "2"])])
        for trace in [[intent], [commit], [intent, commit, intent, commit]]:
            with self.assertRaises(ValueError):
                w5_batches(trace, exchanges)
        orders[0]["cols"]["cents"]["v"] += 1
        with self.assertRaises(ValueError):
            w5_batches([intent, commit], exchanges)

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
