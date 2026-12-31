//! Count actual table destruction across nested array and enum ownership transfers.
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_mir::*;
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

fn owners(extract: bool) -> Module {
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
    if extract {
        let idx = f.add_local("idx", Type::U32, false, span);
        let dst = f.add_local("extracted", Type::Table(elem), false, span);
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(idx),
            span,
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        });
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(dst),
            span,
            rvalue: Rvalue::Use(Operand::Move(
                Place::local(array).index(idx).downcast(1).field(1),
            )),
        });
    }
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
    check_drops(owners(false), "owners", 44);
}

#[test]
fn moving_one_field_keeps_the_other_owned_until_exit() {
    check_drops(partial(Scenario::Field), "partial", 54);
}

#[test]
fn moving_one_element_keeps_the_other_owned_until_exit() {
    check_drops(partial(Scenario::Index), "indexed", 54);
}

#[test]
fn returning_a_field_releases_the_sibling_before_the_callers_result() {
    check_drops(partial(Scenario::Return), "return", 45);
}

#[test]
fn storage_dead_releases_only_remaining_fields() {
    check_drops(partial(Scenario::Dead), "dead", 45);
}

#[test]
fn reinitializing_a_field_retains_its_new_owner() {
    check_drops(partial(Scenario::Restore), "restore", 546);
}

#[test]
fn replacing_a_live_field_drops_its_old_value_first() {
    check_drops(partial(Scenario::Replace), "replace", 456);
}

#[test]
fn rebuilding_from_the_same_aggregate_reads_fields_before_cleanup() {
    check_drops(partial(Scenario::Rebuild), "rebuild", 54);
}

#[test]
fn call_result_replaces_a_live_sibling_after_argument_evaluation() {
    check_drops(partial(Scenario::Call), "call", 45);
}

#[test]
fn conditional_call_cleans_up_its_result_only_after_return() {
    check_drops(partial(Scenario::Branch(true)), "taken", 54);
    // The skipped edge releases pair.1 (5) before the join block drops pair.0 (4).
    check_drops(partial(Scenario::Branch(false)), "skipped", 54);
}

#[derive(Clone, Copy)]
enum Scenario {
    Field,
    Index,
    Return,
    Dead,
    Restore,
    Replace,
    Rebuild,
    Call,
    Branch(bool),
}

fn partial(mode: Scenario) -> Module {
    let indexed = matches!(mode, Scenario::Index);
    let mut m = Module::new("partial");
    let span = Span::synthetic();
    let elem = m.add_table_type("items", Type::I32);
    let table = m.add_table("items", elem);
    let ty = Type::Table(elem);
    let mut f = Function::new("release_all", Type::I32, span);
    f.is_pub = true;
    let b = f.add_block();
    let mut operands = Vec::new();
    for capacity in [4, 5] {
        let t = f.add_local(format!("table{capacity}"), ty.clone(), true, span);
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(t),
            span,
            rvalue: Rvalue::TableNew {
                table_id: table,
                capacity: Operand::Const(ConstValue::U32(capacity)),
            },
        });
        operands.push(Operand::move_local(t));
    }
    let (pair_ty, kind) = if indexed {
        (
            Type::Array(Box::new(ty.clone()), 2),
            AggregateKind::Array(ty.clone()),
        )
    } else {
        (
            Type::Tuple(vec![ty.clone(), ty.clone()]),
            AggregateKind::Tuple,
        )
    };
    let pair = f.add_local("pair", pair_ty, true, span);
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(pair),
        span,
        rvalue: Rvalue::Aggregate { kind, operands },
    });
    let src = if indexed {
        let index = f.add_local("index", Type::U32, false, span);
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(index),
            span,
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        });
        Place::local(pair).index(index)
    } else {
        Place::local(pair).field(1)
    };
    let (mut f, b) = if matches!(mode, Scenario::Return) {
        f.name = "extract".into();
        f.is_pub = false;
        f.ret_ty = ty.clone();
        f.block_mut(b).set_term(Terminator::Return {
            value: Operand::Move(src),
            span,
        });
        let extract = m.add_function(f);
        let mut caller = Function::new("release_all", Type::I32, span);
        caller.is_pub = true;
        let start = caller.add_block();
        let end = caller.add_block();
        let result = caller.add_local("result", ty, false, span);
        caller.block_mut(start).set_term(Terminator::Call {
            callee: Operand::FuncRef(extract),
            args: vec![],
            dst: Some(Place::local(result)),
            next: end,
            span,
        });
        (caller, end)
    } else if matches!(mode, Scenario::Call | Scenario::Branch(_)) {
        let mut pass = Function::new("pass_table", ty.clone(), span);
        let input = pass.add_param("input", ty, false, span);
        let start = pass.add_block();
        pass.block_mut(start).set_term(Terminator::Return {
            value: Operand::move_local(input),
            span,
        });
        let target = m.add_function(pass);
        let end = f.add_block();
        let (call, dst) = if let Scenario::Branch(taken) = mode {
            let call = f.add_block();
            let result = f.add_local("conditional_result", Type::Table(elem), false, span);
            f.block_mut(b).set_term(Terminator::Branch {
                cond: Operand::Const(ConstValue::Bool(taken)),
                then_block: call,
                else_block: end,
                span,
            });
            (call, Place::local(result))
        } else {
            (b, Place::local(pair).field(0))
        };
        f.block_mut(call).set_term(Terminator::Call {
            callee: Operand::FuncRef(target),
            args: vec![Operand::Move(src)],
            dst: Some(dst),
            next: end,
            span,
        });
        (f, end)
    } else if matches!(mode, Scenario::Rebuild) {
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(pair),
            span,
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![
                    Operand::Move(src),
                    Operand::Move(Place::local(pair).field(0)),
                ],
            },
        });
        (f, b)
    } else if matches!(mode, Scenario::Replace) {
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(pair).field(0),
            span,
            rvalue: Rvalue::TableNew {
                table_id: table,
                capacity: Operand::Const(ConstValue::U32(6)),
            },
        });
        let moved = f.add_local("moved", ty, true, span);
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(moved),
            span,
            rvalue: Rvalue::Use(Operand::Move(src)),
        });
        (f, b)
    } else {
        let moved = f.add_local("moved", ty, true, span);
        f.block_mut(b).push(Statement::Assign {
            place: Place::local(moved),
            span,
            rvalue: Rvalue::Use(Operand::Move(src.clone())),
        });
        if matches!(mode, Scenario::Dead) {
            f.block_mut(b)
                .push(Statement::StorageDead { local: pair, span });
        }
        if matches!(mode, Scenario::Restore) {
            f.block_mut(b).push(Statement::Assign {
                place: src,
                span,
                rvalue: Rvalue::TableNew {
                    table_id: table,
                    capacity: Operand::Const(ConstValue::U32(6)),
                },
            });
        }
        (f, b)
    };
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(0)),
        span,
    });
    let id = m.add_function(f);
    m.entry_points.push(id);
    verify_all(&mut m).expect("valid partial move");
    let (again, _) = verify_all(&mut m).expect("verify inserted drops");
    assert_eq!(
        again.drops_inserted, 0,
        "second pass must not duplicate drops"
    );
    m
}

// Each table capacity contributes a digit in actual destruction order.
fn check_drops(m: Module, label: &str, expected: u64) {
    let count = expected.to_string().len() as u64;
    let mut vm = Vm::new(&m);
    assert_eq!(vm.call_by_name("release_all", vec![]), Ok(Value::I32(0)));
    assert_eq!(vm.drop_count, count);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("release_all", vec![]).expect("run"),
        Value::I32(0)
    );
    assert_eq!(jit.drop_count(), count);
    let dir = std::env::temp_dir().join(format!("slime-drop-{label}-{}", std::process::id()));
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
            "  %before = load i32, ptr @drops\n  %digit_p = getelementptr %slime.Table, ptr %t, i32 0, i32 2\n  %digit = load i32, ptr %digit_p\n  %scaled = mul i32 %before, 10\n  %after = add i32 %scaled, %digit\n  store i32 %after, ptr @drops\n{marker}"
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
            expected.to_string(),
            "{target:?} {opt_level:?}"
        );
    }
    fs::remove_dir_all(dir).expect("remove scratch directory");
}

#[test]
fn moving_an_active_enum_payload_clears_only_that_slot() {
    check_drops(owners(true), "payload", 44);
}

#[test]
fn return_through_buffer_view_precedes_owner_cleanup() {
    let source = r#"
        pub fn pick(i: usize) -> u32 {
            let mut values: Vec<u32> = Vec.new()
            values.push(17u32)
            values.push(29u32)
            values[i]
        }
    "#;
    let mut module = slime_lower::compile_to_mir("return_view", source).expect("lower indexed return");
    verify_all(&mut module).expect("verify return and drops");
    let mut vm = Vm::new(&module);
    let mut jit = LiveSession::new(module.clone(), JitOptions::default()).expect("initialize JIT");
    for (i, expected) in [17, 29].into_iter().enumerate() {
        let args = vec![Value::U64(i as u64)];
        assert_eq!(
            vm.call_by_name("pick", args.clone()).expect("execute indexed VM return"),
            Value::U32(expected)
        );
        assert_eq!(
            jit.call_by_name("pick", args).expect("execute indexed JIT return"),
            Value::U32(expected)
        );
    }
    assert_eq!(vm.drop_count, 2);
    assert_eq!(jit.drop_count(), 2);
}
