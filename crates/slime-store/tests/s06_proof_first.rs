//! S06 proof-first regression tests for `crates/slime-store`.
//!
//! Run before fixes to prove:
//! 1. `Tx::try_insert_row` leaks `Store::row_counters` on rollback/drop.
//! 2. `Store::open` overflows `durable_seq + 1` when `snapshot.cow` has `checkpoint_seq == u64::MAX`
//!    and a trailing valid WAL frame is present (whereas `inspect_bytes` uses `checked_add`).

use slime_store::store::{build_snapshot_header, encode_snapshot_index};
use slime_store::{crc32c, encode_wal_frame, inspect_bytes, MemStoreFs, Store, StoreFs, WalOp};

#[test]
fn control_committed_row_id_persists_across_reopen() {
    let mut store = Store::open(MemStoreFs::new()).expect("open");
    let mut tx = store.begin_tx();
    let id1 = tx.try_insert_row("logs", b"first".to_vec()).expect("row 1");
    assert_eq!(id1, 1);
    tx.commit().expect("commit 1");

    let reopened = Store::open(store.into_fs()).expect("reopen");
    let mut reopened = reopened;
    let mut tx2 = reopened.begin_tx();
    let id2 = tx2.try_insert_row("logs", b"second".to_vec()).expect("row 2");
    assert_eq!(id2, 2);
    tx2.commit().expect("commit 2");
    assert_eq!(
        reopened.get("logs", &1u64.to_be_bytes()).expect("get 1"),
        Some(b"first".to_vec())
    );
    assert_eq!(
        reopened.get("logs", &2u64.to_be_bytes()).expect("get 2"),
        Some(b"second".to_vec())
    );
}

#[test]
fn proof_rolled_back_try_insert_row_does_not_leak_row_counter() {
    let mut store = Store::open(MemStoreFs::new()).expect("open");

    // Stage row insert and roll back without committing.
    {
        let mut tx = store.begin_tx();
        let staged_id = tx.try_insert_row("logs", b"rolled-back".to_vec()).expect("staged");
        assert_eq!(staged_id, 1);
        tx.rollback();
    }

    // Next transaction must assign row ID 1, matching a cold reopen.
    let mut tx2 = store.begin_tx();
    let committed_id = tx2.try_insert_row("logs", b"committed".to_vec()).expect("committed");
    assert_eq!(
        committed_id, 1,
        "rolled-back try_insert_row leaked row counter (expected 1, got {committed_id})"
    );
    tx2.commit().expect("commit");
}

#[test]
fn proof_store_open_handles_u64_max_checkpoint_seq_without_panic() {
    let val = b"sentinel".to_vec();
    let vcrc = crc32c(&val);
    let rows = vec![("kv".to_owned(), b"k".to_vec(), 32u64, val.len() as u32, vcrc)];
    let mut idx = encode_snapshot_index(&rows).expect("idx");
    let icrc = crc32c(&idx);
    idx.extend_from_slice(&icrc.to_le_bytes());
    let hdr = build_snapshot_header(u64::MAX, (32 + val.len()) as u64, idx.len() as u32);
    let mut snap = Vec::new();
    snap.extend_from_slice(&hdr);
    snap.extend_from_slice(&val);
    snap.extend_from_slice(&idx);

    let wal = encode_wal_frame(
        0,
        &[WalOp::Put {
            table: "kv".into(),
            key: b"bad".to_vec(),
            value: b"wrap".to_vec(),
        }],
    )
    .expect("wal");

    // Wait: a frame with seq == 0 has seq <= checkpoint_seq (skipped). Instead append a frame
    // after a checkpoint_seq of u64::MAX - 1: first valid seq is u64::MAX, then second frame is 0
    // OR duplicate u64::MAX? Actually durable_seq becomes u64::MAX on frame 1, and frame 2 has seq > checkpoint_seq?
    // No, u64::MAX is max u64, so durable_seq == u64::MAX when checkpoint_seq == u64::MAX - 1 and frame 1 has seq == u64::MAX.
    let hdr2 = build_snapshot_header(u64::MAX - 1, (32 + val.len()) as u64, idx.len() as u32);
    let mut snap2 = Vec::new();
    snap2.extend_from_slice(&hdr2);
    snap2.extend_from_slice(&val);
    snap2.extend_from_slice(&idx);

    let f_max = encode_wal_frame(
        u64::MAX,
        &[WalOp::Put {
            table: "kv".into(),
            key: b"m".to_vec(),
            value: b"max".to_vec(),
        }],
    )
    .expect("f_max");
    let f_next = encode_wal_frame(
        u64::MAX,
        &[WalOp::Put {
            table: "kv".into(),
            key: b"m2".to_vec(),
            value: b"dup".to_vec(),
        }],
    )
    .expect("f_next");
    // Wait: f_next has seq == u64::MAX which is > checkpoint_seq (u64::MAX - 1) and enters `if seq != durable_seq + 1`!
    let mut wal2 = Vec::new();
    wal2.extend_from_slice(&f_max);
    wal2.extend_from_slice(&f_next);

    let insp = inspect_bytes(Some(&snap2), &wal2).expect("inspector handles u64::MAX");
    assert_eq!(insp.durable_seq, u64::MAX);
    assert_eq!(insp.discarded_tail_bytes, f_next.len());

    let mut fs = MemStoreFs::new();
    fs.write_atomic("snapshot.cow", &snap2).expect("write snap");
    fs.append("wal.log", &wal2).expect("append wal");
    fs.sync("wal.log").expect("sync wal");
    let _ = snap;
    let _ = wal;

    let reopened = Store::open(fs).expect("Store::open must not panic on u64::MAX durable_seq");
    assert_eq!(reopened.stats().durable_seq, u64::MAX);
    assert_eq!(reopened.stats().discarded_tail_bytes, f_next.len());
}
