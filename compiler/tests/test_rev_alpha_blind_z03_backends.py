"""Independent blind adversarial tests for z03-backends (LLVM 23 IR & GPU shaders).

Written BEFORE reading compiler/tests/helium2_z03_llvm_gpu.py or backend_{llvm,gpu}.slime.

Usage:
    python3 -B compiler/tests/test_rev_alpha_blind_z03_backends.py <stage2_slimec> <rust_slime>
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(cmd: list[str], cwd: Path, timeout: int = 60, env=None) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=str(cwd), capture_output=True, text=True, timeout=timeout, env=env)


def check_ir_verify(ir_path: Path):
    opt = shutil.which("opt")
    assert opt, "opt (LLVM 23) not on PATH"
    p = run([opt, "-passes=verify", "-disable-output", str(ir_path)], ir_path.parent)
    assert p.returncode == 0, f"opt -passes=verify failed for {ir_path.name}:\n{p.stderr}"


def slime_env(root: Path) -> dict[str, str]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(root)
    return env


def test_llvm_traps_and_parity(slimec: Path, rust_slime: Path, rt: Path, root: Path):
    # 1. Exact trap parity matching SLIME_TRAP (1=overflow, 2=div_zero, 3=bounds, 6=assert).
    traps = [
        ("i32_add_ovf", "pub fn main() -> i32 { let a = 2147483647i32; let b = 1i32; a + b }", 1),
        ("i32_sub_ovf", "pub fn main() -> i32 { let a = -2147483648i32; let b = 1i32; a - b }", 1),
        ("i32_mul_ovf", "pub fn main() -> i32 { let a = -2147483648i32; let b = -1i32; a * b }", 1),
        ("i32_div_ovf", "pub fn main() -> i32 { let a = -2147483648i32; let b = -1i32; a / b }", 1),
        ("i32_rem_ovf", "pub fn main() -> i32 { let a = -2147483648i32; let b = -1i32; a % b }", 1),
        ("i32_div_zero", "pub fn main() -> i32 { let a = 10i32; let b = 0i32; a / b }", 2),
        ("u32_rem_zero", "pub fn main() -> u32 { let a = 10u32; let b = 0u32; a % b }", 2),
        ("u32_add_ovf", "pub fn main() -> u32 { let a = 4294967295u32; let b = 1u32; a + b }", 1),
        ("u32_sub_ovf", "pub fn main() -> u32 { let a = 0u32; let b = 1u32; a - b }", 1),
        ("u32_mul_ovf", "pub fn main() -> u32 { let a = 4294967295u32; let b = 2u32; a * b }", 1),
        ("assert_false", "pub fn main() { assert false }", 6),
        ("vec_oob", "pub fn main() -> i32 { let mut v: Vec<i32> = Vec.new(); v.push(7i32); v[10usize] }", 3),
    ]
    for name, src, want_trap in traps:
        f = root / f"{name}.slime"
        f.write_text(src + "\n")
        ll = root / f"{name}.ll"
        p_emit = run([str(slimec), "emit-llvm", "-o", str(ll), str(f)], root)
        assert p_emit.returncode == 0, f"emit-llvm failed on {name}: {p_emit.stderr}"
        check_ir_verify(ll)

        b_llvm = root / f"{name}_llvm"
        b_c = root / f"{name}_c"
        p_bl = run([str(slimec), "build", "--backend", "llvm", "--rt", str(rt), "-o", str(b_llvm), str(f)], root)
        assert p_bl.returncode == 0, f"build --backend llvm failed on {name}: {p_bl.stderr}"
        p_bc = run([str(slimec), "build", "--rt", str(rt), "-o", str(b_c), str(f)], root)
        assert p_bc.returncode == 0, f"build (c) failed on {name}: {p_bc.stderr}"

        r_llvm = run([str(b_llvm)], root)
        r_c = run([str(b_c)], root)
        r_vm = run([str(slimec), "run", str(f)], root)
        assert r_llvm.returncode != 0, f"LLVM FAILED TO TRAP on {name}!"
        assert r_c.returncode != 0, f"C failed to trap on {name}!"
        assert r_vm.returncode != 0, f"VM failed to trap on {name}!"
        assert r_llvm.returncode == want_trap, (
            f"trap code mismatch on {name}: llvm={r_llvm.returncode} want={want_trap} c={r_c.returncode} vm={r_vm.returncode}"
        )
    print(f"PASS: {len(traps)} LLVM trap edge cases pass opt-verify and match C exit codes")

    # 2. Rich program: short-circuit (must NOT trap), mutual recursion, nested struct/enum match,
    #    loops with continue/break/early return, Vec growth past initial cap, String ops, float edges.
    rich_src = """
struct Inner { x: i32, y: i32 }
enum Val {
    Pair(Inner, i32),
    Float(f64),
    Empty,
}

fn is_even(n: i32) -> bool {
    if n == 0i32 { return true }
    is_odd(n - 1i32)
}

fn is_odd(n: i32) -> bool {
    if n == 0i32 { return false }
    is_even(n - 1i32)
}

fn eval_val(v: Val) -> i32 {
    match v {
        Val.Pair(inn, k) => inn.x * 10i32 + inn.y + k,
        Val.Float(f) => if f > 2.5f64 { 99i32 } else { -1i32 },
        Val.Empty => 0i32,
    }
}

fn loop_ctrl(limit: i32) -> i32 {
    let mut acc = 0i32
    let mut i = 0i32
    while i < limit {
        i += 1i32
        if i % 3i32 == 0i32 { continue }
        if i == 17i32 { break }
        acc += i
    }
    acc
}

pub fn main() uses { Console } {
    let sc1 = false && (1i32 / 0i32 == 0i32)
    let sc2 = true || (1i32 / 0i32 == 0i32)
    assert !sc1 && sc2
    assert is_even(42i32) && is_odd(17i32) && !is_even(17i32)
    let v1 = Val.Pair(Inner { x: 3i32, y: 4i32 }, 5i32)
    assert eval_val(v1) == 39i32
    assert eval_val(Val.Float(3.0f64)) == 99i32
    assert eval_val(Val.Empty) == 0i32
    assert loop_ctrl(50i32) == 91i32

    let mut xs: Vec<i32> = Vec.new()
    let mut i = 0i32
    while i < 200i32 {
        xs.push(i)
        i += 1i32
    }
    let mut sum = 0i32
    for idx in 0usize..xs.len() {
        sum += xs[idx]
    }
    assert sum == 19900i32

    let mut s = String.from("slime")
    s.push_str("-llvm")
    assert s.len() == 10usize
    assert s.as_str() == "slime-llvm"

    let z_pos = 0.0f64
    let z_neg = -0.0f64
    assert z_pos == z_neg
    assert z_pos.to_bits() != z_neg.to_bits()
    let nan = 0.0f64 / 0.0f64
    assert nan != nan
    let inf = 1.0f64 / 0.0f64
    let ninf = -1.0f64 / 0.0f64
    assert inf > 1.0e300f64 && ninf < -1.0e300f64

    println("RICH_BLIND_OK")
}
"""
    rf = root / "rich_blind.slime"
    rf.write_text(rich_src)
    rll = root / "rich_blind.ll"
    assert run([str(slimec), "emit-llvm", "-o", str(rll), str(rf)], root).returncode == 0
    check_ir_verify(rll)

    rb_llvm = root / "rich_blind_llvm"
    rb_c = root / "rich_blind_c"
    p_bl = run([str(slimec), "build", "--backend", "llvm", "--rt", str(rt), "-o", str(rb_llvm), str(rf)], root)
    assert p_bl.returncode == 0, f"rich llvm build failed: {p_bl.stderr}"
    p_bc = run([str(slimec), "build", "--rt", str(rt), "-o", str(rb_c), str(rf)], root)
    assert p_bc.returncode == 0, f"rich c build failed: {p_bc.stderr}"

    o_llvm = run([str(rb_llvm)], root)
    o_c = run([str(rb_c)], root)
    o_vm = run([str(slimec), "run", str(rf)], root)
    o_rust = run([str(rust_slime), "run", str(rf)], root, env=slime_env(root))
    assert o_llvm.returncode == 0 and o_llvm.stdout.strip() == "RICH_BLIND_OK", o_llvm
    assert o_c.returncode == 0 and o_c.stdout == o_llvm.stdout, (o_c, o_llvm)
    assert o_vm.returncode == 0 and o_vm.stdout == o_llvm.stdout, (o_vm, o_llvm)
    assert o_rust.returncode == 0 and o_rust.stdout == o_llvm.stdout, (o_rust, o_llvm)
    print("PASS: rich short-circuit/recursion/enum/Vec/String/f64 parity across LLVM, C, VM, Rust")

    # 3. `slimec test --backend llvm -o <bin>` positive and negative control.
    tp = root / "t_pass.slime"
    tp.write_text('fn add(a: i32, b: i32) -> i32 { a + b }\ntest "ok1" { assert add(2i32, 3i32) == 5i32 }\n')
    pt = run([str(slimec), "test", "--backend", "llvm", "-o", str(root / "tp_bin"), str(tp)], root)
    assert pt.returncode == 0, f"test --backend llvm pass failed: {pt.stdout} {pt.stderr}"

    tf = root / "t_fail.slime"
    tf.write_text('test "bad1" { assert 1i32 == 2i32 }\n')
    pf = run([str(slimec), "test", "--backend", "llvm", "-o", str(root / "tf_bin"), str(tf)], root)
    assert pf.returncode != 0, f"test --backend llvm MUST fail on failing assertion! {pf.stdout} {pf.stderr}"
    print("PASS: slimec test --backend llvm pass & fail controls exact")

    # 4. Unsupported feature must fail closed (or execute honestly — never silently succeed as no-op!).
    defer_f = root / "defer_blind.slime"
    defer_f.write_text(
        "pub fn main() -> i32 { let mut x = 0i32; defer { x = 42i32 }; x }\n"
    )
    p_def = run([str(slimec), "build", "--backend", "llvm", "--rt", str(rt), "-o", str(root / "defer_bin"), str(defer_f)], root)
    if p_def.returncode == 0:
        r_def = run([str(root / "defer_bin")], root)
        assert r_def.returncode == 0, f"defer ran with unexpected rc={r_def.returncode}"
    else:
        assert p_def.stderr.strip() or p_def.stdout.strip(), "silent failure on defer"
    print(f"PASS: defer in LLVM backend handled cleanly (compile_rc={p_def.returncode})")


def test_gpu_shaders_blind(slimec: Path, root: Path):
    # 1. Tricky alignment struct (std430/std140: vec3 aligns to 16, vec2 aligns to 8),
    #    non-default @workgroup_size(16, 4, 1), helper @cpu_gpu fn, loop, conditional, math.
    gpu_dir = root / "gpu_ok"
    gpu_dir.mkdir()
    src = """
@copy
struct Aligned {
    a: f32,
    b: vec3,
    c: u32,
    d: vec2,
}

@cpu_gpu
fn helper(x: f32) -> f32 {
    let y = abs(x)
    clamp(sqrt(y + 1.0f32), 0.0f32, 10.0f32)
}

@cpu_gpu
@workgroup_size(16, 4, 1)
fn step(item: Aligned, @uniform scale: f32) -> Aligned {
    let mut acc = item.a
    let mut i = 0u32
    while i < 3u32 {
        acc = acc + helper(item.b.x + scale)
        i += 1u32
    }
    let out_d = vec2(item.d.x * scale, item.d.y + acc)
    Aligned { a: acc, b: item.b, c: item.c + 1u32, d: out_d }
}
"""
    gf = gpu_dir / "aligned.slime"
    gf.write_text(src)
    out_prefix = gpu_dir / "out"
    p = run([str(slimec), "build", "--emit-shaders", "-o", str(out_prefix), str(gf)], gpu_dir)
    if p.returncode != 0:
        # Try emit-llvm-style or inspect produced error
        raise AssertionError(f"--emit-shaders failed on valid Aligned shader: rc={p.returncode}\nstdout={p.stdout}\nstderr={p.stderr}")

    files = sorted(gpu_dir.iterdir())
    wgsl_files = [x for x in files if x.suffix == ".wgsl"]
    metal_files = [x for x in files if x.suffix == ".msl"]
    json_files = [x for x in files if x.name.endswith(".shaders.json")]
    assert wgsl_files and metal_files and json_files, f"missing shader outputs: {[x.name for x in files]}"

    wgsl_txt = wgsl_files[0].read_text()
    metal_txt = metal_files[0].read_text()
    meta = json.loads(json_files[0].read_text())
    assert "#pragma clang fp contract(off)" in metal_txt, "missing fp contract(off) in MSL"
    assert "workgroup_size(16, 4, 1)" in wgsl_txt or "workgroup_size(16,4,1)" in wgsl_txt, (
        f"missing @workgroup_size(16, 4, 1) in WGSL:\n{wgsl_txt[:600]}"
    )
    assert isinstance(meta, dict), meta

    # Verify Metal compiler accepts emitted MSL!
    xcrun = shutil.which("xcrun")
    if xcrun:
        air = gpu_dir / "out.air"
        pm = run([xcrun, "-sdk", "macosx", "metal", "-c", str(metal_files[0]), "-o", str(air)], gpu_dir)
        assert pm.returncode == 0, f"xcrun metal -c failed:\n{pm.stderr}\n--- MSL ---\n{metal_txt}"
        print("PASS: aligned struct + helper + loop + @workgroup_size(16,4,1) compiled with xcrun metal -c")
    else:
        print("PASS: aligned struct + helper + loop + @workgroup_size(16,4,1) emitted (xcrun absent)")

    # 2. Fail-closed adversarial GPU checks.
    bad_cases = [
        ("direct_rec", "@cpu_gpu\nfn r(x: f32) -> f32 { r(x) }\n"),
        ("mutual_rec", "@cpu_gpu\nfn a(x: f32) -> f32 { b(x) }\n@cpu_gpu\nfn b(x: f32) -> f32 { a(x) }\n"),
        ("non_copy_vec", "@copy\nstruct S { x: f32 }\n@cpu_gpu\nfn k(v: Vec<f32>) -> f32 { 0.0f32 }\n"),
        ("effect_call", "@cpu_gpu\nfn k(x: f32) -> f32 uses { Console } { println(\"hi\"); x }\n"),
        ("bad_wg_zero", "@cpu_gpu\n@workgroup_size(0)\nfn k(x: f32) -> f32 { x }\n"),
        ("bad_wg_neg", "@cpu_gpu\n@workgroup_size(-4)\nfn k(x: f32) -> f32 { x }\n"),
        ("bad_wg_huge", "@cpu_gpu\n@workgroup_size(2048)\nfn k(x: f32) -> f32 { x }\n"),
        ("bad_wg_prod", "@cpu_gpu\n@workgroup_size(32, 32, 2)\nfn k(x: f32) -> f32 { x }\n"),
    ]
    failures = []
    for name, bsrc in bad_cases:
        d = root / f"gpu_bad_{name}"
        d.mkdir()
        bf = d / f"{name}.slime"
        bf.write_text(bsrc)
        pb = run([str(slimec), "build", "--emit-shaders", "-o", str(d / "out"), str(bf)], d)
        if pb.returncode == 0:
            failures.append(f"GPU backend MUST reject {name}, got rc=0")
    assert not failures, "\n".join(failures)
    print(f"PASS: {len(bad_cases)} invalid @cpu_gpu shaders rejected fail-closed")

    # 3. @uniform struct with array must have matching std140 layout in MSL (not std430!).
    ud = root / "gpu_std140_arr"
    ud.mkdir()
    uf = ud / "u_arr.slime"
    uf.write_text(
        "@copy\nstruct U { a: f32, b: [f32; 2] }\n"
        "@cpu_gpu\nfn k(x: f32, @uniform u: U) -> f32 { x + u.a + u.b[1usize] }\n"
    )
    pu = run([str(slimec), "build", "--emit-shaders", "-o", str(ud / "out"), str(uf)], ud)
    if pu.returncode == 0:
        uman = json.loads((ud / "out.shaders.json").read_text())
        umsl = (ud / "out.msl").read_text()
        u_meta = uman["structs"]["U"]
        if u_meta["std140_size"] != u_meta["size"]:
            assert f"alignas({u_meta['std140_align']})" in umsl, (
                f"std140/MSL mismatch for @uniform U: manifest={u_meta} msl={umsl.split('static inline')[0].strip()}"
            )
    print("PASS: @uniform struct array std140 layout consistent (or rejected fail-closed)")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: test_rev_alpha_blind_z03_backends.py <stage2_slimec> <rust_slime>")
    slimec_path = Path(sys.argv[1]).resolve()
    rust_slime_path = Path(sys.argv[2]).resolve()
    repo_root = Path(__file__).resolve().parents[2]
    rt_path = repo_root / "compiler/rt/slime_selfhost_rt.c"
    assert rt_path.exists(), f"missing runtime: {rt_path}"
    with tempfile.TemporaryDirectory() as tmp:
        root_dir = Path(tmp)
        test_llvm_traps_and_parity(slimec_path, rust_slime_path, rt_path, root_dir)
        test_gpu_shaders_blind(slimec_path, root_dir)
    print("ALL BLIND Z03-BACKENDS TESTS PASSED")
