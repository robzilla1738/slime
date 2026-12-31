//! In-browser Slime compiler, MIR inspector, deterministic VM, and Naga shader engine.
//!
//! All compiler, VM, shader, JSON, and virtual filesystem logic runs under
//! `#[forbid(unsafe_code)]`. Only the tiny `wasm32` C-ABI buffer shim in `ffi.rs`
//! crosses raw pointers, keeping the module free of `wasm-bindgen` glue.

#[forbid(unsafe_code)]
pub mod engine;
#[forbid(unsafe_code)]
pub mod export;
#[cfg(target_arch = "wasm32")]
mod ffi;
#[forbid(unsafe_code)]
mod json;
#[forbid(unsafe_code)]
mod mir_format;
#[forbid(unsafe_code)]
pub mod rewind;
#[forbid(unsafe_code)]
mod vfs;

pub use engine::{
    check_json, emit_shaders_json, explain_json, format_json, inspect_mir_json,
    inspect_wasm_bytes_json, list_std_json, read_std_json, run_json, run_tests_json,
};
pub use export::export_project_json;
pub use rewind::{prove_edit_json, record_trace_json};

#[cfg(test)]
mod tests {
    use super::*;

    fn req(source: &str) -> String {
        let mut s = String::from("{\"source\":\"");
        for ch in source.chars() {
            match ch {
                '"' => s.push_str("\\\""),
                '\\' => s.push_str("\\\\"),
                '\n' => s.push_str("\\n"),
                '\r' => s.push_str("\\r"),
                '\t' => s.push_str("\\t"),
                c => s.push(c),
            }
        }
        s.push_str("\"}");
        s
    }

    #[test]
    fn checks_and_runs_basic_module() {
        let src = "pub fn add_scaled(a: i32, b: i32) -> i32 { a * 2 + b }\npub fn main() -> i32 { add_scaled(20, 2) }\n";
        let (ok, checked) = check_json(&req(src));
        assert!(ok, "expected ok check, got {checked}");
        assert!(checked.contains("\"gpu_entries\":0"));

        let (ok, ran) = run_json(&req(src));
        assert!(ok, "expected ok run, got {ran}");
        assert!(ran.contains("\"value\":\"42\""), "got {ran}");
        assert!(ran.contains("\"alloc_count\":0"), "got {ran}");
    }

    #[test]
    fn captures_stdout_from_print_and_println() {
        let src = "pub fn main() {\n    println(\"hello, slime!\")\n    print(\"answer = \")\n    println(42)\n    println()\n}\n";
        let (ok, ran) = run_json(&req(src));
        assert!(ok, "expected ok run, got {ran}");
        assert!(
            ran.contains("\"stdout\":\"hello, slime!\\nanswer = 42\\n\\n\""),
            "unexpected stdout payload: {ran}"
        );
    }

    #[test]
    fn catches_e0404_exclusivity_violation() {
        let src = "fn bump(mut a: i32, mut b: i32) { a += 1; b += 1 }\npub fn main() { let mut x = 1\nbump(mut x, mut x) }\n";
        let (ok, res) = check_json(&req(src));
        assert!(!ok, "expected E0404 failure, got {res}");
        assert!(res.contains("\"code\":\"E0404\""), "expected E0404 in {res}");
    }

    #[test]
    fn inspects_mir_and_runs_unit_tests() {
        let src = r#"
pub fn double(x: i32) -> i32 { x + x }
test "doubles cleanly" {
    assert double(21) == 42
}
"#;
        let (ok, mir) = inspect_mir_json(&req(src));
        assert!(ok, "mir failed: {mir}");
        assert!(mir.contains("fn double("), "got {mir}");

        let (ok, tests) = run_tests_json(&req(src));
        assert!(ok, "tests failed: {tests}");
        assert!(tests.contains("\"passed\":1,\"failed\":0"), "got {tests}");
    }

    #[test]
    fn emits_naga_validated_shaders_and_pruned_columns() {
        let src = include_str!("../../../examples/02_particle_arena.slime");
        let (ok, res) = emit_shaders_json(&req(src));
        assert!(ok, "shader emit failed: {res}");
        assert!(res.contains("\"has_shaders\":true"), "got {res}");
        assert!(res.contains("@vertex"), "missing WGSL vertex stage in {res}");
        assert!(res.contains("@fragment"), "missing WGSL fragment stage in {res}");
        assert!(res.contains("vertex_main") || res.contains("particle_vert"), "got {res}");
        assert!(res.contains("\"msl\":"), "missing MSL in {res}");
        assert!(res.contains("\"hlsl\":"), "missing HLSL in {res}");
        assert!(res.contains("\"pruned_columns\":"), "missing pruned_columns in {res}");
    }

    #[test]
    fn resolves_embedded_std_and_virtual_files() {
        let list = list_std_json();
        assert!(list.contains("\"name\":\"math\""), "got {list}");
        let (ok, math_mod) = read_std_json("math");
        assert!(ok && math_mod.contains("pub fn lerp"), "got {math_mod}");

        let using_std = "use std.math.{lerp, clamp01}\npub fn main() -> f32 { lerp(10.0, 20.0, clamp01(0.5)) }\n";
        let (ok, ran) = run_json(&req(using_std));
        assert!(ok, "std.math run failed: {ran}");
        assert!(ran.contains("\"value\":\"15\""), "got {ran}");

        let multi = r#"{"source":"use helper.{triple}\npub fn main() -> i32 { triple(14) }","files":{"helper.slime":"pub fn triple(x: i32) -> i32 { x * 3 }"}}"#;
        let (ok, ran_multi) = run_json(multi);
        assert!(ok, "multi-file run failed: {ran_multi}");
        assert!(ran_multi.contains("\"value\":\"42\""), "got {ran_multi}");
    }

    #[test]
    fn formats_source_and_inspects_real_wasm_header() {
        let (ok, fmt) = format_json(&req("pub fn   f( x:i32 )->i32{x+1}"));
        assert!(ok, "format failed: {fmt}");
        assert!(fmt.contains("pub fn f(x: i32) -> i32"), "got {fmt}");

        let minimal_wasm = [0x00u8, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        let (ok, info) = inspect_wasm_bytes_json(&minimal_wasm);
        assert!(ok, "wasm inspect failed: {info}");
        assert!(info.contains("\"raw_bytes\":8"), "got {info}");
    }

    #[test]
    fn runs_forall_property_tests_pass_and_fail_with_replay_token() {
        let pass_src = r#"
test "wrapping add commutes" (forall a: i32, b: i32) {
    assert a.wrapping_add(b) == b.wrapping_add(a)
}
"#;
        let (ok, res) = run_tests_json(&req(pass_src));
        assert!(ok, "forall pass failed: {res}");
        assert!(res.contains("\"forall\":true"), "got {res}");
        assert!(res.contains("\"cases\":64"), "got {res}");
        assert!(res.contains("\"replay_token\":null"), "got {res}");

        let fail_src = r#"
test "always fails on large u32" (forall x: u32) {
    assert x < 10u32
}
"#;
        let (ok, fres) = run_tests_json(&req(fail_src));
        assert!(!ok, "forall fail unexpectedly passed: {fres}");
        assert!(fres.contains("\"forall\":true"), "got {fres}");
        assert!(fres.contains("slime-replay-v1:"), "missing replay token in {fres}");
    }

    #[test]
    fn records_slimerun_rewind_trace_and_proves_fix_and_divergence() {
        let broken = r#"
@copy
pub struct CheckoutState {
    pub stock: i32,
    pub reserved: i32,
}
pub fn main() -> i32 {
    let mut state = CheckoutState { stock: 10, reserved: 0 }
    let qty = 4
    state.stock = state.stock - qty
    state.reserved = state.reserved + qty
    state.stock = state.stock - (qty * 2)
    assert state.stock >= 0, "oversold inventory"
    state.stock
}
"#;
        let fixed = broken.replace("    state.stock = state.stock - (qty * 2)\n", "");
        let diverged = r#"
pub fn main() -> i32 uses { Clock } {
    let _t = Clock.delta_secs()
    6
}
"#;
        let (ok_rec, trace) = record_trace_json(&req(broken));
        assert!(!ok_rec, "broken run should trap: {trace}");
        assert!(trace.contains("\"crash_step\":"), "got {trace}");
        assert!(trace.contains("\"new_value\":\"-2\""), "expected last-write -2 in {trace}");

        let (ok_still, p_still) = prove_edit_json(&req(broken));
        assert!(!ok_still && p_still.contains("\"verdict\":\"still_broken\""), "got {p_still}");

        let (ok_unchecked, unchecked) = prove_edit_json(&req(&fixed));
        assert!(!ok_unchecked && unchecked.contains("\"verdict\":\"no_longer_traps\""), "got {unchecked}");
        let mut original = String::new();
        crate::json::write_json_str(&mut original, broken);
        let checked = |source: &str| req(source).replacen(
            '{',
            &format!("{{\"original_source\":{original},\"expect_value\":\"i32:6\","),
            1,
        );
        let (ok_fix, p_fix) = prove_edit_json(&checked(&fixed));
        assert!(ok_fix && p_fix.contains("\"verdict\":\"fixed_for_case\""), "got {p_fix}");
        let (ok_guess, guess) = prove_edit_json(&checked("pub fn main() -> i32 { 999 }"));
        assert!(!ok_guess && guess.contains("\"verdict\":\"still_broken\""), "got {guess}");

        let (ok_div, p_div) = prove_edit_json(&req(diverged));
        assert!(!ok_div && p_div.contains("\"verdict\":\"diverged\""), "got {p_div}");

        // Skipping a recorded capability call must also yield `diverged`.
        let skipped_req = req(&fixed).replacen(
            "{",
            "{\"recorded_caps\":[{\"cap\":\"Clock\",\"method\":\"delta_secs\"}],",
            1,
        );
        let (ok_skip, p_skip) = prove_edit_json(&skipped_req);
        assert!(
            !ok_skip && p_skip.contains("\"verdict\":\"diverged\"") && p_skip.contains("skipped recorded capability"),
            "got {p_skip}"
        );
    }

    #[test]
    fn defaults_to_edition_05_and_honors_edition_04() {
        let interp_src = r#"
pub fn main() -> i32 {
    let x = 3.14159f64
    println("pi={x:.2}")
    if "pi={x:.2}" == "pi=3.14" { 1 } else { 0 }
}
"#;
        // Default edition is 0.5 -> interpolates.
        let (ok, res05) = run_json(&req(interp_src));
        assert!(ok, "edition 0.5 interp failed: {res05}");
        assert!(res05.contains("\"value\":\"1\"") && res05.contains("\"stdout\":\"pi=3.14\\n\""), "got {res05}");

        // Explicit edition 0.4 -> keeps literal braces.
        let req04 = req(interp_src).replacen("{", "{\"edition\":\"0.4\",", 1);
        let (ok04, res04) = run_json(&req04);
        assert!(ok04, "edition 0.4 run failed: {res04}");
        assert!(res04.contains("\"value\":\"0\"") && res04.contains("\"stdout\":\"pi={x:.2}\\n\""), "got {res04}");

        // Invalid edition returns clean error.
        let bad_req = req(interp_src).replacen("{", "{\"edition\":\"0.9\",", 1);
        let (ok_bad, res_bad) = check_json(&bad_req);
        assert!(!ok_bad && res_bad.contains("unsupported edition"), "got {res_bad}");
    }

    #[test]
    fn runs_parked_waits_without_e0426() {
        let forever = include_str!("../../../docs/v0.1.0/evidence/0.0.10/forever.slime");
        let (ok, res) = run_json(&req(forever));
        assert!(ok, "forever.slime failed in slime-wasm: {res}");
        assert!(res.contains("\"stdout\":\"42\\n\""), "unexpected stdout: {res}");
        assert!(!res.contains("E0426"), "unexpected E0426: {res}");

        let lock_and_chan = r#"
pub fn main() -> u64 {
    let ch: Chan<u64> = Chan.rendezvous()
    let lk: Lock<u64> = Lock.new(0u64)
    tasks {
        spawn {
            let _ = lk.with(|mut v| {
                let got = match ch.recv_wait(18446744073709551615u64) {
                    RecvWaitResult.Item(x) => x,
                    _ => 0u64,
                }
                v = got
                got.to_i64()
            })
        }
        spawn {
            let _ = ch.send_wait(42u64, 18446744073709551615u64)
        }
    }
    lk.with(|mut v| v.to_i64()).to_u64()
}
"#;
        let (ok2, res2) = run_json(&req(lock_and_chan));
        assert!(ok2, "rendezvous+lock failed in slime-wasm: {res2}");
        assert!(res2.contains("\"value\":\"42\""), "unexpected value: {res2}");
        assert!(!res2.contains("E0426"), "unexpected E0426: {res2}");
    }

    #[test]
    fn covers_wasm_vm_task_parking_backpressure_deadlines_and_seeded_order() {
        let control_forever = include_str!("../../../docs/v0.1.0/evidence/0.0.10/controlforever.slime");
        let (ok_cf, res_cf) = run_json(&req(control_forever));
        assert!(ok_cf, "controlforever.slime failed in slime-wasm: {res_cf}");
        assert!(res_cf.contains("\"stdout\":\"42\\n\""), "unexpected stdout: {res_cf}");
        assert!(!res_cf.contains("E0426"), "unexpected E0426: {res_cf}");

        let backpressure_and_close = r#"
pub fn main() -> u64 {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let done: Chan<u64> = Chan.rendezvous()
    let total = AtomicU64.new(0u64)
    let inf = 18446744073709551615u64
    tasks {
        spawn {
            match ch.send_wait(10u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
            match ch.send_wait(20u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
            match ch.send_wait(30u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
        }
        spawn {
            for _ in 0..3 {
                match ch.recv_wait(inf) {
                    RecvWaitResult.Item(v) => { let _ = total.fetch_add(v) },
                    _ => { assert false },
                }
            }
            done.close()
        }
        spawn {
            match done.recv_wait(inf) {
                RecvWaitResult.Closed => { let _ = total.fetch_add(100u64) },
                _ => { assert false },
            }
        }
    }
    total.load()
}
"#;
        let (ok_bp, res_bp) = run_json(&req(backpressure_and_close));
        assert!(ok_bp, "bounded backpressure+close failed: {res_bp}");
        assert!(res_bp.contains("\"value\":\"160\""), "unexpected value: {res_bp}");

        let contended_lock = r#"
pub fn main() -> u64 {
    let ch: Chan<u64> = Chan.rendezvous()
    let gate: Chan<u64> = Chan.rendezvous()
    let lk: Lock<u64> = Lock.new(0u64)
    let inf = 18446744073709551615u64
    tasks {
        spawn {
            let _ = lk.with(|mut v| {
                match gate.send_wait(1u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
                let got = match ch.recv_wait(inf) {
                    RecvWaitResult.Item(x) => x,
                    _ => 0u64,
                }
                v = got
                got.to_i64()
            })
        }
        spawn {
            match gate.recv_wait(inf) { RecvWaitResult.Item(_) => {}, _ => { assert false } }
            let _ = lk.with(|mut v| {
                v = v + 5u64
                v.to_i64()
            })
        }
        spawn {
            match ch.send_wait(37u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
        }
    }
    lk.with(|mut v| v.to_i64()).to_u64()
}
"#;
        let (ok_lk, res_lk) = run_json(&req(contended_lock));
        assert!(ok_lk, "contended lock parking failed: {res_lk}");
        assert!(res_lk.contains("\"value\":\"42\""), "unexpected value: {res_lk}");

        let virtual_deadlines = r#"
pub fn main() -> u64 {
    let ch: Chan<u64> = Chan.bounded(1usize)
    let r = match ch.recv_wait(100u64) {
        RecvWaitResult.TimedOut => 1u64,
        _ => 0u64,
    }
    match ch.send_wait(7u64, 150u64) { SendWaitResult.Ok => {}, _ => { assert false } }
    let s = match ch.send_wait(9u64, 200u64) {
        SendWaitResult.TimedOut(v) => v,
        _ => 0u64,
    }
    r * 10u64 + s
}
"#;
        let (ok_dl, res_dl) = run_json(&req(virtual_deadlines));
        assert!(ok_dl, "virtual deadline timeout failed: {res_dl}");
        assert!(res_dl.contains("\"value\":\"19\""), "unexpected value: {res_dl}");

        let seeded_src = r#"
pub fn main() -> u64 {
    let acc = AtomicU64.new(0u64)
    tasks {
        spawn { acc.store(acc.load() * 10u64 + 1u64) }
        spawn { acc.store(acc.load() * 10u64 + 2u64) }
        spawn { acc.store(acc.load() * 10u64 + 3u64) }
    }
    acc.load()
}
"#;
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0u64..16 {
            let sreq = req(seeded_src).replacen('{', &format!("{{\"seed\":{seed},"), 1);
            let (ok_a, res_a) = run_json(&sreq);
            let (ok_b, res_b) = run_json(&sreq);
            assert!(ok_a && ok_b, "seeded run failed for seed={seed}: {res_a} / {res_b}");
            assert_eq!(res_a, res_b, "same seed {seed} diverged");
            let marker = "\"value\":\"";
            let val = res_a
                .split(marker)
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .expect("value field");
            seen.insert(val.to_owned());
        }
        assert!(seen.len() >= 2, "expected distinct seeded orders, got {seen:?}");

        let parked_test = r#"
test "parked rendezvous waits pass in slime-wasm" {
    let ch: Chan<u64> = Chan.rendezvous()
    let got = AtomicU64.new(0u64)
    let inf = 18446744073709551615u64
    tasks {
        spawn {
            match ch.recv_wait(inf) {
                RecvWaitResult.Item(v) => got.store(v),
                _ => { assert false },
            }
        }
        spawn {
            match ch.send_wait(42u64, inf) { SendWaitResult.Ok => {}, _ => { assert false } }
        }
    }
    assert got.load() == 42u64
}
"#;
        let (ok_t, res_t) = run_tests_json(&req(parked_test));
        assert!(ok_t, "parked unit test failed in slime-wasm: {res_t}");
        assert!(res_t.contains("\"passed\":1,\"failed\":0"), "got {res_t}");
    }

    #[test]
    fn explains_error_codes_and_exports_locked_project() {
        let (ok_list, list_json) = explain_json("--list");
        assert!(
            ok_list && list_json.contains("\"E0404\"") && list_json.contains("\"ownership\""),
            "list missing E0404 or ownership topic: {list_json}"
        );

        let (ok_t, t_json) = explain_json("ownership");
        assert!(
            ok_t && t_json.contains("\"kind\":\"topic\"") && t_json.contains("\"topic\":\"ownership\""),
            "topic lookup failed: {t_json}"
        );

        let (ok_e, e_json) = explain_json("e0404");
        assert!(ok_e && e_json.contains("\"code\":\"E0404\"") && e_json.contains("\"fix\":"), "{e_json}");

        let (ok_missing, _) = explain_json("NO_SUCH_CODE");
        assert!(!ok_missing);

        let export_req = r#"{"name":"demo_export","version":"0.1.0","edition":"0.5","entry":"main.slime","source":"pub fn main() -> i32 uses { Clock } { let _ = Clock.delta_secs()\n 0 }\n","input_files":{"inputs/sample.json":"{\"ok\":true}\n"}}"#;
        let (ok_exp, exp_json) = export_project_json(export_req);
        assert!(ok_exp, "export failed: {exp_json}");
        assert!(exp_json.contains("slime.lock"), "{exp_json}");
        assert!(exp_json.contains("source = \\\"sha256:"), "{exp_json}");
        assert!(exp_json.contains("capabilities = [\\\"Clock\\\"]"), "{exp_json}");
        assert!(exp_json.contains("inputs/sample.json"), "{exp_json}");

        let bad_req = r#"{"name":"../escape","source":"pub fn main() -> i32 { 0 }"}"#;
        let (ok_bad, _) = export_project_json(bad_req);
        assert!(!ok_bad, "path traversal project name must be rejected");
    }
}
