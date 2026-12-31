//! Whole-local and projected stores must agree under each tracing policy.
use slime_mir::{
    verify_all, ConstValue, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator,
    Type,
};
use slime_vm::{NullCapabilities, Value, Vm, WriteEvent, WriteTraceHook};

#[derive(Default)]
struct Recorder {
    events: Vec<WriteEvent>,
    offers: usize,
    accept: bool,
}

impl WriteTraceHook for Recorder {
    fn wants_write(&mut self, _temporary: bool, _value: &Value) -> bool {
        self.offers += 1;
        self.accept
    }
    fn on_write(&mut self, event: WriteEvent) {
        self.events.push(event);
    }
}

fn tuple(a: i32, b: f64) -> Value {
    Value::Tuple(vec![Value::I32(a), Value::F64(b)])
}

#[test]
fn direct_replacement_then_field_update_matches_observed_writes() {
    let site = Span::new(11, 12, 22);
    let mut m = Module::new("writes");
    let ty = Type::Tuple(vec![Type::I32, Type::F64]);
    let mut f = Function::new("rewrite", ty.clone(), site);
    let old = f.add_param("old", ty.clone(), true, site);
    let new = f.add_param("new", ty, false, site);
    let b = f.add_block();
    for (place, rhs) in [
        (Place::local(old), Operand::copy_local(new)),
        (
            Place::local(old).field(0),
            Operand::Const(ConstValue::I32(41)),
        ),
    ] {
        f.block_mut(b).push(Statement::Assign {
            place,
            rvalue: Rvalue::Use(rhs),
            span: site,
        });
    }
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::copy_local(old),
        span: site,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid assignments");

    for value in [-0., f64::from_bits(0x7ff0000000000142)] {
        for policy in [None, Some(false), Some(true)] {
            let mut recorder = Recorder::default();
            let tracer = policy.map(|accept| {
                recorder.accept = accept;
                &mut recorder as &mut dyn WriteTraceHook
            });
            let mut vm = Vm::new(&m);
            let result = vm
                .call_by_name_with_caps(
                    "rewrite",
                    vec![tuple(5, 1.), tuple(-9, value)],
                    &mut NullCapabilities,
                    tracer,
                )
                .expect("rewrite");
            assert!(result.bit_eq(&tuple(41, value)));
            assert_eq!(vm.steps, 3);
            assert_eq!(recorder.offers, if policy.is_some() { 2 } else { 0 });
            if policy == Some(true) {
                assert_eq!(recorder.events.len(), 2);
                let first = &recorder.events[0];
                assert_eq!(first.old_value, Some(tuple(5, 1.)));
                assert!(first.new_value.bit_eq(&tuple(-9, value)));
                assert_eq!(first.span, site);
                assert!(first.field_path.is_empty());
                let second = &recorder.events[1];
                assert_eq!(second.old_value, Some(Value::I32(-9)));
                assert_eq!(second.new_value, Value::I32(41));
                assert_eq!(second.field_path, ".0");
            } else {
                assert!(recorder.events.is_empty());
            }
        }
    }
}
