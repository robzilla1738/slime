"""Exercise native recorder limits and publication using a real register and fixed frames."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent / "purchases"))
from redaction import MARKER, inconclusive, inspect, send_probe
from run import HERE, POLICY, REQUEST, ROOT, build, post, receipt, server


def inspect_cli(slime, archive):
    args = dict(name="slime_inspect_case", arguments=dict(path=str(archive)))
    request = dict(jsonrpc="2.0", id=1, method="tools/call", params=args)
    reply = subprocess.run([slime, "mcp"], input=json.dumps(request) + "\n", capture_output=True,
                           check=True, text=True, timeout=15)
    direct = subprocess.check_output([slime, "open", archive, "--json"], timeout=15)
    info = json.loads(direct)
    assert info == json.loads(json.loads(reply.stdout)["result"]["content"][0]["text"])
    assert info["format"] == "SLMRUN02" and info["case_sha256"] is info["contract_sha256"] is None
    assert info["recording_sha256"] == sha256(archive.read_bytes()).hexdigest()
    assert all(set(event) == {"sequence", "kind", "request_id", "span"} for event in info["timeline"])
    assert b"/first" not in direct and b"/parallel" not in direct and b"/second" not in direct
    return info


def check_portable_controls(binary, out):
    for key, values in {
        "capture_unrelated": ("false", "true"),
        "allow_share": ("false", "true"),
        "target_requests": ("[]", '["4101"]'),
        "allow_fields": ("[]", '["cents"]'),
    }.items():
        for i, value in enumerate(values):
            stem = out / f"disabled-{key}-{i}"
            policy = stem.with_suffix(".toml")
            policy.write_text(f'mode = "all"\n{key} = {value}\n')
            archive = stem.with_suffix(".slimerun")
            log = stem.with_suffix(".stderr")
            with log.open("w") as stderr, server(binary, stem.with_suffix(".db"), archive,
                                                policy, stderr=stderr) as port:
                assert post(port, 4101, REQUEST) == (201, receipt(4101))
            assert not archive.exists(), (key, value)
            assert f"unsupported native recording policy key {key}" in log.read_text()


def check_event_limits(slime, binary, out):
    def capture(name, limit=None):
        archive = out / f"ring-{name}.slimerun"
        policy = archive.with_suffix(".toml")
        policy.write_text('mode = "all"\n' if limit is None else f"[limits]\nmax_ring_events = {limit}\n")
        log = archive.with_suffix(".stderr")
        with log.open("w") as stderr, server(binary, archive.with_suffix(".db"), archive,
                                            policy, stderr=stderr) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
        warning = log.read_text()
        if name in ("short", "zero"):
            assert warning.count("recording incomplete") == 1
            assert f"event limit reached ({limit})" in warning and "max_ring_events" in warning
        else:
            assert "recording incomplete" not in warning
        header, _ = inspect(archive)
        info = inspect_cli(slime, archive)
        count = len(info["timeline"])
        assert [e["sequence"] for e in info["timeline"]] == list(range(1, count + 1))
        assert info["dropped_events"] == header["dropped_events"]
        return archive, header, info["timeline"]

    _, header, full = capture("full")
    assert header["complete"] and len(full) > 1
    _, header, exact = capture("exact", len(full))
    assert header["complete"] and not header["dropped_events"] and not header["dropped_bytes"]
    assert exact == full
    for name, limit in (("short", len(full) - 1), ("zero", 0)):
        archive, header, timeline = capture(name, limit)
        assert timeline == full[:limit]
        assert not header["complete"] and header["incomplete_reason"] == "ring_overflow"
        assert header["dropped_events"] == len(full) - limit
        assert header["dropped_bytes"] > 22 * header["dropped_events"]
        inconclusive(slime, binary, archive, POLICY)


def check_retention(binary, out, policy):
    folder = out / "retained"
    folder.mkdir()
    policy.write_text("[limits]\nmax_retained = 2\n")
    existing = folder / "earlier.slimerun"
    existing.write_bytes(b"preserve me")
    finish = Barrier(5, timeout=10)

    def compete(i):
        with server(binary, folder / f"{i}.db", folder / f"{i}.slimerun", policy) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
            finish.wait()

    with ThreadPoolExecutor(max_workers=5) as pool:
        list(pool.map(compete, range(5)))
    assert existing.read_bytes() == b"preserve me"
    winner, = folder.glob("[0-4].slimerun")
    header, events = inspect(winner)
    assert header["complete"] and len(events) == 2
    saved = winner.read_bytes()
    for i, (limit, dest) in enumerate([(3, winner), (3, folder / "other.bin"),
                                       (0, out / "zero.slimerun")]):
        policy.write_text(f"max_retained = {limit}\n")
        with server(binary, folder / f"another-{i}.db", dest, policy) as port:
            assert post(port, 4102, REQUEST) == (201, receipt(4102))
        assert dest == winner or not dest.exists()
        assert winner.read_bytes() == saved
    assert not list(folder.glob("*.tmp.*"))


def check(slime, out):
    source = ROOT / "runtime/slime-rt-record/test_runtime_policy.c"
    test = out / "check-policy"
    store = ROOT / "runtime/slime-rt-store"
    if sys.platform == "linux":
        import record_delta
        record_delta.check(slime, out, store)
    for name, sources in (
        ("check-snapshots", [Path(__file__).with_name("snapshot_capacity.c")]),
        ("check-store", [store / "slime_store.c", store / "test_slime_store_faults.c"]),
    ):
        subprocess.run(["cc", "-std=c11", "-O2", "-pthread", "-DSLIME_STORE_FAULT_INJECT",
                        "-DSLIME_STORE_RECORDING", "-I", store, *sources, "-lsqlite3",
                        "-o", out / name], check=True)
        subprocess.run([out / name], cwd=out, check=True, timeout=30)
    subprocess.run(["cc", "-std=c11", "-O2", "-pthread", "-DSLIME_RECORD_HEAP",
                    "-DSLIME_CAP_DB_ACTIVE", "-DSLIME_STORE_RECORDING", "-I", store,
                    source, store / "slime_store.c", "-lsqlite3", "-o", test], check=True)
    subprocess.run([test], cwd=out, check=True, timeout=10)
    subprocess.run([test, "frame-storage"], cwd=out, check=True, timeout=10)
    saturated = subprocess.run([test, "saturated.slimerun"], cwd=out, check=True,
                               capture_output=True, timeout=10)
    assert saturated.stderr.count(b"recording incomplete") == 1

    subprocess.run([test, "windows.slimerun"], cwd=out, check=True, timeout=10)
    subprocess.run([test, "pool.slimerun"], cwd=out, check=True, timeout=10)
    # Keep the single-message fast path separate from the 191 split points.
    # Each tape starts with a fresh recorder and sequence number one.
    subprocess.run([test, "whole.slimerun"], cwd=out, check=True, timeout=10)
    whole = inspect_cli(slime, out / "whole.slimerun")
    assert whole["complete"] and not whole["truncated"] and whole["dropped_events"] == 0
    assert [(e["kind"], e["request_id"]) for e in whole["timeline"]] == [
        ("handle_open", ""),
        *([("request_start", "sample"), ("response_sent", "sample")] * 3),
        ("handle_close", "sample"),
    ]
    subprocess.run([test, "splits.slimerun"], cwd=out, check=True, timeout=10)
    subprocess.run([test, "fifo.slimerun"], cwd=out, check=True, timeout=10)
    pipeline = out / "fifo.slimerun"
    info = inspect_cli(slime, pipeline)
    assert info["complete"] and info["reconciled"] and not info["gap_count"]
    assert [e["request_id"] for e in info["timeline"]] == ["", *"ABCABCDDD"]
    subprocess.run([sys.executable, "-B", Path(__file__).with_name("record_windows.py"),
                    out / "windows.slimerun", pipeline, out / "pool.slimerun"], check=True, timeout=10)

    subprocess.run([test, "fifo-store.slimerun"], cwd=out, check=True, timeout=10)
    shared = inspect_cli(slime, out / "fifo-store.slimerun")
    assert shared["complete"] and not shared["reconciled"] and shared["ambiguous_transaction_ownership"]
    assert [e["request_id"] for e in shared["timeline"] if e["kind"] == "tx_outcome"] == [""]

    gap = out / "gap.slimerun"
    subprocess.run([test, gap.name], cwd=out, check=True, timeout=10)
    header, _ = inspect(gap)
    info = inspect_cli(slime, gap)
    assert not info["complete"] and not info["reconciled"] and info["gap_count"]
    assert header["incomplete_reason"] == "<REDACTED>" and header["redacted_fields"] == ["detail"]

    for name, reason in {
        "duplicate": "unsupported_http_overlap",
        "private": "redacted_query",
        "limit": "http_pipeline_limit_exceeded",
        "framing": "ambiguous_response_framing",
        "close": "incomplete_http_pipeline",
    }.items():
        archive = out / f"fifo-{name}.slimerun"
        subprocess.run([test, archive.name], cwd=out, check=True, timeout=10)
        header, frames = inspect(archive)
        info = inspect_cli(slime, archive)
        assert not info["complete"] and not info["reconciled"] and info["gap_count"]
        assert not header["complete"] and header["incomplete_reason"] == reason
        if name == "private":
            assert frames[1]["path"] == "<REDACTED>"
            assert [f["body"] for f in frames if "status" in f] == ["a", "<REDACTED>"]

    for name in ("keepalive", "pipeline"):
        archive = out / f"{name}.slimerun"
        subprocess.run([test, archive.name], cwd=out, check=True, timeout=10)
        header, frames = inspect(archive)
        info = inspect_cli(slime, archive)
        if name == "pipeline":
            assert not info["complete"] and not info["reconciled"] and info["gap_count"]
            assert not header["complete"] and header["incomplete_reason"] == "unsupported_http_overlap"
            continue
        assert info["complete"] and info["reconciled"] and not info["gap_count"]
        assert header["complete"] and not header["dropped_events"]
        assert [f["path"] for f in frames if "path" in f] == ["/first", "/parallel", "/second"]
        assert [f["http_copies"]["bytes"] for f in frames if "status" in f] == [37, 37, 11]

    binary = build(slime, out / "register", (HERE / "service.slime").read_text())
    policy = out / "policy.toml"
    for i, bad in enumerate([
        b'mode = "alligator"', b'mode = "all"\nmode = "failed"', b'deny_fields = [private]',
        b'deny_fields = ["private" "second"]', b'deny_fields = ["private"] trailing',
        b'deny_fields = []\nredact_fields = ["private"]', b'max_bytes = -1',
        b'max_bytes = 18446744073709551616', b'max_bytes = 100__000',
        b'unknown = true', b'#' * 65537, b'#\0\ndeny_fields = ["private"]',
        b'mode = "off"',
    ]):
        policy.write_bytes(bad)
        archive = out / f"disabled-{i}.slimerun"
        with server(binary, out / f"disabled-{i}.db", archive, policy) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
        assert not archive.exists(), bad[:80]

    policy.write_text('[record]\nmode = "all"\n[limits]\nmax_bytes = 262_144\n'
                      '[redaction]\ndeny_fields = [\n' + '"unused",' * 155 +
                      '"field#one", # comment\n "X-Private",\n]\n')
    archive = out / "private.slimerun"
    with server(binary, out / "private.db", archive, policy) as port:
        send_probe(port, "/bad", {"X-Private": MARKER})
    header, frames = inspect(archive)
    assert "x-private" in header["redacted_fields"]
    assert frames[0]["headers"]["X-Private"] == "<REDACTED>"
    assert archive.stat().st_mode & 0o777 == 0o600

    for budget in (0, 4096):
        policy.write_text(f"[limits]\nmax_bytes = {budget}\n")
        archive = out / f"limit-{budget}.slimerun"
        log = archive.with_suffix(".stderr")
        with log.open("w") as stderr, server(binary, out / f"limit-{budget}.db", archive,
                                            policy, stderr=stderr) as port:
            for key in (4101, 4102):
                assert post(port, key, REQUEST) == (201, receipt(key))
        header, _ = inspect(archive)
        warning = log.read_text()
        assert warning.count("recording incomplete") == 1
        assert f"byte limit reached ({budget})" in warning
        assert "max_bytes" in warning and "--record-policy" in warning
        assert not header["complete"] and header["incomplete_reason"] == "byte_limit_exceeded"
        assert header["dropped_events"] and header["dropped_bytes"]
        raw = archive.read_bytes()
        used = len(raw) - 20 - int.from_bytes(raw[8:12], "little")
        assert 0 <= used <= budget and (used > 0) == bool(budget)
        inconclusive(slime, binary, archive, POLICY)
    check_portable_controls(binary, out)
    check_event_limits(slime, binary, out)
    check_retention(binary, out, policy)
    print("Native policy, retention, truncation and publication checks passed")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    check(args.slime.resolve(), args.out.resolve())
