#!/usr/bin/env bash
# Wave 4A-2 focused checks for the self-hosted compiler (`compiler/`, `slimec`):
# - payload enums (`Enum.Var(args)`, `.Var(args)`, nested payload patterns,
#   literal sub-patterns, match guards) executed on the pure-Slime VM, on
#   native code from the C11 backend, and on the Rust `slime` reference;
# - `for` over `lo..hi`, `lo..=hi` (incl. ending at the type maximum), fixed
#   arrays, and `Vec<T>`, with `break` / `continue` / early `return`;
# - sound `comptime for f in T.fields` scoping (type parameter only, never a
#   runtime value) with `E0302` negative controls;
# - `E0406` callee lookup through `use` resolved to the imported module.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SLIME="${SLIME:-}"
S2="${Z03_SLIMEC:-}"
CC="${SLIMEC_CC:-$(command -v clang || command -v cc)}"
if [ -z "$SLIME" ] || [ ! -x "$SLIME" ] || [ -z "$S2" ] || [ ! -x "$S2" ]; then
    echo "error: set SLIME=/path/to/slime (Rust reference) and Z03_SLIMEC=/path/to/stage2/slimec" >&2
    exit 2
fi
cd "$ROOT"
TMP="$(mktemp -d "$ROOT/.z03_w4a2.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
pass=0

# Runs one program on the VM, as a native executable, and on Rust `slime`;
# all three must succeed with byte-identical stdout equal to `expected`.
run3() {
    local name="$1" expected="$2" src="$3"
    local p="$TMP/$name.slime"
    printf '%s\n' "$src" > "$p"
    local vm nat rs
    vm="$("$S2" run "$p")"
    SLIMEC_CC="$CC" "$S2" build "$p" --rt compiler/rt/slime_selfhost_rt.c -o "$TMP/${name}_nat" >/dev/null
    nat="$("$TMP/${name}_nat")"
    rs="$("$SLIME" run "$p")"
    if [ "$vm" != "$rs" ] || [ "$nat" != "$rs" ] || [ "$rs" != "$expected" ]; then
        echo "FAIL $name" >&2
        echo "  vm : $(printf '%s' "$vm" | tr '\n' '|')" >&2
        echo "  nat: $(printf '%s' "$nat" | tr '\n' '|')" >&2
        echo "  rs : $(printf '%s' "$rs" | tr '\n' '|')" >&2
        echo "  exp: $(printf '%s' "$expected" | tr '\n' '|')" >&2
        exit 1
    fi
    echo "  PASS $name -> $(printf '%s' "$rs" | tr '\n' '|')"
    pass=$((pass + 1))
}

# All three engines must trap (non-zero exit).
trap3() {
    local name="$1" src="$2"
    local p="$TMP/$name.slime"
    printf '%s\n' "$src" > "$p"
    set +e
    "$S2" run "$p" >/dev/null 2>&1; local vrc=$?
    SLIMEC_CC="$CC" "$S2" build "$p" --rt compiler/rt/slime_selfhost_rt.c -o "$TMP/${name}_nat" >/dev/null 2>&1
    "$TMP/${name}_nat" >/dev/null 2>&1; local nrc=$?
    "$SLIME" run "$p" >/dev/null 2>&1; local rrc=$?
    set -e
    if [ "$vrc" -eq 0 ] || [ "$nrc" -eq 0 ] || [ "$rrc" -eq 0 ]; then
        echo "FAIL trap $name: vm_rc=$vrc nat_rc=$nrc rs_rc=$rrc" >&2
        exit 1
    fi
    echo "  PASS trap $name -> vm_rc=$vrc nat_rc=$nrc rs_rc=$rrc"
    pass=$((pass + 1))
}

expect_check() {
    local name="$1" code="$2" path="$3"
    set +e
    local out
    out="$("$S2" check "$path" 2>&1)"
    local rc=$?
    set -e
    if [ "$code" = "ok" ]; then
        if [ "$rc" -ne 0 ]; then echo "FAIL $name: expected clean check, got rc=$rc $out" >&2; exit 1; fi
    elif [ "$rc" -eq 0 ] || ! printf '%s' "$out" | grep -q "\"$code\""; then
        echo "FAIL $name: expected $code, got rc=$rc $out" >&2
        exit 1
    fi
    echo "  PASS $name -> $code"
    pass=$((pass + 1))
}

echo "=== payload enums (VM == native == Rust) ==="
run3 enum_basic $'0\n42\n7\n5\n7\n9\n10' 'enum Val {
    Empty,
    Num(i64),
    Pair(i64, i64),
    Text(String),
}

fn score(v: Val) -> i64 {
    match v {
        .Empty => 0i64,
        .Num(n) => n * 2i64,
        .Pair(a, b) => a - b,
        .Text(s) => s.len().to_i64(),
    }
}

pub fn main() {
    println(score(Val.Empty))
    println(score(Val.Num(21i64)))
    println(score(Val.Pair(10i64, 3i64)))
    println(score(Val.Text(String.from("slime"))))
    let v = Val.Pair(7i64, 9i64)
    match v {
        Val.Pair(x, y) => {
            println(x)
            println(y)
        }
        _ => println(-1i64),
    }
    let w: Val = .Num(5i64)
    println(score(w))
}'
run3 enum_guard $'100\n242\n7\n1004\n15\n-1' 'enum Shape {
    Dot,
    Line(i32),
    Rect(i32, i32),
}

fn classify(s: Shape) -> i32 {
    match s {
        .Line(0i32) => 100i32,
        .Line(n) if n > 10i32 => 200i32 + n,
        .Line(n) => n,
        .Rect(w, h) if w == h => 1000i32 + w,
        .Rect(w, h) => w * h,
        .Dot => -1i32,
    }
}

pub fn main() {
    println(classify(Shape.Line(0i32)))
    println(classify(Shape.Line(42i32)))
    println(classify(Shape.Line(7i32)))
    println(classify(Shape.Rect(4i32, 4i32)))
    println(classify(Shape.Rect(3i32, 5i32)))
    println(classify(Shape.Dot))
}'
run3 enum_nested $'1000\n12\n42\n7\n-7' 'enum Outer {
    In(Inner),
    Pt(Point),
    Z,
}

enum Inner {
    A(i64),
    B(i64, i64),
}

struct Point {
    x: i64,
    y: i64,
}

fn eval(o: Outer) -> i64 {
    match o {
        .In(.A(0i64)) => 1000i64,
        .In(.A(n)) => n,
        .In(.B(a, b)) => a * b,
        .Pt(p) => p.x + p.y,
        .Z => -7i64,
    }
}

pub fn main() {
    println(eval(Outer.In(Inner.A(0i64))))
    println(eval(Outer.In(Inner.A(12i64))))
    println(eval(Outer.In(Inner.B(6i64, 7i64))))
    println(eval(Outer.Pt(Point { x: 3i64, y: 4i64 })))
    println(eval(Outer.Z))
}'

echo "=== for-in lowering (VM == native == Rust) ==="
run3 for_range $'25\n15\n0\n255\n6\n84\n15' 'pub fn main() {
    let mut s = 0i64
    for i in 0i64..10i64 {
        if i == 3i64 { continue }
        if i == 8i64 { break }
        s += i
    }
    println(s)
    let mut t = 0i32
    for j in 1i32..=5i32 { t += j }
    println(t)
    let mut e = 0i64
    for k in 5i64..2i64 { e += k }
    println(e)
    let mut cnt = 0u32
    for q in 250u8..=255u8 {
        cnt += 1u32
        if q == 255u8 { println(q) }
    }
    println(cnt)
    let mut nest = 0i64
    for a in 0i64..4i64 {
        for b in a..4i64 {
            if b == 2i64 { continue }
            nest += a * 10i64 + b
        }
    }
    println(nest)
    let n = 6usize
    let mut u = 0usize
    for z in 0..n { u += z }
    println(u)
}'
run3 for_bounds $'9223372036854775807\n3\n19\n8\n-1\n5\n1' 'fn first_over(xs: [i64; 5], limit: i64) -> i64 {
    for x in xs {
        if x > limit { return x }
    }
    -1i64
}

pub fn main() {
    let mut c = 0i64
    for i in 9223372036854775805i64..=9223372036854775807i64 {
        c += 1i64
        if i == 9223372036854775807i64 { println(i) }
    }
    println(c)
    let mut s = 0i32
    for k in -3i32..3i32 { s += k * k }
    println(s)
    let arr = [3i64, 8i64, 1i64, 9i64, 4i64]
    println(first_over(arr, 5i64))
    println(first_over(arr, 50i64))
    let mut names: Vec<String> = Vec.new()
    names.push(String.from("ab"))
    names.push(String.from("cde"))
    let mut total = 0usize
    for nm in names { total += nm.len() }
    println(total)
    let mut steps = 0u8
    for b in 0u8..=0u8 { steps += 1u8 }
    println(steps)
}'
run3 for_collections $'456\n10\n42' 'enum Op {
    Add(i64),
    Mul(i64),
    Reset,
}

pub fn main() {
    let xs = [4i64, 5i64, 6i64]
    let mut acc = 0i64
    for x in xs { acc = acc * 10i64 + x }
    println(acc)
    let mut v: Vec<i64> = Vec.new()
    v.push(1i64)
    v.push(2i64)
    v.push(3i64)
    let mut w = 0i64
    for y in v {
        if y == 2i64 { continue }
        w += y * y
    }
    println(w)
    let mut ops: Vec<Op> = Vec.new()
    ops.push(Op.Add(5i64))
    ops.push(Op.Mul(3i64))
    ops.push(Op.Reset)
    ops.push(Op.Add(7i64))
    ops.push(Op.Mul(6i64))
    let mut r = 0i64
    for op in ops {
        match op {
            .Add(k) => { r = r + k }
            .Mul(k) => { r = r * k }
            .Reset => { r = 0i64 }
        }
    }
    println(r)
}'
trap3 for_body_overflow 'pub fn main() {
    let mut t = 250u8
    for i in 0i32..10i32 { t += 1u8 }
    println(t)
}'
trap3 enum_payload_overflow 'enum V {
    N(i32),
}

pub fn main() {
    let v = V.N(2147483647i32)
    match v {
        .N(n) => println(n + 1i32),
    }
}'

echo "=== comptime T.fields scoping and checker soundness ==="
for f in std/cli.slime std/toml.slime std/xml.slime std/yaml.slime; do
    expect_check "comptime_fields $f" ok "$f"
done
printf '%s\n' 'fn leak<T>(x: i64) -> usize { T }' 'pub fn main() { println(leak(1i64)) }' > "$TMP/leak.slime"
expect_check leak_type_param_value E0302 "$TMP/leak.slime"
printf '%s\n' 'struct P { a: i64 }' 'fn names<T>(v: T) -> i64 {' '    let mut n = 0i64' '    for f in T.fields { n += 1i64 }' '    n' '}' 'pub fn main() { println(names(P { a: 1i64 })) }' > "$TMP/runtime_fields.slime"
expect_check runtime_for_over_type_fields E0302 "$TMP/runtime_fields.slime"
printf '%s\n' 'struct P { a: i64 }' 'fn names<T>(v: T) -> i64 {' '    let mut n = 0i64' '    comptime for f in U.fields { n += 1i64 }' '    n' '}' 'pub fn main() { println(names(P { a: 1i64 })) }' > "$TMP/undeclared_fields.slime"
expect_check comptime_fields_of_undeclared_param E0302 "$TMP/undeclared_fields.slime"
printf '%s\n' 'pub fn main() {' '    let mut s = 0i64' '    for i in 0i32..5i64 { s += 1i64 }' '    println(s)' '}' > "$TMP/range_mismatch.slime"
expect_check range_bound_type_mismatch E0301 "$TMP/range_mismatch.slime"
printf '%s\n' 'pub fn main() {' '    let xs = [1i64, 2i64]' '    for x in xs {' '        let y: bool = x' '    }' '}' > "$TMP/elem_type.slime"
expect_check for_element_is_typed E0301 "$TMP/elem_type.slime"
printf '%s\n' 'enum V { N(i64) }' 'pub fn main() {' '    let v = V.N(1i64)' '    match v {' '        .N(n) => { let b: bool = n }' '    }' '}' > "$TMP/payload_type.slime"
expect_check payload_binding_is_typed E0301 "$TMP/payload_type.slime"

echo "=== type / module namespaces, const generics, nested arrays ==="
for f in std/msgpack.slime std/protobuf.slime std/wire.slime std/simd.slime std/str.slime packages/tensor/src/layout.slime; do
    expect_check "namespace_or_const_generic $f" ok "$f"
done
printf '%s\n' 'pub fn main() {' '    let x = f32' '}' > "$TMP/prim_value.slime"
expect_check primitive_type_is_not_a_value E0302 "$TMP/prim_value.slime"
printf '%s\n' 'fn pick<const N: usize>(x: i64) -> bool { N }' 'pub fn main() { println(pick(1i64)) }' > "$TMP/const_typed.slime"
expect_check const_generic_is_typed_value E0301 "$TMP/const_typed.slime"
printf '%s\n' 'fn corner(m: [[f64; 2]; 2]) -> f64 { m[1][0] }' 'fn bad(m: [[f64; 2]; 2]) -> bool { m[1][0] }' 'pub fn main() {}' > "$TMP/nested_arr.slime"
expect_check nested_array_element_type E0301 "$TMP/nested_arr.slime"
mkdir -p "$TMP/mq"
printf '%s\n' 'pub fn twice(x: i64) -> i64 { x * 2i64 }' > "$TMP/mq/util.slime"
printf '%s\n' 'mod util' 'pub fn main() {' '    let a: i64 = util.twice(2i64)' '    println(a)' '}' > "$TMP/mq/ok.slime"
printf '%s\n' 'mod util' 'pub fn main() {' '    println(util.thrice(2i64))' '}' > "$TMP/mq/missing.slime"
printf '%s\n' 'mod util' 'pub fn main() {' '    let b: bool = util.twice(2i64)' '}' > "$TMP/mq/typed.slime"
expect_check module_qualified_call ok "$TMP/mq/ok.slime"
expect_check module_qualified_missing_fn E0302 "$TMP/mq/missing.slime"
expect_check module_qualified_call_is_typed E0301 "$TMP/mq/typed.slime"

echo "=== E0406 through use resolves the imported module ==="
mkdir -p "$TMP/um"
printf '%s\n' 'pub fn foo(mut x: i64) -> i64 {' '    x += 1i64' '    x' '}' > "$TMP/um/a.slime"
printf '%s\n' 'pub fn foo(x: i64) -> i64 { x }' > "$TMP/um/b.slime"
printf '%s\n' 'mod a' 'mod b' 'use b.{foo}' 'pub fn main() {' '    let x = 1i64' '    println(foo(x))' '}' > "$TMP/um/use_b.slime"
printf '%s\n' 'mod a' 'mod b' 'use a.{foo}' 'pub fn main() {' '    let mut x = 1i64' '    println(foo(x))' '}' > "$TMP/um/use_a_missing_mut.slime"
printf '%s\n' 'mod a' 'mod b' 'use crate.a.{foo}' 'pub fn main() {' '    let mut x = 1i64' '    println(foo(mut x))' '}' > "$TMP/um/use_a_mut.slime"
printf '%s\n' 'mod a' 'mod b' 'use {b.{foo}}' 'pub fn main() {' '    let x = 1i64' '    println(foo(x))' '}' > "$TMP/um/use_nested_b.slime"
expect_check use_read_param_module ok "$TMP/um/use_b.slime"
expect_check use_mut_param_module_missing_mut E0406 "$TMP/um/use_a_missing_mut.slime"
expect_check use_mut_param_module_with_mut ok "$TMP/um/use_a_mut.slime"
expect_check use_nested_group ok "$TMP/um/use_nested_b.slime"

echo "SUMMARY: pass=$pass fail=0"
echo "ALL W4A2 ENUM/FOR CHECKS PASSED"
