//! Effect-isolation boundary for speculative `forks(...)` execution.
//!
//! Forking a snapshot into 10,000+ futures is valid only when the step body is
//! pure over the forked world value (no repeated external writes, clock reads,
//! network requests, or RNG outside the snapshot seed).

use std::fmt;

/// Host capability flag that a step body attempts to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostEffect {
    /// Filesystem read or write.
    Fs,
    /// Network socket or HTTP request.
    Net,
    /// Database transaction or query.
    Db,
    /// Wall-clock or monotonic time query.
    Clock,
    /// Console or log output.
    Stdio,
    /// Subprocess spawn or signal.
    Process,
    /// OS entropy source outside the snapshot seed.
    OsRng,
}

impl HostEffect {
    /// Human-readable capability name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fs => "Fs",
            Self::Net => "Net",
            Self::Db => "Db",
            Self::Clock => "Clock",
            Self::Stdio => "Stdio",
            Self::Process => "Process",
            Self::OsRng => "OsRng",
        }
    }
}

/// Reason a fork plan was rejected by the purity guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectViolation {
    /// Forbidden capability declared by the candidate step.
    pub effect: HostEffect,
    /// Diagnostic message naming why forking would repeat side effects.
    pub message: String,
}

impl fmt::Display for EffectViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "E_FORK_EFFECT({}): {}", self.effect.label(), self.message)
    }
}

impl std::error::Error for EffectViolation {}

/// Verify that a step function declares zero external host effects before forking.
pub fn ensure_pure_fork(declared_effects: &[HostEffect]) -> Result<(), EffectViolation> {
    if let Some(&effect) = declared_effects.first() {
        return Err(EffectViolation {
            effect,
            message: format!(
                "fork body requests external effect `{}` which would repeat across copies; capture inputs in the snapshot instead",
                effect.label()
            ),
        });
    }
    Ok(())
}
