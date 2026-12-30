#!/usr/bin/env python3
"""Side A for contract 05: encodes a logical run envelope as an SLMREC02 frame."""
import json
import struct
import sys

MAGIC = b"SLMREC02"
VERSION = 2
KINDS = {
    "CapCall": 1, "FsMetaRef": 2, "Cancel": 3, "RequestStart": 4, "TxPrestate": 5,
    "TxCommitIntent": 6, "TxOutcome": 7, "ResponseSent": 8, "ClientDisconnect": 9,
    "RecordGap": 10, "HandleOpen": 11, "HandleClose": 12, "ChanSend": 16, "ChanRecv": 17,
    "LockAcquire": 18, "LockRelease": 19, "AtomicLoad": 20, "AtomicStore": 21,
    "ChanClose": 22, "ChanTrySend": 23, "ChanWait": 24, "ChanWake": 25, "ChanTimeout": 26,
    "ChanCancel": 27, "TaskPark": 28, "TaskResume": 29,
}
FIDELITY = {"exact": 0, "local_fast_math": 1, "boundary_tainted": 2}


def canon(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def fail(code, message):
    sys.stdout.buffer.write(canon({"error": {"code": code, "message": message}}))
    sys.exit(2)


def fnv1a64(data):
    h = 0xCBF29CE484222325
    for byte in data:
        h ^= byte
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def u16(v):
    return struct.pack("<H", v)


def u32(v):
    return struct.pack("<I", v)


def u64(v):
    return struct.pack("<Q", v)


def enc_str(text):
    raw = text.encode("utf-8")
    if len(raw) > 0xFFFFFFFF:
        fail("E_RECORD_STRUCTURE", "string too long for u32 length")
    return u32(len(raw)) + raw


def check_json_value(value, what):
    if value is None or isinstance(value, bool):
        return
    if isinstance(value, int):
        if value < -9007199254740991 or value > 9007199254740991:
            fail("E_RECORD_PAYLOAD", f"{what}: integer outside the exact JSON integer range")
        return
    if isinstance(value, float):
        fail("E_RECORD_PAYLOAD", f"{what}: floating-point values are not allowed in v2 payloads")
    if isinstance(value, str):
        return
    if isinstance(value, list):
        for idx, item in enumerate(value):
            check_json_value(item, f"{what}[{idx}]")
        return
    if isinstance(value, dict):
        for key, item in value.items():
            if not isinstance(key, str):
                fail("E_RECORD_PAYLOAD", f"{what}: payload keys must be strings")
            check_json_value(item, f"{what}.{key}")
        return
    fail("E_RECORD_PAYLOAD", f"{what}: unsupported JSON value")


def check_keys(obj, keys, code, what):
    if not isinstance(obj, dict) or sorted(obj.keys()) != sorted(keys):
        fail(code, f"{what} must have keys {', '.join(sorted(keys))}")


def main():
    try:
        env = json.loads(
            sys.stdin.buffer.read().decode("utf-8"),
            parse_constant=lambda name: (_ for _ in ()).throw(ValueError(name)),
        )
    except Exception as exc:
        fail("E_RECORD_STRUCTURE", f"invalid input JSON: {exc}")
    check_keys(env, ["contract", "encoding", "payload", "version"], "E_RECORD_STRUCTURE", "envelope")
    if env["contract"] != "slime.record":
        fail("E_CONTRACT_ID", f"unexpected contract {env['contract']!r}")
    if env["version"] != 2:
        fail("E_CONTRACT_VERSION", f"expected v2, got {env['version']!r}")
    if env["encoding"] != "binary":
        fail("E_CONTRACT_ENCODING", "expected binary encoding")
    payload = env["payload"]
    check_keys(payload, ["events", "run"], "E_RECORD_STRUCTURE", "payload")
    run = payload["run"]
    check_keys(run, ["fidelity", "id", "profile"], "E_RECORD_STRUCTURE", "run")
    if not isinstance(run["id"], str) or not run["id"]:
        fail("E_RECORD_STRUCTURE", "run.id must be a non-empty string")
    if run["fidelity"] not in FIDELITY:
        fail("E_RECORD_STRUCTURE", f"unknown fidelity {run['fidelity']!r}")
    if not isinstance(run["profile"], str) or not run["profile"]:
        fail("E_RECORD_STRUCTURE", "run.profile must be a non-empty string")
    events = payload["events"]
    if not isinstance(events, list):
        fail("E_RECORD_STRUCTURE", "events must be a list")

    out = bytearray()
    out += enc_str(run["id"])
    out.append(FIDELITY[run["fidelity"]])
    out += enc_str(run["profile"])
    out += u32(len(events))
    previous_tick = -1
    for idx, event in enumerate(events):
        check_keys(event, ["kind", "payload", "seq", "task", "tick"], "E_RECORD_STRUCTURE", f"event {idx}")
        seq, tick, task = event["seq"], event["tick"], event["task"]
        for label, value in (("seq", seq), ("tick", tick), ("task", task)):
            if not isinstance(value, int) or isinstance(value, bool) or value < 0:
                fail("E_RECORD_STRUCTURE", f"event {idx}: {label} must be a non-negative integer")
        if seq != idx + 1:
            fail("E_RECORD_SEQUENCE", f"event {idx}: seq {seq} must equal {idx + 1}")
        if tick < previous_tick:
            fail("E_RECORD_SEQUENCE", f"event {idx}: tick {tick} went backwards from {previous_tick}")
        previous_tick = tick
        if task < 1 or task > 0xFFFFFFFFFFFFFFFF:
            fail("E_RECORD_STRUCTURE", f"event {idx}: task must be u64 >= 1")
        kind = event["kind"]
        if kind not in KINDS:
            fail("E_RECORD_KIND", f"event {idx}: unknown kind {kind!r}")
        event_payload = event["payload"]
        if not isinstance(event_payload, dict):
            fail("E_RECORD_PAYLOAD", f"event {idx}: payload must be an object")
        check_json_value(event_payload, f"event {idx} payload")
        raw_payload = canon(event_payload)
        out += u64(seq) + u64(tick) + u64(task) + u16(KINDS[kind]) + u32(len(raw_payload)) + raw_payload

    if len(out) > 0xFFFFFFFF:
        fail("E_RECORD_STRUCTURE", "payload exceeds u32 frame limit")
    header = MAGIC + u16(VERSION) + u16(0) + u32(len(out))
    body = header + bytes(out)
    frame = body + u64(fnv1a64(body))
    sys.stdout.buffer.write(frame)


if __name__ == "__main__":
    main()
