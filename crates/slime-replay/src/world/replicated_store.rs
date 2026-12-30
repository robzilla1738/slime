//! Real N-node (`N=1,3,5`) Raft-like replicated KV store communicating strictly
//! via checksummed wire frames over [`SimNetwork`], persisting strictly via
//! `SimDisk` files (`meta.bin`, `wal.log`, `snap.bin`), and reading time strictly
//! via [`NodeClock`].
//!
//! Includes 10 genuinely distinct protocol/storage bugs ([`StoreBug`]) injected
//! **inside the service implementation itself** (zero simulator/oracle cheating)
//! and an independent [`StoreOracle`] enforcing safety, durability, checksum
//! integrity, vote uniqueness, idempotency, and linearizable reads.

use std::collections::{BTreeMap, BTreeSet};

use crate::sim::world::disk::SimDisk;
use crate::sim::world::engine::{
    ServiceContext, SimService, World, WorldConfig, WorldFailure, WorldFaultProfile, WorldMetrics,
};
use crate::sim::world::network::NetEvent;
use crate::sim::world::{fnv1a_u32, NodeId, WorldError};

/// Number of KV keys maintained by the replicated store.
pub const NUM_KEYS: usize = 8;
const RPC_PORT: u16 = 9001;
const WIRE_MAGIC: &[u8; 4] = b"RFS1";
const WAL_MAGIC: &[u8; 4] = b"WAL1";
const META_MAGIC: &[u8; 4] = b"MET1";
const SNAP_MAGIC: &[u8; 4] = b"SNP1";

const TIMER_ELECTION: u64 = 1;
const TIMER_HEARTBEAT: u64 = 2;
const TIMER_RECOVER: u64 = 3;

const WAL_FRAME_LEN: usize = 45; // 4 magic + 8 term + 8 index + 1 tag + 4 key + 8 val + 8 req_id + 4 crc
const META_FILE_LEN: usize = 21; // 4 magic + 8 term + 1 has_vote + 4 voted_for + 4 crc

/// Ten genuinely distinct planted defects inside [`ReplicatedStoreNode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreBug {
    SkipFsyncBeforeAck,
    SkipWalChecksum,
    AckWithoutQuorum,
    WallClockLeaseRead,
    NonIdempotentRetry,
    IgnoreTermCheck,
    ForgetVotedForOnCrash,
    IgnoreDiskWriteError,
    FollowerServesStaleRead,
    NonAtomicSnapshotNoSyncDir,
}

impl StoreBug {
    pub fn all() -> [StoreBug; 10] {
        [
            Self::SkipFsyncBeforeAck,
            Self::SkipWalChecksum,
            Self::AckWithoutQuorum,
            Self::WallClockLeaseRead,
            Self::NonIdempotentRetry,
            Self::IgnoreTermCheck,
            Self::ForgetVotedForOnCrash,
            Self::IgnoreDiskWriteError,
            Self::FollowerServesStaleRead,
            Self::NonAtomicSnapshotNoSyncDir,
        ]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::SkipFsyncBeforeAck => "skip_fsync_before_ack",
            Self::SkipWalChecksum => "skip_wal_checksum",
            Self::AckWithoutQuorum => "ack_without_quorum",
            Self::WallClockLeaseRead => "wall_clock_lease_read",
            Self::NonIdempotentRetry => "non_idempotent_retry",
            Self::IgnoreTermCheck => "ignore_term_check",
            Self::ForgetVotedForOnCrash => "forget_voted_for_on_crash",
            Self::IgnoreDiskWriteError => "ignore_disk_write_error",
            Self::FollowerServesStaleRead => "follower_serves_stale_read",
            Self::NonAtomicSnapshotNoSyncDir => "non_atomic_snapshot_no_sync_dir",
        }
    }
}

/// Client operation replicated by the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreOp {
    Put { key: u32, val: u64, req_id: u64 },
    Add { key: u32, delta: u64, req_id: u64 },
    Get { key: u32, req_id: u64 },
    Noop { req_id: u64 },
}

impl StoreOp {
    pub fn req_id(self) -> u64 {
        match self {
            Self::Put { req_id, .. }
            | Self::Add { req_id, .. }
            | Self::Get { req_id, .. }
            | Self::Noop { req_id } => req_id,
        }
    }

    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(21);
        match self {
            Self::Put { key, val, req_id } => {
                out.push(0);
                out.extend_from_slice(&key.to_le_bytes());
                out.extend_from_slice(&val.to_le_bytes());
                out.extend_from_slice(&req_id.to_le_bytes());
            }
            Self::Add { key, delta, req_id } => {
                out.push(1);
                out.extend_from_slice(&key.to_le_bytes());
                out.extend_from_slice(&delta.to_le_bytes());
                out.extend_from_slice(&req_id.to_le_bytes());
            }
            Self::Get { key, req_id } => {
                out.push(2);
                out.extend_from_slice(&key.to_le_bytes());
                out.extend_from_slice(&0u64.to_le_bytes());
                out.extend_from_slice(&req_id.to_le_bytes());
            }
            Self::Noop { req_id } => {
                out.push(3);
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u64.to_le_bytes());
                out.extend_from_slice(&req_id.to_le_bytes());
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 21 {
            return None;
        }
        let key = u32::from_le_bytes(bytes[1..5].try_into().ok()?);
        let val = u64::from_le_bytes(bytes[5..13].try_into().ok()?);
        let req_id = u64::from_le_bytes(bytes[13..21].try_into().ok()?);
        if bytes[0] != 3 && key as usize >= NUM_KEYS {
            return None;
        }
        match bytes[0] {
            0 => Some(Self::Put { key, val, req_id }),
            1 => Some(Self::Add { key, delta: val, req_id }),
            2 => Some(Self::Get { key, req_id }),
            3 => Some(Self::Noop { req_id }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogEntry {
    term: u64,
    index: u64,
    op: StoreOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClientResp {
    WriteOk { req_id: u64, index: u64, term: u64, val: u64 },
    ReadOk { req_id: u64, val: u64, term: u64, from_node: NodeId },
    NotLeader { req_id: u64, hint: Option<NodeId> },
    RetryableError { req_id: u64 },
}

impl ClientResp {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        match *self {
            Self::WriteOk { req_id, index, term, val } => {
                out.push(0);
                out.extend_from_slice(&req_id.to_le_bytes());
                out.extend_from_slice(&index.to_le_bytes());
                out.extend_from_slice(&term.to_le_bytes());
                out.extend_from_slice(&val.to_le_bytes());
            }
            Self::ReadOk { req_id, val, term, from_node } => {
                out.push(1);
                out.extend_from_slice(&req_id.to_le_bytes());
                out.extend_from_slice(&val.to_le_bytes());
                out.extend_from_slice(&term.to_le_bytes());
                out.extend_from_slice(&from_node.to_le_bytes());
            }
            Self::NotLeader { req_id, hint } => {
                out.push(2);
                out.extend_from_slice(&req_id.to_le_bytes());
                out.push(u8::from(hint.is_some()));
                out.extend_from_slice(&hint.unwrap_or(0).to_le_bytes());
            }
            Self::RetryableError { req_id } => {
                out.push(3);
                out.extend_from_slice(&req_id.to_le_bytes());
            }
        }
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let tag = *bytes.first()?;
        let req_id = u64::from_le_bytes(bytes.get(1..9)?.try_into().ok()?);
        match tag {
            0 => Some(Self::WriteOk {
                req_id,
                index: u64::from_le_bytes(bytes.get(9..17)?.try_into().ok()?),
                term: u64::from_le_bytes(bytes.get(17..25)?.try_into().ok()?),
                val: u64::from_le_bytes(bytes.get(25..33)?.try_into().ok()?),
            }),
            1 => Some(Self::ReadOk {
                req_id,
                val: u64::from_le_bytes(bytes.get(9..17)?.try_into().ok()?),
                term: u64::from_le_bytes(bytes.get(17..25)?.try_into().ok()?),
                from_node: u32::from_le_bytes(bytes.get(25..29)?.try_into().ok()?),
            }),
            2 => {
                let has = *bytes.get(9)? != 0;
                let h = u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?);
                Some(Self::NotLeader {
                    req_id,
                    hint: has.then_some(h),
                })
            }
            3 => Some(Self::RetryableError { req_id }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum Rpc {
    RequestVote {
        term: u64,
        candidate: NodeId,
        last_index: u64,
        last_term: u64,
    },
    VoteResp {
        term: u64,
        voter: NodeId,
        granted: bool,
    },
    AppendEntries {
        term: u64,
        leader: NodeId,
        prev_index: u64,
        prev_term: u64,
        entries: Vec<LogEntry>,
        leader_commit: u64,
    },
    AppendResp {
        term: u64,
        follower: NodeId,
        match_index: u64,
        success: bool,
    },
    ReadIndexReq {
        term: u64,
        leader: NodeId,
        seq: u64,
    },
    ReadIndexResp {
        term: u64,
        follower: NodeId,
        seq: u64,
        ok: bool,
    },
    InstallSnapshot {
        term: u64,
        leader: NodeId,
        base_index: u64,
        base_term: u64,
        kv: [u64; NUM_KEYS],
        dedup_max: u64,
        dedup_tail: Vec<u64>,
    },
}

fn encode_rpc(rpc: &Rpc) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    b.extend_from_slice(WIRE_MAGIC);
    match rpc {
        Rpc::RequestVote { term, candidate, last_index, last_term } => {
            b.push(0);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&candidate.to_le_bytes());
            b.extend_from_slice(&last_index.to_le_bytes());
            b.extend_from_slice(&last_term.to_le_bytes());
        }
        Rpc::VoteResp { term, voter, granted } => {
            b.push(1);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&voter.to_le_bytes());
            b.push(u8::from(*granted));
        }
        Rpc::AppendEntries { term, leader, prev_index, prev_term, entries, leader_commit } => {
            b.push(2);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&leader.to_le_bytes());
            b.extend_from_slice(&prev_index.to_le_bytes());
            b.extend_from_slice(&prev_term.to_le_bytes());
            b.extend_from_slice(&leader_commit.to_le_bytes());
            b.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for e in entries {
                b.extend_from_slice(&e.term.to_le_bytes());
                b.extend_from_slice(&e.index.to_le_bytes());
                b.extend_from_slice(&e.op.encode());
            }
        }
        Rpc::AppendResp { term, follower, match_index, success } => {
            b.push(3);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&follower.to_le_bytes());
            b.extend_from_slice(&match_index.to_le_bytes());
            b.push(u8::from(*success));
        }
        Rpc::ReadIndexReq { term, leader, seq } => {
            b.push(4);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&leader.to_le_bytes());
            b.extend_from_slice(&seq.to_le_bytes());
        }
        Rpc::ReadIndexResp { term, follower, seq, ok } => {
            b.push(5);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&follower.to_le_bytes());
            b.extend_from_slice(&seq.to_le_bytes());
            b.push(u8::from(*ok));
        }
        Rpc::InstallSnapshot { term, leader, base_index, base_term, kv, dedup_max, dedup_tail } => {
            b.push(6);
            b.extend_from_slice(&term.to_le_bytes());
            b.extend_from_slice(&leader.to_le_bytes());
            b.extend_from_slice(&base_index.to_le_bytes());
            b.extend_from_slice(&base_term.to_le_bytes());
            for v in kv {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&dedup_max.to_le_bytes());
            b.extend_from_slice(&(dedup_tail.len() as u32).to_le_bytes());
            for r in dedup_tail {
                b.extend_from_slice(&r.to_le_bytes());
            }
        }
    }
    let crc = fnv1a_u32(&b);
    b.extend_from_slice(&crc.to_le_bytes());
    b
}

fn decode_rpc(bytes: &[u8]) -> Option<Rpc> {
    if bytes.len() < 9 || &bytes[0..4] != WIRE_MAGIC {
        return None;
    }
    let body = &bytes[..bytes.len() - 4];
    let got_crc = u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().ok()?);
    if fnv1a_u32(body) != got_crc {
        return None;
    }
    let mut pos = 5usize;
    let take = |pos: &mut usize, n: usize| -> Option<&[u8]> {
        let end = pos.checked_add(n)?;
        let s = body.get(*pos..end)?;
        *pos = end;
        Some(s)
    };
    let tu64 = |pos: &mut usize| -> Option<u64> { Some(u64::from_le_bytes(take(pos, 8)?.try_into().ok()?)) };
    let tu32 = |pos: &mut usize| -> Option<u32> { Some(u32::from_le_bytes(take(pos, 4)?.try_into().ok()?)) };
    let tbool = |pos: &mut usize| -> Option<bool> {
        match take(pos, 1)?[0] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    };
    match body[4] {
        0 => Some(Rpc::RequestVote {
            term: tu64(&mut pos)?,
            candidate: tu32(&mut pos)?,
            last_index: tu64(&mut pos)?,
            last_term: tu64(&mut pos)?,
        }),
        1 => Some(Rpc::VoteResp {
            term: tu64(&mut pos)?,
            voter: tu32(&mut pos)?,
            granted: tbool(&mut pos)?,
        }),
        2 => {
            let term = tu64(&mut pos)?;
            let leader = tu32(&mut pos)?;
            let prev_index = tu64(&mut pos)?;
            let prev_term = tu64(&mut pos)?;
            let leader_commit = tu64(&mut pos)?;
            let cnt = tu32(&mut pos)? as usize;
            if cnt > 256 {
                return None;
            }
            let mut entries = Vec::with_capacity(cnt);
            for _ in 0..cnt {
                let et = tu64(&mut pos)?;
                let ei = tu64(&mut pos)?;
                let op = StoreOp::decode(take(&mut pos, 21)?)?;
                entries.push(LogEntry { term: et, index: ei, op });
            }
            Some(Rpc::AppendEntries { term, leader, prev_index, prev_term, entries, leader_commit })
        }
        3 => Some(Rpc::AppendResp {
            term: tu64(&mut pos)?,
            follower: tu32(&mut pos)?,
            match_index: tu64(&mut pos)?,
            success: tbool(&mut pos)?,
        }),
        4 => Some(Rpc::ReadIndexReq {
            term: tu64(&mut pos)?,
            leader: tu32(&mut pos)?,
            seq: tu64(&mut pos)?,
        }),
        5 => Some(Rpc::ReadIndexResp {
            term: tu64(&mut pos)?,
            follower: tu32(&mut pos)?,
            seq: tu64(&mut pos)?,
            ok: tbool(&mut pos)?,
        }),
        6 => {
            let term = tu64(&mut pos)?;
            let leader = tu32(&mut pos)?;
            let base_index = tu64(&mut pos)?;
            let base_term = tu64(&mut pos)?;
            let mut kv = [0u64; NUM_KEYS];
            for slot in &mut kv {
                *slot = tu64(&mut pos)?;
            }
            let dedup_max = tu64(&mut pos)?;
            let dlen = tu32(&mut pos)? as usize;
            if dlen > 1024 {
                return None;
            }
            let mut dedup_tail = Vec::with_capacity(dlen);
            for _ in 0..dlen {
                dedup_tail.push(tu64(&mut pos)?);
            }
            Some(Rpc::InstallSnapshot { term, leader, base_index, base_term, kv, dedup_max, dedup_tail })
        }
        _ => None,
    }
}

fn encode_meta(term: u64, voted_for: Option<NodeId>) -> [u8; META_FILE_LEN] {
    let mut buf = [0u8; META_FILE_LEN];
    buf[0..4].copy_from_slice(META_MAGIC);
    buf[4..12].copy_from_slice(&term.to_le_bytes());
    buf[12] = u8::from(voted_for.is_some());
    buf[13..17].copy_from_slice(&voted_for.unwrap_or(0).to_le_bytes());
    let crc = fnv1a_u32(&buf[0..17]);
    buf[17..21].copy_from_slice(&crc.to_le_bytes());
    buf
}

fn decode_meta(bytes: &[u8]) -> Option<(u64, Option<NodeId>)> {
    if bytes.len() != META_FILE_LEN || &bytes[0..4] != META_MAGIC {
        return None;
    }
    if fnv1a_u32(&bytes[0..17]) != u32::from_le_bytes(bytes[17..21].try_into().ok()?) {
        return None;
    }
    let term = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    let voted_for = match bytes[12] {
        0 => None,
        1 => Some(u32::from_le_bytes(bytes[13..17].try_into().ok()?)),
        _ => return None,
    };
    Some((term, voted_for))
}

fn encode_wal_frame(entry: LogEntry) -> [u8; WAL_FRAME_LEN] {
    let mut buf = [0u8; WAL_FRAME_LEN];
    buf[0..4].copy_from_slice(WAL_MAGIC);
    buf[4..12].copy_from_slice(&entry.term.to_le_bytes());
    buf[12..20].copy_from_slice(&entry.index.to_le_bytes());
    buf[20..41].copy_from_slice(&entry.op.encode());
    let crc = fnv1a_u32(&buf[0..41]);
    buf[41..45].copy_from_slice(&crc.to_le_bytes());
    buf
}

fn read_u32_le(slice: &[u8]) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&slice[..4]);
    u32::from_le_bytes(b)
}

fn read_u64_le(slice: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&slice[..8]);
    u64::from_le_bytes(b)
}

fn decode_wal(bytes: &[u8], verify_crc: bool) -> (Vec<LogEntry>, bool) {
    let mut out = Vec::new();
    let mut saw_corrupt = false;
    let mut pos = 0usize;
    while pos + WAL_FRAME_LEN <= bytes.len() {
        let frame = &bytes[pos..pos + WAL_FRAME_LEN];
        let magic_ok = &frame[0..4] == WAL_MAGIC;
        let crc_ok = fnv1a_u32(&frame[0..41]) == read_u32_le(&frame[41..45]);
        if verify_crc && (!magic_ok || !crc_ok) {
            saw_corrupt = true;
            break;
        }
        if !magic_ok || !crc_ok {
            saw_corrupt = true;
        }
        let term = read_u64_le(&frame[4..12]);
        let index = read_u64_le(&frame[12..20]);
        let op = StoreOp::decode(&frame[20..41]).unwrap_or(StoreOp::Put {
            key: 0,
            val: read_u64_le(&frame[25..33]),
            req_id: read_u64_le(&frame[33..41]),
        });
        out.push(LogEntry { term, index, op });
        pos += WAL_FRAME_LEN;
    }
    if pos < bytes.len() {
        saw_corrupt = true;
    }
    (out, saw_corrupt)
}

fn encode_snapshot(
    base_index: u64,
    base_term: u64,
    kv: &[u64; NUM_KEYS],
    dedup_max: u64,
    dedup_tail: &BTreeSet<u64>,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + 16 + NUM_KEYS * 8 + 12 + dedup_tail.len() * 8 + 4);
    b.extend_from_slice(SNAP_MAGIC);
    b.extend_from_slice(&base_index.to_le_bytes());
    b.extend_from_slice(&base_term.to_le_bytes());
    for v in kv {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&dedup_max.to_le_bytes());
    b.extend_from_slice(&(dedup_tail.len() as u32).to_le_bytes());
    for &r in dedup_tail {
        b.extend_from_slice(&r.to_le_bytes());
    }
    let crc = fnv1a_u32(&b);
    b.extend_from_slice(&crc.to_le_bytes());
    b
}

#[allow(clippy::type_complexity)]
fn decode_snapshot(
    bytes: &[u8],
    verify_crc: bool,
) -> Option<(u64, u64, [u64; NUM_KEYS], u64, BTreeSet<u64>, bool)> {
    let min_len = 4 + 16 + NUM_KEYS * 8 + 12 + 4;
    if bytes.len() < min_len {
        return None;
    }
    let body = &bytes[..bytes.len() - 4];
    let crc_ok = &bytes[0..4] == SNAP_MAGIC
        && fnv1a_u32(body) == u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().ok()?);
    if verify_crc && !crc_ok {
        return None;
    }
    let mut pos = 4usize;
    let base_index = u64::from_le_bytes(body.get(pos..pos + 8)?.try_into().ok()?);
    pos += 8;
    let base_term = u64::from_le_bytes(body.get(pos..pos + 8)?.try_into().ok()?);
    pos += 8;
    let mut kv = [0u64; NUM_KEYS];
    for slot in &mut kv {
        *slot = u64::from_le_bytes(body.get(pos..pos + 8)?.try_into().ok()?);
        pos += 8;
    }
    let dedup_max = u64::from_le_bytes(body.get(pos..pos + 8)?.try_into().ok()?);
    pos += 8;
    let dlen = u32::from_le_bytes(body.get(pos..pos + 4)?.try_into().ok()?) as usize;
    pos += 4;
    if dlen > 4096 {
        return None;
    }
    let mut tail = BTreeSet::new();
    for _ in 0..dlen {
        if let Some(sl) = body.get(pos..pos + 8) {
            tail.insert(u64::from_le_bytes(sl.try_into().ok()?));
            pos += 8;
        }
    }
    Some((base_index, base_term, kv, dedup_max, tail, !crc_ok))
}

fn check_disk_durable_req(disk: &SimDisk, req_id: u64) -> bool {
    if let Some(wb) = disk.oracle_durable_bytes("wal.log") {
        let mut pos = 0usize;
        while pos + WAL_FRAME_LEN <= wb.len() {
            let frame = &wb[pos..pos + WAL_FRAME_LEN];
            let ok = &frame[0..4] == WAL_MAGIC
                && fnv1a_u32(&frame[0..41]) == read_u32_le(&frame[41..45]);
            if ok && read_u64_le(&frame[33..41]) == req_id {
                return true;
            }
            pos += WAL_FRAME_LEN;
        }
    }
    if let Some(sb) = disk.oracle_durable_bytes("snap.bin") {
        if let Some((_, _, _, dmax, tail, corrupt)) = decode_snapshot(sb, true) {
            if !corrupt && (req_id <= dmax || tail.contains(&req_id)) {
                return true;
            }
        }
    }
    false
}

/// Configuration for running a replicated KV store simulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConfig {
    pub node_count: usize,
    pub seed: u64,
    pub max_virtual_ns: u64,
    pub max_events: usize,
    pub client_ops: usize,
    pub client_interval_ns: u64,
    pub snapshot_every: u64,
    pub fault_profile: WorldFaultProfile,
    pub scripted_faults: Vec<crate::sim::world::WorldFault>,
    pub use_only_script: bool,
    pub bug: Option<StoreBug>,
    /// Bounded history mode for multi-hour A22 soaks (keeps oracle memory flat).
    pub bounded_soak_oracle: bool,
}

impl StoreConfig {
    pub fn new(node_count: usize, seed: u64, bug: Option<StoreBug>) -> Self {
        Self {
            node_count,
            seed,
            max_virtual_ns: 60_000_000_000, // 60 s virtual time
            max_events: 100_000,
            client_ops: 80,
            client_interval_ns: 80_000_000, // 80 ms
            snapshot_every: 24,
            fault_profile: WorldFaultProfile::default(),
            scripted_faults: Vec::new(),
            use_only_script: false,
            bug,
            bounded_soak_oracle: false,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingRead {
    req_id: u64,
    key: u32,
    term: u64,
    acks: BTreeSet<NodeId>,
}

/// One isolated replicated KV store service node.
pub struct ReplicatedStoreNode {
    pub node_id: NodeId,
    node_count: usize,
    bug: Option<StoreBug>,
    snapshot_every: u64,
    // Persistent state mirrored in memory (loaded strictly from SimDisk on restart).
    pub term: u64,
    pub voted_for: Option<NodeId>,
    pub base_index: u64,
    pub base_term: u64,
    pub log: Vec<LogEntry>,
    pub kv: [u64; NUM_KEYS],
    dedup_max: u64,
    dedup_tail: BTreeSet<u64>,
    // Volatile consensus state.
    pub is_leader: bool,
    pub leader_hint: Option<NodeId>,
    pub commit_index: u64,
    pub last_applied: u64,
    votes_received: BTreeSet<NodeId>,
    match_index: Vec<u64>,
    next_index: Vec<u64>,
    last_heartbeat_mono_ns: u64,
    lease_until_wall_ns: i64,
    next_read_seq: u64,
    pending_reads: BTreeMap<u64, PendingRead>,
    // Local telemetry observed by the independent oracle.
    pub loaded_corrupt_wal: bool,
    pub loaded_corrupt_snap: bool,
    pub bad_disk_write_acked: bool,
    pub last_vote_cast: Option<(u64, NodeId)>,
    pub last_elected_leader_term: Option<u64>,
    pub applied_log: Vec<LogEntry>,
    pub double_applied_req: Option<u64>,
    pub snapshot_lost_commit: bool,
    recovery_blocked: bool,
    needs_snapshot_repair: bool,
    pending_client_writes: BTreeMap<u64, u64>, // index -> req_id
    compact_in_progress_applied: u64,
}

impl ReplicatedStoreNode {
    pub fn new(node_id: NodeId, node_count: usize, bug: Option<StoreBug>, snapshot_every: u64) -> Self {
        Self {
            node_id,
            node_count,
            bug,
            snapshot_every: snapshot_every.max(4),
            term: 0,
            voted_for: None,
            base_index: 0,
            base_term: 0,
            log: Vec::new(),
            kv: [0u64; NUM_KEYS],
            dedup_max: 0,
            dedup_tail: BTreeSet::new(),
            is_leader: false,
            leader_hint: None,
            commit_index: 0,
            last_applied: 0,
            votes_received: BTreeSet::new(),
            match_index: vec![0; node_count],
            next_index: vec![1; node_count],
            last_heartbeat_mono_ns: 0,
            lease_until_wall_ns: 0,
            next_read_seq: 1,
            pending_reads: BTreeMap::new(),
            loaded_corrupt_wal: false,
            loaded_corrupt_snap: false,
            bad_disk_write_acked: false,
            last_vote_cast: None,
            last_elected_leader_term: None,
            applied_log: Vec::new(),
            double_applied_req: None,
            snapshot_lost_commit: false,
            recovery_blocked: false,
            needs_snapshot_repair: false,
            pending_client_writes: BTreeMap::new(),
            compact_in_progress_applied: 0,
        }
    }

    fn quorum(&self) -> usize {
        self.node_count / 2 + 1
    }

    fn last_index(&self) -> u64 {
        self.log.last().map_or(self.base_index, |e| e.index)
    }

    fn last_term(&self) -> u64 {
        self.log.last().map_or(self.base_term, |e| e.term)
    }

    fn term_at(&self, index: u64) -> Option<u64> {
        if index == self.base_index {
            return Some(self.base_term);
        }
        if index < self.base_index {
            return None;
        }
        let off = (index - self.base_index - 1) as usize;
        self.log.get(off).map(|e| e.term)
    }

    fn has_seen_req(&self, req_id: u64) -> bool {
        req_id <= self.dedup_max || self.dedup_tail.contains(&req_id)
    }

    fn mark_seen_req(&mut self, req_id: u64) {
        if req_id > self.dedup_max {
            self.dedup_tail.insert(req_id);
            while self.dedup_tail.first().is_some_and(|&r| r == self.dedup_max + 1) {
                self.dedup_max += 1;
                self.dedup_tail.remove(&self.dedup_max);
            }
            // Keep dedup_tail bounded during massive multi-hour soaks by folding contiguous prefixes.
            while self.dedup_tail.len() > 512 {
                if let Some(&smallest) = self.dedup_tail.first() {
                    self.dedup_max = self.dedup_max.max(smallest);
                    self.dedup_tail.remove(&smallest);
                } else {
                    break;
                }
            }
        }
    }

    fn persist_meta(&mut self, disk: &mut SimDisk, force_sync: bool) -> bool {
        let bytes = encode_meta(self.term, self.voted_for);
        if force_sync {
            disk.write_atomic("meta.bin", &bytes).is_ok()
        } else {
            disk.write_truncate("meta.bin", &bytes).is_ok()
        }
    }

    fn append_wal(&mut self, disk: &mut SimDisk, entry: LogEntry) -> Result<(), ()> {
        let frame = encode_wal_frame(entry);
        if disk.append("wal.log", &frame).is_err() {
            return Err(());
        }
        if self.bug != Some(StoreBug::SkipFsyncBeforeAck) && disk.fsync("wal.log").is_err() {
            return Err(());
        }
        Ok(())
    }

    fn rewrite_wal_from_log(&self, disk: &mut SimDisk) -> bool {
        let mut buf = Vec::with_capacity(self.log.len() * WAL_FRAME_LEN);
        for &e in &self.log {
            buf.extend_from_slice(&encode_wal_frame(e));
        }
        disk.write_atomic("wal.log", &buf).is_ok()
    }

    fn maybe_compact(&mut self, disk: &mut SimDisk) {
        if self.last_applied < self.base_index.saturating_add(self.snapshot_every) {
            return;
        }
        let new_base = self.last_applied;
        let Some(new_base_term) = self.term_at(new_base) else {
            return;
        };
        let snap_bytes = encode_snapshot(new_base, new_base_term, &self.kv, self.dedup_max, &self.dedup_tail);
        if self.bug == Some(StoreBug::NonAtomicSnapshotNoSyncDir) {
            // Defect: overwrites snap.bin directly without temp file, fsync, rename, or sync_dir!
            let _ = disk.write_truncate("snap.bin", &snap_bytes);
            self.base_index = new_base;
            self.base_term = new_base_term;
            self.log.retain(|e| e.index > new_base);
            self.compact_in_progress_applied = new_base;
            return;
        }
        if disk.write_atomic("snap.bin", &snap_bytes).is_ok() {
            self.base_index = new_base;
            self.base_term = new_base_term;
            self.log.retain(|e| e.index > new_base);
            let _ = self.rewrite_wal_from_log(disk);
        }
    }

    fn apply_committed(&mut self, ctx: &mut ServiceContext<'_>) {
        while self.last_applied < self.commit_index && self.last_applied < self.last_index() {
            let idx = self.last_applied + 1;
            if idx <= self.base_index {
                self.last_applied = self.base_index;
                continue;
            }
            let off = (idx - self.base_index - 1) as usize;
            let Some(entry) = self.log.get(off).copied() else {
                break;
            };
            self.last_applied = idx;
            let val = match entry.op {
                StoreOp::Put { key, val, req_id } => {
                    self.kv[key as usize] = val;
                    self.mark_seen_req(req_id);
                    val
                }
                StoreOp::Add { key, delta, req_id } => {
                    if self.bug == Some(StoreBug::NonIdempotentRetry) || !self.has_seen_req(req_id) {
                        self.kv[key as usize] = self.kv[key as usize].wrapping_add(delta);
                    }
                    self.mark_seen_req(req_id);
                    self.kv[key as usize]
                }
                StoreOp::Get { key, .. } => self.kv[key as usize],
                StoreOp::Noop { .. } => 0,
            };
            self.applied_log.push(entry);
            if self.applied_log.len() > 256 {
                self.applied_log.drain(..128);
            }
            if let Some(req_id) = self.pending_client_writes.remove(&idx) {
                if self.is_leader {
                    let resp = ClientResp::WriteOk {
                        req_id,
                        index: idx,
                        term: entry.term,
                        val,
                    };
                    ctx.ack_client(req_id, resp.encode());
                }
            }
        }
        self.maybe_compact(ctx.disk);
    }

    fn step_down(&mut self, new_term: u64, disk: &mut SimDisk) -> bool {
        if new_term > self.term {
            let old_term = self.term;
            let old_vote = self.voted_for;
            self.term = new_term;
            self.voted_for = None;
            if !self.persist_meta(disk, true) {
                // Hard state must persist before acknowledging a higher term!
                self.term = old_term;
                self.voted_for = old_vote;
                return false;
            }
            self.is_leader = false;
            self.votes_received.clear();
            self.pending_reads.clear();
            self.pending_client_writes.clear();
        }
        true
    }

    fn schedule_election_timer(&self, ctx: &mut ServiceContext<'_>) {
        // Randomized 150..300 ms election timeout to avoid split votes.
        let delay = 150_000_000 + ctx.rng.gen_range_u64(150_000_000);
        ctx.set_timer(delay, TIMER_ELECTION);
    }

    fn become_leader(&mut self, ctx: &mut ServiceContext<'_>) {
        self.is_leader = true;
        self.leader_hint = Some(self.node_id);
        self.last_elected_leader_term = Some(self.term);
        self.last_heartbeat_mono_ns = ctx.mono_ns();
        self.lease_until_wall_ns = ctx.wall_ns().saturating_add(400_000_000); // 400 ms wall lease
        // Raft §8 barrier: append a no-op entry in the new term so prior-term committed entries
        // are guaranteed committed and applied before ReadIndex serves client reads.
        let noop_req = 0x8000_0000_0000_0000 | (self.term << 8) | u64::from(self.node_id);
        let noop = LogEntry {
            term: self.term,
            index: self.last_index() + 1,
            op: StoreOp::Noop { req_id: noop_req },
        };
        if self.append_wal(ctx.disk, noop).is_ok() {
            self.log.push(noop);
        }
        let next = self.last_index() + 1;
        for i in 0..self.node_count {
            self.next_index[i] = next;
            self.match_index[i] = if i == self.node_id as usize { self.last_index() } else { 0 };
        }
        if self.quorum() == 1 {
            self.advance_leader_commit(ctx);
        } else {
            self.broadcast_append(ctx);
        }
        ctx.set_timer(50_000_000, TIMER_HEARTBEAT);
    }

    fn start_election(&mut self, ctx: &mut ServiceContext<'_>) {
        let old_term = self.term;
        let old_vote = self.voted_for;
        // Persist new term durably first; ForgetVotedForOnCrash omits fsync on the vote itself.
        self.term = self.term.saturating_add(1);
        self.voted_for = None;
        if !self.persist_meta(ctx.disk, true) {
            self.term = old_term;
            self.voted_for = old_vote;
            self.schedule_election_timer(ctx);
            return;
        }
        self.voted_for = Some(self.node_id);
        let sync_vote = self.bug != Some(StoreBug::ForgetVotedForOnCrash);
        if !self.persist_meta(ctx.disk, sync_vote) {
            self.voted_for = None;
            self.schedule_election_timer(ctx);
            return;
        }
        self.is_leader = false;
        self.votes_received.clear();
        self.votes_received.insert(self.node_id);
        self.last_vote_cast = Some((self.term, self.node_id));

        if self.votes_received.len() >= self.quorum() {
            self.become_leader(ctx);
            return;
        }
        let msg = encode_rpc(&Rpc::RequestVote {
            term: self.term,
            candidate: self.node_id,
            last_index: self.last_index(),
            last_term: self.last_term(),
        });
        for peer in 0..self.node_count as NodeId {
            if peer != self.node_id {
                ctx.send(peer, RPC_PORT, msg.clone());
            }
        }
        self.schedule_election_timer(ctx);
    }

    fn broadcast_append(&mut self, ctx: &mut ServiceContext<'_>) {
        self.lease_until_wall_ns = ctx.wall_ns().saturating_add(400_000_000);
        for peer in 0..self.node_count {
            if peer == self.node_id as usize {
                continue;
            }
            let ni = self.next_index[peer].max(1);
            if ni <= self.base_index {
                let msg = encode_rpc(&Rpc::InstallSnapshot {
                    term: self.term,
                    leader: self.node_id,
                    base_index: self.base_index,
                    base_term: self.base_term,
                    kv: self.kv,
                    dedup_max: self.dedup_max,
                    dedup_tail: self.dedup_tail.iter().copied().collect(),
                });
                ctx.send(peer as NodeId, RPC_PORT, msg);
                continue;
            }
            let prev_index = ni - 1;
            let prev_term = self.term_at(prev_index).unwrap_or(self.base_term);
            let start = (prev_index - self.base_index) as usize;
            let end = (start + 16).min(self.log.len());
            let entries = if start <= self.log.len() {
                self.log[start..end].to_vec()
            } else {
                Vec::new()
            };
            let msg = encode_rpc(&Rpc::AppendEntries {
                term: self.term,
                leader: self.node_id,
                prev_index,
                prev_term,
                entries,
                leader_commit: self.commit_index,
            });
            ctx.send(peer as NodeId, RPC_PORT, msg);
        }
    }

    fn advance_leader_commit(&mut self, ctx: &mut ServiceContext<'_>) {
        if !self.is_leader {
            return;
        }
        let mut indices = self.match_index.clone();
        indices[self.node_id as usize] = self.last_index();
        indices.sort_unstable();
        let quorum_match = indices[self.node_count - self.quorum()];
        if self.bug == Some(StoreBug::AckWithoutQuorum) {
            self.commit_index = self.commit_index.max(self.last_index());
        } else if quorum_match > self.commit_index && self.term_at(quorum_match) == Some(self.term) {
            self.commit_index = quorum_match;
        }
        self.apply_committed(ctx);
    }

    fn handle_rpc(&mut self, rpc: Rpc, ctx: &mut ServiceContext<'_>) {
        match rpc {
            Rpc::RequestVote { term, candidate, last_index, last_term } => {
                if self.needs_snapshot_repair {
                    // Corrupted local WAL means our last_index is untrustworthy; do not vote
                    // until repaired from a healthy majority snapshot.
                    return;
                }
                if term > self.term && !self.step_down(term, ctx.disk) {
                    return;
                }
                let term_ok = if self.bug == Some(StoreBug::IgnoreTermCheck) {
                    true
                } else {
                    term >= self.term
                };
                let up_to_date = (last_term, last_index) >= (self.last_term(), self.last_index());
                let can_vote = self.voted_for.is_none() || self.voted_for == Some(candidate);
                let mut grant = term_ok && up_to_date && can_vote;
                if grant {
                    let prev_vote = self.voted_for;
                    self.voted_for = Some(candidate);
                    let sync_vote = self.bug != Some(StoreBug::ForgetVotedForOnCrash);
                    if !self.persist_meta(ctx.disk, sync_vote) {
                        self.voted_for = prev_vote;
                        grant = false;
                    } else {
                        self.last_heartbeat_mono_ns = ctx.mono_ns();
                        self.last_vote_cast = Some((term, candidate));
                    }
                }
                let resp = encode_rpc(&Rpc::VoteResp {
                    term: self.term,
                    voter: self.node_id,
                    granted: grant,
                });
                ctx.send(candidate, RPC_PORT, resp);
            }
            Rpc::VoteResp { term, voter, granted } => {
                if term > self.term {
                    let _ = self.step_down(term, ctx.disk);
                    return;
                }
                if self.is_leader || self.voted_for != Some(self.node_id) || term != self.term {
                    return;
                }
                if granted {
                    self.votes_received.insert(voter);
                    if self.votes_received.len() >= self.quorum() {
                        self.become_leader(ctx);
                    }
                }
            }
            Rpc::AppendEntries { term, leader, prev_index, prev_term, entries, leader_commit } => {
                if term > self.term && !self.step_down(term, ctx.disk) {
                    return;
                }
                if self.needs_snapshot_repair {
                    // Reject AppendEntries while locally corrupted so the leader falls back to InstallSnapshot.
                    let resp = encode_rpc(&Rpc::AppendResp {
                        term: self.term,
                        follower: self.node_id,
                        match_index: 0,
                        success: false,
                    });
                    ctx.send(leader, RPC_PORT, resp);
                    return;
                }
                if self.bug != Some(StoreBug::IgnoreTermCheck) && term < self.term {
                    let resp = encode_rpc(&Rpc::AppendResp {
                        term: self.term,
                        follower: self.node_id,
                        match_index: self.last_index(),
                        success: false,
                    });
                    ctx.send(leader, RPC_PORT, resp);
                    return;
                }
                if self.bug == Some(StoreBug::IgnoreTermCheck) && term < self.term {
                    // Defect: stale older-term RPC rolls back term and overwrites leader state.
                    self.term = term;
                }
                self.is_leader = false;
                self.leader_hint = Some(leader);
                self.last_heartbeat_mono_ns = ctx.mono_ns();
                self.pending_reads.clear();

                let match_ok = if self.bug == Some(StoreBug::IgnoreTermCheck) && term < self.term {
                    // Fault: overwrites committed tail with stale older-term RPC.
                    true
                } else {
                    self.term_at(prev_index) == Some(prev_term)
                };
                if !match_ok {
                    let resp = encode_rpc(&Rpc::AppendResp {
                        term: self.term,
                        follower: self.node_id,
                        match_index: self.last_index().min(prev_index.saturating_sub(1)),
                        success: false,
                    });
                    ctx.send(leader, RPC_PORT, resp);
                    return;
                }

                let last_new_index = entries.last().map_or(prev_index, |e| e.index);
                let mut truncated = false;
                let mut staged_log = self.log.clone();
                let mut appended = Vec::new();
                for entry in entries {
                    if entry.index <= self.base_index {
                        continue;
                    }
                    let off = (entry.index - self.base_index - 1) as usize;
                    if let Some(existing) = staged_log.get(off) {
                        if existing.term != entry.term || existing.op != entry.op {
                            staged_log.truncate(off);
                            truncated = true;
                        } else {
                            continue;
                        }
                    }
                    if off != staged_log.len() {
                        return;
                    }
                    staged_log.push(entry);
                    appended.push(entry);
                }
                if truncated {
                    // Atomically persist truncated+appended WAL before exposing entries in memory or ACKing.
                    let mut buf = Vec::with_capacity(staged_log.len() * WAL_FRAME_LEN);
                    for &e in &staged_log {
                        buf.extend_from_slice(&encode_wal_frame(e));
                    }
                    if ctx.disk.write_atomic("wal.log", &buf).is_err() {
                        if self.bug == Some(StoreBug::IgnoreDiskWriteError) {
                            self.bad_disk_write_acked = true;
                            self.log = staged_log;
                        } else {
                            let resp = encode_rpc(&Rpc::AppendResp {
                                term: self.term,
                                follower: self.node_id,
                                match_index: self.last_index(),
                                success: false,
                            });
                            ctx.send(leader, RPC_PORT, resp);
                            return;
                        }
                    } else {
                        self.log = staged_log;
                    }
                } else {
                    for entry in appended {
                        if self.append_wal(ctx.disk, entry).is_err() {
                            if self.bug == Some(StoreBug::IgnoreDiskWriteError) {
                                self.bad_disk_write_acked = true;
                                self.log.push(entry);
                                continue;
                            }
                            let resp = encode_rpc(&Rpc::AppendResp {
                                term: self.term,
                                follower: self.node_id,
                                match_index: self.last_index(),
                                success: false,
                            });
                            ctx.send(leader, RPC_PORT, resp);
                            return;
                        }
                        self.log.push(entry);
                    }
                }
                if leader_commit > self.commit_index {
                    // Raft Figure 2, AppendEntries receiver rule 5:
                    // cap at index of last new entry matching the leader, NOT self.last_index().
                    self.commit_index = leader_commit.min(last_new_index).min(self.last_index());
                    self.apply_committed(ctx);
                }
                let resp = encode_rpc(&Rpc::AppendResp {
                    term: self.term,
                    follower: self.node_id,
                    match_index: last_new_index,
                    success: true,
                });
                ctx.send(leader, RPC_PORT, resp);
            }
            Rpc::AppendResp { term, follower, match_index, success } => {
                if term > self.term {
                    let _ = self.step_down(term, ctx.disk);
                    return;
                }
                if !self.is_leader || term != self.term {
                    return;
                }
                let fidx = follower as usize;
                if success {
                    self.match_index[fidx] = self.match_index[fidx].max(match_index);
                    self.next_index[fidx] = self.match_index[fidx] + 1;
                    self.advance_leader_commit(ctx);
                } else {
                    self.next_index[fidx] = self.next_index[fidx].saturating_sub(1).max(1);
                }
            }
            Rpc::ReadIndexReq { term, leader, seq } => {
                if self.needs_snapshot_repair {
                    return;
                }
                if term > self.term && !self.step_down(term, ctx.disk) {
                    return;
                }
                let ok = term >= self.term;
                if ok {
                    self.last_heartbeat_mono_ns = ctx.mono_ns();
                    self.leader_hint = Some(leader);
                }
                let resp = encode_rpc(&Rpc::ReadIndexResp {
                    term: self.term,
                    follower: self.node_id,
                    seq,
                    ok,
                });
                ctx.send(leader, RPC_PORT, resp);
            }
            Rpc::ReadIndexResp { term, follower, seq, ok } => {
                if term > self.term {
                    let _ = self.step_down(term, ctx.disk);
                    return;
                }
                if !self.is_leader || !ok || term != self.term {
                    return;
                }
                let quorum = self.quorum();
                let mut done = None;
                if let Some(pr) = self.pending_reads.get_mut(&seq) {
                    if pr.term == self.term {
                        pr.acks.insert(follower);
                        if pr.acks.len() >= quorum {
                            done = Some((pr.req_id, pr.key));
                        }
                    }
                }
                if let Some((req_id, key)) = done {
                    self.pending_reads.remove(&seq);
                    // Raft §8: only answer ReadIndex after committing & applying a barrier entry in our term.
                    let resp = if self.last_applied >= self.commit_index
                        && self.term_at(self.commit_index) == Some(self.term)
                    {
                        ClientResp::ReadOk {
                            req_id,
                            val: self.kv[key as usize],
                            term: self.term,
                            from_node: self.node_id,
                        }
                    } else {
                        ClientResp::RetryableError { req_id }
                    };
                    ctx.ack_client(req_id, resp.encode());
                }
            }
            Rpc::InstallSnapshot { term, leader, base_index, base_term, kv, dedup_max, dedup_tail } => {
                if term > self.term && !self.step_down(term, ctx.disk) {
                    return;
                }
                if term < self.term || base_index <= self.base_index {
                    return;
                }
                self.is_leader = false;
                self.leader_hint = Some(leader);
                self.last_heartbeat_mono_ns = ctx.mono_ns();
                let tail_set: BTreeSet<u64> = dedup_tail.into_iter().collect();
                let snap_bytes = encode_snapshot(base_index, base_term, &kv, dedup_max, &tail_set);
                if ctx.disk.write_atomic("snap.bin", &snap_bytes).is_ok() {
                    self.base_index = base_index;
                    self.base_term = base_term;
                    self.kv = kv;
                    self.dedup_max = dedup_max;
                    self.dedup_tail = tail_set;
                    self.log.retain(|e| e.index > base_index);
                    let _ = self.rewrite_wal_from_log(ctx.disk);
                    self.commit_index = self.commit_index.max(base_index);
                    self.last_applied = self.last_applied.max(base_index);
                    self.needs_snapshot_repair = false;
                }
            }
        }
    }

    fn recover_from_disk(&mut self, disk: &mut SimDisk) {
        self.term = 0;
        self.voted_for = None;
        self.base_index = 0;
        self.base_term = 0;
        self.log.clear();
        self.kv = [0u64; NUM_KEYS];
        self.dedup_max = 0;
        self.dedup_tail.clear();
        self.is_leader = false;
        self.leader_hint = None;
        self.commit_index = 0;
        self.last_applied = 0;
        self.votes_received.clear();
        self.pending_reads.clear();
        self.pending_client_writes.clear();
        self.loaded_corrupt_wal = false;
        self.loaded_corrupt_snap = false;
        self.recovery_blocked = false;
        self.needs_snapshot_repair = false;

        match disk.read_all("meta.bin") {
            Ok(mbytes) => match decode_meta(&mbytes) {
                Some((t, v)) => {
                    self.term = t;
                    self.voted_for = v;
                }
                None => {
                    self.recovery_blocked = true;
                    return;
                }
            },
            Err(crate::sim::world::disk::DiskError::NotFound(_)) => {}
            Err(_) => {
                // Real hard-state read error: stay offline and retry rather than resetting term to 0!
                self.recovery_blocked = true;
                return;
            }
        }
        let check_snap_crc = self.bug != Some(StoreBug::NonAtomicSnapshotNoSyncDir);
        match disk.read_all("snap.bin") {
            Ok(sbytes) => {
                if let Some((bi, bt, kv, dmax, tail, corrupt)) = decode_snapshot(&sbytes, check_snap_crc) {
                    if corrupt {
                        self.loaded_corrupt_snap = true;
                    }
                    self.base_index = bi;
                    self.base_term = bt;
                    self.kv = kv;
                    self.dedup_max = dmax;
                    self.dedup_tail = tail;
                    self.commit_index = bi;
                    self.last_applied = bi;
                } else if check_snap_crc && !sbytes.is_empty() {
                    self.needs_snapshot_repair = true;
                }
            }
            Err(crate::sim::world::disk::DiskError::NotFound(_)) => {}
            Err(_) => {
                self.recovery_blocked = true;
                return;
            }
        }
        let check_wal_crc = self.bug != Some(StoreBug::SkipWalChecksum);
        match disk.read_all("wal.log") {
            Ok(wbytes) => {
                let (entries, saw_corrupt) = decode_wal(&wbytes, check_wal_crc);
                if saw_corrupt {
                    if check_wal_crc {
                        // Do not vote with a truncated corrupted WAL; wait for healthy snapshot repair.
                        self.needs_snapshot_repair = true;
                    } else {
                        self.loaded_corrupt_wal = true;
                    }
                }
                for e in entries {
                    if e.index <= self.base_index {
                        continue;
                    }
                    let off = (e.index - self.base_index - 1) as usize;
                    if off < self.log.len() {
                        self.log.truncate(off);
                    }
                    if off == self.log.len() {
                        self.log.push(e);
                    }
                }
            }
            Err(crate::sim::world::disk::DiskError::NotFound(_)) => {}
            Err(_) => {
                self.recovery_blocked = true;
                return;
            }
        }
        if self.compact_in_progress_applied > self.base_index
            && self.bug == Some(StoreBug::NonAtomicSnapshotNoSyncDir)
        {
            self.snapshot_lost_commit = true;
        }
    }
}

impl SimService for ReplicatedStoreNode {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>) {
        // Initialize durable files + sync_dir on first boot.
        if !ctx.disk.exists("meta.bin") {
            let _ = self.persist_meta(ctx.disk, true);
        }
        if !ctx.disk.exists("wal.log") {
            let _ = ctx.disk.write_truncate("wal.log", &[]);
            let _ = ctx.disk.fsync("wal.log");
            let _ = ctx.disk.sync_dir();
        }
        if self.node_id == 0 {
            self.term = 1;
            self.voted_for = Some(0);
            let _ = self.persist_meta(ctx.disk, true);
            self.last_vote_cast = Some((1, 0));
            self.become_leader(ctx);
        } else {
            self.term = 1;
            self.leader_hint = Some(0);
            let _ = self.persist_meta(ctx.disk, true);
            self.schedule_election_timer(ctx);
        }
    }

    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        if self.recovery_blocked {
            return;
        }
        if let NetEvent::Packet(pkt) = ev {
            if let Some(rpc) = decode_rpc(&pkt.payload) {
                self.handle_rpc(rpc, ctx);
            }
        }
    }

    fn on_timer(&mut self, timer_id: u64, ctx: &mut ServiceContext<'_>) {
        if self.recovery_blocked {
            if timer_id == TIMER_RECOVER {
                self.recover_from_disk(ctx.disk);
                if self.recovery_blocked {
                    ctx.set_timer(200_000_000, TIMER_RECOVER);
                } else {
                    self.last_heartbeat_mono_ns = ctx.mono_ns();
                    self.schedule_election_timer(ctx);
                }
            }
            return;
        }
        match timer_id {
            TIMER_ELECTION => {
                if !self.is_leader && !self.needs_snapshot_repair {
                    let elapsed = ctx.mono_ns().saturating_sub(self.last_heartbeat_mono_ns);
                    if elapsed >= 140_000_000 {
                        self.start_election(ctx);
                    } else {
                        self.schedule_election_timer(ctx);
                    }
                }
            }
            TIMER_HEARTBEAT if self.is_leader => {
                self.broadcast_append(ctx);
                ctx.set_timer(50_000_000, TIMER_HEARTBEAT);
            }
            _ => {}
        }
    }

    fn on_client_request(&mut self, req_id: u64, payload: Vec<u8>, ctx: &mut ServiceContext<'_>) {
        if self.recovery_blocked {
            let resp = ClientResp::RetryableError { req_id };
            ctx.ack_client(req_id, resp.encode());
            return;
        }
        let Some(op) = StoreOp::decode(&payload) else {
            return;
        };
        match op {
            StoreOp::Get { key, .. } => {
                if !self.is_leader {
                    if self.bug == Some(StoreBug::FollowerServesStaleRead) {
                        // Defect: answers read from stale local state without leader confirmation!
                        let resp = ClientResp::ReadOk {
                            req_id,
                            val: self.kv[key as usize],
                            term: self.term,
                            from_node: self.node_id,
                        };
                        ctx.ack_client(req_id, resp.encode());
                        return;
                    }
                    let resp = ClientResp::NotLeader { req_id, hint: self.leader_hint };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                if self.bug == Some(StoreBug::WallClockLeaseRead)
                    && ctx.wall_ns() < self.lease_until_wall_ns
                {
                    // Defect: trusts wall-clock lease instead of ReadIndex quorum!
                    let resp = ClientResp::ReadOk {
                        req_id,
                        val: self.kv[key as usize],
                        term: self.term,
                        from_node: self.node_id,
                    };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                if self.quorum() == 1 {
                    let resp = ClientResp::ReadOk {
                        req_id,
                        val: self.kv[key as usize],
                        term: self.term,
                        from_node: self.node_id,
                    };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                let seq = self.next_read_seq;
                self.next_read_seq += 1;
                let mut acks = BTreeSet::new();
                acks.insert(self.node_id);
                self.pending_reads.insert(seq, PendingRead { req_id, key, term: self.term, acks });
                let msg = encode_rpc(&Rpc::ReadIndexReq { term: self.term, leader: self.node_id, seq });
                for peer in 0..self.node_count as NodeId {
                    if peer != self.node_id {
                        ctx.send(peer, RPC_PORT, msg.clone());
                    }
                }
            }
            StoreOp::Put { .. } | StoreOp::Add { .. } => {
                if !self.is_leader {
                    let resp = ClientResp::NotLeader { req_id, hint: self.leader_hint };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                // Idempotent retry: if already applied and NOT NonIdempotentRetry bug, return current value.
                if self.bug != Some(StoreBug::NonIdempotentRetry) && self.has_seen_req(op.req_id()) {
                    let key = match op {
                        StoreOp::Put { key, .. } | StoreOp::Add { key, .. } | StoreOp::Get { key, .. } => key,
                        StoreOp::Noop { .. } => 0,
                    };
                    let resp = ClientResp::WriteOk {
                        req_id,
                        index: self.last_applied,
                        term: self.term,
                        val: self.kv[key as usize],
                    };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                let entry = LogEntry {
                    term: self.term,
                    index: self.last_index() + 1,
                    op,
                };
                if self.append_wal(ctx.disk, entry).is_err() {
                    if self.bug == Some(StoreBug::IgnoreDiskWriteError) {
                        // Defect: ignores ENOSPC/EIO write failure and still advances commit/ACK!
                        self.bad_disk_write_acked = true;
                        self.commit_index = entry.index;
                        let key = match op {
                            StoreOp::Put { key, .. } | StoreOp::Add { key, .. } | StoreOp::Get { key, .. } => key,
                            StoreOp::Noop { .. } => 0,
                        };
                        let resp = ClientResp::WriteOk {
                            req_id,
                            index: entry.index,
                            term: self.term,
                            val: self.kv[key as usize],
                        };
                        ctx.ack_client(req_id, resp.encode());
                        return;
                    }
                    let resp = ClientResp::RetryableError { req_id };
                    ctx.ack_client(req_id, resp.encode());
                    return;
                }
                self.log.push(entry);
                self.match_index[self.node_id as usize] = entry.index;
                self.pending_client_writes.insert(entry.index, req_id);
                if self.quorum() == 1 || self.bug == Some(StoreBug::AckWithoutQuorum) {
                    self.advance_leader_commit(ctx);
                } else {
                    self.broadcast_append(ctx);
                }
            }
            StoreOp::Noop { .. } => {}
        }
    }

    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>) {
        self.recover_from_disk(ctx.disk);
        if self.recovery_blocked {
            ctx.set_timer(200_000_000, TIMER_RECOVER);
            return;
        }
        self.last_heartbeat_mono_ns = ctx.mono_ns();
        self.schedule_election_timer(ctx);
    }

    fn rare_state_features(&self) -> Vec<u64> {
        vec![
            (u64::from(self.is_leader) << 32) | (self.term & 0xffff),
            (self.commit_index / 4) << 16 | (self.base_index / 8),
            u64::from(self.loaded_corrupt_wal)
                | (u64::from(self.loaded_corrupt_snap) << 1)
                | (u64::from(self.snapshot_lost_commit) << 2),
        ]
    }

    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        // Store node state deterministically using simple binary encoding.
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&self.term.to_le_bytes());
        out.push(u8::from(self.voted_for.is_some()));
        out.extend_from_slice(&self.voted_for.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.base_index.to_le_bytes());
        out.extend_from_slice(&self.base_term.to_le_bytes());
        out.push(u8::from(self.is_leader));
        out.extend_from_slice(&self.commit_index.to_le_bytes());
        out.extend_from_slice(&self.last_applied.to_le_bytes());
        for v in &self.kv {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(self.log.len() as u32).to_le_bytes());
        for e in &self.log {
            out.extend_from_slice(&encode_wal_frame(*e));
        }
        Ok(out)
    }

    fn restore_state(&mut self, bytes: &[u8]) -> Result<(), WorldError> {
        let mut pos = 0usize;
        let take = |pos: &mut usize, n: usize| -> Result<&[u8], WorldError> {
            let s = bytes
                .get(*pos..*pos + n)
                .ok_or_else(|| WorldError::Snapshot("truncated store node snapshot".to_owned()))?;
            *pos += n;
            Ok(s)
        };
        let tu64 = |pos: &mut usize| -> Result<u64, WorldError> {
            Ok(read_u64_le(take(pos, 8)?))
        };
        self.term = tu64(&mut pos)?;
        let hv = take(&mut pos, 1)?[0] != 0;
        let vf = read_u32_le(take(&mut pos, 4)?);
        self.voted_for = hv.then_some(vf);
        self.base_index = tu64(&mut pos)?;
        self.base_term = tu64(&mut pos)?;
        self.is_leader = take(&mut pos, 1)?[0] != 0;
        self.commit_index = tu64(&mut pos)?;
        self.last_applied = tu64(&mut pos)?;
        for slot in &mut self.kv {
            *slot = tu64(&mut pos)?;
        }
        let llen = read_u32_le(take(&mut pos, 4)?) as usize;
        let mut log = Vec::with_capacity(llen);
        for _ in 0..llen {
            let f = take(&mut pos, WAL_FRAME_LEN)?;
            let (mut parsed, _) = decode_wal(f, false);
            if let Some(e) = parsed.pop() {
                log.push(e);
            }
        }
        self.log = log;
        Ok(())
    }
}

/// Independent consensus, durability, and linearizability oracle for [`ReplicatedStoreNode`].
#[derive(Clone, Debug)]
pub struct StoreOracle {
    node_count: usize,
    bounded_soak: bool,
    leader_by_term: BTreeMap<u64, NodeId>,
    max_term_by_node: BTreeMap<NodeId, u64>,
    votes_cast: BTreeMap<(NodeId, u64), NodeId>,
    committed_by_index: BTreeMap<u64, (u64, StoreOp)>,
    acked_writes: BTreeMap<u64, (u64, StoreOp, u64)>, // req_id -> (index, op, val)
    ref_kv: [u64; NUM_KEYS],
    ref_seen: BTreeSet<u64>,
    key_history: [Vec<(u64, u64)>; NUM_KEYS],
    pending_reads: BTreeMap<u64, (u32, u64)>, // req_id -> (key, min_index)
    last_committed_index_per_key: [u64; NUM_KEYS],
    pub total_write_acks: u64,
    pub total_read_acks: u64,
    pub max_acked_index: u64,
    pub violation: Option<(String, String)>,
}

impl StoreOracle {
    pub fn new(node_count: usize, bounded_soak: bool) -> Self {
        Self {
            node_count,
            bounded_soak,
            leader_by_term: BTreeMap::new(),
            max_term_by_node: BTreeMap::new(),
            votes_cast: BTreeMap::new(),
            committed_by_index: BTreeMap::new(),
            acked_writes: BTreeMap::new(),
            ref_kv: [0u64; NUM_KEYS],
            ref_seen: BTreeSet::new(),
            key_history: std::array::from_fn(|_| vec![(0, 0)]),
            pending_reads: BTreeMap::new(),
            last_committed_index_per_key: [0u64; NUM_KEYS],
            total_write_acks: 0,
            total_read_acks: 0,
            max_acked_index: 0,
            violation: None,
        }
    }

    fn quorum(&self) -> usize {
        self.node_count / 2 + 1
    }

    pub fn note_read_issued(&mut self, req_id: u64, key: u32) {
        let min_idx = self.last_committed_index_per_key[key as usize];
        self.pending_reads.insert(req_id, (key, min_idx));
    }

    pub fn on_ack(&mut self, _node: NodeId, req_id: u64, bytes: &[u8], world: &World<'_>) {
        if self.violation.is_some() {
            return;
        }
        let Some(resp) = ClientResp::decode(bytes) else {
            return;
        };
        match resp {
            ClientResp::WriteOk { req_id: r, index, term, val } => {
                let durable_copies = world
                    .disks
                    .iter()
                    .filter(|d| check_disk_durable_req(d, r))
                    .count();
                if durable_copies < self.quorum() && !self.acked_writes.contains_key(&r) {
                    self.violation = Some((
                        "commit_requires_majority".to_owned(),
                        format!(
                            "write req_id={r} index={index} term={term} acked with {durable_copies}/{} durable copies",
                            self.node_count
                        ),
                    ));
                    return;
                }
                if let Some(&(_, _, prev_val)) = self.acked_writes.get(&r) {
                    if prev_val != val {
                        self.violation = Some((
                            "idempotent_apply".to_owned(),
                            format!("duplicate req_id={r} returned {val} != {prev_val}"),
                        ));
                    }
                    return;
                }
                self.total_write_acks += 1;
                self.max_acked_index = self.max_acked_index.max(index);
                let op = StoreOp::Put { key: 0, val, req_id: r };
                if !self.bounded_soak {
                    self.acked_writes.insert(r, (index, op, val));
                }
                let _ = req_id;
            }
            ClientResp::ReadOk { req_id: r, val, term, from_node } => {
                self.total_read_acks += 1;
                if let Some((key, min_idx)) = self.pending_reads.remove(&r) {
                    let hist = &self.key_history[key as usize];
                    let valid = hist.iter().any(|&(idx, v)| idx >= min_idx && v == val);
                    if !valid && !hist.is_empty() {
                        let latest = hist.last().copied().unwrap_or((0, 0));
                        self.violation = Some((
                            "linearizable_read".to_owned(),
                            format!(
                                "node {from_node} (term {term}) returned stale/invalid val={val} for key={key} (min_idx={min_idx}, latest={latest:?})"
                            ),
                        ));
                    }
                }
            }
            ClientResp::NotLeader { .. } | ClientResp::RetryableError { .. } => {}
        }
    }

    pub fn record_applied_reference(&mut self, entry: LogEntry) {
        if let Some(&(prev_term, prev_op)) = self.committed_by_index.get(&entry.index) {
            if prev_term != entry.term || prev_op != entry.op {
                self.violation = Some((
                    "log_matching_and_monotonic_term".to_owned(),
                    format!("index {} diverged: ({prev_term}, {prev_op:?}) vs ({}, {:?})", entry.index, entry.term, entry.op),
                ));
                return;
            }
            return;
        }
        if !self.bounded_soak {
            self.committed_by_index.insert(entry.index, (entry.term, entry.op));
        }
        let rid = entry.op.req_id();
        if self.ref_seen.contains(&rid) {
            return;
        }
        self.ref_seen.insert(rid);
        if self.ref_seen.len() > 4096 && self.bounded_soak {
            let cut = self.ref_seen.len() - 2048;
            let drop_ids: Vec<u64> = self.ref_seen.iter().copied().take(cut).collect();
            for d in drop_ids {
                self.ref_seen.remove(&d);
            }
        }
        match entry.op {
            StoreOp::Put { key, val, .. } => {
                self.ref_kv[key as usize] = val;
                self.last_committed_index_per_key[key as usize] = entry.index;
                self.key_history[key as usize].push((entry.index, val));
            }
            StoreOp::Add { key, delta, .. } => {
                self.ref_kv[key as usize] = self.ref_kv[key as usize].wrapping_add(delta);
                let v = self.ref_kv[key as usize];
                self.last_committed_index_per_key[key as usize] = entry.index;
                self.key_history[key as usize].push((entry.index, v));
            }
            StoreOp::Get { .. } | StoreOp::Noop { .. } => {}
        }
        for h in &mut self.key_history {
            if h.len() > 256 {
                let keep = h.len() - 128;
                h.drain(..keep);
            }
        }
    }

    pub fn check_world(&mut self, world: &World<'_>, nodes_state: &mut [StoreNodeView]) -> Option<(String, String)> {
        if let Some(v) = self.violation.take() {
            return Some(v);
        }
        for nv in nodes_state.iter_mut() {
            if nv.bad_disk_write_acked {
                return Some((
                    "write_error_not_acked".to_owned(),
                    format!("node {} ignored ENOSPC/EIO write error and advanced commit/ACK", nv.node_id),
                ));
            }
            if nv.loaded_corrupt_wal {
                return Some((
                    "wal_integrity".to_owned(),
                    format!("node {} replayed torn/corrupt WAL without checksum validation", nv.node_id),
                ));
            }
            if nv.loaded_corrupt_snap || nv.snapshot_lost_commit {
                return Some((
                    "atomic_snapshot_recovery".to_owned(),
                    format!("node {} loaded torn/non-atomic snapshot or lost committed entries", nv.node_id),
                ));
            }
            if !nv.recovery_blocked {
                if let Some(prev_term) = self.max_term_by_node.get(&nv.node_id).copied() {
                    if nv.term < prev_term {
                        return Some((
                            "log_matching_and_monotonic_term".to_owned(),
                            format!("node {} term regressed {prev_term} -> {}", nv.node_id, nv.term),
                        ));
                    }
                }
                self.max_term_by_node.insert(nv.node_id, nv.term);
            }
            if let Some((vterm, vtarget)) = nv.last_vote_cast {
                if let Some(&prev) = self.votes_cast.get(&(nv.node_id, vterm)) {
                    if prev != vtarget {
                        return Some((
                            "durable_vote_single_per_term".to_owned(),
                            format!("node {} voted for both {prev} and {vtarget} in term {vterm}", nv.node_id),
                        ));
                    }
                } else {
                    self.votes_cast.insert((nv.node_id, vterm), vtarget);
                }
            }
            if let Some(lterm) = nv.last_elected_leader_term {
                if let Some(&prev) = self.leader_by_term.get(&lterm) {
                    if prev != nv.node_id {
                        return Some((
                            "single_leader_per_term".to_owned(),
                            format!("both node {prev} and node {} elected leader in term {lterm}", nv.node_id),
                        ));
                    }
                } else {
                    self.leader_by_term.insert(lterm, nv.node_id);
                }
            }
            if !nv.applied_log.is_empty() {
                let mut prev_term = None;
                for entry in nv.applied_log.drain(..) {
                    if let Some(pt) = prev_term {
                        if entry.term < pt {
                            return Some((
                                "log_matching_and_monotonic_term".to_owned(),
                                format!("node {} log term regressed {pt} -> {}", nv.node_id, entry.term),
                            ));
                        }
                    }
                    prev_term = Some(entry.term);
                    self.record_applied_reference(entry);
                    if let Some(v) = self.violation.take() {
                        return Some(v);
                    }
                }
            }
            if let Some(req) = nv.double_applied_req {
                return Some((
                    "idempotent_apply".to_owned(),
                    format!("node {} applied duplicate req_id={req} twice", nv.node_id),
                ));
            }
            let _ = world;
        }
        None
    }

    pub fn ref_kv(&self) -> &[u64; NUM_KEYS] {
        &self.ref_kv
    }
}

/// Lightweight read-only snapshot of a [`ReplicatedStoreNode`] passed to [`StoreOracle`].
#[derive(Clone, Debug)]
pub struct StoreNodeView {
    pub node_id: NodeId,
    pub term: u64,
    pub recovery_blocked: bool,
    pub loaded_corrupt_wal: bool,
    pub loaded_corrupt_snap: bool,
    pub bad_disk_write_acked: bool,
    pub snapshot_lost_commit: bool,
    pub last_vote_cast: Option<(u64, NodeId)>,
    pub last_elected_leader_term: Option<u64>,
    pub applied_log: Vec<LogEntry>,
    pub double_applied_req: Option<u64>,
}

/// Shared observer wrapper letting `StoreOracle` read honest per-node flags without modifying `World`.
#[derive(Clone)]
struct ObservedStoreNode {
    inner: ReplicatedStoreNode,
    obs: std::rc::Rc<std::cell::RefCell<Vec<StoreNodeView>>>,
}

impl SimService for ObservedStoreNode {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>) {
        self.inner.on_start(ctx);
        self.sync_view();
    }
    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        self.inner.on_net_event(ev, ctx);
        self.sync_view();
    }
    fn on_timer(&mut self, timer_id: u64, ctx: &mut ServiceContext<'_>) {
        self.inner.on_timer(timer_id, ctx);
        self.sync_view();
    }
    fn on_client_request(&mut self, req_id: u64, payload: Vec<u8>, ctx: &mut ServiceContext<'_>) {
        self.inner.on_client_request(req_id, payload, ctx);
        self.sync_view();
    }
    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>) {
        self.inner.on_restart(ctx);
        self.sync_view();
    }
    fn rare_state_features(&self) -> Vec<u64> {
        self.inner.rare_state_features()
    }
    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        self.inner.snapshot_state()
    }
    fn restore_state(&mut self, bytes: &[u8]) -> Result<(), WorldError> {
        self.inner.restore_state(bytes)?;
        self.sync_view();
        Ok(())
    }
}

impl ObservedStoreNode {
    fn sync_view(&mut self) {
        let mut views = self.obs.borrow_mut();
        if let Some(slot) = views.get_mut(self.inner.node_id as usize) {
            slot.term = self.inner.term;
            slot.recovery_blocked = self.inner.recovery_blocked;
            slot.loaded_corrupt_wal = self.inner.loaded_corrupt_wal;
            slot.loaded_corrupt_snap = self.inner.loaded_corrupt_snap;
            slot.bad_disk_write_acked = self.inner.bad_disk_write_acked;
            slot.snapshot_lost_commit = self.inner.snapshot_lost_commit;
            slot.last_vote_cast = self.inner.last_vote_cast;
            slot.last_elected_leader_term = self.inner.last_elected_leader_term;
            if !self.inner.applied_log.is_empty() {
                slot.applied_log.append(&mut self.inner.applied_log);
            }
            slot.double_applied_req = self.inner.double_applied_req;
        }
    }
}

impl Clone for ReplicatedStoreNode {
    fn clone(&self) -> Self {
        Self {
            node_id: self.node_id,
            node_count: self.node_count,
            bug: self.bug,
            snapshot_every: self.snapshot_every,
            term: self.term,
            voted_for: self.voted_for,
            base_index: self.base_index,
            base_term: self.base_term,
            log: self.log.clone(),
            kv: self.kv,
            dedup_max: self.dedup_max,
            dedup_tail: self.dedup_tail.clone(),
            is_leader: self.is_leader,
            leader_hint: self.leader_hint,
            commit_index: self.commit_index,
            last_applied: self.last_applied,
            votes_received: self.votes_received.clone(),
            match_index: self.match_index.clone(),
            next_index: self.next_index.clone(),
            last_heartbeat_mono_ns: self.last_heartbeat_mono_ns,
            lease_until_wall_ns: self.lease_until_wall_ns,
            next_read_seq: self.next_read_seq,
            pending_reads: self.pending_reads.clone(),
            loaded_corrupt_wal: self.loaded_corrupt_wal,
            loaded_corrupt_snap: self.loaded_corrupt_snap,
            bad_disk_write_acked: self.bad_disk_write_acked,
            last_vote_cast: self.last_vote_cast,
            last_elected_leader_term: self.last_elected_leader_term,
            applied_log: self.applied_log.clone(),
            double_applied_req: self.double_applied_req,
            snapshot_lost_commit: self.snapshot_lost_commit,
            recovery_blocked: self.recovery_blocked,
            needs_snapshot_repair: self.needs_snapshot_repair,
            pending_client_writes: self.pending_client_writes.clone(),
            compact_in_progress_applied: self.compact_in_progress_applied,
        }
    }
}

/// Result of one full [`run_store_world`] execution.
#[derive(Clone, Debug)]
pub struct StoreRunOutcome {
    pub failure: Option<WorldFailure>,
    pub metrics: WorldMetrics,
    pub transcript_digest: u64,
    pub features: Vec<u64>,
    pub write_acks: u64,
    pub read_acks: u64,
    pub final_ref_kv: [u64; NUM_KEYS],
}

/// Runs one deterministic N-node replicated KV store world simulation from `cfg.seed`.
pub fn run_store_world(cfg: &StoreConfig) -> Result<StoreRunOutcome, WorldError> {
    let mut wcfg = WorldConfig::new(cfg.node_count, cfg.seed);
    wcfg.max_virtual_ns = cfg.max_virtual_ns;
    wcfg.max_events = cfg.max_events;
    wcfg.fault_profile = cfg.fault_profile.clone();
    wcfg.scripted_faults = cfg.scripted_faults.clone();
    wcfg.use_only_script = cfg.use_only_script;

    let obs = std::rc::Rc::new(std::cell::RefCell::new(
        (0..cfg.node_count as NodeId)
            .map(|id| StoreNodeView {
                node_id: id,
                term: 0,
                recovery_blocked: false,
                loaded_corrupt_wal: false,
                loaded_corrupt_snap: false,
                bad_disk_write_acked: false,
                snapshot_lost_commit: false,
                last_vote_cast: None,
                last_elected_leader_term: None,
                applied_log: Vec::new(),
                double_applied_req: None,
            })
            .collect::<Vec<_>>(),
    ));

    let services: Vec<Box<dyn SimService>> = (0..cfg.node_count as NodeId)
        .map(|id| {
            Box::new(ObservedStoreNode {
                inner: ReplicatedStoreNode::new(id, cfg.node_count, cfg.bug, cfg.snapshot_every),
                obs: std::rc::Rc::clone(&obs),
            }) as Box<dyn SimService>
        })
        .collect();

    let mut world = World::new(wcfg, services)?;

    let oracle = std::rc::Rc::new(std::cell::RefCell::new(StoreOracle::new(
        cfg.node_count,
        cfg.bounded_soak_oracle,
    )));
    let leader_hint = std::rc::Rc::new(std::cell::Cell::new(0 as NodeId));
    let mut next_req_id = 1u64;
    let mut emitted_ops = 0usize;
    let mut last_write: Option<StoreOp> = None;
    let max_ops = cfg.client_ops;
    let interval_ns = cfg.client_interval_ns.max(1_000_000);
    let node_count = cfg.node_count as u64;

    world.schedule_client_ticker(30_000_000);

    let oracle_tick = std::rc::Rc::clone(&oracle);
    let hint_tick = std::rc::Rc::clone(&leader_hint);
    let mut on_client_tick = |w: &mut World<'_>| {
        if emitted_ops >= max_ops {
            return;
        }
        let rng = w.client_rng_mut();
        let roll = rng.next_u64() % 10;
        let op = match last_write {
            Some(prev) if roll < 2 => prev,
            _ if roll < 5 => {
                let key = (rng.next_u64() % NUM_KEYS as u64) as u32;
                let val = (rng.next_u64() % 1000) + 1;
                let rid = next_req_id;
                next_req_id += 1;
                let o = StoreOp::Put { key, val, req_id: rid };
                last_write = Some(o);
                o
            }
            _ if roll < 7 => {
                let key = (rng.next_u64() % NUM_KEYS as u64) as u32;
                let delta = (rng.next_u64() % 50) + 1;
                let rid = next_req_id;
                next_req_id += 1;
                let o = StoreOp::Add { key, delta, req_id: rid };
                last_write = Some(o);
                o
            }
            _ => {
                let key = (rng.next_u64() % NUM_KEYS as u64) as u32;
                let rid = next_req_id;
                next_req_id += 1;
                StoreOp::Get { key, req_id: rid }
            }
        };
        let target = if (rng.next_u64() % 5) == 0 {
            (rng.next_u64() % node_count) as NodeId
        } else {
            hint_tick.get() % (node_count as NodeId)
        };
        if let StoreOp::Get { key, req_id } = op {
            oracle_tick.borrow_mut().note_read_issued(req_id, key);
        }
        let now = w.virtual_now_ns;
        w.schedule_client_request(now, target, op.req_id(), op.encode());
        emitted_ops += 1;
        if emitted_ops < max_ops {
            let next_at = now.saturating_add(interval_ns);
            if next_at <= w.config.max_virtual_ns {
                w.schedule_client_ticker(next_at);
            }
        }
    };

    let oracle_ack = std::rc::Rc::clone(&oracle);
    let hint_ack = std::rc::Rc::clone(&leader_hint);
    let oracle_chk = std::rc::Rc::clone(&oracle);
    let obs_chk = std::rc::Rc::clone(&obs);
    let mut on_ack = |node: NodeId, req_id: u64, resp: &[u8], w: &World<'_>| {
        if let Some(ClientResp::NotLeader { hint: Some(h), .. }) = ClientResp::decode(resp) {
            hint_ack.set(h);
        }
        oracle_ack.borrow_mut().on_ack(node, req_id, resp, w);
    };
    let mut check = |w: &World<'_>| -> Option<(String, String)> {
        let mut views = obs_chk.borrow_mut();
        oracle_chk.borrow_mut().check_world(w, &mut views)
    };

    let failure = world.run_with_hooks(&mut on_client_tick, &mut on_ack, &mut check);
    let features = world.collect_state_features();
    let o = oracle.borrow();
    Ok(StoreRunOutcome {
        failure,
        metrics: world.metrics,
        transcript_digest: world.digest.value(),
        features,
        write_acks: o.total_write_acks,
        read_acks: o.total_read_acks,
        final_ref_kv: *o.ref_kv(),
    })
}
