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
    assert!(emitted.llvm_ir.contains("tbl_drop_chk_"));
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
    let build = Command::new("clang")
        .args(["-O2", "-fsanitize=address,undefined", "-fno-omit-frame-pointer"])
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
