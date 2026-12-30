//! Independent blind adversarial tests for S06 (`slime-store`).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use slime_store::store::build_snapshot_header;
use slime_store::{
    canonicalize_json, decode_schema, encode_schema, encode_wal_frame, inspect_bytes, inspect_dir,
    migrate_record, migrate_record_with, plan_migration, verify_index_invariants, FieldType,
    IdempotencyOutcome, JsonCanonError, MemStoreFs, MigrationError, OsStoreFs, SchemaField,
    SqlValue, Store, StoreError, StoreFs, StorePool, StructSchema, WalOp,
};
use slime_store::store::encode_snapshot_index;
use slime_store::CommitOutcome;

fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "slime-s06-rev-{tag}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn hash_tag(tag: u8) -> [u8; 32] {
    [tag; 32]
}

fn snapshot_with_entries(seq: u64, rows: &[(String, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    Store::<MemStoreFs>::write_snapshot_file(&mut out, seq, rows.iter().cloned())
        .expect("write snapshot");
    out
}

#[test]
fn t1_u64_max_wal_seq_boundary_no_panic() {
    let snap = snapshot_with_entries(
        u64::MAX - 1,
        &[("kv".into(), b"init".to_vec(), b"v0".to_vec())],
    );
    let mut wal = encode_wal_frame(
        u64::MAX,
        &[WalOp::Put {
            table: "kv".into(),
            key: b"last".to_vec(),
            value: b"vmax".to_vec(),
        }],
    )
    .expect("encode u64::MAX");
    // Append a trailing frame with wrapped seq=0 (must be ignored/truncated).
    wal.extend_from_slice(
        &encode_wal_frame(
            0,
            &[WalOp::Put {
                table: "kv".into(),
                key: b"wrap".to_vec(),
                value: b"bad".to_vec(),
            }],
        )
        .expect("encode wrap"),
    );

    let insp = inspect_bytes(Some(&snap), &wal).expect("inspect");
    assert_eq!(insp.durable_seq, u64::MAX);
    assert_eq!(insp.replayed_frames, 1);

    let mut fs = MemStoreFs::new();
    fs.write_atomic("snapshot.cow", &snap).expect("ok");
    fs.append("wal.log", &wal).expect("ok");
    fs.sync("wal.log").expect("ok");

    let mut store = Store::open(fs).expect("open at u64::MAX must not panic");
    assert_eq!(store.stats().durable_seq, u64::MAX);
    assert_eq!(store.get("kv", b"last").expect("ok"), Some(b"vmax".to_vec()));
    assert_eq!(store.get("kv", b"wrap").expect("ok"), None);

    let mut tx = store.begin_tx();
    tx.put("kv", b"after".to_vec(), b"fail".to_vec());
    assert!(matches!(tx.commit(), Err(StoreError::InvalidState(_))));
}

#[test]
fn t2_row_counter_rollback_and_u64_max_hygiene() {
    let mut fs = MemStoreFs::new();
    let base_snap = snapshot_with_entries(
        1,
        &[("rows".into(), (u64::MAX - 1).to_be_bytes().to_vec(), b"seed".to_vec())],
    );
    fs.write_atomic("snapshot.cow", &base_snap).expect("ok");
    let mut store = Store::open(fs).expect("ok");

    {
        let mut tx = store.begin_tx();
        assert_eq!(tx.try_insert_row("rows", b"rb1".to_vec()).expect("ok"), u64::MAX);
        assert!(matches!(
            tx.try_insert_row("rows", b"overflow".to_vec()),
            Err(StoreError::InvalidState(_))
        ));
        tx.rollback();
    }
    {
        let mut tx = store.begin_tx();
        assert_eq!(tx.try_insert_row("rows", b"drop1".to_vec()).expect("ok"), u64::MAX);
        // dropped without commit
    }
    let mut tx = store.begin_tx();
    let id = tx.try_insert_row("rows", b"ok".to_vec()).expect("ok");
    assert_eq!(id, u64::MAX);
    tx.commit().expect("ok");

    let reopened = Store::open(store.into_fs()).expect("ok");
    assert_eq!(
        reopened.get("rows", &u64::MAX.to_be_bytes()).expect("ok"),
        Some(b"ok".to_vec())
    );
}

#[test]
fn t3_exhaustive_wal_byte_cut_and_os_orphan_tmp_recovery() {
    let mut fs = MemStoreFs::new();
    let mut store = Store::open(fs.clone()).expect("ok");
    let mut tx1 = store.begin_tx();
    tx1.create_index("orders", "bucket").expect("ok");
    tx1.put_indexed("orders", b"k1".to_vec(), b"v1".to_vec(), &[("bucket", b"b1")])
        .expect("ok");
    tx1.commit().expect("ok");
    store.checkpoint().expect("ok");
    fs = store.into_fs();

    let base_wal = fs.read_all("wal.log").expect("ok");
    let base_snap = fs.read_all("snapshot.cow").expect("ok");
    let frame2 = encode_wal_frame(
        2,
        &[
            WalOp::Put {
                table: "orders".into(),
                key: b"k2".to_vec(),
                value: b"v2".to_vec(),
            },
            WalOp::Delete {
                table: "orders".into(),
                key: b"k1".to_vec(),
            },
        ],
    )
    .expect("ok");
    let frame3 = encode_wal_frame(
        3,
        &[WalOp::Put {
            table: "orders".into(),
            key: b"k3".to_vec(),
            value: b"v3".to_vec(),
        }],
    )
    .expect("ok");

    // Cut at every single byte offset of frame2 (followed by complete frame3 only at tail).
    for cut in 0..=frame2.len() {
        let mut wal = base_wal.clone();
        wal.extend_from_slice(&frame2[..cut]);
        let insp = inspect_bytes(Some(&base_snap), &wal).expect("ok");
        let mut cfs = MemStoreFs::new();
        cfs.write_atomic("snapshot.cow", &base_snap).expect("ok");
        if !wal.is_empty() {
            cfs.append("wal.log", &wal).expect("ok");
            cfs.sync("wal.log").expect("ok");
        }
        let s = Store::open(cfs).expect("ok");
        assert_eq!(s.stats().durable_seq, insp.durable_seq);
        if cut < frame2.len() {
            assert_eq!(s.stats().durable_seq, 1, "half frame accepted at cut={cut}");
            assert_eq!(s.get("orders", b"k1").expect("ok"), Some(b"v1".to_vec()));
            assert_eq!(s.get("orders", b"k2").expect("ok"), None);
        } else {
            assert_eq!(s.stats().durable_seq, 2);
            assert_eq!(s.get("orders", b"k1").expect("ok"), None);
            assert_eq!(s.get("orders", b"k2").expect("ok"), Some(b"v2".to_vec()));
        }
    }

    // Valid frame3 after torn frame2 must NOT be replayed.
    let mut gapped = base_wal.clone();
    gapped.extend_from_slice(&frame2[..frame2.len() - 1]);
    gapped.extend_from_slice(&frame3);
    let insp = inspect_bytes(Some(&base_snap), &gapped).expect("ok");
    assert_eq!(insp.durable_seq, 1);
    assert!(insp.discarded_tail_bytes > 0);

    // Real OsStoreFs orphan .tmp cleanup + inspect_dir agreement.
    let dir = tmp_dir("os-orphan");
    {
        let mut os_store = Store::open(OsStoreFs::open(&dir).expect("ok")).expect("ok");
        let mut tx = os_store.begin_tx();
        tx.put("items", b"a".to_vec(), b"1".to_vec());
        tx.commit().expect("ok");
        os_store.checkpoint().expect("ok");
    }
    fs::write(dir.join(".snapshot.cow.999.1.tmp"), b"half").expect("ok");
    let mut wal_bytes = fs::read(dir.join("wal.log")).unwrap_or_default();
    wal_bytes.extend_from_slice(b"SLMFgarbage");
    fs::write(dir.join("wal.log"), &wal_bytes).expect("ok");
    let insp_before = inspect_dir(&dir).expect("ok");
    assert_eq!(insp_before.orphan_tmp_files, vec![".snapshot.cow.999.1.tmp"]);
    assert_eq!(insp_before.discarded_tail_bytes, 11);

    let os_store = Store::open(OsStoreFs::open(&dir).expect("ok")).expect("ok");
    assert_eq!(os_store.get("items", b"a").expect("ok"), Some(b"1".to_vec()));
    let insp_after = inspect_dir(&dir).expect("ok");
    assert!(insp_after.orphan_tmp_files.is_empty());
    assert_eq!(insp_after.discarded_tail_bytes, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t4_t5_dirty_wal_fail_closed_and_recovery() {
    // T4: checkpoint succeeds atomically, then WAL truncate fails -> wal_dirty fail-closed.
    let mut store = Store::open(MemStoreFs::new()).expect("ok");
    let mut tx = store.begin_tx();
    tx.put("kv", b"k".to_vec(), b"v".to_vec());
    tx.commit().expect("ok");
    store.fs_mut().fail_next_truncate = true;
    assert!(store.checkpoint().is_err());
    assert_eq!(store.get("kv", b"k").expect("ok"), Some(b"v".to_vec()));
    let mut tx2 = store.begin_tx();
    tx2.put("kv", b"k2".to_vec(), b"v2".to_vec());
    assert!(matches!(tx2.commit(), Err(StoreError::InvalidState(_))));
    assert!(matches!(store.checkpoint(), Err(StoreError::InvalidState(_))));
    let reopened = Store::open(store.into_fs()).expect("ok");
    assert_eq!(reopened.get("kv", b"k").expect("ok"), Some(b"v".to_vec()));
    assert_eq!(reopened.get("kv", b"k2").expect("ok"), None);

    // T5: ENOSPC partial append + failed rollback truncate -> fail-closed, clean reopen.
    let mut store = Store::open(MemStoreFs::new()).expect("ok");
    let mut tx = store.begin_tx();
    tx.put("kv", b"keep".to_vec(), b"ok".to_vec());
    tx.commit().expect("ok");
    store.fs_mut().enospc_partial_bytes = Some(7);
    store.fs_mut().fail_next_truncate = true;
    let mut bad = store.begin_tx();
    bad.put("kv", b"lost".to_vec(), b"nope".to_vec());
    assert!(bad.commit().is_err());
    let mut blocked = store.begin_tx();
    blocked.put("kv", b"blocked".to_vec(), b"no".to_vec());
    assert!(matches!(blocked.commit(), Err(StoreError::InvalidState(_))));
    let mut fs = store.into_fs();
    fs.simulate_sigkill(None);
    let reopened = Store::open(fs).expect("ok");
    assert_eq!(reopened.get("kv", b"keep").expect("ok"), Some(b"ok".to_vec()));
    assert_eq!(reopened.get("kv", b"lost").expect("ok"), None);
}

#[test]
fn t6_snapshot_tampering_rejected_consistently() {
    let valid = snapshot_with_entries(3, &[("t".into(), b"k".to_vec(), b"hello".to_vec())]);
    // 1. Bad magic
    let mut bad_magic = valid.clone();
    bad_magic[0] ^= 0xff;
    assert!(matches!(inspect_bytes(Some(&bad_magic), &[]), Err(StoreError::Corrupt(_))));
    // 2. Header CRC mismatch
    let mut bad_hcrc = valid.clone();
    bad_hcrc[8] ^= 0x01;
    assert!(matches!(inspect_bytes(Some(&bad_hcrc), &[]), Err(StoreError::Corrupt(_))));
    // 3. Entry payload CRC mismatch
    let mut bad_val = valid.clone();
    bad_val[32] ^= 0x55;
    assert!(matches!(inspect_bytes(Some(&bad_val), &[]), Err(StoreError::Corrupt(_))));
    // 4. Duplicate index key with valid CRCs
    let mut dup_idx = encode_snapshot_index(&[
        ("t".into(), b"k".to_vec(), 32, 5, slime_store::crc32c(b"hello")),
        ("t".into(), b"k".to_vec(), 32, 5, slime_store::crc32c(b"hello")),
    ])
    .expect("ok");
    dup_idx.extend_from_slice(&slime_store::crc32c(&dup_idx).to_le_bytes());
    let mut dup_snap = build_snapshot_header(1, 37, dup_idx.len() as u32).to_vec();
    dup_snap.extend_from_slice(b"hello");
    dup_snap.extend_from_slice(&dup_idx);
    assert!(matches!(inspect_bytes(Some(&dup_snap), &[]), Err(StoreError::Corrupt(_))));
    let mut dfs = MemStoreFs::new();
    dfs.write_atomic("snapshot.cow", &dup_snap).expect("ok");
    assert!(matches!(Store::open(dfs), Err(StoreError::Corrupt(_))));
}

#[test]
fn t7_migration_and_json_canon_edge_cases() {
    let old = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "note".into(), ty: FieldType::Text, nullable: true, default_val: None },
        ],
    };
    let roundtrip = decode_schema(&encode_schema(&old).expect("ok")).expect("ok");
    assert_eq!(roundtrip, old);
    assert!(decode_schema(b"SLMSCH01bad").is_none());

    // Additive defaulted + reorder + drop succeeds.
    let good_new = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField {
                name: "tier".into(),
                ty: FieldType::Text,
                nullable: false,
                default_val: Some(SqlValue::Text("std".into())),
            },
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    let migrated = migrate_record(&old, &good_new, &[SqlValue::I64(7), SqlValue::Null]).expect("ok");
    assert_eq!(migrated, vec![SqlValue::Text("std".into()), SqlValue::I64(7)]);

    // Narrowing nullable -> non-nullable rejected.
    let narrow = StructSchema {
        name: "order".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "note".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    assert!(matches!(plan_migration(&old, &narrow), Err(MigrationError::IncompatibleType { .. })));
    assert!(matches!(
        migrate_record_with(&old, &narrow, &[SqlValue::I64(1), SqlValue::Null], |_| vec![SqlValue::I64(1), SqlValue::Null]),
        Err(MigrationError::IncompatibleType { .. })
    ));

    // Escaped duplicate key, unpaired surrogate, depth 64 vs 65, UTF-8 key sort.
    assert!(matches!(
        canonicalize_json("{\"a\":1,\"\\u0061\":2}"),
        Err(JsonCanonError::DuplicateKey(_))
    ));
    assert!(matches!(
        canonicalize_json("\"\\uD800\""),
        Err(JsonCanonError::InvalidSyntax(_))
    ));
    let d64 = format!("{}{}", "[".repeat(64), "]".repeat(64));
    assert_eq!(canonicalize_json(&d64).expect("ok"), d64);
    let d65 = format!("{}{}", "[".repeat(65), "]".repeat(65));
    assert!(matches!(canonicalize_json(&d65), Err(JsonCanonError::DepthExceeded)));
    assert_eq!(
        canonicalize_json("{\"é\":1,\"z\":2,\"\u{1f600}\":3}").expect("ok"),
        "{\"z\":2,\"é\":1,\"😀\":3}"
    );
}

#[test]
fn t8a_drop_index_same_tx_no_orphan_entries() {
    // Secondary index lifecycle within ONE transaction: create -> put_indexed -> drop_index!
    let mut store = Store::open(MemStoreFs::new()).expect("ok");
    {
        let mut tx = store.begin_tx();
        tx.create_index("orders", "sku").expect("ok");
        tx.put_indexed("orders", b"o1".to_vec(), b"v1".to_vec(), &[("sku", b"101")])
            .expect("ok");
        tx.drop_index("orders", "sku").expect("ok");
        tx.commit().expect("ok");
    }
    store.verify_indexes().expect(
        "create_index + put_indexed + drop_index in the same tx must leave zero orphan index entries",
    );
}

#[test]
fn t8b_apply_migration_omitted_index_no_stale_entries() {
    // apply_migration with index_keys omitting an existing index must not leave stale index entries.
    let mut mstore = Store::open(MemStoreFs::new()).expect("ok");
    let v1 = StructSchema {
        name: "items".into(),
        fields: vec![SchemaField {
            name: "sku".into(),
            ty: FieldType::Text,
            nullable: false,
            default_val: None,
        }],
    };
    {
        let mut tx = mstore.begin_tx();
        tx.set_table_schema(&v1).expect("ok");
        tx.create_index("items", "sku").expect("ok");
        tx.put_indexed("items", b"i1".to_vec(), b"old".to_vec(), &[("sku", b"A")])
            .expect("ok");
        tx.commit().expect("ok");
    }
    let v2 = StructSchema {
        name: "items".into(),
        fields: vec![
            SchemaField { name: "sku".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField {
                name: "tag".into(),
                ty: FieldType::Text,
                nullable: false,
                default_val: Some(SqlValue::Text("new".into())),
            },
        ],
    };
    mstore
        .apply_migration(
            "items",
            &v2,
            2,
            |_old, _new, _val| Ok(b"migrated".to_vec()),
            |_pk, _val| vec![],
        )
        .expect("ok");
    mstore.verify_indexes().expect(
        "apply_migration must not leave stale secondary index entries when index_keys omits an index",
    );
    assert!(
        mstore.lookup_index("items", "sku", b"A").expect("ok").is_empty(),
        "stale index key survived migration"
    );
}

#[test]
fn t8c_idempotency_cancel_cuts_and_index_model() {
    // Idempotent commit replay/conflict + cancel oracle + crash-cut replay.
    let mut fs = MemStoreFs::new();
    fs.record_cuts = true;
    let mut s = Store::open(fs).expect("ok");
    let cancel_yes = AtomicBool::new(true);
    let cancel_no = AtomicBool::new(false);
    {
        let mut tx = s.begin_tx();
        tx.put("acct", b"u1".to_vec(), b"100".to_vec());
        assert_eq!(tx.commit_with_cancel(&cancel_yes).expect("ok"), CommitOutcome::RolledBack);
    }
    let mut tx_ok = s.begin_tx();
    tx_ok.put("acct", b"u1".to_vec(), b"100".to_vec());
    let first = tx_ok
        .commit_idempotent(b"req-1", hash_tag(1), b"{\"ok\":1}".to_vec(), Some(&cancel_no))
        .expect("ok");
    let seq1 = match first {
        IdempotencyOutcome::Created { wal_seq, response } => {
            assert_eq!(response, b"{\"ok\":1}");
            wal_seq
        }
        other => panic!("expected Created, got {other:?}"),
    };
    // Retry with same key+hash must replay exact receipt and discard staged write.
    let mut tx_dup = s.begin_tx();
    tx_dup.put("acct", b"u1".to_vec(), b"999".to_vec());
    assert_eq!(
        tx_dup
            .commit_idempotent(b"req-1", hash_tag(1), b"{\"ok\":999}".to_vec(), None)
            .expect("ok"),
        IdempotencyOutcome::Replayed {
            wal_seq: seq1,
            response: b"{\"ok\":1}".to_vec(),
        }
    );
    assert_eq!(s.get("acct", b"u1").expect("ok"), Some(b"100".to_vec()));
    // Conflict with different hash discards staged write.
    let mut tx_cf = s.begin_tx();
    tx_cf.put("acct", b"u1".to_vec(), b"888".to_vec());
    assert_eq!(
        tx_cf
            .commit_idempotent(b"req-1", hash_tag(2), b"{\"ok\":888}".to_vec(), None)
            .expect("ok"),
        IdempotencyOutcome::Conflict
    );
    assert_eq!(s.get("acct", b"u1").expect("ok"), Some(b"100".to_vec()));
    s.checkpoint().expect("ok");

    // Check every captured power cut recovers cleanly with valid index invariants.
    let mut fs = s.into_fs();
    let cuts = fs.take_cut_states();
    assert!(!cuts.is_empty());
    for mut cut in cuts {
        cut.cleanup_orphan_temps();
        let raw_snap = cut.read_all("snapshot.cow").expect("ok");
        let raw_wal = cut.read_all("wal.log").expect("ok");
        let insp = inspect_bytes(if raw_snap.is_empty() { None } else { Some(&raw_snap) }, &raw_wal).expect("ok");
        verify_index_invariants(&insp).expect("ok");
        let rs = Store::open(cut).expect("ok");
        rs.verify_indexes().expect("ok");
        assert_eq!(rs.stats().durable_seq, insp.durable_seq);
    }

    // Verify model-based invariant: index keys survive multiple checkpoints + deletes.
    let mut s = Store::open(MemStoreFs::new()).expect("ok");
    let mut model: BTreeMap<Vec<u8>, (Vec<u8>, Vec<u8>)> = BTreeMap::new();
    for step in 0u64..200 {
        let pk = (step % 17).to_be_bytes().to_vec();
        let bucket = format!("b{}", (step * 7) % 5).into_bytes();
        let val = format!("v{step}").into_bytes();
        let mut tx = s.begin_tx();
        if step == 0 {
            tx.create_index("t", "b").expect("ok");
        }
        if step % 4 == 3 {
            tx.delete_indexed("t", pk.clone(), &["b"]).expect("ok");
            model.remove(&pk);
        } else {
            tx.put_indexed("t", pk.clone(), val.clone(), &[("b", &bucket)])
                .expect("ok");
            model.insert(pk, (bucket, val));
        }
        tx.commit().expect("ok");
        if step % 13 == 0 {
            s.checkpoint().expect("ok");
        }
    }
    s.verify_indexes().expect("ok");
    for b in 0..5 {
        let bk = format!("b{b}").into_bytes();
        let mut expected: Vec<Vec<u8>> = model
            .iter()
            .filter_map(|(pk, (mb, _))| (mb == &bk).then_some(pk.clone()))
            .collect();
        expected.sort();
        assert_eq!(s.lookup_index("t", "b", &bk).expect("ok"), expected);
    }
}

#[test]
fn t8d_store_pool_duration_max_and_saturation() {
    // StorePool Duration::MAX must not panic on Instant::now() + timeout!
    let pool = StorePool::new(Store::open(MemStoreFs::new()).expect("ok"), 1);
    let lease = pool.acquire_timeout(Duration::MAX).expect("Duration::MAX must not panic");
    drop(lease);

    // StorePool concurrent waiter saturation + timeout + RAII return.
    let pool = Arc::new(StorePool::new(Store::open(MemStoreFs::new()).expect("ok"), 1));
    let held = pool.try_acquire().expect("ok");
    assert!(matches!(pool.try_acquire(), Err(StoreError::Overloaded(_))));
    let barrier = Arc::new(Barrier::new(2));
    let p1 = Arc::clone(&pool);
    let b1 = Arc::clone(&barrier);
    let h1 = thread::spawn(move || {
        b1.wait();
        p1.acquire_timeout(Duration::from_millis(80)).map(|_| ())
    });
    barrier.wait();
    thread::sleep(Duration::from_millis(15));
    assert!(matches!(
        pool.acquire_timeout(Duration::from_millis(10)),
        Err(StoreError::Overloaded(_))
    ));
    assert!(matches!(h1.join().expect("ok"), Err(StoreError::Timeout(_))));
    assert_eq!(pool.stats(), (false, 0));
    drop(held);
    assert_eq!(pool.stats(), (true, 0));
}
