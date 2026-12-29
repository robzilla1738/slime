//! Each pair goes through both generated Slime source and directly built MIR.
//! Compare the exact output bits OR trap class with Rust's integer operations.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::*;
use slime_vm::{Value, Vm, VmError};
use std::{fmt::Write, fs, process::Command};

const OPS: [(BinOp, &str); 16] = [
    (BinOp::CheckedAdd, "+"),
    (BinOp::CheckedSub, "-"),
    (BinOp::CheckedMul, "*"),
    (BinOp::CheckedDiv, "/"),
    (BinOp::CheckedRem, "%"),
    (BinOp::Shl, "<<"),
    (BinOp::Shr, ">>"),
    (BinOp::WrapAdd, "wrapping_add"),
    (BinOp::WrapSub, "wrapping_sub"),
    (BinOp::WrapMul, "wrapping_mul"),
    (BinOp::SatAdd, "saturating_add"),
    (BinOp::SatSub, "saturating_sub"),
    (BinOp::SatMul, "saturating_mul"),
    (BinOp::BitAnd, "&"),
    (BinOp::BitOr, "|"),
    (BinOp::BitXor, "^"),
];
const TYPES: [(Type, &str); 4] = [
    (Type::I32, "i32"),
    (Type::U32, "u32"),
    (Type::I64, "i64"),
    (Type::U64, "u64"),
];
const SLOTS: usize = OPS.len() * TYPES.len();

fn width(ty: &Type) -> u32 {
    ty.int_bit_width().expect("integer")
}
fn rhs_type(ty: &Type, op: BinOp) -> Type {
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        Type::U32
    } else {
        ty.clone()
    }
}

fn programs() -> (Module, Vec<String>) {
    let mut src = String::new();
    let mut names = Vec::new();
    for (ty, name) in TYPES {
        for (op, token) in OPS {
            let expr = if token.contains('_') {
                format!("x.{token}(y)")
            } else {
                format!("x {token} y")
            };
            let rhs = if rhs_type(&ty, op) == ty { name } else { "u32" };
            let f = format!("p{}", names.len());
            writeln!(
                src,
                "pub fn {f}(x: {name}, y: {rhs}) -> {name} {{ {expr} }}"
            )
            .expect("source");
            names.push(f);
        }
    }
    let mut m = compile_to_mir("words", &src).expect("lower words");
    let span = Span::synthetic();
    for (ty, _) in TYPES {
        for (op, _) in OPS {
            let name = format!("p{}", names.len());
            let mut f = Function::new(name.clone(), ty.clone(), span);
            f.is_pub = true;
            let x = f.add_param("x", ty.clone(), false, span);
            let y = f.add_param("y", rhs_type(&ty, op), false, span);
            let z = f.add_local("result", ty.clone(), false, span);
            let entry = f.add_block();
            f.block_mut(entry).push(Statement::Assign {
                place: Place::local(z),
                rvalue: Rvalue::BinaryOp {
                    op,
                    lhs: Operand::copy_local(x),
                    rhs: Operand::copy_local(y),
                },
                span,
            });
            f.block_mut(entry).set_term(Terminator::Return {
                value: Operand::copy_local(z),
                span,
            });
            let id = m.add_function(f);
            m.entry_points.push(id);
            names.push(name);
        }
    }
    verify_all(&mut m).expect("verify words");
    (m, names)
}

fn typed(ty: &Type, bits: u64) -> Value {
    match ty {
        Type::I32 => Value::I32(bits as i32),
        Type::U32 => Value::U32(bits as u32),
        Type::I64 => Value::I64(bits as i64),
        Type::U64 => Value::U64(bits),
        _ => unreachable!(),
    }
}
fn bits(v: Value) -> u64 {
    match v {
        Value::I32(n) => n as u32 as u64,
        Value::U32(n) => n as u64,
        Value::I64(n) => n as u64,
        Value::U64(n) => n,
        other => panic!("expected word, got {other:?}"),
    }
}

// Use Rust's typed checked operations. In particular MIN % -1 is overflow,
// whereas x % 0 and x / 0 are both division-by-zero traps.
fn expected(ty: &str, op: BinOp, a: u64, b: u64) -> Result<u64, TrapCode> {
    macro_rules! eval {
        ($t:ty, $u:ty) => {{
            let (x, y) = (a as $t, b as $t);
            match op {
                BinOp::CheckedAdd => x.checked_add(y),
                BinOp::CheckedSub => x.checked_sub(y),
                BinOp::CheckedMul => x.checked_mul(y),
                BinOp::CheckedDiv | BinOp::CheckedRem if y == 0 => {
                    return Err(TrapCode::DivideByZero)
                }
                BinOp::CheckedDiv => x.checked_div(y),
                BinOp::CheckedRem => x.checked_rem(y),
                BinOp::Shl => x.checked_shl(b as u32),
                BinOp::Shr => x.checked_shr(b as u32),
                BinOp::WrapAdd => Some(x.wrapping_add(y)),
                BinOp::WrapSub => Some(x.wrapping_sub(y)),
                BinOp::WrapMul => Some(x.wrapping_mul(y)),
                BinOp::SatAdd => Some(x.saturating_add(y)),
                BinOp::SatSub => Some(x.saturating_sub(y)),
                BinOp::SatMul => Some(x.saturating_mul(y)),
                BinOp::BitAnd => Some(x & y),
                BinOp::BitOr => Some(x | y),
                BinOp::BitXor => Some(x ^ y),
                _ => unreachable!(),
            }
            .map(|v| v as $u as u64)
            .ok_or(TrapCode::IntegerOverflow)
        }};
    }
    match ty {
        "i8" => eval!(i8, u32),
        "i16" => eval!(i16, u32),
        "u8" => eval!(u8, u32),
        "u16" => eval!(u16, u32),
        "i32" => eval!(i32, u32),
        "u32" => eval!(u32, u32),
        "i64" => eval!(i64, u64),
        "u64" => eval!(u64, u64),
        _ => unreachable!(),
    }
}

fn draw(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn corpus(m: &Module, names: &[String]) -> String {
    let mut vm = Vm::new(m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    let mut text = String::new();
    let count =
        std::env::var("SLIME_FUZZ_CASES").map_or(10_000, |s| s.parse::<usize>().expect("count"));
    assert!(count > 0);
    let mut seed = 0x51_1d_e0_03_04;
    let mut traps = [0usize; 2];
    for n in 0..count {
        let slot = n % SLOTS;
        let round = n / SLOTS;
        let ty = &TYPES[slot / OPS.len()].0;
        let op = OPS[slot % OPS.len()].0;
        let rhs = rhs_type(ty, op);
        let w = u64::from(width(ty));
        let sign = 1u64 << (w - 1);
        let edges = [
            0,
            1,
            2,
            w - 1,
            w,
            w + 1,
            sign - 1,
            sign,
            u64::MAX - 1,
            u64::MAX,
        ];
        let (a, b) = if round < edges.len() * edges.len() {
            (edges[round / edges.len()], edges[round % edges.len()])
        } else {
            let x = draw(&mut seed);
            let y = draw(&mut seed);
            match round % 4 {
                0 => (x, y & (w - 1)),
                1 => (x, y % 5),
                2 => (x >> (w / 2), y >> (w / 2)),
                _ => (x, y),
            }
        };
        let x = bits(typed(ty, a));
        let y = bits(typed(&rhs, b));
        let want = expected(TYPES[slot / OPS.len()].1, op, x, y);
        let (code, value) = match want {
            Ok(v) => (0, v),
            Err(c) => {
                traps[usize::from(c == TrapCode::DivideByZero)] += 1;
                (c as u32, 0)
            }
        };
        for i in [slot, slot + SLOTS] {
            let name = &names[i];
            let args = vec![typed(ty, x), typed(&rhs, y)];
            let v = match vm.call_by_name(name, args.clone()) {
                Ok(v) => Ok(bits(v)),
                Err(VmError::Trap { code, .. }) => Err(code),
                Err(e) => panic!("{e}"),
            };
            let j = match jit.call_by_name(name, args) {
                Ok(v) => Ok(bits(v)),
                Err(CraneliftError::Trap { code, .. }) => Err(code),
                Err(e) => panic!("{e}"),
            };
            assert_eq!(v, want, "VM case {n} {name} {ty:?} {op:?}({x},{y})");
            assert_eq!(j, want, "JIT case {n} {name} {ty:?} {op:?}({x},{y})");
            writeln!(text, "{i} {x} {y} {code} {value} {w} {}", width(&rhs)).expect("inputs");
        }
    }
    eprintln!(
        "words: {count} pairs per frontend, overflow={}, division by zero={}",
        traps[0], traps[1]
    );
    text
}

// Only the test harness substitutes a returning-to-harness trap handler.
// No Slime frame resumes after a trap. These cases own no heap resources.
fn native_driver(m: &Module, names: &[String]) -> String {
    let mut declarations = String::from(
        r#"
#include <inttypes.h>
#include <setjmp.h>
#include <stdio.h>
#if defined(_WIN32)
/* UCRT longjmp unwinds with RtlUnwindEx, which fails with
   STATUS_BAD_FUNCTION_TABLE (0xC00000FF) across generated frames that have no
   unwind tables. Clang's builtin setjmp/longjmp restores the saved
   register/stack context directly without walking frames. */
static void *boundary[5];
#define WORD_SETJMP() __builtin_setjmp(boundary)
#define WORD_LONGJMP() __builtin_longjmp(boundary, 1)
#else
static jmp_buf boundary;
#define WORD_SETJMP() setjmp(boundary)
#define WORD_LONGJMP() longjmp(boundary, 1)
#endif
static int trap;
_Noreturn void record_word_trap(int32_t code) {
    trap=code;
    WORD_LONGJMP();
}
"#,
    );
    let mut cases = String::new();
    for (i, name) in names.iter().enumerate() {
        let f = m.func_by_name(name).expect("function");
        let ty = &f.locals[0].ty;
        let rhs = &f.locals[1].ty;
        assert_eq!(ty, &f.ret_ty);
        let ctype = |t: &Type| {
            format!(
                "{}int{}_t",
                if t.is_unsigned_int() { "u" } else { "" },
                width(t)
            )
        };
        let (a, b) = (ctype(ty), ctype(rhs));
        writeln!(declarations, "extern {a} {name}({a},{b});").expect("prototype");
        writeln!(
            cases,
            "case {i}: return (uint{}_t){name}(({a})x,({b})y);",
            width(ty)
        )
        .expect("case");
    }
    format!(
        r#"{declarations}
static uint64_t call(int slot, uint64_t x, uint64_t y) {{
    trap=0;
    if (WORD_SETJMP()) return 0;
    switch(slot) {{
        {cases}
        default: abort();
    }}
}}
int main(void) {{
    int slot, code, w, rw;
    uint64_t x,y,want;
    size_t n=0;
    while(scanf("%d %" SCNu64 " %" SCNu64 " %d %" SCNu64 " %d %d", &slot,&x,&y,&code,&want,&w,&rw)==7) {{
        uint64_t got=call(slot,x,y);
        if (trap!=code || got!=want) {{
            fprintf(stderr,"row %zu p%d(%" PRIu64 ",%" PRIu64 ") expected %d/%" PRIu64 " got %d/%" PRIu64 "\n",n,slot,x,y,code,want,trap,got);
            return 1;
        }}
        n++;
    }}
    printf("%zu\n",n);
    return ferror(stdin) || !feof(stdin);
}}"#
    )
}

const WASM: &str = r#"
const fs=require('fs');
const m=new WebAssembly.Module(fs.readFileSync(process.argv[1]));
if(WebAssembly.Module.imports(m).length) throw Error('unexpected import');
const e=new WebAssembly.Instance(m).exports;
const data=new DataView(e.memory.buffer), ptr=e.__slime_trap_code.value;
const arg=(x,w)=>w==='32'?Number(x):BigInt(x);
const lines=fs.readFileSync(0,'utf8').trim().split('\n');
for (const [n,line] of lines.entries()) {
    const [i,x,y,code,want,w,rw]=line.split(' ');
    data.setUint32(ptr,0,true);
    let actual;
    try { actual=e['p'+i](arg(x,w),arg(y,rw)); }
    catch(err) {
        const trap=data.getUint32(ptr,true);
        if (!(err instanceof WebAssembly.RuntimeError) || !trap || trap!==Number(code))
            throw Error('row '+n+' '+line+' trap '+trap+' '+err);
        continue;
    }
    if (+code || BigInt.asUintN(Number(w),BigInt(actual))!==BigInt(want))
        throw Error('row '+n+' '+line+' returned '+actual);
}
console.log(lines.length);
"#;

#[test]
fn checked_words_and_traps_on_all_backends() {
    let (m, names) = programs();
    let inputs = corpus(&m, &names);
    run_compiled("words", &m, &names, &inputs);
}

fn run_compiled(label: &str, m: &Module, names: &[String], inputs: &str) {
    let dir = std::env::temp_dir().join(format!("slime-{label}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let file = dir.join("inputs");
    fs::write(&file, inputs).expect("inputs");
    let driver = native_driver(m, names);
    for (target, opt_level) in [
        (Target::Native, OptLevel::O0),
        (Target::Native, OptLevel::O3),
        (Target::Wasm32, OptLevel::O3),
    ] {
        let opts = CodegenOptions {
            target,
            opt_level,
            wasm_exports: names.to_vec(),
            ..Default::default()
        };
        let ir = emit_module(m, &opts).expect("emit").llvm_ir;
        let mut cmd = if target == Target::Native {
            if label == "words" {
                assert!(ir.contains("call void @__slime_trap("));
            }
            let ir = ir.replace("@__slime_trap(", "@record_word_trap(");
            let artifact =
                compile_native(&ir, &dir.join("words"), &opts, Some(&driver)).expect("link");
            Command::new(artifact.path)
        } else {
            let artifact = compile_wasm(&ir, &dir.join("words.wasm"), &opts).expect("link");
            let mut node = Command::new("node");
            node.arg("-e").arg(WASM).arg(artifact.path);
            node
        };
        let out = cmd
            .stdin(fs::File::open(&file).expect("stdin"))
            .output()
            .expect("execute");
        assert!(
            out.status.success(),
            "{target:?} {opt_level:?} {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).expect("stdout").trim(),
            inputs.lines().count().to_string()
        );
    }
    fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn fallible_methods_return_none_instead_of_trapping() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (ty, t) in TYPES.into_iter().chain(NARROW_TYPES) {
        let w = t[1..].parse::<u32>().expect("width");
        let min = 1u64 << (w - 1);
        let edges = [
            0,
            1,
            2,
            3,
            min - 1,
            min,
            min + 1,
            u64::MAX - 1,
            u64::MAX,
            1u64 << (w / 2),
        ]
        .map(|x| match t {
            "i8" => x as i8 as u32 as u64,
            "i16" => x as i16 as u32 as u64,
            "u8" => x as u8 as u64,
            "u16" => x as u16 as u64,
            _ => x,
        });
        for (index, method) in [
            "checked_add",
            "checked_sub",
            "checked_mul",
            "checked_div",
            "checked_rem",
        ]
        .iter()
        .enumerate()
        {
            let op = OPS[index].0;
            // Check tag and payload separately so Some(0) cannot pass as None.
            for tag in [true, false] {
                let i = names.len();
                let name = format!("p{i}");
                let some = if tag { format!("1{t}") } else { "v".into() };
                writeln!(src,"pub fn {name}(x: {t}, y: {t}) -> {t} {{ match x.{method}(y) {{ Some(v) => {some}, None => 0{t}, }} }}").expect("source");
                names.push(name);
                for x in edges {
                    for y in edges {
                        let outcome = expected(t, op, x, y);
                        let want = if tag {
                            u64::from(outcome.is_ok())
                        } else {
                            outcome.unwrap_or(0)
                        };
                        cases.push((i, typed(&ty, x), typed(&ty, y), want));
                    }
                }
            }
        }
        if w < 32 {
            for (op, method) in &OPS[7..13] {
                let i = names.len();
                let name = format!("p{i}");
                writeln!(
                    src,
                    "pub fn {name}(x: {t}, y: {t}) -> {t} {{ x.{method}(y) }}"
                )
                .expect("source");
                names.push(name);
                for x in edges {
                    for y in edges {
                        let want = expected(t, *op, x, y).expect("defined arithmetic");
                        cases.push((i, typed(&ty, x), typed(&ty, y), want));
                    }
                }
            }
        }
        let i = names.len();
        let name = format!("p{i}");
        writeln!(
            src,
            "pub fn {name}(x: {t}, y: {t}) -> {t} {{ x.wrapping_neg() }}"
        )
        .expect("source");
        names.push(name);
        for x in edges {
            let want = expected(t, BinOp::WrapSub, 0, x).expect("modular negation");
            cases.push((i, typed(&ty, x), typed(&ty, 0), want));
        }
        for (op, method) in [(BinOp::Shl, "wrapping_shl"), (BinOp::Shr, "wrapping_shr")] {
            let i = names.len();
            let name = format!("p{i}");
            writeln!(
                src,
                "pub fn {name}(x: {t}, y: u32) -> {t} {{ x.{method}(y) }}"
            )
            .expect("source");
            names.push(name);
            for x in edges {
                for y in [0, 1, w - 1, w, w + 1, u32::MAX] {
                    let want = expected(t, op, x, u64::from(y % w)).expect("masked count");
                    cases.push((i, typed(&ty, x), Value::U32(y), want));
                }
            }
        }
    }
    let mut m = compile_to_mir("methods", &src).expect("lower");
    verify_all(&mut m).expect("verify methods");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    let mut inputs = String::new();
    for (i, x, y, want) in cases {
        let name = &names[i];
        let f = m.func_by_name(name).expect("fn");
        let args = vec![x.clone(), y.clone()];
        assert_eq!(
            vm.call_by_name(name, args.clone()).map(bits),
            Ok(want),
            "VM {name}({x:?},{y:?})"
        );
        assert_eq!(
            jit.call_by_name(name, args).map(bits).expect("JIT value"),
            want,
            "JIT {name}({x:?},{y:?})"
        );
        writeln!(
            inputs,
            "{i} {} {} 0 {want} {} {}",
            bits(x),
            bits(y),
            width(&f.locals[0].ty),
            width(&f.locals[1].ty)
        )
        .expect("inputs");
    }
    run_compiled("methods", &m, &names, &inputs);
}

/// Narrow source words are represented by signed or unsigned 32-bit MIR
/// values. Test expressions and writes independently, including trap codes.
#[test]
fn narrow_operators_respect_declared_width() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (ty, t) in NARROW_TYPES {
        let w = t[1..].parse::<u32>().expect("width");
        let sign = 1u64 << (w - 1);
        let edges = [
            0,
            1,
            2,
            3,
            sign - 1,
            sign,
            sign + 1,
            2 * sign - 2,
            2 * sign - 1,
            1u64 << (w / 2),
        ]
        .map(|x| expected(t, BinOp::WrapAdd, x, 0).expect("wrapped word"));
        for &(op, token) in OPS[..7].iter().chain(&OPS[13..]) {
            let shift = matches!(op, BinOp::Shl | BinOp::Shr);
            let rhs = if shift { "u32" } else { t };
            let counts = [0, 1, w - 1, w, w + 1, 31, 32, u32::MAX].map(u64::from);
            let ys: &[u64] = if shift { &counts } else { &edges };
            for body in [
                format!("x {token} y"),
                format!("let mut z = x\nz {token}= y\nz"),
            ] {
                let i = names.len();
                let name = format!("p{i}");
                writeln!(src, "pub fn {name}(x: {t}, y: {rhs}) -> {t} {{ {body} }}")
                    .expect("write");
                names.push(name);
                for x in edges {
                    for &y in ys {
                        cases.push((
                            i,
                            typed(&ty, x),
                            typed(&rhs_type(&ty, op), y),
                            expected(t, op, x, y),
                        ));
                    }
                }
            }
        }
        for body in ["-x", "~x", "x.abs()", "abs(x)"] {
            let i = names.len();
            let name = format!("p{i}");
            writeln!(src, "pub fn {name}(x: {t}, y: {t}) -> {t} {{ {body} }}").expect("write");
            names.push(name);
            for x in edges {
                let want = match body {
                    "~x" => expected(t, BinOp::BitXor, x, u64::MAX),
                    "-x" => expected(t, BinOp::CheckedSub, 0, x),
                    _ if ty.is_signed_int() && (x as i32) < 0 => {
                        expected(t, BinOp::CheckedSub, 0, x)
                    }
                    _ => Ok(x),
                };
                cases.push((i, typed(&ty, x), typed(&ty, 0), want));
            }
        }
    }
    check_source_cases("narrow", &src, &names, cases);
}

type SourceCase = (usize, Value, Value, Result<u64, TrapCode>);

fn check_source_cases(label: &str, src: &str, names: &[String], cases: Vec<SourceCase>) {
    let mut m = compile_to_mir(label, src).expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    let mut inputs = String::new();
    for (i, x, y, want) in cases {
        let name = &names[i];
        let args = vec![x.clone(), y.clone()];
        let v = match vm.call_by_name(name, args.clone()) {
            Ok(value) => Ok(bits(value)),
            Err(VmError::Trap { code, .. }) => Err(code),
            Err(e) => panic!("{e}"),
        };
        let j = match jit.call_by_name(name, args) {
            Ok(value) => Ok(bits(value)),
            Err(CraneliftError::Trap { code, .. }) => Err(code),
            Err(e) => panic!("{e}"),
        };
        assert_eq!(v, want, "VM {name}({x:?},{y:?})");
        assert_eq!(j, want, "JIT {name}({x:?},{y:?})");
        let (trap, value) = match want {
            Ok(v) => (0, v),
            Err(code) => (code as u32, 0),
        };
        let f = m.func_by_name(name).expect("fn");
        writeln!(
            inputs,
            "{i} {} {} {trap} {value} {} {}",
            bits(x),
            bits(y),
            width(&f.locals[0].ty),
            width(&f.locals[1].ty)
        )
        .expect("inputs");
    }
    eprintln!("{label}: {} cases", inputs.lines().count());
    run_compiled(label, &m, names, &inputs);
}

#[test]
fn integer_literal_extrema_across_backends() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut rows = Vec::new();
    for (ty, t, literal, value) in [
        (Type::I32, "i8", "-128", i8::MIN as u32 as u64),
        (Type::I32, "i16", "-32768", i16::MIN as u32 as u64),
        (Type::I32, "i32", "-2147483648", i32::MIN as u32 as u64),
        (Type::I32, "i32", "-0x8000_0000", i32::MIN as u32 as u64),
        (Type::I64, "i64", "-9223372036854775808", i64::MIN as u64),
        (Type::I64, "i64", "-0x8000_0000_0000_0000", i64::MIN as u64),
        (Type::U32, "u8", "255", u8::MAX as u64),
        (Type::U32, "u16", "65535", u16::MAX as u64),
        (Type::U32, "u32", "4294967295", u32::MAX as u64),
        (Type::U64, "u64", "18446744073709551615", u64::MAX),
    ] {
        for suffix in ["", t] {
            let k = format!("K{}", names.len());
            writeln!(src, "const {k}: {t} = {literal}{suffix}").expect("constant");
            let helper = format!("get{}", names.len());
            writeln!(
                src,
                "fn {helper}(v: {t} = {literal}{suffix}) -> {t} {{ v }}"
            )
            .expect("default");
            for expr in [
                format!("{literal}{suffix}"),
                format!("{helper}()"),
                format!("match {k} {{ {literal}{suffix} => {k}, _ => 0{t}, }}"),
                k,
            ] {
                let name = format!("p{}", names.len());
                writeln!(src, "pub fn {name}(x: {t}, y: {t}) -> {t} {{ {expr} }}").expect("expr");
                names.push(name);
                rows.push((ty.clone(), value));
            }
        }
    }
    let cases = rows
        .into_iter()
        .enumerate()
        .map(|(i, (ty, value))| (i, typed(&ty, 0), typed(&ty, 0), Ok(value)))
        .collect();
    check_source_cases("literal", &src, &names, cases);
}

const NARROW_TYPES: [(Type, &str); 4] = [
    (Type::I32, "i8"),
    (Type::U32, "u8"),
    (Type::I32, "i16"),
    (Type::U32, "u16"),
];

#[test]
fn range_iteration_stops_at_the_maximum() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (ty, t) in TYPES.into_iter().chain(NARROW_TYPES) {
        let w = t[1..].parse::<u32>().expect("width");
        let max = u64::MAX >> (64 - w + u32::from(ty.is_signed_int()));
        for (range, step, inclusive) in [
            ("..", "", false),
            ("..=", "", true),
            ("..=", "if i == y { continue }", true),
        ] {
            let i = names.len();
            let name = format!("p{i}");
            writeln!(
                src,
                "pub fn {name}(x: {t}, y: {t}) -> {t} {{
                let mut count = 0{t}
                for i in x{range}y {{
                    count += 1{t}
                    {step}
                }}
                count
            }}"
            )
            .expect("source");
            names.push(name);
            for (x, y) in [
                (0, 0),
                (1, 0),
                (max, max - 1),
                (max, max),
                (max - 2, max),
                (1, 5),
            ] {
                let want = if x > y {
                    0
                } else {
                    y - x + u64::from(inclusive)
                };
                cases.push((i, typed(&ty, x), typed(&ty, y), Ok(want)));
            }
        }
    }
    check_source_cases("iteration", &src, &names, cases);
}

#[test]
fn range_patterns_and_guards_choose_the_first_matching_arm() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (ty, t) in TYPES.into_iter().chain(NARROW_TYPES) {
        let w = t[1..].parse::<u32>().expect("width");
        let max = u64::MAX >> (64 - w + u32::from(ty.is_signed_int()));
        let lo = max - 2;
        let i = names.len();
        let name = format!("p{i}");
        writeln!(
            src,
            "pub fn {name}(x: {t}, y: {t}) -> {t} {{
            match x {{
                1..3 if y == 0{t} => 1{t},
                2..=3 => 2{t},
                {lo}..={max} => 3{t},
                z if z == y => 4{t},
                _ => 5{t},
            }}
        }}"
        )
        .expect("source");
        names.push(name);
        for x in [0, 1, 2, 3, 4, lo - 1, lo, max] {
            for y in [0, 1, 4] {
                let want = match x {
                    1 | 2 if y == 0 => 1,
                    2..=3 => 2,
                    _ if x >= lo => 3,
                    z if z == y => 4,
                    _ => 5,
                };
                cases.push((i, typed(&ty, x), typed(&ty, y), Ok(want)));
            }
        }
        if ty.is_signed_int() {
            // A nonmatching range must skip the guard, including its traps.
            let i = names.len();
            let name = format!("p{i}");
            let magnitude = max + 1;
            writeln!(
                src,
                "pub fn {name}(x: {t}, y: {t}) -> {t} {{
                match x {{
                    -{magnitude}..=-1 if x / y < 0{t} => 1{t},
                    _ => 0{t},
                }}
            }}"
            )
            .expect("guard");
            names.push(name);
            for (x, y, want) in [
                (0, 0, Ok(0)),
                (max, 0, Ok(0)),
                (u64::MAX, 0, Err(TrapCode::DivideByZero)),
                (u64::MAX, 1, Ok(1)),
                (u64::MAX, u64::MAX, Ok(0)),
                (
                    magnitude.wrapping_neg(),
                    u64::MAX,
                    Err(TrapCode::IntegerOverflow),
                ),
            ] {
                cases.push((i, typed(&ty, x), typed(&ty, y), want));
            }
        }
    }
    check_source_cases("patterns", &src, &names, cases);
}

#[test]
fn signed_float_range_patterns() {
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (i, t) in ["f32", "f64"].into_iter().enumerate() {
        let name = format!("p{i}");
        writeln!(
            src,
            "pub fn {name}(x: i32, y: i32) -> i32 {{
            match x.to_{t}() / y.to_{t}() {{
                -3.0..-1.0 => 1,
                -1.0..=1.0 => 2,
                _ => 3,
            }}
        }}"
        )
        .expect("source");
        names.push(name);
        for (x, y, want) in [
            (-4, 1, 3),
            (-3, 1, 1),
            (-3, 2, 1),
            (-1, 1, 2),
            (0, 1, 2),
            (1, 1, 2),
            (2, 1, 3),
            (0, 0, 3),
            (1, 0, 3),
            (-1, 0, 3),
        ] {
            cases.push((i, Value::I32(x), Value::I32(y), Ok(want)));
        }
    }
    check_source_cases("float_ranges", &src, &names, cases);
}
