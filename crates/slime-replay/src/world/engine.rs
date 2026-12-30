//! Core single-process multi-service simulation engine (`World`), fault injector,
//! `slime_vm::Vm` service adapter (`VmServiceAdapter`), rewind/fork snapshots,
//! and lossless `.slimerun` fault-schedule shrinking (`W05WLD01`).

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::time::Instant;

use slime_mir::Module;
use slime_vm::{CapabilityProvider, Value, Vm};

use crate::identity::sha256;
use crate::prop::{BranchEdge, EdgeCoverage, SeededRng};
use crate::slimerun::{
    ReplayFidelity, RunEvent, RunEventKind, SlimerunArchive, SlimerunHeader, SLMRUN_VERSION,
};
use crate::snapshot::{
    decode_snapshot_bin, encode_snapshot_bin, restore_vm, snapshot_vm, SnapshotHeader,
};
use crate::sim::world::clock::{speedup_ratio, NodeClock};
use crate::sim::world::disk::SimDisk;
use crate::sim::world::network::{LinkConfig, NetEvent, SimNetwork};
use crate::sim::world::{NodeId, WorldDigest, WorldError};

/// Maximum service nodes per world simulation.
pub const MAX_NODES: usize = 64;
/// Maximum queued scheduled events at any instant.
pub const MAX_EVENTS: usize = 200_000;
/// Binary magic identifying serialized W05 fault schedules inside `.slimerun` archives.
pub const WORLD_FAULTS_MAGIC: &[u8; 8] = b"W05WLD01";

/// Every fault class injectable against network, disk, time, lifecycle, and wakeups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorldFaultKind {
    // Network faults
    NetDropBurst { from: NodeId, to: NodeId, count: u32 },
    NetDelay { from: NodeId, to: NodeId, extra_delay_ns: u64 },
    NetDuplicateBurst { from: NodeId, to: NodeId, count: u32 },
    NetCorruptBurst { from: NodeId, to: NodeId, count: u32 },
    NetReorder { from: NodeId, to: NodeId, permille: u16 },
    NetResetBurst { from: NodeId, to: NodeId, count: u32 },
    NetPartitionAsym { from: NodeId, to: NodeId },
    NetPartitionSym { a: NodeId, b: NodeId },
    NetHeal { from: NodeId, to: NodeId },
    NetHealAll,
    NetFlap { from: NodeId, to: NodeId, transitions: u32 },
    // Disk faults
    DiskEnospc { node: NodeId, enabled: bool },
    DiskEioRead { node: NodeId, enabled: bool },
    DiskEioWrite { node: NodeId, enabled: bool },
    DiskBitRot { node: NodeId, path: String },
    DiskTornWrite { node: NodeId, enabled: bool },
    DiskFsyncStall { node: NodeId, stall_ns: u64 },
    DiskHeal { node: NodeId },
    // Time faults
    ClockWallJump { node: NodeId, delta_ns: i64 },
    ClockDrift { node: NodeId, drift_ppm: i64 },
    NodePause { node: NodeId, duration_ns: u64 },
    // Lifecycle & scheduling faults
    NodeCrash { node: NodeId },
    NodeRestart { node: NodeId },
    WakeupReorder { window_ns: u64 },
}

impl WorldFaultKind {
    pub fn class_index(&self) -> usize {
        match self {
            Self::NetDropBurst { .. } => 0,
            Self::NetDelay { .. } => 1,
            Self::NetDuplicateBurst { .. } => 2,
            Self::NetCorruptBurst { .. } => 3,
            Self::NetReorder { .. } => 4,
            Self::NetResetBurst { .. } => 5,
            Self::NetPartitionAsym { .. } => 6,
            Self::NetPartitionSym { .. } => 7,
            Self::NetHeal { .. } | Self::NetHealAll => 8,
            Self::NetFlap { .. } => 9,
            Self::DiskEnospc { .. } => 10,
            Self::DiskEioRead { .. } => 11,
            Self::DiskEioWrite { .. } => 12,
            Self::DiskBitRot { .. } => 13,
            Self::DiskTornWrite { .. } => 14,
            Self::DiskFsyncStall { .. } => 15,
            Self::DiskHeal { .. } => 16,
            Self::ClockWallJump { .. } => 17,
            Self::ClockDrift { .. } => 18,
            Self::NodePause { .. } => 19,
            Self::NodeCrash { .. } => 20,
            Self::NodeRestart { .. } => 21,
            Self::WakeupReorder { .. } => 22,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::NetDropBurst { .. } => "net_drop",
            Self::NetDelay { .. } => "net_delay",
            Self::NetDuplicateBurst { .. } => "net_duplicate",
            Self::NetCorruptBurst { .. } => "net_corrupt",
            Self::NetReorder { .. } => "net_reorder",
            Self::NetResetBurst { .. } => "net_reset",
            Self::NetPartitionAsym { .. } => "net_partition_asym",
            Self::NetPartitionSym { .. } => "net_partition_sym",
            Self::NetHeal { .. } => "net_heal",
            Self::NetHealAll => "net_heal_all",
            Self::NetFlap { .. } => "net_flap",
            Self::DiskEnospc { .. } => "disk_enospc",
            Self::DiskEioRead { .. } => "disk_eio_read",
            Self::DiskEioWrite { .. } => "disk_eio_write",
            Self::DiskBitRot { .. } => "disk_bit_rot",
            Self::DiskTornWrite { .. } => "disk_torn_write",
            Self::DiskFsyncStall { .. } => "disk_fsync_stall",
            Self::DiskHeal { .. } => "disk_heal",
            Self::ClockWallJump { .. } => "clock_wall_jump",
            Self::ClockDrift { .. } => "clock_drift",
            Self::NodePause { .. } => "node_pause",
            Self::NodeCrash { .. } => "node_crash",
            Self::NodeRestart { .. } => "node_restart",
            Self::WakeupReorder { .. } => "wakeup_reorder",
        }
    }
}

/// One timestamped fault injected into a [`World`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldFault {
    pub at_ns: u64,
    pub kind: WorldFaultKind,
}

/// Swarm-testing fault profile governing which fault families may fire during a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldFaultProfile {
    pub enable_network_faults: bool,
    pub enable_disk_faults: bool,
    pub enable_clock_faults: bool,
    pub enable_crash_faults: bool,
    pub enable_wakeup_reorder: bool,
    /// Mean inter-arrival interval between injected faults in virtual nanoseconds.
    pub fault_interval_ns: u64,
    /// Enable swarm-testing subset selection per seed (randomly toggles sub-families).
    pub swarm_mode: bool,
    /// Files eligible for silent bit-rot injection when disk faults fire.
    pub bit_rot_targets: Vec<String>,
}

impl Default for WorldFaultProfile {
    fn default() -> Self {
        Self {
            enable_network_faults: true,
            enable_disk_faults: true,
            enable_clock_faults: true,
            enable_crash_faults: true,
            enable_wakeup_reorder: true,
            fault_interval_ns: 120_000_000, // 120 ms
            swarm_mode: true,
            bit_rot_targets: vec!["wal.log".to_owned(), "snap.bin".to_owned()],
        }
    }
}

impl WorldFaultProfile {
    pub fn none() -> Self {
        Self {
            enable_network_faults: false,
            enable_disk_faults: false,
            enable_clock_faults: false,
            enable_crash_faults: false,
            enable_wakeup_reorder: false,
            fault_interval_ns: 0,
            swarm_mode: false,
            bit_rot_targets: Vec::new(),
        }
    }
}

/// Configuration for building a [`World`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldConfig {
    pub node_count: usize,
    pub seed: u64,
    pub max_virtual_ns: u64,
    pub max_events: usize,
    pub start_wall_ns: i64,
    pub default_link: LinkConfig,
    pub disk_quota_bytes: Option<usize>,
    pub fault_profile: WorldFaultProfile,
    /// Optional explicit fault script (disables auto-faults when non-empty if `use_only_script`).
    pub scripted_faults: Vec<WorldFault>,
    pub use_only_script: bool,
}

impl WorldConfig {
    pub fn new(node_count: usize, seed: u64) -> Self {
        Self {
            node_count,
            seed,
            max_virtual_ns: 30_000_000_000, // 30 s
            max_events: 50_000,
            start_wall_ns: 1_700_000_000_000_000_000,
            default_link: LinkConfig::default(),
            disk_quota_bytes: None,
            fault_profile: WorldFaultProfile::default(),
            scripted_faults: Vec::new(),
            use_only_script: false,
        }
    }

    pub fn validate(&self) -> Result<(), WorldError> {
        if self.node_count == 0 || self.node_count > MAX_NODES {
            return Err(WorldError::InvalidConfig(format!(
                "node_count {} outside 1..={MAX_NODES}",
                self.node_count
            )));
        }
        if self.max_events == 0 || self.max_events > 10_000_000 {
            return Err(WorldError::InvalidConfig(format!(
                "max_events {} outside 1..=10_000_000",
                self.max_events
            )));
        }
        if self.default_link.min_latency_ns > self.default_link.max_latency_ns {
            return Err(WorldError::InvalidConfig(
                "default_link min_latency_ns exceeds max_latency_ns".to_owned(),
            ));
        }
        for (label, p) in [
            ("drop_permille", self.default_link.drop_permille),
            ("duplicate_permille", self.default_link.duplicate_permille),
            ("corrupt_permille", self.default_link.corrupt_permille),
            ("reorder_permille", self.default_link.reorder_permille),
            ("reset_permille", self.default_link.reset_permille),
        ] {
            if p > 1000 {
                return Err(WorldError::InvalidConfig(format!(
                    "default_link {label} {p} exceeds 1000"
                )));
            }
        }
        Ok(())
    }
}

/// Cumulative runtime & fault metrics recorded during a [`World`] run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldMetrics {
    pub events_processed: u64,
    pub virtual_time_ns: u64,
    pub wall_elapsed_ns: u128,
    pub packets_sent: u64,
    pub packets_delivered: u64,
    pub packets_dropped: u64,
    pub packets_duplicated: u64,
    pub packets_corrupted: u64,
    pub packets_reordered: u64,
    pub net_resets: u64,
    pub crashes: u64,
    pub restarts: u64,
    pub pauses: u64,
    pub clock_jumps: u64,
    pub disk_torn_events: u64,
    pub disk_bit_rot_events: u64,
    pub disk_error_ops: u64,
    pub faults_injected: u64,
    pub client_acks: u64,
    pub unique_mir_edges: usize,
}

impl WorldMetrics {
    pub fn speedup(&self) -> f64 {
        speedup_ratio(self.virtual_time_ns, self.wall_elapsed_ns)
    }
}

/// Deterministic failure witness returned when an invariant fails inside [`World`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldFailure {
    pub seed: u64,
    pub virtual_time_ns: u64,
    pub wall_elapsed_ns: u128,
    pub invariant: String,
    pub detail: String,
    pub events_processed: u64,
    pub transcript_digest: u64,
    pub fault_history: Vec<WorldFault>,
}

/// Internal scheduled event kinds ordered strictly by `(at_ns, seq)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventPayload {
    Start { node: NodeId, boot_gen: u64 },
    Net { to: NodeId, event: NetEvent },
    Timer { node: NodeId, boot_gen: u64, timer_id: u64 },
    ClientReq { node: NodeId, req_id: u64, payload: Vec<u8> },
    Fault(WorldFaultKind),
    AutoFaultTick,
    ClientTick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledEvent {
    at_ns: u64,
    seq: u64,
    payload: EventPayload,
}

impl Ord for ScheduledEvent {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order for min-heap behavior via BinaryHeap.
        other
            .at_ns
            .cmp(&self.at_ns)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for ScheduledEvent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Outbound effects emitted by a service during one handler invocation.
#[derive(Clone, Debug, Default)]
pub struct PendingEffects {
    pub outbound: Vec<(NodeId, u16, Vec<u8>)>,
    pub timers: Vec<(u64, u64)>, // (delay_ns, timer_id)
    pub acks: Vec<(u64, Vec<u8>)>, // (req_id, response_bytes)
}

/// Restricted capability handle passed to each service handler.
/// Services can touch ONLY their own simulated disk, clock, RNG, and outbound queue.
pub struct ServiceContext<'a> {
    pub node_id: NodeId,
    pub virtual_now_ns: u64,
    pub clock: &'a NodeClock,
    pub disk: &'a mut SimDisk,
    pub rng: &'a mut SeededRng,
    pub node_count: usize,
    effects: &'a mut PendingEffects,
}

impl<'a> ServiceContext<'a> {
    pub fn mono_ns(&self) -> u64 {
        self.clock.mono_ns(self.virtual_now_ns)
    }

    pub fn wall_ns(&self) -> i64 {
        self.clock.wall_ns(self.virtual_now_ns)
    }

    pub fn send(&mut self, to: NodeId, port: u16, payload: Vec<u8>) {
        self.effects.outbound.push((to, port, payload));
    }

    pub fn set_timer(&mut self, delay_ns: u64, timer_id: u64) {
        self.effects.timers.push((delay_ns, timer_id));
    }

    pub fn ack_client(&mut self, req_id: u64, response: Vec<u8>) {
        self.effects.acks.push((req_id, response));
    }
}

/// Trait implemented by any service hosted inside a deterministic [`World`].
pub trait SimService {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>);
    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>);
    fn on_timer(&mut self, timer_id: u64, ctx: &mut ServiceContext<'_>);
    fn on_client_request(&mut self, req_id: u64, payload: Vec<u8>, ctx: &mut ServiceContext<'_>);
    fn on_crash(&mut self) {}
    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>);
    fn rare_state_features(&self) -> Vec<u64> {
        Vec::new()
    }
    fn take_branch_edges(&mut self) -> Vec<BranchEdge> {
        Vec::new()
    }
    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError>;
    fn restore_state(&mut self, bytes: &[u8]) -> Result<(), WorldError>;
}

/// Full point-in-time snapshot of a [`World`] enabling exact rewind and multiverse fork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSnapshot {
    pub virtual_now_ns: u64,
    pub next_seq: u64,
    pub alive: Vec<bool>,
    pub boot_gen: Vec<u64>,
    pub clocks: Vec<NodeClock>,
    pub disks: Vec<SimDisk>,
    pub network: SimNetwork,
    pub queue: Vec<ScheduledEvent>,
    pub service_states: Vec<Vec<u8>>,
    pub net_rng: SeededRng,
    pub disk_rng: SeededRng,
    pub fault_rng: SeededRng,
    pub client_rng: SeededRng,
    pub node_rngs: Vec<SeededRng>,
    pub metrics: WorldMetrics,
    pub digest: WorldDigest,
    pub fault_history: Vec<WorldFault>,
    pub edge_coverage: EdgeCoverage,
    pub active_fault_mask: u32,
}

/// Single-process deterministic whole-system world runner.
pub struct World<'svc> {
    pub config: WorldConfig,
    pub virtual_now_ns: u64,
    next_seq: u64,
    services: Vec<Box<dyn SimService + 'svc>>,
    pub alive: Vec<bool>,
    pub boot_gen: Vec<u64>,
    pub clocks: Vec<NodeClock>,
    pub disks: Vec<SimDisk>,
    pub network: SimNetwork,
    queue: BinaryHeap<ScheduledEvent>,
    net_rng: SeededRng,
    disk_rng: SeededRng,
    fault_rng: SeededRng,
    client_rng: SeededRng,
    node_rngs: Vec<SeededRng>,
    pub metrics: WorldMetrics,
    pub digest: WorldDigest,
    pub fault_history: Vec<WorldFault>,
    pub edge_coverage: EdgeCoverage,
    active_fault_mask: u32,
}

/// Callback invoked when a service acknowledges a client request.
pub type AckFn<'a, 'svc> = &'a mut dyn FnMut(NodeId, u64, &[u8], &World<'svc>);

impl<'svc> World<'svc> {
    pub fn new(config: WorldConfig, services: Vec<Box<dyn SimService + 'svc>>) -> Result<Self, WorldError> {
        config.validate()?;
        if services.len() != config.node_count {
            return Err(WorldError::InvalidConfig(format!(
                "expected {} services, got {}",
                config.node_count,
                services.len()
            )));
        }
        let mut master = SeededRng::new(config.seed);
        let net_rng = master.fork(0x4e45_5431);
        let disk_rng = master.fork(0x4449_534b);
        let mut fault_rng = master.fork(0x4641_554c);
        let client_rng = master.fork(0x434c_4945);
        let node_rngs = (0..config.node_count)
            .map(|i| master.fork(0x4e4f_4445u64.wrapping_add(i as u64 + 1)))
            .collect();
        let clocks = (0..config.node_count)
            .map(|i| NodeClock::new((i as u64) * 1_000_000, config.start_wall_ns, 0))
            .collect();
        let disks = (0..config.node_count)
            .map(|_| match config.disk_quota_bytes {
                Some(q) => SimDisk::with_quota(q),
                None => SimDisk::new(),
            })
            .collect();
        let network = SimNetwork::new(config.node_count, config.default_link.clone());

        // Swarm testing: each seed randomly picks a rich subset of enabled fault sub-families.
        let mut active_fault_mask = 0x1fu32; // bits: 0=net, 1=disk, 2=clock, 3=crash, 4=wakeup
        if config.fault_profile.swarm_mode {
            let mut m = 0u32;
            for bit in 0..5u32 {
                if (fault_rng.next_u64() % 100) < 70 {
                    m |= 1u32 << bit;
                }
            }
            if m == 0 {
                m = 1u32 << (fault_rng.next_u64() % 5);
            }
            active_fault_mask = m;
        }

        let mut world = Self {
            config,
            virtual_now_ns: 0,
            next_seq: 1,
            services,
            alive: vec![true; 0],
            boot_gen: vec![1; 0],
            clocks,
            disks,
            network,
            queue: BinaryHeap::new(),
            net_rng,
            disk_rng,
            fault_rng,
            client_rng,
            node_rngs,
            metrics: WorldMetrics::default(),
            digest: WorldDigest::new(),
            fault_history: Vec::new(),
            edge_coverage: EdgeCoverage::new(),
            active_fault_mask,
        };
        world.alive = vec![true; world.config.node_count];
        world.boot_gen = vec![1; world.config.node_count];

        for n in 0..world.config.node_count as NodeId {
            world.schedule(0, EventPayload::Start { node: n, boot_gen: 1 });
        }
        let scripted = world.config.scripted_faults.clone();
        for f in scripted {
            world.schedule(f.at_ns, EventPayload::Fault(f.kind));
        }
        if !world.config.use_only_script && world.config.fault_profile.fault_interval_ns > 0 {
            let first = world.sample_fault_delay_ns();
            world.schedule(first, EventPayload::AutoFaultTick);
        }
        Ok(world)
    }

    pub fn services(&self) -> &[Box<dyn SimService + 'svc>] {
        &self.services
    }

    pub fn services_mut(&mut self) -> &mut [Box<dyn SimService + 'svc>] {
        &mut self.services
    }

    pub fn client_rng_mut(&mut self) -> &mut SeededRng {
        &mut self.client_rng
    }

    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    pub fn schedule(&mut self, at_ns: u64, payload: EventPayload) -> bool {
        if self.queue.len() >= MAX_EVENTS {
            if matches!(payload, EventPayload::Net { .. }) {
                self.network.note_delivered();
                self.metrics.packets_dropped = self.metrics.packets_dropped.saturating_add(1);
            }
            return false;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.queue.push(ScheduledEvent { at_ns, seq, payload });
        true
    }

    pub fn schedule_client_request(&mut self, at_ns: u64, node: NodeId, req_id: u64, payload: Vec<u8>) {
        self.schedule(at_ns, EventPayload::ClientReq { node, req_id, payload });
    }

    pub fn schedule_fault(&mut self, at_ns: u64, kind: WorldFaultKind) {
        self.schedule(at_ns, EventPayload::Fault(kind));
    }

    pub fn schedule_client_ticker(&mut self, first_at_ns: u64) {
        self.schedule(first_at_ns, EventPayload::ClientTick);
    }

    fn sample_fault_delay_ns(&mut self) -> u64 {
        let base = self.config.fault_profile.fault_interval_ns.max(1_000_000);
        let half = (base / 2).max(1);
        half.saturating_add(self.fault_rng.gen_range_u64(base))
    }

    /// Captures a complete rewind/fork snapshot of every service, disk, clock, link, queue, and RNG.
    pub fn snapshot(&self) -> Result<WorldSnapshot, WorldError> {
        let mut service_states = Vec::with_capacity(self.services.len());
        for s in &self.services {
            service_states.push(s.snapshot_state()?);
        }
        Ok(WorldSnapshot {
            virtual_now_ns: self.virtual_now_ns,
            next_seq: self.next_seq,
            alive: self.alive.clone(),
            boot_gen: self.boot_gen.clone(),
            clocks: self.clocks.clone(),
            disks: self.disks.clone(),
            network: self.network.clone(),
            queue: self.queue.iter().cloned().collect(),
            service_states,
            net_rng: self.net_rng.clone(),
            disk_rng: self.disk_rng.clone(),
            fault_rng: self.fault_rng.clone(),
            client_rng: self.client_rng.clone(),
            node_rngs: self.node_rngs.clone(),
            metrics: self.metrics.clone(),
            digest: self.digest,
            fault_history: self.fault_history.clone(),
            edge_coverage: self.edge_coverage.clone(),
            active_fault_mask: self.active_fault_mask,
        })
    }

    /// Restores the entire world state from `snap` for deterministic rewind or fork branching.
    pub fn restore(&mut self, snap: &WorldSnapshot) -> Result<(), WorldError> {
        if snap.service_states.len() != self.services.len() {
            return Err(WorldError::Snapshot("service count mismatch".to_owned()));
        }
        for (svc, bytes) in self.services.iter_mut().zip(&snap.service_states) {
            svc.restore_state(bytes)?;
        }
        self.virtual_now_ns = snap.virtual_now_ns;
        self.next_seq = snap.next_seq;
        self.alive = snap.alive.clone();
        self.boot_gen = snap.boot_gen.clone();
        self.clocks = snap.clocks.clone();
        self.disks = snap.disks.clone();
        self.network = snap.network.clone();
        self.queue = snap.queue.iter().cloned().collect();
        self.net_rng = snap.net_rng.clone();
        self.disk_rng = snap.disk_rng.clone();
        self.fault_rng = snap.fault_rng.clone();
        self.client_rng = snap.client_rng.clone();
        self.node_rngs = snap.node_rngs.clone();
        self.metrics = snap.metrics.clone();
        self.digest = snap.digest;
        self.fault_history = snap.fault_history.clone();
        self.edge_coverage = snap.edge_coverage.clone();
        self.active_fault_mask = snap.active_fault_mask;
        Ok(())
    }

    /// Collects current rare-state signature tags combining world topology and service state.
    pub fn collect_state_features(&self) -> Vec<u64> {
        let mut feats = Vec::with_capacity(8);
        let mut alive_mask = 0u64;
        let mut paused_mask = 0u64;
        let mut disk_mask = 0u64;
        for i in 0..self.config.node_count.min(16) {
            if self.alive[i] {
                alive_mask |= 1u64 << i;
            }
            if self.clocks[i].is_paused(self.virtual_now_ns) {
                paused_mask |= 1u64 << i;
            }
            let df = &self.disks[i].faults;
            let bits = u64::from(df.enospc)
                | (u64::from(df.eio_write) << 1)
                | (u64::from(df.eio_read) << 2)
                | (u64::from(df.torn_write_on_crash) << 3);
            disk_mask |= bits << (i * 4);
        }
        feats.push(0x1000_0000_0000_0000 | alive_mask);
        feats.push(0x2000_0000_0000_0000 | self.network.active_partition_mask());
        if paused_mask != 0 {
            feats.push(0x3000_0000_0000_0000 | paused_mask);
        }
        if disk_mask != 0 {
            feats.push(0x4000_0000_0000_0000 | disk_mask);
        }
        for (i, svc) in self.services.iter().enumerate() {
            for f in svc.rare_state_features() {
                feats.push(0x5000_0000_0000_0000 ^ ((i as u64) << 40) ^ f);
            }
        }
        feats
    }

    fn drain_effects(&mut self, from: NodeId, boot_gen: u64, effects: PendingEffects, on_ack: AckFn<'_, 'svc>) {
        for (to, port, payload) in effects.outbound {
            self.metrics.packets_sent = self.metrics.packets_sent.saturating_add(1);
            self.digest.record_u64(10, (u64::from(from) << 32) | u64::from(to));
            if let Ok(outcome) = self.network.send(
                from,
                to,
                port,
                payload,
                self.virtual_now_ns,
                &mut self.net_rng,
            ) {
                self.metrics.packets_dropped += outcome.dropped;
                self.metrics.packets_duplicated += outcome.duplicated;
                self.metrics.packets_corrupted += outcome.corrupted;
                self.metrics.packets_reordered += outcome.reordered;
                self.metrics.net_resets += outcome.resets;
                for (at, ev) in outcome.scheduled {
                    self.schedule(at, EventPayload::Net { to, event: ev });
                }
            }
        }
        for (delay_ns, timer_id) in effects.timers {
            let at = self.virtual_now_ns.saturating_add(delay_ns.max(1));
            self.schedule(at, EventPayload::Timer { node: from, boot_gen, timer_id });
        }
        for (req_id, resp) in effects.acks {
            self.metrics.client_acks = self.metrics.client_acks.saturating_add(1);
            self.digest.record_bytes(20, &resp);
            on_ack(from, req_id, &resp, self);
        }
    }

    fn apply_fault(&mut self, kind: WorldFaultKind) {
        self.fault_history.push(WorldFault {
            at_ns: self.virtual_now_ns,
            kind: kind.clone(),
        });
        self.metrics.faults_injected = self.metrics.faults_injected.saturating_add(1);
        self.digest.record_u64(30, kind.class_index() as u64);

        match kind {
            WorldFaultKind::NetDropBurst { from, to, count } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.force_drop_next = l.force_drop_next.saturating_add(count);
                }
            }
            WorldFaultKind::NetDelay { from, to, extra_delay_ns } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.extra_delay_ns = extra_delay_ns;
                }
            }
            WorldFaultKind::NetDuplicateBurst { from, to, count } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.force_dup_next = l.force_dup_next.saturating_add(count);
                }
            }
            WorldFaultKind::NetCorruptBurst { from, to, count } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.force_corrupt_next = l.force_corrupt_next.saturating_add(count);
                }
            }
            WorldFaultKind::NetReorder { from, to, permille } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.cfg.reorder_permille = permille.min(1000);
                }
            }
            WorldFaultKind::NetResetBurst { from, to, count } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.force_reset_next = l.force_reset_next.saturating_add(count);
                }
            }
            WorldFaultKind::NetPartitionAsym { from, to } => {
                let _ = self.network.set_partition_asym(from, to, true);
            }
            WorldFaultKind::NetPartitionSym { a, b } => {
                let _ = self.network.set_partition_sym(a, b, true);
            }
            WorldFaultKind::NetHeal { from, to } => {
                let _ = self.network.set_partition_asym(from, to, false);
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.extra_delay_ns = 0;
                    l.force_drop_next = 0;
                    l.force_dup_next = 0;
                    l.force_corrupt_next = 0;
                    l.force_reset_next = 0;
                }
            }
            WorldFaultKind::NetHealAll => {
                self.network.heal_all();
            }
            WorldFaultKind::NetFlap { from, to, transitions } => {
                if let Ok(l) = self.network.link_mut(from, to) {
                    l.flap_remaining = transitions;
                }
            }
            WorldFaultKind::DiskEnospc { node, enabled } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.faults.enospc = enabled;
                }
            }
            WorldFaultKind::DiskEioRead { node, enabled } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.faults.eio_read = enabled;
                }
            }
            WorldFaultKind::DiskEioWrite { node, enabled } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.faults.eio_write = enabled;
                }
            }
            WorldFaultKind::DiskBitRot { node, path } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    if !d.inject_bit_rot(&path, &mut self.disk_rng) {
                        d.faults.bit_rot_armed = true;
                    }
                }
            }
            WorldFaultKind::DiskTornWrite { node, enabled } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.faults.torn_write_on_crash = enabled;
                }
            }
            WorldFaultKind::DiskFsyncStall { node, stall_ns } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.faults.fsync_stall_ns = stall_ns;
                }
            }
            WorldFaultKind::DiskHeal { node } => {
                if let Some(d) = self.disks.get_mut(node as usize) {
                    d.heal_faults();
                }
            }
            WorldFaultKind::ClockWallJump { node, delta_ns } => {
                if let Some(c) = self.clocks.get_mut(node as usize) {
                    c.jump_wall_ns(delta_ns);
                    self.metrics.clock_jumps = self.metrics.clock_jumps.saturating_add(1);
                }
            }
            WorldFaultKind::ClockDrift { node, drift_ppm } => {
                if let Some(c) = self.clocks.get_mut(node as usize) {
                    c.set_drift_ppm(self.virtual_now_ns, drift_ppm);
                }
            }
            WorldFaultKind::NodePause { node, duration_ns } => {
                if let Some(c) = self.clocks.get_mut(node as usize) {
                    c.pause_for(self.virtual_now_ns, duration_ns);
                    self.metrics.pauses = self.metrics.pauses.saturating_add(1);
                }
            }
            WorldFaultKind::NodeCrash { node } => {
                let idx = node as usize;
                if idx < self.config.node_count && self.alive[idx] {
                    self.alive[idx] = false;
                    self.boot_gen[idx] = self.boot_gen[idx].wrapping_add(1);
                    self.services[idx].on_crash();
                    let _ = self.disks[idx].crash(&mut self.disk_rng);
                    self.metrics.crashes = self.metrics.crashes.saturating_add(1);
                }
            }
            WorldFaultKind::NodeRestart { node } => {
                let idx = node as usize;
                if idx < self.config.node_count && !self.alive[idx] {
                    self.alive[idx] = true;
                    let bgen = self.boot_gen[idx].wrapping_add(1);
                    self.boot_gen[idx] = bgen;
                    self.clocks[idx].paused_until_ns = None;
                    let mut effects = PendingEffects::default();
                    let mut ctx = ServiceContext {
                        node_id: node,
                        virtual_now_ns: self.virtual_now_ns,
                        clock: &self.clocks[idx],
                        disk: &mut self.disks[idx],
                        rng: &mut self.node_rngs[idx],
                        node_count: self.config.node_count,
                        effects: &mut effects,
                    };
                    self.services[idx].on_restart(&mut ctx);
                    let edges = self.services[idx].take_branch_edges();
                    self.edge_coverage.merge(&edges);
                    self.metrics.restarts = self.metrics.restarts.saturating_add(1);
                    let mut noop_ack = |_: NodeId, _: u64, _: &[u8], _: &World<'svc>| {};
                    self.drain_effects(node, bgen, effects, &mut noop_ack);
                }
            }
            WorldFaultKind::WakeupReorder { window_ns } => {
                let limit = self
                    .virtual_now_ns
                    .saturating_add(window_ns)
                    .min(self.config.max_virtual_ns);
                let mut batch = Vec::new();
                while let Some(top) = self.queue.peek() {
                    if top.at_ns <= limit && batch.len() < 32 {
                        if let Some(ev) = self.queue.pop() {
                            batch.push(ev);
                        }
                    } else {
                        break;
                    }
                }
                if batch.len() >= 2 {
                    // Shuffle (at_ns, seq) slots across the batch so distinct-timestamp
                    // events within the reorder window actually change execution order.
                    let mut slots: Vec<(u64, u64)> =
                        batch.iter().map(|e| (e.at_ns, e.seq)).collect();
                    for i in (1..slots.len()).rev() {
                        let j = self.fault_rng.gen_range_usize(i + 1);
                        slots.swap(i, j);
                    }
                    for (ev, (new_at, new_seq)) in batch.iter_mut().zip(slots) {
                        ev.at_ns = new_at;
                        ev.seq = new_seq;
                    }
                }
                for ev in batch {
                    self.queue.push(ev);
                }
            }
        }
    }

    fn sample_auto_fault(&mut self) -> Option<WorldFaultKind> {
        let p = &self.config.fault_profile;
        let n = self.config.node_count as NodeId;
        let mut enabled = Vec::with_capacity(5);
        if p.enable_network_faults && n > 1 && (self.active_fault_mask & 1) != 0 {
            enabled.push(0u8);
        }
        if p.enable_disk_faults && (self.active_fault_mask & 2) != 0 {
            enabled.push(1u8);
        }
        if p.enable_clock_faults && (self.active_fault_mask & 4) != 0 {
            enabled.push(2u8);
        }
        if p.enable_crash_faults && (self.active_fault_mask & 8) != 0 {
            enabled.push(3u8);
        }
        if p.enable_wakeup_reorder && (self.active_fault_mask & 16) != 0 {
            enabled.push(4u8);
        }
        if enabled.is_empty() {
            return None;
        }
        let family = enabled[self.fault_rng.gen_range_usize(enabled.len())];
        let a = self.fault_rng.gen_range_u64(u64::from(n)) as NodeId;
        let b = if n > 1 {
            (a + 1 + (self.fault_rng.gen_range_u64(u64::from(n - 1)) as NodeId)) % n
        } else {
            a
        };
        Some(match family {
            0 => match self.fault_rng.next_u64() % 10 {
                0 => WorldFaultKind::NetDropBurst { from: a, to: b, count: 1 + (self.fault_rng.next_u32() % 3) },
                1 => WorldFaultKind::NetDelay { from: a, to: b, extra_delay_ns: 20_000_000 + self.fault_rng.gen_range_u64(250_000_000) },
                2 => WorldFaultKind::NetDuplicateBurst { from: a, to: b, count: 1 + (self.fault_rng.next_u32() % 3) },
                3 => WorldFaultKind::NetCorruptBurst { from: a, to: b, count: 1 },
                4 => WorldFaultKind::NetReorder { from: a, to: b, permille: 500 },
                5 => WorldFaultKind::NetResetBurst { from: a, to: b, count: 1 },
                6 => {
                    let at = self.virtual_now_ns.saturating_add(500_000_000 + self.fault_rng.gen_range_u64(1_000_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::NetHeal { from: a, to: b }));
                    }
                    WorldFaultKind::NetFlap { from: a, to: b, transitions: 2 + (self.fault_rng.next_u32() % 4) }
                }
                7 => {
                    let at = self.virtual_now_ns.saturating_add(500_000_000 + self.fault_rng.gen_range_u64(1_000_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::NetHeal { from: a, to: b }));
                    }
                    WorldFaultKind::NetPartitionAsym { from: a, to: b }
                }
                8 => {
                    let at = self.virtual_now_ns.saturating_add(500_000_000 + self.fault_rng.gen_range_u64(1_000_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::NetHealAll));
                    }
                    WorldFaultKind::NetPartitionSym { a, b }
                }
                _ => WorldFaultKind::NetHealAll,
            },
            1 => match self.fault_rng.next_u64() % 7 {
                0 => {
                    let at = self.virtual_now_ns.saturating_add(400_000_000 + self.fault_rng.gen_range_u64(800_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::DiskEnospc { node: a, enabled: false }));
                    }
                    WorldFaultKind::DiskEnospc { node: a, enabled: true }
                }
                1 => {
                    let at = self.virtual_now_ns.saturating_add(400_000_000 + self.fault_rng.gen_range_u64(800_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::DiskEioWrite { node: a, enabled: false }));
                    }
                    WorldFaultKind::DiskEioWrite { node: a, enabled: true }
                }
                2 => {
                    let at = self.virtual_now_ns.saturating_add(400_000_000 + self.fault_rng.gen_range_u64(800_000_000));
                    if at <= self.config.max_virtual_ns {
                        self.schedule(at, EventPayload::Fault(WorldFaultKind::DiskEioRead { node: a, enabled: false }));
                    }
                    WorldFaultKind::DiskEioRead { node: a, enabled: true }
                }
                3 => {
                    if p.bit_rot_targets.is_empty() {
                        WorldFaultKind::DiskTornWrite { node: a, enabled: true }
                    } else {
                        let path = p.bit_rot_targets[self.fault_rng.gen_range_usize(p.bit_rot_targets.len())].clone();
                        WorldFaultKind::DiskBitRot { node: a, path }
                    }
                }
                4 => WorldFaultKind::DiskTornWrite { node: a, enabled: true },
                5 => WorldFaultKind::DiskFsyncStall { node: a, stall_ns: 15_000_000 + self.fault_rng.gen_range_u64(80_000_000) },
                _ => WorldFaultKind::DiskHeal { node: a },
            },
            2 => match self.fault_rng.next_u64() % 4 {
                0 => WorldFaultKind::ClockWallJump { node: a, delta_ns: -(200_000_000 + self.fault_rng.gen_range_u64(2_000_000_000) as i64) },
                1 => WorldFaultKind::ClockWallJump { node: a, delta_ns: 200_000_000 + self.fault_rng.gen_range_u64(2_000_000_000) as i64 },
                2 => WorldFaultKind::ClockDrift { node: a, drift_ppm: (self.fault_rng.gen_range_u64(80_000) as i64) - 40_000 },
                _ => WorldFaultKind::NodePause { node: a, duration_ns: 200_000_000 + self.fault_rng.gen_range_u64(600_000_000) },
            },
            3 => {
                if self.alive[a as usize] {
                    // Never leave the cluster permanently dead: auto-schedule restart!
                    let restart_delay = 150_000_000 + self.fault_rng.gen_range_u64(450_000_000);
                    let at = self.virtual_now_ns.saturating_add(restart_delay);
                    self.schedule(at, EventPayload::Fault(WorldFaultKind::NodeRestart { node: a }));
                    WorldFaultKind::NodeCrash { node: a }
                } else {
                    WorldFaultKind::NodeRestart { node: a }
                }
            }
            _ => WorldFaultKind::WakeupReorder {
                window_ns: 5_000_000 + self.fault_rng.gen_range_u64(20_000_000),
            },
        })
    }

    /// Runs the discrete-event loop with zero host sleeps until `max_virtual_ns`,
    /// `max_events`, empty queue, or an invariant returns `Some((invariant, detail))`.
    #[allow(clippy::type_complexity)]
    pub fn run_with_hooks(
        &mut self,
        on_client_tick: &mut dyn FnMut(&mut World<'svc>),
        on_ack: &mut dyn FnMut(NodeId, u64, &[u8], &World<'svc>),
        check_invariant: &mut dyn FnMut(&World<'svc>) -> Option<(String, String)>,
    ) -> Option<WorldFailure> {
        let t0 = Instant::now();
        while let Some(ev) = self.queue.pop() {
            if ev.at_ns > self.config.max_virtual_ns
                || self.metrics.events_processed >= self.config.max_events as u64
            {
                break;
            }
            self.virtual_now_ns = ev.at_ns;
            self.metrics.virtual_time_ns = self.virtual_now_ns;
            self.metrics.events_processed = self.metrics.events_processed.saturating_add(1);
            for clk in &mut self.clocks {
                clk.clear_expired_pause(self.virtual_now_ns);
            }

            match ev.payload {
                EventPayload::Start { node, boot_gen } => {
                    let idx = node as usize;
                    if self.alive[idx] && self.boot_gen[idx] == boot_gen {
                        let mut effects = PendingEffects::default();
                        let mut ctx = ServiceContext {
                            node_id: node,
                            virtual_now_ns: self.virtual_now_ns,
                            clock: &self.clocks[idx],
                            disk: &mut self.disks[idx],
                            rng: &mut self.node_rngs[idx],
                            node_count: self.config.node_count,
                            effects: &mut effects,
                        };
                        self.services[idx].on_start(&mut ctx);
                        let edges = self.services[idx].take_branch_edges();
                        self.edge_coverage.merge(&edges);
                        self.drain_effects(node, boot_gen, effects, on_ack);
                    }
                }
                EventPayload::Net { to, event } => {
                    let idx = to as usize;
                    if !self.alive[idx] {
                        self.network.note_delivered();
                        continue;
                    }
                    if self.clocks[idx].is_paused(self.virtual_now_ns) {
                        let resume = self.clocks[idx].resume_at(self.virtual_now_ns);
                        self.schedule(resume, EventPayload::Net { to, event });
                        continue;
                    }
                    self.network.note_delivered();
                    self.metrics.packets_delivered = self.metrics.packets_delivered.saturating_add(1);
                    let bgen = self.boot_gen[idx];
                    let mut effects = PendingEffects::default();
                    let mut ctx = ServiceContext {
                        node_id: to,
                        virtual_now_ns: self.virtual_now_ns,
                        clock: &self.clocks[idx],
                        disk: &mut self.disks[idx],
                        rng: &mut self.node_rngs[idx],
                        node_count: self.config.node_count,
                        effects: &mut effects,
                    };
                    self.services[idx].on_net_event(event, &mut ctx);
                    let edges = self.services[idx].take_branch_edges();
                    self.edge_coverage.merge(&edges);
                    self.drain_effects(to, bgen, effects, on_ack);
                }
                EventPayload::Timer { node, boot_gen, timer_id } => {
                    let idx = node as usize;
                    if !self.alive[idx] || self.boot_gen[idx] != boot_gen {
                        continue;
                    }
                    if self.clocks[idx].is_paused(self.virtual_now_ns) {
                        let resume = self.clocks[idx].resume_at(self.virtual_now_ns);
                        self.schedule(resume, EventPayload::Timer { node, boot_gen, timer_id });
                        continue;
                    }
                    let mut effects = PendingEffects::default();
                    let mut ctx = ServiceContext {
                        node_id: node,
                        virtual_now_ns: self.virtual_now_ns,
                        clock: &self.clocks[idx],
                        disk: &mut self.disks[idx],
                        rng: &mut self.node_rngs[idx],
                        node_count: self.config.node_count,
                        effects: &mut effects,
                    };
                    self.services[idx].on_timer(timer_id, &mut ctx);
                    let edges = self.services[idx].take_branch_edges();
                    self.edge_coverage.merge(&edges);
                    self.drain_effects(node, boot_gen, effects, on_ack);
                }
                EventPayload::ClientReq { node, req_id, payload } => {
                    let idx = node as usize;
                    if !self.alive[idx] {
                        continue;
                    }
                    if self.clocks[idx].is_paused(self.virtual_now_ns) {
                        let resume = self.clocks[idx].resume_at(self.virtual_now_ns);
                        self.schedule(resume, EventPayload::ClientReq { node, req_id, payload });
                        continue;
                    }
                    let bgen = self.boot_gen[idx];
                    let mut effects = PendingEffects::default();
                    let mut ctx = ServiceContext {
                        node_id: node,
                        virtual_now_ns: self.virtual_now_ns,
                        clock: &self.clocks[idx],
                        disk: &mut self.disks[idx],
                        rng: &mut self.node_rngs[idx],
                        node_count: self.config.node_count,
                        effects: &mut effects,
                    };
                    self.services[idx].on_client_request(req_id, payload, &mut ctx);
                    let edges = self.services[idx].take_branch_edges();
                    self.edge_coverage.merge(&edges);
                    self.drain_effects(node, bgen, effects, on_ack);
                }
                EventPayload::Fault(kind) => {
                    self.apply_fault(kind);
                }
                EventPayload::AutoFaultTick => {
                    if let Some(f) = self.sample_auto_fault() {
                        self.apply_fault(f);
                    }
                    let delay = self.sample_fault_delay_ns();
                    let next = self.virtual_now_ns.saturating_add(delay);
                    if next <= self.config.max_virtual_ns {
                        self.schedule(next, EventPayload::AutoFaultTick);
                    }
                }
                EventPayload::ClientTick => {
                    on_client_tick(self);
                }
            }

            if let Some((invariant, detail)) = check_invariant(self) {
                self.finish_metrics(t0);
                return Some(WorldFailure {
                    seed: self.config.seed,
                    virtual_time_ns: self.virtual_now_ns,
                    wall_elapsed_ns: self.metrics.wall_elapsed_ns,
                    invariant,
                    detail,
                    events_processed: self.metrics.events_processed,
                    transcript_digest: self.digest.value(),
                    fault_history: self.fault_history.clone(),
                });
            }
        }
        self.finish_metrics(t0);
        None
    }

    fn finish_metrics(&mut self, t0: Instant) {
        self.metrics.wall_elapsed_ns = t0.elapsed().as_nanos();
        self.metrics.disk_torn_events = self.disks.iter().map(|d| d.torn_events).sum();
        self.metrics.disk_bit_rot_events = self.disks.iter().map(|d| d.bit_rot_events).sum();
        self.metrics.disk_error_ops = self.disks.iter().map(|d| d.error_ops).sum();
        self.metrics.unique_mir_edges = self.edge_coverage.edge_count();
    }
}

// ---------------------------------------------------------------------------
// Real `slime_vm::Vm` Service Adapter
// ---------------------------------------------------------------------------

/// `CapabilityProvider` routing a Slime VM service's `Net`, `Fs`, `Clock`,
/// and `Random` calls straight into one simulated node's [`ServiceContext`].
struct WorldCapProvider<'a, 'b> {
    ctx: &'a mut ServiceContext<'b>,
}

impl CapabilityProvider for WorldCapProvider<'_, '_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, slime_mir::TrapCode> {
        match (cap, method) {
            ("Clock", "mono_ns") | ("Clock", "now_ns") => Ok(Value::U64(self.ctx.mono_ns())),
            ("Clock", "wall_ns") => Ok(Value::I64(self.ctx.wall_ns())),
            ("Random", "next_u64") => Ok(Value::U64(self.ctx.rng.next_u64())),
            ("Net", "send") => {
                let to_opt = match args.first() {
                    Some(Value::U32(n)) => Some(*n),
                    Some(Value::U64(n)) => u32::try_from(*n).ok(),
                    Some(Value::I64(n)) => u32::try_from(*n).ok(),
                    _ => return Err(slime_mir::TrapCode::Panic),
                };
                let Some(to) = to_opt.filter(|&id| (id as usize) < self.ctx.node_count) else {
                    return Ok(Value::Bool(false));
                };
                let val = match args.get(1) {
                    Some(Value::U64(v)) => *v,
                    Some(Value::I64(v)) => *v as u64,
                    Some(Value::U32(v)) => u64::from(*v),
                    _ => 0,
                };
                self.ctx.send(to, 1, val.to_le_bytes().to_vec());
                Ok(Value::Bool(true))
            }
            ("Fs", "append_u64") => {
                let val = match args.first() {
                    Some(Value::U64(v)) => *v,
                    Some(Value::I64(v)) => *v as u64,
                    _ => 0,
                };
                let res = self.ctx.disk.append("vm.log", &val.to_le_bytes());
                Ok(Value::Bool(res.is_ok()))
            }
            ("Fs", "fsync") => Ok(Value::Bool(self.ctx.disk.fsync("vm.log").is_ok())),
            ("Fs", "len") => Ok(Value::U64(self.ctx.disk.file_len("vm.log").unwrap_or(0) as u64)),
            ("Timer", "after_ms") => {
                let ms = match args.first() {
                    Some(Value::U64(v)) => *v,
                    Some(Value::U32(v)) => u64::from(*v),
                    _ => 10,
                };
                let id = match args.get(1) {
                    Some(Value::U64(v)) => *v,
                    _ => 1,
                };
                self.ctx.set_timer(ms.saturating_mul(1_000_000), id);
                Ok(Value::Unit)
            }
            ("Client", "ack") => {
                let req_id = match args.first() {
                    Some(Value::U64(v)) => *v,
                    _ => 0,
                };
                let val = match args.get(1) {
                    Some(Value::U64(v)) => *v,
                    Some(Value::I64(v)) => *v as u64,
                    _ => 0,
                };
                self.ctx.ack_client(req_id, val.to_le_bytes().to_vec());
                Ok(Value::Unit)
            }
            _ => Err(slime_mir::TrapCode::MissingCapability),
        }
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.ctx.mono_ns())
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }
}

/// Hosts a real [`slime_vm::Vm`] service instance inside [`World`], wiring
/// `Net`/`Fs`/`Clock`/`Random`/`Timer`/`Client` calls to the simulated environment,
/// feeding real MIR branch edges into [`EdgeCoverage`], and supporting portable
/// `SLMSNP01` snapshot/rewind/fork via `snapshot_vm` / `restore_vm`.
pub struct VmServiceAdapter<'m> {
    module: &'m Module,
    vm: Vm<'m>,
    program_sha256: [u8; 32],
    node_id: NodeId,
    last_val: u64,
    pending_edges: Vec<BranchEdge>,
    on_start_fn: &'static str,
    on_packet_fn: &'static str,
    on_timer_fn: &'static str,
    on_client_fn: &'static str,
    last_trap: Option<String>,
}

impl<'m> VmServiceAdapter<'m> {
    pub fn new(
        module: &'m Module,
        node_id: NodeId,
        on_start_fn: &'static str,
        on_packet_fn: &'static str,
        on_timer_fn: &'static str,
        on_client_fn: &'static str,
    ) -> Self {
        let mut vm = Vm::new(module);
        vm.set_edge_tracing(true);
        // Hash full structural MIR representation so distinct modules with the same name never collide.
        let program_sha256 = sha256(format!("{module:?}").as_bytes());
        Self {
            module,
            vm,
            program_sha256,
            node_id,
            last_val: 0,
            pending_edges: Vec::new(),
            on_start_fn,
            on_packet_fn,
            on_timer_fn,
            on_client_fn,
            last_trap: None,
        }
    }

    pub fn last_val(&self) -> u64 {
        self.last_val
    }

    pub fn last_trap(&self) -> Option<&str> {
        self.last_trap.as_deref()
    }

    fn record_edges(&mut self) {
        for ev in self.vm.take_edge_trace() {
            self.pending_edges.push(BranchEdge::from_mir(ev.func, ev.from, ev.to));
        }
    }

    fn invoke(&mut self, fn_name: &str, args: Vec<Value>, ctx: &mut ServiceContext<'_>) {
        if self.module.func_by_name(fn_name).is_none() {
            return;
        }
        let mut caps = WorldCapProvider { ctx };
        match self.vm.call_by_name_with_caps(fn_name, args, &mut caps, None) {
            Ok(Value::U64(v)) => self.last_val = v,
            Ok(Value::I64(v)) => self.last_val = v as u64,
            Ok(_) => {}
            Err(e) => self.last_trap = Some(format!("{e}")),
        }
        self.record_edges();
    }
}

impl SimService for VmServiceAdapter<'_> {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>) {
        self.invoke(self.on_start_fn, vec![Value::U32(self.node_id)], ctx);
    }

    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        if let NetEvent::Packet(pkt) = ev {
            let mut word = [0u8; 8];
            let n = pkt.payload.len().min(8);
            word[..n].copy_from_slice(&pkt.payload[..n]);
            let val = u64::from_le_bytes(word);
            self.invoke(
                self.on_packet_fn,
                vec![Value::U32(self.node_id), Value::U32(pkt.from), Value::U64(val)],
                ctx,
            );
        }
    }

    fn on_timer(&mut self, timer_id: u64, ctx: &mut ServiceContext<'_>) {
        self.invoke(self.on_timer_fn, vec![Value::U32(self.node_id), Value::U64(timer_id)], ctx);
    }

    fn on_client_request(&mut self, req_id: u64, payload: Vec<u8>, ctx: &mut ServiceContext<'_>) {
        let mut word = [0u8; 8];
        let n = payload.len().min(8);
        word[..n].copy_from_slice(&payload[..n]);
        self.invoke(
            self.on_client_fn,
            vec![
                Value::U32(self.node_id),
                Value::U64(req_id),
                Value::U64(u64::from_le_bytes(word)),
            ],
            ctx,
        );
    }

    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>) {
        let mut vm = Vm::new(self.module);
        vm.set_edge_tracing(true);
        self.vm = vm;
        self.last_val = 0;
        self.last_trap = None;
        self.invoke(self.on_start_fn, vec![Value::U32(self.node_id)], ctx);
    }

    fn rare_state_features(&self) -> Vec<u64> {
        vec![self.last_val, u64::from(self.last_trap.is_some())]
    }

    fn take_branch_edges(&mut self) -> Vec<BranchEdge> {
        std::mem::take(&mut self.pending_edges)
    }

    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        let header = SnapshotHeader::portable_default(
            self.program_sha256,
            [0u8; 32],
            u64::from(self.node_id) + 1,
        );
        let snap = snapshot_vm(&self.vm, header, false, 0, Vec::new())
            .map_err(|e| WorldError::Snapshot(e.to_string()))?;
        let vm_bytes = encode_snapshot_bin(&snap).map_err(|e| WorldError::Snapshot(e.to_string()))?;
        let trap_bytes = self.last_trap.as_deref().map(str::as_bytes);
        let trap_flag = u8::from(trap_bytes.is_some());
        let trap_len = trap_bytes.map_or(0usize, |b| b.len());
        let mut out = Vec::with_capacity(17 + trap_len + vm_bytes.len());
        out.extend_from_slice(&self.last_val.to_le_bytes());
        out.push(trap_flag);
        out.extend_from_slice(&(trap_len as u32).to_le_bytes());
        if let Some(tb) = trap_bytes {
            out.extend_from_slice(tb);
        }
        out.extend_from_slice(&(vm_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&vm_bytes);
        Ok(out)
    }

    fn restore_state(&mut self, bytes: &[u8]) -> Result<(), WorldError> {
        if bytes.len() < 17 {
            return Err(WorldError::Snapshot("truncated VmServiceAdapter snapshot".to_owned()));
        }
        let mut b8 = [0u8; 8];
        b8.copy_from_slice(&bytes[0..8]);
        let last_val = u64::from_le_bytes(b8);
        let trap_flag = bytes[8];
        if trap_flag > 1 {
            return Err(WorldError::Snapshot("invalid VmServiceAdapter trap flag".to_owned()));
        }
        let mut b4 = [0u8; 4];
        b4.copy_from_slice(&bytes[9..13]);
        let trap_len = u32::from_le_bytes(b4) as usize;
        let trap_end = 13usize
            .checked_add(trap_len)
            .ok_or_else(|| WorldError::Snapshot("trap len overflow".to_owned()))?;
        let last_trap = if trap_flag == 1 {
            let tb = bytes
                .get(13..trap_end)
                .ok_or_else(|| WorldError::Snapshot("truncated VmServiceAdapter trap".to_owned()))?;
            Some(
                std::str::from_utf8(tb)
                    .map_err(|_| WorldError::Snapshot("invalid UTF-8 trap message".to_owned()))?
                    .to_owned(),
            )
        } else {
            if trap_len != 0 {
                return Err(WorldError::Snapshot("unexpected trap bytes when flag=0".to_owned()));
            }
            None
        };
        let len_end = trap_end
            .checked_add(4)
            .ok_or_else(|| WorldError::Snapshot("vm len offset overflow".to_owned()))?;
        let len_slice = bytes
            .get(trap_end..len_end)
            .ok_or_else(|| WorldError::Snapshot("truncated VmServiceAdapter vm len".to_owned()))?;
        b4.copy_from_slice(len_slice);
        let len = u32::from_le_bytes(b4) as usize;
        let vm_end = len_end
            .checked_add(len)
            .ok_or_else(|| WorldError::Snapshot("vm payload len overflow".to_owned()))?;
        if vm_end != bytes.len() {
            return Err(WorldError::Snapshot(format!(
                "VmServiceAdapter snapshot length mismatch: expected {vm_end}, got {}",
                bytes.len()
            )));
        }
        let vm_bytes = &bytes[len_end..vm_end];
        let snap = decode_snapshot_bin(vm_bytes).map_err(|e| WorldError::Snapshot(e.to_string()))?;
        if snap.header.program_sha256 != self.program_sha256 {
            return Err(WorldError::Snapshot(
                "VmServiceAdapter program_sha256 mismatch".to_owned(),
            ));
        }
        let (mut vm, _, _) =
            restore_vm(self.module, &snap).map_err(|e| WorldError::Snapshot(e.to_string()))?;
        vm.set_edge_tracing(true);
        self.vm = vm;
        self.last_val = last_val;
        self.last_trap = last_trap;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Lossless `.slimerun` Codec & Fault-Schedule Delta Shrinking (`W05WLD01`)
// ---------------------------------------------------------------------------

fn encode_world_faults(faults: &[WorldFault]) -> Result<Vec<u8>, WorldError> {
    let mut out = Vec::with_capacity(12 + faults.len() * 24);
    out.extend_from_slice(WORLD_FAULTS_MAGIC);
    out.extend_from_slice(&(faults.len() as u32).to_le_bytes());
    for f in faults {
        out.extend_from_slice(&f.at_ns.to_le_bytes());
        match &f.kind {
            WorldFaultKind::NetDropBurst { from, to, count } => {
                out.push(0);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            WorldFaultKind::NetDelay { from, to, extra_delay_ns } => {
                out.push(1);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&extra_delay_ns.to_le_bytes());
            }
            WorldFaultKind::NetDuplicateBurst { from, to, count } => {
                out.push(2);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            WorldFaultKind::NetCorruptBurst { from, to, count } => {
                out.push(3);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            WorldFaultKind::NetReorder { from, to, permille } => {
                if *permille > 1000 {
                    return Err(WorldError::InvalidCodec(format!(
                        "W05WLD01 NetReorder permille {permille} exceeds 1000"
                    )));
                }
                out.push(4);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&permille.to_le_bytes());
            }
            WorldFaultKind::NetResetBurst { from, to, count } => {
                out.push(5);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            WorldFaultKind::NetPartitionAsym { from, to } => {
                out.push(6);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
            }
            WorldFaultKind::NetPartitionSym { a, b } => {
                out.push(7);
                out.extend_from_slice(&a.to_le_bytes());
                out.extend_from_slice(&b.to_le_bytes());
            }
            WorldFaultKind::NetHeal { from, to } => {
                out.push(8);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
            }
            WorldFaultKind::NetHealAll => out.push(9),
            WorldFaultKind::NetFlap { from, to, transitions } => {
                out.push(10);
                out.extend_from_slice(&from.to_le_bytes());
                out.extend_from_slice(&to.to_le_bytes());
                out.extend_from_slice(&transitions.to_le_bytes());
            }
            WorldFaultKind::DiskEnospc { node, enabled } => {
                out.push(11);
                out.extend_from_slice(&node.to_le_bytes());
                out.push(u8::from(*enabled));
            }
            WorldFaultKind::DiskEioRead { node, enabled } => {
                out.push(12);
                out.extend_from_slice(&node.to_le_bytes());
                out.push(u8::from(*enabled));
            }
            WorldFaultKind::DiskEioWrite { node, enabled } => {
                out.push(13);
                out.extend_from_slice(&node.to_le_bytes());
                out.push(u8::from(*enabled));
            }
            WorldFaultKind::DiskBitRot { node, path } => {
                let pb = path.as_bytes();
                if pb.len() > 256 {
                    return Err(WorldError::InvalidCodec(format!(
                        "W05WLD01 DiskBitRot path length {} exceeds 256",
                        pb.len()
                    )));
                }
                out.push(14);
                out.extend_from_slice(&node.to_le_bytes());
                out.extend_from_slice(&(pb.len() as u32).to_le_bytes());
                out.extend_from_slice(pb);
            }
            WorldFaultKind::DiskTornWrite { node, enabled } => {
                out.push(15);
                out.extend_from_slice(&node.to_le_bytes());
                out.push(u8::from(*enabled));
            }
            WorldFaultKind::DiskFsyncStall { node, stall_ns } => {
                out.push(16);
                out.extend_from_slice(&node.to_le_bytes());
                out.extend_from_slice(&stall_ns.to_le_bytes());
            }
            WorldFaultKind::DiskHeal { node } => {
                out.push(17);
                out.extend_from_slice(&node.to_le_bytes());
            }
            WorldFaultKind::ClockWallJump { node, delta_ns } => {
                out.push(18);
                out.extend_from_slice(&node.to_le_bytes());
                out.extend_from_slice(&delta_ns.to_le_bytes());
            }
            WorldFaultKind::ClockDrift { node, drift_ppm } => {
                out.push(19);
                out.extend_from_slice(&node.to_le_bytes());
                out.extend_from_slice(&drift_ppm.to_le_bytes());
            }
            WorldFaultKind::NodePause { node, duration_ns } => {
                out.push(20);
                out.extend_from_slice(&node.to_le_bytes());
                out.extend_from_slice(&duration_ns.to_le_bytes());
            }
            WorldFaultKind::NodeCrash { node } => {
                out.push(21);
                out.extend_from_slice(&node.to_le_bytes());
            }
            WorldFaultKind::NodeRestart { node } => {
                out.push(22);
                out.extend_from_slice(&node.to_le_bytes());
            }
            WorldFaultKind::WakeupReorder { window_ns } => {
                out.push(23);
                out.extend_from_slice(&window_ns.to_le_bytes());
            }
        }
    }
    Ok(out)
}

/// Decodes a validated `W05WLD01` fault script from a `.slimerun` archive.
pub fn decode_world_faults_from_slimerun(
    archive: &SlimerunArchive,
    node_count: usize,
) -> Result<Vec<WorldFault>, WorldError> {
    let data = archive
        .payloads
        .first()
        .ok_or_else(|| WorldError::InvalidCodec("slimerun archive has no world payload".to_owned()))?;
    if data.len() < 12 || &data[..8] != WORLD_FAULTS_MAGIC {
        return Err(WorldError::InvalidCodec("invalid W05WLD01 header".to_owned()));
    }
    let mut hdr_count = [0u8; 4];
    hdr_count.copy_from_slice(&data[8..12]);
    let count = u32::from_le_bytes(hdr_count) as usize;
    let remaining = data.len() - 12;
    if count > remaining / 9 {
        return Err(WorldError::InvalidCodec(format!(
            "W05WLD01 fault count {count} exceeds payload size {remaining}"
        )));
    }
    let mut pos = 12usize;
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], WorldError> {
        let end = pos
            .checked_add(n)
            .ok_or_else(|| WorldError::InvalidCodec("W05WLD01 length overflow".to_owned()))?;
        let s = data
            .get(*pos..end)
            .ok_or_else(|| WorldError::InvalidCodec("truncated W05WLD01 payload".to_owned()))?;
        *pos = end;
        Ok(s)
    };
    let take_u32 = |pos: &mut usize| -> Result<u32, WorldError> {
        let mut b = [0u8; 4];
        b.copy_from_slice(take(pos, 4)?);
        Ok(u32::from_le_bytes(b))
    };
    let take_u64 = |pos: &mut usize| -> Result<u64, WorldError> {
        let mut b = [0u8; 8];
        b.copy_from_slice(take(pos, 8)?);
        Ok(u64::from_le_bytes(b))
    };
    let take_i64 = |pos: &mut usize| -> Result<i64, WorldError> {
        let mut b = [0u8; 8];
        b.copy_from_slice(take(pos, 8)?);
        Ok(i64::from_le_bytes(b))
    };
    let take_bool = |pos: &mut usize| -> Result<bool, WorldError> {
        match take(pos, 1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(WorldError::InvalidCodec(format!("invalid W05WLD01 bool byte {b}"))),
        }
    };
    let check_node = |n: u32| -> Result<NodeId, WorldError> {
        if (n as usize) < node_count {
            Ok(n)
        } else {
            Err(WorldError::InvalidCodec(format!(
                "W05WLD01 node {n} out of range 0..{node_count}"
            )))
        }
    };

    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let at_ns = take_u64(&mut pos)?;
        let tag = take(&mut pos, 1)?[0];
        let kind = match tag {
            0 => WorldFaultKind::NetDropBurst {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                count: take_u32(&mut pos)?,
            },
            1 => WorldFaultKind::NetDelay {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                extra_delay_ns: take_u64(&mut pos)?,
            },
            2 => WorldFaultKind::NetDuplicateBurst {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                count: take_u32(&mut pos)?,
            },
            3 => WorldFaultKind::NetCorruptBurst {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                count: take_u32(&mut pos)?,
            },
            4 => {
                let from = check_node(take_u32(&mut pos)?)?;
                let to = check_node(take_u32(&mut pos)?)?;
                let b = take(&mut pos, 2)?;
                let permille = u16::from_le_bytes([b[0], b[1]]);
                if permille > 1000 {
                    return Err(WorldError::InvalidCodec(format!(
                        "W05WLD01 NetReorder permille {permille} exceeds 1000"
                    )));
                }
                WorldFaultKind::NetReorder { from, to, permille }
            }
            5 => WorldFaultKind::NetResetBurst {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                count: take_u32(&mut pos)?,
            },
            6 => WorldFaultKind::NetPartitionAsym {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
            },
            7 => WorldFaultKind::NetPartitionSym {
                a: check_node(take_u32(&mut pos)?)?,
                b: check_node(take_u32(&mut pos)?)?,
            },
            8 => WorldFaultKind::NetHeal {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
            },
            9 => WorldFaultKind::NetHealAll,
            10 => WorldFaultKind::NetFlap {
                from: check_node(take_u32(&mut pos)?)?,
                to: check_node(take_u32(&mut pos)?)?,
                transitions: take_u32(&mut pos)?,
            },
            11 => WorldFaultKind::DiskEnospc {
                node: check_node(take_u32(&mut pos)?)?,
                enabled: take_bool(&mut pos)?,
            },
            12 => WorldFaultKind::DiskEioRead {
                node: check_node(take_u32(&mut pos)?)?,
                enabled: take_bool(&mut pos)?,
            },
            13 => WorldFaultKind::DiskEioWrite {
                node: check_node(take_u32(&mut pos)?)?,
                enabled: take_bool(&mut pos)?,
            },
            14 => {
                let node = check_node(take_u32(&mut pos)?)?;
                let plen = take_u32(&mut pos)? as usize;
                if plen > 256 {
                    return Err(WorldError::InvalidCodec("W05WLD01 path too long".to_owned()));
                }
                let pbytes = take(&mut pos, plen)?;
                let path = std::str::from_utf8(pbytes)
                    .map_err(|_| WorldError::InvalidCodec("invalid UTF-8 path".to_owned()))?
                    .to_owned();
                WorldFaultKind::DiskBitRot { node, path }
            }
            15 => WorldFaultKind::DiskTornWrite {
                node: check_node(take_u32(&mut pos)?)?,
                enabled: take_bool(&mut pos)?,
            },
            16 => WorldFaultKind::DiskFsyncStall {
                node: check_node(take_u32(&mut pos)?)?,
                stall_ns: take_u64(&mut pos)?,
            },
            17 => WorldFaultKind::DiskHeal {
                node: check_node(take_u32(&mut pos)?)?,
            },
            18 => WorldFaultKind::ClockWallJump {
                node: check_node(take_u32(&mut pos)?)?,
                delta_ns: take_i64(&mut pos)?,
            },
            19 => WorldFaultKind::ClockDrift {
                node: check_node(take_u32(&mut pos)?)?,
                drift_ppm: take_i64(&mut pos)?,
            },
            20 => WorldFaultKind::NodePause {
                node: check_node(take_u32(&mut pos)?)?,
                duration_ns: take_u64(&mut pos)?,
            },
            21 => WorldFaultKind::NodeCrash {
                node: check_node(take_u32(&mut pos)?)?,
            },
            22 => WorldFaultKind::NodeRestart {
                node: check_node(take_u32(&mut pos)?)?,
            },
            23 => WorldFaultKind::WakeupReorder {
                window_ns: take_u64(&mut pos)?,
            },
            other => {
                return Err(WorldError::InvalidCodec(format!(
                    "unknown W05WLD01 fault tag {other}"
                )));
            }
        };
        out.push(WorldFault { at_ns, kind });
    }
    if pos != data.len() {
        return Err(WorldError::InvalidCodec("trailing bytes in W05WLD01 payload".to_owned()));
    }
    Ok(out)
}

/// Delta-minimizes a failing fault script while preserving the exact initial failure
/// invariant (allowing minimization all the way to 0 faults), and saves the minimal
/// script losslessly inside a valid [`SlimerunArchive`].
pub fn shrink_world_faults_to_slimerun(
    seed: u64,
    node_count: usize,
    failing_faults: &[WorldFault],
    run_fn: &mut dyn FnMut(&[WorldFault]) -> Option<WorldFailure>,
) -> Option<(Vec<WorldFault>, WorldFailure, SlimerunArchive)> {
    let mut best = failing_faults.to_vec();
    let mut best_fail = run_fn(&best)?;
    let target_invariant = best_fail.invariant.clone();

    if !best.is_empty() {
        let mut chunk = (best.len() / 2).max(1);
        while chunk >= 1 {
            let mut i = 0usize;
            while i < best.len() {
                let end = (i + chunk).min(best.len());
                let mut trial = Vec::with_capacity(best.len() - (end - i));
                trial.extend_from_slice(&best[..i]);
                trial.extend_from_slice(&best[end..]);
                if let Some(f) = run_fn(&trial) {
                    if f.invariant == target_invariant {
                        best = trial;
                        best_fail = f;
                        continue;
                    }
                }
                i += chunk;
            }
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        }
    }

    let encoded = encode_world_faults(&best).ok()?;
    let mut archive = SlimerunArchive::new(SlimerunHeader {
        version: SLMRUN_VERSION,
        build_sha256: [0u8; 32],
        iface_sha256: [0u8; 32],
        target_triple: format!("world-sim-{node_count}node"),
        seed,
        fidelity: ReplayFidelity::Exact,
        ring_tasks: node_count as u32,
        ring_bytes_per_task: 64 * 1024,
        portable: true,
    });
    let _ = archive.push_payload_scrubbed(encoded, &[]);
    for (idx, f) in best.iter().enumerate() {
        archive.events.push(RunEvent {
            task_id: 0,
            kind: RunEventKind::CapCall,
            target_id: f.kind.class_index() as u32,
            seq: idx as u64,
            arg_hash: f.at_ns,
            value: f.kind.class_index() as u64,
        });
    }
    Some((best, best_fail, archive))
}
