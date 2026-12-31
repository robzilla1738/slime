//! Aliased aggregate sources must all be read before the destination changes.
use slime_llvm::{emit_module, CodegenOptions, OptLevel, TrapMode};
use slime_mir::{
    AggregateKind, ConstValue, FieldDef, Function, Module, Operand, Place, Rvalue, Span, Statement,
    StructDef, StructId, Terminator, Type,
};

fn emit(target: &str, trap_mode: TrapMode, padded: bool, owned: bool) -> String {
    let mut m = Module::new("rebuild");
    let span = Span::synthetic();
    let fields = (0..10)
        .map(|i| FieldDef {
            name: format!("f{i}"),
            ty: if padded && i == 9 {
                Type::I32
            } else {
                Type::I64
            },
            default_value: None,
            span,
        })
        .collect();
    let id = m.add_struct(StructDef {
        id: StructId(0),
        name: "Row".into(),
        fields,
        is_copy: !owned,
        is_world: false,
        span,
    });
    let ty = Type::Struct(id);
    if owned {
        let mut drop_fn = Function::new("row_drop", Type::Unit, span);
        drop_fn.add_param(
            "self",
            Type::Ref {
                mutable: true,
                inner: Box::new(ty.clone()),
            },
            true,
            span,
        );
        let bb = drop_fn.add_block();
        drop_fn.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let drop_id = m.add_function(drop_fn);
        m.user_drops.struct_drops.insert(id, drop_id);
        assert!(m.type_needs_drop(&ty));
    }
    let mut f = Function::new("rebuild", ty.clone(), span);
    f.is_pub = true;
    let row = f.add_local("row", ty, true, span);
    // A live stack limit is restored even on a memory-to-memory return.
    f.add_local(
        "scratch",
        Type::Array(Box::new(Type::I64), 1024),
        true,
        span,
    );
    let block = f.add_block();
    let init = (0..10)
        .map(|i| {
            Operand::Const(if padded && i == 9 {
                ConstValue::I32(55)
            } else {
                ConstValue::I64(i + 1)
            })
        })
        .collect();
    let swap = (0..10)
        .map(|i| Operand::Copy(Place::local(row).field(if i < 9 { 8 - i } else { 9 })))
        .collect();
    for operands in std::iter::once(init).chain((!owned).then_some(swap)) {
        f.block_mut(block).push(Statement::Assign {
            place: Place::local(row),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(id),
                operands,
            },
            span,
        });
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::move_local(row),
        span,
    });
    m.add_function(f);
    let opts = CodegenOptions {
        native_triple: target.into(),
        trap_mode,
        tree_shake: false,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&m, &opts).expect("emit").llvm_ir;
    ir.split_once("@rebuild(")
        .expect("function")
        .1
        .split_once("\n}")
        .expect("end")
        .0
        .to_owned()
}

#[test]
fn projected_rhs_is_snapshotted_before_return_and_restores_limits() {
    for mode in [
        TrapMode::TrapCode,
        TrapMode::TrapSite,
        TrapMode::Unreachable,
    ] {
        let body = emit("x86_64-pc-windows-msvc", mode, false, false);
        assert_eq!(body.matches("insertvalue %struct.S0").count(), 10, "{body}");
        let last_field = body
            .rfind("insertvalue %struct.S0")
            .expect("last projection");
        let store = body.find("store %struct.S0 ").expect("whole row write");
        let returned = body
            .find("call void @llvm.memmove.p0.p0.i64(ptr %__sret")
            .expect("return copy");
        let restored = body
            .find("store i64 %__slime_saved_stack,")
            .expect("stack restoration");
        let ret = body.rfind("ret void").expect("return");
        assert!(
            last_field < store && store < returned && returned < restored && restored < ret,
            "{body}"
        );
    }
}

#[test]
fn padded_and_sysv_layouts_use_the_original_constructor() {
    for (target, padded) in [
        ("x86_64-pc-windows-msvc", true),
        ("x86_64-unknown-linux-gnu", false),
    ] {
        let body = emit(target, TrapMode::TrapCode, padded, false);
        assert_eq!(body.matches("insertvalue %struct.S0").count(), 20, "{body}");
        assert!(
            !body.contains("call void @llvm.memmove.p0.p0.i64(ptr %__sret"),
            "{body}"
        );
    }
}

#[test]
fn moving_an_owned_numeric_record_clears_the_source_on_return() {
    let body = emit("x86_64-pc-windows-msvc", TrapMode::TrapCode, false, true);
    let source = body
        .find("load %struct.S0,")
        .expect("load moved record before clearing its source");
    let cleared = body
        .rfind("store %struct.S0 zeroinitializer,")
        .expect("clear moved source");
    let dest = body.rfind("store %struct.S0 ").expect("write return slot");
    assert!(source < cleared && cleared < dest, "{body}");
}
