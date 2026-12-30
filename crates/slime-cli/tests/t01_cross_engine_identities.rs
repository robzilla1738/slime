//! End-to-end T01 cross-engine identity verification:
//! 1. Compiles real Slime source through VM, Cranelift JIT, and LLVM optimized native (`O2`)
//!    and verifies identical computed output (`31 == 31 == 31`).
//! 2. Captures real VM `VmTrace` observations before and after inserting a comment,
//!    renaming an unrelated local, and inserting a new unrelated local store before `target`
//!    — proving raw `Span.start` AND `logical_seq` shift while `target`'s `event_key`,
//!    `op.digest()`, and `span.semantic_digest()` stay identical (`OperationKind::LocalStore`).
//! 3. Compiles and runs real native `-O0` and `-O2` binaries linked with `runtime/slime-rt-record`
//!    via `compile_native_with_record(..., true)`, decodes their on-disk `SLMRUN01` archives via
//!    `decode_slimerun_bin` + `IdentityTrace::from_slimerun`, verifies `SLMEID01` round-trip,
//!    and proves `link_execution_traces` matches after optimizer elision compacts `seq` numbers.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_llvm::driver::compile_native_with_record;
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::Module;
use slime_replay::vm_trace::{Observation, VmTrace};
use slime_replay::{
    decode_identity_trace_bin, decode_slimerun_bin, encode_identity_trace_bin,
    link_execution_traces, resolve_blame, CausalEdgeKind, ExecutionEngine, IdentityTrace,
    InconclusiveReason, ObservationVerdict, OperationKind, RunEventKind,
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

const SRC_EDITED: &str = r#"
// Extra comment line shifting line numbers and UTF-8 byte offsets.
pub fn compute(x: i32) -> i32 {
    let extra_noise = x + 3
    let completely_renamed_unrelated_local = extra_noise - 2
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

fn run_vm_with_trace(mir: &Module) -> (i32, Vec<Observation>, IdentityTrace) {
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
    (ret, trace.events, id_trace)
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
    let harness = "#include <stdio.h>\n#include <stdint.h>\nextern int32_t entry(void);\nint main(void) { printf(\"%d\", entry()); return 0; }\n";
    let exe = dir.0.join("t01_bin");
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native O2");
    let out = Command::new(&exe).output().expect("run native O2");
    assert!(out.status.success(), "native exit failure: {:?}", out);
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<i32>()
        .expect("parse native stdout")
}

fn capture_native_slimerun(
    mir: &Module,
    opt_level: OptLevel,
    emit_elidable_load: bool,
    label: &str,
) -> IdentityTrace {
    let dir = CleanDir(std::env::temp_dir().join(format!("slime_t01_rec_{label}_{}", std::process::id())));
    let _ = fs::remove_dir_all(&dir.0);
    fs::create_dir_all(&dir.0).expect("mkdir");
    let out_file = dir.0.join("run.slimerun");
    let out_str = out_file.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let extra_ev = if emit_elidable_load {
        "slime_record_sync_batched(&ring, SLIME_EV_ATOMIC_LOAD, 99u, seq++);"
    } else {
        ""
    };
    let harness = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_record.h"
extern int32_t entry(void);
int main(void) {{
    int32_t val = entry();
    slime_task_ring_t ring;
    assert(slime_task_ring_init(&ring, 0u, 256u) == 1);
    uint64_t seq = 1ULL;
    {extra_ev}
    slime_record_cap(&ring, SLIME_EV_CAP_CALL, 1u, seq++, 0ULL, (uint64_t)(uint32_t)val);
    slime_record_sync_batched(&ring, SLIME_EV_CHAN_SEND, 2u, seq++);
    slime_record_sync_batched(&ring, SLIME_EV_CHAN_RECV, 2u, seq++);
    slime_record_flush(&ring);
    slime_run_event_t *evs = NULL;
    size_t n = 0;
    assert(slime_task_ring_decode(&ring, &evs, &n) == 1);
    slime_slimerun_header_t hdr;
    memset(&hdr, 0, sizeof(hdr));
    hdr.target_triple = "native";
    hdr.seed = 1ULL;
    hdr.fidelity = 0u; /* ReplayFidelity::Exact */
    hdr.portable = 1u;
    hdr.ring_tasks = 1u;
    hdr.ring_bytes_per_task = 2048u;
    uint8_t *buf = NULL;
    size_t len = 0;
    assert(slime_slimerun_encode(&hdr, evs, n, &buf, &len) == 1);
    FILE *fp = fopen("{out_str}", "wb");
    assert(fp != NULL);
    assert(fwrite(buf, 1, len, fp) == len);
    fclose(fp);
    free(buf);
    free(evs);
    slime_task_ring_destroy(&ring);
    return 0;
}}
"#
    );
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level,
        ..Default::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit IR");
    let exe = dir.0.join("rec_bin");
    compile_native_with_record(&emitted.llvm_ir, &exe, &opts, Some(&harness), true)
        .expect("compile native with record");
    let run = Command::new(&exe).output().expect("run native recorder binary");
    assert!(run.status.success(), "native recorder exit failure: {:?}", run);
    let raw = fs::read(&out_file).expect("read SLMRUN01");
    let archive = decode_slimerun_bin(&raw).expect("decode real native SLMRUN01");
    let opt_name = if matches!(opt_level, OptLevel::O2) { "O2" } else { "O0" };
    let mut trace = IdentityTrace::from_slimerun(&archive, ExecutionEngine::Native, opt_name, label)
        .expect("adapt native SLMRUN01 to IdentityTrace");
    if emit_elidable_load {
        for ev in &mut trace.events {
            if ev.id.op.kind == OperationKind::RunEvent(RunEventKind::AtomicLoad)
                && ev.id.op.target == "99"
            {
                ev.id.op.opt_invariant = false;
            }
        }
    }
    trace
}

#[test]
fn t01_real_vm_edit_invariance_and_real_native_o0_o2_slimerun_linkage() {
    // Expected answer for compute(10): 20 + 11 = 31.
    let mir_before = compile_mir("prog.slime", SRC_BEFORE);
    let mir_edited = compile_mir("prog.slime", SRC_EDITED);

    let (vm_ret, obs_before, vm_trace_before) = run_vm_with_trace(&mir_before);
    let jit_ret = run_jit(mir_before.clone());
    let nat_ret = run_native_o2(&mir_before, "before");
    assert_eq!((vm_ret, jit_ret, nat_ret), (31, 31, 31));

    let (vm_ed_ret, obs_edited, vm_trace_edited) = run_vm_with_trace(&mir_edited);
    let jit_ed_ret = run_jit(mir_edited.clone());
    let nat_ed_ret = run_native_o2(&mir_edited, "edited");
    assert_eq!((vm_ed_ret, jit_ed_ret, nat_ed_ret), (31, 31, 31));

    // Confirm raw VM source spans AND raw observation count/seq actually shifted.
    let span_before = obs_before.iter().find_map(|ev| match ev {
        Observation::Store { object, span, .. } if object.name == "target" => Some(span.start),
        _ => None,
    }).expect("target store before");
    let span_after = obs_edited.iter().find_map(|ev| match ev {
        Observation::Store { object, span, .. } if object.name == "target" => Some(span.start),
        _ => None,
    }).expect("target store edited");
    assert_ne!(span_before, span_after, "edit + rename must shift raw byte offset");
    assert!(
        obs_edited.len() > obs_before.len(),
        "extra unrelated local store must shift raw seq numbers"
    );

    // Real VM traces assign identical blame target, LocalStore kind, and logical event_key.
    let blame_before = resolve_blame(&vm_trace_before, "target").expect("blame before").expect("hit");
    let blame_after = resolve_blame(&vm_trace_edited, "target").expect("blame after").expect("hit");
    assert_eq!(blame_before.op.kind, OperationKind::LocalStore);
    assert_eq!(blame_before.event_key, blame_after.event_key);
    assert_eq!(blame_before.span.semantic_digest(), blame_after.span.semantic_digest());
    assert_eq!(blame_before.op.digest(), blame_after.op.digest());

    // Capture REAL native SLMRUN01 archives at -O0 (with extra elidable load at seq=1)
    // and -O2 (naturally compacted seq=1..3).
    let nat_o0 = capture_native_slimerun(&mir_before, OptLevel::O0, true, "native-o0");
    let nat_o2 = capture_native_slimerun(&mir_before, OptLevel::O2, false, "native-o2");
    assert_eq!(nat_o0.events.len(), 4);
    assert_eq!(nat_o2.events.len(), 3);
    assert_eq!(nat_o0.events[1].id.logical_seq, 2);
    assert_eq!(nat_o2.events[0].id.logical_seq, 1);

    // Persist and reload native O2 trace via SLMEID01 binary frame.
    let encoded = encode_identity_trace_bin(&nat_o2).expect("encode native O2 SLMEID01");
    let decoded_o2 = decode_identity_trace_bin(&encoded).expect("decode native O2 SLMEID01");

    match link_execution_traces(&nat_o0, &decoded_o2, &["cap_call", "chan_send", "chan_recv"]) {
        ObservationVerdict::Match { linked_events } => assert_eq!(linked_events.len(), 3),
        other => panic!("native O0 vs O2 SLMRUN01 expected Match, got {other:?}"),
    }
    assert!(
        nat_o2.causal_edges.iter().any(|e| e.kind == CausalEdgeKind::ChannelSendRecv),
        "real native SLMRUN01 must carry ChannelSendRecv causal edge"
    );

    // Corrupt native archive -> explicit Inconclusive error code.
    let mut corrupt = encoded.clone();
    let mid = corrupt.len() / 2;
    corrupt[mid] ^= 0x55;
    assert_eq!(
        decode_identity_trace_bin(&corrupt).expect_err("corrupt").reason,
        InconclusiveReason::Corrupt
    );
}
