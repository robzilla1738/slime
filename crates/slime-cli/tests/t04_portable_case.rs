//! T04 end-to-end tests:
//! - Self-contained `SLMCASE2` portable bundles (source, versions, fixtures,
//!   typed inputs, causal trace, build policy, correctness + cost assertions)
//! - Minimization under the original failure predicate (+ incomplete refusal)
//! - Four outcomes kept distinct (`pass` 0, `fail` 1, `diff_for_review` 2, `inconclusive` 4)
//! - Handle budget enforcement (`32` handles against a budget of `30`)
//! - Independent clean offline runner (`env_clear()` in fresh empty dir, zero network)
//! - Resource-peak observations & budgets in `slime diff` (transient peak caught
//!   even when final return value and live cells agree)
//! - Backward compatibility with `SLMCASE1` (`apps/dispatch/replay/incident.slimecase`)
use slime_lsp::json::{parse_json, JsonValue};
use slime_replay::mini_json::Json;
use slime_replay::{
    DbCell, LogicalHandle, PrestateRow, RecordMode, RecordPolicy, RequestArchive, RequestHeader,
    RequestRecorder, RunEventKind, TablePrestate,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_t04_case_{label}_{}_{nanos}",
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

fn run_cli(cwd: &Path, args: &[&str], expect_code: i32, clear_env: bool) -> (String, String) {
    let mut cmd = Command::new(slime_bin());
    cmd.current_dir(cwd).args(args);
    if clear_env {
        cmd.env_clear();
    }
    let out = cmd.output().expect("run slime");
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf8 stderr");
    assert_eq!(
        out.status.code(),
        Some(expect_code),
        "args={args:?}\nstdout={stdout}\nstderr={stderr}"
    );
    (stdout, stderr)
}

fn prestate_tables(stock: i64) -> Vec<TablePrestate> {
    let mut inv_cols = BTreeMap::new();
    inv_cols.insert("stock".into(), DbCell::I64(stock));
    inv_cols.insert("reserved".into(), DbCell::I64(0));
    let mut led_cols = BTreeMap::new();
    led_cols.insert("cents".into(), DbCell::I64(0));
    vec![
        TablePrestate {
            table: "inventory".into(),
            columns: vec!["stock".into(), "reserved".into()],
            pk_column: "id".into(),
            ddl: None,
            rows: vec![PrestateRow {
                pk: "101".into(),
                version: 1,
                cols: inv_cols,
            }],
        },
        TablePrestate {
            table: "ledger".into(),
            columns: vec!["cents".into()],
            pk_column: "id".into(),
            ddl: None,
            rows: vec![PrestateRow {
                pk: "main".into(),
                version: 1,
                cols: led_cols,
            }],
        },
        TablePrestate {
            table: "receipts".into(),
            columns: vec!["request_id".into(), "receipt_stock".into()],
            pk_column: "id".into(),
            ddl: None,
            rows: vec![],
        },
        TablePrestate {
            table: "debits".into(),
            columns: vec!["request_id".into(), "cents".into()],
            pk_column: "id".into(),
            ddl: None,
            rows: vec![],
        },
    ]
}

fn make_order_recording(with_noise: bool, include_clock: bool) -> Vec<u8> {
    let mut header = RequestHeader {
        schema_id: "shop_orders_v1".into(),
        schema_version: 1,
        handler_fn: "handle_request".into(),
        source_sha256: "abc123def456".into(),
        package_sha256: "deadbeef0011".into(),
        build_options: "dev".into(),
        ..RequestHeader::default()
    };
    header.complete = true;
    let policy = RecordPolicy {
        mode: RecordMode::All,
        ..RecordPolicy::default()
    };
    let mut rec = RequestRecorder::new(policy, header).expect("recorder");
    rec.push_event(
        RunEventKind::TxPrestate,
        0,
        "",
        None,
        None,
        None,
        vec![],
        Json::obj([(
            "tables",
            Json::Arr(prestate_tables(10).iter().map(TablePrestate::to_json).collect()),
        )]),
    );
    let mut next_slot = 1u32;
    let push_req = |rec: &mut RequestRecorder, id: &str, qty: i64, cents: i64, is_retry: bool, key: &str, stock_after: i64, ledger_after: i64, writes: bool, slot: &mut u32| {
        let h = LogicalHandle::new(1, *slot).expect("handle");
        *slot += 1;
        rec.push_event(
            RunEventKind::RequestStart,
            0,
            id,
            Some(h),
            None,
            None,
            vec!["main".into()],
            Json::obj([
                ("method", Json::s("POST")),
                ("path", Json::s("/orders")),
                (
                    "body",
                    Json::obj([
                        ("qty", Json::Int(qty)),
                        ("unit_cents", Json::Int(cents)),
                        ("is_retry", Json::Bool(is_retry)),
                        ("order_key", Json::s(key)),
                    ]),
                ),
            ]),
        );
        if writes {
            rec.push_event(
                RunEventKind::HandleOpen,
                0,
                id,
                Some(h),
                None,
                None,
                vec![],
                Json::obj([("handle_kind", Json::s("DbTx"))]),
            );
            rec.push_event(
                RunEventKind::TxCommitIntent,
                0,
                id,
                Some(h),
                None,
                None,
                vec![],
                Json::obj([(
                    "writes",
                    Json::Arr(vec![
                        Json::obj([
                            ("table", Json::s("inventory")),
                            ("op", Json::s("upsert")),
                            ("pk", Json::s("101")),
                            ("version", Json::Uint(2)),
                            (
                                "cols",
                                Json::obj([
                                    ("stock", Json::obj([("t", Json::s("i64")), ("v", Json::Int(stock_after))])),
                                    ("reserved", Json::obj([("t", Json::s("i64")), ("v", Json::Int(0))])),
                                ]),
                            ),
                        ]),
                        Json::obj([
                            ("table", Json::s("ledger")),
                            ("op", Json::s("upsert")),
                            ("pk", Json::s("main")),
                            ("version", Json::Uint(2)),
                            (
                                "cols",
                                Json::obj([(
                                    "cents",
                                    Json::obj([("t", Json::s("i64")), ("v", Json::Int(ledger_after))]),
                                )]),
                            ),
                        ]),
                        Json::obj([
                            ("table", Json::s("receipts")),
                            ("op", Json::s("insert")),
                            ("pk", Json::s(format!("{id}_0"))),
                            ("version", Json::Uint(1)),
                            (
                                "cols",
                                Json::obj([
                                    ("request_id", Json::obj([("t", Json::s("text")), ("v", Json::s(id))])),
                                    ("receipt_stock", Json::obj([("t", Json::s("i64")), ("v", Json::Int(stock_after))])),
                                ]),
                            ),
                        ]),
                        Json::obj([
                            ("table", Json::s("debits")),
                            ("op", Json::s("insert")),
                            ("pk", Json::s(format!("{id}_0"))),
                            ("version", Json::Uint(1)),
                            (
                                "cols",
                                Json::obj([
                                    ("request_id", Json::obj([("t", Json::s("text")), ("v", Json::s(id))])),
                                    ("cents", Json::obj([("t", Json::s("i64")), ("v", Json::Int(qty * cents))])),
                                ]),
                            ),
                        ]),
                    ]),
                )]),
            );
            rec.push_event(
                RunEventKind::TxOutcome,
                0,
                id,
                Some(h),
                None,
                None,
                vec![],
                Json::obj([("outcome", Json::s("committed"))]),
            );
            rec.push_event(
                RunEventKind::HandleClose,
                0,
                id,
                Some(h),
                None,
                None,
                vec![],
                Json::obj([("handle_kind", Json::s("DbTx"))]),
            );
        }
        let status = if qty <= 0 { 400 } else { 201 };
        rec.push_event(
            RunEventKind::ResponseSent,
            0,
            id,
            Some(h),
            None,
            None,
            vec![],
            Json::obj([
                ("status", Json::Int(status)),
                (
                    "body",
                    Json::s(format!("{{\"status\":{status},\"stock\":{stock_after},\"request_id\":\"{id}\"}}")),
                ),
            ]),
        );
    };
    if include_clock {
        rec.push_event(
            RunEventKind::CapCall,
            0,
            "A",
            None,
            Some(1234),
            None,
            vec![],
            Json::obj([("cap", Json::s("Clock")), ("method", Json::s("now_ns")), ("value_ns", Json::Uint(1234))]),
        );
    }
    if with_noise {
        // Genuine rejected validation requests (qty=0, no durable writes) that
        // causal minimization must safely prune without altering A_retry's failure.
        push_req(&mut rec, "noise_1", 0, 100, false, "N1", 10, 0, false, &mut next_slot);
        push_req(&mut rec, "noise_2", 0, 100, false, "N2", 10, 0, false, &mut next_slot);
    }
    push_req(&mut rec, "A", 5, 1500, false, "ordA", 5, 7500, true, &mut next_slot);
    push_req(&mut rec, "A_retry", 5, 1500, true, "ordA", 5, 7500, false, &mut next_slot);
    rec.finish().encode().expect("encode SLMRUN02")
}

fn handler_source() -> String {
    r#"
pub struct ServiceOutcome {
    pub status: i64,
    pub stock: i64,
    pub reserved: i64,
    pub ledger_cents: i64,
    pub debit_cents: i64,
    pub receipts_added: i64,
    pub debits_added: i64,
    pub receipt_stock: i64,
    pub handles_opened: i64,
    pub handles_closed: i64,
}

pub fn handle_request(
    stock: i64,
    reserved: i64,
    ledger_cents: i64,
    _receipts: i64,
    qty: i64,
    unit_cents: i64,
    is_retry: i64,
    saved_first: i64,
) -> ServiceOutcome {
    if qty <= 0i64 || qty > stock {
        return ServiceOutcome {
            status: 400i64,
            stock: stock,
            reserved: reserved,
            ledger_cents: ledger_cents,
            debit_cents: 0i64,
            receipts_added: 0i64,
            debits_added: 0i64,
            receipt_stock: stock,
            handles_opened: 1i64,
            handles_closed: 1i64,
        }
    }
    if is_retry != 0i64 && saved_first >= 0i64 {
        return ServiceOutcome {
            status: 201i64,
            stock: stock,
            reserved: reserved,
            ledger_cents: ledger_cents,
            debit_cents: 0i64,
            receipts_added: 0i64,
            debits_added: 0i64,
            receipt_stock: saved_first,
            handles_opened: 1i64,
            handles_closed: 1i64,
        }
    }
    let charge = qty * unit_cents
    let next_stock = stock - qty
    ServiceOutcome {
        status: 201i64,
        stock: next_stock,
        reserved: reserved,
        ledger_cents: ledger_cents + charge,
        debit_cents: charge,
        receipts_added: 1i64,
        debits_added: 1i64,
        receipt_stock: next_stock,
        handles_opened: 1i64,
        handles_closed: 1i64,
    }
}
"#
    .to_owned()
}

fn order_contract(require_all: bool) -> String {
    format!(
        r#"[contract]
contract_version = 1
schema_id = "shop_orders_v1"
schema_version = 1
require_all_requests = {require_all}
require_handle_cleanup = true
require_tx_atomicity = true
check_validation_probe = true

[expected_i64]
"inventory.101.stock" = 5
"inventory.101.reserved" = 0
"ledger.main.cents" = 7500

[expected_row_counts]
receipts = 1
debits = 1
"#
    )
}

#[test]
fn slmcase2_bundle_packages_reduces_enforces_32_vs_30_and_runs_clean_offline() {
    let dir = TempDir::new("bundle");
    let run_path = dir.path().join("incident.slimerun");
    fs::write(&run_path, make_order_recording(true, false)).expect("write run");
    let contract_path = dir.path().join("order.contract");
    fs::write(&contract_path, order_contract(false)).expect("write contract");
    let fixture_path = dir.path().join("seed.json");
    fs::write(&fixture_path, r#"{"sku":101,"stock":10}"#).expect("write fixture");

    let good = handler_source();
    let bad = good.replace(
        "            ledger_cents: ledger_cents,\n            debit_cents: 0i64,\n            receipts_added: 0i64,\n            debits_added: 0i64,",
        "            ledger_cents: ledger_cents + qty * unit_cents,\n            debit_cents: qty * unit_cents,\n            receipts_added: 0i64,\n            debits_added: 1i64,",
    );
    let expensive = good
        .replace("handles_opened: 1i64,", "handles_opened: 16i64,")
        .replace("handles_closed: 1i64,", "handles_closed: 16i64,");
    assert_ne!(bad, good);
    assert_ne!(expensive, good);

    fs::write(dir.path().join("good.slime"), &good).expect("good");
    fs::write(dir.path().join("bad.slime"), &bad).expect("bad");
    fs::write(dir.path().join("expensive.slime"), &expensive).expect("expensive");

    // Passing candidate must be rejected for reduction (no bundle written).
    run_cli(
        dir.path(),
        &[
            "keep",
            "incident.slimerun",
            "--expect",
            "order.contract",
            "--out",
            "nope.slimecase",
            "--bundle",
            "--source",
            "good.slime",
            "--reduce-with",
            "good.slime",
        ],
        1,
        false,
    );
    assert!(!dir.path().join("nope.slimecase").exists());

    // Build reduced SLMCASE2 bundle with source, fixture, versions, policy, and max-opens 30.
    let (keep_out, _) = run_cli(
        dir.path(),
        &[
            "keep",
            "incident.slimerun",
            "--expect",
            "order.contract",
            "--out",
            "bug.slimecase",
            "--bundle",
            "--source",
            "bad.slime",
            "--fixture",
            "seed.json",
            "--max-opens",
            "30",
            "--reduce-with",
            "bad.slime",
        ],
        0,
        false,
    );
    assert!(keep_out.contains("SLMCASE2"), "{keep_out}");
    assert!(keep_out.contains("4 -> 2 requests"), "{keep_out}");

    // Inspect metadata without exposing payloads.
    let (open_out, _) = run_cli(dir.path(), &["open", "bug.slimecase", "--json"], 0, false);
    let open_j = parse_json(&open_out).expect("open json");
    assert_eq!(open_j.get("format").and_then(JsonValue::as_str), Some("SLMCASE2"));
    assert_eq!(
        open_j.get("assertions").and_then(|a| a.get("max_opens")).and_then(JsonValue::as_u64),
        Some(30)
    );
    assert_eq!(
        open_j.get("build_policy").and_then(|b| b.get("allow_network")),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        open_j.get("build_policy").and_then(|b| b.get("offline")),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        open_j.get("reduction").and_then(|r| r.get("requests_before")).and_then(JsonValue::as_u64),
        Some(4)
    );
    assert_eq!(
        open_j.get("reduction").and_then(|r| r.get("requests_after")).and_then(JsonValue::as_u64),
        Some(2)
    );
    assert!(!open_out.contains("content_hex"));
    assert!(!open_out.contains("payload"));

    // Export companion .slime test wrapper inheriting max_opens=30.
    run_cli(dir.path(), &["keep", "bug.slimecase", "--out", "bug.slime"], 0, false);
    let wrapper = fs::read_to_string(dir.path().join("bug.slime")).expect("wrapper");
    assert!(wrapper.contains("assert handle_opens() <= 30u64"), "{wrapper}");

    // Copy ONLY the bundle, wrapper, and candidates to an isolated empty temp dir and run with env_clear().
    let clean = TempDir::new("clean_runner");
    for name in ["bug.slimecase", "bug.slime", "good.slime", "bad.slime", "expensive.slime"] {
        fs::copy(dir.path().join(name), clean.path().join(name)).expect("copy");
    }

    // 1. Correct in-budget repair -> PASS (exit 0).
    let (g_out, _) = run_cli(clean.path(), &["test", "bug.slimecase", "--offline", "--candidate", "good.slime", "--json"], 0, true);
    assert_eq!(parse_json(&g_out).expect("good json").get("verdict").and_then(JsonValue::as_str), Some("pass"));
    let (gw_out, _) = run_cli(clean.path(), &["test", "bug.slime", "--offline", "--candidate", "good.slime", "--json"], 0, true);
    assert_eq!(parse_json(&gw_out).expect("gw json").get("verdict").and_then(JsonValue::as_str), Some("pass"));

    // 2. Wrong transient update (extra charge hidden behind HTTP 201) -> FAIL (exit 1).
    let (b_out, _) = run_cli(clean.path(), &["test", "bug.slimecase", "--offline", "--candidate", "bad.slime", "--json"], 1, true);
    let b_j = parse_json(&b_out).expect("bad json");
    assert_eq!(b_j.get("verdict").and_then(JsonValue::as_str), Some("fail"));
    assert_eq!(b_j.get("error_code").and_then(JsonValue::as_str), Some("E_DURABLE_MISMATCH"));

    // 3. Correct logic opening 32 handles (16 * 2 requests) vs budget 30 -> FAIL (exit 1).
    let (e_out, _) = run_cli(clean.path(), &["test", "bug.slimecase", "--offline", "--candidate", "expensive.slime", "--json"], 1, true);
    let e_j = parse_json(&e_out).expect("exp json");
    assert_eq!(e_j.get("verdict").and_then(JsonValue::as_str), Some("fail"));
    assert_eq!(e_j.get("error_code").and_then(JsonValue::as_str), Some("E_HANDLE_BUDGET"));
    assert_eq!(e_j.get("actual").and_then(JsonValue::as_u64), Some(32));
    assert_eq!(e_j.get("expected").and_then(JsonValue::as_u64), Some(30));

    let (ew_out, _) = run_cli(clean.path(), &["test", "bug.slime", "--offline", "--candidate", "expensive.slime", "--json"], 1, true);
    let ew_j = parse_json(&ew_out).expect("ew json");
    assert_eq!(ew_j.get("verdict").and_then(JsonValue::as_str), Some("fail"));
    assert_eq!(ew_j.get("opened").and_then(JsonValue::as_u64), Some(32));
    assert_eq!(ew_j.get("max_opens").and_then(JsonValue::as_u64), Some(30));
    assert_eq!(ew_j.get("budget_exceeded"), Some(&JsonValue::Bool(true)));

    // 4. Integrity flip rejected.
    let mut corrupt = fs::read(clean.path().join("bug.slimecase")).expect("read bundle");
    corrupt[60] ^= 0x01;
    fs::write(clean.path().join("corrupt.slimecase"), corrupt).expect("write corrupt");
    let (_, c_err) = run_cli(clean.path(), &["test", "corrupt.slimecase", "--offline", "--candidate", "good.slime"], 1, true);
    assert!(c_err.contains("integrity check failed"), "{c_err}");

    // 5. Missing evidence / unrecorded Clock call -> INCONCLUSIVE (exit 4).
    let clock_cand = good.replace(
        "    let charge = qty * unit_cents",
        "    let _t = Clock.now_ns()\n    let charge = qty * unit_cents",
    ).replace(
        ") -> ServiceOutcome {",
        ") -> ServiceOutcome uses { Clock } {",
    );
    fs::write(clean.path().join("clock.slime"), clock_cand).expect("clock cand");
    let (inc_out, _) = run_cli(clean.path(), &["test", "bug.slimecase", "--offline", "--candidate", "clock.slime", "--json"], 4, true);
    assert_eq!(parse_json(&inc_out).expect("inc json").get("verdict").and_then(JsonValue::as_str), Some("inconclusive"));

    // 6. Four outcomes distinct on uncontracted SLMRUN02 diff_for_review (exit 2).
    let diff_src = good.replace("let charge = qty * unit_cents", "let charge = qty * (unit_cents + 1i64)");
    fs::write(dir.path().join("diff.slime"), diff_src).expect("diff cand");
    let (d_out, _) = run_cli(dir.path(), &["prove", "incident.slimerun", "--candidate", "diff.slime", "--json"], 2, false);
    assert_eq!(parse_json(&d_out).expect("diff json").get("verdict").and_then(JsonValue::as_str), Some("diff_for_review"));

    // 7. Reject incomplete recording (dropped_bytes > 0) for reduction.
    let mut dropped = RequestArchive::decode(&make_order_recording(true, false)).expect("decode");
    dropped.header.dropped_bytes = 64;
    fs::write(dir.path().join("dropped.slimerun"), dropped.encode().expect("enc")).expect("write");
    let (_, d_err) = run_cli(
        dir.path(),
        &["keep", "dropped.slimerun", "--expect", "order.contract", "--out", "d.slimecase", "--bundle", "--reduce-with", "bad.slime"],
        1,
        false,
    );
    assert!(d_err.contains("incomplete"), "{d_err}");

    // 8. Reject external readonly_digests in portable bundles.
    fs::write(dir.path().join("ext.contract"), format!("{}\n[readonly_digests]\n\"foo\" = \"deadbeef\"\n", order_contract(true))).expect("ext");
    let (_, ext_err) = run_cli(dir.path(), &["keep", "incident.slimerun", "--expect", "ext.contract", "--out", "ext.slimecase", "--bundle"], 1, false);
    assert!(ext_err.contains("external read-only"), "{ext_err}");

    // 9. Reject path traversal in source/fixture path.
    let (_, trav_err) = run_cli(
        dir.path(),
        &["keep", "incident.slimerun", "--expect", "order.contract", "--out", "trav.slimecase", "--bundle", "--fixture", "../order.contract"],
        1,
        false,
    );
    assert!(trav_err.contains("traversal"), "{trav_err}");

    // 10. Non-`--json` `slime test` and `slime prove` must enforce bundle `max_opens`.
    let (plain_test, _) = run_cli(
        clean.path(),
        &["test", "bug.slimecase", "--offline", "--candidate", "expensive.slime"],
        1,
        true,
    );
    assert!(plain_test.contains("E_HANDLE_BUDGET") && plain_test.contains("32"), "{plain_test}");
    let (plain_prove, _) = run_cli(
        clean.path(),
        &["prove", "bug.slimecase", "--candidate", "expensive.slime"],
        1,
        true,
    );
    assert!(plain_prove.contains("E_HANDLE_BUDGET") && plain_prove.contains("32"), "{plain_prove}");

    // 11. Contradictory `--max-opens` during companion export must be rejected.
    fs::copy(dir.path().join("bug.slimecase"), dir.path().join("conflict.slimecase")).expect("copy");
    let (_, conflict_err) = run_cli(
        dir.path(),
        &["keep", "conflict.slimecase", "--out", "conflict.slime", "--max-opens", "999"],
        1,
        false,
    );
    assert!(conflict_err.contains("conflicts with bundle limit"), "{conflict_err}");
    assert!(!dir.path().join("conflict.slime").exists());

    // 12. `require_all_requests = true` on v1 contracts must prevent delta-debug pruning.
    fs::write(dir.path().join("strict.contract"), order_contract(true)).expect("strict");
    let (strict_keep, _) = run_cli(
        dir.path(),
        &[
            "keep",
            "incident.slimerun",
            "--expect",
            "strict.contract",
            "--out",
            "strict.slimecase",
            "--bundle",
            "--reduce-with",
            "bad.slime",
        ],
        0,
        false,
    );
    assert!(strict_keep.contains("4 -> 4 requests"), "{strict_keep}");
}

#[test]
fn behavior_diff_catches_transient_resource_peak_and_enforces_peak_budget() {
    let dir = TempDir::new("diff_peak");
    let base = r#"
pub fn work(n: u32) -> u32 {
    let mut total = 0u32
    let mut i = 0u32
    while i < n {
        total = total + i
        i = i + 1u32
    }
    total
}
"#;
    // Same return value and zero final live cells, but extra loop steps and transient heap/work.
    let slow = r#"
pub fn work(n: u32) -> u32 {
    let mut total = 0u32
    let mut i = 0u32
    while i < n {
        let a = i
        let b = a + 0u32
        let c = b + 0u32
        total = total + c
        i = i + 1u32
    }
    total
}
"#;
    fs::write(dir.path().join("base.slime"), base).expect("base");
    fs::write(dir.path().join("slow.slime"), slow).expect("slow");
    let case_text = "case v1 peak_check\nwatch result resource.live_cells resource.peak_live_cells resource.steps\nstep run work u32:10\n";
    fs::write(dir.path().join("peak.case"), case_text).expect("case");

    let (out, _) = run_cli(dir.path(), &["diff", "base.slime", "slow.slime", "--case", "peak.case", "--json"], 1, false);
    let j = parse_json(&out).expect("diff json");
    assert_eq!(j.get("verdict").and_then(JsonValue::as_str), Some("needs_review"));
    assert_eq!(
        j.get("first_difference").and_then(|d| d.get("projection")).and_then(JsonValue::as_str),
        Some("resource.steps")
    );

    // Explicit budget fails even comparing base against itself if budget is too tight.
    let budget_case = format!("{case_text}budget resource.steps <= 5\n");
    fs::write(dir.path().join("budget.case"), budget_case).expect("budget case");
    let (b_out, _) = run_cli(dir.path(), &["diff", "base.slime", "base.slime", "--case", "budget.case", "--json"], 1, false);
    let bj = parse_json(&b_out).expect("budget json");
    assert_eq!(bj.get("verdict").and_then(JsonValue::as_str), Some("needs_review"));
    assert_eq!(
        bj.get("first_difference").and_then(|d| d.get("projection")).and_then(JsonValue::as_str),
        Some("resource.steps")
    );

    // Stateful mut-self step requesting intra-step peak must return missing_coverage (exit 4), never fabricate.
    let stateful = "pub struct S { v: u32 }\npub fn init() -> S { S { v: 0u32 } }\npub fn step_fn(mut s: S) { s.v += 1u32 }\n";
    fs::write(dir.path().join("state.slime"), stateful).expect("state");
    fs::write(
        dir.path().join("state.case"),
        "case v1 s\ninit init\nwatch resource.peak_live_cells\nstep one step_fn\n",
    )
    .expect("state case");
    let (s_out, _) = run_cli(dir.path(), &["diff", "state.slime", "state.slime", "--case", "state.case", "--json"], 4, false);
    assert_eq!(parse_json(&s_out).expect("s json").get("verdict").and_then(JsonValue::as_str), Some("missing_coverage"));

    // True intra-step transient peak: both functions return 0 and end with identical live_cells.
    let peak_low = r#"
pub fn run_once() -> u32 {
    0u32
}
"#;
    let peak_high = r#"
pub fn run_once() -> u32 {
    let mut xs: Vec<u32> = Vec.new()
    xs.push(1u32)
    xs.push(2u32)
    let mut ys: Vec<u32> = Vec.new()
    ys.push(3u32)
    ys.push(4u32)
    let _sum = xs[0usize] + ys[0usize]
    0u32
}
"#;
    fs::write(dir.path().join("peak_low.slime"), peak_low).expect("peak low");
    fs::write(dir.path().join("peak_high.slime"), peak_high).expect("peak high");
    fs::write(
        dir.path().join("transient.case"),
        "case v1 transient\nwatch result resource.live_cells resource.live_tables resource.peak_live_objects\nstep run run_once\n",
    )
    .expect("transient case");
    let (t_out, _) = run_cli(
        dir.path(),
        &["diff", "peak_low.slime", "peak_high.slime", "--case", "transient.case", "--json"],
        1,
        false,
    );
    let tj = parse_json(&t_out).expect("transient json");
    assert_eq!(tj.get("verdict").and_then(JsonValue::as_str), Some("needs_review"));
    assert_eq!(
        tj.get("first_difference").and_then(|d| d.get("projection")).and_then(JsonValue::as_str),
        Some("resource.peak_live_objects"),
        "expected peak_live_objects mismatch even with identical result & final live_cells/live_tables: {tj:?}"
    );
    // Peak budget rejects peak_high even when compared against itself.
    fs::write(
        dir.path().join("transient_budget.case"),
        "case v1 transient\nwatch result resource.live_cells resource.live_tables resource.peak_live_objects\nstep run run_once\nbudget resource.peak_live_objects <= 0\n",
    )
    .expect("transient budget case");
    let (tb_out, _) = run_cli(
        dir.path(),
        &["diff", "peak_high.slime", "peak_high.slime", "--case", "transient_budget.case", "--json"],
        1,
        false,
    );
    let tbj = parse_json(&tb_out).expect("tb json");
    assert_eq!(tbj.get("verdict").and_then(JsonValue::as_str), Some("needs_review"));
    assert_eq!(
        tbj.get("first_difference").and_then(|d| d.get("projection")).and_then(JsonValue::as_str),
        Some("resource.peak_live_objects")
    );
}

#[test]
fn slmcase1_dispatch_incident_remains_compatible() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let case_path = manifest_dir.join("../../apps/dispatch/replay/incident.slimecase");
    let (out, _) = run_cli(
        &manifest_dir,
        &["open", case_path.to_str().expect("path"), "--json"],
        0,
        false,
    );
    let j = parse_json(&out).expect("open json");
    assert_eq!(j.get("format").and_then(JsonValue::as_str), Some("SLMCASE1"));
    assert_eq!(j.get("schema").and_then(JsonValue::as_str), Some("native_http_sql_v1"));
}
