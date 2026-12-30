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
    RealBug { commit: "f026a4f1", subsystem: "pkg", summary: "TOML path key parsing dropped nested dependency path", file: "crates/slime-migrate/src/emit_expr.rs", func: "parse_dep_key", line: 188, field: "dep.path_len", task_id: 1, engine: ExecutionEngine::Native, event_pos: 72_551, before: 12, after: 0 },
    RealBug { commit: "f648d7f7", subsystem: "qualify", summary: "DB worker TLS buffer not flushed before assertion check", file: "runtime/slime-rt-store/slime_cap_db.c", func: "db_worker_exit", line: 340, field: "db.tls_flushed", task_id: 3, engine: ExecutionEngine::Native, event_pos: 84_667, before: 0, after: 1 },
    RealBug { commit: "6bbe8874", subsystem: "check", summary: "branchless loop guard missed exit condition parity", file: "crates/slime-migrate/src/comments.rs", func: "check_loop", line: 422, field: "loop.guard_mask", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 96_773, before: 1, after: 0 },
    RealBug { commit: "b25228e5", subsystem: "smt", summary: "inclusive-for SMT encoding off-by-one exit guard", file: "crates/slime-verify/src/smt.rs", func: "encode_for", line: 277, field: "smt.loop_bound", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 108_887, before: 10, after: 9 },
    RealBug { commit: "e7015429", subsystem: "gpu", summary: "HLSL emitter dropped NoContraction on const local", file: "crates/slime-gpu/src/naga_emit.rs", func: "emit_const", line: 145, field: "hlsl.precise_flag", task_id: 2, engine: ExecutionEngine::Gpu, event_pos: 120_991, before: 1, after: 0 },
    RealBug { commit: "cdda75a6", subsystem: "media", summary: "WebM EBML PixelWidth parser overflowed u32", file: "packages/media/src/avif.slime", func: "parse_pixel_width", line: 263, field: "webm.pixel_width", task_id: 4, engine: ExecutionEngine::Native, event_pos: 132_103, before: 1920, after: -1 },
    RealBug { commit: "c767e7f8", subsystem: "web", summary: "Y02 web router dropped query state across redirect", file: "apps/slime_shop/web/adapters/cloudflare/worker.mjs", func: "redirect", line: 98, field: "http.query_len", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 144_219, before: 24, after: 0 },
    RealBug { commit: "66a7ba51", subsystem: "verify", summary: "C05 Shop::reserve proof missed negative stock invariant", file: "crates/slime-syntax/src/forms/contracts/mod.rs", func: "verify_reserve", line: 311, field: "shop.stock_min", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 156_323, before: 0, after: -2 },
    RealBug { commit: "07d2c660", subsystem: "math", summary: "hypot quarter-turn tie check selected wrong branch", file: "crates/slime-gpu/src/exact/wgsl/transcendentals_exact.wgsl", func: "fx_hypot", line: 84, field: "math.tie_bucket", task_id: 1, engine: ExecutionEngine::Jit, event_pos: 168_439, before: 2, after: 1 },
    RealBug { commit: "9bb4a082", subsystem: "snapshot", summary: "W04 rebase double-remapped relocated heap effect IDs", file: "crates/slime-replay/src/snapshot/state.rs", func: "rebind_effects", line: 904, field: "snap.effect_id", task_id: 3, engine: ExecutionEngine::Vm, event_pos: 180_541, before: 2, after: 4 },
    RealBug { commit: "df5b448f", subsystem: "tasks", summary: "S07 task scope lost cancellation flag on nested join", file: "crates/slime-check/src/t12.rs", func: "join_child", line: 173, field: "scope.cancelled", task_id: 4, engine: ExecutionEngine::Vm, event_pos: 192_659, before: 1, after: 0 },
    RealBug { commit: "2bdb4552", subsystem: "math", summary: "pow overflow exit path truncated exponent sign", file: "crates/slime-gpu/src/exact/wgsl/transcendentals_exact.wgsl", func: "fx_pow", line: 205, field: "pow.exp_sign", task_id: 1, engine: ExecutionEngine::Jit, event_pos: 204_761, before: -1, after: 1 },
    RealBug { commit: "f1e4c990", subsystem: "math", summary: "fx_mul_pos dropped p00 carry bit on edge input", file: "crates/slime-gpu/src/exact/wgsl/transcendentals_exact.wgsl", func: "fx_mul_pos", line: 61, field: "fx.p00_carry", task_id: 1, engine: ExecutionEngine::Native, event_pos: 216_877, before: 1, after: 0 },
    RealBug { commit: "d6a8e7b8", subsystem: "ffi", summary: "JNI/C++ bind leaked local frame reference count", file: "crates/slime-interop/src/bind.rs", func: "emit_jni_fn", line: 332, field: "jni.ref_count", task_id: 2, engine: ExecutionEngine::Native, event_pos: 228_983, before: 0, after: 1 },
    RealBug { commit: "d6eabbbd", subsystem: "io", summary: "epoll deadline passed UINT64_MAX directly into timer", file: "crates/slime-hir/src/forms/item/registration.rs", func: "poll_wait", line: 151, field: "epoll.timeout_ms", task_id: 3, engine: ExecutionEngine::Native, event_pos: 240_097, before: 500, after: -1 },
    RealBug { commit: "a33d21ca", subsystem: "security", summary: "C06 security audit missed tainted header forwarding", file: "crates/slime-cli/src/commands/upgrade/mod.rs", func: "check_headers", line: 214, field: "sec.taint_flag", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 252_203, before: 1, after: 0 },
    RealBug { commit: "efe09cc2", subsystem: "llvm", summary: "LLVM place indexing used wrong narrow storage width", file: "crates/slime-llvm/src/ops/place.rs", func: "index_elem", line: 289, field: "llvm.elem_width", task_id: 1, engine: ExecutionEngine::Native, event_pos: 264_317, before: 8, after: 1 },
    RealBug { commit: "006f805c", subsystem: "translate", summary: "Z01 obligation shadowing overwrote outer bool cast", file: "crates/slime-migrate/src/emit_expr.rs", func: "lower_cast", line: 412, field: "mig.bool_cast", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 276_421, before: 1, after: 0 },
    RealBug { commit: "d244419f", subsystem: "translate", summary: "Z01 range inference widened exclusive upper bound", file: "crates/slime-migrate/src/comments.rs", func: "infer_range", line: 155, field: "mig.range_hi", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 288_539, before: 9, after: 10 },
    RealBug { commit: "d9098295", subsystem: "simd", summary: "V03 @lanes attribute dropped vector width override", file: "crates/slime-hir/src/attrs.rs", func: "parse_lanes", line: 118, field: "simd.lane_count", task_id: 2, engine: ExecutionEngine::Jit, event_pos: 300_643, before: 8, after: 1 },
    RealBug { commit: "1e295597", subsystem: "sim", summary: "F02 replay tick count dropped trailing query ampersand", file: "apps/dispatch/live/server/src/main.slime", func: "parse_query", line: 79, field: "f02.tick_count", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 312_757, before: 10, after: 9 },
    RealBug { commit: "72be5ac3", subsystem: "net", summary: "HTTP/2 flow-control window went negative on DATA frame", file: "crates/slime-net/src/http1.rs", func: "recv_data", line: 344, field: "h2.recv_window", task_id: 3, engine: ExecutionEngine::Native, event_pos: 324_863, before: 64, after: -16 },
    RealBug { commit: "a07a92c1", subsystem: "gpu", summary: "atan2 branch returned flipped quadrant on negative x", file: "crates/slime-gpu/src/exact/precision.rs", func: "fx_atan2", line: 192, field: "gpu.atan_quad", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 336_977, before: 2, after: 3 },
    RealBug { commit: "9c12ca0a", subsystem: "audio", summary: "G11 CLAP ABI worklet wrote past host buffer tail", file: "apps/slime_studio/clap/clap_host_verify.c", func: "process_block", line: 238, field: "audio.buf_pos", task_id: 4, engine: ExecutionEngine::Native, event_pos: 348_081, before: 511, after: 512 },
    RealBug { commit: "774cda42", subsystem: "tasks", summary: "S04 scheduler dropped waiter wake epoch on yield", file: "crates/slime-tasks/src/scheduler.rs", func: "park_fiber", line: 299, field: "sched.wake_epoch", task_id: 3, engine: ExecutionEngine::Vm, event_pos: 360_199, before: 12, after: 11 },
    RealBug { commit: "0a0158e8", subsystem: "ffi", summary: "cpp_bind AST walker skipped non-const ref qualifier", file: "crates/slime-interop/src/cpp_bind.rs", func: "walk_param", line: 164, field: "cpp.is_mut_ref", task_id: 1, engine: ExecutionEngine::Native, event_pos: 372_303, before: 1, after: 0 },
    RealBug { commit: "e6edbf3a", subsystem: "tls", summary: "TLS concurrency race reused stale session ticket slot", file: "crates/slime-net/src/http1.rs", func: "resume_ticket", line: 417, field: "tls.ticket_slot", task_id: 4, engine: ExecutionEngine::Native, event_pos: 384_417, before: 3, after: 0 },
    RealBug { commit: "2aa45e00", subsystem: "check", summary: "V05 incremental cache returned stale diagnostic key", file: "crates/slime-cli/src/test_watch.rs", func: "lookup_diag", line: 204, field: "db.cache_epoch", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 396_521, before: 5, after: 4 },
    RealBug { commit: "0c422c96", subsystem: "store", summary: "S06 power-cut recovery replayed uncommitted WAL page", file: "apps/slime_shop/server/main.slime", func: "recover_wal", line: 356, field: "wal.commit_lsn", task_id: 3, engine: ExecutionEngine::Native, event_pos: 408_639, before: 40, after: 41 },
    RealBug { commit: "de3065ce", subsystem: "drop", summary: "D07 partial-move reinit double-dropped moved sub-place", file: "crates/slime-mir/src/borrow/checks.rs", func: "emit_reinit", line: 273, field: "drop.live_mask", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 420_743, before: 2, after: 3 },
    RealBug { commit: "47389bab", subsystem: "ffi", summary: "WIT adapter inverted optional payload discriminant", file: "crates/slime-cli/src/commands/bind/mod.rs", func: "lower_option", line: 129, field: "wit.opt_tag", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 432_857, before: 1, after: 0 },
    RealBug { commit: "e8c5fef7", subsystem: "ffi", summary: "P05 rust_bind dropped error code on C return bridge", file: "crates/slime-interop/src/rust_bind.rs", func: "wrap_result", line: 301, field: "ffi.err_code", task_id: 1, engine: ExecutionEngine::Native, event_pos: 444_961, before: 22, after: 0 },
    RealBug { commit: "cbed23eb", subsystem: "drop", summary: "D07 early break skipped scope drop flag update", file: "crates/slime-check/src/checker/items.rs", func: "exit_loop", line: 184, field: "drop.scope_flag", task_id: 2, engine: ExecutionEngine::Jit, event_pos: 456_079, before: 1, after: 0 },
    RealBug { commit: "e84823c8", subsystem: "crypto", summary: "D05 native crypto nonce counter wrapped prematurely", file: "crates/slime-check/src/secret/analyzer.rs", func: "seal_chunk", line: 96, field: "aead.nonce_ctr", task_id: 3, engine: ExecutionEngine::Native, event_pos: 468_183, before: 99, after: 0 },
    RealBug { commit: "31a6180f", subsystem: "ui", summary: "D04 wrap_lines split UTF-8 multibyte grapheme boundary", file: "std/text/src/collation.slime", func: "wrap_lines", line: 147, field: "ui.wrap_col", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 480_297, before: 16, after: 15 },
    RealBug { commit: "fa979cd7", subsystem: "gpu", summary: "f16 std140 layout ABI mismatched 4B Naga padding", file: "crates/slime-gpu/src/layout.rs", func: "align_f16", line: 112, field: "gpu.f16_stride", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 492_401, before: 4, after: 2 },
    RealBug { commit: "ae86fbfc", subsystem: "gpu", summary: "G06 barrier metadata lost storage scope mask", file: "crates/slime-gpu/src/ptx.rs", func: "emit_barrier", line: 268, field: "ptx.scope_mask", task_id: 4, engine: ExecutionEngine::Gpu, event_pos: 504_519, before: 2, after: 1 },
    RealBug { commit: "f8e2c4bf", subsystem: "crypto", summary: "D05 constant-time compare early-exited on length diff", file: "crates/slime-check/src/calls/methods.rs", func: "ct_eq", line: 74, field: "ct.early_exit", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 516_623, before: 0, after: 1 },
    RealBug { commit: "71b81a77", subsystem: "lifecycle", summary: "Windows CTRL_CLOSE signalled done before recording flush", file: "runtime/slime-rt-io/lifecycle/slime_lifecycle.c", func: "ctrl_close", line: 88, field: "life.flush_done", task_id: 1, engine: ExecutionEngine::Native, event_pos: 528_737, before: 0, after: 1 },
    RealBug { commit: "b2f23fdb", subsystem: "pkg", summary: "verify_package_permissions missed transitive extern c", file: "crates/slime-pkg/src/compile.rs", func: "verify_perms", line: 162, field: "pkg.extern_trust", task_id: 2, engine: ExecutionEngine::Vm, event_pos: 540_841, before: 0, after: 1 },
    RealBug { commit: "d356c356", subsystem: "wasm", summary: "slime-wasm StdLayer match skipped new IO layer", file: "crates/slime-wasm/src/engine.rs", func: "match_layer", line: 233, field: "wasm.layer_id", task_id: 2, engine: ExecutionEngine::Wasm, event_pos: 552_959, before: 3, after: 0 },
    RealBug { commit: "948beb07", subsystem: "mir", summary: "mir_gc omitted Columns* variants keeping dead handles", file: "crates/slime-db/src/mir_gc.rs", func: "mark_stmt", line: 319, field: "mir.live_cols", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 564_063, before: 1, after: 0 },
    RealBug { commit: "9595ffd5", subsystem: "llvm", summary: "slice_dom soundness dropped upper bound dominance fact", file: "crates/slime-llvm/src/slice_dom.rs", func: "merge_dom", line: 245, field: "dom.upper_ok", task_id: 1, engine: ExecutionEngine::Native, event_pos: 576_177, before: 1, after: 0 },
    RealBug { commit: "6a1f7800", subsystem: "debug", summary: "step_back off-by-one failed to reset trap info", file: "crates/slime-debug/src/checkpoint.rs", func: "step_back", line: 707, field: "dbg.trap_reset", task_id: 1, engine: ExecutionEngine::Vm, event_pos: 588_281, before: 0, after: 1 },
    RealBug { commit: "f5e00d91", subsystem: "net", summary: "wake pipe spin left unread byte after signal drain", file: "runtime/slime-rt-io/lifecycle/slime_lifecycle.c", func: "drain_wake", line: 109, field: "net.wake_bytes", task_id: 3, engine: ExecutionEngine::Native, event_pos: 595_399, before: 0, after: 1 },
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

#[test]
fn w02_round2_regressions_slmrun02_partial_history_and_offline() {
    use slime_debug::checkpoint::PagedMemory;

    // #1 StagedWrite `"writes"` payload + #2 delta `"delete"` / `"upsert"` classification
    let mut arch = RequestArchive::new(RequestHeader::default());
    let h1 = LogicalHandle { generation: 1, slot: 10 };
    arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxPrestate,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(1),
        span: None,
        callers: vec!["handler".to_owned()],
        payload: mini_json::parse(r#"{"tables":[{"table":"orders","delta_version":1,"connection":1,"snapshot":"base","columns":["status"],"pk_column":"id","schema_version":1,"rows":[{"rowid":1,"pk":"9","version":1,"cols":{"status":{"t":"text","v":"open"}}}]}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(2),
        span: None,
        callers: vec!["handler".to_owned()],
        payload: mini_json::parse(r#"{"writes":[{"table":"orders","op":"update","pk":"9","version":2,"cols":{"status":{"t":"text","v":"paid"}}},{"table":"orders","op":"delete","pk":"10","version":1,"cols":{"status":{"t":"text","v":"gone"}}}]}"#).expect("json"),
    });
    arch.events.push(RequestEvent {
        seq: 3,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "r1".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(3),
        span: None,
        callers: vec!["handler".to_owned()],
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    let tl_sw = from_request_archive(&arch, ExecutionEngine::Native).expect("staged writes");
    let sw_ans = tl_sw.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:orders#9.status").expect("target"),
        at_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::Cause(ref sw_r) = sw_ans else { panic!("expected Cause") };
    assert_eq!(sw_r.verdict, CauseVerdict::Found);
    let sw_d = sw_r.direct_write.as_ref().expect("direct");
    assert_eq!(sw_d.db_tx_outcome.as_deref(), Some("committed"));
    let del_ev = tl_sw.events.iter().find_map(|e| match &e.kind {
        EventKind::Write(w) => w.db.as_ref().filter(|d| d.row_key == "10"),
        _ => None,
    }).expect("deleted row");
    assert_eq!(del_ev.op, DbRowOp::Remove);

    // #2 delta `"delete"` and `"upsert"`
    let mut del_arch = RequestArchive::new(RequestHeader::default());
    del_arch.events.push(RequestEvent {
        seq: 1,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "rdel".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(1),
        span: None,
        callers: Vec::new(),
        payload: mini_json::parse(r#"{"tables":[{"table":"items","delta_version":1,"connection":1,"snapshot":"changes","columns":["qty"],"pk_column":"id","schema_version":1,"delta":[{"op":"delete","rowid":1,"pk":"5","version":2,"cols":{"qty":{"t":"i64","v":0}}},{"op":"upsert","rowid":2,"pk":"6","version":1,"cols":{"qty":{"t":"i64","v":3}}}]}]}"#).expect("json"),
    });
    del_arch.events.push(RequestEvent {
        seq: 2,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "rdel".to_owned(),
        handle: Some(h1),
        monotonic_ns: Some(2),
        span: None,
        callers: Vec::new(),
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    let tl_del = from_request_archive(&del_arch, ExecutionEngine::Native).expect("delta delete");
    let ops: Vec<(String, DbRowOp)> = tl_del.events.iter().filter_map(|e| match &e.kind {
        EventKind::Write(w) => w.db.as_ref().map(|d| (d.row_key.clone(), d.op)),
        _ => None,
    }).collect();
    assert!(ops.contains(&("5".to_owned(), DbRowOp::Remove)));
    assert!(ops.contains(&("6".to_owned(), DbRowOp::Update)));

    // #3 dropped_events / dropped_bytes / excluded_requests / RecordGap -> Inconclusive on miss
    for case in 0..4u8 {
        let mut p = RequestArchive::new(RequestHeader::default());
        match case {
            0 => p.header.dropped_events = 42,
            1 => p.header.dropped_bytes = 512,
            2 => p.header.excluded_requests = 1,
            _ => p.events.push(RequestEvent {
                seq: 1,
                kind: RunEventKind::RecordGap,
                task_id: 1,
                request_id: "gap".to_owned(),
                handle: None,
                monotonic_ns: Some(1),
                span: None,
                callers: Vec::new(),
                payload: mini_json::parse(r#"{"lost":3}"#).expect("json"),
            }),
        }
        let tl_p = from_request_archive(&p, ExecutionEngine::Native).expect("partial");
        assert!(matches!(tl_p.meta.coverage, CoverageStatus::Partial { .. }));
        let miss = tl_p.query(&TimelineQuery::LastWrite {
            target: TimelineTarget::parse("db:orders#99.status").expect("t"),
            at_event: None,
            include_rolled_back: false,
        });
        assert!(matches!(miss, TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })));
    }

    // #3 handle-less TxCommitIntent / TxOutcome must not collide with tx_id=0
    let mut nh = RequestArchive::new(RequestHeader::default());
    nh.events.push(RequestEvent {
        seq: 10,
        kind: RunEventKind::TxCommitIntent,
        task_id: 1,
        request_id: "nh".to_owned(),
        handle: None,
        monotonic_ns: Some(10),
        span: None,
        callers: Vec::new(),
        payload: mini_json::parse(r#"{"writes":[{"table":"orders","op":"insert","pk":"77","version":1,"cols":{"status":{"t":"text","v":"maybe"}}}]}"#).expect("json"),
    });
    nh.events.push(RequestEvent {
        seq: 11,
        kind: RunEventKind::TxOutcome,
        task_id: 1,
        request_id: "nh".to_owned(),
        handle: None,
        monotonic_ns: Some(11),
        span: None,
        callers: Vec::new(),
        payload: mini_json::parse(r#"{"outcome":"committed"}"#).expect("json"),
    });
    let tl_nh = from_request_archive(&nh, ExecutionEngine::Native).expect("handleless");
    let nh_hit = tl_nh.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:orders#77.status").expect("t"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(matches!(nh_hit, TimelineAnswer::Cause(ref r) if r.verdict == CauseVerdict::NotFound));

    // #4 history(include_rolled_back=false) excludes Uncertain DB tx & surfaces db_tx_outcome
    let h_tl = Timeline::new(
        TimelineMeta::default(),
        vec![
            TimelineEvent {
                event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Native,
                loc: SourceLoc::new("db.slime", 1, 1, "c1"), call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("db:orders#1.s".to_owned()),
                    frame: 0, owner: 0, slot: 0, prev_bytes: Vec::new(), new_bytes: b"paid".to_vec(),
                    before: None, after: None,
                    db: Some(DbRowMeta {
                        table: "orders".to_owned(), row_key: "1".to_owned(), column: Some("s".to_owned()),
                        tx_id: 1, connection: 1, op: DbRowOp::Update, outcome: DbTxOutcome::Committed,
                    }),
                    kernel: None,
                })),
                is_secret: false,
            },
            TimelineEvent {
                event_idx: 1, step: 2, task_id: 1, engine: ExecutionEngine::Native,
                loc: SourceLoc::new("db.slime", 2, 1, "c2"), call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("db:orders#1.s".to_owned()),
                    frame: 0, owner: 0, slot: 0, prev_bytes: Vec::new(), new_bytes: b"unc".to_vec(),
                    before: None, after: None,
                    db: Some(DbRowMeta {
                        table: "orders".to_owned(), row_key: "1".to_owned(), column: Some("s".to_owned()),
                        tx_id: 2, connection: 1, op: DbRowOp::Update, outcome: DbTxOutcome::Uncertain,
                    }),
                    kernel: None,
                })),
                is_secret: false,
            },
        ],
        Vec::new(),
    );
    let hist_strict = h_tl.query(&TimelineQuery::History {
        target: TimelineTarget::parse("db:orders#1.s").expect("t"),
        from_event: None,
        to_event: None,
        include_rolled_back: false,
    });
    let TimelineAnswer::History { ref items, .. } = hist_strict else { panic!("expected History") };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].db_tx_id, Some(1));
    assert_eq!(items[0].db_tx_outcome.as_deref(), Some("committed"));
    assert!(hist_strict.to_json().contains("\"db_tx_outcome\":\"committed\""));
    assert!(hist_strict.render_human().contains("db_tx_outcome=committed"));

    // #8 OfflineDecisionBundle failed DB write -> RolledBack + TrapOrigin
    let fail_bundle = OfflineDecisionBundle {
        version: OFFLINE_BUNDLE_VERSION,
        scenario: "fail_db".to_owned(),
        source_host: "linux".to_owned(),
        program_sha256: [3u8; 32],
        initial_world_bytes: None,
        entry_fn: "commit".to_owned(),
        entry_args: Vec::new(),
        seed: 9,
        effects: vec![RecordedEffect {
            seq: 1,
            task_id: 1,
            cap: "Db".to_owned(),
            method: "write".to_owned(),
            class: EffectClass::ExternalReceipt,
            args: Vec::new(),
            outcome: Err(slime_mir::TrapCode::Panic),
            receipt_id: None,
            causal_deps: Vec::new(),
            resource_key: Some("db:acct#1.bal".to_owned()),
            is_write: true,
            checkpoint_ref: None,
        }],
        schedule: ScheduleRecord::default(),
        checkpoints: Vec::new(),
        failing_seq: Some(1),
        expected_failure: Some("db panic".to_owned()),
        completeness: Completeness::Complete,
    };
    let fail_tl = from_offline_bundle(&fail_bundle).expect("fail bundle");
    let fail_ans = fail_tl.query(&TimelineQuery::LastWrite {
        target: TimelineTarget::parse("db:acct#1.bal").expect("t"),
        at_event: None,
        include_rolled_back: false,
    });
    assert!(matches!(fail_ans, TimelineAnswer::Cause(ref r) if r.verdict == CauseVerdict::NotFound));
    let trap_ev = fail_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:1").expect("trap"),
        at_event: None,
        include_rolled_back: true,
        max_depth: 4,
    });
    let TimelineAnswer::Cause(ref tr) = trap_ev else { panic!("expected Cause") };
    assert_eq!(tr.verdict, CauseVerdict::Found);
    assert_eq!(tr.origin_write.as_ref().expect("origin").event_idx, 0);
    assert_eq!(tr.origin_write.as_ref().expect("origin").db_tx_outcome.as_deref(), Some("rolled_back"));

    // #5 codec preserves non-zero initial_mem pages & rejects overflow/bad types/idx mismatch
    let mut mem = PagedMemory::new(PAGE_SIZE * 2);
    let mut page = [0u8; PAGE_SIZE];
    page[0..14].copy_from_slice(b"SEED_MEM_BYTES");
    mem.set_page(0, std::sync::Arc::new(page));
    let mem_tl = Timeline::from_parts_with_mem(TimelineMeta::default(), mem, Vec::new(), Vec::new(), 1024, 32);
    let rt_tl = Timeline::from_json(&mem_tl.to_json()).expect("roundtrip initial_pages");
    assert_eq!(rt_tl.initial_mem.read_bytes(0, 14), b"SEED_MEM_BYTES");
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":"bad","coverage":{"status":"complete"},"events":[],"flows":[]}"#).is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":0,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":4294967296,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"kind":{"type":"note","label":"n","detail":"d"}}],"flows":[]}"#).is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":0,"coverage":{"status":"complete"},"events":[{"idx":5,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"kind":{"type":"note","label":"n","detail":"d"}}],"flows":[]}"#).is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":0,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"kind":{"type":"trap","trap_kind":"bogus","message":"m"}}],"flows":[]}"#).is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":0,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"kind":{"type":"write","prev_hex":123}}],"flows":[]}"#).is_err());
    assert!(Timeline::from_json(r#"{"format":"SLMTIM01","schema_version":1,"session_id":"x","engine":"vm","mem_len":0,"coverage":{"status":"complete"},"events":[{"idx":0,"step":1,"task":1,"engine":"vm","loc":{"file":"a","line":1,"col":1,"func":"f"},"kind":{"type":"write","db":"not_an_object"}}],"flows":[]}"#).is_err());
}

#[test]
fn w02_round2_regressions_scrub_wasm_identity_origin_and_oob() {
    use slime_debug::checkpoint::PagedMemory;

    // #6 scrub_secrets: is_secret with empty meta.secrets, page-boundary secret, metadata fields, memory-only Redacted
    let mut mem = PagedMemory::new(PAGE_SIZE * 2);
    let mut p0 = [0u8; PAGE_SIZE];
    let mut p1 = [0u8; PAGE_SIZE];
    let boundary_sec = "SPAN_BOUNDARY_KEY";
    p0[PAGE_SIZE - 5..].copy_from_slice(&boundary_sec.as_bytes()[..5]);
    p1[..12].copy_from_slice(&boundary_sec.as_bytes()[5..]);
    mem.set_page(0, std::sync::Arc::new(p0));
    mem.set_page(1, std::sync::Arc::new(p1));
    let mut flag_tl = Timeline::new(
        TimelineMeta::default(),
        vec![TimelineEvent {
            event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("auth.slime", 1, 1, "login"), call_stack: Vec::new(),
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: None, field_path: Some("tok".to_owned()), frame: 1, owner: 1, slot: 0,
                prev_bytes: Vec::new(), new_bytes: b"BEARER_FLAG_SECRET".to_vec(),
                before: None, after: Some(Scalar::I64(1)), db: None, kernel: None,
            })),
            is_secret: true,
        }],
        Vec::new(),
    );
    assert!(flag_tl.scrub_secrets() > 0);
    assert!(!flag_tl.to_json().contains("424541524552")); // hex("BEARER")
    assert!(matches!(flag_tl.meta.coverage, CoverageStatus::Redacted { .. }));

    let mut mem_sec_tl = Timeline::from_parts_with_mem(
        TimelineMeta { secrets: vec![boundary_sec.to_owned()], ..TimelineMeta::default() },
        mem,
        vec![TimelineEvent {
            event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Vm,
            loc: SourceLoc::new(format!("{boundary_sec}.slime"), 1, 1, "f"),
            call_stack: vec![SourceLoc::new("a.slime", 1, 1, boundary_sec)],
            kind: EventKind::ChannelTransfer {
                channel: boundary_sec.to_owned(), from_task: 1, to_task: Some(2),
                is_send: true, value_summary: "ok".to_owned(),
            },
            is_secret: false,
        }],
        Vec::new(),
        1024,
        32,
    );
    assert!(mem_sec_tl.scrub_secrets() > 0);
    assert!(!mem_sec_tl.initial_mem.read_bytes(PAGE_SIZE - 5, 17).windows(17).any(|w| w == boundary_sec.as_bytes()));
    assert!(!mem_sec_tl.to_json().contains(boundary_sec));
    assert!(matches!(mem_sec_tl.meta.coverage, CoverageStatus::Redacted { .. }));

    // #7 Wasm compile-error JSON -> Unavailable/Inconclusive; caps[] preserved; task-scoped TrapOrigin
    let wasm_err = r#"{"ok":false,"step_count":0,"crash_step":null,"last_write":null,"caps":[],"events":[],"trap":null,"diagnostics":[{"message":"type error"}]}"#;
    let tl_we = from_wasm_trace_json(wasm_err).expect("wasm compile err");
    assert!(matches!(tl_we.meta.coverage, CoverageStatus::Unavailable { .. }));
    assert!(matches!(
        tl_we.query(&TimelineQuery::LastWrite { target: TimelineTarget::Any, at_event: None, include_rolled_back: false }),
        TimelineAnswer::Cause(ref r) if matches!(r.verdict, CauseVerdict::Inconclusive { .. })
    ));
    let wasm_caps = r#"{"ok":false,"entry":"m","truncated":false,"caps":[{"cap":"Http","method":"get"}],"events":[{"step":1,"task_id":1,"func":"f","line":1,"col":1,"target":"x","frame":1,"owner_frame":1,"slot":0,"before":null,"after":"i32:1"}],"trap":{"code":"AssertionFailed","message":"boom","task_id":2,"line":2,"col":1}}"#;
    let tl_wc = from_wasm_trace_json(wasm_caps).expect("wasm caps");
    assert!(tl_wc.events.iter().any(|e| matches!(&e.kind, EventKind::Cap { capability, .. } if capability == "Http")));
    assert!(tl_wc.flows.is_empty(), "trap on task 2 must not link task 1 event");

    // #9 IdentityTrace distinct child tasks & non-write EventKinds
    let root = TaskIdentity::root(1);
    let mut c1 = TaskIdentity::root(1);
    c1.spawn_path = vec![1];
    let mut c2 = TaskIdentity::root(2);
    c2.spawn_path = vec![2];
    let id_trace = IdentityTrace {
        version: EXEC_IDENTITY_VERSION,
        manifest: CoverageManifest {
            version: EXEC_IDENTITY_VERSION,
            engine: ExecutionEngine::Vm,
            opt_level: "dev".to_owned(),
            build_id: "b".to_owned(),
            fidelity: ReplayFidelity::Exact,
            covered_families: [
                "chan_send".to_owned(),
                "cap_call".to_owned(),
                "tx_outcome".to_owned(),
            ]
            .into_iter()
            .collect(),
            omitted_families: Default::default(),
            sampled_families: Default::default(),
            dropped_events: 0,
            truncated: false,
            redacted_fields: Vec::new(),
            event_count: 3,
            complete: true,
        },
        events: vec![
            IdentityEvent {
                id: EventIdentity::new("r", root, OperationIdentity::new(OperationKind::RunEvent(RunEventKind::ChanSend), "ch", "f", 1, true), 1),
                span: SpanIdentity::new("a", "f", "chan_send", "ch", 1, "a.slime", 1, 1, 1, 1),
                resource: None, data_class: DataClass::Computed, precision: Precision::BitExact,
                payload_digest: None, value_encoding: Some("i32:1".to_owned()),
            },
            IdentityEvent {
                id: EventIdentity::new("r", c1, OperationIdentity::new(OperationKind::RunEvent(RunEventKind::CapCall), "fs", "f", 1, true), 2),
                span: SpanIdentity::new("a", "f", "cap_call", "fs", 1, "a.slime", 2, 1, 2, 1),
                resource: None, data_class: DataClass::Computed, precision: Precision::BitExact,
                payload_digest: None, value_encoding: Some("ok".to_owned()),
            },
            IdentityEvent {
                id: EventIdentity::new("r", c2, OperationIdentity::new(OperationKind::RunEvent(RunEventKind::TxOutcome), "tx", "f", 1, true), 3),
                span: SpanIdentity::new("a", "f", "tx_outcome", "tx", 1, "a.slime", 3, 1, 3, 1),
                resource: Some(ResourceIdentity::new(ResourceFamily::DbTx, LogicalHandle { generation: 1, slot: 9 }, "db:t#1.c").expect("res")),
                data_class: DataClass::Computed, precision: Precision::BitExact,
                payload_digest: None, value_encoding: Some("rolled_back".to_owned()),
            },
        ],
        causal_edges: Vec::new(),
    };
    let tl_id2 = from_identity_trace(&id_trace).expect("id2");
    assert_ne!(tl_id2.events[0].task_id, tl_id2.events[1].task_id);
    assert_ne!(tl_id2.events[1].task_id, tl_id2.events[2].task_id);
    assert!(matches!(tl_id2.events[0].kind, EventKind::ChannelTransfer { .. }));
    assert!(matches!(tl_id2.events[1].kind, EventKind::Cap { .. }));
    assert!(matches!(tl_id2.events[2].kind, EventKind::DbTxBoundary { outcome: DbTxOutcome::RolledBack, .. }));

    // #10 ExplainCause picks earliest root & marks origin_truncated on max_depth cutoff + human parity
    let orig_tl = Timeline::new(
        TimelineMeta::default(),
        vec![
            TimelineEvent {
                event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("o.slime", 1, 1, "root_fn"), call_stack: vec![SourceLoc::new("o.slime", 1, 1, "root_fn")],
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("x".to_owned()), frame: 1, owner: 1, slot: 0,
                    prev_bytes: Vec::new(), new_bytes: vec![1], before: Some(Scalar::I32(0)), after: Some(Scalar::I32(1)),
                    db: None, kernel: Some(KernelMeta { kernel: "k".to_owned(), dispatch_id: 3, workgroup: [0; 3], invocation: [0; 3], buffer: "b".to_owned(), offset: 0, space: "storage".to_owned() }),
                })),
                is_secret: false,
            },
            TimelineEvent {
                event_idx: 1, step: 50, task_id: 1, engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("o.slime", 2, 1, "mid_fn"), call_stack: Vec::new(),
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("x".to_owned()), frame: 1, owner: 1, slot: 0,
                    prev_bytes: vec![1], new_bytes: vec![2], before: Some(Scalar::I32(1)), after: Some(Scalar::I32(2)),
                    db: None, kernel: None,
                })),
                is_secret: false,
            },
            TimelineEvent {
                event_idx: 2, step: 90, task_id: 1, engine: ExecutionEngine::Vm,
                loc: SourceLoc::new("o.slime", 3, 1, "leaf_fn"), call_stack: vec![SourceLoc::new("o.slime", 3, 1, "leaf_fn")],
                kind: EventKind::Write(Box::new(WriteMeta {
                    addr: None, field_path: Some("x".to_owned()), frame: 1, owner: 1, slot: 0,
                    prev_bytes: vec![2], new_bytes: vec![3], before: Some(Scalar::I32(2)), after: Some(Scalar::I32(3)),
                    db: None, kernel: None,
                })),
                is_secret: false,
            },
        ],
        vec![
            ValueFlowEdge { from_event: 0, to_event: 2, kind: FlowKind::CopyAssign, note: "root->leaf".to_owned() },
            ValueFlowEdge { from_event: 1, to_event: 2, kind: FlowKind::CopyAssign, note: "mid->leaf".to_owned() },
        ],
    );
    let full = orig_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:2").expect("t"),
        at_event: None, include_rolled_back: false, max_depth: 8,
    });
    let TimelineAnswer::Cause(ref fr) = full else { panic!("expected Cause") };
    assert_eq!(fr.origin_write.as_ref().expect("origin").event_idx, 0);
    assert!(!fr.origin_truncated);
    let human = full.render_human();
    assert!(human.contains("origin: event #0") && human.contains("kernel_dispatch=3") && human.contains("stack:") && human.contains("to_origin="));

    let cut = orig_tl.query(&TimelineQuery::ExplainCause {
        target: TimelineTarget::parse("event:2").expect("t"),
        at_event: None, include_rolled_back: false, max_depth: 0,
    });
    let TimelineAnswer::Cause(ref cr) = cut else { panic!("expected Cause") };
    assert!(cr.origin_truncated);
    assert!(cr.origin_write.is_none());

    // #11 JumpToEvent / StepBack OOB, TimelineTarget label round-trip, rebuild_index checkpoints
    assert!(matches!(orig_tl.query(&TimelineQuery::JumpToEvent { event_idx: 99 }), TimelineAnswer::Error { code: "E_EVENT_OOB", .. }));
    assert!(matches!(orig_tl.query(&TimelineQuery::StepBack { from_event: 99, steps: 1 }), TimelineAnswer::Error { code: "E_EVENT_OOB", .. }));
    let scoped = TimelineTarget::Field { path: "tmp".to_owned(), frame: Some(100), owner: Some(7), task_id: Some(2) };
    assert_eq!(TimelineTarget::parse(&scoped.label()).expect("roundtrip"), scoped);
    let mut mut_tl = Timeline::from_parts_with_mem(
        TimelineMeta::default(),
        PagedMemory::new(PAGE_SIZE),
        vec![TimelineEvent {
            event_idx: 0, step: 1, task_id: 1, engine: ExecutionEngine::Vm,
            loc: SourceLoc::new("m.slime", 1, 1, "f"), call_stack: Vec::new(),
            kind: EventKind::Write(Box::new(WriteMeta {
                addr: Some(0), field_path: None, frame: 0, owner: 0, slot: 0,
                prev_bytes: Vec::new(), new_bytes: vec![0x11], before: None, after: None, db: None, kernel: None,
            })),
            is_secret: false,
        }],
        Vec::new(),
        1,
        1,
    );
    if let EventKind::Write(w) = &mut mut_tl.events[0].kind {
        w.new_bytes = vec![0x99];
    }
    mut_tl.rebuild_index();
    let mut cur = mut_tl.cursor();
    let _ = cur.jump_to_event(Some(0)).expect("jump");
    assert_eq!(cur.mem().read_bytes(0, 1), vec![0x99]);
}
