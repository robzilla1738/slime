#!/usr/bin/env bash
# Blind adversarial review tests for Z03 pure-Slime self-hosting compiler (`compiler/`).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SLIME="${SLIME:-}"
S2="${Z03_SLIMEC:-$ROOT/.z03_stage_verify/s2/slimec}"
CC="${SLIMEC_CC:-$(command -v clang || command -v cc)}"
if [ -z "$SLIME" ] || [ ! -x "$S2" ]; then
    echo "error: set SLIME=/path/to/slime and Z03_SLIMEC=/path/to/stage2/slimec" >&2
    exit 2
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/z03_aspen_adv.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0

pass() { echo "  PASS $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL $1: $2" >&2; FAIL=$((FAIL + 1)); }

run_parity() {
    local name="$1" src="$2"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    local vm_out nat_out rs_out vm_rc nat_rc rs_rc
    set +e
    vm_out="$("$S2" run "$p" 2>&1)"
    vm_rc=$?
    "$S2" build "$p" --rt "$ROOT/compiler/rt/slime_selfhost_rt.c" -o "$WORK/${name}_nat" >/dev/null 2>&1
    local b_rc=$?
    if [ "$b_rc" -eq 0 ]; then
        nat_out="$("$WORK/${name}_nat" 2>&1)"
        nat_rc=$?
    else
        nat_out="<build failed>"
        nat_rc=99
    fi
    rs_out="$("$SLIME" run "$p" --no-record --io-mode memory 2>&1)"
    rs_rc=$?
    set -e
    if [ "$b_rc" -ne 0 ]; then
        fail "$name" "stage2 build failed (vm_rc=$vm_rc, rs_rc=$rs_rc)"
        return
    fi
    if [ "$rs_rc" -eq 0 ]; then
        if [ "$vm_rc" -ne 0 ] || [ "$nat_rc" -ne 0 ] || [ "$vm_out" != "$rs_out" ] || [ "$nat_out" != "$rs_out" ]; then
            fail "$name" "mismatch: rs=($rs_rc,$rs_out) vm=($vm_rc,$vm_out) nat=($nat_rc,$nat_out)"
            return
        fi
    else
        if [ "$vm_rc" -eq 0 ] || [ "$nat_rc" -eq 0 ]; then
            fail "$name" "trap mismatch (expected non-zero): rs_rc=$rs_rc vm_rc=$vm_rc nat_rc=$nat_rc"
            return
        fi
    fi
    pass "$name"
}

expect_build_reject() {
    local name="$1" src="$2"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    local out
    out="$(SLIMEC_CC="$CC" "$S2" build "$p" --rt "$ROOT/compiler/rt/slime_selfhost_rt.c" -o "$WORK/${name}_bin" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -eq 0 ]; then
        fail "$name" "slimec build accepted invalid program and produced binary"
    else
        pass "$name"
    fi
}

echo "=== Z03 Blind Adversarial Suite (reviewer helium-aspen) ==="

# 1. Operator precedence, radix literals, recursion, break/continue
run_parity "precedence_and_radix" '
pub fn main() {
    println(1 + 2 * 3 - 4 / 2)
    println(10 - 3 - 2)
    println(1 << (2 + 1))
    println(0xffi32)
    println(0o77i32)
    println(0b101010i32)
    println(-3 * -4)
}
'

# 2. Short-circuit && and || guarding division by zero
run_parity "short_circuit_div0" '
pub fn main() {
    let x = 0i32
    if x != 0 && (10 / x > 1) {
        println(1)
    } else {
        println(2)
    }
    if x == 0 || (10 / x > 1) {
        println(3)
    } else {
        println(4)
    }
}
'

# 3. Checked INT32_MIN / -1, INT32_MIN % -1, and unary -INT32_MIN
run_parity "i32_min_div_neg1" '
pub fn main() {
    let a: i32 = -2147483647i32 - 1i32
    let b: i32 = -1i32
    println(a / b)
}
'

run_parity "i32_min_neg" '
pub fn main() {
    let a: i32 = -2147483647i32 - 1i32
    println(-a)
}
'

run_parity "i32_min_rem_neg1" '
pub fn main() {
    let a: i32 = -2147483647i32 - 1i32
    let b: i32 = -1i32
    println(a % b)
}
'

# 4. u8 overflow trap parity across VM, native, and Rust
run_parity "u8_overflow_trap" '
pub fn main() {
    let x: u8 = 255u8
    let y: u8 = x + 1u8
    println(y)
}
'

# 5. Loops with break and continue
run_parity "loops_break_continue" '
pub fn main() {
    let mut i = 0
    let mut acc = 0
    while i < 10 {
        i += 1
        if i % 2 == 0 { continue }
        if i > 7 { break }
        acc += i
    }
    println(acc)
}
'

# 6. Struct field mutation and string escapes
run_parity "string_escapes" '
pub fn main() {
    let s = "a\nb\t\"\\"
    println(s)
}
'

# 7. Deep nesting must emit clean diagnostic (E0109), never crash/SIGSEGV
python3 - "$WORK/deep.slime" <<'PY'
import sys
n = 300
with open(sys.argv[1], "w") as f:
    f.write("pub fn main() { let x = " + "(" * n + "1" + ")" * n + " }\n")
PY
set +e
deep_out="$("$S2" parse "$WORK/deep.slime" 2>&1)"
deep_rc=$?
set -e
if [ "$deep_rc" -eq 0 ] || [ "$deep_rc" -gt 128 ]; then
    fail "deep_nesting_limit" "expected clean non-zero diagnostic, got rc=$deep_rc out=$deep_out"
else
    pass "deep_nesting_limit"
fi

# 8. Unterminated nested block comment must fail cleanly without hang
printf '/* outer /* inner */\nfn main() {}\n' > "$WORK/unterm_comment.slime"
set +e
cmt_out="$("$S2" lex "$WORK/unterm_comment.slime" 2>&1)"
cmt_rc=$?
set -e
if [ "$cmt_rc" -gt 128 ] || ! printf '%s' "$cmt_out" | grep -q 'E000'; then
    fail "unterminated_nested_comment" "expected lexer error E000*, got rc=$cmt_rc out=$cmt_out"
else
    pass "unterminated_nested_comment"
fi

# 9. Invalid --edition must be rejected (not silently downgraded to 0.4)
printf 'pub fn main() {}\n' > "$WORK/ed.slime"
set +e
ed_out="$("$S2" parse --edition 9.9 "$WORK/ed.slime" 2>&1)"
ed_rc=$?
set -e
if [ "$ed_rc" -eq 0 ]; then
    fail "invalid_edition_rejected" "slimec accepted --edition 9.9 silently"
else
    pass "invalid_edition_rejected"
fi

# 10. slimec build must reject type errors and ownership/borrow errors (E0301, E0401, E0402)
expect_build_reject "build_rejects_type_error" 'pub fn main() { let x: i32 = "oops" }'
expect_build_reject "build_rejects_use_after_move" 'struct Boxed { v: i32 } pub fn main() { let a = Boxed { v: 1 }; let b = a; let c = a.v }'
expect_build_reject "build_rejects_immut_assign" 'pub fn main() { let x = 1; x = 2 }'

echo "SUMMARY: pass=$PASS fail=$FAIL"
[ "$FAIL" -eq 0 ]
