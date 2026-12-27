"""Negative controls for matched recording measurements."""
import json
import struct
import unittest

from record_perf import paired_summary
from record_perf_audit import audit, checksum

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
        self.assertEqual(audit(raw, "/import", [EXCHANGE])["exchanges"], 1)
        for invalid in [archive(events, dropped_events=1), archive(events, complete=False),
                        archive(events, excluded_requests=1), archive(events * 2),
                        archive([request]), archive([reply, request]), raw[:-1], raw[:-1] + b"!"]:
            with self.assertRaises(ValueError):
                audit(invalid, "/import", [EXCHANGE])
        for expected in [[EXCHANGE, EXCHANGE], [(EXCHANGE[0], 200, b"wrong")]]:
            with self.assertRaises(ValueError):
                audit(raw, "/import", expected)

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
