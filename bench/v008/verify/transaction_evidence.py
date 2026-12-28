"""Independent durable-state and transaction expectations for the native schedules."""
from hashlib import sha256
import json
from pathlib import Path
import re

CASES = Path(__file__).resolve().parents[1] / "cases"


def expect(actual, wanted, label):
    # Never accept booleans in place of SQLite integers.
    if json.dumps(actual, sort_keys=True) != json.dumps(wanted, sort_keys=True):
        raise ValueError(f"transaction evidence differs at {label}")


def hashes(values, count):
    if len(set(values)) != count or not all(re.fullmatch("[a-f0-9]{64}", v) for v in values):
        raise ValueError("missing or duplicated transaction identities")


def shop_serial(row, digest, failed, cancel):
    wanted = dict(candidate_sha256=digest, exit_code=int(failed), verdict="fail" if failed else "pass",
                  error_code="OK", first_wrong_effect=None)
    if failed and cancel:
        wanted.update(error_code="E_CANCELLED_COMMIT", request_id="A", expected="rolled_back",
                      actual="committed", first_wrong_effect={"kind": "TxOutcome"})
    elif failed:
        wanted.update(error_code="E_DURABLE_MISMATCH", request_id="A_retry", expected=7500, actual=12000,
                      first_wrong_effect=dict(boundary="after_response", request_id="A_retry",
                                              table="balance", pk="1", column="ledger", before=7500,
                                              expected=7500, actual=12000))
    expect({k: v for k, v in row.items() if k != "detail"}, wanted, "Shop first CLI divergence")


def shop(report, compiler):
    expect(report["compiler_sha256"], compiler, "Shop compiler")
    expect(sorted(report["binaries"]), ["charge_cancelled", "charge_retry", "healthy"], "builds")
    hashes(report["binaries"].values(), 3)
    empty = [10, 0, 0, []]
    rows = []
    for key, quantity, stock, ledger in [(1, 3, 7, 4500), (2, 2, 5, 7500)]:
        receipt = dict(order=dict(id=key, sku=101, qty=quantity), amount=1500 * quantity,
                       balance=dict(stock=stock, reserved=0, ledger=ledger))
        rows.append([key, 101, quantity, json.dumps(receipt, separators=(",", ":"))])
    first = [7, 0, 4500, rows[:1]]
    for name, fault, policy in [("overlap", "charge_retry", "shop.contract"),
                                ("cancelled", "charge_cancelled", "shop_cancel.contract"),
                                ("late_cancelled", "charge_cancelled", "shop_cancel_late.contract")]:
        data = report[name]
        cancel = name != "overlap"
        late = name == "late_cancelled"
        schedule = data["schedule"]
        expect(schedule, dict(schema=1, archive_sha256=data["capture"]["archive_sha256"],
                              contract_sha256=sha256((CASES / policy).read_bytes()).hexdigest(),
                              case_sha256=schedule["case_sha256"], stop="before_commit",
                              queued="A_retry" if cancel else "B", half_close="A" if cancel else None,
                              retry_tail_bytes=int(cancel)), name)
        expect(data["serial_supports_schedule"], False, "serial scope")
        expect(data["cli_half_close"], cancel, "half close")
        missing = dict(verdict="inconclusive", error_code="E_INCONCLUSIVE_MISSING_INPUT", exit_code=4,
                       request_id="B" if late else "A", missing_evidence=["half_close_evidence"])
        expect(data["missing_eof"], missing if cancel else None, "missing peer EOF")
        expect(sorted(data["serial_cli"]), [fault, "healthy"], "Shop candidates")
        hashes([schedule["case_sha256"], schedule["archive_sha256"]], 2)
        response = [201, rows[0][-1]]
        replies = dict(A=[499, '{"status":499}'] if cancel else response, A_retry=response)
        if not cancel:
            replies["B"] = [201, rows[1][-1]]
        if late:
            reverse = []
            for order, qty, stock, ledger in [(2, 2, 8, 3000), (1, 3, 5, 7500)]:
                receipt = dict(order=dict(id=order, sku=101, qty=qty), amount=1500 * qty,
                               balance=dict(stock=stock, reserved=0, ledger=ledger))
                reverse.insert(0, [order, 101, qty, json.dumps(receipt, separators=(",", ":"))])
            replies.update(B=[201, reverse[1][-1]], A_retry=[201, reverse[0][-1]])
        for key in ("capture", fault, "healthy"):
            raw = key == "capture"
            failed = key != "healthy"
            obs = data["capture"] if raw else data["scheduled_replay"][key]
            after = empty if cancel and not failed else first
            final = first if cancel else [5, 0, 12000 if failed else 7500, rows]
            staged = empty
            if late:
                staged = [8, 0, 3000, reverse[1:]]
                final = [5, 0, 7500, reverse]
                after = final if failed else staged
            expect(obs["states"], dict(staged=staged, A=after, final=final), key)
            expect(obs["replies"], replies, key)
            committed = {"A"} if cancel else {"A", "B"}
            if cancel and not failed:
                committed = {"A_retry"}
            if late:
                committed.add("B")
            if not cancel and failed:
                committed.add("A_retry")
            expect(obs["transactions"], {k: "committed" if k in committed else "rolled_back"
                                         for k in replies}, key)
            if not raw:
                shop_serial(data["serial_cli"][key], report["binaries"][key], failed, cancel)
                wrong = dict(request="A" if cancel else "A_retry", column="balance.1.ledger",
                             expected=0 if cancel else 7500, actual=4500 if cancel else 12000)
                if late:
                    wrong.update(expected=3000, actual=7500)
                expect(obs.get("first_divergence"), wrong if failed else None, key)


def dispatch(rows):
    ids = ["reserve", "rival", "retry", "cancel", "repeat"]
    plans = [
        ("masked_rival", "staged_rollback", "rival", "version"),
        ("early_version", "healthy", "retry", "version"),
        ("double_restore", "healthy", "repeat", "capacity"),
        ("failed_cancel_commit", "failed_cancel_rollback", "cancel", "capacity"),
        ("split_commit", "healthy", "reserve", None),
    ]
    for field in ("candidate", "case_sha256", "incident_sha256"):
        hashes([r[field] for r in rows], 5)
    for row, plan in zip(rows, plans, strict=True):
        fault, fix, first, column = plan
        expect([row["fault"], row["repair"], row["first_request"]], list(plan[:3]), fault)
        hashes([row["candidate"], row["repaired"]], 2)
        rejected = fault == "failed_cancel_commit"
        end_status = 503 if rejected else 200
        replies = row["replies"]
        expect({k: v["status"] for k, v in replies.items()},
               dict(zip(ids, [201, 409, 201, end_status, end_status])), fault)
        for a, b in (("reserve", "retry"), ("cancel", "repeat")):
            expect(replies[a], replies[b], fault)
        hashes([r["body_sha256"] for r in replies.values()], 3)
        wrong = dict(kind="split_commit")
        if column:
            baseline = 0 if rejected else 1
            wrong = dict(request_id=first, table="points", pk="7", column=column,
                         boundary="after_response", before=baseline, expected=baseline, actual=baseline+1)
        expect(row["first_wrong_effect"], wrong, fault)
        for prefix in ("", "repair_"):
            broken = not prefix
            values, outcomes = {}, {}
            for rid in ids:
                late = rid in ("cancel", "repeat")
                undo = late and rejected and not broken
                rollback = undo or (rid == "rival" and not (broken and fault == "masked_rival"))
                state = [1, 2, 1, ["reserved", "cancelled"]] if late and not undo else [0, 1, 0, ["reserved"]]
                if broken and rid == first and column and not rejected:
                    state[int(column == "version")] += 1
                values[rid] = state
                outcomes[rid] = ["rolled_back" if rollback else "committed"]
                if broken and fault == "split_commit":
                    outcomes[rid].insert(0, "committed")
            expect(row[prefix + "observations"], values, fault + " states")
            expect(row[prefix + "transactions"], outcomes, fault + " outcomes")


def contention(report, folder, compiler):
    expect(report["compiler"], compiler, "contention compiler")
    hashes([report["fault"]["first"], report["repair"]["first"]], 2)
    buy = ["RequestStart", "4102", '{"cents":379}']
    saved = ["ResponseSent", "4102", 201, '{"purchase":4102,"cents":379}']
    commit = ["TxOutcome", "4102", "committed"]
    peer = [buy, ["ResponseSent", "4102", 503, "{}"], buy, commit, saved,
            ["RequestStart", "4102", '{"cents":380}'], ["TxOutcome", "4102", "rolled_back"],
            ["ResponseSent", "4102", 409, "{}"], buy, commit, saved]
    for name, subdir in (("fault", "commit"), ("repair", "rollback")):
        row = report[name]
        bad = name == "fault"
        expected = [[4101, 379]] if bad else []
        expect(row["after"], expected, "after release")
        expect(row["final"], expected + [[4102, 379]], "after retry")
        expect(row["peer"], report["repair"]["first"], "independent peer")
        first = [["RequestStart", "4101", '{"cents":379}'],
                 ["TxOutcome", "4101", "committed" if bad else "rolled_back"],
                 ["ResponseSent", "4101", 503, "{}"]]
        expect(row["records"], [first, peer], name)
        archives = [sha256((folder / subdir / f"{stem}.slimerun").read_bytes()).hexdigest()
                    for stem in ("first", "second")]
        expect(row["archives"], archives, "contention tapes")
