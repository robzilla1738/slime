"""Confirm a real stalled writer stays inconclusive without disclosing stderr."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

import w5
from native_matrix import retain, retain_launch_failure


def run(slime, work):
    archive = w5.capture(w5.build(slime, work, True), work, True)
    src = w5.APP.read_text()
    ready = '    let mut running = match ready_ch.try_send_owned(1u32) {'
    assert src.count(ready) == 1
    # The writer and listener both wait for readiness. No sender can make progress.
    source = work / "stalled.slime"
    source.write_text(src.replace(ready, '''    Console.eprintln("private-payload")
    let _ = ready_ch.recv_wait(Clock.deadline_after_ns(60000000000u64))
''' + ready))
    (work / "slime.toml").write_text('[package]\nname = "stalled"\nedition = "0.4"\n')
    subprocess.run([slime, "build", source, "--backend", "native", "--release",
                    "--record-runtime", "-o", work], check=True, timeout=180)
    result = subprocess.run(
        [slime, "prove", archive, "--expect", w5.HERE / "w5.contract",
         "--candidate", work / "stalled", "--json"],
        env=dict(os.environ, SLIME_TRACE_STARTUP="1"), capture_output=True, text=True, timeout=30)
    assert "private-payload" not in result.stdout + result.stderr
    report = json.loads(result.stdout)
    assert report["verdict"] == "inconclusive" and result.returncode == report["exit_code"] != 0, report
    detail = report["detail"]
    elapsed = re.search(r"after (\d+) ms", detail)
    assert elapsed and int(elapsed[1]) >= 5000, detail
    assert "child=running" in detail, detail
    assert "steps: main,worker,db_open,db_ready,writer_ready)" in detail, detail
    contract = w5.HERE / "w5.contract"
    case = retain(slime, archive, contract, work)
    evidence = work / "failures"
    retain_launch_failure(evidence, archive, contract, case, work / "stalled", "prove", report)
    folder, = evidence.iterdir()
    assert (folder / "candidate").read_bytes() == (work / "stalled").read_bytes()
    assert not os.access(folder / "candidate", os.X_OK)
    assert (folder / "test.slimecase").read_bytes() == case.read_bytes()
    observed = (folder / "launch.json").read_text()
    assert "private-payload" not in observed and json.loads(observed)["detail"] == detail
    print("Stalled W5 writer correctly inconclusive.", detail)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    with tempfile.TemporaryDirectory(prefix="w5-startup-") as tmp:
        run(parser.parse_args().slime.resolve(), Path(tmp))
