#!/usr/bin/env bash
# Reproducible 3-stage self-hosting bootstrap, A41 determinism check,
# negative controls, and differential execution test for compiler/ (`slimec`).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SLIME="${SLIME:-}"
if [ -z "$SLIME" ]; then
    echo "error: set SLIME=/path/to/slime (Rust seed compiler)" >&2
    exit 2
fi
CC="${SLIMEC_CC:-$(command -v clang || command -v cc)}"
WORK="${Z03_WORK:-.z03_stage_verify}"
rm -rf "$WORK"
mkdir -p "$WORK/stage1" "$WORK/s2" "$WORK/s3" "$WORK/neg" "$WORK/diff"

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

file_size() {
    stat -f%z "$1" 2>/dev/null || stat -c%s "$1"
}

cd "$ROOT"

echo "=== [1/6] Build Stage 1 (Rust seed -> native) ==="
t0=$(python3 -c 'import time; print(time.perf_counter())')
"$SLIME" build compiler/src/main.slime --target native --release -o "$WORK/stage1" >/dev/null
t1=$(python3 -c 'import time; print(time.perf_counter())')
S1="$WORK/stage1/main"
echo "stage1_bytes=$(file_size "$S1") rust_build_sec=$(python3 -c "print(f'{$t1-$t0:.3f}')")"

echo "=== [2/6] Build Stage 2 (Stage 1 -> C11 -> clang) & Stage 3 (Stage 2 -> C11 -> clang) ==="
t0=$(python3 -c 'import time; print(time.perf_counter())')
SLIME_GRANT_FS_ROOT="$ROOT" SLIMEC_CC="$CC" "$S1" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$WORK/s2/slimec"
t1=$(python3 -c 'import time; print(time.perf_counter())')
SLIMEC_CC="$CC" "$WORK/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$WORK/s3/slimec"
t2=$(python3 -c 'import time; print(time.perf_counter())')
S2="$WORK/s2/slimec"
S3="$WORK/s3/slimec"
echo "stage2_bytes=$(file_size "$S2") stage2_c_bytes=$(file_size "$S2.c") stage1_to_stage2_sec=$(python3 -c "print(f'{$t1-$t0:.3f}')")"
echo "stage3_bytes=$(file_size "$S3") stage3_c_bytes=$(file_size "$S3.c") stage2_to_stage3_sec=$(python3 -c "print(f'{$t2-$t1:.3f}')")"

echo "=== [3/6] A41 Determinism: Stage 2 == Stage 3 ==="
H2C="$(sha256_file "$S2.c")"
H3C="$(sha256_file "$S3.c")"
H2B="$(sha256_file "$S2")"
H3B="$(sha256_file "$S3")"
echo "stage2.c sha256=$H2C"
echo "stage3.c sha256=$H3C"
echo "stage2   sha256=$H2B"
echo "stage3   sha256=$H3B"
test "$H2C" = "$H3C"
test "$H2B" = "$H3B"
for stage_cmd in lex parse resolve check mir; do
    "$S2" "$stage_cmd" compiler/src/main.slime > "$WORK/out2.$stage_cmd"
    "$S3" "$stage_cmd" compiler/src/main.slime > "$WORK/out3.$stage_cmd"
    diff -u "$WORK/out2.$stage_cmd" "$WORK/out3.$stage_cmd"
done
echo "stage2_self_check=$(cat "$WORK/out2.check")"
grep -q '"diags":\[\]' "$WORK/out2.check"

echo "=== [4/6] Negative controls ==="
expect_diag() {
    local name="$1" cmd="$2" code="$3" src="$4"
    local path="$WORK/neg/$name.slime"
    printf '%s\n' "$src" > "$path"
    set +e
    local out
    out="$("$S2" "$cmd" "$path" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -eq 0 ]; then
        echo "FAIL negative control $name: expected non-zero exit, got 0 ($out)" >&2
        exit 1
    fi
    if ! printf '%s' "$out" | grep -q "$code"; then
        echo "FAIL negative control $name: expected $code in: $out" >&2
        exit 1
    fi
    echo "  PASS $name -> $code"
}

expect_lex_diag() {
    local name="$1" code="$2" src="$3"
    local path="$WORK/neg/$name.slime"
    printf '%s\n' "$src" > "$path"
    local out
    out="$("$S2" lex "$path")"
    if ! printf '%s' "$out" | grep -q "$code"; then
        echo "FAIL negative control $name: expected $code in: $out" >&2
        exit 1
    fi
    echo "  PASS $name -> $code"
}

expect_lex_diag "bad_str" "E0003" 'fn main() { let s = "unterminated }'
expect_diag "bad_parse" parse "E0101" 'fn main( { }'
expect_diag "missing_mod" resolve "E0202" 'mod does_not_exist'
expect_diag "type_mismatch" check "E0301" 'fn main() { let x: i32 = "oops" }'
expect_diag "undef_name" check "E0302" 'fn main() { let x = unknown_var }'
expect_diag "bad_arity" check "E0309" 'fn f(a: i32) -> i32 { a } fn main() { let _ = f(1, 2) }'
expect_diag "use_after_move" check "E0401" 'struct Boxed { v: i32 } fn main() { let a = Boxed { v: 1 }; let b = a; let c = a.v }'
expect_diag "immut_assign" check "E0402" 'fn main() { let x = 1; x = 2 }'
expect_diag "live_view" check "E0403" 'fn main() { let mut s = String.from("hi"); let v = s.as_str(); s = String.from("yo"); println(v) }'
expect_diag "loop_move" check "E0404" 'struct Boxed { v: i32 } fn take_it(take b: Boxed) {} fn main() { let b = Boxed { v: 1 }; let mut i = 0; while i < 2 { take_it(take b); i += 1 } }'
expect_diag "dup_mut_alias" check "E0405" 'struct Boxed { v: i32 } fn f(mut a: Boxed, mut b: Boxed) {} fn main() { let mut x = Boxed { v: 1 }; f(mut x, mut x) }'
expect_diag "emit_c_type_err" emit-c "E0301" 'pub fn main() { let x: i32 = "oops" }'
expect_diag "build_use_after_move" build "E0401" 'struct Boxed { v: i32 } pub fn main() { let a = Boxed { v: 1 }; let b = a; let c = a.v }'
expect_diag "build_immut_assign" build "E0402" 'pub fn main() { let x = 1; x = 2 }'

set +e
ed_out="$("$S2" lex --edition 9.9 "$WORK/neg/type_mismatch.slime" 2>&1)"
ed_rc=$?
set -e
if [ "$ed_rc" -eq 0 ]; then
    echo "FAIL negative control invalid_edition: expected non-zero exit" >&2
    exit 1
fi
echo "  PASS invalid_edition -> rc=$ed_rc ($ed_out)"

expect_trap() {
    local name="$1" src="$2"
    local path="$WORK/neg/$name.slime"
    printf '%s\n' "$src" > "$path"
    set +e
    local vm_out
    vm_out="$("$S2" run "$path" 2>&1)"
    local vm_rc=$?
    set -e
    if [ "$vm_rc" -eq 0 ]; then
        echo "FAIL trap $name (vm): expected non-zero trap, got 0 ($vm_out)" >&2
        exit 1
    fi
    "$S2" build "$path" --rt compiler/rt/slime_selfhost_rt.c -o "$WORK/neg/${name}_bin"
    set +e
    local nat_out
    nat_out="$("$WORK/neg/${name}_bin" 2>&1)"
    local nat_rc=$?
    set -e
    if [ "$nat_rc" -eq 0 ]; then
        echo "FAIL trap $name (native): expected non-zero trap, got 0 ($nat_out)" >&2
        exit 1
    fi
    echo "  PASS trap $name -> vm_rc=$vm_rc nat_rc=$nat_rc"
}

expect_trap "i32_min_div_neg1" $'pub fn main() {\n    let x: i32 = -2147483647i32 - 1i32\n    let y: i32 = x / -1i32\n    println(y)\n}'
expect_trap "i32_min_rem_neg1" $'pub fn main() {\n    let x: i32 = -2147483647i32 - 1i32\n    let y: i32 = x % -1i32\n    println(y)\n}'
expect_trap "i32_min_neg" $'pub fn main() {\n    let x: i32 = -2147483647i32 - 1i32\n    let y: i32 = -x\n    println(y)\n}'
expect_trap "u8_overflow" $'pub fn main() {\n    let x: u8 = 255u8\n    let y: u8 = x + 1u8\n    println(y)\n}'

# Runtime checked-overflow trap check (must trap non-zero on both Rust & self-hosted native).
cat > "$WORK/neg/overflow.slime" <<'EOF'
pub fn main() {
    let x: i32 = 2147483647i32
    let y: i32 = x + 1i32
    println(y)
}
EOF
"$S2" build "$WORK/neg/overflow.slime" --rt compiler/rt/slime_selfhost_rt.c -o "$WORK/neg/overflow_bin"
set +e
ov_out="$("$WORK/neg/overflow_bin" 2>&1)"
ov_rc=$?
set -e
if [ "$ov_rc" -eq 0 ]; then
    echo "FAIL negative control overflow: expected non-zero trap" >&2
    exit 1
fi
echo "  PASS overflow_trap -> rc=$ov_rc ($ov_out)"

echo "=== [5/6] Differential execution (stage2 VM vs stage2 native vs Rust slime run) ==="
run_diff() {
    local name="$1" src="$2"
    local p="$WORK/diff/$name.slime"
    printf '%s\n' "$src" > "$p"
    local out_vm out_nat out_rs
    out_vm="$("$S2" run "$p")"
    "$S2" build "$p" --rt compiler/rt/slime_selfhost_rt.c -o "$WORK/diff/${name}_nat"
    out_nat="$("$WORK/diff/${name}_nat")"
    out_rs="$("$SLIME" run "$p")"
    if [ "$out_vm" != "$out_nat" ] || [ "$out_vm" != "$out_rs" ]; then
        echo "FAIL diff $name:" >&2
        echo "  vm:  $out_vm" >&2
        echo "  nat: $out_nat" >&2
        echo "  rs:  $out_rs" >&2
        exit 1
    fi
    echo "  PASS $name -> $(printf '%s' "$out_vm" | tr '\n' '|')"
}

run_diff "arith" 'pub fn main() { let a = 6 * 7; let b = (100 - 19) / 9; println(a); println(b); println(a % 5) }'
run_diff "fib" $'fn fib(n: i32) -> i32 {\n    if n <= 1 { return n }\n    fib(n - 1) + fib(n - 2)\n}\npub fn main() {\n    println(fib(10))\n    println(fib(15))\n}'
run_diff "gcd" $'fn gcd(a0: i32, b0: i32) -> i32 {\n    let mut a = a0\n    let mut b = b0\n    while b != 0 {\n        let t = a % b\n        a = b\n        b = t\n    }\n    a\n}\npub fn main() {\n    println(gcd(1071, 462))\n    println(gcd(270, 192))\n}'
run_diff "bits" $'pub fn main() {\n    let x = 0x55i32\n    let y = 0x0fi32\n    println(x & y)\n    println(x | y)\n    println(x ^ y)\n    println(y << 3)\n    println(x >> 2)\n}'
run_diff "strings" $'pub fn main() {\n    let s = "slime"\n    println(s)\n    if s == "slime" { println(1) } else { println(0) }\n    if s != "other" { println(2) } else { println(0) }\n}'
run_diff "short_circuit" $'pub fn main() {\n    let x: i32 = 0i32\n    if x != 0i32 && (10i32 / x > 1i32) { println(1) } else { println(2) }\n    if x == 0i32 || (10i32 / x > 1i32) { println(3) } else { println(4) }\n}'
run_diff "i64_min_fmt" $'pub fn main() {\n    let x: i64 = -9223372036854775807i64 - 1i64\n    println(x)\n}'

# Deterministic generator: 25 pseudo-random expression & loop programs
echo "=== [6/6] Generated differential corpus (25 programs) ==="
python3 - "$WORK/diff" "$S2" "$SLIME" <<'PY'
import os, random, subprocess, sys
out_dir, s2, slime = sys.argv[1], sys.argv[2], sys.argv[3]
rng = random.Random(20261231)
traps = 0
for idx in range(25):
    a = rng.randint(1, 50)
    b = rng.randint(1, 50)
    c = rng.randint(1, 10)
    n = rng.randint(3, 12)
    op = rng.choice(["+", "-", "*"])
    src = f"""
fn step(x: i32, y: i32) -> i32 {{
    let z = (x {op} y) + {c}
    if z % 2 == 0 {{ z / 2 }} else {{ z + 3 }}
}}
pub fn main() {{
    let mut acc = {a}
    let mut i = 0
    while i < {n} {{
        acc = step(acc, {b} + i)
        i += 1
    }}
    println(acc)
}}
"""
    p = os.path.join(out_dir, f"gen_{idx:02d}.slime")
    with open(p, "w") as f:
        f.write(src)
    vm_r = subprocess.run([s2, "run", p], capture_output=True, text=True)
    bin_p = os.path.join(out_dir, f"gen_{idx:02d}_nat")
    subprocess.check_call([s2, "build", p, "--rt", "compiler/rt/slime_selfhost_rt.c", "-o", bin_p])
    nat_r = subprocess.run([bin_p], capture_output=True, text=True)
    rs_r = subprocess.run([slime, "run", p], capture_output=True, text=True)
    assert (vm_r.returncode == 0) == (nat_r.returncode == 0) == (rs_r.returncode == 0), (
        f"gen_{idx:02d} trap mismatch: vm={vm_r.returncode} nat={nat_r.returncode} rs={rs_r.returncode}"
    )
    if rs_r.returncode == 0:
        assert vm_r.stdout == nat_r.stdout == rs_r.stdout, (
            f"gen_{idx:02d} output mismatch: vm={vm_r.stdout!r} nat={nat_r.stdout!r} rs={rs_r.stdout!r}"
        )
    else:
        traps += 1
print(f"  PASS 25/25 generated programs matched across VM, native, and Rust (traps={traps})")
PY

echo "ALL Z03 BOOTSTRAP CHECKS PASSED"
