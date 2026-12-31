//! Deterministic startup self-test verifying GPU arithmetic before enabling any chip-native path.
//!
//! No chip-native operator is ever trusted solely by vendor name or driver string:
//! every op must pass the startup probe with zero differences against the pure-integer
//! IEEE-754 oracle AND hold a matching [`crate::exact::ChipProofCertificate`].

use crate::capabilities::GpuDeviceInfo;
use crate::exact::oracle::{
    add_f32_bits, div_f32_bits, eq_exact_ignoring_nan_payload, fma_f32_bits, lt_f32_bits,
    mul_f32_bits, sqrt_f32_bits, sub_f32_bits, ulp_diff_f32_bits,
};
use crate::exact::precision::{device_fingerprint, ExactnessOp};
use crate::hash::sha256_hex;

/// One deterministic `(a, b, c)` probe triple of raw binary32 bit patterns.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeTriple {
    pub a: u32,
    pub b: u32,
    pub c: u32,
    /// True iff all inputs and expected basic-op results are finite normal values.
    pub normal_scope: bool,
}

/// Per-operation outcome produced by executing the startup self-test suite.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpStartupResult {
    pub op: ExactnessOp,
    pub tested_inputs: u64,
    pub diff_count: u64,
    pub normal_diff_count: u64,
    pub subnormal_diff_count: u64,
    pub max_ulp: u32,
}

impl OpStartupResult {
    /// True iff every input (including subnormals, signed zero, Inf, NaN) matched bit-for-bit.
    pub const fn full_domain_passed(&self) -> bool {
        self.tested_inputs > 0 && self.diff_count == 0 && self.max_ulp == 0
    }

    /// True iff normal-scope probes passed bit-for-bit (requires subnormal guard wrapper).
    pub const fn normal_scope_passed(&self) -> bool {
        self.tested_inputs > 0 && self.normal_diff_count == 0
    }
}

/// Aggregate report from running the deterministic startup self-test on one device.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupTestReport {
    pub device_fingerprint: String,
    pub probe_sha256: String,
    pub probe_count: usize,
    pub results: Vec<OpStartupResult>,
}

impl StartupTestReport {
    /// Look up the startup result for one operation.
    pub fn result_for(&self, op: ExactnessOp) -> Option<&OpStartupResult> {
        self.results.iter().find(|r| r.op == op)
    }

    /// True iff every tested operation passed the full IEEE-754 binary32 probe.
    pub fn all_full_domain_passed(&self) -> bool {
        !self.results.is_empty() && self.results.iter().all(OpStartupResult::full_domain_passed)
    }
}

/// Generate the deterministic startup probe set covering:
/// normal values, reciprocal-estimate division traps, `sqrt` rounding ties,
/// subnormal inputs, subnormal outputs, min-normal boundaries, exact cancellation,
/// signed zeros, infinities, NaN payloads, FMA cancellation triples, and large trig args.
pub fn build_startup_probes() -> Vec<ProbeTriple> {
    let mut out = Vec::with_capacity(256);

    // 1. Curated IEEE-754 edge cases (subnormals, signed zero, Inf, NaN, boundaries).
    const SPECIAL: &[u32] = &[
        0x0000_0000, // +0.0
        0x8000_0000, // -0.0
        0x0000_0001, // min positive subnormal (2^-149)
        0x8000_0001, // -min subnormal
        0x007f_ffff, // max positive subnormal
        0x807f_ffff, // -max subnormal
        0x0080_0000, // min positive normal (2^-126)
        0x8080_0000, // -min normal
        0x0080_0001, // min normal + 1 ULP
        0x3f80_0000, // 1.0
        0xbf80_0000, // -1.0
        0x3f80_0001, // 1.0 + 2^-23
        0x3f00_0000, // 0.5
        0x3fc0_0000, // 1.5
        0x4000_0000, // 2.0
        0x4040_0000, // 3.0
        0x4b00_0000, // 2^23
        0x4b80_0000, // 2^24
        0x7f7f_ffff, // FLT_MAX
        0xff7f_ffff, // -FLT_MAX
        0x7f80_0000, // +Inf
        0xff80_0000, // -Inf
        0x7fc0_0000, // canonical qNaN
        0x7fc0_1234, // non-canonical qNaN payload
    ];
    for (i, &a) in SPECIAL.iter().enumerate() {
        let b = SPECIAL[(i * 7 + 3) % SPECIAL.len()];
        let c = SPECIAL[(i * 11 + 5) % SPECIAL.len()];
        out.push(ProbeTriple {
            a,
            b,
            c,
            normal_scope: false,
        });
    }

    // 2. Targeted reciprocal-div / ties-to-even / min-normal / FMA-cancellation triples.
    const TRAPS: &[(u32, u32, u32, bool)] = &[
        (0x3f80_0000, 0x4040_0000, 0x3f80_0000, true),  // 1.0 / 3.0
        (0x3f80_0001, 0x3f80_0003, 0xbf80_0000, true),  // tight quotient rounding
        (0x4120_0000, 0x40e0_0000, 0x3f80_0000, true),  // 10.0 / 7.0
        (0x3e00_0001, 0x3f00_0003, 0x0000_0000, true),  // near-midpoint division
        (0x7f7f_ffff, 0x7f7f_ffff, 0xff7f_fffe, false), // FLT_MAX * FLT_MAX - FLT_MAX overflows to +Inf
        (0x3f80_0001, 0x3f80_0001, 0xbf80_0002, true),  // exact FMA cancellation vs split mul+add
        (0x3f80_0001, 0x3f80_0001, 0xbf80_0000, true),  // FMA tiny residual (2^-46)
        // Normal-scope pre-rounding FTZ traps caught on Apple M5 Max metal::fma(safe):
        // all 3 inputs and exact RN result (2^-126 = 0x0080_0000) are normal finite.
        (0x0080_0000, 0xb25d_288b, 0x0080_0000, true),
        (0x009d_55fa, 0x809b_e0fc, 0x0080_0000, true),
        (0x008e_ac19, 0x8096_4460, 0x0080_0000, true),
        (0x0572_a430, 0x81f1_8b1a, 0x0080_0000, true),
        (0x0080_0000, 0x4000_0000, 0x8080_0000, false), // subnormal result from normal inputs
        (0x0080_0001, 0x0080_0000, 0x0000_0000, false), // exact cancellation into subnormal
        (0x0000_0003, 0x4000_0000, 0x0000_0000, false), // subnormal tie-to-even (1.5 -> 2)
        (0x0000_0001, 0x4000_0000, 0x0000_0000, false), // subnormal tie-to-even (0.5 -> 0)
        (0x0080_0001, 0x4000_0000, 0x0000_0000, false), // min-normal/2 tie-to-even
        (0x007f_ffff, 0x0000_0001, 0x0000_0000, false), // max subnormal + min subnormal -> min normal
        (0x49c9_0fdb, 0x3f80_0000, 0x0000_0000, true),  // large Payne-Hanek trig input
        (0x7e80_0000, 0x3f80_0000, 0x0000_0000, true),  // huge trig input near 2^126
        (0x3f7f_ffff, 0x3f80_0001, 0x0000_0000, true),  // near-1 sqrt / log / asin edge
        (0x3e80_0000, 0x3f80_0000, 0x0000_0000, true),  // 0.25 exact sqrt
        (0x4020_0000, 0x3f80_0000, 0x0000_0000, true),  // 2.5 sqrt rounding check
    ];
    for &(a, b, c, normal_scope) in TRAPS {
        out.push(ProbeTriple {
            a,
            b,
            c,
            normal_scope,
        });
    }

    // 3. Deterministic splitmix-seeded normal finite pairs (exponent range 2^-30..2^30)
    //    so reciprocal approximations and split-FMA errors are caught immediately.
    let mut seed: u64 = 0x511a_e010_b007_cafe;
    let mut next_normal = || -> u32 {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let sign = ((z >> 63) as u32) << 31;
        let exp = 97u32 + ((z as u32) % 60); // 2^-30 .. 2^29
        let frac = ((z >> 8) as u32) & 0x007f_ffff;
        sign | (exp << 23) | frac
    };
    for _ in 0..192 {
        out.push(ProbeTriple {
            a: next_normal(),
            b: next_normal(),
            c: next_normal(),
            normal_scope: true,
        });
    }

    out
}

/// Deterministic SHA-256 fingerprint of the startup probe corpus.
pub fn probe_corpus_sha256(probes: &[ProbeTriple]) -> String {
    let mut bytes = Vec::with_capacity(probes.len() * 13);
    for p in probes {
        bytes.extend_from_slice(&p.a.to_le_bytes());
        bytes.extend_from_slice(&p.b.to_le_bytes());
        bytes.extend_from_slice(&p.c.to_le_bytes());
        bytes.push(u8::from(p.normal_scope));
    }
    sha256_hex(&bytes)
}

/// Simulated adversarial GPU execution model for verifying exact helpers and startup probes
/// before running on physical chips (models FTZ/DAZ, imprecise div/sqrt, and split FMA).
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug)]
pub struct SoftwareGpuModel {
    pub flush_subnormals: bool,
    pub approx_div_ulps: i32,
    pub approx_sqrt_ulps: i32,
    pub split_fma: bool,
}

impl SoftwareGpuModel {
    /// Strict IEEE-754 ideal reference chip (no FTZ, exact ops).
    pub const fn ideal_ieee() -> Self {
        Self {
            flush_subnormals: false,
            approx_div_ulps: 0,
            approx_sqrt_ulps: 0,
            split_fma: false,
        }
    }

    /// Adversarial WebGPU/mobile-class chip: FTZ/DAZ + 2-ULP div/sqrt + split FMA.
    pub const fn adversarial_webgpu() -> Self {
        Self {
            flush_subnormals: true,
            approx_div_ulps: 2,
            approx_sqrt_ulps: 2,
            split_fma: true,
        }
    }

    #[inline]
    fn daz(&self, x: u32) -> u32 {
        if self.flush_subnormals && (x & 0x7f80_0000) == 0 {
            x & 0x8000_0000
        } else {
            x
        }
    }

    #[inline]
    fn perturb(&self, bits: u32, delta: i32) -> u32 {
        if delta == 0 || (bits & 0x7f80_0000) == 0x7f80_0000 || (bits & 0x7fff_ffff) == 0 {
            return bits;
        }
        let mag = (bits & 0x7fff_ffff) as i64 + delta as i64;
        if mag <= 0 || mag >= 0x7f80_0000 {
            return bits;
        }
        (bits & 0x8000_0000) | (mag as u32)
    }

    /// Evaluate a basic binary32 op under this modeled chip's flaws.
    pub fn eval_basic(&self, op: ExactnessOp, a: u32, b: u32, c: u32) -> u32 {
        let a = self.daz(a);
        let b = self.daz(b);
        let c = self.daz(c);
        let raw = match op {
            ExactnessOp::Add => add_f32_bits(a, b),
            ExactnessOp::Sub => sub_f32_bits(a, b),
            ExactnessOp::Mul => mul_f32_bits(a, b),
            ExactnessOp::Div => self.perturb(div_f32_bits(a, b), self.approx_div_ulps),
            ExactnessOp::Sqrt => self.perturb(sqrt_f32_bits(a), self.approx_sqrt_ulps),
            ExactnessOp::Fma => {
                if self.split_fma {
                    add_f32_bits(mul_f32_bits(a, b), c)
                } else {
                    fma_f32_bits(a, b, c)
                }
            }
            ExactnessOp::Compare => lt_f32_bits(a, b),
            _ => a,
        };
        if matches!(op, ExactnessOp::Compare) {
            raw
        } else {
            self.daz(raw)
        }
    }
}

/// Evaluate the pure-integer oracle answer for basic binary32 ops.
pub fn oracle_basic(op: ExactnessOp, a: u32, b: u32, c: u32) -> Option<u32> {
    Some(match op {
        ExactnessOp::Add => add_f32_bits(a, b),
        ExactnessOp::Sub => sub_f32_bits(a, b),
        ExactnessOp::Mul => mul_f32_bits(a, b),
        ExactnessOp::Div => div_f32_bits(a, b),
        ExactnessOp::Sqrt => sqrt_f32_bits(a),
        ExactnessOp::Fma => fma_f32_bits(a, b, c),
        ExactnessOp::Compare => lt_f32_bits(a, b),
        _ => return None,
    })
}

/// Score a device's observed outputs on `probes` against the pure-integer oracle.
pub fn evaluate_startup_probe(
    device: &GpuDeviceInfo,
    probes: &[ProbeTriple],
    mut run_op: impl FnMut(ExactnessOp, u32, u32, u32) -> u32,
) -> StartupTestReport {
    const BASIC_OPS: &[ExactnessOp] = &[
        ExactnessOp::Add,
        ExactnessOp::Sub,
        ExactnessOp::Mul,
        ExactnessOp::Div,
        ExactnessOp::Sqrt,
        ExactnessOp::Fma,
        ExactnessOp::Compare,
    ];
    let mut results = Vec::with_capacity(BASIC_OPS.len());
    for &op in BASIC_OPS {
        let mut diff_count = 0u64;
        let mut normal_diff_count = 0u64;
        let mut subnormal_diff_count = 0u64;
        let mut max_ulp = 0u32;
        for p in probes {
            let expected = oracle_basic(op, p.a, p.b, p.c).expect("basic op");
            let actual = run_op(op, p.a, p.b, p.c);
            let same = if op == ExactnessOp::Compare {
                actual == expected
            } else {
                eq_exact_ignoring_nan_payload(actual, expected)
            };
            if !same {
                diff_count += 1;
                if p.normal_scope {
                    normal_diff_count += 1;
                } else {
                    subnormal_diff_count += 1;
                }
                let ulp = if op == ExactnessOp::Compare {
                    1
                } else {
                    ulp_diff_f32_bits(actual, expected)
                };
                if ulp > max_ulp {
                    max_ulp = ulp;
                }
            }
        }
        results.push(OpStartupResult {
            op,
            tested_inputs: probes.len() as u64,
            diff_count,
            normal_diff_count,
            subnormal_diff_count,
            max_ulp,
        });
    }
    StartupTestReport {
        device_fingerprint: device_fingerprint(device),
        probe_sha256: probe_corpus_sha256(probes),
        probe_count: probes.len(),
        results,
    }
}

/// GPU math-mode provenance emitted by a live startup probe for `.slimerun` `GPUM` recording.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuMathModeProvenance {
    pub kernel_name: String,
    pub backend: String,
    pub mode: String,
    pub max_ulps: u32,
    pub device_fingerprint: String,
    pub shader_sha256: String,
    pub proof_sha256: Option<String>,
}

impl GpuMathModeProvenance {
    /// Emit deterministic JSON matching `.slimerun`'s `gpu_math_modes` entry schema.
    pub fn to_json(&self) -> String {
        use crate::exact::precision::json_esc;
        let proof = match &self.proof_sha256 {
            Some(p) => format!("\"{}\"", json_esc(p)),
            None => "null".to_owned(),
        };
        format!(
            "{{\"kernel\":\"{}\",\"backend\":\"{}\",\"mode\":\"{}\",\"max_ulps\":{},\"device_fingerprint\":\"{}\",\"shader_sha256\":\"{}\",\"proof_sha256\":{proof}}}",
            json_esc(&self.kernel_name),
            json_esc(&self.backend),
            json_esc(&self.mode),
            self.max_ulps,
            json_esc(&self.device_fingerprint),
            json_esc(&self.shader_sha256),
        )
    }
}

/// Outcome of executing the deterministic startup probe on a live [`crate::backend::GpuBackendDriver`].
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveStartupProbeResult {
    pub report: StartupTestReport,
    pub provenance: GpuMathModeProvenance,
}

/// Build the Slime compute shader module evaluating all 7 basic binary32 ops on raw bit patterns.
pub fn build_startup_probe_module() -> crate::ir::GpuModule {
    use crate::ir::{
        GpuAddressSpace, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalVar,
        GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar,
        GpuStage, GpuStmt, GpuType,
    };

    let mut m = GpuModule::new("m01_startup_probe");
    let add_u32_buf = |m: &mut GpuModule, name: &str, binding: u32, rw: bool| {
        m.add_global(GpuGlobalVar {
            name: name.into(),
            group: 0,
            binding,
            space: if rw {
                GpuAddressSpace::StorageReadWrite
            } else {
                GpuAddressSpace::StorageRead
            },
            ty: GpuType::runtime_array(GpuType::u32()),
            source_table: None,
            source_column: None,
        })
    };
    let in_a = add_u32_buf(&mut m, "in_a", 0, false);
    let in_b = add_u32_buf(&mut m, "in_b", 1, false);
    let in_c = add_u32_buf(&mut m, "in_c", 2, false);
    let len_buf = add_u32_buf(&mut m, "len_buf", 3, false);
    let out = add_u32_buf(&mut m, "out", 4, true);

    let idx = || GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let load = |g, e| GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g)),
        index: Box::new(e),
    };
    let u2f = |e| GpuExpr::Bitcast {
        expr: Box::new(e),
        to: GpuScalar::F32,
    };
    let f2u = |e| GpuExpr::Bitcast {
        expr: Box::new(e),
        to: GpuScalar::U32,
    };
    let bin = |op, l, r| GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    };
    let base_idx = || bin(GpuBinaryOp::Mul, idx(), GpuExpr::Literal(GpuLiteral::U32(7)));
    let store = |slot: u32, val: GpuExpr| GpuStmt::Assign {
        target: GpuPlace::global(out).index(bin(
            GpuBinaryOp::Add,
            base_idx(),
            GpuExpr::Literal(GpuLiteral::U32(slot)),
        )),
        value: val,
    };

    let a = GpuExpr::Local(0);
    let b = GpuExpr::Local(1);
    let c = GpuExpr::Local(2);
    let body = vec![GpuStmt::If {
        cond: bin(
            GpuBinaryOp::Lt,
            idx(),
            load(len_buf, GpuExpr::Literal(GpuLiteral::U32(0))),
        ),
        then_body: vec![
            GpuStmt::Let {
                id: 0,
                name: "a".into(),
                ty: GpuType::f32(),
                init: u2f(load(in_a, idx())),
                mutable: false,
            },
            GpuStmt::Let {
                id: 1,
                name: "b".into(),
                ty: GpuType::f32(),
                init: u2f(load(in_b, idx())),
                mutable: false,
            },
            GpuStmt::Let {
                id: 2,
                name: "c".into(),
                ty: GpuType::f32(),
                init: u2f(load(in_c, idx())),
                mutable: false,
            },
            store(0, f2u(bin(GpuBinaryOp::Add, a.clone(), b.clone()))),
            store(1, f2u(bin(GpuBinaryOp::Sub, a.clone(), b.clone()))),
            store(2, f2u(bin(GpuBinaryOp::Mul, a.clone(), b.clone()))),
            store(3, f2u(bin(GpuBinaryOp::Div, a.clone(), b.clone()))),
            store(
                4,
                f2u(GpuExpr::Math {
                    func: GpuMathFn::Sqrt,
                    args: vec![a.clone()],
                }),
            ),
            store(
                5,
                f2u(GpuExpr::Math {
                    func: GpuMathFn::Fma,
                    args: vec![a.clone(), b.clone(), c],
                }),
            ),
            store(
                6,
                GpuExpr::Select {
                    cond: Box::new(bin(GpuBinaryOp::Lt, a, b)),
                    then_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                    else_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                },
            ),
        ],
        else_body: Vec::new(),
    }];

    m.add_function(GpuFunction {
        name: "m01_startup_probe".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body,
    });
    m
}

/// Compile and execute the deterministic startup self-test directly on a live GPU driver.
///
/// Refuses unsupported backends with [`crate::error::GpuErrorKind::Unsupported`] rather than
/// falling back to CPU execution. Releases all driver buffers before returning.
pub fn run_live_startup_probe<D: crate::backend::GpuBackendDriver>(
    driver: &mut D,
    options: &crate::naga_emit::CompileOptions,
) -> Result<LiveStartupProbeResult, crate::error::GpuError> {
    use crate::backend::DispatchMode;
    use crate::capabilities::GpuBackendKind;
    use crate::error::{GpuError, GpuErrorKind};
    use crate::exact::precision::ChipExactnessProfile;
    use crate::hash::sha256_hex;
    use crate::resources::{BufferDesc, BufferUsage, MemoryKind, QueueId};
    use crate::validate::BackendLimits;

    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT_PROBE_CALL: AtomicU32 = AtomicU32::new(0);
    let call_idx = NEXT_PROBE_CALL.fetch_add(1, Ordering::Relaxed);
    let buf_base = 0x4d30_0000u32.wrapping_add(call_idx.wrapping_mul(8));
    let pipeline_id = 0x4d30_0000u32.wrapping_add(call_idx);

    let device = driver.device_info().clone();
    let module = build_startup_probe_module();
    let bundle = crate::compile_gpu_module(&module, &BackendLimits::default(), options)?;
    let entry = bundle
        .manifest
        .entry_points
        .first()
        .ok_or_else(|| GpuError::new(GpuErrorKind::BackendEmit, "startup probe missing entry point"))?;

    let spirv_bytes: Vec<u8>;
    let (entry_name, shader_bytes): (&str, &[u8]) = match device.backend {
        GpuBackendKind::Metal => (entry.msl_name.as_str(), bundle.shaders.msl.as_bytes()),
        GpuBackendKind::Vulkan => {
            spirv_bytes = bundle
                .shaders
                .spirv_words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect();
            (entry.shader_name.as_str(), &spirv_bytes)
        }
        GpuBackendKind::D3D12 => (entry.hlsl_name.as_str(), bundle.shaders.hlsl.as_bytes()),
        other => {
            return Err(GpuError::with_context(
                GpuErrorKind::Unsupported,
                other.as_str(),
                "live startup probe requires a native Metal, Vulkan, or D3D12 driver (no CPU fallback)",
            ));
        }
    };

    let probes = build_startup_probes();
    let n = probes.len();
    let in_a: Vec<u8> = probes.iter().flat_map(|p| p.a.to_le_bytes()).collect();
    let in_b: Vec<u8> = probes.iter().flat_map(|p| p.b.to_le_bytes()).collect();
    let in_c: Vec<u8> = probes.iter().flat_map(|p| p.c.to_le_bytes()).collect();
    let len_bytes = (n as u32).to_le_bytes();
    let out_len = (n * 7 * 4) as u64;

    let ro_usage = BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE);
    let rw_usage = BufferUsage::STORAGE.union(BufferUsage::MAP_READ);
    let descs = [
        ("m01_probe_a", in_a.len() as u64, ro_usage),
        ("m01_probe_b", in_b.len() as u64, ro_usage),
        ("m01_probe_c", in_c.len() as u64, ro_usage),
        ("m01_probe_len", len_bytes.len() as u64, ro_usage),
        ("m01_probe_out", out_len, rw_usage),
    ];

    let mut allocated = Vec::with_capacity(descs.len());
    let run = (|| -> Result<Vec<u8>, GpuError> {
        for (i, &(label, byte_size, usage)) in descs.iter().enumerate() {
            let id = buf_base + i as u32;
            driver.alloc_buffer(
                id,
                &BufferDesc {
                    label: label.into(),
                    byte_size,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )?;
            allocated.push(id);
        }
        driver.write_buffer(buf_base, 0, &in_a)?;
        driver.write_buffer(buf_base + 1, 0, &in_b)?;
        driver.write_buffer(buf_base + 2, 0, &in_c)?;
        driver.write_buffer(buf_base + 3, 0, &len_bytes)?;
        driver.compile_pipeline(pipeline_id, entry_name, [64, 1, 1], shader_bytes)?;
        let wg_x = (n as u32).div_ceil(64);
        let bindings = [
            (buf_base, 0),
            (buf_base + 1, 0),
            (buf_base + 2, 0),
            (buf_base + 3, 0),
            (buf_base + 4, 0),
        ];
        let (fence, _) = driver.submit_dispatch(
            QueueId(0),
            pipeline_id,
            DispatchMode::Direct([wg_x, 1, 1]),
            &bindings,
            &[],
            false,
            false,
        )?;
        let _ = driver.wait_fence(fence)?;
        driver.read_buffer(buf_base + 4, 0, out_len)
    })();

    for id in allocated {
        let _ = driver.release_buffer(id);
    }

    let raw_out = run?;
    if raw_out.len() != out_len as usize {
        return Err(GpuError::new(
            GpuErrorKind::QueueFault,
            format!("startup probe readback size mismatch: expected {out_len}, got {}", raw_out.len()),
        ));
    }
    let words: Vec<u32> = raw_out
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();

    let mut cur_idx = [0usize; 7];
    let report = evaluate_startup_probe(&device, &probes, |op, _, _, _| {
        let slot = match op {
            ExactnessOp::Add => 0,
            ExactnessOp::Sub => 1,
            ExactnessOp::Mul => 2,
            ExactnessOp::Div => 3,
            ExactnessOp::Sqrt => 4,
            ExactnessOp::Fma => 5,
            ExactnessOp::Compare => 6,
            _ => unreachable!("evaluate_startup_probe only queries the 7 basic ops"),
        };
        let i = cur_idx[slot];
        cur_idx[slot] += 1;
        words[i * 7 + slot]
    });

    let profile = options
        .exact_profile
        .clone()
        .unwrap_or_else(ChipExactnessProfile::portable_exact);
    let (mode, max_ulps, proof_sha256) = profile.math_mode_summary();
    let provenance = GpuMathModeProvenance {
        kernel_name: "m01_startup_probe".into(),
        backend: device.backend.as_str().to_owned(),
        mode,
        max_ulps,
        device_fingerprint: device_fingerprint(&device),
        shader_sha256: sha256_hex(shader_bytes),
        proof_sha256,
    };
    Ok(LiveStartupProbeResult { report, provenance })
}
