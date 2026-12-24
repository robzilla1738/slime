//! Structured error types for GPU layout, validation, Naga lowering, and backend emission.

use std::fmt;

/// Category of failure emitted by `slime-gpu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuErrorKind {
    /// Invalid struct/array/uniform/storage type or layout overflow.
    Layout,
    /// Slime `@gpu` static subset rule violation (recursion, illegal type, limits, stage mismatch).
    Validation,
    /// Error encountered while lowering `GpuModule` into `naga::Module`.
    Lowering,
    /// Failure returned by `naga::valid::Validator`.
    NagaValidation,
    /// Failure returned by a shader target backend (WGSL, SPIR-V, MSL, HLSL).
    BackendEmit,
    /// Failure while round-trip parsing emitted WGSL via `naga::front::wgsl`.
    WgslRoundTrip,
}

/// Error produced by layout computation, validation, Naga lowering, or codegen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuError {
    /// Broad error category.
    pub kind: GpuErrorKind,
    /// Optional function, struct, or binding context label.
    pub context: Option<String>,
    /// Human-readable error message.
    pub message: String,
}

impl GpuError {
    /// Construct a new `GpuError` without extra context.
    pub fn new(kind: GpuErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            context: None,
            message: message.into(),
        }
    }

    /// Construct a new `GpuError` scoped to a named item (function, struct, stage, backend).
    pub fn with_context(
        kind: GpuErrorKind,
        context: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            context: Some(context.into()),
            message: message.into(),
        }
    }
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.context {
            Some(ctx) => write!(f, "[{:?}] {}: {}", self.kind, ctx, self.message),
            None => write!(f, "[{:?}] {}", self.kind, self.message),
        }
    }
}

impl std::error::Error for GpuError {}
