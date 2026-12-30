//! Single-process deterministic whole-system world simulator (`W05`).
//!
//! Runs multiple independent services (including real `slime_vm::Vm` instances
//! via [`VmServiceAdapter`]) against simulated network, crash-consistent disk,
//! and virtual clocks from a single seed. All fault classes are injectable,
//! virtual time jumps directly to the next scheduled event (zero host sleeps),
//! rare states are pursued by [`search_world`], and every failure reproduces
//! deterministically from its seed (and shrinks into a `.slimerun` archive).

pub mod clock;
pub mod disk;
pub mod engine;
pub mod network;
pub mod replicated_store;
pub mod search;

pub use clock::{speedup_ratio, NodeClock};
pub use disk::{CrashSummary, DiskError, DiskFaultState, SimDisk};
pub use engine::{
    decode_world_faults_from_slimerun, shrink_world_faults_to_slimerun, ServiceContext,
    SimService, VmServiceAdapter, World, WorldConfig, WorldFailure, WorldFault, WorldFaultKind,
    WorldFaultProfile, WorldMetrics, WorldSnapshot, MAX_EVENTS, MAX_NODES, WORLD_FAULTS_MAGIC,
};
pub use network::{LinkConfig, LinkState, NetEvent, NetPacket, SimNetwork, MAX_IN_FLIGHT_PACKETS};
pub use replicated_store::{
    run_store_world, StoreBug, StoreConfig, StoreOp, StoreOracle, StoreRunOutcome,
};
pub use search::{
    search_world, FeatureKey, RareStateTracker, WorldSearchConfig, WorldSearchReport,
};

use std::fmt;

/// Stable node identifier within a [`World`].
pub type NodeId = u32;

/// Canonical FNV-1a 64-bit transcript digest for deterministic replay checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorldDigest {
    hash: u64,
    count: u64,
}

impl Default for WorldDigest {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldDigest {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    pub const fn new() -> Self {
        Self {
            hash: Self::OFFSET,
            count: 0,
        }
    }

    pub fn record_u64(&mut self, tag: u32, value: u64) {
        let mixed = value ^ (u64::from(tag) << 32);
        self.hash = (self.hash ^ mixed).wrapping_mul(Self::PRIME);
        self.count = self.count.saturating_add(1);
    }

    pub fn record_bytes(&mut self, tag: u32, bytes: &[u8]) {
        self.record_u64(tag, bytes.len() as u64);
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.hash = (self.hash ^ u64::from_le_bytes(word)).wrapping_mul(Self::PRIME);
        }
    }

    pub const fn value(self) -> u64 {
        self.hash
    }

    pub const fn count(self) -> u64 {
        self.count
    }
}

/// Deterministic FNV-1a 32-bit frame checksum shared by simulated wire & WAL formats.
pub fn fnv1a_u32(bytes: &[u8]) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    ((h >> 32) ^ h) as u32
}

/// Errors returned by world configuration, codec, or snapshot operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorldError {
    InvalidConfig(String),
    InvalidNode(NodeId),
    LimitExceeded(String),
    InvalidCodec(String),
    Snapshot(String),
    Vm(String),
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(m) => write!(f, "invalid world config: {m}"),
            Self::InvalidNode(n) => write!(f, "invalid node id {n}"),
            Self::LimitExceeded(m) => write!(f, "world limit exceeded: {m}"),
            Self::InvalidCodec(m) => write!(f, "invalid world fault codec: {m}"),
            Self::Snapshot(m) => write!(f, "world snapshot error: {m}"),
            Self::Vm(m) => write!(f, "world VM service error: {m}"),
        }
    }
}

impl std::error::Error for WorldError {}
