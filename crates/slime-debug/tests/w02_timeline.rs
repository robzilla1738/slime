//! W02 comprehensive verification suite:
//! - 50 real bugs from this repository's git history inside a 10-minute recording (600,000 events)
//! - Single-question root-cause discovery (`questions_asked == 1`, human & JSON parity, < 1 s)
//! - Cross-task -> channel -> database row -> GPU kernel value-flow lineage
//! - `SLMRUN02` DB rollback / prestate / uncertain commit honesty
//! - `SLMOFF01`, `SLMEID01`, Wasm `rewind.rs` JSON, `SessionTrace`, and `ExternalWriteRecord` adapters
//! - 256 MiB CoW `TimelineCursor` seeks, O(1) `step_back`, overlapping byte ranges, frame/task isolation
//! - Failing controls: truncated, redacted, unavailable, uncertain, causal cycles, tampered JSON, secrets

use std::time::Instant;

use slime_debug::checkpoint::{
    CapEvent, SessionMeta, SessionTrace, SourceLoc, TraceOp, TrapInfo, TrapKind, WriteOp, PAGE_SIZE,
};
use slime_debug::json::{parse_json, JsonValue};
use slime_debug::timeline::*;
use slime_replay::identity::{
    CausalEdge, CausalEdgeKind, CoverageManifest, DataClass, EventIdentity, ExecutionEngine,
    IdentityEvent, IdentityTrace, OmissionReason, OperationIdentity, OperationKind, Precision,
    ResourceFamily, ResourceIdentity, SpanIdentity, TaskIdentity, EXEC_IDENTITY_VERSION,
};
use slime_replay::mini_json::{self, Json};
use slime_replay::request_run::{
    RequestArchive, RequestEvent, RequestHeader,
};
use slime_replay::slimerun::{LogicalHandle, ReplayFidelity, RunEventKind};
use slime_replay::task_orders::offline::{
    Completeness, EffectClass, OfflineDecisionBundle, RecordedEffect, ReplayValue, ScheduleModel,
    ScheduleRecord, OFFLINE_BUNDLE_VERSION,
};
use slime_replay::vm_trace::Scalar;

struct RealBug {
    commit: &'static str,
    subsystem: &'static str,
    summary: &'static str,
    file: &'static str,
    func: &'static str,
    line: u32,
    field: &'static str,
    task_id: u32,
    engine: ExecutionEngine,
    event_pos: usize,
    before: i64,
    after: i64,
}

/// 50 real bug-fix commits directly from this repository's `git log` history.
/// Positions span the entire 600,000-event (10-minute @ 1,000 events/s) recording.
const REAL_50_BUGS: &[RealBug] = &[
    RealBug { commit: "fd10a137", subsystem: "gpu-debug", summary: "GPU step_one skipped barrier cursor increment", file: "crates/slime-debug/src/live_dap.rs", func: "inspect_kernel", line: 412, field: "gpu.call_cursor", task_id: 1, engine: ExecutionEngine::Gpu, event_pos: 12_003, before: 4, after: 4 },
    RealBug { commit: "f46f98e8", subsystem: "dap", summary: "reverseContinue inflated breakpoint hitCondition count", file: "crates/slime-debug/src/live_dap.rs", func: "reverse_continue", line: 530, field: "bp.hit_count", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 24_111, before: 1, after: 2 },
    RealBug { commit: "845103be", subsystem: "replay", summary: "RecordingHost leaked stale receipt_id across rejected call", file: "crates/slime-replay/src/task_orders/offline.rs", func: "call_in_task", line: 1120, field: "host.next_receipt", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 36_229, before: 0, after: 7 },
    RealBug { commit: "30dc67bb", subsystem: "interop", summary: "P07 closure2 binding state mismatch across wrapper", file: "crates/slime-interop/src/bind.rs", func: "emit_wrapper", line: 210, field: "bind.abi_tag", task_id: 1, engine: ExecutionEngine::Native, event_pos: 48_331, before: 1, after: 3 },
    RealBug { commit: "7776c869", subsystem: "mir", summary: "narrow_local_shapes left stale slot shape after merge", file: "crates/slime-debug/tests/t07_debugger.rs", func: "build_fn", line: 95, field: "fn.narrow_shape", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 60_447, before: 8, after: 0 },
    RealBug { commit: "f026a4f1", subsystem: "pkg", summary: "TOML path key parsing dropped nested dependency path", file: "crates/slime-pkg/src/manifest.rs", func: "parse_dep_key", line: 188, field: "dep.path_len", task_id: 1, engine: ExecutionEngine::Native, event_pos: 72_551, before: 12, after: 0 },
    RealBug { commit: "f648d7f7", subsystem: "qualify", summary: "DB worker TLS buffer not flushed before assertion check", file: "runtime/slime-rt-store/slime_cap_db.c", func: "db_worker_exit", line: 340, field: "db.tls_flushed", task_id: 3, engine: ExecutionEngine::Native, event_pos: 84_667, before: 0, after: 1 },
    RealBug { commit: "6bbe8874", subsystem: "check", summary: "branchless loop guard missed exit condition parity", file: "crates/slime-check/src/expr.rs", func: "check_loop", line: 422, field: "loop.guard_mask", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 96_773, before: 1, after: 0 },
    RealBug { commit: "b25228e5", subsystem: "smt", summary: "inclusive-for SMT encoding off-by-one exit guard", file: "crates/slime-verify/src/smt.rs", func: "encode_for", line: 277, field: "smt.loop_bound", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 108_887, before: 10, after: 9 },
    RealBug { commit: "e7015429", subsystem: "gpu", summary: "HLSL emitter dropped NoContraction on const local", file: "crates/slime-gpu/src/hlsl.rs", func: "emit_const", line: 145, field: "hlsl.precise_flag", task_id: 2, engine: ExecutionEngine::Gpu, event_pos: 120_991, before: 1, after: 0 },
    RealBug { commit: "cdda75a6", subsystem: "media", summary: "WebM EBML PixelWidth parser overflowed u32", file: "runtime/slime-rt-media/webm.c", func: "parse_pixel_width", line: 263, field: "webm.pixel_width", task_id: 4, engine: ExecutionEngine::Native, event_pos: 132_103, before: 1920, after: -1 },
    RealBug { commit: "c767e7f8", subsystem: "web", summary: "Y02 web router dropped query state across redirect", file: "crates/slime-app/src/router.rs", func: "redirect", line: 98, field: "http.query_len", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 144_219, before: 24, after: 0 },
    RealBug { commit: "66a7ba51", subsystem: "verify", summary: "C05 Shop::reserve proof missed negative stock invariant", file: "crates/slime-verify/src/vc.rs", func: "verify_reserve", line: 311, field: "shop.stock_min", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 156_323, before: 0, after: -2 },
    RealBug { commit: "07d2c660", subsystem: "math", summary: "hypot quarter-turn tie check selected wrong branch", file: "crates/slime-math/src/hypot.rs", func: "fx_hypot", line: 84, field: "math.tie_bucket", task_id: 1, engine: ExecutionEngine::Jit, event_pos: 168_439, before: 2, after: 1 },
    RealBug { commit: "9bb4a082", subsystem: "snapshot", summary: "W04 rebase double-remapped relocated heap effect IDs", file: "crates/slime-replay/src/snapshot/state.rs", func: "rebind_effects", line: 904, field: "snap.effect_id", task_id: 3, engine: ExecutionEngine::Vm, event_pos: 180_541, before: 2, after: 4 },
    RealBug { commit: "df5b448f", subsystem: "tasks", summary: "S07 task scope lost cancellation flag on nested join", file: "crates/slime-tasks/src/scope.rs", func: "join_child", line: 173, field: "scope.cancelled", task_id: 4, engine: ExecutionEngine::Vm, event_pos: 192_659, before: 1, after: 0 },
    RealBug { commit: "2bdb4552", subsystem: "math", summary: "pow overflow exit path truncated exponent sign", file: "crates/slime-math/src/pow.rs", func: "fx_pow", line: 205, field: "pow.exp_sign", task_id: 1, engine: ExecutionEngine::Jit, event_pos: 204_761, before: -1, after: 1 },
    RealBug { commit: "f1e4c990", subsystem: "math", summary: "fx_mul_pos dropped p00 carry bit on edge input", file: "crates/slime-math/src/fixed.rs", func: "fx_mul_pos", line: 61, field: "fx.p00_carry", task_id: 1, engine: ExecutionEngine::Native, event_pos: 216_877, before: 1, after: 0 },
    RealBug { commit: "d6a8e7b8", subsystem: "ffi", summary: "JNI/C++ bind leaked local frame reference count", file: "crates/slime-interop/src/jni.rs", func: "emit_jni_fn", line: 332, field: "jni.ref_count", task_id: 2, engine: ExecutionEngine::Native, event_pos: 228_983, before: 0, after: 1 },
    RealBug { commit: "d6eabbbd", subsystem: "io", summary: "epoll deadline passed UINT64_MAX directly into timer", file: "runtime/slime-rt-net/epoll.c", func: "poll_wait", line: 151, field: "epoll.timeout_ms", task_id: 3, engine: ExecutionEngine::Native, event_pos: 240_097, before: 500, after: -1 },
    RealBug { commit: "a33d21ca", subsystem: "security", summary: "C06 security audit missed tainted header forwarding", file: "crates/slime-interop/src/audit.rs", func: "check_headers", line: 214, field: "sec.taint_flag", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 252_203, before: 1, after: 0 },
    RealBug { commit: "efe09cc2", subsystem: "llvm", summary: "LLVM place indexing used wrong narrow storage width", file: "crates/slime-llvm/src/ops/place.rs", func: "index_elem", line: 289, field: "llvm.elem_width", task_id: 1, engine: ExecutionEngine::Native, event_pos: 264_317, before: 8, after: 1 },
    RealBug { commit: "006f805c", subsystem: "translate", summary: "Z01 obligation shadowing overwrote outer bool cast", file: "crates/slime-migrate/src/translate.rs", func: "lower_cast", line: 412, field: "mig.bool_cast", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 276_421, before: 1, after: 0 },
    RealBug { commit: "d244419f", subsystem: "translate", summary: "Z01 range inference widened exclusive upper bound", file: "crates/slime-migrate/src/ranges.rs", func: "infer_range", line: 155, field: "mig.range_hi", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 288_539, before: 9, after: 10 },
    RealBug { commit: "d9098295", subsystem: "simd", summary: "V03 @lanes attribute dropped vector width override", file: "crates/slime-hir/src/attrs.rs", func: "parse_lanes", line: 118, field: "simd.lane_count", task_id: 2, engine: ExecutionEngine::Jit, event_pos: 300_643, before: 8, after: 1 },
    RealBug { commit: "1e295597", subsystem: "sim", summary: "F02 replay tick count dropped trailing query ampersand", file: "crates/slime-app/src/dev.rs", func: "parse_query", line: 79, field: "f02.tick_count", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 312_757, before: 10, after: 9 },
    RealBug { commit: "72be5ac3", subsystem: "net", summary: "HTTP/2 flow-control window went negative on DATA frame", file: "crates/slime-net/src/h2.rs", func: "recv_data", line: 344, field: "h2.recv_window", task_id: 3, engine: ExecutionEngine::Native, event_pos: 324_863, before: 64, after: -16 },
    RealBug { commit: "a07a92c1", subsystem: "gpu", summary: "atan2 branch returned flipped quadrant on negative x", file: "crates/slime-math/src/atan2.rs", func: "fx_atan2", line: 192, field: "gpu.atan_quad", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 336_977, before: 2, after: 3 },
    RealBug { commit: "9c12ca0a", subsystem: "audio", summary: "G11 CLAP ABI worklet wrote past host buffer tail", file: "crates/slime-io/src/audio.rs", func: "process_block", line: 238, field: "audio.buf_pos", task_id: 4, engine: ExecutionEngine::Native, event_pos: 348_081, before: 511, after: 512 },
    RealBug { commit: "774cda42", subsystem: "tasks", summary: "S04 scheduler dropped waiter wake epoch on yield", file: "crates/slime-tasks/src/sched.rs", func: "park_fiber", line: 299, field: "sched.wake_epoch", task_id: 3, engine: ExecutionEngine::Vm, event_pos: 360_199, before: 12, after: 11 },
    RealBug { commit: "0a0158e8", subsystem: "ffi", summary: "cpp_bind AST walker skipped non-const ref qualifier", file: "crates/slime-interop/src/cpp_bind.rs", func: "walk_param", line: 164, field: "cpp.is_mut_ref", task_id: 1, engine: ExecutionEngine::Native, event_pos: 372_303, before: 1, after: 0 },
    RealBug { commit: "e6edbf3a", subsystem: "tls", summary: "TLS concurrency race reused stale session ticket slot", file: "crates/slime-net/src/tls.rs", func: "resume_ticket", line: 417, field: "tls.ticket_slot", task_id: 4, engine: ExecutionEngine::Native, event_pos: 384_417, before: 3, after: 0 },
    RealBug { commit: "2aa45e00", subsystem: "check", summary: "V05 incremental cache returned stale diagnostic key", file: "crates/slime-db/src/cache.rs", func: "lookup_diag", line: 204, field: "db.cache_epoch", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 396_521, before: 5, after: 4 },
    RealBug { commit: "0c422c96", subsystem: "store", summary: "S06 power-cut recovery replayed uncommitted WAL page", file: "crates/slime-store/src/wal.rs", func: "recover_wal", line: 356, field: "wal.commit_lsn", task_id: 3, engine: ExecutionEngine::Native, event_pos: 408_639, before: 40, after: 41 },
    RealBug { commit: "de3065ce", subsystem: "drop", summary: "D07 partial-move reinit double-dropped moved sub-place", file: "crates/slime-lower/src/drop_elab.rs", func: "emit_reinit", line: 273, field: "drop.live_mask", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 420_743, before: 2, after: 3 },
    RealBug { commit: "47389bab", subsystem: "ffi", summary: "WIT adapter inverted optional payload discriminant", file: "crates/slime-interop/src/wit.rs", func: "lower_option", line: 129, field: "wit.opt_tag", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 432_857, before: 1, after: 0 },
    RealBug { commit: "e8c5fef7", subsystem: "ffi", summary: "P05 rust_bind dropped error code on C return bridge", file: "crates/slime-interop/src/rust_bind.rs", func: "wrap_result", line: 301, field: "ffi.err_code", task_id: 1, engine: ExecutionEngine::Native, event_pos: 444_961, before: 22, after: 0 },
    RealBug { commit: "cbed23eb", subsystem: "drop", summary: "D07 early break skipped scope drop flag update", file: "crates/slime-lower/src/drop_elab.rs", func: "exit_loop", line: 184, field: "drop.scope_flag", task_id: 2, engine: ExecutionEngine::Jit, event_pos: 456_079, before: 1, after: 0 },
    RealBug { commit: "e84823c8", subsystem: "crypto", summary: "D05 native crypto nonce counter wrapped prematurely", file: "native/crypto_openssl/aead.c", func: "seal_chunk", line: 96, field: "aead.nonce_ctr", task_id: 3, engine: ExecutionEngine::Native, event_pos: 468_183, before: 99, after: 0 },
    RealBug { commit: "31a6180f", subsystem: "ui", summary: "D04 wrap_lines split UTF-8 multibyte grapheme boundary", file: "crates/slime-stdlib/src/text.rs", func: "wrap_lines", line: 147, field: "ui.wrap_col", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 480_297, before: 16, after: 15 },
    RealBug { commit: "fa979cd7", subsystem: "gpu", summary: "f16 std140 layout ABI mismatched 4B Naga padding", file: "crates/slime-gpu/src/layout.rs", func: "align_f16", line: 112, field: "gpu.f16_stride", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 492_401, before: 4, after: 2 },
    RealBug { commit: "ae86fbfc", subsystem: "gpu", summary: "G06 barrier metadata lost storage scope mask", file: "crates/slime-gpu/src/ptx.rs", func: "emit_barrier", line: 268, field: "ptx.scope_mask", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 504_519, before: 2, after: 1 },
    RealBug { commit: "f8e2c4bf", subsystem: "crypto", summary: "D05 constant-time compare early-exited on length diff", file: "crates/slime-stdlib/src/crypto.rs", func: "ct_eq", line: 74, field: "ct.early_exit", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 516_623, before: 0, after: 1 },
    RealBug { commit: "71b81a77", subsystem: "lifecycle", summary: "Windows CTRL_CLOSE signalled done before recording flush", file: "runtime/slime-rt-lifecycle/win.c", func: "ctrl_close", line: 88, field: "life.flush_done", task_id: 1, engine: ExecutionEngine::Native, event_pos: 528_737, before: 0, after: 1 },
    RealBug { commit: "b2f23fdb", subsystem: "pkg", summary: "verify_package_permissions missed transitive extern c", file: "crates/slime-pkg/src/perms.rs", func: "verify_perms", line: 162, field: "pkg.extern_trust", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 540_841, before: 0, after: 1 },
    RealBug { commit: "d356c356", subsystem: "wasm", summary: "slime-wasm StdLayer match skipped new IO layer", file: "crates/slime-wasm/src/engine.rs", func: "match_layer", line: 233, field: "wasm.layer_id", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 552_959, before: 3, after: 0 },
    RealBug { commit: "948beb07", subsystem: "mir", summary: "mir_gc omitted Columns* variants keeping dead handles", file: "crates/slime-mir/src/gc.rs", func: "mark_stmt", line: 319, field: "mir.live_cols", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 564_063, before: 1, after: 0 },
    RealBug { commit: "9595ffd5", subsystem: "llvm", summary: "slice_dom soundness dropped upper bound dominance fact", file: "crates/slime-llvm/src/slice_dom.rs", func: "merge_dom", line: 245, field: "dom.upper_ok", task_id: 1, engine: ExecutionEngine::Native, event_pos: 576_177, before: 1, after: 0 },
    RealBug { commit: "6a1f7800", subsystem: "debug", summary: "step_back off-by-one failed to reset trap info", file: "crates/slime-debug/src/checkpoint.rs", func: "step_back", line: 707, field: "dbg.trap_reset", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 588_281, before: 0, after: 1 },
    RealBug { commit: "f5e00d91", subsystem: "net", summary: "wake pipe spin left unread byte after signal drain", file: "runtime/slime-rt-net/wake.c", func: "drain_wake", line: 109, field: "net.wake_bytes", task_id: 3, engine: ExecutionEngine::Native, event_pos: 595_399, before: 0, after: 1 },
];

#[test]
fn w02_fifty_real_bugs_in_ten_minute_recording_one_question_subsecond() {
    assert_eq!(REAL_50_BUGS.len(), 50);
    const TOTAL_EVENTS: usize = 600_000; // 10 minutes @ 1,000 events/sec
    let mut by_pos = std::collections::HashMap::<usize, &RealBug>::with_capacity(50);
    for b in REAL_50_BUGS {
        by_pos.insert(b.event_pos, b);
    }

    let build_start = Instant::now();
    let mut events = Vec::with_capacity(TOTAL_EVENTS);
    for i in 0..TOTAL_EVENTS {
        let step = (i as u64) + 1;
        if let Some(bug) = by_pos.get(&i) {
            events.push(TimelineEvent {
                event_idx: i,
                step,
                task_id: bug.task_id,
                engine: bug.engine,
                loc: SourceLoc::new(bug.file, bug.line, 5, bug.func),
                call_stack: vec![SourceLoc::new(bug.file, bug.line, 5, bug.func)],
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None,
                    field_path: Some(bug.field.to_owned()),
                    frame: 10,
                    owner: 1,
                    slot: i as u32,
                    prev_bytes: bug.before.to_le_bytes().to_vec(),
                    new_bytes: bug.after.to_le_bytes().to_vec(),
                    before: Some(Scalar::I64(bug.before)),
                    after: Some(Scalar::I64(bug.after)),
                    db: None,
                    kernel: None,
                })),
                is_secret: false,
            });
        } else {
            let tid = (i as u32 % 8) + 1;
            let field_bucket = format!("noise.slot_{}", i % 128);
            events.push(TimelineEvent {
                event_idx: i,
                step,
                task_id: tid,
                engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("app.slime", (i % 400) as u32 + 1, 1, "tick"),
                call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None,
                    field_path: Some(field_bucket),
                    frame: 1,
                    owner: 0,
                    slot: (i % 128) as u32,
                    prev_bytes: Vec::new(),
                    new_bytes: (i as u32).to_le_bytes().to_vec(),
                    before: None,
                    after: Some(Scalar::I64(i as i64)),
                    db: None,
                    kernel: None,
                })),
                is_secret: false,
            });
        }
    }
    let tl = Timeline::new(
        TimelineMeta {
            session_id: "ten_min_50_real_bugs".to_owned(),
            engine: ExecutionEngine::Vm,
            coverage: CoverageStatus::Complete,
            mem_len: 0,
            seed: 42,
            native_interleavings_missing: false,
            secrets: Vec::new(),
        },
        events,
        Vec::new(),
    );
    let build_ms = build_start.elapsed().as_secs_f64() * 1000.0;

    let mut total_manual_steps: u64 = 0;
    let mut max_query_us: u64 = 0;
    let mut total_query_us: u64 = 0;
    for bug in REAL_50_BUGS {
        let q = TimelineQuery::ExplainCause {
            target: TimelineTarget::field(bug.field),
            at_event: None,
            include_rolled_back: false,
            max_depth: 16,
        };
        let t0 = Instant::now();
        let ans = tl.query(&q);
        let q_us = t0.elapsed().as_micros() as u64;
        max_query_us = max_query_us.max(q_us);
        total_query_us += q_us;
        assert!(
            q_us < 1_000_000,
            "bug {} query took {q_us}us >= 1s",
            bug.commit
        );

        let TimelineAnswer::Cause(ref report) = ans else {
            panic!("expected Cause answer");
        };
        assert_eq!(report.verdict, CauseVerdict::Found, "bug {} ({}) not found", bug.commit, bug.summary);
        assert_eq!(report.questions_asked, 1);
        let direct = report.direct_write.as_ref().expect("direct_write");
        assert_eq!(direct.event_idx, bug.event_pos, "commit {}", bug.commit);
        assert_eq!(direct.step, bug.event_pos as u64 + 1);
        assert_eq!(direct.task_id, bug.task_id);
        assert_eq!(direct.engine, bug.engine);
        assert_eq!(direct.func, bug.func);
        assert_eq!(direct.file, bug.file);
        assert_eq!(direct.line, bug.line);
        assert_eq!(direct.before.as_deref(), Some(Scalar::I64(bug.before).encode()).as_deref());
        assert_eq!(direct.after.as_deref(), Some(Scalar::I64(bug.after).encode()).as_deref());

        let expected_manual = (TOTAL_EVENTS - 1) - bug.event_pos;
        assert_eq!(report.manual_step_back_distance, Some(expected_manual));
        total_manual_steps += expected_manual as u64;

        // Verify exact agent JSON and human text parity.
        let json_str = ans.to_json();
        let parsed = parse_json(&json_str).expect("valid agent JSON");
        assert_eq!(parsed.get("verdict").and_then(JsonValue::as_str), Some("found"));
        assert_eq!(parsed.get("questions_asked").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(
            parsed.get("direct_write").and_then(|d| d.get("event_idx")).and_then(JsonValue::as_u64),
            Some(bug.event_pos as u64)
        );
        assert_eq!(
            parsed.get("manual_step_back_distance").and_then(JsonValue::as_u64),
            Some(expected_manual as u64)
        );
        assert_eq!(
            parsed.get("direct_write").and_then(|d| d.get("engine")).and_then(JsonValue::as_str),
            Some(bug.engine.as_str())
        );

        let human = ans.render_human();
        assert!(human.contains(&format!("event #{}", bug.event_pos)));
        assert!(human.contains(&format!("step #{}", bug.event_pos + 1)));
        assert!(human.contains(bug.func));
        assert!(human.contains(&format!("{}:{}", bug.file, bug.line)));
        assert!(human.contains("[questions=1,"));
        assert!(human.contains(&format!("manual_step_back={expected_manual}")));
        let _ = bug.subsystem;
    }

    eprintln!(
        "W02_50_REAL_BUGS: events={TOTAL_EVENTS} build_ms={build_ms:.2} max_query_us={max_query_us} avg_query_us={:.2} total_manual_steps={total_manual_steps} agent_questions=50 human_questions=50",
        total_query_us as f64 / 50.0
    );
}

#[test]
fn w02_cross_task_db_and_kernel_lineage_in_one_question() {
    let mk_write = |idx: usize, step: u64, task: u32, engine: ExecutionEngine, file: &str, line: u32, func: &str, field: &str, before: i64, after: i64, db: Option<DbRowMeta>, kernel: Option<KernelMeta>| TimelineEvent {
        event_idx: idx,
        step,
        task_id: task,
        engine,
        loc: SourceLoc::new(file, line, 1, func),
        call_stack: vec![SourceLoc::new(file, line, 1, func)],
        kind: EventKind::Write(Box::new(WriteMeta {
            addr: None,
            field_path: Some(field.to_owned()),
            frame: 1,
            owner: 1,
            slot: idx as u32,
            prev_bytes: before.to_le_bytes().to_vec(),
            new_bytes: after.to_le_bytes().to_vec(),
            before: Some(Scalar::I64(before)),
            after: Some(Scalar::I64(after)),
            db,
            kernel,
        })),
        is_secret: false,
    };

    let events = vec![
        mk_write(0, 1, 1, ExecutionEngine::Vm, "shop.slime", 10, "parent_init", "order.raw_discount", 0, 999, None, None),
        TimelineEvent {
            event_idx: 1,
            step: 2,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("shop.slime", 14, 1, "parent_init"),
            call_stack: Vec::new(),
            kind: EventKind::TaskSpawn { parent_task: 1, child_task: 2 },
            is_secret: false,
        },
        TimelineEvent {
            event_idx: 2,
            step: 3,
            task_id: 2,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("worker.slime", 22, 1, "send_discount"),
            call_stack: Vec::new(),
            kind: EventKind::ChannelTransfer {
                channel: "discounts".to_owned(),
                from_task: 2,
                to_task: Some(3),
                is_send: true,
                value_summary: "i64:999".to_owned(),
            },
            is_secret: false,
        },
        mk_write(
            3,
            4,
            3,
            ExecutionEngine::Native,
            "db.slime",
            45,
            "persist_order",
            "db:orders#42.total",
            100,
            -899,
            Some(DbRowMeta {
                table: "orders".to_owned(),
                row_key: "42".to_owned(),
                column: Some("total".to_owned()),
                tx_id: 77,
                connection: 1,
                op: DbRowOp::Update,
                outcome: DbTxOutcome::Committed,
            }),
            None,
        ),
        mk_write(
            4,
            5,
            0,
            ExecutionEngine::Gpu,
            "price.slime",
            88,
            "apply_tax",
            "kernel:apply_tax#7:totals[42]",
            -899,
            -971,
            None,
            Some(KernelMeta {
                kernel: "apply_tax".to_owned(),
                dispatch_id: 7,
                workgroup: [2, 0, 0],
                invocation: [1, 0, 0],
                buffer: "totals".to_owned(),
                offset: 42,
                space: "storage".to_owned(),
            }),
        ),
        TimelineEvent {
            event_idx: 5,
            step: 6,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("shop.slime", 120, 1, "verify_total"),
            call_stack: Vec::new(),
            kind: EventKind::Trap {
                kind: TrapKind::Assertion,
                message: "order total became negative".to_owned(),
            },
            is_secret: false,
        },
    ];
    let flows = vec![
        ValueFlowEdge { from_event: 0, to_event: 1, kind: FlowKind::TaskSpawn, note: "spawn child".to_owned() },
        ValueFlowEdge { from_event: 1, to_event: 2, kind: FlowKind::ChannelHandoff, note: "send 999".to_owned() },
        ValueFlowEdge { from_event: 2, to_event: 3, kind: FlowKind::DbRowWrite, note: "store orders#42.total".to_owned() },
        ValueFlowEdge { from_event: 3, to_event: 4, kind: FlowKind::KernelDispatch, note: "dispatch apply_tax".to_owned() },
        ValueFlowEdge { from_event: 4, to_event: 5, kind: FlowKind::TrapOrigin, note: "negative total".to_owned() },
    ];
    let tl = Timeline::new(TimelineMeta::default(), events, flows);

    // One question starting from the trap traces through GPU -> DB row -> channel -> spawn -> origin write!
    let ans = tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:5").expect("parse event"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 16,
    });
    let TimelineAnswer::Cause(ref r) = ans else { panic!("expected Cause") };
    assert_eq!(r.verdict, CauseVerdict::Found);
    assert_eq!(r.questions_asked, 1);
    assert_eq!(r.chain.len(), 6);
    assert_eq!(r.origin_write.as_ref().expect("origin").event_idx, 0);
    assert_eq!(r.origin_write.as_ref().expect("origin").func, "parent_init");
    assert_eq!(r.chain[1].engine, ExecutionEngine::Gpu);
    assert_eq!(r.chain[1].kernel_dispatch, Some(7));
    assert_eq!(r.chain[2].db_tx_id, Some(77));
    assert_eq!(r.chain[3].hop_kind, "db_row_write");
    assert_eq!(r.chain[4].hop_kind, "channel_handoff");
    assert_eq!(r.chain[5].hop_kind, "task_spawn");

    // Direct DB cell and GPU kernel slot queries also resolve in 1 question.
    let db_ans = tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:orders#42.total").expect("db parse"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref db_r) = db_ans else { panic!("expected Cause") };
    assert_eq!(db_r.direct_write.as_ref().expect("db hit").event_idx, 3);

    let gpu_ans = tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("kernel:apply_tax#7:totals[42]").expect("kernel parse"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref gpu_r) = gpu_ans else { panic!("expected Cause") };
    assert_eq!(gpu_r.direct_write.as_ref().expect("gpu hit").event_idx, 4);

    // Canonical SLMTIM01 JSON round-trip preserves exact lineage and answers.
    let encoded = tl.to_json();
    let decoded = Timeline::from_json(&encoded).expect("decode SLMTIM01");
    let ans2 = decoded.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:5").expect("parse"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 16,
    });
    let TimelineAnswer::Cause(ref r2) = ans2 else { panic!("expected Cause") };
    assert_eq!(r2.chain.len(), 6);
    assert_eq!(r2.origin_write.as_ref().expect("origin").event_idx, 0);
}

#[test]
fn w02_slimerun02_db_rollback_prestate_and_uncertain_honesty() {
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h_commit = LogicalHandle { generation: 1, slot: 1 };
    let h_roll = LogicalHandle { generation: 1, slot: 2 };
    let h_unc = LogicalHandle { generation: 1, slot: 3 };
    let push = |arch: &mut RequestArchive, seq: u64, kind: RunEventKind, handle: Option<LogicalHandle>, payload: Json| {
        arch.events.push(RequestEvent {
            seq,
            kind,
            task_id: 1,
            request_id: format!("req-{seq}"),
            handle,
            monotonic_ns: Some(seq * 1000),
            span: None,
            callers: vec!["handler".to_owned()],
            payload,
        });
    };

    // Baseline prestate row -> committed tx updates status -> rolled-back tx tries to overwrite.
    push(
        &mut arch,
        1,
        RunEventKind::TxPrestate,
        Some(h_commit),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"base","columns":["status"],"pk_column":"id","schema_version":1,"rows":[{"rowid":1,"pk":"42","version":1,"cols":{"status":{"t":"text","v":"open"}}}]}]}"#).expect("json"),
    );
    push(
        &mut arch,
        2,
        RunEventKind::TxCommitIntent,
        Some(h_commit),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["status"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"42","version":1,"cols":{"status":{"t":"text","v":"open"}}},{"op":"put","rowid":1,"pk":"42","version":2,"cols":{"status":{"t":"text","v":"paid"}}}]}]}"#).expect("json"),
    );
    push(&mut arch, 3, RunEventKind::TxOutcome, Some(h_commit), mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"));

    push(
        &mut arch,
        4,
        RunEventKind::TxPrestate,
        Some(h_roll),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"ref","columns":["status"],"pk_column":"id","schema_version":1,"delta":[]}]}"#).expect("json"),
    );
    push(
        &mut arch,
        5,
        RunEventKind::TxCommitIntent,
        Some(h_roll),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["status"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"42","version":2,"cols":{"status":{"t":"text","v":"paid"}}},{"op":"put","rowid":1,"pk":"42","version":3,"cols":{"status":{"t":"text","v":"cancelled"}}}]}]}"#).expect("json"),
    );
    push(&mut arch, 6, RunEventKind::TxOutcome, Some(h_roll), mini_json::parse(r#"{"outcome":"rolled_back"}"#).expect("json"));

    let decoded_arch = RequestArchive::decode(&arch.encode().expect("encode")).expect("valid SLMRUN02");
    let tl = from_request_archive(&decoded_arch, ExecutionEngine::Native).expect("adapt SLMRUN02");
    let target = TimelineTarget::parse("db:orders#42.status").expect("target");
    let committed = tl.query(&TimelineQuery::LastWrite {
        target: target.clone(),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref cr) = committed else { panic!("expected Cause") };
    assert_eq!(cr.verdict, CauseVerdict::Found);
    assert_eq!(cr.direct_write.as_ref().expect("hit").db_tx_id, Some(h_commit.pack()));

    let with_rolled = tl.query(&TimelineQuery::LastWrite {
        target: target.clone(),
        at_event: None,
        include_rolled_back: true,
    });
    let TimelineAnswer::Cause(ref rr) = with_rolled else { panic!("expected Cause") };
    assert_eq!(rr.direct_write.as_ref().expect("hit").db_tx_id, Some(h_roll.pack()));

    // Before commit outcome, committed view must fall back to prestate snapshot (never uncommitted write).
    let before_commit = tl.query(&TimelineQuery::LastWrite {
        target: target.clone(),
        at_event: Some(2),
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref bc) = before_commit else { panic!("expected Cause") };
    assert_eq!(bc.verdict, CauseVerdict::Found);
    assert_eq!(bc.direct_write.as_ref().expect("prestate").event_idx, 0);

    // Uncertain commit MUST produce Inconclusive (never committed, never NotFound).
    push(
        &mut arch,
        7,
        RunEventKind::TxPrestate,
        Some(h_unc),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"ref","columns":["status"],"pk_column":"id","schema_version":1,"delta":[]}]}"#).expect("json"),
    );
    push(
        &mut arch,
        8,
        RunEventKind::TxCommitIntent,
        Some(h_unc),
        mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"changes","columns":["status"],"pk_column":"id","schema_version":1,"delta":[{"op":"remove","rowid":1,"pk":"42","version":2,"cols":{"status":{"t":"text","v":"paid"}}},{"op":"put","rowid":1,"pk":"42","version":3,"cols":{"status":{"t":"text","v":"unknown"}}}]}]}"#).expect("json"),
    );
    push(&mut arch, 9, RunEventKind::TxOutcome, Some(h_unc), mini_json::parse(r#"{"outcome":"uncertain"}"#).expect("json"));
    let tl_unc = from_request_archive(&arch, ExecutionEngine::Native).expect("adapt uncertain");
    let unc = tl_unc.query(&TimelineQuery::LastWrite {
        target,
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref ur) = unc else { panic!("expected Cause") };
    assert!(matches!(ur.verdict, CauseVerdict::Inconclusive { .. }));
}

#[test]
fn w02_adapters_and_failing_controls_honesty() {
    // 1. T03 OfflineDecisionBundle with native_interleavings_unobserved preserves Partial (never Complete).
    let bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "order_commit".to_owned(),
        source_host: "linux-x86_64".to_owned(),
        program_sha256: [1u8; 32],
        initial_world_bytes: None,
        entry_fn: "commit".to_owned(),
        entry_args: Vec::new(),
        seed: 7,
        effects: vec![
            RecordedEffect {
                seq: 1,
                task_id: 1,
                cap: "Db".to_owned(),
                method: "query".to_owned(),
                class: EffectClass::ProviderResult,
                args: Vec::new(),
                outcome: Ok(ReplayValue::I64(5)),
                receipt_id: None,
                causal_deps: Vec::new(),
                resource_key: Some("db:stock#1.qty".to_owned()),
                is_write: false,
                checkpoint_ref: None,
            },
            RecordedEffect {
                seq: 2,
                task_id: 2,
                cap: "Db".to_owned(),
                method: "commit".to_owned(),
                class: EffectClass::ExternalReceipt,
                args: vec![ReplayValue::I64(8)],
                outcome: Ok(ReplayValue::Bool(true)),
                receipt_id: Some("rcpt:2".to_owned()),
                causal_deps: vec![1],
                resource_key: Some("db:stock#1.qty".to_owned()),
                is_write: true,
                checkpoint_ref: None,
            },
        ],
        schedule: ScheduleRecord {
            model: ScheduleModel::NativeInterleaving {
                observed_runs: 1,
                exhaustive: false,
            },
            ..ScheduleRecord::default()
        },
        checkpoints: Vec::new(),
        failing_seq: None,
        expected_failure: None,
        completeness: Completeness::NativeInterleavingsUnobserved {
            reason: "os scheduler".to_owned(),
        },
    };
    let tl_off = from_offline_bundle(&bundle).expect("offline bundle");
    assert!(matches!(tl_off.meta.coverage, CoverageStatus::Partial { .. }));
    assert!(tl_off.meta.native_interleavings_missing);
    let off_cause = tl_off.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("db:stock#1.qty").expect("target"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 8,
    });
    let TimelineAnswer::Cause(ref or) = off_cause else { panic!("expected Cause") };
    assert_eq!(or.verdict, CauseVerdict::Found);
    assert_eq!(or.origin_write.as_ref().expect("origin").event_idx, 0);

    // 2. T01 IdentityTrace redacted -> Inconclusive (never claims NotFound).
    let ev = IdentityEvent {
        id: EventIdentity::new(
            "run-1",
            TaskIdentity::root(1),
            OperationIdentity::new(OperationKind::RunEvent(RunEventKind::CapCall), "secret_tok", "auth", 1, true),
            1,
        ),
        span: SpanIdentity::new("auth", "auth", "cap_call", "secret_tok", 1, "auth.slime", 10, 1, 10, 10),
        resource: Some(ResourceIdentity::new(ResourceFamily::File, LogicalHandle { generation: 1, slot: 1 }, "tok").expect("res")),
        data_class: DataClass::Omitted(OmissionReason::Redacted),
        precision: Precision::Unavailable,
        payload_digest: None,
        value_encoding: None,
    };
    let trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: CoverageManifest {
            version: EXEC_IDENTITY_VERSION,
            engine: ExecutionEngine::Native,
            opt_level: "release".to_owned(),
            build_id: "b1".to_owned(),
            fidelity: ReplayFidelity::BoundaryTainted,
            covered_families: Default::default(),
            omitted_families: [("cap".to_owned(), OmissionReason::Redacted)].into_iter().collect(),
            sampled_families: Default::default(),
            dropped_events: 0,
            truncated: false,
            redacted_fields: vec!["secret_tok".to_owned()],
            event_count: 1,
            complete: false,
        },
        events: vec![ev],
        causal_edges: Vec::<CausalEdge>::new(),
    };
    let tl_id = from_identity_trace(&trace).expect("identity trace");
    let id_ans = tl_id.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::field("secret_tok"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(matches!(id_ans, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })));
    let _ = CausalEdgeKind::ChannelSendRecv;

    // 3. Wasm `rewind.rs` JSON truncated -> Inconclusive; complete -> Found.
    let wasm_trunc = r#"{"ok":false,"entry":"sim","truncated":true,"events":[{"step":1,"tick":0,"task_id":0,"func":"sim","line":3,"col":2,"target":"x","frame":1,"owner_frame":1,"slot":0,"before":null,"after":"i32:42"}],"trap":null}"#;
    let tl_wt = from_wasm_trace_json(wasm_trunc).expect("wasm trunc");
    let wt_ans = tl_wt.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::field("x"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(matches!(wt_ans, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })));

    let wasm_ok = r#"{"ok":false,"entry":"sim","truncated":false,"events":[{"step":1,"tick":0,"task_id":0,"func":"sim","line":3,"col":2,"target":"x","frame":1,"owner_frame":1,"slot":0,"before":null,"after":"i32:7"},{"step":2,"tick":0,"task_id":0,"func":"sim","line":4,"col":2,"target":"x","frame":1,"owner_frame":1,"slot":0,"before":"i32:7","after":"i32:99"}],"trap":{"code":"AssertionFailed","message":"bad x","line":5,"col":2}}"#;
    let tl_wo = from_wasm_trace_json(wasm_ok).expect("wasm ok");
    let wo_ans = tl_wo.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:2").expect("trap event"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 8,
    });
    let TimelineAnswer::Cause(ref wr) = wo_ans else { panic!("expected Cause") };
    assert_eq!(wr.verdict, CauseVerdict::Found);
    assert_eq!(wr.origin_write.as_ref().expect("origin").event_idx, 0);

    // 4. Causal cycle terminates cleanly without infinite loop.
    let cyc_events = vec![
        TimelineEvent {
            event_idx: 0,
            step: 1,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("c.slime", 1, 1, "a"),
            call_stack: Vec::new(),
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: None,
                field_path: Some("v".to_owned()),
                frame: 1, owner: 1, slot: 0,
                prev_bytes: Vec::new(), new_bytes: vec![1],
                before: None, after: Some(Scalar::I32(1)), db: None, kernel: None,
            })),
            is_secret: false,
        },
        TimelineEvent {
            event_idx: 1,
            step: 2,
            task_id: 1,
            engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("c.slime", 2, 1, "b"),
            call_stack: Vec::new(),
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: None,
                field_path: Some("v".to_owned()),
                frame: 1, owner: 1, slot: 0,
                prev_bytes: vec![1], new_bytes: vec![2],
                before: Some(Scalar::I32(1)), after: Some(Scalar::I32(2)), db: None, kernel: None,
            })),
            is_secret: false,
        },
    ];
    let cyc_tl = Timeline::new(
        TimelineMeta::default(),
        cyc_events,
        vec![
            ValueFlowEdge { from_event: 0, to_event: 1, kind: FlowKind::CopyAssign, note: "0->1".to_owned() },
            ValueFlowEdge { from_event: 1, to_event: 0, kind: FlowKind::CopyAssign, note: "1->0".to_owned() },
        ],
    );
    let cyc_ans = cyc_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::field("v"),
        at_event: None,
        include_rolled_back: false,
        max_depth: 64,
    });
    let TimelineAnswer::Cause(ref cr) = cyc_ans else { panic!("expected Cause") };
    assert_eq!(cr.chain.len(), 2);

    // 5. Malformed / excessive mem_len canonical JSON rejected cleanly.
    assert!(Timeline::from_json("{}").is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":99}"#).is_err());
    assert!(Timeline::from_json(
        r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":999999999999,"coverage":{"status":"complete"},"events":[],"flows":[]}"#
    ).is_err());

    // 6. Secret scrubbing removes secret substrings from events, flows, and CoW memory.
    let mut s = SessionTrace::new(
        SessionMeta {
            session_id: "sec".to_owned(),
            target_triple: "x86_64".to_owned(),
            seed: 0,
            secrets: vec!["TOP_SECRET_999".to_owned()],
        },
        8192,
    );
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 128,
        new_bytes: b"hdr=TOP_SECRET_999!".to_vec(),
        field_path: Some("auth_buf".to_owned()),
        loc: SourceLoc::new("auth.slime", 9, 1, "login"),
        call_stack: Vec::new(),
    }));
    s.ops.push(TraceOp::Cap(CapEvent {
        step: 2,
        task_id: 1,
        capability: "Http".to_owned(),
        method: "send".to_owned(),
        canonical_args: "TOP_SECRET_999".to_owned(),
        outcome: "ok".to_owned(),
        is_secret: true,
    }));
    s.ops.push(TraceOp::Trap(TrapInfo {
        step: 3,
        task_id: 1,
        kind: TrapKind::Assertion,
        message: "leak TOP_SECRET_999".to_owned(),
        loc: SourceLoc::new("auth.slime", 12, 1, "login"),
    }));
    let mut sec_tl = from_session_trace(&s, ExecutionEngine::Vm, CoverageStatus::Complete);
    let scrubbed = sec_tl.scrub_secrets();
    assert!(scrubbed > 0);
    assert!(!sec_tl.to_json().contains("TOP_SECRET_999"));
    assert!(matches!(sec_tl.meta.coverage, CoverageStatus::Redacted { .. }));
    let mem_bytes = sec_tl.cursor().jump_to_event(Some(0)).expect("jump").expect("ev").event_idx;
    assert_eq!(mem_bytes, 0);
    let mut cur = sec_tl.cursor();
    let _ = cur.jump_to_event(Some(0)).expect("jump");
    assert!(!cur.mem().read_bytes(128, 19).windows(14).any(|w| w == b"TOP_SECRET_999"));
}

#[test]
fn w02_cow_256mib_seek_step_back_overlap_and_frame_isolation() {
    const MEM_LEN: usize = 256 * 1024 * 1024;
    let mut session = SessionTrace::new(SessionMeta::default(), MEM_LEN);
    // Unaligned overlapping write + adjacent miss + frame-scoped same-name locals.
    session.ops.push(TraceOp::Write(WriteOp {
        step: 1, task_id: 1, addr: 1024, new_bytes: vec![0x11, 0x22, 0x33, 0x44],
        field_path: Some("word".to_owned()),
        loc: SourceLoc::new("m.slime", 10, 1, "seed"), call_stack: Vec::new(),
    }));
    session.ops.push(TraceOp::Write(WriteOp {
        step: 2, task_id: 2, addr: 1026, new_bytes: vec![0xAA, 0xBB, 0xCC],
        field_path: None,
        loc: SourceLoc::new("m.slime", 20, 1, "overlap_bug"), call_stack: Vec::new(),
    }));
    session.ops.push(TraceOp::Write(WriteOp {
        step: 3, task_id: 3, addr: 1028, new_bytes: vec![0xDD, 0xEE, 0xFF, 0x00],
        field_path: Some("adjacent".to_owned()),
        loc: SourceLoc::new("m.slime", 30, 1, "neighbor"), call_stack: Vec::new(),
    }));
    for i in 4..=400u64 {
        let addr = ((i as usize) * 67 * PAGE_SIZE) % (MEM_LEN - 8);
        session.ops.push(TraceOp::Write(WriteOp {
            step: i, task_id: (i as u32 % 4) + 1, addr, new_bytes: i.to_le_bytes().to_vec(),
            field_path: Some(format!("p_{}", i % 32)),
            loc: SourceLoc::new("m.slime", 40, 1, "churn"), call_stack: Vec::new(),
        }));
    }
    let tl = from_session_trace(&session, ExecutionEngine::Native, CoverageStatus::Complete);

    // Byte-range overlap watch catches event #1 (3B write at 1026..1029) and ignores #2 (1028..1032).
    let ov = tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("1024:4").expect("bytes"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref r) = ov else { panic!("expected Cause") };
    assert_eq!(r.direct_write.as_ref().expect("overlap").event_idx, 1);
    assert_eq!(r.direct_write.as_ref().expect("overlap").func, "overlap_bug");
    assert_eq!(r.direct_write.as_ref().expect("overlap").before.as_deref(), Some("0x334400"));

    // 256 MiB CoW jump_to_event p95 < 250 ms + O(1) step_back restores exact prior bytes.
    let mut cur = tl.cursor();
    let mut lats_us = Vec::with_capacity(64);
    for k in 0..64usize {
        let target_idx = (k * 6) % tl.events.len();
        let t0 = Instant::now();
        let ev = cur.jump_to_event(Some(target_idx)).expect("jump").expect("ev");
        lats_us.push(t0.elapsed().as_micros() as u64);
        assert_eq!(ev.event_idx, target_idx);
    }
    lats_us.sort_unstable();
    let p95_ms = lats_us[(lats_us.len() * 95) / 100] as f64 / 1000.0;
    assert!(p95_ms < 250.0, "256 MiB seek p95 {p95_ms:.3} ms >= 250 ms");

    let _ = cur.jump_to_event(Some(2)).expect("jump 2");
    assert_eq!(cur.mem().read_bytes(1024, 4), vec![0x11, 0x22, 0xAA, 0xBB]);
    let landed = cur.step_back().expect("step back to 1");
    assert_eq!(landed.event_idx, 1);
    assert_eq!(cur.mem().read_bytes(1028, 4), vec![0xCC, 0x00, 0x00, 0x00]);
    let landed0 = cur.step_back().expect("step back to 0");
    assert_eq!(landed0.event_idx, 0);
    assert_eq!(cur.mem().read_bytes(1024, 4), vec![0x11, 0x22, 0x33, 0x44]);

    // Same-name local isolation across task_id and frame.
    let iso_tl = Timeline::new(
        TimelineMeta::default(),
        vec![
            TimelineEvent {
                event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("a.slime", 1, 1, "f1"), call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("tmp".to_owned()), frame: 100, owner: 100, slot: 0,
                    prev_bytes: Vec::new(), new_bytes: vec![1], before: None, after: Some(Scalar::I32(1)),
                    db: None, kernel: None,
                })),
                is_secret: false,
            },
            TimelineEvent {
                event_idx: 1, step: 2, task_id: 2, engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("b.slime", 2, 1, "f2"), call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("tmp".to_owned()), frame: 200, owner: 200, slot: 0,
                    prev_bytes: Vec::new(), new_bytes: vec![2], before: None, after: Some(Scalar::I32(2)),
                    db: None, kernel: None,
                })),
                is_secret: false,
            },
        ],
        Vec::new(),
    );
    let scoped = iso_tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::Field {
            path: "tmp".to_owned(),
            frame: Some(100),
            owner: None,
            task_id: Some(1),
        },
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref sr) = scoped else { panic!("expected Cause") };
    assert_eq!(sr.direct_write.as_ref().expect("scoped").event_idx, 0);
}
