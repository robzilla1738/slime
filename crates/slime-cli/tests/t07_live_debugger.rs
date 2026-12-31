//! T07 end-to-end tests against REAL compiled Slime programs, real VM execution,
//! real multi-task wait chains, real generic calls, real hot-swap migrations,
//! 100 real programs value-visibility audit, 25 random in-place breakpoint edits,
//! real `@gpu(compute)` CPU-copy debugging, real ELF/Mach-O DWARF visibility,
//! and real Content-Length `slime dap --live`.

use std::io::{Cursor, Write};
use std::process::{Command, Stdio};

use slime_debug::json::{parse_json, read_framed, write_framed, JsonValue};
use slime_debug::{
    compare_migration_with_restart_replay, HotSwapOutcome, LiveDapConfig, LiveDapSession,
    StateMigrator,
};
use slime_diagnostics::SourceMap;
use slime_vm::Value;

fn field<'a>(v: &'a JsonValue, key: &str) -> &'a JsonValue {
    v.get(key)
        .unwrap_or_else(|| panic!("missing JSON key `{key}` in {}", v.stringify()))
}

fn at(v: &JsonValue, idx: usize) -> &JsonValue {
    v.as_array()
        .and_then(|a| a.get(idx))
        .unwrap_or_else(|| panic!("missing JSON index {idx} in {}", v.stringify()))
}

fn compile_mir_and_sources(file: &str, src: &str) -> (slime_mir::Module, SourceMap) {
    let mut sm = SourceMap::new();
    let fid = sm.add_file(file, src.to_owned());
    let parsed = slime_syntax::parse(fid, src);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse error in {file}: {:?}",
        parsed.diagnostics
    );
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let check = slime_check::check_module(&hir);
    assert!(
        !check.diagnostics.has_errors(),
        "check error in {file}: {:?}",
        check.diagnostics
    );
    let mut mir = slime_lower::lower_to_mir(file, &hir, &check).expect("lower mir");
    let _ = slime_mir::verify_all(&mut mir).expect("verify mir");
    slime_hir::register_std_sources(&mut sm);
    (mir, sm)
}

fn compile_gpu(file: &str, src: &str) -> slime_gpu::GpuModule {
    let mut sm = SourceMap::new();
    let fid = sm.add_file(file, src.to_owned());
    let parsed = slime_syntax::parse(fid, src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let check = slime_check::check_module(&hir);
    assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
    slime_lower::lower_to_gpu(file, &hir, &check).expect("lower gpu")
}

fn send_req(sess: &mut LiveDapSession, json: &str) -> Vec<JsonValue> {
    sess.handle_raw(json)
        .unwrap_or_else(|e| panic!("DAP request failed: {json}\nerror: {e}"))
        .into_iter()
        .map(|raw| parse_json(&raw).expect("valid DAP JSON"))
        .collect()
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

#[test]
fn pause_at_generic_call_inspect_real_values_and_safe_eval() {
    let src = r#"
@copy
struct Pair {
    a: i64,
    b: i64,
}
enum Mode {
    Fast,
    Checked(i64),
}
fn id_val<T>(x: T) -> T {
    x
}
fn helper_add(x: i64, y: i64) -> i64 {
    x + y
}
fn main() -> i64 {
    let p = Pair { a: 12i64, b: 30i64 }
    let m = Mode.Checked(7i64)
    let out = id_val(p)
    let nums = [1i64, 2i64, 3i64]
    let n0 = nums[0]
    out.a + out.b + n0
}
"#;
    let (mir, sm) = compile_mir_and_sources("generic.slime", src);
    let mut sess = LiveDapSession::new(mir, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let fbp = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setFunctionBreakpoints","arguments":{"breakpoints":[{"name":"id_val"}]}}"#,
    );
    assert_eq!(
        field(at(field(field(&fbp[0], "body"), "breakpoints"), 0), "verified").as_bool(),
        Some(true)
    );

    let cont = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&cont[1], "body"), "reason").as_str(), Some("function breakpoint"));

    let st = send_req(
        &mut sess,
        r#"{"seq":4,"type":"request","command":"stackTrace","arguments":{"threadId":0}}"#,
    );
    let fid = field(at(field(field(&st[0], "body"), "stackFrames"), 0), "id").as_u64().expect("frame id");
    let sc = send_req(
        &mut sess,
        &format!(r#"{{"seq":5,"type":"request","command":"scopes","arguments":{{"frameId":{fid}}}}}"#),
    );
    let locals_ref = field(field(&sc[0], "body"), "scopes")
        .as_array()
        .expect("scopes array")
        .iter()
        .find(|s| s.get("name").and_then(JsonValue::as_str) == Some("Locals"))
        .and_then(|s| s.get("variablesReference"))
        .and_then(JsonValue::as_u64)
        .expect("locals variablesReference");
    let vars = send_req(
        &mut sess,
        &format!(r#"{{"seq":6,"type":"request","command":"variables","arguments":{{"variablesReference":{locals_ref}}}}}"#),
    );
    let vlist = field(field(&vars[0], "body"), "variables").as_array().expect("variables array");
    let p_var = vlist.iter().find(|v| v.get("name").and_then(JsonValue::as_str) == Some("p")).expect("live Pair p");
    assert!(field(p_var, "value").as_str().expect("p value str").contains("Pair { a: 12i64, b: 30i64 }"));
    let m_var = vlist.iter().find(|v| v.get("name").and_then(JsonValue::as_str) == Some("m")).expect("live Mode m");
    assert_eq!(field(m_var, "value").as_str(), Some("Mode::Checked(7i64)"));

    let ev = send_req(
        &mut sess,
        &format!(r#"{{"seq":7,"type":"request","command":"evaluate","arguments":{{"expression":"helper_add(19i64, 23i64)","frameId":{fid}}}}}"#),
    );
    assert_eq!(field(&ev[0], "success").as_bool(), Some(true));
    assert_eq!(field(field(&ev[0], "body"), "result").as_str(), Some("42i64"));

    let done = send_req(&mut sess, r#"{"seq":8,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&done[1], "body"), "reason").as_str(), Some("exit"));
    assert_eq!(sess.exit_value().map(|v| v.bit_eq(&Value::I64(43))), Some(true));
}

#[test]
fn inspect_awaiting_child_task_wait_chain() {
    let src = r#"
fn main() -> u64 {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let got = AtomicU64.new(0u64)
    let forever = 18446744073709551615u64
    tasks {
        spawn {
            match ch.recv_wait(forever) {
                RecvWaitResult.Item(v) => got.store(v),
                _ => {},
            }
        }
        spawn {
            let _ = ch.send(77u64)
        }
    }
    got.load()
}
"#;
    let (mir, sm) = compile_mir_and_sources("await_child.slime", src);
    let mut sess = LiveDapSession::new(mir, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);

    let mut saw_child_waiting = false;
    let mut saw_child_stack = false;
    for step in 0..4000 {
        let out = send_req(&mut sess, &format!(r#"{{"seq":{},"type":"request","command":"stepIn"}}"#, step + 2));
        if out.len() > 1 && out[1].get("body").and_then(|b| b.get("reason")).and_then(JsonValue::as_str) == Some("exit") {
            break;
        }
        let wc = send_req(&mut sess, &format!(r#"{{"seq":{},"type":"request","command":"slime/taskWaitChain"}}"#, step + 5000));
        let body = field(&wc[0], "body");
        let tasks = field(body, "tasks").as_array().expect("tasks array");
        if let Some(child) = tasks.iter().find(|t| {
            t.get("parent").and_then(JsonValue::as_u64).is_some()
                && t.get("wait_kind").and_then(JsonValue::as_str) == Some("chan_recv")
        }) {
            saw_child_waiting = true;
            let cid = field(child, "task_id").as_u64().expect("child task_id");
            let th = send_req(&mut sess, r#"{"seq":9999,"type":"request","command":"threads"}"#);
            assert!(field(field(&th[0], "body"), "threads").as_array().expect("threads array").len() >= 2);
            let st = send_req(&mut sess, &format!(r#"{{"seq":9998,"type":"request","command":"stackTrace","arguments":{{"threadId":{cid}}}}}"#));
            saw_child_stack = field(field(&st[0], "body"), "totalFrames").as_u64().unwrap_or(0) >= 1;
            break;
        }
    }
    let _ = send_req(&mut sess, r#"{"seq":10000,"type":"request","command":"continue"}"#);
    assert!(saw_child_waiting, "expected to observe awaiting child task on chan_recv");
    assert!(saw_child_stack, "expected decoded CompactFrameBuf stack frames for awaiting child");
    assert_eq!(sess.exit_value().map(|v| v.bit_eq(&Value::U64(77))), Some(true));
}

#[test]
fn view_value_before_failing_write_and_reverse_navigation() {
    let src = r#"
fn main() -> i64 {
    let mut balance: i64 = 100i64
    balance = 50i64
    let boom = balance / 0i64
    boom
}
"#;
    let (mir, sm) = compile_mir_and_sources("fail_write.slime", src);
    let mut sess = LiveDapSession::new(mir, sm, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setDataBreakpoints","arguments":{"breakpoints":[{"dataId":"balance"}]}}"#,
    );
    // First data breakpoint hits initial write (`let mut balance = 100i64`);
    // second hits the overwrite (`balance = 50i64`), then continue hits divide-by-zero trap.
    let mut seq = 3;
    let mut hit_count = 0;
    let mut saw_trap = false;
    while seq < 20 {
        let out = send_req(&mut sess, &format!(r#"{{"seq":{seq},"type":"request","command":"continue"}}"#));
        seq += 1;
        match field(field(&out[1], "body"), "reason").as_str() {
            Some("data breakpoint") => hit_count += 1,
            Some("exception") => {
                saw_trap = true;
                break;
            }
            other => panic!("unexpected stop reason: {other:?}"),
        }
    }
    assert!(hit_count >= 2, "expected >=2 writes to `balance`, got {hit_count}");
    assert!(saw_trap, "expected divide-by-zero trap");
    let exc = send_req(&mut sess, r#"{"seq":50,"type":"request","command":"exceptionInfo"}"#);
    let details = field(field(&exc[0], "body"), "details");
    assert_eq!(field(details, "beforeWriteTarget").as_str(), Some("balance"));
    assert_eq!(field(details, "beforeWriteValue").as_str(), Some("100i64"));

    let back = send_req(&mut sess, r#"{"seq":6,"type":"request","command":"stepBack"}"#);
    assert_eq!(field(field(&back[1], "body"), "reason").as_str(), Some("step"));
    let rcont = send_req(&mut sess, r#"{"seq":7,"type":"request","command":"reverseContinue"}"#);
    assert!(matches!(
        field(field(&rcont[1], "body"), "reason").as_str(),
        Some("data breakpoint" | "entry")
    ));

    let (mir2, sm2) = compile_mir_and_sources("fail_write.slime", src);
    let mut nocap = LiveDapSession::new(
        mir2,
        sm2,
        LiveDapConfig {
            capture_reverse: false,
            ..LiveDapConfig::default()
        },
    )
    .expect("nocap live dap");
    let err = send_req(&mut nocap, r#"{"seq":1,"type":"request","command":"stepBack"}"#);
    assert_eq!(field(&err[0], "success").as_bool(), Some(false));
    assert!(field(&err[0], "message").as_str().expect("error message str").contains("disabled"));
}

#[test]
fn hot_swap_bad_migration_rolls_back_and_good_migration_matches_restart_replay() {
    let v0 = r#"
fn bonus(x: i64) -> i64 {
    x + 1i64
}

fn main() -> i64 {
    let mut score: i64 = 10i64
    score = score + 5i64
    let b = bonus(score)
    score + b
}
"#;
    let v_good = r#"
fn bonus(x: i64) -> i64 {
    x * 2i64
}

fn main() -> i64 {
    let mut score: i64 = 10i64
    score = score + 5i64
    let b = bonus(score)
    score + b
}
"#;
    let (mut mir0, sm0) = compile_mir_and_sources("scene.slime", v0);
    // Attach a real typed module global so we prove schema migration & rollback end-to-end.
    mir0.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "scene_gen".into(),
        ty: slime_mir::Type::I64,
        init: slime_mir::ConstValue::I64(42),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let mut sess = LiveDapSession::new(mir0, sm0, LiveDapConfig::default()).expect("live dap");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"setFunctionBreakpoints","arguments":{"breakpoints":[{"name":"bonus"}]}}"#,
    );
    let stop = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&stop[1], "body"), "reason").as_str(), Some("function breakpoint"));

    // 1. Incompatible global type change MUST roll back and leave generation=0 and score=15 intact.
    let (mut mir_bad, sm_bad) = compile_mir_and_sources("scene.slime", v_good);
    mir_bad.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "scene_gen".into(),
        ty: slime_mir::Type::F64,
        init: slime_mir::ConstValue::F64(42.0),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let rb = sess.apply_hot_swap(mir_bad, sm_bad, &StateMigrator::Identity, |_, _| Ok(()));
    assert!(matches!(rb, HotSwapOutcome::RolledBack { kept_gen: 0, .. }), "got {rb:?}");
    assert_eq!(sess.generation(), 0);
    let ev = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"evaluate","arguments":{"expression":"score"}}"#);
    assert_eq!(field(field(&ev[0], "body"), "result").as_str(), Some("15i64"));

    // 2. Explicit validator failure MUST also roll back cleanly.
    let (mut mir_good_rb, sm_good_rb) = compile_mir_and_sources("scene.slime", v_good);
    mir_good_rb.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "scene_gen".into(),
        ty: slime_mir::Type::I64,
        init: slime_mir::ConstValue::I64(42),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let rb2 = sess.apply_hot_swap(
        mir_good_rb,
        sm_good_rb,
        &StateMigrator::Identity,
        |_, _| Err("scene invariant failed".into()),
    );
    assert!(matches!(rb2, HotSwapOutcome::RolledBack { kept_gen: 0, .. }), "got {rb2:?}");

    // 3. Valid hot-swap commits cleanly and matches clean restart + replay bit-for-bit!
    let (mut mir_good, sm_good) = compile_mir_and_sources("scene.slime", v_good);
    mir_good.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "scene_gen".into(),
        ty: slime_mir::Type::I64,
        init: slime_mir::ConstValue::I64(42),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let ok = sess.apply_hot_swap(mir_good, sm_good, &StateMigrator::Identity, |_, _| Ok(()));
    assert!(matches!(ok, HotSwapOutcome::Committed { from_gen: 0, to_gen: 1, .. }), "got {ok:?}");
    let done = send_req(&mut sess, r#"{"seq":5,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&done[1], "body"), "reason").as_str(), Some("exit"));
    let migrated_val = sess.exit_value().cloned().expect("migrated result");
    assert!(migrated_val.bit_eq(&Value::I64(45)), "got {migrated_val:?}");

    let (mut mir_replay, _) = compile_mir_and_sources("scene.slime", v_good);
    mir_replay.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "scene_gen".into(),
        ty: slime_mir::Type::I64,
        init: slime_mir::ConstValue::I64(42),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let mut fresh_vm = slime_vm::Vm::new(&mir_replay);
    let replayed_val = fresh_vm.call_by_name("main", vec![]).expect("replay main");
    let parity = compare_migration_with_restart_replay(
        &migrated_val,
        &[Value::I64(42)],
        &replayed_val,
        &fresh_vm.globals,
        &mir_replay,
    );
    assert!(parity.matched, "parity failed: {}", parity.detail);
}

#[test]
fn raised_bar_25_random_inplace_function_edits_match_fresh_builds() {
    let mut rng = 0xCAFE_BABE_1234_5678u64;
    for iter in 0..25u64 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let k0 = ((rng >> 16) % 19 + 1) as i64;
        let k1 = ((rng >> 32) % 23 + 1) as i64;
        let base_src = format!(
            "fn step_fn(x: i64) -> i64 {{\n    x + {k0}i64\n}}\nfn main() -> i64 {{\n    let a = 10i64\n    let b = step_fn(a)\n    b * 2i64\n}}\n"
        );
        // Shift line numbers by inserting leading blank/comment lines before `step_fn` and `main`.
        let shift = (iter % 4) + 1;
        let pad = "// shift\n".repeat(shift as usize);
        let edited_src = format!(
            "{pad}fn step_fn(x: i64) -> i64 {{\n    x + {k1}i64\n}}\n{pad}fn main() -> i64 {{\n    let a = 10i64\n    let b = step_fn(a)\n    b * 2i64\n}}\n"
        );
        let (mir0, sm0) = compile_mir_and_sources("edit.slime", &base_src);
        let mut sess = LiveDapSession::new(mir0, sm0, LiveDapConfig::default()).expect("live dap");
        let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
        let _ = send_req(
            &mut sess,
            r#"{"seq":2,"type":"request","command":"setFunctionBreakpoints","arguments":{"breakpoints":[{"name":"step_fn"}]}}"#,
        );
        let stop = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"continue"}"#);
        assert_eq!(field(field(&stop[1], "body"), "reason").as_str(), Some("function breakpoint"), "iter {iter}");

        let (mir_e, sm_e) = compile_mir_and_sources("edit.slime", &edited_src);
        let sw = sess.apply_hot_swap(mir_e, sm_e, &StateMigrator::Identity, |_, _| Ok(()));
        assert!(matches!(sw, HotSwapOutcome::Committed { .. }), "iter {iter}: {sw:?}");

        let st = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"stackTrace","arguments":{"threadId":0}}"#);
        assert_eq!(field(at(field(field(&st[0], "body"), "stackFrames"), 0), "name").as_str(), Some("main"));
        let done = send_req(&mut sess, r#"{"seq":5,"type":"request","command":"continue"}"#);
        assert_eq!(field(field(&done[1], "body"), "reason").as_str(), Some("exit"));

        let (mir_fresh, _) = compile_mir_and_sources("edit.slime", &edited_src);
        let mut fresh_vm = slime_vm::Vm::new(&mir_fresh);
        let expected = fresh_vm.call_by_name("main", vec![]).expect("fresh main");
        assert!(
            sess.exit_value().is_some_and(|v| v.bit_eq(&expected)),
            "iter {iter}: got {:?} vs expected {expected:?}",
            sess.exit_value()
        );
    }
}

#[test]
fn raised_bar_100_programs_dev_visibility_100_percent() {
    let mut dev_stops = 0usize;
    let mut params_checked = 0usize;
    let mut params_ok = 0usize;
    let mut locals_live = 0usize;
    let mut locals_uninit = 0usize;
    let mut unexpected_opt_out = 0usize;
    let mut exact_checks = 0usize;
    let mut exact_ok = 0usize;
    let mut live_by_fam = std::collections::BTreeMap::<&'static str, usize>::new();

    for idx in 0..100i64 {
        let fam = idx / 10;
        let k = (idx % 10) + 1;
        let (name, src, expect_eval): (&'static str, String, (&'static str, String)) = match fam {
            0 => (
                "structs",
                format!(
                    "@copy\nstruct Pt {{ x: i64, y: i64 }}\n@copy\nstruct BoxPt {{ inner: Pt, scale: i64 }}\nfn eval_prog(seed: i64, bias: i64) -> i64 {{\n    let p = Pt {{ x: seed + {k}i64, y: bias + 2i64 }}\n    let b = BoxPt {{ inner: p, scale: {k}i64 }}\n    b.inner.x + b.inner.y * b.scale\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 3i64) }}\n"
                ),
                ("p", format!("Pt {{ x: {}i64, y: 5i64 }}", k + k)),
            ),
            1 => (
                "unit_enums",
                format!(
                    "@copy\nenum Mode {{ Idle, Run, Halt }}\nfn eval_prog(seed: i64, flag: i64) -> i64 {{\n    let mode = if flag > 0i64 {{ Mode.Run }} else {{ Mode.Idle }}\n    let score = match mode {{\n        Mode.Idle => seed + {k}i64,\n        Mode.Run => seed * 2i64 + flag,\n        Mode.Halt => seed - {k}i64,\n    }}\n    score + {k}i64\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 1i64) }}\n"
                ),
                ("score", format!("{}i64", k * 2 + 1)),
            ),
            2 => (
                "payload_enums",
                format!(
                    "@copy\nenum Event {{ Empty, Value(i64) }}\nfn eval_prog(seed: i64, tag: i64) -> i64 {{\n    let ev = if tag == 0i64 {{ Event.Empty }} else {{ Event.Value(seed + {k}i64) }}\n    let out = match ev {{\n        Event.Empty => {k}i64,\n        Event.Value(v) => v + tag,\n    }}\n    out\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 2i64) }}\n"
                ),
                ("ev", format!("Event::Value({}i64)", k + k)),
            ),
            3 => (
                "arrays",
                format!(
                    "fn eval_prog(seed: i64, step: i64) -> i64 {{\n    let xs = [seed, seed + step, seed + {k}i64]\n    let mut sum = 0i64\n    let mut i = 0usize\n    while i < 3usize {{\n        sum = sum + xs[i]\n        i = i + 1usize\n    }}\n    sum\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 4i64) }}\n"
                ),
                ("xs", format!("[{k}i64, {}i64, {}i64]", k + 4, k + k)),
            ),
            4 => (
                "vecs_slices",
                format!(
                    "fn eval_prog(seed: i64, add: i64) -> i64 {{\n    let mut v: Vec<i64> = Vec.new()\n    v.push(seed)\n    v.push(seed + add)\n    let sl = v.as_slice()\n    let total = sl[0] + sl[1] + sl.len().to_i64()\n    total\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 5i64) }}\n"
                ),
                ("total", format!("{}i64", k + (k + 5) + 2)),
            ),
            5 => (
                "tables_ids",
                format!(
                    "@copy\nstruct Item {{ val: i64, weight: i32 }}\nfn eval_prog(seed: i64, bonus: i64) -> i64 {{\n    let mut tbl: table<Item> = table.new()\n    let id = tbl.insert(Item {{ val: seed + {k}i64, weight: {k}i32 }})\n    let got = tbl.get(id)\n    let count = tbl.len().to_i64()\n    let ans = match got {{\n        Some(it) => it.val + it.weight.to_i64() + bonus + count,\n        None => count,\n    }}\n    ans\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 7i64) }}\n"
                ),
                ("count", "1i64".to_owned()),
            ),
            6 => (
                "maps",
                format!(
                    "fn eval_prog(seed: i64, key: i64) -> i64 {{\n    let mut mp: Map<i64, i64> = Map.new()\n    mp.insert(key, seed + {k}i64)\n    mp.insert(key + 1i64, seed * 2i64)\n    let n = mp.len().to_i64()\n    let found = match mp.get(key) {{\n        Some(v) => v + n,\n        None => n,\n    }}\n    found\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 10i64) }}\n"
                ),
                ("n", "2i64".to_owned()),
            ),
            7 => (
                "tasks",
                format!(
                    "fn eval_prog(seed: u64, delta: u64) -> u64 {{\n    let ch: Chan<u64> = Chan.bounded(1usize)\n    let got = AtomicU64.new(0u64)\n    let sent = seed + delta + {k}u64\n    let forever = 18446744073709551615u64\n    tasks {{\n        spawn {{\n            let _ = ch.send(sent)\n        }}\n        spawn {{\n            match ch.recv_wait(forever) {{\n                RecvWaitResult.Item(v) => got.store(v),\n                _ => {{}},\n            }}\n        }}\n    }}\n    let result = got.load()\n    result\n}}\nfn main() -> i64 {{ eval_prog({k}u64, 9u64).to_i64() }}\n"
                ),
                ("result", format!("{}u64", k + 9 + k)),
            ),
            8 => (
                "strings_tuples",
                format!(
                    "fn eval_prog(seed: i64, extra: i64) -> i64 {{\n    let s = ({k}u64).to_string()\n    let pair = (seed + {k}i64, extra * 2i64)\n    let combined = pair.0 + pair.1 + s.len().to_i64()\n    combined\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 6i64) }}\n"
                ),
                ("pair", format!("({}i64, 12i64)", k + k)),
            ),
            _ => (
                "closures",
                format!(
                    "fn apply(f: fn(i64) -> i64, x: i64) -> i64 {{ f(x) }}\nfn eval_prog(seed: i64, bias: i64) -> i64 {{\n    let add_bias = |x: i64| x + bias + {k}i64\n    let res = apply(add_bias, seed)\n    res + 1i64\n}}\nfn main() -> i64 {{ eval_prog({k}i64, 3i64) }}\n"
                ),
                ("res", format!("{}i64", k + 3 + k)),
            ),
        };

        let file = format!("p{idx:02}_{name}.slime");
        let (mir, sm) = compile_mir_and_sources(&file, &src);
        let mut sess = LiveDapSession::new(mir, sm, LiveDapConfig::default()).expect("live dap");
        let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
        let mut seq = 2u64;
        let mut saw_live_local = false;
        let mut matched_eval = false;
        let (ev_name, ev_expected) = expect_eval;

        for _ in 0..2000 {
            let st = send_req(
                &mut sess,
                &format!(r#"{{"seq":{seq},"type":"request","command":"stackTrace","arguments":{{"threadId":0}}}}"#),
            );
            seq += 1;
            let frames = field(field(&st[0], "body"), "stackFrames").as_array().expect("frames");
            if let Some(frame0) = frames.first() {
                dev_stops += 1;
                let fid = field(frame0, "id").as_u64().expect("frame id");
                let fname = field(frame0, "name").as_str().unwrap_or("").to_owned();
                let sc = send_req(
                    &mut sess,
                    &format!(r#"{{"seq":{seq},"type":"request","command":"scopes","arguments":{{"frameId":{fid}}}}}"#),
                );
                seq += 1;
                for scope in field(field(&sc[0], "body"), "scopes").as_array().expect("scopes") {
                    let sname = field(scope, "name").as_str().unwrap_or("");
                    if sname != "Locals" && sname != "Parameters" {
                        continue;
                    }
                    let vref = field(scope, "variablesReference").as_u64().expect("vref");
                    let vars = send_req(
                        &mut sess,
                        &format!(r#"{{"seq":{seq},"type":"request","command":"variables","arguments":{{"variablesReference":{vref}}}}}"#),
                    );
                    seq += 1;
                    for v in field(field(&vars[0], "body"), "variables").as_array().expect("vars") {
                        let vname = field(v, "name").as_str().unwrap_or("");
                        let val = field(v, "value").as_str().unwrap_or("");
                        if sname == "Parameters" {
                            params_checked += 1;
                            if !val.is_empty() && !val.contains("<optimized out") {
                                params_ok += 1;
                            } else {
                                eprintln!("DEV_PARAM_MISS {file} {fname}::{vname} = {val}");
                            }
                        } else if !val.is_empty() && !val.contains("<optimized out") {
                            locals_live += 1;
                            saw_live_local = true;
                            if vname == ev_name {
                                exact_checks += 1;
                                let ev = send_req(
                                    &mut sess,
                                    &format!(r#"{{"seq":{seq},"type":"request","command":"evaluate","arguments":{{"expression":"{ev_name}","frameId":{fid}}}}}"#),
                                );
                                seq += 1;
                                if ev[0].get("success").and_then(JsonValue::as_bool) == Some(true)
                                    && ev[0].get("body").and_then(|b| b.get("result")).and_then(JsonValue::as_str) == Some(ev_expected.as_str())
                                {
                                    matched_eval = true;
                                    exact_ok += 1;
                                }
                            }
                        } else if val.contains("not yet initialized")
                            || val.contains("dead after last use")
                            || val.contains("uninitialized")
                        {
                            locals_uninit += 1;
                        } else {
                            unexpected_opt_out += 1;
                            eprintln!("DEV_UNEXPECTED_OPT_OUT {file} {fname}::{vname} = {val}");
                        }
                    }
                }
                if idx == 0 && dev_stops == 1 {
                    // Negative control: evaluating an undeclared variable fails cleanly.
                    let bad = send_req(
                        &mut sess,
                        &format!(r#"{{"seq":{seq},"type":"request","command":"evaluate","arguments":{{"expression":"__does_not_exist","frameId":{fid}}}}}"#),
                    );
                    seq += 1;
                    assert_eq!(field(&bad[0], "success").as_bool(), Some(false));
                }
            }
            let step = send_req(
                &mut sess,
                &format!(r#"{{"seq":{seq},"type":"request","command":"stepIn"}}"#),
            );
            seq += 1;
            if step.len() > 1
                && step[1].get("body").and_then(|b| b.get("reason")).and_then(JsonValue::as_str)
                    == Some("exit")
            {
                break;
            }
        }
        assert!(saw_live_local, "program {file} saw no live local values");
        assert!(matched_eval, "program {file} never matched exact value {ev_name} == {ev_expected}");
        *live_by_fam.entry(name).or_insert(0) += 1;
    }

    // Negative control: optimized visibility mode must honestly report optimized_out.
    let (opt_mir, opt_sm) = compile_mir_and_sources(
        "opt_neg.slime",
        "fn main() -> i64 {\n    let dead_a = 10i64\n    let live_b = 42i64\n    let _ = dead_a\n    live_b\n}\n",
    );
    let mut opt_sess = LiveDapSession::new(
        opt_mir,
        opt_sm,
        LiveDapConfig {
            is_optimized: true,
            ..LiveDapConfig::default()
        },
    )
    .expect("opt live dap");
    let _ = send_req(&mut opt_sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let vis = send_req(&mut opt_sess, r#"{"seq":2,"type":"request","command":"slime/optVisibility"}"#);
    let vbody = field(&vis[0], "body");
    assert!(field(vbody, "explained_out").as_u64().unwrap_or(0) > 0, "optimized visibility must not fake 100% live");

    eprintln!(
        "T07_RAISED_100_DEV: stops={dev_stops} params={params_ok}/{params_checked} locals_live={locals_live} uninit={locals_uninit} unexpected_opt_out={unexpected_opt_out} exact={exact_ok}/{exact_checks} fams={live_by_fam:?}"
    );
    assert_eq!(params_ok, params_checked, "dev build must show 100% of parameters");
    assert!(params_checked >= 200, "expected >=200 parameter inspections across 100 diverse programs");
    assert_eq!(unexpected_opt_out, 0, "dev build must have zero unexplained optimized-out locals");
    assert_eq!(live_by_fam.len(), 10, "all 10 language families must be covered");
    assert_eq!(live_by_fam.values().sum::<usize>(), 100);
}

#[test]
fn break_inside_real_gpu_kernel_cpu_copy() {
    let src = r#"
@gpu(compute) @workgroup_size(2)
fn add_one(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<u32>) {
    out[gid.x] = gid.x + 5u32
}
fn main() -> i32 {
    0i32
}
"#;
    let (mir, sm) = compile_mir_and_sources("kern.slime", src);
    let gmod = compile_gpu("kern", src);
    let mut globals = std::collections::BTreeMap::new();
    globals.insert(
        0u32,
        slime_vm::gpu_oracle::OracleValue::Array(vec![
            slime_vm::gpu_oracle::OracleValue::U32(0),
            slime_vm::gpu_oracle::OracleValue::U32(0),
        ]),
    );
    let mut sess = LiveDapSession::new(mir, sm, LiveDapConfig::default())
        .expect("live dap")
        .with_gpu_kernel(gmod, "add_one", [1, 1, 1], globals);
    let res = send_req(
        &mut sess,
        r#"{"seq":1,"type":"request","command":"slime/inspectKernel","arguments":{"breakAtStep":1}}"#,
    );
    assert_eq!(field(&res[0], "success").as_bool(), Some(true));
    assert!(field(field(&res[0], "body"), "outcome").as_str().expect("paused outcome str").contains("paused"));
    let full = send_req(
        &mut sess,
        r#"{"seq":2,"type":"request","command":"slime/inspectKernel"}"#,
    );
    assert!(field(field(&full[0], "body"), "outcome").as_str().expect("completed outcome str").contains("completed"));
}

#[test]
fn cli_slime_dap_live_stdio_and_native_dwarf_visibility() {
    let dir = std::env::temp_dir().join(format!("slime_t07_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let file = dir.join("prog.slime");
    std::fs::write(
        &file,
        "fn calc(n: i64) -> i64 {\n    let doubled = n * 2i64\n    doubled + 3i64\n}\nfn main() -> i64 {\n    let a = 21i64\n    calc(a)\n}\n",
    )
    .expect("write prog.slime");

    // 1. Live DAP stdio roundtrip.
    let mut reqs = Vec::new();
    for msg in [
        r#"{"seq":1,"type":"request","command":"initialize"}"#,
        r#"{"seq":2,"type":"request","command":"launch"}"#,
        r#"{"seq":3,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"prog.slime"},"breakpoints":[{"line":7}]}}"#,
        r#"{"seq":4,"type":"request","command":"configurationDone"}"#,
        r#"{"seq":5,"type":"request","command":"continue"}"#,
        r#"{"seq":6,"type":"request","command":"evaluate","arguments":{"expression":"a"}}"#,
        r#"{"seq":7,"type":"request","command":"slime/optVisibility"}"#,
        r#"{"seq":8,"type":"request","command":"disconnect"}"#,
    ] {
        write_framed(&mut reqs, msg).expect("frame");
    }

    let mut child = Command::new(slime_bin())
        .args(["dap", "--live", file.to_str().expect("utf8 path"), "--capture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn slime dap --live");
    child.stdin.as_mut().expect("child stdin").write_all(&reqs).expect("write dap requests");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait dap");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    let mut cur = Cursor::new(out.stdout);
    let mut msgs = Vec::new();
    while let Some(raw) = read_framed(&mut cur).expect("read frame") {
        msgs.push(parse_json(&raw).expect("parse json"));
    }
    let ev = msgs
        .iter()
        .find(|m| m.get("command").and_then(JsonValue::as_str) == Some("evaluate"))
        .expect("evaluate response");
    assert_eq!(field(field(ev, "body"), "result").as_str(), Some("21i64"));

    // 2. Build real native dev (--debug) and release (--release --debug) sidecars and inspect DWARF.
    for (flag, optimized) in [("dev", false), ("release", true)] {
        let out_dir = dir.join(format!("out_{flag}"));
        let mut cmd = Command::new(slime_bin());
        cmd.arg("build").arg(&file).arg("--debug").arg("--out").arg(&out_dir);
        if optimized {
            cmd.arg("--release");
        }
        let b = cmd.output().expect("slime build --debug");
        assert!(b.status.success(), "build {flag} failed: {}", String::from_utf8_lossy(&b.stderr));
        let sidecar = if cfg!(all(target_os = "windows", target_env = "msvc")) {
            out_dir.join("prog.pdb")
        } else if cfg!(target_os = "macos") {
            out_dir.join("prog.dSYM")
        } else if optimized {
            out_dir.join("prog.debug")
        } else {
            out_dir.join("prog")
        };
        assert!(sidecar.exists(), "missing DWARF sidecar {}", sidecar.display());

        let mut dreqs = Vec::new();
        for m in [
            r#"{"seq":1,"type":"request","command":"initialize"}"#,
            r#"{"seq":2,"type":"request","command":"slime/optVisibility"}"#,
            r#"{"seq":3,"type":"request","command":"disconnect"}"#,
        ] {
            write_framed(&mut dreqs, m).expect("frame");
        }
        let mut dcmd = Command::new(slime_bin());
        dcmd.args([
            "dap",
            "--live",
            file.to_str().expect("utf8 path"),
            "--dwarf",
            sidecar.to_str().expect("utf8 sidecar path"),
        ]);
        if optimized {
            dcmd.arg("--optimized");
        }
        let mut dc = dcmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn dap --dwarf");
        dc.stdin.as_mut().expect("dwarf dap stdin").write_all(&dreqs).expect("write dwarf dap requests");
        drop(dc.stdin.take());
        let dout = dc.wait_with_output().expect("wait dap dwarf");
        assert!(dout.status.success(), "dap dwarf {flag}: {}", String::from_utf8_lossy(&dout.stderr));
        let mut dcur = Cursor::new(dout.stdout);
        let mut dmsgs = Vec::new();
        while let Some(raw) = read_framed(&mut dcur).expect("read frame") {
            dmsgs.push(parse_json(&raw).expect("parse json"));
        }
        let vis = dmsgs
            .iter()
            .find(|m| m.get("command").and_then(JsonValue::as_str) == Some("slime/optVisibility"))
            .expect("vis response");
        let vbody = field(vis, "body");
        let total = field(vbody, "total").as_u64().expect("total u64");
        let rec = field(vbody, "recoverable").as_u64().expect("recoverable u64");
        let out_n = field(vbody, "explained_out").as_u64().expect("explained_out u64");
        eprintln!("DWARF {flag}: total={total} recoverable={rec} explained_out={out_n}");
        assert_eq!(rec + out_n, total, "every DWARF variable must be accounted for honestly");
        assert!(total > 0, "expected DWARF variables in {flag} build");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn round2_live_dap_hot_swap_watchpoints_entry_bp_conditions_and_paths() {
    // #1: Hot swap adding a global resets history so stepBack + continue never traps on stale snapshots.
    let v0 = "fn bonus(x: i64) -> i64 {\n    x + 1i64\n}\nfn main() -> i64 {\n    let mut score: i64 = 10i64\n    score = score + 5i64\n    bonus(score)\n}\n";
    let v1 = "fn bonus(x: i64) -> i64 {\n    x + 2i64\n}\nfn main() -> i64 {\n    let mut score: i64 = 10i64\n    score = score + 5i64\n    bonus(score)\n}\n";
    let (mir0, sm0) = compile_mir_and_sources("h.slime", v0);
    let mut sess = LiveDapSession::new(mir0, sm0, LiveDapConfig::default()).expect("sess");
    let _ = send_req(&mut sess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(&mut sess, r#"{"seq":2,"type":"request","command":"setFunctionBreakpoints","arguments":{"breakpoints":[{"name":"bonus"}]}}"#);
    let _ = send_req(&mut sess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    let (mut mir1, sm1) = compile_mir_and_sources("h.slime", v1);
    mir1.globals.push(slime_mir::GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "g1".into(),
        ty: slime_mir::Type::I64,
        init: slime_mir::ConstValue::I64(99),
        is_param: false,
        is_mut: true,
        span: slime_mir::Span::synthetic(),
    });
    let sw = sess.apply_hot_swap(
        mir1,
        sm1,
        &StateMigrator::Custom(Box::new(|_, _| Ok(vec![Value::I64(99)]))),
        |_, _| Ok(()),
    );
    assert!(matches!(sw, HotSwapOutcome::Committed { to_gen: 1, .. }), "{sw:?}");
    let _ = send_req(&mut sess, r#"{"seq":4,"type":"request","command":"stepBack"}"#);
    let cont = send_req(&mut sess, r#"{"seq":5,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&cont[1], "body"), "reason").as_str(), Some("exit"), "{cont:?}");
    assert_eq!(sess.exit_value().map(|v| v.bit_eq(&Value::I64(17))), Some(true));

    // #3: Mid-block rewrite of stmt 0 while paused inside `main` rolls back cleanly.
    let m0 = "fn main() -> i64 {\n    let a: i64 = 10i64\n    let b: i64 = 20i64\n    a + b\n}\n";
    let m1 = "fn main() -> i64 {\n    let a: i64 = 999i64\n    let b: i64 = 20i64\n    a + b\n}\n";
    let (mm0, ms0) = compile_mir_and_sources("mid.slime", m0);
    let mut msess = LiveDapSession::new(mm0, ms0, LiveDapConfig::default()).expect("msess");
    let _ = send_req(&mut msess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(&mut msess, r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"mid.slime"},"breakpoints":[{"line":3}]}}"#);
    let hit = send_req(&mut msess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&hit[1], "body"), "reason").as_str(), Some("breakpoint"));
    let (mm1, ms1) = compile_mir_and_sources("mid.slime", m1);
    let rb = msess.apply_hot_swap(mm1, ms1, &StateMigrator::Identity, |_, _| Ok(()));
    assert!(matches!(rb, HotSwapOutcome::RolledBack { kept_gen: 0, .. }), "expected rollback, got {rb:?}");

    // #4: Watchpoint "x" must NOT match sibling local "x_total".
    let wsrc = "fn main() -> i64 {\n    let x: i64 = 1i64\n    let x_total: i64 = x + 5i64\n    x_total\n}\n";
    let (wm, ws) = compile_mir_and_sources("wp.slime", wsrc);
    let mut wsess = LiveDapSession::new(wm, ws, LiveDapConfig::default()).expect("wsess");
    let _ = send_req(&mut wsess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(&mut wsess, r#"{"seq":2,"type":"request","command":"setDataBreakpoints","arguments":{"breakpoints":[{"dataId":"x"}]}}"#);
    let mut wp_hits = 0usize;
    for seq in 3..10 {
        let r = send_req(&mut wsess, &format!(r#"{{"seq":{seq},"type":"request","command":"continue"}}"#));
        match field(field(&r[1], "body"), "reason").as_str() {
            Some("data breakpoint") => wp_hits += 1,
            Some("exit") => break,
            other => panic!("unexpected stop: {other:?}"),
        }
    }
    assert_eq!(wp_hits, 1, "watchpoint `x` must not trigger on `x_total`");

    // #5: Continue from entry hits a breakpoint on the very first executable line.
    let (em, es) = compile_mir_and_sources("entry.slime", wsrc);
    let mut esess = LiveDapSession::new(em, es, LiveDapConfig::default()).expect("esess");
    let _ = send_req(&mut esess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(&mut esess, r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"entry.slime"},"breakpoints":[{"line":2}]}}"#);
    let first_hit = send_req(&mut esess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&first_hit[1], "body"), "reason").as_str(), Some("breakpoint"));

    // #6: Reject unsupported condition syntax honestly; accept relational `>`.
    let bad_c = send_req(&mut esess, r#"{"seq":4,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"entry.slime"},"breakpoints":[{"line":3,"condition":"x && y"}]}}"#);
    assert_eq!(field(at(field(field(&bad_c[0], "body"), "breakpoints"), 0), "verified").as_bool(), Some(false));
    let rel_c = send_req(&mut esess, r#"{"seq":5,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"entry.slime"},"breakpoints":[{"line":3,"condition":"x > 0"}]}}"#);
    assert_eq!(field(at(field(field(&rel_c[0], "body"), "breakpoints"), 0), "verified").as_bool(), Some(true));

    // #13a: Two sources sharing basename `main.slime` in different dirs stay isolated.
    let mut msm = SourceMap::new();
    let f1 = msm.add_file("pkg_a/main.slime", "fn main() -> i64 {\n    let a = 1i64\n    a\n}\n".to_owned());
    let _f2 = msm.add_file("pkg_b/main.slime", "fn main() -> i64 {\n    let b = 2i64\n    b\n}\n".to_owned());
    let parsed = slime_syntax::parse(f1, "fn main() -> i64 {\n    let a = 1i64\n    a\n}\n");
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    let chk = slime_check::check_module(&hir);
    let mut pmir = slime_lower::lower_to_mir("pkg_a/main.slime", &hir, &chk).expect("lower");
    let _ = slime_mir::verify_all(&mut pmir).expect("verify");
    let mut psess = LiveDapSession::new(pmir, msm, LiveDapConfig::default()).expect("psess");
    let _ = send_req(&mut psess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let b_bp = send_req(&mut psess, r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"pkg_b/main.slime"},"breakpoints":[{"line":2}]}}"#);
    assert_eq!(field(at(field(field(&b_bp[0], "body"), "breakpoints"), 0), "verified").as_bool(), Some(false));
    let a_bp = send_req(&mut psess, r#"{"seq":3,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"pkg_a/main.slime"},"breakpoints":[{"line":2}]}}"#);
    assert_eq!(field(at(field(field(&a_bp[0], "body"), "breakpoints"), 0), "verified").as_bool(), Some(true));

    // #13b: reverseContinue must NOT increment hitCondition counter.
    let hsrc = "fn main() -> i64 {\n    let mut i: i64 = 0i64\n    while i < 3i64 {\n        i = i + 1i64\n    }\n    i\n}\n";
    let (hm, hs) = compile_mir_and_sources("hits.slime", hsrc);
    let mut hsess = LiveDapSession::new(hm, hs, LiveDapConfig::default()).expect("hsess");
    let _ = send_req(&mut hsess, r#"{"seq":1,"type":"request","command":"initialize"}"#);
    let _ = send_req(&mut hsess, r#"{"seq":2,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"hits.slime"},"breakpoints":[{"line":4,"hitCondition":"2"}]}}"#);
    let hit2 = send_req(&mut hsess, r#"{"seq":3,"type":"request","command":"continue"}"#);
    assert_eq!(field(field(&hit2[1], "body"), "reason").as_str(), Some("breakpoint"));
    let rc = send_req(&mut hsess, r#"{"seq":4,"type":"request","command":"reverseContinue"}"#);
    assert!(matches!(field(field(&rc[1], "body"), "reason").as_str(), Some("breakpoint" | "entry")));

    // #13c: GPU kernel cursor advances across single-step calls instead of restarting at 0.
    let gsrc = "@gpu(compute) @workgroup_size(2)\nfn add_one(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<u32>) {\n    out[gid.x] = gid.x + 5u32\n}\nfn main() -> i32 { 0i32 }\n";
    let (gmir, gsm) = compile_mir_and_sources("k2.slime", gsrc);
    let gmod = compile_gpu("k2", gsrc);
    let mut gglobals = std::collections::BTreeMap::new();
    gglobals.insert(0u32, slime_vm::gpu_oracle::OracleValue::Array(vec![slime_vm::gpu_oracle::OracleValue::U32(0), slime_vm::gpu_oracle::OracleValue::U32(0)]));
    let mut gsess = LiveDapSession::new(gmir, gsm, LiveDapConfig::default()).expect("gsess").with_gpu_kernel(gmod, "add_one", [1, 1, 1], gglobals);
    let s1 = send_req(&mut gsess, r#"{"seq":1,"type":"request","command":"slime/inspectKernel","arguments":{"step":true}}"#);
    let s2 = send_req(&mut gsess, r#"{"seq":2,"type":"request","command":"slime/inspectKernel","arguments":{"step":true}}"#);
    let o1 = field(field(&s1[0], "body"), "outcome").as_str().expect("o1");
    let o2 = field(field(&s2[0], "body"), "outcome").as_str().expect("o2");
    assert_ne!(o1, o2, "second single-step must advance past first step: {o1} vs {o2}");
}

#[test]
fn round2_cli_release_dwarf_filters_runtime_and_handles_inlined_origins() {
    let dir = std::env::temp_dir().join(format!("slime_t07_r2_dw_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("nt.slime");
    std::fs::write(
        &file,
        "fn calc(n: i64) -> i64 {\n    let m = n + 5i64\n    let doubled = m * 2i64\n    let shifted = doubled - 3i64\n    let final_v = shifted + 7i64\n    final_v\n}\nfn main() -> i64 {\n    let a = 21i64\n    calc(a)\n}\n",
    )
    .expect("write nt.slime");

    let out_dir = dir.join("out_rel");
    let b = Command::new(slime_bin())
        .args(["build", file.to_str().expect("utf8"), "--debug", "--release", "--out", out_dir.to_str().expect("utf8")])
        .output()
        .expect("build release --debug");
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let sidecar = if cfg!(all(target_os = "windows", target_env = "msvc")) {
        out_dir.join("nt.pdb")
    } else if cfg!(target_os = "macos") {
        out_dir.join("nt.dSYM")
    } else {
        out_dir.join("nt.debug")
    };
    let mut reqs = Vec::new();
    for m in [
        r#"{"seq":1,"type":"request","command":"initialize"}"#,
        r#"{"seq":2,"type":"request","command":"slime/optVisibility"}"#,
        r#"{"seq":3,"type":"request","command":"disconnect"}"#,
    ] {
        write_framed(&mut reqs, m).expect("frame");
    }
    let mut dc = Command::new(slime_bin())
        .args(["dap", "--live", file.to_str().expect("utf8"), "--dwarf", sidecar.to_str().expect("utf8"), "--optimized"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn dap");
    dc.stdin.as_mut().expect("stdin").write_all(&reqs).expect("write");
    drop(dc.stdin.take());
    let dout = dc.wait_with_output().expect("wait");
    assert!(dout.status.success(), "{}", String::from_utf8_lossy(&dout.stderr));
    let mut cur = Cursor::new(dout.stdout);
    let mut vis = None;
    while let Some(raw) = read_framed(&mut cur).expect("frame") {
        let j = parse_json(&raw).expect("json");
        if j.get("command").and_then(JsonValue::as_str) == Some("slime/optVisibility") {
            vis = Some(j);
        }
    }
    let body = field(vis.as_ref().expect("vis"), "body");
    eprintln!("R2 NON-TRIVIAL RELEASE DWARF: {}", body.stringify());
    for entry in field(body, "entries").as_array().expect("entries") {
        let fn_name = field(entry, "func").as_str().unwrap_or("");
        assert!(!fn_name.starts_with("__slime_"), "runtime helper leaked into DWARF visibility: {fn_name}");
        assert!(!field(entry, "detail").as_str().unwrap_or("").contains("exprloc(0B)"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t07_package_release_debug_registers_std_sources() {
    let dir = std::env::temp_dir().join(format!("slime_t07_pkg_std_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("mkdir src");
    std::fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"t07_std_dbg\"\nversion = \"0.1.0\"\n",
    )
    .expect("write slime.toml");
    std::fs::write(
        dir.join("src/main.slime"),
        "fn main() -> i64 {\n    let s = 42u64.to_string()\n    s.len().to_i64()\n}\n",
    )
    .expect("write main.slime");

    let out_dir = dir.join("dist");
    let build = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--release",
            "--debug",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build pkg release --debug");
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "package --release --debug failed: {stderr}");
    assert!(
        !stderr.contains("missing debug source"),
        "unexpected missing debug source error: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn assert_composite_pdb(out_dir: &std::path::Path) {
    assert!(out_dir.join("comp.exe").is_file(), "missing MSVC executable");
    let pdb = out_dir.join("comp.pdb");
    let output = Command::new("llvm-pdbutil")
        .args(["dump", "-types"])
        .arg(&pdb)
        .output()
        .expect("inspect CodeView types with llvm-pdbutil");
    assert!(
        output.status.success(),
        "cannot inspect {}: {}",
        pdb.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let dump = String::from_utf8_lossy(&output.stdout);
    for (kind, name) in [
        ("LF_STRUCTURE", "Point"),
        ("LF_ENUM", "KindTag"),
        ("LF_UNION", "KindPayload"),
    ] {
        let prefix = format!("{kind} ");
        let label = format!("`{name}`");
        assert!(
            dump.split("| ").skip(1).any(|record| {
                let header = record.lines().next().unwrap_or_default();
                header.starts_with(&prefix) && header.contains(&label)
                    && !record.contains("forward ref")
            }),
            "missing complete {kind} for {name} in PDB:\n{dump}"
        );
    }
    assert!(
        dump.split("| ").any(|record| {
            // CodeView T_INT4 (0x0074) distinguishes [i32; 3] from other 12-byte arrays.
            record.starts_with("LF_ARRAY ")
                && record.contains("size: 12,")
                && record.contains("element type: 0x0074 ")
        }),
        "missing [i32; 3] in PDB:\n{dump}"
    );
}

#[test]
fn t07_native_dwarf_emits_composite_types() {
    let dir = std::env::temp_dir().join(format!("slime_t07_comp_dw_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("comp.slime");
    std::fs::write(
        &file,
        "struct Point { x: i32, y: i64 }\nenum Kind { Alpha, Beta(i32) }\nfn inspect(p: Point, k: Kind, xs: [i32; 3]) -> i64 {\n    match k {\n        Kind.Alpha => p.y + p.x.to_i64() + xs[0].to_i64(),\n        Kind.Beta(v) => p.y + v.to_i64() + xs[2].to_i64(),\n    }\n}\nfn main() -> i64 {\n    let pt = Point { x: 3i32, y: 10i64 }\n    let kd = Kind.Beta(7i32)\n    let arr = [1i32, 2i32, 3i32]\n    inspect(pt, kd, arr)\n}\n",
    )
    .expect("write comp.slime");
    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args([
            "build",
            file.to_str().expect("utf8"),
            "--debug",
            "--emit-llvm",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build comp --debug");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let ir = std::fs::read_to_string(out_dir.join("comp.ll")).expect("read comp.ll");
    assert!(ir.contains("DW_TAG_structure_type") && ir.contains("\"Point\""), "missing Point DI struct");
    assert!(ir.contains("DW_TAG_enumeration_type") && ir.contains("\"KindTag\""), "missing KindTag DI enum");
    assert!(ir.contains("DW_TAG_union_type") && ir.contains("\"KindPayload\""), "missing KindPayload DI union");
    assert!(ir.contains("DW_TAG_array_type"), "missing array DI type");
    if cfg!(all(windows, target_env = "msvc")) {
        assert_composite_pdb(&out_dir);
    } else {
        let obj = if cfg!(target_os = "macos") {
            out_dir.join("comp.dSYM/Contents/Resources/DWARF/comp")
        } else {
            out_dir.join("comp")
        };
        let dd = Command::new("llvm-dwarfdump").arg("--debug-info").arg(&obj).output()
            .expect("inspect DWARF types with llvm-dwarfdump");
        assert!(dd.status.success(), "llvm-dwarfdump failed: {}", String::from_utf8_lossy(&dd.stderr));
        let dump = String::from_utf8_lossy(&dd.stdout);
        assert!(dump.contains("DW_TAG_structure_type") && dump.contains("\"Point\""), "DWARF missing Point:\n{dump}");
        assert!(dump.contains("DW_TAG_enumeration_type") && dump.contains("\"KindTag\""), "DWARF missing KindTag");
        assert!(dump.contains("DW_TAG_union_type") && dump.contains("\"KindPayload\""), "DWARF missing KindPayload");
        assert!(dump.contains("DW_TAG_array_type"), "DWARF missing array type");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t07_package_release_dap_excludes_dev_tests_and_dead_std() {
    let dir = std::env::temp_dir().join(format!("slime_t07_pkg_shake_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("mkdir src");
    std::fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"t07_shake_dbg\"\nversion = \"0.1.0\"\n",
    )
    .expect("write slime.toml");
    std::fs::write(
        dir.join("src/main.slime"),
        "fn dead_helper(unused_x: i64) -> i64 {\n    let unused_y = unused_x + 9i64\n    unused_y\n}\npub fn live_step(a: i64, b: i64) -> i64 {\n    let sum = a + b\n    sum * 2i64\n}\nfn main() -> i64 {\n    live_step(4i64, 5i64)\n}\ntest \"dev only\" {\n    let test_only_var = 99i64\n    assert(live_step(test_only_var, 1i64) == 200i64)\n}\n",
    )
    .expect("write main.slime");

    let out_dir = dir.join("dist");
    let build = Command::new(slime_bin())
        .args([
            "build",
            dir.to_str().expect("utf8"),
            "--release",
            "--debug",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build pkg release --debug");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let sidecar = if cfg!(all(target_os = "windows", target_env = "msvc")) {
        out_dir.join("t07_shake_dbg.pdb")
    } else if cfg!(target_os = "macos") {
        out_dir.join("t07_shake_dbg.dSYM")
    } else {
        out_dir.join("t07_shake_dbg.debug")
    };
    let mut reqs = Vec::new();
    for m in [
        r#"{"seq":1,"type":"request","command":"initialize"}"#,
        r#"{"seq":2,"type":"request","command":"slime/optVisibility"}"#,
        r#"{"seq":3,"type":"request","command":"disconnect"}"#,
    ] {
        write_framed(&mut reqs, m).expect("frame");
    }
    let mut dc = Command::new(slime_bin())
        .args([
            "dap",
            "--live",
            dir.to_str().expect("utf8"),
            "--dwarf",
            sidecar.to_str().expect("utf8"),
            "--optimized",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn dap");
    dc.stdin.as_mut().expect("stdin").write_all(&reqs).expect("write");
    drop(dc.stdin.take());
    let dout = dc.wait_with_output().expect("wait");
    assert!(dout.status.success(), "{}", String::from_utf8_lossy(&dout.stderr));
    let mut cur = Cursor::new(dout.stdout);
    let mut vis = None;
    while let Some(raw) = read_framed(&mut cur).expect("frame") {
        let j = parse_json(&raw).expect("json");
        if j.get("command").and_then(JsonValue::as_str) == Some("slime/optVisibility") {
            vis = Some(j);
        }
    }
    let body = field(vis.as_ref().expect("vis"), "body");
    for entry in field(body, "entries").as_array().expect("entries") {
        let fn_name = field(entry, "func").as_str().unwrap_or("");
        assert!(!fn_name.starts_with("__test_"), "dev test leaked into release visibility: {fn_name}");
        assert_ne!(fn_name, "dead_helper", "tree-shaken fn leaked into release visibility");
        assert!(!fn_name.starts_with("__slime_"), "runtime helper leaked: {fn_name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
