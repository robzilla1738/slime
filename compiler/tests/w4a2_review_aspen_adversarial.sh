#!/usr/bin/env bash
# Blind adversarial review tests for Wave 4A-2 PR #597 (Z03 self-hosted compiler):
# payload enums + match guards, for-in lowering, comptime T.fields scoping and
# module-aware E0406. Written before reading the author's w4a2_enums_for_checks.sh.
#
# Usage: SLIME=/path/to/rust/slime Z03_SLIMEC=/path/to/stage2/slimec bash this.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
S2="${Z03_SLIMEC:-$ROOT/.z03_stage_verify/s2/slimec}"
SLIME="${SLIME:-${SLIME_BIN:-}}"
if [ ! -x "$S2" ] || [ -z "$SLIME" ] || [ ! -x "$SLIME" ]; then
    echo "error: set Z03_SLIMEC=/path/to/stage2/slimec and SLIME=/path/to/rust/slime" >&2
    exit 2
fi
RT="compiler/rt/slime_selfhost_rt.c"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/z03_w4a2_aspen.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

PASS=0
FAIL=0
pass() { echo "  PASS $1"; PASS=$((PASS + 1)); }
fail() { echo "  FAIL $1: $2" >&2; FAIL=$((FAIL + 1)); }

# Runs one program on the stage2 VM, stage2 native (C) and the Rust seed; all three
# must exit 0 and print exactly the expected text.
run_diff() {
    local name="$1" expected="$2" src="$3"
    local p="$WORK/$name.slime"
    printf '%s\n' "$src" > "$p"
    local vm nat rs rc_vm rc_nat rc_rs
    set +e
    rs="$(timeout 30 "$SLIME" run "$p" 2>&1)"; rc_rs=$?
    vm="$(timeout 30 "$S2" run "$p" 2>&1)"; rc_vm=$?
    nat="$(timeout 60 "$S2" build "$p" --rt "$RT" -o "$WORK/${name}_nat" 2>&1)"; rc_nat=$?
    if [ "$rc_nat" -eq 0 ]; then nat="$(timeout 30 "$WORK/${name}_nat" 2>&1)"; rc_nat=$?; fi
    set -e
    if [ "$rc_rs" -ne 0 ] || [ "$rs" != "$expected" ]; then
        fail "$name" "rust reference disagrees with oracle: rc=$rc_rs out=[$rs] want=[$expected]"
    elif [ "$rc_vm" -ne 0 ] || [ "$vm" != "$expected" ]; then
        fail "$name" "stage2 VM: rc=$rc_vm out=[$vm] want=[$expected]"
    elif [ "$rc_nat" -ne 0 ] || [ "$nat" != "$expected" ]; then
        fail "$name" "stage2 native: rc=$rc_nat out=[$nat] want=[$expected]"
    else
        pass "$name"
    fi
}

expect_check_err() {
    local name="$1" code="$2" p="$3"
    local out rc
    set +e
    out="$("$S2" check "$p" 2>&1)"; rc=$?
    set -e
    if [ "$rc" -eq 0 ] || ! printf '%s' "$out" | grep -q "$code"; then
        fail "$name" "expected rc!=0 and $code; got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

expect_check_ok() {
    local name="$1" p="$2"
    local out rc
    set +e
    out="$("$S2" check "$p" 2>&1)"; rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        fail "$name" "expected rc=0; got rc=$rc out=$out"
    else
        pass "$name"
    fi
}

src_file() {
    local name="$1" src="$2"
    printf '%s\n' "$src" > "$WORK/$name.slime"
    echo "$WORK/$name.slime"
}

echo "=== Z03 Wave 4A-2 Blind Adversarial Suite (helium-aspen) ==="

# 1a/1b. Payload enums: 0-, 1-, 2-arg and nested-enum variants; a failing guard must
# fall through to a later arm of the same variant, then to `_`.
run_diff "enum_guard_fallthrough" $'-1\n0\n75\n1000\n-7\n43\n12\n9\n5' '
enum Shape { Empty, Circle(i64), Rect(i64, i64) }
enum Wrap { Nothing, One(Shape), Two(Shape, Shape) }

fn area(s: Shape) -> i64 {
    match s {
        .Circle(r) if r > 10i64 => 1000i64,
        .Circle(r) if r < 0i64 => -1i64,
        .Circle(r) => r * r * 3i64,
        .Rect(w, h) if w == h => 43i64 + w - h,
        .Rect(w, 0i64) => -7i64 + w - w,
        .Rect(w, h) => w * h,
        _ => 0i64,
    }
}

fn nested(w: Wrap) -> i64 {
    match w {
        .One(.Rect(2i64, h)) => h + 10i64,
        .One(.Circle(5i64)) => 9i64,
        .One(_) => 5i64,
        .Two(.Empty, .Empty) => 77i64,
        .Two(_, _) => 88i64,
        .Nothing => 0i64,
    }
}

pub fn main() {
    println(area(Shape.Circle(-3i64)))
    println(area(Shape.Empty))
    println(area(Shape.Circle(5i64)))
    println(area(Shape.Circle(11i64)))
    println(area(Shape.Rect(9i64, 0i64)))
    println(area(Shape.Rect(4i64, 4i64)))
    println(nested(Wrap.One(Shape.Rect(2i64, 2i64))))
    println(nested(Wrap.One(Shape.Circle(5i64))))
    println(nested(Wrap.One(Shape.Circle(6i64))))
}
'

# 1c. Literal sub-pattern short-circuit: first component mismatch must skip the arm
# even when a later component would match; guard sees the bound payload.
run_diff "enum_literal_subpattern_and_guard_binding" $'1\n2\n3\n4\n30' '
enum P { Pair(i64, i64), Solo(i64) }

fn classify(p: P) -> i64 {
    match p {
        .Pair(0i64, 0i64) => 1i64,
        .Pair(0i64, _) => 2i64,
        .Pair(a, b) if a + b == 10i64 => 3i64,
        .Pair(_, _) => 4i64,
        .Solo(x) if x > 100i64 => x,
        .Solo(x) => x * 10i64,
    }
}

pub fn main() {
    println(classify(P.Pair(0i64, 0i64)))
    println(classify(P.Pair(0i64, 5i64)))
    println(classify(P.Pair(3i64, 7i64)))
    println(classify(P.Pair(3i64, 8i64)))
    println(classify(P.Solo(3i64)))
}
'

# 2a. Empty ranges run zero times.
run_diff "for_empty_ranges" $'0\n0\n0\n1\n5' '
pub fn main() {
    let mut n = 0i64
    for i in 5i64..5i64 { n += 1i64 + i - i }
    println(n)
    for i in 5i64..3i64 { n += 1i64 + i - i }
    println(n)
    for i in 5i64..=4i64 { n += 1i64 + i - i }
    println(n)
    for i in 5i64..=5i64 { n += i - 4i64 }
    println(n)
    let mut s = 0i64
    for i in -2i64..3i64 { s += i + 1i64 }
    println(s)
}
'

# 2b. Inclusive ranges that end at the type maximum must not wrap or loop forever.
run_diff "for_inclusive_type_max_no_wrap" $'3\n9223372036854775807\n3\n255\n1' '
pub fn main() {
    let mut n = 0i64
    let mut last = 0i64
    for i in 9223372036854775805i64..=9223372036854775807i64 {
        n += 1i64
        last = i
    }
    println(n)
    println(last)
    let mut c = 0i64
    let mut lb: u8 = 0u8
    for b in 253u8..=255u8 {
        c += 1i64
        lb = b
    }
    println(c)
    println(lb)
    let mut k = 0i64
    for b in 255u8..=255u8 { k += 1i64 + (b - b).to_i64() }
    println(k)
}
'

# 2c. Nested for over arrays and Vec with continue/break/early return.
run_diff "for_nested_break_continue_return" $'15\n7\n-1\n12\n4' '
fn find_pair(xs: [i64; 5], target: i64) -> i64 {
    for a in xs {
        for b in xs {
            if a == b { continue }
            if a + b == target { return a * 10i64 + b }
        }
    }
    -1i64
}

pub fn main() {
    let xs: [i64; 5] = [1i64, 2i64, 3i64, 4i64, 5i64]
    println(find_pair(xs, 6i64))
    let mut v: Vec<i64> = Vec.new()
    v.push(1i64)
    v.push(2i64)
    v.push(4i64)
    v.push(8i64)
    let mut s = 0i64
    for x in v {
        if x == 8i64 { break }
        s += x
    }
    println(s)
    println(find_pair(xs, 100i64))
    let mut odd = 0i64
    for i in 0i64..10i64 {
        if i % 2i64 == 0i64 { continue }
        if i > 7i64 { break }
        odd += i
    }
    println(odd - 4i64)
    let mut outer = 0i64
    for i in 0i64..4i64 {
        for j in 0i64..100i64 {
            if j > 0i64 { break }
            outer += 1i64 + i - i
        }
    }
    println(outer)
}
'

# 2d. Range bounds are evaluated exactly once; `continue` in an inner while targets
# the while; full u8 domain and reversed inclusive at the max.
run_diff "for_bounds_once_and_inner_continue" $'b\n3\n6\n256\n0\n3' '
fn bound() -> i64 {
    println("b")
    3i64
}

pub fn main() {
    let mut n = 0i64
    for i in 0i64..bound() { n += 1i64 + i - i }
    println(n)
    let mut t = 0i64
    for i in 0i64..3i64 {
        let mut j = 0i64
        while j < 3i64 {
            j += 1i64
            if j == 2i64 { continue }
            t += 1i64 + i - i
        }
    }
    println(t)
    let mut all = 0i64
    for b in 0u8..=255u8 { all += 1i64 + (b - b).to_i64() }
    println(all)
    let mut rev = 0i64
    for b in 255u8..=254u8 { rev += 1i64 + (b - b).to_i64() }
    println(rev)
    let i = 3i64
    for i in 0i64..10i64 { let _ = i }
    println(i)
}
'

# 1d. Enum values with struct and String payloads, stored in a Vec and matched in a loop.
# (A `str` payload is rejected by the Rust reference with E_BORROW_ESCAPE.)
run_diff "enum_struct_str_payload_in_vec" $'pt\nname\nslime\nnone\npt\n21' '
struct Pt { x: i64, y: i64 }
enum Item { Point(Pt), Name(String), Nothing }

fn show(it: Item) -> i64 {
    match it {
        .Point(p) => {
            println("pt")
            p.x + p.y
        }
        .Name(s) => {
            println("name")
            println(s)
            0i64
        }
        .Nothing => {
            println("none")
            0i64
        }
    }
}

pub fn main() {
    let mut v: Vec<Item> = Vec.new()
    v.push(Item.Point(Pt { x: 1i64, y: 2i64 }))
    v.push(Item.Name(String.from("slime")))
    v.push(Item.Nothing)
    v.push(Item.Point(Pt { x: 8i64, y: 10i64 }))
    let mut sum = 0i64
    for it in v { sum += show(it) }
    println(sum)
}
'

# 3a. A type parameter is not a runtime value.
expect_check_err "leak_type_param_as_value" "E0302" "$(src_file leak '
fn leak<T>(x: i64) -> usize {
    let _ = x
    T
}
pub fn main() -> usize { leak(1i64) }
')"

# 3b. Runtime (non-comptime) `for f in T.fields` stays rejected.
expect_check_err "runtime_for_t_fields_rejected" "E0302" "$(src_file rt_fields '
fn count<T>(v: T) -> usize {
    let _ = v
    let mut n = 0usize
    for f in T.fields { n += 1usize }
    n
}
pub fn main() -> usize { count(1i64) }
')"

# 3c. `comptime for f in U.fields` with an undeclared U stays rejected.
expect_check_err "comptime_for_undeclared_u_fields_rejected" "E0302" "$(src_file undecl_fields '
fn count<T>(v: T) -> usize {
    let _ = v
    let mut n = 0usize
    comptime for f in U.fields { n += 1usize }
    n
}
pub fn main() -> usize { count(1i64) }
')"

# 3c control: declared T in a comptime loop is accepted.
expect_check_ok "comptime_for_declared_t_fields_ok" "$(src_file decl_fields '
fn count<T>(v: T) -> usize {
    let _ = v
    let mut n = 0usize
    comptime for f in T.fields { n += 1usize }
    n
}
pub fn main() -> usize { count(1i64) }
')"

# 3d. Two modules export `f` with different parameter modes; E0406 must follow the
# module actually named by `use`, regardless of declaration order.
mkdir -p "$WORK/use_b" "$WORK/use_a"
for d in use_b use_a; do
    printf 'pub fn f(mut x: i64) { x += 1i64 }\n' > "$WORK/$d/a.slime"
    printf 'pub fn f(x: i64) -> i64 { x }\n' > "$WORK/$d/b.slime"
done
printf 'mod a\nmod b\nuse b.{f}\npub fn main() {\n    let mut v = 1i64\n    let _ = f(v)\n    v += 1i64\n}\n' > "$WORK/use_b/main.slime"
printf 'mod a\nmod b\nuse a.{f}\npub fn main() {\n    let mut v = 1i64\n    f(v)\n}\n' > "$WORK/use_a/main.slime"
expect_check_ok "use_b_f_read_param_no_e0406" "$WORK/use_b/main.slime"
expect_check_err "use_a_f_mut_param_e0406" "E0406" "$WORK/use_a/main.slime"

# Same pair with modules declared in the opposite order.
mkdir -p "$WORK/use_b_rev"
cp "$WORK/use_b/a.slime" "$WORK/use_b/b.slime" "$WORK/use_b_rev/"
printf 'mod b\nmod a\nuse b.{f}\npub fn main() {\n    let mut v = 1i64\n    let _ = f(v)\n    v += 1i64\n}\n' > "$WORK/use_b_rev/main.slime"
expect_check_ok "use_b_f_read_param_no_e0406_reversed" "$WORK/use_b_rev/main.slime"

echo "SUMMARY: pass=$PASS fail=$FAIL"
[ "$FAIL" -eq 0 ]
