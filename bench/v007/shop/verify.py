"""Black-box Shop verification harness decoupled from server process launch."""

import argparse
import concurrent.futures
import json
import sqlite3
import sys
import tempfile
import threading
import time
from contextlib import closing
from pathlib import Path

from http_client import (
    ConnectionClosedBeforeReply,
    format_request,
    send_concurrent,
    send_fragmented,
    send_half_close,
    send_request,
)
from launcher import ServerSpec, launch_server
from model import (
    BOUNDARIES,
    INDENTED_A_BYTES,
    InspectionError,
    LedgerModel,
    MAX_BODY_BYTES,
    ORDER_A,
    ORDER_B,
    REORDERED_A_BYTES,
    normalize_order_payload,
    wire,
)

HERE = Path(__file__).resolve().parent


def _order(identity: int, qty: int, sku: int = 101) -> dict:
    return {"id": identity, "sku": sku, "qty": qty}


def _assert_response(actual: tuple[int, bytes], expected: tuple[int, bytes], label: str) -> None:
    if actual != expected:
        raise AssertionError(f"{label}: HTTP mismatch\n  actual={actual!r}\n  expected={expected!r}")


def _stop_at_barrier(port: int, server, boundary: str) -> None:
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        pending = pool.submit(send_request, port, ORDER_A)
        seen = server.wait_event()
        if seen != boundary:
            raise AssertionError(f"expected barrier {boundary!r}, got {seen!r}")
        server.kill()
        try:
            reply = pending.result()
        except (ConnectionClosedBeforeReply, ConnectionError):
            return
        raise AssertionError(f"received reply {reply!r} despite kill at {boundary}")


def _run_canonical_post_recovery(spec: ServerSpec, db: Path, expected: LedgerModel, a_committed: bool) -> list[tuple[str, tuple[int, bytes]]]:
    transcript: list[tuple[str, tuple[int, bytes]]] = []
    with launch_server(spec, db) as server:
        expected.check(db)
        if not a_committed:
            res = send_request(server.port, ORDER_A)
            exp = expected.post(ORDER_A)
            _assert_response(res, exp, "submit_A_after_restart")
            transcript.append(("submit_A", res))
            expected.check(db)
        for label, body in (
            ("submit_B", ORDER_B),
            ("retry_A", ORDER_A),
            ("retry_A_again", ORDER_A),
            ("retry_A_reordered", REORDERED_A_BYTES),
            ("retry_A_indented", INDENTED_A_BYTES),
            ("conflict_A_qty", _order(1, 4)),
            ("conflict_A_sku", _order(1, 3, sku=999)),
            ("over_stock", _order(3, 6)),
        ):
            model_input = ORDER_A if isinstance(body, bytes) else body
            exp = expected.post(model_input)
            res = send_request(server.port, body)
            _assert_response(res, exp, label)
            transcript.append((label, res))
            expected.check(db)
        if expected.balance() != (5, 0, 7500) or len(expected.receipts) != 2:
            raise AssertionError(f"unexpected final balance {expected.balance()} receipts={len(expected.receipts)}")
    return transcript


def verify_kill_barriers(spec: ServerSpec, work: Path) -> None:
    for point in BOUNDARIES:
        db = work / f"{point}.db"
        expected = LedgerModel()
        with launch_server(spec, db, stop=point) as server:
            expected.check(db)
            _stop_at_barrier(server.port, server, point)
        a_committed = point == "after_commit"
        if a_committed:
            expected.post(ORDER_A)
        _run_canonical_post_recovery(spec, db, expected, a_committed)
        print(f"PASS barrier {point}: stock=5 reserved=0 ledger=7500 receipts=2")


def verify_crash_during_recovery(spec: ServerSpec, work: Path) -> None:
    db = work / "recovery_crash.db"
    expected = LedgerModel()
    with launch_server(spec, db, stop="after_commit") as server:
        expected.check(db)
        _stop_at_barrier(server.port, server, "after_commit")
    expected.post(ORDER_A)
    wal_present = Path(f"{db}-wal").exists()
    with launch_server(spec, db, recovery_stop="recovery_before_commit") as server:
        seen = server.wait_event()
        if seen != "recovery_before_commit":
            raise AssertionError(f"expected recovery_before_commit barrier, got {seen!r}")
        server.kill()
    _run_canonical_post_recovery(spec, db, expected, a_committed=True)
    print(f"PASS crash_during_recovery (wal_present={wal_present}): stock=5 reserved=0 ledger=7500 receipts=2")


def verify_concurrent_48(spec: ServerSpec, work: Path) -> None:
    db = work / "race_waves.db"
    expected = LedgerModel()
    with launch_server(spec, db) as server:
        for label, body in (("wave_A", ORDER_A), ("wave_B", ORDER_B), ("wave_retry_A", ORDER_A)):
            exp = expected.post(body)
            results = send_concurrent(server.port, [body] * 16, workers=8)
            for idx, res in enumerate(results):
                _assert_response(res, exp, f"{label}[{idx}]")
            expected.check(db)

    db_burst = work / "race_burst_48.db"
    burst_expected = LedgerModel()
    exp_a = burst_expected.post(ORDER_A)
    exp_b = burst_expected.post(ORDER_B)
    with launch_server(spec, db_burst) as server:
        # Fire all 48 clients simultaneously (24 for A, 24 for B).
        bodies = [ORDER_A if i % 2 == 0 else ORDER_B for i in range(48)]
        barrier = threading.Barrier(48)

        def submit_synced(body: dict) -> tuple[int, bytes]:
            barrier.wait(timeout=10)
            return send_request(server.port, body, timeout=10.0)

        with concurrent.futures.ThreadPoolExecutor(max_workers=48) as pool:
            results = list(pool.map(submit_synced, bodies))

        # Order A and B may serialize in either order; inspect receipts directly.
        a_replies = {res for body, res in zip(bodies, results) if body is ORDER_A}
        b_replies = {res for body, res in zip(bodies, results) if body is ORDER_B}
        if len(a_replies) != 1 or len(b_replies) != 1:
            raise AssertionError(f"concurrent replies diverged: A={a_replies!r} B={b_replies!r}")
        a_reply = next(iter(a_replies))
        b_reply = next(iter(b_replies))
        if a_reply[0] != 201 or b_reply[0] != 201:
            raise AssertionError(f"unexpected concurrent status: A={a_reply!r} B={b_reply!r}")
        _assert_response(send_request(server.port, ORDER_A), a_reply, "burst_retry_A")
        _assert_response(send_request(server.port, ORDER_B), b_reply, "burst_retry_B")
        with closing(sqlite3.connect(db_burst.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            bal = conn.execute("SELECT stock, reserved, ledger FROM balance").fetchone()
            rows = conn.execute("SELECT id, sku, qty, response FROM receipts ORDER BY id").fetchall()
        if bal != (5, 0, 7500) or len(rows) != 2:
            raise AssertionError(f"burst DB state wrong: balance={bal} rows={rows!r}")
        if rows[0][3] != a_reply[1] or rows[1][3] != b_reply[1]:
            raise AssertionError("burst stored receipt bytes differ from returned bytes")
        if {a_reply, b_reply} == {exp_a, exp_b}:
            burst_expected.check(db_burst)
    print("PASS concurrent_48: 3x16 waves and 48-client simultaneous burst verified")


def verify_fragmentation_and_validation(spec: ServerSpec, work: Path) -> None:
    # Verify independent JSON normalization helper agrees on order/whitespace variants.
    canonical_a = normalize_order_payload(wire(ORDER_A))
    assert normalize_order_payload(REORDERED_A_BYTES) == canonical_a
    assert normalize_order_payload(INDENTED_A_BYTES) == canonical_a
    assert normalize_order_payload(wire(_order(1, 4))) != canonical_a
    try:
        normalize_order_payload(b'{"id":1,"sku":101,"qty":2,"qty":3}')
    except ValueError:
        pass
    else:
        raise AssertionError("normalize_order_payload accepted duplicate key")

    db = work / "frag_validation.db"
    expected = LedgerModel()
    with launch_server(spec, db) as server:
        # 1-byte fragmented POST /checkout
        raw_a = format_request(ORDER_A)
        exp_a = expected.post(ORDER_A)
        _assert_response(send_fragmented(server.port, raw_a, chunk_size=1), exp_a, "frag_1byte_A")
        expected.check(db)

        # Split across header/body boundary for reordered retry of A
        raw_retry = format_request(REORDERED_A_BYTES)
        split_at = raw_retry.index(b"\r\n\r\n") + 2
        _assert_response(
            send_fragmented(server.port, raw_retry, chunk_size=split_at),
            exp_a,
            "frag_header_split_retry_A",
        )
        expected.check(db)

        for bad in (
            b'{"id":3,',
            b'{"id":3,"sku":101,"qty":2,"qty":3}',
            b"\xff",
            _order(0, 1),
            _order(3, 0),
            _order(3, 2**32),
            dict(ORDER_A, extra=1),
            b'{"id":3,"sku":101,"qty":"2"}',
        ):
            _assert_response(send_request(server.port, bad), (400, b'{"status":400}'), f"bad_payload_{bad!r}")

        _assert_response(send_request(server.port, b"x" * (MAX_BODY_BYTES + 1)), (413, b'{"status":413}'), "oversized_413")
        _assert_response(send_request(server.port, ORDER_A, path="/other"), (404, b'{"status":404}'), "path_404")
        _assert_response(send_request(server.port, ORDER_A, method="GET"), (405, b'{"status":405}'), "method_405")
        expected.check(db)
    print("PASS fragmentation_and_validation: 1-byte reads, header split, 400/404/405/413 verified")


def verify_aborts_499_504(spec: ServerSpec, work: Path) -> None:
    db = work / "aborts.db"
    expected = LedgerModel()

    # Client half-close at before_commit -> 499
    with launch_server(spec, db, stop="before_commit") as server:
        res = send_half_close(
            server.port,
            ORDER_A,
            wait_for_barrier=lambda: _expect_event(server, "before_commit"),
            release_barrier=server.release,
        )
        _assert_response(res, (499, b'{"status":499}'), "half_close_499")
        expected.check(db)

    # Server deadline expiry at before_commit -> 504
    with launch_server(spec, db, stop="before_commit", timeout=0.2) as server:
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            pending = pool.submit(send_request, server.port, ORDER_A)
            _expect_event(server, "before_commit")
            time.sleep(0.25)
            server.release()
            _assert_response(pending.result(), (504, b'{"status":504}'), "server_deadline_504")
        expected.check(db)

    # Client deadline expiry while server is paused at before_commit -> rollback
    with launch_server(spec, db, stop="before_commit", timeout=3.0) as server:
        try:
            send_request(server.port, ORDER_A, timeout=0.15)
        except TimeoutError:
            pass
        else:
            raise AssertionError("expected client deadline timeout while paused at before_commit")
        _expect_event(server, "before_commit")
        server.release()
        time.sleep(0.05)
        expected.check(db)

    # Clean retry succeeds after all three aborts
    with launch_server(spec, db) as server:
        _assert_response(send_request(server.port, ORDER_A), expected.post(ORDER_A), "retry_after_aborts")
        expected.check(db)
    print("PASS aborts_499_504: half-close 499, server 504, client timeout rollback verified")


def _expect_event(server, expected: str) -> None:
    seen = server.wait_event()
    if seen != expected:
        raise AssertionError(f"expected barrier {expected!r}, got {seen!r}")


def verify_negative_controls(library: Path, work: Path) -> None:
    """Prove both mutants return identical 201 bytes yet FAIL DB inspection."""
    cases = (
        ("duplicate_charge", "duplicate_or_extra_debit: db ledger=12000 expected_from_receipts=7500"),
        ("receipt_without_debit", "receipt_without_debit: db ledger=0 expected_from_receipts=4500"),
    )
    for mutant, expected_fragment in cases:
        spec = ServerSpec(
            argv_template=(
                sys.executable,
                "-B",
                str(HERE / "mutants.py"),
                "--library",
                str(library.resolve()),
                "--db",
                "{db}",
                "--port",
                "{port}",
                "--timeout",
                "{timeout}",
                "--stop",
                "{stop}",
                "--recovery-stop",
                "{recovery_stop}",
                "--mutant",
                mutant,
            )
        )
        db = work / f"mutant_{mutant}.db"
        expected = LedgerModel()
        http_matched: list[str] = []
        caught: InspectionError | None = None
        with launch_server(spec, db) as server:
            for label, body in (("submit_A", ORDER_A), ("submit_B", ORDER_B), ("retry_A", ORDER_A)):
                exp = expected.post(body)
                res = send_request(server.port, body)
                _assert_response(res, exp, f"mutant[{mutant}].{label}")
                http_matched.append(label)
                try:
                    expected.check(db)
                except InspectionError as err:
                    caught = err
                    break
        if caught is None:
            raise AssertionError(f"NEGATIVE CONTROL FAILED: mutant {mutant!r} was NOT caught!")
        if expected_fragment not in str(caught):
            raise AssertionError(
                f"mutant {mutant!r} failed with unexpected diagnostic:\n"
                f"  actual={caught}\n  expected_fragment={expected_fragment!r}"
            )
        print(
            f"PASS negative_control[{mutant}]: HTTP bytes matched oracle for {http_matched}, "
            f"inspector FAILED as required -> {caught}"
        )


def main() -> None:
    if not __debug__:
        raise RuntimeError("verification requires Python assertions")
    parser = argparse.ArgumentParser(description="Black-box Slime Shop v0.0.7 harness")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--library", type=Path, help="Path to shop.so for Python reference")
    source.add_argument("--server-cmd", help="Command template for standalone Shop server")
    parser.add_argument(
        "--mode",
        choices=("full", "protocol", "controls"),
        default="full",
        help="full runs all barriers + recovery crash + race + frag + 499/504; controls runs negative controls",
    )
    parser.add_argument("--work-dir", type=Path, help="Directory for retained SQLite databases")
    parser.add_argument("--also-controls", action="store_true", help="Also run mutant negative controls (--library only)")
    args = parser.parse_args()

    work = args.work_dir or Path(tempfile.mkdtemp(prefix="v007-shop-"))
    work.mkdir(parents=True, exist_ok=True)
    print(f"retained databases: {work}")

    if args.mode == "controls":
        if args.library is None:
            parser.error("--mode controls requires --library")
        verify_negative_controls(args.library, work)
        return

    spec = ServerSpec.python_reference(args.library) if args.library else ServerSpec.from_command(args.server_cmd)
    if args.mode == "full":
        verify_kill_barriers(spec, work)
        verify_crash_during_recovery(spec, work)
    verify_concurrent_48(spec, work)
    verify_fragmentation_and_validation(spec, work)
    if args.mode == "full":
        verify_aborts_499_504(spec, work)
    if args.also_controls:
        if args.library is None:
            parser.error("--also-controls requires --library")
        verify_negative_controls(args.library, work)


if __name__ == "__main__":
    main()
