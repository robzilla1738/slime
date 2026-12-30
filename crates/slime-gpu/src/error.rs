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
    /// Barrier executed inside divergent (non-uniform) control flow (`E_GPU_DIVERGENT_BARRIER`).
    DivergentBarrier,
    /// Aliased mutable storage binding within a single dispatch (`E_GPU_BINDING_ALIAS`).
    BindingAlias,
    /// Derivative or implicit-LOD sample executed in non-uniform control flow (`E_GPU_DIVERGENT_DERIVATIVE`).
    DivergentDerivative,
    /// Host/queue access conflicts with an in-flight GPU submission or pending encoder (`E_GPU_IN_FLIGHT`).
    InFlightHazard,
    /// Buffer, map, readback, encoder, or fence handle is released, consumed, or wrong generation (`E_GPU_STALE_HANDLE`).
    StaleHandle,
    /// Readback, completion, or wait targets a cancelled submission or abandoned device epoch (`E_GPU_ABANDONED_GENERATION`).
    AbandonedGeneration,
    /// Operation attempted against a lost device epoch before recovery (`E_GPU_DEVICE_LOST`).
    DeviceLost,
    /// Host mapping conflicts with an existing map or GPU access (`E_GPU_HOST_MAP`).
    HostMapConflict,
    /// Device buffer allocation exceeds the configured memory budget or generation space (`E_GPU_OOM`).
    OutOfMemory,
    /// Requested backend, target, or GPU capability is unavailable (`E_GPU_UNSUPPORTED`).
    Unsupported,
    /// Driver reported a queue execution, command-buffer, or fence fault (`E_GPU_QUEUE_FAULT`).
    QueueFault,
    /// Compute kernel contains an unsynchronized shared-memory or non-atomic storage data race (`E_GPU_DATA_RACE`).
    DataRace,
    /// Shader binary, reflection table, or binding layout failed verification (`E_GPU_SHADER_INVALID`).
    ShaderInvalid,
    /// Inexact `@within(ulps)` value flowed into an exact or tighter-tolerance sink (`E_GPU_PRECISION_LOSS`).
    PrecisionLoss,
}

impl GpuErrorKind {
    /// Stable diagnostic code for errors that map directly to compiler diagnostics.
    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::DivergentBarrier => Some("E_GPU_DIVERGENT_BARRIER"),
            Self::BindingAlias => Some("E_GPU_BINDING_ALIAS"),
            Self::DivergentDerivative => Some("E_GPU_DIVERGENT_DERIVATIVE"),
            Self::InFlightHazard => Some("E_GPU_IN_FLIGHT"),
            Self::StaleHandle => Some("E_GPU_STALE_HANDLE"),
            Self::AbandonedGeneration => Some("E_GPU_ABANDONED_GENERATION"),
            Self::DeviceLost => Some("E_GPU_DEVICE_LOST"),
            Self::HostMapConflict => Some("E_GPU_HOST_MAP"),
            Self::OutOfMemory => Some("E_GPU_OOM"),
            Self::Unsupported => Some("E_GPU_UNSUPPORTED"),
            Self::QueueFault => Some("E_GPU_QUEUE_FAULT"),
            Self::DataRace => Some("E_GPU_DATA_RACE"),
            Self::ShaderInvalid => Some("E_GPU_SHADER_INVALID"),
            Self::PrecisionLoss => Some("E_GPU_PRECISION_LOSS"),
            Self::Layout
            | Self::Validation
            | Self::Lowering
            | Self::NagaValidation
            | Self::BackendEmit
            | Self::WgslRoundTrip => None,
        }
    }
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
    /// Optional source span pinpointing the offending node (e.g. divergent barrier call).
    pub span: Option<crate::ir::GpuSpan>,
}

impl GpuError {
    /// Construct a new `GpuError` without extra context.
    pub fn new(kind: GpuErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            context: None,
            message: message.into(),
            span: None,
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
            span: None,
        }
    }

    /// Attach an optional source span to this error.
    pub fn with_span(mut self, span: Option<crate::ir::GpuSpan>) -> Self {
        self.span = span;
        self
    }

    /// Stable diagnostic code, if this error kind defines one.
    pub fn code(&self) -> Option<&'static str> {
        self.kind.code()
    }
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = self.code().unwrap_or("");
        match (label.is_empty(), &self.context) {
            (false, Some(ctx)) => write!(f, "[{label}] {ctx}: {}", self.message),
            (false, None) => write!(f, "[{label}] {}", self.message),
            (true, Some(ctx)) => write!(f, "[{:?}] {}: {}", self.kind, ctx, self.message),
            (true, None) => write!(f, "[{:?}] {}", self.kind, self.message),
        }
    }
}

impl std::error::Error for GpuError {}
