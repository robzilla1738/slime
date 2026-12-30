"""Flagship v0.0.7 end-to-end native Shop crash/recovery + faulty-capture offline rewind demo.

Automates the full sequence on REAL native HTTP+SQLite Slime Shop binaries:
1. Standalone native Slime Shop: A buys 3 -> SIGKILL after commit before reply ->
   restart -> B buys 2 -> retry A returns original 201 receipt showing stock 7,
   DB holds stock 5, reserved 0, ledger 7500, 2 receipts; changing A qty -> 409.
2. Builds THREE native Shop binaries in a temp dir from `apps/slime_shop/server/main.slime`:
   - `broken_native` (`--record-runtime`): returns wrong stock=5 AND double-debits ledger to 12000 on retry A
   - `patch1_native` (superficial response-only fix): returns matching 201 receipt with stock=7, STILL double-debits to 12000
   - `patch2_native` (durable fix = unmodified `apps/slime_shop/server/main.slime`): matching 201 receipt with stock=7, ledger=7500
   Captures ONE real faulty `native_broken.slimerun` (`native_http_sql_v1`) via HTTP+SQLite
   with an `Authorization: Bearer sk_live_SECRET_999` header to verify secret redaction.
3. Copies ONLY `native_broken.slimerun` + `native_order.contract` into an isolated empty dir
   (no original DB, no live external network). Runs `slime rewind --request A_retry --at commit --json`
   verifying actual `request_id == "A_retry"` at the commit boundary showing `ledger == 12000`.
4. Runs `slime prove` on THAT exact native capture:
   - `broken_native` -> REJECTED (exit 1, E_DURABLE_MISMATCH, A_retry, 12000 vs 7500)
   - `patch1_native` -> REJECTED (exit 1, E_DURABLE_MISMATCH, A_retry, 12000 vs 7500)
   - `patch2_native` -> ACCEPTED (exit 0, pass, OK), emits `retry_regression.py`
   - Also verifies schema refusal against `service_orders_v1` `order.contract` (exit 4, E_INCONCLUSIVE_UNKNOWN_SCHEMA).
5. Executes the exported `retry_regression.py` offline from a clean empty temp dir:
   FAILS broken (exit 1), FAILS patch1 (exit 1), PASSES patch2 (exit 0).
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

RETRY_ORIG = """    if has_prior {
        if prior_sku == order.sku.to_u64().to_i64() && prior_qty == order.qty.to_u64().to_i64() {
            m.retried = m.retried + 1u64
            log_event("retried", req_trace_id, tx_id, 201u32, "receipt_replay")
            return (false, HttpReply { status: 201u32, body: prior_resp }, String.new())
        }"""

# Patch 1: returns matching original receipt (stock=7, HTTP 201) while STILL debiting balance twice!
PATCH1_BODY = """    if has_prior {
        if prior_sku == order.sku.to_u64().to_i64() && prior_qty == order.qty.to_u64().to_i64() {
            let dup_charge = order.qty.to_u64().to_i64() * PRICE_CENTS
            match conn.prepare("UPDATE balance SET ledger = ledger + ? WHERE singleton=1") {
                Ok(dupd) => {
                    let _ = dupd.bind_i64(1i32, dup_charge)
                    let _ = dupd.exec(dl)
                    let _ = dupd.finalize()
                }
                Err(_) => {}
            }
            m.retried = m.retried + 1u64
            log_event("retried", req_trace_id, tx_id, 201u32, "receipt_replay_dup_debit")
            return (true, HttpReply { status: 201u32, body: prior_resp }, String.new())
        }"""

# Broken: returns wrong current stock (5 instead of 7) AND double-debits balance to 12000!
BROKEN_BODY = """    if has_prior {
        if prior_sku == order.sku.to_u64().to_i64() && prior_qty == order.qty.to_u64().to_i64() {
            let dup_charge = order.qty.to_u64().to_i64() * PRICE_CENTS
            let mut cur_s = 0i64
            let mut cur_r = 0i64
            let mut cur_l = 0i64
            match conn.prepare("UPDATE balance SET ledger = ledger + ? WHERE singleton=1") {
                Ok(dupd) => {
                    let _ = dupd.bind_i64(1i32, dup_charge)
                    let _ = dupd.exec(dl)
                    let _ = dupd.finalize()
                }
                Err(_) => {}
            }
            match conn.prepare("SELECT stock, reserved, ledger FROM balance WHERE singleton=1") {
                Ok(sb2) => {
                    match sb2.query(dl) {
                        Ok(rb2) => {
                            if rb2.row_count() == 1u32 {
                                match rb2.cell_i64(0u32, 0u32) { Ok(v) => { cur_s = v }, Err(_) => {} }
                                match rb2.cell_i64(0u32, 1u32) { Ok(v) => { cur_r = v }, Err(_) => {} }
                                match rb2.cell_i64(0u32, 2u32) { Ok(v) => { cur_l = v }, Err(_) => {} }
                            }
                            let _ = rb2.free()
                        }
                        Err(_) => {}
                    }
                    let _ = sb2.finalize()
                }
                Err(_) => {}
            }
            let wrong_rec = receipt_json(order.id, order.sku, order.qty, dup_charge, cur_s, cur_r, cur_l)
            m.retried = m.retried + 1u64
            log_event("retried", req_trace_id, tx_id, 201u32, "broken_dup_debit")
            return (true, HttpReply { status: 201u32, body: str_to_bytes(wrong_rec.as_str()) }, wrong_rec)
        }"""

# Fix execute_checkout commit branch so patch1 returns prior_resp when receipt is empty.
COMMIT_ORIG = """                HttpReply { status: 201u32, body: str_to_bytes(receipt.as_str()) }"""
COMMIT_PATCH1 = """                HttpReply { status: 201u32, body: if receipt.as_str().as_bytes().len() > 0usize { str_to_bytes(receipt.as_str()) } else { reply.body } }"""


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


def _build_native_variant(slime: Path, src_text: str, out_dir: Path, name: str, record: bool = False) -> Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    src = out_dir / f"{name}.slime"
    src.write_text(src_text)
    (out_dir / "slime.toml").write_text(f'[package]\nname = "{name}"\nedition = "0.4"\n')
    cmd = ["build", str(src), "--backend", "native", "--release", "-o", str(out_dir)]
    if record:
        cmd.append("--record-runtime")
    _run_slime(slime, cmd, out_dir, expect_code=0)
    return out_dir / name


def step_1_native_crash_and_recovery(server_bin: Path, work: Path) -> dict:
    db = work / "demo.db"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {server_bin} "
        f"--db {{db}} --port {{port}} --timeout {{timeout}} --stop {{stop}} --recovery-stop {{recovery_stop}}"
    )
    expected = LedgerModel()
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


def step_2_capture_faulty_native(broken_rec_bin: Path, policy: Path, work: Path) -> Path:
    db = work / "broken_native.db"
    cap = work / "native_broken.slimerun"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {broken_rec_bin} "
        f"--db {{db}} --port {{port}} --timeout {{timeout}} "
        f"--record-policy {policy} --record-out {cap}"
    )
    with launch_server(spec, db) as server:
        res_a = send_request(
            server.port, ORDER_A,
            headers={"X-Request-Id": "A", "Authorization": "Bearer sk_live_SECRET_999"},
        )
        res_b = send_request(server.port, ORDER_B, headers={"X-Request-Id": "B"})
        res_r = send_request(server.port, ORDER_A, headers={"X-Request-Id": "A_retry"})
        assert res_a[0] == 201 and res_b[0] == 201 and res_r[0] == 201
        server.proc.terminate()
        server.proc.wait(timeout=5)
    raw = cap.read_bytes()
    assert raw.startswith(b"SLMRUN02"), f"expected SLMRUN02, got {raw[:16]!r}"
    assert b"sk_live_SECRET_999" not in raw and b"card_number" not in raw, "secret leaked into SLMRUN02!"
    print(f"STEP 2 PASS: faulty native Shop --record-runtime captured {cap.name} ({len(raw)} B, zero secrets)")
    return cap


def main() -> None:
    parser = argparse.ArgumentParser(description="Slime v0.0.7 real native Shop faulty-capture offline rewind demo")
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--server-bin", type=Path, default=ROOT / "target/shop_fault/slime_shop")
    parser.add_argument("--policy", type=Path, default=ROOT / "apps/slime_shop/record-native.toml")
    parser.add_argument("--contract", type=Path, default=HERE / "native_order.contract")
    parser.add_argument("--model-contract", type=Path, default=HERE / "order.contract")
    args = parser.parse_args()

    slime = args.slime.resolve()
    server_bin = args.server_bin.resolve()
    policy = args.policy.resolve()
    contract = args.contract.resolve()
    model_contract = args.model_contract.resolve()

    orig_src = (ROOT / "apps/slime_shop/server/main.slime").read_text()
    assert orig_src.count(RETRY_ORIG) == 1, "RETRY_ORIG mismatch in slime_shop/server/main.slime"
    assert orig_src.count(COMMIT_ORIG) == 1, "COMMIT_ORIG mismatch in slime_shop/server/main.slime"
    broken_src = orig_src.replace(RETRY_ORIG, BROKEN_BODY, 1)
    patch1_src = orig_src.replace(RETRY_ORIG, PATCH1_BODY, 1).replace(COMMIT_ORIG, COMMIT_PATCH1, 1)
    patch2_src = orig_src

    with tempfile.TemporaryDirectory(prefix="v007-shop-demo-") as td:
        work = Path(td)
        step1 = step_1_native_crash_and_recovery(server_bin, work)

        builds = work / "builds"
        broken_bin = _build_native_variant(slime, broken_src, builds / "broken", "shop_broken", record=True)
        patch1_bin = _build_native_variant(slime, patch1_src, builds / "patch1", "shop_patch1", record=False)
        patch2_bin = _build_native_variant(slime, patch2_src, builds / "patch2", "shop_patch2", record=False)

        cap_path = step_2_capture_faulty_native(broken_bin, policy, work)

        offline = Path(tempfile.mkdtemp(prefix="v007-shop-offline-"))
        try:
            iso_arch = offline / "native_broken.slimerun"
            shutil.copy2(cap_path, iso_arch)
            iso_contract = offline / "native_order.contract"
            shutil.copy2(contract, iso_contract)
            iso_model_contract = offline / "order.contract"
            shutil.copy2(model_contract, iso_model_contract)

            # Step 3a: Mismatched schema (service_orders_v1 vs native_http_sql_v1) MUST refuse with exit 4!
            mm = json.loads(_run_slime(
                slime,
                ["prove", str(iso_arch), "--candidate", str(patch2_bin), "--expect", str(iso_model_contract), "--json"],
                offline, expect_code=4,
            ))
            assert mm["error_code"] == "E_INCONCLUSIVE_UNKNOWN_SCHEMA", mm

            # Step 3b: Offline rewind selecting ACTUAL request A_retry at commit boundary!
            rw_json = json.loads(_run_slime(
                slime,
                ["rewind", str(iso_arch), "--request", "A_retry", "--at", "commit", "--json"],
                offline, expect_code=0,
            ))
            assert rw_json["verdict"] == "ok", rw_json
            assert rw_json["request_id"] == "A_retry", rw_json
            assert rw_json["at_kind"] in ("tx_commit_intent", "tx_outcome"), rw_json
            assert rw_json["confidence_scope"]["live_io"] is False, rw_json
            bal_rows = rw_json["db_state"].get("balance", [])
            assert bal_rows and bal_rows[0]["cols"]["ledger"] == 12000, rw_json
            print(
                f"STEP 3 PASS: offline rewind request={rw_json['request_id']} "
                f"seq={rw_json['at_seq']} kind={rw_json['at_kind']} "
                f"ledger={bal_rows[0]['cols']['ledger']} live_io=False"
            )

            # Step 4a: Broken native Shop REJECTED on exact native capture!
            pb_json = json.loads(_run_slime(
                slime,
                ["prove", str(iso_arch), "--candidate", str(broken_bin), "--expect", str(iso_contract), "--json"],
                offline, expect_code=1,
            ))
            assert pb_json["verdict"] == "fail" and pb_json["error_code"] == "E_DURABLE_MISMATCH", pb_json
            assert pb_json["request_id"] == "A_retry", pb_json
            assert "12000" in json.dumps(pb_json) and "7500" in json.dumps(pb_json), pb_json
            print(f"STEP 4a PASS: broken native REJECTED (exit=1, {pb_json['error_code']}, request={pb_json['request_id']}, 12000 vs 7500)")

            # Step 4b: Patch 1 (superficial response-only fix on native Shop) REJECTED!
            p1_json = json.loads(_run_slime(
                slime,
                ["prove", str(iso_arch), "--candidate", str(patch1_bin), "--expect", str(iso_contract), "--json"],
                offline, expect_code=1,
            ))
            assert p1_json["verdict"] == "fail" and p1_json["error_code"] == "E_DURABLE_MISMATCH", p1_json
            assert p1_json["request_id"] == "A_retry", p1_json
            assert "12000" in json.dumps(p1_json) and "7500" in json.dumps(p1_json), p1_json
            print(f"STEP 4b PASS: Patch 1 (response-only native) REJECTED (exit=1, {p1_json['error_code']}, request={p1_json['request_id']}, 12000 vs 7500)")

            # Step 4c: Patch 2 (durable fix = unmodified apps/slime_shop/server/main.slime) ACCEPTED + emits test!
            emitted_test = offline / "retry_regression.py"
            p2_json = json.loads(_run_slime(
                slime,
                [
                    "prove", str(iso_arch),
                    "--candidate", str(patch2_bin),
                    "--expect", str(iso_contract),
                    "--emit-test", str(emitted_test),
                    "--json",
                ],
                offline, expect_code=0,
            ))
            assert p2_json["verdict"] == "pass" and p2_json["error_code"] == "OK", p2_json
            assert emitted_test.is_file(), p2_json
            print(f"STEP 4c PASS: Patch 2 (durable native) ACCEPTED (exit=0, OK), emitted {emitted_test.name}")

            # Step 5: Execute emitted offline regression test against broken, patch1, and patch2!
            clean = Path(tempfile.mkdtemp(prefix="v007-shop-clean-"))
            try:
                for label, bin_path, want_code in (
                    ("broken_native", broken_bin, 1),
                    ("patch1_native", patch1_bin, 1),
                    ("patch2_native", patch2_bin, 0),
                ):
                    proc = subprocess.run(
                        [sys.executable, "-B", str(emitted_test), "--server-bin", str(bin_path)],
                        cwd=clean, capture_output=True, text=True, check=False,
                    )
                    if proc.returncode != want_code:
                        raise AssertionError(
                            f"emitted test on {label} exited {proc.returncode} (expected {want_code})\n"
                            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
                        )
                    print(f"STEP 5 PASS: emitted {emitted_test.name} on {label} -> exit={want_code}")
            finally:
                shutil.rmtree(clean, ignore_errors=True)

            print(json.dumps({
                "step1": step1,
                "native_capture_bytes": cap_path.stat().st_size,
                "rewind": {"request_id": rw_json["request_id"], "at_seq": rw_json["at_seq"], "at_kind": rw_json["at_kind"], "ledger": 12000},
                "broken": {"exit": 1, "error_code": pb_json["error_code"], "request_id": pb_json["request_id"]},
                "patch1": {"exit": 1, "error_code": p1_json["error_code"], "request_id": p1_json["request_id"]},
                "patch2": {"exit": 0, "error_code": p2_json["error_code"]},
            }, indent=2))
        finally:
            shutil.rmtree(offline, ignore_errors=True)


if __name__ == "__main__":
    main()
