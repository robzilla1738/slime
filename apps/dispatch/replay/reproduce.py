"""Run a real retained Dispatch incident against two freshly built candidates."""
import argparse
from contextlib import closing
import http.client
import os
import select
import sqlite3
import tomllib
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CASE = HERE / "incident.slimecase"


def candidate_source(source, kind):
    if kind == "snapshot":
        marker = "    match winner(conn, cmd, dl) {"
        if source.count(marker) != 1:
            raise RuntimeError("Review the full-map copy control")
        source += "\n" + (HERE.parent / "server/full_snapshot.slime").read_text()
        return source.replace(marker, """    let snapshot = points(conn, dl)
    if snapshot.status != 200u32 { return err_reply(503u32) }
""" + marker)
    if kind == "fixed":
        return source
    if kind != "broken":
        raise ValueError(f"Unknown candidate {kind}")
    # The first write increments by two. Cancellation hides the error by
    # incrementing by zero, so receipts and the final database both look right.
    for change, increment in [("-1", "2"), ("+1", "0")]:
        prefix = f"capacity=capacity{change}, version=version+"
        if source.count(prefix + "1") != 1:
            raise RuntimeError("Dispatch changed. Review the seeded version fault.")
        source = source.replace(prefix + "1", prefix + increment)
    return source


def retained_requests(recording):
    """Read the replay-approved v2 frame sequence, without copying recorded host headers."""
    if recording[:8] != b"SLMRUN02":
        raise ValueError("Expected native v2 recording")
    offset = 20 + int.from_bytes(recording[8:12], "little")
    while offset < len(recording):
        # Frame header contains length, sequence, type, and an integrity field.
        length = int.from_bytes(recording[offset:offset+4], "little")
        offset += 22
        event = json.loads(recording[offset:offset+length])
        offset += length
        if event["kind_name"] == "RequestStart":
            yield event["request_id"], event["payload"]


def observe_steps(binary, db, report, contract, recording):
    """Read each committed state separately from the CLI proof and its resource count."""
    if hashlib.sha256(binary.read_bytes()).hexdigest() != report["candidate_sha256"]:
        raise ValueError("Candidate changed since proof")
    requests = list(retained_requests(recording))
    if [name for name, _ in requests] != list(contract["response_status"]):
        raise ValueError("Request order differs from the reviewed incident")
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    env.pop("SLIME_RECORD_OUT", None)
    steps = []
    args = [binary, "--port", "0", "--db", db]
    with subprocess.Popen(args, cwd=db.parent, stdout=subprocess.PIPE, env=env) as process:
        try:
            if not select.select([process.stdout], [], [], 10)[0]:
                raise TimeoutError("No loopback port from replay candidate")
            port = int(process.stdout.readline())
            if not 1024 < port < 65536:
                raise ValueError("Candidate did not start")
            for name, request in requests:
                if request["method"] != "POST" or request["path"] not in ("/reserve", "/cancel"):
                    raise ValueError("Unexpected Dispatch operation")
                with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
                    client.request("POST", request["path"], request["body"], {"X-Request-Id": name})
                    with client.getresponse() as reply:
                        status, body = reply.status, reply.read().decode()
                original = contract["retry_of"].get(name, name)
                if (status != contract["response_status"][name] or
                        body != contract["response_body"][original]):
                    raise ValueError(f"Unexpected receipt on {name}")
                with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as reader:
                    version, capacity = reader.execute("SELECT version,capacity FROM points WHERE id=7").fetchone()
                expected = contract["after_i64"][f"{name}.points.7.version"]
                steps.append(dict(name=name, status=status, body=body, version=version,
                                  expected=expected, capacity=capacity))
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    raise
    if process.returncode != 0:
        raise RuntimeError("Observation server failed shutdown")
    return steps


def run(slime, report_path=None, case=CASE):
    contract = (HERE / "dispatch.contract").read_bytes()
    payload = case.read_bytes()
    if (payload[:8] != b"SLMCASE1" or int.from_bytes(payload[8:12], "little") != len(contract)
            or payload[44:44 + len(contract)] != contract):
        raise RuntimeError("The reviewed contract differs from the retained contract.")
    # Budget for this fixed sequence only, including server startup and shutdown.
    budget = 30
    rows = []
    with tempfile.TemporaryDirectory(prefix="dispatch-proof-") as tmp:
        work = Path(tmp)
        companion = work / "incident.slime"
        fixture = companion.with_suffix(".slimecase")
        fixture.write_bytes(payload)
        subprocess.run([slime, "keep", fixture, "--out", companion, "--max-opens", str(budget)],
                       cwd=work, check=True)
        if case.resolve() == CASE.resolve() and companion.read_bytes() != (HERE / "incident.slime").read_bytes():
            raise RuntimeError("The installed Slime regression is stale.")
        shutil.copytree(ROOT / "packages/dispatch_score", work / "packages/dispatch_score")
        for kind in ("broken", "snapshot", "fixed"):
            project = work / "apps/dispatch" / kind
            project.mkdir(parents=True)
            shutil.copyfile(HERE.parent / "server/slime.toml", project / "slime.toml")
            original = (HERE.parent / "server/dispatch.slime").read_text()
            (project / "dispatch.slime").write_text(candidate_source(original, kind))
            output = work / "build" / kind
            subprocess.run([slime, "build", project, "--backend", "native", "--release",
                            "--record-runtime", "-o", output], cwd=work, check=True, stdout=subprocess.DEVNULL)
            result = subprocess.run([slime, "test", case, "--offline", "--candidate",
                                     output / "dispatch", "--json"], cwd=work, timeout=45,
                                    text=True, stdout=subprocess.PIPE)
            report = json.loads(result.stdout)
            if kind == "broken":
                lines = (project / "dispatch.slime").read_text().splitlines()

                def matches(site, function, operation):
                    return (site["file"] == "dispatch.slime" and site["func"] == function
                            and lines[site["line"] - 1][site["col"] - 1:].startswith(operation))

                source = report["candidate_source"]
                if not (matches(report["span"], "route", "tx.commit(")
                        and source["transaction_outcomes"] == 1 and source["omitted_writes"] == 0
                        and any(matches(w["span"], "reserve", "stmt.exec(") and w["changed_rows"] == 1
                                for w in source["writes"])):
                    raise RuntimeError(f"Incorrect candidate source context: {report}")
                valid = (result.returncode == 1 and report["error_code"] == "E_DURABLE_MISMATCH"
                         and report["request_id"] == "reserve" and report["expected"] == 1
                         and report["actual"] == 2 and report["first_wrong_effect"]["column"] == "version"
                         and report["first_wrong_effect"]["table"] == "points"
                         and report["first_wrong_effect"]["pk"] == "7")
            else:
                handles = report["ownership"]
                valid = (result.returncode == 0 and report["verdict"] == "pass"
                         and handles["complete"] and handles["opened"] == handles["closed"] > 0)
            opened = report["ownership"]["opened"]
            if type(opened) is not int or opened <= 0:
                raise RuntimeError(f"No measured handle count on {kind} "
                                   f"({report.get('error_code')}): {report.get('detail')}")
            within_budget = opened <= budget
            if kind != "broken" and within_budget != (kind == "fixed"):
                raise RuntimeError(f"Unexpected handle count for {kind}: {opened}")
            test = subprocess.run([slime, "test", companion, "--offline", "--candidate",
                                   output / "dispatch", "--json"], cwd=work, timeout=45,
                                  text=True, stdout=subprocess.PIPE)
            check = json.loads(test.stdout)
            if (test.returncode != (0 if kind == "fixed" else 1) or not check["executed"]
                    or check["verdict"] != ("pass" if kind == "fixed" else "fail")
                    or check["max_opens"] != budget or check["opened"] != opened
                    or check["budget_exceeded"] != (not within_budget)
                    or check["proof"]["verdict"] != report["verdict"]
                    or check["proof"]["candidate_sha256"] != report["candidate_sha256"]):
                raise RuntimeError(f"Slime assertion disagreed for {kind}: {check}")
            rows.append(dict(kind=kind, opened=opened, correct=result.returncode == 0,
                             within_budget=within_budget, proof=report))
            if not valid:
                raise RuntimeError(f"Unexpected verdict for {kind}: {report}")
            if report_path:
                rows[-1]["steps"] = observe_steps(
                    output / "dispatch", work / f"{kind}.db", report,
                    tomllib.loads(contract.decode()), payload[44+len(contract):],
                )
            print(f'{kind} used {opened} handle opens (limit {budget})')
            print(f'{kind}: {report["verdict"]} — {report["detail"]}', flush=True)

    if report_path:
        result = dict(version=1, budget=budget, rows=rows,
                      case_sha256=hashlib.sha256(payload).hexdigest(),
                      cli_sha256=hashlib.sha256(slime.read_bytes()).hexdigest())
        report_path.parent.mkdir(parents=True, exist_ok=True)
        with report_path.open("x") as file:
            json.dump(result, file, indent=2)


if __name__ == "__main__":
    installed = ROOT.parent.parent / "bin/slime"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path,
                        default=installed if installed.is_file() else ROOT / "target/release/slime")
    parser.add_argument("--case", type=Path, default=CASE)
    parser.add_argument("--report", type=Path, help="Create a new comparison report")
    args = parser.parse_args()
    run(args.slime.resolve(), args.report, args.case.resolve())
