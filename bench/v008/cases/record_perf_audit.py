"""Check the native archive against every client exchange, including warmup."""
from collections import Counter
from hashlib import sha256
import json
import struct


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def checksum(data):
    value = 0xcbf29ce484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return value


def frames(raw):
    require(raw[:8] == b"SLMRUN02" and len(raw) >= 20, "invalid recording")
    length, digest = struct.unpack_from("<IQ", raw, 8)
    pos = 20 + length
    require(pos <= len(raw) and checksum(raw[20:pos]) == digest, "bad header")
    header = json.loads(raw[20:pos])
    require(header["complete"] is True and header["fidelity"] == "exact"
            and header["policy"]["mode"] == "all" and not header["redacted_fields"]
            and header["dropped_events"] == header["dropped_bytes"] == header["excluded_requests"] == 0,
            f"incomplete recording {header}")
    sequence = 0
    while pos < len(raw):
        sequence += 1
        require(pos + 22 <= len(raw), "short frame")
        length, seq, kind, digest = struct.unpack_from("<IQHQ", raw, pos)
        end = pos + 22 + length
        body = raw[pos+22:end]
        require(end <= len(raw) and checksum(raw[pos+4:pos+14] + body) == digest,
                f"bad frame {sequence}")
        event = json.loads(body)
        require(event["seq"] == seq == sequence and event["kind"] == kind
                and event["kind_name"] != "RecordGap", f"inconsistent frame {sequence}")
        yield event
        pos = end


def audit(raw, path, exchanges):
    pending, finished = {}, set()
    remaining = Counter(exchanges)
    outcomes = Counter()
    count = 0
    for event in frames(raw):
        count += 1
        rid, data = event["request_id"], event["payload"]
        if event["kind_name"] == "RequestStart":
            require(event["kind"] == 4 and rid and rid not in pending and rid not in finished
                    and data["method"] == "POST" and data["path"] == path, f"bad request {rid}")
            pending[rid] = data["body"].encode()
        elif event["kind_name"] == "ResponseSent":
            require(event["kind"] == 8 and rid in pending, f"orphan reply {rid}")
            exchange = pending.pop(rid), data["status"], data["body"].encode()
            require(remaining[exchange] > 0, f"unexpected exchange {rid}")
            remaining[exchange] -= 1
            finished.add(rid)
        elif event["kind_name"] == "TxOutcome":
            require(event["kind"] == 7 and data["incomplete"] is False, "incomplete transaction")
            outcomes[data["outcome"]] += 1
    require(finished and not pending and not any(remaining.values()),
            f"missing exchanges: {len(finished)} of {len(exchanges)} complete, {len(pending)} pending")
    # W5 may group multiple imports in one transaction. HTTP completeness alone
    # cannot demonstrate attribution of those effects to individual requests.
    return dict(bytes=len(raw), sha256=sha256(raw).hexdigest(), events=count, exchanges=len(finished),
                tx_outcomes=dict(outcomes), effect_attribution_verified=False)
