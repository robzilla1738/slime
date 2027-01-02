//! Shared lock-free connection and worker admission accounting across TCP and UDP transports.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Transport family accounted against a shared [`AdmissionBudget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    /// TCP listener, accepted stream, or outbound dial.
    Tcp,
    /// UDP/QUIC listener, accepted session, outbound dial, or active stream half.
    Udp,
}

/// Point-in-time snapshot of live admissions and configured caps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionSnapshot {
    /// Maximum shared live TCP + UDP connections.
    pub max_connections: usize,
    /// Maximum shared active blocking/spawned worker tasks.
    pub max_workers: usize,
    /// Total live TCP + UDP reservations.
    pub connections: usize,
    /// Live TCP reservations.
    pub tcp: usize,
    /// Live UDP/QUIC reservations.
    pub udp: usize,
    /// Live worker task reservations.
    pub workers: usize,
}

struct AdmissionState {
    max_connections: usize,
    max_workers: usize,
    connections: AtomicUsize,
    tcp: AtomicUsize,
    udp: AtomicUsize,
    workers: AtomicUsize,
}

impl AdmissionState {
    fn kind_counter(&self, kind: TransportKind) -> &AtomicUsize {
        match kind {
            TransportKind::Tcp => &self.tcp,
            TransportKind::Udp => &self.udp,
        }
    }
}

/// Cloneable shared budget bounding concurrent TCP + UDP connections and worker tasks.
#[derive(Clone)]
pub struct AdmissionBudget {
    state: Arc<AdmissionState>,
}

impl AdmissionBudget {
    /// Create a shared budget enforcing `max_connections` and `max_workers`.
    pub fn new(max_connections: usize, max_workers: usize) -> Self {
        Self {
            state: Arc::new(AdmissionState {
                max_connections,
                max_workers,
                connections: AtomicUsize::new(0),
                tcp: AtomicUsize::new(0),
                udp: AtomicUsize::new(0),
                workers: AtomicUsize::new(0),
            }),
        }
    }

    /// Configured maximum shared live TCP + UDP connections.
    pub fn max_connections(&self) -> usize {
        self.state.max_connections
    }

    /// Configured maximum shared active worker tasks.
    pub fn max_workers(&self) -> usize {
        self.state.max_workers
    }

    /// Read current live connection and worker counters.
    pub fn snapshot(&self) -> AdmissionSnapshot {
        AdmissionSnapshot {
            max_connections: self.state.max_connections,
            max_workers: self.state.max_workers,
            connections: self.state.connections.load(Ordering::Acquire),
            tcp: self.state.tcp.load(Ordering::Acquire),
            udp: self.state.udp.load(Ordering::Acquire),
            workers: self.state.workers.load(Ordering::Acquire),
        }
    }

    /// Reserve one shared connection slot for `kind`, failing closed with `WouldBlock`.
    pub fn try_reserve_connection(&self, kind: TransportKind) -> io::Result<ConnectionLease> {
        self.try_reserve_connection_capped(kind, self.state.max_connections)
    }

    /// Reserve one shared connection slot without exceeding either this budget or `grant_cap`.
    pub fn try_reserve_connection_capped(
        &self,
        kind: TransportKind,
        grant_cap: usize,
    ) -> io::Result<ConnectionLease> {
        let limit = self.state.max_connections.min(grant_cap);
        try_inc_capped(&self.state.connections, limit, "network connection limit")?;
        self.state.kind_counter(kind).fetch_add(1, Ordering::AcqRel);
        Ok(ConnectionLease {
            state: Arc::clone(&self.state),
            kind,
        })
    }

    /// Reserve one shared worker slot, failing closed with `WouldBlock`.
    pub fn try_reserve_worker(&self) -> io::Result<WorkerLease> {
        try_inc_capped(
            &self.state.workers,
            self.state.max_workers,
            "network worker limit",
        )?;
        Ok(WorkerLease {
            state: Arc::clone(&self.state),
        })
    }
}

fn try_inc_capped(counter: &AtomicUsize, limit: usize, message: &'static str) -> io::Result<()> {
    let mut used = counter.load(Ordering::Acquire);
    loop {
        if used >= limit {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, message));
        }
        match counter.compare_exchange_weak(used, used + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Ok(()),
            Err(current) => used = current,
        }
    }
}

/// RAII reservation of one TCP or UDP connection slot.
pub struct ConnectionLease {
    state: Arc<AdmissionState>,
    kind: TransportKind,
}

impl Drop for ConnectionLease {
    fn drop(&mut self) {
        self.state
            .kind_counter(self.kind)
            .fetch_sub(1, Ordering::AcqRel);
        self.state.connections.fetch_sub(1, Ordering::AcqRel);
    }
}

/// RAII reservation of one blocking/spawned network worker slot.
pub struct WorkerLease {
    state: Arc<AdmissionState>,
}

impl Drop for WorkerLease {
    fn drop(&mut self) {
        self.state.workers.fetch_sub(1, Ordering::AcqRel);
    }
}
