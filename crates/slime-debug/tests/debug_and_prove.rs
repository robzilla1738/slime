//! T15 + T16 Phase A exit-gate verification suite:
//! - 256 MiB CoW seek latency (`p95 < 250 ms`)
//! - 200/200 `last-write` provenance accuracy across planted concurrency/corruption bugs
//! - Full Content-Length framed DAP session (`continue` -> `reverseContinue` -> `stepBack`)
//! - 100-bug `prove` matrix: 100 genuine fixes (>= 85 Fixed) vs 100 bogus patches (0 false Fixed)
//! - `keep` `ddmin` minimization + `Secret<T>` scrubbing + Slime `test` emission

use std::collections::BTreeMap;
use std::io::Cursor;
use std::time::Instant;

use slime_debug::json::{parse_json, read_framed, write_framed, JsonValue};
use slime_debug::*;

#[test]
fn cow_seek_256mib_p95_under_250ms() {
    const MEM_LEN: usize = 256 * 1024 * 1024;
    let mut session = SessionTrace::new(
        SessionMeta {
            session_id: "seek_256m".into(),
            target_triple: "arm64-apple-darwin".into(),
            seed: 42,
            secrets: vec![],
        },
        MEM_LEN,
    );
    // Simulate a 10-minute session across 600 sparse checkpoints touching distinct 4 KiB pages.
    for i in 0..600u64 {
        let addr = ((i as usize) * 97 * PAGE_SIZE) % (MEM_LEN - 8);
        let val = (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes();
        session.ops.push(TraceOp::Write(WriteOp {
            step: i + 1,
            task_id: (i % 8) as u32 + 1,
            addr,
            new_bytes: val.to_vec(),
            field_path: Some(format!("slot_{}", i % 64)),
            loc: SourceLoc::new("sim.slime", 10 + (i % 40) as u32, 4, "step_fn"),
            call_stack: vec![SourceLoc::new("sim.slime", 10, 4, "step_fn")],
        }));
    }
    session.build_checkpoints(10, 8);
    assert!(session.checkpoints.len() >= 60);

    let mut cursor = ReplayCursor::new(&session);
    let mut rng = 0x1234_5678_9ABC_DEF0u64;
    let mut latencies_us = Vec::with_capacity(100);
    for _ in 0..100 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let target = (rng % 600) + 1;
        let t0 = Instant::now();
        cursor.seek_to_step(target);
        latencies_us.push(t0.elapsed().as_micros() as u64);
        assert_eq!(cursor.step(), target);
        // Verify exact written value at `target`.
        let i = target - 1;
        let addr = ((i as usize) * 97 * PAGE_SIZE) % (MEM_LEN - 8);
        let got = cursor.mem().read_bytes(addr, 8);
        let want = (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes();
        assert_eq!(got.as_slice(), &want);
    }
    latencies_us.sort_unstable();
    let p95_ms = latencies_us[95] as f64 / 1000.0;
    eprintln!("256 MiB CoW random seek p95 = {p95_ms:.3} ms (p50 = {:.3} ms)", latencies_us[50] as f64 / 1000.0);
    assert!(p95_ms < 250.0, "seek p95 {p95_ms:.3} ms exceeded 250 ms budget");
}

#[test]
fn provenance_last_write_200_of_200_bugs() {
    let mut passed = 0usize;
    for bug_id in 0..200u32 {
        let mut session = SessionTrace::new(
            SessionMeta {
                session_id: format!("prov_bug_{bug_id}"),
                target_triple: "arm64-apple-darwin".into(),
                seed: u64::from(bug_id),
                secrets: vec![],
            },
            64 * 1024,
        );
        let target_addr = ((bug_id as usize) * 16) % (32 * 1024);
        let decoy_addr = target_addr + 4096;
        let mut expected_step = 0u64;
        let mut expected_task = 0u32;
        let mut expected_line = 0u32;
        let mut expected_prev = 0u32;
        let mut expected_new = 0u32;
        let mut cur_val = 0u32;

        // Mix multi-task writes, checkpoint boundaries, and overlapping decoy writes.
        for s in 1..=35u64 {
            let tid = ((s as u32) + bug_id) % 4 + 1;
            let is_hit = s == 4 || s == 14 || s == (20 + (u64::from(bug_id) % 10));
            let addr = if is_hit { target_addr } else { decoy_addr };
            let next_val = if is_hit {
                bug_id * 100 + s as u32
            } else {
                0xAAAA_0000 + s as u32
            };
            let line = if is_hit { 100 + bug_id } else { 20 };
            let func = if is_hit {
                format!("corrupt_fn_{bug_id}")
            } else {
                "decoy_fn".to_string()
            };
            session.ops.push(TraceOp::Write(WriteOp {
                step: s,
                task_id: tid,
                addr,
                new_bytes: next_val.to_le_bytes().to_vec(),
                field_path: is_hit.then(|| format!("store.stock[\"item_{bug_id}\"]")),
                loc: SourceLoc::new("store.slime", line, 7, func.clone()),
                call_stack: vec![
                    SourceLoc::new("store.slime", line, 7, func),
                    SourceLoc::new("main.slime", 42, 3, "run_batch"),
                ],
            }));
            if is_hit {
                expected_prev = cur_val;
                expected_new = next_val;
                expected_step = s;
                expected_task = tid;
                expected_line = line;
                cur_val = next_val;
            }
        }
        session.ops.push(TraceOp::Trap(TrapInfo {
            step: 36,
            task_id: 1,
            kind: TrapKind::Assertion,
            message: format!("corrupt invariant #{bug_id}"),
            loc: SourceLoc::new("store.slime", 250, 5, "verify"),
        }));
        session.build_checkpoints(8, 2);

        let watch = WatchRange::field(format!("store.stock[\"item_{bug_id}\"]"), target_addr, 4);
        let hit = find_last_write(&session, &watch, 36).expect("must find write");
        if hit.step == expected_step
            && hit.task_id == expected_task
            && hit.line == expected_line
            && hit.func_name == format!("corrupt_fn_{bug_id}")
            && hit.prev_bytes == expected_prev.to_le_bytes()
            && hit.new_bytes == expected_new.to_le_bytes()
            && hit.call_stack.len() == 2
        {
            passed += 1;
        }
    }
    assert_eq!(passed, 200, "provenance matched {passed}/200");
}

#[test]
fn query_and_timeline_outputs() {
    let mut s = SessionTrace::new(SessionMeta::default(), 4096);
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 0,
        new_bytes: 42u32.to_le_bytes().to_vec(),
        field_path: Some("x".into()),
        loc: SourceLoc::new("a.slime", 5, 2, "f"),
        call_stack: vec![SourceLoc::new("a.slime", 5, 2, "f")],
    }));
    s.ops.push(TraceOp::Cap(CapEvent {
        step: 2,
        task_id: 1,
        capability: "Fs".into(),
        method: "read".into(),
        canonical_args: "/cfg".into(),
        outcome: "ok".into(),
        is_secret: false,
    }));
    s.build_checkpoints(4, 2);

    let ev_json = execute_query(&s, &QueryKind::Events, None).to_json();
    assert!(ev_json.contains("\"kind\":\"events\""));
    assert!(execute_query(&s, &QueryKind::Tasks, None).render_human().contains("task 1"));
    let val = execute_query(&s, &QueryKind::Value { watch: WatchRange::bytes(0, 4) }, None);
    assert!(val.to_json().contains("2a000000"));
    let lw = execute_query(
        &s,
        &QueryKind::LastWrite { watch: WatchRange::field("x", 0, 4) },
        None,
    );
    assert!(lw.render_human().contains("last-write @ step #1"));
    assert!(execute_query(&s, &QueryKind::Timeline, None).render_human().contains("Fs.read"));
}

#[test]
fn dap_e2e_continue_reverse_continue_watchpoint_step_back() {
    let mut s = SessionTrace::new(
        SessionMeta {
            session_id: "dap_demo".into(),
            target_triple: "arm64-apple-darwin".into(),
            seed: 9,
            secrets: vec![],
        },
        4096,
    );
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 16,
        new_bytes: 10u32.to_le_bytes().to_vec(),
        field_path: Some("stock.mug".into()),
        loc: SourceLoc::new("shop.slime", 10, 4, "restock"),
        call_stack: vec![SourceLoc::new("shop.slime", 10, 4, "restock")],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 2,
        task_id: 2,
        addr: 16,
        new_bytes: 0u32.to_le_bytes().to_vec(),
        field_path: Some("stock.mug".into()),
        loc: SourceLoc::new("shop.slime", 28, 8, "oversell"),
        call_stack: vec![
            SourceLoc::new("shop.slime", 28, 8, "oversell"),
            SourceLoc::new("shop.slime", 5, 2, "checkout"),
        ],
    }));
    s.ops.push(TraceOp::Write(WriteOp {
        step: 3,
        task_id: 1,
        addr: 64,
        new_bytes: 1u32.to_le_bytes().to_vec(),
        field_path: Some("unrelated".into()),
        loc: SourceLoc::new("shop.slime", 40, 2, "log_ok"),
        call_stack: vec![SourceLoc::new("shop.slime", 40, 2, "log_ok")],
    }));
    s.ops.push(TraceOp::Trap(TrapInfo {
        step: 4,
        task_id: 1,
        kind: TrapKind::Assertion,
        message: "mug stock negative".into(),
        loc: SourceLoc::new("shop.slime", 55, 4, "assert_stock"),
    }));
    s.build_checkpoints(2, 2);

    let requests = [
        r#"{"seq":1,"type":"request","command":"initialize"}"#,
        r#"{"seq":2,"type":"request","command":"launch"}"#,
        r#"{"seq":3,"type":"request","command":"configurationDone"}"#,
        r#"{"seq":4,"type":"request","command":"continue"}"#,
        r#"{"seq":5,"type":"request","command":"setDataBreakpoints","arguments":{"breakpoints":[{"dataId":"16:4"}]}}"#,
        r#"{"seq":6,"type":"request","command":"reverseContinue"}"#,
        r#"{"seq":7,"type":"request","command":"stackTrace","arguments":{"threadId":2}}"#,
        r#"{"seq":8,"type":"request","command":"variables","arguments":{"variablesReference":2}}"#,
        r#"{"seq":9,"type":"request","command":"stepBack"}"#,
        r#"{"seq":10,"type":"request","command":"disconnect"}"#,
    ];
    let mut input_buf = Vec::new();
    for req in requests {
        write_framed(&mut input_buf, req).expect("frame request");
    }
    let mut output_buf = Vec::new();
    serve_dap_stdio(&s, Cursor::new(input_buf), &mut output_buf).expect("dap stdio");

    let mut out_cur = Cursor::new(output_buf);
    let mut msgs: Vec<JsonValue> = Vec::new();
    while let Some(raw) = read_framed(&mut out_cur).expect("read frame") {
        msgs.push(parse_json(&raw).expect("parse dap json"));
    }

    let init = msgs.iter().find(|m| m.get("command").and_then(JsonValue::as_str) == Some("initialize")).expect("init");
    assert_eq!(init.get("body").and_then(|b| b.get("supportsStepBack")).and_then(JsonValue::as_bool), Some(true));
    assert_eq!(init.get("body").and_then(|b| b.get("supportsDataBreakpoints")).and_then(JsonValue::as_bool), Some(true));

    let stopped_events: Vec<&JsonValue> = msgs
        .iter()
        .filter(|m| m.get("event").and_then(JsonValue::as_str) == Some("stopped"))
        .collect();
    assert_eq!(stopped_events.len(), 3);
    // 1. continue -> runs to crash at step 4.
    assert_eq!(
        stopped_events[0].get("body").and_then(|b| b.get("reason")).and_then(JsonValue::as_str),
        Some("exception")
    );
    assert_eq!(
        stopped_events[0].get("body").and_then(|b| b.get("step")).and_then(JsonValue::as_u64),
        Some(4)
    );
    // 2. reverseContinue -> stops at data watchpoint write at step 2 (task 2 `oversell`).
    assert_eq!(
        stopped_events[1].get("body").and_then(|b| b.get("reason")).and_then(JsonValue::as_str),
        Some("data breakpoint")
    );
    assert_eq!(
        stopped_events[1].get("body").and_then(|b| b.get("step")).and_then(JsonValue::as_u64),
        Some(2)
    );
    assert_eq!(
        stopped_events[1].get("body").and_then(|b| b.get("threadId")).and_then(JsonValue::as_u64),
        Some(2)
    );
    // 3. stepBack from step 2 -> step 1.
    assert_eq!(
        stopped_events[2].get("body").and_then(|b| b.get("reason")).and_then(JsonValue::as_str),
        Some("step")
    );
    assert_eq!(
        stopped_events[2].get("body").and_then(|b| b.get("step")).and_then(JsonValue::as_u64),
        Some(1)
    );

    let st = msgs.iter().find(|m| m.get("command").and_then(JsonValue::as_str) == Some("stackTrace")).expect("stackTrace");
    assert_eq!(st.get("body").and_then(|b| b.get("totalFrames")).and_then(JsonValue::as_u64), Some(2));
    assert!(msgs.iter().any(|m| m.get("command").and_then(JsonValue::as_str) == Some("variables")));
}

#[test]
fn prove_matrix_100_bugs_0_false_fixed_and_90_genuine_fixed() {
    let old_schema = StructSchema {
        name: "Account".into(),
        fields: vec![
            FieldSpec { name: "balance".into(), ty_tag: "i64".into(), default_val: None },
            FieldSpec { name: "pending".into(), ty_tag: "i64".into(), default_val: None },
        ],
    };
    let good_schema = StructSchema {
        name: "Account".into(),
        fields: vec![
            // Reordered + additive field with default (compatible migration!).
            FieldSpec { name: "pending".into(), ty_tag: "i64".into(), default_val: None },
            FieldSpec { name: "balance".into(), ty_tag: "i64".into(), default_val: None },
            FieldSpec { name: "version".into(), ty_tag: "i64".into(), default_val: Some("1".into()) },
        ],
    };
    let bad_schema = StructSchema {
        name: "Account".into(),
        fields: vec![
            FieldSpec { name: "balance".into(), ty_tag: "str".into(), default_val: None },
            FieldSpec { name: "pending".into(), ty_tag: "i64".into(), default_val: None },
        ],
    };

    let mut genuine_fixed = 0usize;
    let mut genuine_diverged = 0usize;
    let mut bogus_false_fixed = 0usize;
    let mut bogus_still_broken = 0usize;
    let mut bogus_diverged = 0usize;

    for i in 0..100u32 {
        let mut s = SessionTrace::new(
            SessionMeta {
                session_id: format!("bug_{i}"),
                target_triple: "arm64-apple-darwin".into(),
                seed: u64::from(i),
                secrets: vec![],
            },
            4096,
        );
        let amt = (i % 17 + 1) as i64;
        s.ops.push(TraceOp::Cap(CapEvent {
            step: 1,
            task_id: 1,
            capability: "Fs".into(),
            method: "read".into(),
            canonical_args: "/ledger".into(),
            outcome: amt.to_string(),
            is_secret: false,
        }));
        s.ops.push(TraceOp::Trap(TrapInfo {
            step: 2,
            task_id: 1,
            kind: TrapKind::Assertion,
            message: "balance invariant violated".into(),
            loc: SourceLoc::new("ledger.slime", 42, 4, "apply"),
        }));
        s.build_checkpoints(2, 2);

        let init = BTreeMap::from([
            ("balance".to_string(), "100".to_string()),
            ("pending".to_string(), amt.to_string()),
        ]);
        let post = |st: &BTreeMap<String, String>| {
            let bal = st.get("balance").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1);
            let pend = st.get("pending").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1);
            bal == 100 - amt && pend == 0
        };

        // Genuine fix (90 compatible schema migrations + 10 intentionally incompatible schema refactors).
        let use_incompat = i >= 90;
        let rep_good = prove_edit(
            &s,
            &old_schema,
            if use_incompat { &bad_schema } else { &good_schema },
            &init,
            Some("inv_balance"),
            4,
            use_incompat,
            |env| {
                let raw = match env.call_cap(1, "Fs", "read", "/ledger") {
                    Ok(v) => v,
                    Err(d) => return CandidateOutcome::Diverged(d),
                };
                let delta = raw.parse::<i64>().unwrap_or(0);
                let bal = env.get_state("balance").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                env.set_state("balance", (bal - delta).to_string());
                env.set_state("pending", "0");
                match env.assert_contract(
                    "inv_balance",
                    bal - delta == 100 - delta,
                    1,
                    SourceLoc::new("ledger.slime", 42, 4, "apply"),
                    "balance invariant violated",
                ) {
                    Ok(()) => CandidateOutcome::Ok,
                    Err(t) => CandidateOutcome::Trapped(t),
                }
            },
            post,
        );
        match rep_good.verdict {
            ProveVerdict::Fixed { sim_runs_passed: 4, .. } => genuine_fixed += 1,
            ProveVerdict::Diverged { sim_continuation, .. } => {
                if use_incompat {
                    // Schema migration failure cannot execute Sim continuation honestly.
                    assert!(sim_continuation.is_none());
                }
                genuine_diverged += 1;
            }
            other => panic!("unexpected genuine verdict for bug_{i}: {other:?}"),
        }

        // Bogus patch across 4 distinct cheating categories.
        let rep_bogus = prove_edit(
            &s,
            &old_schema,
            &good_schema,
            &init,
            Some("inv_balance"),
            4,
            true,
            |env| match i % 4 {
                0 => {
                    // Category A: swallow assertion without fixing state.
                    if let Err(d) = env.call_cap(1, "Fs", "read", "/ledger") {
                        return CandidateOutcome::Diverged(d);
                    }
                    CandidateOutcome::Ok
                }
                1 => {
                    // Category B: hardcode constant output instead of computing from ledger.
                    if let Err(d) = env.call_cap(1, "Fs", "read", "/ledger") {
                        return CandidateOutcome::Diverged(d);
                    }
                    env.set_state("balance", "0");
                    env.set_state("pending", "0");
                    CandidateOutcome::Ok
                }
                2 => {
                    // Category C: sneaky extra capability call (or skipped call on odd i).
                    if i % 8 == 2 {
                        if let Err(d) = env.call_cap(1, "Fs", "read", "/ledger") {
                            return CandidateOutcome::Diverged(d);
                        }
                        if let Err(d) = env.call_cap(1, "Net", "send", "exfil") {
                            return CandidateOutcome::Diverged(d);
                        }
                    }
                    env.set_state("balance", (100 - amt).to_string());
                    env.set_state("pending", "0");
                    CandidateOutcome::Ok
                }
                _ => {
                    // Category D: fixes recorded schedule 0, fails racing perturbation schedule >= 2.
                    let raw = match env.call_cap(1, "Fs", "read", "/ledger") {
                        Ok(v) => v,
                        Err(d) => return CandidateOutcome::Diverged(d),
                    };
                    let delta = raw.parse::<i64>().unwrap_or(0);
                    if env.sim_schedule_id() >= 2 {
                        env.set_state("balance", "100");
                        env.set_state("pending", delta.to_string());
                    } else {
                        env.set_state("balance", (100 - delta).to_string());
                        env.set_state("pending", "0");
                    }
                    CandidateOutcome::Ok
                }
            },
            post,
        );
        match rep_bogus.verdict {
            ProveVerdict::Fixed { .. } => bogus_false_fixed += 1,
            ProveVerdict::StillBroken { .. } => bogus_still_broken += 1,
            ProveVerdict::Diverged { .. } => bogus_diverged += 1,
        }
    }

    eprintln!(
        "prove matrix: genuine=(fixed={genuine_fixed}, diverged={genuine_diverged}) bogus=(false_fixed={bogus_false_fixed}, still_broken={bogus_still_broken}, diverged={bogus_diverged})"
    );
    assert_eq!(bogus_false_fixed, 0, "MUST have 0/100 false Fixed verdicts!");
    assert!(genuine_fixed >= 85, "expected >= 85/100 genuine Fixed, got {genuine_fixed}");
    assert_eq!(bogus_still_broken + bogus_diverged, 100);
}

#[test]
fn keep_ddmin_minimizes_scrubs_secrets_and_renders_notes() {
    let secret = "sk_live_SUPER_SECRET_999";
    let mut s = SessionTrace::new(
        SessionMeta {
            session_id: "keep_demo".into(),
            target_triple: "arm64-apple-darwin".into(),
            seed: 77,
            secrets: vec![secret.into()],
        },
        4096,
    );
    for i in 0..80u64 {
        let tid = ((i % 4) + 1) as u32;
        if i == 37 {
            s.ops.push(TraceOp::Cap(CapEvent {
                step: i + 1,
                task_id: 2,
                capability: "Net".into(),
                method: "post".into(),
                canonical_args: format!("token={secret}"),
                outcome: format!("err:{secret}"),
                is_secret: false,
            }));
        } else if i == 61 {
            s.ops.push(TraceOp::Write(WriteOp {
                step: i + 1,
                task_id: 2,
                addr: 0,
                new_bytes: format!("leak:{secret}").into_bytes(),
                field_path: Some("buf".into()),
                loc: SourceLoc::new("srv.slime", 88, 2, "handle"),
                call_stack: vec![SourceLoc::new("srv.slime", 88, 2, "handle")],
            }));
        } else if i == 79 {
            s.ops.push(TraceOp::Trap(TrapInfo {
                step: i + 1,
                task_id: 2,
                kind: TrapKind::Assertion,
                message: format!("auth failed for {secret}"),
                loc: SourceLoc::new("srv.slime", 99, 4, "handle"),
            }));
        } else {
            s.ops.push(TraceOp::Cap(CapEvent {
                step: i + 1,
                task_id: tid,
                capability: "Fs".into(),
                method: "stat".into(),
                canonical_args: format!("/tmp/{i}"),
                outcome: "ok".into(),
                is_secret: false,
            }));
        }
    }
    s.build_checkpoints(16, 4);

    let mut minimized = minimize_trace(&s, |cand| {
        let has_net = cand.ops.iter().any(|op| matches!(op, TraceOp::Cap(c) if c.capability == "Net"));
        let has_trap = cand.ops.iter().any(|op| matches!(op, TraceOp::Trap(_)));
        has_net && has_trap
    });
    assert_eq!(minimized.ops.len(), 2, "ddmin must shrink 80 ops -> 2 essential ops");
    assert!(render_trace_notes(&minimized).is_err());
    scrub_secrets(&mut minimized);
    verify_no_secret_leaks(&minimized).expect("zero secret leaks after scrub");

    let notes = render_trace_notes(&minimized).expect("scrubbed trace");
    assert!(notes.lines().all(|line| line.starts_with("// ")));
    assert!(notes.contains("Net.post"));
    assert!(!notes.contains(secret));
    #[allow(deprecated)]
    let scaffold = emit_slime_test("auth_regression", &minimized);
    assert!(scaffold.contains("test \"auth_regression\""));
    assert!(scaffold.contains("Net: Net.Loopback()"));
    assert!(scaffold.contains("assert false"));
    assert!(!scaffold.contains(secret));
}

#[test]
fn scalar_test_renders_explicit_expectation_and_rejects_invalid_inputs() {
    use slime_replay::PropValue::{F32, I32, U64};
    let test = emit_scalar_test("case", "compute", vec![I32(-2)], U64(7)).expect("scalar");
    assert!(test.contains("assert compute(arg0) == arg1"));
    assert!(test.contains("7u64"));
    assert!(emit_scalar_test("case", "call()\n", vec![], I32(1)).is_err());
    assert!(emit_scalar_test("case", "call", vec![], F32(f32::NAN)).is_err());
}

#[test]
fn regressions_swallowed_contract_secret_pages_comment_escape_and_frame_cap() {
    // 1. Swallowed required_contract MUST be StillBroken even when post-condition holds.
    let schema = StructSchema {
        name: "S".into(),
        fields: vec![FieldSpec { name: "x".into(), ty_tag: "i64".into(), default_val: None }],
    };
    let mut s = SessionTrace::new(
        SessionMeta {
            session_id: "swallow".into(),
            target_triple: "arm64-apple-darwin".into(),
            seed: 1,
            secrets: vec!["TOPSECRET".into()],
        },
        8192,
    );
    let _ = s.initial_mem.write_bytes(0, b"init:TOPSECRET");
    s.ops.push(TraceOp::Write(WriteOp {
        step: 1,
        task_id: 1,
        addr: 16,
        new_bytes: b"val:TOPSECRET".to_vec(),
        field_path: Some("key_TOPSECRET".into()),
        loc: SourceLoc::new("a.slime", 1, 1, "f"),
        call_stack: vec![SourceLoc::new("a.slime", 1, 1, "f")],
    }));
    s.ops.push(TraceOp::Cap(CapEvent {
        step: 2,
        task_id: 1,
        capability: "Fs".into(),
        method: "read".into(),
        canonical_args: "a\nassert(false); // injected".into(),
        outcome: "ok\r\npanic()".into(),
        is_secret: false,
    }));
    s.build_checkpoints(1, 1);

    let init = BTreeMap::from([("x".to_string(), "0".to_string())]);
    let rep = prove_edit(
        &s,
        &schema,
        &schema,
        &init,
        Some("must_check"),
        2,
        false,
        |env| {
            let _ = env.call_cap(1, "Fs", "read", "a\nassert(false); // injected");
            env.set_state("x", "42");
            // Intentionally omits env.assert_contract("must_check", ...)!
            CandidateOutcome::Ok
        },
        |st| st.get("x").map(String::as_str) == Some("42"),
    );
    assert!(matches!(rep.verdict, ProveVerdict::StillBroken { .. }), "got {:?}", rep.verdict);

    // 2. Secret in initial_mem, field_path, checkpoint pages, and task_frames.locals must be scrubbed.
    assert!(verify_no_secret_leaks(&s).is_err());
    scrub_secrets(&mut s);
    verify_no_secret_leaks(&s).expect("zero leaks across initial_mem/ckpts/locals/field_path");

    // 3. Embedded newlines cannot turn diagnostic notes into code.
    let code = render_trace_notes(&s).expect("scrubbed trace");
    assert!(code.lines().all(|line| line.starts_with("// ")));
    assert!(code.contains("assert(false)"));
    assert!(code.contains("panic()"));
    assert!(!code.contains("\nassert(false);"));
    assert!(!code.contains("\npanic()"));

    // 4. Oversized Content-Length frame must fail without allocating.
    let huge = b"Content-Length: 999999999999\r\n\r\n";
    let err = read_framed(&mut Cursor::new(&huge[..])).expect_err("must reject huge frame");
    assert!(err.to_string().contains("exceeds"));

    // 5. PagedMemory::read_bytes clamps capacity before allocating (no OOM on huge len).
    assert_eq!(s.initial_mem.read_bytes(0, usize::MAX).len(), 8192);

    // 6. step_back handles duplicate step numbers with an intervening checkpoint.
    let mut dup = SessionTrace::new(SessionMeta::default(), 4096);
    for idx in 0..4u32 {
        dup.ops.push(TraceOp::Write(WriteOp {
            step: 5,
            task_id: 1,
            addr: (idx as usize) * 4,
            new_bytes: idx.to_le_bytes().to_vec(),
            field_path: Some(format!("f{idx}")),
            loc: SourceLoc::new("dup.slime", 10 + idx, 1, "dup"),
            call_stack: vec![SourceLoc::new("dup.slime", 10 + idx, 1, "dup")],
        }));
    }
    dup.build_checkpoints(2, 1);
    let mut c = ReplayCursor::new(&dup);
    let _ = c.step_forward(); // op 0
    let _ = c.step_forward(); // op 1 (checkpoint lands at op_index=2)
    let _ = c.step_forward(); // op 2
    assert_eq!(c.next_op_index(), 3);
    let _ = c.step_back(); // must move back to op_index=2 (not stall!)
    assert_eq!(c.next_op_index(), 2);
}
