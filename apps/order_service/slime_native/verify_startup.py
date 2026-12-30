"""Exercise W5 startup failures in temporary source variants and a real listener."""

import argparse
import http.client
import json
import os
import select
import socket
import subprocess
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
from pathlib import Path
from time import monotonic

TIMEOUT = 5
WRITER = ["main", "worker", "db_open", "db_ready", "writer_ready"]
STEPS = [*WRITER, "listen", "listening"]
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
    (project / "slime.toml").write_text('[package]\nname = "main"\nedition = "0.4"\n')
    subprocess.run(
        [slime, "build", source, "--backend", "native", "--release", "--record-runtime", "-o", project],
        stdout=subprocess.DEVNULL,
        check=True,
        timeout=180,
    )
    return project / "main"


def environment(db):
    return dict(
        os.environ,
        SLIME_TRACE_STARTUP="1",
        SLIME_GRANT_NET="loopback",
        SLIME_GRANT_DB=str(db),
        SLIME_RECORD_OUT=str(db.with_suffix(".slimerun")),
    )


def progress(stderr):
    # Match the bounded, complete-line allowlist in request/startup.rs.
    lines = (stderr or b"")[:4096].split(b"\n")[:-1]
    labels = {f"slime-startup {step}".encode(): step for step in STEPS}
    seen = dict.fromkeys(labels[line] for line in lines if line in labels)
    return ",".join(seen) or "none observed"


def timeout_error(scenario, phase, stderr):
    return TimeoutError(
        f"W5 {scenario} timed out after {TIMEOUT}s during {phase} "
        f"(candidate-reported startup steps: {progress(stderr)})"
    )


def check_steps(stderr, expected):
    prefix = b"slime-startup "
    steps = [line[len(prefix) :] for line in stderr.splitlines() if line.startswith(prefix)]
    if steps != [step.encode() for step in expected]:
        raise AssertionError(f"unexpected W5 startup sequence ({progress(stderr)})")
    return [step.decode() for step in steps]


def rejected(binary, event, steps, port=0):
    database = binary.parent / "rejected.sqlite"
    args = [binary, "--db", database, "--port", str(port)]
    expected = {"event": event}
    if event == "missing_db_arg":
        database = binary.parent.parent / "missing.sqlite"
        args = [binary, "--db", ""]
        expected = {"error": event}
    try:
        result = subprocess.run(
            args, env=environment(database), capture_output=True, check=False, timeout=TIMEOUT
        )
    except subprocess.TimeoutExpired as exc:
        raise timeout_error(event, "rejection", exc.stderr) from None
    if result.returncode != 1 or result.stdout:
        raise AssertionError(f"{event} expected silent exit 1, got exit {result.returncode}")
    lines = [line for line in result.stderr.splitlines() if line.startswith(b"{")]
    if lines != [json.dumps(expected, separators=(",", ":")).encode()]:
        raise AssertionError(f"expected only {event} before serving")
    observed = check_steps(result.stderr, steps)
    print(binary.parent.name, event, "exit 1 before serving")
    return {
        "exit": result.returncode,
        "stdout": result.stdout.decode(),
        "steps": observed,
        "events": [json.loads(lines[0])],
    }


def listener_port(stream):
    # A partial advertisement must not turn a five-second poll into an
    # unbounded readline. Every fragment shares the original deadline.
    deadline = monotonic() + TIMEOUT
    line = bytearray()
    while b"\n" not in line:
        remaining = deadline - monotonic()
        if remaining <= 0 or not select.select([stream], [], [], remaining)[0]:
            raise TimeoutError
        chunk = os.read(stream.fileno(), 4096)
        if not chunk:
            raise AssertionError("W5 exited before advertising a listener")
        line.extend(chunk)
    return json.loads(line.split(b"\n", 1)[0])["port"]


def healthy(binary, trial):
    db = binary.parent / "healthy.sqlite"
    env = environment(db)
    env["SLIME_RECORD_OUT"] = str(binary.parent / f"healthy-{trial}.slimerun")
    with subprocess.Popen(
        [binary, "--db", db, "--port", "0"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    ) as child:
        phase = "listener"
        try:
            port = listener_port(child.stdout)
            phase = "import"
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=TIMEOUT)) as client:
                client.request(
                    "POST",
                    "/import",
                    json.dumps({"req_id": "A", "csv": "1,7"}),
                    {"Content-Type": "application/json"},
                )
                response = client.getresponse()
                assert response.status == 200
                receipt = json.load(response)
                assert receipt == {"req_id": "A", "decisions": [1], "total_cents": "7"}
        except TimeoutError:
            # Do not wait for EOF from a descendant that inherited the pipe.
            child.kill()
            os.set_blocking(child.stderr.fileno(), False)
            raise timeout_error(trial, phase, child.stderr.read(4096)) from None
        except BaseException:
            child.kill()
            raise
        child.terminate()
        try:
            _, stderr = child.communicate(timeout=TIMEOUT)
        except subprocess.TimeoutExpired as exc:
            child.kill()
            raise timeout_error(trial, "shutdown", exc.stderr) from None
    assert child.returncode == 0, f"W5 {trial} exited {child.returncode}"
    observed = check_steps(stderr, STEPS)
    print("healthy", trial, "committed receipt and clean shutdown")
    return {"exit": child.returncode, "status": response.status, "receipt": receipt, "steps": observed}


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
    results = {}
    results["config"] = rejected(builds["config"].result(), "config_send_failed", ["main"])
    results["ready"] = rejected(builds["ready"].result(), "writer_not_ready", WRITER)
    binary = builds["service"].result()
    results["missing"] = rejected(binary, "missing_db_arg", ["main"])
    with socket.socket() as occupied:
        occupied.bind(("127.0.0.1", 0))
        occupied.listen()
        results["occupied"] = rejected(
            binary, "listen_failed", [*WRITER, "listen"], occupied.getsockname()[1]
        )
    for trial in ("initial", "restart"):
        results[trial] = healthy(binary, trial)
    binaries = {name: sha256(job.result().read_bytes()).hexdigest() for name, job in builds.items()}
    report = {
        "schema": 1,
        "compiler": sha256(slime.read_bytes()).hexdigest(),
        "binaries": binaries,
        "results": results,
    }
    (out / "startup.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new directory for builds and evidence")
    args = parser.parse_args()
    verify(args.slime.resolve(), args.out.resolve())
