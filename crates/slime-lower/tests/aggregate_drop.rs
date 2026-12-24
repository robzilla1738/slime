//! Count actual table destruction across nested array and enum ownership transfers.
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::*;
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

fn owners() -> Module {
    let mut m = Module::new("aggregate_drops");
    let span = Span::synthetic();
    let elem = m.add_table_type("items", Type::I32);
    let table = m.add_table("items", elem);
    let id = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Owner".into(),
        is_copy: false,
        span,
        variants: vec![
            VariantDef {
                name: "Plain".into(),
                payload: vec![Type::I64, Type::I64],
                span,
            },
            VariantDef {
                name: "Owned".into(),
                payload: vec![Type::I32, Type::Table(elem)],
                span,
            },
        ],
    });
    let mut f = Function::new("release_all", Type::I32, span);
    f.is_pub = true;
    let b = f.add_block();
    let mut entries = vec![];
    for i in 0..3 {
        let entry = f.add_local(format!("entry{i}"), Type::Enum(id), false, span);
        let (variant, operands) = if i == 1 {
            // A nonzero inactive payload must never be interpreted as a pointer.
            (
                0,
                vec![
                    Operand::Const(ConstValue::I64(1)),
                    Operand::Const(ConstValue::I64(3)),
                ],
            )
        } else {
            let items = f.add_local(format!("items{i}"), Type::Table(elem), true, span);
            f.block_mut(b).push(Statement::Assign {
                place: Place::local(items),
                span,
                rvalue: Rvalue::TableNew {
                    table_id: table,
                    capacity: Operand::Const(ConstValue::U32(4)),
                },
            });
            (
                1,
                vec![
                    Operand::Const(ConstValue::I32(i)),
                    Operand::move_local(items),
                ],
            )
        };
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(entry),
            span,
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Enum {
                    enum_id: id,
                    variant,
                },
                operands,
            },
        });
        entries.push(Operand::move_local(entry));
    }
    let array = f.add_local(
        "array",
        Type::Array(Box::new(Type::Enum(id)), 3),
        false,
        span,
    );
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(array),
        span,
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Enum(id)),
            operands: entries,
        },
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    let fid = m.add_function(f);
    m.entry_points.push(fid);
    verify_all(&mut m).expect("verify owners");
    m
}

#[test]
fn array_of_alternating_enum_payloads_drops_exactly_twice() {
    let m = owners();
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("release_all", vec![]), Ok(Value::I32(0)));
    assert_eq!(vm.drop_count, 2);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("release_all", vec![]).expect("run"),
        Value::I32(0)
    );
    assert_eq!(jit.drop_count(), 2);
    let dir = std::env::temp_dir().join(format!("slime-drop-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temporary directory");
    for (target, opt_level) in [
        (Target::Native, OptLevel::O0),
        (Target::Native, OptLevel::O3),
        (Target::Wasm32, OptLevel::O3),
    ] {
        let mut options = CodegenOptions {
            target,
            opt_level,
            ..Default::default()
        };
        let emitted = emit_module(&m, &options).expect("emit");
        // The WASM allocator is monotonic. Observe live column destruction in the
        // test module itself so free(null) and moved-from drops cannot count.
        let marker = "  call void @__slime_free(ptr %cols)";
        assert_eq!(emitted.llvm_ir.matches(marker).count(), 1);
        let mut ir = emitted.llvm_ir.replace(marker,&format!(
            "  %before = load i32, ptr @drops\n  %after = add i32 %before, 1\n  store i32 %after, ptr @drops\n{marker}"
        ));
        ir.push_str(
            r#"
@drops = internal global i32 0
define i32 @probe() {
  %unused = call i32 @release_all()
  %count = load i32, ptr @drops
  ret i32 %count
}
"#,
        );
        let result = if target == Target::Native {
            let c = "#include <stdio.h>\nextern int probe(void); int main(void){printf(\"%d\",probe());}";
            let artifact =
                compile_native(&ir, &dir.join("probe"), &options, Some(c)).expect("link");
            Command::new(artifact.path).output().expect("run native")
        } else {
            options.wasm_exports = vec!["probe".into()];
            let artifact = compile_wasm(&ir, &dir.join("probe.wasm"), &options).expect("link");
            Command::new("node").arg("-e").arg("const m=new WebAssembly.Module(require('fs').readFileSync(process.argv[1])); console.log(new WebAssembly.Instance(m).exports.probe())").arg(artifact.path).output().expect("run WASM")
        };
        assert!(
            result.status.success(),
            "{target:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).trim(),
            "2",
            "{target:?} {opt_level:?}"
        );
    }
    fs::remove_dir_all(dir).expect("remove scratch directory");
}
