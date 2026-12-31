//! Exactness modes, per-operation strategies, chip proof certificates, and replay metadata.

use std::fmt;

use crate::capabilities::{GpuBackendKind, GpuDeviceInfo};
use crate::hash::sha256_hex;

/// Numeric precision contract carried by values, functions, and compilation options.
///
/// Forms a strict partial order (lattice): `Exact` (`0` ULP) <= `WithinUlps(1)` <= `WithinUlps(2)` <= ...
/// An `Exact` value may flow anywhere; an inexact value cannot flow into an `Exact` sink
/// or a tighter `@within(m)` tolerance where `m < k`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FloatPrecision {
    /// Bit-exact correctly rounded IEEE-754 binary32 (0 ULP, RN-even, subnormals preserved).
    #[default]
    Exact,
    /// Explicitly relaxed tolerance of up to `ulps` units in the last place (`>= 1`).
    WithinUlps(u32),
}

impl FloatPrecision {
    /// Maximum allowed ULP error (`0` for `Exact`).
    pub const fn max_ulps(self) -> u32 {
        match self {
            Self::Exact => 0,
            Self::WithinUlps(k) => k,
        }
    }

    /// Construct canonical precision from a raw ULP count (`0` normalizes to `Exact`).
    pub const fn from_ulps(ulps: u32) -> Self {
        if ulps == 0 {
            Self::Exact
        } else {
            Self::WithinUlps(ulps)
        }
    }

    /// True iff a value with precision `self` can safely flow into a sink expecting `required`.
    pub const fn can_flow_into(self, required: Self) -> bool {
        self.max_ulps() <= required.max_ulps()
    }

    /// Lattice join combining tolerances from multiple operands.
    pub const fn join(self, other: Self) -> Self {
        let a = self.max_ulps();
        let b = other.max_ulps();
        Self::from_ulps(if a >= b { a } else { b })
    }

    /// Parse `@within(ulps)` argument syntax into canonical [`FloatPrecision`].
    pub fn parse_within_attr(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let inner = trimmed
            .strip_prefix("@within(")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(trimmed)
            .trim();
        let digits = inner.strip_suffix("u32").unwrap_or(inner);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "invalid `@within(...)` tolerance `{raw}`: expected non-negative integer ULPs"
            ));
        }
        let ulps: u32 = digits.parse().map_err(|_| {
            format!("invalid `@within(...)` tolerance `{raw}`: expected non-negative integer ULPs")
        })?;
        Ok(Self::from_ulps(ulps))
    }

    /// Stable lowercase mode label for diagnostics and `.slimerun` replay logs.
    pub fn mode_label(self) -> String {
        match self {
            Self::Exact => "exact".into(),
            Self::WithinUlps(k) => format!("within_{k}_ulps"),
        }
    }
}

impl fmt::Display for FloatPrecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact => f.write_str("exact (0 ULP)"),
            Self::WithinUlps(k) => write!(f, "@within({k})"),
        }
    }
}

/// Binary32 operation classes covered by M01 exactness verification and codegen.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExactnessOp {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
    Fma,
    Compare,
    MinMax,
    Rounding,
    Sin,
    Cos,
    Tan,
    Exp,
    Exp2,
    Log,
    Log2,
    Atan,
    Atan2,
    Asin,
    Acos,
    Pow,
    InverseSqrt,
    Hypot,
    Normalize,
}

impl ExactnessOp {
    /// Complete ordered catalog of tracked exactness operations.
    pub const ALL: &'static [Self] = &[
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Sqrt,
        Self::Fma,
        Self::Compare,
        Self::MinMax,
        Self::Rounding,
        Self::Sin,
        Self::Cos,
        Self::Tan,
        Self::Exp,
        Self::Exp2,
        Self::Log,
        Self::Log2,
        Self::Atan,
        Self::Atan2,
        Self::Asin,
        Self::Acos,
        Self::Pow,
        Self::InverseSqrt,
        Self::Hypot,
        Self::Normalize,
    ];

    /// Stable snake_case name matching evidence tables and replay JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
            Self::Sqrt => "sqrt",
            Self::Fma => "fma",
            Self::Compare => "compare",
            Self::MinMax => "min_max",
            Self::Rounding => "rounding",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Exp => "exp",
            Self::Exp2 => "exp2",
            Self::Log => "log",
            Self::Log2 => "log2",
            Self::Atan => "atan",
            Self::Atan2 => "atan2",
            Self::Asin => "asin",
            Self::Acos => "acos",
            Self::Pow => "pow",
            Self::InverseSqrt => "rsqrt",
            Self::Hypot => "hypot",
            Self::Normalize => "normalize",
        }
    }

    /// True if the op takes a single `f32` argument (exhaustive `2^32` proof applies).
    pub const fn is_unary(self) -> bool {
        matches!(
            self,
            Self::Sqrt
                | Self::Rounding
                | Self::Sin
                | Self::Cos
                | Self::Tan
                | Self::Exp
                | Self::Exp2
                | Self::Log
                | Self::Log2
                | Self::Atan
                | Self::Asin
                | Self::Acos
                | Self::InverseSqrt
        )
    }

    /// Minimum proof input count required to certify this op for chip-native execution.
    pub const fn min_proof_inputs(self) -> u64 {
        if self.is_unary() {
            1u64 << 32
        } else {
            1_000_000_000
        }
    }
}

/// Strategy selected for emitting one [`ExactnessOp`] on a target chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpStrategy {
    /// Correctly-rounded portable WGSL/SPIR-V/MSL/HLSL helper (safe on every chip).
    PortableExact,
    /// Chip-native instruction authorized ONLY because startup self-test passed AND a proof exists.
    ChipNative {
        /// Whether subnormal inputs/outputs still route through the exact integer guard.
        subnormal_guarded: bool,
        /// SHA-256 digest of the matching [`ChipProofCertificate`].
        proof_sha256: String,
    },
    /// Relaxed chip-native execution authorized by an explicit `@within(ulps)` contract.
    WithinTolerance {
        /// Maximum permitted error in ULPs.
        ulps: u32,
    },
}

impl OpStrategy {
    /// Stable strategy identifier for evidence logs and replay provenance.
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::PortableExact => "portable_exact",
            Self::ChipNative { subnormal_guarded: true, .. } => "chip_native_guarded",
            Self::ChipNative { subnormal_guarded: false, .. } => "chip_native",
            Self::WithinTolerance { .. } => "within_tolerance",
        }
    }
}

/// Proof domain verified by a [`ChipProofCertificate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProofScope {
    /// Normal finite inputs and normal finite outputs only (requires subnormal guard).
    NormalFinite,
    /// Full IEEE-754 binary32 domain including subnormals, signed zero, Inf, and canonical NaN.
    FullIeeeBinary32,
}

impl ProofScope {
    /// Stable lowercase identifier for certificate serialization.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NormalFinite => "normal_finite",
            Self::FullIeeeBinary32 => "full_ieee_binary32",
        }
    }
}

/// Cryptographically fingerprinted proof certificate authorizing a chip-native op.
///
/// Bound tightly to `(backend, vendor_id, device_id, architecture, driver_version, op, math_mode)`.
/// Any driver or hardware change invalidates the match and forces fallback to `PortableExact`.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipProofCertificate {
    pub backend: GpuBackendKind,
    pub vendor: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub architecture: String,
    pub driver_version: String,
    pub op: ExactnessOp,
    pub math_mode: String,
    pub scope: ProofScope,
    pub tested_inputs: u64,
    pub diff_count: u64,
    pub max_ulp: u32,
    pub evidence_ref: String,
    pub cert_sha256: String,
}

impl ChipProofCertificate {
    /// Compute canonical FIPS 180-4 SHA-256 digest of all certificate fields using
    /// length-prefixed framing so embedded delimiters cannot collide.
    pub fn compute_digest(&self) -> String {
        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(b"slime-m01-proof-v2");
        push_lp_str(&mut buf, self.backend.as_str());
        push_lp_str(&mut buf, &self.vendor);
        buf.extend_from_slice(&self.vendor_id.to_le_bytes());
        buf.extend_from_slice(&self.device_id.to_le_bytes());
        push_lp_str(&mut buf, &self.architecture);
        push_lp_str(&mut buf, &self.driver_version);
        push_lp_str(&mut buf, self.op.as_str());
        push_lp_str(&mut buf, &self.math_mode);
        push_lp_str(&mut buf, self.scope.as_str());
        buf.extend_from_slice(&self.tested_inputs.to_le_bytes());
        buf.extend_from_slice(&self.diff_count.to_le_bytes());
        buf.extend_from_slice(&self.max_ulp.to_le_bytes());
        push_lp_str(&mut buf, &self.evidence_ref);
        sha256_hex(&buf)
    }

    /// Seal `cert_sha256` from the certificate contents.
    pub fn seal(mut self) -> Self {
        self.cert_sha256 = self.compute_digest();
        self
    }

    /// Verify integrity digest, `safe` math mode, minimum exhaustive input count,
    /// zero diffs, and exact device/driver/op identity.
    pub fn matches_device_op(
        &self,
        device: &GpuDeviceInfo,
        op: ExactnessOp,
        math_mode: &str,
    ) -> bool {
        self.diff_count == 0
            && self.max_ulp == 0
            && self.math_mode == "safe"
            && math_mode == "safe"
            && self.tested_inputs >= op.min_proof_inputs()
            && !self.cert_sha256.is_empty()
            && self.cert_sha256 == self.compute_digest()
            && self.backend == device.backend
            && self.vendor == device.vendor
            && self.vendor_id == device.vendor_id
            && self.device_id == device.device_id
            && self.architecture == device.architecture
            && self.driver_version == device.driver_version
            && self.op == op
    }
}

fn push_lp_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

/// Deterministic device identity fingerprint recorded alongside proofs and replays.
pub fn device_fingerprint(device: &GpuDeviceInfo) -> String {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(b"slime-m01-dev-v2");
    push_lp_str(&mut buf, device.backend.as_str());
    push_lp_str(&mut buf, device.device_class.as_str());
    push_lp_str(&mut buf, &device.vendor);
    buf.extend_from_slice(&device.vendor_id.to_le_bytes());
    buf.extend_from_slice(&device.device_id.to_le_bytes());
    push_lp_str(&mut buf, &device.architecture);
    push_lp_str(&mut buf, &device.driver_version);
    push_lp_str(&mut buf, &device.device_name);
    sha256_hex(&buf)
}

/// Exactness policy resolved for compiling a module against a target device.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipExactnessProfile {
    pub precision: FloatPrecision,
    pub device_fingerprint: String,
    pub backend: GpuBackendKind,
    pub math_mode: String,
    pub strategies: Vec<(ExactnessOp, OpStrategy)>,
}

impl ChipExactnessProfile {
    /// Conservative default profile: pure portable exact helpers for every operation.
    pub fn portable_exact() -> Self {
        Self {
            precision: FloatPrecision::Exact,
            device_fingerprint: "portable_unknown_device".into(),
            backend: GpuBackendKind::WebGpu,
            math_mode: "safe".into(),
            strategies: ExactnessOp::ALL
                .iter()
                .map(|&op| (op, OpStrategy::PortableExact))
                .collect(),
        }
    }

    /// Look up the resolved strategy for `op`.
    pub fn strategy_for(&self, op: ExactnessOp) -> &OpStrategy {
        self.strategies
            .iter()
            .find(|(o, _)| *o == op)
            .map_or(&OpStrategy::PortableExact, |(_, s)| s)
    }

    /// Build a profile allowing `ChipNative` only when `op` uses `safe` math mode,
    /// startup verification passed, AND a matching signed proof certificate exists.
    pub fn from_startup_and_proofs(
        device: &GpuDeviceInfo,
        math_mode: &str,
        precision: FloatPrecision,
        startup_reports: &[crate::exact::startup_test::OpStartupResult],
        certificates: &[ChipProofCertificate],
    ) -> Self {
        let mut strategies = Vec::with_capacity(ExactnessOp::ALL.len());
        for &op in ExactnessOp::ALL {
            let strat = match precision {
                FloatPrecision::WithinUlps(ulps) => OpStrategy::WithinTolerance { ulps },
                FloatPrecision::Exact => {
                    let min_probe = crate::exact::startup_test::build_startup_probes().len() as u64;
                    let startup = startup_reports
                        .iter()
                        .find(|r| r.op == op && r.tested_inputs >= min_probe);
                    let cert = certificates
                        .iter()
                        .find(|c| c.matches_device_op(device, op, math_mode));
                    match (startup, cert) {
                        (Some(sr), Some(c))
                            if math_mode == "safe"
                                && sr.full_domain_passed()
                                && c.scope == ProofScope::FullIeeeBinary32 =>
                        {
                            OpStrategy::ChipNative {
                                subnormal_guarded: false,
                                proof_sha256: c.cert_sha256.clone(),
                            }
                        }
                        (Some(sr), Some(c))
                            if math_mode == "safe" && sr.normal_scope_passed() =>
                        {
                            OpStrategy::ChipNative {
                                subnormal_guarded: true,
                                proof_sha256: c.cert_sha256.clone(),
                            }
                        }
                        _ => OpStrategy::PortableExact,
                    }
                }
            };
            strategies.push((op, strat));
        }
        Self {
            precision,
            device_fingerprint: device_fingerprint(device),
            backend: device.backend,
            math_mode: math_mode.to_owned(),
            strategies,
        }
    }

    /// True if `div` can use a normal-guarded chip-native division (`math_mode(safe)`).
    pub fn uses_guarded_native_div(&self) -> bool {
        matches!(
            self.strategy_for(ExactnessOp::Div),
            OpStrategy::ChipNative { subnormal_guarded: true, .. }
        )
    }

    /// True if `div` is certified full-domain native (no subnormal guard needed).
    pub fn uses_unguarded_native_div(&self) -> bool {
        matches!(
            self.strategy_for(ExactnessOp::Div),
            OpStrategy::ChipNative { subnormal_guarded: false, .. }
        )
    }

    /// True if `sqrt` can use a normal-guarded chip-native square root (`precise::sqrt`).
    pub fn uses_guarded_native_sqrt(&self) -> bool {
        matches!(
            self.strategy_for(ExactnessOp::Sqrt),
            OpStrategy::ChipNative { subnormal_guarded: true, .. }
        )
    }

    /// True if `sqrt` is certified full-domain native (no subnormal guard needed).
    pub fn uses_unguarded_native_sqrt(&self) -> bool {
        matches!(
            self.strategy_for(ExactnessOp::Sqrt),
            OpStrategy::ChipNative { subnormal_guarded: false, .. }
        )
    }

    /// Canonical `(mode, max_ulps, proof_sha256)` tuple matching `.slimerun` `GPUM` invariants.
    pub fn math_mode_summary(&self) -> (String, u32, Option<String>) {
        if self.precision.max_ulps() > 0 {
            return (self.precision.mode_label(), self.precision.max_ulps(), None);
        }
        let mut all_guarded = true;
        let mut proofs = Vec::new();
        for (_, strat) in &self.strategies {
            if let OpStrategy::ChipNative {
                subnormal_guarded,
                proof_sha256,
            } = strat
            {
                all_guarded &= *subnormal_guarded;
                if !proofs.contains(proof_sha256) {
                    proofs.push(proof_sha256.clone());
                }
            }
        }
        if proofs.is_empty() {
            return ("exact".into(), 0, None);
        }
        proofs.sort();
        let proof_digest = if proofs.len() == 1 {
            proofs.remove(0)
        } else {
            let mut buf = Vec::new();
            for p in &proofs {
                push_lp_str(&mut buf, p);
            }
            sha256_hex(&buf)
        };
        let label = if all_guarded {
            "exact_chip_native_guarded"
        } else {
            "exact_chip_native"
        };
        (label.into(), 0, Some(proof_digest))
    }

    /// Emit deterministic JSON summary suitable for `.slimerun` provenance and evidence logs.
    pub fn to_json(&self) -> String {
        let mut out = format!(
            "{{\"precision\":\"{}\",\"max_ulps\":{},\"backend\":\"{}\",\"math_mode\":\"{}\",\"device_fingerprint\":\"{}\",\"ops\":{{",
            self.precision.mode_label(),
            self.precision.max_ulps(),
            self.backend.as_str(),
            json_esc(&self.math_mode),
            json_esc(&self.device_fingerprint),
        );
        for (i, (op, strat)) in self.strategies.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            match strat {
                OpStrategy::PortableExact => {
                    out.push_str(&format!("\"{}\":\"portable_exact\"", op.as_str()));
                }
                OpStrategy::ChipNative { subnormal_guarded, proof_sha256 } => {
                    out.push_str(&format!(
                        "\"{}\":{{\"strategy\":\"{}\",\"proof_sha256\":\"{}\"}}",
                        op.as_str(),
                        strat.kind_str(),
                        json_esc(proof_sha256),
                    ));
                    let _ = subnormal_guarded;
                }
                OpStrategy::WithinTolerance { ulps } => {
                    out.push_str(&format!(
                        "\"{}\":{{\"strategy\":\"within_tolerance\",\"ulps\":{ulps}}}",
                        op.as_str()
                    ));
                }
            }
        }
        out.push_str("}}");
        out
    }
}

pub(super) fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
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
    out
}
