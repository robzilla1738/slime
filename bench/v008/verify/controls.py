"""Recheck full qualification controls using the retained observations."""
from hashlib import sha256
import json
from pathlib import Path
import re
import tomllib

ROOT = Path(__file__).resolve().parents[3]
TASKS = ROOT / "bench/v007/agent_bench"
CLIENTS = (("order_policy", "slime_importer", "checked_add_total"),
           ("dispatch_score", "dispatch/server", "best"))


def require(ok, label):
    if not ok:
        raise ValueError(f"qualification control mismatch for {label}")


def expect(actual, wanted, label):
    # JSON numbers and booleans must not be interchangeable in these reports.
    require(json.dumps(actual, sort_keys=True) == json.dumps(wanted, sort_keys=True), label)


def digest(value):
    require(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value), "SHA-256")
    return value


def decoys(report):
    fixtures = sorted((TASKS / "tasks").glob("*/task.json"))
    require(len(fixtures) == 30, "frozen tasks")
    expect({k: v for k, v in report.items() if k != "records"},
           dict(mode="self-test", task_count=30, broken_failed=30, wrong_rejected=30,
                false_accepts=0, fixed_passed=30, errors=[]), "decoy totals")
    for row, path in zip(report["records"], fixtures, strict=True):
        meta = json.loads(path.read_bytes())
        identity = (meta["id"], meta["category"])
        require((row["task_id"], row["category"]) == identity, "task identity")
        for name in ("broken", "wrong", "fixed"):
            result = row[name]
            require((result["task_id"], result["category"]) == identity, "candidate identity")
            require(result["passed"] is (name == "fixed"), f"{path.parent.name} {name}")
            if name == "fixed":
                require(result["stage"] == "test" and result["first_diagnostic"] is None, "repair")
            else:
                # A tool crash or unrelated compile failure cannot reject a decoy.
                code = meta.get("expected_broken_code", "TEST_FAILED") if name == "broken" else "TEST_FAILED"
                require(result["stage"] == ("test" if code == "TEST_FAILED" else "check")
                        and result["first_diagnostic"]["code"] == code, "decoy diagnostic")


def interrupted(report, log, compiler):
    fixture = ROOT / "apps/dispatch/replay/incident.slimecase"
    require(report["compiler"] == compiler and report["case"] == sha256(fixture.read_bytes()).hexdigest(),
            "interrupted replay inputs")
    require(len(report["results"]) == 4, "interrupted replay count")
    require(len({digest(row["candidate_sha256"]) for row in report["results"]}) == 4, "distinct candidates")
    lines = log.splitlines()
    require(len(lines) == 5 and lines[-1] ==
            "Verified first failures survive missing later replies and missing validation probes",
            "interruption log")
    for i, row in enumerate(report["results"]):
        probe = i >= 2
        broken = i % 2 == 0
        stop = "probe_invalid" if probe else "rival"
        verdict = "fail" if broken else "inconclusive"
        require(lines[i].startswith(f"dispatch out {verdict} ") and stop in lines[i], "interruption verdict")
        wrong = dict(boundary="after_response", request_id="reserve", table="points", pk="7",
                     column="version", before=0, expected=1, actual=2)
        expect(row, dict(candidate_sha256=row["candidate_sha256"], verdict=verdict,
                         error_code="E_DURABLE_MISMATCH" if broken else "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
                         exit_code=1 if broken else 4, interrupted_request=stop, contract_checked=False,
                         missing_evidence=["validation_probe_unavailable" if probe else "candidate_http_error"],
                         covered=["reserve", "rival", "retry", "cancel", "repeat"] if probe else ["reserve"],
                         request_id="reserve" if broken else stop, first_wrong_effect=wrong if broken else None,
                         expected=1 if broken else None, actual=2 if broken else None), "interrupted replay")


def foreign_links(hosts):
    digest(hosts["cargoLock"])
    stages = [
        ("baseline", "4 2 3 7 1", False, []),
        ("policy_body", "9 2 3 7 1", True, []),
        ("score_body", "9 2 3 11 1", True, []),
        ("policy_break", "9 2 3 11 1", False, ["order_policy"]),
        ("score_break", "9 2 3 11 1", False, ["dispatch_score"]),
        ("policy_revert", "4 2 3 11 1", False, []),
        ("score_revert", "4 2 3 7 1", False, []),
    ]
    for row, (step, output, reuse, refused) in zip(hosts["foreignClients"], stages, strict=True):
        require(row["step"] == step and row["output"] == output and row["retainedCppObject"] is reuse
                and row["refusedStaleApi"] == refused, step)
        for field in ("cpp", "rust", "clientObject"):
            digest(row[field])
        if reuse:
            require(row["clientObject"] == hosts["foreignClients"][0]["clientObject"], "C++ object reuse")
    require(len(hosts["revisions"]) == 6, "package revisions")


def expected_version():
    return f"slime {tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['package']['version']}"


def packages(rows, compiler):
    require(len(rows) == 4, "complete package campaign")
    header, hosts, *reports = rows
    expect(header, dict(compiler=compiler, version=expected_version()), "package compiler")
    foreign_links(hosts)
    for row, (name, client, symbol) in zip(reports, CLIENTS, strict=True):
        require(row["dependency"] == name and row["client"] == client
                and row["break"] == f"item `{symbol}` is not exported by `{name}`", "breaking upgrade")
        require(row["yanked"] == f"{name}@0.1.0" and row["freshAddRejected"] is True
                and row["signedRestore"] is True and row["regenerated"] is True
                and row["offlineRebuild"] == row["baseline"], "offline recovery")
        require(row["pinConflict"] == "E0213" and row["lockConflict"] == row["tampering"] == "E0221"
                and row["missing"] == "E0202", "package refusals")
        locked = tomllib.loads((ROOT / "apps" / client / "slime.lock").read_text())["package"]
        pin, = [p["sha256"] for p in locked if p["name"] == name and p["version"] == "0.1.0"]
        builds = [row[key] for key in ("baseline", "compatible", "migration")]
        for build in builds:
            digest(build["artifact"])
        for field in ("package", "lock"):
            require(len({digest(b[field]) for b in builds}) == 3, f"{name} {field}")
        revisions = [hosts["revisions"][f"{name}:{i}"] for i in range(3)]
        require(revisions[0]["package"] == builds[0]["package"] == pin, f"{name} baseline")
        for field in ("package", "object"):
            require(len({digest(r[field]) for r in revisions}) == 3, f"{name} foreign {field}")
        for field in ("header", "rust"):
            base, body, api = (digest(r[field]) for r in revisions)
            require(base == body and base != api, f"{name} {field} API")
