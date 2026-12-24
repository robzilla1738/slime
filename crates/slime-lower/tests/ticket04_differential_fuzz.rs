//! Reproducible integer pipelines. Even programs go through the source frontend,
//! odd programs construct MIR directly. Each program runs many independent inputs.
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::*;
use slime_vm::{Value, Vm};
use std::{fmt::Write, fs, process::Command};

const PROGRAMS: usize = 64;
const OPS: [(&str, BinOp); 6] = [
    ("wrapping_add", BinOp::WrapAdd),
    ("wrapping_sub", BinOp::WrapSub),
    ("wrapping_mul", BinOp::WrapMul),
    ("saturating_add", BinOp::SatAdd),
    ("saturating_sub", BinOp::SatSub),
    ("saturating_mul", BinOp::SatMul),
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
        5 => x.saturating_mul(y),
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
    // Keep the original seed, operations and case ordering intact.
    campaign("integers", 0x51_1d_e0_03, 5);
}

#[test]
fn differential_with_saturating_multiply() {
    campaign("multiply", 0x51_1d_e0_04, OPS.len());
}

fn campaign(label: &str, mut seed: u32, op_count: usize) {
    let count = std::env::var("SLIME_FUZZ_CASES")
        .map_or(10_000, |s| s.parse::<usize>().expect("case count"));
    assert!(count > 0);
    let programs: Vec<Program> = (0..PROGRAMS)
        .map(|i| {
            (0..1 + i % 9)
                .map(|_| {
                    (
                        (next(&mut seed) as usize) % op_count,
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
    if let Err(failure) = compare(label, m, names, cases, 0) {
        let (i, x) = (failure.program, failure.input);
        let reduced = shrink(programs[i].clone(), |candidate| {
            // Keep the frontend choice and replay only this input. A failure
            // from a different backend is not evidence for this reduction.
            let slot = i % 2;
            let mut pair = [Vec::new(), Vec::new()];
            pair[slot] = candidate.clone();
            let result = compare(
                label,
                generate(&pair),
                vec!["p0".into(), "p1".into()],
                vec![(slot, x, oracle(candidate, x))],
                0,
            );
            result.is_err_and(|e| e.backend == failure.backend)
        });
        let ops: Vec<_> = reduced.iter().map(|&(op, k)| (OPS[op].0, k)).collect();
        panic!(
            "{label}: {failure}, original {:?}, reduced {ops:?} expected {}",
            programs[i],
            oracle(&reduced, x)
        );
    }
}

// Delete contiguous chunks down to one instruction. Restart after each
// successful deletion since it can make an earlier instruction redundant.
fn shrink(mut program: Program, mut fails: impl FnMut(&Program) -> bool) -> Program {
    let mut width = program.len();
    while width > 0 {
        let mut removed = false;
        for start in 0..=program.len() - width {
            let mut candidate = program.clone();
            candidate.drain(start..start + width);
            if fails(&candidate) {
                program = candidate;
                removed = true;
                break;
            }
        }
        width = if removed { program.len() } else { width / 2 };
    }
    program
}

#[test]
fn reducer_isolates_saturating_multiply_from_wrapping_fault() {
    // Synthetic backend fault: saturation replaced by wrapping multiplication.
    let input = i32::MAX;
    let reduced = shrink(vec![(0, 0), (1, 1), (5, 2), (2, 1)], |candidate| {
        let wrong = candidate
            .iter()
            .map(|&(op, k)| (if op == 5 { 2 } else { op }, k))
            .collect();
        oracle(candidate, input) != oracle(&wrong, input)
    });
    assert_eq!(reduced, [(5, 2)]);
    assert_eq!(oracle(&reduced, input), i32::MAX);
}

#[derive(Debug)]
struct Mismatch {
    backend: &'static str,
    case: usize,
    program: usize,
    input: i32,
    expected: i32,
    actual: i32,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} case {} p{}({}): expected {}, got {}",
            self.backend, self.case, self.program, self.input, self.expected, self.actual
        )
    }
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
    compare("survivors", m, vec!["p0".to_owned()], cases, 1).expect("survivors");
}

fn compare(
    label: &str,
    m: Module,
    names: Vec<String>,
    cases: Vec<(usize, i32, i32)>,
    drops: u64,
) -> Result<(), Mismatch> {
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    let dir = std::env::temp_dir().join(format!("slime-fuzz-{label}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let mut inputs = String::new();
    for (n, &(i, x, y)) in cases.iter().enumerate() {
        let before = (vm.drop_count, jit.drop_count());
        writeln!(inputs, "{i} {x}").expect("string");
        let args = vec![Value::I32(x)];
        for (backend, result) in [
            ("VM", vm.call_by_name(&names[i], args.clone()).expect("VM")),
            ("JIT", jit.call_by_name(&names[i], args).expect("JIT")),
        ] {
            let Value::I32(actual) = result else {
                panic!("{backend} returned {result:?}")
            };
            if actual != y {
                return Err(Mismatch {
                    backend,
                    case: n,
                    program: i,
                    input: x,
                    expected: y,
                    actual,
                });
            }
        }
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
    for (backend, target, opt_level) in [
        ("O0", Target::Native, OptLevel::O0),
        ("O3", Target::Native, OptLevel::O3),
        ("wasm", Target::Wasm32, OptLevel::O3),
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
            let actual = line.parse::<i32>().expect("integer");
            if actual != y {
                return Err(Mismatch {
                    backend,
                    case: n,
                    program: i,
                    input: x,
                    expected: y,
                    actual,
                });
            }
        }
    }
    fs::remove_dir_all(dir).expect("clean scratch");
    Ok(())
}

#[test]
fn exact_powers_across_backends() {
    // Integer shifts are an independent oracle for powers of two. Scaling by
    // 2^12 keeps the negative exponent cases exact through the integer return.
    let src = r#"
pub fn p0(x: i32) -> i32 {
    let base: f32 = -2.0
    (4096.0 * pow(base, x.to_f32())).trunc_i32()
}
pub fn p1(x: i32) -> i32 {
    let base: f64 = -2.0
    (4096.0f64 * pow(base, x.to_f64())).trunc_i32()
}
pub fn p2(x: i32) -> i32 {
    let base: f64 = -2.0
    (4096.0f64 * base.pow(x.to_f64())).trunc_i32()
}
"#;
    let mut m = compile_to_mir("power", src).expect("lower powers");
    verify_all(&mut m).expect("verify powers");
    let mut cases = Vec::new();
    for x in -12..=18 {
        let magnitude = 1 << (x + 12);
        let signed = if x % 2 == 0 { magnitude } else { -magnitude };
        for i in 0..3 {
            cases.push((i, x, signed));
        }
    }
    let names = (0..3).map(|i| format!("p{i}")).collect();
    compare("pow", m, names, cases, 0).expect("powers across backends");
}

#[test]
fn scalar_math_across_backends() {
    // x/16 inputs are exact. Compare truncated results after scaling, excluding
    // only transcendental inputs within 0.01 of an integer truncation boundary.
    let mut src = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for bits in [32, 64] {
        for (which, expr) in [
            "exp(t)",
            "log(t + 2.0)",
            "tan(t)",
            "atan2(t, -1.0)",
            "step(0.25, t)",
            "smoothstep(-1.0, 1.0, t)",
            "t.exp()",
            "(t + 2.0).log()",
            "t.tan()",
            "floor(t)",
            "t.ceil()",
            "round(t)",
            "t.abs()",
            "sqrt(t + 2.0)",
            "sin(t)",
            "t.cos()",
        ]
        .iter()
        .enumerate()
        {
            let i = names.len();
            names.push(format!("p{i}"));
            writeln!(src, "pub fn p{i}(x: i32) -> i32 {{ let t = x.to_f{bits}() / 16.0f{bits}\n ({expr} * 1024.0f{bits}).trunc_i32() }}").expect("source");
            for x in -20..=20 {
                let t = x as f64 / 16.0;
                let value = match which {
                    0 | 6 => t.exp(),
                    1 | 7 => (t + 2.0).ln(),
                    2 | 8 => t.tan(),
                    3 => t.atan2(-1.0),
                    4 => {
                        if t >= 0.25 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    9 => t.floor(),
                    10 => t.ceil(),
                    11 => t.round(),
                    12 => t.abs(),
                    13 => (t + 2.0).sqrt(),
                    14 => t.sin(),
                    15 => t.cos(),
                    _ => {
                        let u = ((1.0 + t) / 2.0).clamp(0.0, 1.0);
                        3.0 * u * u - 2.0 * u * u * u
                    }
                } * 1024.0;
                if matches!(which, 4 | 5 | 9..=12) || (value - value.round()).abs() >= 0.01 {
                    cases.push((i, x, value as i32));
                }
            }
        }
    }
    let mut m = compile_to_mir("scalar_math", &src).expect("lower scalar math");
    verify_all(&mut m).expect("verify math");
    compare("scalar_math", m, names, cases, 0).expect("scalar math parity");
}
