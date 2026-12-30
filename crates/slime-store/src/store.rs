//! Crash-safe `stored` KV / table engine backed by CRC32C WAL + CoW snapshot compaction.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::crc::crc32c;
use crate::inspect::{verify_index_invariants, InspectedStore};
use crate::migrate::{decode_schema, encode_schema, plan_migration, StructSchema};
use crate::wal::{decode_wal_frame, encode_wal_frame, StoreError, StoreFs, WalOp};

/// 8-byte magic header for CoW snapshot files (`snapshot.cow`).
pub const SNAPSHOT_MAGIC: [u8; 8] = *b"SLMSNP01";
const SNAPSHOT_HEADER_LEN: usize = 32;
const SNAPSHOT_NAME: &str = "snapshot.cow";
const WAL_NAME: &str = "wal.log";
const META_TABLE: &str = "__slime_meta__";
const IDEMPOTENCY_TABLE: &str = "__slime_idempotency__";
const INDEXES_TABLE: &str = "__slime_indexes__";
const INDEX_FWD_TABLE: &str = "__slime_idx__";
const INDEX_REV_TABLE: &str = "__slime_idx_rev__";
const SCHEMAS_TABLE: &str = "__slime_schemas__";

/// Explicit durability outcome returned by [`Tx::commit_with_cancel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// Transaction frame was durably appended and fsynced at `wal_seq`.
    Committed(u64),
    /// Transaction was cancelled before reaching the durability point; zero durable effect.
    RolledBack,
    /// Durability could not be confirmed after a sync/rollback failure; reopen and reconcile.
    Uncertain,
}

/// Result of an atomic idempotent transaction commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdempotencyOutcome {
    /// Fresh idempotency key committed durably alongside the transaction's mutations.
    Created {
        /// WAL sequence number of the atomic commit frame.
        wal_seq: u64,
        /// Stored receipt bytes.
        response: Vec<u8>,
    },
    /// Prior key with matching payload hash replayed without re-applying mutations.
    Replayed {
        /// Original WAL sequence number of the committed receipt.
        wal_seq: u64,
        /// Exact original receipt bytes.
        response: Vec<u8>,
    },
    /// Prior key exists with a different payload hash; staged mutations were discarded.
    Conflict,
}

#[derive(Clone, Copy, Debug)]
struct SnapEntry {
    offset: u64,
    len: u32,
    crc: u32,
}

/// Raw `(key, value)` entry pair returned by [`Store::scan_table`].
pub type KeyValue = (Vec<u8>, Vec<u8>);

/// Committed idempotency receipt `(payload_hash, wal_seq, response)`.
pub type IdempotencyRecord = ([u8; 32], u64, Vec<u8>);

/// Summary statistics returned from [`Store::stats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreStats {
    /// Highest committed sequence number in the current CoW snapshot.
    pub checkpoint_seq: u64,
    /// Highest durably committed sequence number overall.
    pub durable_seq: u64,
    /// Number of entries currently indexed in `snapshot.cow`.
    pub snapshot_entries: usize,
    /// Number of live delta entries in RAM awaiting next checkpoint.
    pub overlay_entries: usize,
    /// Number of WAL frames replayed during the most recent `open`.
    pub replayed_frames: usize,
    /// Number of torn/corrupt tail bytes discarded during recovery.
    pub discarded_tail_bytes: usize,
}

/// Crash-safe key/value and row-table store using CRC32C WAL and atomic CoW checkpoints.
pub struct Store<F: StoreFs> {
    fs: F,
    checkpoint_seq: u64,
    durable_seq: u64,
    wal_len: u64,
    /// Set true if a failed WAL rollback truncate leaves the tail uncertain; fails closed.
    wal_dirty: bool,
    /// On-disk CoW page directory `(table, key) -> (offset, len, entry_crc32c)`.
    snapshot_index: BTreeMap<(String, Vec<u8>), SnapEntry>,
    /// Uncheckpointed committed mutations (`Some(v)` = put, `None` = tombstone).
    overlay: BTreeMap<(String, Vec<u8>), Option<Vec<u8>>>,
    /// Next monotonic row ID per table for `Tx::insert_row`.
    row_counters: BTreeMap<String, u64>,
    replayed_frames: usize,
    discarded_tail_bytes: usize,
}

impl<F: StoreFs> fmt::Debug for Store<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("checkpoint_seq", &self.checkpoint_seq)
            .field("durable_seq", &self.durable_seq)
            .field("snapshot_entries", &self.snapshot_index.len())
            .field("overlay_entries", &self.overlay.len())
            .finish()
    }
}

impl<F: StoreFs> Store<F> {
    /// Opens or recovers a store from `fs`, verifying the CoW snapshot header & index CRC32C
    /// and replaying every valid WAL frame after `checkpoint_seq`.
    pub fn open(mut fs: F) -> Result<Self, StoreError> {
        let mut checkpoint_seq = 0u64;
        let mut snapshot_index = BTreeMap::new();

        if fs.exists(SNAPSHOT_NAME) {
            let file_len = fs.file_len(SNAPSHOT_NAME)?;
            if file_len < SNAPSHOT_HEADER_LEN as u64 {
                return Err(StoreError::Corrupt("snapshot.cow truncated header".into()));
            }
            let hdr = fs.read_range(SNAPSHOT_NAME, 0, SNAPSHOT_HEADER_LEN)?;
            if hdr[..8] != SNAPSHOT_MAGIC {
                return Err(StoreError::Corrupt("snapshot.cow invalid magic".into()));
            }
            let stored_hcrc = u32::from_le_bytes(hdr[28..32].try_into().expect("4B"));
            if crc32c(&hdr[..28]) != stored_hcrc {
                return Err(StoreError::Corrupt("snapshot.cow header CRC32C mismatch".into()));
            }
            checkpoint_seq = u64::from_le_bytes(hdr[8..16].try_into().expect("8B"));
            let idx_offset = u64::from_le_bytes(hdr[16..24].try_into().expect("8B"));
            let idx_len = u32::from_le_bytes(hdr[24..28].try_into().expect("4B")) as usize;
            let idx_end = idx_offset
                .checked_add(idx_len as u64)
                .ok_or_else(|| StoreError::Corrupt("snapshot.cow index range overflow".into()))?;
            if idx_len < 12 || idx_offset < SNAPSHOT_HEADER_LEN as u64 || idx_end > file_len {
                return Err(StoreError::Corrupt("snapshot.cow index out of bounds".into()));
            }
            let idx_bytes = fs.read_range(SNAPSHOT_NAME, idx_offset, idx_len)?;
            let idx_body_end = idx_len - 4;
            let stored_icrc = u32::from_le_bytes(idx_bytes[idx_body_end..idx_len].try_into().expect("4B"));
            if crc32c(&idx_bytes[..idx_body_end]) != stored_icrc {
                return Err(StoreError::Corrupt("snapshot.cow index CRC32C mismatch".into()));
            }
            let count = usize::try_from(u64::from_le_bytes(idx_bytes[..8].try_into().expect("8B")))
                .map_err(|_| StoreError::Corrupt("snapshot index count overflow".into()))?;
            let mut cur = &idx_bytes[8..idx_body_end];
            for _ in 0..count {
                let tlen = u16::from_le_bytes(
                    cur.get(..2)
                        .ok_or_else(|| StoreError::Corrupt("snapshot index EOF (tlen)".into()))?
                        .try_into()
                        .expect("2B"),
                ) as usize;
                cur = &cur[2..];
                let table = std::str::from_utf8(
                    cur.get(..tlen)
                        .ok_or_else(|| StoreError::Corrupt("snapshot index EOF (table)".into()))?,
                )
                .map_err(|_| StoreError::Corrupt("snapshot index non-UTF-8 table".into()))?
                .to_owned();
                cur = &cur[tlen..];
                let klen = u32::from_le_bytes(
                    cur.get(..4)
                        .ok_or_else(|| StoreError::Corrupt("snapshot index EOF (klen)".into()))?
                        .try_into()
                        .expect("4B"),
                ) as usize;
                cur = &cur[4..];
                let key = cur
                    .get(..klen)
                    .ok_or_else(|| StoreError::Corrupt("snapshot index EOF (key)".into()))?
                    .to_vec();
                cur = &cur[klen..];
                let meta = cur
                    .get(..16)
                    .ok_or_else(|| StoreError::Corrupt("snapshot index EOF (meta)".into()))?;
                let offset = u64::from_le_bytes(meta[..8].try_into().expect("8B"));
                let len = u32::from_le_bytes(meta[8..12].try_into().expect("4B"));
                let crc = u32::from_le_bytes(meta[12..16].try_into().expect("4B"));
                cur = &cur[16..];
                let end = offset
                    .checked_add(u64::from(len))
                    .ok_or_else(|| StoreError::Corrupt("snapshot entry overflow".into()))?;
                if offset < SNAPSHOT_HEADER_LEN as u64 || end > idx_offset {
                    return Err(StoreError::Corrupt("snapshot entry out of data bounds".into()));
                }
                if snapshot_index
                    .insert((table.clone(), key), SnapEntry { offset, len, crc })
                    .is_some()
                {
                    return Err(StoreError::Corrupt(format!(
                        "snapshot.cow duplicate index entry in `{table}`"
                    )));
                }
            }
            if !cur.is_empty() {
                return Err(StoreError::Corrupt("trailing bytes in snapshot index".into()));
            }
        }

        let wal_bytes = fs.read_all(WAL_NAME)?;
        let mut cursor = 0usize;
        let mut durable_seq = checkpoint_seq;
        let mut overlay: BTreeMap<(String, Vec<u8>), Option<Vec<u8>>> = BTreeMap::new();
        let mut replayed_frames = 0usize;

        while cursor < wal_bytes.len() {
            let Some((seq, ops, consumed)) = decode_wal_frame(&wal_bytes[cursor..]) else {
                break;
            };
            if seq <= checkpoint_seq {
                // Already durably included in `snapshot.cow` (e.g. crash before WAL truncate).
                cursor += consumed;
                continue;
            }
            let Some(expected_seq) = durable_seq.checked_add(1) else {
                break;
            };
            if seq != expected_seq {
                break;
            }
            apply_ops(&mut overlay, &ops);
            durable_seq = seq;
            cursor += consumed;
            replayed_frames += 1;
        }

        let discarded_tail_bytes = wal_bytes.len() - cursor;
        if discarded_tail_bytes > 0 {
            fs.truncate(WAL_NAME, cursor as u64)?;
            fs.sync(WAL_NAME)?;
        }

        let mut row_counters = BTreeMap::new();
        for (table, key) in snapshot_index.keys() {
            bump_row_counter(&mut row_counters, table, key);
        }
        for ((table, key), val) in &overlay {
            if val.is_some() {
                bump_row_counter(&mut row_counters, table, key);
            }
        }

        Ok(Self {
            fs,
            checkpoint_seq,
            durable_seq,
            wal_len: cursor as u64,
            wal_dirty: false,
            snapshot_index,
            overlay,
            row_counters,
            replayed_frames,
            discarded_tail_bytes,
        })
    }

    /// Consumes the store and returns its underlying filesystem handle (useful for fault injection).
    pub fn into_fs(self) -> F {
        self.fs
    }

    /// Borrows the underlying filesystem mutably.
    pub fn fs_mut(&mut self) -> &mut F {
        &mut self.fs
    }

    /// Returns store durability & recovery metrics.
    pub fn stats(&self) -> StoreStats {
        StoreStats {
            checkpoint_seq: self.checkpoint_seq,
            durable_seq: self.durable_seq,
            snapshot_entries: self.snapshot_index.len(),
            overlay_entries: self.overlay.len(),
            replayed_frames: self.replayed_frames,
            discarded_tail_bytes: self.discarded_tail_bytes,
        }
    }

    /// Reads a committed entry from `(table, key)`, verifying per-entry CRC32C when paged from disk.
    pub fn get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let mut cur_val = None;
        let lookup = (table.to_owned(), key.to_vec());
        if let Some(ov) = self.overlay.get(&lookup) {
            cur_val = ov.clone();
        } else if let Some(entry) = self.snapshot_index.get(&lookup) {
            let data = self
                .fs
                .read_range(SNAPSHOT_NAME, entry.offset, entry.len as usize)?;
            if crc32c(&data) != entry.crc {
                return Err(StoreError::Corrupt(format!(
                    "CRC32C mismatch reading `{table}` entry at offset {}",
                    entry.offset
                )));
            }
            cur_val = Some(data);
        }
        Ok(cur_val)
    }

    /// Returns whether `(table, key)` currently exists in committed state.
    pub fn exists(&self, table: &str, key: &[u8]) -> Result<bool, StoreError> {
        Ok(self.get(table, key)?.is_some())
    }

    /// Returns all committed `(key, value)` entries for `table` in sorted key order.
    pub fn scan_table(&self, table: &str) -> Result<Vec<KeyValue>, StoreError> {
        let mut keys = std::collections::BTreeSet::new();
        for (t, k) in self.snapshot_index.keys() {
            if t == table {
                keys.insert(k.clone());
            }
        }
        for ((t, k), v) in &self.overlay {
            if t == table {
                if v.is_some() {
                    keys.insert(k.clone());
                } else {
                    keys.remove(k);
                }
            }
        }
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some(v) = self.get(table, &k)? {
                out.push((k, v));
            }
        }
        Ok(out)
    }

    /// Reads the stored schema version from reserved metadata table `__slime_meta__` (`0` if unset).
    pub fn schema_version(&self) -> Result<u64, StoreError> {
        match self.get("__slime_meta__", b"schema_version")? {
            None => Ok(0),
            Some(bytes) if bytes.len() == 8 => {
                Ok(u64::from_le_bytes(bytes.try_into().expect("8B")))
            }
            Some(_) => Err(StoreError::Corrupt("invalid __slime_meta__ schema_version length".into())),
        }
    }

    /// Verifies that the stored schema version matches `expected`.
    pub fn require_schema_version(&self, expected: u64) -> Result<(), StoreError> {
        let actual = self.schema_version()?;
        if actual != expected {
            return Err(StoreError::SchemaMismatch(format!(
                "expected schema version {expected}, got {actual}"
            )));
        }
        Ok(())
    }

    /// Reads the persisted [`StructSchema`] for `table` from `__slime_schemas__`, if recorded.
    pub fn table_schema(&self, table: &str) -> Result<Option<StructSchema>, StoreError> {
        match self.get(SCHEMAS_TABLE, table.as_bytes())? {
            None => Ok(None),
            Some(bytes) => decode_schema(&bytes)
                .map(Some)
                .ok_or_else(|| StoreError::Corrupt(format!("corrupt schema metadata for `{table}`"))),
        }
    }

    /// Looks up a previously committed idempotency receipt `(payload_hash, wal_seq, response)`.
    pub fn lookup_idempotency(&self, key: &[u8]) -> Result<Option<IdempotencyRecord>, StoreError> {
        match self.get(IDEMPOTENCY_TABLE, key)? {
            None => Ok(None),
            Some(bytes) => decode_idempotency_row(&bytes).map(Some),
        }
    }

    /// Lists registered secondary index names for `table` in sorted order.
    pub fn list_indexes(&self, table: &str) -> Result<Vec<String>, StoreError> {
        let prefix = format!("{table}\0");
        let mut out = Vec::new();
        for (k, _) in self.scan_table(INDEXES_TABLE)? {
            if let Some(rest) = k.strip_prefix(prefix.as_bytes()) {
                let name = std::str::from_utf8(rest)
                    .map_err(|_| StoreError::Corrupt("non-UTF-8 index name".into()))?;
                out.push(name.to_owned());
            }
        }
        Ok(out)
    }

    /// Returns all primary keys matching `(table, index_name, index_key)` in sorted key order.
    pub fn lookup_index(
        &self,
        table: &str,
        index_name: &str,
        index_key: &[u8],
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        validate_index_ident(table, index_name)?;
        let prefix = encode_index_fwd_prefix(table, index_name, index_key)?;
        let mut out = Vec::new();
        for (k, _) in self.scan_table(INDEX_FWD_TABLE)? {
            if let Some(pk) = k.strip_prefix(prefix.as_slice()) {
                out.push(pk.to_vec());
            }
        }
        Ok(out)
    }

    /// Returns all live `(primary_key, value)` rows matching `(table, index_name, index_key)`.
    pub fn lookup_index_rows(
        &self,
        table: &str,
        index_name: &str,
        index_key: &[u8],
    ) -> Result<Vec<KeyValue>, StoreError> {
        let pks = self.lookup_index(table, index_name, index_key)?;
        let mut out = Vec::with_capacity(pks.len());
        for pk in pks {
            let val = self.get(table, &pk)?.ok_or_else(|| {
                StoreError::Corrupt(format!("dangling index entry in `{table}.{index_name}`"))
            })?;
            out.push((pk, val));
        }
        Ok(out)
    }

    /// Verifies that all registered secondary indexes match live primary rows with zero stale/orphan entries.
    pub fn verify_indexes(&self) -> Result<(), StoreError> {
        let mut entries = BTreeMap::new();
        let mut all_keys = std::collections::BTreeSet::new();
        for k in self.snapshot_index.keys() {
            all_keys.insert(k.clone());
        }
        for (k, v) in &self.overlay {
            if v.is_some() {
                all_keys.insert(k.clone());
            } else {
                all_keys.remove(k);
            }
        }
        for (t, k) in all_keys {
            if let Some(v) = self.get(&t, &k)? {
                entries.insert((t, k), v);
            }
        }
        let insp = InspectedStore {
            checkpoint_seq: self.checkpoint_seq,
            durable_seq: self.durable_seq,
            entries,
            replayed_frames: self.replayed_frames,
            discarded_tail_bytes: self.discarded_tail_bytes,
            orphan_tmp_files: Vec::new(),
        };
        verify_index_invariants(&insp)
    }

    /// Atomically migrates `table` from its stored schema to `new_schema` (or registers it if new),
    /// rebuilding any returned secondary index keys and updating `schema_version` in one WAL frame.
    pub fn apply_migration<M, R>(
        &mut self,
        table: &str,
        new_schema: &StructSchema,
        new_version: u64,
        mut migrate_value: M,
        mut index_keys: R,
    ) -> Result<u64, StoreError>
    where
        M: FnMut(&StructSchema, &StructSchema, &[u8]) -> Result<Vec<u8>, StoreError>,
        R: FnMut(&[u8], &[u8]) -> Vec<(String, Vec<u8>)>,
    {
        if table.contains('\0') {
            return Err(StoreError::InvalidState("table name must not contain NUL".into()));
        }
        let old_schema = self.table_schema(table)?;
        if let Some(ref old) = old_schema {
            plan_migration(old, new_schema)
                .map_err(|e| StoreError::SchemaMismatch(e.to_string()))?;
        }
        let encoded_new = encode_schema(new_schema)
            .map_err(|e| StoreError::SchemaMismatch(e.to_string()))?;
        let existing_rows = self.scan_table(table)?;
        let registered_indexes = self.list_indexes(table)?;

        let mut tx = self.begin_tx();
        if let Some(ref old) = old_schema {
            for (pk, val) in existing_rows {
                let new_val = migrate_value(old, new_schema, &val)?;
                if registered_indexes.is_empty() {
                    tx.put(table.to_owned(), pk, new_val);
                } else {
                    let derived = index_keys(&pk, &new_val);
                    let emitted: std::collections::BTreeSet<&str> =
                        derived.iter().map(|(n, _)| n.as_str()).collect();
                    for idx_name in &registered_indexes {
                        if !emitted.contains(idx_name.as_str()) {
                            let rev_key = encode_index_rev_key(table, idx_name, &pk);
                            if let Some(prev_idx_key) = tx.get(INDEX_REV_TABLE, &rev_key)? {
                                let old_fwd =
                                    encode_index_fwd_key(table, idx_name, &prev_idx_key, &pk)?;
                                tx.delete(INDEX_FWD_TABLE, old_fwd);
                                tx.delete(INDEX_REV_TABLE, rev_key);
                            }
                        }
                    }
                    let refs: Vec<(&str, &[u8])> = derived
                        .iter()
                        .map(|(n, k)| (n.as_str(), k.as_slice()))
                        .collect();
                    tx.put_indexed(table, pk, new_val, &refs)?;
                }
            }
        }
        tx.put(SCHEMAS_TABLE, table.as_bytes().to_vec(), encoded_new);
        tx.set_schema_version(new_version);
        tx.commit()
    }

    /// Begins a read-your-own-writes transaction; dropping without `commit()` rolls back cleanly.
    pub fn begin_tx(&mut self) -> Tx<'_, F> {
        Tx {
            store: self,
            ops: Vec::new(),
            staged: BTreeMap::new(),
            staged_row_counters: BTreeMap::new(),
            committed: false,
        }
    }

    /// Commits multiple independent operation batches atomically as one group-commit WAL frame.
    pub fn commit_group(&mut self, batches: &[Vec<WalOp>]) -> Result<u64, StoreError> {
        let flat: Vec<WalOp> = batches.iter().flat_map(|b| b.iter().cloned()).collect();
        self.commit_ops(&flat)
    }

    fn commit_ops_with_counters(
        &mut self,
        ops: &[WalOp],
        counters: &BTreeMap<String, u64>,
    ) -> Result<u64, StoreError> {
        let seq = self.commit_ops(ops)?;
        for (table, &id) in counters {
            let slot = self.row_counters.entry(table.clone()).or_insert(0);
            if id > *slot {
                *slot = id;
            }
        }
        Ok(seq)
    }

    fn commit_ops(&mut self, ops: &[WalOp]) -> Result<u64, StoreError> {
        if self.wal_dirty {
            return Err(StoreError::InvalidState(
                "WAL tail is dirty after failed rollback; reopen store to recover".into(),
            ));
        }
        if ops.is_empty() {
            return Ok(self.durable_seq);
        }
        let next_seq = self
            .durable_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidState("WAL sequence overflow".into()))?;
        let frame = encode_wal_frame(next_seq, ops)?;
        let prev_len = self.wal_len;
        if let Err(err) = self.fs.append(WAL_NAME, &frame) {
            if self.fs.truncate(WAL_NAME, prev_len).is_err() || self.fs.sync(WAL_NAME).is_err() {
                self.wal_dirty = true;
            }
            return Err(err);
        }
        if let Err(err) = self.fs.sync(WAL_NAME) {
            if self.fs.truncate(WAL_NAME, prev_len).is_err() || self.fs.sync(WAL_NAME).is_err() {
                self.wal_dirty = true;
                return Err(StoreError::CommitUncertain(format!(
                    "sync failed ({err}) and WAL rollback truncate/sync failed; reopen and reconcile"
                )));
            }
            return Err(err);
        }
        self.wal_len += frame.len() as u64;
        self.durable_seq = next_seq;
        apply_ops(&mut self.overlay, ops);
        for op in ops {
            if let WalOp::Put { table, key, .. } = op {
                bump_row_counter(&mut self.row_counters, table, key);
            }
        }
        Ok(next_seq)
    }

    /// Materializes a new atomic CoW `snapshot.cow` up to `durable_seq`, then truncates `wal.log`.
    pub fn checkpoint(&mut self) -> Result<u64, StoreError> {
        if self.wal_dirty {
            return Err(StoreError::InvalidState(
                "WAL tail is dirty after failed rollback; reopen store to recover".into(),
            ));
        }
        if self.fs.exists(SNAPSHOT_NAME)
            && self.overlay.is_empty()
            && self.wal_len == 0
            && self.checkpoint_seq == self.durable_seq
        {
            return Ok(self.checkpoint_seq);
        }
        let mut live_keys: std::collections::BTreeSet<(String, Vec<u8>)> =
            self.snapshot_index.keys().cloned().collect();
        for (k, v) in &self.overlay {
            if v.is_some() {
                live_keys.insert(k.clone());
            } else {
                live_keys.remove(k);
            }
        }

        let mut data_buf = Vec::new();
        let mut new_index = BTreeMap::new();
        let mut idx_buf = Vec::new();
        idx_buf.extend_from_slice(&(live_keys.len() as u64).to_le_bytes());

        for (table, key) in live_keys {
            let val = self
                .get(&table, &key)?
                .ok_or_else(|| StoreError::Corrupt(format!("missing live entry in `{table}` during checkpoint")))?;
            let offset = (SNAPSHOT_HEADER_LEN + data_buf.len()) as u64;
            let len = u32::try_from(val.len())
                .map_err(|_| StoreError::InvalidState("entry exceeds u32::MAX".into()))?;
            let crc = crc32c(&val);
            data_buf.extend_from_slice(&val);
            let tlen = u16::try_from(table.len())
                .map_err(|_| StoreError::InvalidState("table name exceeds u16::MAX".into()))?;
            let klen = u32::try_from(key.len())
                .map_err(|_| StoreError::InvalidState("key exceeds u32::MAX".into()))?;
            idx_buf.extend_from_slice(&tlen.to_le_bytes());
            idx_buf.extend_from_slice(table.as_bytes());
            idx_buf.extend_from_slice(&klen.to_le_bytes());
            idx_buf.extend_from_slice(&key);
            idx_buf.extend_from_slice(&offset.to_le_bytes());
            idx_buf.extend_from_slice(&len.to_le_bytes());
            idx_buf.extend_from_slice(&crc.to_le_bytes());
            new_index.insert((table, key), SnapEntry { offset, len, crc });
        }

        let idx_crc = crc32c(&idx_buf);
        idx_buf.extend_from_slice(&idx_crc.to_le_bytes());

        let idx_offset = (SNAPSHOT_HEADER_LEN + data_buf.len()) as u64;
        let idx_len = u32::try_from(idx_buf.len())
            .map_err(|_| StoreError::InvalidState("snapshot index exceeds u32::MAX".into()))?;

        let mut snap = Vec::with_capacity(SNAPSHOT_HEADER_LEN + data_buf.len() + idx_buf.len());
        snap.extend_from_slice(&SNAPSHOT_MAGIC);
        snap.extend_from_slice(&self.durable_seq.to_le_bytes());
        snap.extend_from_slice(&idx_offset.to_le_bytes());
        snap.extend_from_slice(&idx_len.to_le_bytes());
        let hcrc = crc32c(&snap[..28]);
        snap.extend_from_slice(&hcrc.to_le_bytes());
        snap.extend_from_slice(&data_buf);
        snap.extend_from_slice(&idx_buf);

        self.fs.write_atomic(SNAPSHOT_NAME, &snap)?;
        self.checkpoint_seq = self.durable_seq;
        self.snapshot_index = new_index;
        self.overlay.clear();

        if let Err(err) = self.fs.truncate(WAL_NAME, 0).and_then(|()| self.fs.sync(WAL_NAME)) {
            self.wal_dirty = true;
            return Err(err);
        }
        self.wal_len = 0;
        Ok(self.checkpoint_seq)
    }

    /// Writes a deterministic `snapshot.cow` directly via `std::io::Write` with the exact same
    /// format & CRC32C protection as [`Self::checkpoint`] (buffered helper for small streams).
    pub fn write_snapshot_file<W: std::io::Write>(
        writer: &mut W,
        checkpoint_seq: u64,
        entries: impl Iterator<Item = (String, Vec<u8>, Vec<u8>)>,
    ) -> Result<usize, StoreError> {
        let mut data_buf = Vec::new();
        let mut idx_rows = Vec::new();
        for (table, key, val) in entries {
            let offset = (SNAPSHOT_HEADER_LEN + data_buf.len()) as u64;
            let len = u32::try_from(val.len())
                .map_err(|_| StoreError::InvalidState("entry exceeds u32::MAX".into()))?;
            let crc = crc32c(&val);
            data_buf.extend_from_slice(&val);
            idx_rows.push((table, key, offset, len, crc));
        }
        let mut idx_buf = encode_snapshot_index(&idx_rows)?;
        let idx_crc = crc32c(&idx_buf);
        idx_buf.extend_from_slice(&idx_crc.to_le_bytes());
        let idx_offset = (SNAPSHOT_HEADER_LEN + data_buf.len()) as u64;
        let idx_len = u32::try_from(idx_buf.len())
            .map_err(|_| StoreError::InvalidState("snapshot index exceeds u32::MAX".into()))?;
        let hdr = build_snapshot_header(checkpoint_seq, idx_offset, idx_len);
        writer.write_all(&hdr).map_err(|e| StoreError::Io(e.to_string()))?;
        writer.write_all(&data_buf).map_err(|e| StoreError::Io(e.to_string()))?;
        writer.write_all(&idx_buf).map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(idx_rows.len())
    }
}

/// Builds the 32-byte CRC32C-protected `snapshot.cow` superblock header.
pub fn build_snapshot_header(checkpoint_seq: u64, index_offset: u64, index_len: u32) -> [u8; 32] {
    let mut hdr = [0u8; 32];
    hdr[..8].copy_from_slice(&SNAPSHOT_MAGIC);
    hdr[8..16].copy_from_slice(&checkpoint_seq.to_le_bytes());
    hdr[16..24].copy_from_slice(&index_offset.to_le_bytes());
    hdr[24..28].copy_from_slice(&index_len.to_le_bytes());
    let hcrc = crc32c(&hdr[..28]);
    hdr[28..32].copy_from_slice(&hcrc.to_le_bytes());
    hdr
}

/// Encodes `snapshot.cow` index body bytes (without trailing 4-byte `index_crc32c`).
pub fn encode_snapshot_index(rows: &[(String, Vec<u8>, u64, u32, u32)]) -> Result<Vec<u8>, StoreError> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(rows.len() as u64).to_le_bytes());
    for (table, key, offset, len, crc) in rows {
        let tlen = u16::try_from(table.len())
            .map_err(|_| StoreError::InvalidState("table name exceeds u16::MAX".into()))?;
        let klen = u32::try_from(key.len())
            .map_err(|_| StoreError::InvalidState("key exceeds u32::MAX".into()))?;
        buf.extend_from_slice(&tlen.to_le_bytes());
        buf.extend_from_slice(table.as_bytes());
        buf.extend_from_slice(&klen.to_le_bytes());
        buf.extend_from_slice(key);
        buf.extend_from_slice(&offset.to_le_bytes());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&crc.to_le_bytes());
    }
    Ok(buf)
}

/// Linear-style transaction handle; dropping without [`Tx::commit`] automatically rolls back.
pub struct Tx<'a, F: StoreFs> {
    store: &'a mut Store<F>,
    ops: Vec<WalOp>,
    staged: BTreeMap<(String, Vec<u8>), Option<Vec<u8>>>,
    staged_row_counters: BTreeMap<String, u64>,
    committed: bool,
}

impl<F: StoreFs> Tx<'_, F> {
    /// Stages a map insert/overwrite visible only inside this transaction until commit.
    pub fn put(&mut self, table: impl Into<String>, key: Vec<u8>, value: Vec<u8>) {
        let table = table.into();
        self.staged.insert((table.clone(), key.clone()), Some(value.clone()));
        self.ops.push(WalOp::Put { table, key, value });
    }

    /// Stages a map insert/overwrite only if `(table, key)` does not already exist in this tx or store.
    pub fn put_if_absent(
        &mut self,
        table: impl Into<String>,
        key: Vec<u8>,
        value: Vec<u8>,
    ) -> Result<(), StoreError> {
        let table = table.into();
        if self.get(&table, &key)?.is_some() {
            return Err(StoreError::DuplicateKey(format!(
                "key already exists in table `{table}`"
            )));
        }
        self.put(table, key, value);
        Ok(())
    }

    /// Returns whether `(table, key)` exists in transaction-local read-your-own-writes view.
    pub fn exists(&self, table: &str, key: &[u8]) -> Result<bool, StoreError> {
        Ok(self.get(table, key)?.is_some())
    }

    /// Registers a durable secondary index `(table, index_name)` inside this transaction.
    pub fn create_index(&mut self, table: &str, index_name: &str) -> Result<(), StoreError> {
        validate_index_ident(table, index_name)?;
        let reg_key = encode_index_reg_key(table, index_name);
        self.put(INDEXES_TABLE, reg_key, vec![1u8]);
        Ok(())
    }

    fn scan_keys_with_prefix(
        &self,
        table: &str,
        prefix: &[u8],
    ) -> Result<Vec<Vec<u8>>, StoreError> {
        let mut keys: std::collections::BTreeSet<Vec<u8>> = self
            .store
            .scan_table(table)?
            .into_iter()
            .filter_map(|(k, _)| k.starts_with(prefix).then_some(k))
            .collect();
        for ((t, k), v) in &self.staged {
            if t == table && k.starts_with(prefix) {
                if v.is_some() {
                    keys.insert(k.clone());
                } else {
                    keys.remove(k);
                }
            }
        }
        Ok(keys.into_iter().collect())
    }

    /// Drops a secondary index and removes all of its forward/reverse entries atomically.
    pub fn drop_index(&mut self, table: &str, index_name: &str) -> Result<(), StoreError> {
        validate_index_ident(table, index_name)?;
        let prefix = format!("{table}\0{index_name}\0");
        for k in self.scan_keys_with_prefix(INDEX_FWD_TABLE, prefix.as_bytes())? {
            self.delete(INDEX_FWD_TABLE, k);
        }
        for k in self.scan_keys_with_prefix(INDEX_REV_TABLE, prefix.as_bytes())? {
            self.delete(INDEX_REV_TABLE, k);
        }
        self.delete(INDEXES_TABLE, encode_index_reg_key(table, index_name));
        Ok(())
    }

    /// Inserts/updates `(table, key) -> value` and replaces its secondary index entries atomically.
    pub fn put_indexed(
        &mut self,
        table: &str,
        key: Vec<u8>,
        value: Vec<u8>,
        indexes: &[(&str, &[u8])],
    ) -> Result<(), StoreError> {
        if table.contains('\0') {
            return Err(StoreError::InvalidState("table name must not contain NUL".into()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for &(index_name, index_key) in indexes {
            validate_index_ident(table, index_name)?;
            if !seen.insert(index_name) {
                return Err(StoreError::InvalidState(format!(
                    "duplicate index `{index_name}` in put_indexed"
                )));
            }
            if !self.exists(INDEXES_TABLE, &encode_index_reg_key(table, index_name))? {
                return Err(StoreError::InvalidState(format!(
                    "index `{table}.{index_name}` is not registered"
                )));
            }
            let rev_key = encode_index_rev_key(table, index_name, &key);
            if let Some(prev_idx_key) = self.get(INDEX_REV_TABLE, &rev_key)? {
                let old_fwd = encode_index_fwd_key(table, index_name, &prev_idx_key, &key)?;
                self.delete(INDEX_FWD_TABLE, old_fwd);
            }
            let new_fwd = encode_index_fwd_key(table, index_name, index_key, &key)?;
            self.put(INDEX_FWD_TABLE, new_fwd, Vec::new());
            self.put(INDEX_REV_TABLE, rev_key, index_key.to_vec());
        }
        self.put(table.to_owned(), key, value);
        Ok(())
    }

    /// Deletes `(table, key)` and removes its secondary index entries for `index_names` atomically.
    pub fn delete_indexed(
        &mut self,
        table: &str,
        key: Vec<u8>,
        index_names: &[&str],
    ) -> Result<(), StoreError> {
        for &index_name in index_names {
            validate_index_ident(table, index_name)?;
            let rev_key = encode_index_rev_key(table, index_name, &key);
            if let Some(prev_idx_key) = self.get(INDEX_REV_TABLE, &rev_key)? {
                let old_fwd = encode_index_fwd_key(table, index_name, &prev_idx_key, &key)?;
                self.delete(INDEX_FWD_TABLE, old_fwd);
                self.delete(INDEX_REV_TABLE, rev_key);
            }
        }
        self.delete(table.to_owned(), key);
        Ok(())
    }

    /// Persists a [`StructSchema`] definition in `__slime_schemas__` atomically with this tx.
    pub fn set_table_schema(&mut self, schema: &StructSchema) -> Result<(), StoreError> {
        let encoded = encode_schema(schema)
            .map_err(|e| StoreError::SchemaMismatch(e.to_string()))?;
        self.put(SCHEMAS_TABLE, schema.name.as_bytes().to_vec(), encoded);
        Ok(())
    }

    /// Atomically updates the stored schema version in `__slime_meta__`.
    pub fn set_schema_version(&mut self, version: u64) {
        self.put(
            META_TABLE,
            b"schema_version".to_vec(),
            version.to_le_bytes().to_vec(),
        );
    }

    /// Stages a table row insert using a checked monotonic 8-byte big-endian row ID.
    /// Row counters advance in the parent [`Store`] only after durable commit succeeds.
    pub fn try_insert_row(
        &mut self,
        table: impl Into<String>,
        value: Vec<u8>,
    ) -> Result<u64, StoreError> {
        let table = table.into();
        let cur = self
            .staged_row_counters
            .get(&table)
            .copied()
            .or_else(|| self.store.row_counters.get(&table).copied())
            .unwrap_or(0);
        let id = cur
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidState("row ID overflow".into()))?;
        self.staged_row_counters.insert(table.clone(), id);
        let key = id.to_be_bytes().to_vec();
        self.put(table, key, value);
        Ok(id)
    }

    /// Stages a table row insert using a monotonic 8-byte big-endian row ID.
    pub fn insert_row(&mut self, table: impl Into<String>, value: Vec<u8>) -> u64 {
        self.try_insert_row(table, value)
            .expect("row ID counter overflow")
    }

    /// Stages a delete visible only inside this transaction until commit.
    pub fn delete(&mut self, table: impl Into<String>, key: Vec<u8>) {
        let table = table.into();
        self.staged.insert((table.clone(), key.clone()), None);
        self.ops.push(WalOp::Delete { table, key });
    }

    /// Reads with transaction-local read-your-own-writes isolation.
    pub fn get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        let lookup = (table.to_owned(), key.to_vec());
        if let Some(st) = self.staged.get(&lookup) {
            return Ok(st.clone());
        }
        self.store.get(table, key)
    }

    /// Durably appends and fsyncs the WAL frame before mutating committed store state.
    pub fn commit(mut self) -> Result<u64, StoreError> {
        let ops = std::mem::take(&mut self.ops);
        let counters = std::mem::take(&mut self.staged_row_counters);
        let res = self.store.commit_ops_with_counters(&ops, &counters);
        if res.is_ok() {
            self.committed = true;
        }
        res
    }

    /// Commits only if `cancelled` is false immediately before appending to the WAL.
    /// Returns [`CommitOutcome::RolledBack`] with zero durable bytes when cancelled pre-commit,
    /// [`CommitOutcome::Committed`] only after durable fsync, and [`CommitOutcome::Uncertain`]
    /// if sync and rollback both failed.
    pub fn commit_with_cancel(self, cancelled: &AtomicBool) -> Result<CommitOutcome, StoreError> {
        if cancelled.load(Ordering::Acquire) {
            return Ok(CommitOutcome::RolledBack);
        }
        match self.commit() {
            Ok(seq) => Ok(CommitOutcome::Committed(seq)),
            Err(StoreError::CommitUncertain(_)) => Ok(CommitOutcome::Uncertain),
            Err(err) => Err(err),
        }
    }

    /// Atomically commits staged mutations together with an idempotency receipt in `__slime_idempotency__`.
    /// Re-executing with the same `(key, payload_hash)` discards staged writes and replays the exact
    /// original receipt; reusing `key` with a different `payload_hash` returns `Conflict`.
    pub fn commit_idempotent(
        mut self,
        key: &[u8],
        payload_hash: [u8; 32],
        response: Vec<u8>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<IdempotencyOutcome, StoreError> {
        if let Some(raw) = self.store.get(IDEMPOTENCY_TABLE, key)? {
            let (stored_hash, wal_seq, stored_resp) = decode_idempotency_row(&raw)?;
            if stored_hash == payload_hash {
                return Ok(IdempotencyOutcome::Replayed {
                    wal_seq,
                    response: stored_resp,
                });
            }
            return Ok(IdempotencyOutcome::Conflict);
        }
        if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(StoreError::InvalidState("transaction cancelled before commit".into()));
        }
        let next_seq = self
            .store
            .durable_seq
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidState("WAL sequence overflow".into()))?;
        let mut receipt_row = Vec::with_capacity(40 + response.len());
        receipt_row.extend_from_slice(&payload_hash);
        receipt_row.extend_from_slice(&next_seq.to_le_bytes());
        receipt_row.extend_from_slice(&response);
        self.put(IDEMPOTENCY_TABLE, key.to_vec(), receipt_row);
        let wal_seq = self.commit()?;
        Ok(IdempotencyOutcome::Created { wal_seq, response })
    }

    /// Explicitly discards all staged writes.
    pub fn rollback(self) {}
}

impl<F: StoreFs> Drop for Tx<'_, F> {
    fn drop(&mut self) {
        if !self.committed {
            self.ops.clear();
            self.staged.clear();
            self.staged_row_counters.clear();
        }
    }
}

fn validate_index_ident(table: &str, index_name: &str) -> Result<(), StoreError> {
    if table.is_empty() || index_name.is_empty() || table.contains('\0') || index_name.contains('\0') {
        return Err(StoreError::InvalidState(
            "table and index names must be non-empty and contain no NUL".into(),
        ));
    }
    Ok(())
}

fn encode_index_reg_key(table: &str, index_name: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(table.len() + 1 + index_name.len());
    k.extend_from_slice(table.as_bytes());
    k.push(0);
    k.extend_from_slice(index_name.as_bytes());
    k
}

fn encode_index_rev_key(table: &str, index_name: &str, pk: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(table.len() + index_name.len() + 2 + pk.len());
    k.extend_from_slice(table.as_bytes());
    k.push(0);
    k.extend_from_slice(index_name.as_bytes());
    k.push(0);
    k.extend_from_slice(pk);
    k
}

fn encode_index_fwd_prefix(table: &str, index_name: &str, idx_key: &[u8]) -> Result<Vec<u8>, StoreError> {
    let iklen = u32::try_from(idx_key.len())
        .map_err(|_| StoreError::InvalidState("index key exceeds u32::MAX".into()))?;
    let mut k = Vec::with_capacity(table.len() + index_name.len() + 6 + idx_key.len());
    k.extend_from_slice(table.as_bytes());
    k.push(0);
    k.extend_from_slice(index_name.as_bytes());
    k.push(0);
    k.extend_from_slice(&iklen.to_be_bytes());
    k.extend_from_slice(idx_key);
    Ok(k)
}

fn encode_index_fwd_key(
    table: &str,
    index_name: &str,
    idx_key: &[u8],
    pk: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let mut k = encode_index_fwd_prefix(table, index_name, idx_key)?;
    k.extend_from_slice(pk);
    Ok(k)
}

fn decode_idempotency_row(bytes: &[u8]) -> Result<([u8; 32], u64, Vec<u8>), StoreError> {
    if bytes.len() < 40 {
        return Err(StoreError::Corrupt("truncated idempotency receipt".into()));
    }
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&bytes[..32]);
    let seq = u64::from_le_bytes(bytes[32..40].try_into().expect("8B"));
    Ok((hash, seq, bytes[40..].to_vec()))
}

fn apply_ops(overlay: &mut BTreeMap<(String, Vec<u8>), Option<Vec<u8>>>, ops: &[WalOp]) {
    for op in ops {
        match op {
            WalOp::Put { table, key, value } => {
                overlay.insert((table.clone(), key.clone()), Some(value.clone()));
            }
            WalOp::Delete { table, key } => {
                overlay.insert((table.clone(), key.clone()), None);
            }
        }
    }
}

fn bump_row_counter(counters: &mut BTreeMap<String, u64>, table: &str, key: &[u8]) {
    if key.len() == 8 {
        let id = u64::from_be_bytes(key.try_into().expect("8B"));
        let slot = counters.entry(table.to_owned()).or_insert(0);
        if id > *slot {
            *slot = id;
        }
    }
}
