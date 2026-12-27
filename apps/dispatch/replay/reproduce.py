"""Run a real retained Dispatch incident against two freshly built candidates."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CASE = HERE / "incident.slimecase"


def candidate_source(source, broken):
    if not broken:
        return source
    # The first write increments by two. Cancellation hides the error by
    # incrementing by zero, so receipts and the final database both look right.
    for change, increment in [("-1", "2"), ("+1", "0")]:
        prefix = f"capacity=capacity{change}, version=version+"
        if source.count(prefix + "1") != 1:
            raise RuntimeError("Dispatch changed. Review the seeded version fault.")
        source = source.replace(prefix + "1", prefix + increment)
    return source


def run(slime):
    contract = (HERE / "dispatch.contract").read_bytes()
    payload = CASE.read_bytes()
    if (payload[:8] != b"SLMCASE1" or int.from_bytes(payload[8:12], "little") != len(contract)
            or payload[44:44 + len(contract)] != contract):
        raise RuntimeError("The reviewed contract differs from the retained contract.")
    with tempfile.TemporaryDirectory(prefix="dispatch-proof-") as tmp:
        work = Path(tmp)
        shutil.copytree(ROOT / "packages/dispatch_score", work / "packages/dispatch_score")
        for kind in ("broken", "fixed"):
            project = work / "apps/dispatch" / kind
            project.mkdir(parents=True)
            shutil.copyfile(HERE.parent / "server/slime.toml", project / "slime.toml")
            original = (HERE.parent / "server/dispatch.slime").read_text()
            (project / "dispatch.slime").write_text(candidate_source(original, kind == "broken"))
            output = work / "build" / kind
            subprocess.run([slime, "build", project, "--backend", "native", "--release",
                            "--record-runtime", "-o", output], cwd=work, check=True, stdout=subprocess.DEVNULL)
            result = subprocess.run([slime, "test", CASE, "--offline", "--candidate",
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
            if not valid:
                raise RuntimeError(f"Unexpected verdict for {kind}: {report}")
            print(f'{kind}: {report["verdict"]} — {report["detail"]}', flush=True)


if __name__ == "__main__":
    installed = ROOT.parents[1] / "bin/slime"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path,
                        default=installed if installed.is_file() else ROOT / "target/release/slime")
    run(parser.parse_args().slime.resolve())
