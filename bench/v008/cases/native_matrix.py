"""Compare native proof with retained-case replay for independent contract controls."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def retain_launch_failure(folder, archive, contract, case, binary, command, report):
    """Preserve the exact synthetic failure before the candidate directory goes away."""
    folder.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(dir=folder, prefix="launch-"))
    files = {}
    for name, source in (("capture.slimerun", archive), ("expect.contract", contract),
                         ("test.slimecase", case), ("candidate", binary)):
        shutil.copyfile(source, out / name)
        files[name] = sha256((out / name).read_bytes()).hexdigest()
    # Do not ship an executable bit or copy arbitrary stderr/process data.
    info = dict(command=command, detail=report["detail"], verdict=report["verdict"],
                missing=report["missing_evidence"], files=files)
    (out / "launch.json").write_text(json.dumps(info, indent=2) + "\n")
    print("Retained failed launch", out, flush=True)


def check(slime, archive, contract, case, binary, code, request=None, actual=None):
    reports = []
    for args in [["prove", archive, "--expect", contract], ["test", case, "--offline"]]:
        result = subprocess.run([slime, *args, "--candidate", binary, "--json"],
                                stdout=subprocess.PIPE, text=True, timeout=30)
        report = json.loads(result.stdout)
        if "candidate_launch_failed" in (report.get("missing_evidence") or []):
            if folder := os.environ.get("SLIME_LAUNCH_EVIDENCE"):
                retain_launch_failure(Path(folder), archive, contract, case, binary, args[0], report)
            raise AssertionError(report)
        assert result.returncode == code == report["exit_code"], report
        if request is not None:
            assert report["request_id"] == request and report["actual"] == actual, report
        if code == 0:
            stats = report["ownership"]
            assert stats["complete"] and stats["opened"] == stats["closed"] > 3, stats
        reports.append(report)
    for field in ["verdict", "error_code", "confidence_scope", "interrupted_request", "request_id", "actual", "expected", "first_wrong_effect",
                  "missing_evidence", "candidate_sha256", "span", "candidate_source"]:
        assert reports[0].get(field) == reports[1].get(field), (field, reports)
    if "max_request_" in contract.read_text():
        for field in ("slime_heap", "http_copies"):
            assert reports[0].get(field) == reports[1].get(field), (field, reports)
    print(contract.stem, binary.parent.name, report["verdict"], report["detail"])
    return report


def retain(slime, archive, contract, work):
    case = work / (contract.stem + ".slimecase")
    subprocess.run([slime, "keep", archive, "--expect", contract, "--out", case],
                   check=True, stdout=subprocess.DEVNULL, timeout=30)
    return case


def verify(slime, archive, contract, good, faults, plain=None):
    work = archive.parent
    case = retain(slime, archive, contract, work)
    for binary, request, actual in faults:
        check(slime, archive, contract, case, binary, 1, request, actual)
    check(slime, archive, contract, case, good, 0)
    if plain:
        report = check(slime, archive, contract, case, plain, 4)
        assert "missing_input:handle_lifecycle" in report["missing_evidence"], report

    # Keep the actual capture and candidate fixed while varying one declared
    # observation. These controls are separate from source-level mutations.
    text = contract.read_text()
    statuses = text.split("[response_status]\n")[1].split("\n\n")[0].splitlines()
    controls = []
    for row in statuses:
        rid, status = row.split(" = ")
        controls.append(("status-" + rid, row, rid + " = 202", 1, rid, int(status)))
    states = text.split("[after_i64]\n")[1].split("\n\n")[0].strip().splitlines()
    for row in states:
        path, value = row.split(" = ")
        key = path.strip('"')
        controls.append(("state-" + key, row, path + " = 999", 1, key.split(".")[0], int(value)))
    receipts = text.split("[response_body]\n")[1].split("\n\n")[0].strip().splitlines()
    for row in receipts:
        rid, body = row.split(" = ")
        controls.append(("receipt-" + rid, row, rid + ' = "wrong"', 1, rid, json.loads(body)))
    probe = re.search(r"^status = \d+$", text, re.MULTILINE).group()
    controls.append(("probe", probe, "status = 418", 1, None, None))
    for name, old, new, code, request, actual in controls:
        path = work / (name + ".contract")
        assert text.splitlines().count(old) == 1
        path.write_text("\n".join(new if line == old else line for line in text.splitlines()) + "\n")
        retained = retain(slime, archive, path, work)
        check(slime, archive, path, retained, good, code, request, actual)

    # A required input must exist in every recorded request. Aggregate
    # invariants also require an actual table and integer column.
    field = "req_id" if contract.stem == "w5" else "id"
    valid_field = work / "required-field.contract"
    valid_field.write_text(text.replace("[contract]", f'[contract]\nrequired_fields = ["{field}"]'))
    check(slime, archive, valid_field, retain(slime, archive, valid_field, work), good, 0)
    missing_input = text.replace("[contract]", '[contract]\nrequired_fields = ["missing_field"]')
    missing_table = text.replace("[contract]", '[contract]\ninvariants = ["receipt_count == debit_count"]')
    if "invariants =" in text:
        missing_table = text.replace('invariants = [', 'invariants = ["receipt_count == debit_count", ')
    missing = [("missing-input", missing_input, "missing_input:"),
               ("missing-table", missing_table, "missing_input:invariant")]
    if contract.stem == "w5":
        missing.append(("missing-column", text.replace("[contract]", '[contract]\ninvariants = ["ledger == 0"]'),
                        "missing_input:invariant"))
    for label, data, prefix in missing:
        path = work / (label + ".contract")
        path.write_text(data)
        report = check(slime, archive, path, retain(slime, archive, path, work), good, 4)
        assert any(gap.startswith(prefix) for gap in report["missing_evidence"]), report
        if label == "missing-input":
            assert "missing_field" in report["detail"], report

    # These incomplete controls may be rejected at retention, so exercise prove directly.
    identity = text.split("[identity_field]\n")[1].splitlines()[0]
    for old, new, expected in [
        (identity, identity.split(" = ")[0] + ' = "missing_key"', "request_selectors"),
        ("schema_version = 1", "schema_version = 123", "unknown_schema_version:123"),
        ("[response_status]", "[response_status]\nabsent = 200", "request_selectors"),
    ]:
        path = work / "incomplete.contract"
        path.write_text(text.replace(old, new))
        result = subprocess.run([slime, "prove", archive, "--expect", path, "--candidate",
                                 good, "--json"], stdout=subprocess.PIPE, text=True, timeout=30)
        report = json.loads(result.stdout)
        assert result.returncode == 4 and expected in report["missing_evidence"], report
        print(contract.stem, expected, report["verdict"])
