//! Independent blind adversarial tests for T04 (`Make a bug a portable test`).
//! Zero edits to production code; probes edge cases across SLMCASE2 bundles,
//! CLI `--json` vs non-JSON parity, manifest/contract cross-validation,
//! reduction invariants, parallel `prove --history`, and `slime diff` resource peaks.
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
            "slime_t04_rev_{label}_{}_{nanos}",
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

fn run_raw(cwd: &Path, args: &[&str], clear_env: bool) -> (Option<i32>, String, String) {
    let mut cmd = Command::new(slime_bin());
    cmd.current_dir(cwd).args(args);
    if clear_env {
        cmd.env_clear();
    }
    let out = cmd.output().expect("run slime");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    slime_pkg::encode_hex(&slime_pkg::sha256(bytes))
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

fn make_recording(with_noise: bool, qty_seq: &[(i64, bool)]) -> Vec<u8> {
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
    let mut rec = RequestRecorder::new(
        RecordPolicy {
            mode: RecordMode::All,
            ..RecordPolicy::default()
        },
        header,
    )
    .expect("recorder");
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
    let mut slot = 1u32;
    let mut push = |id: &str, qty: i64, cents: i64, is_retry: bool, key: &str, stock_after: i64, ledger_after: i64, writes: bool| {
        let h = LogicalHandle::new(1, slot).expect("h");
        slot += 1;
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
                                Json::obj([("cents", Json::obj([("t", Json::s("i64")), ("v", Json::Int(ledger_after))]))]),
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
    if with_noise {
        push("noise_1", 0, 100, false, "N1", 10, 0, false);
        push("noise_2", 0, 100, false, "N2", 10, 0, false);
    }
    if qty_seq.is_empty() {
        push("A", 5, 1500, false, "ordA", 5, 7500, true);
        push("A_retry", 5, 1500, true, "ordA", 5, 7500, false);
    } else {
        for (idx, (qty, is_retry)) in qty_seq.iter().enumerate() {
            let id = format!("r{idx}");
            let key = if *is_retry { "ordA".into() } else { format!("k{idx}") };
            let writes = *qty > 0 && !*is_retry;
            let stock_after = if writes { 10 - *qty } else { 5 };
            let ledger_after = if writes { *qty * 1500 } else { 7500 };
            push(&id, *qty, 1500, *is_retry, &key, stock_after, ledger_after, writes);
        }
    }
    rec.finish().encode().expect("encode")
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

fn contract_toml(require_all: bool, require_cleanup: bool) -> String {
    format!(
        r#"[contract]
contract_version = 1
schema_id = "shop_orders_v1"
schema_version = 1
require_all_requests = {require_all}
require_handle_cleanup = {require_cleanup}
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

fn encode_v2(manifest: &Json, contract: &str, run: &[u8]) -> Vec<u8> {
    let mbytes = manifest.to_compact();
    let mlen = (mbytes.len() as u32).to_le_bytes();
    let clen = (contract.len() as u32).to_le_bytes();
    let mut h = blake3::Hasher::new();
    h.update(&mlen)
        .update(mbytes.as_bytes())
        .update(&clen)
        .update(contract.as_bytes())
        .update(run);
    let mut out = Vec::new();
    out.extend_from_slice(b"SLMCASE2");
    out.extend_from_slice(&mlen);
    out.extend_from_slice(h.finalize().as_bytes());
    out.extend_from_slice(mbytes.as_bytes());
    out.extend_from_slice(&clen);
    out.extend_from_slice(contract.as_bytes());
    out.extend_from_slice(run);
    out
}

struct ManifestOpts<'a> {
    archive: &'a RequestArchive,
    contract: &'a str,
    run: &'a [u8],
    offline: bool,
    allow_network: bool,
    max_opens: Option<u64>,
    max_req_allocs: Option<u64>,
    sources: Vec<Json>,
}

fn base_manifest(opts: ManifestOpts<'_>) -> Json {
    let ManifestOpts {
        archive,
        contract,
        run,
        offline,
        allow_network,
        max_opens,
        max_req_allocs,
        sources,
    } = opts;
    Json::obj([
        ("format_version", Json::Uint(2)),
        (
            "versions",
            Json::obj([
                ("compiler_version", Json::s(&archive.header.compiler_version)),
                ("abi_version", Json::s(&archive.header.abi_version)),
                ("schema_id", Json::s(&archive.header.schema_id)),
                ("schema_version", Json::Uint(u64::from(archive.header.schema_version))),
                ("provider_id", Json::s(&archive.header.provider_id)),
                ("package_sha256", Json::s(&archive.header.package_sha256)),
                ("source_sha256", Json::s(&archive.header.source_sha256)),
            ]),
        ),
        ("contract_sha256", Json::s(sha256_hex(contract.as_bytes()))),
        ("recording_sha256", Json::s(sha256_hex(run))),
        (
            "build_policy",
            Json::obj([
                ("target", Json::s("native")),
                ("profile", Json::s("dev")),
                ("edition", Json::s("2026")),
                ("record_runtime", Json::Bool(true)),
                ("offline", Json::Bool(offline)),
                ("allow_network", Json::Bool(allow_network)),
                ("exact_mode", Json::Bool(true)),
            ]),
        ),
        ("sources", Json::Arr(sources)),
        ("fixtures", Json::Arr(vec![])),
        ("typed_inputs", Json::Arr(vec![])),
        (
            "assertions",
            Json::obj([
                ("max_opens", max_opens.map_or(Json::Null, Json::Uint)),
                ("max_request_allocations", max_req_allocs.map_or(Json::Null, Json::Uint)),
                ("max_request_allocated_bytes", Json::Null),
                ("max_request_peak_live_bytes", Json::Null),
                ("max_request_new_live_end_bytes", Json::Null),
                ("max_request_peak_new_live_bytes", Json::Null),
                ("max_request_http_copy_bytes", Json::Null),
            ]),
        ),
        ("reduction", Json::Null),
    ])
}

#[test]
fn adv_slmcase2_max_opens_enforced_without_json_flag() {
    let dir = TempDir::new("nojson_budget");
    fs::write(dir.path().join("r.slimerun"), make_recording(false, &[])).expect("run");
    fs::write(dir.path().join("c.contract"), contract_toml(false, true)).expect("contract");
    let good = handler_source();
    let expensive = good
        .replace("handles_opened: 1i64,", "handles_opened: 16i64,")
        .replace("handles_closed: 1i64,", "handles_closed: 16i64,");
    fs::write(dir.path().join("good.slime"), &good).expect("good");
    fs::write(dir.path().join("exp.slime"), &expensive).expect("exp");

    let (kc, ko, ke) = run_raw(
        dir.path(),
        &[
            "keep",
            "r.slimerun",
            "--expect",
            "c.contract",
            "--out",
            "b.slimecase",
            "--bundle",
            "--source",
            "good.slime",
            "--max-opens",
            "30",
        ],
        false,
    );
    assert_eq!(kc, Some(0), "keep failed: {ko}\n{ke}");

    // Default human-output CLI invocation (NO --json) MUST still enforce 32 > 30!
    let (tc, to, te) = run_raw(
        dir.path(),
        &["test", "b.slimecase", "--offline", "--candidate", "exp.slime"],
        true,
    );
    assert_eq!(
        tc,
        Some(1),
        "slime test WITHOUT --json bypassed max_opens (32 vs 30)! stdout={to}\nstderr={te}"
    );
    assert!(to.contains("E_HANDLE_BUDGET") || to.contains("32"), "stdout={to}");

    let (pc, po, pe) = run_raw(
        dir.path(),
        &["prove", "b.slimecase", "--candidate", "exp.slime"],
        true,
    );
    assert_eq!(
        pc,
        Some(1),
        "slime prove WITHOUT --json bypassed max_opens (32 vs 30)! stdout={po}\nstderr={pe}"
    );
}

#[test]
fn adv_slmcase2_export_rejects_contradictory_max_opens() {
    let dir = TempDir::new("export_override");
    fs::write(dir.path().join("r.slimerun"), make_recording(false, &[])).expect("run");
    fs::write(dir.path().join("c.contract"), contract_toml(false, true)).expect("contract");
    fs::write(dir.path().join("good.slime"), handler_source()).expect("good");
    let (kc, _, ke) = run_raw(
        dir.path(),
        &[
            "keep",
            "r.slimerun",
            "--expect",
            "c.contract",
            "--out",
            "b.slimecase",
            "--bundle",
            "--source",
            "good.slime",
            "--max-opens",
            "30",
        ],
        false,
    );
    assert_eq!(kc, Some(0), "{ke}");

    let (ec, eo, ee) = run_raw(
        dir.path(),
        &["keep", "b.slimecase", "--out", "b.slime", "--max-opens", "999"],
        false,
    );
    assert_ne!(
        ec,
        Some(0),
        "export allowed overriding bundle max_opens 30 -> 999! stdout={eo}\nstderr={ee}"
    );
}

#[test]
fn adv_slmcase2_crafted_manifest_validation_matrix() {
    let dir = TempDir::new("manifest_matrix");
    let run = make_recording(false, &[]);
    let archive = RequestArchive::decode(&run).expect("decode");
    let c_ok = contract_toml(false, true);
    let c_noclean = contract_toml(false, false);
    fs::write(dir.path().join("good.slime"), handler_source()).expect("good");

    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    cases.push(("allow_net", encode_v2(&base_manifest(ManifestOpts { archive: &archive, contract: &c_ok, run: &run, offline: true, allow_network: true, max_opens: None, max_req_allocs: None, sources: vec![] }), &c_ok, &run)));
    cases.push(("not_offline", encode_v2(&base_manifest(ManifestOpts { archive: &archive, contract: &c_ok, run: &run, offline: false, allow_network: false, max_opens: None, max_req_allocs: None, sources: vec![] }), &c_ok, &run)));
    let bad_src_bytes = b"fn x() {}".to_vec();
    let bad_src_hex = slime_replay::mini_json::hex_encode(&bad_src_bytes);
    let bad_src_sha = sha256_hex(&bad_src_bytes);
    cases.push((
        "traversal_src",
        encode_v2(
            &base_manifest(ManifestOpts {
                archive: &archive,
                contract: &c_ok,
                run: &run,
                offline: true,
                allow_network: false,
                max_opens: None,
                max_req_allocs: None,
                sources: vec![Json::obj([
                    ("path", Json::s("../escape.slime")),
                    ("sha256", Json::s(&bad_src_sha)),
                    ("bytes", Json::Uint(bad_src_bytes.len() as u64)),
                    ("content_hex", Json::s(&bad_src_hex)),
                ])],
            }),
            &c_ok,
            &run,
        ),
    ));
    cases.push((
        "dup_src",
        encode_v2(
            &base_manifest(ManifestOpts {
                archive: &archive,
                contract: &c_ok,
                run: &run,
                offline: true,
                allow_network: false,
                max_opens: None,
                max_req_allocs: None,
                sources: vec![
                    Json::obj([
                        ("path", Json::s("a.slime")),
                        ("sha256", Json::s(&bad_src_sha)),
                        ("bytes", Json::Uint(bad_src_bytes.len() as u64)),
                        ("content_hex", Json::s(&bad_src_hex)),
                    ]),
                    Json::obj([
                        ("path", Json::s("a.slime")),
                        ("sha256", Json::s(&bad_src_sha)),
                        ("bytes", Json::Uint(bad_src_bytes.len() as u64)),
                        ("content_hex", Json::s(&bad_src_hex)),
                    ]),
                ],
            }),
            &c_ok,
            &run,
        ),
    ));
    cases.push((
        "sha_mismatch",
        encode_v2(
            &base_manifest(ManifestOpts {
                archive: &archive,
                contract: &c_ok,
                run: &run,
                offline: true,
                allow_network: false,
                max_opens: None,
                max_req_allocs: None,
                sources: vec![Json::obj([
                    ("path", Json::s("a.slime")),
                    ("sha256", Json::s("0".repeat(64))),
                    ("bytes", Json::Uint(bad_src_bytes.len() as u64)),
                    ("content_hex", Json::s(&bad_src_hex)),
                ])],
            }),
            &c_ok,
            &run,
        ),
    ));
    cases.push((
        "max_opens_without_cleanup",
        encode_v2(&base_manifest(ManifestOpts { archive: &archive, contract: &c_noclean, run: &run, offline: true, allow_network: false, max_opens: Some(30), max_req_allocs: None, sources: vec![] }), &c_noclean, &run),
    ));
    cases.push((
        "manifest_contract_alloc_drift",
        encode_v2(&base_manifest(ManifestOpts { archive: &archive, contract: &c_ok, run: &run, offline: true, allow_network: false, max_opens: None, max_req_allocs: Some(1), sources: vec![] }), &c_ok, &run),
    ));

    let mut accepted = Vec::new();
    for (name, bytes) in cases {
        let p = dir.path().join(format!("{name}.slimecase"));
        fs::write(&p, bytes).expect("write");
        let (code, out, err) = run_raw(
            dir.path(),
            &["test", p.to_str().expect("p"), "--offline", "--candidate", "good.slime", "--json"],
            true,
        );
        if code != Some(1) {
            accepted.push(format!("{name}: code={code:?} out={out} err={err}"));
        }
    }
    assert!(
        accepted.is_empty(),
        "crafted invalid SLMCASE2 bundles accepted:\n{}",
        accepted.join("\n")
    );

    // Host absolute path passed to --source must NOT leak into `slime open --json`.
    let secret_dir = dir.path().join("alice_secret_host");
    fs::create_dir_all(&secret_dir).expect("mkdir");
    let secret_src = secret_dir.join("app.slime");
    fs::write(&secret_src, handler_source()).expect("src");
    fs::write(dir.path().join("r.slimerun"), &run).expect("run");
    fs::write(dir.path().join("c.contract"), &c_ok).expect("c");
    let (kc, _, ke) = run_raw(
        dir.path(),
        &[
            "keep",
            "r.slimerun",
            "--expect",
            "c.contract",
            "--out",
            "clean.slimecase",
            "--bundle",
            "--source",
            secret_src.to_str().expect("s"),
        ],
        false,
    );
    assert_eq!(kc, Some(0), "{ke}");
    let (oc, oo, oe) = run_raw(dir.path(), &["open", "clean.slimecase", "--json"], false);
    assert_eq!(oc, Some(0), "{oe}");
    assert!(!oo.contains("alice_secret_host"), "host path leaked: {oo}");

    // Incomplete recording retained without --reduce-with must return inconclusive (exit 4).
    let mut inc = RequestArchive::decode(&run).expect("decode");
    inc.header.dropped_events = 1;
    fs::write(dir.path().join("inc.slimerun"), inc.encode().expect("enc")).expect("w");
    let (ikc, _, _ike) = run_raw(
        dir.path(),
        &["keep", "inc.slimerun", "--expect", "c.contract", "--out", "inc.slimecase", "--bundle"],
        false,
    );
    if ikc == Some(0) {
        let (itc, ito, ite) = run_raw(
            dir.path(),
            &["test", "inc.slimecase", "--offline", "--candidate", "good.slime", "--json"],
            true,
        );
        assert_eq!(itc, Some(4), "incomplete bundle must be inconclusive: {ito}\n{ite}");
    }
}

#[test]
fn adv_slmcase2_reduction_preserves_over_budget_and_require_all_requests() {
    let dir = TempDir::new("reduce_adv");
    let good = handler_source();
    let expensive = good
        .replace("handles_opened: 1i64,", "handles_opened: 16i64,")
        .replace("handles_closed: 1i64,", "handles_closed: 16i64,");
    fs::write(dir.path().join("good.slime"), &good).expect("g");
    fs::write(dir.path().join("exp.slime"), &expensive).expect("e");

    // 4 requests: noise_1, noise_2, A, A_retry. With exp.slime (16 opens/req) and max_opens=30:
    // 4*16=64 -> 2*16=32 (still > 30!).
    fs::write(dir.path().join("r4.slimerun"), make_recording(true, &[])).expect("r4");
    fs::write(dir.path().join("c_false.contract"), contract_toml(false, true)).expect("cf");
    let (kc, ko, ke) = run_raw(
        dir.path(),
        &[
            "keep",
            "r4.slimerun",
            "--expect",
            "c_false.contract",
            "--out",
            "exp_red.slimecase",
            "--bundle",
            "--source",
            "good.slime",
            "--max-opens",
            "30",
            "--reduce-with",
            "exp.slime",
        ],
        false,
    );
    assert_eq!(kc, Some(0), "budget reduction failed: {ko}\n{ke}");
    assert!(ko.contains("4 -> 2 requests"), "{ko}");

    // With require_all_requests = true (contract_version = 1), reduction must NOT drop requests!
    let bad = good.replace(
        "            ledger_cents: ledger_cents,\n            debit_cents: 0i64,\n            receipts_added: 0i64,\n            debits_added: 0i64,",
        "            ledger_cents: ledger_cents + qty * unit_cents,\n            debit_cents: qty * unit_cents,\n            receipts_added: 0i64,\n            debits_added: 1i64,",
    );
    fs::write(dir.path().join("bad.slime"), &bad).expect("bad");
    fs::write(dir.path().join("c_true.contract"), contract_toml(true, true)).expect("ct");
    let (rc, ro, re) = run_raw(
        dir.path(),
        &[
            "keep",
            "r4.slimerun",
            "--expect",
            "c_true.contract",
            "--out",
            "req_all.slimecase",
            "--bundle",
            "--source",
            "good.slime",
            "--reduce-with",
            "bad.slime",
        ],
        false,
    );
    assert_eq!(rc, Some(0), "{ro}\n{re}");
    let (_, open_out, _) = run_raw(dir.path(), &["open", "req_all.slimecase", "--json"], false);
    let oj = parse_json(&open_out).expect("open json");
    let after = oj
        .get("reduction")
        .and_then(|r| r.get("requests_after"))
        .and_then(JsonValue::as_u64);
    assert_eq!(
        after,
        Some(4),
        "require_all_requests=true on contract_version=1 must keep all 4 requests! open={open_out}"
    );

    // 4 requests where ALL 4 are required to exceed budget: 4*8=32 > 30, any 3 -> 24 <= 30.
    let exp8 = good
        .replace("handles_opened: 1i64,", "handles_opened: 8i64,")
        .replace("handles_closed: 1i64,", "handles_closed: 8i64,");
    fs::write(dir.path().join("exp8.slime"), &exp8).expect("exp8");
    let (kc2, ko2, ke2) = run_raw(
        dir.path(),
        &[
            "keep",
            "r4.slimerun",
            "--expect",
            "c_false.contract",
            "--out",
            "keep4.slimecase",
            "--bundle",
            "--max-opens",
            "30",
            "--reduce-with",
            "exp8.slime",
        ],
        false,
    );
    assert_eq!(kc2, Some(0), "{ko2}\n{ke2}");
    assert!(ko2.contains("4 -> 4 requests"), "dropped needed budget request: {ko2}");
}

#[test]
fn adv_batch_replay_missing_evidence_policy_and_slmcase2_edges() {
    let dir = TempDir::new("batch_adv");
    let base = handler_source();
    let clock_on_qty3 = base
        .replace(
            "    let charge = qty * unit_cents",
            "    if qty == 3i64 { let _t = Clock.now_ns() }\n    let charge = qty * unit_cents",
        )
        .replace(") -> ServiceOutcome {", ") -> ServiceOutcome uses { Clock } {");
    fs::write(dir.path().join("good.slime"), &base).expect("good");
    fs::write(dir.path().join("clock3.slime"), &clock_on_qty3).expect("clock3");
    let c_ok = contract_toml(true, true);

    // Pack 20 runs where only run 19 has qty=3 (triggers unrecorded Clock on 1/20!).
    let mut pack = Vec::from(b"SLMHST01".as_slice());
    let run_normal = make_recording(false, &[]);
    let run_qty3 = make_recording(false, &[(3, false), (3, true)]);
    let enc1 = |c: &str, r: &[u8]| {
        let len = (c.len() as u32).to_le_bytes();
        let mut h = blake3::Hasher::new();
        h.update(&len).update(c.as_bytes()).update(r);
        let mut o = Vec::new();
        o.extend_from_slice(b"SLMCASE1");
        o.extend_from_slice(&len);
        o.extend_from_slice(h.finalize().as_bytes());
        o.extend_from_slice(c.as_bytes());
        o.extend_from_slice(r);
        o
    };
    for i in 0..20 {
        let id = format!("r_{i:02}.slimecase");
        let entry = if i == 19 {
            enc1(&c_ok, &run_qty3)
        } else {
            enc1(&c_ok, &run_normal)
        };
        pack.extend_from_slice(&(id.len() as u32).to_le_bytes());
        pack.extend_from_slice(id.as_bytes());
        pack.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        pack.extend_from_slice(&entry);
    }
    fs::write(dir.path().join("one_clock.slimehist"), &pack).expect("pack");
    let (cc, co, ce) = run_raw(
        dir.path(),
        &[
            "prove",
            "--history",
            "one_clock.slimehist",
            "--candidate",
            "clock3.slime",
            "--jobs",
            "4",
            "--require-approved",
            "--json",
        ],
        false,
    );
    assert_eq!(cc, Some(4), "1/20 unrecorded Clock must return exit 4! out={co}\nerr={ce}");
    let cj = parse_json(&co).expect("cj");
    assert_eq!(cj.get("deploy_allowed"), Some(&JsonValue::Bool(false)));
    assert_eq!(cj.get("missing_evidence_groups").and_then(JsonValue::as_u64), Some(1));

    // Policy errors: duplicate key across sections, empty wanted reason, unknown section, unquoted key.
    for (name, toml) in [
        ("dup_across", "[wanted]\n\"a|b|c|d\" = \"ok\"\n[unwanted]\n\"a|b|c|d\" = \"no\"\n"),
        ("empty_reason", "[wanted]\n\"a|b|c|d\" = \"   \"\n"),
        ("unknown_sec", "[ignore]\n\"a|b|c|d\" = \"ok\"\n"),
        ("unquoted", "[wanted]\nabc = \"ok\"\n"),
    ] {
        let p = dir.path().join(format!("{name}.toml"));
        fs::write(&p, toml).expect("pol");
        let (pc, po, pe) = run_raw(
            dir.path(),
            &[
                "prove",
                "--history",
                "one_clock.slimehist",
                "--candidate",
                "good.slime",
                "--policy",
                p.to_str().expect("p"),
                "--json",
            ],
            false,
        );
        assert_eq!(pc, Some(1), "bad policy `{name}` accepted: {po}\n{pe}");
    }

    // Corrupt tail SLMHST01 and duplicate ID SLMHST01 must be rejected.
    let mut trunc = pack.clone();
    trunc.truncate(trunc.len() - 5);
    fs::write(dir.path().join("trunc.slimehist"), trunc).expect("t");
    let (tc, _, _) = run_raw(
        dir.path(),
        &["prove", "--history", "trunc.slimehist", "--candidate", "good.slime", "--json"],
        false,
    );
    assert_eq!(tc, Some(1));

    // SLMCASE2 inside history pack with max_opens=30 vs expensive.slime (32) -> exit 1 E_HANDLE_BUDGET.
    let exp = base
        .replace("handles_opened: 1i64,", "handles_opened: 16i64,")
        .replace("handles_closed: 1i64,", "handles_closed: 16i64,");
    fs::write(dir.path().join("exp.slime"), &exp).expect("exp");
    let arch = RequestArchive::decode(&run_normal).expect("dec");
    let v2 = encode_v2(&base_manifest(ManifestOpts { archive: &arch, contract: &c_ok, run: &run_normal, offline: true, allow_network: false, max_opens: Some(30), max_req_allocs: None, sources: vec![] }), &c_ok, &run_normal);
    let mut h2 = Vec::from(b"SLMHST01".as_slice());
    let id = b"b.slimecase";
    h2.extend_from_slice(&(id.len() as u32).to_le_bytes());
    h2.extend_from_slice(id);
    h2.extend_from_slice(&(v2.len() as u32).to_le_bytes());
    h2.extend_from_slice(&v2);
    fs::write(dir.path().join("v2.slimehist"), &h2).expect("v2h");
    let (ec, eo, ee) = run_raw(
        dir.path(),
        &["prove", "--history", "v2.slimehist", "--candidate", "exp.slime", "--require-approved", "--json"],
        false,
    );
    assert_eq!(ec, Some(1), "SLMCASE2 max_opens in history failed: {eo}\n{ee}");
    assert!(eo.contains("E_HANDLE_BUDGET"), "{eo}");

    // Empty history directory rejected.
    let empty_dir = dir.path().join("empty_hist");
    fs::create_dir_all(&empty_dir).expect("mkdir");
    let (empc, _, _) = run_raw(
        dir.path(),
        &["prove", "--history", empty_dir.to_str().expect("p"), "--candidate", "good.slime", "--json"],
        false,
    );
    assert_eq!(empc, Some(1));

    // Corrupt SLMCASE2 inside history pack -> exit 4 inconclusive, deploy_allowed=false.
    let mut bad_v2 = v2;
    bad_v2[50] ^= 0xff;
    let mut hb = Vec::from(b"SLMHST01".as_slice());
    hb.extend_from_slice(&(id.len() as u32).to_le_bytes());
    hb.extend_from_slice(id);
    hb.extend_from_slice(&(bad_v2.len() as u32).to_le_bytes());
    hb.extend_from_slice(&bad_v2);
    fs::write(dir.path().join("corrupt.slimehist"), &hb).expect("ch");
    let (bc, bo, be) = run_raw(
        dir.path(),
        &["prove", "--history", "corrupt.slimehist", "--candidate", "good.slime", "--require-approved", "--json"],
        false,
    );
    assert_eq!(bc, Some(4), "corrupt case in history must be inconclusive: {bo}\n{be}");
    assert_eq!(parse_json(&bo).expect("bj").get("deploy_allowed"), Some(&JsonValue::Bool(false)));
}

#[test]
fn adv_batch_replay_native_http_sql_external_contract_and_collision() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let incident = manifest_dir.join("../../apps/dispatch/replay/incident.slimecase");
    let raw_bytes = fs::read(&incident).expect("read incident.slimecase");
    let dir = TempDir::new("native_batch");

    // Extract raw SLMRUN02 from SLMCASE1 (skip 44 + contract_len).
    let clen = u32::from_le_bytes(raw_bytes[8..12].try_into().expect("clen")) as usize;
    let raw_run = &raw_bytes[44 + clen..];
    fs::write(dir.path().join("native.slimerun"), raw_run).expect("write raw");
    fs::write(dir.path().join("good.slime"), handler_source()).expect("good");
    // Deliberately bogus contract that MUST fail schema validation if `--expect` is respected!
    fs::write(
        dir.path().join("wrong.contract"),
        r#"[contract]
contract_version = 1
schema_id = "definitely_wrong_schema"
schema_version = 99
"#,
    )
    .expect("wrong contract");

    let (nc, no, ne) = run_raw(
        dir.path(),
        &[
            "prove",
            "--history",
            "native.slimerun",
            "--expect",
            "wrong.contract",
            "--candidate",
            "good.slime",
            "--json",
        ],
        false,
    );
    eprintln!("ADV_NATIVE_EXT_CONTRACT code={nc:?} out={no} err={ne}");
    assert!(
        no.contains("definitely_wrong_schema"),
        "native_http_sql_v1 branch ignored --expect wrong.contract! out={no}\nerr={ne}"
    );

    // Parallel collision test: distinct run IDs "a/b" and "a_b" must both appear cleanly without clobbering.
    let mut pack = Vec::from(b"SLMHST01".as_slice());
    for id in ["a/b", "a_b"] {
        pack.extend_from_slice(&(id.len() as u32).to_le_bytes());
        pack.extend_from_slice(id.as_bytes());
        pack.extend_from_slice(&(raw_run.len() as u32).to_le_bytes());
        pack.extend_from_slice(raw_run);
    }
    fs::write(dir.path().join("collide.slimehist"), pack).expect("pack");
    let (cc, co, ce) = run_raw(
        dir.path(),
        &[
            "prove",
            "--history",
            "collide.slimehist",
            "--expect",
            "wrong.contract",
            "--candidate",
            "good.slime",
            "--jobs",
            "2",
            "--json",
        ],
        false,
    );
    assert_eq!(cc, Some(4), "collision run out={co}\nerr={ce}");
    let cj = parse_json(&co).expect("cj");
    assert_eq!(cj.get("total_runs").and_then(JsonValue::as_u64), Some(2));
    assert_eq!(cj.get("inconclusive_runs").and_then(JsonValue::as_u64), Some(2));
    assert!(co.contains("definitely_wrong_schema"), "{co}");
}

#[test]
fn adv_behavior_diff_callee_peak_budget_cannot_be_accepted_and_directives() {
    let dir = TempDir::new("diff_adv");
    let low = "pub fn run_once() -> u32 { 0u32 }\n";
    let high_callee = r#"
fn alloc_tmp() -> u32 {
    let mut xs: Vec<u32> = Vec.new()
    xs.push(1u32)
    xs.push(2u32)
    let mut ys: Vec<u32> = Vec.new()
    ys.push(3u32)
    xs[0usize] + ys[0usize]
}
pub fn run_once() -> u32 {
    let _s = alloc_tmp()
    0u32
}
"#;
    fs::write(dir.path().join("low.slime"), low).expect("low");
    fs::write(dir.path().join("high.slime"), high_callee).expect("high");

    // 1. Callee transient spike caught via resource.peak_live_objects while result & final live agree.
    fs::write(
        dir.path().join("callee.case"),
        "case v1 callee\nwatch result resource.live_cells resource.peak_live_objects\nstep s1 run_once\n",
    )
    .expect("c");
    let (c1, o1, e1) = run_raw(
        dir.path(),
        &["diff", "low.slime", "high.slime", "--case", "callee.case", "--json"],
        false,
    );
    assert_eq!(c1, Some(1), "out={o1}\nerr={e1}");
    let j1 = parse_json(&o1).expect("j1");
    assert_eq!(
        j1.get("first_difference").and_then(|d| d.get("projection")).and_then(JsonValue::as_str),
        Some("resource.peak_live_objects"),
        "{j1:?}"
    );

    // 2. `accept` directive must NOT silence a `budget` violation.
    fs::write(
        dir.path().join("accept_bypass.case"),
        "case v1 ab\nwatch result resource.peak_live_objects\nstep s1 run_once\naccept s1 resource.peak_live_objects u64:0 u64:2\naccept s1 resource.peak_live_objects u64:0 u64:4\nbudget resource.peak_live_objects <= 0\n",
    )
    .expect("ab");
    let (c2, o2, e2) = run_raw(
        dir.path(),
        &["diff", "low.slime", "high.slime", "--case", "accept_bypass.case", "--json"],
        false,
    );
    assert_ne!(c2, Some(0), "accept silenced budget violation! out={o2}\nerr={e2}");

    // 3. `budget` preserved across `--prefix` and `--reduce`.
    fs::write(
        dir.path().join("multi.case"),
        "case v1 multi\nwatch result resource.peak_live_objects\nstep s0 run_once\nstep s1 run_once\nbudget resource.peak_live_objects <= 0\n",
    )
    .expect("multi");
    let (c3, o3, e3) = run_raw(
        dir.path(),
        &[
            "diff",
            "high.slime",
            "high.slime",
            "--case",
            "multi.case",
            "--reduce",
            "reduced.case",
            "--json",
        ],
        false,
    );
    assert_eq!(c3, Some(1), "out={o3}\nerr={e3}");
    let red = fs::read_to_string(dir.path().join("reduced.case")).expect("red");
    assert!(red.contains("budget resource.peak_live_objects <= 0"), "budget lost in reduce: {red}");

    // 4. `debug_step_one` parity with `call_by_name` on `resource.steps` and return value.
    fs::write(
        dir.path().join("steps_only.case"),
        "case v1 st\nwatch result resource.steps\nstep s1 run_once\n",
    )
    .expect("st");
    fs::write(
        dir.path().join("steps_peak.case"),
        "case v1 st\nwatch result resource.steps resource.peak_live_cells\nstep s1 run_once\n",
    )
    .expect("sp");
    let (_, so, _) = run_raw(
        dir.path(),
        &["diff", "high.slime", "high.slime", "--case", "steps_only.case", "--json"],
        false,
    );
    let (_, po, _) = run_raw(
        dir.path(),
        &["diff", "high.slime", "high.slime", "--case", "steps_peak.case", "--json"],
        false,
    );
    assert_eq!(parse_json(&so).expect("so").get("verdict"), parse_json(&po).expect("po").get("verdict"));

    // 5. Invalid budget directives rejected.
    for (name, text) in [
        ("unwatched", "case v1 u\nwatch result\nstep s1 run_once\nbudget resource.steps <= 5\n"),
        ("dup_budget", "case v1 d\nwatch resource.steps\nstep s1 run_once\nbudget resource.steps <= 5\nbudget resource.steps <= 6\n"),
        ("neg_budget", "case v1 n\nwatch resource.steps\nstep s1 run_once\nbudget resource.steps <= -1\n"),
        ("before_watch", "case v1 b\nbudget resource.steps <= 5\nwatch resource.steps\nstep s1 run_once\n"),
    ] {
        let p = dir.path().join(format!("{name}.case"));
        fs::write(&p, text).expect("w");
        let (bc, bo, be) = run_raw(
            dir.path(),
            &["diff", "low.slime", "high.slime", "--case", p.to_str().expect("p"), "--json"],
            false,
        );
        assert_eq!(bc, Some(1), "invalid budget `{name}` accepted: {bo}\n{be}");
    }

    // 6. `--keep-baseline` on resource.* case fails honestly instead of emitting a fake test.
    let (kc, ko, ke) = run_raw(
        dir.path(),
        &[
            "diff",
            "low.slime",
            "high.slime",
            "--case",
            "callee.case",
            "--keep-baseline",
            "fake.slime",
        ],
        false,
    );
    assert_ne!(kc, Some(0), "keep-baseline emitted fake test for resource.*: {ko}\n{ke}");
    assert!(!dir.path().join("fake.slime").exists());
}
