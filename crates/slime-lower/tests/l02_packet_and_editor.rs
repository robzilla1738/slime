#![allow(clippy::unwrap_used, missing_docs)]
//! L02 end-to-end zero-copy packet decoder, nested record editor, dynamic
//! dispatch, generic forwarding, closure, iterator, split-range, partial-move,
//! and loop-join tests across `slime-check`, `slime-lower`, VM, and Cranelift JIT.

use slime_check::{check_module_for_target_with_edition, Edition, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

fn compile_checked_and_verified(src: &str, name: &str) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "{name}: parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "{name}: HIR errors: {:?}",
        hir.diagnostics
    );
    let check = check_module_for_target_with_edition(&hir, PointerWidth::W64, Edition::V05);
    assert!(
        !check.diagnostics.has_errors(),
        "{name}: check errors: {:?}",
        check.diagnostics
    );
    let mut mir = lower_to_mir_with_profile(name, &hir, &check, BuildProfile::Dev)
        .unwrap_or_else(|diags| panic!("{name}: MIR lower failed: {diags:?}"));
    verify_mir(&mut mir).unwrap_or_else(|diags| panic!("{name}: MIR verify failed: {diags:?}"));
    mir
}

fn run_vm_and_jit_i32(src: &str, name: &str, expected: i32) {
    let mir = compile_checked_and_verified(src, name);
    let mut vm = Vm::new(&mir);
    let vm_val = vm
        .call_by_name("run", vec![])
        .unwrap_or_else(|e| panic!("{name}: VM error: {e:?}"));
    assert_eq!(vm_val, Value::I32(expected), "{name}: VM mismatch");

    let mut jit = LiveSession::new(
        mir,
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{name}: JIT compile error: {e:?}"));
    let jit_val = jit
        .call_by_name("run", vec![])
        .unwrap_or_else(|e| panic!("{name}: JIT error: {e:?}"));
    assert_eq!(jit_val, Value::I32(expected), "{name}: JIT mismatch");
}

#[test]
fn zero_copy_packet_decoder_runs_without_alloc_or_lifetimes() {
    let src = r#"
view struct Packet {
    kind: u8,
    payload: [u8],
}

@no_alloc
fn decode_packet(buf: [u8]) -> Option<Packet> {
    if buf.len() < 2usize {
        return None
    }
    Some(Packet {
        kind: buf[0usize],
        payload: buf[2usize..buf.len()],
    })
}

@no_alloc
fn checksum(data: [u8]) -> i32 {
    let mut acc = 0i32
    let mut i = 0usize
    while i < data.len() {
        acc += data[i].to_i32()
        i += 1usize
    }
    acc
}

@no_alloc
fn run() -> i32 {
    let raw: [u8; 6] = [7u8, 4u8, 10u8, 20u8, 30u8, 40u8]
    match decode_packet(raw[0usize..6usize]) {
        Some(pkt) => pkt.kind.to_i32() * 1000i32 + checksum(pkt.payload),
        None => -1i32,
    }
}
"#;
    run_vm_and_jit_i32(src, "zero_copy_packet_decoder", 7100);
}

#[test]
fn nested_record_editor_generic_id_split_ranges_and_loop_joins() {
    let src = r#"
struct Leaf {
    score: i32,
    label: String,
}

struct Branch {
    primary: Leaf,
    backup: Leaf,
}

fn id<T>(x: T) -> T {
    x
}

fn edit_branch(mut b: Branch, delta: i32) -> i32 {
    let p_tag = id(b.primary.label.as_str())
    let base = p_tag.len().to_i32()
    b.backup.score += delta + base
    b.primary.score + b.backup.score
}

fn split_sum(mut xs: [i32]) -> i32 {
    match xs.split_at_mut(2usize) {
        Some((mut left, mut right)) => {
            left[0usize] += 1i32
            right[0usize] += 2i32
            left[0usize] + left[1usize] + right[0usize] + right[1usize]
        }
        None => -1i32,
    }
}

fn loop_join_pick(a: str, b: str, count: i32) -> i32 {
    let mut cur = a
    let mut i = 0i32
    while i < count {
        if i % 2i32 == 0i32 {
            cur = b
        } else {
            cur = a
        }
        i += 1i32
    }
    cur.len().to_i32()
}

fn run() -> i32 {
    let mut br = Branch {
        primary: Leaf { score: 10i32, label: String.from("alpha") },
        backup: Leaf { score: 20i32, label: String.from("beta") },
    }
    let e = edit_branch(mut br, 5i32)

    let mut arr: [i32; 4] = [1i32, 2i32, 3i32, 4i32]
    let s = split_sum(mut arr)

    let l = loop_join_pick("hi", "world", 3i32)
    e * 100i32 + s * 10i32 + l
}
"#;
    // edit_branch: 10 + (20 + 5 + 5) = 40; split_sum: 2+2+5+4 = 13; loop_join_pick: i=0->b,1->a,2->b => 5
    run_vm_and_jit_i32(src, "nested_record_editor_and_loop_joins", 4135);
}

#[test]
fn dyn_dispatch_and_closures_with_views_run_with_parity() {
    let src = r#"
trait Meter {
    fn value(self) -> i32
}

struct Counter {
    n: i32,
}

impl Meter for Counter {
    fn value(self) -> i32 { self.n }
}

fn read_box(m: dyn Meter) -> i32 {
    m.value()
}

fn run() -> i32 {
    let c = Counter { n: 41i32 }
    let v = read_box(c)
    let mut bonus = 0i32
    let mut bump = |d: i32| { bonus += d }
    bump(1i32)
    v + bonus
}
"#;
    run_vm_and_jit_i32(src, "dyn_dispatch_and_closures", 42);
}

#[test]
fn tagged_variant_view_checks_clean_and_reports_lowering_status() {
    // Verify tagged variant holding a `view struct` passes check (and test MIR lowering).
    let src = r#"
view struct Header { tag: str, payload: [u8] }
enum Frame { Data(Header), Empty }

fn decode_frame(buf: [u8], tag_text: str) -> Frame from buf, tag_text {
    if buf.len() < 2usize {
        return Frame.Empty
    }
    Frame.Data(Header { tag: tag_text, payload: buf[2usize..buf.len()] })
}

fn run() -> i32 {
    let raw: [u8; 5] = [1u8, 2u8, 3u8, 4u8, 5u8]
    match decode_frame(raw[0usize..5usize], "hdr") {
        Frame.Data(h) => h.payload.len().to_i32(),
        Frame.Empty => -1i32,
    }
}
"#;
    run_vm_and_jit_i32(src, "tagged_variant_view", 3);
}
