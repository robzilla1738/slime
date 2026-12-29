#!/usr/bin/env python3
"""Convert an SLMREC01 frame to an SLMREC02 frame (contract 05): add tick = seq - 1."""
import json
import struct
import sys

KINDS = {
    "CapCall": 1, "FsMetaRef": 2, "Cancel": 3, "RequestStart": 4, "TxPrestate": 5,
    "TxCommitIntent": 6, "TxOutcome": 7, "ResponseSent": 8, "ClientDisconnect": 9,
    "RecordGap": 10, "HandleOpen": 11, "HandleClose": 12, "ChanSend": 16, "ChanRecv": 17,
    "LockAcquire": 18, "LockRelease": 19, "AtomicLoad": 20, "AtomicStore": 21,
    "ChanClose": 22, "ChanTrySend": 23, "ChanWait": 24, "ChanWake": 25, "ChanTimeout": 26,
    "ChanCancel": 27, "TaskPark": 28, "TaskResume": 29,
}
FIDELITY = {0: "exact", 1: "local_fast_math", 2: "boundary_tainted"}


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


class Cursor:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def take(self, n):
        if n < 0 or self.pos + n > len(self.data):
            fail("E_CONVERT_STRUCTURE", "truncated v1 payload")
        out = self.data[self.pos:self.pos + n]
        self.pos += n
        return out

    def u16(self):
        return struct.unpack("<H", self.take(2))[0]

    def u32(self):
        return struct.unpack("<I", self.take(4))[0]

    def u64(self):
        return struct.unpack("<Q", self.take(8))[0]

    def string(self):
        n = self.u32()
        try:
            return self.take(n).decode("utf-8")
        except UnicodeDecodeError:
            fail("E_CONVERT_STRUCTURE", "invalid UTF-8 string in v1 payload")


def check_json_value(value, what):
    if value is None or isinstance(value, bool) or isinstance(value, str):
        return
    if isinstance(value, int):
        if value < -9007199254740991 or value > 9007199254740991:
            fail("E_CONVERT_STRUCTURE", f"{what}: integer outside exact JSON range")
        return
    if isinstance(value, float):
        fail("E_CONVERT_STRUCTURE", f"{what}: floating-point payload is not allowed")
    if isinstance(value, list):
        for idx, item in enumerate(value):
            check_json_value(item, f"{what}[{idx}]")
        return
    if isinstance(value, dict):
        for key, item in value.items():
            check_json_value(item, f"{what}.{key}")
        return
    fail("E_CONVERT_STRUCTURE", f"{what}: unsupported JSON value")


def main():
    wire = sys.stdin.buffer.read()
    if len(wire) < 24:
        fail("E_CONTRACT_TRUNCATED", "v1 frame shorter than 24 bytes")
    if wire[:8] != b"SLMREC01":
        fail("E_CONTRACT_ID", "expected SLMREC01 magic")
    version = struct.unpack_from("<H", wire, 8)[0]
    if version != 1:
        fail("E_CONTRACT_VERSION", f"converter expects version 1, got {version}")
    flags = struct.unpack_from("<H", wire, 10)[0]
    if flags != 0:
        fail("E_CONTRACT_ENCODING", f"unsupported v1 flags {flags}")
    payload_len = struct.unpack_from("<I", wire, 12)[0]
    if len(wire) != 16 + payload_len + 8:
        fail("E_CONTRACT_TRUNCATED", "v1 frame length does not match payload length")
    stored = struct.unpack_from("<Q", wire, 16 + payload_len)[0]
    if stored != fnv1a64(wire[:16 + payload_len]):
        fail("E_CONTRACT_CHECKSUM", "v1 checksum mismatch")

    cur = Cursor(wire[16:16 + payload_len])
    run_id = cur.string()
    if not run_id:
        fail("E_CONVERT_STRUCTURE", "v1 run id empty")
    fidelity = cur.take(1)[0]
    if fidelity not in FIDELITY:
        fail("E_CONVERT_STRUCTURE", "v1 unknown fidelity")
    profile = cur.string()
    if not profile:
        fail("E_CONVERT_STRUCTURE", "v1 profile empty")
    count = cur.u32()
    events = []
    for idx in range(count):
        seq = cur.u64()
        task = cur.u64()
        kind_id = cur.u16()
        payload_len_event = cur.u32()
        raw_payload = cur.take(payload_len_event)
        if seq != idx + 1:
            fail("E_CONVERT_SEQUENCE", f"v1 event {idx}: seq {seq} must equal {idx + 1}")
        if task < 1:
            fail("E_CONVERT_STRUCTURE", f"v1 event {idx}: task must be >= 1")
        try:
            payload = json.loads(raw_payload.decode("utf-8"))
        except Exception as exc:
            fail("E_CONVERT_STRUCTURE", f"v1 event {idx}: invalid payload JSON: {exc}")
        if canon(payload) != raw_payload or not isinstance(payload, dict):
            fail("E_CONVERT_STRUCTURE", f"v1 event {idx}: payload is not canonical JSON object")
        check_json_value(payload, f"v1 event {idx} payload")
        kind_name = next((name for name, kid in KINDS.items() if kid == kind_id), None)
        if kind_name is None:
            fail("E_CONVERT_STRUCTURE", f"v1 event {idx}: unknown kind id {kind_id}")
        events.append((seq, task, kind_id, raw_payload))
    if cur.pos != payload_len:
        fail("E_CONVERT_STRUCTURE", "trailing bytes in v1 payload")

    out = bytearray()
    for text in (run_id,):
        raw = text.encode("utf-8")
        out += struct.pack("<I", len(raw)) + raw
    out.append(fidelity)
    raw_profile = profile.encode("utf-8")
    out += struct.pack("<I", len(raw_profile)) + raw_profile
    out += struct.pack("<I", count)
    for seq, task, kind_id, raw_payload in events:
        tick = seq - 1
        out += struct.pack("<QQQHI", seq, tick, task, kind_id, len(raw_payload)) + raw_payload
    header = b"SLMREC02" + struct.pack("<HHI", 2, 0, len(out))
    body = header + bytes(out)
    sys.stdout.buffer.write(body + struct.pack("<Q", fnv1a64(body)))


if __name__ == "__main__":
    main()
