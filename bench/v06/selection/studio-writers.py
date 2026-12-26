"""Race real Studio shader builds against a native archive in one output tree."""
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

STEM = "slime_studio_core"
STUDIO = Path(__file__).resolve().parents[3] / "apps/slime_studio/core"
WRAPPER = """#!/usr/bin/env python3
from pathlib import Path
import os, subprocess, sys, time
subprocess.run([os.environ["REAL_AR"], *sys.argv[1:]], check=True)
barrier = Path(os.environ["BARRIER"])
if (barrier / "hold").exists():
    archive = Path(sys.argv[2])
    data = archive.read_bytes()
    output = archive.open("wb")
    output.write(b"partial")
    output.flush()
    (barrier / "ready").touch()
    for _ in range(3000):
        if (barrier / "resume").exists():
            output.seek(0)
            output.write(data)
            output.close()
            (barrier / "done").touch()
            break
        time.sleep(.02)
    else:
        sys.exit(78)
"""


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def snapshot(folder):
    return {p.name: sha(p) for p in folder.iterdir() if p.is_file()}


def wait_for(process, condition):
    for _ in range(2000):
        if condition():
            return
        if process.poll() is not None:
            raise AssertionError(process.communicate())
        time.sleep(.02)
    raise TimeoutError(process.args)


def exercise(compiler, root):
    out = root / "shared"
    work = out / ".slime-native"
    tools = root / "tools"
    tools.mkdir()
    (tools / "ar").write_text(WRAPPER)
    (tools / "ar").chmod(0o755)
    env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"],
               REAL_AR=shutil.which("ar"), SLIME_CACHE_DIR=str(root / "cache"))
    for key in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"):
        env.pop(key, None)
    controls = {}
    expected = {}
    events = []
    samples = []
    parity = Path(__file__).resolve().parents[1] / "studio-parity.mjs"

    def command(target, value, dest, reuse):
        return [compiler, "build", root / str(value), "--lib", "--release", "--offline",
                "--target", target, "--emit-llvm", "--emit-shaders", "--json", "-o", dest,
                *(["--reuse"] if reuse else [])]

    def check(report, value):
        result = json.loads(report)
        assert result["ok"]
        paths = {Path(p) for p in result["artifacts"]}
        assert {p.name for p in paths if p.parent == out} == set(controls[value])
        assert all(p.parent == out or p == root / str(value) / "slime.lock" for p in paths)
        return result

    def probe(target, value):
        if target == "native":
            client = root / "customer"
            sp.run(["cc", "-Werror", "-I", out, "-x", "c", "-", "-x", "none",
                    out / f"lib{STEM}.a", "-lm", "-o", client],
                   input=f'#include "{STEM}.h"\nint main(void){{return revision();}}\n',
                   text=True, check=True, timeout=30)
            assert sp.run([client], timeout=5).returncode == value
        else:
            js = """const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
                    console.log(new WebAssembly.Instance(m).exports.revision());"""
            assert int(sp.check_output(["node", "-e", js, out / f"{STEM}.wasm"], timeout=10)) == value

    def verify(target, value):
        expected.update(controls[value])
        actual = snapshot(out)
        assert actual == expected, [k for k in actual.keys() | expected.keys() if actual.get(k) != expected.get(k)]
        probe(target, value)

    def build(target, value, decision):
        data = check(sp.check_output(command(target, value, out, True), env=env, timeout=60), value)
        assert data["native_reuse" if target == "native" else "wasm_reuse"] == decision
        verify(target, value)
        events.append([target, value, decision])

    cases = [("native", 11), ("web", 23), ("native", 37), ("web-worklet", 41),
             ("native", 53), ("web", 67), ("native", 79)]
    for target, value in cases:
        package = root / str(value)
        shutil.copytree(STUDIO, package)
        source = package / "src/main.slime"
        text = source.read_text()
        assert text.count("cfg.energy * 0.8") == 1
        text = text.replace("cfg.energy * 0.8", f"cfg.energy * 0.{value}")
        source.write_text(text + '\n@no_alloc\n@export("revision")\n' + f"pub fn revision() -> i32 {{ {value} }}\n")
        os.utime(source, (1700000000, 1700000000))
        dest = package / "fresh"
        env["BARRIER"] = str(package)
        sp.check_output(command(target, value, dest, False), env=env, timeout=60)
        controls[value] = snapshot(dest)
    for ext in ("wgsl", "msl", "hlsl", "spv", "ll"):
        assert len({files[f"{STEM}.{ext}"] for files in controls.values()}) == len(cases), ext

    def race(native, target, web, previous):
        kill = previous is not None
        barrier = root / str(native)
        env["BARRIER"] = str(barrier)
        (barrier / "hold").touch()
        first = sp.Popen(command("native", native, out, True), env=env, stdout=sp.PIPE, stderr=sp.PIPE)
        second = None
        try:
            wait_for(first, (barrier / "ready").exists)
            second = sp.Popen(command(target, web, out, True), env=env, stdout=sp.PIPE, stderr=sp.PIPE)
            # The private backend record travels with the staged web build.
            # It must never appear in the public directory.
            def staged():
                for folder in work.glob("build-*/files"):
                    files = snapshot(folder)
                    if files.pop(STEM + ".wasm-reuse", None) and files == controls[web]:
                        return True
                return False

            wait_for(second, staged)
            assert snapshot(out) == expected
            with (work / "writer.lock").open("rb") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass
                else:
                    raise AssertionError("archive did not hold publication lock")
            if kill:
                first.kill()
                assert first.wait(timeout=10) == -9
            else:
                (barrier / "resume").touch()
                report, err = first.communicate(timeout=60)
                assert first.returncode == 0, err
                assert check(report, native)["native_reuse"] == "miss"
                expected.update(controls[native])
            report, err = second.communicate(timeout=60)
            assert second.returncode == 0, err
            assert check(report, web)["wasm_reuse"] == "miss"
            verify(target, web)
            (barrier / "resume").touch()
            wait_for_child = barrier / "done"
            for _ in range(500):
                if wait_for_child.exists():
                    break
                time.sleep(.02)
            assert wait_for_child.exists() and snapshot(out) == expected
            assert not list(work.glob("build-*"))
            probe("native", previous if kill else native)
            events.append(["killed" if kill else "published", native, target, web])
        finally:
            (barrier / "resume").touch()
            for proc in (first, second):
                if proc:
                    proc.communicate(timeout=60)
        build(target, web, "hit")
        # The shared shader and LLVM outputs were replaced by the web build.
        build("native", native, "miss")
        build("native", native, "hit")
        probe(target, web)
        if target == "web":
            result = json.loads(sp.check_output(["node", parity, root / str(web) / "fresh", out],
                                                timeout=60))
            assert result["samples"] == 229376
            samples.append(result["samples"])

    env["BARRIER"] = str(root / "11")
    build("native", 11, "miss")
    race(37, "web", 23, None)
    race(53, "web-worklet", 41, None)
    race(79, "web", 67, 53)
    return dict(events=events, samples=samples, parity=sha(parity), products={value: len(files) for value, files in controls.items()},
                shaders={v: files[STEM + ".spv"] for v, files in controls.items()})


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions must be enabled")
    binary = Path(sys.argv[1]).resolve()
    identity = sha(binary)
    result = exercise(binary, Path(tempfile.mkdtemp(prefix="slime-studio-race-")).resolve())
    assert sha(binary) == identity
    print(json.dumps(dict(compiler=identity, harness=sha(Path(__file__)),
                          studio=sha(STUDIO / "src/main.slime"), **result)))
