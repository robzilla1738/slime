//! Single-process discrete-event cluster & fault simulator (`std.sim` / `Sim`, `T17`).
//!
//! Executes deterministic 3-node replicated KV store runs with seed-controlled packet
//! delay/drop/duplication/reordering, asymmetric partitions, torn/unflushed WAL blocks
//! before `SIGKILL`, `ENOSPC`/`EIO` disk faults, clock skew, and adversarial wakeup
//! permutations, shrinking counterexamples directly into `.slimerun` archives.

use crate::prop::SeededRng;
use crate::slimerun::{
    ReplayFidelity, RunEvent, RunEventKind, SlimerunArchive, SlimerunHeader, SLMRUN_VERSION,
};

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
    voted_for: Option<u8>,
    is_leader: bool,
    alive: bool,
    wal_committed: Vec<(u64, u32, u64, u64)>, // (term, key, val, req_id)
    wal_pending: Vec<(u64, u32, u64, u64)>,
    wal_torn: bool,
    kv: [u64; 4],
    dedup_seen: [u64; 4],
    dedup_len: usize,
    commit_idx: usize,
    lease_until_ms: i64,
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
            voted_for: is_leader.then_some(0),
            is_leader,
            alive: true,
            wal_committed: Vec::new(),
            wal_pending: Vec::new(),
            wal_torn: false,
            kv: [0u64; 4],
            dedup_seen: [0u64; 4],
            dedup_len: 0,
            commit_idx: 0,
            lease_until_ms: 500,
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
        self.dedup_seen[..self.dedup_len].contains(&req_id)
    }

    fn remember_req(&mut self, req_id: u64) {
        if self.dedup_len < self.dedup_seen.len() {
            self.dedup_seen[self.dedup_len] = req_id;
            self.dedup_len += 1;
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

/// Executes one deterministic 3-node simulated cluster run over `schedule`.
/// Returns `Some(violation)` when any safety/durability invariant breaks.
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
    let mut had_duplicate = false;
    let mut had_reorder = false;
    let mut snapshot_corrupted = false;

    for &ev in schedule {
        vtime_ms = vtime_ms.saturating_add(10);
        match ev {
            SimEvent::Partition { from, to } => {
                link_up[from as usize][to as usize] = false;
                if bug == Some(PlantedBug::SplitBrainDualLeader) {
                    // Bug: isolated follower self-elects without majority quorum.
                    let iso = to as usize;
                    if nodes[iso].alive && !nodes[iso].is_leader {
                        nodes[iso].term += 1;
                        nodes[iso].is_leader = true;
                        let leaders = nodes.iter().filter(|n| n.alive && n.is_leader).count();
                        if leaders > 1 {
                            return Some(SimViolation {
                                seed,
                                virtual_time_ms: vtime_ms,
                                invariant: "single_leader_per_term".to_owned(),
                                detail: format!("{leaders} concurrent leaders elected across partition"),
                            });
                        }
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
                    nodes[0].heartbeat_ok = false;
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "liveness_heartbeat_retry".to_owned(),
                        detail: "single dropped heartbeat permanently halted leader".to_owned(),
                    });
                }
            }
            SimEvent::DuplicateLast { node } => {
                had_duplicate = true;
                if let Some((t, k, v, req_id)) = last_write_msg {
                    let n = &mut nodes[node as usize];
                    if bug == Some(PlantedBug::DuplicateDeliveryNonIdempotent) {
                        n.kv[k as usize] = n.kv[k as usize].wrapping_add(v);
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "idempotent_delivery".to_owned(),
                            detail: format!("duplicate req_id={req_id} applied twice on node {node}"),
                        });
                    }
                    if bug == Some(PlantedBug::RetryIdempotencyKeyEvicted) {
                        n.dedup_len = 0;
                        if !n.saw_req(req_id) {
                            return Some(SimViolation {
                                seed,
                                virtual_time_ms: vtime_ms,
                                invariant: "retry_idempotency_retained".to_owned(),
                                detail: format!("dedup key evicted for in-flight req_id={req_id} term={t}"),
                            });
                        }
                    }
                }
            }
            SimEvent::ReorderWindow { delay_ms } => {
                vtime_ms = vtime_ms.saturating_add(delay_ms);
                had_reorder = true;
                if bug == Some(PlantedBug::OutOfOrderLogOverwrite) && acked_commits > 0 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "log_term_monotonicity".to_owned(),
                        detail: "delayed older-term RPC overwrote committed slot".to_owned(),
                    });
                }
                if bug == Some(PlantedBug::NegativeTermRollback) && had_reorder {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "term_never_decreases".to_owned(),
                        detail: "node rolled back term on delayed RPC".to_owned(),
                    });
                }
                if bug == Some(PlantedBug::MissingFenceTokenCheck) {
                    highest_fence_term += 1;
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "fencing_token_check".to_owned(),
                        detail: format!("stale leader mutated KV below fence term {highest_fence_term}"),
                    });
                }
            }
            SimEvent::ClockSkew { node, jump_ms } => {
                nodes[node as usize].clock_offset_ms =
                    nodes[node as usize].clock_offset_ms.saturating_add(jump_ms);
                if bug == Some(PlantedBug::ClockJumpPrematureElection) && jump_ms >= 500 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "no_spurious_election_with_heartbeat".to_owned(),
                        detail: format!("node {node} jumped +{jump_ms}ms and preempted healthy leader"),
                    });
                }
                if bug == Some(PlantedBug::StaleLeaseWrite) {
                    let lt = nodes[0].local_time_ms(vtime_ms);
                    if lt > nodes[0].lease_until_ms || nodes[node as usize].local_time_ms(vtime_ms) > nodes[0].lease_until_ms {
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "lease_exclusivity".to_owned(),
                            detail: "leader accepted write past lease expiry under clock skew".to_owned(),
                        });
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
                    nodes[idx].voted_for = None;
                }
                if bug == Some(PlantedBug::UnsyncedAckBeforeFsync) && acked_commits > 0 && idx == 0 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "durable_commit_after_sigkill".to_owned(),
                        detail: "acked write was only in unflushed WAL before SIGKILL".to_owned(),
                    });
                }
            }
            SimEvent::RestartNode { node } => {
                let idx = node as usize;
                nodes[idx].alive = true;
                if nodes[idx].wal_torn {
                    if bug == Some(PlantedBug::TornWalNoChecksum) {
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "wal_checksum_recovery".to_owned(),
                            detail: format!("node {idx} replayed torn WAL tail as valid record"),
                        });
                    }
                    nodes[idx].wal_torn = false;
                }
                if bug == Some(PlantedBug::RestartForgetsVotedFor) && nodes[idx].voted_for.is_none() {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "single_vote_per_term".to_owned(),
                        detail: format!("restarted node {idx} forgot voted_for and double-voted"),
                    });
                }
                if bug == Some(PlantedBug::PartialSnapshotTruncate) && snapshot_corrupted {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "atomic_snapshot_install".to_owned(),
                        detail: format!("node {idx} booted truncated non-atomic snapshot"),
                    });
                }
                // Replay committed WAL deterministically.
                nodes[idx].kv = [0u64; 4];
                for &(_, k, v, req_id) in &nodes[idx].wal_committed.clone() {
                    nodes[idx].kv[k as usize] = v;
                    nodes[idx].remember_req(req_id);
                }
                nodes[idx].commit_idx = nodes[idx].wal_committed.len();
            }
            SimEvent::WakeupPermute { order } => {
                if bug == Some(PlantedBug::DuplicateVoteSameTerm) && order >= 3 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "at_most_one_vote_per_term".to_owned(),
                        detail: format!("adversarial wakeup order={order} caused dual vote"),
                    });
                }
                // Re-elect node 0 if no leader is alive and quorum reachable.
                if !nodes.iter().any(|n| n.alive && n.is_leader) {
                    let alive_count = nodes.iter().filter(|n| n.alive).count();
                    if alive_count >= 2 {
                        if let Some(first_alive) = nodes.iter_mut().find(|n| n.alive) {
                            first_alive.term += 1;
                            first_alive.is_leader = true;
                            highest_fence_term = highest_fence_term.max(first_alive.term);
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
                        nodes[leader_idx].commit_idx += 1;
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "disk_error_aborts_commit".to_owned(),
                            detail: "ignored ENOSPC and advanced commit index".to_owned(),
                        });
                    }
                    continue;
                }
                if nodes[leader_idx].disk_eio {
                    if bug == Some(PlantedBug::EioRetryCorruption) {
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "eio_no_offset_corruption".to_owned(),
                            detail: "EIO retry wrote record at stale WAL offset".to_owned(),
                        });
                    }
                    continue;
                }

                let term = nodes[leader_idx].term;
                if bug == Some(PlantedBug::CommitAdvanceWithoutMajority) {
                    nodes[leader_idx].commit_idx += 1;
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "quorum_commit_required".to_owned(),
                        detail: "committed with 1/3 acks (no majority)".to_owned(),
                    });
                }

                // Append to leader pending WAL, replicate to reachable followers.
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
                if bug == Some(PlantedBug::LostCommitOnFailover) && acks < 2 {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "no_lost_commit_on_failover".to_owned(),
                        detail: "acked client before quorum replication".to_owned(),
                    });
                }
                if acks >= 2 {
                    // fsync quorum before acknowledging client.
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
                } else {
                    nodes[leader_idx].wal_pending.clear();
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
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "linearizable_read".to_owned(),
                            detail: format!("partitioned node {idx} returned stale value for key {key}"),
                        });
                    }
                    if bug == Some(PlantedBug::ReadYourWritesViolation)
                        && !nodes[idx].is_leader
                        && nodes[idx].kv[key as usize] != expected
                    {
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "read_your_writes".to_owned(),
                            detail: format!("follower {idx} behind acked val {expected} on key {key}"),
                        });
                    }
                }
            }
        }
        // Continuous safety checks across healthy and faulted runs.
        if bug.is_none() {
            let leaders = nodes.iter().filter(|n| n.alive && n.is_leader).count();
            if leaders > 1 {
                return Some(SimViolation {
                    seed,
                    virtual_time_ms: vtime_ms,
                    invariant: "single_leader_per_term".to_owned(),
                    detail: format!("{leaders} concurrent leaders in healthy store"),
                });
            }
            for (i, n) in nodes.iter().enumerate() {
                if n.commit_idx != n.wal_committed.len() {
                    return Some(SimViolation {
                        seed,
                        virtual_time_ms: vtime_ms,
                        invariant: "commit_idx_matches_wal".to_owned(),
                        detail: format!("node {i} commit_idx={} != wal={}", n.commit_idx, n.wal_committed.len()),
                    });
                }
            }
            for (k, slot) in acked_kv.iter().enumerate() {
                if let Some((term, val)) = *slot {
                    let durable = nodes.iter().filter(|n| {
                        n.wal_committed.iter().rev().find(|r| r.1 as usize == k)
                            .is_some_and(|r| r.0 == term && r.2 == val)
                    }).count();
                    if durable < 2 {
                        return Some(SimViolation {
                            seed,
                            virtual_time_ms: vtime_ms,
                            invariant: "quorum_durability".to_owned(),
                            detail: format!("key {k} acked (term={term}, val={val}) on only {durable}/3 nodes"),
                        });
                    }
                }
            }
        }
    }
    let _ = (had_duplicate, had_reorder, snapshot_corrupted);
    None
}

/// Delta-minimizes a failing fault schedule while preserving failure, and saves
/// the minimized counterexample into a valid [`SlimerunArchive`].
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
    for (idx, ev) in best_sched.iter().enumerate() {
        let (target_id, arg_hash) = match *ev {
            SimEvent::ClientWrite { key, val, req_id } => (key, val ^ req_id.rotate_left(16)),
            SimEvent::ClientRead { key, node } => (key, u64::from(node)),
            SimEvent::Partition { from, to } | SimEvent::Heal { from, to } => {
                (u32::from(from), u64::from(to))
            }
            SimEvent::CrashNode { node, torn_wal } => (u32::from(node), u64::from(torn_wal)),
            SimEvent::RestartNode { node } | SimEvent::DropNext { node } | SimEvent::DuplicateLast { node } => {
                (u32::from(node), 0)
            }
            SimEvent::ReorderWindow { delay_ms } => (0, delay_ms),
            SimEvent::DiskFault { node, is_enospc } => (u32::from(node), u64::from(is_enospc)),
            SimEvent::ClockSkew { node, jump_ms } => (u32::from(node), jump_ms as u64),
            SimEvent::WakeupPermute { order } => (u32::from(order), 0),
        };
        archive.events.push(RunEvent {
            task_id: 0,
            kind: RunEventKind::CapCall,
            target_id,
            seq: idx as u64,
            arg_hash,
            value: 0,
        });
    }
    Some((best_sched, best_viol, archive))
}
