//! Large records should stay in storage through construction, call and return.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel};
use slime_mir::{
    AggregateKind, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};

fn record_program(padded: bool, self_update: bool) -> Module {
    let span = Span::new(0, 0, 1);
    let mut m = Module::new("record");
    let data = Type::Array(Box::new(Type::U32), 128);
    let last = if padded {
        ConstValue::U64(9)
    } else {
        ConstValue::U32(9)
    };
    let id = m.add_struct(StructDef {
        id: StructId(0),
        name: "State".into(),
        fields: [Type::U32, data.clone(), last.ty()]
            .into_iter()
            .enumerate()
            .map(|(i, ty)| FieldDef {
                name: format!("f{i}"),
                ty,
                default_value: None,
                span,
            })
            .collect(),
        is_copy: true,
        is_world: false,
        span,
    });
    let record = Type::Struct(id);
    let mut make = Function::new("make", record.clone(), span);
    let tag = make.add_param("tag", Type::U32, false, span);
    let buf = make.add_local("buf", data, false, span);
    let out = make.add_local("out", record.clone(), true, span);
    let b = make.add_block();
    let mut elements = vec![Operand::Const(ConstValue::U32(0)); 128];
    elements[127] = Operand::Const(ConstValue::U32(0xba5e));
    make.block_mut(b).push(Statement::Assign {
        place: Place::local(buf),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands: elements,
        },
        span,
    });
    let init = |operands| Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(id),
            operands,
        },
        span,
    };
    make.block_mut(b).push(init(vec![
        Operand::copy_local(tag),
        Operand::copy_local(buf),
        Operand::Const(last),
    ]));
    if self_update {
        make.block_mut(b).push(init(vec![
            Operand::Copy(Place::local(out).field(2)),
            Operand::Copy(Place::local(out).field(1)),
            Operand::Copy(Place::local(out).field(0)),
        ]));
    }
    make.block_mut(b).set_term(Terminator::Return {
        value: Operand::move_local(out),
        span,
    });
    let fid = m.add_function(make);
    let mut relay = Function::new("relay", record.clone(), span);
    relay.is_pub = true;
    let state = relay.add_local("state", record, false, span);
    let enter = relay.add_block();
    let done = relay.add_block();
    relay.block_mut(enter).set_term(Terminator::Call {
        callee: Operand::FuncRef(fid),
        args: vec![Operand::Const(ConstValue::U32(7))],
        dst: Some(Place::local(state)),
        next: done,
        span,
    });
    relay.block_mut(done).set_term(Terminator::Return {
        value: Operand::copy_local(state),
        span,
    });
    m.add_function(relay);
    m
}

fn win64_ir(m: &Module) -> String {
    emit_module(
        m,
        &CodegenOptions {
            native_triple: "x86_64-pc-windows-msvc".into(),
            ..Default::default()
        },
    )
    .expect("emit Win64 module")
    .llvm_ir
}

#[test]
fn nested_fixed_array_never_round_trips_through_whole_record_ssa() {
    let ir = win64_ir(&record_program(false, false));
    assert!(ir.contains("call void @make(ptr sret(%struct.S0) align 4"));
    assert!(ir.contains("define void @relay(ptr sret(%struct.S0) align 4"));
    assert!(!ir.contains("load %struct.S0,"));
    assert!(!ir.contains("load [128 x i32],"));
    assert!(!ir.contains("insertvalue %struct.S0"));
    assert!(ir.contains("call void @llvm.memcpy.p0.p0.i64"));
    assert!(ir.contains("call void @llvm.memmove.p0.p0.i64"));
}

#[test]
fn padded_layout_and_reads_of_the_destination_keep_value_semantics() {
    let padded = win64_ir(&record_program(true, false));
    assert!(padded.contains("sret(%struct.S0) align 8"));
    assert!(padded.contains("load %struct.S0,"));
    let swapped = win64_ir(&record_program(false, true));
    assert!(swapped.contains("insertvalue %struct.S0"));
    let mut narrow = record_program(false, false);
    narrow.narrow_fields.insert((StructId(0), 0), 8);
    let ir = win64_ir(&narrow);
    assert!(ir.contains("insertvalue %struct.S0"));
    assert!(ir.contains("load %struct.S0,"));
}

#[test]
fn live_c_caller_observes_entire_value_across_sret_and_self_update() {
    // Compile the Win64 lowering for this host. Each supported host returns
    // this large C record indirectly, even when the hidden register differs.
    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("win64_large_sret");
    std::fs::create_dir_all(&dir).expect("directory for live sret probe");
    for (padded, swap, last_ty, first, last) in [
        (false, false, "uint32_t", 7, 9),
        (false, true, "uint32_t", 9, 7),
        (true, false, "uint64_t", 7, 9),
    ] {
        let harness = format!(
            r#"
#include <stdint.h>
typedef struct {{ uint32_t first, data[128]; {last_ty} last; }} State;
extern State relay(void);
int main(void) {{
    State s = relay();
    if (s.first != {first} || s.last != {last}) return 1;
    for (unsigned i = 0; i < 127; ++i) if (s.data[i] != 0) return 2;
    return s.data[127] != 0xba5e ? 3 : 0;
}}
"#
        );
        let exe = dir.join(format!(
            "relay_{padded}_{swap}{}",
            std::env::consts::EXE_SUFFIX
        ));
        compile_native(
            &win64_ir(&record_program(padded, swap)),
            &exe,
            &opts,
            Some(&harness),
        )
        .expect("compile record probe");
        let status = std::process::Command::new(&exe)
            .status()
            .expect("run record probe");
        assert!(status.success(), "padded={padded} swap={swap} {status}");
    }
}
