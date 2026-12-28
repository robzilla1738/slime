"""Check the serialized counters and slot generations from the 64-connection test."""
import json
from pathlib import Path
import sys

from record_perf_audit import frames, require


def reply(operations, copied, allocations, allocated, peak, start, end, new_peak, new_end):
    return dict(status=200, body="{}", http_copies=dict(operations=operations, bytes=copied),
                slime_heap=dict(allocations=allocations, allocated_bytes=allocated,
                                peak_live_bytes=peak, live_start_bytes=start, live_end_bytes=end,
                                peak_new_live_bytes=new_peak, new_live_end_bytes=new_end))


def verify(path):
    events = iter(frames(path.read_bytes()))

    def expect(kind, request, payload):
        event = next(events, None)
        require(event is not None, f"missing {kind} for request {request}")
        # Slot 64 disconnects. The two overflow probes reuse slots 1 and 2.
        slot = request if request <= 64 else {65: 64, 66: 1, 67: 2}[request]
        gen = 1 if request <= 64 else 2
        rid = "" if kind == "HandleOpen" else f"req_{request}"
        handle = dict(gen=gen, slot=slot, packed=gen << 32 | slot)
        actual = [event["kind_name"], event["request_id"], event["handle"], event["payload"]]
        require(json.dumps(actual, sort_keys=True) == json.dumps([kind, rid, handle, payload], sort_keys=True),
                f"unexpected {kind} evidence at event {event['seq']} for request {request}")

    connection = dict(handle_kind="NetConn")

    def open_request(i):
        expect("HandleOpen", i, connection)
        expect("RequestStart", i, dict(method="GET", path="/", headers={"Host": "local"}, body="", raw_len=31))

    for i in range(1, 65):
        open_request(i)
    expect("ResponseSent", 1, reply(1, 5, 2, 20, 20, 0, 13, 20, 13))
    expect("ClientDisconnect", 64, dict(reason="close_before_response"))
    expect("HandleClose", 64, connection)
    open_request(65)
    expect("ResponseSent", 65, reply(1, 3, 0, 0, 32, 32, 0, 0, 0))
    expect("HandleClose", 65, connection)
    expect("HandleClose", 1, connection)
    for i in range(2, 64):
        expect("ResponseSent", i, reply(3, 19, 2, 32, 32, 7, 0, 32, 0))
        expect("HandleClose", i, connection)
    open_request(66)
    open_request(67)
    # Overflow invalidates only the older interval. A fabricated zero is wrong.
    expect("ResponseSent", 66, dict(status=200, body="{}"))
    expect("ResponseSent", 67, reply(1, 3, 1, 13, 13, 0, 0, 13, 0))
    expect("HandleClose", 66, connection)
    expect("HandleClose", 67, connection)
    require(next(events, None) is None, "unexpected trailing events")


def verify_pipeline(path):
    events = list(frames(path.read_bytes()))
    expected = [
        ("HandleOpen", ""),
        ("RequestStart", "A"), ("RequestStart", "B"), ("RequestStart", "C"),
        ("ResponseSent", "A"), ("ResponseSent", "B"), ("ResponseSent", "C"),
        ("RequestStart", "D"), ("ResponseSent", "D"), ("HandleClose", "D"),
    ]
    require([(e["kind_name"], e["request_id"]) for e in events] == expected, "pipeline order")
    handle = dict(gen=1, slot=101, packed=(1 << 32) | 101)
    require(all(e["handle"] == handle for e in events), "socket handle changed during pipeline")
    requests = [e["payload"] for e in events if e["kind_name"] == "RequestStart"]
    for rid, target, body, request in zip("ABCD", ["first", "second", "third", "fourth"],
                                          ["", "{}", "", ""], requests, strict=True):
        method = "POST" if body else "GET"
        headers = {"X-Request-Id": rid}
        if body:
            headers["Content-Length"] = "2"
        raw = f"{method} /{target} HTTP/1.1\r\n"
        raw += "".join(f"{k}: {v}\r\n" for k, v in headers.items()) + "\r\n" + body
        require(request == dict(method=method, path="/" + target, headers=headers,
                                body=body, raw_len=len(raw)), f"pipeline request {rid}")
    responses = [e["payload"] for e in events if e["kind_name"] == "ResponseSent"]
    expected = [
        dict(reply(2, 18, 1, 3, 3, 0, 3, 3, 3), status=201, body="a"),
        dict(reply(2, 24, 1, 3, 3, 0, 0, 3, 0), status=202, body="b"),
        dict(reply(2, 24, 1, 3, 3, 0, 0, 3, 0), body="c"),
        reply(0, 0, 0, 0, 0, 0, 0, 0, 0),
    ]
    require(json.dumps(responses, sort_keys=True) == json.dumps(expected, sort_keys=True),
            "pipeline replies, per-window copies or allocation lifetimes differ")


def verify_pool(path):
    events = list(frames(path.read_bytes()))
    require([(e["kind_name"], e["request_id"]) for e in events] == [
        ("HandleOpen", ""), ("RequestStart", "req_1"),
        ("ResponseSent", "req_1"), ("HandleClose", "req_1"),
    ], "concurrent heap probe event sequence")
    require(all(e["handle"] == dict(gen=1, slot=99, packed=1 << 32 | 99) for e in events)
            and events[1]["payload"]["path"] == "/pool", "concurrent heap probe identity")
    expected = reply(0, 0, 4096, 131072, 256, 0, 0, 256, 0)
    require(json.dumps(events[2]["payload"], sort_keys=True) == json.dumps(expected, sort_keys=True),
            "missing concurrent allocations or incorrect peak")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
    print("Verified all 268 events across 64 overlapping intervals, slot reuse and overflow.")
    if len(sys.argv) > 2:
        verify_pipeline(Path(sys.argv[2]))
        print("Verified four ordered HTTP exchanges across coalesced and fragmented callbacks.")
    if len(sys.argv) > 3:
        verify_pool(Path(sys.argv[3]))
        print("Verified 4,096 allocations from eight concurrent workers.")
