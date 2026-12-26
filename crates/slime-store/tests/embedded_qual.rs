//! Embedded store qualification suite (`crates/slime-store/src/store.rs`):
//! - Atomic multi-key / multi-table Shop transaction contract (A(3), crash, B(2), retry A, 409)
//! - Separate-process crash-reopen across write & checkpoint boundaries
//! - Truncated WAL tails, corrupt mid-WAL frames, skipped seq gaps, zero-op frames, duplicate snapshot keys
//! - Interrupted checkpoint (orphan `.tmp` cleanup & WAL frames <= checkpoint_seq skipped)
//! - Disk exhaustion (`ENOSPC`), failed sync, ambiguous `CommitUncertain` + fail-closed recovery
//! - Schema evolution & version checks persisted across reopen
//! - Independent on-disk state inspector cross-checked against `Store::open`
//! - Strict RFC 8259 JSON canonicalization

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_store::store::{build_snapshot_header, encode_snapshot_index};
use slime_store::{
    canonicalize_json, crc32c, encode_wal_frame, inspect_bytes, inspect_dir, migrate_record,
    migrate_record_with, plan_migration, FieldType, JsonCanonError, MemStoreFs, MigrationError,
    OsStoreFs, SchemaField, SqlValue, Store, StoreError, StoreFs, StructSchema, WalOp,
};

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(label: &str) -> TempDirGuard {
    let dir = std::env::temp_dir().join(format!("slime_store_qual_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    TempDirGuard(dir)
}

#[derive(Debug, PartialEq, Eq)]
enum OrderResult {
    Created(Vec<u8>),
    Replayed(Vec<u8>),
    Conflict,
}

fn encode_balance(stock: u32, reserved: u32, ledger: u64) -> Vec<u8> {
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&stock.to_le_bytes());
    b.extend_from_slice(&reserved.to_le_bytes());
    b.extend_from_slice(&ledger.to_le_bytes());
    b
}

fn decode_balance(b: &[u8]) -> (u32, u32, u64) {
    (
        u32::from_le_bytes(b[0..4].try_into().expect("4B")),
        u32::from_le_bytes(b[4..8].try_into().expect("4B")),
        u64::from_le_bytes(b[8..16].try_into().expect("8B")),
    )
}

fn init_shop_store<F: StoreFs>(store: &mut Store<F>) {
    let mut tx = store.begin_tx();
    tx.set_schema_version(1);
    tx.put("balance", b"singleton".to_vec(), encode_balance(10, 0, 0));
    tx.commit().expect("init commit");
}

fn run_shop_order<F: StoreFs>(store: &mut Store<F>, id: u32, sku: u32, qty: u32) -> Result<OrderResult, StoreError> {
    let key = id.to_be_bytes().to_vec();
    let mut tx = store.begin_tx();
    if let Some(prior) = tx.get("receipts", &key)? {
        let psku = u32::from_le_bytes(prior[0..4].try_into().expect("4B"));
        let pqty = u32::from_le_bytes(prior[4..8].try_into().expect("4B"));
        if psku == sku && pqty == qty {
            return Ok(OrderResult::Replayed(prior[8..].to_vec()));
        }
        return Ok(OrderResult::Conflict);
    }
    let bal = tx.get("balance", b"singleton")?.expect("balance row");
    let (stock, reserved, ledger) = decode_balance(&bal);
    if sku != 101 || qty == 0 || qty > stock {
        return Ok(OrderResult::Conflict);
    }
    let new_stock = stock - qty;
    let amount = u64::from(qty) * 1500;
    let new_ledger = ledger + amount;
    let receipt = format!(
        "{{\"order\":{{\"id\":{id},\"sku\":{sku},\"qty\":{qty}}},\"amount\":{amount},\"balance\":{{\"stock\":{new_stock},\"reserved\":{reserved},\"ledger\":{new_ledger}}}}}"
    )
    .into_bytes();
    let mut row = Vec::with_capacity(8 + receipt.len());
    row.extend_from_slice(&sku.to_le_bytes());
    row.extend_from_slice(&qty.to_le_bytes());
    row.extend_from_slice(&receipt);
    tx.put_if_absent("receipts", key, row)?;
    tx.put("balance", b"singleton".to_vec(), encode_balance(new_stock, reserved, new_ledger));
    tx.commit()?;
    Ok(OrderResult::Created(receipt))
}

fn assert_inspector_matches(dir: &Path, store: &Store<OsStoreFs>) {
    let inspected = inspect_dir(dir).expect("independent inspect_dir");
    assert_eq!(inspected.checkpoint_seq, store.stats().checkpoint_seq);
    assert_eq!(inspected.durable_seq, store.stats().durable_seq);
    assert!(inspected.orphan_tmp_files.is_empty());
    let bal = inspected
        .entries
        .get(&("balance".to_owned(), b"singleton".to_vec()))
        .expect("inspector balance");
    assert_eq!(Some(bal.clone()), store.get("balance", b"singleton").expect("store balance"));
}

#[test]
fn embedded_store_shop_contract_and_separate_process_crash_reopen() {
    if let Ok(mode) = std::env::var("SLIME_STORE_CRASH_WORKER") {
        let dir = PathBuf::from(std::env::var("SLIME_STORE_CRASH_DIR").expect("dir"));
        let mut store = Store::open(OsStoreFs::open(&dir).expect("open")).expect("store open");
        match mode.as_str() {
            "after_sync_before_ack" => {
                let res = run_shop_order(&mut store, 1, 101, 3).expect("order A");
                assert!(matches!(res, OrderResult::Created(_)));
                std::process::exit(99);
            }
            "uncommitted_tx" => {
                let mut tx = store.begin_tx();
                tx.put("balance", b"singleton".to_vec(), encode_balance(0, 10, 99999));
                tx.put("receipts", 1u32.to_be_bytes().to_vec(), b"ghost".to_vec());
                std::process::exit(99); // Dropped/killed without commit.
            }
            "after_checkpoint_orphan_tmp" => {
                let _ = run_shop_order(&mut store, 1, 101, 3).expect("order A");
                store.checkpoint().expect("checkpoint");
                // Leave an orphan temp file simulating a crash mid-write_atomic before rename.
                fs::write(dir.join(".snapshot.cow.9999.tmp"), b"half-written-snapshot").expect("orphan");
                std::process::exit(99);
            }
            other => panic!("unknown worker mode {other}"),
        }
    }

    let exe = std::env::current_exe().expect("current_exe");
    let exp_a = br#"{"order":{"id":1,"sku":101,"qty":3},"amount":4500,"balance":{"stock":7,"reserved":0,"ledger":4500}}"#.to_vec();

    // 1. Uncommitted crash leaves initial state untouched.
    {
        let dir = temp_dir("proc_uncommitted");
        {
            let mut s = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("open");
            init_shop_store(&mut s);
        }
        let st = Command::new(&exe)
            .args(["--exact", "embedded_store_shop_contract_and_separate_process_crash_reopen"])
            .env("SLIME_STORE_CRASH_WORKER", "uncommitted_tx")
            .env("SLIME_STORE_CRASH_DIR", &dir.0)
            .status()
            .expect("spawn");
        assert_eq!(st.code(), Some(99));
        let reopened = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("reopen");
        assert_eq!(decode_balance(&reopened.get("balance", b"singleton").expect("get").expect("bal")), (10, 0, 0));
        assert!(reopened.scan_table("receipts").expect("scan").is_empty());
        assert_inspector_matches(&dir.0, &reopened);
    }

    // 2. Crash after WAL sync before reply -> reopen -> B(2) -> retry A (original bytes showing 7) -> conflict A.
    {
        let dir = temp_dir("proc_committed");
        {
            let mut s = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("open");
            init_shop_store(&mut s);
        }
        let st = Command::new(&exe)
            .args(["--exact", "embedded_store_shop_contract_and_separate_process_crash_reopen"])
            .env("SLIME_STORE_CRASH_WORKER", "after_sync_before_ack")
            .env("SLIME_STORE_CRASH_DIR", &dir.0)
            .status()
            .expect("spawn");
        assert_eq!(st.code(), Some(99));

        // Append torn trailing bytes to simulate partial frame from an interrupted subsequent write.
        {
            let mut f = OpenOptions::new().append(true).open(dir.0.join("wal.log")).expect("wal");
            f.write_all(b"SLMF\x09\x08torn").expect("append torn");
            f.sync_all().expect("sync torn");
        }
        let pre_inspect = inspect_dir(&dir.0).expect("pre inspect");
        assert_eq!(pre_inspect.discarded_tail_bytes, 10);

        let mut reopened = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("reopen");
        assert_eq!(reopened.stats().discarded_tail_bytes, 10);
        reopened.require_schema_version(1).expect("schema v1");
        assert!(reopened.require_schema_version(2).expect_err("schema mismatch").to_string().contains("mismatch"));

        let b_res = run_shop_order(&mut reopened, 2, 101, 2).expect("order B");
        assert!(matches!(b_res, OrderResult::Created(_)));
        let retry_a = run_shop_order(&mut reopened, 1, 101, 3).expect("retry A");
        assert_eq!(retry_a, OrderResult::Replayed(exp_a));
        let conflict_a = run_shop_order(&mut reopened, 1, 101, 4).expect("conflict A");
        assert_eq!(conflict_a, OrderResult::Conflict);
        assert_eq!(decode_balance(&reopened.get("balance", b"singleton").expect("get").expect("bal")), (5, 0, 7500));
        assert_eq!(reopened.scan_table("receipts").expect("scan").len(), 2);
        assert_inspector_matches(&dir.0, &reopened);

        // put_if_absent directly rejects duplicate key atomically.
        let mut dup_tx = reopened.begin_tx();
        assert!(matches!(
            dup_tx.put_if_absent("receipts", 1u32.to_be_bytes().to_vec(), b"overwrite".to_vec()),
            Err(StoreError::DuplicateKey(_))
        ));
        drop(dup_tx);
    }

    // 3. Interrupted checkpoint leaves orphan .tmp file; reopen cleans it and preserves snapshot + WAL.
    {
        let dir = temp_dir("proc_checkpoint");
        {
            let mut s = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("open");
            init_shop_store(&mut s);
        }
        let st = Command::new(&exe)
            .args(["--exact", "embedded_store_shop_contract_and_separate_process_crash_reopen"])
            .env("SLIME_STORE_CRASH_WORKER", "after_checkpoint_orphan_tmp")
            .env("SLIME_STORE_CRASH_DIR", &dir.0)
            .status()
            .expect("spawn");
        assert_eq!(st.code(), Some(99));
        let before = inspect_dir(&dir.0).expect("inspect before");
        assert_eq!(before.orphan_tmp_files, vec![".snapshot.cow.9999.tmp".to_owned()]);
        let reopened = Store::open(OsStoreFs::open(&dir.0).expect("fs")).expect("reopen");
        assert_eq!(decode_balance(&reopened.get("balance", b"singleton").expect("get").expect("bal")), (7, 0, 4500));
        assert_inspector_matches(&dir.0, &reopened);
    }
}

#[test]
fn embedded_store_failure_matrix_wal_tails_corruption_and_ambiguous_commit() {
    // 1. Truncate every single byte position across a 3-frame WAL and verify exact prefix recovery.
    let f1 = encode_wal_frame(1, &[WalOp::Put { table: "t".into(), key: b"k1".to_vec(), value: b"v1".to_vec() }]).expect("f1");
    let f2 = encode_wal_frame(2, &[WalOp::Put { table: "t".into(), key: b"k2".to_vec(), value: b"v2".to_vec() }]).expect("f2");
    let f3 = encode_wal_frame(3, &[WalOp::Delete { table: "t".into(), key: b"k1".to_vec() }]).expect("f3");
    let mut full = Vec::new();
    full.extend_from_slice(&f1);
    full.extend_from_slice(&f2);
    full.extend_from_slice(&f3);

    for cut in 0..=full.len() {
        let insp = inspect_bytes(None, &full[..cut]).expect("inspect truncated");
        let expected_seq = if cut >= full.len() {
            3
        } else if cut >= f1.len() + f2.len() {
            2
        } else if cut >= f1.len() {
            1
        } else {
            0
        };
        assert_eq!(insp.durable_seq, expected_seq, "cut={cut}");
    }

    // 2. Crafted zero-op WAL frame and skipped sequence gap are rejected.
    let zero_op = encode_wal_frame(1, &[]).expect("zero");
    let insp_zero = inspect_bytes(None, &zero_op).expect("inspect zero");
    assert_eq!(insp_zero.durable_seq, 0);
    assert_eq!(insp_zero.discarded_tail_bytes, zero_op.len());

    let mut gap = f1.clone();
    gap.extend_from_slice(&f3); // seq 1 followed by seq 3
    let insp_gap = inspect_bytes(None, &gap).expect("inspect gap");
    assert_eq!(insp_gap.durable_seq, 1);
    assert_eq!(insp_gap.discarded_tail_bytes, f3.len());

    // 3. Duplicate key inside snapshot.cow index is rejected by both Store::open and inspector.
    let val = b"abc".to_vec();
    let vcrc = crc32c(&val);
    let rows = vec![
        ("kv".into(), b"dup".to_vec(), 32u64, val.len() as u32, vcrc),
        ("kv".into(), b"dup".to_vec(), 32u64, val.len() as u32, vcrc),
    ];
    let mut idx = encode_snapshot_index(&rows).expect("idx");
    let icrc = crc32c(&idx);
    idx.extend_from_slice(&icrc.to_le_bytes());
    let hdr = build_snapshot_header(1, (32 + val.len()) as u64, idx.len() as u32);
    let mut snap = Vec::new();
    snap.extend_from_slice(&hdr);
    snap.extend_from_slice(&val);
    snap.extend_from_slice(&idx);
    assert!(matches!(inspect_bytes(Some(&snap), &[]), Err(StoreError::Corrupt(_))));
    let mut mem = MemStoreFs::new();
    mem.write_atomic("snapshot.cow", &snap).expect("write");
    assert!(matches!(Store::open(mem), Err(StoreError::Corrupt(_))));

    // 4. Ambiguous commit outcome: sync fails AND rollback truncate fails -> CommitUncertain + fail-closed!
    let mut store = Store::open(MemStoreFs::new()).expect("open");
    init_shop_store(&mut store);
    store.fs_mut().fail_next_sync = true;
    store.fs_mut().fail_next_truncate = true;
    let err = run_shop_order(&mut store, 1, 101, 3).expect_err("must report uncertain");
    assert!(matches!(err, StoreError::CommitUncertain(_)), "got {err:?}");
    // Subsequent commits fail closed until reopened.
    assert!(matches!(run_shop_order(&mut store, 2, 101, 1), Err(StoreError::InvalidState(_))));
    let mut fs = store.into_fs();
    fs.simulate_sigkill(None); // Drop unsynced frame.
    let reopened = Store::open(fs).expect("reopen after uncertain");
    assert!(!reopened.exists("receipts", &1u32.to_be_bytes()).expect("exists"));

    // 5. ENOSPC during append + ENOSPC during checkpoint keep prior state intact.
    let mut store2 = Store::open(MemStoreFs::new()).expect("open2");
    init_shop_store(&mut store2);
    store2.fs_mut().enospc_partial_bytes = Some(13);
    assert!(matches!(run_shop_order(&mut store2, 1, 101, 3), Err(StoreError::NoSpace(_))));
    assert!(!store2.exists("receipts", &1u32.to_be_bytes()).expect("exists"));
    assert!(store2.checkpoint().is_ok());
    let _ = run_shop_order(&mut store2, 1, 101, 3).expect("order A");
    store2.fs_mut().fail_next_atomic = true;
    let cp_err = store2.checkpoint();
    assert!(matches!(cp_err, Err(StoreError::NoSpace(_))), "got {cp_err:?}");
    assert_eq!(decode_balance(&store2.get("balance", b"singleton").expect("get").expect("bal")), (7, 0, 4500));

    // 6. Redundant checkpoint is a clean no-op when overlay and WAL are empty.
    let seq1 = store2.checkpoint().expect("cp1");
    let seq2 = store2.checkpoint().expect("cp2");
    assert_eq!(seq1, seq2);

    // 7. Interrupted checkpoint crash after snapshot rename BEFORE WAL truncate skips old WAL frames.
    let mut wal_before = store2.into_fs();
    let old_wal = encode_wal_frame(1, &[WalOp::Put { table: "balance".into(), key: b"singleton".to_vec(), value: encode_balance(99, 0, 0) }]).expect("old");
    wal_before.append("wal.log", &old_wal).expect("append old");
    wal_before.sync("wal.log").expect("sync old");
    let reopened2 = Store::open(wal_before).expect("reopen skip old wal");
    assert_eq!(decode_balance(&reopened2.get("balance", b"singleton").expect("get").expect("bal")), (7, 0, 4500));

    // 8. try_insert_row monotonicity survives reopen.
    let mut s3 = Store::open(MemStoreFs::new()).expect("open3");
    let mut tx = s3.begin_tx();
    assert_eq!(tx.try_insert_row("logs", b"a".to_vec()).expect("r1"), 1);
    assert_eq!(tx.try_insert_row("logs", b"b".to_vec()).expect("r2"), 2);
    tx.commit().expect("c");
    let fs3 = s3.into_fs();
    let mut s3r = Store::open(fs3).expect("reopen3");
    let mut tx2 = s3r.begin_tx();
    assert_eq!(tx2.try_insert_row("logs", b"c".to_vec()).expect("r3"), 3);
    tx2.commit().expect("c2");
}

#[test]
fn embedded_store_schema_evolution_and_json_canon_parity() {
    let v1 = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    let v2 = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField {
                name: "currency".into(),
                ty: FieldType::Text,
                nullable: false,
                default_val: Some(SqlValue::Text("USD".into())),
            },
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    let out = migrate_record(&v1, &v2, &[SqlValue::I64(1), SqlValue::I64(3)]).expect("migrate");
    assert_eq!(out, vec![SqlValue::I64(3), SqlValue::Text("USD".into()), SqlValue::I64(1)]);
    let breaking = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField { name: "qty".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    assert!(matches!(plan_migration(&v1, &breaking), Err(MigrationError::IncompatibleType { .. })));
    let explicit = migrate_record_with(&v1, &breaking, &[SqlValue::I64(1), SqlValue::I64(3)], |r| {
        let SqlValue::I64(i) = r[0] else { unreachable!() };
        vec![SqlValue::Text(i.to_string()), r[1].clone()]
    })
    .expect("explicit");
    assert_eq!(explicit[0], SqlValue::Text("1".into()));

    let c = canonicalize_json(" { \"qty\" : 3 , \"id\": 1, \"sku\" : 101 } ").expect("canon");
    assert_eq!(c, "{\"id\":1,\"qty\":3,\"sku\":101}");
    let u = canonicalize_json("{\"note\":\"a\\\"café\\u0021\"}").expect("utf8 quote");
    assert_eq!(u, "{\"note\":\"a\\\"café!\"}");
    assert!(matches!(canonicalize_json("{\"a\":1,\"\\u0061\":2}"), Err(JsonCanonError::DuplicateKey(_))));
    assert!(matches!(canonicalize_json("{\"a\":01}"), Err(JsonCanonError::InvalidSyntax(_))));
    assert!(matches!(canonicalize_json("{\"a\":1}x"), Err(JsonCanonError::InvalidSyntax(_))));
    let deep = format!("{}{}", "[".repeat(65), "]".repeat(65));
    assert!(matches!(canonicalize_json(&deep), Err(JsonCanonError::DepthExceeded)));

    // Keep map import used check clean for future assertions.
    let _empty: BTreeMap<String, Vec<u8>> = BTreeMap::new();
}
