"""Check persistent object invalidation and interrupted executable publication."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess as sp
import sys
import tempfile
import time

driver = Path(__file__).resolve().parents[3] / "tools/native_host.py"
compiler = Path(sys.argv[1]).resolve()


def check(root):
    out = root / "out"
    src = root / "lens_core.slime"
    cli = root / "apps/lens/native/cli.cpp"
    cli.parent.mkdir(parents=True)
    cli.write_text('#include "lens_core.h"\n#include "offset.h"\nint main() { return calculate(2) + OFFSET; }\n')
    offset = cli.with_name("offset.h")
    offset.write_text("#define OFFSET 1\n")
    exe = out / "lens"
    slot = out / ".slime-native/clients/lens.slot"
    wrapper = root / "cpp"
    wrapper.write_text(f"""#!/bin/sh
if [ -f "{root}/barrier" ]; then
    case " $* " in
        *" -### "*) phase=plan; peer=preprocess ;;
        *" -E "*) phase=preprocess; peer=plan ;;
        *) phase= ;;
    esac
    if [ -n "$phase" ]; then
        touch "{root}/$phase"
        i=0
        while [ ! -f "{root}/$peer" ]; do
            i=$((i+1))
            [ $i -lt 300 ] || exit 80
            sleep .02
        done
        if [ -f "{root}/fail-$phase" ]; then exit 81; fi
    fi
fi
case " $* " in
    *" -### "*) exec {shlex.quote(shutil.which("c++"))} "$@" ;;
esac
case "$*" in
  *liblens_core.a*)
    if [ -f "{root}/pause" ]; then
      for dest in "$@"; do :; done
      printf partial > "$dest"
      touch "{root}/paused"
      i=0
      while [ ! -f "{root}/continue" ] && [ $i -lt 300 ]; do
        sleep .02
        i=$((i+1))
      done
    fi ;;
esac
exec {shlex.quote(shutil.which("c++"))} "$@"
""")
    wrapper.chmod(0o755)
    env = dict(os.environ, CXX=str(wrapper))
    args = [sys.executable, "-B", driver, "lens", out, *sys.argv[2:]]
    use_link = "--reuse-link" in args
    record = out / ".slime-native/lens.link"
    outcomes = []

    def library(code):
        src.write_text(code)
        sp.run([compiler, "build", src, "--release", "--lib", "--target", "native", "-o", out],
               check=True, stdout=sp.DEVNULL)

    def run(label, hit, expected, failure=None):
        proc = sp.run(args, cwd=root, env=env, capture_output=True, timeout=30)
        if hit is None:
            assert proc.returncode != 0, label
            if failure is not None:
                assert proc.returncode == failure, (label, proc.stderr)
        else:
            assert proc.returncode == 0, proc.stderr
            info = json.loads(proc.stdout)
            assert info["reused"] is hit, (label, info)
            if use_link:
                warm = label in ("overlap on warm hit", "unchanged", "stable after late linker")
                assert info["link_reuse"] == ("hit" if warm else "miss"), (label, info)
            assert info["archive"] == hashlib.sha256((out / "liblens_core.a").read_bytes()).hexdigest()
        assert sp.run([exe], timeout=5).returncode == expected, label
        outcomes.append(label)

    library("pub fn calculate(x: i32) -> i32 { x + 2 }")
    run("cold", False, 5)
    # Neither compiler process can leave the barrier before the other starts.
    barrier = root / "barrier"
    barrier.touch()
    run("overlap on warm hit", True, 5)
    assert (root / "plan").exists() and (root / "preprocess").exists()
    saved_pair = exe.read_bytes(), slot.read_bytes()
    for phase in ("plan", "preprocess"):
        marker = root / f"fail-{phase}"
        marker.touch()
        run(f"{phase} failure on warm hit", None, 5, failure=81)
        assert saved_pair == (exe.read_bytes(), slot.read_bytes())
        marker.unlink()
    barrier.unlink()
    run("unchanged", True, 5)
    library("pub fn calculate(x: i32) -> i32 { x + 4 }")
    run("private edit", True, 7)
    saved = offset.stat()
    offset.write_text("#define OFFSET 3\n")
    os.utime(offset, ns=(saved.st_atime_ns, saved.st_mtime_ns))
    run("same length and timestamp", False, 9)
    wrapper.write_text(wrapper.read_text() + "# different driver\n")
    run("same driver path", False, 9)
    slot.write_bytes(slot.read_bytes()[:-1])
    run("truncated object", False, 9)
    slot.write_bytes(slot.read_bytes()[:64] + bytes(slot.stat().st_size - 64))
    run("wrong object", False, 9)
    previous = exe.read_bytes(), slot.read_bytes()
    for name in ("lens_core.h", "liblens_core.a"):
        path = out / name
        data = path.read_bytes()
        path.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
        run("corrupt " + name, None, 9)
        path.write_bytes(data)
    library("pub fn removed(x: i32) -> i32 { x + 4 }")
    run("removed export", None, 9)
    assert previous == (exe.read_bytes(), slot.read_bytes())
    library("pub fn calculate(x: i32) -> i32 { x + 6 }")
    if use_link:
        prior_record = record.read_bytes()
    (root / "pause").touch()
    proc = sp.Popen(args, cwd=root, env=env, stdout=sp.PIPE, stderr=sp.PIPE)
    try:
        for _ in range(500):
            if (root / "paused").exists():
                break
            assert proc.poll() is None
            time.sleep(0.02)
        assert (root / "paused").exists()
        proc.kill()
        proc.wait(timeout=5)
        (root / "pause").unlink()
        assert previous == (exe.read_bytes(), slot.read_bytes())
        if use_link:
            assert record.read_bytes() == prior_record
        run("relink after killed driver", True, 11)
        committed = exe.read_bytes()
        if use_link:
            new_record = record.read_bytes()
    finally:
        (root / "continue").touch()
        proc.communicate(timeout=15)
    assert committed == exe.read_bytes()
    if use_link:
        assert new_record == record.read_bytes()
        run("stable after late linker", True, 11)
    assert sp.run([exe], timeout=5).returncode == 11
    print(json.dumps({"checks": outcomes, "late_link_isolated": True,
                      "driver": hashlib.sha256(driver.read_bytes()).hexdigest(),
                      "compiler": hashlib.sha256(compiler.read_bytes()).hexdigest()}))


with tempfile.TemporaryDirectory(prefix="slime-host-check-") as scratch:
    check(Path(scratch))
