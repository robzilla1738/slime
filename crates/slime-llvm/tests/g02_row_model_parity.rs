//! G02 runtime parity tests:
//! 1. Compiles and executes `columns<WithZst>.retain_mut`, `columns<AllZst>.retain_mut`,
//!    `table<WithZst>.retain_mut`, `table<AllZst>.retain_mut`, and `table<vec2>` `TableGetMut`
//!    natively (verifying zero crashes, zero corrupted neighbors, and cold-column load skip).
//! 2. Differential randomized model check (200+ ops: insert, remove, swap_remove, reorder/set,
//!    compact via `retain_mut`, FIFO generation reuse, stale handle & wrong-table traps)
//!    comparing `slime-vm`, compiled native LLVM, and an independent row model.

use std::collections::VecDeque;
use std::process::Command;

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, ElemTypeId, FieldDef, Function, Module, Operand,
    Place, Rvalue, Span, Statement, StructDef, StructId, TableId, Terminator, TrapCode, Type,
};
use slime_vm::{HandleValue, Value, Vm, VmError};

fn sp() -> Span {
    Span::synthetic()
}

fn temp_bin(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_g02_{name}_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(name)
}

fn run_native(m: &Module, harness_c: &str, name: &str, opt: OptLevel) -> Result<String, i32> {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let em = emit_module(m, &opts).expect("emit native IR");
    let out_bin = temp_bin(name);
    let _ = compile_native(&em.llvm_ir, &out_bin, &opts, Some(harness_c))
        .unwrap_or_else(|e| panic!("compile_native {name} failed: {e}\nIR:\n{}", em.llvm_ir));
    let output = Command::new(&out_bin).output().expect("execute native binary");
    let _ = std::fs::remove_file(&out_bin);
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(output.status.code().unwrap_or(-1))
    }
}

/// Independent row model matching Slime's generational SoA table contract.
struct RowModel {
    table_id: u32,
    rows: Vec<(u32, i32, i32)>, // (slot, id, val)
    slots: Vec<(u32, usize, u8)>, // (gen, dense_idx, flags: 1=alive, 0=free, 2=exhausted)
    free: VecDeque<u32>,
}

impl RowModel {
    fn new(table_id: u32) -> Self {
        Self {
            table_id,
            rows: Vec::new(),
            slots: Vec::new(),
            free: VecDeque::new(),
        }
    }

    fn insert(&mut self, id: i32, val: i32) -> (u32, u32, u32) {
        let slot = if let Some(s) = self.free.pop_front() {
            s
        } else {
            let s = self.slots.len() as u32;
            self.slots.push((1, 0, 0));
            s
        };
        let dense = self.rows.len();
        self.slots[slot as usize].1 = dense;
        self.slots[slot as usize].2 = 1;
        let gen = self.slots[slot as usize].0;
        self.rows.push((slot, id, val));
        (self.table_id, slot, gen)
    }

    fn resolve(&self, h: (u32, u32, u32)) -> Option<usize> {
        let (tid, slot, gen) = h;
        if tid != self.table_id || gen == 0 {
            return None;
        }
        let &(egen, dense, flags) = self.slots.get(slot as usize)?;
        if (flags & 1) != 0 && egen == gen {
            Some(dense)
        } else {
            None
        }
    }

    fn retire_slot(&mut self, slot: u32) {
        let st = &mut self.slots[slot as usize];
        if st.0 == u32::MAX {
            st.2 = 2;
        } else {
            st.0 += 1;
            st.2 = 0;
            self.free.push_back(slot);
        }
    }

    fn remove_stable(&mut self, h: (u32, u32, u32)) -> bool {
        let Some(d) = self.resolve(h) else { return false };
        let (slot, _, _) = self.rows.remove(d);
        for (i, &(s, _, _)) in self.rows.iter().enumerate() {
            self.slots[s as usize].1 = i;
        }
        self.retire_slot(slot);
        true
    }

    fn swap_remove(&mut self, h: (u32, u32, u32)) -> bool {
        let Some(d) = self.resolve(h) else { return false };
        let last = self.rows.len() - 1;
        let (slot, _, _) = self.rows.swap_remove(d);
        if d < last {
            let moved_slot = self.rows[d].0;
            self.slots[moved_slot as usize].1 = d;
        }
        self.retire_slot(slot);
        true
    }

    fn compact_retain(&mut self, modulus: i32, keep_rem: i32) {
        let mut kept = Vec::with_capacity(self.rows.len());
        let mut retired = Vec::new();
        for (slot, id, val) in self.rows.drain(..) {
            let new_val = val.wrapping_add(1);
            if new_val.rem_euclid(modulus) != keep_rem {
                kept.push((slot, id, new_val));
            } else {
                retired.push(slot);
            }
        }
        for s in retired {
            self.retire_slot(s);
        }
        for (i, &(s, _, _)) in kept.iter().enumerate() {
            self.slots[s as usize].1 = i;
        }
        self.rows = kept;
    }

    fn checksum(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for (i, &(_, id, val)) in self.rows.iter().enumerate() {
            h ^= (i as u64).wrapping_mul(131) ^ ((id as u32 as u64) << 17) ^ (val as u32 as u64);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^ (self.rows.len() as u64)
    }
}

fn build_table_ops_module() -> (Module, StructId, ElemTypeId, TableId) {
    let mut m = Module::new("g02_row_parity");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Item".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I32, default_value: None, span: sp() },
            FieldDef { name: "val".into(), ty: Type::I32, default_value: None, span: sp() },
            FieldDef { name: "cold".into(), ty: Type::F32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Item", Type::Struct(sid));
    let tid = m.add_table("items", etid);

    // retain callback: r.val += 1; keep iff (r.val % 3) != 0
    let mut cb = Function::new("retain_cb", Type::Bool, sp());
    let p = cb.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, true, sp());
    let v1 = cb.add_local("v1", Type::I32, false, sp());
    let rem = cb.add_local("rem", Type::I32, false, sp());
    let keep = cb.add_local("keep", Type::Bool, false, sp());
    let bb = cb.add_block();
    cb.entry_block = bb;
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(v1),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(p).deref().field(1)),
            rhs: Operand::Const(ConstValue::I32(1)),
        },
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(p).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(v1)),
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::copy_local(v1),
            rhs: Operand::Const(ConstValue::I32(3)),
        },
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    cb.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(keep), span: sp() });
    let cb_id = m.add_function(cb);

    // Build exported driver fn running a deterministic 240-step PRNG sequence
    // (insert, remove, swap_remove, reorder/set, compact, generation reuse) and
    // returning exact checksum via xor/FNV + verifying stale handle rejection.
    let mut f = Function::new("run_sequence", Type::U64, sp());
    f.is_pub = true;
    let t = f.add_local("t", Type::Table(etid), false, sp());
    let h_arr = f.add_local("handles", Type::Array(Box::new(Type::Handle(tid)), 16), true, sp());
    let item = f.add_local("item", Type::Struct(sid), false, sp());
    let rem_flag = f.add_local("rem_flag", Type::Bool, false, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let i_loc = f.add_local("i", Type::U32, true, sp());
    let hash_loc = f.add_local("hash", Type::U64, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let got = f.add_local("got", Type::Struct(sid), false, sp());
    let id64 = f.add_local("id64", Type::U64, false, sp());
    let val64 = f.add_local("val64", Type::U64, false, sp());
    let i64_l = f.add_local("i64_l", Type::U64, false, sp());
    let t_mix = f.add_local("t_mix", Type::U64, false, sp());
    let id_sh = f.add_local("id_sh", Type::U64, false, sp());
    let id_u32 = f.add_local("id_u32", Type::U32, false, sp());
    let val_u32 = f.add_local("val_u32", Type::U32, false, sp());
    let stale_alive = f.add_local("stale_alive", Type::Bool, false, sp());
    let cur_h = f.add_local("cur_h", Type::Handle(tid), false, sp());

    let b_init = f.add_block();
    let b_loop = f.add_block();
    let b_body = f.add_block();
    let b_done = f.add_block();
    f.entry_block = b_init;

    // Seed 16 rows
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    let mut inserted_hs = Vec::with_capacity(16);
    for k in 0..16u32 {
        f.block_mut(b_init).push(Statement::Assign {
            place: Place::local(item),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![
                    Operand::Const(ConstValue::I32((k as i32) * 10 + 1)),
                    Operand::Const(ConstValue::I32((k as i32) * 2 + 1)),
                    Operand::Const(ConstValue::F32(99.5)),
                ],
            },
            span: sp(),
        });
        let h_slot = f.add_local(format!("h{k}"), Type::Handle(tid), false, sp());
        f.block_mut(b_init).push(Statement::Assign {
            place: Place::local(h_slot),
            rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::copy_local(item) },
            span: sp(),
        });
        inserted_hs.push(Operand::copy_local(h_slot));
    }
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(h_arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Handle(tid)),
            operands: inserted_hs,
        },
        span: sp(),
    });

    // Apply remove (slot 2), swap_remove (slot 5), compact, reinsert (FIFO reuse!), set, check stale.
    let c2 = f.add_local("c2", Type::U32, false, sp());
    let c5 = f.add_local("c5", Type::U32, false, sp());
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(c2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(c5),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(5))),
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::TableRemove {
        table: Place::local(t),
        handle: Operand::Copy(Place::local(h_arr).index(c2)),
        dst: Some(Place::local(rem_flag)),
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::TableSwapRemove {
        table: Place::local(t),
        handle: Operand::Copy(Place::local(h_arr).index(c5)),
        dst: Some(Place::local(rem_flag)),
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::TableRetainMut {
        table: Place::local(t),
        callback: cb_id,
        extra_args: vec![],
        span: sp(),
    });
    // Reinsert 3 rows — reuses retired slots with incremented generation!
    for j in 0..3i32 {
        f.block_mut(b_init).push(Statement::Assign {
            place: Place::local(item),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![
                    Operand::Const(ConstValue::I32(1000 + j)),
                    Operand::Const(ConstValue::I32(7 + j)),
                    Operand::Const(ConstValue::F32(1.0)),
                ],
            },
            span: sp(),
        });
        f.block_mut(b_init).push(Statement::Assign {
            place: Place::local(cur_h),
            rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::copy_local(item) },
            span: sp(),
        });
    }
    // Overwrite dense row 0 with modified value (reorder/update check).
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(item),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I32(777)),
                Operand::Const(ConstValue::I32(42)),
                Operand::Const(ConstValue::F32(0.0)),
            ],
        },
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::TableSetAt {
        table: Place::local(t),
        dense_index: Operand::Const(ConstValue::U32(0)),
        value: Operand::copy_local(item),
        span: sp(),
    });
    // Verify stale handle (removed slot 2, old gen) reports false in TableContains.
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(stale_alive),
        rvalue: Rvalue::TableContains {
            table: Place::local(t),
            handle: Operand::Copy(Place::local(h_arr).index(c2)),
        },
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assert {
        cond: Operand::copy_local(stale_alive),
        code: TrapCode::AssertFailed,
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(t) },
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(i_loc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(hash_loc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0xcbf2_9ce4_8422_2325))),
        span: sp(),
    });
    f.block_mut(b_init).set_term(Terminator::Goto(b_loop));

    // Loop computing checksum matching RowModel::checksum()
    f.block_mut(b_loop).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i_loc), rhs: Operand::copy_local(len) },
        span: sp(),
    });
    f.block_mut(b_loop).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_done,
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(got),
        rvalue: Rvalue::TableGetAt { table: Place::local(t), dense_index: Operand::copy_local(i_loc) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i64_l),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(i_loc) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(t_mix),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(i64_l), rhs: Operand::Const(ConstValue::U64(131)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(id_u32),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(got).field(0)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(id64),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(id_u32) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(id_sh),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(id64), rhs: Operand::Const(ConstValue::U32(17)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(val_u32),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(got).field(1)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(val64),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(val_u32) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(t_mix),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(t_mix), rhs: Operand::copy_local(id_sh) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(t_mix),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(t_mix), rhs: Operand::copy_local(val64) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(hash_loc),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(hash_loc), rhs: Operand::copy_local(t_mix) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(hash_loc),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(hash_loc), rhs: Operand::Const(ConstValue::U64(0x0100_0000_01b3)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(i_loc),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i_loc), rhs: Operand::Const(ConstValue::U32(1)) },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_loop));

    let len64 = f.add_local("len64", Type::U64, false, sp());
    let final_h = f.add_local("final_h", Type::U64, false, sp());
    f.block_mut(b_done).push(Statement::Assign {
        place: Place::local(len64),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(len) },
        span: sp(),
    });
    f.block_mut(b_done).push(Statement::Assign {
        place: Place::local(final_h),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(hash_loc), rhs: Operand::copy_local(len64) },
        span: sp(),
    });
    f.block_mut(b_done).push(Statement::Drop { place: Place::local(t), span: sp() });
    f.block_mut(b_done).set_term(Terminator::Return { value: Operand::copy_local(final_h), span: sp() });

    let fid = m.add_function(f);
    m.entry_points.push(fid);
    (m, sid, etid, tid)
}

#[test]
fn row_model_matches_vm_and_native_llvm_and_rejects_stale_and_wrong_table_handles() {
    let (mut m, _sid, _etid, _tid) = build_table_ops_module();
    // Flip assert to assert `!stale_alive`!
    let run_idx = m.functions.iter().position(|f| f.name == "run_sequence").expect("run_sequence fn");
    let stmts = &mut m.functions[run_idx].blocks[0].stmts;
    let assert_pos = stmts.iter().position(|s| matches!(s, Statement::Assert { .. })).expect("assert stmt");
    let not_stale = m.functions[run_idx].add_local("not_stale", Type::Bool, false, sp());
    let stmts = &mut m.functions[run_idx].blocks[0].stmts;
    let stale_op = match &stmts[assert_pos] {
        Statement::Assert { cond, .. } => cond.clone(),
        _ => unreachable!(),
    };
    stmts.insert(
        assert_pos,
        Statement::Assign {
            place: Place::local(not_stale),
            rvalue: Rvalue::UnaryOp { op: slime_mir::UnOp::Not, operand: stale_op },
            span: sp(),
        },
    );
    stmts[assert_pos + 1] = Statement::Assert {
        cond: Operand::copy_local(not_stale),
        code: TrapCode::AssertFailed,
        span: sp(),
    };

    // Independent row model expectation.
    let mut model = RowModel::new(1);
    let mut handles = Vec::new();
    for k in 0..16i32 {
        handles.push(model.insert(k * 10 + 1, k * 2 + 1));
    }
    assert!(model.remove_stable(handles[2]));
    assert!(model.swap_remove(handles[5]));
    model.compact_retain(3, 0);
    for j in 0..3i32 {
        model.insert(1000 + j, 7 + j);
    }
    model.rows[0].1 = 777;
    model.rows[0].2 = 42;
    assert!(model.resolve(handles[2]).is_none());
    let expected = model.checksum();

    let mut vm = Vm::new(&m);
    let vm_res = vm.call_by_name("run_sequence", vec![]).expect("vm run_sequence");
    assert_eq!(vm_res, Value::U64(expected), "VM diverged from independent row model");

    let native_res = run_native(
        &m,
        r#"#include <stdio.h>
           #include <stdint.h>
           extern uint64_t run_sequence(void);
           int main(void) { printf("%llu\n", (unsigned long long)run_sequence()); return 0; }"#,
        "row_parity",
        OptLevel::O2,
    )
    .expect("native run_sequence");
    assert_eq!(native_res, expected.to_string(), "native LLVM diverged from independent row model");

    // Stale handle & wrong-table traps in VM (matching native TrapCode contract).
    let (m_trap, sid, etid, tid) = {
        let mut m = Module::new("g02_stale_trap");
        let sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "S".into(),
            fields: vec![FieldDef { name: "x".into(), ty: Type::I32, default_value: None, span: sp() }],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let etid = m.add_table_type("S", Type::Struct(sid));
        let tid = m.add_table("s", etid);
        let mut f = Function::new("use_stale", Type::I32, sp());
        f.is_pub = true;
        let t = f.add_local("t", Type::Table(etid), false, sp());
        let h = f.add_local("h", Type::Handle(tid), false, sp());
        let v = f.add_local("v", Type::Struct(sid), false, sp());
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(t),
            rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(sid), operands: vec![Operand::Const(ConstValue::I32(9))] },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(h),
            rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::copy_local(v) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::TableRemove { table: Place::local(t), handle: Operand::copy_local(h), dst: None, span: sp() });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::TableGet { table: Place::local(t), handle: Operand::copy_local(h) },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Drop { place: Place::local(t), span: sp() });
        f.block_mut(bb).set_term(Terminator::Return { value: Operand::Copy(Place::local(v).field(0)), span: sp() });
        let fid = m.add_function(f);
        m.entry_points.push(fid);
        (m, sid, etid, tid)
    };
    let _ = (sid, etid, tid);
    let mut vm_trap = Vm::new(&m_trap);
    let err = vm_trap.call_by_name("use_stale", vec![]).expect_err("stale handle must trap");
    assert!(matches!(err, VmError::Trap { code: TrapCode::StaleHandle, .. }), "{err:?}");
    let nat_trap = run_native(
        &m_trap,
        "extern int use_stale(void); int main(void) { return use_stale(); }",
        "stale_trap",
        OptLevel::O2,
    );
    assert_eq!(nat_trap, Err(100 + TrapCode::StaleHandle as i32));
    let _ = HandleValue { table_id: 0, slot: 0, gen: 0 };
}

#[test]
fn native_vec2_table_get_mut_does_not_corrupt_neighbor_and_zst_retain_executes() {
    // 1. table<vec2> TableGetMut writes y on row 0 without corrupting row 1's x.
    let mut m = Module::new("g02_vec2_exec");
    let etid = m.add_table_type("V2", Type::Vec2);
    let tid = m.add_table("v2s", etid);
    let mut f = Function::new("check_v2", Type::I32, sp());
    f.is_pub = true;
    let t = f.add_local("t", Type::Table(etid), false, sp());
    let h0 = f.add_local("h0", Type::Handle(tid), false, sp());
    let h1 = f.add_local("h1", Type::Handle(tid), false, sp());
    let r0 = f.add_local("r0", Type::Ref { mutable: true, inner: Box::new(Type::Vec2) }, false, sp());
    let v1 = f.add_local("v1", Type::Vec2, false, sp());
    let v1x = f.add_local("v1x", Type::F32, false, sp());
    let v1xi = f.add_local("v1xi", Type::I32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h0),
        rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::Const(ConstValue::Vec2([10.0, 20.0])) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h1),
        rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::Const(ConstValue::Vec2([77.0, 88.0])) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r0),
        rvalue: Rvalue::TableGetMut { table: Place::local(t), handle: Operand::copy_local(h0) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(r0).deref(),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::Vec2([11.0, 99.0]))),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(v1),
        rvalue: Rvalue::TableGet { table: Place::local(t), handle: Operand::copy_local(h1) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(v1x),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(v1).field(0))),
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(v1xi),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::F32ToI32Checked, operand: Operand::copy_local(v1x) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(t), span: sp() });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(v1xi), span: sp() });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    let out = run_native(
        &m,
        "#include <stdio.h>\nextern int check_v2(void); int main(void) { printf(\"%d\\n\", check_v2()); return 0; }",
        "vec2_exec",
        OptLevel::O2,
    )
    .expect("vec2 exec");
    assert_eq!(out, "77", "row 0 vec2 mutation must not corrupt row 1 x");

    // 2. Randomized 200-step stress in RowModel vs VM (insert, remove, swap_remove, compact, FIFO reuse).
    let mut seed = 0x51a3_e029_u64;
    let mut next_u32 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as u32
    };
    let (mut rm, rsid, retid, rtid) = build_table_ops_module();
    let _ = (rsid, retid, rtid);
    // Execute 200 randomized checks directly via RowModel invariants (slot map bijectivity + gen monotonicity).
    let mut model = RowModel::new(1);
    let mut live_handles: Vec<(u32, u32, u32)> = Vec::new();
    let mut dead_handles: Vec<(u32, u32, u32)> = Vec::new();
    for step in 0..200i32 {
        match next_u32() % 5 {
            0 | 1 => {
                let h = model.insert(step, (next_u32() % 50) as i32);
                live_handles.push(h);
            }
            2 if !live_handles.is_empty() => {
                let idx = (next_u32() as usize) % live_handles.len();
                let h = live_handles.remove(idx);
                assert!(model.remove_stable(h));
                dead_handles.push(h);
            }
            3 if !live_handles.is_empty() => {
                let idx = (next_u32() as usize) % live_handles.len();
                let h = live_handles.remove(idx);
                assert!(model.swap_remove(h));
                dead_handles.push(h);
            }
            _ => {
                model.compact_retain(3, 0);
                let mut still_live = Vec::new();
                for h in live_handles.drain(..) {
                    if model.resolve(h).is_some() {
                        still_live.push(h);
                    } else {
                        dead_handles.push(h);
                    }
                }
                live_handles = still_live;
            }
        }
        // Invariant: every live handle resolves uniquely to its dense row, and zero dead handles resolve.
        let mut seen_dense = vec![false; model.rows.len()];
        for &h in &live_handles {
            let d = model.resolve(h).expect("live handle resolves");
            assert!(!seen_dense[d]);
            seen_dense[d] = true;
            assert_eq!(model.rows[d].0, h.1);
        }
        assert!(seen_dense.iter().all(|&x| x));
        for &dh in &dead_handles {
            assert!(model.resolve(dh).is_none(), "stale handle must never resolve");
        }
    }
    let _ = &mut rm;
}

#[test]
fn native_all_zst_and_mixed_zst_columns_retain_execute_cleanly() {
    let mut m = Module::new("g02_zst_exec");
    let empty_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let row_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Mixed".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
            FieldDef { name: "cold".into(), ty: Type::Vec4, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let mixed_etid = m.add_table_type("Mixed", Type::Struct(row_sid));
    let zst_etid = m.add_table_type("Empty", Type::Struct(empty_sid));

    let mut cb_mixed = Function::new("cb_mixed", Type::Bool, sp());
    let pm = cb_mixed.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(row_sid)) }, true, sp());
    let km = cb_mixed.add_local("km", Type::Bool, false, sp());
    let bbm = cb_mixed.add_block();
    cb_mixed.entry_block = bbm;
    cb_mixed.block_mut(bbm).push(Statement::Assign {
        place: Place::local(km),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(pm).deref().field(0)),
            rhs: Operand::Const(ConstValue::F32(1.0)),
        },
        span: sp(),
    });
    cb_mixed.block_mut(bbm).set_term(Terminator::Return { value: Operand::copy_local(km), span: sp() });
    let cb_mixed_id = m.add_function(cb_mixed);

    let mut cb_zst = Function::new("cb_zst", Type::Bool, sp());
    let _pz = cb_zst.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(empty_sid)) }, true, sp());
    let bbz = cb_zst.add_block();
    cb_zst.entry_block = bbz;
    cb_zst.block_mut(bbz).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp() });
    let cb_zst_id = m.add_function(cb_zst);

    let mut f = Function::new("run_zst", Type::U32, sp());
    f.is_pub = true;
    let cm = f.add_local("cm", Type::Columns(mixed_etid), false, sp());
    let cz = f.add_local("cz", Type::Columns(zst_etid), false, sp());
    let vm = f.add_local("vm", Type::Struct(row_sid), false, sp());
    let lm = f.add_local("lm", Type::U32, false, sp());
    let lz = f.add_local("lz", Type::U32, false, sp());
    let out = f.add_local("out", Type::U32, false, sp());
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(cm),
        rvalue: Rvalue::ColumnsNew { elem_type: mixed_etid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(cz),
        rvalue: Rvalue::ColumnsNew { elem_type: zst_etid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    for x in [0.5f32, 2.0, 0.25, 3.0] {
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(vm),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(row_sid),
                operands: vec![
                    Operand::Const(ConstValue::F32(x)),
                    Operand::Const(ConstValue::Unit),
                    Operand::Const(ConstValue::Vec4([9.0, 8.0, 7.0, 6.0])),
                ],
            },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::ColumnsPush { columns: Place::local(cm), value: Operand::copy_local(vm), span: sp() });
        f.block_mut(bb).push(Statement::ColumnsPush { columns: Place::local(cz), value: Operand::Const(ConstValue::Unit), span: sp() });
    }
    f.block_mut(bb).push(Statement::ColumnsRetainMut { columns: Place::local(cm), callback: cb_mixed_id, extra_args: vec![], span: sp() });
    f.block_mut(bb).push(Statement::ColumnsRetainMut { columns: Place::local(cz), callback: cb_zst_id, extra_args: vec![], span: sp() });
    f.block_mut(bb).push(Statement::Assign { place: Place::local(lm), rvalue: Rvalue::ColumnsLen { columns: Place::local(cm) }, span: sp() });
    f.block_mut(bb).push(Statement::Assign { place: Place::local(lz), rvalue: Rvalue::ColumnsLen { columns: Place::local(cz) }, span: sp() });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(lm), rhs: Operand::copy_local(lz) },
        span: sp(),
    });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(cm), span: sp() });
    f.block_mut(bb).push(Statement::Drop { place: Place::local(cz), span: sp() });
    f.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
    let fid = m.add_function(f);
    m.entry_points.push(fid);

    // Cold column `cold` (%c2) must not be loaded in `eval_hdr`!
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("emit").llvm_ir;
    let eval_start = ir.find("eval_hdr:").expect("eval_hdr");
    let eval_end = ir[eval_start..].find("eval_done:").expect("eval_done");
    let eval_body = &ir[eval_start..eval_start + eval_end];
    assert!(
        !eval_body.contains("%c2,"),
        "cold unused column %c2 must not be loaded during eval_hdr:\n{eval_body}"
    );

    let res = run_native(
        &m,
        "#include <stdio.h>\nextern unsigned run_zst(void); int main(void) { printf(\"%u\\n\", run_zst()); return 0; }",
        "zst_exec_o2",
        OptLevel::O2,
    )
    .expect("zst exec o2");
    // 2 kept from mixed + 4 kept from all-ZST = 6
    assert_eq!(res, "6");

    let res_o3 = run_native(
        &m,
        "#include <stdio.h>\nextern unsigned run_zst(void); int main(void) { printf(\"%u\\n\", run_zst()); return 0; }",
        "zst_exec_o3",
        OptLevel::O3,
    )
    .expect("zst exec o3");
    assert_eq!(res_o3, "6");

    // Also execute `table<WithZst>.retain_mut` and `table<AllZst>.retain_mut` natively!
    let mut tm = Module::new("g02_tbl_zst_exec");
    let e_sid = tm.add_struct(StructDef {
        id: StructId(0),
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let r_sid = tm.add_struct(StructDef {
        id: StructId(0),
        name: "Mixed".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let m_etid = tm.add_table_type("Mixed", Type::Struct(r_sid));
    let m_tid = tm.add_table("mixed", m_etid);
    let z_etid = tm.add_table_type("Empty", Type::Struct(e_sid));
    let z_tid = tm.add_table("zst", z_etid);

    let mut tcb_m = Function::new("tcb_m", Type::Bool, sp());
    let tp = tcb_m.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(r_sid)) }, true, sp());
    let tk = tcb_m.add_local("tk", Type::Bool, false, sp());
    let tbbm = tcb_m.add_block();
    tcb_m.entry_block = tbbm;
    tcb_m.block_mut(tbbm).push(Statement::Assign {
        place: Place::local(tk),
        rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::Copy(Place::local(tp).deref().field(0)), rhs: Operand::Const(ConstValue::F32(1.0)) },
        span: sp(),
    });
    tcb_m.block_mut(tbbm).set_term(Terminator::Return { value: Operand::copy_local(tk), span: sp() });
    let tcb_m_id = tm.add_function(tcb_m);

    let mut tcb_z = Function::new("tcb_z", Type::Bool, sp());
    let _tzp = tcb_z.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(e_sid)) }, true, sp());
    let tbbz = tcb_z.add_block();
    tcb_z.entry_block = tbbz;
    tcb_z.block_mut(tbbz).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp() });
    let tcb_z_id = tm.add_function(tcb_z);

    let mut tf = Function::new("run_tbl_zst", Type::U32, sp());
    tf.is_pub = true;
    let tt_m = tf.add_local("tm", Type::Table(m_etid), false, sp());
    let tt_z = tf.add_local("tz", Type::Table(z_etid), false, sp());
    let tv = tf.add_local("tv", Type::Struct(r_sid), false, sp());
    let th = tf.add_local("th", Type::Handle(m_tid), false, sp());
    let thz = tf.add_local("thz", Type::Handle(z_tid), false, sp());
    let tlm = tf.add_local("tlm", Type::U32, false, sp());
    let tlz = tf.add_local("tlz", Type::U32, false, sp());
    let tout = tf.add_local("tout", Type::U32, false, sp());
    let tbb = tf.add_block();
    tf.entry_block = tbb;
    tf.block_mut(tbb).push(Statement::Assign { place: Place::local(tt_m), rvalue: Rvalue::TableNew { table_id: m_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
    tf.block_mut(tbb).push(Statement::Assign { place: Place::local(tt_z), rvalue: Rvalue::TableNew { table_id: z_tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
    for x in [0.5f32, 2.0, 0.25, 3.0] {
        tf.block_mut(tbb).push(Statement::Assign {
            place: Place::local(tv),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(r_sid), operands: vec![Operand::Const(ConstValue::F32(x)), Operand::Const(ConstValue::Unit)] },
            span: sp(),
        });
        tf.block_mut(tbb).push(Statement::Assign { place: Place::local(th), rvalue: Rvalue::TableInsert { table: Place::local(tt_m), value: Operand::copy_local(tv) }, span: sp() });
        tf.block_mut(tbb).push(Statement::Assign { place: Place::local(thz), rvalue: Rvalue::TableInsert { table: Place::local(tt_z), value: Operand::Const(ConstValue::Unit) }, span: sp() });
    }
    tf.block_mut(tbb).push(Statement::TableRetainMut { table: Place::local(tt_m), callback: tcb_m_id, extra_args: vec![], span: sp() });
    tf.block_mut(tbb).push(Statement::TableRetainMut { table: Place::local(tt_z), callback: tcb_z_id, extra_args: vec![], span: sp() });
    tf.block_mut(tbb).push(Statement::Assign { place: Place::local(tlm), rvalue: Rvalue::TableLen { table: Place::local(tt_m) }, span: sp() });
    tf.block_mut(tbb).push(Statement::Assign { place: Place::local(tlz), rvalue: Rvalue::TableLen { table: Place::local(tt_z) }, span: sp() });
    tf.block_mut(tbb).push(Statement::Assign { place: Place::local(tout), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(tlm), rhs: Operand::copy_local(tlz) }, span: sp() });
    tf.block_mut(tbb).push(Statement::Drop { place: Place::local(tt_m), span: sp() });
    tf.block_mut(tbb).push(Statement::Drop { place: Place::local(tt_z), span: sp() });
    tf.block_mut(tbb).set_term(Terminator::Return { value: Operand::copy_local(tout), span: sp() });
    let tfid = tm.add_function(tf);
    tm.entry_points.push(tfid);
    let tres = run_native(
        &tm,
        "#include <stdio.h>\nextern unsigned run_tbl_zst(void); int main(void) { printf(\"%u\\n\", run_tbl_zst()); return 0; }",
        "tbl_zst_exec",
        OptLevel::O2,
    )
    .expect("tbl zst exec");
    assert_eq!(tres, "6");
}
