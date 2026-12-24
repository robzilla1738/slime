//! Growable storage, deterministic replacement, bounds and transitive effects.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

const SOURCE: &str = r#"
fn size(m: Map<u32,u32>) -> usize { m.len() }
@export("f")
pub fn f(seed: u32) -> u32 {
    let mut xs: Vec<u32> = Vec.with_capacity(1usize)
    let mut m: Map<u32,u32> = Map.new()
    let mut s = String.from("hé")
    for i in 0u32..64u32 {
        xs.push(i)
        m.insert(i, i + seed)
        s.push_str("a")
    }
    assert(s.len() == 67usize)
    assert(xs.len() == 64usize)
    assert(size(m) == 64usize)
    m.insert(2u32, 400u32)
    assert(m.len() == 64usize)
    let mut index = 0u32
    for k, v in m {
        assert(k == index)
        if k == 2u32 { assert(v == 400u32) } else { assert(v == k + seed) }
        index += 1u32
    }
    let Some(old) = m.remove(2u32) else { return 0u32 }
    assert(old == 400u32)
    assert(!m.contains_key(2u32))
    let Some(v) = m.get(63u32) else { return 1u32 }
    assert(v == 63u32 + seed)
    let Some(last) = xs.pop() else { return 2u32 }
    assert(last == 63u32)
    xs[0usize] = seed
    xs[1usize] += 2u32
    assert(xs[1usize] == 3u32)
    let Some(first) = xs.get(0usize) else { return 4u32 }
    s.clear()
    assert(s.is_empty())
    first
}

pub fn past_end() -> u32 {
    let mut xs: Vec<u32> = Vec.new()
    xs.push(4u32)
    xs[1usize]
}
pub fn wide() -> u32 {
    let mut m: Map<u64, u32> = Map.with_capacity(0usize)
    m.insert(0u64, 2u32)
    m.insert(4294967297u64, 8u32)
    m.insert(4294967297u64, 7u32)
    let mut n = 0u32
    for key, value in m { n = n * 10u32 + value }
    n
}
"#;

#[test]
fn grow_update_iterate_and_release() {
    let mut mir = compile_to_mir("collections", SOURCE).expect("lower collections");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for seed in [3, 9] {
        let before = (vm.drop_count, jit.drop_count());
        let args = vec![Value::U32(seed)];
        assert_eq!(vm.call_by_name("f", args.clone()), Ok(Value::U32(seed)));
        assert_eq!(
            jit.call_by_name("f", args).expect("jit f"),
            Value::U32(seed)
        );
        assert_eq!(vm.drop_count - before.0, 4);
        assert_eq!(jit.drop_count() - before.1, 4);
    }
    assert!(vm.alloc_count > vm.drop_count);
    assert!(jit.alloc_count() > jit.drop_count());
    assert_eq!(vm.call_by_name("wide", vec![]), Ok(Value::U32(27)));
    assert_eq!(
        jit.call_by_name("wide", vec![]).expect("jit wide"),
        Value::U32(27)
    );
    assert!(matches!(
        vm.call_by_name("past_end", vec![]),
        Err(VmError::Trap {
            code: TrapCode::OutOfBounds,
            ..
        })
    ));
    assert!(matches!(
        jit.call_by_name("past_end", vec![]),
        Err(CraneliftError::Trap {
            code: TrapCode::OutOfBounds,
            ..
        })
    ));
}

#[test]
fn collection_mutators_require_matching_types_and_exclusive_storage() {
    for (body, code) in [
        ("let a: Vec<u32> = Vec.new(); a.push(3u32)", "E0405"),
        (
            "let mut m: Map<u32,u32> = Map.new(); m.insert(true, 3u32)",
            "E0301",
        ),
        (
            "let mut m: Map<u32,u32> = Map.new(); m.insert(1u32)",
            "E0309",
        ),
        ("let mut a: Vec<u32> = Vec.new(); a.push(false)", "E0301"),
        ("let mut s = String.new(); s.push_str(9u32)", "E0301"),
        (
            "let mut a: Vec<u32> = Vec.new(); let b = a; a.push(1u32)",
            "E0407",
        ),
        (
            "let mut a: Vec<u32> = Vec.new(); for x in a { a.push(x) }",
            "E0403",
        ),
    ] {
        let diagnostics = compile_source(&format!("fn bad() {{ {body} }}")).expect_err(body);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.is_some_and(|c| c.as_str() == code)),
            "{body}: {diagnostics:?}"
        );
    }
}

#[test]
fn no_alloc_follows_collection_growth_through_calls() {
    for body in [
        "let a: Vec<u32> = Vec.new()",
        "let s = String.new()",
        "let m: Map<u32,u32> = Map.new()",
    ] {
        let source = format!("fn helper() {{ {body} }} @no_alloc pub fn run() {{ helper() }}");
        let mut mir = compile_to_mir("effects", &source).expect("lower");
        let errors = verify_all(&mut mir).expect_err(body);
        assert!(
            errors.iter().any(|d| d.code == "E_ALLOC_IN_NO_ALLOC"),
            "{errors:?}"
        );
    }
}
