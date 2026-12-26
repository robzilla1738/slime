#!/usr/bin/env python3
"""Check notification and poll coverage on macOS with a child-only NOFILE limit."""
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import selectors
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[3]
SOFT_LIMIT = 48
TIMEOUT = 30


def restrict_descriptors():
    _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (SOFT_LIMIT, hard))


def workspace_env(cache):
    return {**os.environ, "SLIME_CACHE_DIR": str(cache)}


def watcher_events(watcher):
    buffer = b""
    with selectors.DefaultSelector() as ready:
        ready.register(watcher.stdout, selectors.EVENT_READ)
        while True:
            if b"\n" in buffer:
                line, buffer = buffer.split(b"\n", 1)
                yield json.loads(line)
                continue
            if not ready.select(TIMEOUT):
                raise AssertionError("Timed out waiting for a watcher revision")
            available = os.read(watcher.stdout.fileno(), 65536)
            if not available:
                raise AssertionError(f"Watcher exited before publishing a revision: {watcher.poll()}")
            buffer += available


def open_files(pid, workspace):
    listing = subprocess.check_output(
        ["/usr/sbin/lsof", "-a", "-p", str(pid), "-Ffn"], text=True, timeout=TIMEOUT,
    )
    result = set()
    numbered_descriptor = False
    for line in listing.splitlines():
        if line.startswith("f"):
            numbered_descriptor = line[1:].isdigit()
        if numbered_descriptor and line.startswith("n/"):
            path = Path(line[1:])
            if path.is_relative_to(workspace):
                result.add(path.relative_to(workspace))
    return result


def fresh_check(bin_path, workspace, cache, status=0):
    result = subprocess.run(
        [bin_path, "check", ".", "--json", "--offline"], cwd=workspace,
        env=workspace_env(cache), capture_output=True, text=True, timeout=TIMEOUT,
    )
    assert result.returncode == status, result.stderr or result.stdout
    return json.loads(result.stdout)


def edit(path, source):
    inode = path.stat().st_ino
    path.write_text(source)
    assert path.stat().st_ino == inode, "The fixture must edit the existing inode"


def check_revision(event, number, wakeup, fresh):
    assert (event["generation"], event["event"], event["wakeup"]) == (number, "check", wakeup), event
    assert event["diagnostics"] == [], event
    assert {key: event[key] for key in fresh} == fresh, event
    assert re.fullmatch(r"[0-9a-f]{64}", event["revision"]), event


def main():
    if sys.platform != "darwin":
        raise SystemExit("This regression requires macOS")
    if len(sys.argv) > 2:
        raise SystemExit("usage: python3 bench/v06/conformance/watch-low-nofile.py [COMPILER]")
    compiler = Path(sys.argv[1] if len(sys.argv) == 2 else ROOT / "target/release/slime").resolve(strict=True)
    compiler_hash = hashlib.sha256(compiler.read_bytes()).hexdigest()
    parent_limit = resource.getrlimit(resource.RLIMIT_NOFILE)
    assert parent_limit[0] == resource.RLIM_INFINITY or parent_limit[0] > SOFT_LIMIT
    root = Path(tempfile.mkdtemp(prefix="slime-watch-nofile-")).resolve()
    live, cold = root / "live", root / "cold"
    fixture = (ROOT / "bench/v06/f100/fixture.mjs").as_uri()
    subprocess.run([
        "node", "--input-type=module", "-e",
        f"import {{baseline, materialize}} from {json.dumps(fixture)};"
        "const files = baseline(1000); for (const dir of process.argv.slice(1)) materialize(dir, files);",
        live, cold,
    ], cwd=ROOT, check=True, timeout=TIMEOUT)
    sources = {path.relative_to(live) for path in live.rglob("*.slime")}
    inputs = sum(path.is_file() for path in live.rglob("*"))
    assert len(sources) == 20 and inputs == 41, "Expected the complete F100 workspace"
    expected = fresh_check(compiler, cold, root / "fresh-start")
    assert expected == {"ok": True, "package": "freight", "packages": 20}

    watcher = subprocess.Popen(
        [compiler, "check", ".", "--watch", "--json", "--offline"], cwd=live,
        env=workspace_env(root / "watch-cache"), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, preexec_fn=restrict_descriptors,
    )
    try:
        events = watcher_events(watcher)
        startup = next(events)
        check_revision(startup, 1, "startup", expected)
        tracked = sources & open_files(watcher.pid, live)
        assert tracked and tracked < sources, "Expected both subscribed and unsubscribed F100 sources"

        # Confirm that this child still receives notifications with its limited descriptors.
        control = min(tracked)
        control_text = (live / control).read_text() + "// Descriptor-watch notification control\n"
        edit(live / control, control_text)
        edit(cold / control, control_text)
        notified = next(events)
        check_revision(notified, 2, "notification", fresh_check(compiler, cold, root / "fresh-notification"))

        # A carrier outside the actual open descriptors can only be reconciled by polling.
        descriptors = open_files(watcher.pid, live)
        unwatched = min(path for path in sources - descriptors if path.parts[0].startswith("carrier_"))
        original = (live / unwatched).read_text()
        changed, edits = re.subn(r"gross \+ (\d+)", lambda match: f"gross + {int(match[1]) + 1}", original, count=1)
        assert edits == 1
        edit(live / unwatched, changed)
        edit(cold / unwatched, changed)
        polled = next(events)
        check_revision(polled, 3, "poll", fresh_check(compiler, cold, root / "fresh-poll"))
        assert len({startup["revision"], notified["revision"], polled["revision"]}) == 3

        # An invalid follow-up demonstrates that the polled file is being checked.
        broken = changed + "fn watch_descriptor_fault() -> i32 { true }\n"
        edit(live / unwatched, broken)
        edit(cold / unwatched, broken)
        rejected = next(events)
        diagnostics = fresh_check(compiler, cold, root / "fresh-fault", status=1)
        assert (rejected["generation"], rejected["event"]) == (4, "error"), rejected
        assert rejected["diagnostics"] == diagnostics, rejected
        assert [item["code"] for item in diagnostics] == ["E0301"], diagnostics
        assert diagnostics[0]["primary_span"]["file"] == unwatched.as_posix(), diagnostics
        assert resource.getrlimit(resource.RLIMIT_NOFILE) == parent_limit
        assert hashlib.sha256(compiler.read_bytes()).hexdigest() == compiler_hash

        print(json.dumps({
            "compiler": compiler_hash, "soft_nofile": SOFT_LIMIT, "inputs": inputs,
            "sources": len(sources), "open_workspace_files": len(descriptors),
            "notification": control.as_posix(), "poll": unwatched.as_posix(),
            "diagnostics": ["E0301"], "generations": 4,
        }))
    except Exception:
        print(f"Retained fixture: {root}", file=sys.stderr)
        raise
    finally:
        if watcher.poll() is None:
            watcher.terminate()
            try:
                watcher.wait(timeout=5)
            except subprocess.TimeoutExpired:
                watcher.kill()
                watcher.wait()


if __name__ == "__main__":
    main()
