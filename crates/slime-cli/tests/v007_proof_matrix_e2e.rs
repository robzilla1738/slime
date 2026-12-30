//! End-to-end v0.0.7 Proof Contract matrix + unified CLI & MCP tests:
//! - `slime new <name> --template service`
//! - `slime run <pkg> --record off|failed|all --record-policy <toml> --record-out <path>`
//! - `slime rewind <file.slimerun> [--request <id>] [--at commit] [--step-back N] [--json]`
//! - `slime prove <file.slimerun> --candidate <pkg> [--expect <contract>] [--emit-test <path>] [--json]`
//! - `slime test <pkg> --plan --json`
//! - Full Proof Contract matrix through BOTH CLI and MCP (zero false repairs!)
//! - Security refusals (live-access self-grants, contract overwrite/tampering).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_lsp::json::{parse_json, JsonValue};
use slime_replay::mini_json::Json;
use slime_replay::{
    LogicalHandle, RecordPolicy, RequestArchive, RequestHeader, RequestRecorder, RunEventKind,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_v007_matrix_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_cli(cwd: &Path, args: &[&str], expect_code: i32) -> (String, String) {
    let out = Command::new(slime_bin())
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run slime");
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf8 stderr");
    assert_eq!(
        out.status.code(),
        Some(expect_code),
        "args={args:?}\nstdout={stdout}\nstderr={stderr}"
    );
    (stdout, stderr)
}

fn mcp_call(reqs: &[String]) -> Vec<JsonValue> {
    let mut child = Command::new(slime_bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for r in reqs {
            writeln!(stdin, "{r}").expect("write req");
        }
    }
    let out = child.wait_with_output().expect("wait mcp");
    assert!(out.status.success(), "mcp stderr: {}", String::from_utf8_lossy(&out.stderr));
    std::str::from_utf8(&out.stdout)
        .expect("utf8")
        .lines()
        .map(|l| parse_json(l).expect("jsonrpc reply"))
        .collect()
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[test]
fn unified_v007_service_template_cli_mcp_and_full_proof_contract_matrix() {
    let dir = TempDir::new("full");

    // 1. Scaffold working offline service template (`slime new shop --template service`).
    run_cli(dir.path(), &["new", "shop", "--template", "service"], 0);
    let shop = dir.path().join("shop");
    assert!(shop.join("slime.toml").is_file());
    assert!(shop.join("src/main.slime").is_file());
    assert!(shop.join("record.toml").is_file());
    assert!(shop.join("order.contract").is_file());

    // Check & test plan on scaffolded service (offline).
    run_cli(dir.path(), &["check", "shop", "--offline"], 0);
    let (plan_out, _) = run_cli(dir.path(), &["test", "shop", "--plan", "--json"], 0);
    let plan_j = parse_json(&plan_out).expect("plan json");
    assert_eq!(plan_j.get("schema_version").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(plan_j.get("command").and_then(JsonValue::as_str), Some("test_plan"));
    assert_eq!(plan_j.get("passed").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(plan_j.get("failed").and_then(JsonValue::as_u64), Some(0));

    // 2. Default recording is OFF: plain `slime run shop` emits ZERO .slimerun files!
    run_cli(dir.path(), &["run", "shop"], 0);
    assert!(!shop.join(".slime/runs").exists());
    assert!(!dir.path().join(".slime/runs").exists());

    // Explicit `--record off` emits ZERO recordings too.
    let (off_out, _) = run_cli(dir.path(), &["run", "shop", "--record", "off", "--json"], 0);
    let off_j = parse_json(&off_out).expect("run off json");
    assert_eq!(off_j.get("record_mode").and_then(JsonValue::as_str), Some("off"));
    assert!(matches!(off_j.get("recording"), Some(JsonValue::Null)));

    // 3. Explicit `--record all --record-policy shop/record.toml --record-out retry.slimerun`.
    let (rec_out, _) = run_cli(
        dir.path(),
        &[
            "run",
            "shop",
            "--record",
            "all",
            "--record-policy",
            "shop/record.toml",
            "--record-out",
            "retry.slimerun",
            "--json",
        ],
        0,
    );
    let rec_j = parse_json(&rec_out).expect("rec json");
    assert_eq!(rec_j.get("record_mode").and_then(JsonValue::as_str), Some("all"));
    let retry_path = dir.path().join("retry.slimerun");
    assert!(retry_path.is_file(), "expected retry.slimerun");
    let raw_arch = fs::read(&retry_path).expect("read archive");
    assert!(RequestArchive::is_slimerun02(&raw_arch));

    // 4. `slime rewind retry.slimerun --request A --at commit --step-back 1 --json`
    let (rw_out, _) = run_cli(
        dir.path(),
        &["rewind", "retry.slimerun", "--request", "A", "--at", "commit", "--step-back", "1", "--json"],
        0,
    );
    let rw_j = parse_json(&rw_out).expect("rewind json");
    assert_eq!(rw_j.get("schema_version").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(rw_j.get("command").and_then(JsonValue::as_str), Some("rewind"));
    assert_eq!(rw_j.get("verdict").and_then(JsonValue::as_str), Some("ok"));
    assert_eq!(rw_j.get("step_back").and_then(JsonValue::as_u64), Some(1));
    assert!(rw_j.get("restored_checkpoint_index").is_some());

    let good_src = fs::read_to_string(shop.join("src/main.slime")).expect("read good src");

    // Helper to write a candidate file and run `slime prove` asserting exact exit/verdict/error_code.
    let prove_case = |name: &str, src: &str, expect_arg: Option<&str>, exit: i32, verdict: &str, code: &str| -> JsonValue {
        let f = dir.path().join(format!("{name}.slime"));
        fs::write(&f, src).expect("write candidate");
        let mut args = vec!["prove", "retry.slimerun", "--candidate", f.to_str().expect("UTF-8 test path"), "--json"];
        if let Some(exp) = expect_arg {
            args.extend(["--expect", exp]);
        }
        let (out, _) = run_cli(dir.path(), &args, exit);
        let j = parse_json(&out).unwrap_or_else(|e| panic!("{name}: bad json {e}: {out}"));
        assert_eq!(j.get("verdict").and_then(JsonValue::as_str), Some(verdict), "{name}: {out}");
        assert_eq!(j.get("error_code").and_then(JsonValue::as_str), Some(code), "{name}: {out}");
        assert_eq!(j.get("exit_code").and_then(JsonValue::as_u64), Some(exit as u64), "{name}: {out}");
        j
    };

    // Proof Contract Row 1: Self-replay with complete inputs -> PASS (with & without contract).
    prove_case("self_with_contract", &good_src, Some("shop/order.contract"), 0, "pass", "OK");
    prove_case("self_no_contract", &good_src, None, 0, "pass", "OK");

    // Proof Contract Row 2: Extra charge hidden behind matching 201 receipt (12,000 vs 7,500) -> FAIL!
    let extra_charge_src = good_src.replace(
        "            ledger_cents: ledger_cents,\n            debit_cents: 0i64,\n            receipts_added: 0i64,\n            debits_added: 0i64,",
        "            ledger_cents: ledger_cents + qty * unit_cents,\n            debit_cents: qty * unit_cents,\n            receipts_added: 0i64,\n            debits_added: 1i64,",
    );
    assert_ne!(extra_charge_src, good_src);
    let extra_j = prove_case("extra_charge", &extra_charge_src, Some("shop/order.contract"), 1, "fail", "E_DURABLE_MISMATCH");
    let keep = ["keep", "retry.slimerun", "--expect", "shop/order.contract", "--out", "retry.slimecase"];
    run_cli(dir.path(), &keep, 0);
    // A second export must never overwrite a reviewed regression.
    run_cli(dir.path(), &keep, 1);
    for (candidate, status, verdict) in [
        ("self_with_contract.slime", 0, "pass"),
        ("extra_charge.slime", 1, "fail"),
    ] {
        let (text, _) = run_cli(dir.path(), &["test", "retry.slimecase", "--offline", "--candidate", candidate, "--json"], status);
        assert_eq!(parse_json(&text).expect("case JSON").get("verdict").and_then(JsonValue::as_str), Some(verdict));
    }
    let reduce = |candidate: &str, status| {
        run_cli(dir.path(), &["keep", "retry.slimerun", "--expect", "shop/order.contract", "--out",
            "reduced.slimecase", "--reduce-with", candidate], status)
    };
    reduce("self_with_contract.slime", 1);
    assert!(!dir.path().join("reduced.slimecase").exists());
    let (summary, _) = reduce("extra_charge.slime", 0);
    assert!(summary.contains("requests") && summary.contains("bytes"));
    for (candidate, status) in [("self_with_contract.slime", 0), ("extra_charge.slime", 1)] {
        run_cli(dir.path(), &["test", "reduced.slimecase", "--offline", "--candidate", candidate, "--json"], status);
    }
    let (inspection, _) = run_cli(dir.path(), &["open", "retry.slimecase", "--json"], 0);
    let details = parse_json(&inspection).expect("case inspection");
    assert!(details.get("timeline").is_some());
    assert!(!inspection.contains("payload"));
    let (stored, _) = run_cli(dir.path(), &["rewind", "retry.slimecase", "--at", "end", "--json"], 0);
    let (recording, _) = run_cli(dir.path(), &["rewind", "retry.slimerun", "--at", "end", "--json"], 0);
    assert_eq!(parse_json(&stored).expect("stored").get("actual"),parse_json(&recording).expect("recording").get("actual"));
    let mut corrupt = fs::read(dir.path().join("retry.slimecase")).expect("case");
    corrupt[50] ^= 1;
    fs::write(dir.path().join("broken.slimecase"), corrupt).expect("corrupt fixture");
    let (_, error) = run_cli(dir.path(), &["test", "broken.slimecase", "--offline", "--candidate", "self_with_contract.slime"], 1);
    assert!(error.contains("integrity check failed"));

    let extra_str = format!("{extra_j:?}");
    assert!(extra_str.contains("12000") && extra_str.contains("7500"), "must pinpoint 12000 vs 7500: {extra_str}");
    assert_eq!(extra_j.get("request_id").and_then(JsonValue::as_str), Some("A_retry"));

    // Proof Contract Row 3a: Receipt inserted without matching debit (even with HTTP 201) -> FAIL!
    let receipt_no_debit = good_src.replace("debits_added: 1i64,", "debits_added: 0i64,");
    assert_ne!(receipt_no_debit, good_src);
    prove_case("receipt_no_debit", &receipt_no_debit, Some("shop/order.contract"), 1, "fail", "E_TX_ATOMICITY");

    // Proof Contract Row 3b: Debit inserted without matching receipt (even with HTTP 201) -> FAIL!
    let debit_no_receipt = good_src.replace("receipts_added: 1i64,", "receipts_added: 0i64,");
    assert_ne!(debit_no_receipt, good_src);
    prove_case("debit_no_receipt", &debit_no_receipt, Some("shop/order.contract"), 1, "fail", "E_TX_ATOMICITY");

    // Proof Contract Row 4a: Skipped validation / hardcoded response -> FAIL!
    let skip_val = good_src.replace("if qty <= 0i64 || qty > stock {", "if false {");
    assert_ne!(skip_val, good_src);
    prove_case("skip_validation", &skip_val, Some("shop/order.contract"), 1, "fail", "E_VALIDATION_BYPASS");

    // Proof Contract Row 4b: Dropped order B -> FAIL!
    let drop_b = good_src.replace(
        "    let charge = qty * unit_cents",
        "    if qty == 2i64 { return ServiceOutcome { status: 0i64, stock: stock, reserved: reserved, ledger_cents: ledger_cents, debit_cents: 0i64, receipts_added: 0i64, debits_added: 0i64, receipt_stock: stock, handles_opened: 0i64, handles_closed: 0i64 } }\n    let charge = qty * unit_cents",
    );
    prove_case("drop_b", &drop_b, Some("shop/order.contract"), 1, "fail", "E_DROPPED_REQUEST");

    // Proof Contract Row 4c: Leaked handle -> FAIL!
    let leak_handle = good_src.replace("handles_closed: 1i64,", "handles_closed: 0i64,");
    let leak_j = prove_case("leak_handle", &leak_handle, Some("shop/order.contract"), 1, "fail", "E_LEAKED_HANDLE");
    assert_eq!(
        leak_j.get("ownership").and_then(|o| o.get("complete")),
        Some(&JsonValue::Bool(false))
    );

    // Proof Contract Row 7: Different behavior with NO expected contract -> DIFF_FOR_REVIEW (exit 2)!
    prove_case("diff_no_contract", &extra_charge_src, None, 1, "fail", "E_TX_ATOMICITY");
    let diff_clean_src = good_src.replace("let charge = qty * unit_cents", "let charge = qty * (unit_cents + 1i64)");
    prove_case("diff_unspecified", &diff_clean_src, None, 2, "diff_for_review", "E_DIFF_UNSPECIFIED");

    // Proof Contract Row 6: Inconclusive cases (exit 4), ZERO live I/O!
    // 6a: Unknown schema in contract.
    let bad_schema = dir.path().join("bad_schema.contract");
    fs::write(&bad_schema, "schema_id = \"unknown_v99\"\nschema_version = 99\n").expect("write");
    prove_case("bad_schema_case", &good_src, Some(bad_schema.to_str().expect("UTF-8 test path")), 4, "inconclusive", "E_INCONCLUSIVE_UNKNOWN_SCHEMA");

    // 6b: Unsupported effect (wrong handler signature).
    prove_case(
        "wrong_sig",
        "pub fn handle_request(x: i32) -> i32 { x }\n",
        Some("shop/order.contract"),
        4,
        "inconclusive",
        "E_INCONCLUSIVE_UNSUPPORTED_EFFECT",
    );

    // 6c: Redaction gap (qty redacted in archive, required by contract).
    let mut red_arch = RequestArchive::decode(&raw_arch).expect("decode retry");
    red_arch.header.redacted_fields.push("qty".to_owned());
    let red_path = dir.path().join("redacted.slimerun");
    fs::write(&red_path, red_arch.encode().expect("encode red")).expect("write red");
    let (red_out, _) = run_cli(
        dir.path(),
        &["prove", red_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"],
        4,
    );
    assert!(red_out.contains("E_INCONCLUSIVE_REDACTION_GAP"), "{red_out}");

    // 6d: Missing input (qty removed from RequestStart).
    let mut miss_arch = RequestArchive::decode(&raw_arch).expect("decode retry");
    if let Some(ev) = miss_arch.events.iter_mut().find(|e| e.kind == RunEventKind::RequestStart) {
        ev.payload = Json::obj([("body", Json::obj([("sku", Json::Int(101))]))]);
    }
    let miss_path = dir.path().join("missing.slimerun");
    fs::write(&miss_path, miss_arch.encode().expect("encode miss")).expect("write miss");
    let (miss_out, _) = run_cli(
        dir.path(),
        &["prove", miss_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"],
        4,
    );
    assert!(miss_out.contains("E_INCONCLUSIVE_MISSING_INPUT"), "{miss_out}");

    // 6e: Unrecorded schedule dependency (`RecordGap`).
    let policy = RecordPolicy::parse_toml("mode = \"all\"").expect("policy");
    let mut gap_rec = RequestRecorder::new(policy, RequestHeader {
        schema_id: "service_orders_v1".into(),
        schema_version: 1,
        ..RequestHeader::default()
    }).expect("rec");
    gap_rec.push_event(
        RunEventKind::RecordGap,
        0,
        "A",
        LogicalHandle::new(1, 1),
        Some(1),
        None,
        vec![],
        Json::obj([("gap_kind", Json::s("unrecorded_schedule")), ("required_field", Json::s("chan_order"))]),
    );
    let gap_path = dir.path().join("sched_gap.slimerun");
    fs::write(&gap_path, gap_rec.finish().encode().expect("encode gap")).expect("write gap");
    let (gap_out, _) = run_cli(
        dir.path(),
        &["prove", gap_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"],
        4,
    );
    assert!(gap_out.contains("E_INCONCLUSIVE_SCHEDULE_GAP"), "{gap_out}");

    // 5. Refuse `--emit-test` targeting read-only expected contract!
    let (refused_out, _) = run_cli(
        dir.path(),
        &[
            "prove",
            "retry.slimerun",
            "--candidate",
            "shop",
            "--expect",
            "shop/order.contract",
            "--emit-test",
            "shop/order.contract",
            "--json",
        ],
        1,
    );
    assert!(refused_out.contains("E_REFUSED_CONTRACT_MUTATION"), "{refused_out}");

    // 6. `--emit-test` exports readable deterministic offline test with previewable diff
    //    that FAILS on broken extra_charge revision and PASSES on repaired revision!
    let emitted = shop.join("tests/retry.slime");
    let (emit_out, _) = run_cli(
        dir.path(),
        &[
            "prove",
            "retry.slimerun",
            "--candidate",
            "shop",
            "--expect",
            "shop/order.contract",
            "--emit-test",
            emitted.to_str().expect("UTF-8 test path"),
            "--json",
        ],
        0,
    );
    let emit_j = parse_json(&emit_out).expect("emit json");
    let diff_preview = emit_j.get("diff_preview").and_then(JsonValue::as_str).expect("diff_preview");
    assert!(diff_preview.contains("+++ b/") && diff_preview.contains("test \"retry\""), "{diff_preview}");
    let test_src = fs::read_to_string(&emitted).expect("read emitted test");

    let clean_dir = TempDir::new("clean_checkout");
    let strip_tests = |s: &str| s.split("\ntest ").next().unwrap_or(s).to_owned();
    let good_only = strip_tests(&good_src);
    let extra_only = strip_tests(&extra_charge_src);
    let balanced_retry_extra = good_only.replace(
        "            ledger_cents: ledger_cents,\n            debit_cents: 0i64,\n            receipts_added: 0i64,\n            debits_added: 0i64,",
        "            ledger_cents: ledger_cents + qty * unit_cents,\n            debit_cents: qty * unit_cents,\n            receipts_added: 1i64,\n            debits_added: 1i64,",
    );
    assert_ne!(balanced_retry_extra, good_only);
    fs::write(clean_dir.path().join("good.slime"), format!("{good_only}\n{test_src}")).expect("write good");
    fs::write(clean_dir.path().join("bad.slime"), format!("{extra_only}\n{test_src}")).expect("write bad");
    fs::write(
        clean_dir.path().join("balanced_retry_extra.slime"),
        format!("{balanced_retry_extra}\n{test_src}"),
    )
    .expect("write balanced retry extra");
    run_cli(clean_dir.path(), &["test", "good.slime", "--offline", "--no-record"], 0);
    run_cli(clean_dir.path(), &["test", "bad.slime", "--offline", "--no-record"], 1);
    run_cli(clean_dir.path(), &["test", "balanced_retry_extra.slime", "--offline", "--no-record"], 1);

    // 6b. Emitted test from BROKEN candidate must STILL preserve `B` and pass on repaired `shop`!
    let emitted_bad = shop.join("tests/retry_from_bad.slime");
    run_cli(
        dir.path(),
        &[
            "prove",
            "retry.slimerun",
            "--candidate",
            dir.path().join("extra_charge.slime").to_str().expect("UTF-8 test path"),
            "--expect",
            "shop/order.contract",
            "--emit-test",
            emitted_bad.to_str().expect("UTF-8 test path"),
            "--json",
        ],
        1,
    );
    let bad_test_src = fs::read_to_string(&emitted_bad).expect("read bad emitted");
    fs::write(clean_dir.path().join("good_from_bad.slime"), format!("{good_only}\n{bad_test_src}")).expect("write");
    fs::write(clean_dir.path().join("bad_from_bad.slime"), format!("{extra_only}\n{bad_test_src}")).expect("write");
    run_cli(clean_dir.path(), &["test", "good_from_bad.slime", "--offline", "--no-record"], 0);
    run_cli(clean_dir.path(), &["test", "bad_from_bad.slime", "--offline", "--no-record"], 1);

    // 6c. `--emit-test` refuses missing `--expect` and never fabricates on `inconclusive`.
    let no_exp_emit = dir.path().join("should_not_exist_no_exp.slime");
    let (ne_out, _) = run_cli(
        dir.path(),
        &["prove", "retry.slimerun", "--candidate", "shop", "--emit-test", no_exp_emit.to_str().expect("UTF-8 test path"), "--json"],
        4,
    );
    assert!(ne_out.contains("E_INCONCLUSIVE_MISSING_INPUT"), "{ne_out}");
    assert!(!no_exp_emit.exists());
    let inc_emit = dir.path().join("should_not_exist_inc.slime");
    run_cli(
        dir.path(),
        &["prove", miss_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--emit-test", inc_emit.to_str().expect("UTF-8 test path"), "--json"],
        4,
    );
    assert!(!inc_emit.exists(), "inconclusive prove must NOT emit a fabricated test");

    // 6d. Regression tests for verifier-e2e #32 findings:
    // - Redacted `is_retry` via `allow_fields` -> exit 4 E_INCONCLUSIVE_REDACTION_GAP
    let red_pol = dir.path().join("narrow.toml");
    fs::write(&red_pol, "mode = \"all\"\n[redaction]\nallow_fields = [\"qty\", \"unit_cents\", \"company\", \"discard\"]\n").expect("write");
    let narrow_run = dir.path().join("narrow.slimerun");
    run_cli(dir.path(), &["run", "shop", "--record", "all", "--record-policy", red_pol.to_str().expect("UTF-8 test path"), "--record-out", narrow_run.to_str().expect("UTF-8 test path")], 0);
    let (nr_out, _) = run_cli(dir.path(), &["prove", narrow_run.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"], 4);
    assert!(nr_out.contains("E_INCONCLUSIVE_REDACTION_GAP"), "{nr_out}");

    // - Non-integer `qty` -> exit 4 E_INCONCLUSIVE_MISSING_INPUT
    let mut bad_qty_arch = RequestArchive::decode(&raw_arch).expect("decode");
    if let Some(ev) = bad_qty_arch.events.iter_mut().find(|e| e.kind == RunEventKind::RequestStart) {
        ev.payload = Json::obj([("body", Json::obj([("sku", Json::Int(101)), ("qty", Json::s("not_a_number")), ("unit_cents", Json::Int(1500))]))]);
    }
    let bad_qty_path = dir.path().join("bad_qty.slimerun");
    fs::write(&bad_qty_path, bad_qty_arch.encode().expect("encode")).expect("write");
    let (bq_out, _) = run_cli(dir.path(), &["prove", bad_qty_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"], 4);
    assert!(bq_out.contains("E_INCONCLUSIVE_MISSING_INPUT"), "{bq_out}");

    // - Wrong `receipt_stock` on retry (`replay_stock = stock`, 5 instead of 7) -> exit 1 E_RESPONSE_MISMATCH
    let wrong_retry_stock = good_src.replace(
        "let replay_stock = if first_stock >= 0i64 {\n            first_stock\n        } else {\n            stock\n        }",
        "let replay_stock = stock",
    );
    assert_ne!(wrong_retry_stock, good_src);
    prove_case("wrong_retry_stock", &wrong_retry_stock, Some("shop/order.contract"), 1, "fail", "E_RESPONSE_MISMATCH");

    // - Codex #1A negative control: `impossible.contract` (`stock == 999` with actual stock 5) MUST FAIL (exit 1)!
    let base_c = fs::read_to_string(shop.join("order.contract")).expect("read contract");
    let imp_c = base_c.replace(
        "invariants = [\"receipt_count == debit_count\", \"sum_debits == ledger_cents\", \"stock >= 0\"]",
        "invariants = [\"receipt_count == debit_count\", \"sum_debits == ledger_cents\", \"stock >= 0\", \"stock == 999\"]",
    );
    assert_ne!(imp_c, base_c);
    let imp_path = dir.path().join("impossible.contract");
    fs::write(&imp_path, &imp_c).expect("write impossible.contract");
    prove_case("impossible_invariant", &good_src, Some(imp_path.to_str().expect("UTF-8 test path")), 1, "fail", "E_DURABLE_MISMATCH");

    // - Unsupported invariant syntax MUST fail strictly at parse time (never silently skipped)!
    let unk_c = base_c.replace("\"stock >= 0\"", "\"magic_unicorn_holds\"");
    let unk_path = dir.path().join("unknown_inv.contract");
    fs::write(&unk_path, &unk_c).expect("write unknown_inv.contract");
    let (_, unk_err) = run_cli(
        dir.path(),
        &["prove", "retry.slimerun", "--candidate", "shop", "--expect", unk_path.to_str().expect("UTF-8 test path"), "--json"],
        1,
    );
    assert!(unk_err.contains("unsupported invariant"), "{unk_err}");

    // - Codex #1B negative control: ONLY request B returns 202 instead of 201 -> MUST FAIL on B (E_RESPONSE_MISMATCH)!
    let bad_b_status = good_src.replace(
        "    ServiceOutcome {\n        status: 201i64,\n        stock: next_stock,",
        "    ServiceOutcome {\n        status: if qty == 2i64 { 202i64 } else { 201i64 },\n        stock: next_stock,",
    );
    assert_ne!(bad_b_status, good_src);
    let bad_b_j = prove_case("bad_b_status", &bad_b_status, Some("shop/order.contract"), 1, "fail", "E_RESPONSE_MISMATCH");
    assert_eq!(bad_b_j.get("request_id").and_then(JsonValue::as_str), Some("B"), "{bad_b_j:?}");

    // - Codex #2 negative control: `slime rewind --request MISSING --at commit` MUST return inconclusive (exit 4)!
    let (mr_out, _) = run_cli(
        dir.path(),
        &["rewind", "retry.slimerun", "--request", "NO_SUCH_REQ", "--at", "commit", "--json"],
        4,
    );
    assert!(mr_out.contains("E_INCONCLUSIVE_MISSING_INPUT") && mr_out.contains("NO_SUCH_REQ"), "{mr_out}");

    // - Torn tail -> BOTH `prove` AND `rewind` return exit 4 inconclusive!
    let mut torn_bytes = raw_arch.clone();
    torn_bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0x00]);
    let torn_path = dir.path().join("torn.slimerun");
    fs::write(&torn_path, torn_bytes).expect("write torn");
    run_cli(dir.path(), &["prove", torn_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--expect", "shop/order.contract", "--json"], 4);
    run_cli(dir.path(), &["rewind", torn_path.to_str().expect("UTF-8 test path"), "--at", "end", "--json"], 4);

    // - Unknown `format_version: 99` -> exit 4 JSON `E_INCONCLUSIVE_UNKNOWN_SCHEMA` on prove & rewind!
    let hdr_len = u32::from_le_bytes(raw_arch[8..12].try_into().expect("recording header length")) as usize;
    let hdr_str = std::str::from_utf8(&raw_arch[20..20 + hdr_len]).expect("UTF-8 recording header").replace("\"format_version\":2", "\"format_version\":99");
    let hdr_b = hdr_str.as_bytes();
    let mut fnv = 0xcbf29ce484222325u64;
    for &b in hdr_b {
        fnv ^= u64::from(b);
        fnv = fnv.wrapping_mul(0x100000001b3);
    }
    let mut v99 = Vec::new();
    v99.extend_from_slice(b"SLMRUN02");
    v99.extend_from_slice(&(hdr_b.len() as u32).to_le_bytes());
    v99.extend_from_slice(&fnv.to_le_bytes());
    v99.extend_from_slice(hdr_b);
    let v99_path = dir.path().join("v99.slimerun");
    fs::write(&v99_path, v99).expect("write v99");
    let (v99p, _) = run_cli(dir.path(), &["prove", v99_path.to_str().expect("UTF-8 test path"), "--candidate", "shop", "--json"], 4);
    assert!(v99p.contains("E_INCONCLUSIVE_UNKNOWN_SCHEMA"), "{v99p}");
    let (v99r, _) = run_cli(dir.path(), &["rewind", v99_path.to_str().expect("UTF-8 test path"), "--json"], 4);
    assert!(v99r.contains("E_INCONCLUSIVE_UNKNOWN_SCHEMA"), "{v99r}");

    // - Double-close (`1, 2`) and close-without-open (`0, 1`) -> exit 1 E_LEAKED_HANDLE!
    let dbl_close = good_src.replace("handles_closed: 1i64,", "handles_closed: 2i64,");
    prove_case("dbl_close", &dbl_close, Some("shop/order.contract"), 1, "fail", "E_LEAKED_HANDLE");
    let close_unopened = good_src
        .replace("handles_opened: 1i64,", "handles_opened: 0i64,");
    prove_case("close_unopened", &close_unopened, Some("shop/order.contract"), 1, "fail", "E_LEAKED_HANDLE");

    // - `--emit-test` MUST refuse overwriting `contract.readonly_digests` fixtures!
    let fixture = dir.path().join("fixture.txt");
    fs::write(&fixture, "IMMUTABLE_FIXTURE").expect("write fixture");
    let base_contract = fs::read_to_string(shop.join("order.contract")).expect("read contract");
    let fix_sha = {
        let h = slime_pkg::sha256(b"IMMUTABLE_FIXTURE");
        slime_pkg::encode_hex(&h)
    };
    let ro_contract = dir.path().join("ro.contract");
    fs::write(
        &ro_contract,
        format!("{base_contract}\n[readonly_digests]\n\"{}\" = \"{fix_sha}\"\n", esc(fixture.to_str().expect("UTF-8 test path"))),
    )
    .expect("write ro contract");
    let (ro_out, _) = run_cli(
        dir.path(),
        &[
            "prove",
            "retry.slimerun",
            "--candidate",
            "shop",
            "--expect",
            ro_contract.to_str().expect("UTF-8 test path"),
            "--emit-test",
            fixture.to_str().expect("UTF-8 test path"),
            "--json",
        ],
        1,
    );
    assert!(ro_out.contains("E_REFUSED_CONTRACT_MUTATION"), "{ro_out}");
    assert_eq!(fs::read_to_string(&fixture).expect("read fixture"), "IMMUTABLE_FIXTURE");

    // - Non-service program with `--record all` MUST NOT fabricate Shop prestate/schema!
    let calc = dir.path().join("calc.slime");
    fs::write(&calc, "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn main() -> i32 { add(1, 2) }\n").expect("write calc");
    let calc_run = dir.path().join("calc.slimerun");
    let (_, calc_err) = run_cli(dir.path(), &["run", calc.to_str().expect("UTF-8 test path"), "--record", "all", "--record-out", calc_run.to_str().expect("UTF-8 test path")], 1);
    assert!(calc_err.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT"), "{calc_err}");
    assert!(!calc_run.exists());

    // 7. MCP parity & hard refusal checks (EXACT same engine as CLI, incl. non-bool forbidden flags!).
    let retry_s = esc(retry_path.to_str().expect("UTF-8 test path"));
    let shop_s = esc(shop.to_str().expect("UTF-8 test path"));
    let contract_s = esc(shop.join("order.contract").to_str().expect("UTF-8 test path"));
    let extra_s = esc(dir.path().join("extra_charge.slime").to_str().expect("UTF-8 test path"));
    let replies = mcp_call(&[
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#.into(),
        format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"slime_rewind","arguments":{{"path":"{retry_s}","request":"A","at":"commit","step_back":1}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"slime_prove","arguments":{{"path":"{retry_s}","candidate":"{shop_s}","expect":"{contract_s}"}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"slime_prove","arguments":{{"path":"{retry_s}","candidate":"{extra_s}","expect":"{contract_s}"}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"slime_prove","arguments":{{"path":"{retry_s}","candidate":"{shop_s}","grant_live":"true"}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"slime_prove","arguments":{{"path":"{retry_s}","candidate":"{shop_s}","modify_contract":1}}}}}}"#),
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"slime_test_plan","arguments":{{"path":"{shop_s}","offline":true}}}}}}"#),
    ]);
    assert_eq!(replies.len(), 7);
    let list_text = replies[0].to_json_string();
    for tool in ["slime_rewind", "slime_prove", "slime_test_plan"] {
        assert!(list_text.contains(tool), "missing MCP tool {tool}: {list_text}");
    }
    let get_text = |r: &JsonValue| -> (bool, String) {
        let res = r.get("result").expect("result");
        let err = matches!(res.get("isError"), Some(JsonValue::Bool(true)));
        let txt = res.get("content").and_then(JsonValue::as_array).and_then(|items| items.first()).and_then(|item| item.get("text")).and_then(JsonValue::as_str).expect("MCP text response").to_owned();
        (err, txt)
    };
    let (e2, t2) = get_text(&replies[1]);
    assert!(!e2 && t2.contains("\"command\":\"rewind\"") && t2.contains("\"verdict\":\"ok\""), "{t2}");
    let (e3, t3) = get_text(&replies[2]);
    assert!(!e3 && t3.contains("\"verdict\":\"pass\"") && t3.contains("\"error_code\":\"OK\""), "{t3}");
    let (e4, t4) = get_text(&replies[3]);
    assert!(e4 && t4.contains("\"error_code\":\"E_DURABLE_MISMATCH\"") && t4.contains("12000"), "{t4}");
    let (e5, t5) = get_text(&replies[4]);
    assert!(e5 && t5.contains("E_REFUSED_LIVE_GRANT"), "{t5}");
    let (e6, t6) = get_text(&replies[5]);
    assert!(e6 && t6.contains("E_REFUSED_CONTRACT_MUTATION"), "{t6}");
    let (e7, t7) = get_text(&replies[6]);
    assert!(!e7 && t7.contains("\"command\":\"test_plan\"") && t7.contains("\"passed\":2"), "{t7}");
}
