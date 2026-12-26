"""Hold real Clang outputs open across competing Slime builds and driver death."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import time

compiler = Path(sys.argv[1]).resolve()
clang = shutil.which("clang")
assert clang

# Wait only at final link, never at a target probe or helper compilation.
wrapper = r'''#!/usr/bin/env python3
import os
from pathlib import Path
import subprocess as sp
import sys
import time

args = sys.argv[1:]
sp.run([os.environ["REAL_CLANG"], *args], check=True)
if "-o" in args:
    dest = Path(args[args.index("-o") + 1])
    if dest.name in ("engine.wasm", "engine"):
        marker = Path(os.environ["BARRIER"])
        data = dest.read_bytes()
        with dest.open("wb") as output:
            output.write(b"incomplete")
            output.flush()
            (marker / "paused").touch()
            for _ in range(3000):
                if (marker / "continue").exists():
                    break
                time.sleep(.02)
            else:
                sys.exit(79)
            output.seek(0)
            output.write(data)
        (marker / "finished").touch()
'''


def digest(data):
    return hashlib.sha256(data).hexdigest()


def files(out):
    return {p.name: p.read_bytes() for p in out.iterdir() if p.is_file()}


def exercise(root):
    out = root / "live output"
    tool = root / "clang"
    tool.write_text(wrapper)
    tool.chmod(0o755)
    controls = {}
    events = []

    def command(target, value, dest):
        src = root / str(value) / "engine.slime"
        flags = ["--lib"] if target == "web" else []
        return [compiler, "build", src, "--target", target, "--release", "--emit-llvm",
                "--json", "-o", dest, *flags]

    def checked(report, dest, value):
        data = json.loads(report)
        assert data["ok"] and ".slime-native" not in report.decode()
        assert all(Path(p).parent == dest and Path(p).is_file() for p in data["artifacts"])
        names = controls[value] if dest == out else files(dest)
        assert set(map(Path, data["artifacts"])) == {dest / name for name in names}

    for target, value in [("web", 13), ("web", 29), ("native", 41), ("web", 53)]:
        folder = root / str(value)
        folder.mkdir()
        (folder / "engine.slime").write_text(
            f"pub fn value() -> i32 {{ {value} }}\n"
            f"pub fn revision_{value}() -> i32 {{ value() }}\n"
            "fn main() -> i32 { value() }\n"
        )
        dest = folder / "control"
        checked(sp.check_output(command(target, value, dest), timeout=30), dest, value)
        controls[value] = files(dest)

    def observe(native, web):
        if native:
            assert int(sp.check_output([out / "engine"], timeout=5)) == native
        js = """const m = new WebAssembly.Module(require("node:fs").readFileSync(process.argv[1]));
                console.log(new WebAssembly.Instance(m).exports.value());"""
        assert int(sp.check_output(["node", "-e", js, out / "engine.wasm"], timeout=5)) == web

    checked(sp.check_output(command("web", 13, out), timeout=30), out, 13)
    expected = controls[13].copy()
    assert files(out) == expected
    observe(None, 13)

    def race(name, pair, kill_first=False):
        jobs = []
        try:
            for target, value in pair:
                marker = root / f"{name}-{value}"
                marker.mkdir()
                env = dict(os.environ, REAL_CLANG=clang, BARRIER=str(marker),
                           PATH=str(root) + os.pathsep + os.environ["PATH"])
                proc = sp.Popen(command(target, value, out), env=env, stdout=sp.PIPE, stderr=sp.PIPE)
                jobs.append((value, marker, proc))
            for value, marker, proc in jobs:
                for _ in range(1000):
                    if (marker / "paused").exists():
                        break
                    if proc.poll() is not None:
                        raise AssertionError(proc.communicate())
                    time.sleep(.02)
                else:
                    raise TimeoutError(f"links did not overlap in {name}")
            assert files(out) == expected, f"{name} changed public files before publication"
            for index, (value, marker, proc) in enumerate(jobs):
                if index == 0 and kill_first:
                    proc.kill()
                    proc.wait(timeout=5)
                    continue
                (marker / "continue").touch()
                report, err = proc.communicate(timeout=30)
                assert proc.returncode == 0, err
                checked(report, out, value)
                expected.update(controls[value])
                assert files(out) == expected, f"mixed publication in {name}"
                events.append([name, value])
        finally:
            for _, marker, proc in jobs:
                (marker / "continue").touch()
                proc.communicate(timeout=30)
        # The killed compiler captured the linker's pipes itself. Waiting
        # on that compiler cannot establish that its child finished writing.
        for _ in range(500):
            if all((m / "finished").exists() for _, m, _ in jobs):
                break
            time.sleep(.02)
        else:
            raise TimeoutError(f"child still active in {name}")
        assert files(out) == expected, f"late writer changed public files in {name}"
        assert not list((out / ".slime-native").glob("build-*"))

    race("native first", [("native", 41), ("web", 29)])
    observe(41, 29)
    race("web first", [("web", 53), ("native", 41)])
    observe(41, 53)
    # Hold the same lock used by the C++ host. Two web builds with
    # different public APIs must both finish their private work under it.
    work = out / ".slime-native"
    contenders = (13, 29)
    assert controls[13]["engine.d.ts"] != controls[29]["engine.d.ts"]
    with (work / "writer.lock").open("rb") as writer:
        fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
        procs = [sp.Popen(command("web", value, out), stdout=sp.PIPE, stderr=sp.PIPE)
                 for value in contenders]
        try:
            for _ in range(1000):
                assert all(proc.poll() is None for proc in procs), "published under external lock"
                private = [files(p) for p in work.glob("build-*/files")]
                if all(controls[value] in private for value in contenders):
                    break
                time.sleep(.02)
            else:
                raise TimeoutError("builds did not finish private work under lock")
            assert files(out) == expected
        finally:
            fcntl.flock(writer, fcntl.LOCK_UN)
            reports = [proc.communicate(timeout=30) for proc in procs]
    for value, proc, (report, err) in zip(contenders, procs, reports):
        assert proc.returncode == 0, err
        checked(report, out, value)
    winners = [value for value in contenders if files(out) == expected | controls[value]]
    assert len(winners) == 1, "outputs from different builds were mixed"
    expected.update(controls[winners[0]])
    observe(41, winners[0])
    assert not list(work.glob("build-*"))

    race("two web writers", [("web", 13), ("web", 29)])
    observe(41, 29)
    race("killed web driver", [("web", 13), ("web", 53)], kill_first=True)
    observe(41, 53)
    return dict(events=events, lock_contention=True, wasm=digest(expected["engine.wasm"]), late_writer_isolated=True)


with tempfile.TemporaryDirectory(prefix="slime-parallel-") as tmp:
    print(json.dumps(dict(compiler=digest(compiler.read_bytes()), harness=digest(Path(__file__).read_bytes()),
                          **exercise(Path(tmp)))))
