"""Run a real retained Dispatch incident against two freshly built candidates."""
import argparse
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
                raise RuntimeError("No measured handle count")
            within_budget = opened <= budget
            if kind != "broken" and within_budget != (kind == "fixed"):
                raise RuntimeError(f"Unexpected handle count for {kind}: {opened}")
            rows.append(dict(kind=kind, opened=opened, correct=result.returncode == 0,
                             within_budget=within_budget, proof=report))
            if not valid:
                raise RuntimeError(f"Unexpected verdict for {kind}: {report}")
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
    installed = ROOT.parents[1] / "bin/slime"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path,
                        default=installed if installed.is_file() else ROOT / "target/release/slime")
    parser.add_argument("--case", type=Path, default=CASE)
    parser.add_argument("--report", type=Path, help="Create a new comparison report")
    args = parser.parse_args()
    run(args.slime.resolve(), args.report, args.case.resolve())
