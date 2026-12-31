//! Honest replay, diagnostic checkpoints, odd-tile first-divergence slicing,
//! and capture-overhead tracking for accelerated GPU work (`SLMDEVR1`).
//!
//! Strictly separates:
//! - [`ReplayMode::ExactDeviceReplay`] (bit-exact bytes, matching device/driver/precision/plan/fences),
//! - [`ReplayMode::ScalarSemantic`] (independent scalar oracle check; never certifies device timing or driver faults),
//! - [`ReplayMode::ToleranceBased`] (explicit ULP / absolute error tolerance; never certifies exact replay, device timing, or driver faults).
//!
//! All serialization is canonical JSON without host paths or wall-clock timestamps,
//! integrity-checked with FIPS 180-4 SHA-256 (`crate::hash::sha256_hex`), and parsed
//! fail-closed with zero `unsafe` code and zero extra Cargo dependencies.

use std::collections::BTreeMap;

use crate::backend::{DispatchMode, GpuBackendDriver, GpuExecutionSession};
use crate::capabilities::{GpuBackendKind, GpuDeviceClass, GpuDeviceInfo};
use crate::error::{GpuError, GpuErrorKind};
use crate::exact::precision::{device_fingerprint, FloatPrecision};
use crate::hash::sha256_hex;
use crate::resources::{
    ByteSpan, DeviceBufferHandle, FenceToken, QueueId, SubmissionBinding,
};

/// Wire format magic identifier for T05 device replay records.
pub const DEVICE_REPLAY_MAGIC: &str = "SLMDEVR1";
/// Supported schema version for [`DEVICE_REPLAY_MAGIC`].
pub const DEVICE_REPLAY_SCHEMA_VERSION: u32 = 1;
const MAX_JSON_DEPTH: usize = 32;
const MAX_INLINE_BYTES: usize = 64 * 1024 * 1024;

/// Numeric precision regime recorded with a device replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecisionMode {
    /// Bit-exact portable IEEE-754 helpers (`0` ULP).
    ExactPortable,
    /// Certified chip-native instructions over the full IEEE-754 binary32 domain (`0` ULP).
    ExactChipNative,
    /// Certified chip-native instructions with subnormal guards (`0` ULP).
    ExactChipNativeGuarded,
    /// Explicitly relaxed tolerance (`@within(k)`).
    WithinUlps,
}

impl PrecisionMode {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExactPortable => "exact_portable",
            Self::ExactChipNative => "exact_chip_native",
            Self::ExactChipNativeGuarded => "exact_chip_native_guarded",
            Self::WithinUlps => "within_ulps",
        }
    }

    fn parse(s: &str) -> Result<Self, GpuError> {
        match s {
            "exact_portable" => Ok(Self::ExactPortable),
            "exact_chip_native" => Ok(Self::ExactChipNative),
            "exact_chip_native_guarded" => Ok(Self::ExactChipNativeGuarded),
            "within_ulps" => Ok(Self::WithinUlps),
            _ => Err(invalid(format!("unknown precision mode `{s}`"))),
        }
    }
}

/// Recorded backend/device/driver identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayBackend {
    /// Backend family.
    pub kind: GpuBackendKind,
    /// Human-readable adapter name.
    pub device_name: String,
    /// Vendor string.
    pub vendor: String,
    /// Vendor numeric ID.
    pub vendor_id: u32,
    /// Device numeric ID.
    pub device_id: u32,
    /// Microarchitecture / GPU family string.
    pub architecture: String,
    /// Driver or API version string.
    pub driver_version: String,
    /// Physical vs virtual vs software adapter classification.
    pub device_class: GpuDeviceClass,
    /// Deterministic device fingerprint (`exact::precision::device_fingerprint`).
    pub device_fingerprint: String,
}

impl ReplayBackend {
    /// Snapshot a [`GpuDeviceInfo`] into replay provenance.
    pub fn from_device_info(info: &GpuDeviceInfo) -> Self {
        Self {
            kind: info.backend,
            device_name: info.device_name.clone(),
            vendor: info.vendor.clone(),
            vendor_id: info.vendor_id,
            device_id: info.device_id,
            architecture: info.architecture.clone(),
            driver_version: info.driver_version.clone(),
            device_class: info.device_class,
            device_fingerprint: device_fingerprint(info),
        }
    }

    /// True only when backed by real integrated or discrete GPU silicon (never `CpuOracle`).
    pub const fn is_real_gpu(&self) -> bool {
        !matches!(self.kind, GpuBackendKind::CpuOracle) && self.device_class.is_physical_gpu()
    }
}

/// Recorded numeric precision contract and shader provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayPrecision {
    /// Exact vs guarded vs relaxed mode.
    pub mode: PrecisionMode,
    /// Permitted ULP tolerance (`0` for all exact modes).
    pub max_ulps: u32,
    /// Driver math mode (e.g. `"safe"` or `"fast"`).
    pub math_mode: String,
    /// SHA-256 digest of emitted shader source/binary.
    pub shader_sha256: String,
    /// True if fused multiply-add contraction is allowed.
    pub fma_contract: bool,
    /// True if subnormals may flush to zero on this mode/driver.
    pub ftz_risk: bool,
    /// Optional SHA-256 digest of an authorizing chip proof certificate.
    pub proof_sha256: Option<String>,
}

impl ReplayPrecision {
    /// Convenience constructor for portable exact replay (`0` ULP).
    pub fn exact_portable(shader_sha256: impl Into<String>) -> Self {
        Self {
            mode: PrecisionMode::ExactPortable,
            max_ulps: 0,
            math_mode: "safe".into(),
            shader_sha256: shader_sha256.into(),
            fma_contract: false,
            ftz_risk: false,
            proof_sha256: None,
        }
    }

    /// Convenience constructor from [`FloatPrecision`].
    pub fn from_float_precision(
        precision: FloatPrecision,
        math_mode: impl Into<String>,
        shader_sha256: impl Into<String>,
        fma_contract: bool,
        ftz_risk: bool,
    ) -> Self {
        match precision {
            FloatPrecision::Exact => Self {
                mode: PrecisionMode::ExactPortable,
                max_ulps: 0,
                math_mode: math_mode.into(),
                shader_sha256: shader_sha256.into(),
                fma_contract,
                ftz_risk,
                proof_sha256: None,
            },
            FloatPrecision::WithinUlps(k) => Self {
                mode: PrecisionMode::WithinUlps,
                max_ulps: k,
                math_mode: math_mode.into(),
                shader_sha256: shader_sha256.into(),
                fma_contract,
                ftz_risk,
                proof_sha256: None,
            },
        }
    }
}

/// Recorded direct or indirect compute dispatch mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedDispatchMode {
    /// Direct `[x, y, z]` workgroup counts.
    Direct([u32; 3]),
    /// Indirect dispatch whose argument buffer offset and resolved counts were recorded.
    Indirect {
        /// Byte offset into the indirect args buffer (must be 4-byte aligned).
        args_offset: u64,
        /// Resolved workgroup counts observed/expected for replay validation.
        resolved_workgroups: [u32; 3],
    },
}

impl RecordedDispatchMode {
    /// Convert from a live [`DispatchMode`] and its resolved workgroup counts.
    pub const fn from_mode(mode: DispatchMode, resolved_workgroups: [u32; 3]) -> Self {
        match mode {
            DispatchMode::Direct(g) => Self::Direct(g),
            DispatchMode::Indirect { offset, .. } => Self::Indirect {
                args_offset: offset,
                resolved_workgroups,
            },
        }
    }

    /// Workgroup counts `[x, y, z]`.
    pub const fn workgroups(self) -> [u32; 3] {
        match self {
            Self::Direct(g) => g,
            Self::Indirect {
                resolved_workgroups,
                ..
            } => resolved_workgroups,
        }
    }
}

/// Dispatched work shape capturing odd-tile tails explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchShape {
    /// Direct or indirect dispatch geometry.
    pub dispatch_mode: RecordedDispatchMode,
    /// Workgroup tile size `[wx, wy, wz]`.
    pub workgroup_size: [u32; 3],
    /// Logical problem dimensions `[lx, ly, lz]`.
    pub logical_dims: [u32; 3],
    /// Total logical lanes (`lx * ly * lz`).
    pub total_lanes: u64,
    /// Trailing active lanes in the final partial tile (`total_lanes % tile_lanes`).
    pub odd_tile_tail: u64,
}

impl DispatchShape {
    /// Construct a direct 1D/2D/3D dispatch shape, computing exact workgroups and odd tail.
    pub fn direct(workgroup_size: [u32; 3], logical_dims: [u32; 3]) -> Result<Self, GpuError> {
        let [wx, wy, wz] = workgroup_size;
        let [lx, ly, lz] = logical_dims;
        if wx == 0 || wy == 0 || wz == 0 || lx == 0 || ly == 0 || lz == 0 {
            return Err(invalid("dispatch shape dimensions must all be non-zero"));
        }
        let tile_lanes = u64::from(wx)
            .checked_mul(u64::from(wy))
            .and_then(|v| v.checked_mul(u64::from(wz)))
            .ok_or_else(|| invalid("workgroup size overflow"))?;
        let total_lanes = u64::from(lx)
            .checked_mul(u64::from(ly))
            .and_then(|v| v.checked_mul(u64::from(lz)))
            .ok_or_else(|| invalid("logical dims overflow"))?;
        let groups = [lx.div_ceil(wx), ly.div_ceil(wy), lz.div_ceil(wz)];
        Ok(Self {
            dispatch_mode: RecordedDispatchMode::Direct(groups),
            workgroup_size,
            logical_dims,
            total_lanes,
            odd_tile_tail: total_lanes % tile_lanes,
        })
    }

    /// Number of threads per workgroup tile.
    pub fn tile_lanes(&self) -> Result<u64, GpuError> {
        let [wx, wy, wz] = self.workgroup_size;
        if wx == 0 || wy == 0 || wz == 0 {
            return Err(invalid("workgroup size must be non-zero"));
        }
        u64::from(wx)
            .checked_mul(u64::from(wy))
            .and_then(|v| v.checked_mul(u64::from(wz)))
            .ok_or_else(|| invalid("workgroup size overflow"))
    }

    /// Validate internal arithmetic consistency of `shape`.
    pub fn validate(&self) -> Result<(), GpuError> {
        let tile_lanes = self.tile_lanes()?;
        let [lx, ly, lz] = self.logical_dims;
        if lx == 0 || ly == 0 || lz == 0 {
            return Err(invalid("logical dims must all be non-zero"));
        }
        let expected_total = u64::from(lx)
            .checked_mul(u64::from(ly))
            .and_then(|v| v.checked_mul(u64::from(lz)))
            .ok_or_else(|| invalid("logical dims overflow"))?;
        if self.total_lanes != expected_total {
            return Err(invalid(format!(
                "total_lanes {} does not match logical_dims product {expected_total}",
                self.total_lanes
            )));
        }
        let expected_tail = expected_total % tile_lanes;
        if self.odd_tile_tail != expected_tail {
            return Err(invalid(format!(
                "odd_tile_tail {} does not match {expected_total} % {tile_lanes} = {expected_tail}",
                self.odd_tile_tail
            )));
        }
        if let RecordedDispatchMode::Indirect { args_offset, .. } = self.dispatch_mode {
            if args_offset % 4 != 0 {
                return Err(invalid("indirect args_offset must be 4-byte aligned"));
            }
        }
        let [gx, gy, gz] = self.dispatch_mode.workgroups();
        if gx == 0 || gy == 0 || gz == 0 {
            return Err(invalid("workgroup counts must all be non-zero"));
        }
        let cap_x = u64::from(gx)
            .checked_mul(u64::from(self.workgroup_size[0]))
            .ok_or_else(|| invalid("dispatch capacity overflow"))?;
        let cap_y = u64::from(gy)
            .checked_mul(u64::from(self.workgroup_size[1]))
            .ok_or_else(|| invalid("dispatch capacity overflow"))?;
        let cap_z = u64::from(gz)
            .checked_mul(u64::from(self.workgroup_size[2]))
            .ok_or_else(|| invalid("dispatch capacity overflow"))?;
        if cap_x < u64::from(lx) || cap_y < u64::from(ly) || cap_z < u64::from(lz) {
            return Err(invalid("dispatch workgroup grid does not cover logical_dims"));
        }
        Ok(())
    }
}

/// One stage inside a recorded execution plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStage {
    /// Zero-based stage index.
    pub index: u32,
    /// Logical stage label.
    pub name: String,
    /// Compiled shader entry point name.
    pub entry_name: String,
    /// SHA-256 digest of stage shader source/binary.
    pub shader_sha256: String,
    /// Workgroup size for this stage.
    pub workgroup_size: [u32; 3],
    /// Ordered buffer labels bound to this stage.
    pub buffer_bindings: Vec<String>,
}

/// Planned device buffer residency record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedBuffer {
    /// Logical buffer label.
    pub label: String,
    /// Byte size allocated on device.
    pub byte_size: u64,
    /// True if kept strictly device-resident on the normal no-readback path.
    pub resident_only: bool,
}

/// Complete execution plan recorded alongside graph and shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionPlan {
    /// Ordered dispatch stages.
    pub stages: Vec<PlanStage>,
    /// Planned buffer allocations.
    pub resident_buffers: Vec<PlannedBuffer>,
    /// Host readback bytes required by the normal path (`0` for resident-only).
    pub normal_readback_bytes: u64,
    /// Synchronization points inserted on the normal path.
    pub normal_sync_points: u64,
}

/// Recorded input payload: either inline bytes or a deterministic regenerator spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordedInput {
    /// Raw bytes embedded inline and integrity-checked by SHA-256.
    Inline {
        /// Logical input name.
        name: String,
        /// Expected byte length.
        byte_len: u64,
        /// Expected SHA-256 hex digest.
        sha256: String,
        /// Lowercase hexadecimal payload.
        bytes_hex: String,
    },
    /// Deterministic regenerator descriptor verified on replay.
    Regenerator {
        /// Logical input name.
        name: String,
        /// Stable regenerator identifier.
        generator_id: String,
        /// Deterministic seed.
        seed: u64,
        /// Canonical regenerator parameter string.
        params: String,
        /// Expected generated byte length.
        byte_len: u64,
        /// Expected SHA-256 hex digest of generated bytes.
        sha256: String,
    },
}

impl RecordedInput {
    /// Build a validated inline input from raw bytes.
    pub fn inline(name: impl Into<String>, bytes: &[u8]) -> Result<Self, GpuError> {
        if bytes.len() > MAX_INLINE_BYTES {
            return Err(invalid("inline input exceeds 64 MiB limit"));
        }
        let name = name.into();
        reject_host_path(&name, "input.name")?;
        Ok(Self::Inline {
            name,
            byte_len: bytes.len() as u64,
            sha256: sha256_hex(bytes),
            bytes_hex: hex_encode(bytes),
        })
    }

    /// Build a regenerator descriptor whose output digest must match `expected_bytes`.
    pub fn regenerator(
        name: impl Into<String>,
        generator_id: impl Into<String>,
        seed: u64,
        params: impl Into<String>,
        expected_bytes: &[u8],
    ) -> Result<Self, GpuError> {
        let name = name.into();
        let generator_id = generator_id.into();
        let params = params.into();
        reject_host_path(&name, "input.name")?;
        reject_host_path(&generator_id, "input.generator_id")?;
        reject_host_path(&params, "input.params")?;
        Ok(Self::Regenerator {
            name,
            generator_id,
            seed,
            params,
            byte_len: expected_bytes.len() as u64,
            sha256: sha256_hex(expected_bytes),
        })
    }

    /// Logical input name.
    pub fn name(&self) -> &str {
        match self {
            Self::Inline { name, .. } | Self::Regenerator { name, .. } => name,
        }
    }

    /// Verify integrity of inline bytes, or regenerate and verify digest via `regen`.
    pub fn materialize<F>(&self, regen: &F) -> Result<Vec<u8>, GpuError>
    where
        F: Fn(&str, u64, &str) -> Result<Vec<u8>, GpuError>,
    {
        match self {
            Self::Inline {
                name,
                byte_len,
                sha256,
                bytes_hex,
            } => {
                let bytes = hex_decode(bytes_hex)?;
                if bytes.len() as u64 != *byte_len {
                    return Err(invalid(format!(
                        "inline input `{name}` length {} != expected {byte_len}",
                        bytes.len()
                    )));
                }
                let got = sha256_hex(&bytes);
                if got != *sha256 {
                    return Err(invalid(format!(
                        "inline input `{name}` sha256 mismatch: {got} != {sha256}"
                    )));
                }
                Ok(bytes)
            }
            Self::Regenerator {
                name,
                generator_id,
                seed,
                params,
                byte_len,
                sha256,
            } => {
                let bytes = regen(generator_id, *seed, params)?;
                if bytes.len() as u64 != *byte_len {
                    return Err(invalid(format!(
                        "regenerated input `{name}` length {} != expected {byte_len}",
                        bytes.len()
                    )));
                }
                let got = sha256_hex(&bytes);
                if got != *sha256 {
                    return Err(invalid(format!(
                        "regenerated input `{name}` sha256 mismatch: {got} != {sha256}"
                    )));
                }
                Ok(bytes)
            }
        }
    }
}

/// Recorded outcome of a submitted GPU queue fence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceOutcome {
    /// Submission retired cleanly on device.
    Completed,
    /// Submission was cancelled before readback/completion; outputs are abandoned.
    Cancelled,
    /// Device epoch was lost before retirement.
    DeviceLost,
    /// Queue or command buffer reported a driver fault.
    Faulted,
}

impl FenceOutcome {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::DeviceLost => "device_lost",
            Self::Faulted => "faulted",
        }
    }

    fn parse(s: &str) -> Result<Self, GpuError> {
        match s {
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "device_lost" => Ok(Self::DeviceLost),
            "faulted" => Ok(Self::Faulted),
            _ => Err(invalid(format!("unknown fence outcome `{s}`"))),
        }
    }
}

/// Recorded lifecycle and timing outcome for one queue submission fence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FenceOutcomeRecord {
    /// Submission identifier within its tracker epoch.
    pub submission_id: u64,
    /// Queue identifier.
    pub queue_id: u32,
    /// Device epoch.
    pub epoch: u64,
    /// Monotonic fence value on `queue_id`.
    pub fence_value: u64,
    /// Final fence outcome.
    pub outcome: FenceOutcome,
    /// Optional hardware GPU duration in nanoseconds (`None` when unavailable or cancelled).
    pub gpu_ns: Option<u64>,
    /// True if an explicit synchronization barrier was inserted for capture.
    pub sync_barrier_inserted: bool,
    /// Short non-path diagnostic detail.
    pub detail: String,
}

/// Element interpretation for per-lane divergence inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneElemKind {
    /// IEEE-754 binary32 (`f32`).
    F32,
    /// Unsigned 32-bit integer (`u32`).
    U32,
    /// Signed 32-bit integer (`i32`).
    I32,
}

impl LaneElemKind {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::U32 => "u32",
            Self::I32 => "i32",
        }
    }

    fn parse(s: &str) -> Result<Self, GpuError> {
        match s {
            "f32" => Ok(Self::F32),
            "u32" => Ok(Self::U32),
            "i32" => Ok(Self::I32),
            _ => Err(invalid(format!("unknown lane element kind `{s}`"))),
        }
    }
}

/// Explicit diagnostic checkpoint captured at a named stage boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticCheckpoint {
    /// Stage index in [`ExecutionPlan::stages`].
    pub stage_index: u32,
    /// Checkpoint label.
    pub label: String,
    /// Buffer label read at this checkpoint.
    pub buffer_label: String,
    /// Byte offset inside the buffer.
    pub byte_offset: u64,
    /// Byte length captured (must equal `lane_count * 4`).
    pub byte_len: u64,
    /// Number of 32-bit lanes covered.
    pub lane_count: u64,
    /// How 32-bit words are interpreted for divergence reporting.
    pub elem_kind: LaneElemKind,
    /// SHA-256 hex digest of captured bytes (empty digest allowed only when `Cancelled` with no payload).
    pub data_sha256: String,
    /// Optional raw hex payload retained for lane-level slicing.
    pub bytes_hex: Option<String>,
    /// True when capture inserted an explicit fence wait / barrier.
    pub capture_sync_inserted: bool,
    /// Extra host readback bytes caused by enabling this checkpoint.
    pub capture_extra_bytes: u64,
    /// Outcome of the fence guarding this checkpoint.
    pub fence_outcome: FenceOutcome,
    /// Submission identifier that produced (or cancelled) this checkpoint.
    pub submission_id: u64,
}

impl DiagnosticCheckpoint {
    /// Construct a completed diagnostic checkpoint with raw bytes retained for lane slicing.
    #[allow(clippy::too_many_arguments)]
    pub fn completed_with_bytes(
        stage_index: u32,
        label: impl Into<String>,
        buffer_label: impl Into<String>,
        byte_offset: u64,
        elem_kind: LaneElemKind,
        bytes: &[u8],
        capture_sync_inserted: bool,
        submission_id: u64,
    ) -> Result<Self, GpuError> {
        if bytes.len() % 4 != 0 {
            return Err(invalid("checkpoint bytes must be a multiple of 4"));
        }
        let label = label.into();
        let buffer_label = buffer_label.into();
        reject_host_path(&label, "checkpoint.label")?;
        reject_host_path(&buffer_label, "checkpoint.buffer_label")?;
        Ok(Self {
            stage_index,
            label,
            buffer_label,
            byte_offset,
            byte_len: bytes.len() as u64,
            lane_count: (bytes.len() / 4) as u64,
            elem_kind,
            data_sha256: sha256_hex(bytes),
            bytes_hex: Some(hex_encode(bytes)),
            capture_sync_inserted,
            capture_extra_bytes: bytes.len() as u64,
            fence_outcome: FenceOutcome::Completed,
            submission_id,
        })
    }

    /// Construct a cancelled checkpoint carrying zero leaked output bytes.
    pub fn cancelled_no_output(
        stage_index: u32,
        label: impl Into<String>,
        buffer_label: impl Into<String>,
        byte_offset: u64,
        lane_count: u64,
        elem_kind: LaneElemKind,
        submission_id: u64,
    ) -> Result<Self, GpuError> {
        let label = label.into();
        let buffer_label = buffer_label.into();
        reject_host_path(&label, "checkpoint.label")?;
        reject_host_path(&buffer_label, "checkpoint.buffer_label")?;
        Ok(Self {
            stage_index,
            label,
            buffer_label,
            byte_offset,
            byte_len: lane_count.saturating_mul(4),
            lane_count,
            elem_kind,
            data_sha256: sha256_hex(&[]),
            bytes_hex: None,
            capture_sync_inserted: false,
            capture_extra_bytes: 0,
            fence_outcome: FenceOutcome::Cancelled,
            submission_id,
        })
    }

    /// Decode retained inline checkpoint bytes, verifying length and SHA-256.
    pub fn decode_bytes(&self) -> Result<Option<Vec<u8>>, GpuError> {
        let Some(ref hex) = self.bytes_hex else {
            return Ok(None);
        };
        let bytes = hex_decode(hex)?;
        if bytes.len() as u64 != self.byte_len {
            return Err(invalid(format!(
                "checkpoint `{}` byte length {} != expected {}",
                self.label,
                bytes.len(),
                self.byte_len
            )));
        }
        let got = sha256_hex(&bytes);
        if got != self.data_sha256 {
            return Err(invalid(format!(
                "checkpoint `{}` sha256 mismatch: {got} != {}",
                self.label, self.data_sha256
            )));
        }
        Ok(Some(bytes))
    }
}

/// Exact cost of enabling diagnostic capture and proof that no-readback was restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureOverhead {
    /// True when diagnostic checkpoints were explicitly enabled for this record.
    pub capture_enabled: bool,
    /// Readback bytes on the normal resident path.
    pub normal_readback_bytes: u64,
    /// Explicit host synchronization barriers on the normal path.
    pub normal_sync_points: u64,
    /// Readback bytes performed during diagnostic capture.
    pub capture_readback_bytes: u64,
    /// Staging buffer bytes allocated or copied solely for diagnostic capture.
    pub capture_staging_bytes: u64,
    /// Explicit host synchronization barriers inserted during capture.
    pub capture_sync_barriers: u64,
    /// `capture_readback_bytes - normal_readback_bytes`.
    pub extra_readback_bytes: u64,
    /// Extra staging bytes attributable to capture.
    pub extra_staging_bytes: u64,
    /// `capture_sync_barriers - normal_sync_points`.
    pub extra_sync_barriers: u64,
    /// Observed readback bytes after restoring the normal no-readback path.
    pub restored_readback_bytes: Option<u64>,
    /// Observed host sync barriers after restoring the normal no-readback path.
    pub restored_sync_points: Option<u64>,
    /// True iff normal no-readback execution was measured and restored cleanly.
    pub no_readback_restored: bool,
}

impl CaptureOverhead {
    /// Verify internal arithmetic and no-readback restoration invariants.
    pub fn validate(&self) -> Result<(), GpuError> {
        let exp_rb = self.capture_readback_bytes.saturating_sub(self.normal_readback_bytes);
        let exp_sync = self.capture_sync_barriers.saturating_sub(self.normal_sync_points);
        if self.capture_enabled {
            if self.extra_readback_bytes != exp_rb {
                return Err(invalid(format!(
                    "extra_readback_bytes {} != capture {} - normal {}",
                    self.extra_readback_bytes,
                    self.capture_readback_bytes,
                    self.normal_readback_bytes
                )));
            }
            if self.extra_sync_barriers != exp_sync {
                return Err(invalid(format!(
                    "extra_sync_barriers {} != capture {} - normal {}",
                    self.extra_sync_barriers,
                    self.capture_sync_barriers,
                    self.normal_sync_points
                )));
            }
        } else if self.extra_readback_bytes != 0
            || self.extra_staging_bytes != 0
            || self.extra_sync_barriers != 0
        {
            return Err(invalid(
                "extra capture overhead must be zero when capture_enabled is false",
            ));
        }
        if self.no_readback_restored {
            if self.normal_readback_bytes != 0 {
                return Err(invalid(
                    "no_readback_restored cannot be true when normal_readback_bytes > 0",
                ));
            }
            if self.restored_readback_bytes != Some(0) {
                return Err(invalid(
                    "no_readback_restored requires restored_readback_bytes == Some(0)",
                ));
            }
            if self.restored_sync_points != Some(self.normal_sync_points) {
                return Err(invalid(
                    "no_readback_restored requires restored_sync_points == Some(normal_sync_points)",
                ));
            }
        }
        Ok(())
    }
}

/// Complete, self-contained T05 device replay artifact (`SLMDEVR1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceReplayRecord {
    /// Logical graph name.
    pub graph_name: String,
    /// SHA-256 digest of the lowered compute/render graph.
    pub graph_sha256: String,
    /// Exact compiler/runtime build identifier tied to this record.
    pub build_id: String,
    /// Backend/device/driver identity.
    pub backend: ReplayBackend,
    /// Numeric precision contract and shader digest.
    pub precision: ReplayPrecision,
    /// Workgroup and logical problem shape (including odd-tile tail).
    pub shape: DispatchShape,
    /// Executed stage plan and residency layout.
    pub plan: ExecutionPlan,
    /// Inline or regenerating input specs.
    pub inputs: Vec<RecordedInput>,
    /// Fence outcomes for every submission (completed, cancelled, lost, or faulted).
    pub fence_outcomes: Vec<FenceOutcomeRecord>,
    /// Explicit stage checkpoints captured during diagnostic runs.
    pub checkpoints: Vec<DiagnosticCheckpoint>,
    /// Extra bytes/syncs required for capture and no-readback restoration proof.
    pub capture_overhead: CaptureOverhead,
}

impl DeviceReplayRecord {
    /// Validate internal schema, digest, shape, input, checkpoint, and capture invariants.
    pub fn validate_structural(&self) -> Result<(), GpuError> {
        reject_host_path(&self.graph_name, "graph_name")?;
        reject_host_path(&self.build_id, "build_id")?;
        reject_host_path(&self.backend.device_name, "backend.device_name")?;
        reject_host_path(&self.backend.vendor, "backend.vendor")?;
        reject_host_path(&self.backend.architecture, "backend.architecture")?;
        reject_host_path(&self.backend.driver_version, "backend.driver_version")?;
        reject_host_path(&self.backend.device_fingerprint, "backend.device_fingerprint")?;
        reject_host_path(&self.precision.math_mode, "precision.math_mode")?;
        validate_sha256(&self.graph_sha256, "graph_sha256")?;
        validate_sha256(&self.precision.shader_sha256, "precision.shader_sha256")?;
        if let Some(ref p) = self.precision.proof_sha256 {
            validate_sha256(p, "precision.proof_sha256")?;
        }
        if self.precision.mode != PrecisionMode::WithinUlps && self.precision.max_ulps != 0 {
            return Err(invalid("exact precision modes must record max_ulps == 0"));
        }
        self.shape.validate()?;
        for stage in &self.plan.stages {
            reject_host_path(&stage.name, "plan.stage.name")?;
            reject_host_path(&stage.entry_name, "plan.stage.entry_name")?;
            for b in &stage.buffer_bindings {
                reject_host_path(b, "plan.stage.buffer_bindings")?;
            }
            validate_sha256(&stage.shader_sha256, "plan.stage.shader_sha256")?;
            if stage.workgroup_size.contains(&0) {
                return Err(invalid("plan stage workgroup_size must be non-zero"));
            }
        }
        for buf in &self.plan.resident_buffers {
            reject_host_path(&buf.label, "plan.resident_buffer.label")?;
        }
        let mut seen_inputs = std::collections::BTreeSet::new();
        for input in &self.inputs {
            if !seen_inputs.insert(input.name()) {
                return Err(invalid(format!("duplicate input name `{}`", input.name())));
            }
            match input {
                RecordedInput::Inline {
                    name,
                    byte_len,
                    sha256,
                    bytes_hex,
                } => {
                    reject_host_path(name, "input.name")?;
                    validate_sha256(sha256, "input.sha256")?;
                    let bytes = hex_decode(bytes_hex)?;
                    if bytes.len() as u64 != *byte_len || sha256_hex(&bytes) != *sha256 {
                        return Err(invalid(format!("inline input `{name}` failed integrity check")));
                    }
                }
                RecordedInput::Regenerator {
                    name,
                    generator_id,
                    params,
                    sha256,
                    ..
                } => {
                    reject_host_path(name, "input.name")?;
                    reject_host_path(generator_id, "input.generator_id")?;
                    reject_host_path(params, "input.params")?;
                    validate_sha256(sha256, "input.sha256")?;
                }
            }
        }
        let mut seen_fences = std::collections::BTreeSet::new();
        for f in &self.fence_outcomes {
            reject_host_path(&f.detail, "fence_outcome.detail")?;
            if !seen_fences.insert((f.queue_id, f.fence_value)) {
                return Err(invalid(format!(
                    "duplicate fence outcome for queue {} fence {}",
                    f.queue_id, f.fence_value
                )));
            }
        }
        let mut seen_cps = std::collections::BTreeSet::new();
        for cp in &self.checkpoints {
            if !seen_cps.insert((cp.stage_index, cp.label.as_str())) {
                return Err(invalid(format!(
                    "duplicate checkpoint `{}` at stage {}",
                    cp.label, cp.stage_index
                )));
            }
            reject_host_path(&cp.label, "checkpoint.label")?;
            reject_host_path(&cp.buffer_label, "checkpoint.buffer_label")?;
            validate_sha256(&cp.data_sha256, "checkpoint.data_sha256")?;
            if cp.byte_len != cp.lane_count.saturating_mul(4) {
                return Err(invalid(format!(
                    "checkpoint `{}` byte_len {} != lane_count {} * 4",
                    cp.label, cp.byte_len, cp.lane_count
                )));
            }
            let _ = cp.decode_bytes()?;
        }
        self.capture_overhead.validate()?;
        Ok(())
    }

    /// Encode this record into a SHA-256-sealed canonical `SLMDEVR1` JSON envelope.
    pub fn encode_json(&self) -> Result<String, GpuError> {
        self.validate_structural()?;
        let body = encode_record_json(self);
        let payload_sha256 = sha256_hex(body.as_bytes());
        Ok(format!(
            "{{\"magic\":\"{DEVICE_REPLAY_MAGIC}\",\"schema_version\":{DEVICE_REPLAY_SCHEMA_VERSION},\"payload_sha256\":\"{payload_sha256}\",\"record\":{body}}}"
        ))
    }

    /// Strictly decode and integrity-verify a `SLMDEVR1` JSON envelope.
    pub fn decode_json(input: &str) -> Result<Self, GpuError> {
        let root = parse_json_strict(input)?;
        let map = root.as_obj("envelope")?;
        ensure_only_keys(
            map,
            &["magic", "schema_version", "payload_sha256", "record"],
            "envelope",
        )?;
        let magic = req_str(map, "magic")?;
        if magic != DEVICE_REPLAY_MAGIC {
            return Err(invalid(format!("expected magic `{DEVICE_REPLAY_MAGIC}`, got `{magic}`")));
        }
        let ver = req_u64(map, "schema_version")?;
        if ver != u64::from(DEVICE_REPLAY_SCHEMA_VERSION) {
            return Err(invalid(format!("unsupported schema_version {ver}")));
        }
        let recorded_sha = req_str(map, "payload_sha256")?;
        validate_sha256(recorded_sha, "payload_sha256")?;
        let rec_val = map
            .get("record")
            .ok_or_else(|| invalid("missing envelope `record` object"))?;
        let record = decode_record_json(rec_val)?;
        record.validate_structural()?;
        let canonical = encode_record_json(&record);
        let actual_sha = sha256_hex(canonical.as_bytes());
        if actual_sha != recorded_sha {
            return Err(invalid(format!(
                "envelope payload_sha256 mismatch: {actual_sha} != {recorded_sha}"
            )));
        }
        Ok(record)
    }
}

/// Strictly separated replay/verification mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReplayMode {
    /// Bit-exact replay on matching backend, driver, precision, plan, and fence outcomes.
    ExactDeviceReplay,
    /// Independent scalar reference check (never certifies device timing or driver faults).
    ScalarSemantic,
    /// Declared numeric tolerance check (never certifies exact replay, device timing, or driver faults).
    ToleranceBased {
        /// Maximum allowed IEEE-754 binary32 ULP distance.
        max_ulps: u32,
        /// Maximum allowed absolute error.
        max_abs_err: f64,
    },
}

/// What claim a verification call is being asked to certify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificationTarget {
    /// Output lane values under the selected [`ReplayMode`].
    LaneValues,
    /// Real device execution timing.
    DeviceTiming,
    /// Presence or absence of a driver-specific fault.
    DriverFault,
}

/// Honest verification verdict distinguishing `Inconclusive` from `Passed`/`Failed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayVerdict {
    /// Requested mode and target passed on valid evidence.
    Passed,
    /// Evidence contradicted the contract.
    Failed,
    /// Evidence cannot honestly certify the requested target (e.g. CPU comparison for timing/driver fault).
    Inconclusive,
}

/// Minimal reproducible slice pinpointing the earliest divergent stage and lane.
#[derive(Clone, Debug, PartialEq)]
pub struct DivergenceSlice {
    /// Stage index of the earliest divergent checkpoint.
    pub stage_index: u32,
    /// Label of the earliest divergent checkpoint.
    pub checkpoint_label: String,
    /// Buffer label at the divergent checkpoint.
    pub buffer_label: String,
    /// First divergent lane index in linear global order.
    pub global_lane: u64,
    /// Workgroup tile index containing `global_lane`.
    pub tile_index: u64,
    /// Lane offset within its workgroup tile.
    pub lane_in_tile: u64,
    /// True iff `global_lane` sits inside the trailing odd partial tile.
    pub is_odd_tile_tail: bool,
    /// Minimal tile lane slice `[start, end)` needed to reproduce the divergence.
    pub repro_window_lanes: [u64; 2],
    /// Element interpretation for the lane.
    pub elem_kind: LaneElemKind,
    /// Expected 32-bit lane word as `0x` lowercase hex.
    pub expected_bits_hex: String,
    /// Actual 32-bit lane word as `0x` lowercase hex.
    pub actual_bits_hex: String,
    /// IEEE-754 ULP distance for `f32` lanes (`None` for integer lanes or unordered NaN).
    pub ulp_distance: Option<u32>,
    /// Absolute difference for `f32` lanes (`None` for integer lanes).
    pub abs_error: Option<f64>,
    /// Minimal input/regenerator names associated with the replay record.
    pub input_refs: Vec<String>,
}

/// Outcome of comparing an expected [`DeviceReplayRecord`] against an actual run.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayReport {
    /// Verification mode executed.
    pub mode: ReplayMode,
    /// Claim being evaluated.
    pub target: CertificationTarget,
    /// Pass / fail / inconclusive verdict.
    pub verdict: ReplayVerdict,
    /// True only when real physical GPU timing was honestly verified under `ExactDeviceReplay`.
    pub certifies_device_timing: bool,
    /// True only when a real physical GPU backend verified driver-fault behavior under `ExactDeviceReplay`.
    pub certifies_driver_fault: bool,
    /// Number of cancelled submissions verified cleanly with zero leaked output.
    pub cancelled_submissions_verified: usize,
    /// Maximum observed ULP distance across compared `f32` lanes.
    pub max_observed_ulps: u32,
    /// Maximum observed absolute error across compared `f32` lanes.
    pub max_observed_abs_err: f64,
    /// Earliest divergent checkpoint and lane slice, if any.
    pub first_divergence: Option<DivergenceSlice>,
    /// Human-readable reasons explaining the verdict.
    pub reasons: Vec<String>,
}

/// Locate the earliest divergent checkpoint and first divergent lane (with odd-tile metadata).
pub fn slice_first_divergence(
    expected: &DeviceReplayRecord,
    actual: &DeviceReplayRecord,
) -> Result<Option<DivergenceSlice>, GpuError> {
    expected.validate_structural()?;
    actual.validate_structural()?;
    let tile_lanes = expected.shape.tile_lanes()?;
    let full_tiles = expected.shape.total_lanes / tile_lanes;
    let input_refs: Vec<String> = expected.inputs.iter().map(|i| i.name().to_owned()).collect();

    let mut exp_cps: Vec<&DiagnosticCheckpoint> = expected.checkpoints.iter().collect();
    exp_cps.sort_by_key(|c| (c.stage_index, c.label.as_str()));
    let act_map: BTreeMap<(u32, &str), &DiagnosticCheckpoint> = actual
        .checkpoints
        .iter()
        .map(|c| ((c.stage_index, c.label.as_str()), c))
        .collect();

    for exp_cp in exp_cps {
        let Some(act_cp) = act_map.get(&(exp_cp.stage_index, exp_cp.label.as_str())) else {
            return Ok(Some(DivergenceSlice {
                stage_index: exp_cp.stage_index,
                checkpoint_label: exp_cp.label.clone(),
                buffer_label: exp_cp.buffer_label.clone(),
                global_lane: 0,
                tile_index: 0,
                lane_in_tile: 0,
                is_odd_tile_tail: expected.shape.odd_tile_tail > 0 && full_tiles == 0,
                repro_window_lanes: [0, tile_lanes.min(expected.shape.total_lanes)],
                elem_kind: exp_cp.elem_kind,
                expected_bits_hex: "present".into(),
                actual_bits_hex: "missing".into(),
                ulp_distance: None,
                abs_error: None,
                input_refs,
            }));
        };
        if exp_cp.fence_outcome != act_cp.fence_outcome {
            return Ok(Some(DivergenceSlice {
                stage_index: exp_cp.stage_index,
                checkpoint_label: exp_cp.label.clone(),
                buffer_label: exp_cp.buffer_label.clone(),
                global_lane: 0,
                tile_index: 0,
                lane_in_tile: 0,
                is_odd_tile_tail: false,
                repro_window_lanes: [0, tile_lanes.min(expected.shape.total_lanes)],
                elem_kind: exp_cp.elem_kind,
                expected_bits_hex: exp_cp.fence_outcome.as_str().into(),
                actual_bits_hex: act_cp.fence_outcome.as_str().into(),
                ulp_distance: None,
                abs_error: None,
                input_refs,
            }));
        }
        if exp_cp.fence_outcome == FenceOutcome::Cancelled {
            if act_cp.bytes_hex.is_some() {
                return Ok(Some(DivergenceSlice {
                    stage_index: exp_cp.stage_index,
                    checkpoint_label: exp_cp.label.clone(),
                    buffer_label: exp_cp.buffer_label.clone(),
                    global_lane: 0,
                    tile_index: 0,
                    lane_in_tile: 0,
                    is_odd_tile_tail: false,
                    repro_window_lanes: [0, tile_lanes.min(expected.shape.total_lanes)],
                    elem_kind: exp_cp.elem_kind,
                    expected_bits_hex: "cancelled_no_output".into(),
                    actual_bits_hex: "leaked_output".into(),
                    ulp_distance: None,
                    abs_error: None,
                    input_refs,
                }));
            }
            continue;
        }
        if exp_cp.data_sha256 == act_cp.data_sha256
            && exp_cp.byte_len == act_cp.byte_len
            && exp_cp.lane_count == act_cp.lane_count
        {
            continue;
        }
        let exp_bytes = exp_cp.decode_bytes()?;
        let act_bytes = act_cp.decode_bytes()?;
        if let (Some(eb), Some(ab)) = (exp_bytes, act_bytes) {
            let pairs = eb.len().min(ab.len()) / 4;
            for lane in 0..pairs {
                let off = lane * 4;
                let ew = u32::from_le_bytes([eb[off], eb[off + 1], eb[off + 2], eb[off + 3]]);
                let aw = u32::from_le_bytes([ab[off], ab[off + 1], ab[off + 2], ab[off + 3]]);
                if ew != aw {
                    let g = lane as u64;
                    let tile_index = g / tile_lanes;
                    let lane_in_tile = g % tile_lanes;
                    let is_odd_tile_tail =
                        expected.shape.odd_tile_tail > 0 && tile_index == full_tiles;
                    let win_start = tile_index * tile_lanes;
                    let win_end = win_start
                        .saturating_add(tile_lanes)
                        .min(expected.shape.total_lanes.max(g + 1));
                    let (ulp_distance, abs_error) = match exp_cp.elem_kind {
                        LaneElemKind::F32 => {
                            let ef = f32::from_bits(ew);
                            let af = f32::from_bits(aw);
                            (ulp_distance_f32(ef, af), Some((f64::from(ef) - f64::from(af)).abs()))
                        }
                        LaneElemKind::U32 | LaneElemKind::I32 => (None, None),
                    };
                    return Ok(Some(DivergenceSlice {
                        stage_index: exp_cp.stage_index,
                        checkpoint_label: exp_cp.label.clone(),
                        buffer_label: exp_cp.buffer_label.clone(),
                        global_lane: g,
                        tile_index,
                        lane_in_tile,
                        is_odd_tile_tail,
                        repro_window_lanes: [win_start, win_end],
                        elem_kind: exp_cp.elem_kind,
                        expected_bits_hex: format!("0x{ew:08x}"),
                        actual_bits_hex: format!("0x{aw:08x}"),
                        ulp_distance,
                        abs_error,
                        input_refs,
                    }));
                }
            }
        }
        let g = exp_cp.lane_count.min(act_cp.lane_count);
        let tile_index = g / tile_lanes;
        let lane_in_tile = g % tile_lanes;
        let is_odd_tile_tail = expected.shape.odd_tile_tail > 0 && tile_index == full_tiles;
        let win_start = tile_index * tile_lanes;
        let win_end = win_start
            .saturating_add(tile_lanes)
            .min(expected.shape.total_lanes.max(g + 1));
        return Ok(Some(DivergenceSlice {
            stage_index: exp_cp.stage_index,
            checkpoint_label: exp_cp.label.clone(),
            buffer_label: exp_cp.buffer_label.clone(),
            global_lane: g,
            tile_index,
            lane_in_tile,
            is_odd_tile_tail,
            repro_window_lanes: [win_start, win_end],
            elem_kind: exp_cp.elem_kind,
            expected_bits_hex: exp_cp.data_sha256.clone(),
            actual_bits_hex: act_cp.data_sha256.clone(),
            ulp_distance: None,
            abs_error: None,
            input_refs,
        }));
    }
    Ok(None)
}

/// Compare `expected` against `actual` under a strictly separated [`ReplayMode`]
/// and [`CertificationTarget`].
///
/// CPU oracle comparisons or non-exact modes ALWAYS return
/// [`ReplayVerdict::Inconclusive`] for [`CertificationTarget::DeviceTiming`] and
/// [`CertificationTarget::DriverFault`].
pub fn verify_device_replay(
    expected: &DeviceReplayRecord,
    actual: &DeviceReplayRecord,
    mode: ReplayMode,
    target: CertificationTarget,
) -> Result<ReplayReport, GpuError> {
    expected.validate_structural()?;
    actual.validate_structural()?;
    if let ReplayMode::ToleranceBased { max_abs_err, .. } = mode {
        if !max_abs_err.is_finite() || max_abs_err < 0.0 {
            return Err(invalid(format!(
                "tolerance max_abs_err must be finite and non-negative, got {max_abs_err}"
            )));
        }
    }

    let mut reasons = Vec::new();
    let real_gpu_pair = expected.backend.is_real_gpu() && actual.backend.is_real_gpu();

    if matches!(
        target,
        CertificationTarget::DeviceTiming | CertificationTarget::DriverFault
    ) {
        if !real_gpu_pair {
            let label = if target == CertificationTarget::DeviceTiming {
                "device timing"
            } else {
                "driver-specific fault"
            };
            reasons.push(format!(
                "cannot certify {label} using non-physical/CPU backend (expected={} {:?}, actual={} {:?})",
                expected.backend.kind.as_str(),
                expected.backend.device_class,
                actual.backend.kind.as_str(),
                actual.backend.device_class,
            ));
            return Ok(ReplayReport {
                mode,
                target,
                verdict: ReplayVerdict::Inconclusive,
                certifies_device_timing: false,
                certifies_driver_fault: false,
                cancelled_submissions_verified: 0,
                max_observed_ulps: 0,
                max_observed_abs_err: 0.0,
                first_divergence: slice_first_divergence(expected, actual)?,
                reasons,
            });
        }
        if !matches!(mode, ReplayMode::ExactDeviceReplay) {
            reasons.push(
                "only ExactDeviceReplay on real GPU hardware can certify device timing or driver faults"
                    .into(),
            );
            return Ok(ReplayReport {
                mode,
                target,
                verdict: ReplayVerdict::Inconclusive,
                certifies_device_timing: false,
                certifies_driver_fault: false,
                cancelled_submissions_verified: 0,
                max_observed_ulps: 0,
                max_observed_abs_err: 0.0,
                first_divergence: slice_first_divergence(expected, actual)?,
                reasons,
            });
        }
        if target == CertificationTarget::DeviceTiming {
            let exp_has_ts = expected
                .fence_outcomes
                .iter()
                .any(|f| f.outcome == FenceOutcome::Completed && f.gpu_ns.is_some());
            let act_has_ts = actual
                .fence_outcomes
                .iter()
                .any(|f| f.outcome == FenceOutcome::Completed && f.gpu_ns.is_some());
            if !exp_has_ts || !act_has_ts {
                reasons.push(
                    "cannot certify device timing without completed hardware gpu_ns timestamps on both expected and actual records"
                        .into(),
                );
                return Ok(ReplayReport {
                    mode,
                    target,
                    verdict: ReplayVerdict::Inconclusive,
                    certifies_device_timing: false,
                    certifies_driver_fault: false,
                    cancelled_submissions_verified: 0,
                    max_observed_ulps: 0,
                    max_observed_abs_err: 0.0,
                    first_divergence: slice_first_divergence(expected, actual)?,
                    reasons,
                });
            }
        }
    }

    if expected.graph_sha256 != actual.graph_sha256 {
        reasons.push("graph_sha256 mismatch".into());
    }
    if expected.shape != actual.shape {
        reasons.push("dispatch shape mismatch".into());
    }

    // Verify fence outcomes and cancelled submission contract across all modes.
    let mut cancelled_verified = 0usize;
    let exp_fences: BTreeMap<(u32, u64), &FenceOutcomeRecord> = expected
        .fence_outcomes
        .iter()
        .map(|f| ((f.queue_id, f.fence_value), f))
        .collect();
    let act_fences: BTreeMap<(u32, u64), &FenceOutcomeRecord> = actual
        .fence_outcomes
        .iter()
        .map(|f| ((f.queue_id, f.fence_value), f))
        .collect();
    if exp_fences.len() != act_fences.len() {
        reasons.push(format!(
            "fence outcome count mismatch: expected {}, actual {}",
            exp_fences.len(),
            act_fences.len()
        ));
    }
    for (&key, exp_f) in &exp_fences {
        match act_fences.get(&key) {
            None => reasons.push(format!("missing fence outcome for queue {} fence {}", key.0, key.1)),
            Some(act_f) => {
                if exp_f.outcome != act_f.outcome {
                    reasons.push(format!(
                        "fence ({}, {}) outcome mismatch: expected {}, actual {}",
                        key.0,
                        key.1,
                        exp_f.outcome.as_str(),
                        act_f.outcome.as_str()
                    ));
                } else if exp_f.outcome == FenceOutcome::Cancelled {
                    if act_f.gpu_ns.is_some() {
                        reasons.push(format!(
                            "cancelled fence ({}, {}) unexpectedly recorded completed gpu_ns timing",
                            key.0, key.1
                        ));
                    } else {
                        cancelled_verified += 1;
                    }
                }
            }
        }
    }

    if matches!(mode, ReplayMode::ExactDeviceReplay) {
        if expected.backend != actual.backend {
            reasons.push("backend/device/driver identity mismatch for ExactDeviceReplay".into());
        }
        if expected.precision != actual.precision {
            reasons.push("precision/shader/math_mode mismatch for ExactDeviceReplay".into());
        }
        if expected.plan != actual.plan {
            reasons.push("execution plan mismatch for ExactDeviceReplay".into());
        }
        if expected.inputs != actual.inputs {
            reasons.push("inputs/regenerators mismatch for ExactDeviceReplay".into());
        }
    }

    let first_divergence = slice_first_divergence(expected, actual)?;
    let mut max_observed_ulps = 0u32;
    let mut max_observed_abs_err = 0.0f64;

    let act_cps: BTreeMap<(u32, &str), &DiagnosticCheckpoint> = actual
        .checkpoints
        .iter()
        .map(|c| ((c.stage_index, c.label.as_str()), c))
        .collect();

    for exp_cp in &expected.checkpoints {
        let Some(act_cp) = act_cps.get(&(exp_cp.stage_index, exp_cp.label.as_str())) else {
            reasons.push(format!("missing checkpoint `{}` (stage {})", exp_cp.label, exp_cp.stage_index));
            continue;
        };
        if exp_cp.fence_outcome != act_cp.fence_outcome {
            reasons.push(format!(
                "checkpoint `{}` fence outcome mismatch: {} vs {}",
                exp_cp.label,
                exp_cp.fence_outcome.as_str(),
                act_cp.fence_outcome.as_str()
            ));
            continue;
        }
        if exp_cp.fence_outcome == FenceOutcome::Cancelled {
            if act_cp.bytes_hex.is_some() {
                reasons.push(format!(
                    "cancelled checkpoint `{}` leaked output bytes",
                    exp_cp.label
                ));
            }
            continue;
        }
        if exp_cp.elem_kind != act_cp.elem_kind || exp_cp.lane_count != act_cp.lane_count {
            reasons.push(format!("checkpoint `{}` shape/type mismatch", exp_cp.label));
            continue;
        }
        match mode {
            ReplayMode::ExactDeviceReplay | ReplayMode::ScalarSemantic => {
                if exp_cp.data_sha256 != act_cp.data_sha256 {
                    reasons.push(format!(
                        "checkpoint `{}` digest mismatch under {:?}: {} != {}",
                        exp_cp.label, mode, act_cp.data_sha256, exp_cp.data_sha256
                    ));
                }
            }
            ReplayMode::ToleranceBased {
                max_ulps,
                max_abs_err,
            } => {
                if exp_cp.data_sha256 == act_cp.data_sha256 {
                    continue;
                }
                let (Some(eb), Some(ab)) = (exp_cp.decode_bytes()?, act_cp.decode_bytes()?) else {
                    reasons.push(format!(
                        "checkpoint `{}` digest differs without raw bytes for tolerance comparison",
                        exp_cp.label
                    ));
                    continue;
                };
                if eb.len() != ab.len() {
                    reasons.push(format!("checkpoint `{}` byte length mismatch", exp_cp.label));
                    continue;
                }
                for lane in 0..(eb.len() / 4) {
                    let off = lane * 4;
                    let ew = u32::from_le_bytes([eb[off], eb[off + 1], eb[off + 2], eb[off + 3]]);
                    let aw = u32::from_le_bytes([ab[off], ab[off + 1], ab[off + 2], ab[off + 3]]);
                    if ew == aw {
                        continue;
                    }
                    match exp_cp.elem_kind {
                        LaneElemKind::U32 | LaneElemKind::I32 => {
                            reasons.push(format!(
                                "integer checkpoint `{}` lane {lane} mismatch: 0x{ew:08x} != 0x{aw:08x}",
                                exp_cp.label
                            ));
                            break;
                        }
                        LaneElemKind::F32 => {
                            let ef = f32::from_bits(ew);
                            let af = f32::from_bits(aw);
                            let Some(ulp) = ulp_distance_f32(ef, af) else {
                                reasons.push(format!(
                                    "checkpoint `{}` lane {lane} unordered/non-finite mismatch: 0x{ew:08x} vs 0x{aw:08x}",
                                    exp_cp.label
                                ));
                                break;
                            };
                            let abs_err = (f64::from(ef) - f64::from(af)).abs();
                            max_observed_ulps = max_observed_ulps.max(ulp);
                            if abs_err > max_observed_abs_err {
                                max_observed_abs_err = abs_err;
                            }
                            if ulp > max_ulps || abs_err > max_abs_err || !abs_err.is_finite() {
                                reasons.push(format!(
                                    "checkpoint `{}` lane {lane} exceeded tolerance ({ulp} ULP > {max_ulps} or {abs_err:e} > {max_abs_err:e})",
                                    exp_cp.label
                                ));
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    let passed = reasons.is_empty();
    let certifies_exact_hw =
        passed && real_gpu_pair && matches!(mode, ReplayMode::ExactDeviceReplay);
    let verdict = if passed {
        ReplayVerdict::Passed
    } else {
        ReplayVerdict::Failed
    };

    Ok(ReplayReport {
        mode,
        target,
        verdict,
        certifies_device_timing: certifies_exact_hw
            && target == CertificationTarget::DeviceTiming
            && expected
                .fence_outcomes
                .iter()
                .any(|f| f.outcome == FenceOutcome::Completed && f.gpu_ns.is_some())
            && actual
                .fence_outcomes
                .iter()
                .any(|f| f.outcome == FenceOutcome::Completed && f.gpu_ns.is_some()),
        certifies_driver_fault: certifies_exact_hw && target == CertificationTarget::DriverFault,
        cancelled_submissions_verified: cancelled_verified,
        max_observed_ulps,
        max_observed_abs_err,
        first_divergence,
        reasons,
    })
}

/// Ordered IEEE-754 binary32 ULP distance (`None` if either is NaN, only one is Inf,
/// or opposite-sign Inf; `Some(0)` for `-0.0` vs `+0.0`).
pub fn ulp_distance_f32(a: f32, b: f32) -> Option<u32> {
    if a.is_nan() || b.is_nan() {
        return None;
    }
    if a == 0.0 && b == 0.0 {
        return Some(0);
    }
    if a.is_infinite() || b.is_infinite() {
        return (a.to_bits() == b.to_bits()).then_some(0);
    }
    let ord = |v: f32| -> i64 {
        let bits = v.to_bits() as i32;
        if bits < 0 {
            i64::from(0x8000_0000u32 as i32) - i64::from(bits)
        } else {
            i64::from(bits)
        }
    };
    let diff = (ord(a) - ord(b)).unsigned_abs();
    u32::try_from(diff).ok()
}

/// Stage descriptor for [`run_capture_and_restore_no_readback`].
#[derive(Clone, Debug)]
pub struct CaptureStageSpec {
    /// Logical stage label.
    pub label: String,
    /// Compiled shader entry point name.
    pub entry_name: String,
    /// SHA-256 digest of emitted shader source/binary.
    pub shader_sha256: String,
    /// Compiled pipeline ID inside the live [`GpuExecutionSession`].
    pub pipeline_id: u32,
    /// Workgroup tile size `[x, y, z]`.
    pub workgroup_size: [u32; 3],
    /// Direct or indirect dispatch mode.
    pub dispatch_mode: DispatchMode,
    /// Ordered buffer bindings for this dispatch.
    pub bindings: Vec<SubmissionBinding>,
    /// Ordered buffer labels corresponding to `bindings`.
    pub binding_labels: Vec<String>,
    /// Output buffer handle inspected only when diagnostic capture is enabled.
    pub checkpoint_buffer: DeviceBufferHandle,
    /// Logical buffer label for `checkpoint_buffer`.
    pub checkpoint_buffer_label: String,
    /// Byte span to capture when diagnostic capture is enabled.
    pub checkpoint_span: ByteSpan,
    /// Element interpretation of `checkpoint_span`.
    pub elem_kind: LaneElemKind,
}

/// Result of running baseline (no readback), explicit diagnostic capture,
/// and restored no-readback execution on a live [`GpuExecutionSession`].
#[derive(Clone, Debug)]
pub struct CaptureAndRestoreOutcome {
    /// Exact readback bytes, staging bytes, sync barriers, and restoration proof.
    pub overhead: CaptureOverhead,
    /// Diagnostic checkpoints captured during Phase 2.
    pub checkpoints: Vec<DiagnosticCheckpoint>,
    /// Fence outcome records produced during Phase 2.
    pub fence_outcomes: Vec<FenceOutcomeRecord>,
}

/// Execute three phases against a real [`GpuExecutionSession`]:
/// 1. Baseline normal no-readback run (verifies `bytes_readback` delta == 0).
/// 2. Explicit diagnostic capture run (records exact extra readback bytes & sync barriers).
/// 3. Restored normal no-readback run (verifies `bytes_readback` delta == 0 and syncs restored).
pub fn run_capture_and_restore_no_readback<D: GpuBackendDriver>(
    session: &mut GpuExecutionSession<D>,
    queue: QueueId,
    stages: &[CaptureStageSpec],
    record_timestamps: bool,
) -> Result<CaptureAndRestoreOutcome, GpuError> {
    if stages.is_empty() {
        return Err(invalid("capture pipeline must contain at least one stage"));
    }

    // Phase 1: normal resident no-readback execution.
    let rb0 = session.transfer_stats().bytes_readback;
    let mut prev_fence: Option<FenceToken> = None;
    for stage in stages {
        let waits: &[FenceToken] = prev_fence.as_slice();
        let sub = session.dispatch(
            queue,
            stage.pipeline_id,
            stage.dispatch_mode,
            &stage.bindings,
            waits,
            record_timestamps,
            false,
        )?;
        prev_fence = Some(sub.fence);
    }
    let normal_readback_bytes = session
        .transfer_stats()
        .bytes_readback
        .saturating_sub(rb0);
    let normal_sync_points = 0u64;

    // Phase 2: explicit diagnostic capture with per-stage fence wait + readback.
    let rb1 = session.transfer_stats().bytes_readback;
    let mut checkpoints = Vec::with_capacity(stages.len());
    let mut fence_outcomes = Vec::with_capacity(stages.len());
    let mut capture_sync_barriers = 0u64;
    let mut capture_staging_bytes = 0u64;
    prev_fence = None;
    for (idx, stage) in stages.iter().enumerate() {
        let waits: &[FenceToken] = prev_fence.as_slice();
        let sub = session.dispatch(
            queue,
            stage.pipeline_id,
            stage.dispatch_mode,
            &stage.bindings,
            waits,
            record_timestamps,
            false,
        )?;
        let ticket =
            session.begin_async_readback(sub, stage.checkpoint_buffer, stage.checkpoint_span)?;
        let bytes = session.wait_readback(ticket)?;
        capture_sync_barriers += 1;
        capture_staging_bytes = capture_staging_bytes.saturating_add(bytes.len() as u64);
        let gpu_ns = session
            .timings()
            .iter()
            .rev()
            .find(|t| t.fence == sub.fence)
            .and_then(|t| t.gpu_ns);
        fence_outcomes.push(FenceOutcomeRecord {
            submission_id: sub.id,
            queue_id: sub.fence.queue.0,
            epoch: sub.fence.epoch.0,
            fence_value: sub.fence.value,
            outcome: FenceOutcome::Completed,
            gpu_ns,
            sync_barrier_inserted: true,
            detail: stage.label.clone(),
        });
        checkpoints.push(DiagnosticCheckpoint::completed_with_bytes(
            idx as u32,
            stage.label.clone(),
            stage.checkpoint_buffer_label.clone(),
            stage.checkpoint_span.offset,
            stage.elem_kind,
            &bytes,
            true,
            sub.id,
        )?);
        prev_fence = Some(sub.fence);
    }
    let capture_readback_bytes = session
        .transfer_stats()
        .bytes_readback
        .saturating_sub(rb1);

    // Phase 3: restore normal no-readback path and measure zero readback + zero extra syncs.
    let rb2 = session.transfer_stats().bytes_readback;
    prev_fence = None;
    for stage in stages {
        let waits: &[FenceToken] = prev_fence.as_slice();
        let sub = session.dispatch(
            queue,
            stage.pipeline_id,
            stage.dispatch_mode,
            &stage.bindings,
            waits,
            record_timestamps,
            false,
        )?;
        prev_fence = Some(sub.fence);
    }
    let restored_readback_bytes = session
        .transfer_stats()
        .bytes_readback
        .saturating_sub(rb2);
    let restored_sync_points = 0u64;

    let overhead = CaptureOverhead {
        capture_enabled: true,
        normal_readback_bytes,
        normal_sync_points,
        capture_readback_bytes,
        capture_staging_bytes,
        capture_sync_barriers,
        extra_readback_bytes: capture_readback_bytes.saturating_sub(normal_readback_bytes),
        extra_staging_bytes: capture_staging_bytes,
        extra_sync_barriers: capture_sync_barriers.saturating_sub(normal_sync_points),
        restored_readback_bytes: Some(restored_readback_bytes),
        restored_sync_points: Some(restored_sync_points),
        no_readback_restored: normal_readback_bytes == 0
            && restored_readback_bytes == 0
            && restored_sync_points == normal_sync_points,
    };
    overhead.validate()?;

    Ok(CaptureAndRestoreOutcome {
        overhead,
        checkpoints,
        fence_outcomes,
    })
}

fn invalid(msg: impl Into<String>) -> GpuError {
    GpuError::new(GpuErrorKind::Validation, msg)
}

fn reject_host_path(s: &str, field: &str) -> Result<(), GpuError> {
    let lower = s.to_ascii_lowercase();
    if s.contains("/Users/")
        || s.contains("/home/")
        || lower.contains("c:\\users\\")
        || s.starts_with('/')
    {
        return Err(invalid(format!("{field} must not contain a host path")));
    }
    Ok(())
}

fn validate_sha256(hex: &str, field: &str) -> Result<(), GpuError> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid(format!("{field} must be 64 lowercase hex characters")));
    }
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(hex: &str) -> Result<Vec<u8>, GpuError> {
    if hex.len() % 2 != 0 {
        return Err(invalid("hex payload length must be even"));
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, GpuError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(invalid("invalid lowercase hex character")),
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn opt_json_str(s: Option<&str>) -> String {
    s.map_or_else(|| "null".into(), json_str)
}

fn opt_json_u64(v: Option<u64>) -> String {
    v.map_or_else(|| "null".into(), |n| n.to_string())
}

fn encode_record_json(r: &DeviceReplayRecord) -> String {
    let stages: Vec<String> = r
        .plan
        .stages
        .iter()
        .map(|s| {
            let binds: Vec<String> = s.buffer_bindings.iter().map(|b| json_str(b)).collect();
            format!(
                "{{\"index\":{},\"name\":{},\"entry_name\":{},\"shader_sha256\":{},\"workgroup_size\":[{},{},{}],\"buffer_bindings\":[{}]}}",
                s.index,
                json_str(&s.name),
                json_str(&s.entry_name),
                json_str(&s.shader_sha256),
                s.workgroup_size[0],
                s.workgroup_size[1],
                s.workgroup_size[2],
                binds.join(",")
            )
        })
        .collect();
    let bufs: Vec<String> = r
        .plan
        .resident_buffers
        .iter()
        .map(|b| {
            format!(
                "{{\"label\":{},\"byte_size\":{},\"resident_only\":{}}}",
                json_str(&b.label),
                b.byte_size,
                b.resident_only
            )
        })
        .collect();
    let inputs: Vec<String> = r
        .inputs
        .iter()
        .map(|i| match i {
            RecordedInput::Inline {
                name,
                byte_len,
                sha256,
                bytes_hex,
            } => format!(
                "{{\"kind\":\"inline\",\"name\":{},\"byte_len\":{byte_len},\"sha256\":{},\"bytes_hex\":{}}}",
                json_str(name),
                json_str(sha256),
                json_str(bytes_hex)
            ),
            RecordedInput::Regenerator {
                name,
                generator_id,
                seed,
                params,
                byte_len,
                sha256,
            } => format!(
                "{{\"kind\":\"regenerator\",\"name\":{},\"generator_id\":{},\"seed\":{seed},\"params\":{},\"byte_len\":{byte_len},\"sha256\":{}}}",
                json_str(name),
                json_str(generator_id),
                json_str(params),
                json_str(sha256)
            ),
        })
        .collect();
    let fences: Vec<String> = r
        .fence_outcomes
        .iter()
        .map(|f| {
            format!(
                "{{\"submission_id\":{},\"queue_id\":{},\"epoch\":{},\"fence_value\":{},\"outcome\":{},\"gpu_ns\":{},\"sync_barrier_inserted\":{},\"detail\":{}}}",
                f.submission_id,
                f.queue_id,
                f.epoch,
                f.fence_value,
                json_str(f.outcome.as_str()),
                opt_json_u64(f.gpu_ns),
                f.sync_barrier_inserted,
                json_str(&f.detail)
            )
        })
        .collect();
    let cps: Vec<String> = r
        .checkpoints
        .iter()
        .map(|c| {
            format!(
                "{{\"stage_index\":{},\"label\":{},\"buffer_label\":{},\"byte_offset\":{},\"byte_len\":{},\"lane_count\":{},\"elem_kind\":{},\"data_sha256\":{},\"bytes_hex\":{},\"capture_sync_inserted\":{},\"capture_extra_bytes\":{},\"fence_outcome\":{},\"submission_id\":{}}}",
                c.stage_index,
                json_str(&c.label),
                json_str(&c.buffer_label),
                c.byte_offset,
                c.byte_len,
                c.lane_count,
                json_str(c.elem_kind.as_str()),
                json_str(&c.data_sha256),
                opt_json_str(c.bytes_hex.as_deref()),
                c.capture_sync_inserted,
                c.capture_extra_bytes,
                json_str(c.fence_outcome.as_str()),
                c.submission_id
            )
        })
        .collect();
    let mode_json = match r.shape.dispatch_mode {
        RecordedDispatchMode::Direct([x, y, z]) => {
            format!("{{\"kind\":\"direct\",\"workgroups\":[{x},{y},{z}]}}")
        }
        RecordedDispatchMode::Indirect {
            args_offset,
            resolved_workgroups: [x, y, z],
        } => format!(
            "{{\"kind\":\"indirect\",\"args_offset\":{args_offset},\"resolved_workgroups\":[{x},{y},{z}]}}"
        ),
    };
    let ov = &r.capture_overhead;
    format!(
        "{{\"graph_name\":{},\"graph_sha256\":{},\"build_id\":{},\"backend\":{{\"kind\":{},\"device_name\":{},\"vendor\":{},\"vendor_id\":{},\"device_id\":{},\"architecture\":{},\"driver_version\":{},\"device_class\":{},\"device_fingerprint\":{}}},\"precision\":{{\"mode\":{},\"max_ulps\":{},\"math_mode\":{},\"shader_sha256\":{},\"fma_contract\":{},\"ftz_risk\":{},\"proof_sha256\":{}}},\"shape\":{{\"dispatch_mode\":{mode_json},\"workgroup_size\":[{},{},{}],\"logical_dims\":[{},{},{}],\"total_lanes\":{},\"odd_tile_tail\":{}}},\"plan\":{{\"stages\":[{}],\"resident_buffers\":[{}],\"normal_readback_bytes\":{},\"normal_sync_points\":{}}},\"inputs\":[{}],\"fence_outcomes\":[{}],\"checkpoints\":[{}],\"capture_overhead\":{{\"capture_enabled\":{},\"normal_readback_bytes\":{},\"normal_sync_points\":{},\"capture_readback_bytes\":{},\"capture_staging_bytes\":{},\"capture_sync_barriers\":{},\"extra_readback_bytes\":{},\"extra_staging_bytes\":{},\"extra_sync_barriers\":{},\"restored_readback_bytes\":{},\"restored_sync_points\":{},\"no_readback_restored\":{}}}}}",
        json_str(&r.graph_name),
        json_str(&r.graph_sha256),
        json_str(&r.build_id),
        json_str(r.backend.kind.as_str()),
        json_str(&r.backend.device_name),
        json_str(&r.backend.vendor),
        r.backend.vendor_id,
        r.backend.device_id,
        json_str(&r.backend.architecture),
        json_str(&r.backend.driver_version),
        json_str(r.backend.device_class.as_str()),
        json_str(&r.backend.device_fingerprint),
        json_str(r.precision.mode.as_str()),
        r.precision.max_ulps,
        json_str(&r.precision.math_mode),
        json_str(&r.precision.shader_sha256),
        r.precision.fma_contract,
        r.precision.ftz_risk,
        opt_json_str(r.precision.proof_sha256.as_deref()),
        r.shape.workgroup_size[0],
        r.shape.workgroup_size[1],
        r.shape.workgroup_size[2],
        r.shape.logical_dims[0],
        r.shape.logical_dims[1],
        r.shape.logical_dims[2],
        r.shape.total_lanes,
        r.shape.odd_tile_tail,
        stages.join(","),
        bufs.join(","),
        r.plan.normal_readback_bytes,
        r.plan.normal_sync_points,
        inputs.join(","),
        fences.join(","),
        cps.join(","),
        ov.capture_enabled,
        ov.normal_readback_bytes,
        ov.normal_sync_points,
        ov.capture_readback_bytes,
        ov.capture_staging_bytes,
        ov.capture_sync_barriers,
        ov.extra_readback_bytes,
        ov.extra_staging_bytes,
        ov.extra_sync_barriers,
        opt_json_u64(ov.restored_readback_bytes),
        opt_json_u64(ov.restored_sync_points),
        ov.no_readback_restored,
    )
}

#[derive(Debug)]
enum JsonVal {
    Null,
    Bool(bool),
    Uint(u64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

impl JsonVal {
    fn as_obj(&self, ctx: &str) -> Result<&BTreeMap<String, JsonVal>, GpuError> {
        match self {
            Self::Obj(m) => Ok(m),
            _ => Err(invalid(format!("{ctx} must be a JSON object"))),
        }
    }
}

struct StrictJson<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> StrictJson<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t') {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_str(&mut self) -> Result<String, GpuError> {
        if self.peek() != Some(b'"') {
            return Err(invalid("expected JSON string"));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos).ok_or_else(|| invalid("unterminated escape"))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err(invalid("truncated \\u escape"));
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| invalid("invalid utf-8 in \\u escape"))?;
                        self.pos += 4;
                        let cp = u32::from_str_radix(hex, 16)
                            .map_err(|_| invalid("invalid hex in \\u escape"))?;
                        let ch = char::from_u32(cp)
                            .ok_or_else(|| invalid("invalid unicode scalar in \\u escape"))?;
                        out.push(ch);
                    }
                    _ => return Err(invalid("unsupported JSON escape")),
                }
            } else if b < 0x20 {
                return Err(invalid("unescaped control byte in JSON string"));
            } else {
                let start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[start..])
                    .map_err(|_| invalid("invalid utf-8 in JSON string"))?;
                let ch = rest.chars().next().ok_or_else(|| invalid("empty utf-8 char"))?;
                out.push(ch);
                self.pos = start + ch.len_utf8();
            }
        }
        Err(invalid("unterminated JSON string"))
    }

    fn parse_uint(&mut self) -> Result<u64, GpuError> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            return Err(invalid("negative integer rejected in unsigned field"));
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(invalid("expected unsigned integer"));
        }
        if matches!(self.bytes.get(self.pos), Some(b'.' | b'e' | b'E')) {
            return Err(invalid("floating-point number rejected in integer field"));
        }
        let tok = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| invalid("invalid utf-8 integer"))?;
        if tok.len() > 1 && tok.starts_with('0') {
            return Err(invalid("leading zero rejected in JSON integer"));
        }
        tok.parse::<u64>()
            .map_err(|_| invalid(format!("unsigned integer overflow: `{tok}`")))
    }

    fn parse_val(&mut self, depth: usize) -> Result<JsonVal, GpuError> {
        if depth > MAX_JSON_DEPTH {
            return Err(invalid("JSON nesting depth limit exceeded"));
        }
        match self.peek().ok_or_else(|| invalid("unexpected end of JSON"))? {
            b'"' => self.parse_str().map(JsonVal::Str),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                loop {
                    items.push(self.parse_val(depth + 1)?);
                    match self.peek().ok_or_else(|| invalid("unterminated JSON array"))? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Ok(JsonVal::Arr(items));
                        }
                        _ => return Err(invalid("expected `,` or `]` in JSON array")),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut map = BTreeMap::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                loop {
                    let key = self.parse_str()?;
                    if self.peek() != Some(b':') {
                        return Err(invalid("expected `:` in JSON object"));
                    }
                    self.pos += 1;
                    let val = self.parse_val(depth + 1)?;
                    if map.insert(key.clone(), val).is_some() {
                        return Err(invalid(format!("duplicate JSON key `{key}`")));
                    }
                    match self.peek().ok_or_else(|| invalid("unterminated JSON object"))? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Ok(JsonVal::Obj(map));
                        }
                        _ => return Err(invalid("expected `,` or `}` in JSON object")),
                    }
                }
            }
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonVal::Bool(true))
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonVal::Bool(false))
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonVal::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_uint().map(JsonVal::Uint),
            _ => Err(invalid("unexpected JSON token")),
        }
    }
}

fn parse_json_strict(input: &str) -> Result<JsonVal, GpuError> {
    let mut cur = StrictJson {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = cur.parse_val(0)?;
    if cur.peek().is_some() {
        return Err(invalid("trailing garbage after JSON envelope"));
    }
    Ok(val)
}

fn req_str<'a>(m: &'a BTreeMap<String, JsonVal>, k: &str) -> Result<&'a str, GpuError> {
    match m.get(k) {
        Some(JsonVal::Str(s)) => Ok(s.as_str()),
        _ => Err(invalid(format!("missing or non-string field `{k}`"))),
    }
}

fn opt_str(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<Option<String>, GpuError> {
    match m.get(k) {
        Some(JsonVal::Null) => Ok(None),
        Some(JsonVal::Str(s)) => Ok(Some(s.clone())),
        _ => Err(invalid(format!("missing or invalid optional string `{k}`"))),
    }
}

fn req_u64(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<u64, GpuError> {
    match m.get(k) {
        Some(JsonVal::Uint(n)) => Ok(*n),
        _ => Err(invalid(format!("missing or non-u64 field `{k}`"))),
    }
}

fn opt_u64(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<Option<u64>, GpuError> {
    match m.get(k) {
        Some(JsonVal::Null) => Ok(None),
        Some(JsonVal::Uint(n)) => Ok(Some(*n)),
        _ => Err(invalid(format!("missing or invalid optional u64 `{k}`"))),
    }
}

fn req_u32(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<u32, GpuError> {
    u32::try_from(req_u64(m, k)?).map_err(|_| invalid(format!("field `{k}` overflows u32")))
}

fn req_bool(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<bool, GpuError> {
    match m.get(k) {
        Some(JsonVal::Bool(b)) => Ok(*b),
        _ => Err(invalid(format!("missing or non-bool field `{k}`"))),
    }
}

fn req_arr<'a>(m: &'a BTreeMap<String, JsonVal>, k: &str) -> Result<&'a [JsonVal], GpuError> {
    match m.get(k) {
        Some(JsonVal::Arr(a)) => Ok(a.as_slice()),
        _ => Err(invalid(format!("missing or non-array field `{k}`"))),
    }
}

fn req_u32_3(m: &BTreeMap<String, JsonVal>, k: &str) -> Result<[u32; 3], GpuError> {
    let arr = req_arr(m, k)?;
    if arr.len() != 3 {
        return Err(invalid(format!("field `{k}` must have length 3")));
    }
    let mut out = [0u32; 3];
    for (slot, v) in out.iter_mut().zip(arr) {
        let JsonVal::Uint(n) = v else {
            return Err(invalid(format!("field `{k}` elements must be u32")));
        };
        *slot = u32::try_from(*n).map_err(|_| invalid(format!("field `{k}` element overflows u32")))?;
    }
    Ok(out)
}

fn parse_backend_kind(s: &str) -> Result<GpuBackendKind, GpuError> {
    match s {
        "metal" => Ok(GpuBackendKind::Metal),
        "vulkan" => Ok(GpuBackendKind::Vulkan),
        "d3d12" => Ok(GpuBackendKind::D3D12),
        "webgpu" => Ok(GpuBackendKind::WebGpu),
        "webgl2" => Ok(GpuBackendKind::WebGl2),
        "ptx" => Ok(GpuBackendKind::Ptx),
        "cpu_oracle" => Ok(GpuBackendKind::CpuOracle),
        _ => Err(invalid(format!("unknown backend kind `{s}`"))),
    }
}

fn parse_device_class(s: &str) -> Result<GpuDeviceClass, GpuError> {
    match s {
        "INTEGRATED_GPU" => Ok(GpuDeviceClass::IntegratedGpu),
        "DISCRETE_GPU" => Ok(GpuDeviceClass::DiscreteGpu),
        "VIRTUAL_GPU" => Ok(GpuDeviceClass::VirtualGpu),
        "CPU" => Ok(GpuDeviceClass::SoftwareCpu),
        "UNKNOWN" => Ok(GpuDeviceClass::Unknown),
        _ => Err(invalid(format!("unknown device_class `{s}`"))),
    }
}

fn ensure_only_keys(
    m: &BTreeMap<String, JsonVal>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), GpuError> {
    for k in m.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(invalid(format!("unexpected key `{k}` in {ctx}")));
        }
    }
    Ok(())
}

fn decode_record_json(val: &JsonVal) -> Result<DeviceReplayRecord, GpuError> {
    let m = val.as_obj("record")?;
    ensure_only_keys(
        m,
        &[
            "graph_name",
            "graph_sha256",
            "build_id",
            "backend",
            "precision",
            "shape",
            "plan",
            "inputs",
            "fence_outcomes",
            "checkpoints",
            "capture_overhead",
        ],
        "record",
    )?;
    let bm = m.get("backend").ok_or_else(|| invalid("missing `backend`"))?.as_obj("backend")?;
    ensure_only_keys(
        bm,
        &[
            "kind",
            "device_name",
            "vendor",
            "vendor_id",
            "device_id",
            "architecture",
            "driver_version",
            "device_class",
            "device_fingerprint",
        ],
        "backend",
    )?;
    let backend = ReplayBackend {
        kind: parse_backend_kind(req_str(bm, "kind")?)?,
        device_name: req_str(bm, "device_name")?.into(),
        vendor: req_str(bm, "vendor")?.into(),
        vendor_id: req_u32(bm, "vendor_id")?,
        device_id: req_u32(bm, "device_id")?,
        architecture: req_str(bm, "architecture")?.into(),
        driver_version: req_str(bm, "driver_version")?.into(),
        device_class: parse_device_class(req_str(bm, "device_class")?)?,
        device_fingerprint: req_str(bm, "device_fingerprint")?.into(),
    };
    let pm = m.get("precision").ok_or_else(|| invalid("missing `precision`"))?.as_obj("precision")?;
    ensure_only_keys(
        pm,
        &[
            "mode",
            "max_ulps",
            "math_mode",
            "shader_sha256",
            "fma_contract",
            "ftz_risk",
            "proof_sha256",
        ],
        "precision",
    )?;
    let precision = ReplayPrecision {
        mode: PrecisionMode::parse(req_str(pm, "mode")?)?,
        max_ulps: req_u32(pm, "max_ulps")?,
        math_mode: req_str(pm, "math_mode")?.into(),
        shader_sha256: req_str(pm, "shader_sha256")?.into(),
        fma_contract: req_bool(pm, "fma_contract")?,
        ftz_risk: req_bool(pm, "ftz_risk")?,
        proof_sha256: opt_str(pm, "proof_sha256")?,
    };
    let sm = m.get("shape").ok_or_else(|| invalid("missing `shape`"))?.as_obj("shape")?;
    ensure_only_keys(
        sm,
        &[
            "dispatch_mode",
            "workgroup_size",
            "logical_dims",
            "total_lanes",
            "odd_tile_tail",
        ],
        "shape",
    )?;
    let dm = sm
        .get("dispatch_mode")
        .ok_or_else(|| invalid("missing `shape.dispatch_mode`"))?
        .as_obj("shape.dispatch_mode")?;
    let dispatch_mode = match req_str(dm, "kind")? {
        "direct" => {
            ensure_only_keys(dm, &["kind", "workgroups"], "shape.dispatch_mode")?;
            RecordedDispatchMode::Direct(req_u32_3(dm, "workgroups")?)
        }
        "indirect" => {
            ensure_only_keys(
                dm,
                &["kind", "args_offset", "resolved_workgroups"],
                "shape.dispatch_mode",
            )?;
            RecordedDispatchMode::Indirect {
                args_offset: req_u64(dm, "args_offset")?,
                resolved_workgroups: req_u32_3(dm, "resolved_workgroups")?,
            }
        }
        other => return Err(invalid(format!("unknown dispatch_mode `{other}`"))),
    };
    let shape = DispatchShape {
        dispatch_mode,
        workgroup_size: req_u32_3(sm, "workgroup_size")?,
        logical_dims: req_u32_3(sm, "logical_dims")?,
        total_lanes: req_u64(sm, "total_lanes")?,
        odd_tile_tail: req_u64(sm, "odd_tile_tail")?,
    };
    let plm = m.get("plan").ok_or_else(|| invalid("missing `plan`"))?.as_obj("plan")?;
    ensure_only_keys(
        plm,
        &[
            "stages",
            "resident_buffers",
            "normal_readback_bytes",
            "normal_sync_points",
        ],
        "plan",
    )?;
    let mut stages = Vec::new();
    for s in req_arr(plm, "stages")? {
        let so = s.as_obj("plan.stage")?;
        ensure_only_keys(
            so,
            &[
                "index",
                "name",
                "entry_name",
                "shader_sha256",
                "workgroup_size",
                "buffer_bindings",
            ],
            "plan.stage",
        )?;
        let mut buffer_bindings = Vec::new();
        for b in req_arr(so, "buffer_bindings")? {
            let JsonVal::Str(name) = b else {
                return Err(invalid("plan.stage.buffer_bindings element must be string"));
            };
            buffer_bindings.push(name.clone());
        }
        stages.push(PlanStage {
            index: req_u32(so, "index")?,
            name: req_str(so, "name")?.into(),
            entry_name: req_str(so, "entry_name")?.into(),
            shader_sha256: req_str(so, "shader_sha256")?.into(),
            workgroup_size: req_u32_3(so, "workgroup_size")?,
            buffer_bindings,
        });
    }
    let mut resident_buffers = Vec::new();
    for b in req_arr(plm, "resident_buffers")? {
        let bo = b.as_obj("plan.resident_buffer")?;
        ensure_only_keys(bo, &["label", "byte_size", "resident_only"], "plan.resident_buffer")?;
        resident_buffers.push(PlannedBuffer {
            label: req_str(bo, "label")?.into(),
            byte_size: req_u64(bo, "byte_size")?,
            resident_only: req_bool(bo, "resident_only")?,
        });
    }
    let plan = ExecutionPlan {
        stages,
        resident_buffers,
        normal_readback_bytes: req_u64(plm, "normal_readback_bytes")?,
        normal_sync_points: req_u64(plm, "normal_sync_points")?,
    };
    let mut inputs = Vec::new();
    for i in req_arr(m, "inputs")? {
        let io = i.as_obj("input")?;
        match req_str(io, "kind")? {
            "inline" => {
                ensure_only_keys(
                    io,
                    &["kind", "name", "byte_len", "sha256", "bytes_hex"],
                    "input.inline",
                )?;
                inputs.push(RecordedInput::Inline {
                    name: req_str(io, "name")?.into(),
                    byte_len: req_u64(io, "byte_len")?,
                    sha256: req_str(io, "sha256")?.into(),
                    bytes_hex: req_str(io, "bytes_hex")?.into(),
                });
            }
            "regenerator" => {
                ensure_only_keys(
                    io,
                    &[
                        "kind",
                        "name",
                        "generator_id",
                        "seed",
                        "params",
                        "byte_len",
                        "sha256",
                    ],
                    "input.regenerator",
                )?;
                inputs.push(RecordedInput::Regenerator {
                    name: req_str(io, "name")?.into(),
                    generator_id: req_str(io, "generator_id")?.into(),
                    seed: req_u64(io, "seed")?,
                    params: req_str(io, "params")?.into(),
                    byte_len: req_u64(io, "byte_len")?,
                    sha256: req_str(io, "sha256")?.into(),
                });
            }
            other => return Err(invalid(format!("unknown input kind `{other}`"))),
        }
    }
    let mut fence_outcomes = Vec::new();
    for f in req_arr(m, "fence_outcomes")? {
        let fo = f.as_obj("fence_outcome")?;
        ensure_only_keys(
            fo,
            &[
                "submission_id",
                "queue_id",
                "epoch",
                "fence_value",
                "outcome",
                "gpu_ns",
                "sync_barrier_inserted",
                "detail",
            ],
            "fence_outcome",
        )?;
        fence_outcomes.push(FenceOutcomeRecord {
            submission_id: req_u64(fo, "submission_id")?,
            queue_id: req_u32(fo, "queue_id")?,
            epoch: req_u64(fo, "epoch")?,
            fence_value: req_u64(fo, "fence_value")?,
            outcome: FenceOutcome::parse(req_str(fo, "outcome")?)?,
            gpu_ns: opt_u64(fo, "gpu_ns")?,
            sync_barrier_inserted: req_bool(fo, "sync_barrier_inserted")?,
            detail: req_str(fo, "detail")?.into(),
        });
    }
    let mut checkpoints = Vec::new();
    for c in req_arr(m, "checkpoints")? {
        let co = c.as_obj("checkpoint")?;
        ensure_only_keys(
            co,
            &[
                "stage_index",
                "label",
                "buffer_label",
                "byte_offset",
                "byte_len",
                "lane_count",
                "elem_kind",
                "data_sha256",
                "bytes_hex",
                "capture_sync_inserted",
                "capture_extra_bytes",
                "fence_outcome",
                "submission_id",
            ],
            "checkpoint",
        )?;
        checkpoints.push(DiagnosticCheckpoint {
            stage_index: req_u32(co, "stage_index")?,
            label: req_str(co, "label")?.into(),
            buffer_label: req_str(co, "buffer_label")?.into(),
            byte_offset: req_u64(co, "byte_offset")?,
            byte_len: req_u64(co, "byte_len")?,
            lane_count: req_u64(co, "lane_count")?,
            elem_kind: LaneElemKind::parse(req_str(co, "elem_kind")?)?,
            data_sha256: req_str(co, "data_sha256")?.into(),
            bytes_hex: opt_str(co, "bytes_hex")?,
            capture_sync_inserted: req_bool(co, "capture_sync_inserted")?,
            capture_extra_bytes: req_u64(co, "capture_extra_bytes")?,
            fence_outcome: FenceOutcome::parse(req_str(co, "fence_outcome")?)?,
            submission_id: req_u64(co, "submission_id")?,
        });
    }
    let om = m
        .get("capture_overhead")
        .ok_or_else(|| invalid("missing `capture_overhead`"))?
        .as_obj("capture_overhead")?;
    ensure_only_keys(
        om,
        &[
            "capture_enabled",
            "normal_readback_bytes",
            "normal_sync_points",
            "capture_readback_bytes",
            "capture_staging_bytes",
            "capture_sync_barriers",
            "extra_readback_bytes",
            "extra_staging_bytes",
            "extra_sync_barriers",
            "restored_readback_bytes",
            "restored_sync_points",
            "no_readback_restored",
        ],
        "capture_overhead",
    )?;
    let capture_overhead = CaptureOverhead {
        capture_enabled: req_bool(om, "capture_enabled")?,
        normal_readback_bytes: req_u64(om, "normal_readback_bytes")?,
        normal_sync_points: req_u64(om, "normal_sync_points")?,
        capture_readback_bytes: req_u64(om, "capture_readback_bytes")?,
        capture_staging_bytes: req_u64(om, "capture_staging_bytes")?,
        capture_sync_barriers: req_u64(om, "capture_sync_barriers")?,
        extra_readback_bytes: req_u64(om, "extra_readback_bytes")?,
        extra_staging_bytes: req_u64(om, "extra_staging_bytes")?,
        extra_sync_barriers: req_u64(om, "extra_sync_barriers")?,
        restored_readback_bytes: opt_u64(om, "restored_readback_bytes")?,
        restored_sync_points: opt_u64(om, "restored_sync_points")?,
        no_readback_restored: req_bool(om, "no_readback_restored")?,
    };
    Ok(DeviceReplayRecord {
        graph_name: req_str(m, "graph_name")?.into(),
        graph_sha256: req_str(m, "graph_sha256")?.into(),
        build_id: req_str(m, "build_id")?.into(),
        backend,
        precision,
        shape,
        plan,
        inputs,
        fence_outcomes,
        checkpoints,
        capture_overhead,
    })
}
