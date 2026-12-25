//! Exercise the borrow proofs and drop plan on actual Slime source.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir_for_target, BuildProfile};
use slime_mir::{verify_all, ConstValue, Operand, Rvalue, Statement};
use slime_vm::{Value, Vm};

const BORROWS: &str = r#"
@copy struct Row { x: u32, y: u32 }
fn call(mut a: [u32], f: fn(u32) -> u32) { a[0] = f(a[0]) }
fn exchange<T: Copy>(mut a: T, mut b: T) {
    let tmp = a
    a = b
    b = tmp
}
pub fn fields(i: usize, j: usize) -> u32 {
    let mut rows = [Row { x: 2u32, y: 3u32 }, Row { x: 4u32, y: 5u32 }]
    exchange(mut rows[i].x, mut rows[j].y)
    rows[0].x * 10u32 + rows[1].y
}
fn advance(mut n: u32) -> u32 { n += 1u32; n }
pub fn snapshot() -> u32 {
    let mut n = 3u32
    let row = Row { y: n, x: advance(mut n) }
    row.x * 10u32 + row.y
}
pub fn indices() -> u32 {
    let mut a = [1u32, 2u32, 3u32]
    exchange(mut a[0], mut a[0x2])
    a[0] * 10u32 + a[2]
}
pub fn split(at: usize) -> u32 {
    let mut a = [4u32, 5u32, 6u32]
    match a.split_at_mut(at) {
        Some((mut x, mut y)) => {
            if x.len() == 0usize || y.len() == 0usize { return 0u32 }
            exchange(mut x[0], mut y[0])
            x[0] * 10u32 + y[0]
        },
        None => 99u32
    }
}
"#;

#[test]
fn disjoint_fields_literals_and_checked_splits() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("disjoint", BORROWS, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut m).expect("valid disjoint access");
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
        let index = |n| {
            if width == PointerWidth::W32 {
                Value::U32(n)
            } else {
                Value::U64(n.into())
            }
        };
        for (name, args, result) in [
            ("indices", vec![], 31),
            ("snapshot", vec![], 43),
            ("fields", vec![index(0), index(0)], 35),
            ("fields", vec![index(0), index(1)], 52),
            ("split", vec![index(0)], 0),
            ("split", vec![index(1)], 54),
            ("split", vec![index(2)], 64),
            ("split", vec![index(3)], 0),
            ("split", vec![index(4)], 99),
        ] {
            assert_eq!(
                vm.call_by_name(name, args.clone()),
                Ok(Value::U32(result)),
                "{name}"
            );
            assert_eq!(
                jit.call_by_name(name, args).expect(name),
                Value::U32(result),
                "{name}"
            );
        }
    }
}

#[test]
fn cannot_substitute_an_alias_after_checking() {
    let mut m = compile_to_mir_for_target(
        "disjoint",
        BORROWS,
        BuildProfile::Release,
        PointerWidth::W32,
    )
    .expect("lower");
    let body = m
        .functions
        .iter_mut()
        .find(|f| f.name == "indices")
        .expect("indices function");
    let statements = &mut body.blocks[0].stmts;
    let index = statements
        .iter()
        .find_map(|stmt| match stmt {
            Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. },
                ..
            } => place.projections.iter().find_map(|p| match p {
                slime_mir::Projection::Index(i) => Some(*i),
                _ => None,
            }),
            _ => None,
        })
        .expect("first index");
    let pos = statements
        .iter()
        .position(|s| {
            matches!(
                s,
                Statement::Assign {
                    rvalue: Rvalue::Borrow { .. },
                    ..
                }
            )
        })
        .expect("first borrow");
    statements.insert(
        pos,
        Statement::Assign {
            place: slime_mir::Place::local(index),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::I32(2))),
            span: slime_mir::Span::synthetic(),
        },
    );
    let diagnostics = verify_all(&mut m).expect_err("index assigned twice");
    assert!(
        diagnostics.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "{diagnostics:?}"
    );
}

#[test]
fn loop_carried_dynamic_bound_cannot_prove_disjoint_slices() {
    use slime_mir::{Function, Module, Place, Span, Terminator, Type};
    let span = Span::synthetic();
    let mut module = Module::new("loop_bound");
    let arr_ty = Type::Array(Box::new(Type::U32), 4);
    let slice_ty = Type::Slice {
        elem: Box::new(Type::U32),
        mutable: true,
    };
    let mut func = Function::new("bad", Type::Unit, span);
    let arr = func.add_param("arr", arr_ty, true, span);
    let k0 = func.add_param("k0", Type::U64, false, span);
    let flag = func.add_param("flag", Type::Bool, false, span);
    let k = func.add_local("k", Type::U64, true, span);
    let first = func.add_local("first", slice_ty.clone(), true, span);
    let second = func.add_local("second", slice_ty, true, span);
    let out = func.add_local("out", Type::U32, true, span);
    let entry = func.add_block();
    let init_bb = func.add_block();
    let loop_bb = func.add_block();
    let exit_bb = func.add_block();

    func.block_mut(entry).set_term(Terminator::Goto(loop_bb));

    // `k` has only ONE textual assignment, inside the CFG cycle.
    // Re-executing `k = ...` on the back-edge must widen `first`'s `Local(k)` upper bound
    // so `second = arr[k..4]` cannot prove itself disjoint from the previous iteration's `first`.
    func.block_mut(loop_bb).push(Statement::Assign {
        place: Place::local(k),
        rvalue: Rvalue::Use(Operand::copy_local(k0)),
        span,
    });
    func.block_mut(loop_bb).push(Statement::Assign {
        place: Place::local(second),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::copy_local(k),
            end: Operand::Const(ConstValue::U64(4)),
            mutable: true,
        },
        span,
    });
    func.block_mut(loop_bb).set_term(Terminator::Branch {
        cond: Operand::copy_local(flag),
        then_block: init_bb,
        else_block: exit_bb,
        span,
    });
    func.block_mut(init_bb).push(Statement::Assign {
        place: Place::local(first),
        rvalue: Rvalue::Subslice {
            place: Place::local(arr),
            start: Operand::Const(ConstValue::U64(0)),
            end: Operand::copy_local(k),
            mutable: true,
        },
        span,
    });
    func.block_mut(init_bb).set_term(Terminator::Goto(loop_bb));
    func.block_mut(exit_bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Len(Place::local(first)),
        span,
    });
    func.block_mut(exit_bb).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::Len(Place::local(second)),
        span,
    });
    func.block_mut(exit_bb).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    module.add_function(func);
    let diagnostics = verify_all(&mut module).expect_err("loop-carried bound alias");
    assert!(
        diagnostics.iter().any(|d| d.code == "E_ALIAS_CONFLICT"),
        "{diagnostics:?}"
    );
}

#[test]
fn reject_unproved_pairs_and_borrowed_captures() {
    for (body,code) in [
        ("call(mut a, |x| x + a[1])","E0404"),
        ("let r = Row { x: 1u32, y: 3u32, x: 2u32 }","E0306"),
        ("exchange(mut a[1], mut a[0x1])","E0404"),
        ("exchange(mut a[i], mut a[j])","E0404"),
        ("let v = a[0usize..2usize]; a[1] = 7u32; let n = v[0]","E0409"),
        ("let mut v: Vec<u32> = Vec.new(); v.push(1u32); let view = v.as_slice(); v.push(2u32); let n = view[0]","E0409"),
        ("let mut v: Vec<u32> = Vec.new(); for item in v { v.push(item) }","E0403"),
    ] {
        let source = format!("{BORROWS}\nfn bad(mut a: [u32], i: usize, j: usize) {{ {body} }}");
        let errors = compile_source(&source).expect_err(body);
        assert!(errors.iter().any(|d| d.code.is_some_and(|c| c.as_str()==code)), "{body}: {errors:?}");
    }
}

const CLEANUP: &str = r#"
struct Work { first: Vec<u32>, second: Vec<u32>, token: u32 }
@copy enum WorkError { Refused, Unavailable, Cancelled }
fn acquire(fail: bool) -> Result<u32, WorkError> {
    if fail { return Err(WorkError.Unavailable) }
    Ok(8u32)
}
fn allocate() -> Vec<u32> {
    let result: Vec<u32> = Vec.with_capacity(4usize)
    result
}
fn run(mode: u32) -> Result<u32, WorkError> {
    let outer = allocate()
    if mode == 1u32 { return Err(WorkError.Refused) }
    let work = Work {
        first: allocate(),
        token: acquire(mode == 2u32)?,
        second: allocate(),
    }
    if mode == 3u32 { return Err(WorkError.Cancelled) }
    Ok(work.token)
}
fn consume_work(first: Vec<u32>, token: u32, second: Vec<u32>) -> u32 {
    first.len().to_u32() + second.len().to_u32() + token
}
fn run_call(mode: u32) -> Result<u32, WorkError> {
    if mode == 1u32 { return Err(WorkError.Refused) }
    let value = consume_work(allocate(), acquire(mode == 2u32)?, allocate())
    if mode == 3u32 { return Err(WorkError.Cancelled) }
    Ok(value)
}
pub fn execute_call(mode: u32) -> u32 {
    match run_call(mode) {
        Ok(x) => x,
        Err(e) => match e {
            WorkError.Refused => 1u32,
            WorkError.Unavailable => 7u32,
            WorkError.Cancelled => 3u32,
        }
    }
}
pub fn execute(mode: u32) -> u32 {
    match run(mode) {
        Ok(x) => x,
        Err(e) => match e {
            WorkError.Refused => 1u32,
            WorkError.Unavailable => 7u32,
            WorkError.Cancelled => 3u32,
        }
    }
}
"#;

#[test]
fn cleanup_on_early_return_partial_initialization_propagation_and_cancellation() {
    let mut m =
        compile_to_mir_for_target("cleanup", CLEANUP, BuildProfile::Release, PointerWidth::W64)
            .expect("lower");
    let (first, _) = verify_all(&mut m).expect("insert cleanup");
    assert!(first.drops_inserted > 0);
    let (again, _) = verify_all(&mut m).expect("verify explicit drops");
    assert_eq!(again.drops_inserted, 0);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    for (mode, expected, owned) in [(0, 8, 3), (1, 1, 1), (2, 7, 2), (3, 3, 3)] {
        let before = (
            vm.alloc_count,
            vm.drop_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        let args = vec![Value::U32(mode)];
        assert_eq!(
            vm.call_by_name("execute", args.clone()),
            Ok(Value::U32(expected))
        );
        assert_eq!(
            jit.call_by_name("execute", args).expect("execute"),
            Value::U32(expected)
        );
        assert_eq!(
            (
                vm.alloc_count - before.0,
                vm.drop_count - before.1,
                jit.alloc_count() - before.2,
                jit.drop_count() - before.3
            ),
            (owned, owned, owned, owned),
            "mode {mode}"
        );
    }
    for (mode, expected, owned) in [(0, 8, 2), (1, 1, 0), (2, 7, 1), (3, 3, 2)] {
        let before = (
            vm.alloc_count,
            vm.drop_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        let args = vec![Value::U32(mode)];
        assert_eq!(
            vm.call_by_name("execute_call", args.clone()),
            Ok(Value::U32(expected))
        );
        assert_eq!(
            jit.call_by_name("execute_call", args).expect("execute_call"),
            Value::U32(expected)
        );
        assert_eq!(
            (
                vm.alloc_count - before.0,
                vm.drop_count - before.1,
                jit.alloc_count() - before.2,
                jit.drop_count() - before.3
            ),
            (owned, owned, owned, owned),
            "call mode {mode}"
        );
    }
}

#[test]
fn optimized_native_and_wasm_release_each_live_buffer_once() {
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use std::process::Command;
    let path = std::env::temp_dir().join(format!("slime-borrow-cleanup-{}", std::process::id()));
    for (width, target) in [
        (PointerWidth::W32, Target::Wasm32),
        (PointerWidth::W64, Target::Native),
    ] {
        let mut m = compile_to_mir_for_target(
            "loans",
            &format!("{BORROWS}\n{CLEANUP}"),
            BuildProfile::Release,
            width,
        )
        .expect("lower");
        verify_all(&mut m).expect("verify");
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: [
                "indices", "fields", "split", "snapshot", "execute", "observe",
            ]
            .map(String::from)
            .into(),
            ..Default::default()
        };
        // Count only non-null frees, forwarding every call to the real allocator.
        let llvm = emit_module(&m, &opts).expect("emit").llvm_ir;
        let mut ir = llvm.replace("call void @__slime_free(", "call void @observe_free(");
        ir.push_str(
            r#"
@releases = internal global i32 0
define internal void @observe_free(ptr %p) {
  %live = icmp ne ptr %p, null
  %inc = zext i1 %live to i32
  %old = load i32, ptr @releases
  %next = add i32 %old, %inc
  store i32 %next, ptr @releases
  call void @__slime_free(ptr %p)
  ret void
}
define i32 @observe(i32 %mode) {
  store i32 0, ptr @releases
  %status = call i32 @execute(i32 %mode)
  %count = load i32, ptr @releases
  %tens = mul i32 %count, 10
  %out = add i32 %tens, %status
  ret i32 %out
}
"#,
        );
        let output = if target == Target::Native {
            let driver = r#"
                #include <stdint.h>
                extern unsigned indices(void), fields(uint64_t,uint64_t), split(uint64_t), snapshot(void), observe(unsigned);
                int main(void) {
                    return indices()!=31 || fields(0,0)!=35 || fields(0,1)!=52 || split(2)!=64 ||
                        snapshot()!=43 || observe(0)!=38 || observe(1)!=11 || observe(2)!=27 || observe(3)!=33;
                }
            "#;
            let bin = compile_native(&ir,&path,&opts,Some(driver)).expect("native");
            Command::new(bin.path).output()
        } else {
            let obj = compile_wasm(&ir,&path.with_extension("wasm"),&opts).expect("Wasm");
            Command::new("node").arg("-e").arg(r#"
                const assert = require("node:assert/strict");
                const m = new WebAssembly.Module(require("fs").readFileSync(process.argv[1]));
                const e = new WebAssembly.Instance(m).exports;
                assert.deepEqual([e.indices(),e.fields(0,0),e.fields(0,1),e.split(2),e.snapshot()], [31,35,52,64,43]);
                assert.deepEqual([0,1,2,3].map(e.observe), [38,11,27,33]);
            "#).arg(obj.path).output()
        }.expect("run compiled fixture");
        assert!(
            output.status.success(),
            "{target:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
