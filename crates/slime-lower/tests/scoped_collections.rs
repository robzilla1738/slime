//! Source-to-runtime regressions for borrowed owners in task environments.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn checked(source: &str) -> slime_mir::Module {
    let (hir, check) = compile_source_with_edition(source, Edition::V05).expect("type check");
    let mut module = lower_to_mir("scoped_collections", &hir, &check).expect("lower");
    verify_mir(&mut module).expect("ownership and drop verification");
    module
}

fn parity(module: &slime_mir::Module, name: &str, cases: &[(u32, u32)]) {
    let mut jit = LiveSession::new(
        module.clone(),
        JitOptions {
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("compile verified JIT");
    // Reallocation counts as another allocation event. Trace owners
    // instead to prove each identity was released exactly once.
    let mut vm = Vm::new(module);
    vm.trace_collections();
    jit.trace_collections();
    for &(input, expected) in cases {
        let args = vec![Value::U32(input)];
        assert_eq!(
            vm.call_by_name(name, args.clone()).expect("vm"),
            Value::U32(expected)
        );
        assert_eq!(
            jit.call_by_name(name, args).expect("jit"),
            Value::U32(expected)
        );
        let (count, released) = jit.collection_releases().expect("complete JIT history");
        assert_eq!(
            (count, released.as_slice()),
            vm.collection_releases().expect("VM history")
        );
        let mut ids = released
            .into_iter()
            .map(|id| match id {
                slime_vm::value::CollectionId::Table(i) => i,
                other => panic!("unexpected identity {other:?}"),
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, (1..=count).collect::<Vec<_>>(), "input {input}");
    }
}

#[test]
fn scoped_generic_receiver_and_borrowed_vec_keep_their_owners() {
    let module = checked(
        r#"
struct Batch { bytes: Vec<u8> }
struct Data { values: Vec<u32>, batches: Vec<Batch> }
fn count_slice(xs: [Batch]) -> usize { xs.len() }
fn forward(batches: Vec<Batch>) -> usize { count_slice(batches.as_slice()) }
trait Evaluator { fn eval(self, i: usize) -> u32 }
impl Evaluator for Data { fn eval(self, i: usize) -> u32 { self.values[i] } }
fn run<E: Evaluator>(eval: E) -> u64 {
    let sum = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = sum.fetch_add(eval.eval(0usize).to_u64()) }
        spawn { let _ = sum.fetch_add(eval.eval(1usize).to_u64()) }
        spawn { let _ = sum.fetch_add(eval.eval(2usize).to_u64()) }
        spawn { let _ = sum.fetch_add(eval.eval(3usize).to_u64()) }
    }
    sum.load()
}
fn inspect(data: Data) -> u32 {
    let count = AtomicU64.new(0u64)
    tasks {
        spawn {
            let scratch = String.from("local")
            tasks {
                spawn { count.store(count_slice(data.batches.as_slice()).to_u64()) }
            }
            assert scratch.len() == 5usize
        }
    }
    count.load().to_u32() + forward(data.batches).to_u32()
}
pub fn score(seed: u32) -> u32 {
    let mut values: Vec<u32> = Vec.new()
    values.push(seed)
    values.push(4u32)
    values.push(5u32)
    values.push(6u32)
    let mut batches: Vec<Batch> = Vec.new()
    batches.push(Batch { bytes: Vec.new() })
    let d = Data { values: values, batches: batches }
    run(d).to_u32() + inspect(d) + d.values[0usize]
}
"#,
    );
    parity(&module, "score", &[(0, 17), (4, 25), (21, 59)]);
    slime_llvm::emit_module(&module, &Default::default()).expect("LLVM task ABI");
}

#[test]
fn borrowed_collection_writes_still_require_exclusivity() {
    for body in [
        "xs.remove(0usize)",
        "xs.swap_remove(0usize)",
        "xs.as_mut_slice()",
    ] {
        let src = format!("fn bad(xs: Vec<u32>) {{ let _ = {body} }}");
        let err = compile_source_with_edition(&src, Edition::V05).expect_err("read-only");
        assert!(format!("{err:?}").contains("E0405"), "{err:?}");
    }
}

#[test]
fn payload_enum_clone_match_mutation_and_swap_remove_preserve_owners() {
    let module = checked(
        r#"
@derive(Clone, PartialEq)
enum Packet { Text(String), Bytes(Vec<u32>), Empty }
@derive(Clone, PartialEq)
struct Batch { packets: Vec<Packet>, name: String }
fn read(xs: [Packet], i: usize) -> u32 {
    match xs[i] {
        Packet.Text(s) => s.len().to_u32(),
        Packet.Bytes(v) => v[0usize],
        Packet.Empty => 0u32,
    }
}
fn observe(p: Packet) -> u32 {
    match p {
        Packet.Text(s) => s.len().to_u32(),
        Packet.Bytes(v) => v[0usize],
        Packet.Empty => 0u32,
    }
}
pub fn churn(seed: u32) -> u32 {
    let mut xs: Vec<Packet> = Vec.new()
    xs.push(Packet.Text(String.from("hello")))
    let mut v: Vec<u32> = Vec.new()
    v.push(seed)
    xs.push(Packet.Bytes(v))
    let first = read(xs.as_slice(), 0usize)
    assert observe(xs[0usize]) == first
    assert observe(xs[1usize]) == seed
    let direct = match xs[0usize] { .Text(s) => s.len().to_u32(), _ => 0u32 }
    assert direct == first
    xs.swap(0usize, 1usize)
    let batch = Batch { packets: xs, name: String.from("test") }
    let mut copy = batch.clone()
    assert batch == copy
    copy.name.push_str("!")
    assert copy != batch
    let mut nested: Vec<Vec<Packet>> = Vec.new()
    nested.push(batch.packets.clone())
    let Some(packet) = copy.packets.swap_remove(0usize) else { return 99u32 }
    assert packet == batch.packets[0usize]
    assert copy.packets.swap_remove(42usize).is_none()
    copy.packets.push(Packet.Empty)
    let more = copy.packets[0usize].clone()
    copy.packets.push(more)
    let mut work = copy.packets.clone()
    for turn in 0u32..(seed % 9u32) {
        let i = ((turn + seed) % 3u32).to_usize()
        let prior = work[i].clone()
        let removed = if turn % 2u32 == 0u32 { work.remove(i) } else { work.swap_remove(i) }
        let Some(item) = removed else { return 100u32 }
        assert prior == item
        work.push(item)
    }
    assert work.len() == 3usize
    let subtotal = first + read(copy.packets.as_slice(), 0usize) + read(nested[0usize].as_slice(), 0usize)
    subtotal + read(batch.packets.as_slice(), 0usize)
}
"#,
    );
    let cases: Vec<_> = (0..16).map(|i| (i * 137, 10 + i * 274)).collect();
    parity(&module, "churn", &cases);
    slime_llvm::emit_module(&module, &Default::default()).expect("LLVM enum ownership");
}

#[test]
fn derived_clone_cannot_duplicate_opaque_owners() {
    let src = "@derive(Clone) struct Owner { state: AtomicU64 }";
    let err = compile_source_with_edition(src, Edition::V05).expect_err("resource clone");
    assert!(format!("{err:?}").contains("E0208"), "{err:?}");
}

#[test]
fn indexed_payload_cannot_escape_as_an_owned_value() {
    let src = r#"
enum Packet { Text(String), Empty }
pub fn steal(xs: Vec<Packet>) -> String {
    match xs[0usize] { .Text(s) => s, .Empty => String.new() }
}
"#;
    let (hir, check) = compile_source_with_edition(src, Edition::V05).expect("check");
    let mut module = lower_to_mir("steal", &hir, &check).expect("lower");
    let err = verify_mir(&mut module).expect_err("borrow cannot transfer ownership");
    assert!(
        format!("{err:?}").contains("E_MOVE_OUT_OF_BORROW"),
        "{err:?}"
    );
}

#[test]
fn failed_workers_restore_parent_buffers_before_unwind() {
    use slime_cranelift::CraneliftError;
    use slime_mir::TrapCode;
    let module = checked(
        r#"
struct Data { xs: Vec<u32> }
fn workers(data: Data, mode: u32) -> u32 {
    let sum = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = sum.fetch_add(data.xs[0usize].to_u64()) }
        spawn { if mode == 1u32 { return 1i32 } }
        spawn {
            tasks {
                spawn { let _ = sum.fetch_add(data.xs[0usize].to_u64()) }
                spawn { if mode == 2u32 { let _ = sum.fetch_add(data.xs[1usize].to_u64()) } }
            }
        }
        spawn { let _ = sum.fetch_add(data.xs[0usize].to_u64()) }
    }
    data.xs[0usize] + sum.load().to_u32()
}
pub fn exercise(mode: u32) -> u32 {
    let mut xs: Vec<u32> = Vec.new()
    xs.push(13u32)
    workers(Data { xs: xs }, mode)
}
"#,
    );
    let mut jit = LiveSession::new(
        module,
        JitOptions {
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("compile workers");
    jit.trace_collections();
    for (i, mode) in [0, 1, 0, 2, 0, 1, 2, 0].into_iter().enumerate() {
        let result = jit.call_by_name("exercise", vec![Value::U32(mode)]);
        if mode == 0 {
            assert_eq!(result.expect("recover after join"), Value::U32(52));
        } else {
            assert!(
                matches!(
                    result,
                    Err(CraneliftError::Trap {
                        code: TrapCode::Panic,
                        ..
                    })
                ),
                "{result:?}"
            );
        }
        let (created, released) = jit.collection_releases().expect("complete history");
        assert_eq!(created as usize, i + 1);
        assert_eq!(released.len(), i + 1);
        assert_eq!(released[i], slime_vm::value::CollectionId::Table(created));
    }
}

#[test]
fn derived_byte_buffers_and_both_removal_orders() {
    let module = checked(
        r#"
@derive(Clone)
pub struct N { pub v: Vec<u8> }
pub fn copy(n: N) -> N { n.clone() }
pub fn sample(seed: u32) -> u32 {
    let mut bytes: Vec<u8> = Vec.new()
    bytes.push(17u8)
    let original = N { v: bytes }
    let mut other = copy(original)
    other.v.push(21u8)
    let mut rows: Vec<N> = Vec.new()
    rows.push(other)
    rows.push(copy(original))
    rows.push(copy(original))
    let Some(a) = rows.remove(0usize) else { return 1u32 }
    let Some(b) = rows.swap_remove(1usize) else { return 2u32 }
    assert a.v.len() == 2usize
    assert b.v.len() == 1usize
    assert original.v.len() == 1usize
    assert rows.len() == 1usize
    assert rows.remove(1usize).is_none()
    assert rows.swap_remove(1usize).is_none()
    let mut ids: Vec<u32> = Vec.new()
    for i in 0u32..5u32 { ids.push(i + seed) }
    let Some(x) = ids.remove(1usize) else { return 3u32 }
    assert x == seed + 1u32
    assert ids[1usize] == seed + 2u32
    let Some(y) = ids.swap_remove(0usize) else { return 4u32 }
    assert y == seed
    assert ids[0usize] == seed + 4u32
    assert ids[1usize] == seed + 2u32
    let mut labels: Vec<String> = Vec.new()
    assert labels.remove(0usize).is_none()
    assert labels.swap_remove(0usize).is_none()
    assert labels.last().is_none()
    labels.push(String.from("stable"))
    labels.push(String.from("last"))
    let Some(stable) = labels.remove(0usize) else { return 5u32 }
    let Some(last) = labels.swap_remove(0usize) else { return 6u32 }
    assert stable == "stable"
    assert last == "last"
    a.v[1usize].to_u32() + b.v[0usize].to_u32() + ids[2usize]
}
"#,
    );
    parity(&module, "sample", &[(0, 41), (7, 48), (92, 133)]);
    slime_llvm::emit_module(&module, &Default::default()).expect("LLVM removal");
}

#[test]
fn indexed_move_points_to_working_removal_methods() {
    let src = r#"
pub struct R { pub n: Vec<u8> }
pub fn first(v: Vec<R>) -> R { v[0usize] }
"#;
    let err = compile_source_with_edition(src, Edition::V05).expect_err("non-copy move");
    let diagnostic = format!("{err:?}");
    for part in ["E0401", "`remove`", "`swap_remove`"] {
        assert!(diagnostic.contains(part), "{diagnostic}");
    }
}

#[test]
fn by_value_options_preserve_payload_transfer_across_matches() {
    let m = checked(
        r#"
struct Profile { data: Vec<u32> }
fn profile(n: u32) -> Profile {
    let mut v: Vec<u32> = Vec.new()
    v.push(n)
    Profile { data: v }
}
fn select(p: Option<Profile>) -> Profile {
    match p { Some(item) => item, None => profile(11u32) }
}
fn inspect(p: Option<Profile>) -> u32 {
    match p {
        Some(item) => {
            assert !item.data.is_empty()
            let q = select(Some(item))
            q.data[0usize]
        },
        None => 0u32,
    }
}
pub fn sample(n: u32) -> u32 {
    let q = select(None)
    inspect(Some(profile(n))) + q.data[0usize]
}
"#,
    );
    parity(&m, "sample", &[(0, 11), (31, 42)]);
}
