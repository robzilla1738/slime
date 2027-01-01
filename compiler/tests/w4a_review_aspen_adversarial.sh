#!/usr/bin/env bash
# Blind adversarial review tests for Wave 4A PR #590 (Z03 self-hosted compiler).
# Checks soundness regressions in check.slime/borrow.slime/parser.slime without
# conflating the pre-existing `.Call` user-fn arg-type checking gap on eb366bff.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
S2="${Z03_SLIMEC:-$ROOT/.z03_stage_verify/s2/slimec}"
if [ ! -x "$S2" ]; then
    echo "error: set Z03_SLIMEC=/path/to/stage2/slimec" >&2
    exit 2
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/z03_w4a_aspen.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
pass() { echo "  PASS $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL $1: $2" >&2; FAIL=$((FAIL + 1)); }

expect_check_err() {
    local name="$1" code="$2" src="$3"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    local out
    out="$("$S2" check "$p" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -eq 0 ] || ! printf '%s' "$out" | grep -q "$code"; then
        fail "$name" "expected rc!=0 and $code; got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

expect_check_ok() {
    local name="$1" src="$2"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    local out
    out="$("$S2" check "$p" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        fail "$name" "expected rc=0; got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

expect_parse_ok() {
    local name="$1" src="$2"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    local out
    out="$("$S2" parse "$p" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        fail "$name" "expected parse rc=0; got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

expect_parse_err() {
    local name="$1" src="$2"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    local out
    out="$(timeout 10 "$S2" parse "$p" 2>&1)"
    local rc=$?
    set -e
    if [ "$rc" -eq 0 ] || [ "$rc" -eq 124 ]; then
        fail "$name" "expected clean parse error (no hang); got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

echo "=== Z03 Wave 4A Blind Adversarial Suite (helium-aspen) ==="

# 1. Soundness: concrete single-letter structs A vs B inside generics must NOT unify!
expect_check_err "let_vec_a_to_vec_b_rejected" "E0301" '
struct A { x: i64 }
struct B { y: str }
pub fn main() -> i64 {
    let a: Vec<A> = Vec.new()
    let b: Vec<B> = a
    0i64
}
'

expect_check_err "let_vec_i64_to_vec_str_rejected" "E0301" '
pub fn main() -> i64 {
    let a: Vec<i64> = Vec.new()
    let b: Vec<str> = a
    0i64
}
'

expect_check_err "let_option_to_result_rejected" "E0301" '
pub fn main() -> i64 {
    let o: Option<i32> = None
    let r: Result<i32, str> = o
    0i64
}
'

expect_check_err "let_struct_foo_to_bar_rejected" "E0301" '
struct Foo { x: i64 }
struct Bar { y: i64 }
pub fn main() -> i64 {
    let f = Foo { x: 1i64 }
    let b: Bar = f
    0i64
}
'

# 2. Generic type param T must NOT leak as a runtime usize variable!
expect_check_err "generic_type_param_must_not_leak_as_usize_value" "E0302" '
fn leak_tp<T>(x: i64) -> usize {
    let _ = x
    T
}
pub fn main() -> usize { leak_tp(1i64) }
'

# 3. E0406 borrow checks (including cross-module isolation!)
expect_check_err "e0406_missing_mut_at_call_site" "E0406" '
fn inc(mut x: i64) { x += 1i64 }
pub fn main() {
    let mut v = 0i64
    inc(v)
}
'

expect_check_ok "e0406_valid_mut_call" '
fn inc(mut x: i64) { x += 1i64 }
pub fn main() {
    let mut v = 0i64
    inc(mut v)
}
'

expect_check_err "e0402_mut_arg_on_immut_binding" "E0402" '
fn inc(mut x: i64) { x += 1i64 }
pub fn main() {
    let v = 0i64
    inc(mut v)
}
'

mkdir -p "$WORK/mod_iso"
printf 'pub fn foo(mut x: i64) { x += 1i64 }\n' > "$WORK/mod_iso/other.slime"
printf 'mod other\nfn foo(x: i64) -> i64 { x }\npub fn main() -> i64 {\n    let v = 1i64\n    foo(v)\n}\n' > "$WORK/mod_iso/main.slime"
set +e
mod_out="$("$S2" check "$WORK/mod_iso/main.slime" 2>&1)"
mod_rc=$?
set -e
if [ "$mod_rc" -ne 0 ]; then
    fail "e0406_cross_module_isolation" "other.foo(mut) polluted local foo(read): rc=$mod_rc out=$mod_out"
else
    pass "e0406_cross_module_isolation"
fi

# 4. Parser additions, contextual take(x), and malformed syntax
expect_parse_ok "multiline_pipe_pipe" '
pub fn f(a: bool, b: bool) -> bool {
    if a
    || b {
        return true
    }
    false
}
'

expect_parse_ok "nested_gt_gt_and_const_generic" '
struct Ring<T, const N: usize> { buf: Vec<T> }
pub fn g(c: Chan<Vec<u8>>, n: usize, r: Ring<f32, 4>) -> usize { n }
'

expect_parse_ok "comptime_for_and_dyn_field" '
pub fn h(obj: i64) {
    comptime for k in 0usize..2usize {
        let _ = obj.(k)
    }
}
'

expect_parse_ok "forall_test_header" '
test prop_id(forall x: u8, y: u8) {
    assert(x == x && y == y)
}
'

expect_check_ok "contextual_take_call_arg" '
fn take(x: i64) -> i64 { x }
fn id(x: i64) -> i64 { x }
pub fn main() -> i64 { id(take(7i64)) }
'

expect_parse_err "malformed_dyn_field_empty" '
pub fn bad(obj: i64) {
    let _ = obj.()
}
'

echo "SUMMARY: pass=$PASS fail=$FAIL"
[ "$FAIL" -eq 0 ]
