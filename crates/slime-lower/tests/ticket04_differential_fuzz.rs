//! Reproducible integer pipelines. Even programs go through the source frontend,
//! odd programs construct MIR directly. Each program runs many independent inputs.
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::*;
use slime_vm::{Value, Vm};
use std::{fmt::Write, fs, process::Command};

const PROGRAMS: usize = 64;
const OPS: [(&str, BinOp); 5] = [
    ("wrapping_add", BinOp::WrapAdd),
    ("wrapping_sub", BinOp::WrapSub),
    ("wrapping_mul", BinOp::WrapMul),
    ("saturating_add", BinOp::SatAdd),
    ("saturating_sub", BinOp::SatSub),
];

fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

type Program = Vec<(usize, i32)>;

fn oracle(program: &Program, input: i32) -> i32 {
    program.iter().fold(input, |x, &(op, y)| match op {
        0 => x.wrapping_add(y),
        1 => x.wrapping_sub(y),
        2 => x.wrapping_mul(y),
        3 => x.saturating_add(y),
        4 => x.saturating_sub(y),
        _ => unreachable!(),
    })
}

fn generate(programs: &[Program]) -> Module {
    let mut src = String::new();
    for i in (0..programs.len()).step_by(2) {
        write!(src, "pub fn p{i}(x: i32) -> i32 {{ x").expect("string");
        for &(op, k) in &programs[i] {
            write!(src, ".{}(0x{k:x}i32)", OPS[op].0).expect("string");
        }
        src.push_str(" }\n");
    }
    let mut m = compile_to_mir("ticket04", &src).expect("lower generated source");
    let span = Span::new(0, 0, 1);
    for i in (1..programs.len()).step_by(2) {
        let mut f = Function::new(format!("p{i}"), Type::I32, span);
        f.is_pub = true;
        let mut prev = f.add_param("x", Type::I32, false, span);
        let block = f.add_block();
        for (j, &(op, k)) in programs[i].iter().enumerate() {
            let out = f.add_local(format!("v{j}"), Type::I32, false, span);
            f.block_mut(block).push(Statement::Assign {
                place: Place::local(out),
                rvalue: Rvalue::BinaryOp {
                    op: OPS[op].1,
                    lhs: Operand::copy_local(prev),
                    rhs: Operand::Const(ConstValue::I32(k)),
                },
                span,
            });
            prev = out;
        }
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::copy_local(prev),
            span,
        });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }
    verify_all(&mut m).expect("verify generated MIR");
    m
}

#[test]
fn differential_pipelines() {
    let count =
        std::env::var("SLIME_FUZZ_CASES").map_or(10_000, |s| s.parse::<usize>().expect("case count"));
    assert!(count > 0);
    let mut seed = 0x51_1d_e0_03;
    let programs: Vec<Program> = (0..PROGRAMS)
        .map(|i| {
            (0..1 + i % 9)
                .map(|_| {
                    (
                        (next(&mut seed) as usize) % OPS.len(),
                        (next(&mut seed) >> 1) as i32,
                    )
                })
                .collect()
        })
        .collect();
    let m = generate(&programs);
    let names: Vec<_> = (0..PROGRAMS).map(|i| format!("p{i}")).collect();
    let cases = (0..count)
        .map(|n| {
            let i = n % PROGRAMS;
            let x = match n / PROGRAMS {
                0 => i32::MIN,
                1 => i32::MAX,
                2 => 0,
                3 => -1,
                _ => next(&mut seed) as i32,
            };
            let y = oracle(&programs[i], x);
            (i, x, y)
        })
        .collect();
    compare("integers", m, names, cases, 0);
}

#[test]
fn all_eight_row_survival_masks() {
    let src = r#"
@copy
struct Row { id: i32, keep: i32, }
pub fn p0(mask: i32) -> i32 {
    let mut rows = table.<Row>.with_capacity(8u32)
    let mut bits = mask
    for i in 0..8 {
        let _ = rows.insert(Row { id: i, keep: bits & 1 })
        bits = bits / 2
    }
    rows.retain_mut(|mut r| {
        r.id = r.id + 1
        r.keep == 1
    })
    let mut result = 0
    for _, r in rows {
        result = result * 10 + r.id
    }
    result
}
"#;
    let mut m = compile_to_mir("survivors", src).expect("lower filter");
    verify_all(&mut m).expect("verify filter");
    // Digits 1 through 8 encode the exact sequence, including callback writes.
    let cases = (0..256)
        .map(|mask| {
            let expected = (0..8)
                .filter(|i| mask & (1 << i) != 0)
                .fold(0, |acc, i| acc * 10 + i + 1);
            (0, mask, expected)
        })
        .collect();
    compare("survivors", m, vec!["p0".to_owned()], cases, 1);
}

fn compare(label: &str, m: Module, names: Vec<String>, cases: Vec<(usize, i32, i32)>, drops: u64) {
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    let dir = std::env::temp_dir().join(format!("slime-fuzz-{label}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let mut inputs = String::new();
    for (n, &(i, x, y)) in cases.iter().enumerate() {
        let before = (vm.drop_count, jit.drop_count());
        writeln!(inputs, "{i} {x}").expect("string");
        let args = vec![Value::I32(x)];
        assert_eq!(
            vm.call_by_name(&names[i], args.clone()).expect("VM"),
            Value::I32(y),
            "VM case {n}: p{i}({x})"
        );
        assert_eq!(
            jit.call_by_name(&names[i], args).expect("JIT"),
            Value::I32(y),
            "JIT case {n}: p{i}({x})"
        );
        assert_eq!(vm.drop_count - before.0, drops, "VM drops case {n}");
        assert_eq!(jit.drop_count() - before.1, drops, "JIT drops case {n}");
    }
    let input = dir.join("inputs");
    fs::write(&input, inputs).expect("inputs");
    let mut driver = String::from("#include <stdio.h>\n");
    for name in &names {
        writeln!(driver, "extern int {name}(int);").expect("string");
    }
    writeln!(
        driver,
        "static int (*const ops[])(int) = {{{}}};",
        names.join(",")
    )
    .expect("string");
    driver.push_str(
        r#"int main(void) {
        int i, x;
        while (scanf("%d%d", &i, &x)==2) printf("%d\n",ops[i](x));
        return ferror(stdin) || ferror(stdout);
    }"#,
    );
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
        let ir = emit_module(&m, &opts).expect("emit");
        let mut command = if target == Target::Native {
            let artifact = compile_native(&ir.llvm_ir, &dir.join("probe"), &opts, Some(&driver))
                .expect("native");
            Command::new(artifact.path)
        } else {
            let artifact = compile_wasm(&ir.llvm_ir, &dir.join("probe.wasm"), &opts).expect("wasm");
            let mut node = Command::new("node");
            node.arg("-e").arg(r#"
                const fs = require('fs');
                const e = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(process.argv[1]))).exports;
                for(const line of fs.readFileSync(0,'utf8').trim().split('\n')) {
                    const [i,x] = line.split(' ').map(Number);
                    console.log(e['p'+i](x));
                }
            "#).arg(artifact.path);
            node
        };
        let output = command
            .stdin(fs::File::open(&input).expect("stdin"))
            .output()
            .expect("run");
        assert!(
            output.status.success(),
            "{:?}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("utf8");
        assert_eq!(stdout.lines().count(), cases.len());
        for (n, (line, &(i, x, y))) in stdout.lines().zip(&cases).enumerate() {
            assert_eq!(
                line.parse::<i32>().expect("integer"),
                y,
                "{target:?} {opt_level:?} case {n}: p{i}({x})"
            );
        }
    }
    fs::remove_dir_all(dir).expect("clean scratch");
}
