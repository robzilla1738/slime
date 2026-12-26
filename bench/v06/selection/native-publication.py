"""Exercise the actual compiler, external tools, writer death, and C ABI."""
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
trig = "pub fn scalar(x: f32) -> f32 { x.sin() + x.cos() }"
integer = "pub fn scalar(x: i32) -> i32 { x + 7 }"
receipt = "engine.slime-native.json"
archive = "libengine.a"
obj = "libengine.o"
header = "engine.h"


def wait_for(path):
    for _ in range(500):
        if path.exists():
            return
        time.sleep(0.02)
    raise TimeoutError(path)


def snapshot(out):
    return {p.name: p.read_bytes() for p in out.iterdir() if p.is_file()}


def check_archive_metadata(data):
    # Check every member, including the symbol table hidden by ar t.
    assert data.startswith(b"!<arch>\n")
    pos = 8
    while pos < len(data):
        member = data[pos:pos+60]
        assert member[58:] == b"`\n", member
        # GNU ar's special long filename table leaves these fields blank.
        for field in (member[16:28], member[28:34], member[34:40]):
            assert field.strip() in (b"0", b""), member
        size = int(member[48:58])
        assert size >= 0
        pos += 60 + size + size % 2
    assert pos == len(data)


def verify(out, source):
    files = snapshot(out)
    data = json.loads(files[receipt])
    assert data["schema_version"] == 1
    entries = data["artifacts"]
    assert len(entries) == len(files) - 1
    assert {a["name"] for a in entries} == files.keys() - {receipt}
    for entry in entries:
        blob = files[entry["name"]]
        assert entry["bytes"] == len(blob)
        assert entry["sha256"] == hashlib.sha256(blob).hexdigest()
    check_archive_metadata(files[archive])
    members = sp.check_output(["ar", "t", out / archive], text=True).splitlines()
    objects = sorted(n for n in members if n.endswith(".o"))
    expected = [obj]
    if source == trig:
        expected += ["slime_math_bf.o", "slime_math_f32.o"]
    assert objects == expected, objects
    if source is None:
        assert header not in files
        return
    typename, answer = ("float", 1) if source == trig else ("int32_t", 7)
    program = f'''#include "engine.h"
static {typename} (*fn)({typename}) = scalar;
int main(void) {{ return fn(0) != {answer}; }}
'''
    exe = out.parent / "client"
    sp.run(["cc", "-std=c11", "-Werror", "-I", out, "-x", "c", "-", "-x", "none",
            out / archive, "-lm", "-o", exe], text=True, input=program, check=True)
    sp.run([exe], check=True)


def exercise(root):
    out = root / "live"
    tools = root / "tools"
    tools.mkdir()
    for tool in ("clang", "ar"):
        wrapper = tools / tool
        wrapper.write_text(f'''#!/bin/sh
if [ "$FAIL" = "{tool}" ]; then
    case "$1" in
        rcs|rcsD) dest=$2 ;;
        *) for arg in "$@"; do dest=$arg; done ;;
    esac
    case "$dest" in
        *libengine.a|*libengine.o)
            printf partial > "$dest" || exit 70
            exec >/dev/null 2>&1
            echo invoked > "{root}/invoked"
            if [ "$PAUSE" = yes ]; then
                i=0
                while [ ! -f "{root}/resume" ] && [ $i -lt 500 ]; do
                    sleep .02
                    i=$((i+1))
                done
                printf late > "$dest"
                echo done > "{root}/done"
            fi
            exit 67 ;;
    esac
fi
exec "{shutil.which(tool)}" "$@"
''')
        wrapper.chmod(0o755)

    def launch(source, dest=out, fail="", pause=False, target="c", folder=root, package=False):
        path = folder / ("lib.slime" if package else "engine.slime")
        path.write_text(source)
        args = [compiler, "build", folder if package else path, "--target", target,
                "--lib", "--release", "--out", dest, "--json"]
        if package:
            args.append("--emit-iface")
        env = dict(os.environ, FAIL=fail, PAUSE="yes" if pause else "no",
                   PATH=str(tools) + os.pathsep + os.environ["PATH"])
        return sp.Popen(args, env=env, stdout=sp.PIPE, stderr=sp.PIPE, text=True)

    def finish(proc, ok=True):
        stdout, stderr = proc.communicate(timeout=40)
        assert (proc.returncode == 0) == ok, (stdout, stderr)
        if ok:
            assert ".slime-native/" not in stdout
            paths = list(map(Path, json.loads(stdout)["artifacts"]))
            assert Path(json.loads(stdout)["size"]["artifact"]) in paths
            assert all(p.is_file() for p in paths)
            assert any(p.name == receipt for p in paths)

    finish(launch(trig))
    verify(out, trig)
    original = snapshot(out)
    other_out = root / "cold"
    finish(launch(trig, other_out))
    assert snapshot(other_out) == original
    for tool in ("clang", "ar"):
        finish(launch(integer, fail=tool), False)
        (root / "invoked").unlink()
        assert original == snapshot(out)
        verify(out, trig)

    proc = launch(integer, fail="ar", pause=True)
    wait_for(root / "invoked")
    proc.kill()
    proc.wait(timeout=5)
    assert original == snapshot(out)
    try:
        finish(launch(integer, target="native"))
    finally:
        (root / "resume").touch()
    wait_for(root / "done")
    proc.communicate(timeout=5)
    verify(out, integer)
    assert not list((out / ".slime-native").glob("build-*"))
    latest = snapshot(out)

    # Recreate every durable prefix of a real publication, then fail the
    # following compilation. Only journal recovery can produce the new set.
    for step in range(8):
        dest = root / f"interrupted-{step}"
        journal = dest / ".slime-native" / "pending"
        journal.mkdir(parents=True)
        for name, data in original.items():
            (dest / name).write_bytes(data)
        for name, data in latest.items():
            (journal / name).write_bytes(data)
        for name in [receipt, archive, obj][:step]:
            (dest / name).unlink()
        for name in [header, obj, archive, receipt][:max(0, step - 3)]:
            (journal / name).replace(dest / name)
        finish(launch(integer, dest, fail="clang"), False)
        assert not journal.exists() and snapshot(dest) == latest, step
        verify(dest, integer)

    corrupt = root / "corrupt"
    journal = corrupt / ".slime-native" / "pending"
    journal.mkdir(parents=True)
    for name, data in original.items():
        (corrupt / name).write_bytes(data)
    for name, data in latest.items():
        (journal / name).write_bytes(data)
    (journal / archive).write_bytes(b"truncated")
    finish(launch(integer, corrupt), False)
    assert snapshot(corrupt) == original and journal.exists()

    other = root / "other"
    other.mkdir()
    writers = [launch(trig, folder=other), launch(integer)]
    for writer in writers:
        finish(writer)
    verify(out, integer if b"int32_t scalar" in (out / header).read_bytes() else trig)
    finish(launch("fn private_value(x: i32) -> i32 { x + 1 }"))
    verify(out, None)
    (out / header).write_text("/* maintained by application */")
    finish(launch("fn private_value(x: i32) -> i32 { x + 2 }"))
    assert (out / header).read_text() == "/* maintained by application */"
    assert header not in {a["name"] for a in json.loads((out / receipt).read_bytes())["artifacts"]}

    package = root / "engine"
    package.mkdir()
    (package / "slime.toml").write_text('[package]\nname = "engine"\nversion = "1.0.0"\n')
    pkg_out = root / "pkg-out"
    finish(launch(integer, pkg_out, folder=package, package=True))
    verify(pkg_out, integer)
    lock = package / "slime.lock"
    prior = lock.read_bytes(), snapshot(pkg_out)
    finish(launch(trig, pkg_out, fail="ar", folder=package, package=True), False)
    assert prior == (lock.read_bytes(), snapshot(pkg_out))
    lock.chmod(0o444)
    try:
        finish(launch(trig, pkg_out, folder=package, package=True), False)
        assert prior == (lock.read_bytes(), snapshot(pkg_out))
    finally:
        lock.chmod(0o644)
    finish(launch(trig, pkg_out, folder=package, package=True))
    assert lock.read_bytes() != prior[0]
    verify(pkg_out, trig)
    return {"driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "compiler_sha256": hashlib.sha256(compiler.read_bytes()).hexdigest(),
            "math_archive_bytes": len(original[archive]), "integer_archive_bytes": len(latest[archive]),
            "journal_prefixes": 8, "archive_reproduced": True, "ok": True}


with tempfile.TemporaryDirectory(prefix="slime-native-") as scratch:
    print(json.dumps(exercise(Path(scratch))))
