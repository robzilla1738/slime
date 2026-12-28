"""Check the native archive against every client exchange, including warmup."""
from collections import Counter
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


def unique(pairs):
    value = dict(pairs)
    require(len(value) == len(pairs), "duplicate recording field")
    return value


class TableHistory:
    """Independent SLMP v2 audit. A commit intent never advances a baseline."""

    def __init__(self):
        self.tables = {}
        self.pending = {}

    def apply(self, event):
        payload = event["payload"]
        kind = event["kind_name"]
        if kind == "TxOutcome":
            tx = packed(event)
            if tx in self.pending:
                changes = self.pending.pop(tx)
                require(payload["outcome"] in ("committed", "rolled_back"), "ambiguous delta outcome")
                if payload["outcome"] == "committed":
                    require(all(value is not None for value in changes.values()), "missing delta intent")
                    self.tables.update(changes)
            return
        if kind not in ("TxPrestate", "TxCommitIntent"):
            return
        for table in payload.get("tables", []):
            if not {"delta_version", "snapshot", "delta", "connection"}.intersection(table):
                # Legacy fallback after a savepoint or a statement failure.
                if kind == "TxCommitIntent" and self.pending:
                    pending = self.pending.get(packed(event), {})
                    for key in list(pending):
                        if key[1] == table["table"]:
                            del pending[key]
                            self.tables.pop(key, None)
                continue
            tx = packed(event)
            require(type(table.get("delta_version")) is int and table["delta_version"] == 1,
                    "unknown table delta version")
            conn, mode = table["connection"], table["snapshot"]
            require(type(conn) is int and 0 < conn < 2**64, "missing connection")
            key = (conn, table["table"])
            schema = (table["schema_version"], table["columns"], table["pk_column"])
            pending = self.pending.setdefault(tx, {})
            if mode == "base":
                require("delta" not in table, "delta in baseline")
                rows = {}
                for row in table["rows"]:
                    rid = row["rowid"]
                    require(type(rid) is int and -(2**63) <= rid < 2**63 and rid not in rows
                            and "op" not in row, "invalid baseline row")
                    rows[rid] = row
                self.tables[key] = schema, rows
            else:
                require(key in self.tables and "rows" not in table, "missing or conflicting baseline")
                previous, rows = self.tables[key]
                require(schema == previous, "delta schema mismatch")
            if kind == "TxPrestate":
                require(key not in pending and (mode == "base" or mode == "ref" and table["delta"] == []),
                        "invalid table reference")
                pending[key] = None
            else:
                require(mode == "changes" and key in pending and pending[key] is None,
                        "unmatched table changes")
                rows = rows.copy()
                for change in table["delta"]:
                    row = change.copy()
                    op, rid = row.pop("op"), row["rowid"]
                    require(type(rid) is int and -(2**63) <= rid < 2**63, "invalid delta key")
                    if op == "remove":
                        require(rows.pop(rid, None) == row, "stale old value in delta")
                    else:
                        require(op == "put" and rid not in rows, "invalid insert in delta")
                        rows[rid] = row
                pending[key] = schema, rows
            table["rows"] = [rows[rid] for rid in sorted(rows)]


def frames(raw):
    require(raw[:8] == b"SLMRUN02" and len(raw) >= 20, "invalid recording")
    length, digest = struct.unpack_from("<IQ", raw, 8)
    pos = 20 + length
    require(pos <= len(raw) and checksum(raw[20:pos]) == digest, "bad header")
    header = json.loads(raw[20:pos], object_pairs_hook=unique)
    require(header["complete"] is True and header["fidelity"] == "exact"
            and header["policy"]["mode"] == "all" and not header["redacted_fields"]
            and header["dropped_events"] == header["dropped_bytes"] == header["excluded_requests"] == 0,
            f"incomplete recording {header}")
    history = TableHistory()
    sequence = 0
    while pos < len(raw):
        sequence += 1
        require(pos + 22 <= len(raw), "short frame")
        length, seq, kind, digest = struct.unpack_from("<IQHQ", raw, pos)
        end = pos + 22 + length
        body = raw[pos+22:end]
        require(end <= len(raw) and checksum(raw[pos+4:pos+14] + body) == digest,
                f"bad frame {sequence}")
        event = json.loads(body, object_pairs_hook=unique)
        require(event["seq"] == seq == sequence and event["kind"] == kind
                and event["kind_name"] != "RecordGap", f"inconsistent frame {sequence}")
        history.apply(event)
        yield event
        pos = end
    require(not history.pending, "missing transaction outcome")


def packed(event):
    handle = event.get("handle")
    require(isinstance(handle, dict), "missing handle")
    value = handle.get("packed")
    require(type(value) is int and 0 < value < 2**64 and value >> 32 and value & 0xffffffff
            and type(handle.get("gen")) is type(handle.get("slot")) is int
            and handle == dict(packed=value, gen=value >> 32, slot=value & 0xffffffff),
            "invalid handle identity")
    return value


def audit_window(reply):
    # The native recorder omits an invalid interval, including on overflow.
    # A timing comparison must never benefit from losing these counters.
    heap, copies = reply.get("slime_heap"), reply.get("http_copies")
    fields = {"allocations", "allocated_bytes", "peak_live_bytes", "live_start_bytes",
              "live_end_bytes", "peak_new_live_bytes", "new_live_end_bytes"}
    require(isinstance(heap, dict) and isinstance(copies, dict) and heap.keys() == fields
            and copies.keys() == {"operations", "bytes"}
            and all(type(n) is int and 0 <= n < 2**64 for n in [*heap.values(), *copies.values()]),
            "missing or invalid resource counters")
    require(copies["operations"] <= copies["bytes"]
            and heap["new_live_end_bytes"] <= heap["peak_new_live_bytes"] <= heap["allocated_bytes"]
            and heap["new_live_end_bytes"] <= heap["live_end_bytes"]
            and max(heap["live_start_bytes"], heap["live_end_bytes"], heap["peak_new_live_bytes"])
            <= heap["peak_live_bytes"] <= heap["live_start_bytes"] + heap["peak_new_live_bytes"],
            "inconsistent resource counters")


def audit_http(events, path, exchanges):
    pending, finished = {}, set()
    sockets, closed = set(), set()
    remaining = Counter(exchanges)
    outcomes = Counter()
    for event in events:
        rid, data = event["request_id"], event["payload"]
        if data.get("handle_kind") == "NetConn":
            socket = packed(event)
            if event["kind_name"] == "HandleOpen":
                require(socket not in sockets and socket not in closed, "duplicate socket")
                sockets.add(socket)
            else:
                require(event["kind_name"] == "HandleClose" and socket in sockets
                        and all(h != socket for h, _ in pending.values()), "unmatched socket close")
                sockets.remove(socket)
                closed.add(socket)
        elif event["kind_name"] == "RequestStart":
            require(event["kind"] == 4 and rid and rid != "native" and rid not in pending and rid not in finished
                    and data["method"] == "POST" and data["path"] == path, f"bad request {rid}")
            socket = packed(event)
            require(socket in sockets, "unobserved HTTP connection")
            pending[rid] = socket, data["body"].encode()
        elif event["kind_name"] == "ResponseSent":
            require(event["kind"] == 8 and rid in pending, f"orphan reply {rid}")
            socket, body = pending.pop(rid)
            require(packed(event) == socket, "response on wrong socket")
            audit_window(data)
            exchange = body, data["status"], data["body"].encode()
            require(remaining[exchange] > 0, f"unexpected exchange {rid}")
            remaining[exchange] -= 1
            finished.add(rid)
        elif event["kind_name"] == "TxOutcome":
            require(event["kind"] == 7 and data["incomplete"] is False, "incomplete transaction")
            outcomes[data["outcome"]] += 1
    require(not sockets, "unclosed HTTP connection")
    require(finished and not pending and not any(remaining.values()),
            f"missing exchanges: {len(finished)} of {len(exchanges)} complete, {len(pending)} pending")
    return dict(exchanges=len(finished), tx_outcomes=dict(outcomes))
