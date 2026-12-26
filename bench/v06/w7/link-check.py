"""Verify skipped links, changing linker search results and damaged outputs."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess as sp
import sys
import tempfile

tools = Path(__file__).resolve().parents[3] / "tools"
compiler = Path(sys.argv[1]).resolve()


def exercise(root):
    out = root / "out"
    exe = out / "lens"
    record = out / ".slime-native/lens.link"
    src = root / "lens_core.slime"
    cli = root / "apps/lens/native/cli.cpp"
    cli.parent.mkdir(parents=True)
    cli.write_text('''#include "lens_core.h"
extern "C" int extra(void);
int main() { return value() + extra(); }
''')
    first, second = root / "first", root / "second"
    second.mkdir()
    calls = root / "calls"
    calls.touch()
    driver = root / "driver"
    driver.write_text(f'''#!/bin/sh
case "$*" in
  *liblens_core.a*)
    case " $* " in
      *" -### "*) ;;
      *) echo link >> "{calls}" ;;
    esac
    set -- "$@" "-L{first}" "-L{second}" -lslime_extra
    ;;
esac
exec {shlex.quote(shutil.which("c++"))} "$@"
''')
    driver.chmod(0o755)
    env = dict(os.environ, CXX=str(driver))

    def addon(folder, n):
        obj = root / "extra.o"
        sp.run(["cc", "-x", "c", "-c", "-", "-o", obj], check=True,
               input=f"int extra(void) {{ return {n}; }}".encode())
        path = folder / "libslime_extra.a"
        sp.run(["ar", "rcs", path, obj], check=True)
        return path

    def library(n):
        src.write_text(f"pub fn value() -> i32 {{ {n} }}")
        sp.run([compiler, "build", src, "--lib", "--release", "--target", "native", "-o", out],
               cwd=root, check=True, stdout=sp.DEVNULL)

    checks = []

    def run(label, status, answer, object_hit=True):
        before = calls.stat().st_size
        initial = exe.stat().st_mtime_ns if exe.exists() else None
        result = sp.run([sys.executable, "-B", tools / "native_host.py", "lens", out, "--reuse-link"],
                        cwd=root, capture_output=True, env=env, timeout=60)
        assert result.returncode == 0, result.stderr
        info = json.loads(result.stdout)
        assert info["link_reuse"] == status and info["reused"] == object_hit, (label, info)
        assert calls.read_text()[before:] == ("" if status == "hit" else "link\n"), label
        if status == "hit":
            assert initial == exe.stat().st_mtime_ns
        assert sp.run([exe], timeout=10).returncode == answer, label
        checks.append(label)

    library(7)
    addon(second, 3)
    run("cold", "miss", 10, False)
    run("unchanged", "hit", 10)
    first.mkdir()
    shadow = addon(first, 4)
    run("new search directory", "miss", 11)
    shadow.unlink()
    run("empty search directory", "miss", 10)
    shadow = addon(first, 5)
    run("new earlier candidate", "miss", 12)
    run("earlier candidate stable", "hit", 12)
    stamp = shadow.stat()
    addon(first, 8)
    os.utime(shadow, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    run("same timestamp library edit", "miss", 15)
    shadow.unlink()
    run("removed shadow", "miss", 10)
    library(11)
    run("new Slime archive", "miss", 14)
    run("repeated new archive", "hit", 14)
    pristine = exe.read_bytes()
    exe.write_bytes(pristine[:-1] + bytes([pristine[-1] ^ 1]))
    run("damaged executable", "miss", 14)
    assert exe.read_bytes() == pristine
    exe.chmod(0o644)
    run("lost execute permission", "miss", 14)
    exe.unlink()
    run("missing executable", "miss", 14)
    record.write_bytes(record.read_bytes()[:-1])
    run("torn record", "miss", 14)
    cli.write_text(cli.read_text().replace("value() +", "2 * value() +"))
    run("consumer edit", "miss", 25, False)
    run("consumer stable", "hit", 25)
    print(json.dumps(dict(checks=checks, links=len(calls.read_text().splitlines()),
                          compiler=hashlib.sha256(compiler.read_bytes()).hexdigest(),
                          driver=hashlib.sha256((tools / "native_link.py").read_bytes()).hexdigest())))


with tempfile.TemporaryDirectory(prefix="slime-link-") as tmp:
    exercise(Path(tmp))
