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

fn oracle(program: &[(usize, i32)], input: i32) -> i32 {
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
            .collect::<Program>();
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
    compare_with_cleanup(label, m, names, cases, drops, None)
}

struct ChildRelease {
    ordinal: u32,
    offset: i32,
}

fn compare_with_cleanup(
    label: &str,
    m: Module,
    names: Vec<String>,
    cases: Vec<(usize, i32, i32)>,
    drops: u64,
    cleanup: Option<&[Vec<ChildRelease>]>,
) -> Result<(), Mismatch> {
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    if cleanup.is_some() {
        vm.trace_collections();
        jit.trace_collections();
    }
    let dir = std::env::temp_dir().join(format!("slime-fuzz-{label}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let mut inputs = String::new();
    let mut releases = Vec::with_capacity(cases.len());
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
        if let Some(model) = cleanup {
            use slime_vm::value::CollectionId::Table;
            let (created, history) = vm.collection_releases().expect("complete VM history");
            let first = n * drops as usize;
            let parent = first as u32 + 1;
            let expected: Vec<_> = model[i].iter()
                .map(|child| Table(parent + child.ordinal))
                .chain([Table(parent)])
                .collect();
            assert_eq!(created as usize, first + expected.len());
            assert_eq!(&history[first..], expected, "VM cleanup case {n}");
        }
        releases.push((vm.drop_count - before.0, jit.drop_count() - before.1));
    }
    if cleanup.is_some() {
        // The VM history was checked against the independent model on every
        // call. Read the JIT transcript once to avoid copying every prefix.
        let (created, events) = jit.collection_releases().expect("complete JIT history");
        let (expected, history) = vm.collection_releases().expect("complete VM history");
        assert_eq!(created, expected, "JIT creation count");
        assert_eq!(events.len(), history.len(), "JIT release count");
        for (n, (actual, wanted)) in events.iter().zip(history).enumerate() {
            assert_eq!(actual, wanted, "JIT cleanup case {} event {}", n / drops as usize, n % drops as usize);
        }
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
        let mut ir = emit_module(&m, &opts).expect("emit");
        if let Some(expected) = cleanup {
            observe_row_cleanup(&mut ir.llvm_ir, expected);
        }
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
    for (n, (vm, jit)) in releases.into_iter().enumerate() {
        assert_eq!(vm, drops, "VM drops case {n}");
        assert_eq!(jit, drops, "JIT drops case {n}");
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
fn rounding_quarter_steps_across_backends() {
    let mut source = String::new();
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for bits in [32, 64] {
        for call in ["round(t)", "t.round()"] {
            let i = names.len();
            names.push(format!("p{i}"));
            writeln!(
                source,
                "pub fn p{i}(x: i32) -> i32 {{ let t = x.to_f{bits}() / 4.0f{bits}\n {call}.trunc_i32() }}"
            )
            .expect("source");
            // Integer division truncates toward zero. The bias changes sign
            // with the numerator and gives an independent half-away oracle.
            for x in (-129i32..=129).chain([-16_777_215, -16_777_214, 16_777_214, 16_777_215]) {
                cases.push((i, x, (x + 2 * x.signum()) / 4));
            }
        }
    }
    let mut m = compile_to_mir("round_quarters", &source).expect("lower rounding");
    verify_all(&mut m).expect("verify rounding");
    compare("round_quarters", m, names, cases, 0).expect("rounding across backends");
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

/// Each row owns a separate heap vector. Model its contents as ordinary Rust
/// integers, and count owners created independently of the emitted MIR.
#[test]
fn owned_row_loans_across_backends() {
    let mut source = String::from("struct Row { key: i32, values: Vec<i32> }\n");
    let mut names = Vec::new();
    let mut cases = Vec::new();
    let mut cleanup = Vec::new();
    let mut seed = 0x7556d20bu32;
    const ROWS: usize = 4;
    for program in 0..48 {
        names.push(format!("p{program}"));
        writeln!(
            source,
            "pub fn p{program}(x: i32) -> i32 {{\n    let mut rows: Vec<Row> = Vec.new()"
        )
        .expect("write source");
        let mut model = [(0i32, 0i32, 0u32); ROWS];
        for (i, row) in model.iter_mut().enumerate() {
            let key = (next(&mut seed) % 23) as i32;
            let value = (next(&mut seed) % 19) as i32;
            *row = (key, value, i as u32 + 1);
            writeln!(
                source,
                "    let mut v{i}: Vec<i32> = Vec.new()
    v{i}.push(x + {value})
    rows.push(Row {{ key: {key}, values: v{i} }})"
            )
            .expect("write source");
        }
        for _ in 0..10 {
            let a = next(&mut seed) as usize % ROWS;
            let b = next(&mut seed) as usize % ROWS;
            let delta = (next(&mut seed) % 11) as i32;
            match next(&mut seed) >> 30 {
                0 => {
                    writeln!(source, "    rows.swap({a}usize, {b}usize)").expect("write source");
                    model.swap(a, b);
                }
                1 => {
                    writeln!(
                        source,
                        "    match rows.get_mut({a}usize) {{
        Some(mut item) => {{ item.key += {delta} }}
        None => {{ return -1 }}
    }}"
                    )
                    .expect("write source");
                    model[a].0 += delta;
                }
                2 => {
                    writeln!(source, "    rows[{a}usize].values[0usize] += {delta}")
                        .expect("write source");
                    model[a].1 += delta;
                }
                _ => {
                    writeln!(
                        source,
                        "    rows[{a}usize].key = rows[{b}usize].key + {delta}"
                    )
                    .expect("write source");
                    model[a].0 = model[b].0 + delta;
                }
            }
        }
        let limit = match program {
            0..=23 => None,
            24 => Some(0),
            25 => Some(1000),
            _ => Some((next(&mut seed) % 32) as i32),
        };
        if let Some(bound) = limit {
            writeln!(
                source,
                "    rows.retain_mut(|mut row| {{ row.key < {bound} }})"
            )
            .expect("retain");
        }
        let (kept, rejected): (Vec<_>, Vec<_>) = model
            .into_iter()
            .partition(|(key, _, _)| limit.is_none_or(|bound| *key < bound));
        source.push_str(
            "    let mut hash = 0
    for item in rows {
        hash = hash * 31 + item.key * 37 + item.values[0usize]
    }
    hash
}\n",
        );
        cleanup.push(
            rejected
                .iter()
                .chain(&kept)
                .map(|&(_, offset, ordinal)| ChildRelease { ordinal, offset })
                .collect(),
        );
        for x in [-11, 0, 13, 129] {
            let expected = kept
                .iter()
                .fold(0, |acc, (key, value, _)| acc * 31 + key * 37 + x + value);
            cases.push((program, x, expected));
        }
    }
    let mut module = compile_to_mir("owned_rows", &source).expect("lower owned rows");
    verify_all(&mut module).expect("verify owned rows");
    compare_with_cleanup(
        "owned_rows",
        module,
        names,
        cases,
        1 + ROWS as u64,
        Some(&cleanup),
    )
    .expect("owned rows");
}

#[test]
fn two_owned_fields_across_backends() {
    let mut source = String::from("struct Row { key: i32, a: Vec<i32>, b: Vec<i32> }\n");
    let mut names = Vec::new();
    let mut cases = Vec::new();
    let mut cleanup = Vec::new();
    for mask in 0..16 {
        for swap in [None, Some((0, 3)), Some((1, 2))] {
            let index = names.len();
            names.push(format!("p{index}"));
            writeln!(
                source,
                "pub fn p{index}(x: i32) -> i32 {{
    let mut rows: Vec<Row> = Vec.new()"
            )
            .expect("source");
            let mut rows = [0, 1, 2, 3];
            for i in rows {
                let a = 2 * i + 1;
                let b = a + 1;
                let key = 1 << i;
                writeln!(
                    source,
                    "    let mut a{i}: Vec<i32> = Vec.new()
    a{i}.push(x + {a})
    let mut b{i}: Vec<i32> = Vec.new()
    b{i}.push(x + {b})
    rows.push(Row {{ key: {key}, a: a{i}, b: b{i} }})"
                )
                .expect("source");
            }
            if let Some((a, b)) = swap {
                rows.swap(a, b);
                writeln!(source, "    rows.swap({a}usize, {b}usize)").expect("source");
            }
            writeln!(
                source,
                "    rows.retain_mut(|mut row| {{ (row.key & {mask}) != 0 }})
    let mut result = 0
    for item in rows {{
        result = result * 17 + item.a[0usize] * 11 + item.b[0usize]
    }}
    result
}}"
            )
            .expect("source");
            let (kept, rejected): (Vec<_>, Vec<_>) =
                rows.into_iter().partition(|i| mask & (1 << i) != 0);
            cleanup.push(
                rejected
                    .iter()
                    .chain(&kept)
                    .flat_map(|i| [2 * i + 1, 2 * i + 2])
                    .map(|offset| ChildRelease { ordinal: offset as u32, offset })
                    .collect(),
            );
            for x in [-11, 0, 13, 129] {
                let value = kept.iter().fold(0, |acc, i| {
                    let a = x + 2 * i + 1;
                    acc * 17 + 11 * a + a + 1
                });
                cases.push((index, x, value));
            }
        }
    }
    let mut module = compile_to_mir("two_fields", &source).expect("lower rows");
    verify_all(&mut module).expect("verify rows");
    compare_with_cleanup("two_fields", module, names, cases, 9, Some(&cleanup))
        .expect("two fields");
}

// Observe live payloads immediately before free. Wasm's allocator can be
// monotonic, so matching the returned number alone says nothing about cleanup.
// Each payload contains x plus a modeled offset. Compare every event in order
// and require exactly one live parent release after the last child.
fn observe_row_cleanup(ir: &mut String, expected: &[Vec<ChildRelease>]) {
    let count = expected[0].len();
    assert!(expected.iter().all(|row| row.len() == count));
    assert_eq!(count % 4, 0);
    for field in 0..count / 4 {
        let ptr = format!("%d{}", 2 * field + 1);
        let free = format!("  call void @__slime_free(ptr {ptr})");
        assert_eq!(ir.matches(&free).count(), 1);
        *ir = ir.replace(
            &free,
            &format!("  call void @observe(ptr {ptr}, i1 false)\n{free}"),
        );
    }
    let owner = "  call void @__slime_free(ptr %data)";
    assert_eq!(ir.matches(owner).count(), 1);
    *ir = ir.replace(
        owner,
        &format!("  call void @observe(ptr %data, i1 true)\n{owner}"),
    );
    writeln!(
        ir,
        r#"
@release_step = internal global i32 0
@release_input = internal global i32 0
@release_offsets = internal global ptr null
define internal void @observe(ptr %data, i1 %owner) {{
  %empty = icmp eq ptr %data, null
  br i1 %empty, label %done, label %live
live:
  %step = load i32, ptr @release_step
  %child = icmp ult i32 %step, {count}
  br i1 %owner, label %parent, label %check
parent:
  %last = icmp eq i32 %step, {count}
  br i1 %last, label %advance, label %wrong
check:
  br i1 %child, label %payload, label %wrong
payload:
  %base = load ptr, ptr @release_offsets
  %address = getelementptr i32, ptr %base, i32 %step
  %offset = load i32, ptr %address
  %x = load i32, ptr @release_input
  %expected = add i32 %x, %offset
  %actual = load i32, ptr %data
  %same = icmp eq i32 %actual, %expected
  br i1 %same, label %advance, label %wrong
wrong:
  store i32 -1, ptr @release_step
  br label %done
advance:
  %next = add i32 %step, 1
  store i32 %next, ptr @release_step
  br label %done
done:
  ret void
}}"#
    )
    .expect("observation helper");
    let total = count + 1;
    for (index, values) in expected.iter().enumerate() {
        let original = format!("define i32 @p{index}(");
        assert!(ir.contains(&original));
        *ir = ir.replace(&original, &format!("define internal i32 @body{index}("));
        let offsets = values
            .iter()
            .map(|child| format!("i32 {}", child.offset))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            ir,
            r#"@offsets{index} = internal constant [{count} x i32] [{offsets}]
define i32 @p{index}(i32 %x) {{
  store i32 0, ptr @release_step
  store i32 %x, ptr @release_input
  store ptr @offsets{index}, ptr @release_offsets
  %value = call i32 @body{index}(i32 %x)
  %step = load i32, ptr @release_step
  %ok = icmp eq i32 %step, {total}
  %result = select i1 %ok, i32 %value, i32 -2147483648
  ret i32 %result
}}"#
        )
        .expect("observation wrapper");
    }
}

#[test]
fn invalidated_row_loan_spans_follow_the_use_and_the_write() {
    use slime_check::{check_module_for_target, PointerWidth};
    use slime_diagnostics::FileId;
    use slime_hir::{lower_module, ModuleId};
    for width in [PointerWidth::W32, PointerWidth::W64] {
        for accessor in ["first()", "last()", "get(0usize)", "get(42usize)"] {
            for prefix in ["", "// 货物\n", "// tea 🍵\r\n", "\n\n"] {
                let source = format!(
                    r#"{prefix}struct Item {{ name: String, qty: i32 }}
fn inspect(mut items: Vec<Item>) -> i32 {{
    let loan = items.{accessor}
    items.push(Item {{ name: String.from("café"), qty: 3 }})
    match loan {{ Some(item) => item.qty, None => 0 }}
}}
"#
                );
                let parsed = slime_syntax::parse(FileId(7), &source);
                assert!(!parsed.diagnostics.has_errors());
                let hir = lower_module(ModuleId(0), &parsed.module);
                assert!(!hir.diagnostics.has_errors());
                let checked = check_module_for_target(&hir, width);
                for (code, name) in [("E0409", "loan"), ("E0404", "items")] {
                    let start = source.rfind(name).expect("source anchor");
                    let diag = checked
                        .diagnostics
                        .as_slice()
                        .iter()
                        .find(|d| d.code.as_ref().is_some_and(|c| c.as_str() == code))
                        .unwrap_or_else(|| {
                            panic!("missing {code} for {source}: {:?}", checked.diagnostics)
                        });
                    let span = diag.primary_span().expect("diagnostic source");
                    assert_eq!(span.file, FileId(7));
                    assert_eq!(
                        span.start as usize..span.end as usize,
                        start..start + name.len(),
                        "{code}: {source}"
                    );
                }
            }
        }
    }
}

#[path = "ticket04_differential_fuzz/source_campaign.rs"]
mod source_campaign;

#[test]
fn vector_values_across_backends() {
    // The same checked functions exercised by the shader simulator and WebGPU.
    let src = concat!(
        include_str!("../../../bench/v06/conformance/lanes.slime"),
        include_str!("../../../bench/v06/conformance/integer-lanes.slime"),
        r#"
pub fn p0(x: i32) -> i32 {
    signed(vec4i(7, -23, x, 1), 16777219).z
}
pub fn p1(x: i32) -> i32 {
    let v = ~vec3i(0, x, 1)
    v.y
}
pub fn p2(x: i32) -> i32 {
    let v = cap(vec4u(0u32, 1u32, 16777217u32, x.to_u32()), 4294967294u32)
    if v.z == 4278190078u32 { (v.w & 2147483647u32).to_i32() } else { -1 }
}
pub fn p3(x: i32) -> i32 {
    let v = vec4(0.0, 1.0, 2.0, x.to_f32())
    let cell = repeat_cell(v, 0.25)
    let band = bands(v, 0.25)
    (cell.w * 4.0 + band.w * 32.0).trunc_i32()
}
pub fn p4(x: i32) -> i32 {
    let v = vec4(x.to_f32(), 1.0, 2.0, 0.0)
    let a = mirror(v, 0.25)
    let b = blend(v, 0.25)
    (a.x * 4.0 + b.x * 4.0).trunc_i32()
}
"#
    );
    let mut cases = Vec::new();
    for x in [
        -i32::MAX,
        -16777220,
        -16777217,
        -1,
        0,
        1,
        16777217,
        16777220,
        i32::MAX,
    ] {
        cases.push((0, x, (-x).clamp(-16777219, 16777219)));
        cases.push((1, x, !x));
        if x >= 0 {
            cases.push((2, x, (!(x as u32)).min(u32::MAX - 1) as i32 & i32::MAX));
        }
    }
    for x in -67i32..=67 {
        cases.push((3, x, 3 + [0, 5, 48, 59][x.rem_euclid(4) as usize]));
        cases.push((4, x, 1 - 4 * x + 3 * x.clamp(-2, 2)));
    }
    let mut module = compile_to_mir("lanes", src).expect("lower shared kernels");
    verify_all(&mut module).expect("verify shared kernels");
    let names = (0..5).map(|i| format!("p{i}")).collect();
    compare("lanes", module, names, cases, 0).expect("vector values");
}

#[test]
fn nearest_division_across_backends() {
    let src = concat!(
        include_str!("../../../bench/v06/conformance/division.slime"),
        r#"
pub fn p0(x: i32) -> i32 {
    let q = quotient(1.0, x.to_f32())
    (q * 1073741824.0f32).trunc_i32()
}
pub fn p1(x: i32) -> i32 {
    let q = precise_ratio(vec4(x.to_f32()), 0.25)
    (q.z * 1073741824.0f32).trunc_i32()
}
pub fn p2(x: i32) -> i32 {
    (div_rn(1.0f64, x.to_f64()) * 1073741824.0f64).trunc_i32()
}
"#
    );
    let mut module = compile_to_mir("division", src).expect("lower division");
    verify_all(&mut module).expect("verify division");
    let mut cases = Vec::new();
    for x in -257i32..=257 {
        let scale = 1 << 30;
        if x != 0 {
            cases.push((0, x, (scale as f32 / x as f32) as i32));
            cases.push((2, x, scale / x));
        }
        cases.push((1, x, (scale as f32 / (4 * x.abs() + 1) as f32) as i32));
    }
    let names = (0..3).map(|i| format!("p{i}")).collect();
    compare("division", module, names, cases, 0).expect("nearest division");
}

#[test]
fn rejected_prefix_boundaries() {
    let src = r#"
@copy
struct Point { id: f32, life: f32, }
pub fn p0(x: i32) -> i32 {
    let n = x / 100
    let first = x % 100
    let mut rows = table.<Point>.with_capacity(n.to_u32())
    for i in 0..n {
        let life = if i == first || i == first + 2 { 3.0f32 } else { 1.0f32 }
        let _ = rows.insert(Point { id: i.to_f32(), life: life })
    }
    let dt = 1.0f32
    rows.retain_mut(|mut r| {
        let old = r.life
        r.life = r.life - dt
        r.id = r.id + old
        r.life > 0.0
    })
    let mut result = 0
    for _, r in rows {
        result = result * 10000 + r.id.trunc_i32() * 10 + r.life.trunc_i32()
    }
    result
}
"#;
    let mut module = compile_to_mir("prefix", src).expect("lower prefix");
    verify_all(&mut module).expect("verify prefix");
    let options = CodegenOptions {
        native_triple: "arm64-apple-darwin".into(),
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&module, &options).expect("arm64");
    assert!(ir.llvm_ir.contains("fcmp ogt <16 x float>"));
    // Mask comparisons are not float comparisons. A checked update,
    // even to a field unrelated to the result, must never be skipped.
    for replacement in [
        "let live = r.life > 0.0\n let low = r.id < 32.0\n live == low",
        "let v = r.id.trunc_i32() + 1\n r.life > 0.0",
    ] {
        let source = src.replace("r.life > 0.0", replacement);
        let scalar = compile_to_mir("scalar", &source).expect("lower scalar fallback");
        let ir = emit_module(&scalar, &options).expect("emit fallback");
        assert!(!ir.llvm_ir.contains("prefix_batch"));
    }
    let cases = (0..=67)
        .flat_map(|n| {
            (0..=n).map(move |first| {
                let want = [first, first + 2]
                    .into_iter()
                    .filter(|&i| i < n)
                    .fold(0, |a, i| a * 10000 + (i + 3) * 10 + 2);
                (0, 100 * n + first, want)
            })
        })
        .collect();
    compare("prefix", module, vec!["p0".into()], cases, 1).expect("prefix across backends");
}

#[test]
fn mixed_compaction_crosses_block_boundaries() {
    let source = r#"
@copy
struct Row { id: i32, score: f32, }
pub fn p0(n: i32) -> i32 {
    let mut rows = table.<Row>.with_capacity(n.to_u32())
    for i in 0..n {
        let varied = (i / 2048) % 2 == 0
        let selected = if varied { ((i * 37 + 19) % 101) < 50 } else { i % 2 == 0 }
        let score = if selected { 3.0f32 } else { 1.0f32 }
        let _ = rows.insert(Row { id: i, score: score })
    }
    rows.retain_mut(|mut r| {
        r.score = r.score - 1.0
        r.score > 0.0
    })
    let mut hash = 0i32
    for _, r in rows {
        hash = hash.wrapping_mul(31).wrapping_add(r.id + r.score.trunc_i32())
    }
    hash
}
"#;
    let mut module = compile_to_mir("mixed_compaction", source).expect("lower filter");
    verify_all(&mut module).expect("verify filter");
    let mut options = CodegenOptions {
        native_triple: "arm64-apple-darwin".into(),
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&module, &options).expect("arm64");
    assert!(ir.llvm_ir.contains("call i1 @__slime_retain_irregular"));
    // Inspect the emitted loop itself, independent of LLVM unroll heuristics.
    let scalar_calls = |text: &str| {
        text.lines()
            .skip_while(|line| !line.starts_with("ret_scalar_"))
            .take_while(|line| !line.starts_with("ret_select_"))
            .filter(|line| line.contains("call i1 @__retain_cb_"))
            .count()
    };
    assert!(ir.llvm_ir.contains("ret_pair_mid_"));
    assert_eq!(scalar_calls(&ir.llvm_ir), 2);
    options.opt_level = OptLevel::O2;
    let regular = emit_module(&module, &options).expect("arm64 O2");
    assert_eq!(scalar_calls(&regular.llvm_ir), 1);
    assert!(!regular.llvm_ir.contains("ret_pair_mid_"));
    options.opt_level = OptLevel::Oz;
    let small = emit_module(&module, &options).expect("size build");
    assert!(!small.llvm_ir.contains("__slime_retain_irregular"));
    assert!(!small.llvm_ir.contains("llvm.loop.unroll.count"));
    assert!(!small.llvm_ir.contains("ret_pair_mid_"));
    let cases = [
        0, 1, 2, 3, 4, 5, 31, 32, 33, 34, 35, 255, 256, 257, 258, 259, 2047, 2048, 2049, 2050,
        2051, 2306, 4098, 6147, 8195,
    ]
    .into_iter()
    .map(|n| {
        let hash = (0..n)
            .filter(|&i| {
                if i / 2048 % 2 == 0 {
                    (i * 37 + 19) % 101 < 50
                } else {
                    i % 2 == 0
                }
            })
            .fold(0i32, |h, i| h.wrapping_mul(31).wrapping_add(i + 2));
        (0, n, hash)
    })
    .collect();
    compare("mixed_compaction", module, vec!["p0".into()], cases, 1)
        .expect("stable order and updates across backends");
}
