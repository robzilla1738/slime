//! S06 Raised Bar + durability contract qualification:
//! - Executes **1,000,000 real simulated power cuts** across WAL appends (pre-write, torn byte prefixes,
//!   unsynced full frames), `fsync`, CoW snapshot checkpoints (partial temp, synced temp, pre-dirsync
//!   rename, durable rename), WAL truncates, secondary index updates, atomic idempotent commits,
//!   cancellation-before-commit, and atomic schema migrations.
//! - After EVERY single simulated power cut, reopens via `Store::open` AND independently parses raw
//!   bytes with `inspect_bytes` + `verify_index_invariants`:
//!     * ZERO accepted writes lost
//!     * ZERO half writes / torn multi-key transactions / dangling secondary indexes
//! - Also tests `StorePool` overload (`Overloaded`) and timeout (`Timeout`) enforcement, plus
//!   `apply_migration` breaking-change rejection and atomic v1 -> v2 -> v3 evolution.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use slime_store::{
    inspect_bytes, verify_index_invariants, CommitOutcome, FieldType, IdempotencyOutcome,
    MemStoreFs, SchemaField, SqlValue, Store, StoreError, StoreFs, StorePool, StructSchema,
};

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

fn hash32(seed: u64) -> [u8; 32] {
    let mut h = [0u8; 32];
    let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for chunk in h.chunks_exact_mut(8) {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        chunk.copy_from_slice(&s.to_le_bytes());
    }
    h
}

fn verify_cut_image(
    mut cut: MemStoreFs,
    valid_snapshots: &[BTreeMap<Vec<u8>, Vec<u8>>],
    valid_seqs: &[u64],
    label: &str,
) {
    let _orphans = cut.cleanup_orphan_temps();
    let snap = if cut.exists("snapshot.cow") {
        let len = cut.file_len("snapshot.cow").expect("snap len") as usize;
        Some(cut.read_range("snapshot.cow", 0, len).expect("read snap"))
    } else {
        None
    };
    let wal = cut.read_all("wal.log").expect("read wal");
    let insp = inspect_bytes(snap.as_deref(), &wal).expect("independent inspect_bytes");
    verify_index_invariants(&insp).expect("independent index invariants");

    let reopened = Store::open(cut).expect("Store::open recovery");
    assert_eq!(reopened.stats().durable_seq, insp.durable_seq, "{label}: seq mismatch vs inspector");
    reopened.verify_indexes().expect("Store::verify_indexes");

    // Extract live `orders` rows from inspector and verify exact match with EITHER the previous
    // committed state OR the in-flight target committed state (never a half-write!).
    let mut orders: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for ((t, k), v) in &insp.entries {
        if t == "orders" {
            orders.insert(k.clone(), v.clone());
        }
    }
    let matched = valid_snapshots.contains(&orders);
    assert!(
        matched,
        "{label}: HALF-WRITE or LOST-WRITE detected! seq={} orders={orders:?}",
        insp.durable_seq
    );
    assert!(
        valid_seqs.contains(&insp.durable_seq),
        "{label}: unexpected durable_seq {} (allowed {valid_seqs:?})",
        insp.durable_seq
    );
    // Double-check secondary index lookup matches primary rows.
    if let Some(status_b) = orders.get(b"k0".as_slice()) {
        let hits = reopened.lookup_index("orders", "by_status", status_b).expect("lookup");
        assert!(hits.contains(&b"k0".to_vec()), "{label}: index missing k0");
    }
}

#[test]
fn one_million_simulated_power_cuts_zero_lost_or_half_writes() {
    let start = Instant::now();
    let mut rng = Rng(0x5060_2026_1230_0001);
    let mut fs = MemStoreFs::new();
    fs.record_cuts = true;
    let mut store = Store::open(fs).expect("init");
    let mut oracle: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    // Register secondary index + initial schema atomically.
    let mut seq = {
        let mut tx = store.begin_tx();
        tx.create_index("orders", "by_status").expect("create idx");
        tx.set_schema_version(1);
        tx.commit().expect("init commit")
    };
    let _ = store.fs_mut().take_cut_states();

    let mut total_power_cuts = 0usize;
    let mut total_checkpoints = 0usize;
    let mut total_replays = 0usize;
    let mut total_cancels = 0usize;
    let mut total_enospc = 0usize;
    let target_cuts = 1_000_000usize;
    let mut op_idx = 0u64;

    // Track exact idempotent keys so lost-reply retries stay deterministic,
    // and bound the rolling idempotency table to 32 keys so each of the
    // 1,000,000 full snapshot/WAL power-cut recoveries stays O(1).
    let mut seen_idem: Vec<(Vec<u8>, [u8; 32], Vec<u8>)> = Vec::new();
    let mut key_seq: BTreeMap<Vec<u8>, ([u8; 32], Vec<u8>)> = BTreeMap::new();

    while total_power_cuts < target_cuts {
        op_idx += 1;
        let prev_oracle = oracle.clone();
        let action = rng.next_usize(10);

        match action {
            0..=5 => {
                // Multi-key atomic indexed write (row + status index + idempotency receipt in one frame).
                let k_idx = rng.next_usize(4);
                let pk = format!("k{k_idx}").into_bytes();
                let status = if (rng.next_u64() & 1) == 0 {
                    b"paid".to_vec()
                } else {
                    b"open".to_vec()
                };
                // Rotate out old idempotency receipt when reusing one of the 32 rolling key slots.
                let slot_key = format!("req-{}", op_idx % 32).into_bytes();
                if key_seq.contains_key(&slot_key) {
                    let mut ptx = store.begin_tx();
                    ptx.delete("__slime_idempotency__", slot_key.clone());
                    if let Ok(pseq) = ptx.commit() {
                        seq = pseq;
                        key_seq.remove(&slot_key);
                        seen_idem.retain(|(k, _, _)| k != &slot_key);
                        let _ = store.fs_mut().take_cut_states();
                    }
                }
                let prev_seq = seq;
                let idem_key = slot_key;
                let phash = hash32(op_idx);
                let resp = format!("{{\"op\":{op_idx}}}").into_bytes();
                let inject_enospc = action == 5 && (rng.next_u64() & 3) == 0;
                if inject_enospc {
                    store.fs_mut().enospc_partial_bytes = Some(1 + rng.next_usize(20));
                }
                let mut tx = store.begin_tx();
                let is_del = (rng.next_u64() & 7) == 0;
                if is_del {
                    tx.delete_indexed("orders", pk.clone(), &["by_status"]).expect("del idx");
                } else {
                    tx.put_indexed("orders", pk.clone(), status.clone(), &[("by_status", &status)])
                        .expect("put idx");
                }
                let res = tx.commit_idempotent(&idem_key, phash, resp.clone(), None);
                let cuts = store.fs_mut().take_cut_states();
                let mut allowed_snaps = vec![prev_oracle.clone()];
                let mut allowed_seqs = vec![prev_seq];
                match res {
                    Ok(IdempotencyOutcome::Created { wal_seq, response }) => {
                        assert_eq!(response, resp);
                        if is_del {
                            oracle.remove(&pk);
                        } else {
                            oracle.insert(pk, status);
                        }
                        seq = wal_seq;
                        allowed_snaps.push(oracle.clone());
                        allowed_seqs.push(seq);
                        key_seq.insert(idem_key.clone(), (phash, resp.clone()));
                        seen_idem.push((idem_key, phash, resp));
                    }
                    Ok(other) => panic!("unexpected idem outcome: {other:?}"),
                    Err(StoreError::NoSpace(_)) => {
                        total_enospc += 1;
                    }
                    Err(e) => panic!("unexpected commit error: {e:?}"),
                }
                for cut in cuts {
                    total_power_cuts += 1;
                    verify_cut_image(cut, &allowed_snaps, &allowed_seqs, "tx_idem");
                    if total_power_cuts >= target_cuts {
                        break;
                    }
                }
            }
            6 => {
                // Retry an earlier committed idempotency key (must replay exact receipt with 0 mutations).
                if let Some((ik, ih, ir)) = seen_idem.get(rng.next_usize(seen_idem.len().max(1))).cloned() {
                    let mut tx = store.begin_tx();
                    tx.put_indexed("orders", b"k0".to_vec(), b"ghost".to_vec(), &[("by_status", b"ghost")])
                        .expect("staged");
                    let out = tx.commit_idempotent(&ik, ih, b"new".to_vec(), None).expect("replay");
                    assert!(matches!(out, IdempotencyOutcome::Replayed { ref response, .. } if response == &ir));
                    total_replays += 1;
                    // Conflict check on same key with wrong payload hash.
                    let tx2 = store.begin_tx();
                    let conflict = tx2.commit_idempotent(&ik, hash32(op_idx + 9999), b"x".to_vec(), None).expect("conflict");
                    assert_eq!(conflict, IdempotencyOutcome::Conflict);
                    assert!(store.fs_mut().take_cut_states().is_empty(), "replay/conflict must write zero WAL bytes");
                }
            }
            7 => {
                // Pre-commit cancellation MUST leave zero durable bytes and roll back completely.
                let cancelled = AtomicBool::new(true);
                let mut tx = store.begin_tx();
                tx.put_indexed("orders", b"k0".to_vec(), b"cancelled".to_vec(), &[("by_status", b"cancelled")])
                    .expect("stage");
                let out = tx.commit_with_cancel(&cancelled).expect("cancel");
                assert_eq!(out, CommitOutcome::RolledBack);
                assert!(store.fs_mut().take_cut_states().is_empty());
                total_cancels += 1;
            }
            _ => {
                // CoW checkpoint (occasionally failing with ENOSPC mid-checkpoint):
                // captures partial .tmp, synced .tmp, pre-dirsync rename, post-dirsync, and WAL truncate cuts.
                if (rng.next_u64() & 7) == 0 {
                    store.fs_mut().fail_next_atomic = true;
                }
                let cp = store.checkpoint();
                let cuts = store.fs_mut().take_cut_states();
                if cp.is_ok() {
                    total_checkpoints += 1;
                } else {
                    total_enospc += 1;
                }
                for cut in cuts {
                    total_power_cuts += 1;
                    verify_cut_image(cut, &[oracle.clone()], &[seq], "checkpoint");
                    if total_power_cuts >= target_cuts {
                        break;
                    }
                }
            }
        }
    }

    // Final cold reopen check against oracle + independent inspector.
    let mut final_fs = store.into_fs();
    final_fs.record_cuts = false;
    final_fs.simulate_sigkill(Some(7));
    let _ = final_fs.cleanup_orphan_temps();
    let recovered = Store::open(final_fs).expect("final open");
    recovered.verify_indexes().expect("final verify_indexes");
    for (pk, expected_val) in &oracle {
        assert_eq!(recovered.get("orders", pk).expect("get").as_ref(), Some(expected_val));
    }
    eprintln!(
        "S06 {total_power_cuts} simulated power cuts PASS in {:.3}s (checkpoints={total_checkpoints}, replays={total_replays}, cancels={total_cancels}, enospc={total_enospc})",
        start.elapsed().as_secs_f64()
    );
}

#[test]
fn atomic_schema_migration_indexes_and_bounded_store_pool() {
    let mut fs = MemStoreFs::new();
    fs.record_cuts = true;
    let mut store = Store::open(fs).expect("open");

    let v1 = StructSchema {
        name: "items".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "status".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    let v2 = StructSchema {
        name: "items".into(),
        fields: vec![
            SchemaField { name: "status".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField {
                name: "tier".into(),
                ty: FieldType::Text,
                nullable: false,
                default_val: Some(SqlValue::Text("std".into())),
            },
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    let breaking = StructSchema {
        name: "items".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField { name: "status".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };

    {
        let mut tx = store.begin_tx();
        tx.set_table_schema(&v1).expect("schema v1");
        tx.set_schema_version(1);
        tx.create_index("items", "by_status").expect("idx");
        tx.put_indexed("items", b"1".to_vec(), b"1|open".to_vec(), &[("by_status", b"open")]).expect("put 1");
        tx.put_indexed("items", b"2".to_vec(), b"2|paid".to_vec(), &[("by_status", b"paid")]).expect("put 2");
        tx.commit().expect("seed");
    }
    let _ = store.fs_mut().take_cut_states();

    // Breaking migration MUST fail closed without mutating schema version or rows.
    let err = store
        .apply_migration(
            "items",
            &breaking,
            2,
            |_old, _new, raw| Ok(raw.to_vec()),
            |_pk, _v| vec![],
        )
        .expect_err("breaking schema must be rejected");
    assert!(matches!(err, StoreError::SchemaMismatch(_)));
    assert_eq!(store.schema_version().expect("ver"), 1);

    // Non-destructive v1 -> v2 migration rewrites rows, updates index & schema atomically in ONE frame.
    let pre_seq = store.stats().durable_seq;
    let mig_seq = store
        .apply_migration(
            "items",
            &v2,
            2,
            |_old, _new, raw| {
                let s = std::str::from_utf8(raw).expect("utf8");
                let (id, st) = s.split_once('|').expect("sep");
                Ok(format!("{st}|std|{id}").into_bytes())
            },
            |_pk, new_val| {
                let s = std::str::from_utf8(new_val).expect("utf8");
                let st = s.split('|').next().expect("status");
                vec![("by_status".into(), st.as_bytes().to_vec())]
            },
        )
        .expect("migrate v2");
    assert_eq!(mig_seq, pre_seq + 1, "migration must commit in a single atomic WAL frame");
    // Every power cut during migration sees either v1 or v2, never a mixed schema!
    for cut in store.fs_mut().take_cut_states() {
        let reopened = Store::open(cut).expect("recover migration cut");
        reopened.verify_indexes().expect("index invariant");
        let ver = reopened.schema_version().expect("ver");
        assert!(ver == 1 || ver == 2);
        let row1 = String::from_utf8(reopened.get("items", b"1").expect("get").expect("row1")).expect("utf8");
        if ver == 1 {
            assert_eq!(row1, "1|open");
        } else {
            assert_eq!(row1, "open|std|1");
        }
    }
    assert_eq!(store.table_schema("items").expect("schema"), Some(v2.clone()));
    assert_eq!(
        store.lookup_index("items", "by_status", b"paid").expect("idx paid"),
        vec![b"2".to_vec()]
    );

    // Bounded StorePool: immediate try_acquire overload, waiter-cap overload, timeout, and RAII release.
    let pool = Arc::new(StorePool::new(store, 1));
    let lease = pool.try_acquire().expect("first lease");
    assert!(matches!(pool.try_acquire(), Err(StoreError::Overloaded(_))));
    assert!(matches!(
        pool.acquire_timeout(Duration::from_millis(20)),
        Err(StoreError::Timeout(_))
    ));
    let b = Arc::new(Barrier::new(2));
    let pool_w = Arc::clone(&pool);
    let b_w = Arc::clone(&b);
    let waiter = thread::spawn(move || {
        b_w.wait();
        let mut lease2 = pool_w
            .acquire_timeout(Duration::from_secs(2))
            .expect("waiter acquires after release");
        assert_eq!(lease2.schema_version().expect("ver via lease"), 2);
        let mut tx = lease2.begin_tx();
        tx.delete_indexed("items", b"1".to_vec(), &["by_status"]).expect("del idx");
        tx.commit().expect("commit del");
        assert!(lease2.lookup_index("items", "by_status", b"open").expect("empty").is_empty());
        lease2.verify_indexes().expect("final idx check");
    });
    b.wait();
    thread::sleep(Duration::from_millis(20));
    // Waiter slot (max_waiters=1) is now full -> second concurrent caller gets Overloaded immediately.
    assert!(matches!(
        pool.acquire_timeout(Duration::from_millis(50)),
        Err(StoreError::Overloaded(_))
    ));
    drop(lease);
    waiter.join().expect("join waiter");

    // Round 1 review regressions:
    // 1. drop_index in same tx as create_index + put_indexed leaves no orphan index entries.
    let mut store = pool.try_acquire().expect("reacquire after waiter");
    {
        let mut tx = store.begin_tx();
        tx.create_index("orders", "sku").expect("create idx");
        tx.put_indexed("orders", b"o1".to_vec(), b"v1".to_vec(), &[("sku", b"101")])
            .expect("put_indexed");
        tx.drop_index("orders", "sku").expect("drop_index same tx");
        tx.commit().expect("commit drop_index");
    }
    store.verify_indexes().expect("no orphan entries after same-tx drop_index");

    // 2. apply_migration omitting a registered index cleans up stale forward/reverse entries.
    {
        let mut tx = store.begin_tx();
        tx.create_index("items", "by_tag").expect("create by_tag");
        tx.put_indexed(
            "items",
            b"2".to_vec(),
            b"paid|std|2".to_vec(),
            &[("by_status", b"paid"), ("by_tag", b"A")],
        )
        .expect("put_indexed by_tag");
        tx.commit().expect("commit by_tag");
    }
    store
        .apply_migration(
            "items",
            &v2,
            3,
            |_old, _new, raw| Ok(raw.to_vec()),
            |_pk, _val| vec![],
        )
        .expect("migrate v3 omitting indexes");
    assert!(store.lookup_index("items", "by_tag", b"A").expect("lookup by_tag").is_empty());
    assert!(store.lookup_index("items", "by_status", b"paid").expect("lookup by_status").is_empty());
    store.verify_indexes().expect("verify indexes after omitting migration");

    // 3. StorePool::acquire_timeout(Duration::MAX) waits cleanly without Instant overflow.
    let pool_max = Arc::clone(&pool);
    let b2 = Arc::new(Barrier::new(2));
    let b2_w = Arc::clone(&b2);
    let max_waiter = thread::spawn(move || {
        b2_w.wait();
        let l = pool_max.acquire_timeout(Duration::MAX).expect("acquire with Duration::MAX");
        assert_eq!(l.schema_version().expect("ver"), 3);
    });
    b2.wait();
    thread::sleep(Duration::from_millis(20));
    drop(store);
    max_waiter.join().expect("join max waiter");
}
