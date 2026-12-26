//! Growable storage, deterministic replacement, bounds and transitive effects.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

const SOURCE: &str = r#"
fn vector_len<T: Copy>(xs: Vec<T>) -> usize { xs.len() }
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
    assert(vector_len(xs) == 64usize)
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
        (
            "let mut a: Vec<u32> = Vec.new(); let s = a.as_slice(); a.push(1u32); let n = s.len()",
            "E0409",
        ),
        (
            "let mut a = String.new(); let s = a.as_str(); a.push_str(\"x\"); let n = s.len()",
            "E0409",
        ),
        (
            "let a: Vec<u32> = Vec.new(); let s = a.as_mut_slice()",
            "E0405",
        ),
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
        ("let mut s: Set<u32> = Set.new(); s.insert(false)", "E0301"),
        ("let mut s: Set<u32> = Set.new(); s.insert(1u32, 2u32)", "E0309"),
        ("let s: Set<u32> = Set.new(); s.remove(1u32)", "E0405"),
        ("let mut s: Set<u32> = Set.new(); for k in s { s.remove(k) }", "E0403"),
        ("let mut s: Set<u32> = Set.new(); for mut k in s {}", "E0405"),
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
        "let s: Set<u32> = Set.new()",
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

const VIEWS: &str = r#"
// expect f(3) = 9
@copy
struct Pair { x: u32, y: u32 }
@no_alloc
fn update(mut a: [u32]) { a[0usize] += a[1usize] }
@no_alloc
fn first(a: [u32]) -> u32 { a[0usize] }
@no_alloc
fn byte(a: str) -> u8 { a[1usize] }
@export("f")
pub fn f(seed: u32) -> u32 {
    let mut a: Vec<u32> = Vec.with_capacity(1usize)
    a.push(seed)
    a.push(seed)
    update(mut a)
    let s: [u32] = a
    assert(first(s) == 2u32 * seed)
    assert(first(a) == 2u32 * seed)
    assert(first(a[1usize..]) == seed)
    let mut slice = a.as_mut_slice()
    slice[0usize] += seed
    let mut rows: Vec<Pair> = Vec.new()
    rows.push(Pair { x: 4u32, y: 1u32 })
    rows.push(Pair { x: 8u32, y: 2u32 })
    let mut all = rows.as_mut_slice()
    all[1usize].x = 7u32
    assert(rows[1usize].x == 7u32)
    assert(rows[1usize].y == 2u32)
    rows[0usize].x = rows[1usize].x
    rows[0usize].y += 2u32
    assert(rows[0usize].x == 7u32)
    assert(rows[0usize].y == 3u32)
    let mut text = String.from("hé")
    let more = String.from("ok")
    text.push_str(more)
    assert(text.as_bytes()[2usize] == 169u8)
    assert(text.as_bytes()[4usize] == 107u8)
    assert(byte(text.as_str()) == 195u8)
    assert(byte(text) == 195u8)
    first(a.as_slice())
}
"#;

#[test]
fn shared_and_exclusive_views_preserve_row_layout() {
    let mut mir = compile_to_mir("views", VIEWS).expect("lower views");
    verify_all(&mut mir).expect("verify views");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("f", vec![Value::U32(3)]), Ok(Value::U32(9)));
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("f", vec![Value::U32(3)]).expect("jit f"),
        Value::U32(9)
    );
}

#[test]
fn native_and_wasm_lend_contiguous_rows_and_utf8_bytes() {
    use slime_check::PointerWidth;
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use slime_lower::{compile_to_mir_for_target, BuildProfile};
    use std::{fs, process::Command};

    let dir = std::env::temp_dir().join(format!("slime-buffer-abi-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    for (source, expected) in [(VIEWS, 9), (SOURCE, 3)] {
        for (width, target) in [
            (PointerWidth::W64, Target::Native),
            (PointerWidth::W32, Target::Wasm32),
        ] {
            let mut module =
                compile_to_mir_for_target("views", source, BuildProfile::Release, width)
                    .expect("lower");
            verify_all(&mut module).expect("verify");
            let opts = CodegenOptions {
                target,
                opt_level: OptLevel::O3,
                wasm_exports: vec!["f".into()],
                ..Default::default()
            };
            let ir = emit_module(&module, &opts).expect("IR");
            let status=match target{
            Target::Native=>{
                let driver = format!("extern unsigned f(unsigned); int main(void){{return f(3)!={expected};}}");
                let bin=compile_native(&ir.llvm_ir,&dir.join("views"),&opts,Some(&driver)).expect("native");
                Command::new(bin.path).status()
            }
            Target::Wasm32=>{
                let bin=compile_wasm(&ir.llvm_ir,&dir.join("views.wasm"),&opts).expect("wasm");
                Command::new("node").arg("-e").arg(r#"
                    const { f } = new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports;
                    require('node:assert/strict').equal(f(3),Number(process.argv[2]));
                "#).arg(bin.path).arg(expected.to_string()).status()
            }
        }.expect("run");
            assert!(status.success(), "{target:?} {status}");
        }
    }
}

#[test]
fn ordered_sets_deduplicate_colliding_keys_and_preserve_iteration_order() {
    let source = r#"
fn cardinality(keys: Set<u64>) -> usize { keys.len() }
pub fn exercise() -> u64 {
    let mut keys: Set<u64> = Set.with_capacity(0usize)
    for i in 0u64..64u64 {
        // All keys have identical halves, hence collide in the folded hash.
        let key = i * 4294967297u64
        assert keys.insert(key)
        assert !keys.insert(key)
        assert keys.contains(key)
    }
    assert cardinality(keys) == 64usize
    assert keys.remove(4294967297u64)
    assert !keys.remove(4294967297u64)
    assert !keys.contains(4294967297u64)
    let mut expected = 0u64
    for key in keys {
        if expected == 1u64 { expected += 1u64 }
        assert key == expected * 4294967297u64
        expected += 1u64
    }
    assert keys.swap_remove(0u64)
    keys.clear()
    assert keys.is_empty()
    assert keys.insert(42u64)
    assert keys.contains(42u64)
    expected
}
"#;
    let mut mir = compile_to_mir("set", source).expect("lower set");
    verify_all(&mut mir).expect("verify set");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("exercise", vec![]), Ok(Value::U64(64)));
    assert_eq!(vm.drop_count, 2);
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("exercise", vec![]).expect("run set"), Value::U64(64));
    assert_eq!(jit.drop_count(), 2);
}

#[test]
fn copy_bounded_containers_reject_owned_storage() {
    let errors = compile_source(
        "fn duplicate<T: Copy>(x: T) {} fn bad() { let s = String.new(); duplicate(s) }",
    )
    .expect_err("String is not Copy");
    assert!(
        errors.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0318")),
        "{errors:?}"
    );
}

#[test]
fn move_label_failed_unwrap_releases_the_entire_map() {
    let source = include_str!("../../../bench/v06/replay/programs/move_label.slime");
    let mut module = compile_to_mir("move_label", source).expect("compile map");
    verify_all(&mut module).expect("insert cleanup");
    let mut vm = Vm::new(&module);
    vm.trace_collections();
    let mut jit = LiveSession::new(module.clone(), JitOptions::default()).expect("compile JIT");
    jit.trace_collections();
    assert!(matches!(
        vm.call_by_name("move_label", vec![Value::U32(1)]),
        Err(VmError::Trap {
            code: TrapCode::Panic,
            ..
        })
    ));
    assert!(matches!(
        jit.call_by_name("move_label", vec![Value::U32(1)]),
        Err(CraneliftError::Trap {
            code: TrapCode::Panic,
            ..
        })
    ));
    let (created, events) = vm.collection_releases().expect("VM release history");
    assert_eq!(vm.trap_cleanup_start(), Some(0));
    assert_eq!(created, 5);
    use slime_vm::value::CollectionId::Table;
    assert_eq!(events, &[Table(4), Table(5), Table(2), Table(1), Table(3)]);
    assert_eq!(jit.collection_releases(), Ok((created, events.to_vec())));
    assert_eq!(vm.alloc_count, vm.free_count);
    assert_eq!(jit.alloc_count(), jit.free_count());
}
