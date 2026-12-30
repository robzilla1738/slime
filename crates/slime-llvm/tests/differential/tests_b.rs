use super::*;

#[test]
fn differential_table_try_insert_no_alloc_and_reuse() {
    let mut m = Module::new("try_insert_diff");
    let etid = m.add_table_type("i32", Type::I32);
    let tid = m.add_table("items", etid);
    let res_eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "InsertRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::Handle(tid)], span: sp(0, 1) },
            VariantDef { name: "Err".into(), payload: vec![], span: sp(0, 1) },
        ],
        is_copy: true,
        span: sp(0, 1),
    });

    // Helper marked @no_alloc proving TableTryInsert is exempt from check_no_alloc!
    let mut helper = Function::new("try_push", Type::Enum(res_eid), sp(0, 1));
    helper.is_no_alloc = true;
    let ht = helper.add_param(
        "t",
        Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) },
        true,
        sp(0, 1),
    );
    let hv = helper.add_param("v", Type::I32, false, sp(0, 1));
    let hres = helper.add_local("r", Type::Enum(res_eid), false, sp(0, 1));
    let hb0 = helper.add_block();
    helper.block_mut(hb0).push(Statement::Assign {
        place: Place::local(hres),
        rvalue: Rvalue::TableTryInsert {
            table: Place::local(ht).deref(),
            value: Operand::copy_local(hv),
            result_enum: res_eid,
        },
        span: sp(0, 1),
    });
    helper.block_mut(hb0).set_term(Terminator::Return {
        value: Operand::copy_local(hres),
        span: sp(0, 1),
    });
    let helper_id = m.add_function(helper);

    // Caller allocates table(cap=2), calls try_push 3 times (Ok, Ok, Err),
    // removes slot 0, calls try_push(40) (Ok reusing slot 0 gen 2).
    // Returns tag1*10000 + tag2*1000 + tag3*100 + tag4*10 + reused_gen (00102 = 102)!
    let mut f = Function::new("run_try_insert", Type::I32, sp(0, 1));
    f.is_pub = true;
    let tbl = f.add_local("tbl", Type::Table(etid), true, sp(0, 1));
    let t_ref = f.add_local("tr", Type::Ref { mutable: true, inner: Box::new(Type::Table(etid)) }, false, sp(0, 1));
    let r1 = f.add_local("r1", Type::Enum(res_eid), false, sp(0, 1));
    let r2 = f.add_local("r2", Type::Enum(res_eid), false, sp(0, 1));
    let r3 = f.add_local("r3", Type::Enum(res_eid), false, sp(0, 1));
    let r4 = f.add_local("r4", Type::Enum(res_eid), false, sp(0, 1));
    let h0 = f.add_local("h0", Type::Handle(tid), false, sp(0, 1));
    let h4 = f.add_local("h4", Type::Handle(tid), false, sp(0, 1));
    let t1 = f.add_local("t1", Type::U32, false, sp(0, 1));
    let t2 = f.add_local("t2", Type::U32, false, sp(0, 1));
    let t3 = f.add_local("t3", Type::U32, false, sp(0, 1));
    let t4 = f.add_local("t4", Type::U32, false, sp(0, 1));
    let g4 = f.add_local("g4", Type::U32, false, sp(0, 1));
    let acc = f.add_local("acc", Type::U32, true, sp(0, 1));
    let tmp = f.add_local("tmp", Type::U32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));

    let b0 = f.add_block();
    let b1 = f.add_block();
    let b2 = f.add_block();
    let b3 = f.add_block();
    let b4 = f.add_block();

    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(2)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(10))],
        dst: Some(Place::local(r1)),
        next: b1,
        span: sp(0, 1),
    });

    f.block_mut(b1).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(20))],
        dst: Some(Place::local(r2)),
        next: b2,
        span: sp(0, 1),
    });

    f.block_mut(b2).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(30))],
        dst: Some(Place::local(r3)),
        next: b3,
        span: sp(0, 1),
    });

    f.block_mut(b3).push(Statement::Assign {
        place: Place::local(h0),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r1).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b3).push(Statement::TableRemove {
        table: Place::local(tbl),
        handle: Operand::copy_local(h0),
        dst: None,
        span: sp(0, 1),
    });
    f.block_mut(b3).push(Statement::Assign {
        place: Place::local(t_ref),
        rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tbl) },
        span: sp(0, 1),
    });
    f.block_mut(b3).set_term(Terminator::Call {
        callee: Operand::FuncRef(helper_id),
        args: vec![Operand::move_local(t_ref), Operand::Const(ConstValue::I32(40))],
        dst: Some(Place::local(r4)),
        next: b4,
        span: sp(0, 1),
    });

    f.block_mut(b4).push(Statement::Assign { place: Place::local(t1), rvalue: Rvalue::EnumTag(Place::local(r1)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t2), rvalue: Rvalue::EnumTag(Place::local(r2)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t3), rvalue: Rvalue::EnumTag(Place::local(r3)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign { place: Place::local(t4), rvalue: Rvalue::EnumTag(Place::local(r4)), span: sp(0, 1) });
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(h4),
        rvalue: Rvalue::Use(Operand::Copy(Place::local(r4).downcast(0).field(0))),
        span: sp(0, 1),
    });
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(g4),
        rvalue: Rvalue::TableLen { table: Place::local(tbl) },
        span: sp(0, 1),
    });
    // Pack t1*10000 + t2*1000 + t3*100 + t4*10 + len (expected 0 + 0 + 100 + 0 + 2 = 102)
    f.block_mut(b4).push(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    for (loc, mult) in [(t1, 10000u32), (t2, 1000), (t3, 100), (t4, 10), (g4, 1)] {
        f.block_mut(b4).push(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedMul, lhs: Operand::copy_local(loc), rhs: Operand::Const(ConstValue::U32(mult)) },
            span: sp(0, 1),
        });
        f.block_mut(b4).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(tmp) },
            span: sp(0, 1),
        });
    }
    let _ = h4;
    f.block_mut(b4).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(acc) },
        span: sp(0, 1),
    });
    f.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });

    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    let res = vm.call_by_name("run_try_insert", vec![]).unwrap();
    assert_eq!(res, Value::I32(102));
    assert_eq!(vm.alloc_count, 1, "only initial TableNew(2) may allocate; try_insert must never grow!");

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           extern int32_t run_try_insert(void);
           int main(void) { printf("%d\n", run_try_insert()); return 0; }"#,
        "try_insert_native",
    );
    assert_eq!(nat, Ok("102".into()));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["run_try_insert".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    let w_path = temp_out("try_insert.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&w_path, "run_try_insert", &[], true), Ok("102".into()));
    let _ = fs::remove_file(&w_path);
}

#[test]
fn differential_fmin_fmax_no_libm_wasm32_and_native() {
    let mut m = Module::new("fminmax_diff");
    let mut f = Function::new("clamp_f32", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let x = f.add_param("x", Type::F32, false, sp(0, 1));
    let hi = f.add_param("hi", Type::F32, false, sp(0, 1));
    let lo_v = f.add_local("lo", Type::F32, false, sp(0, 1));
    let c = f.add_local("c", Type::F32, false, sp(0, 1));
    let sc = f.add_local("sc", Type::F32, false, sp(0, 1));
    let out = f.add_local("o", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(lo_v),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(0.0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::copy_local(lo_v), rhs: Operand::copy_local(hi) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(sc),
        rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::Const(ConstValue::F32(10.0)) },
        span: sp(0, 1),
    });
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Cast { kind: CastKind::F32ToI32Checked, operand: Operand::copy_local(sc) },
        span: sp(0, 1),
    });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(2.5), Value::F32(1.0)]).unwrap(), Value::I32(10));
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(-3.0), Value::F32(1.0)]).unwrap(), Value::I32(0));
    assert_eq!(vm.call_by_name("clamp_f32", vec![Value::F32(f32::NAN), Value::F32(1.5)]).unwrap(), Value::I32(0));

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["clamp_f32".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(!w_em.llvm_ir.contains("llvm.minnum") && !w_em.llvm_ir.contains("llvm.maxnum"));
    let w_path = temp_out("fminmax.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["2.5", "1.0"], false), Ok("10".into()));
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["-3.0", "1.0"], false), Ok("0".into()));
    assert_eq!(run_wasm_export(&w_path, "clamp_f32", &["NaN", "1.5"], false), Ok("0".into()));
    let _ = fs::remove_file(&w_path);

    let nat = run_native_harness(
        &m,
        r#"#include <stdio.h>
           #include <math.h>
           extern int32_t clamp_f32(float, float);
           int main(void) { printf("%d:%d:%d\n", clamp_f32(2.5f, 1.0f), clamp_f32(-3.0f, 1.0f), clamp_f32(NAN, 1.5f)); return 0; }"#,
        "fminmax_native",
    );
    assert_eq!(nat, Ok("10:0:0".into()));
}

#[test]
fn slice_len_and_bounds_checked_index_emit_and_table_type_only_emit() {
    // 1. Slice len + bounds-checked indexing in LLVM IR (native + wasm32).
    let mut m = Module::new("slice_diff");
    let mut f = Function::new("slice_sum2", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let s = f.add_param(
        "s",
        Type::Slice {
            mutable: false,
            elem: Box::new(Type::I32),
        },
        false,
        sp(0, 1),
    );
    let len = f.add_local("len", Type::U32, false, sp(0, 1));
    let idx0 = f.add_local("i0", Type::U32, false, sp(0, 1));
    let v0 = f.add_local("v0", Type::I32, false, sp(0, 1));
    let li = f.add_local("li", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(s)), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(idx0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(v0), rvalue: Rvalue::Use(Operand::Copy(Place::local(s).index(idx0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(li), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(v0), rhs: Operand::copy_local(li) }, span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);
    m.entry_points = vec![fid];
    verify_all(&mut m).unwrap();

    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    let n_exe = temp_out("slice_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               #include <stddef.h>
               typedef struct { const int32_t *ptr; size_t len; } SliceI32;
               _Static_assert(sizeof(SliceI32) == 16, "native SliceI32 must be 16 B");
               _Static_assert(_Alignof(SliceI32) == 8, "native SliceI32 must be 8 B aligned");
               _Static_assert(offsetof(SliceI32, len) == 8, "native SliceI32.len offset must be 8");
#if defined(_WIN32)
               extern int32_t slice_sum2(const int32_t *ptr, uint64_t len);
#define slice_sum2(s) slice_sum2((s).ptr, (s).len)
#else
               extern int32_t slice_sum2(SliceI32 s);
#endif
               int main(void) { int32_t arr[3] = { 10, 20, 30 }; SliceI32 s = { arr, 3 }; printf("%d\n", slice_sum2(s)); return 0; }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(n_out.status.success());
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "13");

    // 2. World struct holding Table field referenced by a getter that runs zero Table* ops
    //    must still emit %slime.Table type definition (never "Cannot allocate unsized type").
    let mut wm = Module::new("world_tbl_type_only");
    let etid = wm.add_table_type("i32", Type::I32);
    let wid = wm.add_struct(StructDef {
        id: StructId(0),
        name: "World".into(),
        fields: vec![
            FieldDef { name: "items".into(), ty: Type::Table(etid), span: sp(0, 1), default_value: None },
            FieldDef { name: "score".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
        ],
        is_copy: false,
        is_world: true,
        span: sp(0, 1),
    });
    let mut wf = Function::new("get_score", Type::I32, sp(0, 1));
    wf.is_pub = true;
    // A by-value World is an owner and needs drop glue even without a table operation.
    let borrowed = Type::Ref { mutable: false, inner: Box::new(Type::Struct(wid)) };
    let wp = wf.add_param("w", borrowed, false, sp(0, 1));
    let wb = wf.add_block();
    wf.block_mut(wb).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(wp).deref().field(1)),
        span: sp(0, 1),
    });
    let wfid = wm.add_function(wf);
    wm.entry_points = vec![wfid];
    verify_all(&mut wm).unwrap();
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["get_score".into()],
        ..Default::default()
    };
    let w_em = emit_module(&wm, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%slime.Table = type"));
    assert!(!w_em.uses_allocator, "type-only %slime.Table reference must not emit allocator");
    let w_path = temp_out("world_type_only.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    let _ = fs::remove_file(&w_path);
}

#[test]
fn wasm_slice_must_fit_current_linear_memory_before_len_read_or_write() {
    let mut m = Module::new("slice_memory");
    let span = sp(0, 1);
    for name in ["length", "read_first", "write_first"] {
        let write = name == "write_first";
        let mut f = Function::new(name, Type::U32, span);
        f.is_pub = true;
        f.is_no_alloc = true;
        let s = f.add_param(
            "s",
            Type::Slice {
                mutable: write,
                elem: Box::new(Type::U32),
            },
            write,
            span,
        );
        let block = f.add_block();
        let result = f.add_local("result", Type::U32, false, span);
        let rvalue = if name == "length" {
            Rvalue::Len(Place::local(s))
        } else {
            let index = f.add_local("index", Type::U32, false, span);
            f.block_mut(block).push(Statement::Assign {
                place: Place::local(index),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                span,
            });
            let first = Place::local(s).index(index);
            if write {
                f.block_mut(block).push(Statement::Assign {
                    place: first,
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(99))),
                    span,
                });
                Rvalue::Use(Operand::Const(ConstValue::U32(1)))
            } else {
                Rvalue::Use(Operand::Copy(first))
            }
        };
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(result),
            rvalue,
            span,
        });
        f.block_mut(block).set_term(Terminator::Return {
            value: Operand::copy_local(result),
            span,
        });
        let id = m.add_function(f);
        m.entry_points.push(id);
    }
    verify_all(&mut m).unwrap();

    let script = r#"
        const assert = require('node:assert/strict');
        const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
        for (const name of ['length', 'read_first', 'write_first']) {
            const ex = new WebAssembly.Instance(m).exports;
            const ptr = ex.memory.buffer.byteLength - 4;
            const word = () => new DataView(ex.memory.buffer);
            const code = ex.__slime_trap_code.value;
            const reject = (base, len) => {
                word().setUint32(code, 0, true);
                assert.throws(() => ex[name](base, len), WebAssembly.RuntimeError,
                    name + ' accepted invalid slice at ' + base + ' length ' + len);
                assert.equal(word().getUint32(code, true), 3, name + ' must trap OutOfBounds');
                assert.equal(word().getUint32(ptr, true), 42, name + ' changed memory before rejection');
            };
            word().setUint32(ptr, 42, true);
            // The first element fits, but the entire declared slice does not.
            reject(ptr, 2);
            reject(ptr + 4, 1);
            if (name === 'length') {
                assert.equal(ex.length(0, 0), 0);
                assert.equal(ex.length(ptr + 4, 0), 0);
            } else {
                reject(ptr, 0);
            }
            const accept = len => {
                word().setUint32(ptr, 42, true);
                assert.equal(ex[name](ptr, len),
                    name === 'length' ? len : name === 'read_first' ? 42 : 1);
                assert.equal(word().getUint32(ptr, true), name === 'write_first' ? 99 : 42);
            };
            accept(1);
            ex.memory.grow(1);
            accept(2);
            accept(1 + 65536 / 4);
        }
    "#;
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level,
            trap_mode: TrapMode::TrapCode,
            wasm_exports: vec!["length".into(), "read_first".into(), "write_first".into()],
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).unwrap();
        let path = temp_out("slice_memory.wasm");
        compile_wasm(&ir.llvm_ir, &path, &opts).unwrap();
        let output = Command::new("node").arg("-e").arg(script).arg(&path).output().unwrap();
        let _ = fs::remove_file(&path);
        assert!(output.status.success(), "{opt_level:?}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn ticket02_slice_abi_native64_vs_wasm32_and_nested_struct() {
    let mut m = Module::new("slice_abi_t02");
    let sl_ty = Type::Slice {
        mutable: false,
        elem: Box::new(Type::I32),
    };
    let pkt_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Packet".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::I32, span: sp(0, 1), default_value: None },
            FieldDef { name: "data".into(), ty: sl_ty.clone(), span: sp(0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 1),
    });

    // By-value nested struct-with-slice -> returns tag + len + data[1]
    let mut f = Function::new("pkt_sum", Type::I32, sp(0, 1));
    f.is_pub = true;
    f.is_no_alloc = true;
    let p = f.add_param("p", Type::Struct(pkt_sid), false, sp(0, 1));
    let tag = f.add_local("tag", Type::I32, false, sp(0, 1));
    let len = f.add_local("len", Type::U32, false, sp(0, 1));
    let len_i = f.add_local("leni", Type::I32, false, sp(0, 1));
    let idx1 = f.add_local("i1", Type::U32, false, sp(0, 1));
    let v1 = f.add_local("v1", Type::I32, false, sp(0, 1));
    let t0 = f.add_local("t0", Type::I32, false, sp(0, 1));
    let out = f.add_local("out", Type::I32, false, sp(0, 1));
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign { place: Place::local(tag), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).field(0))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len), rvalue: Rvalue::Len(Place::local(p).field(1)), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(len_i), rvalue: Rvalue::Cast { kind: CastKind::U32ToI32Checked, operand: Operand::copy_local(len) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(idx1), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(v1), rvalue: Rvalue::Use(Operand::Copy(Place::local(p).field(1).index(idx1))), span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(t0), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(tag), rhs: Operand::copy_local(len_i) }, span: sp(0, 1) });
    f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(t0), rhs: Operand::copy_local(v1) }, span: sp(0, 1) });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp(0, 1) });
    let fid = m.add_function(f);

    // By-value slice pass-through (param AND return)
    let mut id_fn = Function::new("slice_id", sl_ty.clone(), sp(0, 1));
    id_fn.is_pub = true;
    id_fn.is_no_alloc = true;
    let sp0 = id_fn.add_param("s", sl_ty, false, sp(0, 1));
    let ib = id_fn.add_block();
    id_fn.block_mut(ib).set_term(Terminator::Return { value: Operand::copy_local(sp0), span: sp(0, 1) });
    let id_fid = m.add_function(id_fn);
    m.entry_points = vec![fid, id_fid];
    // Non-escaping borrow invariant remains enforced by `verify_all`!
    let escape_errs = verify_all(&mut m).unwrap_err();
    assert!(escape_errs.iter().filter(|d| d.code == "E_BORROW_ESCAPE").count() == 2);

    // Native 64-bit: { ptr, i64 } (16 B, align 8), Packet = 24 B with data at offset 8!
    let n_opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let n_em = emit_module(&m, &n_opts).unwrap();
    assert!(n_em.llvm_ir.contains("%slime.Slice = type { ptr, i64 }"));
    let n_exe = temp_out("t02_slice_native");
    compile_native(
        &n_em.llvm_ir,
        &n_exe,
        &n_opts,
        Some(
            r#"#include <stdio.h>
               #include <stdint.h>
               #include <stddef.h>
               typedef struct { const int32_t *ptr; size_t len; } SliceI32;
               typedef struct { int32_t tag; SliceI32 data; } Packet;
               _Static_assert(sizeof(SliceI32) == 16, "native SliceI32 size");
               _Static_assert(offsetof(SliceI32, len) == 8, "native SliceI32.len offset");
               _Static_assert(sizeof(Packet) == 24, "native Packet size");
               _Static_assert(offsetof(Packet, data) == 8, "native Packet.data offset");
               extern int32_t pkt_sum(Packet p);
#if defined(_WIN32)
               extern void slice_id(void);
               static SliceI32 call_slice_id(SliceI32 s) {
                   uint64_t lo = 0, hi = 0;
                   const int32_t *p = s.ptr;
                   uint64_t l = s.len;
                   __asm__ volatile(
                       "subq $40, %%rsp\n\t"
                       "movq %[p], %%rcx\n\t"
                       "movq %[l], %%rdx\n\t"
                       "call slice_id\n\t"
                       "addq $40, %%rsp\n\t"
                       : "=&a"(lo), "=&d"(hi)
                       : [p]"r"(p), [l]"r"(l)
                       : "rcx", "r8", "r9", "r10", "r11", "memory", "cc"
                   );
                   SliceI32 out;
                   out.ptr = (const int32_t *)(uintptr_t)lo;
                   out.len = (size_t)hi;
                   return out;
               }
#define slice_id(s) call_slice_id((s))
#else
               extern SliceI32 slice_id(SliceI32 s);
#endif
               int main(void) {
                   int32_t arr[3] = { 10, 20, 30 };
                   SliceI32 arg = { arr, 3 };
                   SliceI32 s = slice_id(arg);
                   Packet p = { 7, s };
                   printf("%d:%zu\n", pkt_sum(p), s.len);
                   return 0;
               }"#,
        ),
    )
    .unwrap();
    let n_out = Command::new(&n_exe).output().unwrap();
    let _ = fs::remove_file(&n_exe);
    assert!(
        n_out.status.success(),
        "status={:?} stdout={} stderr={}\nIR:\n{}",
        n_out.status.code(),
        String::from_utf8_lossy(&n_out.stdout),
        String::from_utf8_lossy(&n_out.stderr),
        n_em.llvm_ir
    );
    assert_eq!(String::from_utf8_lossy(&n_out.stdout).trim(), "30:3");

    // Native len > u32::MAX traps cleanly with IntegerOverflow!
    let n_ovf = run_native_harness(
        &m,
        r#"#include <stdint.h>
           #include <stddef.h>
           typedef struct { const int32_t *ptr; size_t len; } SliceI32;
           typedef struct { int32_t tag; SliceI32 data; } Packet;
           extern int32_t pkt_sum(Packet p);
           int main(void) {
               int32_t arr[2] = { 1, 2 };
               Packet p = { 0, { arr, ((size_t)UINT32_MAX) + 1 } };
               return pkt_sum(p);
           }"#,
        "t02_slice_len_ovf",
    );
    assert_eq!(n_ovf, Err(100 + TrapCode::IntegerOverflow as i32));

    let wrapped = run_native_harness(
        &m,
        r#"#include <stdint.h>
           #include <stddef.h>
           typedef struct { const int32_t *ptr; size_t len; } SliceI32;
           typedef struct { int32_t tag; SliceI32 data; } Packet;
           extern int32_t pkt_sum(Packet p);
           int main(void) {
               Packet p = { 0, { (const int32_t *)(UINTPTR_MAX - 3), 2 } };
               return pkt_sum(p);
           }"#,
        "t04_slice_wrap",
    );
    assert_eq!(wrapped, Err(100 + TrapCode::OutOfBounds as i32));

    // Wasm32: { ptr, i32 } (8 B, align 4) matching slime-interop WASM32 & slime_host.mjs!
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        strip_wasm: true,
        wasm_exports: vec!["pkt_sum".into(), "slice_id".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).unwrap();
    assert!(w_em.llvm_ir.contains("%slime.Slice = type { ptr, i32 }"));
    let w_path = temp_out("t02_slice.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).unwrap();
    let script = r#"
        const m = new WebAssembly.Module(require('fs').readFileSync(process.argv[1]));
        for (const [ptr,len,expected] of [[4096,3,0],[0,2,3],[4097,2,10],[0xfffffffc,2,3],[4096,0x40000000,3]]) {
            const ex = new WebAssembly.Instance(m).exports;
            const view = new DataView(ex.memory.buffer);
            view.setUint32(4100,20,true);
            let value;
            try { value = ex.pkt_sum(7,ptr,len); }
            catch (err) {
                const code = view.getUint32(ex.__slime_trap_code.value,true);
                if (!(err instanceof WebAssembly.RuntimeError) || !expected || code !== expected)
                    throw Error('ptr='+ptr+' len='+len+' trap='+code+' '+err);
                continue;
            }
            if (expected || value !== 30) throw Error('unexpected packet sum '+value);
        }
    "#;
    assert!(Command::new("node").arg("-e").arg(script).arg(&w_path).status().unwrap().success());
    let _ = fs::remove_file(&w_path);
}

#[test]
fn ticket03_release_invariant_and_byte_identical_wasm() {
    use slime_mir::BuildProfile;

    let make_kernel = |m: &mut Module| -> FuncId {
        let mut f = Function::new("kernel", Type::I32, sp(0, 1));
        f.is_pub = true;
        f.is_no_alloc = true;
        let x = f.add_param("x", Type::I32, false, sp(0, 1));
        let y = f.add_param("y", Type::I32, false, sp(0, 1));
        let t = f.add_local("t", Type::I32, false, sp(0, 1));
        let b = f.add_block();
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(t),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(x),
                rhs: Operand::copy_local(y),
            },
            span: sp(0, 1),
        });
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::copy_local(t),
            span: sp(0, 1),
        });
        m.add_function(f)
    };

    // Module A: has kernel PLUS unreachable Replay test & trace helper.
    let mut mod_a = Module::new("same_mod");
    let ka = make_kernel(&mut mod_a);
    let mut trace_helper = Function::new("debug_trace_helper", Type::I32, sp(10, 20));
    let tb = trace_helper.add_block();
    trace_helper.block_mut(tb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(999)),
        span: sp(10, 20),
    });
    let th_id = mod_a.add_function(trace_helper);
    let mut dev_test = Function::new("__test_0_replay_check", Type::I32, sp(30, 50));
    dev_test.needs.insert("Replay");
    let tr = dev_test.add_local("tr", Type::U64, false, sp(35, 45));
    let hr = dev_test.add_local("hr", Type::I32, false, sp(35, 45));
    let db0 = dev_test.add_block();
    let db1 = dev_test.add_block();
    dev_test.block_mut(db0).push(Statement::CapabilityCall {
        cap: "Replay".into(),
        method: "run_branch".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U32(0))],
        dst: Some(Place::local(tr)),
        span: sp(35, 45),
    });
    dev_test.block_mut(db0).set_term(Terminator::Call {
        callee: Operand::FuncRef(th_id),
        args: vec![],
        dst: Some(Place::local(hr)),
        next: db1,
        span: sp(46, 49),
    });
    dev_test.block_mut(db1).set_term(Terminator::Return {
        value: Operand::copy_local(hr),
        span: sp(46, 49),
    });
    let _dt = mod_a.add_function(dev_test);
    mod_a.entry_points = vec![ka];
    verify_all(&mut mod_a).unwrap();

    // Module B: pure kernel ONLY (zero Replay / test / trace code ever present).
    let mut mod_b = Module::new("same_mod");
    let kb = make_kernel(&mut mod_b);
    mod_b.entry_points = vec![kb];
    verify_all(&mut mod_b).unwrap();

    let rel_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::Unreachable,
        tree_shake: false, // Release MUST still strip all test/dev items!
        strip_wasm: true,
        wasm_exports: vec!["kernel".into()],
        profile: BuildProfile::Release,
        ..Default::default()
    };
    let em_a = emit_module(&mod_a, &rel_opts).unwrap();
    let em_b = emit_module(&mod_b, &rel_opts).unwrap();
    assert_eq!(em_a.llvm_ir, em_b.llvm_ir, "Release LLVM IR must be identical");
    let wa = temp_out("t03_rel_a.wasm");
    let wb = temp_out("t03_rel_b.wasm");
    compile_wasm(&em_a.llvm_ir, &wa, &rel_opts).unwrap();
    compile_wasm(&em_b.llvm_ir, &wb, &rel_opts).unwrap();
    let bytes_a = fs::read(&wa).unwrap();
    let bytes_b = fs::read(&wb).unwrap();
    let _ = fs::remove_file(&wa);
    let _ = fs::remove_file(&wb);
    assert_eq!(
        bytes_a, bytes_b,
        "§13 hard release invariant: .wasm must be byte-identical with or without unreachable Replay tests"
    );

    // Module C: release root transitively reaches Replay.run_branch -> MUST FAIL loudly with shortest path!
    let mut mod_c = Module::new("bad_release");
    let mut leaf = Function::new("replay_leaf", Type::Unit, sp(100, 120));
    leaf.needs.insert("Replay");
    let lr = leaf.add_local("r", Type::U64, false, sp(105, 115));
    let lb = leaf.add_block();
    leaf.block_mut(lb).push(Statement::CapabilityCall {
        cap: "Replay".into(),
        method: "run_branch".into(),
        args: vec![Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U32(2))],
        dst: Some(Place::local(lr)),
        span: sp(105, 115),
    });
    leaf.block_mut(lb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(116, 119) });
    let leaf_id = mod_c.add_function(leaf);

    let mut mid = Function::new("mid_helper", Type::Unit, sp(50, 60));
    mid.needs.insert("Replay");
    let mb0 = mid.add_block();
    let mb1 = mid.add_block();
    mid.block_mut(mb0).set_term(Terminator::Call { callee: Operand::FuncRef(leaf_id), args: vec![], dst: None, next: mb1, span: sp(52, 58) });
    mid.block_mut(mb1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(59, 60) });
    let mid_id = mod_c.add_function(mid);

    let mut app_update = Function::new("update", Type::Unit, sp(1, 20));
    app_update.is_pub = true;
    app_update.needs.insert("Replay");
    let ub0 = app_update.add_block();
    let ub1 = app_update.add_block();
    app_update.block_mut(ub0).set_term(Terminator::Call { callee: Operand::FuncRef(mid_id), args: vec![], dst: None, next: ub1, span: sp(5, 15) });
    app_update.block_mut(ub1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp(16, 19) });
    let up_id = mod_c.add_function(app_update);
    mod_c.entry_points = vec![up_id];
    verify_all(&mut mod_c).unwrap();

    let err = emit_module(
        &mod_c,
        &CodegenOptions {
            target: Target::Wasm32,
            wasm_exports: vec!["update".into()],
            profile: BuildProfile::Release,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        err.message.contains("E_RELEASE_DEV_CAP")
            && err.message.contains("update -> mid_helper -> replay_leaf -> Replay.run_branch"),
        "expected shortest Replay chain diagnostic, got: {}",
        err.message
    );
}

