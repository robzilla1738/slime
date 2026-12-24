use std::fmt;

/// Typed errors returned by replay, tape codec, checkpointing, and schema validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    InvalidTick { tick: u32, max: u32 },
    MissingHistory { requested: u32, earliest: u32, latest: u32 },
    BudgetExceeded { needed_bytes: usize, budget_bytes: usize, pinned_bytes: usize },
    InvalidParam { name: String, reason: String },
    InvalidShift { reason: String },
    InvalidTape { reason: String },
    SchemaIncompatible { reason: String },
    VmTrap { code: slime_mir::TrapCode, message: String },
    Runtime(String),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTick { tick, max } => write!(f, "tick {} out of range (max {})", tick, max),
            Self::MissingHistory { requested, earliest, latest } => write!(
                f,
                "missing history for tick {} (reachable range {}..={})",
                requested, earliest, latest
            ),
            Self::BudgetExceeded { needed_bytes, budget_bytes, pinned_bytes } => write!(
                f,
                "checkpoint budget exceeded: need {} bytes, budget {} bytes ({} pinned)",
                needed_bytes, budget_bytes, pinned_bytes
            ),
            Self::InvalidParam { name, reason } => write!(f, "invalid @params `{}`: {}", name, reason),
            Self::InvalidShift { reason } => write!(f, "invalid tape shift: {}", reason),
            Self::InvalidTape { reason } => write!(f, "invalid .tape: {}", reason),
            Self::SchemaIncompatible { reason } => write!(f, "schema incompatible (requires .tape replay): {}", reason),
            Self::VmTrap { code, message } => write!(f, "vm trap {:?}: {}", code, message),
            Self::Runtime(m) => write!(f, "replay error: {}", m),
        }
    }
}

impl std::error::Error for ReplayError {}
