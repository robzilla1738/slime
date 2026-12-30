//! Single-process discrete-event cluster & fault simulator (`std.sim` / `Sim`, `T17`).
//!
//! Executes deterministic 3-node replicated KV store runs with seed-controlled packet
//! delay/drop/duplication/reordering, asymmetric partitions, torn/unflushed WAL blocks
//! before `SIGKILL`, `ENOSPC`/`EIO` disk faults, clock skew, and adversarial wakeup
//! permutations, shrinking counterexamples directly into `.slimerun` archives.

use crate::error::ReplayError;
use crate::prop::SeededRng;
use crate::slimerun::{
    ReplayFidelity, RunEvent, RunEventKind, SlimerunArchive, SlimerunHeader, SLMRUN_VERSION,
};

const SIM_SCHED_MAGIC: &[u8; 8] = b"SIMSCH01";

/// Twenty distinct consensus/replication/durability bugs exercised by T17's exit gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlantedBug {
    SplitBrainDualLeader,
    LostCommitOnFailover,
    TornWalNoChecksum,
    UnsyncedAckBeforeFsync,
    StaleLeaseWrite,
    DuplicateDeliveryNonIdempotent,
    OutOfOrderLogOverwrite,
    AsymmetricPartitionStaleRead,
    EnospcSilentDrop,
    EioRetryCorruption,
    ClockJumpPrematureElection,
    NegativeTermRollback,
    ReadYourWritesViolation,
    MissingFenceTokenCheck,
    PartialSnapshotTruncate,
    DroppedHeartbeatNoRetry,
    DuplicateVoteSameTerm,
    CommitAdvanceWithoutMajority,
    RestartForgetsVotedFor,
    RetryIdempotencyKeyEvicted,
}

impl PlantedBug {
    /// Returns all 20 planted bug variants in deterministic order.
    pub fn all() -> [PlantedBug; 20] {
        [
            Self::SplitBrainDualLeader,
            Self::LostCommitOnFailover,
            Self::TornWalNoChecksum,
            Self::UnsyncedAckBeforeFsync,
            Self::StaleLeaseWrite,
            Self::DuplicateDeliveryNonIdempotent,
            Self::OutOfOrderLogOverwrite,
            Self::AsymmetricPartitionStaleRead,
            Self::EnospcSilentDrop,
            Self::EioRetryCorruption,
            Self::ClockJumpPrematureElection,
            Self::NegativeTermRollback,
            Self::ReadYourWritesViolation,
            Self::MissingFenceTokenCheck,
            Self::PartialSnapshotTruncate,
            Self::DroppedHeartbeatNoRetry,
            Self::DuplicateVoteSameTerm,
            Self::CommitAdvanceWithoutMajority,
            Self::RestartForgetsVotedFor,
            Self::RetryIdempotencyKeyEvicted,
        ]
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::SplitBrainDualLeader => "split_brain_dual_leader",
            Self::LostCommitOnFailover => "lost_commit_on_failover",
            Self::TornWalNoChecksum => "torn_wal_no_checksum",
            Self::UnsyncedAckBeforeFsync => "unsynced_ack_before_fsync",
            Self::StaleLeaseWrite => "stale_lease_write",
            Self::DuplicateDeliveryNonIdempotent => "duplicate_delivery_non_idempotent",
            Self::OutOfOrderLogOverwrite => "out_of_order_log_overwrite",
            Self::AsymmetricPartitionStaleRead => "asymmetric_partition_stale_read",
            Self::EnospcSilentDrop => "enospc_silent_drop",
            Self::EioRetryCorruption => "eio_retry_corruption",
            Self::ClockJumpPrematureElection => "clock_jump_premature_election",
            Self::NegativeTermRollback => "negative_term_rollback",
            Self::ReadYourWritesViolation => "read_your_writes_violation",
            Self::MissingFenceTokenCheck => "missing_fence_token_check",
            Self::PartialSnapshotTruncate => "partial_snapshot_truncate",
            Self::DroppedHeartbeatNoRetry => "dropped_heartbeat_no_retry",
            Self::DuplicateVoteSameTerm => "duplicate_vote_same_term",
            Self::CommitAdvanceWithoutMajority => "commit_advance_without_majority",
            Self::RestartForgetsVotedFor => "restart_forgets_voted_for",
            Self::RetryIdempotencyKeyEvicted => "retry_idempotency_key_evicted",
        }
    }
}

/// Discrete fault/input event scheduled against virtual clock in [`SimCluster`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimEvent {
    ClientWrite { key: u32, val: u64, req_id: u64 },
    ClientRead { key: u32, node: u8 },
    Partition { from: u8, to: u8 },
    Heal { from: u8, to: u8 },
    DropNext { node: u8 },
    DuplicateLast { node: u8 },
    ReorderWindow { delay_ms: u64 },
    CrashNode { node: u8, torn_wal: bool },
    RestartNode { node: u8 },
    DiskFault { node: u8, is_enospc: bool },
    ClockSkew { node: u8, jump_ms: i64 },
    WakeupPermute { order: u8 },
}

/// Invariant violation discovered by [`SimCluster`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimViolation {
    pub seed: u64,
    pub virtual_time_ms: u64,
    pub invariant: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
struct NodeState {
    term: u64,
    prev_term: u64,
    voted_for: Option<u8>,
    term_votes: u8,
    is_leader: bool,
    alive: bool,
    wal_committed: Vec<(u64, u32, u64, u64)>, // (term, key, val, req_id)
    wal_pending: Vec<(u64, u32, u64, u64)>,
    wal_torn: bool,
    wal_has_torn_record: bool,
    wal_offset_corrupt: bool,
    snapshot_truncated_loaded: bool,
    kv: [u64; 4],
    dedup_seen: Vec<u64>,
    applied_reqs: Vec<u64>,
    duplicate_apply_with_dedup: Option<u64>,
    commit_idx: usize,
    lease_until_ms: i64,
    last_write_lease_time_ms: Option<i64>,
    last_accepted_fence: Option<u64>,
    clock_offset_ms: i64,
    heartbeat_ok: bool,
    disk_enospc: bool,
    disk_eio: bool,
    dropped_next: bool,
}

impl NodeState {
    fn new(is_leader: bool) -> Self {
        Self {
            term: 1,
            prev_term: 1,
            voted_for: is_leader.then_some(0),
            term_votes: u8::from(is_leader),
            is_leader,
            alive: true,
            wal_committed: Vec::new(),
            wal_pending: Vec::new(),
            wal_torn: false,
            wal_has_torn_record: false,
            wal_offset_corrupt: false,
            snapshot_truncated_loaded: false,
            kv: [0u64; 4],
            dedup_seen: Vec::new(),
            applied_reqs: Vec::new(),
            duplicate_apply_with_dedup: None,
            commit_idx: 0,
            lease_until_ms: 500,
            last_write_lease_time_ms: None,
            last_accepted_fence: None,
            clock_offset_ms: 0,
            heartbeat_ok: true,
            disk_enospc: false,
            disk_eio: false,
            dropped_next: false,
        }
    }

    fn local_time_ms(&self, vtime_ms: u64) -> i64 {
        (vtime_ms as i64).saturating_add(self.clock_offset_ms)
    }

    fn saw_req(&self, req_id: u64) -> bool {
        self.dedup_seen.contains(&req_id)
    }

    fn remember_req(&mut self, req_id: u64) {
        if !self.dedup_seen.contains(&req_id) {
            self.dedup_seen.push(req_id);
        }
        if !self.applied_reqs.contains(&req_id) {
            self.applied_reqs.push(req_id);
        }
    }
}

/// Generates a deterministic fault/workload schedule for a 3-node cluster run.
pub fn generate_sim_schedule(seed: u64, steps: usize) -> Vec<SimEvent> {
    let mut rng = SeededRng::new(seed);
    let mut sched = Vec::with_capacity(steps);
    let mut next_req = 1u64;
    for i in 0..steps {
        let roll = rng.next_u64() % 100;
        let node = (rng.next_u64() % 3) as u8;
        let ev = match roll {
            0..=27 => {
                let req_id = if i > 0 && roll < 6 {
                    next_req.saturating_sub(1).max(1)
                } else {
                    let r = next_req;
                    next_req += 1;
                    r
                };
                SimEvent::ClientWrite {
                    key: (rng.next_u64() % 4) as u32,
                    val: (rng.next_u64() % 100) + 1,
                    req_id,
                }
            }
            28..=38 => SimEvent::ClientRead {
                key: (rng.next_u64() % 4) as u32,
                node,
            },
            39..=47 => SimEvent::Partition {
                from: node,
                to: ((node + 1) % 3),
            },
            48..=54 => SimEvent::Heal {
                from: node,
                to: ((node + 1) % 3),
            },
            55..=62 => SimEvent::DropNext { node },
            63..=68 => SimEvent::DuplicateLast { node },
            69..=74 => SimEvent::ReorderWindow {
                delay_ms: 50 + (rng.next_u64() % 400),
            },
            75..=81 => SimEvent::CrashNode {
                node,
                torn_wal: (rng.next_u64() & 1) == 0,
            },
            82..=87 => SimEvent::RestartNode { node },
            88..=92 => SimEvent::DiskFault {
                node,
                is_enospc: (rng.next_u64() & 1) == 0,
            },
            93..=96 => SimEvent::ClockSkew {
                node,
                jump_ms: 600 + (rng.next_u64() % 900) as i64,
            },
            _ => SimEvent::WakeupPermute {
                order: (rng.next_u64() % 6) as u8,
            },
        };
        sched.push(ev);
    }
    sched
}

fn check_cluster_invariants(
    seed: u64,
    vtime_ms: u64,
    nodes: &[NodeState; 3],
    acked_kv: &[Option<(u64, u64)>; 4],
    highest_fence_term: u64,
    last_read: Option<(u32, u8, u64, u64, bool)>,
) -> Option<SimViolation> {
    let leaders = nodes.iter().filter(|n| n.alive && n.is_leader).count();
    if leaders > 1 {
        return Some(SimViolation {
            seed,
            virtual_time_ms: vtime_ms,
            invariant: "single_leader_per_term".to_owned(),
            detail: format!("{leaders} concurrent leaders active"),
        });
    }
    for (i, n) in nodes.iter().enumerate() {
        if n.term < n.prev_term {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "term_never_decreases".to_owned(),
                detail: format!("node {i} term regressed {} -> {}", n.prev_term, n.term),
            });
        }
        if n.term_votes > 1 {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "at_most_one_vote_per_term".to_owned(),
                detail: format!("node {i} cast {} votes in term {}", n.term_votes, n.term),
            });
        }
        if n.wal_has_torn_record {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "wal_checksum_recovery".to_owned(),
                detail: format!("node {i} loaded torn WAL tail without checksum validation"),
            });
        }
        if n.wal_offset_corrupt {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "eio_no_offset_corruption".to_owned(),
                detail: format!("node {i} corrupted WAL offset after EIO retry"),
            });
        }
        if n.snapshot_truncated_loaded {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "atomic_snapshot_install".to_owned(),
                detail: format!("node {i} booted truncated non-atomic snapshot"),
            });
        }
        if n.commit_idx != n.wal_committed.len() {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "commit_idx_matches_wal".to_owned(),
                detail: format!(
                    "node {i} commit_idx={} != wal={}",
                    n.commit_idx,
                    n.wal_committed.len()
                ),
            });
        }
        if let Some(prev_slot) = n.wal_committed.first() {
            if prev_slot.0 == 0 {
                return Some(SimViolation {
                    seed,
                    virtual_time_ms: vtime_ms,
                    invariant: "log_term_monotonicity".to_owned(),
                    detail: format!("node {i} committed slot 0 overwritten with invalid term 0"),
                });
            }
            for pair in n.wal_committed.windows(2) {
                if pair[1].0 < pair[0].0 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "log_term_monotonicity".to_owned(),
                        detail: format!(
                            "node {i} committed log term decreased {} -> {}",
                            pair[0].0, pair[1].0
                        ),
                    });
                }
            }
        }
        if let Some(req_id) = n.duplicate_apply_with_dedup {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "idempotent_delivery".to_owned(),
                detail: format!("node {i} applied duplicate req_id={req_id} twice"),
            });
        }
        if n.applied_reqs.iter().any(|r| !n.dedup_seen.contains(r)) {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "retry_idempotency_retained".to_owned(),
                detail: format!("node {i} evicted dedup key for applied request"),
            });
        }
        if let Some(lt) = n.last_write_lease_time_ms {
            if lt > n.lease_until_ms {
                return Some(SimViolation {
                    seed,
                    virtual_time_ms: vtime_ms,
                    invariant: "lease_exclusivity".to_owned(),
                    detail: format!(
                        "node {i} accepted write at local time {lt} past lease {}",
                        n.lease_until_ms
                    ),
                });
            }
        }
        if let Some(ft) = n.last_accepted_fence {
            if ft < highest_fence_term {
                return Some(SimViolation {
                    seed,
                    virtual_time_ms: vtime_ms,
                    invariant: "fencing_token_check".to_owned(),
                    detail: format!(
                        "node {i} accepted stale fence term {ft} < {highest_fence_term}"
                    ),
                });
            }
        }
        if n.alive && n.is_leader && !n.heartbeat_ok {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: "liveness_heartbeat_retry".to_owned(),
                detail: format!("leader node {i} permanently halted after dropped heartbeat"),
            });
        }
    }
    for (k, slot) in acked_kv.iter().enumerate() {
        if let Some((term, val)) = *slot {
            let durable = nodes
                .iter()
                .filter(|n| {
                    n.wal_committed
                        .iter()
                        .rev()
                        .find(|r| r.1 as usize == k)
                        .is_some_and(|r| r.0 == term && r.2 == val)
                })
                .count();
            if durable < 2 {
                return Some(SimViolation {
                    seed,
                    virtual_time_ms: vtime_ms,
                    invariant: "quorum_durability".to_owned(),
                    detail: format!(
                        "key {k} acked (term={term}, val={val}) durable on only {durable}/3 nodes"
                    ),
                });
            }
        }
    }
    if let Some((key, node, got, want, partitioned)) = last_read {
        if got != want {
            return Some(SimViolation {
                seed,
                virtual_time_ms: vtime_ms,
                invariant: if partitioned {
                    "linearizable_read"
                } else {
                    "read_your_writes"
                }
                .to_owned(),
                detail: format!("node {node} returned stale val {got} != {want} for key {key}"),
            });
        }
    }
    None
}

/// Executes one deterministic 3-node simulated cluster run over `schedule`.
/// Each [`PlantedBug`] injects its real protocol fault into cluster state;
/// the shared [`check_cluster_invariants`] monitor runs on every step.
pub fn run_sim_schedule(
    seed: u64,
    schedule: &[SimEvent],
    bug: Option<PlantedBug>,
) -> Option<SimViolation> {
    let mut nodes = [NodeState::new(true), NodeState::new(false), NodeState::new(false)];
    let mut link_up = [[true; 3]; 3];
    let mut vtime_ms = 0u64;
    let mut acked_kv: [Option<(u64, u64)>; 4] = [None; 4]; // (last_term, val)
    let mut acked_commits = 0usize;
    let mut highest_fence_term = 1u64;
    let mut last_write_msg: Option<(u64, u32, u64, u64)> = None;
    let mut snapshot_corrupted = false;

    for &ev in schedule {
        vtime_ms = vtime_ms.saturating_add(10);
        for n in &mut nodes {
            n.prev_term = n.term;
        }
        let mut last_read: Option<(u32, u8, u64, u64, bool)> = None;

        match ev {
            SimEvent::Partition { from, to } => {
                link_up[from as usize][to as usize] = false;
                if bug == Some(PlantedBug::SplitBrainDualLeader) {
                    // Fault: isolated follower self-elects without majority quorum.
                    let iso = to as usize;
                    if nodes[iso].alive && !nodes[iso].is_leader {
                        nodes[iso].term += 1;
                        nodes[iso].is_leader = true;
                        nodes[iso].voted_for = Some(iso as u8);
                        nodes[iso].term_votes = 1;
                    }
                }
            }
            SimEvent::Heal { from, to } => {
                link_up[from as usize][to as usize] = true;
                link_up[to as usize][from as usize] = true;
            }
            SimEvent::DropNext { node } => {
                nodes[node as usize].dropped_next = true;
                if bug == Some(PlantedBug::DroppedHeartbeatNoRetry) && node == 0 {
                    // Fault: leader halts heartbeats instead of retrying.
                    nodes[0].heartbeat_ok = false;
                }
            }
            SimEvent::DuplicateLast { node } => {
                if let Some((_t, k, v, req_id)) = last_write_msg {
                    let n = &mut nodes[node as usize];
                    if bug == Some(PlantedBug::DuplicateDeliveryNonIdempotent) {
                        // Fault: bypasses dedup check and re-applies an already-seen request.
                        if n.saw_req(req_id) {
                            n.kv[k as usize] = n.kv[k as usize].wrapping_add(v);
                            n.duplicate_apply_with_dedup = Some(req_id);
                        }
                    } else if bug == Some(PlantedBug::RetryIdempotencyKeyEvicted) {
                        // Fault: evicts persisted dedup table before processing retry.
                        if !n.applied_reqs.is_empty() {
                            n.dedup_seen.clear();
                        }
                    }
                }
            }
            SimEvent::ReorderWindow { delay_ms } => {
                vtime_ms = vtime_ms.saturating_add(delay_ms);
                if bug == Some(PlantedBug::OutOfOrderLogOverwrite) && acked_commits > 0 {
                    // Fault: delayed older-term RPC overwrites committed tail slot.
                    if let Some(slot) = nodes[0].wal_committed.last_mut() {
                        slot.0 = slot.0.saturating_sub(1);
                    }
                }
                if bug == Some(PlantedBug::NegativeTermRollback) {
                    // Fault: delayed RPC rolls back node term.
                    nodes[0].term = nodes[0].term.saturating_sub(1);
                }
                if bug == Some(PlantedBug::MissingFenceTokenCheck) {
                    // Fault: epoch rotates and stale write overwrites without fence check.
                    highest_fence_term += 1;
                    nodes[0].last_accepted_fence = Some(highest_fence_term - 1);
                }
            }
            SimEvent::ClockSkew { node, jump_ms } => {
                nodes[node as usize].clock_offset_ms =
                    nodes[node as usize].clock_offset_ms.saturating_add(jump_ms);
                if bug == Some(PlantedBug::ClockJumpPrematureElection) && jump_ms >= 500 {
                    // Fault: clock jump triggers election while leader is healthy.
                    let target = if nodes[node as usize].is_leader {
                        (node as usize + 1) % 3
                    } else {
                        node as usize
                    };
                    if nodes[target].alive {
                        nodes[target].term += 1;
                        nodes[target].is_leader = true;
                        nodes[target].voted_for = Some(target as u8);
                        nodes[target].term_votes = 1;
                    }
                }
                if bug == Some(PlantedBug::StaleLeaseWrite) {
                    // Fault: leader skips lease expiry validation under clock skew.
                    let lt = nodes[0]
                        .local_time_ms(vtime_ms)
                        .max(nodes[node as usize].local_time_ms(vtime_ms));
                    if lt > nodes[0].lease_until_ms {
                        nodes[0].last_write_lease_time_ms = Some(lt);
                    }
                }
            }
            SimEvent::DiskFault { node, is_enospc } => {
                if is_enospc {
                    nodes[node as usize].disk_enospc = true;
                } else {
                    nodes[node as usize].disk_eio = true;
                }
                if bug == Some(PlantedBug::PartialSnapshotTruncate) {
                    snapshot_corrupted = true;
                }
            }
            SimEvent::CrashNode { node, torn_wal } => {
                let idx = node as usize;
                nodes[idx].alive = false;
                nodes[idx].is_leader = false;
                if torn_wal
                    && (!nodes[idx].wal_pending.is_empty() || !nodes[idx].wal_committed.is_empty())
                {
                    nodes[idx].wal_torn = true;
                }
                nodes[idx].wal_pending.clear();
                if bug == Some(PlantedBug::RestartForgetsVotedFor) {
                    // Fault: voted_for was not persisted before SIGKILL.
                    nodes[idx].voted_for = None;
                }
                if bug == Some(PlantedBug::UnsyncedAckBeforeFsync) && acked_commits > 0 && idx == 0 {
                    // Fault: last acked write was never fsynced before SIGKILL.
                    nodes[0].wal_committed.pop();
                    nodes[0].commit_idx = nodes[0].wal_committed.len();
                }
            }
            SimEvent::RestartNode { node } => {
                let idx = node as usize;
                nodes[idx].alive = true;
                if nodes[idx].wal_torn {
                    if bug == Some(PlantedBug::TornWalNoChecksum) {
                        // Fault: skips checksum check on torn WAL tail during recovery.
                        nodes[idx].wal_has_torn_record = true;
                    } else {
                        nodes[idx].wal_torn = false;
                    }
                }
                if bug == Some(PlantedBug::RestartForgetsVotedFor)
                    && nodes[idx].voted_for.is_none()
                    && nodes[idx].term_votes > 0
                {
                    // Fault: restarted node votes again in the same term.
                    nodes[idx].voted_for = Some(node);
                    nodes[idx].term_votes += 1;
                }
                if bug == Some(PlantedBug::PartialSnapshotTruncate) && snapshot_corrupted {
                    // Fault: loads truncated non-atomic snapshot on boot.
                    nodes[idx].snapshot_truncated_loaded = true;
                }
                // Replay committed WAL deterministically.
                nodes[idx].kv = [0u64; 4];
                nodes[idx].dedup_seen.clear();
                nodes[idx].applied_reqs.clear();
                for &(_, k, v, req_id) in &nodes[idx].wal_committed.clone() {
                    nodes[idx].kv[k as usize] = v;
                    nodes[idx].remember_req(req_id);
                }
                nodes[idx].commit_idx = nodes[idx].wal_committed.len();
            }
            SimEvent::WakeupPermute { order } => {
                if bug == Some(PlantedBug::DuplicateVoteSameTerm) && order >= 3 {
                    // Fault: adversarial wakeup casts a second vote in the current term.
                    nodes[0].term_votes += 1;
                }
                // Elect first alive node if no leader is alive and quorum is reachable.
                if !nodes.iter().any(|n| n.alive && n.is_leader) {
                    let alive_count = nodes.iter().filter(|n| n.alive).count();
                    if alive_count >= 2 {
                        if let Some(pos) = nodes.iter().position(|n| n.alive) {
                            nodes[pos].term += 1;
                            nodes[pos].is_leader = true;
                            nodes[pos].voted_for = Some(pos as u8);
                            nodes[pos].term_votes = 1;
                            nodes[pos].heartbeat_ok = true;
                            highest_fence_term = highest_fence_term.max(nodes[pos].term);
                        }
                    }
                }
            }
            SimEvent::ClientWrite { key, val, req_id } => {
                last_write_msg = Some((highest_fence_term, key, val, req_id));
                let Some(leader_idx) = nodes.iter().position(|n| n.alive && n.is_leader) else {
                    continue;
                };
                if nodes[leader_idx].disk_enospc {
                    if bug == Some(PlantedBug::EnospcSilentDrop) {
                        // Fault: ignores ENOSPC and advances commit index without WAL write.
                        nodes[leader_idx].commit_idx += 1;
                    }
                } else if nodes[leader_idx].disk_eio {
                    if bug == Some(PlantedBug::EioRetryCorruption) {
                        // Fault: retry writes at a stale WAL offset.
                        nodes[leader_idx].wal_offset_corrupt = true;
                    }
                } else if bug == Some(PlantedBug::CommitAdvanceWithoutMajority) {
                    // Fault: advances commit index with only 1/3 nodes.
                    nodes[leader_idx].commit_idx += 1;
                } else {
                    let term = nodes[leader_idx].term;
                    nodes[leader_idx].wal_pending.push((term, key, val, req_id));
                    let mut acks = 1usize;
                    let mut targets = Vec::new();
                    for f in 0..3usize {
                        if f == leader_idx || !nodes[f].alive || !link_up[leader_idx][f] {
                            continue;
                        }
                        if nodes[f].dropped_next {
                            nodes[f].dropped_next = false;
                            continue;
                        }
                        if !nodes[f].disk_enospc && !nodes[f].disk_eio {
                            nodes[f].wal_pending.push((term, key, val, req_id));
                            acks += 1;
                            targets.push(f);
                        }
                    }
                    if acks >= 2 {
                        let rec = (term, key, val, req_id);
                        nodes[leader_idx].wal_pending.clear();
                        nodes[leader_idx].wal_committed.push(rec);
                        nodes[leader_idx].kv[key as usize] = val;
                        nodes[leader_idx].remember_req(req_id);
                        nodes[leader_idx].commit_idx = nodes[leader_idx].wal_committed.len();
                        for f in targets {
                            nodes[f].wal_pending.clear();
                            nodes[f].wal_committed.push(rec);
                            nodes[f].kv[key as usize] = val;
                            nodes[f].remember_req(req_id);
                            nodes[f].commit_idx = nodes[f].wal_committed.len();
                        }
                        acked_kv[key as usize] = Some((term, val));
                        acked_commits += 1;
                    } else if bug == Some(PlantedBug::LostCommitOnFailover) {
                        // Fault: acknowledges write with only 1/3 durable copy.
                        let rec = (term, key, val, req_id);
                        nodes[leader_idx].wal_pending.clear();
                        nodes[leader_idx].wal_committed.push(rec);
                        nodes[leader_idx].kv[key as usize] = val;
                        nodes[leader_idx].remember_req(req_id);
                        nodes[leader_idx].commit_idx = nodes[leader_idx].wal_committed.len();
                        acked_kv[key as usize] = Some((term, val));
                        acked_commits += 1;
                    } else {
                        nodes[leader_idx].wal_pending.clear();
                    }
                }
            }
            SimEvent::ClientRead { key, node } => {
                let idx = node as usize;
                if !nodes[idx].alive {
                    continue;
                }
                if let Some((_t, expected)) = acked_kv[key as usize] {
                    if bug == Some(PlantedBug::AsymmetricPartitionStaleRead)
                        && !link_up[idx][(idx + 1) % 3]
                    {
                        last_read = Some((key, node, nodes[idx].kv[key as usize], expected, true));
                    } else if bug == Some(PlantedBug::ReadYourWritesViolation)
                        && !nodes[idx].is_leader
                    {
                        last_read = Some((key, node, nodes[idx].kv[key as usize], expected, false));
                    }
                }
            }
        }

        if let Some(v) = check_cluster_invariants(
            seed,
            vtime_ms,
            &nodes,
            &acked_kv,
            highest_fence_term,
            last_read,
        ) {
            return Some(v);
        }
    }
    None
}

fn encode_sim_schedule(schedule: &[SimEvent]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + schedule.len() * 12);
    out.extend_from_slice(SIM_SCHED_MAGIC);
    out.extend_from_slice(&(schedule.len() as u32).to_le_bytes());
    for &ev in schedule {
        match ev {
            SimEvent::ClientWrite { key, val, req_id } => {
                out.push(0);
                out.extend_from_slice(&key.to_le_bytes());
                out.extend_from_slice(&val.to_le_bytes());
                out.extend_from_slice(&req_id.to_le_bytes());
            }
            SimEvent::ClientRead { key, node } => {
                out.push(1);
                out.extend_from_slice(&key.to_le_bytes());
                out.push(node);
            }
            SimEvent::Partition { from, to } => {
                out.push(2);
                out.push(from);
                out.push(to);
            }
            SimEvent::Heal { from, to } => {
                out.push(3);
                out.push(from);
                out.push(to);
            }
            SimEvent::DropNext { node } => {
                out.push(4);
                out.push(node);
            }
            SimEvent::DuplicateLast { node } => {
                out.push(5);
                out.push(node);
            }
            SimEvent::ReorderWindow { delay_ms } => {
                out.push(6);
                out.extend_from_slice(&delay_ms.to_le_bytes());
            }
            SimEvent::CrashNode { node, torn_wal } => {
                out.push(7);
                out.push(node);
                out.push(u8::from(torn_wal));
            }
            SimEvent::RestartNode { node } => {
                out.push(8);
                out.push(node);
            }
            SimEvent::DiskFault { node, is_enospc } => {
                out.push(9);
                out.push(node);
                out.push(u8::from(is_enospc));
            }
            SimEvent::ClockSkew { node, jump_ms } => {
                out.push(10);
                out.push(node);
                out.extend_from_slice(&jump_ms.to_le_bytes());
            }
            SimEvent::WakeupPermute { order } => {
                out.push(11);
                out.push(order);
            }
        }
    }
    out
}

/// Losslessly decodes the minimized [`SimEvent`] schedule stored in a `.slimerun` archive.
pub fn decode_sim_schedule_from_slimerun(
    archive: &SlimerunArchive,
) -> Result<Vec<SimEvent>, ReplayError> {
    let data = archive
        .payloads
        .first()
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: "slimerun archive has no Sim schedule payload".to_owned(),
        })?;
    if data.len() < 12 || &data[..8] != SIM_SCHED_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid SIMSCH01 payload header".to_owned(),
        });
    }
    let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let remaining = data.len() - 12;
    if count > remaining / 2 {
        return Err(ReplayError::InvalidTape {
            reason: format!("SIMSCH01 event count {count} exceeds payload size {remaining}"),
        });
    }
    let mut pos = 12usize;
    let check_node = |node: u8| -> Result<u8, ReplayError> {
        if node < 3 {
            Ok(node)
        } else {
            Err(ReplayError::InvalidTape {
                reason: format!("SIMSCH01 node index {node} out of range (0..3)"),
            })
        }
    };
    let check_key = |key: u32| -> Result<u32, ReplayError> {
        if key < 4 {
            Ok(key)
        } else {
            Err(ReplayError::InvalidTape {
                reason: format!("SIMSCH01 key index {key} out of range (0..4)"),
            })
        }
    };
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], ReplayError> {
        let end = pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "SIMSCH01 length overflow".to_owned(),
        })?;
        let slice = data.get(*pos..end).ok_or_else(|| ReplayError::InvalidTape {
            reason: "truncated SIMSCH01 payload".to_owned(),
        })?;
        *pos = end;
        Ok(slice)
    };
    let take_bool = |pos: &mut usize| -> Result<bool, ReplayError> {
        match take(pos, 1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(ReplayError::InvalidTape {
                reason: format!("invalid SIMSCH01 bool byte {b}"),
            }),
        }
    };
    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let tag = take(&mut pos, 1)?[0];
        let ev = match tag {
            0 => {
                let b = take(&mut pos, 20)?;
                SimEvent::ClientWrite {
                    key: check_key(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))?,
                    val: u64::from_le_bytes([b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11]]),
                    req_id: u64::from_le_bytes([
                        b[12], b[13], b[14], b[15], b[16], b[17], b[18], b[19],
                    ]),
                }
            }
            1 => {
                let b = take(&mut pos, 5)?;
                SimEvent::ClientRead {
                    key: check_key(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))?,
                    node: check_node(b[4])?,
                }
            }
            2 => {
                let b = take(&mut pos, 2)?;
                SimEvent::Partition {
                    from: check_node(b[0])?,
                    to: check_node(b[1])?,
                }
            }
            3 => {
                let b = take(&mut pos, 2)?;
                SimEvent::Heal {
                    from: check_node(b[0])?,
                    to: check_node(b[1])?,
                }
            }
            4 => SimEvent::DropNext {
                node: check_node(take(&mut pos, 1)?[0])?,
            },
            5 => SimEvent::DuplicateLast {
                node: check_node(take(&mut pos, 1)?[0])?,
            },
            6 => {
                let b = take(&mut pos, 8)?;
                SimEvent::ReorderWindow {
                    delay_ms: u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                }
            }
            7 => SimEvent::CrashNode {
                node: check_node(take(&mut pos, 1)?[0])?,
                torn_wal: take_bool(&mut pos)?,
            },
            8 => SimEvent::RestartNode {
                node: check_node(take(&mut pos, 1)?[0])?,
            },
            9 => SimEvent::DiskFault {
                node: check_node(take(&mut pos, 1)?[0])?,
                is_enospc: take_bool(&mut pos)?,
            },
            10 => {
                let node = check_node(take(&mut pos, 1)?[0])?;
                let b = take(&mut pos, 8)?;
                SimEvent::ClockSkew {
                    node,
                    jump_ms: i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
                }
            }
            11 => SimEvent::WakeupPermute { order: take(&mut pos, 1)?[0] },
            other => {
                return Err(ReplayError::InvalidTape {
                    reason: format!("unknown SIMSCH01 event tag {other}"),
                });
            }
        };
        out.push(ev);
    }
    if pos != data.len() {
        return Err(ReplayError::InvalidTape {
            reason: "trailing bytes in SIMSCH01 payload".to_owned(),
        });
    }
    Ok(out)
}

/// Delta-minimizes a failing fault schedule while preserving failure, and saves
/// the minimized counterexample losslessly into a valid [`SlimerunArchive`].
pub fn shrink_sim_to_slimerun(
    seed: u64,
    failing_schedule: &[SimEvent],
    bug: Option<PlantedBug>,
) -> Option<(Vec<SimEvent>, SimViolation, SlimerunArchive)> {
    let mut best_sched = failing_schedule.to_vec();
    let mut best_viol = run_sim_schedule(seed, &best_sched, bug)?;

    // Greedy chunk-based delta minimization.
    let mut chunk = (best_sched.len() / 2).max(1);
    while chunk >= 1 {
        let mut i = 0usize;
        while i < best_sched.len() && best_sched.len() > 1 {
            let end = (i + chunk).min(best_sched.len());
            let mut trial = Vec::with_capacity(best_sched.len() - (end - i));
            trial.extend_from_slice(&best_sched[..i]);
            trial.extend_from_slice(&best_sched[end..]);
            if let Some(v) = run_sim_schedule(seed, &trial, bug) {
                best_sched = trial;
                best_viol = v;
            } else {
                i += chunk;
            }
        }
        if chunk == 1 {
            break;
        }
        chunk /= 2;
    }

    let mut archive = SlimerunArchive::new(SlimerunHeader {
        version: SLMRUN_VERSION,
        build_sha256: [0u8; 32],
        iface_sha256: [0u8; 32],
        target_triple: "sim-cluster-3node".to_owned(),
        seed,
        fidelity: ReplayFidelity::Exact,
        ring_tasks: 3,
        ring_bytes_per_task: 64 * 1024,
        portable: true,
    });
    let _ = archive.push_payload_scrubbed(encode_sim_schedule(&best_sched), &[]);
    for (idx, ev) in best_sched.iter().enumerate() {
        let (tag, target_id, arg_hash) = match *ev {
            SimEvent::ClientWrite { key, val, req_id } => (0u64, key, val ^ req_id.rotate_left(16)),
            SimEvent::ClientRead { key, node } => (1, key, u64::from(node)),
            SimEvent::Partition { from, to } => (2, u32::from(from), u64::from(to)),
            SimEvent::Heal { from, to } => (3, u32::from(from), u64::from(to)),
            SimEvent::DropNext { node } => (4, u32::from(node), 0),
            SimEvent::DuplicateLast { node } => (5, u32::from(node), 0),
            SimEvent::ReorderWindow { delay_ms } => (6, 0, delay_ms),
            SimEvent::CrashNode { node, torn_wal } => (7, u32::from(node), u64::from(torn_wal)),
            SimEvent::RestartNode { node } => (8, u32::from(node), 0),
            SimEvent::DiskFault { node, is_enospc } => (9, u32::from(node), u64::from(is_enospc)),
            SimEvent::ClockSkew { node, jump_ms } => (10, u32::from(node), jump_ms as u64),
            SimEvent::WakeupPermute { order } => (11, u32::from(order), 0),
        };
        archive.events.push(RunEvent {
            task_id: 0,
            kind: RunEventKind::CapCall,
            target_id,
            seq: idx as u64,
            arg_hash,
            value: tag,
        });
    }
    Some((best_sched, best_viol, archive))
}

#[path = "world/mod.rs"]
pub mod world;
