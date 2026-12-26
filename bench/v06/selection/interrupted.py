"""Interrupt a real VM verdict writer in a private cache on macOS or Linux."""
from contextlib import ExitStack
import fcntl
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

BASE = """fn fee(n: i32) -> i32 { n + 1 }
test "quote" { assert fee(3) == 4 }
test "independent" { assert 7 == 7 }
"""
# The changed body keeps the writer in the VM long enough to observe its
# invalidation. The parent never relies on a fixed delay to infer lock state.
SLOW = BASE.replace("n + 1", """let mut i = 0
    while i < 1000000 { i = i + 1 }
    n + i""")
BROKEN = BASE.replace("n + 1", "n + 2")


def result(child):
    out, err = child.communicate(timeout=30)
    if child.returncode not in (0, 1):
        raise RuntimeError((child.returncode, out, err))
    value = json.loads(out)
    assert child.returncode == int(value["failed"] > 0)
    return value


def verdicts(report):
    return [(t["name"], t["passed"], t.get("error")) for t in report["tests"]]


def stop_child(child):
    if child.poll() is None:
        child.kill()
    child.wait(timeout=10)


def main(binary):
    if not __debug__:
        raise RuntimeError("this test requires Python assertions")
    root = Path(tempfile.mkdtemp(prefix="slime-verdict-"))
    path = root / "fees.slime"
    cache = root / "cache"
    env = dict(os.environ, SLIME_CACHE_DIR=str(cache))
    command = [str(Path(binary).resolve()), "test", str(path), "--json", "--no-record"]

    with ExitStack() as processes:
        def launch(*flags):
            child = subprocess.Popen(command + list(flags), env=env, cwd=root,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            processes.callback(stop_child, child)
            return child

        path.write_text(BASE)
        expected = result(launch("--all", "--fresh"))
        assert expected["passed"] == 2
        assert result(launch("--reuse"))["executed"] == 2
        assert result(launch("--reuse"))["reused"] == 2
        slot, = (cache / "tests-v2").iterdir()
        assert slot.stat().st_size > 32

        path.write_text(SLOW)
        writer = launch("--reuse")
        deadline = time.monotonic() + 20
        while slot.stat().st_size:
            if writer.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("writer did not invalidate the populated slot")
            time.sleep(0.001)
        writer.send_signal(signal.SIGSTOP)
        _, status = os.waitpid(writer.pid, os.WUNTRACED)
        if not os.WIFSTOPPED(status):
            raise RuntimeError("writer exited before interruption")
        assert slot.stat().st_size == 0
        with slot.open("rb") as handle:
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                pass
            else:
                raise AssertionError("writer did not hold the slot exclusively")

        # Restore identical passing bytes. A resurrected old pass would have
        # exactly the right fingerprint, so require fresh execution explicitly.
        path.write_text(BASE)
        readers = [launch("--reuse") for _ in range(2)]
        writer.kill()
        assert writer.wait(timeout=10) == -signal.SIGKILL
        runs = sorted((result(c) for c in readers), key=lambda r: r["reused"])
        assert [(r["executed"], r["reused"]) for r in runs] == [(2, 0), (0, 2)]
        for run, reason in zip(runs, ("cache_empty", "unchanged_pass")):
            assert verdicts(run) == verdicts(expected)
            assert [t["reason"] for t in run["tests"]] == [reason, reason]

        # A torn payload with its original header must never hide a failure.
        encoded = slot.read_bytes()
        assert len(encoded) > 32
        slot.write_bytes(encoded[:-1])
        path.write_text(BROKEN)
        cold = result(launch("--all", "--fresh"))
        recovered = result(launch("--reuse"))
        assert cold["failed"] == 1 and verdicts(recovered) == verdicts(cold)
        assert recovered["executed"] == 2 and recovered["reused"] == 0
        assert all(t["reason"] == "cache_corrupt" for t in recovered["tests"])
        path.write_text(BASE)
        repaired = result(launch("--reuse"))
        assert verdicts(repaired) == verdicts(expected)
        assert repaired["executed"] == repaired["reused"] == 1
        assert repaired["tests"][0]["reason"] == "previous_failure"
        print(json.dumps({"afterKill": [r["executed"] for r in runs],
                          "afterTruncation": recovered["executed"],
                          "detectedFailures": recovered["failed"],
                          "afterRepair": repaired["executed"]}))


if __name__ == "__main__":
    main(*sys.argv[1:])
