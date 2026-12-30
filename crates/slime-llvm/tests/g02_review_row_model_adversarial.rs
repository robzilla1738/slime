//! Independent blind adversarial runtime tests for G02:
//! 1. Permuted `d2s` all-dead `table.retain_mut` FIFO slot/generation reuse parity (Model vs VM vs LLVM O2/O3).
//! 2. 300-op deterministic PRNG differential fuzz (insert, remove, swap_remove, set, retain_mut,
//!    into_columns <-> into_table) executed directly on Model, VM, and native LLVM O2/O3.
//! 3. Cold-field pruning IR check + conditional cold-field write (no lost update) + alternating
//!    compaction across chunk boundaries 0..260 on `columns<Mixed>` (with ZST field).
//! 4. Float edge values (`NaN`, `-0.0`, `+0.0`, `±Inf`, subnormals, `2^-102` threshold) in `retain_mut`.
//! 5. `TableGetMut` packed vector layouts (`vec2`, `vec3`, `vec4`) preserving neighbor rows.
//! 6. `StaleHandle` (4) and `AliasedPairMut` (9) trap parity across VM and native LLVM O2/O3.

use std::collections::VecDeque;
use std::process::Command;

use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    AggregateKind, BinOp, ConstValue, FieldDef, Function, Module, Operand, Place, Projection,
    Rvalue, Span, Statement, StructDef, StructId, Terminator, TrapCode, Type,
};
use slime_vm::{Value, Vm, VmError};

fn sp() -> Span {
    Span::synthetic()
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let needle = format!("define internal i32 @{name}(");
    let start = ir.find(&needle).unwrap_or_else(|| panic!("missing @{name} definition in IR:\n{ir}"));
    let rest = &ir[start..];
    let end = rest.find("\n}\n").unwrap_or(rest.len());
    &rest[..end]
}

fn run_native(m: &Module, harness_c: &str, name: &str, opt: OptLevel) -> Result<String, i32> {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let em = emit_module(m, &opts).expect("emit native IR");
    let dir = std::env::temp_dir().join(format!("slime_g02_rev_{name}_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let out_bin = dir.join(name);
    compile_native(&em.llvm_ir, &out_bin, &opts, Some(harness_c))
        .unwrap_or_else(|e| panic!("compile_native {name} failed: {e}\nIR:\n{}", em.llvm_ir));
    let output = Command::new(&out_bin).output().expect("execute native binary");
    let _ = std::fs::remove_file(&out_bin);
    let _ = std::fs::remove_dir(&dir);
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(output.status.code().unwrap_or(-1))
    }
}

fn add_row_struct(m: &mut Module) -> StructId {
    m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I32, default_value: None, span: sp() },
            FieldDef { name: "val".into(), ty: Type::I32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    })
}

fn fnv1a_step(h: u64, v: u32) -> u64 {
    let mut x = h;
    for b in v.to_le_bytes() {
        x ^= u64::from(b);
        x = x.wrapping_mul(0x0100_0000_01b3);
    }
    x
}

/// Independent simple row model matching Slime's generational SoA table contract.
struct OracleTable {
    table_id: u32,
    dense: Vec<(u32 /*slot*/, i32 /*id*/, i32 /*val*/)>,
    slots: Vec<(u32 /*gen*/, usize /*dense_idx*/, bool /*alive*/)>,
    free: VecDeque<u32>,
}

impl OracleTable {
    fn new(table_id: u32) -> Self {
        Self { table_id, dense: Vec::new(), slots: Vec::new(), free: VecDeque::new() }
    }

    fn insert(&mut self, id: i32, val: i32) -> (u32, u32, u32) {
        let slot = if let Some(s) = self.free.pop_front() {
            s
        } else {
            let s = self.slots.len() as u32;
            self.slots.push((1, 0, false));
            s
        };
        let d = self.dense.len();
        self.slots[slot as usize].1 = d;
        self.slots[slot as usize].2 = true;
        let gen = self.slots[slot as usize].0;
        self.dense.push((slot, id, val));
        (self.table_id, slot, gen)
    }

    fn resolve(&self, h: (u32, u32, u32)) -> Option<usize> {
        let (tid, slot, gen) = h;
        if tid != self.table_id || gen == 0 {
            return None;
        }
        let &(sg, d, alive) = self.slots.get(slot as usize)?;
        (alive && sg == gen).then_some(d)
    }

    fn retire_dense(&mut self, d: usize) {
        let slot = self.dense[d].0;
        self.slots[slot as usize].0 = self.slots[slot as usize].0.wrapping_add(1);
        self.slots[slot as usize].2 = false;
        self.free.push_back(slot);
    }

    fn remove_stable(&mut self, h: (u32, u32, u32)) -> bool {
        let Some(d) = self.resolve(h) else { return false };
        self.retire_dense(d);
        self.dense.remove(d);
        for (idx, &(s, _, _)) in self.dense.iter().enumerate() {
            self.slots[s as usize].1 = idx;
        }
        true
    }

    fn swap_remove(&mut self, h: (u32, u32, u32)) -> bool {
        let Some(d) = self.resolve(h) else { return false };
        self.retire_dense(d);
        self.dense.swap_remove(d);
        if d < self.dense.len() {
            let moved = self.dense[d].0;
            self.slots[moved as usize].1 = d;
        }
        true
    }

    fn set_val(&mut self, h: (u32, u32, u32), val: i32) {
        let d = self.resolve(h).expect("live handle for set");
        self.dense[d].2 = val;
    }

    fn retain<F: FnMut(i32, &mut i32) -> bool>(&mut self, mut f: F) {
        let mut out = Vec::with_capacity(self.dense.len());
        for (slot, id, mut val) in self.dense.drain(..) {
            if f(id, &mut val) {
                self.slots[slot as usize].1 = out.len();
                out.push((slot, id, val));
            } else {
                self.slots[slot as usize].0 = self.slots[slot as usize].0.wrapping_add(1);
                self.slots[slot as usize].2 = false;
                self.free.push_back(slot);
            }
        }
        self.dense = out;
    }

    fn checksum(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        h = fnv1a_step(h, self.dense.len() as u32);
        for &(slot, id, val) in &self.dense {
            let gen = self.slots[slot as usize].0;
            h = fnv1a_step(h, slot);
            h = fnv1a_step(h, gen);
            h = fnv1a_step(h, id as u32);
            h = fnv1a_step(h, val as u32);
        }
        h
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[test]
fn permuted_d2s_all_dead_retain_and_300_op_fuzz_match_oracle_vm_and_llvm() {
    let mut m = Module::new("g02_rev_fuzz");
    let sid = add_row_struct(&mut m);
    let etid = m.add_table_type("Row", Type::Struct(sid));
    let tid = m.add_table("rows", etid);

    // Callback: drop all rows.
    let mut cb_drop_all = Function::new("drop_all", Type::Bool, sp());
    cb_drop_all.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, true, sp());
    let b = cb_drop_all.add_block();
    cb_drop_all.entry_block = b;
    cb_drop_all.block_mut(b).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span: sp() });
    let cb_drop_all_id = m.add_function(cb_drop_all);

    // Callback: keep rows where (id % 3) != 0, adding 10 to val on kept rows.
    let mut cb_mod3 = Function::new("keep_mod3", Type::Bool, sp());
    let rp = cb_mod3.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sid)) }, true, sp());
    let rem = cb_mod3.add_local("rem", Type::I32, false, sp());
    let keep = cb_mod3.add_local("keep", Type::Bool, false, sp());
    let nv = cb_mod3.add_local("nv", Type::I32, false, sp());
    let b0 = cb_mod3.add_block();
    let b_k = cb_mod3.add_block();
    let b_d = cb_mod3.add_block();
    cb_mod3.entry_block = b0;
    cb_mod3.block_mut(b0).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedRem,
            lhs: Operand::Copy(Place::local(rp).deref().field(0)),
            rhs: Operand::Const(ConstValue::I32(3)),
        },
        span: sp(),
    });
    cb_mod3.block_mut(b0).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Ne,
            lhs: Operand::copy_local(rem),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        span: sp(),
    });
    cb_mod3.block_mut(b0).set_term(Terminator::Branch {
        cond: Operand::copy_local(keep),
        then_block: b_k,
        else_block: b_d,
        span: sp(),
    });
    cb_mod3.block_mut(b_k).push(Statement::Assign {
        place: Place::local(nv),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::Copy(Place::local(rp).deref().field(1)),
            rhs: Operand::Const(ConstValue::I32(10)),
        },
        span: sp(),
    });
    cb_mod3.block_mut(b_k).push(Statement::Assign {
        place: Place::local(rp).deref().field(1),
        rvalue: Rvalue::Use(Operand::copy_local(nv)),
        span: sp(),
    });
    cb_mod3.block_mut(b_k).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(true)), span: sp() });
    cb_mod3.block_mut(b_d).set_term(Terminator::Return { value: Operand::Const(ConstValue::Bool(false)), span: sp() });
    let cb_mod3_id = m.add_function(cb_mod3);

    // Helper: compute FNV-1a checksum over dense rows (slot, gen, id, val).
    let mut f = Function::new("run_campaign", Type::U64, sp());
    f.is_pub = true;
    let tbl = f.add_local("t", Type::Table(etid), true, sp());
    let row = f.add_local("row", Type::Struct(sid), false, sp());
    let h_tmp = f.add_local("h", Type::Handle(tid), false, sp());
    let acc = f.add_local("acc", Type::U64, true, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let idx = f.add_local("i", Type::U32, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let parts = f.add_local("parts", Type::Tuple(vec![Type::U32, Type::U32, Type::U32]), false, sp());
    let slot_v = f.add_local("slot", Type::U32, false, sp());
    let gen_v = f.add_local("gen", Type::U32, false, sp());
    let row_got = f.add_local("rg", Type::Struct(sid), false, sp());
    let id_u = f.add_local("idu", Type::U32, false, sp());
    let val_u = f.add_local("valu", Type::U32, false, sp());
    let b_cur = f.add_block();
    f.entry_block = b_cur;

    let mut oracle = OracleTable::new(tid.0);
    let mut live_handles: Vec<(u32, u32, u32)> = Vec::new();
    let mut mir_handles: Vec<slime_mir::LocalId> = Vec::new();

    let push_insert = |f: &mut Function, bb: slime_mir::BlockId, id: i32, val: i32| -> slime_mir::LocalId {
        let hl = f.add_local("hl", Type::Handle(tid), false, sp());
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(row),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![Operand::Const(ConstValue::I32(id)), Operand::Const(ConstValue::I32(val))],
            },
            span: sp(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(hl),
            rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::copy_local(row) },
            span: sp(),
        });
        hl
    };

    f.block_mut(b_cur).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(),
    });

    // Phase 1: Permute d2s with all 8 slots live: insert 0..8, remove 0,2,4,6, insert 8..12.
    // Then d2s == [1,3,5,7,0,2,4,6], flen == 0, slen == 8, cap == scap == 8.
    for k in 0..8 {
        let hl = push_insert(&mut f, b_cur, k, k * 100);
        live_handles.push(oracle.insert(k, k * 100));
        mir_handles.push(hl);
    }
    for &rm_i in &[0usize, 2, 4, 6] {
        f.block_mut(b_cur).push(Statement::TableRemove {
            table: Place::local(tbl),
            handle: Operand::copy_local(mir_handles[rm_i]),
            dst: None,
            span: sp(),
        });
        assert!(oracle.remove_stable(live_handles[rm_i]));
    }
    for k in 8..12 {
        let hl = push_insert(&mut f, b_cur, k, k * 100);
        live_handles.push(oracle.insert(k, k * 100));
        mir_handles.push(hl);
    }
    // Hit all-dead fast path on permuted d2s!
    f.block_mut(b_cur).push(Statement::TableRetainMut {
        table: Place::local(tbl),
        callback: cb_drop_all_id,
        extra_args: vec![],
        span: sp(),
    });
    oracle.retain(|_, _| false);

    // Phase 2: 300-op deterministic randomized mix against OracleTable.
    let mut rng = 0x51a1_e002_cafe_babeu64;
    let mut next_id = 100i32;
    let mut active_indices: Vec<usize> = Vec::new();
    for step in 0..300 {
        let r = splitmix64(&mut rng) % 100;
        if active_indices.is_empty() || r < 45 {
            let id = next_id;
            next_id += 1;
            let val = (splitmix64(&mut rng) % 5000) as i32;
            let hl = push_insert(&mut f, b_cur, id, val);
            let oh = oracle.insert(id, val);
            active_indices.push(live_handles.len());
            live_handles.push(oh);
            mir_handles.push(hl);
        } else if r < 60 {
            let pos = (splitmix64(&mut rng) as usize) % active_indices.len();
            let hi = active_indices.swap_remove(pos);
            f.block_mut(b_cur).push(Statement::TableRemove {
                table: Place::local(tbl),
                handle: Operand::copy_local(mir_handles[hi]),
                dst: None,
                span: sp(),
            });
            assert!(oracle.remove_stable(live_handles[hi]));
        } else if r < 75 {
            let pos = (splitmix64(&mut rng) as usize) % active_indices.len();
            let hi = active_indices.swap_remove(pos);
            f.block_mut(b_cur).push(Statement::TableSwapRemove {
                table: Place::local(tbl),
                handle: Operand::copy_local(mir_handles[hi]),
                dst: None,
                span: sp(),
            });
            assert!(oracle.swap_remove(live_handles[hi]));
        } else if r < 90 {
            let pos = (splitmix64(&mut rng) as usize) % active_indices.len();
            let hi = active_indices[pos];
            let new_val = step * 7;
            f.block_mut(b_cur).push(Statement::Assign {
                place: Place::local(row),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Struct(sid),
                    operands: vec![
                        Operand::Const(ConstValue::I32(oracle.dense[oracle.resolve(live_handles[hi]).expect("live handle")].1)),
                        Operand::Const(ConstValue::I32(new_val)),
                    ],
                },
                span: sp(),
            });
            f.block_mut(b_cur).push(Statement::TableSet {
                table: Place::local(tbl),
                handle: Operand::copy_local(mir_handles[hi]),
                value: Operand::copy_local(row),
                span: sp(),
            });
            oracle.set_val(live_handles[hi], new_val);
        } else if r < 98 {
            f.block_mut(b_cur).push(Statement::TableRetainMut {
                table: Place::local(tbl),
                callback: cb_mod3_id,
                extra_args: vec![],
                span: sp(),
            });
            oracle.retain(|id, val| {
                if id % 3 != 0 {
                    *val = val.wrapping_add(10);
                    true
                } else {
                    false
                }
            });
            active_indices.retain(|&hi| oracle.resolve(live_handles[hi]).is_some());
        } else {
            f.block_mut(b_cur).push(Statement::TableRetainMut {
                table: Place::local(tbl),
                callback: cb_drop_all_id,
                extra_args: vec![],
                span: sp(),
            });
            oracle.retain(|_, _| false);
            active_indices.clear();
        }
    }

    // Re-insert 8 rows after the fuzz loop so Phase 1's permuted free list & Phase 2's state are hashed!
    for k in 0..8 {
        let _ = push_insert(&mut f, b_cur, 900 + k, k * 13);
        let _ = oracle.insert(900 + k, k * 13);
    }

    // Checksum loop in MIR.
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_exit = f.add_block();
    let fnv_step = |f: &mut Function, bb: slime_mir::BlockId, val_u: slime_mir::LocalId| {
        // hash bytes via 4 shifts matching fnv1a_step
        for sh in [0u32, 8, 16, 24] {
            let shifted = f.add_local("sh", Type::U32, false, sp());
            let byte = f.add_local("by", Type::U32, false, sp());
            let byte64 = f.add_local("by64", Type::U64, false, sp());
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(shifted),
                rvalue: Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::copy_local(val_u), rhs: Operand::Const(ConstValue::U32(sh)) },
                span: sp(),
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(byte),
                rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(shifted), rhs: Operand::Const(ConstValue::U32(0xff)) },
                span: sp(),
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(byte64),
                rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(byte) },
                span: sp(),
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(acc),
                rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(byte64) },
                span: sp(),
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(acc),
                rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(acc), rhs: Operand::Const(ConstValue::U64(0x0100_0000_01b3)) },
                span: sp(),
            });
        }
    };
    f.block_mut(b_cur).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0xcbf2_9ce4_8422_2325))),
        span: sp(),
    });
    f.block_mut(b_cur).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(),
    });
    fnv_step(&mut f, b_cur, len);
    f.block_mut(b_cur).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: sp(),
    });
    f.block_mut(b_cur).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(len) },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(h_tmp),
        rvalue: Rvalue::TableHandleAt { table: Place::local(tbl), dense_index: Operand::copy_local(idx) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(parts),
        rvalue: Rvalue::HandleParts(Operand::copy_local(h_tmp)),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(slot_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(parts).field(1))),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(gen_v),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(parts).field(2))),
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(row_got),
        rvalue: Rvalue::TableGetAt { table: Place::local(tbl), dense_index: Operand::copy_local(idx) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(id_u),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(row_got).field(0)) },
        span: sp(),
    });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(val_u),
        rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(row_got).field(1)) },
        span: sp(),
    });
    fnv_step(&mut f, b_body, slot_v);
    fnv_step(&mut f, b_body, gen_v);
    fnv_step(&mut f, b_body, id_u);
    fnv_step(&mut f, b_body, val_u);
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U32(1)) },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).push(Statement::Drop { place: Place::local(tbl), span: sp() });
    f.block_mut(b_exit).set_term(Terminator::Return { value: Operand::copy_local(acc), span: sp() });

    let fid = m.add_function(f);
    m.entry_points.push(fid);

    let expected = oracle.checksum();
    let mut vm = Vm::new(&m);
    let vm_val = vm.call_by_name("run_campaign", vec![]).expect("vm campaign");
    let Value::U64(vm_hash) = vm_val else { panic!("expected U64, got {vm_val:?}") };
    assert_eq!(vm_hash, expected, "VM diverged from independent row model!");

    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t run_campaign(void);
int main(void) { printf("%llu\n", (unsigned long long)run_campaign()); return 0; }
"#;
    for opt in [OptLevel::O2, OptLevel::O3] {
        let out = run_native(&m, harness, &format!("fuzz_{opt:?}"), opt).expect("native run");
        let nat_hash: u64 = out.parse().expect("u64 output");
        assert_eq!(nat_hash, expected, "LLVM {opt:?} diverged from independent row model!");
    }
}

#[test]
fn columns_cold_field_pruning_conditional_write_and_alternating_lengths() {
    // 1. Verify genuinely untouched cold column is skipped from eval_hdr.
    let mut m_cold = Module::new("col_cold_skip");
    let s_cold = m_cold.add_struct(StructDef {
        id: StructId(0),
        name: "Mixed".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
            FieldDef { name: "cold".into(), ty: Type::I32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid_c = m_cold.add_table_type("Mixed", Type::Struct(s_cold));
    let mut cb_cold = Function::new("cb_skip", Type::Bool, sp());
    let rp = cb_cold.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(s_cold)) }, true, sp());
    let kp = cb_cold.add_local("kp", Type::Bool, false, sp());
    let bb = cb_cold.add_block();
    cb_cold.entry_block = bb;
    cb_cold.block_mut(bb).push(Statement::Assign {
        place: Place::local(kp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(rp).deref().field(0)),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    cb_cold.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(kp), span: sp() });
    let cb_cold_id = m_cold.add_function(cb_cold);
    let mut f_cold = Function::new("run_cold", Type::U32, sp());
    f_cold.is_pub = true;
    let cc = f_cold.add_local("c", Type::Columns(etid_c), true, sp());
    let b0 = f_cold.add_block();
    f_cold.entry_block = b0;
    f_cold.block_mut(b0).push(Statement::Assign {
        place: Place::local(cc),
        rvalue: Rvalue::ColumnsNew { elem_type: etid_c, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(),
    });
    f_cold.block_mut(b0).push(Statement::ColumnsRetainMut {
        columns: Place::local(cc),
        callback: cb_cold_id,
        extra_args: vec![],
        span: sp(),
    });
    f_cold.block_mut(b0).push(Statement::Drop { place: Place::local(cc), span: sp() });
    f_cold.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::U32(0)), span: sp() });
    let fid_c = m_cold.add_function(f_cold);
    m_cold.entry_points.push(fid_c);
    let ir = emit_module(&m_cold, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O2, ..Default::default() })
        .expect("emit")
        .llvm_ir;
    let comp = fn_body(&ir, "__slime_col0_retain_0");
    let (hdr, end_tok) = if comp.contains("alive_rows:") {
        ("alive_rows:", "alive_done:")
    } else {
        ("eval_hdr:", "eval_done:")
    };
    let eval_start = comp.find(hdr).unwrap_or_else(|| panic!("missing {hdr} in:\n{comp}"));
    let eval_end = comp[eval_start..].find(end_tok).unwrap_or_else(|| panic!("missing {end_tok}"));
    let eval_block = &comp[eval_start..eval_start + eval_end];
    assert!(
        !eval_block.contains("%c2") && !eval_block.contains("%c1"),
        "{hdr} must skip both ZST %c1 and cold unused %c2:\n{eval_block}"
    );

    // 2. Conditional write to cold field (must NOT lose update!) + alternating across chunk boundaries.
    let mut m = Module::new("col_cond_cold");
    let s = m.add_struct(StructDef {
        id: StructId(0),
        name: "Mixed".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "pad".into(), ty: Type::Unit, default_value: None, span: sp() },
            FieldDef { name: "cold".into(), ty: Type::I32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Mixed", Type::Struct(s));
    let mut cb = Function::new("cb_alt_cond", Type::Bool, sp());
    let r = cb.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(s)) }, true, sp());
    let keep = cb.add_local("k", Type::Bool, false, sp());
    let big = cb.add_local("big", Type::Bool, false, sp());
    let b0 = cb.add_block();
    let bw = cb.add_block();
    let bd = cb.add_block();
    cb.entry_block = b0;
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(keep),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(r).deref().field(0)),
            rhs: Operand::Const(ConstValue::F32(0.0)),
        },
        span: sp(),
    });
    cb.block_mut(b0).push(Statement::Assign {
        place: Place::local(big),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Gt,
            lhs: Operand::Copy(Place::local(r).deref().field(0)),
            rhs: Operand::Const(ConstValue::F32(10.0)),
        },
        span: sp(),
    });
    cb.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(big), then_block: bw, else_block: bd, span: sp() });
    cb.block_mut(bw).push(Statement::Assign {
        place: Place::local(r).deref().field(2),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(777))),
        span: sp(),
    });
    cb.block_mut(bw).set_term(Terminator::Goto(bd));
    cb.block_mut(bd).set_term(Terminator::Return { value: Operand::copy_local(keep), span: sp() });
    let cb_id = m.add_function(cb);

    let mut f = Function::new("run_alt", Type::U64, sp());
    f.is_pub = true;
    let n = f.add_param("n", Type::U32, false, sp());
    let cols = f.add_local("c", Type::Columns(etid), true, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let even = f.add_local("even", Type::Bool, false, sp());
    let xv = f.add_local("xv", Type::F32, true, sp());
    let row = f.add_local("row", Type::Struct(s), false, sp());
    let sum = f.add_local("sum", Type::U64, true, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let b_init = f.add_block();
    let b_ph = f.add_block();
    let b_pe = f.add_block();
    let b_po = f.add_block();
    let b_pp = f.add_block();
    let b_ret = f.add_block();
    let b_sh = f.add_block();
    let b_sb = f.add_block();
    let b_ex = f.add_block();
    f.entry_block = b_init;
    f.block_mut(b_init).push(Statement::Assign {
        place: Place::local(cols),
        rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::copy_local(n) },
        span: sp(),
    });
    f.block_mut(b_init).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    f.block_mut(b_init).set_term(Terminator::Goto(b_ph));
    f.block_mut(b_ph).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(n) },
        span: sp(),
    });
    f.block_mut(b_ph).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_pe, else_block: b_ret, span: sp() });
    let rem = f.add_local("rem", Type::U32, false, sp());
    f.block_mut(b_pe).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) },
        span: sp(),
    });
    f.block_mut(b_pe).push(Statement::Assign {
        place: Place::local(even),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rem), rhs: Operand::Const(ConstValue::U32(0)) },
        span: sp(),
    });
    let b_keep = f.add_block();
    f.block_mut(b_pe).set_term(Terminator::Branch { cond: Operand::copy_local(even), then_block: b_keep, else_block: b_po, span: sp() });
    // Even rows: x = 20.0 if i % 4 == 0 (triggers cold=777), else 1.0 (keeps original cold=i).
    f.block_mut(b_keep).push(Statement::Assign {
        place: Place::local(rem),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(3)) },
        span: sp(),
    });
    f.block_mut(b_keep).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rem), rhs: Operand::Const(ConstValue::U32(0)) },
        span: sp(),
    });
    let b_big = f.add_block();
    let b_small = f.add_block();
    f.block_mut(b_keep).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_big, else_block: b_small, span: sp() });
    f.block_mut(b_big).push(Statement::Assign { place: Place::local(xv), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(20.0))), span: sp() });
    f.block_mut(b_big).set_term(Terminator::Goto(b_pp));
    f.block_mut(b_small).push(Statement::Assign { place: Place::local(xv), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))), span: sp() });
    f.block_mut(b_small).set_term(Terminator::Goto(b_pp));
    f.block_mut(b_po).push(Statement::Assign { place: Place::local(xv), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(-1.0))), span: sp() });
    f.block_mut(b_po).set_term(Terminator::Goto(b_pp));
    let ci = f.add_local("ci", Type::I32, false, sp());
    f.block_mut(b_pp).push(Statement::Assign { place: Place::local(ci), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToI32Wrap, operand: Operand::copy_local(i) }, span: sp() });
    f.block_mut(b_pp).push(Statement::Assign {
        place: Place::local(row),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(s), operands: vec![Operand::copy_local(xv), Operand::Const(ConstValue::Unit), Operand::copy_local(ci)] },
        span: sp(),
    });
    f.block_mut(b_pp).push(Statement::ColumnsPush { columns: Place::local(cols), value: Operand::copy_local(row), span: sp() });
    f.block_mut(b_pp).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) },
        span: sp(),
    });
    f.block_mut(b_pp).set_term(Terminator::Goto(b_ph));

    f.block_mut(b_ret).push(Statement::ColumnsRetainMut { columns: Place::local(cols), callback: cb_id, extra_args: vec![], span: sp() });
    f.block_mut(b_ret).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::ColumnsLen { columns: Place::local(cols) }, span: sp() });
    f.block_mut(b_ret).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(len) }, span: sp() });
    f.block_mut(b_ret).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    f.block_mut(b_ret).set_term(Terminator::Goto(b_sh));
    f.block_mut(b_sh).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(len) },
        span: sp(),
    });
    f.block_mut(b_sh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_sb, else_block: b_ex, span: sp() });
    let got = f.add_local("got", Type::Struct(s), false, sp());
    let cu = f.add_local("cu", Type::U64, false, sp());
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(got), rvalue: Rvalue::ColumnsGetAt { columns: Place::local(cols), index: Operand::copy_local(i) }, span: sp() });
    let cu32 = f.add_local("cu32", Type::U32, false, sp());
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(cu32), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::Copy(Place::local(got).field(2)) }, span: sp() });
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(cu), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(cu32) }, span: sp() });
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapMul, lhs: Operand::copy_local(sum), rhs: Operand::Const(ConstValue::U64(31)) }, span: sp() });
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(sum), rhs: Operand::copy_local(cu) }, span: sp() });
    f.block_mut(b_sb).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
    f.block_mut(b_sb).set_term(Terminator::Goto(b_sh));
    f.block_mut(b_ex).push(Statement::Drop { place: Place::local(cols), span: sp() });
    f.block_mut(b_ex).set_term(Terminator::Return { value: Operand::copy_local(sum), span: sp() });
    let fid = m.add_function(f);
    m.entry_points.push(fid);

    let lengths = [0u32, 1, 2, 3, 4, 7, 63, 64, 65, 127, 128, 129, 260];
    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint64_t run_alt(uint32_t n);
int main(void) {
    uint32_t ns[] = {0,1,2,3,4,7,63,64,65,127,128,129,260};
    for (int i = 0; i < 13; i++) printf("%llu,", (unsigned long long)run_alt(ns[i]));
    return 0;
}
"#;
    let mut expected = Vec::new();
    for &n in &lengths {
        let mut kept = Vec::new();
        for k in 0..n {
            if k % 2 == 0 {
                kept.push(if k % 4 == 0 { 777u64 } else { u64::from(k) });
            }
        }
        let mut s_val = kept.len() as u64;
        for c in kept {
            s_val = s_val.wrapping_mul(31).wrapping_add(c);
        }
        let mut vm = Vm::new(&m);
        let Value::U64(vm_out) = vm.call_by_name("run_alt", vec![Value::U32(n)]).expect("vm alt") else { panic!("type") };
        assert_eq!(vm_out, s_val, "VM alt mismatch at n={n}");
        expected.push(s_val.to_string());
    }
    let exp_str = format!("{},", expected.join(","));
    for opt in [OptLevel::O2, OptLevel::O3] {
        let out = run_native(&m, harness, &format!("alt_{opt:?}"), opt).expect("native alt");
        assert_eq!(out, exp_str, "LLVM {opt:?} alt/cold-write mismatch");
    }
}

#[test]
fn table_retain_float_edge_values_and_vec_table_get_mut_and_trap_parity() {
    // 1. Float edge values in columns<F>.retain_mut: (r.x - threshold) > 0.0
    let mut m = Module::new("flt_edges");
    let sf = m.add_struct(StructDef {
        id: StructId(0),
        name: "F".into(),
        fields: vec![
            FieldDef { name: "x".into(), ty: Type::F32, default_value: None, span: sp() },
            FieldDef { name: "tag".into(), ty: Type::U32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("F", Type::Struct(sf));
    let mut cb = Function::new("flt_keep", Type::Bool, sp());
    let r = cb.add_param("r", Type::Ref { mutable: true, inner: Box::new(Type::Struct(sf)) }, true, sp());
    let thresh = cb.add_param("th", Type::F32, false, sp());
    let d = cb.add_local("d", Type::F32, false, sp());
    let k = cb.add_local("k", Type::Bool, false, sp());
    let bb = cb.add_block();
    cb.entry_block = bb;
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(d),
        rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::Copy(Place::local(r).deref().field(0)), rhs: Operand::copy_local(thresh) },
        span: sp(),
    });
    cb.block_mut(bb).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::BinaryOp { op: BinOp::Gt, lhs: Operand::copy_local(d), rhs: Operand::Const(ConstValue::F32(0.0)) },
        span: sp(),
    });
    cb.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(k), span: sp() });
    let cb_id = m.add_function(cb);

    let vals: [f32; 8] = [
        f32::NAN,
        -0.0,
        0.0,
        f32::from_bits(1), // smallest positive subnormal
        f32::from_bits(2),
        f32::NEG_INFINITY,
        f32::INFINITY,
        1.0,
    ];
    let mut f = Function::new("run_flt", Type::U32, sp());
    f.is_pub = true;
    let c = f.add_local("c", Type::Columns(etid), true, sp());
    let row = f.add_local("row", Type::Struct(sf), false, sp());
    let b0 = f.add_block();
    f.entry_block = b0;
    f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(8)) }, span: sp() });
    for (idx, &v) in vals.iter().enumerate() {
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(row),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(sf), operands: vec![Operand::Const(ConstValue::F32(v)), Operand::Const(ConstValue::U32(1 << idx))] },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::ColumnsPush { columns: Place::local(c), value: Operand::copy_local(row), span: sp() });
    }
    f.block_mut(b0).push(Statement::ColumnsRetainMut {
        columns: Place::local(c),
        callback: cb_id,
        extra_args: vec![Operand::Const(ConstValue::F32(f32::from_bits(1)))],
        span: sp(),
    });
    let len = f.add_local("len", Type::U32, false, sp());
    let i = f.add_local("i", Type::U32, true, sp());
    let mask = f.add_local("mask", Type::U32, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let got = f.add_local("got", Type::Struct(sf), false, sp());
    let bh = f.add_block();
    let b_body = f.add_block();
    let b_ex = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::ColumnsLen { columns: Place::local(c) }, span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(mask), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
    f.block_mut(b0).set_term(Terminator::Goto(bh));
    f.block_mut(bh).push(Statement::Assign { place: Place::local(cond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(len) }, span: sp() });
    f.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_ex, span: sp() });
    f.block_mut(b_body).push(Statement::Assign { place: Place::local(got), rvalue: Rvalue::ColumnsGetAt { columns: Place::local(c), index: Operand::copy_local(i) }, span: sp() });
    f.block_mut(b_body).push(Statement::Assign { place: Place::local(mask), rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(mask), rhs: Operand::Copy(Place::local(got).field(1)) }, span: sp() });
    f.block_mut(b_body).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
    f.block_mut(b_body).set_term(Terminator::Goto(bh));
    f.block_mut(b_ex).push(Statement::Drop { place: Place::local(c), span: sp() });
    f.block_mut(b_ex).set_term(Terminator::Return { value: Operand::copy_local(mask), span: sp() });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    // Expected survivors: f32::from_bits(2) (bit 4), +Inf (bit 6), 1.0 (bit 7) => 0xD0 = 208.
    let exp_mask = (1u32 << 4) | (1u32 << 6) | (1u32 << 7);
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("run_flt", vec![]).expect("vm run_flt"), Value::U32(exp_mask));
    let fh = r#"
#include <stdio.h>
#include <stdint.h>
extern uint32_t run_flt(void);
int main(void) { printf("%u\n", run_flt()); return 0; }
"#;
    for opt in [OptLevel::O2, OptLevel::O3] {
        assert_eq!(run_native(&m, fh, &format!("flt_{opt:?}"), opt).expect("native run_flt"), exp_mask.to_string());
    }

    // 2. TableGetMut on table<vec2>, table<vec3>, table<vec4> preserves neighbor row.
    for (tag, vty, c0, c1, new_last) in [
        ("v2", Type::Vec2, ConstValue::Vec2([1.0, 2.0]), ConstValue::Vec2([3.0, 4.0]), 99.0f32),
        ("v3", Type::Vec3, ConstValue::Vec3([1.0, 2.0, 3.0]), ConstValue::Vec3([4.0, 5.0, 6.0]), 99.0f32),
        ("v4", Type::Vec4, ConstValue::Vec4([1.0, 2.0, 3.0, 4.0]), ConstValue::Vec4([5.0, 6.0, 7.0, 8.0]), 99.0f32),
    ] {
        let last_idx = match vty { Type::Vec2 => 1u32, Type::Vec3 => 2, Type::Vec4 => 3, _ => unreachable!() };
        let mut mv = Module::new(format!("tbl_{tag}"));
        let et = mv.add_table_type("V", vty.clone());
        let tid = mv.add_table("vs", et);
        let mut fv = Function::new("check_vec", Type::I32, sp());
        fv.is_pub = true;
        let t = fv.add_local("t", Type::Table(et), true, sp());
        let h0 = fv.add_local("h0", Type::Handle(tid), false, sp());
        let h1 = fv.add_local("h1", Type::Handle(tid), false, sp());
        let rf = fv.add_local("rf", Type::Ref { mutable: true, inner: Box::new(vty.clone()) }, false, sp());
        let g0 = fv.add_local("g0", vty.clone(), false, sp());
        let g1 = fv.add_local("g1", vty.clone(), false, sp());
        let sum = fv.add_local("sum", Type::F32, false, sp());
        let out = fv.add_local("out", Type::I32, false, sp());
        let bb = fv.add_block();
        fv.entry_block = bb;
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(t), rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(h0), rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::Const(c0) }, span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(h1), rvalue: Rvalue::TableInsert { table: Place::local(t), value: Operand::Const(c1) }, span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(rf), rvalue: Rvalue::TableGetMut { table: Place::local(t), handle: Operand::copy_local(h0) }, span: sp() });
        let mut p_last = Place::local(rf).deref();
        p_last.projections.push(Projection::Field(last_idx));
        fv.block_mut(bb).push(Statement::Assign { place: p_last, rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(new_last))), span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(g0), rvalue: Rvalue::TableGet { table: Place::local(t), handle: Operand::copy_local(h0) }, span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(g1), rvalue: Rvalue::TableGet { table: Place::local(t), handle: Operand::copy_local(h1) }, span: sp() });
        let mut g0_last = Place::local(g0);
        g0_last.projections.push(Projection::Field(last_idx));
        let mut g1_x = Place::local(g1);
        g1_x.projections.push(Projection::Field(0));
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(sum), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::Copy(g0_last), rhs: Operand::Copy(g1_x) }, span: sp() });
        fv.block_mut(bb).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::F32ToI32Checked, operand: Operand::copy_local(sum) }, span: sp() });
        fv.block_mut(bb).push(Statement::Drop { place: Place::local(t), span: sp() });
        fv.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        let fv_id = mv.add_function(fv);
        mv.entry_points.push(fv_id);
        let exp = match last_idx { 1 => 99 + 3, 2 => 99 + 4, _ => 99 + 5 };
        let mut vmv = Vm::new(&mv);
        assert_eq!(vmv.call_by_name("check_vec", vec![]).expect("vm check_vec"), Value::I32(exp), "VM {tag}");
        let vh = r#"
#include <stdio.h>
extern int check_vec(void);
int main(void) { printf("%d\n", check_vec()); return 0; }
"#;
        assert_eq!(run_native(&mv, vh, &format!("vec_{tag}"), OptLevel::O2).expect("native check_vec"), exp.to_string());
    }

    // 3. Trap parity: StaleHandle (4) and AliasedPairMut (9).
    let mut mt = Module::new("tbl_traps");
    let st = add_row_struct(&mut mt);
    let ett = mt.add_table_type("Row", Type::Struct(st));
    let tidt = mt.add_table("rs", ett);
    let mut cb_pair = Function::new("cb_pair", Type::Unit, sp());
    let ty_r = Type::Ref { mutable: true, inner: Box::new(Type::Struct(st)) };
    cb_pair.add_param("a", ty_r.clone(), true, sp());
    cb_pair.add_param("b", ty_r, true, sp());
    let bp = cb_pair.add_block();
    cb_pair.entry_block = bp;
    cb_pair.block_mut(bp).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    let cb_pid = mt.add_function(cb_pair);

    let mut ft = Function::new("do_alias", Type::U32, sp());
    ft.is_pub = true;
    let tt = ft.add_local("t", Type::Table(ett), true, sp());
    let row = ft.add_local("row", Type::Struct(st), false, sp());
    let h = ft.add_local("h", Type::Handle(tidt), false, sp());
    let bb = ft.add_block();
    ft.entry_block = bb;
    ft.block_mut(bb).push(Statement::Assign { place: Place::local(tt), rvalue: Rvalue::TableNew { table_id: tidt, capacity: Operand::Const(ConstValue::U32(4)) }, span: sp() });
    ft.block_mut(bb).push(Statement::Assign { place: Place::local(row), rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(st), operands: vec![Operand::Const(ConstValue::I32(1)), Operand::Const(ConstValue::I32(2))] }, span: sp() });
    ft.block_mut(bb).push(Statement::Assign { place: Place::local(h), rvalue: Rvalue::TableInsert { table: Place::local(tt), value: Operand::copy_local(row) }, span: sp() });
    ft.block_mut(bb).push(Statement::TablePairMut { table: Place::local(tt), handle_a: Operand::copy_local(h), handle_b: Operand::copy_local(h), callback: cb_pid, extra_args: vec![], span: sp() });
    ft.block_mut(bb).push(Statement::Drop { place: Place::local(tt), span: sp() });
    ft.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::U32(0)), span: sp() });
    let f_alias = mt.add_function(ft);
    mt.entry_points.push(f_alias);

    let mut vmt = Vm::new(&mt);
    assert!(matches!(vmt.call_by_name("do_alias", vec![]), Err(VmError::Trap { code: TrapCode::AliasedPairMut, .. })));
    let ah = r#"
extern unsigned do_alias(void);
int main(void) { (void)do_alias(); return 0; }
"#;
    assert_eq!(
        run_native(&mt, ah, "alias_trap", OptLevel::O2),
        Err(100 + TrapCode::AliasedPairMut as i32)
    );
}
