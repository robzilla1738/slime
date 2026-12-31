"""Verify Wasm backend reuse with real tool counts, bindings, shaders and debug maps."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess as sp
import sys
import tempfile

compiler = Path(sys.argv[1]).resolve()
source = '''@cpu_gpu
pub fn scale(x: f32, y: f32) -> f32 { x * y }
pub fn value() -> i32 {
    let data = embed("asset.bin")
    data[0usize].to_i32() + 3
}
'''


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def link_plan(*features):
    # Match backend_key's linker-only input. Clang prints the plan without
    # opening an input file or executing a compiler or linker.
    return ["--target=wasm32-unknown-unknown", "-mcpu=generic", "-nostdlib",
            "-Wl,--no-entry", *features, "-###", "-Wl,slime-link-input.o", "-o", "check.wasm"]


def exercise(root):
    calls = root / "calls"
    calls.touch()
    tools = root / "tools"
    tools.mkdir()
    env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"])
    for name in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"):
        env.pop(name, None)
    plan = sp.run(["clang", *link_plan()], capture_output=True, text=True, check=True)
    linker = Path(shlex.split(plan.stderr.splitlines()[-1])[0])
    selected = {"clang": Path(shutil.which("clang")), "wasm-ld": linker}
    for name, path in selected.items():
        executable = shlex.quote(str(path))
        flag = shlex.quote("-B" + str(tools)) if name == "clang" else ""
        tool = tools / path.name
        tool.write_text(f'''#!/bin/sh
case "{name} $*" in
  "clang {' '.join(link_plan())}"|\
  "clang {' '.join(link_plan('-msimd128'))}") echo plan ;;
  "clang -target wasm32-unknown-unknown -mcpu=generic -S -emit-llvm -x c - -o -"|\
  "clang -target wasm32-unknown-unknown -mcpu=generic -msimd128 -S -emit-llvm -x c - -o -") echo cpu ;;
  *) echo {name} ;;
esac >> "{calls}"
exec {executable} {flag} "$@"
''')
        tool.chmod(0o755)

    src = root / "kernel.slime"
    src.write_text(source)
    asset = root / "asset.bin"
    asset.write_bytes(b"A")
    out = root / "live"
    slot = out / ".slime-native/kernel.wasm-reuse"
    checks = []

    def snapshot():
        return {p.name: (digest(p), p.stat().st_mtime_ns, p.stat().st_mode)
                for p in out.iterdir() if p.is_file()}

    def build(label, expected, value, *extra, failure=False):
        flags = ["--lib", "--target", "web", "--emit-compute", "--emit-shaders",
                 "--release", "--offline", "--emit-llvm", "--json", *extra]
        args = [compiler, "build", src, *flags, "-o", out]
        if expected:
            args.append("--reuse")
        offset = calls.stat().st_size
        result = sp.run(args, cwd=root, capture_output=True, env=env, timeout=40)
        assert result.returncode == int(failure), (label, result.stderr)
        report = json.loads(result.stdout)
        assert report["ok"] != failure and report.get("wasm_reuse") == expected, (label, report)
        invoked = calls.read_text()[offset:].splitlines()
        if expected == "hit":
            assert invoked == ["cpu", "plan"], (label, invoked)
        else:
            assert "clang" in invoked and "wasm-ld" in invoked, (label, invoked)
        paths = list(map(Path, report["artifacts"]))
        assert all(p.is_file() for p in paths) and len(paths) >= 14
        if "--debug" in extra:
            debug = json.loads((out / "kernel.wasm.map").read_text())
            assert debug["x_slime_sha256"] == digest(out / "kernel.wasm")
        js = """import {readFileSync} from 'node:fs';
                import {loadKernel} from './kernel.mjs';
                const k = await loadKernel(readFileSync('kernel.wasm'));
                console.log(k.value(), k.scale(3, 4));"""
        actual = sp.check_output(["node", "--input-type=module", "-e", js], cwd=out, timeout=10)
        assert list(map(int, actual.split())) == [value, 12], label
        checks.append([label, expected, value])

    build("ordinary build", None, 68)
    control = snapshot()
    build("initial", "miss", 68)
    assert snapshot() == control
    build("repeat", "hit", 68)
    build("tighter budget", "hit", 68, "--budget-bytes", "1", failure=True)
    assert snapshot() == control
    for name in ["kernel.wasm", "kernel.wasm.sym", "kernel.mjs", "kernel.compute.mjs", "kernel.spv"]:
        path = out / name
        path.write_bytes(b"bad")
        build("repair " + name, "hit", 68)
        assert digest(path) == control[name][0]
    for label in ["truncated", "altered"]:
        data = slot.read_bytes()
        slot.write_bytes(data[:17] if label == "truncated" else data[:-1] + bytes([data[-1] ^ 1]))
        build(label + " record", "miss", 68)
    stamp = asset.stat()
    asset.write_bytes(b"B")
    os.utime(asset, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    build("embedded bytes", "miss", 69)
    stamp = src.stat()
    src.write_text(source.replace("+ 3", "+ 7"))
    os.utime(src, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    build("private body", "miss", 73)
    build("SIMD", "miss", 73, "--simd128")
    build("SIMD repeat", "hit", 73, "--simd128")
    build("debug", "miss", 73, "--debug")
    debug = snapshot()
    build("debug repeat", "hit", 73, "--debug")
    assert snapshot() == debug
    build("release", "miss", 73)
    for name in ["clang", "wasm-ld"]:
        tool = tools / selected[name].name
        tool.write_text(tool.read_text() + "# changed in place\n")
        build("replaced " + name, "miss", 73)
    env["CPATH"] = str(root)
    build("include overlay", "bypass", 73)
    del env["CPATH"]
    build("stable", "hit", 73)
    saved = snapshot()
    src.write_text("pub fn value() -> i32 { missing() }")
    invalid = sp.run([compiler, "build", src, "--lib", "--target", "web", "--release",
                      "--reuse", "-o", out], cwd=root, env=env, capture_output=True)
    assert invalid.returncode and b"missing" in invalid.stderr and snapshot() == saved
    return dict(checks=checks, invalid_source_rejected=True, wasm=digest(out / "kernel.wasm"))


with tempfile.TemporaryDirectory(prefix="slime-web-reuse-") as tmp:
    print(json.dumps(dict(compiler=digest(compiler), harness=digest(Path(__file__)),
                          **exercise(Path(tmp)))))
