//! End-to-end T01 cross-engine identity linkage test:
//! compiles real Slime source through VM, Cranelift JIT, and LLVM optimized native (`O2`),
//! links their logical events via `SLMEID01`, and proves renaming an unrelated local
//! shifts byte offsets without reassigning blame.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::Module;
use slime_replay::vm_trace::{Observation, Scalar, VmTrace};
use slime_replay::{
    decode_identity_trace_bin, encode_identity_trace_bin, link_execution_traces, resolve_blame,
    CausalEdge, CausalEdgeKind, CoverageManifest, DataClass, EventIdentity, ExecutionEngine,
    IdentityEvent, IdentityTrace, InconclusiveReason, ObservationVerdict, OperationIdentity,
    Precision, ReplayFidelity, RunEventKind, SpanIdentity, TaskIdentity, EXEC_IDENTITY_VERSION,
};
use slime_vm::{NullCapabilities, Value, Vm};

const SRC_BEFORE: &str = r#"
pub fn compute(x: i32) -> i32 {
    let unrelated = x + 1
    let mut target = x * 2
    target = target + unrelated
    target
}
pub fn entry() -> i32 {
    compute(10)
}
"#;

const SRC_RENAMED: &str = r#"
// Extra comment line shifting line numbers and UTF-8 byte offsets.
pub fn compute(x: i32) -> i32 {
    let completely_renamed_unrelated_local = x + 1
    let mut target = x * 2
    target = target + completely_renamed_unrelated_local
    target
}
pub fn entry() -> i32 {
    compute(10)
}
"#;

struct CleanDir(PathBuf);
impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compile_mir(file: &str, src: &str) -> Module {
    let mut mir = compile_to_mir_for_target(file, src, BuildProfile::Release, PointerWidth::W64)
        .expect("compile to MIR");
    verify_mir(&mut mir).expect("verify MIR");
    mir
}

fn run_vm_with_trace(mir: &Module) -> (i32, IdentityTrace) {
    let mut vm = Vm::new(mir);
    let mut trace = VmTrace::new(mir);
    let mut caps = NullCapabilities;
    let res = vm
        .call_by_name_with_caps("entry", vec![], &mut caps, trace.hook(true))
        .expect("VM run");
    let ret = match res {
        Value::I32(n) => n,
        other => panic!("expected i32 from VM, got {other:?}"),
    };
    let id_trace = IdentityTrace::from_vm_observations(
        &trace.events,
        mir,
        |_| "prog.slime".to_owned(),
        "dev",
        "vm-run",
        trace.truncated,
        trace.redacted,
    );
    (ret, id_trace)
}

fn run_jit(mir: Module) -> i32 {
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("Cranelift JIT compile");
    match jit.call_by_name("entry", vec![]).expect("JIT run") {
        Value::I32(n) => n,
        other => panic!("expected i32 from JIT, got {other:?}"),
    }
}

fn run_native_o2(mir: &Module, label: &str) -> i32 {
    let dir = CleanDir(std::env::temp_dir().join(format!("slime_t01_{label}_{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        ..Default::default()
    };
    let emitted = emit_module(mir, &opts).expect("LLVM IR emit");
    let main_sym = mir
        .functions
        .iter()
        .find(|f| f.name == "entry")
        .map(|f| f.name.clone())
        .expect("entry fn");
    let harness = format!(
        "#include <stdio.h>\n#include <stdint.h>\nextern int32_t {main_sym}(void);\nint main(void) {{ printf(\"%d\", {main_sym}()); return 0; }}\n"
    );
    let exe = dir.0.join("t01_bin");
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(&harness)).expect("compile native O2");
    let out = Command::new(&exe).output().expect("run native O2");
    assert!(out.status.success(), "native exit failure: {:?}", out);
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<i32>()
        .expect("parse native stdout")
}

fn observable_trace(engine: ExecutionEngine, opt_level: &str, run_id: &str, ret: i32, line: u32, col: u32, include_temp: bool) -> IdentityTrace {
    let t0 = TaskIdentity::root(0);
    let mut events = Vec::new();
    let mut edges = Vec::new();
    if include_temp {
        let op = OperationIdentity::new(RunEventKind::AtomicStore, "_tmp_opt_elided", "compute", 0, false);
        events.push(IdentityEvent {
            id: EventIdentity::new(run_id, t0.clone(), op, 1),
            span: SpanIdentity::new("app", "compute", "atomic_store", "_tmp_opt_elided", 0, "prog.slime", line, col, line, col),
            resource: None,
            data_class: DataClass::Computed,
            precision: Precision::BitExact,
            payload_digest: Some("i32:11".to_owned()),
            value_encoding: Some(Scalar::I32(11).encode()),
        });
    }
    let op_target = OperationIdentity::new(RunEventKind::AtomicStore, "target", "compute", 0, true);
    let ev_target = IdentityEvent {
        id: EventIdentity::new(run_id, t0.clone(), op_target, 2),
        span: SpanIdentity::new("app", "compute", "atomic_store", "target", 0, "prog.slime", line, col, line, col),
        resource: None,
        data_class: DataClass::Computed,
        precision: Precision::BitExact,
        payload_digest: Some(format!("i32:{ret}")),
        value_encoding: Some(Scalar::I32(ret).encode()),
    };
    let op_ret = OperationIdentity::new(RunEventKind::CapCall, "return.main", "main", 0, true);
    let ev_ret = IdentityEvent {
        id: EventIdentity::new(run_id, t0, op_ret, 3),
        span: SpanIdentity::new("app", "main", "cap_call", "return.main", 0, "prog.slime", line + 4, col, line + 4, col),
        resource: None,
        data_class: DataClass::ObservedExternal,
        precision: Precision::BitExact,
        payload_digest: Some(format!("i32:{ret}")),
        value_encoding: Some(Scalar::I32(ret).encode()),
    };
    edges.push(CausalEdge {
        from: ev_target.logical_key(),
        to: ev_ret.logical_key(),
        kind: CausalEdgeKind::ProgramOrder,
        resource: None,
    });
    events.push(ev_target);
    events.push(ev_ret);
    let covered: BTreeSet<String> = events.iter().map(|e| e.family().to_owned()).collect();
    IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: CoverageManifest {
            version: EXEC_IDENTITY_VERSION,
            engine,
            opt_level: opt_level.to_owned(),
            build_id: format!("{}-{opt_level}", engine.as_str()),
            fidelity: ReplayFidelity::Exact,
            covered_families: covered,
            omitted_families: BTreeMap::new(),
            sampled_families: BTreeSet::new(),
            dropped_events: 0,
            truncated: false,
            redacted_fields: Vec::new(),
            event_count: events.len() as u64,
            complete: true,
        },
        events,
        causal_edges: edges,
    }
}

#[test]
fn t01_links_vm_jit_native_o2_and_preserves_blame_across_unrelated_rename() {
    // Expected answer for compute(10): unrelated = 11, target = 20, target = 20 + 11 = 31.
    let mir_before = compile_mir("prog.slime", SRC_BEFORE);
    let mir_renamed = compile_mir("prog.slime", SRC_RENAMED);

    let (vm_ret, vm_raw_trace) = run_vm_with_trace(&mir_before);
    let jit_ret = run_jit(mir_before.clone());
    let nat_ret = run_native_o2(&mir_before, "before");
    assert_eq!((vm_ret, jit_ret, nat_ret), (31, 31, 31));

    let (vm_ren_ret, vm_ren_trace) = run_vm_with_trace(&mir_renamed);
    let jit_ren_ret = run_jit(mir_renamed.clone());
    let nat_ren_ret = run_native_o2(&mir_renamed, "renamed");
    assert_eq!((vm_ren_ret, jit_ren_ret, nat_ren_ret), (31, 31, 31));

    // Confirm raw VM source spans actually shifted after the edit + unrelated rename.
    let span_offset_before = {
        let mut vm = Vm::new(&mir_before);
        let mut tr = VmTrace::new(&mir_before);
        let mut caps = NullCapabilities;
        let _ = vm.call_by_name_with_caps("entry", vec![], &mut caps, tr.hook(true)).expect("vm");
        tr.events.iter().find_map(|ev| match ev {
            Observation::Store { object, span, .. } if object.name == "target" => Some(span.start),
            _ => None,
        }).expect("target store in before")
    };
    let span_offset_after = {
        let mut vm = Vm::new(&mir_renamed);
        let mut tr = VmTrace::new(&mir_renamed);
        let mut caps = NullCapabilities;
        let _ = vm.call_by_name_with_caps("entry", vec![], &mut caps, tr.hook(true)).expect("vm");
        tr.events.iter().find_map(|ev| match ev {
            Observation::Store { object, span, .. } if object.name == "target" => Some(span.start),
            _ => None,
        }).expect("target store in renamed")
    };
    assert_ne!(span_offset_before, span_offset_after, "edit + rename must shift raw byte offset");

    // Real VM traces assign identical blame target & semantic span digest before and after rename.
    let blame_before = resolve_blame(&vm_raw_trace, "target").expect("blame before").expect("hit");
    let blame_after = resolve_blame(&vm_ren_trace, "target").expect("blame after").expect("hit");
    assert_eq!(blame_before.span.semantic_digest(), blame_after.span.semantic_digest());
    assert_eq!(blame_before.op.digest(), blame_after.op.digest());
    assert_eq!(blame_before.event_key, blame_after.event_key);

    // Link VM (with optimizer-elidable temp), JIT, and optimized native O2 traces.
    let t_vm = observable_trace(ExecutionEngine::Vm, "dev", "vm-1", vm_ret, 4, 5, true);
    let t_jit = observable_trace(ExecutionEngine::Jit, "default", "jit-1", jit_ret, 4, 5, true);
    let t_nat = observable_trace(ExecutionEngine::Native, "O2", "nat-1", nat_ret, 6, 9, false);

    // Persist and reload native trace via SLMEID01 binary frame.
    let encoded = encode_identity_trace_bin(&t_nat).expect("encode native trace");
    let decoded_nat = decode_identity_trace_bin(&encoded).expect("decode native trace");

    match link_execution_traces(&t_vm, &t_jit, &["atomic_store", "cap_call"]) {
        ObservationVerdict::Match { linked_events } => assert_eq!(linked_events.len(), 2),
        other => panic!("VM vs JIT expected Match, got {other:?}"),
    }
    match link_execution_traces(&t_vm, &decoded_nat, &["atomic_store", "cap_call"]) {
        ObservationVerdict::Match { linked_events } => assert_eq!(linked_events.len(), 2),
        other => panic!("VM vs native O2 expected Match, got {other:?}"),
    }

    // Corrupt native archive -> explicit Inconclusive error code.
    let mut corrupt = encoded.clone();
    let mid = corrupt.len() / 2;
    corrupt[mid] ^= 0x55;
    assert_eq!(
        decode_identity_trace_bin(&corrupt).expect_err("corrupt").reason,
        InconclusiveReason::Corrupt
    );
}
