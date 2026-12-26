//! Observable dispatch order, independent of the VM's reported history.
use slime_lower::{compile_source_with_edition, lower_to_mir};
use slime_syntax::Edition;
use slime_vm::{TaskSchedule, Value, Vm};
use std::collections::BTreeSet;

fn orders(body: &str, expected: &[u64]) {
    let source = format!(
        "pub fn trace_order() -> u64 {{\nlet trace = AtomicU64.new(0u64)\n{body}\ntrace.load()\n}}"
    );
    let (hir, check) = compile_source_with_edition(&source, Edition::V05).expect("check tasks");
    let module = lower_to_mir("orders", &hir, &check).expect("lower tasks");
    let mut schedule = TaskSchedule::default();
    let mut traces = BTreeSet::new();
    let mut histories = BTreeSet::new();
    loop {
        let value = Vm::new(&module)
            .call_scheduled("trace_order", vec![], &mut schedule)
            .expect("scheduled execution");
        if traces.is_empty() {
            let normal = Vm::new(&module)
                .call_by_name("trace_order", vec![])
                .expect("ordinary");
            assert_eq!(value, normal);
        }
        let mut repeat = schedule.clone();
        assert_eq!(
            Vm::new(&module).call_scheduled("trace_order", vec![], &mut repeat),
            Ok(value.clone())
        );
        assert_eq!(schedule.history(), repeat.history());
        let Value::U64(digits) = value else {
            panic!("expected trace")
        };
        assert!(traces.insert(digits), "repeated observable order {digits}");
        assert!(histories.insert(schedule.history().to_vec()));
        if !schedule.advance() {
            break;
        }
    }
    assert_eq!(traces, expected.iter().copied().collect());
}

#[test]
fn three_siblings_have_six_distinct_orders() {
    orders(
        r#"
    tasks {
        spawn { trace.store(trace.load() * 10u64 + 1u64) }
        spawn { trace.store(trace.load() * 10u64 + 2u64) }
        spawn { trace.store(trace.load() * 10u64 + 3u64) }
    }"#,
        &[123, 132, 213, 231, 312, 321],
    );
}

#[test]
fn nested_choices_depend_on_the_first_dispatch() {
    // Starting with 3 bypasses the nested scope, so there are three leaves.
    orders(
        r#"
    tasks {
        spawn {
            if trace.load() == 0u64 {
                tasks {
                    spawn { trace.store(trace.load() * 10u64 + 1u64) }
                    spawn { trace.store(trace.load() * 10u64 + 2u64) }
                }
            } else {
                trace.store(trace.load() * 10u64 + 4u64)
            }
        }
        spawn { trace.store(trace.load() * 10u64 + 3u64) }
    }"#,
        &[123, 213, 34],
    );
}

#[test]
fn bound_spawns_participate_in_every_order_once() {
    orders(
        r#"tasks {
            let unit = spawn { trace.store(trace.load() * 10u64 + 1u64) }
            spawn { trace.store(trace.load() * 10u64 + 2u64) }
            let _ = spawn { trace.store(trace.load() * 10u64 + 3u64) }
        }"#,
        &[123, 132, 213, 231, 312, 321],
    );
}
