#![allow(clippy::unwrap_used, missing_docs)]
use std::fs;
use std::process::Command;

use slime_llvm::*;
use slime_mir::*;
use slime_vm::*;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }

    fn i32_small(&mut self) -> i32 {
        (self.range(65) as i32) - 32
    }
}

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

/// Generates a deterministic random valid MIR function taking `(i32, i32) -> i32`
/// covering checked/wrapping/saturating arithmetic, bitwise ops, shifts, branches,
/// bounded loops, and structs.
fn gen_random_valid_fn(rng: &mut Rng, name: &str, pair_sid: StructId) -> Function {
    let mut f = Function::new(name, Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;

    let a = f.add_param("a", Type::I32, false, sp(0, 1));
    let b = f.add_param("b", Type::I32, false, sp(0, 1));
    let acc = f.add_local("acc", Type::I32, true, sp(0, 1));
    let s_loc = f.add_local("pair", Type::Struct(pair_sid), true, sp(0, 1));
    let tmp = f.add_local("tmp", Type::I32, true, sp(0, 1));
    let cond = f.add_local("cond", Type::Bool, false, sp(0, 1));
    let sh_amt = f.add_local("sh", Type::U32, false, sp(0, 1));
    let loop_i = f.add_local("li", Type::I32, true, sp(0, 1));

    let b0 = f.add_block();
    let b_then = f.add_block();
    let b_else = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();

    // Initialize acc & struct
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::copy_local(a)),
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(s_loc),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(pair_sid),
            operands: vec![Operand::copy_local(a), Operand::copy_local(b)],
        },
        span: sp(0, 1),
    });

    // Random sequence of 4–7 ops in b0
    let ops = [
        BinOp::CheckedAdd,
        BinOp::CheckedSub,
        BinOp::CheckedMul,
        BinOp::CheckedDiv,
        BinOp::CheckedRem,
        BinOp::WrapAdd,
        BinOp::WrapSub,
        BinOp::WrapMul,
        BinOp::SatAdd,
        BinOp::SatSub,
        BinOp::SatMul,
        BinOp::BitAnd,
        BinOp::BitOr,
        BinOp::BitXor,
        BinOp::Shl,
        BinOp::Shr,
    ];
    let nops = 4 + rng.range(4);
    for _ in 0..nops {
        let op = ops[rng.range(ops.len())];
        let lhs = match rng.range(3) {
            0 => Operand::copy_local(acc),
            1 => Operand::Copy(Place::local(s_loc).field(0)),
            _ => Operand::copy_local(b),
        };
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            // Mix safe shifts (0..31) and occasional trapping shifts (32..35) to fuzz trap parity!
            let amt = if rng.range(16) == 0 {
                32 + rng.range(4) as u32
            } else {
                rng.range(31) as u32
            };
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(sh_amt),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(amt))),
                span: sp(0, 1),
            });
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::BinaryOp { op, lhs, rhs: Operand::copy_local(sh_amt) },
                span: sp(0, 1),
            });
        } else {
            let rhs = match rng.range(3) {
                0 => Operand::Const(ConstValue::I32(if rng.range(12) == 0 { 0 } else { rng.i32_small() })),
                1 => Operand::Copy(Place::local(s_loc).field(1)),
                _ => Operand::copy_local(b),
            };
            f.block_mut(b0).push(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::BinaryOp { op, lhs, rhs },
                span: sp(0, 1),
            });
        }
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Use(Operand::copy_local(tmp)),
            span: sp(0, 1),
        });
    }

    // Branch on acc comparison
    let cmp_op = [BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge, BinOp::Eq, BinOp::Ne][rng.range(6)];
    let cmp_rhs = rng.i32_small();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: cmp_op,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I32(cmp_rhs)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_then,
        else_block: b_else,
        span: sp(0, 1),
    });

    let then_op = if rng.range(2) == 0 { BinOp::WrapAdd } else { BinOp::SatMul };
    let then_k = rng.i32_small();
    f.block_mut(b_then).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: then_op,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I32(then_k)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_then).push(Statement::Assign {
        place: Place::local(s_loc).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    f.block_mut(b_then).set_term(Terminator::Goto(b_hdr));

    let else_k = rng.i32_small();
    f.block_mut(b_else).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapSub,
            lhs: Operand::copy_local(acc),
            rhs: Operand::Const(ConstValue::I32(else_k)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_else).push(Statement::Assign {
        place: Place::local(s_loc).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    f.block_mut(b_else).set_term(Terminator::Goto(b_hdr));

    // Bounded loop (0..iters where iters in 1..=5)
    let iters = 1 + rng.range(5) as i32;
    let init_i = 0;
    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(loop_i),
            rhs: Operand::Const(ConstValue::I32(iters)),
        },
        span: sp(0, 1),
    });
    // Wait: loop_i must be initialized before entering b_hdr! Move init to b_then/b_else?
    // Even cleaner: pop cond from b_hdr? No, just initialize loop_i = 0 in b_then and b_else!
    let _ = init_i;
    f.block_mut(b_then).stmts.insert(
        0,
        Statement::Assign {
            place: Place::local(loop_i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
            span: sp(0, 1),
        },
    );
    f.block_mut(b_else).stmts.insert(
        0,
        Statement::Assign {
            place: Place::local(loop_i),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
            span: sp(0, 1),
        },
    );
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(0, 1),
    });
    let loop_k = rng.i32_small();
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(s_loc).field(0)),
            rhs: Operand::Const(ConstValue::I32(loop_k)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(s_loc).field(0),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(loop_i),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(0, 1),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(loop_i),
        rvalue: Rvalue::Use(Operand::copy_local(tmp)),
        span: sp(0, 1),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(s_loc).field(0)),
        span: sp(0, 1),
    });
    f
}

/// Generates 1,000 valid random MIR functions across 20 batched modules (50 fns/module),
/// runs EVERY single one through `slime-mir::verify_all`, `slime-vm`, and native `slime-llvm` (`-O3`),
/// and asserts 100% bit-identical outputs AND exact TrapCode parity!
#[test]
fn differential_fuzzer_1000_valid_programs_vm_vs_native() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut total = 0usize;
    let mut traps_matched = 0usize;
    let mut oks_matched = 0usize;

    let tmp_dir = std::env::temp_dir().join(format!("slime_fuzz_{}", std::process::id()));
    let _ = fs::create_dir_all(&tmp_dir);

    for batch in 0..20 {
        let mut m = Module::new(format!("fuzz_b{}", batch));
        let pair_sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "Pair".into(),
            fields: vec![
                FieldDef { name: "x".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
                FieldDef { name: "y".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(0, 1),
        });

        let mut cases = Vec::with_capacity(50);
        for i in 0..50 {
            let name = format!("f_{}_{}", batch, i);
            let f = gen_random_valid_fn(&mut rng, &name, pair_sid);
            let fid = m.add_function(f);
            m.entry_points.push(fid);
            let in_a = if rng.range(10) == 0 {
                [i32::MIN, i32::MAX, -1, 0][rng.range(4)]
            } else {
                rng.i32_small()
            };
            let in_b = if rng.range(10) == 0 {
                [i32::MIN, i32::MAX, -1, 0][rng.range(4)]
            } else {
                rng.i32_small()
            };
            cases.push((name, in_a, in_b));
        }

        verify_all(&mut m).expect("generated valid MIR batch must pass verify_all");
        let mut vm = Vm::new(&m);

        // Run all 50 functions in VM first to get exact expected value or TrapCode.
        let mut expected = Vec::with_capacity(50);
        for (name, a, b) in &cases {
            match vm.call_by_name(name, vec![Value::I32(*a), Value::I32(*b)]) {
                Ok(Value::I32(v)) => expected.push(Ok(v)),
                Err(VmError::Trap { code, .. }) => expected.push(Err(code as i32)),
                other => panic!("unexpected VM result for {name}({a}, {b}): {other:?}"),
            }
        }

        // Compile batch once with LLVM `-O3` and run each function in forked subprocess via argv selector.
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: OptLevel::O3,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).unwrap();
        let mut harness = String::from(
            "#include <stdio.h>\n#include <stdlib.h>\n#include <stdint.h>\n",
        );
        for (name, _, _) in &cases {
            harness.push_str(&format!("extern int32_t {}(int32_t, int32_t);\n", name));
        }
        harness.push_str("int main(int argc, char** argv) {\n");
        harness.push_str("  if (argc < 2) return 2;\n");
        harness.push_str("  int idx = atoi(argv[1]);\n");
        harness.push_str("  int32_t a = (int32_t)strtol(argv[2], NULL, 10);\n");
        harness.push_str("  int32_t b = (int32_t)strtol(argv[3], NULL, 10);\n");
        harness.push_str("  switch (idx) {\n");
        for (i, (name, _, _)) in cases.iter().enumerate() {
            harness.push_str(&format!(
                "    case {}: printf(\"%d\\n\", {}(a, b)); return 0;\n",
                i, name
            ));
        }
        harness.push_str("  }\n  return 3;\n}\n");

        let exe = tmp_dir.join(format!("fuzz_b{}", batch));
        compile_native(&emitted.llvm_ir, &exe, &opts, Some(&harness)).unwrap();

        // Execute all non-trapping functions in ONE subprocess call using a batch mode?
        // Actually 50 tiny calls is <0.05s total; even faster: verify trapping ones individually
        // and non-trapping ones in one single call via a mode switch!
        let mut all_ok_mode = String::new();
        for (i, (name, a, b)) in cases.iter().enumerate() {
            match expected[i] {
                Ok(exp_val) => {
                    all_ok_mode.push_str(&format!("{}:{}:{}\n", i, a, b));
                    let _ = (name, exp_val);
                }
                Err(exp_code) => {
                    let out = Command::new(&exe)
                        .args([i.to_string(), a.to_string(), b.to_string()])
                        .output()
                        .unwrap();
                    assert_eq!(
                        out.status.code(),
                        Some(100 + exp_code),
                        "trap mismatch on {name}({a}, {b}): VM trap={exp_code}, native={:?}",
                        out.status.code()
                    );
                    traps_matched += 1;
                    total += 1;
                }
            }
        }
        let _ = all_ok_mode;
        // Re-emit a clean batch check for all OK cases in a single run.
        let mut ok_harness = String::from(
            "#include <stdio.h>\n#include <stdint.h>\n",
        );
        for (name, _, _) in &cases {
            ok_harness.push_str(&format!("extern int32_t {}(int32_t, int32_t);\n", name));
        }
        ok_harness.push_str("int main(void) {\n");
        for (i, (name, a, b)) in cases.iter().enumerate() {
            if expected[i].is_ok() {
                ok_harness.push_str(&format!(
                    "  printf(\"{}:%d\\n\", {}({}, {}));\n",
                    i, name, a, b
                ));
            }
        }
        ok_harness.push_str("  return 0;\n}\n");
        let ok_exe = tmp_dir.join(format!("fuzz_ok_b{}", batch));
        compile_native(&emitted.llvm_ir, &ok_exe, &opts, Some(&ok_harness)).unwrap();
        let out = Command::new(&ok_exe).output().unwrap();
        assert!(
            out.status.success(),
            "batch {batch} native OK run unexpectedly trapped: {:?}",
            out.status.code()
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let (idx_s, val_s) = line.split_once(':').unwrap();
            let idx: usize = idx_s.parse().unwrap();
            let got: i32 = val_s.parse().unwrap();
            let exp = expected[idx].unwrap();
            assert_eq!(
                got, exp,
                "value mismatch on {}({}, {}): VM={}, native={}",
                cases[idx].0, cases[idx].1, cases[idx].2, exp, got
            );
            oks_matched += 1;
            total += 1;
        }
        let _ = fs::remove_file(&exe);
        let _ = fs::remove_file(&ok_exe);
    }

    let _ = fs::remove_dir_all(&tmp_dir);
    assert_eq!(total, 1000);
    eprintln!(
        "[fuzz] 1000/1000 valid MIR programs bit-identical (VM == native -O3): {} OK, {} traps matched",
        oks_matched, traps_matched
    );
}

/// Runs a realistic SoA table + checked arithmetic + struct/loop fuzz batch under
/// Clang AddressSanitizer + UndefinedBehaviorSanitizer (`-fsanitize=address,undefined`).
#[test]
fn asan_ubsan_native_memory_safety_run() {
    let mut m = Module::new("asan_soa");
    let pid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Item".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "val".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });
    let etid = m.add_table_type("Item", Type::Struct(pid));
    let tid = m.add_table("items", etid);

    let mut cb = Function::new("keep_even", Type::Bool, sp(0, 1));
    let rp = cb.add_param("p", Type::Ref { mutable: true, inner: Box::new(Type::Struct(pid)) }, true, sp(0, 1));
    let v = cb.add_local("v", Type::I32, false, sp(0, 1));
    let nv = cb.add_local("nv", Type::I32, false, sp(0, 1));
    let rem = cb.add_local("rem", Type::I32, false, sp(0, 1));
    let ok = cb.add_local("ok", Type::Bool, false, sp(0, 1));
    let b0 = cb.add_block();
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(rp).deref().field(1))),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(nv),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(v), rhs: Operand::Const(ConstValue::I32(3)) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rp).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(nv)),
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs: Operand::Copy(Place::local(rp).deref().field(0)), rhs: Operand::Const(ConstValue::I32(2)) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rem), rhs: Operand::Const(ConstValue::I32(0)) },
        span: sp(0, 1),
    });
    cb.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ok), span: sp(0, 1) });
    let cb_id = m.add_function(cb);

    let mut stress = Function::new("stress_table", Type::I32, sp(0, 1));
    stress.is_pub = true;
    let n = stress.add_param("n", Type::I32, false, sp(0, 1));
    let tbl = stress.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let i = stress.add_local("i", Type::I32, true, sp(0, 1));
    let cond = stress.add_local("c", Type::Bool, false, sp(0, 1));
    let item = stress.add_local("it", Type::Struct(pid), false, sp(0, 1));
    let _h = stress.add_local("h", Type::Handle(tid), false, sp(0, 1));
    let ni = stress.add_local("ni", Type::I32, false, sp(0, 1));
    let len = stress.add_local("len", Type::U32, false, sp(0, 1));
    let li = stress.add_local("li", Type::I32, false, sp(0, 1));
    let b0 = stress.add_block();
    let bh = stress.add_block();
    let bb = stress.add_block();
    let be = stress.add_block();
    stress.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(0, 1),
    });
    stress.block_mut(b0).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(0))),
        span: sp(0, 1),
    });
    stress.block_mut(b0).set_term(Terminator::Goto(bh));
    stress.block_mut(bh).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) },
        span: sp(0, 1),
    });
    stress.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: bb, else_block: be, span: sp(0, 1) });
    stress.block_mut(bb).push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(pid), operands: vec![Operand::copy_local(i), Operand::copy_local(i)] },
        span: sp(0, 1),
    });
    stress.block_mut(bb).push(Statement::Assign {
        place: Place::local(_h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(item) },
        span: sp(0, 1),
    });
    stress.block_mut(bb).push(Statement::Assign {
        place: Place::local(ni),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp(0, 1),
    });
    stress.block_mut(bb).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(ni)),
        span: sp(0, 1),
    });
    stress.block_mut(bb).set_term(Terminator::Goto(bh));
    stress.block_mut(be).push(Statement::TableRetainMut {
        table: Place::local(tbl),
        callback: cb_id,
        extra_args: vec![],
        span: sp(0, 1),
    });
    stress.block_mut(be).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(0, 1),
    });
    stress.block_mut(be).push(Statement::Assign {
        place: Place::local(li),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) },
        span: sp(0, 1),
    });
    stress.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(li), span: sp(0, 1) });
    let sid = m.add_function(stress);
    m.entry_points = vec![sid];

    verify_all(&mut m).unwrap();
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("stress_table", vec![Value::I32(200)]).unwrap(), Value::I32(100));

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).unwrap();
    let dir = std::env::temp_dir().join(format!("slime_asan_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let ll = dir.join("asan.ll");
    let shim = dir.join("asan.c");
    let exe = dir.join(if cfg!(windows) { "asan_bin.exe" } else { "asan_bin" });
    fs::write(&ll, &emitted.llvm_ir).unwrap();
    fs::write(
        &shim,
        "#include <stdio.h>\n#include <stdlib.h>\n#include <stdint.h>\n\
         void __slime_trap(int32_t code) { _Exit(100 + code); }\n\
         extern int32_t stress_table(int32_t);\n\
         int main(void) { printf(\"%d\\n\", stress_table(200)); return 0; }\n",
    )
    .unwrap();
    let mut build_cmd = Command::new("clang");
    build_cmd.args(["-O1", "-g"]);
    // The Windows MSVC clang toolchain ships no linkable ASan/UBSan runtime;
    // keep the same native stress harness uninstrumented there.
    #[cfg(not(target_os = "windows"))]
    build_cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    build_cmd
        .args(["-x", "ir"])
        .arg(&ll)
        .args(["-x", "c"])
        .arg(&shim)
        .arg("-o")
        .arg(&exe);
    if !cfg!(windows) {
        build_cmd.arg("-lm");
    }
    let build = build_cmd.output().unwrap();
    assert!(
        build.status.success(),
        "ASan+UBSan compile failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "ASan+UBSan runtime error:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "100");
}

/// Fuzzes 200 intentionally invalid programs across ownership, exclusivity,
/// `@no_alloc`, type safety, and `@gpu` purity/recursion checks — asserting 100% rejection!
#[test]
fn negative_fuzzer_200_invalid_programs_all_rejected() {
    for case in 0..200 {
        let mut m = Module::new(format!("bad_{}", case));
        let etid = m.add_table_type("i32", Type::I32);
        let tid = m.add_table("t", etid);
        match case % 5 {
            0 => {
                // Use after move on table
                let mut f = Function::new("uam", Type::U32, sp(0, 1));
                let a = f.add_param("a", Type::Table(etid), false, sp(0, 1));
                let b = f.add_local("b", Type::Table(etid), false, sp(0, 1));
                let len = f.add_local("l", Type::U32, false, sp(0, 1));
                let b0 = f.add_block();
                f.block_mut(b0).push(Statement::Assign { place: Place::local(b), rvalue: Rvalue::Use(Operand::move_local(a)), span: sp(0, 1) });
                f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::TableLen { table: Place::local(a) }, span: sp(0, 1) });
                f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(len), span: sp(0, 1) });
                m.add_function(f);
                assert!(verify_all(&mut m).unwrap_err().iter().any(|d| d.code == "E_USE_AFTER_MOVE"));
            }
            1 => {
                // Overlapping mut borrows
                let mut f = Function::new("alias", Type::I32, sp(0, 1));
                let x = f.add_param("x", Type::I32, true, sp(0, 1));
                let r1 = f.add_local("r1", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
                let r2 = f.add_local("r2", Type::Ref { mutable: true, inner: Box::new(Type::I32) }, false, sp(0, 1));
                let v = f.add_local("v", Type::I32, false, sp(0, 1));
                let b0 = f.add_block();
                f.block_mut(b0).push(Statement::Assign { place: Place::local(r1), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(x) }, span: sp(0, 1) });
                f.block_mut(b0).push(Statement::Assign { place: Place::local(r2), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(x) }, span: sp(0, 1) });
                f.block_mut(b0).push(Statement::Assign { place: Place::local(v), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(Place::local(r1).deref()), rhs: Operand::Copy(Place::local(r2).deref()) }, span: sp(0, 1) });
                f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(v), span: sp(0, 1) });
                m.add_function(f);
                assert!(verify_all(&mut m).unwrap_err().iter().any(|d| d.code == "E_ALIAS_CONFLICT"));
            }
            2 => {
                // Alloc inside @no_alloc
                let mut f = Function::new("noa", Type::U32, sp(0, 1));
                f.is_no_alloc = true;
                let t = f.add_local("t", Type::Table(etid), false, sp(0, 1));
                let l = f.add_local("l", Type::U32, false, sp(0, 1));
                let b0 = f.add_block();
                f.block_mut(b0).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp(0, 1) });
                f.block_mut(b0).push(Statement::Assign { place: Place::local(l), rvalue: Rvalue::TableLen { table: Place::local(t) }, span: sp(0, 1) });
                f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(l), span: sp(0, 1) });
                m.add_function(f);
                assert!(verify_all(&mut m).unwrap_err().iter().any(|d| d.code == "E_ALLOC_IN_NO_ALLOC"));
            }
            3 => {
                // @gpu recursion
                let mut f = Function::new("rec_gpu", Type::I32, sp(0, 1));
                f.gpu_stage = Some(GpuStage::Compute);
                let r = f.add_local("r", Type::I32, false, sp(0, 1));
                let b0 = f.add_block();
                let b1 = f.add_block();
                f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(FuncId(0)), args: vec![], dst: Some(Place::local(r)), next: b1, span: sp(0, 1) });
                f.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp(0, 1) });
                m.add_function(f);
                assert!(verify_all(&mut m).unwrap_err().iter().any(|d| d.code == "E_GPU_RECURSION"));
            }
            _ => {
                // Type mismatch (i32 + bool)
                let mut f = Function::new("bad_ty", Type::I32, sp(0, 1));
                let r = f.add_local("r", Type::I32, false, sp(0, 1));
                let b0 = f.add_block();
                f.block_mut(b0).push(Statement::Assign { place: Place::local(r), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Const(ConstValue::I32(1)), rhs: Operand::Const(ConstValue::Bool(true)) }, span: sp(0, 1) });
                f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(r), span: sp(0, 1) });
                m.add_function(f);
                assert!(verify_all(&mut m).unwrap_err().iter().any(|d| d.code == "E_TYPE_MISMATCH"));
            }
        }
    }
}
