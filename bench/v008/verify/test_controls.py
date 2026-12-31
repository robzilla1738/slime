"""Negative controls for full receipts, using synthetic results and real fixture identities."""
from copy import deepcopy
from hashlib import sha256
import json
import tomllib
import unittest

import controls
import transaction_evidence
import w5


def sha(value):
    return sha256(str(value).encode()).hexdigest()


def package_rows():
    stages = [
        ("baseline", "4 2 3 7 1", False, []),
        ("policy_body", "9 2 3 7 1", True, []),
        ("score_body", "9 2 3 11 1", True, []),
        ("policy_break", "9 2 3 11 1", False, ["order_policy"]),
        ("score_break", "9 2 3 11 1", False, ["dispatch_score"]),
        ("policy_revert", "4 2 3 11 1", False, []),
        ("score_revert", "4 2 3 7 1", False, []),
    ]
    clients = [dict(step=name, output=output, retainedCppObject=reuse, refusedStaleApi=refused,
                    clientObject=sha("baseline" if reuse else name), cpp=sha(name), rust=sha(name))
               for name, output, reuse, refused in stages]
    revisions = {}
    rows = [dict(compiler=sha("cli"), version=controls.expected_version()),
            dict(cargoLock=sha("lock"), foreignClients=clients, revisions=revisions)]
    for name, client, symbol in controls.CLIENTS:
        lock = tomllib.loads((controls.ROOT / "apps" / client / "slime.lock").read_text())
        pin = next(pkg["sha256"] for pkg in lock["package"] if pkg["name"] == name)
        for i in range(3):
            revisions[f"{name}:{i}"] = dict(package=sha(i) if i else pin, object=sha(i),
                                             header=sha(i == 2), rust=sha(i == 2))
        base = dict(lock=sha("0"), package=pin, artifact=sha("artifact"))
        row = dict(dependency=name, client=client, yanked=f"{name}@0.1.0", freshAddRejected=True,
                   signedRestore=True, regenerated=True, pinConflict="E0213", lockConflict="E0221",
                   tampering="E0221", missing="E0202", baseline=base, offlineRebuild=base.copy(),
                   compatible=dict(base, package=sha(1), lock=sha(1)), migration=dict(base, package=sha(2), lock=sha(2)))
        row["break"] = f"item `{symbol}` is not exported by `{name}`"
        rows.append(row)
    return rows


class Controls(unittest.TestCase):
    def test_packages(self):
        rows = package_rows()
        controls.packages(rows, sha("cli"))
        with self.assertRaises(ValueError):
            controls.packages(rows[:-1], sha("cli"))
        for edit in (
            lambda r: r[0].update(compiler=sha("stale")),
            lambda r: r[0].update(version="slime 0.0.8"),
            lambda r: r[1]["foreignClients"].pop(),
            lambda r: r[1]["foreignClients"][1].update(clientObject=sha("other")),
            lambda r: r[1]["foreignClients"][3].update(refusedStaleApi=[]),
            lambda r: r[1]["revisions"]["dispatch_score:1"].update(header=sha("stale")),
            lambda r: r[2].update(signedRestore=False),
            lambda r: r[3]["offlineRebuild"].update(artifact=sha("other")),
        ):
            changed = deepcopy(rows)
            edit(changed)
            with self.assertRaises(ValueError):
                controls.packages(changed, sha("cli"))

    def test_decoys(self):
        report = dict(mode="self-test", task_count=30, broken_failed=30, wrong_rejected=30,
                      fixed_passed=30, false_accepts=0, errors=[], records=[])
        for path in sorted((controls.TASKS / "tasks").glob("*/task.json")):
            meta = json.loads(path.read_bytes())
            task = dict(task_id=meta["id"], category=meta["category"])
            broken = meta.get("expected_broken_code")
            row = dict(task,
                       broken=dict(task, passed=False, stage="check" if broken else "test",
                                   first_diagnostic=dict(code=broken or "TEST_FAILED")),
                       wrong=dict(task, passed=False, stage="test", first_diagnostic=dict(code="TEST_FAILED")),
                       fixed=dict(task, passed=True, stage="test", first_diagnostic=None))
            report["records"].append(row)
        controls.decoys(report)
        for edit in (
            lambda rows: rows.pop(),
            lambda rows: rows[1].update(rows[0]),
            lambda rows: rows[1]["wrong"].update(passed=True),
            lambda rows: rows[1]["fixed"].update(stage="check"),
            lambda rows: rows[1]["broken"]["first_diagnostic"].update(code="UNKNOWN"),
        ):
            changed = deepcopy(report)
            edit(changed["records"])
            with self.assertRaises(ValueError):
                controls.decoys(changed)

    def test_connections(self):
        tap = """ok 1 - W5 releases the entire batch after a storage failure and honors the keep-alive limit
ok 2 - W5 accepts from idle and with live sockets, then serves all 128 owners
1..2
# tests 2
# pass 2
# fail 0
# cancelled 0
# skipped 0
# todo 0
"""
        w5.connections(tap)
        for bad in (tap.replace("ok 1", "not ok 1"), tap.replace("128", "64"),
                    tap + "# fail 1", tap.replace("# cancelled 0", "# cancelled 1")):
            with self.assertRaises(ValueError):
                w5.connections(bad)

    def test_shop_precedence(self):
        fault = dict(candidate_sha256=sha("fault"), exit_code=1, verdict="fail", error_code="E_CANCELLED_COMMIT",
                     request_id="A", expected="rolled_back", actual="committed", first_wrong_effect={"kind": "TxOutcome"})
        transaction_evidence.shop_serial(fault, sha("fault"), True, True)
        for edit in (dict(request_id="A_retry"), dict(candidate_sha256=sha("healthy")),
                     dict(first_wrong_effect=None), dict(actual="rolled_back"), dict(error_code="E_DURABLE_MISMATCH")):
            with self.assertRaises(ValueError):
                transaction_evidence.shop_serial(dict(fault, **edit), sha("fault"), True, True)

    def test_shop_retry(self):
        effect = dict(boundary="after_response", request_id="A_retry", table="balance", pk="1",
                      column="ledger", before=7500, expected=7500, actual=12000)
        fault = dict(candidate_sha256=sha("retry"), exit_code=1, verdict="fail", error_code="E_DURABLE_MISMATCH",
                     request_id="A_retry", expected=7500, actual=12000, first_wrong_effect=effect)
        transaction_evidence.shop_serial(fault, sha("retry"), True, False)
        for edit in (dict(column="stock"), dict(before=0), dict(actual=7500), dict(request_id="A")):
            with self.assertRaises(ValueError):
                transaction_evidence.shop_serial(dict(fault, first_wrong_effect=dict(effect, **edit)),
                                                 sha("retry"), True, False)
        healthy = dict(candidate_sha256=sha("healthy"), exit_code=0, verdict="pass", error_code="OK",
                       first_wrong_effect=None)
        transaction_evidence.shop_serial(healthy, sha("healthy"), False, False)
        with self.assertRaises(ValueError):
            transaction_evidence.shop_serial(dict(healthy, first_wrong_effect=effect), sha("healthy"), False, False)

    def test_interrupted(self):
        fixture = controls.ROOT / "apps/dispatch/replay/incident.slimecase"
        report = dict(case=sha256(fixture.read_bytes()).hexdigest(), compiler=sha("cli"), results=[])
        lines = []
        for stop, gap, covered in (
            ("rival", "candidate_http_error", ["reserve"]),
            ("probe_invalid", "validation_probe_unavailable", ["reserve", "rival", "retry", "cancel", "repeat"]),
        ):
            base = dict(interrupted_request=stop, covered=covered, missing_evidence=[gap], contract_checked=False)
            wrong = dict(request_id="reserve", boundary="after_response", table="points", pk="7",
                         column="version", before=0, expected=1, actual=2)
            report["results"].extend([
                dict(base, verdict="fail", exit_code=1, candidate_sha256=sha(stop), error_code="E_DURABLE_MISMATCH",
                     request_id="reserve", expected=1, actual=2, first_wrong_effect=wrong),
                dict(base, verdict="inconclusive", exit_code=4, candidate_sha256=sha(gap),
                     error_code="E_INCONCLUSIVE_UNSUPPORTED_EFFECT", request_id=stop, expected=None,
                     actual=None, first_wrong_effect=None),
            ])
            lines.extend([f"dispatch out fail at {stop}", f"dispatch out inconclusive at {stop}"])
        lines.append("Verified first failures survive missing later replies and missing validation probes")
        log = "\n".join(lines)
        controls.interrupted(report, log, sha("cli"))
        with self.assertRaises(ValueError):
            controls.interrupted(report, lines[-1], sha("cli"))
        for edit in (dict(verdict="inconclusive"), dict(request_id="probe_invalid"),
                     dict(covered=["reserve"]), dict(actual=1), dict(contract_checked=True)):
            changed = deepcopy(report)
            changed["results"][2].update(edit)
            with self.assertRaises(ValueError):
                controls.interrupted(changed, log, sha("cli"))


if __name__ == "__main__":
    unittest.main()
