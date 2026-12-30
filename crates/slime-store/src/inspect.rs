//! Independent on-disk inspector for `snapshot.cow` and `wal.log`.
//!
//! Reads raw bytes directly without going through [`crate::Store::open`] so recovery
//! and durability tests can cross-check committed state independently.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::crc::crc32c;
use crate::store::SNAPSHOT_MAGIC;
use crate::wal::{decode_wal_frame, StoreError, WalOp};

const SNAPSHOT_HEADER_LEN: usize = 32;
const SNAPSHOT_NAME: &str = "snapshot.cow";
const WAL_NAME: &str = "wal.log";

/// Complete independently reconstructed state of a store directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedStore {
    /// Sequence recorded in `snapshot.cow` header (`0` if no snapshot file exists).
    pub checkpoint_seq: u64,
    /// Highest valid contiguous sequence number across snapshot and WAL.
    pub durable_seq: u64,
    /// Live entries reconstructed directly from snapshot + valid WAL frames.
    pub entries: BTreeMap<(String, Vec<u8>), Vec<u8>>,
    /// Number of valid WAL frames applied above `checkpoint_seq`.
    pub replayed_frames: usize,
    /// Trailing torn/corrupt/out-of-order bytes present in `wal.log`.
    pub discarded_tail_bytes: usize,
    /// Orphan temporary files matching `.*.tmp` found in the directory.
    pub orphan_tmp_files: Vec<String>,
}

/// Inspects a store directory directly from disk via `std::fs`.
pub fn inspect_dir(root: &Path) -> Result<InspectedStore, StoreError> {
    let snap_path = root.join(SNAPSHOT_NAME);
    let snap_bytes = if snap_path.is_file() {
        Some(fs::read(&snap_path).map_err(|e| StoreError::Io(e.to_string()))?)
    } else {
        None
    };
    let wal_path = root.join(WAL_NAME);
    let wal_bytes = if wal_path.is_file() {
        fs::read(&wal_path).map_err(|e| StoreError::Io(e.to_string()))?
    } else {
        Vec::new()
    };
    let mut orphan_tmp_files = Vec::new();
    if let Ok(rd) = fs::read_dir(root) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name.ends_with(".tmp") {
                orphan_tmp_files.push(name);
            }
        }
    }
    orphan_tmp_files.sort();
    let mut inspected = inspect_bytes(snap_bytes.as_deref(), &wal_bytes)?;
    inspected.orphan_tmp_files = orphan_tmp_files;
    Ok(inspected)
}

/// Independently verifies raw `snapshot.cow` and `wal.log` bytes and reconstructs live state.
pub fn inspect_bytes(
    snapshot: Option<&[u8]>,
    wal: &[u8],
) -> Result<InspectedStore, StoreError> {
    let mut checkpoint_seq = 0u64;
    let mut entries: BTreeMap<(String, Vec<u8>), Vec<u8>> = BTreeMap::new();

    if let Some(snap) = snapshot {
        if snap.len() < SNAPSHOT_HEADER_LEN {
            return Err(StoreError::Corrupt("inspector: snapshot header truncated".into()));
        }
        if snap[..8] != SNAPSHOT_MAGIC {
            return Err(StoreError::Corrupt("inspector: snapshot magic mismatch".into()));
        }
        let hdr_crc = u32::from_le_bytes(snap[28..32].try_into().expect("4B"));
        if crc32c(&snap[..28]) != hdr_crc {
            return Err(StoreError::Corrupt("inspector: snapshot header CRC mismatch".into()));
        }
        checkpoint_seq = u64::from_le_bytes(snap[8..16].try_into().expect("8B"));
        let idx_offset = usize::try_from(u64::from_le_bytes(snap[16..24].try_into().expect("8B")))
            .map_err(|_| StoreError::Corrupt("inspector: index offset overflow".into()))?;
        let idx_len = u32::from_le_bytes(snap[24..28].try_into().expect("4B")) as usize;
        let idx_end = idx_offset
            .checked_add(idx_len)
            .ok_or_else(|| StoreError::Corrupt("inspector: index end overflow".into()))?;
        if idx_len < 12 || idx_offset < SNAPSHOT_HEADER_LEN || idx_end > snap.len() {
            return Err(StoreError::Corrupt("inspector: index out of bounds".into()));
        }
        let idx = &snap[idx_offset..idx_end];
        let body_end = idx_len - 4;
        let idx_crc = u32::from_le_bytes(idx[body_end..idx_len].try_into().expect("4B"));
        if crc32c(&idx[..body_end]) != idx_crc {
            return Err(StoreError::Corrupt("inspector: index CRC mismatch".into()));
        }
        let count = usize::try_from(u64::from_le_bytes(idx[..8].try_into().expect("8B")))
            .map_err(|_| StoreError::Corrupt("inspector: entry count overflow".into()))?;
        let mut cur = &idx[8..body_end];
        for _ in 0..count {
            let tlen = u16::from_le_bytes(
                cur.get(..2)
                    .ok_or_else(|| StoreError::Corrupt("inspector: index EOF (tlen)".into()))?
                    .try_into()
                    .expect("2B"),
            ) as usize;
            cur = &cur[2..];
            let table = std::str::from_utf8(
                cur.get(..tlen)
                    .ok_or_else(|| StoreError::Corrupt("inspector: index EOF (table)".into()))?,
            )
            .map_err(|_| StoreError::Corrupt("inspector: non-UTF-8 table".into()))?
            .to_owned();
            cur = &cur[tlen..];
            let klen = u32::from_le_bytes(
                cur.get(..4)
                    .ok_or_else(|| StoreError::Corrupt("inspector: index EOF (klen)".into()))?
                    .try_into()
                    .expect("4B"),
            ) as usize;
            cur = &cur[4..];
            let key = cur
                .get(..klen)
                .ok_or_else(|| StoreError::Corrupt("inspector: index EOF (key)".into()))?
                .to_vec();
            cur = &cur[klen..];
            let meta = cur
                .get(..16)
                .ok_or_else(|| StoreError::Corrupt("inspector: index EOF (meta)".into()))?;
            let off = usize::try_from(u64::from_le_bytes(meta[..8].try_into().expect("8B")))
                .map_err(|_| StoreError::Corrupt("inspector: entry offset overflow".into()))?;
            let len = u32::from_le_bytes(meta[8..12].try_into().expect("4B")) as usize;
            let expected_crc = u32::from_le_bytes(meta[12..16].try_into().expect("4B"));
            cur = &cur[16..];
            let end = off
                .checked_add(len)
                .ok_or_else(|| StoreError::Corrupt("inspector: entry end overflow".into()))?;
            if off < SNAPSHOT_HEADER_LEN || end > idx_offset {
                return Err(StoreError::Corrupt("inspector: entry out of data bounds".into()));
            }
            let val = &snap[off..end];
            if crc32c(val) != expected_crc {
                return Err(StoreError::Corrupt(format!(
                    "inspector: entry CRC mismatch in `{table}` at offset {off}"
                )));
            }
            if entries.insert((table.clone(), key), val.to_vec()).is_some() {
                return Err(StoreError::Corrupt(format!(
                    "inspector: duplicate snapshot key in `{table}`"
                )));
            }
        }
        if !cur.is_empty() {
            return Err(StoreError::Corrupt("inspector: trailing index bytes".into()));
        }
    }

    let mut cursor = 0usize;
    let mut durable_seq = checkpoint_seq;
    let mut replayed_frames = 0usize;
    while cursor < wal.len() {
        let Some((seq, ops, consumed)) = decode_wal_frame(&wal[cursor..]) else {
            break;
        };
        if seq <= checkpoint_seq {
            cursor += consumed;
            continue;
        }
        let Some(expected_seq) = durable_seq.checked_add(1) else {
            break;
        };
        if seq != expected_seq {
            break;
        }
        for op in ops {
            match op {
                WalOp::Put { table, key, value } => {
                    entries.insert((table, key), value);
                }
                WalOp::Delete { table, key } => {
                    entries.remove(&(table, key));
                }
            }
        }
        durable_seq = seq;
        cursor += consumed;
        replayed_frames += 1;
    }

    Ok(InspectedStore {
        checkpoint_seq,
        durable_seq,
        entries,
        replayed_frames,
        discarded_tail_bytes: wal.len() - cursor,
        orphan_tmp_files: Vec::new(),
    })
}

/// Independently verifies secondary index tables (`__slime_indexes__`, `__slime_idx__`,
/// `__slime_idx_rev__`) against live primary rows inside an [`InspectedStore`].
pub fn verify_index_invariants(inspected: &InspectedStore) -> Result<(), StoreError> {
    let mut registered = std::collections::BTreeSet::new();
    for (table, key) in inspected.entries.keys() {
        if table == "__slime_indexes__" {
            let s = std::str::from_utf8(key)
                .map_err(|_| StoreError::Corrupt("inspector: non-UTF-8 index registry key".into()))?;
            let (t, idx) = s
                .split_once('\0')
                .ok_or_else(|| StoreError::Corrupt("inspector: malformed index registry key".into()))?;
            registered.insert((t.to_owned(), idx.to_owned()));
        }
    }

    let mut expected_fwd = std::collections::BTreeSet::new();
    for ((table, rev_key), idx_key) in &inspected.entries {
        if table != "__slime_idx_rev__" {
            continue;
        }
        let Some(p1) = rev_key.iter().position(|&b| b == 0) else {
            return Err(StoreError::Corrupt("inspector: malformed reverse index key (no table NUL)".into()));
        };
        let rest = &rev_key[p1 + 1..];
        let Some(p2) = rest.iter().position(|&b| b == 0) else {
            return Err(StoreError::Corrupt("inspector: malformed reverse index key (no index NUL)".into()));
        };
        let tbl = std::str::from_utf8(&rev_key[..p1])
            .map_err(|_| StoreError::Corrupt("inspector: non-UTF-8 reverse index table".into()))?;
        let idx = std::str::from_utf8(&rest[..p2])
            .map_err(|_| StoreError::Corrupt("inspector: non-UTF-8 reverse index name".into()))?;
        let pk = &rest[p2 + 1..];
        if !registered.contains(&(tbl.to_owned(), idx.to_owned())) {
            return Err(StoreError::Corrupt(format!(
                "inspector: orphan reverse index entry for unregistered `{tbl}.{idx}`"
            )));
        }
        if !inspected.entries.contains_key(&(tbl.to_owned(), pk.to_vec())) {
            return Err(StoreError::Corrupt(format!(
                "inspector: dangling reverse index entry in `{tbl}.{idx}` without primary row"
            )));
        }
        let mut fwd = Vec::with_capacity(tbl.len() + idx.len() + 6 + idx_key.len() + pk.len());
        fwd.extend_from_slice(tbl.as_bytes());
        fwd.push(0);
        fwd.extend_from_slice(idx.as_bytes());
        fwd.push(0);
        let iklen = u32::try_from(idx_key.len())
            .map_err(|_| StoreError::Corrupt("inspector: index key overflow".into()))?;
        fwd.extend_from_slice(&iklen.to_be_bytes());
        fwd.extend_from_slice(idx_key);
        fwd.extend_from_slice(pk);
        if !inspected.entries.contains_key(&("__slime_idx__".to_owned(), fwd.clone())) {
            return Err(StoreError::Corrupt(format!(
                "inspector: missing forward index entry in `{tbl}.{idx}`"
            )));
        }
        expected_fwd.insert(fwd);
    }

    for (table, fwd_key) in inspected.entries.keys() {
        if table == "__slime_idx__" && !expected_fwd.contains(fwd_key) {
            return Err(StoreError::Corrupt(
                "inspector: stale or orphan forward index entry in `__slime_idx__`".into(),
            ));
        }
    }
    Ok(())
}
