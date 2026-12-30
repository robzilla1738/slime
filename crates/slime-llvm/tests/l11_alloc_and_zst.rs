//! Proof-first tests for L11: explicit allocation, zero-sized layouts, atomic
//! two-phase growth, and freestanding no-heap symbol hygiene in `slime-llvm`.

use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{
    AggregateKind, BinOp, BufferLayout, ConstValue, FieldDef, Function, Module, Operand, Place,
    Rvalue, Span, Statement, StructDef, StructId, Terminator, Type,
};
use std::process::Command;

fn pure_no_heap_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("no_heap");
    let mut f = Function::new("add_mul", Type::I32, sp);
    f.is_pub = true;
    f.is_no_alloc = true;
    let a = f.add_param("a", Type::I32, false, sp);
    let b = f.add_param("b", Type::I32, false, sp);
    let tmp = f.add_local("tmp", Type::I32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(tmp),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::CheckedAdd,
            lhs: Operand::copy_local(a),
            rhs: Operand::copy_local(b),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(tmp),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn zst_alloc_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("zst_alloc");
    let empty_sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Empty".into(),
        fields: vec![],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let mut f = Function::new("alloc_empty", Type::Unit, sp);
    f.is_pub = true;
    let p = f.add_local(
        "p",
        Type::Ref {
            mutable: false,
            inner: Box::new(Type::Struct(empty_sid)),
        },
        false,
        sp,
    );
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p),
        rvalue: Rvalue::Alloc {
            ty: Type::Struct(empty_sid),
            count: Operand::Const(ConstValue::U32(16)),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn zst_containers_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("zst_containers");
    let buf_etid = m.add_table_type("BufUnit", Type::Unit);
    m.table_types[buf_etid.index()].buffer = Some(BufferLayout { narrow_bits: None });
    let buf_tid = m.add_table("buf_unit", buf_etid);
    let col_etid = m.add_table_type("ColUnit", Type::Unit);
    let tbl_tid = m.add_table("tbl_unit", col_etid);

    let mut f = Function::new("use_zst_containers", Type::U32, sp);
    f.is_pub = true;
    let b_loc = f.add_local("b", Type::Table(buf_etid), false, sp);
    let c_loc = f.add_local("c", Type::Columns(col_etid), false, sp);
    let t_loc = f.add_local("t", Type::Table(col_etid), false, sp);
    let len_loc = f.add_local("len", Type::U32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(b_loc),
        rvalue: Rvalue::TableNew {
            table_id: buf_tid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c_loc),
        rvalue: Rvalue::ColumnsNew {
            elem_type: col_etid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t_loc),
        rvalue: Rvalue::TableNew {
            table_id: tbl_tid,
            capacity: Operand::Const(ConstValue::U32(8)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(len_loc),
        rvalue: Rvalue::TableLen {
            table: Place::local(b_loc),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(len_loc),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn pair_containers_module() -> Module {
    let sp = Span::default();
    let mut m = Module::new("pair_grow");
    let sid = m.add_struct(StructDef {
        id: StructId(0),
        name: "Pair".into(),
        fields: vec![
            FieldDef {
                name: "a".into(),
                ty: Type::I32,
                default_value: None,
                span: sp,
            },
            FieldDef {
                name: "b".into(),
                ty: Type::I32,
                default_value: None,
                span: sp,
            },
        ],
        is_copy: true,
        is_world: false,
        span: sp,
    });
    let etid = m.add_table_type("Pair", Type::Struct(sid));
    let tid = m.add_table("pairs", etid);

    let mut f = Function::new("grow_both", Type::U32, sp);
    f.is_pub = true;
    let c_loc = f.add_local("c", Type::Columns(etid), true, sp);
    let t_loc = f.add_local("t", Type::Table(etid), true, sp);
    let p_loc = f.add_local("p", Type::Struct(sid), false, sp);
    let h_loc = f.add_local("h", Type::Handle(tid), false, sp);
    let l_loc = f.add_local("l", Type::U32, false, sp);
    let bb = f.add_block();
    f.entry_block = bb;
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(c_loc),
        rvalue: Rvalue::ColumnsNew {
            elem_type: etid,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(p_loc),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![
                Operand::Const(ConstValue::I32(11)),
                Operand::Const(ConstValue::I32(22)),
            ],
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::ColumnsPush {
        columns: Place::local(c_loc),
        value: Operand::copy_local(p_loc),
        span: sp,
    });
    f.block_mut(bb).push(Statement::ColumnsReserve {
        columns: Place::local(c_loc),
        additional: Operand::Const(ConstValue::U32(16)),
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(t_loc),
        rvalue: Rvalue::TableNew {
            table_id: tid,
            capacity: Operand::Const(ConstValue::U32(2)),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(h_loc),
        rvalue: Rvalue::TableInsert {
            table: Place::local(t_loc),
            value: Operand::copy_local(p_loc),
        },
        span: sp,
    });
    f.block_mut(bb).push(Statement::TableReserve {
        table: Place::local(t_loc),
        additional: Operand::Const(ConstValue::U32(16)),
        span: sp,
    });
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(l_loc),
        rvalue: Rvalue::ColumnsLen {
            columns: Place::local(c_loc),
        },
        span: sp,
    });
    f.block_mut(bb).set_term(Terminator::Return {
        value: Operand::copy_local(l_loc),
        span: sp,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    m
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let sig = format!("@{name}(");
    let start = ir.find(&sig).unwrap_or_else(|| panic!("missing {sig} in IR:\n{ir}"));
    let rest = &ir[start..];
    let end = rest.find("\n}").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn control_freestanding_no_heap_caller_pulls_zero_allocator_symbols() {
    let m = pure_no_heap_module();
    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O2,
            trap_mode: TrapMode::Unreachable,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit no_heap");
        assert!(!emitted.uses_allocator, "{target:?} must not mark uses_allocator");
        for forbidden in ["@__slime_alloc", "@__slime_free", "@__slime_try_alloc", "@malloc", "@free"] {
            assert!(
                !emitted.llvm_ir.contains(forbidden),
                "{target:?} no-heap IR must not contain {forbidden}:\n{}",
                emitted.llvm_ir
            );
        }
        if target == Target::Native {
            let dir = std::env::temp_dir().join(format!("slime-l11-noheap-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            let ll = dir.join("no_heap.ll");
            let obj = dir.join("no_heap.o");
            std::fs::write(&ll, &emitted.llvm_ir).expect("write ll");
            let status = Command::new("clang")
                .args(["-c", "-O2", "-ffreestanding", "-x", "ir"])
                .arg(&ll)
                .arg("-o")
                .arg(&obj)
                .status()
                .expect("clang compile .ll");
            assert!(status.success(), "clang failed");
            let nm = Command::new("nm").args(["-u"]).arg(&obj).output().expect("nm");
            let undef = String::from_utf8_lossy(&nm.stdout);
            for sym in ["malloc", "calloc", "realloc", "free", "slime_alloc", "__slime_alloc"] {
                assert!(!undef.contains(sym), "unexpected undefined symbol {sym} in:\n{undef}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[test]
fn l11_zst_alloc_does_not_call_heap_or_inflate_bytes() {
    let m = zst_alloc_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit zst_alloc");
    let body = fn_body(&emitted.llvm_ir, "alloc_empty");
    assert!(
        !body.contains("call ptr @__slime_alloc"),
        "ZST Rvalue::Alloc must not allocate on the heap:\n{body}"
    );
    assert!(
        !body.contains("mul.with.overflow.i64(i64") || !body.contains(", i64 1)"),
        "ZST Rvalue::Alloc must not inflate element size to 1 byte:\n{body}"
    );
}

#[test]
fn l11_zst_containers_do_not_allocate_element_data_buffers() {
    let m = zst_containers_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit zst_containers");
    let buf_new = fn_body(&emitted.llvm_ir, "__slime_tbl0_new");
    assert!(
        !buf_new.contains("@__slime_alloc("),
        "ZST buffer new must not call __slime_alloc:\n{buf_new}"
    );
    let col_new = fn_body(&emitted.llvm_ir, "__slime_col1_new");
    assert!(
        !col_new.contains("@__slime_alloc("),
        "ZST columns new must not call __slime_alloc:\n{col_new}"
    );
}

#[test]
fn l11_container_growth_allocates_all_buffers_before_freeing_or_mutating() {
    let m = pair_containers_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit pair_grow");

    for helper in ["__slime_col0_reserve", "__slime_tbl0_grow", "__slime_tbl0_grow_slots"] {
        let body = fn_body(&emitted.llvm_ir, helper);
        let section = body.find("realloc_cols:").map_or(body, |i| &body[i..]);
        let last_alloc = section
            .rfind("call ptr @__slime_alloc")
            .or_else(|| section.rfind("call ptr @__slime_try_alloc"));
        let first_free = section.find("call void @__slime_free");
        if let (Some(la), Some(ff)) = (last_alloc, first_free) {
            assert!(
                la < ff,
                "{helper} frees old storage before all replacement allocations finish:\n{section}"
            );
        }
    }
}

#[test]
fn l11_executed_fault_injection_preserves_values_on_llvm_try_reserve() {
    let m = pair_containers_module();
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit pair_grow");
    let mut patched_ir = emitted
        .llvm_ir
        .replace("declare ptr @malloc(i64)", "declare ptr @l11_malloc(i64)")
        .replace("call ptr @malloc(", "call ptr @l11_malloc(")
        .replace("declare void @free(ptr)", "declare void @l11_free(ptr)")
        .replace("call void @free(", "call void @l11_free(");
    patched_ir.push_str(
        r#"
define void @l11_col_new(ptr %out, i32 %cap) nounwind {
  %c = call %slime.Columns @__slime_col0_new(i32 %cap)
  store %slime.Columns %c, ptr %out
  ret void
}
define void @l11_col_push(ptr %c, i32 %a, i32 %b) nounwind {
  %p0 = insertvalue %struct.S0 undef, i32 %a, 0
  %p1 = insertvalue %struct.S0 %p0, i32 %b, 1
  call void @__slime_col0_push(ptr %c, %struct.S0 %p1)
  ret void
}
define i32 @l11_col_read_a(ptr %c, i32 %idx) nounwind {
  %p = call %struct.S0 @__slime_col0_read_at(ptr %c, i32 %idx)
  %a = extractvalue %struct.S0 %p, 0
  ret i32 %a
}
define i32 @l11_col_read_b(ptr %c, i32 %idx) nounwind {
  %p = call %struct.S0 @__slime_col0_read_at(ptr %c, i32 %idx)
  %b = extractvalue %struct.S0 %p, 1
  ret i32 %b
}
define i8 @l11_col_try_reserve(ptr %c, i32 %add) nounwind {
  %ok = call i1 @__slime_col0_try_reserve(ptr %c, i32 %add)
  %r = zext i1 %ok to i8
  ret i8 %r
}
define void @l11_col_drop(ptr %c) nounwind {
  call void @__slime_col_drop(ptr %c, i32 2)
  ret void
}
define void @l11_tbl_new(ptr %out, i32 %tid, i32 %cap) nounwind {
  %t = call %slime.Table @__slime_tbl0_new(i32 %tid, i32 %cap)
  store %slime.Table %t, ptr %out
  ret void
}
define void @l11_tbl_insert(ptr %t, i32 %a, i32 %b) nounwind {
  %p0 = insertvalue %struct.S0 undef, i32 %a, 0
  %p1 = insertvalue %struct.S0 %p0, i32 %b, 1
  %h = call %slime.Handle @__slime_tbl0_insert(ptr %t, %struct.S0 %p1)
  ret void
}
define i32 @l11_tbl_read_a(ptr %t, i32 %idx) nounwind {
  %p = call %struct.S0 @__slime_tbl0_read_at(ptr %t, i32 %idx)
  %a = extractvalue %struct.S0 %p, 0
  ret i32 %a
}
define i32 @l11_tbl_read_b(ptr %t, i32 %idx) nounwind {
  %p = call %struct.S0 @__slime_tbl0_read_at(ptr %t, i32 %idx)
  %b = extractvalue %struct.S0 %p, 1
  ret i32 %b
}
define i8 @l11_tbl_try_reserve(ptr %t, i32 %add) nounwind {
  %ok = call i1 @__slime_tbl0_try_reserve(ptr %t, i32 %add)
  %r = zext i1 %ok to i8
  ret i8 %r
}
define void @l11_tbl_drop(ptr %t) nounwind {
  call void @__slime_tbl_drop(ptr %t, i32 2)
  ret void
}
"#,
    );

    let harness_c = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct { void *cols; uint32_t len; uint32_t cap; } SlimeCols;
typedef struct {
    void *cols; uint32_t len; uint32_t cap; uint32_t tid;
    uint32_t slen; uint32_t scap; void *slots; void *d2s; void *fl;
    uint32_t head; uint32_t tail; uint32_t flen;
} SlimeTbl;

extern void l11_col_new(SlimeCols *out, uint32_t cap);
extern void l11_col_push(SlimeCols *c, int32_t a, int32_t b);
extern int32_t l11_col_read_a(SlimeCols *c, uint32_t idx);
extern int32_t l11_col_read_b(SlimeCols *c, uint32_t idx);
extern uint8_t l11_col_try_reserve(SlimeCols *c, uint32_t add);
extern void l11_col_drop(SlimeCols *c);

extern void l11_tbl_new(SlimeTbl *out, uint32_t tid, uint32_t cap);
extern void l11_tbl_insert(SlimeTbl *t, int32_t a, int32_t b);
extern int32_t l11_tbl_read_a(SlimeTbl *t, uint32_t idx);
extern int32_t l11_tbl_read_b(SlimeTbl *t, uint32_t idx);
extern uint8_t l11_tbl_try_reserve(SlimeTbl *t, uint32_t add);
extern void l11_tbl_drop(SlimeTbl *t);

static int g_seq = 0;
static int g_fail_at = 0;
static int g_live = 0;
static int g_failed = 0;

void *l11_malloc(uint64_t sz) {
    g_seq++;
    if (g_fail_at > 0 && g_seq == g_fail_at) {
        g_failed++;
        return NULL;
    }
    void *p = malloc((size_t)sz);
    if (p) g_live++;
    return p;
}

void l11_free(void *p) {
    if (!p) return;
    g_live--;
    free(p);
}

void __slime_trap(int32_t code) {
    fprintf(stderr, "unexpected trap %d\n", code);
    exit(100 + code);
}

int main(void) {
    for (int k = 1; k <= 2; k++) {
        g_seq = 0; g_fail_at = 0; g_live = 0; g_failed = 0;
        SlimeCols c;
        l11_col_new(&c, 2);
        l11_col_push(&c, 11, 22);
        int base_live = g_live;
        g_seq = 0; g_fail_at = k;
        uint8_t ok = l11_col_try_reserve(&c, 16);
        int32_t ga = l11_col_read_a(&c, 0);
        int32_t gb = l11_col_read_b(&c, 0);
        if (ok != 0 || g_failed != 1 || c.len != 1 || c.cap != 2 || ga != 11 || gb != 22 || g_live != base_live) {
            fprintf(stderr, "FAIL col k=%d ok=%u failed=%d len=%u cap=%u pair=(%d,%d) live=%d base=%d\n",
                    k, ok, g_failed, c.len, c.cap, ga, gb, g_live, base_live);
            return 1;
        }
        g_fail_at = 0;
        if (l11_col_try_reserve(&c, 16) != 1 || c.cap < 17) return 2;
        if (l11_col_read_a(&c, 0) != 11 || l11_col_read_b(&c, 0) != 22) return 3;
        l11_col_drop(&c);
        if (g_live != 0) return 4;
    }

    for (int k = 1; k <= 3; k++) {
        g_seq = 0; g_fail_at = 0; g_live = 0; g_failed = 0;
        SlimeTbl t;
        l11_tbl_new(&t, 7, 2);
        l11_tbl_insert(&t, 33, 44);
        int base_live = g_live;
        g_seq = 0; g_fail_at = k;
        uint8_t ok = l11_tbl_try_reserve(&t, 16);
        int32_t ga = l11_tbl_read_a(&t, 0);
        int32_t gb = l11_tbl_read_b(&t, 0);
        if (ok != 0 || g_failed != 1 || t.len != 1 || t.cap != 2 || ga != 33 || gb != 44 || g_live != base_live) {
            fprintf(stderr, "FAIL tbl k=%d ok=%u failed=%d len=%u cap=%u pair=(%d,%d) live=%d base=%d\n",
                    k, ok, g_failed, t.len, t.cap, ga, gb, g_live, base_live);
            return 5;
        }
        g_fail_at = 0;
        if (l11_tbl_try_reserve(&t, 16) != 1 || t.cap < 17) return 6;
        if (l11_tbl_read_a(&t, 0) != 33 || l11_tbl_read_b(&t, 0) != 44) return 7;
        l11_tbl_drop(&t);
        if (g_live != 0) return 8;
    }

    printf("PASS: LLVM executed fault injection on columns (2 pts) and table (3 pts)\n");
    return 0;
}
"#;
    let dir = std::env::temp_dir().join(format!("slime-l11-fault-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let ll = dir.join("pair.ll");
    let cc = dir.join("harness.c");
    let bin = dir.join("harness");
    std::fs::write(&ll, patched_ir).expect("write patched ir");
    std::fs::write(&cc, harness_c).expect("write harness c");
    let compile = Command::new("clang")
        .args(["-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=all", "-Wno-override-module"])
        .arg(&ll)
        .arg(&cc)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("clang compile fault harness");
    assert!(
        compile.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&bin).output().expect("run fault harness");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "fault harness failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn l11_wasm32_try_alloc_reuses_free_list() {
    let m = pair_containers_module();
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit wasm32 pair_grow");
    let body = fn_body(&emitted.llvm_ir, "__slime_try_alloc");
    assert!(
        body.contains("@__slime_free_head"),
        "wasm32 @__slime_try_alloc must reuse @__slime_free_head:\n{body}"
    );
    assert!(
        body.contains("@__slime_try_alloc_aligned"),
        "wasm32 @__slime_try_alloc must fall back to @__slime_try_alloc_aligned:\n{body}"
    );
    assert!(
        !body.contains("@__slime_trap"),
        "wasm32 @__slime_try_alloc must not trap:\n{body}"
    );
}
