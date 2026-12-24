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
fn expected(ty: &Type, op: BinOp, a: u64, b: u64) -> Result<u64, TrapCode> {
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
        Type::I32 => eval!(i32, u32),
        Type::U32 => eval!(u32, u32),
        Type::I64 => eval!(i64, u64),
        Type::U64 => eval!(u64, u64),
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
        let want = expected(ty, op, x, y);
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
fn native_driver(names: &[String]) -> String {
    let mut declarations = String::from(
        r#"
#include <inttypes.h>
#include <setjmp.h>
#include <stdio.h>
static jmp_buf boundary;
static int trap;
_Noreturn void record_word_trap(int32_t code) {
    trap=code;
    longjmp(boundary,1);
}
"#,
    );
    let mut cases = String::new();
    for (i, name) in names.iter().enumerate() {
        let ty = &TYPES[(i % SLOTS) / OPS.len()].0;
        let rhs = rhs_type(ty, OPS[i % OPS.len()].0);
        let ctype = |t: &Type| {
            format!(
                "{}int{}_t",
                if t.is_unsigned_int() { "u" } else { "" },
                width(t)
            )
        };
        let (a, b) = (ctype(ty), ctype(&rhs));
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
    if (setjmp(boundary)) return 0;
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
            fprintf(stderr,"pair %zu p%d(%" PRIu64 ",%" PRIu64 ") expected %d/%" PRIu64 " got %d/%" PRIu64 "\n",n/2,slot,x,y,code,want,trap,got);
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
            throw Error('pair '+(n>>1)+' '+line+' trap '+trap+' '+err);
        continue;
    }
    if (+code || BigInt.asUintN(Number(w),BigInt(actual))!==BigInt(want))
        throw Error('pair '+(n>>1)+' '+line+' returned '+actual);
}
console.log(lines.length);
"#;

#[test]
fn checked_words_and_traps_on_all_backends() {
    let (m, names) = programs();
    let inputs = corpus(&m, &names);
    let dir = std::env::temp_dir().join(format!("slime-words-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let file = dir.join("inputs");
    fs::write(&file, &inputs).expect("inputs");
    let driver = native_driver(&names);
    for (target, opt_level) in [
        (Target::Native, OptLevel::O0),
        (Target::Native, OptLevel::O3),
        (Target::Wasm32, OptLevel::O3),
    ] {
        let opts = CodegenOptions {
            target,
            opt_level,
            wasm_exports: names.clone(),
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).expect("emit").llvm_ir;
        let mut cmd = if target == Target::Native {
            assert!(ir.contains("call void @__slime_trap("));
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
