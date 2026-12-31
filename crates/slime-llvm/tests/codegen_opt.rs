//! Regression checks for Ticket 05 & 07 LLVM IR optimizations and whole-table
//! drop of owned rows:
//! - large aggregate copies use `llvm.memcpy`/`llvm.memmove` (native + wasm32)
//! - disjoint table TBAA metadata coexists cleanly with `-g` DWARF
//! - private native functions emit `internal` linkage; trap branches carry `!prof`
//! - dropping a `table<T>` whose elements own nested tables/buffers drops every live row

use slime_diagnostics::SourceMap;
use slime_llvm::{
    compile_native, compile_wasm, emit_module, emit_module_with_sources, CodegenOptions, OptLevel,
    Target,
};
use slime_mir::{
    AggregateKind, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};
use std::process::Command;

fn sp() -> Span {
    Span::new(0, 0, 1)
}

fn temp_out(name: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("slime_codegen_opt_{name}_{}_{nanos}", std::process::id()))
}

#[test]
fn large_aggregate_copy_uses_mem_intrinsic_on_native_and_wasm() {
    let mut m = Module::new("big_copy");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Big".into(),
        fields: vec![FieldDef {
            name: "buf".into(),
            ty: Type::Array(Box::new(Type::I32), 64), // 256 B > 64 B threshold
            default_value: None,
            span: sp(),
        }],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let big_ty = Type::Struct(sid);

    let mut f = Function::new("copy_big", Type::Unit, sp());
    f.is_pub = true;
    let src = f.add_param("src", big_ty.clone(), false, sp());
    let dst = f.add_local("dst", big_ty, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Use(Operand::copy_local(src)),
        span: sp(),
    });
    f.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    m.add_function(f);

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions { target, opt_level: OptLevel::O3, ..Default::default() };
        let emitted = emit_module(&m, &opts).expect("emit succeeds");
        assert!(
            emitted.llvm_ir.contains("call void @llvm.memcpy.p0.p0.i64("),
            "expected llvm.memcpy for 256 B struct copy on {target:?}:\n{}",
            emitted.llvm_ir
        );
        assert!(
            !emitted.llvm_ir.contains("load %struct.S0,") && !emitted.llvm_ir.contains("store %struct.S0 "),
            "unexpected by-value aggregate load/store on {target:?}"
        );
        let out = temp_out(if target == Target::Native { "big_nat" } else { "big_wasm" });
        let res = match target {
            Target::Native => compile_native(&emitted.llvm_ir, &out, &opts, Some("int main(void){return 0;}")),
            Target::Wasm32 => {
                assert!(emitted.llvm_ir.contains("define weak ptr @memmove("));
                compile_wasm(&emitted.llvm_ir, &out, &opts)
            }
        };
        let _ = std::fs::remove_file(&out);
        assert!(res.is_ok(), "compile failed for {target:?}: {res:?}");
    }
}

#[test]
fn table_tbaa_cold_weights_internal_native_linkage_and_debug_coexist() {
    let mut m = Module::new("tbaa_chk");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, default_value: None, span: sp() },
            FieldDef { name: "life".into(), ty: Type::F32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Row", Type::Struct(sid));
    let tid = m.add_table("rows", etid);

    let mut helper = Function::new("priv_len", Type::U32, sp());
    helper.is_pub = false;
    let t = helper.add_local("t", Type::Table(etid), false, sp());
    let ret = helper.add_local("ret", Type::U32, false, sp());
    let b0 = helper.add_block();
    helper.block_mut(b0).push(Statement::Assign {
        place: Place::local(t),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    helper.block_mut(b0).push(Statement::Assign {
        place: Place::local(ret),
        rvalue: Rvalue::TableLen { table: Place::local(t) },
        span: sp(),
    });
    helper.block_mut(b0).push(Statement::Drop { place: Place::local(t), span: sp() });
    helper.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ret), span: sp() });
    let hid = m.add_function(helper);

    let mut entry = Function::new("pub_entry", Type::U32, sp());
    entry.is_pub = true;
    let er = entry.add_local("ret", Type::U32, false, sp());
    let eb0 = entry.add_block();
    let eb1 = entry.add_block();
    entry.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![],
        dst: Some(Place::local(er)),
        next: eb1,
        span: sp(),
    });
    entry.block_mut(eb1).set_term(Terminator::Return { value: Operand::copy_local(er), span: sp() });
    m.add_function(entry);

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let plain = emit_module(&m, &opts).expect("plain emit");
    assert!(plain.llvm_ir.contains("define internal i32 @priv_len()"));
    assert!(plain.llvm_ir.contains("define i32 @pub_entry()"));
    assert!(plain.llvm_ir.contains("!\"Slime TBAA\""));
    assert!(plain.llvm_ir.contains("!\"slime_tbl_hdr\""));
    assert!(plain.llvm_ir.contains("!\"slime_tbl_cols\""));
    assert!(plain.llvm_ir.contains("!\"slime_tbl_col_0\""));
    assert!(plain.llvm_ir.contains("!\"slime_tbl_col_1\""));
    assert!(plain.llvm_ir.contains("cold noreturn nounwind"));
    assert!(plain.llvm_ir.contains("!\"branch_weights\", i32 1, i32 2000"));
    let out_plain = temp_out("tbaa_plain");
    let res_plain = compile_native(&plain.llvm_ir, &out_plain, &opts, Some("int main(void){return 0;}"));
    let _ = std::fs::remove_file(&out_plain);
    assert!(res_plain.is_ok(), "plain native compile failed: {res_plain:?}");

    let mut sm = SourceMap::new();
    sm.add_file("tbaa.slime", "fn priv_len() -> u32 { 0u32 }\n");
    let dbg = emit_module_with_sources(&m, &opts, Some(&sm)).expect("debug emit");
    assert!(dbg.llvm_ir.contains("!llvm.dbg.cu = "));
    assert!(dbg.llvm_ir.contains("!\"Slime TBAA\""));
    let out_dbg = temp_out("tbaa_dbg");
    let res_dbg = compile_native(&dbg.llvm_ir, &out_dbg, &opts, Some("int main(void){return 0;}"));
    let _ = std::fs::remove_file(&out_dbg);
    assert!(res_dbg.is_ok(), "debug+TBAA native compile failed: {res_dbg:?}");
}

#[test]
fn dropping_table_with_owned_nested_tables_releases_every_allocation() {
    let mut m = Module::new("nested_tbl_drop");
    let inner_etid = m.add_table_type("u32", Type::U32);
    let inner_tid = m.add_table("inner", inner_etid);
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "OwnedRow".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::U32, default_value: None, span: sp() },
            FieldDef { name: "items".into(), ty: Type::Table(inner_etid), default_value: None, span: sp() },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    let outer_etid = m.add_table_type("OwnedRow", Type::Struct(sid));
    let outer_tid = m.add_table("outer", outer_etid);

    let mut f = Function::new("drop_nested_table", Type::U32, sp());
    f.is_pub = true;
    let outer = f.add_local("outer", Type::Table(outer_etid), true, sp());
    let inner = f.add_local("inner", Type::Table(inner_etid), true, sp());
    let row = f.add_local("row", Type::Struct(sid), false, sp());
    let _h1 = f.add_local("h1", Type::Handle(inner_tid), false, sp());
    let _h2 = f.add_local("h2", Type::Handle(outer_tid), false, sp());
    let len = f.add_local("len", Type::U32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(outer),
        rvalue: Rvalue::TableNew { table_id: outer_tid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    // Insert 2 owned rows (each owns a nested table<u32> with 1 element).
    for tag in [10u32, 20u32] {
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(inner),
            rvalue: Rvalue::TableNew { table_id: inner_tid, capacity: Operand::Const(ConstValue::U32(4)) },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(_h1),
            rvalue: Rvalue::TableInsert { table: Place::local(inner), value: Operand::Const(ConstValue::U32(tag)) },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(row),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(sid),
                operands: vec![Operand::Const(ConstValue::U32(tag)), Operand::move_local(inner)],
            },
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(_h2),
            rvalue: Rvalue::TableInsert { table: Place::local(outer), value: Operand::move_local(row) },
            span: sp(),
        });
    }
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(len),
        rvalue: Rvalue::TableLen { table: Place::local(outer) },
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(outer), span: sp() });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(len), span: sp() });
    m.add_function(f);

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let emitted = emit_module(&m, &opts).expect("emit nested drop");
    assert!(emitted.llvm_ir.contains(&format!("@__slime_drop_tbl_{}", outer_etid.0)));
    assert!(emitted.llvm_ir.contains(&format!("@__slime_tbl{}_read_at", outer_etid.0)));

    // Wrap @malloc/@free in a counting shim (works identically on macOS and Linux)
    // and compile + run under ASan+UBSan so any leak or invalid free fails immediately.
    let instrumented = emitted
        .llvm_ir
        .replace("call ptr @malloc(", "call ptr @test_malloc(")
        .replace("call void @free(", "call void @test_free(")
        .replace(
            "declare ptr @malloc(i64)",
            "declare ptr @test_malloc(i64)\ndeclare ptr @malloc(i64)",
        )
        .replace(
            "declare void @free(ptr)",
            "declare void @test_free(ptr)\ndeclare void @free(ptr)",
        );
    let dir = temp_out("nested_drop_asan");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("nested.ll");
    let harness = dir.join("main.c");
    let bin = dir.join("nested_bin");
    std::fs::write(&ll, instrumented).expect("write ll");
    std::fs::write(
        &harness,
        r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
static int64_t g_allocs = 0, g_frees = 0;
void *test_malloc(uint64_t n) { g_allocs++; return malloc((size_t)n); }
void test_free(void *p) { if (p) g_frees++; free(p); }
void __slime_trap(int32_t code) { _Exit(100 + code); }
extern uint32_t drop_nested_table(void);
int main(void) {
    uint32_t len = drop_nested_table();
    fprintf(stderr, "len=%u allocs=%lld frees=%lld\n", len, (long long)g_allocs, (long long)g_frees);
    if (len != 2 || g_allocs == 0 || g_allocs != g_frees) return 1;
    return 0;
}
"#,
    )
    .expect("write harness");
    let mut build = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same allocation-counting
    // harness uninstrumented on Windows so the non-ASan assertions execute.
    build.args(["-O2"]);
    #[cfg(not(target_os = "windows"))]
    build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    let build = build
        .arg("-x").arg("ir").arg(&ll)
        .arg("-x").arg("c").arg(&harness)
        .arg("-o").arg(&bin)
        .output()
        .expect("clang run");
    assert!(build.status.success(), "clang failed: {}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&bin).output().expect("run binary");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "nested table drop leaked or failed under ASan+UBSan: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn slice_i32(mutable: bool) -> Type {
    Type::Slice { elem: Box::new(Type::I32), mutable }
}

fn idx_slice(f: &mut Function, b: slime_mir::BlockId, local: slime_mir::LocalId, deref: bool, i: u64) -> Place {
    let idx = f.add_local(format!("idx_{i}"), Type::U64, false, sp());
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(idx),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(i))),
        span: sp(),
    });
    let mut projections = Vec::new();
    if deref {
        projections.push(slime_mir::Projection::Deref);
    }
    projections.push(slime_mir::Projection::Index(idx));
    Place { local, projections }
}

#[test]
fn slice_dom_deduplicates_only_dominated_uses_and_invalidates_mut_headers() {
    let mut m = Module::new("slice_dom");

    // 1. Dominated reuse: entry validates s[0], then/else reuse header validation
    // while keeping per-access `slice_oob` checks.
    {
        let mut f = Function::new("dom_read", Type::I32, sp());
        f.is_pub = true;
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let s = f.add_param("s", slice_i32(false), false, sp());
        let a = f.add_local("a", Type::I32, false, sp());
        let b = f.add_local("b", Type::I32, false, sp());
        let b0 = f.add_block();
        let b_then = f.add_block();
        let b_else = f.add_block();
        let p0 = idx_slice(&mut f, b0, s, false, 0);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(a),
            rvalue: Rvalue::Use(Operand::Copy(p0)),
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: b_then,
            else_block: b_else,
            span: sp(),
        });
        let p1 = idx_slice(&mut f, b_then, s, false, 1);
        f.block_mut(b_then).push(Statement::Assign {
            place: Place::local(b),
            rvalue: Rvalue::Use(Operand::Copy(p1)),
            span: sp(),
        });
        f.block_mut(b_then).set_term(Terminator::Return { value: Operand::copy_local(b), span: sp() });
        let p2 = idx_slice(&mut f, b_else, s, false, 2);
        f.block_mut(b_else).push(Statement::Assign {
            place: Place::local(b),
            rvalue: Rvalue::Use(Operand::Copy(p2)),
            span: sp(),
        });
        f.block_mut(b_else).set_term(Terminator::Return { value: Operand::copy_local(b), span: sp() });
        m.add_function(f);
    }

    // 2. Sibling branches: neither dominates the other -> must emit 2 validations.
    {
        let mut f = Function::new("sibling_read", Type::I32, sp());
        f.is_pub = true;
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let s = f.add_param("s", slice_i32(false), false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let b0 = f.add_block();
        let b_then = f.add_block();
        let b_else = f.add_block();
        f.block_mut(b0).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: b_then,
            else_block: b_else,
            span: sp(),
        });
        let p0 = idx_slice(&mut f, b_then, s, false, 0);
        f.block_mut(b_then).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p0)),
            span: sp(),
        });
        f.block_mut(b_then).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        let p1 = idx_slice(&mut f, b_else, s, false, 1);
        f.block_mut(b_else).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p1)),
            span: sp(),
        });
        f.block_mut(b_else).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f);
    }

    // 3. Header mutation via `*s = other` invalidates dedup -> must emit 2 validations.
    {
        let mut f = Function::new("mut_hdr_read", Type::I32, sp());
        f.is_pub = true;
        let s = f.add_param(
            "s",
            Type::Ref { mutable: true, inner: Box::new(slice_i32(false)) },
            false,
            sp(),
        );
        let other = f.add_param("other", slice_i32(false), false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let b0 = f.add_block();
        let p0 = idx_slice(&mut f, b0, s, true, 0);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p0)),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place { local: s, projections: vec![slime_mir::Projection::Deref] },
            rvalue: Rvalue::Use(Operand::copy_local(other)),
            span: sp(),
        });
        let p1 = idx_slice(&mut f, b0, s, true, 0);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p1)),
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f);
    }

    // 4. Escaping `&mut [i32]` into an Aggregate invalidates dedup.
    {
        let mut f = Function::new("esc_hdr_read", Type::I32, sp());
        f.is_pub = true;
        let s = f.add_param(
            "s",
            Type::Ref { mutable: true, inner: Box::new(slice_i32(false)) },
            false,
            sp(),
        );
        let box_ty = Type::Tuple(vec![Type::Ref {
            mutable: true,
            inner: Box::new(slice_i32(false)),
        }]);
        let holder = f.add_local("holder", box_ty, false, sp());
        let out = f.add_local("out", Type::I32, false, sp());
        let b0 = f.add_block();
        let p0 = idx_slice(&mut f, b0, s, true, 0);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p0)),
            span: sp(),
        });
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(holder),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![Operand::copy_local(s)],
            },
            span: sp(),
        });
        let p1 = idx_slice(&mut f, b0, s, true, 0);
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Use(Operand::Copy(p1)),
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f);
    }

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions { target, opt_level: OptLevel::O3, ..Default::default() };
        let emitted = emit_module(&m, &opts).expect("emit slice_dom");
        let ir = &emitted.llvm_ir;
        let body = |name: &str| {
            let start = ir.find(&format!("@{name}(")).unwrap_or_else(|| panic!("missing {name}"));
            let rest = &ir[start..];
            let end = rest.find("\n}\n").unwrap_or(rest.len());
            &rest[..end]
        };
        let dom = body("dom_read");
        assert_eq!(dom.matches("\nslice_bad_").count(), 1, "{target:?} dom_read:\n{dom}");
        assert_eq!(dom.matches("\nslice_oob_").count(), 3, "{target:?} dom_read:\n{dom}");

        let sib = body("sibling_read");
        assert_eq!(sib.matches("\nslice_bad_").count(), 2, "{target:?} sibling_read:\n{sib}");
        assert_eq!(sib.matches("\nslice_oob_").count(), 2, "{target:?} sibling_read:\n{sib}");

        let mh = body("mut_hdr_read");
        assert_eq!(mh.matches("\nslice_bad_").count(), 2, "{target:?} mut_hdr_read:\n{mh}");

        let esc = body("esc_hdr_read");
        assert_eq!(esc.matches("\nslice_bad_").count(), 2, "{target:?} esc_hdr_read:\n{esc}");

        let out = temp_out(if target == Target::Native { "slice_dom_nat" } else { "slice_dom_wasm" });
        let res = match target {
            Target::Native => compile_native(ir, &out, &opts, Some("int main(void){return 0;}")),
            Target::Wasm32 => compile_wasm(ir, &out, &opts),
        };
        let _ = std::fs::remove_file(&out);
        assert!(res.is_ok(), "compile failed for {target:?}: {res:?}");
    }
}

#[test]
fn slice_validation_untaken_branch_and_trap_priority_contract() {
    let mut m = Module::new("slice_branch");

    let mut add_cond = |name: &str, use_len: bool| {
        let ret_ty = if use_len { Type::U32 } else { Type::I32 };
        let mut f = Function::new(name, ret_ty, sp());
        f.is_pub = true;
        let flag = f.add_param("flag", Type::Bool, false, sp());
        let s = f.add_param("s", slice_i32(false), false, sp());
        let out = f.add_local("out", if use_len { Type::U32 } else { Type::I32 }, false, sp());
        let b0 = f.add_block();
        let b_then = f.add_block();
        let b_else = f.add_block();
        f.block_mut(b0).set_term(Terminator::Branch {
            cond: Operand::copy_local(flag),
            then_block: b_then,
            else_block: b_else,
            span: sp(),
        });
        let rv = if use_len {
            Rvalue::Len(Place::local(s))
        } else {
            let p = idx_slice(&mut f, b_then, s, false, 0);
            Rvalue::Use(Operand::Copy(p))
        };
        f.block_mut(b_then).push(Statement::Assign {
            place: Place::local(out),
            rvalue: rv,
            span: sp(),
        });
        f.block_mut(b_then).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        f.block_mut(b_else).set_term(Terminator::Return {
            value: Operand::Const(if use_len { ConstValue::U32(42) } else { ConstValue::I32(42) }),
            span: sp(),
        });
        m.add_function(f);
    };
    add_cond("cond_read", false);
    add_cond("cond_len", true);

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let emitted = emit_module(&m, &opts).expect("emit slice_branch");
    let out = temp_out("slice_branch_nat");
    let main_c = r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef struct { const int32_t *ptr; uint64_t len; } Slice;
#if defined(_WIN32)
/* Raw LLVM Win64 aggregates expand into integer registers; MSVC C passes
   16-byte structs by reference. Declare the flattened register ABI. */
extern int32_t cond_read(uint8_t flag, const int32_t *ptr, uint64_t len);
extern uint32_t cond_len(uint8_t flag, const int32_t *ptr, uint64_t len);
#define cond_read(flag, s) cond_read((flag), (s).ptr, (s).len)
#define cond_len(flag, s) cond_len((flag), (s).ptr, (s).len)
#else
extern int32_t cond_read(uint8_t flag, Slice s);
extern uint32_t cond_len(uint8_t flag, Slice s);
#endif
static int32_t g_data[4] = { 17, 23, 31, 41 };
static void t_null_oob(void) { Slice s = { 0, 5 }; (void)cond_read(1, s); }
static void t_misalign(void) { Slice s = { (const int32_t *)((uintptr_t)g_data + 2), 1 }; (void)cond_read(1, s); }
static void t_len_ovf(void) { Slice s = { g_data, (uint64_t)UINT32_MAX + 1 }; (void)cond_read(1, s); }
static void t_ovf_over_align(void) { Slice s = { (const int32_t *)((uintptr_t)g_data + 2), (uint64_t)UINT32_MAX + 1 }; (void)cond_read(1, s); }
static void t_ovf_over_null(void) { Slice s = { 0, (uint64_t)UINT32_MAX + 1 }; (void)cond_read(1, s); }
static void t_wrap_over_align(void) { Slice s = { (const int32_t *)(UINTPTR_MAX - 1), 1 }; (void)cond_read(1, s); }
static void t_empty_oob(void) { Slice s = { 0, 0 }; (void)cond_read(1, s); }
int main(int argc, char **argv) {
    if (argc > 1) {
        if (strcmp(argv[1], "null_oob") == 0) t_null_oob();
        else if (strcmp(argv[1], "misalign") == 0) t_misalign();
        else if (strcmp(argv[1], "len_ovf") == 0) t_len_ovf();
        else if (strcmp(argv[1], "ovf_over_align") == 0) t_ovf_over_align();
        else if (strcmp(argv[1], "ovf_over_null") == 0) t_ovf_over_null();
        else if (strcmp(argv[1], "wrap_over_align") == 0) t_wrap_over_align();
        else if (strcmp(argv[1], "empty_oob") == 0) t_empty_oob();
        return 111;
    }
    Slice bad_null = { 0, 5 };
    Slice bad_mis = { (const int32_t *)((uintptr_t)g_data + 2), 1 };
    Slice bad_ovf = { 0, (uint64_t)UINT32_MAX + 1 };
    Slice empty_null = { 0, 0 };
    Slice empty_mis = { (const int32_t *)((uintptr_t)g_data + 2), 0 };
    Slice good = { g_data, 4 };
    if (cond_read(0, bad_null) != 42) return 1;
    if (cond_read(0, bad_mis) != 42) return 2;
    if (cond_read(0, bad_ovf) != 42) return 3;
    if (cond_len(0, bad_null) != 42) return 4;
    if (cond_len(1, empty_null) != 0) return 5;
    if (cond_len(1, empty_mis) != 0) return 6;
    if (cond_read(1, good) != 17) return 7;
    if (cond_len(1, good) != 4) return 8;
    return 0;
}
"#;
    compile_native(&emitted.llvm_ir, &out, &opts, Some(main_c)).expect("compile slice_branch");
    let run = Command::new(&out).output().expect("run slice_branch");
    assert!(
        run.status.success(),
        "slice_branch failed (exit {:?}): {}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    for (arg, expected) in [
        ("null_oob", 103),
        ("misalign", 110),
        ("len_ovf", 101),
        ("ovf_over_align", 101),
        ("ovf_over_null", 101),
        ("wrap_over_align", 103),
        ("empty_oob", 103),
    ] {
        let child = Command::new(&out).arg(arg).output().expect("run slice_branch trap");
        assert_eq!(
            child.status.code(),
            Some(expected),
            "slice_branch {arg} trapped with unexpected status {:?}: {}",
            child.status.code(),
            String::from_utf8_lossy(&child.stderr)
        );
    }
    let _ = std::fs::remove_file(&out);
}

#[test]
fn target_cpu_datalayout_and_matching_attributes() {
    use slime_llvm::{resolve_target_cpu, target::canonical_datalayout, TargetCpu};

    assert_eq!(TargetCpu::parse("generic").expect("parse generic"), TargetCpu::Generic);
    assert_eq!(TargetCpu::parse("x86-64-v3").expect("parse x86-64-v3"), TargetCpu::X86_64V3);
    assert_eq!(TargetCpu::parse("apple-m1").expect("parse apple-m1"), TargetCpu::AppleM1);
    assert_eq!(TargetCpu::parse("native").expect("parse native"), TargetCpu::Native);
    assert!(TargetCpu::parse("bogus").is_err());

    assert!(TargetCpu::X86_64V3.validate_for_triple("arm64-apple-darwin").is_err());
    assert!(TargetCpu::AppleM1.validate_for_triple("x86_64-unknown-linux-gnu").is_err());
    assert!(TargetCpu::X86_64V3.validate_for_triple("x86_64-unknown-linux-gnu").is_ok());
    assert!(TargetCpu::AppleM1.validate_for_triple("arm64-apple-darwin").is_ok());

    for (target, triple) in [
        (Target::Wasm32, "wasm32-unknown-unknown"),
        (Target::Native, "arm64-apple-darwin"),
        (Target::Native, "x86_64-unknown-linux-gnu"),
        (Target::Native, "aarch64-unknown-linux-gnu"),
    ] {
        let dl = canonical_datalayout(target, triple).expect("canonical datalayout");
        assert!(dl.contains("i64:64"), "missing i64:64 for {triple}: {dl}");
    }

    let wasm_base = resolve_target_cpu(Target::Wasm32, TargetCpu::Generic, "wasm32-unknown-unknown", false);
    let wasm_simd = resolve_target_cpu(Target::Wasm32, TargetCpu::Generic, "wasm32-unknown-unknown", true);
    assert_eq!(wasm_base.cpu, "generic");
    assert!(!wasm_base.features.iter().any(|f| f == "+simd128"));
    assert!(wasm_simd.features.iter().any(|f| f == "+simd128"));

    let mut m = Module::new("target_attrs");
    let mut f = Function::new("id_i32", Type::I32, sp());
    f.is_pub = true;
    let x = f.add_param("x", Type::I32, false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(x), span: sp() });
    m.add_function(f);

    let wasm_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        simd128: true,
        ..Default::default()
    };
    let wasm_ir = emit_module(&m, &wasm_opts).expect("emit wasm").llvm_ir;
    assert!(wasm_ir.contains("source_filename = \"slime_module\""));
    assert!(wasm_ir.contains("target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20\""));
    assert!(wasm_ir.contains("+simd128"));
    let sig_prefix = "define i32 @id_i32(i32 %p0) nounwind #";
    let gid = wasm_ir
        .lines()
        .find_map(|line| line.strip_prefix(sig_prefix)?.strip_suffix(" {"))
        .unwrap_or_else(|| panic!("missing @id_i32 signature with attr group:\n{wasm_ir}"));
    assert_ne!(gid, "0", "#0 must remain effect-free for runtime/trap helpers:\n{wasm_ir}");
    let attr0 = wasm_ir
        .lines()
        .find(|line| line.starts_with("attributes #0 = {"))
        .unwrap_or_else(|| panic!("missing attributes #0:\n{wasm_ir}"));
    assert!(attr0.contains("\"target-cpu\"=\"generic\"") && attr0.contains("+simd128"), "{attr0}");
    assert!(!attr0.contains("memory(none)"), "#0 leaked memory(none): {attr0}");
    let fn_attr_prefix = format!("attributes #{gid} = {{");
    let fn_attr = wasm_ir
        .lines()
        .find(|line| line.starts_with(&fn_attr_prefix))
        .unwrap_or_else(|| panic!("missing attributes #{gid}:\n{wasm_ir}"));
    assert!(fn_attr.contains("+simd128") && fn_attr.contains("memory(none)"), "{fn_attr}");
}

#[test]
fn enum_sroa_internal_returns_preserve_public_abi() {
    use slime_mir::{EnumDef, EnumId, VariantDef};

    let mut m = Module::new("enum_sroa");
    let e_unit = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "UnitState".into(),
        variants: vec![
            VariantDef { name: "A".into(), payload: vec![], span: sp() },
            VariantDef { name: "B".into(), payload: vec![], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let e_small = m.add_enum(EnumDef {
        id: EnumId(1),
        name: "SmallRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::I64], span: sp() },
            VariantDef { name: "Err".into(), payload: vec![], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let e_pair = m.add_enum(EnumDef {
        id: EnumId(2),
        name: "PairRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::I64, Type::I64], span: sp() },
            VariantDef { name: "Err".into(), payload: vec![], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });

    // Internal helpers -> SROA scalarized (`i32`, `{ i32, i64 }`, `{ i32, i64, i64 }`).
    let mut f_unit = Function::new("mk_unit", Type::Enum(e_unit), sp());
    let flag = f_unit.add_param("flag", Type::Bool, false, sp());
    let u_out = f_unit.add_local("out", Type::Enum(e_unit), false, sp());
    let ub0 = f_unit.add_block();
    let ubt = f_unit.add_block();
    let ube = f_unit.add_block();
    f_unit.block_mut(ub0).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: ubt,
        else_block: ube,
        span: sp(),
    });
    for (bb, variant) in [(ubt, 0u32), (ube, 1u32)] {
        f_unit.block_mut(bb).push(Statement::Assign {
            place: Place::local(u_out),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: e_unit, variant }, operands: vec![] },
            span: sp(),
        });
        f_unit.block_mut(bb).set_term(Terminator::Return { value: Operand::copy_local(u_out), span: sp() });
    }
    let id_unit = m.add_function(f_unit);

    let mut f_small = Function::new("mk_small", Type::Enum(e_small), sp());
    let sflag = f_small.add_param("flag", Type::Bool, false, sp());
    let sval = f_small.add_param("val", Type::I64, false, sp());
    let s_out = f_small.add_local("out", Type::Enum(e_small), false, sp());
    let sb0 = f_small.add_block();
    let sbt = f_small.add_block();
    let sbe = f_small.add_block();
    f_small.block_mut(sb0).set_term(Terminator::Branch {
        cond: Operand::copy_local(sflag),
        then_block: sbt,
        else_block: sbe,
        span: sp(),
    });
    f_small.block_mut(sbt).push(Statement::Assign {
        place: Place::local(s_out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: e_small, variant: 0 },
            operands: vec![Operand::copy_local(sval)],
        },
        span: sp(),
    });
    f_small.block_mut(sbt).set_term(Terminator::Return { value: Operand::copy_local(s_out), span: sp() });
    f_small.block_mut(sbe).push(Statement::Assign {
        place: Place::local(s_out),
        rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: e_small, variant: 1 }, operands: vec![] },
        span: sp(),
    });
    f_small.block_mut(sbe).set_term(Terminator::Return { value: Operand::copy_local(s_out), span: sp() });
    let id_small = m.add_function(f_small);

    let mut f_pair = Function::new("mk_pair", Type::Enum(e_pair), sp());
    let pa = f_pair.add_param("a", Type::I64, false, sp());
    let pb = f_pair.add_param("b", Type::I64, false, sp());
    let p_out = f_pair.add_local("out", Type::Enum(e_pair), false, sp());
    let pb0 = f_pair.add_block();
    f_pair.block_mut(pb0).push(Statement::Assign {
        place: Place::local(p_out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Enum { enum_id: e_pair, variant: 0 },
            operands: vec![Operand::copy_local(pa), Operand::copy_local(pb)],
        },
        span: sp(),
    });
    f_pair.block_mut(pb0).set_term(Terminator::Return { value: Operand::copy_local(p_out), span: sp() });
    let id_pair = m.add_function(f_pair);

    // Public wrapper must keep `%enum.E1` ABI while calling SROA'd internal helpers.
    let mut f_pub = Function::new("pub_small", Type::Enum(e_small), sp());
    f_pub.is_pub = true;
    let pf = f_pub.add_param("flag", Type::Bool, false, sp());
    let pv = f_pub.add_param("val", Type::I64, false, sp());
    let r_u = f_pub.add_local("u", Type::Enum(e_unit), false, sp());
    let r_s = f_pub.add_local("s", Type::Enum(e_small), false, sp());
    let r_p = f_pub.add_local("p", Type::Enum(e_pair), false, sp());
    let eb0 = f_pub.add_block();
    let eb1 = f_pub.add_block();
    let eb2 = f_pub.add_block();
    let eb3 = f_pub.add_block();
    f_pub.block_mut(eb0).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_unit),
        args: vec![Operand::copy_local(pf)],
        dst: Some(Place::local(r_u)),
        next: eb1,
        span: sp(),
    });
    f_pub.block_mut(eb1).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_pair),
        args: vec![Operand::copy_local(pv), Operand::Const(ConstValue::I64(7))],
        dst: Some(Place::local(r_p)),
        next: eb2,
        span: sp(),
    });
    f_pub.block_mut(eb2).set_term(Terminator::Call {
        callee: Operand::FuncRef(id_small),
        args: vec![Operand::copy_local(pf), Operand::copy_local(pv)],
        dst: Some(Place::local(r_s)),
        next: eb3,
        span: sp(),
    });
    f_pub.block_mut(eb3).set_term(Terminator::Return { value: Operand::copy_local(r_s), span: sp() });
    m.add_function(f_pub);

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("emit enum_sroa").llvm_ir;
    assert!(ir.contains("define internal i32 @mk_unit("), "{ir}");
    assert!(ir.contains("define internal { i32, i64 } @mk_small("), "{ir}");
    assert!(ir.contains("define internal { i32, i64, i64 } @mk_pair("), "{ir}");
    assert!(ir.contains("define %enum.E1 @pub_small("), "{ir}");

    let out = temp_out("enum_sroa_nat");
    let main_c = r#"#include <stdint.h>
typedef struct { int32_t tag; int64_t pay[1]; } SmallRes;
#if defined(_WIN32)
/* Win64 raw LLVM returns two eightbytes in RAX:RDX while MSVC C uses a
   hidden sret pointer. Capture the raw register pair without changing the
   emitted public IR signature under test. */
extern void pub_small(void);
static SmallRes call_pub_small(uint8_t flag, int64_t val) {
    uint64_t lo = 0, hi = 0;
    uint8_t f = flag;
    int64_t v = val;
    __asm__ volatile(
        "subq $40, %%rsp\n\t"
        "movb %b[f], %%cl\n\t"
        "movq %[v], %%rdx\n\t"
        "call pub_small\n\t"
        "addq $40, %%rsp\n\t"
        : "=&a"(lo), "=&d"(hi)
        : [f]"q"(f), [v]"r"(v)
        : "rcx", "r8", "r9", "r10", "r11", "memory", "cc"
    );
    SmallRes out = {0, {0}};
    out.tag = (int32_t)lo;
    out.pay[0] = (int64_t)hi;
    return out;
}
#define pub_small(flag, val) call_pub_small((flag), (val))
#else
extern SmallRes pub_small(uint8_t flag, int64_t val);
#endif
int main(void) {
    SmallRes a = pub_small(1, 123456789LL);
    SmallRes b = pub_small(0, 999);
    if (a.tag != 0 || a.pay[0] != 123456789LL) return 1;
    if (b.tag != 1) return 2;
    return 0;
}
"#;
    compile_native(&ir, &out, &opts, Some(main_c)).expect("compile enum_sroa");
    let run = Command::new(&out).output().expect("run enum_sroa");
    let _ = std::fs::remove_file(&out);
    assert!(run.status.success(), "enum_sroa failed: {:?}", run.status);
}

#[test]
fn loop_slice_versioning_preserves_trap_codes_and_early_return() {
    use slime_mir::BinOp;

    let mut m = Module::new("loop_ver");
    let slice_i32_ty = Type::Slice { elem: Box::new(Type::I32), mutable: false };
    let mut f = Function::new("find_comma_or_count", Type::U64, sp());
    f.is_pub = true;
    let vals = f.add_param("vals", slice_i32_ty, false, sp());
    let start = f.add_param("start", Type::U64, false, sp());
    let end = f.add_param("end", Type::U64, false, sp());
    let i = f.add_local("i", Type::U64, true, sp());
    let cnt = f.add_local("cnt", Type::U64, true, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let idx_copy = f.add_local("idx_copy", Type::U64, false, sp());
    let is_comma = f.add_local("is_comma", Type::Bool, false, sp());
    let next_i = f.add_local("next_i", Type::U64, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_hit = f.add_block();
    let b_cont = f.add_block();
    let b_exit = f.add_block();

    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(start)),
        span: sp(),
    });
    f.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(cnt),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
        span: sp(),
    });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(i),
            rhs: Operand::copy_local(end),
        },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_exit,
        span: sp(),
    });

    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(idx_copy),
        rvalue: Rvalue::Use(Operand::copy_local(i)),
        span: sp(),
    });
    // BinaryOp directly indexing `vals[idx_copy]` (mirrors W4 read_order comma scan).
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(is_comma),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::Copy(Place {
                local: vals,
                projections: vec![slime_mir::Projection::Index(idx_copy)],
            }),
            rhs: Operand::Const(ConstValue::I32(44)),
        },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Branch {
        cond: Operand::copy_local(is_comma),
        then_block: b_hit,
        else_block: b_cont,
        span: sp(),
    });

    f.block_mut(b_hit).set_term(Terminator::Return {
        value: Operand::copy_local(idx_copy),
        span: sp(),
    });

    f.block_mut(b_cont).push(Statement::Assign {
        place: Place::local(cnt),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(cnt),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_cont).push(Statement::Assign {
        place: Place::local(next_i),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(i),
            rhs: Operand::Const(ConstValue::U64(1)),
        },
        span: sp(),
    });
    f.block_mut(b_cont).push(Statement::Assign {
        place: Place::local(i),
        rvalue: Rvalue::Use(Operand::copy_local(next_i)),
        span: sp(),
    });
    f.block_mut(b_cont).set_term(Terminator::Goto(b_hdr));

    f.block_mut(b_exit).set_term(Terminator::Return {
        value: Operand::copy_local(cnt),
        span: sp(),
    });
    m.add_function(f);

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions { target, opt_level: OptLevel::O3, ..Default::default() };
        let ir = emit_module(&m, &opts).expect("emit loop_ver").llvm_ir;
        assert!(ir.contains("lp_chk_"), "missing lp_chk_ on {target:?}:\n{ir}");
        assert!(ir.contains("_fast:"), "missing fast clone on {target:?}:\n{ir}");
        assert!(!ir.contains("freeze i1"), "unexpected freeze i1 on {target:?}");
        let out = temp_out(if target == Target::Native { "loop_ver_nat" } else { "loop_ver_wasm" });
        if target == Target::Wasm32 {
            compile_wasm(&ir, &out, &opts).expect("compile loop_ver wasm");
            let _ = std::fs::remove_file(&out);
            continue;
        }
        let main_c = r#"#include <stdint.h>
#include <stdlib.h>
#include <string.h>
typedef struct { const int32_t *ptr; uint64_t len; } Slice;
#if defined(_WIN32)
extern uint64_t find_comma_or_count(const int32_t *ptr, uint64_t len, uint64_t start, uint64_t end);
#define find_comma_or_count(vals, start, end) find_comma_or_count((vals).ptr, (vals).len, (start), (end))
#else
extern uint64_t find_comma_or_count(Slice vals, uint64_t start, uint64_t end);
#endif
static const int32_t g_buf[4] = { 97, 44, 98, 99 };
static void t_oob(void) { Slice s = { g_buf, 4 }; (void)find_comma_or_count(s, 2, 10); }
static void t_null(void) { Slice s = { 0, 5 }; (void)find_comma_or_count(s, 0, 3); }
static void t_ovf(void) { Slice s = { g_buf, (uint64_t)UINT32_MAX + 1 }; (void)find_comma_or_count(s, 0, 3); }
int main(int argc, char **argv) {
    if (argc > 1) {
        if (strcmp(argv[1], "oob") == 0) t_oob();
        else if (strcmp(argv[1], "null") == 0) t_null();
        else if (strcmp(argv[1], "ovf") == 0) t_ovf();
        return 111;
    }
    Slice s = { g_buf, 4 };
    if (find_comma_or_count(s, 0, 4) != 1) return 1;   // fast path finds 44 at 1
    if (find_comma_or_count(s, 2, 4) != 2) return 2;   // fast path counts 2 elems
    if (find_comma_or_count(s, 0, 10) != 1) return 3;  // slow path returns early on 44 before OOB!
    if (find_comma_or_count(s, 3, 3) != 0) return 4;   // empty range skips checks
    return 0;
}
"#;
        compile_native(&ir, &out, &opts, Some(main_c)).expect("compile loop_ver native");
        let run = Command::new(&out).output().expect("run loop_ver native");
        assert!(run.status.success(), "loop_ver native failed (exit {:?})", run.status.code());
        for (arg, expected) in [("oob", 103), ("null", 103), ("ovf", 101)] {
            let child = Command::new(&out).arg(arg).output().expect("run loop_ver native trap");
            assert_eq!(
                child.status.code(),
                Some(expected),
                "loop_ver {arg} trapped with unexpected status {:?}",
                child.status.code()
            );
        }
        let _ = std::fs::remove_file(&out);
    }
}

#[test]
fn sroa_enum_rets_skips_funcref_stored_in_columns_or_table() {
    let mut m = Module::new("sroa_container_escape");
    let eid = m.add_enum(slime_mir::EnumDef {
        id: slime_mir::EnumId(0),
        name: "Flag".into(),
        variants: vec![
            slime_mir::VariantDef { name: "A".into(), payload: vec![], span: sp() },
            slime_mir::VariantDef { name: "B".into(), payload: vec![Type::I64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    let sig_id = slime_mir::FuncSigId(m.func_sigs.len() as u32);
    m.func_sigs.push(slime_mir::FuncSig {
        params: vec![],
        ret: Type::Enum(eid),
    });
    let fn_ty = Type::Func(sig_id);
    let tbl_etid = m.add_table_type("TblFn", fn_ty.clone());
    let tbl_id = m.add_table("tbl_fn", tbl_etid);
    let col_etid = m.add_table_type("ColFn", fn_ty);

    let make_cb = |m: &mut Module, name: &str| {
        let mut f = Function::new(name, Type::Enum(eid), sp());
        f.is_pub = false;
        let ret = f.add_local("r", Type::Enum(eid), false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign {
            place: Place::local(ret),
            rvalue: Rvalue::Aggregate {
                kind: slime_mir::AggregateKind::Enum { enum_id: eid, variant: 0 },
                operands: vec![],
            },
            span: sp(),
        });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(ret), span: sp() });
        m.add_function(f)
    };
    let cb_col = make_cb(&mut m, "cb_in_columns");
    let cb_tbl = make_cb(&mut m, "cb_in_table");
    let cb_plain = make_cb(&mut m, "cb_plain_internal");

    let mut main_f = Function::new("entry_fn", Type::Unit, sp());
    main_f.is_pub = true;
    let cols = main_f.add_local("cols", Type::Columns(col_etid), true, sp());
    let tbl = main_f.add_local("tbl", Type::Table(tbl_etid), true, sp());
    let h = main_f.add_local("h", Type::Handle(tbl_id), false, sp());
    let plain_res = main_f.add_local("plain_res", Type::Enum(eid), false, sp());
    let b0 = main_f.add_block();
    let b1 = main_f.add_block();
    main_f.block_mut(b0).push(Statement::Assign {
        place: Place::local(cols),
        rvalue: Rvalue::ColumnsNew { elem_type: col_etid, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    main_f.block_mut(b0).push(Statement::ColumnsPush {
        columns: Place::local(cols),
        value: Operand::FuncRef(cb_col),
        span: sp(),
    });
    main_f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(4)) },
        span: sp(),
    });
    main_f.block_mut(b0).push(Statement::Assign {
        place: Place::local(h),
        rvalue: Rvalue::TableInsert { table: Place::local(tbl), value: Operand::FuncRef(cb_tbl) },
        span: sp(),
    });
    main_f.block_mut(b0).push(Statement::TableSet {
        table: Place::local(tbl),
        handle: Operand::copy_local(h),
        value: Operand::FuncRef(cb_tbl),
        span: sp(),
    });
    main_f.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(cb_plain),
        args: vec![],
        dst: Some(Place::local(plain_res)),
        next: b1,
        span: sp(),
    });
    main_f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m.add_function(main_f);

    let ir = emit_module(&m, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() })
        .expect("emit sroa_container_escape")
        .llvm_ir;
    assert!(ir.contains(&format!("define internal %enum.E{} @cb_in_columns()", eid.0)), "{ir}");
    assert!(ir.contains(&format!("define internal %enum.E{} @cb_in_table()", eid.0)), "{ir}");
    assert!(ir.contains("define internal { i32, i64 } @cb_plain_internal()"), "{ir}");
}

#[test]
fn table_vec_fields_flatten_to_scalar_columns_with_matching_attrs() {
    let mut m = Module::new("tbl_vec_flat");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Particle".into(),
        fields: vec![
            FieldDef { name: "pos".into(), ty: Type::Vec2, default_value: None, span: sp() },
            FieldDef { name: "vel".into(), ty: Type::Vec2, default_value: None, span: sp() },
            FieldDef { name: "life".into(), ty: Type::F32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let etid = m.add_table_type("Particle", Type::Struct(sid));
    let tid = m.add_table("particles", etid);
    let mut f = Function::new("make_particles", Type::Unit, sp());
    f.is_pub = true;
    let tbl = f.add_local("tbl", Type::Table(etid), false, sp());
    let b0 = f.add_block();
    f.block_mut(b0).push(Statement::Assign {
        place: Place::local(tbl),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: Operand::Const(ConstValue::U32(8)) },
        span: sp(),
    });
    f.block_mut(b0).push(Statement::Drop { place: Place::local(tbl), span: sp() });
    f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    m.add_function(f);

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        target_cpu: slime_llvm::TargetCpu::Native,
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit tbl_vec_flat").llvm_ir;
    assert!(ir.contains("call ptr @__slime_alloc(i64 40)"), "expected 5 ptr slots:\n{ir}");
    assert!(ir.contains("!\"slime_tbl_col_4\""), "expected 5 disjoint TBAA tags:\n{ir}");
    assert!(ir.contains("store float %fv0"), "expected flattened scalar f32 store:\n{ir}");
    assert!(ir.contains("call void @__slime_tbl_drop(ptr %l0, i32 5)"), "expected 5-column drop:\n{ir}");
    for line in ir.lines().filter(|l| l.starts_with("define internal ")) {
        assert!(line.contains(" #0 {"), "internal helper missing #0 attr: {line}");
    }
}

#[test]
fn outlined_slow_loop_emits_cold_noinline_and_exit_bound_assume() {
    use slime_mir::BinOp;

    let mut m = Module::new("slow_lp_outline");
    let slice_ty = Type::Slice { elem: Box::new(Type::I32), mutable: false };
    let mut f = Function::new("find_pos", Type::U64, sp());
    f.is_pub = true;
    let vals = f.add_param("vals", slice_ty, false, sp());
    let start = f.add_param("start", Type::U64, false, sp());
    let end = f.add_param("end", Type::U64, false, sp());
    let i = f.add_local("i", Type::U64, true, sp());
    let idx_copy = f.add_local("idx_copy", Type::U64, false, sp());
    let cond = f.add_local("cond", Type::Bool, false, sp());
    let is_hit = f.add_local("is_hit", Type::Bool, false, sp());
    let next_i = f.add_local("next_i", Type::U64, false, sp());
    let ret_val = f.add_local("ret_val", Type::U64, false, sp());

    let b_entry = f.add_block();
    let b_hdr = f.add_block();
    let b_body = f.add_block();
    let b_chk = f.add_block();
    let b_hit = f.add_block();
    let b_cont = f.add_block();
    let b_exit = f.add_block();
    f.block_mut(b_entry).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(start)), span: sp() });
    f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));
    f.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(end) },
        span: sp(),
    });
    f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });
    f.block_mut(b_body).push(Statement::Assign { place: Place::local(idx_copy), rvalue: Rvalue::Use(Operand::copy_local(i)), span: sp() });
    f.block_mut(b_body).push(Statement::Assign {
        place: Place::local(is_hit),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::Copy(Place { local: vals, projections: vec![slime_mir::Projection::Index(idx_copy)] }),
            rhs: Operand::Const(ConstValue::I32(7)),
        },
        span: sp(),
    });
    f.block_mut(b_body).set_term(Terminator::Goto(b_chk));
    f.block_mut(b_chk).set_term(Terminator::Branch { cond: Operand::copy_local(is_hit), then_block: b_hit, else_block: b_cont, span: sp() });
    f.block_mut(b_hit).push(Statement::Assign {
        place: Place::local(ret_val),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(idx_copy), rhs: Operand::Const(ConstValue::U64(1)) },
        span: sp(),
    });
    f.block_mut(b_hit).set_term(Terminator::Return { value: Operand::copy_local(ret_val), span: sp() });
    f.block_mut(b_cont).push(Statement::Assign {
        place: Place::local(next_i),
        rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) },
        span: sp(),
    });
    f.block_mut(b_cont).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(next_i)), span: sp() });
    f.block_mut(b_cont).set_term(Terminator::Goto(b_hdr));
    f.block_mut(b_exit).set_term(Terminator::Return { value: Operand::Const(ConstValue::U64(0)), span: sp() });
    m.add_function(f);

    let ir = emit_module(&m, &CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() })
        .expect("emit slow_lp_outline")
        .llvm_ir;
    assert!(ir.contains("@__slime_slow_lp_0_"), "expected outlined slow loop:\n{ir}");
    assert!(ir.contains("cold noinline nounwind #0 {"), "expected cold noinline attr:\n{ir}");
    assert!(ir.contains("call void @llvm.assume(i1 "), "expected bounded-exit llvm.assume:\n{ir}");
}

#[test]
fn outlined_slow_loop_preserves_struct_and_array_projection_writes() {
    use slime_mir::{BinOp, Projection};

    let mut m = Module::new("slow_lp_proj_writes");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Acc".into(),
        fields: vec![
            FieldDef { name: "sum".into(), ty: Type::I32, default_value: None, span: sp() },
            FieldDef { name: "count".into(), ty: Type::I32, default_value: None, span: sp() },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let slice_ty = Type::Slice { elem: Box::new(Type::I32), mutable: false };

    let build_sum_fn = |m: &mut Module, name: &str, use_array: bool| {
        let mut f = Function::new(name, Type::I32, sp());
        f.is_pub = true;
        let xs = f.add_param("xs", slice_ty.clone(), false, sp());
        let limit = f.add_param("limit", Type::U64, false, sp());
        let i = f.add_local("i", Type::U64, true, sp());
        let idx0 = f.add_local("idx0", Type::U64, false, sp());
        let idx1 = f.add_local("idx1", Type::U64, false, sp());
        let acc = f.add_local(
            "acc",
            if use_array { Type::Array(Box::new(Type::I32), 2) } else { Type::Struct(sid) },
            true,
            sp(),
        );
        let cond = f.add_local("cond", Type::Bool, false, sp());
        let v = f.add_local("v", Type::I32, false, sp());
        let is_z = f.add_local("is_z", Type::Bool, false, sp());
        let cur_s = f.add_local("cur_s", Type::I32, false, sp());
        let new_s = f.add_local("new_s", Type::I32, false, sp());
        let cur_c = f.add_local("cur_c", Type::I32, false, sp());
        let new_c = f.add_local("new_c", Type::I32, false, sp());
        let next_i = f.add_local("next_i", Type::U64, false, sp());
        let ret = f.add_local("ret", Type::I32, false, sp());

        let p0 = if use_array {
            Place { local: acc, projections: vec![Projection::Index(idx0)] }
        } else {
            Place { local: acc, projections: vec![Projection::Field(0)] }
        };
        let p1 = if use_array {
            Place { local: acc, projections: vec![Projection::Index(idx1)] }
        } else {
            Place { local: acc, projections: vec![Projection::Field(1)] }
        };

        let b_entry = f.add_block();
        let b_hdr = f.add_block();
        let b_body = f.add_block();
        let b_upd = f.add_block();
        let b_exit = f.add_block();

        f.block_mut(b_entry).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b_entry).push(Statement::Assign { place: Place::local(idx0), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b_entry).push(Statement::Assign { place: Place::local(idx1), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(1))), span: sp() });
        f.block_mut(b_entry).push(Statement::Assign {
            place: Place::local(acc),
            rvalue: Rvalue::Aggregate {
                kind: if use_array { slime_mir::AggregateKind::Array(Type::I32) } else { slime_mir::AggregateKind::Struct(sid) },
                operands: vec![Operand::Const(ConstValue::I32(0)), Operand::Const(ConstValue::I32(0))],
            },
            span: sp(),
        });
        f.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

        f.block_mut(b_hdr).push(Statement::Assign {
            place: Place::local(cond),
            rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(limit) },
            span: sp(),
        });
        f.block_mut(b_hdr).set_term(Terminator::Branch { cond: Operand::copy_local(cond), then_block: b_body, else_block: b_exit, span: sp() });

        f.block_mut(b_body).push(Statement::Assign {
            place: Place::local(v),
            rvalue: Rvalue::Use(Operand::Copy(Place { local: xs, projections: vec![Projection::Index(i)] })),
            span: sp(),
        });
        f.block_mut(b_body).push(Statement::Assign {
            place: Place::local(is_z),
            rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(v), rhs: Operand::Const(ConstValue::I32(0)) },
            span: sp(),
        });
        f.block_mut(b_body).set_term(Terminator::Branch { cond: Operand::copy_local(is_z), then_block: b_exit, else_block: b_upd, span: sp() });

        f.block_mut(b_upd).push(Statement::Assign { place: Place::local(cur_s), rvalue: Rvalue::Use(Operand::Copy(p0.clone())), span: sp() });
        f.block_mut(b_upd).push(Statement::Assign {
            place: Place::local(new_s),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur_s), rhs: Operand::copy_local(v) },
            span: sp(),
        });
        f.block_mut(b_upd).push(Statement::Assign { place: p0.clone(), rvalue: Rvalue::Use(Operand::copy_local(new_s)), span: sp() });
        f.block_mut(b_upd).push(Statement::Assign { place: Place::local(cur_c), rvalue: Rvalue::Use(Operand::Copy(p1.clone())), span: sp() });
        f.block_mut(b_upd).push(Statement::Assign {
            place: Place::local(new_c),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(cur_c), rhs: Operand::Const(ConstValue::I32(1)) },
            span: sp(),
        });
        f.block_mut(b_upd).push(Statement::Assign { place: p1.clone(), rvalue: Rvalue::Use(Operand::copy_local(new_c)), span: sp() });
        f.block_mut(b_upd).push(Statement::Assign {
            place: Place::local(next_i),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U64(1)) },
            span: sp(),
        });
        f.block_mut(b_upd).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(next_i)), span: sp() });
        f.block_mut(b_upd).set_term(Terminator::Goto(b_hdr));

        f.block_mut(b_exit).push(Statement::Assign {
            place: Place::local(ret),
            rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::Copy(p0), rhs: Operand::Copy(p1) },
            span: sp(),
        });
        f.block_mut(b_exit).set_term(Terminator::Return { value: Operand::copy_local(ret), span: sp() });
        m.add_function(f);
    };

    build_sum_fn(&mut m, "sum_until_zero_struct", false);
    build_sum_fn(&mut m, "sum_until_zero_arr", true);

    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&m, &opts).expect("emit slow_lp_proj_writes").llvm_ir;
    assert!(ir.contains("@__slime_slow_lp_0_"), "expected struct slow loop outline:\n{ir}");
    assert!(ir.contains("@__slime_slow_lp_1_"), "expected array slow loop outline:\n{ir}");

    let out = temp_out("slow_lp_proj_writes");
    let main_c = r#"#include <stdint.h>
typedef struct { const int32_t *ptr; uint64_t len; } Slice;
#if defined(_WIN32)
extern int32_t sum_until_zero_struct(const int32_t *ptr, uint64_t len, uint64_t limit);
extern int32_t sum_until_zero_arr(const int32_t *ptr, uint64_t len, uint64_t limit);
#define sum_until_zero_struct(xs, limit) sum_until_zero_struct((xs).ptr, (xs).len, (limit))
#define sum_until_zero_arr(xs, limit) sum_until_zero_arr((xs).ptr, (xs).len, (limit))
#else
extern int32_t sum_until_zero_struct(Slice xs, uint64_t limit);
extern int32_t sum_until_zero_arr(Slice xs, uint64_t limit);
#endif
int main(void) {
    static const int32_t data[4] = { 10, 20, 0, 40 };
    Slice s = { data, 4 };
    if (sum_until_zero_struct(s, 4) != 32) return 1;
    if (sum_until_zero_struct(s, 99) != 32) return 2;
    if (sum_until_zero_arr(s, 4) != 32) return 3;
    if (sum_until_zero_arr(s, 99) != 32) return 4;
    return 0;
}
"#;
    compile_native(&ir, &out, &opts, Some(main_c)).expect("compile slow_lp_proj_writes");
    let run = Command::new(&out).output().expect("run slow_lp_proj_writes");
    let _ = std::fs::remove_file(&out);
    assert!(run.status.success(), "slow_lp_proj_writes failed: {:?}", run.status);
}
