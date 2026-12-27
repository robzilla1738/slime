"""Flagship v0.0.7 two-patch offline rewind demo (Candidate 3).

Automates the full sequence from docs/v0.0.7-roadmap.md:
1. Standalone native Slime Shop: A buys 3 -> SIGKILL after commit before reply ->
   restart -> B buys 2 -> retry A returns original 201 receipt showing stock 7,
   DB holds stock 5, reserved 0, ledger 7500, 2 receipts; changing A qty -> 409.
2. Broken Shop revision returns matching 201 receipt on retry A while charging
   twice (12000 cents instead of 7500), recorded with record.toml redacting secrets.
   Also runs the standalone native binary with --record-runtime to verify its
   redacted SLMRUN02 capture passes `slime rewind` with zero secret leaks.
3. Copies .slimerun into an isolated empty directory (no original DB, no network).
   Runs `slime rewind` pinpointing the first wrong ledger write and source span.
4. Runs `slime prove` against two candidate patches:
   - Patch 1 (fixes only HTTP response, keeps duplicate debit): REJECTED (exit 1, E_DURABLE_MISMATCH, 12000 vs 7500)
   - Patch 2 (repairs durable state): ACCEPTED (exit 0, pass)
5. Runs `--emit-test` to export a deterministic offline regression test, executes
   it in a clean isolated directory, and verifies it FAILS on broken and PASSES on fixed.
"""

import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "bench/v007/shop"))

from http_client import ConnectionClosedBeforeReply, send_request  # noqa: E402
from launcher import ServerSpec, launch_server  # noqa: E402
from model import LedgerModel, ORDER_A, ORDER_B  # noqa: E402

BROKEN_SRC = """//! Slime Shop — broken revision (returns matching 201 receipt on retry A while charging twice).

@copy
pub struct ServiceOutcome {
    pub status: i64,
    pub stock: i64,
    pub reserved: i64,
    pub ledger_cents: i64,
    pub debit_cents: i64,
    pub receipts_added: i64,
    pub debits_added: i64,
    pub receipt_stock: i64,
    pub handles_opened: i64,
    pub handles_closed: i64,
}

pub fn handle_request(
    stock: i64,
    reserved: i64,
    ledger_cents: i64,
    receipts: i64,
    qty: i64,
    unit_cents: i64,
    is_retry: i64,
    first_stock: i64,
) -> ServiceOutcome {
    if is_retry != 0i64 {
        // BUG: returns wrong receipt_stock AND charges the account a second time.
        let charge = qty * unit_cents
        return ServiceOutcome {
            status: 201i64,
            stock: stock,
            reserved: reserved,
            ledger_cents: ledger_cents + charge,
            debit_cents: charge,
            receipts_added: 0i64,
            debits_added: 1i64,
            receipt_stock: stock,
            handles_opened: 1i64,
            handles_closed: 1i64,
        }
    }
    if qty <= 0i64 || qty > stock {
        return ServiceOutcome {
            status: 400i64,
            stock: stock,
            reserved: reserved,
            ledger_cents: ledger_cents,
            debit_cents: 0i64,
            receipts_added: 0i64,
            debits_added: 0i64,
            receipt_stock: stock,
            handles_opened: 1i64,
            handles_closed: 1i64,
        }
    }
    let _ = receipts
    let charge = qty * unit_cents
    let next_stock = stock - qty
    ServiceOutcome {
        status: 201i64,
        stock: next_stock,
        reserved: reserved,
        ledger_cents: ledger_cents + charge,
        debit_cents: charge,
        receipts_added: 1i64,
        debits_added: 1i64,
        receipt_stock: next_stock,
        handles_opened: 1i64,
        handles_closed: 1i64,
    }
}

pub fn main() -> i32 {
    let a = handle_request(10i64, 0i64, 0i64, 0i64, 3i64, 1500i64, 0i64, -1i64)
    let b = handle_request(a.stock, a.reserved, a.ledger_cents, 1i64, 2i64, 1500i64, 0i64, -1i64)
    let r = handle_request(b.stock, b.reserved, b.ledger_cents, 2i64, 3i64, 1500i64, 1i64, a.receipt_stock)
    if r.status == 201i64 && r.stock == 5i64 && r.ledger_cents == 7500i64 && r.receipt_stock == 7i64 { 0 } else { 1 }
}
"""

# Patch 1 fixes only the HTTP response (`receipt_stock`), leaving the duplicate debit intact.
PATCH_1_RESPONSE_ONLY = BROKEN_SRC.replace(
    "receipt_stock: stock,\n            handles_opened: 1i64,",
    "receipt_stock: if first_stock >= 0i64 { first_stock } else { stock },\n            handles_opened: 1i64,",
    1,
)

# Patch 2 repairs durable state: returns original receipt bytes with zero extra charge.
PATCH_2_DURABLE_FIX = PATCH_1_RESPONSE_ONLY.replace(
    "        let charge = qty * unit_cents\n"
    "        return ServiceOutcome {\n"
    "            status: 201i64,\n"
    "            stock: stock,\n"
    "            reserved: reserved,\n"
    "            ledger_cents: ledger_cents + charge,\n"
    "            debit_cents: charge,\n"
    "            receipts_added: 0i64,\n"
    "            debits_added: 1i64,",
    "        return ServiceOutcome {\n"
    "            status: 201i64,\n"
    "            stock: stock,\n"
    "            reserved: reserved,\n"
    "            ledger_cents: ledger_cents,\n"
    "            debit_cents: 0i64,\n"
    "            receipts_added: 0i64,\n"
    "            debits_added: 0i64,",
    1,
)


def _run_slime(slime: Path, args: list[str], cwd: Path, expect_code: int) -> str:
    env = dict(os.environ)
    env.pop("SLIME_GRANT_NET", None)
    env.pop("SLIME_GRANT_DB", None)
    env.pop("SLIME_GRANT_FS_ROOT", None)
    proc = subprocess.run(
        [str(slime), *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != expect_code:
        raise AssertionError(
            f"slime {' '.join(args)} exited {proc.returncode} (expected {expect_code})\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc.stdout


def step_1_native_crash_and_recovery(server_bin: Path, work: Path) -> dict:
    db = work / "demo.db"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {server_bin} "
        f"--db {{db}} --port {{port}} --timeout {{timeout}} --stop {{stop}} --recovery-stop {{recovery_stop}}"
    )
    expected = LedgerModel()
    # A buys 3 -> SIGKILL right at after_commit barrier before reply.
    with launch_server(spec, db, stop="after_commit") as server:
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            pending = pool.submit(send_request, server.port, ORDER_A)
            seen = server.wait_event()
            if seen != "after_commit":
                raise AssertionError(f"expected after_commit barrier, got {seen!r}")
            server.kill()
            try:
                reply = pending.result()
            except (ConnectionClosedBeforeReply, ConnectionError):
                pass
            else:
                raise AssertionError(f"unexpected reply after SIGKILL at after_commit: {reply!r}")

    exp_a = expected.post(ORDER_A)
    expected.check(db)

    # Restart on the same DB -> B buys 2 -> retry A -> conflict A qty=4.
    with launch_server(spec, db) as server:
        exp_b = expected.post(ORDER_B)
        res_b = send_request(server.port, ORDER_B)
        if res_b != exp_b:
            raise AssertionError(f"order B mismatch: {res_b!r} != {exp_b!r}")
        expected.check(db)

        res_retry_a = send_request(server.port, ORDER_A)
        if res_retry_a != exp_a:
            raise AssertionError(f"retry A mismatch: {res_retry_a!r} != {exp_a!r}")
        expected.check(db)

        conflict_a = {"id": 1, "sku": 101, "qty": 4}
        exp_c = expected.post(conflict_a)
        res_c = send_request(server.port, conflict_a)
        if res_c != exp_c or res_c[0] != 409:
            raise AssertionError(f"conflict A mismatch: {res_c!r} != {exp_c!r}")
        expected.check(db)

    decoded_a = json.loads(res_retry_a[1].decode("utf-8"))
    assert decoded_a["balance"]["stock"] == 7, decoded_a
    assert expected.balance() == (5, 0, 7500) and len(expected.receipts) == 2
    print("STEP 1 PASS: native Shop SIGKILL after_commit -> B buys 2 -> retry A shows stock=7, DB stock=5 reserved=0 ledger=7500 receipts=2, conflict=409")
    return {"retry_a_status": res_retry_a[0], "retry_a_receipt": decoded_a, "final_balance": expected.balance()}


def step_2_record_native_runtime(record_bin: Path, policy: Path, work: Path) -> dict:
    db = work / "rec_native.db"
    cap = work / "native_shop.slimerun"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {record_bin} "
        f"--db {{db}} --port {{port}} --timeout {{timeout}} "
        f"--record-policy {policy} --record-out {cap}"
    )
    with launch_server(spec, db) as server:
        res_a = send_request(server.port, ORDER_A)
        res_b = send_request(server.port, ORDER_B)
        res_r = send_request(server.port, ORDER_A)
        assert res_a[0] == 201 and res_b[0] == 201 and res_r == res_a
        server.proc.terminate()
        server.proc.wait(timeout=5)
    raw = cap.read_bytes()
    assert raw.startswith(b"SLMRUN02"), f"expected SLMRUN02, got {raw[:16]!r}"
    assert b"sk_live" not in raw and b"card_number" not in raw
    print(f"STEP 2b PASS: native --record-runtime emitted SLMRUN02 ({len(raw)} B) with zero secrets")
    return {"native_slimerun_bytes": len(raw)}


def main() -> None:
    parser = argparse.ArgumentParser(description="Slime v0.0.7 flagship two-patch offline rewind demo")
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--server-bin", type=Path, default=ROOT / "target/shop_fault/slime_shop")
    parser.add_argument("--record-bin", type=Path, default=ROOT / "target/shop_record/slime_shop")
    parser.add_argument("--policy", type=Path, default=ROOT / "apps/slime_shop/record.toml")
    parser.add_argument("--contract", type=Path, default=HERE / "order.contract")
    args = parser.parse_args()

    slime = args.slime.resolve()
    server_bin = args.server_bin.resolve()
    record_bin = args.record_bin.resolve()
    policy = args.policy.resolve()
    contract = args.contract.resolve()

    assert PATCH_1_RESPONSE_ONLY != BROKEN_SRC
    assert PATCH_2_DURABLE_FIX != PATCH_1_RESPONSE_ONLY

    with tempfile.TemporaryDirectory(prefix="v007-shop-demo-") as td:
        work = Path(td)
        step1 = step_1_native_crash_and_recovery(server_bin, work)
        step2_native = step_2_record_native_runtime(record_bin, policy, work) if record_bin.is_file() else {}

        # Step 2: Record the broken revision with policy redacting secrets.
        revisions = work / "revisions"
        revisions.mkdir()
        broken_file = revisions / "broken.slime"
        patch1_file = revisions / "patch1_response_only.slime"
        patch2_file = revisions / "patch2_durable_fix.slime"
        broken_file.write_text(BROKEN_SRC)
        patch1_file.write_text(PATCH_1_RESPONSE_ONLY)
        patch2_file.write_text(PATCH_2_DURABLE_FIX)

        rec_path = work / "retry.slimerun"
        _run_slime(
            slime,
            ["run", str(broken_file), "--record", "all", "--record-policy", str(policy), "--record-out", str(rec_path)],
            work,
            expect_code=0,
        )
        assert rec_path.read_bytes().startswith(b"SLMRUN02")
        print(f"STEP 2 PASS: recorded broken Shop revision -> {rec_path.name} ({rec_path.stat().st_size} B)")

        # Step 3: Move .slimerun into a completely isolated empty temp dir (offline, no DB, no network).
        offline = Path(tempfile.mkdtemp(prefix="v007-shop-offline-"))
        try:
            iso_arch = offline / "retry.slimerun"
            shutil.copy2(rec_path, iso_arch)
            iso_contract = offline / "order.contract"
            shutil.copy2(contract, iso_contract)
            # Rewind pinpointing the first wrong ledger write and responsible span.
            rw_out = _run_slime(
                slime,
                ["rewind", str(iso_arch), "--request", "A_retry", "--at", "commit", "--json"],
                offline,
                expect_code=0,
            )
            rw_json = json.loads(rw_out)
            assert rw_json["verdict"] == "ok", rw_json
            assert rw_json["request_id"] == "A_retry", rw_json
            assert rw_json["confidence_scope"]["live_io"] is False, rw_json
            print(
                f"STEP 3 PASS: offline rewind request={rw_json['request_id']} "
                f"seq={rw_json['at_seq']} kind={rw_json['at_kind']} "
                f"live_io={rw_json['confidence_scope']['live_io']}"
            )

            # Verify native SLMRUN02 rewinds cleanly offline (exit 0, zero missing evidence, zero live I/O).
            if step2_native:
                native_copy = offline / "native_shop.slimerun"
                shutil.copy2(work / "native_shop.slimerun", native_copy)
                nrw = json.loads(_run_slime(slime, ["rewind", str(native_copy), "--json"], offline, expect_code=0))
                assert nrw["verdict"] == "ok", nrw
                assert nrw["missing_evidence"] == [], nrw
                assert nrw["confidence_scope"]["live_io"] is False, nrw
                assert "balance" in nrw["db_state"] and "receipts" in nrw["db_state"], nrw
                print(
                    f"STEP 3b PASS: native SLMRUN02 rewind exit=0 verdict=ok seq={nrw['at_seq']} "
                    f"live_io=False tables={sorted(nrw['db_state'].keys())} missing=[]"
                )

            # Step 4a: Patch 1 (response-only fix, duplicate debit left behind) -> REJECTED!
            p1_out = _run_slime(
                slime,
                [
                    "prove", str(iso_arch),
                    "--candidate", str(patch1_file),
                    "--expect", str(iso_contract),
                    "--json",
                ],
                offline,
                expect_code=1,
            )
            p1_json = json.loads(p1_out)
            assert p1_json["verdict"] == "fail", p1_json
            assert p1_json["error_code"] == "E_DURABLE_MISMATCH", p1_json
            assert p1_json["request_id"] == "A_retry", p1_json
            p1_str = json.dumps(p1_json)
            assert "12000" in p1_str and "7500" in p1_str, p1_str
            print(
                f"STEP 4a PASS: Patch 1 REJECTED (exit=1, {p1_json['error_code']}, "
                f"request={p1_json['request_id']}, span={p1_json['span']}, "
                f"first_wrong_effect={p1_json['first_wrong_effect']})"
            )

            # Step 4b + Step 5: Patch 2 (repairs durable state) -> ACCEPTED + emit regression test!
            emitted_test = offline / "retry_regression.slime"
            p2_out = _run_slime(
                slime,
                [
                    "prove", str(iso_arch),
                    "--candidate", str(patch2_file),
                    "--expect", str(iso_contract),
                    "--emit-test", str(emitted_test),
                    "--json",
                ],
                offline,
                expect_code=0,
            )
            p2_json = json.loads(p2_out)
            assert p2_json["verdict"] == "pass", p2_json
            assert p2_json["error_code"] == "OK", p2_json
            assert emitted_test.is_file(), p2_json
            print(f"STEP 4b PASS: Patch 2 ACCEPTED (exit=0, {p2_json['error_code']}), emitted {emitted_test.name}")

            # Step 5: Execute exported test offline in a clean dir against broken, Patch 1, and Patch 2.
            clean = Path(tempfile.mkdtemp(prefix="v007-shop-clean-"))
            try:
                test_body = emitted_test.read_text()
                for label, src, want_code in (
                    ("broken", BROKEN_SRC, 1),
                    ("patch1_response_only", PATCH_1_RESPONSE_ONLY, 1),
                    ("patch2_durable_fix", PATCH_2_DURABLE_FIX, 0),
                ):
                    target = clean / f"{label}.slime"
                    target.write_text(src + "\n" + test_body)
                    _run_slime(slime, ["test", str(target), "--offline", "--no-record"], clean, expect_code=want_code)
                    print(f"STEP 5 PASS: exported regression on {label} -> exit={want_code} ({'PASS' if want_code == 0 else 'FAIL as required'})")
            finally:
                shutil.rmtree(clean, ignore_errors=True)

            print(json.dumps({
                "step1": step1,
                "step2_native": step2_native,
                "patch1": {"exit": 1, "error_code": p1_json["error_code"], "request_id": p1_json["request_id"], "span": p1_json["span"]},
                "patch2": {"exit": 0, "error_code": p2_json["error_code"]},
            }, indent=2))
        finally:
            shutil.rmtree(offline, ignore_errors=True)


if __name__ == "__main__":
    main()
