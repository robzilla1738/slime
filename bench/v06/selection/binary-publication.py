"""Replay every installation prefix of real release-compiler journals."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess as sp
import sys
import tempfile

compiler = Path(sys.argv[1]).resolve()
host = Path(__file__).resolve().parents[3] / "tools/native_host.py"
private = ".slime-native"
journal = Path(private) / "binary-pending"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def identity(path):
    return f"{stat.S_IMODE(path.stat().st_mode)}:{sha(path.read_bytes())}"


def public(root):
    return {p.relative_to(root).as_posix(): identity(p) for p in root.rglob("*")
            if private not in p.relative_to(root).parts and p.is_file()}


def observe(root, web, value):
    if web:
        js = """import {readFileSync} from 'node:fs';
                import {loadEngine} from './engine.mjs';
                const api = await loadEngine(readFileSync('engine.wasm'));
                console.log(api.value(), api['revision_' + process.argv[1]]());"""
        result = sp.check_output(["node", "--input-type=module", "-e", js, str(value)], cwd=root, timeout=10)
        assert list(map(int, result.split())) == [value, value], result
    else:
        assert int(sp.check_output([root / "engine"], timeout=5)) == value


def exercise(root, web):
    root.mkdir()
    src = root / "engine.slime"
    out = root / "output folder"
    args = [compiler, "build", src, "--release", "--debug", "--emit-llvm", "--json", "-o", out]
    args += ["--lib", "--target", "web"] if web else ["--target", "native"]

    def edit(value):
        src.write_text(f"pub fn value() -> i32 {{ {value} }}\n"
                       f"pub fn revision_{value}() -> i32 {{ value() }}\n"
                       "fn main() -> i32 { value() }\n")

    edit(13)
    sp.run(args, stdout=sp.DEVNULL, check=True, timeout=60)
    bundle = out / "engine.dSYM"
    if bundle.exists():
        (bundle / "user-note").write_bytes(b"preserve")
    before = public(out)
    observe(out, web, 13)

    # Deny the first rename into the public directory. The compiler can
    # still populate its private tree and commit the real installation plan.
    edit(29)
    out.chmod(0o555)
    try:
        failed = sp.run(args, capture_output=True, timeout=60)
        assert failed.returncode and b"cannot publish binary" in failed.stderr, failed
    finally:
        out.chmod(0o755)
    assert public(out) == before
    pending = out / journal
    seal, body = (pending / "plan-v1").read_bytes().split(b"\n", 1)
    assert seal.decode() == sha(body)
    plan = json.loads(body)
    assert plan[-1][0] == ("engine.wasm" if web else "engine")
    expected = before.copy()
    for index, (name, old, new) in enumerate(plan):
        assert old == before.get(name, "-")
        assert new == identity(pending / str(index))
        expected[name] = new
    assert expected != before
    assert len(plan) >= (8 if web else 4)
    blocked = sp.run([sys.executable, "-B", host, "lens", out], capture_output=True, timeout=10)
    assert blocked.returncode and b"unfinished publication" in blocked.stderr

    # Recovery must finish before the next library compilation. Deliberately
    # fail that compilation so it cannot supply any of the checked files.
    probe = root / "probe.slime"
    probe.write_text("pub fn probe() -> i32 { 99 }")
    tool = root / "clang"
    tool.write_text("#!/bin/sh\necho expected-clang-failure >&2\nexit 71\n")
    tool.chmod(0o755)
    env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ["PATH"])

    def recover(dest, valid):
        state = public(dest)
        result = sp.run([compiler, "build", probe, "--target", "native", "--lib", "-o", dest],
                        env=env, capture_output=True, timeout=30)
        assert result.returncode, result
        if valid:
            assert b"expected-clang-failure" in result.stderr, result.stderr
            assert not (dest / journal).exists() and public(dest) == expected
            observe(dest, web, 29)
        else:
            assert b"cannot stage build output" in result.stderr, result.stderr
            assert (dest / journal).is_dir() and public(dest) == state

    def prefix(label, count):
        dest = root / label
        shutil.copytree(out, dest)
        for i, (name, _, _) in enumerate(plan[:count]):
            (dest / journal / str(i)).replace(dest / name)
        return dest

    for index in range(len(plan) + 1):
        recover(prefix(f"step-{index}", index), True)
    empty = prefix("empty", len(plan))
    (empty / journal / "plan-v1").unlink()
    recover(empty, True)

    cases = ["installed bytes", "pending bytes", "destination edit", "mode", "seal", "extra", "missing"]
    for case in cases:
        dest = prefix(case, 1)
        folder = dest / journal
        last = folder / str(len(plan) - 1)
        if case == "installed bytes":
            (dest / plan[0][0]).write_bytes(b"changed")
        elif case == "pending bytes":
            last.write_bytes(b"changed")
        elif case == "destination edit":
            (dest / plan[-1][0]).write_bytes(b"externally changed")
        elif case == "mode":
            last.chmod(last.stat().st_mode ^ 0o100)
        elif case == "seal":
            (folder / "plan-v1").write_bytes(b"bad\n" + body)
        elif case == "extra":
            (folder / "extra").touch()
        elif case == "missing":
            last.unlink()
        recover(dest, False)
    return dict(files=len(plan), recovered=len(plan) + 2, rejected=cases,
                value=29, binary=expected[plan[-1][0]].split(":")[1])


with tempfile.TemporaryDirectory(prefix="slime-install-") as tmp:
    print(json.dumps(dict(compiler=sha(compiler.read_bytes()), harness=sha(Path(__file__).read_bytes()),
                          host=sha(host.read_bytes()), native=exercise(Path(tmp) / "native", False),
                          web=exercise(Path(tmp) / "web", True))))
