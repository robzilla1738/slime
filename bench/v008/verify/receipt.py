"""Bind a local qualification run to its inputs. Never authorizes publication."""
import argparse
from contextlib import closing
import sqlite3
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import os
import platform
import shutil
import subprocess
import sys

import controls
import heap_evidence
import selection_evidence
import semantic_evidence
import transaction_evidence
import w5
import w5_imports

ROOT = Path(__file__).resolve().parents[3]
BENCH = ROOT / "bench/v008"


def require(condition, why):
    if not condition:
        raise ValueError(why)


def unique(pairs):
    values = dict(pairs)
    require(len(values) == len(pairs), "duplicate JSON field")
    return values


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def inputs(binary, mode):
    require(__debug__, "qualification requires Python assertions")
    tools = {}
    for name in ("node", "rustc", "clang", "wasm-ld"):
        path = shutil.which(name)
        require(path, f"missing {name}")
        tools[name] = {"version": command(path, "--version").splitlines()[0], "sha256": digest(Path(path))}
    # A rustup proxy may remain identical when the compiler changes.
    sysroot = Path(command("rustc", "--print", "sysroot"))
    resolved = sysroot / "bin" / "rustc"
    if resolved.is_file():
        tools["rustc"]["compiler_sha256"] = digest(resolved)
    tools["python"] = {"version": platform.python_version(), "sha256": digest(Path(sys.executable))}
    return {
        "parallel": os.environ.get("SLIME_QUALIFY_PARALLEL", "0"),
        "mixed_jobs": os.environ.get("SLIME_MIXED_JOBS", "3"),
        "candidate_jobs": os.environ.get("SLIME_CANDIDATE_JOBS", "2"),
        "conformance_jobs": os.environ.get("SLIME_CONFORMANCE_JOBS", "6"),
        "schema": 1, "mode": mode, "command": ["bash", "bench/v008/qualify.sh", mode],
        "revision": command("git", "rev-parse", "HEAD"),
        "tree": command("git", "rev-parse", "HEAD^{tree}"),
        "dirty": bool(command("git", "status", "--porcelain")),
        "host": platform.platform(), "machine": platform.machine(),
        "compiler": digest(binary), "tools": tools,
        "checks": {str(p.relative_to(ROOT)): digest(p)
                   for p in sorted(BENCH.rglob("*")) if p.is_file()
                   and p.suffix in {".py", ".sh", ".mjs", ".slime", ".toml", ".contract", ".c", ".in"}},
    }


TLS_CHECKS = (
    "[tls-interop] 1. VALID cert (openssl, curl, python ssl, slime_tls): PASS (epoch=1, serial=11)",
    "[tls-interop] TLSv1_2 peer disconnect and recovery: PASS",
    "[tls-interop] TLSv1_3 peer disconnect and recovery: PASS",
    "[tls-interop] 2. WRONG hostname rejected (openssl, curl, python ssl, slime_tls): PASS",
    "[tls-interop] 3. UNTRUSTED CA rejected (openssl, curl, python ssl, slime_tls): PASS",
    "[tls-interop] 4. LIVE cert rotation (same PID/port, openssl/curl/python/slime): PASS (epoch=2, serial=22)",
    "[tls-interop] 5. FAILED rotation keeps active cert live (epoch=1, serial=11): PASS",
    "[tls-interop] 6. EXPIRED cert rejected (openssl, curl, python ssl, slime_tls): PASS",
    "ALL TLS INTEROP CHECKS PASSED.",
)


def tls_coverage(log):
    require(tuple(log.splitlines()) == TLS_CHECKS, "TLS interop and recovery checks missing or inconsistent")


def history(path, count, seed, compiler):
    with path.open() as f:
        rows = (json.loads(line, object_pairs_hook=unique) for line in f)
        return selection_evidence.audit(rows, count, seed, compiler)


def reduction(folder, binary):
    """Read both containers independently of the reducer's own success signal."""
    original = folder / "original.slimecase"
    reduced = folder / "reduced.slimecase"
    require(reduced.stat().st_size < original.stat().st_size, "retained case did not shrink")
    contract = digest(folder / "reduction.contract")
    archive = digest(folder / "source.slimerun")
    for path, expected in (
        (original, ["4101", "11", "12", "15", "13", "4102", "14"]),
        (reduced, ["4101", "12", "15", "13", "4102"]),
    ):
        info = json.loads(command(binary, "open", path, "--json"), object_pairs_hook=unique)
        ids = [row["request_id"] for row in info["timeline"] if row["kind"] == "request_start"]
        require(info["complete"] is True and info["truncated"] is False
                and info["dropped_events"] == 0 and ids == expected
                and info["case_sha256"] == digest(path) and info["contract_sha256"] == contract
                and (info["recording_sha256"] == archive) == (path == original),
                f"lost controls or mismatched source in {path.name}")


def purchases(folder, compiler):
    source = BENCH / "cases/purchases"
    data = read(folder / "receipt.json")
    require(data["schema"] == "slime-purchases/1" and data["compiler_sha256"] == compiler
            and data["contract_sha256"] == digest(source / "purchases.contract")
            and data["case_sha256"] == digest(folder / "purchases.slimecase")
            and data["companion_sha256"] == digest(folder / "purchases.slime")
            and data["interfaces"] == ["cli", "mcp"]
            and data["checked_paths"] == ["direct", "retained", "companion"],
            "purchase inputs or interfaces differ")
    require(data["wrong_retry"]["error_code"] == "E_RESPONSE_MISMATCH"
            and data["wrong_retry"]["exit_code"] == 1
            and data["wrong_retry"]["first_wrong_effect"] == {
                "kind": "retry_receipt_mismatch", "request_id": "4102"
            }, "incorrect retry policy accepted")
    for name in ("broken", "cosmetic", "fixed"):
        candidate = folder / name
        row = data["candidates"][name]
        proof = row["proof"]
        require(row["binary_sha256"] == proof["candidate_sha256"] == digest(candidate / "service")
                and row["source_sha256"] == digest(candidate / "service.slime")
                and row["capture_sha256"] == digest(candidate / "register.slimerun"),
                f"missing purchase artifacts {name}")
        expected = [[4101, 379]]
        events = []
        for key in (4101, 4102):
            receipt_id = 4101 if name == "broken" else key
            events.extend([["RequestStart", str(key), '{"cents":379}'],
                           ["TxOutcome", str(key), "committed"],
                           ["ResponseSent", str(key), 201, '{"purchase":%d,"cents":379}' % receipt_id]])
        if name == "fixed":
            expected.append([4102, 379])
            require(row["source_sha256"] == digest(source / "service.slime")
                    and proof["exit_code"] == 0 and proof["verdict"] == "pass"
                    and proof["first_wrong_effect"] is None, "purchase repair failed")
        else:
            require(proof["exit_code"] == 1 and proof["verdict"] == "fail"
                    and proof["error_code"] == "E_DURABLE_MISMATCH"
                    and proof["first_wrong_effect"] == dict(actual=None, before=None, expected=379,
                        boundary="after_response", column="cents", table="purchases", pk="4102", request_id="4102"),
                    f"missed purchase failure {name}")
        handles = proof["ownership"]
        require(row["rows"] == expected and row["events"] == events and handles["complete"] is True
                and handles["opened"] == handles["closed"] > 3 and not handles["violations"]
                and not handles["leaked"], f"purchase observations differ {name}")
        # The fixed service also accepts a new 801-cent order after restart.
        if name == "fixed":
            expected.append([4103, 801])
        db = (candidate / "register.db").resolve().as_uri() + "?mode=ro"
        with closing(sqlite3.connect(db, uri=True)) as conn:
            actual = conn.execute("SELECT id,cents FROM purchases ORDER BY id")
            require([list(r) for r in actual] == expected, f"wrong recovered purchases {name}")


def redaction(folder, binary):
    """Match the policy, captured evidence and retained container for each probe."""
    contract = digest(BENCH / "cases/purchases/purchases.contract")
    for stem, count, reason, field in (
        ("nested", 2, None, "payment"),
        ("identity", 1, "redacted_request_id", "x-request-id"),
        ("query", 8, "redacted_query", "referer"),
        ("private_url", 1, "redacted_query", "query"),
        ("private_path", 2, "redacted_path", "path"),
        ("opaque", 2, "redacted_body", "raw_body"),
    ):
        recording = folder / f"{stem}.slimerun"
        case = folder / f"{stem}.slimecase"
        raw = recording.read_bytes()
        require(raw.startswith(b"SLMRUN02") and b"SYNTHETIC_FIELD_7359" not in raw
                and b"SYNTHETIC_FIELD_7359" not in case.read_bytes(), f"private marker in {stem}")
        end = 20 + int.from_bytes(raw[8:12], "little")
        header = json.loads(raw[20:end], object_pairs_hook=unique)
        info = json.loads(command(binary, "open", case, "--json"), object_pairs_hook=unique)
        starts = sum(row["kind"] == "request_start" for row in info["timeline"])
        require(starts == count and field in header["redacted_fields"]
                and header["incomplete_reason"] == reason and info["complete"] is (reason is None)
                and info["truncated"] is False and info["dropped_events"] == 0
                and info["contract_sha256"] == contract and info["recording_sha256"] == digest(recording)
                and info["case_sha256"] == digest(case), f"mismatched redaction evidence for {stem}")


def check_purchase(path):
    db = path.resolve().as_uri() + "?mode=ro"
    with closing(sqlite3.connect(db, uri=True)) as conn:
        require(list(conn.execute("SELECT id,cents FROM purchases")) == [(4101, 379)],
                f"expected one committed purchase in {path}")


def recording_event_limits(folder, binary):
    full = []
    for name in ("full", "exact", "short", "zero"):
        tape = folder / f"ring-{name}.slimerun"
        check_purchase(tape.with_suffix(".db"))
        raw = tape.read_bytes()
        end = 20 + int.from_bytes(raw[8:12], "little")
        header = json.loads(raw[20:end], object_pairs_hook=unique)
        info = json.loads(command(binary, "open", tape, "--json"), object_pairs_hook=unique)
        if name == "full":
            full = info["timeline"]
            ids = [e["request_id"] for e in full if e["kind"] == "request_start"]
            require(ids == ["4101"] and [e["sequence"] for e in full] == list(range(1, len(full) + 1)),
                    "incorrect baseline sequence")
        count = {"full": len(full), "exact": len(full), "short": len(full) - 1, "zero": 0}[name]
        policy = 'mode = "all"\n' if name == "full" else f"[limits]\nmax_ring_events = {count}\n"
        dropped = len(full) - count
        require(tape.with_suffix(".toml").read_text() == policy
                and info["format"] == "SLMRUN02" and info["recording_sha256"] == digest(tape)
                and info["truncated"] is False and info["timeline"] == full[:count]
                and info["complete"] is header["complete"] is (dropped == 0)
                and header["incomplete_reason"] == ("ring_overflow" if dropped else None)
                and info["dropped_events"] == header["dropped_events"] == dropped
                and (header["dropped_bytes"] > 22 * dropped if dropped else header["dropped_bytes"] == 0),
                f"invalid event-limit recording {name}")
        warning = tape.with_suffix(".stderr").read_text()
        require(warning.count("recording incomplete") == int(bool(dropped)) and
                (not dropped or (f"event limit reached ({count})" in warning and "max_ring_events" in warning)),
                f"incorrect event limit warning {name}")
        if dropped:
            case = tape.with_suffix(".slimecase")
            kept = json.loads(command(binary, "open", case, "--json"), object_pairs_hook=unique)
            require(kept["complete"] is False and kept["dropped_events"] == dropped
                    and kept["timeline"] == full[:count] and kept["recording_sha256"] == digest(tape)
                    and kept["contract_sha256"] == digest(BENCH / "cases/purchases/purchases.contract")
                    and kept["case_sha256"] == digest(case), f"invalid retained event-limit case {name}")


def recording_policy(folder, binary):
    command(sys.executable, "-B", BENCH / "cases/record_windows.py",
            folder / "windows.slimerun", folder / "fifo.slimerun", folder / "pool.slimerun")

    # Reopen each distinct control. A missing tail or a different incomplete
    # capture must not satisfy a negative expectation by returning non-pass.
    start = ("handle_open", ""), ("request_start", "A")
    pair = [*start, ("request_start", "B")]
    first = ("response_sent", "A")
    second = ("response_sent", "B")
    end = ("handle_close", "B")
    abort = [("client_disconnect", "A"), ("handle_close", "A")]
    pending = [("request_start", f"id-{i}") for i in range(64)]
    tests = {
        "fifo": (None, 0, [*pair, ("request_start", "C"), first, second, ("response_sent", "C"),
                           ("request_start", "D"), ("response_sent", "D"), ("handle_close", "D")]),
        "fifo-store": (None, 0, [*pair, first, ("tx_outcome", ""), second, end]),
        "gap": ("<REDACTED>", 1, [("record_gap", "native")]),
        "fifo-private": ("redacted_query", 0, [*pair, first, second, end]),
        "fifo-duplicate": ("unsupported_http_overlap", 1, [*start, *abort]),
        "fifo-limit": ("http_pipeline_limit_exceeded", 2, [*start, *pending, *abort]),
        "fifo-framing": ("ambiguous_response_framing", 1, [*pair, first, ("handle_close", "A")]),
        "fifo-close": ("incomplete_http_pipeline", 1, [*pair, first, ("client_disconnect", "B"), end]),
        # 103 request bytes and 89 response bytes, varying one cut at a time.
        "splits": (None, 0, [*pair, first, second, end] * 191),
    }
    for name, (reason, dropped, expected) in tests.items():
        tape = folder / f"{name}.slimerun"
        raw = tape.read_bytes()
        pos = 20 + int.from_bytes(raw[8:12], "little")
        header = json.loads(raw[20:pos], object_pairs_hook=unique)
        info = json.loads(command(binary, "open", tape, "--json"), object_pairs_hook=unique)
        actual = [(e["kind"], e["request_id"]) for e in info["timeline"]]
        reconciled = name in {"fifo", "splits"}
        require(info["format"] == "SLMRUN02" and info["recording_sha256"] == digest(tape)
                and info["truncated"] is False and actual == expected
                and info["complete"] is header["complete"] is (reason is None)
                and info["reconciled"] is reconciled
                and info["ambiguous_transaction_ownership"] is (name == "fifo-store")
                and (info["gap_count"] == 0) is reconciled
                and header["incomplete_reason"] == reason
                and info["dropped_events"] == header["dropped_events"] == dropped
                and b"SYNTHETIC_FIELD_7359" not in raw, f"invalid pipeline evidence {name}")
        data = []
        for i, (_, rid) in enumerate(expected):
            stop = pos + 22 + int.from_bytes(raw[pos:pos+4], "little")
            event = json.loads(raw[pos+22:stop], object_pairs_hook=unique)
            require(event["seq"] == i+1 and event["request_id"] == rid,
                    f"incorrect {name} frame {i+1}")
            if name == "splits":
                gen = i // 6 + 1
                require(event["handle"] == dict(slot=1, gen=gen, packed=gen << 32 | 1),
                        f"incorrect connection at split {gen}")
            data.append(event["payload"])
            pos = stop
        require(pos == len(raw), f"unexpected trailing data in {name}")
        if name == "fifo-store":
            require(data[4]["request_scope"] == "overlap" and data[4]["outcome"] == "committed"
                    and data[4]["tx"] == (1 << 32 | 77), "missing shared transaction")
        elif name == "gap":
            require(header["redacted_fields"] == ["detail"] and data[0]["gap_kind"] == "<REDACTED>",
                    "incorrect recording gap redaction")
        elif name == "fifo-private":
            require(set(header["redacted_fields"]) == {"query", "raw_body"}
                    and data[2]["path"] == data[4]["body"] == "<REDACTED>"
                    and data[3]["body"] == "a", "incorrect pipeline redaction")
        elif name == "fifo-framing":
            require(data[3] == {"status": 200, "body": "a"}, "unexpected ambiguous reply evidence")
        elif name == "splits":
            for i in range(0, len(data), 6):
                a, b, x, y = data[i+1:i+5]
                require((a["path"], b["path"], b["body"]) == ("/first", "/second", "{}")
                        and (x["status"], x["body"], y["status"], y["body"]) == (201, "a", 202, "b"),
                        f"incorrect exchange at split {i//6+1}")

    for name in ("pipeline", "keepalive"):
        tape = folder / f"{name}.slimerun"
        info = json.loads(command(binary, "open", tape, "--json"), object_pairs_hook=unique)
        ok = name == "keepalive"
        ids = [event["request_id"] for event in info["timeline"] if event["kind"] == "request_start"]
        require(info["format"] == "SLMRUN02" and info["recording_sha256"] == digest(tape)
                and info["complete"] is ok and info["reconciled"] is ok
                and ids == (["alpha", "beta", "req_1"] if ok else ["alpha"]),
                f"incorrect {name} recording")
    require((folder / "prior.slimerun").read_bytes() == b"prior"
            and not list(folder.glob("*.tmp.*")), "short write damaged prior recording")
    require(not list(folder.glob("disabled-*.slimerun")), "disabled recorder persisted data")
    for i in range(13):
        check_purchase(folder / f"disabled-{i}.db")
    for key, values in {
        "capture_unrelated": ("false", "true"),
        "allow_share": ("false", "true"),
        "target_requests": ("[]", '["4101"]'),
        "allow_fields": ("[]", '["cents"]'),
    }.items():
        for i, value in enumerate(values):
            stem = folder / f"disabled-{key}-{i}"
            check_purchase(stem.with_suffix(".db"))
            require(stem.with_suffix(".toml").read_text() == f'mode = "all"\n{key} = {value}\n'
                    and f"unsupported native recording policy key {key}" in stem.with_suffix(".stderr").read_text(),
                    f"missing rejection for {key} = {value}")
    recording_event_limits(folder, binary)
    retained = folder / "retained"
    winners = list(retained.glob("[0-4].slimerun"))
    require(len(winners) == 1 and winners[0].read_bytes().startswith(b"SLMRUN02")
            and (retained / "earlier.slimerun").read_bytes() == b"preserve me"
            and not (retained / "other.bin").exists() and not (folder / "zero.slimerun").exists()
            and not list(retained.glob("*.tmp.*")), "retention count or preservation mismatch")
    for i in range(5):
        check_purchase(retained / f"{i}.db")
    private = folder / "private.slimerun"
    data = private.read_bytes()
    require(data.startswith(b"SLMRUN02") and b"SYNTHETIC_FIELD_7359" not in data
            and b'"X-Private":"<REDACTED>"' in data, "long deny list failed")
    for budget in (0, 4096):
        recording = folder / f"limit-{budget}.slimerun"
        case = recording.with_suffix(".slimecase")
        raw = recording.read_bytes()
        end = 20 + int.from_bytes(raw[8:12], "little")
        header = json.loads(raw[20:end], object_pairs_hook=unique)
        info = json.loads(command(binary, "open", case, "--json"), object_pairs_hook=unique)
        warning = recording.with_suffix(".stderr").read_text()
        require(warning.count("recording incomplete") == 1 and f"byte limit reached ({budget})" in warning
                and "max_bytes" in warning and "--record-policy" in warning, f"invalid warning {budget}")
        used = len(raw) - end
        require(0 <= used <= budget and bool(used) == bool(budget)
                and header["incomplete_reason"] == "byte_limit_exceeded"
                and header["dropped_bytes"] > 0 and info["complete"] is False
                and info["dropped_events"] == header["dropped_events"] > 0
                and info["recording_sha256"] == digest(recording)
                and info["contract_sha256"] == digest(BENCH / "cases/purchases/purchases.contract")
                and info["case_sha256"] == digest(case), f"invalid byte-limit evidence {budget}")


def editor_coverage(path, n, compiler):
    lines = path.read_text().splitlines()
    require(lines, "missing editor evidence")
    editor = json.loads(lines[-1], object_pairs_hook=unique)
    require(isinstance(editor, dict), "invalid editor evidence")
    disk = editor.get("disk")
    expected = {
        "count": 12, "renames": 4, "comparisons": 11, "failures": 11,
        "reused": 19, "diagnostics": 1,
        "corpusSha256": "9c7f869f3848879ae642b6b3a987e5cb5fe58b482329a05a23b90fbdaca93f3e",
    }
    # JSON true and 1.0 compare equal to 1 in Python. Neither is a count.
    require(disk == expected and all(type(disk[key]) is type(value) for key, value in expected.items()),
            "multi-file editor coverage mismatch")
    layout = editor.get("layout")
    expected_layout = {
        "count": 16, "missing": 2, "webBuilds": 7,
        "corpusSha256": "3c0d5324141f821ec830566c3c9df63877805a3a47930902af6c42a632a75eba",
    }
    require(layout == expected_layout and all(type(layout[k]) is type(v) for k, v in expected_layout.items()),
            "layout edit coverage mismatch")
    targets = {
        "count": 10, "nativeBuilds": 6, "webBuilds": 6, "diffTargets": ["native", "web"],
        "corpusSha256": "5c3e691d6aca839ce9cf285c4e43d4c1a8d93e92fe4a838de6c4b91a42bdbbde",
        "observations": [["base", 10, 70], ["rename", 10, 70], ["native", 11, 70],
                         ["web", 10, 71], ["both", 12, 72], ["restored", 10, 70]],
    }
    # Check both executable answers in order, retaining integer types even in nested rows.
    require(json.dumps(editor.get("targetEvidence"), sort_keys=True) == json.dumps(targets, sort_keys=True),
            "target edit coverage mismatch")
    require(editor["compilerSha256"] == compiler and type(editor["count"]) is int and editor["count"] == 2*n
            and type(editor["planted"]) is int and editor["planted"] == n and editor["realImporter"] is True
            and editor["embedded"] == {
                "count": 13, "missing": 1,
                "corpusSha256": "2ecc8af81f083db04cc19852f6e2aeafdaa27368f780b648dab7ae03014ac0ee",
            }
            and editor["transitive"] == {
                "count": 16,
                "corpusSha256": "47c49d99926cd9f84e8c07d58fe349cd4fb26ae9b038e6328ed7a591856ad7f3",
            }
            and editor["gpu"]["count"] == 4
            and editor["allocations"] == {"count": 4, "site": "ColumnsNew", "compilerAnalysis": "static"},
            "adapter coverage mismatch")


def handoff_results(results):
    writer = ["main", "worker", "db_open", "db_ready", "writer_ready"]
    expected = {}
    for key, steps, event in (
        ("config", ["main"], {"event": "config_send_failed"}),
        ("ready", writer, {"event": "writer_not_ready"}),
        ("missing", ["main"], {"error": "missing_db_arg"}),
        ("occupied", [*writer, "listen"], {"event": "listen_failed"}),
    ):
        expected[key] = dict(exit=1, stdout="", steps=steps, events=[event])
    receipt = dict(req_id="A", total_cents="7", decisions=[1])
    for key in ("initial", "restart"):
        expected[key] = dict(exit=0, steps=[*writer, "listen", "listening"], status=200, receipt=receipt)
    transaction_evidence.expect(results, expected, "W5 startup outcomes")


def handoff(folder, compiler):
    report = read(folder / "startup.json")
    require(report["schema"] == 1 and report["compiler"] == compiler, "wrong W5 startup input")
    handoff_results(report["results"])
    binaries = {name: digest(folder / name / "main") for name in ("config", "ready", "service")}
    require(report["binaries"] == binaries and len(set(binaries.values())) == 3, "wrong W5 startup binaries")
    source = (ROOT / "apps/order_service/slime_native/src/main.slime").read_text()
    config = "    match db_cfg_ch.try_send_owned(cfg_db) {"
    ready = "    let mut running = match ready_ch.try_send_owned(1u32) {"
    failure = """    let rejected: Chan<u32> = Chan.bounded(1usize)
    rejected.close()
    let mut running = match rejected.try_send_owned(1u32) {"""
    require(source.count(config) == source.count(ready) == 1, "W5 startup mutation sites")
    for name, code in (("service", source), ("config", source.replace(config, "    db_cfg_ch.close()\n" + config)),
                       ("ready", source.replace(ready, failure))):
        require((folder / name / "main.slime").read_text() == code, f"wrong W5 {name} source")
    for path in ("config/rejected", "ready/rejected", "missing", "service/rejected",
                 "service/healthy-initial", "service/healthy-restart"):
        data = (folder / (path + ".slimerun")).read_bytes()
        count = 1 if path.startswith("service/healthy-") else 0
        end = 20 + int.from_bytes(data[8:12], "little")
        require(data.startswith(b"SLMRUN02") and end <= len(data), f"W5 startup recording at {path}")
        header = json.loads(data[20:end], object_pairs_hook=unique)
        require(header["complete"] is True and header["dropped_events"] == 0
                and header["schema_id"] == ("native_http_sql_v1" if count else "native_v1")
                and data.count(b'"kind_name":"RequestStart"') == count
                and data.count(b'"kind_name":"ResponseSent"') == count, f"W5 startup traffic at {path}")
    db = folder / "service/healthy.sqlite"
    with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro&immutable=1", uri=True)) as conn:
        require(conn.execute("SELECT id, cents FROM orders").fetchall() == [("1", 7)]
                and conn.execute("SELECT id, total FROM ledger").fetchall() == [(1, 7)], "W5 startup ledger")
        rows = conn.execute("SELECT req_id, outcome FROM requests").fetchall()
        require(len(rows) == 1 and rows[0][0] == "A", "W5 startup request")
        transaction_evidence.expect(json.loads(rows[0][1], object_pairs_hook=unique),
                                    report["results"]["restart"]["receipt"], "W5 startup durable receipt")


def audit(out, binary, mode):
    compiler = digest(binary)
    purchases(out / "purchases", compiler)
    reduction(out / "reduction", binary)
    folder = out / "contention"
    transaction_evidence.contention(read(folder / "contention.json"), folder, compiler)
    redaction(out / "redaction", binary)
    recording_policy(out / "record-policy", binary)
    if sys.platform == "linux":
        command(sys.executable, "-B", BENCH / "cases/record_tables.py",
                "--slime", binary, "--verify", "--out", out / "record-tables")
    command(sys.executable, "-B", BENCH / "cases/purchases/audit_cancellation.py",
            "--slime", binary, "--out", out / "purchases-cancel")
    smoke = mode == "smoke"
    distinct_history = command(sys.executable, "-B", BENCH / "editor/distinct.py", binary,
                      out / "distinct.jsonl", "--verify", *(["--smoke"] if smoke else []))
    transaction_evidence.expect(read(out / "distinct.json"), json.loads(distinct_history),
                                "distinct editor replay")
    require((out / "context-history.log").read_text().splitlines() == [
        f"{target} {6 if smoke else 500} distinct CLI, MCP and definition checks passed"
        for target in ("native", "web")], "incomplete target-specific context history")
    command(sys.executable, "-B", BENCH / "cases/purchases/cancel_precedence.py",
            "--slime", binary, "--out", out / "cancel-precedence", "--verify",
            "--capture", out / "purchases-cancel/commit/register.slimerun")
    command(sys.executable, "-B", BENCH / "cases/purchases/audit_edits.py",
            "--slime", binary, "--out", out / "cancel-edits", "--groups", "1" if smoke else "34")
    n = 12 if smoke else 1000
    incident = read(out / "incident.json")
    require(incident["cli_sha256"] == compiler and incident["budget"] == 30
            and incident["case_sha256"] == digest(ROOT / "apps/dispatch/replay/incident.slimecase"),
            "incident compiler, budget or fixture mismatch")
    for row, (kind, version, verdict, budget) in zip(incident["rows"], (
            ("broken", 2, "fail", True), ("snapshot", 1, "pass", False),
            ("fixed", 1, "pass", True)), strict=True):
        proof = row["proof"]
        steps = row["steps"]
        handles = proof["ownership"]
        require(row["kind"] == kind and proof["verdict"] == verdict and len(steps) == 5
                and steps[0]["name"] == "reserve" and steps[0]["version"] == version
                and steps[0]["status"] == 201 and steps[0]["expected"] == 1
                and row["correct"] is (verdict == "pass") and row["within_budget"] is budget
                and handles["complete"] is True and handles["opened"] == handles["closed"] == row["opened"]
                and (0 < row["opened"] <= 30) is budget, f"incident mismatch {kind}")
    tls_coverage((out / "tls.log").read_text())
    for filename in ("server.log", "compute.log"):
        require((out / filename).stat().st_size > 0, f"empty {filename}")
    compute = out / "dispatch-cpu"
    command(sys.executable, "-B", BENCH / "verify/report.py", "dispatch_cpu",
            compute / "points.json", compute / "dispatch.mjs", compute / "evidence.json",
            "--revision", read(out / "start.json")["inputs"]["revision"], "--compiler", binary)
    require("PASS Dispatch startup exit codes, grants, port conflict and clean restart"
            in (out / "server.log").read_text().splitlines(), "missing Dispatch startup evidence")
    w5.tap((out / "dispatch-runner.log").read_text(), [
        "an occupied port 8790 prevents browser actions",
        "an occupied port 8791 prevents browser actions",
        "both servers are ready and released after a failed browser check",
    ], "Dispatch listener ownership and restart")
    semantic = read(out / "semantics/report.json")
    sources = {str(p.relative_to(BENCH / "semantics").with_suffix("")): digest(p)
               for p in (BENCH / "semantics").rglob("*.slime")}
    require(semantic["compiler"] == compiler and semantic["sources"] == sources
            and len(semantic["checks"]) == 109 and semantic["verdict"] == "PASS", "semantic fixture mismatch")
    semantic_evidence.audit(semantic)
    editor_coverage(out / "editor.log", n, compiler)
    history(out / "selection.jsonl", n, 8401, compiler)
    report = read(out / "conformance/report.json")
    require(report["compiler"] == compiler and report["smoke"] is smoke
            and report["backendExecutions"] == (208 if smoke else 400112)
            and report["uniqueSources"] == (45 if smoke else 110013), "conformance mismatch")
    command(sys.executable, "-B", BENCH / "conformance/audit.py", out / "conformance",
            *(["--smoke"] if smoke else []))
    require(read(out / "text/text.json")["compiler"] == compiler, "text conformance compiler mismatch")
    command(sys.executable, "-B", BENCH / "conformance/text_audit.py", out / "text")
    command(sys.executable, "-B", BENCH / "conformance/float_audit.py", binary, out / "float")
    command(sys.executable, "-B", BENCH / "conformance/boundary.py", binary, out / "boundary",
            "--verify", *(["--smoke"] if smoke else []))
    mixed = out / "mixed-values"
    require(read(mixed / "mixed.json")["compiler"] == compiler, "mixed conformance compiler mismatch")
    command(sys.executable, "-B", BENCH / "conformance/mixed_audit.py", mixed,
            *(["--smoke"] if smoke else []))
    command(sys.executable, "-B", BENCH / "conformance/channels_audit.py",
            "--slime", binary, "--out", out / "channels", *(["--smoke"] if smoke else []))
    if not smoke:
        require(not (out / "launch-failures").exists(), "candidate launch failed")
        controls.decoys(read(out / "decoys.json"))
        controls.packages([json.loads(line, object_pairs_hook=unique)
                           for line in (out / "packages.jsonl").read_bytes().splitlines()], compiler)
        controls.interrupted(read(out / "interrupted.json"), (out / "interrupted.log").read_text(), compiler)
        command(sys.executable, "-B", BENCH / "cases/pipeline.py", "--verify",
                binary, out / "order-record/slime_order", out / "pipeline")
        command(sys.executable, "-B", BENCH / "cases/close.py", "--verify",
                out / "shop-http/slime_shop", out / "dispatch-server", out / "close")
        w5.connections((out / "order/connections.log").read_text())
        w5.protocol((out / "order/protocol.log").read_text())
        require((out / "shop-startup.log").read_text().splitlines() == [
            f"PASS {mode} startup failures, health, SIGTERM and restart" for mode in ("HTTP", "TLS")
        ], "missing Shop startup evidence")
        for service in ("shop-http", "shop-tls"):
            proof = (out / service / "writes.log").read_text()
            require(proof.startswith("PASS statement reuse after schema changes, ignored writes, abort, conflict and retry "),
                    f"missing rollback evidence for {service}")
        order = out / "order"
        w5.writes((order / "writes.log").read_text())
        require(not (order / "load.json.failures.json").exists(), "failed W5 trial")
        load = read(order / "load.json")
        binary_hash = digest(order / "slime_order")
        w5.audit(load, binary_hash)
        w5_imports.audit(order / "load.json.imports", binary_hash, load)
        command(sys.executable, "-B", BENCH / "peers/dispatch.py", "--verify",
                "--slime", binary, "--out", out / "peer")
        transaction_evidence.shop(read(out / "shop-schedule.json"), compiler)
        transaction_evidence.dispatch(read(out / "history.json"))
        require("Stalled W5 writer correctly inconclusive." in (out / "startup.log").read_text(),
                "missing startup observation")
        handoff(out / "w5-handoff", compiler)
        heap_evidence.dispatch(read(out / "heap.json"), compiler)
        heap_evidence.shop(read(out / "shop-heap.json"), compiler)
        mixed = []
        for seed in range(8401, 8411):
            trace = out / f"mixed/{seed}.jsonl"
            stats = history(trace, 10000, seed, compiler)
            mixed.append(dict(stats, trace_sha256=digest(trace)))
        require(json.dumps(read(out / "mixed/report.json"), sort_keys=True) == json.dumps(mixed, sort_keys=True),
                "mixed campaign summary mismatch")
        command(sys.executable, "-B", BENCH / "cases/audit.py", "--slime", binary,
                *(out / f"{service}.json" for service in ("shop", "w5", "dispatch")))


def manifests(out):
    return {str(p.relative_to(out)): digest(p) for p in sorted(out.rglob("*"))
            if p.is_file() and p != out / "receipt.json" and p.suffix in {".json", ".jsonl", ".log", ".slimecase", ".slimerun", ".contract", ".sqlite"}}


def save(path, data):
    with path.open("x") as f:
        json.dump(data, f, indent=2, sort_keys=True)
        f.write("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("start", "finish", "verify"))
    parser.add_argument("mode", choices=("full", "smoke"))
    parser.add_argument("compiler", type=Path)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    out = args.directory.resolve(strict=True)
    binary = args.compiler.resolve(strict=True)
    expected = inputs(binary, args.mode)
    start = out / "start.json"
    receipt = out / "receipt.json"
    now = datetime.now(timezone.utc).isoformat()
    if args.action == "start":
        save(start, {"started": now, "inputs": expected})
        return
    require(read(start)["inputs"] == expected, "run inputs changed")
    if args.action == "verify":
        require(read(receipt)["files"] == manifests(out), "missing or changed evidence")
    audit(out, binary, args.mode)
    if args.action == "finish":
        save(receipt, {"finished": now, "files": manifests(out),
                       "scope": "Local compiler and service checks only", "reviewer": None})
    print("Local evidence checked", args.mode, digest(receipt))


if __name__ == "__main__":
    main()
