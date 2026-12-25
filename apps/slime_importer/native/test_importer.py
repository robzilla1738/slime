"""End-to-end release binary checks for the native importer."""
import json
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

binary = Path(sys.argv[1]).resolve()


def run(*args, data=b"", status=0):
    result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=30)
    assert result.returncode == status, (args, result.stderr, result.returncode)
    return result.stdout, [json.loads(line) for line in result.stderr.splitlines()]


def diagnostic(data, line, start, end, field, error):
    _, messages = run("--workers", "4", "--chunk", "1", data=data, status=3)
    assert messages == [dict(line=line, byte_start=start, byte_end=end, field=field, error=error)], messages


def streaming(root):
    out = root / "orders.csv"
    out.write_bytes(b"original")
    run("-o", out, status=3, data=b"1,9\n2,3x\n")
    assert out.read_bytes() == b"original"
    # Keep stdin open to cancel during a partially written staged result.
    for sig, code in ((signal.SIGINT, 130), (signal.SIGTERM, 143)):
        with subprocess.Popen([binary, "--workers", "4", "-o", out], stdin=subprocess.PIPE,
                              stderr=subprocess.PIPE) as child:
            child.stdin.write(b"1,7\n" * 8192)
            child.stdin.flush()
            deadline = time.monotonic() + 15
            while not any(p.stat().st_size for p in root.glob("orders.csv.tmp.*")):
                assert time.monotonic() < deadline
                time.sleep(.01)
            child.send_signal(sig)
            assert child.wait(timeout=10) == code
            assert json.load(child.stderr)["error"] == "cancelled"
        assert out.read_bytes() == b"original" and not list(root.glob("orders.csv.tmp.*"))
    src = root / "source.csv"
    src.write_bytes(b"2,20\n" * 100000)
    with subprocess.Popen([binary, "--workers", "4", src], stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as child:
        assert child.stdout.readline() == b"2,20,Insert,0\n"
        child.stdout.close()
        assert child.wait(timeout=10) == 4
        assert json.load(child.stderr)["error"] == "import_failed"
    run(src, "-o", src, status=2)
    src.write_bytes(b"1,9\r\n2,7")
    run(src, "-o", out)
    assert out.read_bytes() == b"1,9,Insert,0\n2,7,Insert,0\n"
    assert run("--dry-run", src)[0] == b""


def ledger(root):
    db = root / "ledger.sqlite"
    args = ["--ledger", db, "--key", "import-1"]
    data = b"18446744073709551615,25\n1,-4\n1,10\n1,13\n"
    run(*args, "-o", str(root) + "/./ledger.sqlite", data=data, status=2)
    run(*args, "-o", str(db) + "-wal", data=data, status=2)
    run(*args, "--dry-run", data=data)
    assert not db.exists()
    run(*args, data=data + b"oops", status=3)
    written, summary = run(*args, data=data)
    assert summary[0]["total_cents"] == 35 and summary[0]["legacy_cents_delta"] == -3
    replay, summary = run(*args, data=data)
    assert replay == written and summary[0]["replay"] and summary[0]["inserted"] == 0
    run(*args, data=data[:-5], status=2)
    run(*args, data=data + b"9,1\n", status=2)
    run(*args, data=data.replace(b"1,10", b"1,11"), status=2)
    with sqlite3.connect(db) as connection:
        assert connection.execute("SELECT COUNT(*) FROM receipts").fetchone() == (4,)
        assert connection.execute("SELECT COUNT(*) FROM orders").fetchone() == (2,)
    # Multi-job durable replay and conflict detection across 4 workers x chunk 2.
    multi_db = root / "multi.sqlite"
    multi_args = ["--ledger", multi_db, "--key", "multi-batch", "--workers", "4", "--chunk", "2"]
    multi_data = b"10,5\n11,7\n10,5\n10,6\n12,-3\n13,0\n"
    written_m, sum_m = run(*multi_args, data=multi_data)
    assert sum_m[0]["records"] == 6 and sum_m[0]["inserted"] == 3 and sum_m[0]["total_cents"] == 12
    replay_m, sum_r = run(*multi_args, data=multi_data)
    assert replay_m == written_m and sum_r[0]["replay"] and sum_r[0]["inserted"] == 0
    run(*multi_args, data=multi_data.replace(b"13,0", b"13,1"), status=2)
    with sqlite3.connect(multi_db) as connection:
        assert connection.execute("SELECT COUNT(*) FROM receipts").fetchone() == (6,)
        assert connection.execute("SELECT COUNT(*) FROM orders").fetchone() == (3,)


def larger_feed(root):
    src = root / "many.csv"
    src.write_bytes(b"".join(f"{i % 997},{i % 101 - 4}\n".encode() for i in range(8192)))
    oracle, summary = run(src)
    assert summary[0]["records"] == 8192
    for chunk in (1, 2, 4, 8):
        for workers in (1, 4):
            out, (actual, stats) = run(src, "--workers", str(workers), "--chunk", str(chunk), "--stats")
            assert out == oracle and actual == summary[0]
            assert stats["jobs"] == 8192 // chunk == sum(stats["jobs_by_thread"])
            assert stats["peak_pending"] <= workers * 2
            assert len(set(stats["threads"])) == workers
            print(json.dumps(stats))


with tempfile.TemporaryDirectory() as temp:
    root = Path(temp)
    subprocess.run([binary.with_name("test-workers"), root], check=True, timeout=60)
    assert run("--fixture")[1][0]["legacy_cents_delta"] == -25
    run("--workers", "17", status=2)
    run("--chunk", "0", status=2)
    diagnostic(b"1,10\r\n2,3x\n", 2, 9, 10, "cents", "invalid_digit")
    diagnostic(b"1,10\n2,\xed\xa0\x80\n", 2, 7, 8, "record", "invalid_utf8")
    diagnostic(b"1,\xe2\x82", 1, 2, 3, "record", "invalid_utf8")
    # The first multibyte character crosses the 64 KiB read boundary.
    split = b"1,0\n" * 16383 + b"11,\xe2\x82\xac\n"
    source = root / "split.csv"
    source.write_bytes(split)
    err = run(source, status=3)[1][0]
    assert err["byte_start"] == 65535 and err["error"] == "invalid_digit"
    diagnostic(b"0" * 4097, 1, 4096, 4097, "record", "too_long")
    # Exactly 4096 bytes before LF passes framing and fails syntax on missing comma.
    diagnostic(b"0" * 4096 + b"\n", 1, 0, 4096, "record", "missing_comma")
    assert run(data=b"")[1][0]["records"] == 0
    diagnostic(b"\n", 1, 0, 0, "record", "empty")
    diagnostic(b"1,2\x003\n", 1, 3, 4, "cents", "invalid_digit")
    diagnostic(b"18446744073709551616,3\n", 1, 0, 20, "id", "overflow")
    diagnostic(b"1,9223372036854775807\n2,1\n", 2, 22, 25, "cents", "total_overflow")
    diagnostic(b"1,9223372036854775807\n1,0\n1,0\n", 3, 26, 29, "cents", "delta_overflow")
    assert run("--dedup=none", data=b"1,5\n1,5\n")[1][0]["inserted"] == 2
    streaming(root)
    ledger(root)
    larger_feed(root)
    print("Native importer file, pipe, cancellation, retry and sequential oracle checks passed")
