//! T04 Raised Bar test ("Check a change against last week"):
//! - Packs 2,000 saved `order_service` `SLMCASE1` runs into a single `SLMHST01` archive
//! - Runs 40 planted Slime changes (20 harmful, 20 harmless) in parallel through
//!   `slime prove --history ... --candidate ... --jobs 4 --require-approved --json`
//! - Verifies 20/20 harmful caught (exit 1), 20/20 harmless passed (exit 0)
//! - Verifies cause grouping, `[wanted]` approval policy, deployment gate, refusal
//!   to approve `inconclusive|` causes, unrecorded world-query detection (exit 4),
//!   and deterministic output across `jobs=1` vs `jobs=4`.
use slime_lsp::json::{parse_json, JsonValue};
use slime_replay::mini_json::Json;
use slime_replay::{
    DbCell, LogicalHandle, PrestateRow, RecordMode, RecordPolicy, RequestHeader, RequestRecorder,
    RunEventKind, TablePrestate,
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
            "slime_t04_batch_{label}_{}_{nanos}",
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

fn run_prove_history(cwd: &Path, args: &[&str], expect_code: i32) -> JsonValue {
    let out = Command::new(slime_bin())
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run slime prove --history");
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf8 stderr");
    assert_eq!(
        out.status.code(),
        Some(expect_code),
        "args={args:?}\nstdout={stdout}\nstderr={stderr}"
    );
    parse_json(&stdout).unwrap_or_else(|e| panic!("bad json {e}: {stdout}"))
}

fn base_handler() -> &'static str {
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
}

fn encode_slmcase1(contract: &str, run: &[u8]) -> Vec<u8> {
    let len = (contract.len() as u32).to_le_bytes();
    let mut h = blake3::Hasher::new();
    h.update(&len).update(contract.as_bytes()).update(run);
    let mut out = Vec::with_capacity(44 + contract.len() + run.len());
    out.extend_from_slice(b"SLMCASE1");
    out.extend_from_slice(&len);
    out.extend_from_slice(h.finalize().as_bytes());
    out.extend_from_slice(contract.as_bytes());
    out.extend_from_slice(run);
    out
}

fn build_order_case(i: u64) -> Vec<u8> {
    let init_stock = 10i64 + (i % 5) as i64;
    let qty = 1i64 + (i % 3) as i64;
    let unit_cents = 500i64 + ((i % 7) as i64) * 100i64;
    let stock_after = init_stock - qty;
    let ledger_after = qty * unit_cents;

    let mut inv_cols = BTreeMap::new();
    inv_cols.insert("stock".into(), DbCell::I64(init_stock));
    inv_cols.insert("reserved".into(), DbCell::I64(0));
    let mut led_cols = BTreeMap::new();
    led_cols.insert("cents".into(), DbCell::I64(0));
    let tables = [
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
    ];

    let header = RequestHeader {
        schema_id: "shop_orders_v1".into(),
        schema_version: 1,
        handler_fn: "handle_request".into(),
        complete: true,
        ..RequestHeader::default()
    };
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
            Json::Arr(tables.iter().map(TablePrestate::to_json).collect()),
        )]),
    );
    let h1 = LogicalHandle::new(1, 1).expect("h1");
    let h2 = LogicalHandle::new(1, 2).expect("h2");
    let key = format!("ord_{i}");
    for (id, h, is_retry) in [("A", h1, false), ("A_retry", h2, true)] {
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
                        ("unit_cents", Json::Int(unit_cents)),
                        ("is_retry", Json::Bool(is_retry)),
                        ("order_key", Json::s(&key)),
                    ]),
                ),
            ]),
        );
        if !is_retry {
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
                            ("pk", Json::s("A_0")),
                            ("version", Json::Uint(1)),
                            (
                                "cols",
                                Json::obj([
                                    ("request_id", Json::obj([("t", Json::s("text")), ("v", Json::s("A"))])),
                                    ("receipt_stock", Json::obj([("t", Json::s("i64")), ("v", Json::Int(stock_after))])),
                                ]),
                            ),
                        ]),
                        Json::obj([
                            ("table", Json::s("debits")),
                            ("op", Json::s("insert")),
                            ("pk", Json::s("A_0")),
                            ("version", Json::Uint(1)),
                            (
                                "cols",
                                Json::obj([
                                    ("request_id", Json::obj([("t", Json::s("text")), ("v", Json::s("A"))])),
                                    ("cents", Json::obj([("t", Json::s("i64")), ("v", Json::Int(ledger_after))])),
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
        rec.push_event(
            RunEventKind::ResponseSent,
            0,
            id,
            Some(h),
            None,
            None,
            vec![],
            Json::obj([
                ("status", Json::Int(201)),
                (
                    "body",
                    Json::s(format!(
                        "{{\"status\":201,\"stock\":{stock_after},\"request_id\":\"{id}\"}}"
                    )),
                ),
            ]),
        );
    }
    let contract = format!(
        r#"[contract]
contract_version = 1
schema_id = "shop_orders_v1"
schema_version = 1
require_all_requests = true
require_handle_cleanup = true
require_tx_atomicity = true
check_validation_probe = true
expected_response_status = 201

[expected_i64]
"inventory.101.stock" = {stock_after}
"inventory.101.reserved" = 0
"ledger.main.cents" = {ledger_after}
"receipts.A_0.receipt_stock" = {stock_after}
"debits.A_0.cents" = {ledger_after}

[expected_row_counts]
receipts = 1
debits = 1
"#
    );
    let raw = rec.finish().encode().expect("encode");
    encode_slmcase1(&contract, &raw)
}

fn build_history_pack(count: u64) -> Vec<u8> {
    let mut pack = Vec::from(b"SLMHST01".as_slice());
    for i in 0..count {
        let id = format!("run_{i:05}.slimecase");
        let entry = build_order_case(i);
        pack.extend_from_slice(&(id.len() as u32).to_le_bytes());
        pack.extend_from_slice(id.as_bytes());
        pack.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        pack.extend_from_slice(&entry);
    }
    pack
}

#[test]
fn batch_replay_catches_all_20_harmful_passes_all_20_harmless_and_gates_on_policy() {
    let dir = TempDir::new("40changes");
    let hist_path = dir.path().join("day.slimehist");
    const RUNS: u64 = 2000;
    fs::write(&hist_path, build_history_pack(RUNS)).expect("write history");

    let base = base_handler();
    let harmful: Vec<(&str, String)> = vec![
        ("h01_extra_charge_retry", base.replace("            ledger_cents: ledger_cents,\n            debit_cents: 0i64,\n            receipts_added: 0i64,\n            debits_added: 0i64,", "            ledger_cents: ledger_cents + qty * unit_cents,\n            debit_cents: qty * unit_cents,\n            receipts_added: 0i64,\n            debits_added: 1i64,")),
        ("h02_double_charge", base.replace("let charge = qty * unit_cents", "let charge = qty * unit_cents * 2i64")),
        ("h03_undercharge_1c", base.replace("let charge = qty * unit_cents", "let charge = qty * unit_cents - 1i64")),
        ("h04_overcharge_1c", base.replace("let charge = qty * unit_cents", "let charge = qty * unit_cents + 1i64")),
        ("h05_stock_off_by_one", base.replace("let next_stock = stock - qty", "let next_stock = stock - qty - 1i64")),
        ("h06_stock_not_debited", base.replace("let next_stock = stock - qty", "let next_stock = stock")),
        ("h07_wrong_reserved", base.replace("        reserved: reserved,\n        ledger_cents: ledger_cents + charge,", "        reserved: reserved + qty,\n        ledger_cents: ledger_cents + charge,")),
        ("h08_receipt_no_debit", base.replace("debits_added: 1i64,", "debits_added: 0i64,")),
        ("h09_debit_no_receipt", base.replace("receipts_added: 1i64,", "receipts_added: 0i64,")),
        ("h10_wrong_receipt_stock", base.replace("receipt_stock: next_stock,", "receipt_stock: stock,")),
        ("h11_drop_qty1", base.replace("let charge = qty * unit_cents", "if qty == 1i64 { return ServiceOutcome { status: 0i64, stock: stock, reserved: reserved, ledger_cents: ledger_cents, debit_cents: 0i64, receipts_added: 0i64, debits_added: 0i64, receipt_stock: stock, handles_opened: 0i64, handles_closed: 0i64 } }\n    let charge = qty * unit_cents")),
        ("h12_drop_qty2", base.replace("let charge = qty * unit_cents", "if qty == 2i64 { return ServiceOutcome { status: 0i64, stock: stock, reserved: reserved, ledger_cents: ledger_cents, debit_cents: 0i64, receipts_added: 0i64, debits_added: 0i64, receipt_stock: stock, handles_opened: 0i64, handles_closed: 0i64 } }\n    let charge = qty * unit_cents")),
        ("h13_validation_bypass", base.replace("if qty <= 0i64 || qty > stock {", "if false {")),
        ("h14_validation_200", base.replace("status: 400i64,", "status: 200i64,")),
        ("h15_leak_handle", base.replace("handles_closed: 1i64,\n    }\n}", "handles_closed: 0i64,\n    }\n}")),
        ("h16_double_close", base.replace("handles_closed: 1i64,\n    }\n}", "handles_closed: 2i64,\n    }\n}")),
        ("h17_wrong_retry_status", base.replace("if is_retry != 0i64 && saved_first >= 0i64 {\n        return ServiceOutcome {\n            status: 201i64,", "if is_retry != 0i64 && saved_first >= 0i64 {\n        return ServiceOutcome {\n            status: 202i64,")),
        ("h18_wrong_fresh_status", base.replace("    ServiceOutcome {\n        status: 201i64,", "    ServiceOutcome {\n        status: 200i64,")),
        ("h19_wrong_debit_cents", base.replace("        debit_cents: charge,", "        debit_cents: 0i64,")),
        ("h20_retry_mutates_stock", base.replace("if is_retry != 0i64 && saved_first >= 0i64 {\n        return ServiceOutcome {\n            status: 201i64,\n            stock: stock,", "if is_retry != 0i64 && saved_first >= 0i64 {\n        return ServiceOutcome {\n            status: 201i64,\n            stock: stock - 1i64,")),
    ];
    let harmless: Vec<(&str, String)> = vec![
        ("p01_identical", base.to_owned()),
        ("p02_comment", format!("// refactor note\n{base}")),
        ("p03_commutative_mul", base.replace("qty * unit_cents", "unit_cents * qty")),
        ("p04_add_zero_charge", base.replace("let charge = qty * unit_cents", "let charge = qty * unit_cents + 0i64")),
        ("p05_add_zero_stock", base.replace("let next_stock = stock - qty", "let next_stock = stock - qty + 0i64")),
        ("p06_let_zero", base.replace("let charge = qty * unit_cents", "let zero = 0i64\n    let charge = qty * unit_cents + zero")),
        ("p07_bool_dup", base.replace("if is_retry != 0i64 && saved_first >= 0i64", "let dup = is_retry != 0i64\n    if dup && saved_first >= 0i64")),
        ("p08_helper_fn", format!("fn calc_charge(q: i64, p: i64) -> i64 {{ q * p }}\n{}", base.replace("qty * unit_cents", "calc_charge(qty, unit_cents)"))),
        ("p09_swap_guard", base.replace("if qty <= 0i64 || qty > stock", "if qty > stock || qty <= 0i64")),
        ("p10_reorder_lets", base.replace("let charge = qty * unit_cents\n    let next_stock = stock - qty", "let next_stock = stock - qty\n    let charge = qty * unit_cents")),
        ("p11_local_ledger", base.replace("ledger_cents: ledger_cents + charge,", "ledger_cents: charge + ledger_cents,")),
        ("p12_local_handles", base.replace("handles_opened: 1i64,\n        handles_closed: 1i64,", "handles_opened: 1i64 + 0i64,\n        handles_closed: 1i64 + 0i64,")),
        ("p13_copy_unit", base.replace("let charge = qty * unit_cents", "let price = unit_cents\n    let charge = qty * price")),
        ("p14_copy_qty", base.replace("let charge = qty * unit_cents", "let count = qty\n    let charge = count * unit_cents")),
        ("p15_status_local", base.replace("let charge = qty * unit_cents", "let ok_status = 201i64\n    let charge = qty * unit_cents").replace("    ServiceOutcome {\n        status: 201i64,", "    ServiceOutcome {\n        status: ok_status,")),
        ("p16_extra_pure_fn", format!("{base}\npub fn unused_helper(x: i64) -> i64 {{ x + 1i64 }}\n")),
        ("p17_negated_retry", base.replace("is_retry != 0i64 && saved_first >= 0i64", "!(is_retry == 0i64) && !(saved_first < 0i64)")),
        ("p18_split_next_ledger", base.replace("let charge = qty * unit_cents\n    let next_stock = stock - qty", "let charge = qty * unit_cents\n    let next_stock = stock - qty\n    let next_ledger = ledger_cents + charge").replace("ledger_cents: ledger_cents + charge,", "ledger_cents: next_ledger,")),
        ("p19_inline_retry_branch", base.replace("let charge = qty * unit_cents", "let one = 1i64\n    let _ = one\n    let charge = qty * unit_cents")),
        ("p20_saved_nonneg", base.replace("saved_first >= 0i64", "saved_first > -1i64")),
    ];
    assert_eq!(harmful.len(), 20);
    assert_eq!(harmless.len(), 20);

    let mut total_ms = 0.0;
    let mut sample_cause_key = String::new();
    for (name, src) in &harmful {
        assert_ne!(src, base, "mutation {name} did not change source");
        let cand = dir.path().join(format!("{name}.slime"));
        fs::write(&cand, src).expect("write harmful");
        let j = run_prove_history(
            dir.path(),
            &[
                "prove",
                "--history",
                "day.slimehist",
                "--candidate",
                cand.to_str().expect("path"),
                "--jobs",
                "4",
                "--require-approved",
                "--json",
            ],
            1,
        );
        assert_eq!(j.get("deploy_allowed"), Some(&JsonValue::Bool(false)), "{name}: {j:?}");
        assert_eq!(j.get("total_runs").and_then(JsonValue::as_u64), Some(RUNS), "{name}: {j:?}");
        assert!(
            j.get("unwanted_groups").and_then(JsonValue::as_u64).unwrap_or(0) >= 1,
            "{name}: {j:?}"
        );
        if name == &"h02_double_charge" {
            let groups = j.get("groups").and_then(JsonValue::as_array).expect("groups");
            assert_eq!(groups.len(), 1, "all 2000 identical double-charge failures must collapse to 1 cause group: {groups:?}");
            assert_eq!(groups[0].get("count").and_then(JsonValue::as_u64), Some(RUNS));
            sample_cause_key = groups[0].get("cause_key").and_then(JsonValue::as_str).expect("key").to_owned();
        }
        total_ms += match j.get("elapsed_ms") {
            Some(JsonValue::Number(n)) => *n,
            _ => 0.0,
        };
    }

    for (name, src) in &harmless {
        let cand = dir.path().join(format!("{name}.slime"));
        fs::write(&cand, src).expect("write harmless");
        let j = run_prove_history(
            dir.path(),
            &[
                "prove",
                "--history",
                "day.slimehist",
                "--candidate",
                cand.to_str().expect("path"),
                "--jobs",
                "4",
                "--require-approved",
                "--json",
            ],
            0,
        );
        assert_eq!(j.get("deploy_allowed"), Some(&JsonValue::Bool(true)), "{name}: {j:?}");
        assert_eq!(j.get("passed_runs").and_then(JsonValue::as_u64), Some(RUNS), "{name}: {j:?}");
        assert_eq!(j.get("unwanted_groups").and_then(JsonValue::as_u64), Some(0), "{name}: {j:?}");
        assert_eq!(j.get("missing_evidence_groups").and_then(JsonValue::as_u64), Some(0), "{name}: {j:?}");
        total_ms += match j.get("elapsed_ms") {
            Some(JsonValue::Number(n)) => *n,
            _ => 0.0,
        };
    }

    // Approval policy marks the grouped change as `wanted` and unlocks the deploy gate.
    assert!(!sample_cause_key.is_empty());
    let policy_path = dir.path().join("approvals.toml");
    fs::write(
        &policy_path,
        format!("[wanted]\n\"{sample_cause_key}\" = \"planned double-charge migration test\"\n"),
    )
    .expect("policy");
    let approved = run_prove_history(
        dir.path(),
        &[
            "prove",
            "--history",
            "day.slimehist",
            "--candidate",
            "h02_double_charge.slime",
            "--policy",
            "approvals.toml",
            "--jobs",
            "4",
            "--require-approved",
            "--json",
        ],
        0,
    );
    assert_eq!(approved.get("verdict").and_then(JsonValue::as_str), Some("approved_changes"));
    assert_eq!(approved.get("deploy_allowed"), Some(&JsonValue::Bool(true)));
    assert_eq!(approved.get("wanted_groups").and_then(JsonValue::as_u64), Some(1));

    // Refuses to waive an `inconclusive|` cause key inside `[wanted]`.
    let bad_policy = dir.path().join("bad_approvals.toml");
    fs::write(
        &bad_policy,
        "[wanted]\n\"inconclusive|E_INCONCLUSIVE_MISSING_INPUT|missing_input:Clock|handle_request\" = \"nope\"\n",
    )
    .expect("bad policy");
    let bad_out = Command::new(slime_bin())
        .current_dir(dir.path())
        .args([
            "prove",
            "--history",
            "day.slimehist",
            "--candidate",
            "p01_identical.slime",
            "--policy",
            "bad_approvals.toml",
            "--require-approved",
            "--json",
        ])
        .output()
        .expect("run bad policy");
    assert_eq!(bad_out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("cannot approve missing-evidence"));

    // Unrecorded world query (Clock.now_ns) -> exit 4, inconclusive, deploy blocked!
    let clock_src = base
        .replace("let charge = qty * unit_cents", "let _t = Clock.now_ns()\n    let charge = qty * unit_cents")
        .replace(") -> ServiceOutcome {", ") -> ServiceOutcome uses { Clock } {");
    fs::write(dir.path().join("clock.slime"), clock_src).expect("clock");
    let clk = run_prove_history(
        dir.path(),
        &[
            "prove",
            "--history",
            "day.slimehist",
            "--candidate",
            "clock.slime",
            "--jobs",
            "4",
            "--require-approved",
            "--json",
        ],
        4,
    );
    assert_eq!(clk.get("verdict").and_then(JsonValue::as_str), Some("inconclusive"));
    assert_eq!(clk.get("deploy_allowed"), Some(&JsonValue::Bool(false)));
    assert_eq!(clk.get("missing_evidence_groups").and_then(JsonValue::as_u64), Some(1));

    // Determinism across jobs=1 vs jobs=4.
    let j1 = run_prove_history(
        dir.path(),
        &["prove", "--history", "day.slimehist", "--candidate", "h02_double_charge.slime", "--jobs", "1", "--json"],
        1,
    );
    let j4 = run_prove_history(
        dir.path(),
        &["prove", "--history", "day.slimehist", "--candidate", "h02_double_charge.slime", "--jobs", "4", "--json"],
        1,
    );
    assert_eq!(j1.get("groups"), j4.get("groups"));
    assert_eq!(j1.get("history_blake3"), j4.get("history_blake3"));
    assert_eq!(j1.get("candidate_sha256"), j4.get("candidate_sha256"));
    eprintln!("T04 40-change x {RUNS}-run campaign completed in {total_ms:.1} ms total");
}

#[test]
fn native_http_sql_batch_forwards_external_contract_and_separates_colliding_ids() {
    let dir = TempDir::new("native_batch");
    let header = RequestHeader {
        schema_id: "native_http_sql_v1".into(),
        schema_version: 1,
        complete: true,
        ..RequestHeader::default()
    };
    let policy = RecordPolicy {
        mode: RecordMode::All,
        ..RecordPolicy::default()
    };
    let rec = RequestRecorder::new(policy, header).expect("rec");
    let run = rec.finish().encode().expect("encode");

    // Distinct run IDs that previously mapped to the same temp filename (`a_b`).
    let mut pack = Vec::from(b"SLMHST01".as_slice());
    for id in ["a/b", "a_b"] {
        pack.extend_from_slice(&(id.len() as u32).to_le_bytes());
        pack.extend_from_slice(id.as_bytes());
        pack.extend_from_slice(&(run.len() as u32).to_le_bytes());
        pack.extend_from_slice(&run);
    }
    fs::write(dir.path().join("native.slimehist"), pack).expect("pack");
    fs::write(dir.path().join("cand.slime"), base_handler()).expect("cand");
    fs::write(
        dir.path().join("wrong.contract"),
        "[contract]\ncontract_version = 1\nschema_id = \"other_schema_v9\"\nschema_version = 9\n",
    )
    .expect("contract");

    let j = run_prove_history(
        dir.path(),
        &[
            "prove",
            "--history",
            "native.slimehist",
            "--expect",
            "wrong.contract",
            "--candidate",
            "cand.slime",
            "--jobs",
            "2",
            "--json",
        ],
        4,
    );
    assert_eq!(j.get("verdict").and_then(JsonValue::as_str), Some("inconclusive"));
    assert_eq!(j.get("total_runs").and_then(JsonValue::as_u64), Some(2));
    let groups = j.get("groups").and_then(JsonValue::as_array).expect("groups");
    assert_eq!(groups.len(), 1, "{groups:?}");
    let key = groups[0].get("cause_key").and_then(JsonValue::as_str).expect("key");
    assert!(key.contains("E_INCONCLUSIVE_UNKNOWN_SCHEMA"), "{groups:?}");
    assert!(key.contains("unknown_schema:other_schema_v9"), "{groups:?}");
}
