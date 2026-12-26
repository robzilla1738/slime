"""Interrupt a real native build while its child retains a writable output."""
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

# The wrapper completes a real link, then simulates an unfinished write on
# the same inode. Even after cleanup, an orphan can still write through its fd.
wrapper = r'''#!/usr/bin/env python3
import os
from pathlib import Path
import subprocess as sp
import sys
import time

args = sys.argv[1:]
sp.run([os.environ["REAL_CLANG"], *args], check=True)
dest = Path(args[args.index("-o") + 1])
if dest.name == "example":
    marker = Path(os.environ["MARKERS"])
    data = dest.read_bytes()
    with dest.open("wb") as f:
        f.write(b"partial")
        f.flush()
        if os.environ["INTERRUPT"] == "fail":
            sys.exit(77)
        (marker / "paused").touch()
        for _ in range(1500):
            if (marker / "continue").exists():
                break
            time.sleep(.02)
        else:
            sys.exit(78)
        f.seek(0)
        f.write(data)
    (marker / "finished").touch()
'''


def wait(path):
    for _ in range(500):
        if path.exists():
            return
        time.sleep(.02)
    raise TimeoutError(path)


def exercise(root, debug):
    root.mkdir()
    out = root / "live output"
    src = root / "example.slime"
    binary = out / "example"
    tool = root / "clang"
    tool.write_text(wrapper)
    tool.chmod(0o755)
    args = [compiler, "build", src, "--target", "native", "--release", "--emit-llvm", "--json", "-o", out]
    if debug:
        args.append("--debug")

    def edit(number):
        src.write_text(f"fn main() -> i32 {{ {number} }}\n")

    def snapshot():
        return {p.relative_to(out): (p.read_bytes(), p.stat().st_mtime_ns)
                for p in out.rglob("*") if p.is_file() and ".slime-native" not in p.parts}

    def observe(number):
        result = sp.run([binary], capture_output=True, timeout=5, check=True)
        assert result.stdout.strip() == str(number).encode(), result

    def build(number):
        edit(number)
        report = json.loads(sp.check_output(args, timeout=30))
        assert report["ok"] and report["size"]["artifact"] == str(binary)
        assert report["raw_bytes"] == binary.stat().st_size
        paths = set(map(Path, report["artifacts"]))
        expected = {binary, binary.with_suffix(".ll")}
        if debug:
            shim = binary.with_suffix(".shim.c")
            symbols = binary.with_suffix(".dSYM" if sys.platform == "darwin" else ".debug")
            expected.update([shim, symbols])
            lines = sp.check_output(["llvm-dwarfdump", "--debug-line", symbols])
            assert b"example.shim.c" in lines and b"example.slime" in lines
            count = sum(len(data) for name, (data, _) in snapshot().items()
                        if (out / name) == shim or (out / name).is_relative_to(symbols))
            assert report["debug_bytes"] == count
        assert paths == expected and all(p.exists() for p in paths)
        assert all(b".slime-native/" not in data for data, _ in snapshot().values())
        observe(number)
        return snapshot()

    before = build(17)
    edit(29)
    env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ["PATH"],
               REAL_CLANG=clang, MARKERS=str(root), INTERRUPT="fail")
    failed = sp.run(args, env=env, capture_output=True, timeout=30)
    assert failed.returncode and b"clang native build failed" in failed.stderr, failed
    assert snapshot() == before
    observe(17)
    env["INTERRUPT"] = "pause"
    proc = sp.Popen(args, env=env, stdout=sp.PIPE, stderr=sp.PIPE)
    try:
        wait(root / "paused")
        assert snapshot() == before
        observe(17)
        proc.kill()
        proc.wait(timeout=5)
        assert snapshot() == before
        after = build(41)
    finally:
        (root / "continue").touch()
        proc.communicate(timeout=15)
    wait(root / "finished")
    assert snapshot() == after
    observe(41)
    assert not list((out / ".slime-native").glob("build-*"))
    return dict(debug=debug, failed_link_preserved=True, interrupted_link_preserved=True,
                late_writer_isolated=True, final_value=41, files=len(after))


with tempfile.TemporaryDirectory(prefix="slime-executable-") as tmp:
    results = [exercise(Path(tmp) / name, debug) for name, debug in [("release", False), ("debug", True)]]
    print(json.dumps(dict(compiler=hashlib.sha256(compiler.read_bytes()).hexdigest(),
                          harness=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(), results=results)))
