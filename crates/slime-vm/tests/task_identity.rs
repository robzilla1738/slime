//! The provider and trace must agree across joins and cancellation callbacks.
use slime_mir::{
    verify_all, ConstValue, FuncId, Function, MirIntrinsic, Module, Operand, Place, Span,
    Statement, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, TaskSchedule, Value, Vm, WriteEvent, WriteTraceHook};

#[derive(Default)]
struct Events(Vec<(u32, String)>);

impl CapabilityProvider for Events {
    fn call(&mut self, _: &str, _: &str, _: &[Value]) -> Result<Value, TrapCode> {
        panic!("VM bypassed task identity")
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        _: &str,
        method: &str,
        _: &[Value],
    ) -> Result<Value, TrapCode> {
        self.0.push((task_id, method.into()));
        if method == "fail" {
            Err(TrapCode::Panic)
        } else {
            Ok(Value::Unit)
        }
    }
}

impl WriteTraceHook for Events {
    fn on_write(&mut self, _: WriteEvent) {}
    fn on_capability_in_task(
        &mut self,
        task_id: u32,
        _: &str,
        method: &str,
        _: &[Value],
        result: Result<&Value, TrapCode>,
    ) {
        assert_eq!(result.is_err(), method == "fail");
        self.0.push((task_id, method.into()));
    }
}

fn task(module: &mut Module, name: &str, scope: Option<FuncId>) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, Type::I32, span);
    f.needs.insert("Probe");
    let ctx = f.add_param("ctx", Type::U64, false, span);
    let mut block = f.add_block();
    let probe = || Statement::CapabilityCall {
        cap: "Probe".into(),
        method: name.into(),
        args: vec![],
        dst: None,
        span,
    };
    f.block_mut(block).push(probe());
    let value = if let Some(id) = scope {
        let next = f.add_block();
        let status = f.add_local("status", Type::I32, false, span);
        f.block_mut(block).set_term(Terminator::Call {
            callee: Operand::FuncRef(id),
            args: vec![Operand::copy_local(ctx)],
            dst: Some(Place::local(status)),
            next,
            span,
        });
        block = next;
        f.block_mut(block).push(probe());
        Operand::copy_local(status)
    } else {
        Operand::Const(ConstValue::I32(0))
    };
    f.block_mut(block)
        .set_term(Terminator::Return { value, span });
    module.add_function(f)
}

fn scope(module: &mut Module, name: &str, tasks: Vec<FuncId>, on_cancel: Vec<FuncId>) -> FuncId {
    let span = Span::synthetic();
    let mut f = Function::new(name, Type::I32, span);
    f.add_param("ctx", Type::U64, false, span);
    f.intrinsic = Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel });
    module.add_function(f)
}

#[test]
fn nested_dispatch_and_reverse_cancellation_restore_the_parent() {
    let mut module = Module::new("tasks");
    let leaf = task(&mut module, "leaf", None);
    let inner = scope(&mut module, "inner", vec![leaf], vec![]);
    let branch = task(&mut module, "branch", Some(inner));
    let fail = task(&mut module, "fail", None);
    let cancel = task(&mut module, "cancel", None);
    let outer = scope(
        &mut module,
        "outer",
        vec![branch, fail],
        vec![cancel, cancel],
    );
    task(&mut module, "root", Some(outer));
    verify_all(&mut module).expect("verified task tree");

    let run = |schedule: Option<&mut TaskSchedule>| {
        let mut calls = Events::default();
        let mut trace = Events::default();
        let mut vm = Vm::new(&module);
        let args = vec![Value::U64(0)];
        let status = match schedule {
            Some(schedule) => {
                vm.call_scheduled_with_caps("root", args, schedule, &mut calls, Some(&mut trace))
            }
            None => vm.call_by_name_with_caps("root", args, &mut calls, Some(&mut trace)),
        };
        assert_eq!(status, Ok(Value::I32(TrapCode::Panic as i32)));
        assert_eq!(calls.0, trace.0);
        calls.0
    };
    let mut schedule = TaskSchedule::default();
    let expected = [
        (0, "root"),
        (1, "branch"),
        (3, "leaf"),
        (1, "branch"),
        (2, "fail"),
        (2, "cancel"),
        (1, "cancel"),
        (0, "root"),
    ]
    .map(|(id, method)| (id, method.to_owned()));
    assert_eq!(run(None), expected);
    assert_eq!(run(Some(&mut schedule)), expected);
    assert!(schedule.advance());
    // Dispatching the second sibling first skips the unarmed first sibling.
    assert_eq!(
        run(Some(&mut schedule)),
        [0, 4, 5, 7].map(|i| expected[i].clone())
    );
}
