"""Exercise W5 startup failures in temporary source variants and a real listener."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
import http.client
import json
import os
from pathlib import Path
import select
import socket
import subprocess


SOURCE = Path(__file__).parent / "src/main.slime"
CONFIG = "    match db_cfg_ch.try_send_owned(cfg_db) {"
READY = "    let mut running = match ready_ch.try_send_owned(1u32) {"
# Reject a real send on a separate closed channel. The listener is still
# waiting on its original channel and must learn that the writer stopped.
REJECT_READY = """    let rejected: Chan<u32> = Chan.bounded(1usize)
    rejected.close()
    let mut running = match rejected.try_send_owned(1u32) {"""


def build(slime, project, text):
    project.mkdir()
    source = project / "main.slime"
    source.write_text(text)
    subprocess.run([slime, "build", source, "--backend", "native", "--release", "--record-runtime",
                    "-o", project], stdout=subprocess.DEVNULL, check=True, timeout=180)
    return project / "main"


def environment(db):
    return dict(os.environ, SLIME_TRACE_STARTUP="1", SLIME_GRANT_NET="loopback",
                SLIME_GRANT_DB=str(db), SLIME_RECORD_OUT=str(db.with_suffix(".slimerun")))


def trace(stderr):
    return [line.removeprefix("slime-startup ") for line in stderr.splitlines() if line.startswith("slime-startup ")]


def rejection(result):
    events = [json.loads(line) for line in result.stderr.splitlines() if line.startswith("{")]
    return dict(exit=result.returncode, stdout=result.stdout, steps=trace(result.stderr), events=events)


def rejected(binary, event, steps, port=0):
    database = binary.parent / "rejected.sqlite"
    result = subprocess.run([binary, "--db", database, "--port", str(port)], env=environment(database),
                            capture_output=True, text=True, timeout=5)
    assert result.returncode == 1 and not result.stdout, result
    lines = result.stderr.splitlines()
    assert json.dumps({"event": event}, separators=(",", ":")) in lines, lines
    assert trace(result.stderr) == steps, lines
    print(binary.parent.name, event, "exit 1 before serving")
    return rejection(result)


def healthy(binary, trial):
    db = binary.parent / "healthy.sqlite"
    env = environment(db)
    env["SLIME_RECORD_OUT"] = str(binary.parent / f"healthy-{trial}.slimerun")
    with subprocess.Popen([binary, "--db", db, "--port", "0"], env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as child:
        try:
            assert select.select([child.stdout], [], [], 5)[0], "did not advertise a listener"
            port = json.loads(child.stdout.readline())["port"]
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
                client.request("POST", "/import", json.dumps(dict(req_id="A", csv="1,7")),
                               {"Content-Type": "application/json"})
                response = client.getresponse()
                assert response.status == 200
                receipt = json.load(response)
                assert receipt == dict(req_id="A", decisions=[1], total_cents="7")
        finally:
            child.terminate()
            try:
                _, stderr = child.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                raise
    assert child.returncode == 0, stderr
    assert stderr.index("slime-startup writer_ready") < stderr.index("slime-startup listening")
    print("healthy", trial, "committed receipt and clean shutdown")
    return dict(exit=child.returncode, status=response.status, receipt=receipt, steps=trace(stderr))


def verify(slime, out):
    source = SOURCE.read_text()
    assert source.count(CONFIG) == source.count(READY) == 1
    variants = {
        "config": source.replace(CONFIG, "    db_cfg_ch.close()\n" + CONFIG),
        "ready": source.replace(READY, REJECT_READY),
        "service": source,
    }
    out.mkdir()
    with ThreadPoolExecutor(max_workers=2) as workers:
        builds = {name: workers.submit(build, slime, out / name, text) for name, text in variants.items()}
    startup = ["main", "worker", "db_open", "db_ready", "writer_ready"]
    results = {}
    results["config"] = rejected(builds["config"].result(), "config_send_failed", ["main"])
    results["ready"] = rejected(builds["ready"].result(), "writer_not_ready", startup)
    binary = builds["service"].result()
    missing = subprocess.run([binary, "--db", ""], env=environment(out / "missing.sqlite"),
                             capture_output=True, text=True, timeout=5)
    assert missing.returncode == 1 and not missing.stdout and "missing_db_arg" in missing.stderr, missing
    results["missing"] = rejection(missing)
    with socket.socket() as occupied:
        occupied.bind(("127.0.0.1", 0))
        occupied.listen()
        results["occupied"] = rejected(binary, "listen_failed", [*startup, "listen"], occupied.getsockname()[1])
    for trial in ("initial", "restart"):
        results[trial] = healthy(binary, trial)
    binaries = {name: sha256(job.result().read_bytes()).hexdigest() for name, job in builds.items()}
    report = dict(schema=1, compiler=sha256(slime.read_bytes()).hexdigest(), binaries=binaries, results=results)
    (out / "startup.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new directory for builds and evidence")
    args = parser.parse_args()
    verify(args.slime.resolve(), args.out.resolve())
