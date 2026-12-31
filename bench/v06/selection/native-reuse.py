"""Check local native library reuse with real tools and a separately linked C customer."""
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess as sp
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor


compiler = Path(sys.argv[1]).resolve()


def exercise(root):
    out = root / "out"
    tools = root / "tools"
    tools.mkdir()
    calls = root / "calls"
    calls.touch()
    env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"])
    for name in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "OBJC_INCLUDE_PATH"):
        env.pop(name, None)
    for tool in ["clang", "ar", "ld", "llvm-link"]:
        if not shutil.which(tool):
            continue
        wrapper = tools / tool
        wrapper.write_text(f"""#!/bin/sh
case "{tool} $*" in
  "clang -target "*" -S -emit-llvm -x c - -o -") echo probe ;;
  *) echo {tool} ;;
esac >> "{calls}"
exec {shlex.quote(shutil.which(tool))} "$@"
""")
        wrapper.chmod(0o755)

    def invoke(src, *extra, target="native", reuse=True):
        args = [compiler, "build", src, "--lib", "--target", target, "--offline",
                "--out", out, "--json", *extra]
        if reuse:
            args.append("--reuse")
        return sp.run(args, cwd=root, env=env, capture_output=True, timeout=60)

    def launch(*args, status=0, **options):
        result = invoke(*args, **options)
        assert result.returncode == status, (result.stdout, result.stderr)
        return json.loads(result.stdout)

    checks = []

    def build(label, expected, *args, basis="mir", **options):
        offset = calls.stat().st_size
        data = launch(*args, **options)
        invoked = calls.read_text()[offset:].splitlines()
        assert data.get("native_reuse") == expected, (label, data, invoked)
        if expected == "hit":
            assert data["native_reuse_basis"] == basis, (label, data)
            assert invoked == (["probe"] if basis == "llvm" else []), (label, invoked)
        else:
            assert {"clang", "ar"} <= set(invoked), (label, invoked)
        assert all(Path(path).is_file() for path in data["artifacts"])
        assert data["size"]["artifact"] in data["artifacts"]
        checks.append(label)
        return data

    def customer(want):
        program = f'#include "engine.h"\nint main(void) {{ return value() != {want}; }}\n'
        exe = root / "consumer"
        sp.run(["cc", "-std=c11", "-Werror", "-I", out, "-x", "c", "-", "-x", "none",
                out / "libengine.a", "-lm", "-o", exe], input=program, text=True, check=True)
        sp.run([exe], check=True)

    src = root / "engine.slime"
    asset = root / "asset.bin"
    asset.write_bytes(b"A")
    src.write_text('''pub fn value() -> i32 {
    let data = embed("asset.bin")
    first(data[0usize].to_i32(), 100i32)
}
fn first<T: Ord>(x: T, y: T) -> T { if x < y { x } else { y } }
''')
    flags = (src, "--release", "--emit-llvm")
    cold = build("initial", "miss", *flags)
    tracked = list(map(Path, cold["artifacts"]))
    snapshot = [(f.read_bytes(), f.stat().st_mtime_ns) for f in tracked]
    warm = build("unchanged", "hit", *flags)
    assert snapshot == [(f.read_bytes(), f.stat().st_mtime_ns) for f in tracked]
    for field in ("artifacts", "size", "target_cpu", "resolved_cpu", "target_features", "optimization"):
        assert warm[field] == cold[field], field
    assert warm["specializations"]
    for row in warm["specializations"]:
        assert not row["emission_ns"]
    for result in (cold, warm):
        for row in result["specializations"]:
            row.pop("emission_ns")
            row.pop("lowering_ns")
    assert cold["specializations"] == warm["specializations"]
    customer(65)
    assert not build("tighter budget", "hit", *flags, "--budget-bytes", "1", status=1)["ok"]
    # Moving a trap-free function changes MIR locations while preserving the
    # complete LLVM text (including trap report line numbers in `value()`), so
    # only the CPU probe should run. An immediate repeat must take the earlier
    # MIR shortcut and report zero emission time.
    source = src.read_text()
    relocated = source.replace("fn first", "// shift source positions\nfn first", 1)
    src.write_text(relocated)
    shifted = build("relocated code", "hit", *flags, basis="llvm")
    assert snapshot == [(f.read_bytes(), f.stat().st_mtime_ns) for f in tracked]
    assert shifted["specializations"]
    for row in shifted["specializations"]:
        assert row["emission_ns"] > 0
    exact = build("promoted MIR", "hit", *flags)
    assert all(not row["emission_ns"] for row in exact["specializations"])
    customer(65)
    # Damage the MIR portion of the shared record before asking for the
    # same IR under a different source location. Neither key may accept it.
    reuse_file = out / ".slime-native" / "engine.reuse"
    record = bytearray(reuse_file.read_bytes())
    record[32] ^= 1
    reuse_file.write_bytes(record)
    src.write_text(source)
    build("damaged alternate key", "miss", *flags)
    ir = out / "engine.ll"
    ir.write_bytes(ir.read_bytes() + b"; damaged\n")
    src.write_text(relocated)
    build("relocated with stale IR", "miss", *flags)
    src.write_text(source)
    build("relocated back", "hit", *flags, basis="llvm")
    # Shifting a trapping line changes the embedded `file:line:col` report
    # string in LLVM IR, so reuse must refuse the old archive.
    src.write_text("// shift trap line\n" + source)
    build("shifted trap line", "miss", *flags)
    src.write_text(source)
    build("restored trap line", "miss", *flags)
    stamp = asset.stat()
    asset.write_bytes(b"B")
    os.utime(asset, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
    build("same-mtime embed edit", "miss", *flags)
    customer(66)
    build("new embedded bytes", "hit", *flags)
    # Fail the first public rename after the writer commits its journal.
    # A valid retry may skip code generation only after full recovery.
    pending = out / ".slime-native" / "pending"

    def interrupt(value):
        asset.write_bytes(value)
        before = [(f.read_bytes(), f.stat().st_mtime_ns) for f in tracked]
        mode = out.stat().st_mode & 0o777
        out.chmod(0o555)
        try:
            result = invoke(*flags)
            assert result.returncode == 1 and b"cannot publish native library" in result.stderr, result
        finally:
            out.chmod(mode)
        assert pending.is_dir()
        assert before == [(f.read_bytes(), f.stat().st_mtime_ns) for f in tracked]

    interrupt(b"C")
    customer(66)
    assert not build("recovered budget", "hit", *flags, "--budget-bytes", "1", status=1)["ok"]
    assert not pending.exists()
    customer(67)
    interrupt(b"D")
    asset.write_bytes(b"E")
    build("edited during recovery", "miss", *flags)
    customer(69)
    interrupt(b"F")
    slot = out / ".slime-native" / "engine.reuse"
    slot.write_bytes(slot.read_bytes()[:12])
    build("torn reuse record during recovery", "miss", *flags)
    customer(70)
    interrupt(b"B")
    with ThreadPoolExecutor(max_workers=2) as workers:
        retries = [workers.submit(build, "concurrent recovery", "hit", *flags) for _ in range(2)]
        for retry in retries:
            retry.result()
    customer(66)
    for name in ["engine.h", "libengine.o", "libengine.a", "engine.ll", "engine.slime-native.json",
                 ".slime-native/engine.reuse"]:
        path = out / name
        blob = path.read_bytes()
        path.write_bytes(blob[:-1] + bytes([blob[-1] ^ 1]))
        build("corrupt " + name, "miss", *flags)
        customer(66)
    (out / "libengine.a").unlink()
    build("missing archive", "miss", *flags)
    build("opt level", "miss", *flags, "--opt", "size")
    build("profile", "miss", src)
    build("target", "miss", src, target="c")
    tier = "apple-m1" if platform.machine() in ("arm64", "aarch64") else "x86-64-v3"
    build("CPU tier", "miss", src, "--target-cpu", tier, target="c")
    build("CPU tier repeat", "hit", src, "--target-cpu", tier, target="c")
    build("native CPU bypass", "bypass", src, "--target-cpu", "native")
    env["CPATH"] = str(root)
    build("mutable include overlay", "bypass", src)
    del env["CPATH"]
    build("ordinary build", None, src, reuse=False)
    build("after ordinary build", "miss", src)
    for name in ["clang", "ar"]:
        tool = tools / name
        tool.write_text(tool.read_text() + "# changed in place\n")
        build("replaced " + name, "miss", src)
    env["SLIME_TOOLCHAIN_ID"] = "second-sdk"
    build("environment change", "miss", src)
    build("environment stable", "hit", src)

    pkg, dep = root / "engine", root / "rates"
    pkg.mkdir()
    dep.mkdir()
    for folder in (pkg, dep):
        (folder / "slime.toml").write_text(f'[package]\nname = "{folder.name}"\nversion = "1.0.0"\n')
    with (pkg / "slime.toml").open("a") as file:
        file.write('[dependencies]\nrates = { path = "../rates" }\n')
    (pkg / "lib.slime").write_text('use rates.{offset}\npub fn value() -> i32 { offset() }')
    dependency = dep / "lib.slime"
    dependency.write_text("pub fn offset() -> i32 { 19 }")
    build("package graph", "miss", pkg, "--emit-iface")
    lock = pkg / "slime.lock"
    original = lock.stat().st_mtime_ns
    build("package lock unchanged", "hit", pkg, "--emit-iface")
    assert lock.stat().st_mtime_ns == original
    customer(19)
    lock.chmod(0o444)
    try:
        blocked = sp.run([compiler, "build", pkg, "--reuse", "--target", "native", "--lib",
                          "--offline", "--emit-iface", "-o", out], cwd=root, env=env, capture_output=True)
        assert blocked.returncode and b"lockfile" in blocked.stderr, blocked.stderr
    finally:
        lock.chmod(0o644)
    checks.append("read-only package lock")
    (out / "rates.slime.iface.json").write_text("{}")
    build("invalid interface", "miss", pkg, "--emit-iface")
    dependency.write_text("pub fn offset() -> i32 { 23 }")
    rejected = sp.run([compiler, "build", pkg, "--locked", "--reuse", "--lib", "-o", out],
                      cwd=root, env=env, capture_output=True)
    assert rejected.returncode and b"lock" in rejected.stderr.lower(), rejected.stderr
    customer(19)
    build("same-version dependency", "miss", pkg, "--emit-iface")
    customer(23)
    dependency.write_text("pub fn offset() -> i32 { 25 }")
    with ThreadPoolExecutor(max_workers=2) as pool:
        runs = list(pool.map(lambda _: launch(pkg, "--emit-iface"), range(2)))
    assert sorted(r["native_reuse"] for r in runs) == ["hit", "miss"]
    customer(25)
    checks.append("two writers")

    shader = root / "kernel.slime"
    shader.write_text('''@gpu(compute)
@workgroup_size(64)
fn scale(@builtin(global_invocation_id) gid: vec3u, @storage(read) inp: gpu_buf<f32>, @storage(read_write) out: gpu_buf<f32>) {
    let i = gid.x
    out[i] = inp[i] * 2.0f32
}
pub fn value() -> i32 { 42 }
''')
    result = build("shader set", "miss", shader, "--emit-shaders")
    assert len(result["artifacts"]) >= 9, result
    build("shader hit", "hit", shader, "--emit-shaders")
    (out / "kernel.spv").write_bytes(b"")
    build("missing shader bytes", "miss", shader, "--emit-shaders")
    return checks


with tempfile.TemporaryDirectory(prefix="slime-reuse-") as directory:
    print(json.dumps({"compiler": hashlib.sha256(compiler.read_bytes()).hexdigest(),
                      "driver": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                      "checks": exercise(Path(directory))}))
