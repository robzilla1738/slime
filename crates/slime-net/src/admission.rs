//! Shared lock-free connection and worker admission accounting, defined in
//! `slime_io::admission` so `OsNet` and `slime-net` transports share one budget.

pub use slime_io::admission::{
    AdmissionBudget, AdmissionSnapshot, ConnectionLease, TransportKind, WorkerLease,
};
