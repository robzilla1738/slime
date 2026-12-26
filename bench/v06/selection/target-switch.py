"""Switch actual consumers and targets in one output tree, including shared LLVM output."""
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

compiler = Path(sys.argv[1]).resolve()


def exercise(root):
    src = root / "engine.slime"
    out = root / "out"
    exe = out / "engine"
    wasm = out / "engine.wasm"
    ir = out / "engine.ll"
    events = []
    env = os.environ.copy()
    for name in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"):
        env.pop(name, None)

    def edit(value):
        src.write_text(f"pub fn value() -> i32 {{ {value} }}\nfn main() -> i32 {{ value() }}\n")

    def build(target, *flags):
        args = [compiler, "build", src, "--target", target, "--release", "--json",
                "--offline", "-o", out, *flags]
        data = json.loads(sp.check_output(args, env=env, timeout=60))
        assert data["ok"] and all(Path(p).exists() for p in data["artifacts"])
        return data

    def library(target, expected, value):
        info = build(target, "--lib", "--emit-llvm", "--reuse")
        assert info["native_reuse"] == expected, info
        client = root / "client"
        sp.run(["cc", "-Werror", "-I", out, "-x", "c", "-", "-x", "none",
                out / "libengine.a", "-lm", "-o", client],
               input='#include "engine.h"\nint main(void){return value();}\n',
               text=True, check=True, timeout=30)
        assert sp.run([client], timeout=5).returncode == value
        events.append([target + " library", expected, value])

    def web(value):
        build("web", "--lib", "--emit-llvm")
        code = """const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
                  console.log(new WebAssembly.Instance(m).exports.value());"""
        assert int(sp.check_output(["node", "-e", code, wasm], timeout=10)) == value
        events.append(["web", value])
        return wasm.read_bytes()

    def executable(value):
        build("native", "--emit-llvm")
        assert int(sp.check_output([exe], timeout=5)) == value
        events.append(["native executable", value])
        return exe.read_bytes()

    edit(19)
    library("native", "miss", 19)
    library("native", "hit", 19)
    native_ir = ir.read_bytes()
    first = web(19)
    assert ir.read_bytes() != native_ir
    library("native", "miss", 19)
    assert ir.read_bytes() == native_ir and wasm.read_bytes() == first
    library("native", "hit", 19)
    old = executable(19)
    assert ir.read_bytes() != native_ir
    library("native", "miss", 19)
    assert ir.read_bytes() == native_ir and exe.read_bytes() == old
    stamp = src.stat()
    edit(43)
    os.utime(src, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    second = web(43)
    assert second != first and exe.read_bytes() == old
    library("c", "miss", 43)
    library("c", "hit", 43)
    library("native", "miss", 43)
    new = executable(43)
    assert new != old and wasm.read_bytes() == second
    library("native", "miss", 43)
    library("native", "hit", 43)
    assert exe.read_bytes() == new and wasm.read_bytes() == second
    return dict(events=events, wasm=[hashlib.sha256(data).hexdigest() for data in (first, second)])


with tempfile.TemporaryDirectory(prefix="slime-switch-") as tmp:
    print(json.dumps(dict(compiler=hashlib.sha256(compiler.read_bytes()).hexdigest(),
                          harness=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                          **exercise(Path(tmp)))))
