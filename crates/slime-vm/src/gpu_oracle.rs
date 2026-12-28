//! Deterministic `slime-vm` reference oracle for `@gpu(vertex|fragment|compute)` shaders.
//!
//! Executes lowered [`slime_gpu::GpuModule`] entry points across full 3D workgroup grids with:
//! - Per-workgroup zero-initialized `@workgroup_var` shared memory.
//! - Cooperative lockstep execution across all invocations in each workgroup.
//! - Runtime divergent-barrier detection (`OracleError::DivergentBarrier`).
//! - Epoch-based shared/storage data-race detection (`OracleError::DataRace`).
//! - IEEE-754 ULP comparison (`f32_ulp_diff`, `assert_close_ulp`) for hardware readback parity.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use slime_gpu::{
    validate_gpu_module, BackendLimits, GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin,
    GpuError, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId, GpuIoBinding, GpuLiteral, GpuMathFn,
    GpuModule, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuScalar, GpuStage, GpuStmt, GpuStructId,
    GpuType, GpuUnaryOp, GpuVecSize,
};

/// Errors reported by the deterministic `@gpu` shader oracle.
#[derive(Clone, Debug, PartialEq)]
pub enum OracleError {
    /// Static GPU validation error (`slime_gpu::validate_gpu_module`).
    Validation(GpuError),
    /// Some invocations in a workgroup reached a barrier while others exited or hit a different barrier.
    DivergentBarrier {
        entry: String,
        workgroup: [u32; 3],
        detail: String,
    },
    /// Two invocations accessed the same shared/storage element in one barrier epoch with at least one write.
    DataRace {
        entry: String,
        workgroup: [u32; 3],
        global_name: String,
        path: Vec<u32>,
    },
    /// Out-of-bounds buffer or array access.
    Bounds {
        entry: String,
        global: String,
        index: i64,
        len: usize,
    },
    /// Exceeded oracle instruction budget (prevents infinite shader loops).
    StepLimit { entry: String, limit: u64 },
    /// Unsupported shader construct (e.g. texture sampling without sampled image data).
    Unsupported(String),
    /// Runtime execution mismatch or malformed module.
    Execution(String),
    /// Numeric tolerance failure against reference readback.
    UlpMismatch {
        index: usize,
        actual: f32,
        expected: f32,
        ulp: u32,
        max_ulp: u32,
    },
}

impl fmt::Display for OracleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(e) => write!(f, "gpu validation error: {e}"),
            Self::DivergentBarrier {
                entry,
                workgroup,
                detail,
            } => write!(f, "[E_GPU_DIVERGENT_BARRIER] {entry} wg={workgroup:?}: {detail}"),
            Self::DataRace {
                entry,
                workgroup,
                global_name,
                path,
            } => write!(
                f,
                "data race in {entry} wg={workgroup:?} on `{global_name}` path={path:?} without intervening barrier"
            ),
            Self::Bounds {
                entry,
                global,
                index,
                len,
            } => write!(f, "bounds error in {entry}: `{global}`[{index}] (len {len})"),
            Self::StepLimit { entry, limit } => {
                write!(f, "shader `{entry}` exceeded oracle step limit ({limit})")
            }
            Self::Unsupported(msg) => write!(f, "unsupported shader op: {msg}"),
            Self::Execution(msg) => write!(f, "gpu oracle execution error: {msg}"),
            Self::UlpMismatch {
                index,
                actual,
                expected,
                ulp,
                max_ulp,
            } => write!(
                f,
                "ULP mismatch at [{index}]: actual={actual} expected={expected} ulp={ulp} > max={max_ulp}"
            ),
        }
    }
}

impl std::error::Error for OracleError {}

/// Typed value inside the GPU shader oracle.
#[derive(Clone, Debug, PartialEq)]
pub enum OracleValue {
    Unit,
    Bool(bool),
    I32(i32),
    U32(u32),
    F32(f32),
    Vec {
        scalar: GpuScalar,
        lanes: Vec<f32>,
        bits: Vec<u32>,
    },
    Mat {
        cols: usize,
        rows: usize,
        /// Column-major float storage (`cols * rows`).
        data: Vec<f32>,
    },
    Array(Vec<OracleValue>),
    Struct {
        id: GpuStructId,
        fields: Vec<OracleValue>,
    },
}

impl OracleValue {
    pub fn vec_f32(lanes: &[f32]) -> Self {
        Self::Vec {
            scalar: GpuScalar::F32,
            lanes: lanes.to_vec(),
            bits: lanes.iter().map(|v| v.to_bits()).collect(),
        }
    }

    pub fn vec_u32(lanes: &[u32]) -> Self {
        Self::Vec {
            scalar: GpuScalar::U32,
            lanes: lanes.iter().map(|&v| v as f32).collect(),
            bits: lanes.to_vec(),
        }
    }

    pub fn vec_i32(lanes: &[i32]) -> Self {
        Self::Vec {
            scalar: GpuScalar::I32,
            lanes: lanes.iter().map(|&v| v as f32).collect(),
            bits: lanes.iter().map(|&v| v as u32).collect(),
        }
    }

    pub fn vec_bool(lanes: &[bool]) -> Self {
        Self::Vec {
            scalar: GpuScalar::Bool,
            lanes: Vec::new(),
            bits: lanes.iter().map(|&b| u32::from(b)).collect(),
        }
    }

    pub fn as_bool(&self) -> Result<bool, OracleError> {
        match self {
            Self::Bool(b) => Ok(*b),
            other => Err(OracleError::Execution(format!("expected bool, got {other:?}"))),
        }
    }

    pub fn as_u32(&self) -> Result<u32, OracleError> {
        match self {
            Self::U32(v) => Ok(*v),
            Self::I32(v) => Ok(*v as u32),
            other => Err(OracleError::Execution(format!("expected u32, got {other:?}"))),
        }
    }

    pub fn as_i32(&self) -> Result<i32, OracleError> {
        match self {
            Self::I32(v) => Ok(*v),
            Self::U32(v) => Ok(*v as i32),
            other => Err(OracleError::Execution(format!("expected i32, got {other:?}"))),
        }
    }

    pub fn as_f32(&self) -> Result<f32, OracleError> {
        match self {
            Self::F32(v) => Ok(*v),
            other => Err(OracleError::Execution(format!("expected f32, got {other:?}"))),
        }
    }

    pub fn as_index(&self) -> Result<i64, OracleError> {
        match self {
            Self::U32(v) => Ok(i64::from(*v)),
            Self::I32(v) => Ok(i64::from(*v)),
            other => Err(OracleError::Execution(format!(
                "expected integer index, got {other:?}"
            ))),
        }
    }

    fn matches_type(&self, module: &GpuModule, ty: &GpuType) -> bool {
        match (self, ty) {
            (Self::Unit, GpuType::Unit)
            | (Self::Bool(_), GpuType::Scalar(GpuScalar::Bool))
            | (Self::I32(_), GpuType::Scalar(GpuScalar::I32))
            | (Self::U32(_), GpuType::Scalar(GpuScalar::U32))
            | (Self::F32(_), GpuType::Scalar(GpuScalar::F32)) => true,
            (Self::Vec { scalar, bits, lanes }, GpuType::Vector { size, scalar: ty }) => {
                scalar == ty && bits.len() == vec_size_count(*size)
                    && (*scalar == GpuScalar::Bool || lanes.len() == bits.len())
            }
            (Self::Mat { cols, rows, data }, GpuType::Matrix { cols: c, rows: r }) => {
                *cols == vec_size_count(*c) && *rows == vec_size_count(*r)
                    && data.len() == cols * rows
            }
            (Self::Array(items), GpuType::Array { elem, len }) => {
                items.len() == *len as usize && items.iter().all(|v| v.matches_type(module, elem))
            }
            (Self::Struct { id, fields }, GpuType::Struct(expected)) if id == expected => {
                module.structs.get(id.0 as usize).is_some_and(|def| {
                    fields.len() == def.fields.len()
                        && fields.iter().zip(&def.fields).all(|(v, f)| v.matches_type(module, &f.ty))
                })
            }
            _ => false,
        }
    }

    fn checked_return(self, module: &GpuModule, func: &GpuFunction) -> Result<Self, OracleError> {
        if self.matches_type(module, &func.ret.ty) {
            Ok(self)
        } else {
            Err(OracleError::Execution(format!(
                "shader function {} expected return type {:?}, got {self:?}", func.name, func.ret.ty
            )))
        }
    }

    pub fn zero_for(module: &GpuModule, ty: &GpuType) -> Self {
        match ty {
            GpuType::Unit | GpuType::Texture(_) | GpuType::Sampler { .. } => Self::Unit,
            GpuType::Scalar(GpuScalar::Bool) => Self::Bool(false),
            GpuType::Scalar(GpuScalar::I32) => Self::I32(0),
            GpuType::Scalar(GpuScalar::U32) => Self::U32(0),
            GpuType::Scalar(GpuScalar::F32) => Self::F32(0.0),
            GpuType::Vector { size, scalar } => {
                let n = size.count() as usize;
                Self::Vec {
                    scalar: *scalar,
                    lanes: vec![0.0; n],
                    bits: vec![0; n],
                }
            }
            GpuType::Matrix { cols, rows } => {
                let c = cols.count() as usize;
                let r = rows.count() as usize;
                Self::Mat {
                    cols: c,
                    rows: r,
                    data: vec![0.0; c * r],
                }
            }
            GpuType::Array { elem, len } => {
                Self::Array(vec![Self::zero_for(module, elem); *len as usize])
            }
            GpuType::RuntimeArray { .. } => Self::Array(Vec::new()),
            GpuType::Struct(sid) => {
                let fields = module
                    .structs
                    .get(sid.0 as usize)
                    .map(|s| {
                        s.fields
                            .iter()
                            .map(|f| Self::zero_for(module, &f.ty))
                            .collect()
                    })
                    .unwrap_or_default();
                Self::Struct { id: *sid, fields }
            }
        }
    }
}

/// Statistics returned by a completed compute dispatch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OracleStats {
    pub workgroups: u64,
    pub invocations: u64,
    pub barriers: u64,
    pub steps: u64,
}

/// Computes exact IEEE-754 ordered ULP distance between two `f32` values.
pub fn f32_ulp_diff(a: f32, b: f32) -> u32 {
    if a == b {
        return 0;
    }
    if a.is_nan() || b.is_nan() {
        return u32::MAX;
    }
    let ordered = |x: f32| -> i64 {
        let bits = x.to_bits() as i32;
        if bits < 0 {
            i64::from(i32::MIN.wrapping_sub(bits))
        } else {
            i64::from(bits)
        }
    };
    ordered(a).abs_diff(ordered(b)).min(u64::from(u32::MAX)) as u32
}

/// Asserts element-wise `f32` equality within `max_ulp` ULPs, returning the max observed ULP diff.
pub fn assert_close_ulp(
    actual: &[f32],
    expected: &[f32],
    max_ulp: u32,
) -> Result<u32, OracleError> {
    if actual.len() != expected.len() {
        return Err(OracleError::Execution(format!(
            "buffer length mismatch: actual {} vs expected {}",
            actual.len(),
            expected.len()
        )));
    }
    let mut max_seen = 0u32;
    for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
        let ulp = f32_ulp_diff(a, e);
        if ulp > max_ulp {
            return Err(OracleError::UlpMismatch {
                index: i,
                actual: a,
                expected: e,
                ulp,
                max_ulp,
            });
        }
        max_seen = max_seen.max(ulp);
    }
    Ok(max_seen)
}

/// Convenience constructors for `@storage`/`@uniform` buffers keyed by `GpuGlobalId.0`.
pub fn buf_f32(values: &[f32]) -> OracleValue {
    OracleValue::Array(values.iter().copied().map(OracleValue::F32).collect())
}

pub fn buf_u32(values: &[u32]) -> OracleValue {
    OracleValue::Array(values.iter().copied().map(OracleValue::U32).collect())
}

pub fn buf_i32(values: &[i32]) -> OracleValue {
    OracleValue::Array(values.iter().copied().map(OracleValue::I32).collect())
}

pub fn extract_f32_buf(val: &OracleValue) -> Result<Vec<f32>, OracleError> {
    let OracleValue::Array(items) = val else {
        return Err(OracleError::Execution(format!("expected array buffer, got {val:?}")));
    };
    items.iter().map(OracleValue::as_f32).collect()
}

pub fn extract_u32_buf(val: &OracleValue) -> Result<Vec<u32>, OracleError> {
    let OracleValue::Array(items) = val else {
        return Err(OracleError::Execution(format!("expected array buffer, got {val:?}")));
    };
    items.iter().map(OracleValue::as_u32).collect()
}

#[derive(Clone, Default)]
struct AccessEpoch {
    writers: BTreeMap<(u32, Vec<u32>), BTreeSet<u32>>,
    readers: BTreeMap<(u32, Vec<u32>), BTreeSet<u32>>,
}

impl AccessEpoch {
    fn record_read(&mut self, gid: u32, path: Vec<u32>, inv: u32) {
        self.readers.entry((gid, path)).or_default().insert(inv);
    }

    fn record_write(&mut self, gid: u32, path: Vec<u32>, inv: u32) {
        self.writers.entry((gid, path)).or_default().insert(inv);
    }

    fn check_races(
        &self,
        module: &GpuModule,
        entry: &str,
        workgroup: [u32; 3],
        filter_space: Option<GpuAddressSpace>,
    ) -> Result<(), OracleError> {
        for ((gid, path), writers) in &self.writers {
            let space = module.globals.get(*gid as usize).map(|g| g.space);
            if let Some(target) = filter_space {
                if space != Some(target) {
                    continue;
                }
            }
            let gname = module
                .globals
                .get(*gid as usize)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("global_{gid}"));
            if writers.len() > 1 {
                return Err(OracleError::DataRace {
                    entry: entry.to_owned(),
                    workgroup,
                    global_name: gname,
                    path: path.clone(),
                });
            }
            if let Some(&writer) = writers.iter().next() {
                if let Some(readers) = self.readers.get(&(*gid, path.clone())) {
                    if readers.iter().any(|&r| r != writer) {
                        return Err(OracleError::DataRace {
                            entry: entry.to_owned(),
                            workgroup,
                            global_name: gname,
                            path: path.clone(),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn clear_space(&mut self, module: &GpuModule, space: Option<GpuAddressSpace>) {
        match space {
            None => {
                self.writers.clear();
                self.readers.clear();
            }
            Some(target) => {
                self.writers
                    .retain(|(gid, _), _| module.globals.get(*gid as usize).map(|g| g.space) != Some(target));
                self.readers
                    .retain(|(gid, _), _| module.globals.get(*gid as usize).map(|g| g.space) != Some(target));
            }
        }
    }
}

/// Observed coverage of a pointwise dispatch. The output sentinel is not
/// representable by a host-shareable element, including an all-zero record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointwiseCoverage {
    pub verified_records: usize,
    pub untouched_tail: usize,
}

/// Exercise a full group and one additional record. Short input arrays
/// also catch reads incorrectly hoisted above the generated count guard.
/// This checks execution and output coverage, not numerical accuracy.
pub fn probe_pointwise(
    module: &GpuModule,
    entry: GpuFuncId,
) -> Result<PointwiseCoverage, OracleError> {
    let func = module
        .functions
        .get(entry.0 as usize)
        .ok_or_else(|| OracleError::Execution("unknown pointwise entry".into()))?;
    let map = module
        .pointwise
        .get(&entry.0)
        .ok_or_else(|| OracleError::Execution("missing pointwise layout".into()))?;
    if map.width == 0
        || map.width > BackendLimits::default().max_workgroup_size_x
        || func.workgroup_size != Some([map.width, 1, 1])
    {
        return Err(OracleError::Execution(
            "invalid pointwise workgroup width".into(),
        ));
    }
    let binding = |name: &str| {
        module
            .globals
            .iter()
            .enumerate()
            .find(|(_, g)| g.name == name)
            .map(|(id, g)| (id as u32, &g.ty))
            .ok_or_else(|| OracleError::Execution(format!("missing pointwise binding {name}")))
    };
    let count = map.width + 1;
    let capacity = 2 * map.width as usize;
    let mut globals = BTreeMap::new();
    for name in &map.inputs {
        let (id, ty) = binding(name)?;
        let input = match ty {
            GpuType::RuntimeArray { elem } => {
                OracleValue::Array(vec![OracleValue::zero_for(module, elem); count as usize])
            }
            _ => OracleValue::zero_for(module, ty),
        };
        globals.insert(id, input);
    }
    let (output, GpuType::RuntimeArray { elem }) = binding(&map.output)? else {
        return Err(OracleError::Execution(
            "expected pointwise output array".into(),
        ));
    };
    globals.insert(
        output,
        OracleValue::Array(vec![OracleValue::Unit; capacity]),
    );
    globals.insert(binding(&map.count)?.0, OracleValue::U32(count));
    run_compute(module, &func.name, [2, 1, 1], &mut globals)?;
    let Some(OracleValue::Array(rows)) = globals.get(&output) else {
        return Err(OracleError::Execution(
            "missing pointwise output array".into(),
        ));
    };
    if rows.len() != capacity {
        return Err(OracleError::Execution(
            "pointwise output length changed".into(),
        ));
    }
    let (live, tail) = rows.split_at(count as usize);
    if let Some(i) = live.iter().position(|row| !row.matches_type(module, elem)) {
        return Err(OracleError::Execution(format!(
            "missing or invalid output at record {i}"
        )));
    }
    if let Some(i) = tail
        .iter()
        .position(|row| !matches!(row, OracleValue::Unit))
    {
        return Err(OracleError::Execution(format!(
            "write past count at record {}",
            live.len() + i
        )));
    }
    Ok(PointwiseCoverage {
        verified_records: live.len(),
        untouched_tail: tail.len(),
    })
}

/// Runs a `@gpu(compute)` entry point deterministically across `workgroups`, checking
/// barrier uniformity and shared/storage memory races in cooperative lockstep.
pub fn run_compute(
    module: &GpuModule,
    entry_name: &str,
    workgroups: [u32; 3],
    globals: &mut BTreeMap<u32, OracleValue>,
) -> Result<OracleStats, OracleError> {
    run_compute_with_limit(module, entry_name, workgroups, globals, 2_000_000)
}

/// Same as [`run_compute`] with an explicit per-dispatch instruction limit.
pub fn run_compute_with_limit(
    module: &GpuModule,
    entry_name: &str,
    workgroups: [u32; 3],
    globals: &mut BTreeMap<u32, OracleValue>,
    step_limit: u64,
) -> Result<OracleStats, OracleError> {
    validate_gpu_module(module, &BackendLimits::default()).map_err(OracleError::Validation)?;
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(GpuStage::Compute) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("compute entry `{entry_name}` not found")))?;
    let entry_func = &module.functions[entry_idx];
    let wg_size = entry_func.workgroup_size.unwrap_or([1, 1, 1]);
    let inv_count = (wg_size[0] as usize)
        .saturating_mul(wg_size[1] as usize)
        .saturating_mul(wg_size[2] as usize);

    // Ensure every non-workgroup global has an entry.
    for (idx, g) in module.globals.iter().enumerate() {
        if g.space != GpuAddressSpace::WorkGroup {
            globals
                .entry(idx as u32)
                .or_insert_with(|| OracleValue::zero_for(module, &g.ty));
        }
    }

    let mut stats = OracleStats::default();
    let mut wg_storage: BTreeMap<u32, OracleValue> = BTreeMap::new();

    for wz in 0..workgroups[2] {
        for wy in 0..workgroups[1] {
            for wx in 0..workgroups[0] {
                let wg = [wx, wy, wz];
                stats.workgroups += 1;
                wg_storage.clear();
                for (idx, g) in module.globals.iter().enumerate() {
                    if g.space == GpuAddressSpace::WorkGroup {
                        wg_storage.insert(idx as u32, OracleValue::zero_for(module, &g.ty));
                    }
                }

                let mut fibers = Vec::with_capacity(inv_count);
                for lz in 0..wg_size[2] {
                    for ly in 0..wg_size[1] {
                        for lx in 0..wg_size[0] {
                            let lidx = lz * (wg_size[0] * wg_size[1]) + ly * wg_size[0] + lx;
                            let gid = [
                                wx * wg_size[0] + lx,
                                wy * wg_size[1] + ly,
                                wz * wg_size[2] + lz,
                            ];
                            let params = build_compute_params(
                                module,
                                entry_func,
                                [lx, ly, lz],
                                lidx,
                                gid,
                                wg,
                                workgroups,
                            );
                            fibers.push(Fiber::new(GpuFuncId(entry_idx as u32), entry_func, params, lidx));
                            stats.invocations += 1;
                        }
                    }
                }

                let mut epoch = AccessEpoch::default();
                loop {
                    let mut barrier_kind: Option<GpuBarrier> = None;
                    let mut any_barrier = false;
                    let mut any_done = false;

                    for fiber in &mut fibers {
                        let mut ctx = ExecCtx {
                            module,
                            entry_name,
                            inv_id: fiber.inv_id,
                            globals,
                            wg_storage: &mut wg_storage,
                            epoch: &mut epoch,
                            steps: &mut stats.steps,
                            step_limit,
                            storage_bindings: HashMap::new(),
                        };
                        match ctx.run_fiber(fiber)? {
                            FiberYield::Done => any_done = true,
                            FiberYield::Barrier(b) => {
                                any_barrier = true;
                                match barrier_kind {
                                    None => barrier_kind = Some(b),
                                    Some(prev) if prev == b => {}
                                    Some(prev) => {
                                        return Err(OracleError::DivergentBarrier {
                                            entry: entry_name.to_owned(),
                                            workgroup: wg,
                                            detail: format!(
                                                "invocation {} hit {:?} while peer hit {:?}",
                                                fiber.inv_id, b, prev
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }

                    if any_barrier && any_done {
                        return Err(OracleError::DivergentBarrier {
                            entry: entry_name.to_owned(),
                            workgroup: wg,
                            detail: "some invocations reached a barrier while others terminated".into(),
                        });
                    }
                    if !any_barrier {
                        // All invocations exited cleanly: check final epoch for races.
                        epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::WorkGroup))?;
                        epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::StorageReadWrite))?;
                        break;
                    }
                    let kind = barrier_kind.unwrap_or(GpuBarrier::All);
                    stats.barriers += 1;
                    match kind {
                        GpuBarrier::WorkGroup => {
                            epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::WorkGroup))?;
                            epoch.clear_space(module, Some(GpuAddressSpace::WorkGroup));
                        }
                        GpuBarrier::Storage => {
                            epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::StorageReadWrite))?;
                            epoch.clear_space(module, Some(GpuAddressSpace::StorageReadWrite));
                        }
                        GpuBarrier::All => {
                            epoch.check_races(module, entry_name, wg, None)?;
                            epoch.clear_space(module, None);
                        }
                    }
                }
            }
        }
    }

    Ok(stats)
}

/// Executes one `@gpu(vertex)` invocation and returns its output `OracleValue`.
pub fn run_vertex(
    module: &GpuModule,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<OracleValue, OracleError> {
    run_single_stage(module, GpuStage::Vertex, entry_name, params, globals)
}

/// Executes one `@gpu(fragment)` invocation and returns `Some(color)` or `None` on `discard`.
pub fn run_fragment(
    module: &GpuModule,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<Option<OracleValue>, OracleError> {
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(GpuStage::Fragment) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("fragment entry `{entry_name}` not found")))?;
    let mut g_mut = globals.clone();
    let mut wg_empty = BTreeMap::new();
    let mut epoch = AccessEpoch::default();
    let mut steps = 0u64;
    let mut ctx = ExecCtx {
        module,
        entry_name,
        inv_id: 0,
        globals: &mut g_mut,
        wg_storage: &mut wg_empty,
        epoch: &mut epoch,
        steps: &mut steps,
        step_limit: 500_000,
        storage_bindings: HashMap::new(),
    };
    let mut fiber = Fiber::new(GpuFuncId(entry_idx as u32), &module.functions[entry_idx], params, 0);
    let _ = ctx.run_fiber(&mut fiber)?;
    if fiber.discarded {
        Ok(None)
    } else {
        fiber.ret_val.checked_return(module, &module.functions[entry_idx]).map(Some)
    }
}

fn run_single_stage(
    module: &GpuModule,
    stage: GpuStage,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<OracleValue, OracleError> {
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(stage) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("{stage:?} entry `{entry_name}` not found")))?;
    let mut g_mut = globals.clone();
    let mut wg_empty = BTreeMap::new();
    let mut epoch = AccessEpoch::default();
    let mut steps = 0u64;
    let mut ctx = ExecCtx {
        module,
        entry_name,
        inv_id: 0,
        globals: &mut g_mut,
        wg_storage: &mut wg_empty,
        epoch: &mut epoch,
        steps: &mut steps,
        step_limit: 500_000,
        storage_bindings: HashMap::new(),
    };
    let mut fiber = Fiber::new(GpuFuncId(entry_idx as u32), &module.functions[entry_idx], params, 0);
    let _ = ctx.run_fiber(&mut fiber)?;
    fiber.ret_val.checked_return(module, &module.functions[entry_idx])
}

fn build_compute_params(
    module: &GpuModule,
    func: &GpuFunction,
    lid: [u32; 3],
    lidx: u32,
    gid: [u32; 3],
    wg: [u32; 3],
    num_wg: [u32; 3],
) -> Vec<OracleValue> {
    func.params
        .iter()
        .map(|p| match p.binding {
            Some(GpuIoBinding::Builtin(b)) => builtin_value(b, lid, lidx, gid, wg, num_wg),
            _ => {
                if let GpuType::Struct(sid) = p.ty {
                    if let Some(s) = module.structs.get(sid.0 as usize) {
                        let fields = s
                            .fields
                            .iter()
                            .map(|f| match f.binding {
                                Some(GpuIoBinding::Builtin(b)) => {
                                    builtin_value(b, lid, lidx, gid, wg, num_wg)
                                }
                                _ => OracleValue::zero_for(module, &f.ty),
                            })
                            .collect();
                        return OracleValue::Struct { id: sid, fields };
                    }
                }
                OracleValue::zero_for(module, &p.ty)
            }
        })
        .collect()
}

fn builtin_value(
    b: GpuBuiltin,
    lid: [u32; 3],
    lidx: u32,
    gid: [u32; 3],
    wg: [u32; 3],
    num_wg: [u32; 3],
) -> OracleValue {
    match b {
        GpuBuiltin::LocalInvocationId => OracleValue::vec_u32(&lid),
        GpuBuiltin::LocalInvocationIndex => OracleValue::U32(lidx),
        GpuBuiltin::GlobalInvocationId => OracleValue::vec_u32(&gid),
        GpuBuiltin::WorkgroupId => OracleValue::vec_u32(&wg),
        GpuBuiltin::NumWorkgroups => OracleValue::vec_u32(&num_wg),
        _ => OracleValue::U32(0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FiberYield {
    Done,
    Barrier(GpuBarrier),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopPhase {
    Cond,
    Body,
    Step,
}

#[derive(Clone)]
enum Cursor<'m> {
    Seq {
        stmts: &'m [GpuStmt],
        idx: usize,
    },
    Loop {
        body: &'m [GpuStmt],
        continuing: &'m [GpuStmt],
        phase: LoopPhase,
    },
    For {
        cond: &'m GpuExpr,
        step: Option<&'m GpuStmt>,
        body: &'m [GpuStmt],
        phase: LoopPhase,
    },
}

#[derive(Clone)]
struct Fiber<'m> {
    inv_id: u32,
    params: Vec<OracleValue>,
    locals: HashMap<u32, OracleValue>,
    cursors: Vec<Cursor<'m>>,
    ret_val: OracleValue,
    done: bool,
    discarded: bool,
    returned: bool,
}

impl<'m> Fiber<'m> {
    fn new(_fid: GpuFuncId, func: &'m GpuFunction, params: Vec<OracleValue>, inv_id: u32) -> Self {
        Self {
            inv_id,
            params,
            locals: HashMap::new(),
            cursors: vec![Cursor::Seq {
                stmts: &func.body,
                idx: 0,
            }],
            ret_val: OracleValue::Unit,
            done: false,
            discarded: false,
            returned: false,
        }
    }
}

struct ExecCtx<'a, 'm> {
    module: &'m GpuModule,
    entry_name: &'a str,
    inv_id: u32,
    globals: &'a mut BTreeMap<u32, OracleValue>,
    wg_storage: &'a mut BTreeMap<u32, OracleValue>,
    epoch: &'a mut AccessEpoch,
    steps: &'a mut u64,
    step_limit: u64,
    storage_bindings: HashMap<u32, GpuGlobalId>,
}

impl<'a, 'm> ExecCtx<'a, 'm> {
    fn tick(&mut self) -> Result<(), OracleError> {
        *self.steps += 1;
        if *self.steps > self.step_limit {
            return Err(OracleError::StepLimit {
                entry: self.entry_name.to_owned(),
                limit: self.step_limit,
            });
        }
        Ok(())
    }

    fn run_fiber(&mut self, fiber: &mut Fiber<'m>) -> Result<FiberYield, OracleError> {
        if fiber.done {
            return Ok(FiberYield::Done);
        }
        loop {
            self.tick()?;
            let Some(top) = fiber.cursors.pop() else {
                fiber.done = true;
                return Ok(FiberYield::Done);
            };
            match top {
                Cursor::Seq { stmts, idx } => {
                    if idx >= stmts.len() {
                        continue;
                    }
                    let stmt = &stmts[idx];
                    // Push remainder of sequence before processing `stmt`.
                    if idx + 1 < stmts.len() {
                        fiber.cursors.push(Cursor::Seq {
                            stmts,
                            idx: idx + 1,
                        });
                    }
                    match stmt {
                        GpuStmt::Let { id, init, .. } => {
                            let val = self.eval(init, &fiber.params, &fiber.locals)?;
                            fiber.locals.insert(*id, val);
                        }
                        GpuStmt::Assign { target, value } => {
                            let val = self.eval(value, &fiber.params, &fiber.locals)?;
                            self.assign(target, val, &mut fiber.params, &mut fiber.locals)?;
                        }
                        GpuStmt::If {
                            cond,
                            then_body,
                            else_body,
                        } => {
                            let c = self.eval(cond, &fiber.params, &fiber.locals)?.as_bool()?;
                            let branch = if c { then_body } else { else_body };
                            fiber.cursors.push(Cursor::Seq {
                                stmts: branch,
                                idx: 0,
                            });
                        }
                        GpuStmt::Loop { body, continuing } => {
                            fiber.cursors.push(Cursor::Loop {
                                body,
                                continuing,
                                phase: LoopPhase::Body,
                            });
                        }
                        GpuStmt::For {
                            init,
                            cond,
                            step,
                            body,
                        } => {
                            fiber.cursors.push(Cursor::For {
                                cond,
                                step: step.as_deref(),
                                body,
                                phase: LoopPhase::Cond,
                            });
                            if let Some(init_stmt) = init.as_deref() {
                                fiber.cursors.push(Cursor::Seq {
                                    stmts: std::slice::from_ref(init_stmt),
                                    idx: 0,
                                });
                            }
                        }
                        GpuStmt::Break => {
                            while let Some(c) = fiber.cursors.pop() {
                                if matches!(c, Cursor::Loop { .. } | Cursor::For { .. }) {
                                    break;
                                }
                            }
                        }
                        GpuStmt::Continue => {
                            while let Some(mut c) = fiber.cursors.pop() {
                                match &mut c {
                                    Cursor::Loop {
                                        continuing, phase, ..
                                    } => {
                                        *phase = LoopPhase::Step;
                                        let cont = *continuing;
                                        fiber.cursors.push(c);
                                        if !cont.is_empty() {
                                            fiber.cursors.push(Cursor::Seq {
                                                stmts: cont,
                                                idx: 0,
                                            });
                                        }
                                        break;
                                    }
                                    Cursor::For { step, phase, .. } => {
                                        *phase = LoopPhase::Step;
                                        let st = *step;
                                        fiber.cursors.push(c);
                                        if let Some(s) = st {
                                            fiber.cursors.push(Cursor::Seq {
                                                stmts: std::slice::from_ref(s),
                                                idx: 0,
                                            });
                                        }
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        GpuStmt::Return(expr) => {
                            if let Some(e) = expr {
                                fiber.ret_val = self.eval(e, &fiber.params, &fiber.locals)?;
                            }
                            fiber.cursors.clear();
                            fiber.returned = true;
                            fiber.done = true;
                            return Ok(FiberYield::Done);
                        }
                        GpuStmt::Discard => {
                            fiber.discarded = true;
                            fiber.cursors.clear();
                            fiber.done = true;
                            return Ok(FiberYield::Done);
                        }
                        GpuStmt::Barrier { barrier: b, .. } | GpuStmt::Expr(GpuExpr::Barrier(b)) => {
                            return Ok(FiberYield::Barrier(*b));
                        }
                        GpuStmt::Expr(e) => {
                            let _ = self.eval(e, &fiber.params, &fiber.locals)?;
                        }
                    }
                }
                Cursor::Loop {
                    body,
                    continuing,
                    phase,
                } => match phase {
                    LoopPhase::Body | LoopPhase::Cond => {
                        fiber.cursors.push(Cursor::Loop {
                            body,
                            continuing,
                            phase: LoopPhase::Step,
                        });
                        fiber.cursors.push(Cursor::Seq {
                            stmts: body,
                            idx: 0,
                        });
                    }
                    LoopPhase::Step => {
                        fiber.cursors.push(Cursor::Loop {
                            body,
                            continuing,
                            phase: LoopPhase::Body,
                        });
                        if !continuing.is_empty() {
                            fiber.cursors.push(Cursor::Seq {
                                stmts: continuing,
                                idx: 0,
                            });
                        }
                    }
                },
                Cursor::For {
                    cond,
                    step,
                    body,
                    phase,
                } => match phase {
                    LoopPhase::Cond => {
                        let c = self.eval(cond, &fiber.params, &fiber.locals)?.as_bool()?;
                        if c {
                            fiber.cursors.push(Cursor::For {
                                cond,
                                step,
                                body,
                                phase: LoopPhase::Step,
                            });
                            fiber.cursors.push(Cursor::Seq {
                                stmts: body,
                                idx: 0,
                            });
                        }
                    }
                    LoopPhase::Step => {
                        fiber.cursors.push(Cursor::For {
                            cond,
                            step,
                            body,
                            phase: LoopPhase::Cond,
                        });
                        if let Some(s) = step {
                            fiber.cursors.push(Cursor::Seq {
                                stmts: std::slice::from_ref(s),
                                idx: 0,
                            });
                        }
                    }
                    LoopPhase::Body => {}
                },
            }
        }
    }

    fn call_helper(
        &mut self,
        fid: GpuFuncId,
        args: Vec<OracleValue>,
        callee_storage: HashMap<u32, GpuGlobalId>,
    ) -> Result<(OracleValue, Vec<OracleValue>), OracleError> {
        let func = self
            .module
            .functions
            .get(fid.0 as usize)
            .ok_or_else(|| OracleError::Execution(format!("invalid helper func id {fid:?}")))?;
        let saved_bindings = std::mem::replace(&mut self.storage_bindings, callee_storage);
        let mut hf = Fiber::new(fid, func, args, self.inv_id);
        let result = self.run_fiber(&mut hf);
        self.storage_bindings = saved_bindings;
        match result? {
            FiberYield::Done => Ok((hf.ret_val.checked_return(self.module, func)?, hf.params)),
            FiberYield::Barrier(_) => Err(OracleError::Unsupported(
                "barriers inside called helper functions are not supported by oracle".into(),
            )),
        }
    }

    fn eval(
        &mut self,
        expr: &'m GpuExpr,
        params: &[OracleValue],
        locals: &HashMap<u32, OracleValue>,
    ) -> Result<OracleValue, OracleError> {
        if !matches!(expr, GpuExpr::Located { .. }) {
            self.tick()?;
        }
        match expr {
            GpuExpr::Located { expr, .. } => self.eval(expr, params, locals),
            GpuExpr::Literal(lit) => Ok(literal_to_value(*lit)),
            GpuExpr::Const(cid) => {
                let c = self
                    .module
                    .constants
                    .get(cid.0 as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid const id {cid:?}")))?;
                Ok(literal_to_value(c.value))
            }
            GpuExpr::Param(idx) => {
                if let Some(&gid) = self.storage_bindings.get(idx) {
                    return self.read_global(gid, &[], params, locals);
                }
                params
                    .get(*idx as usize)
                    .cloned()
                    .ok_or_else(|| OracleError::Execution(format!("invalid param index {idx}")))
            }
            GpuExpr::Local(id) => locals
                .get(id)
                .cloned()
                .ok_or_else(|| OracleError::Execution(format!("uninitialized local {id}"))),
            GpuExpr::Global(gid) => self.read_global(*gid, &[], params, locals),
            GpuExpr::Index { base, index } => {
                // Track element-level read path on global buffers for accurate race detection.
                if let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? {
                    let i = self.eval(index, params, locals)?.as_index()?;
                    if i < 0 {
                        return Err(OracleError::Bounds {
                            entry: self.entry_name.to_owned(),
                            global: self.global_name(gid),
                            index: i,
                            len: 0,
                        });
                    }
                    path.push(i as u32);
                    return self.read_global(gid, &path, params, locals);
                }
                let bv = self.eval(base, params, locals)?;
                let i = self.eval(index, params, locals)?.as_index()?;
                read_index(&bv, i, self.entry_name, "<expr>")
            }
            GpuExpr::Field { base, index } => {
                if let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? {
                    path.push(*index);
                    return self.read_global(gid, &path, params, locals);
                }
                let bv = self.eval(base, params, locals)?;
                read_field(&bv, *index as usize)
            }
            GpuExpr::Swizzle { base, components } => {
                let bv = self.eval(base, params, locals)?;
                match bv {
                    OracleValue::Vec {
                        scalar,
                        lanes,
                        bits,
                    } => {
                        if components.len() == 1 {
                            let c = components[0] as usize;
                            Ok(match scalar {
                                GpuScalar::F32 => OracleValue::F32(lanes[c]),
                                GpuScalar::I32 => OracleValue::I32(bits[c] as i32),
                                GpuScalar::U32 => OracleValue::U32(bits[c]),
                                GpuScalar::Bool => OracleValue::Bool(bits[c] != 0),
                            })
                        } else {
                            let mut nl = Vec::with_capacity(components.len());
                            let mut nb = Vec::with_capacity(components.len());
                            for &c in components {
                                let ci = c as usize;
                                if let Some(&v) = lanes.get(ci) {
                                    nl.push(v);
                                }
                                nb.push(bits[ci]);
                            }
                            Ok(OracleValue::Vec {
                                scalar,
                                lanes: nl,
                                bits: nb,
                            })
                        }
                    }
                    other => Err(OracleError::Execution(format!("swizzle on non-vector {other:?}"))),
                }
            }
            GpuExpr::VectorCompose { size, scalar, args } => {
                let target = size.count() as usize;
                let mut lanes = Vec::with_capacity(target);
                let mut bits = Vec::with_capacity(target);
                if args.len() == 1 {
                    let v = self.eval(&args[0], params, locals)?;
                    for _ in 0..target {
                        push_scalar_component(&v, *scalar, &mut lanes, &mut bits)?;
                    }
                } else {
                    for a in args {
                        let v = self.eval(a, params, locals)?;
                        match v {
                            OracleValue::Vec {
                                lanes: vl,
                                bits: vb,
                                ..
                            } => {
                                lanes.extend(vl);
                                bits.extend(vb);
                            }
                            other => push_scalar_component(&other, *scalar, &mut lanes, &mut bits)?,
                        }
                    }
                }
                Ok(OracleValue::Vec {
                    scalar: *scalar,
                    lanes,
                    bits,
                })
            }
            GpuExpr::MatrixCompose {
                cols,
                rows,
                columns,
            } => {
                let mut data = Vec::with_capacity((cols.count() * rows.count()) as usize);
                for c in columns {
                    match self.eval(c, params, locals)? {
                        OracleValue::Vec { lanes, .. } => data.extend(lanes),
                        other => {
                            return Err(OracleError::Execution(format!(
                                "matrix column expected vector, got {other:?}"
                            )));
                        }
                    }
                }
                Ok(OracleValue::Mat {
                    cols: cols.count() as usize,
                    rows: rows.count() as usize,
                    data,
                })
            }
            GpuExpr::ArrayCompose { args, .. } => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    out.push(self.eval(a, params, locals)?);
                }
                Ok(OracleValue::Array(out))
            }
            GpuExpr::StructCompose { struct_id, args } => {
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    fields.push(self.eval(a, params, locals)?);
                }
                Ok(OracleValue::Struct {
                    id: *struct_id,
                    fields,
                })
            }
            GpuExpr::Unary { op, expr: inner } => {
                let v = self.eval(inner, params, locals)?;
                eval_unary(*op, v)
            }
            GpuExpr::Binary { op, lhs, rhs } => {
                if *op == GpuBinaryOp::And {
                    let l = self.eval(lhs, params, locals)?.as_bool()?;
                    return Ok(OracleValue::Bool(
                        l && self.eval(rhs, params, locals)?.as_bool()?,
                    ));
                }
                if *op == GpuBinaryOp::Or {
                    let l = self.eval(lhs, params, locals)?.as_bool()?;
                    return Ok(OracleValue::Bool(
                        l || self.eval(rhs, params, locals)?.as_bool()?,
                    ));
                }
                let l = self.eval(lhs, params, locals)?;
                let r = self.eval(rhs, params, locals)?;
                eval_binary(*op, l, r)
            }
            GpuExpr::Cast { expr: inner, to } => {
                let v = self.eval(inner, params, locals)?;
                eval_cast(v, *to)
            }
            GpuExpr::Select {
                cond,
                then_val,
                else_val,
            } => {
                let c = self.eval(cond, params, locals)?.as_bool()?;
                let tv = self.eval(then_val, params, locals)?;
                let ev = self.eval(else_val, params, locals)?;
                Ok(if c { tv } else { ev })
            }
            GpuExpr::IfElse {
                cond,
                then_body,
                then_value,
                else_body,
                else_value,
                ..
            } => {
                let c = self.eval(cond, params, locals)?.as_bool()?;
                let (body, tail) = if c {
                    (then_body, then_value)
                } else {
                    (else_body, else_value)
                };
                let mut sub = Fiber {
                    inv_id: self.inv_id,
                    params: params.to_vec(),
                    locals: locals.clone(),
                    cursors: vec![Cursor::Seq {
                        stmts: body,
                        idx: 0,
                    }],
                    ret_val: OracleValue::Unit,
                    done: false,
                    discarded: false,
                    returned: false,
                };
                match self.run_fiber(&mut sub)? {
                    FiberYield::Done => {}
                    FiberYield::Barrier(_) => {
                        return Err(OracleError::Unsupported(
                            "barriers inside if-expression branches are not supported by oracle"
                                .into(),
                        ));
                    }
                }
                if sub.discarded {
                    return Err(OracleError::Unsupported(
                        "discard inside if-expression branches is not supported by oracle".into(),
                    ));
                }
                if sub.returned {
                    return Err(OracleError::Unsupported(
                        "early return inside if-expression branches is not supported by oracle"
                            .into(),
                    ));
                }
                self.eval(tail, &sub.params, &sub.locals)
            }
            GpuExpr::Math { func, args } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a, params, locals)?);
                }
                eval_math(*func, &vals)
            }
            GpuExpr::Call { func, args } => {
                let mut vals = Vec::with_capacity(args.len());
                let mut callee_storage = HashMap::new();
                for (i, a) in args.iter().enumerate() {
                    if self.module.storage_param_space(*func, i as u32).is_some() {
                        let gid = match a {
                            GpuExpr::Global(gid) => *gid,
                            GpuExpr::Param(pidx) => *self.storage_bindings.get(pidx).ok_or_else(|| {
                                OracleError::Execution(format!(
                                    "storage parameter {pidx} has no bound global"
                                ))
                            })?,
                            _ => {
                                return Err(OracleError::Execution(
                                    "storage parameter expects a global or forwarded storage param".into(),
                                ));
                            }
                        };
                        callee_storage.insert(i as u32, gid);
                        vals.push(OracleValue::Unit);
                    } else {
                        vals.push(self.eval(a, params, locals)?);
                    }
                }
                let (ret, _) = self.call_helper(*func, vals, callee_storage)?;
                Ok(ret)
            }
            GpuExpr::Sample { .. } | GpuExpr::Load { .. } => {
                Err(OracleError::Unsupported("texture sampling requires sampled image binding".into()))
            }
            GpuExpr::Barrier(_) => Err(OracleError::Execution(
                "barrier may only appear as a statement".into(),
            )),
        }
    }

    fn extract_global_path(
        &mut self,
        expr: &'m GpuExpr,
        params: &[OracleValue],
        locals: &HashMap<u32, OracleValue>,
    ) -> Result<Option<(GpuGlobalId, Vec<u32>)>, OracleError> {
        match expr {
            GpuExpr::Global(gid) => Ok(Some((*gid, Vec::new()))),
            GpuExpr::Param(pidx) => Ok(self.storage_bindings.get(pidx).map(|&gid| (gid, Vec::new()))),
            GpuExpr::Index { base, index } => {
                let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? else {
                    return Ok(None);
                };
                let i = self.eval(index, params, locals)?.as_index()?;
                if i < 0 {
                    return Err(OracleError::Bounds {
                        entry: self.entry_name.to_owned(),
                        global: self.global_name(gid),
                        index: i,
                        len: 0,
                    });
                }
                path.push(i as u32);
                Ok(Some((gid, path)))
            }
            GpuExpr::Field { base, index } => {
                let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? else {
                    return Ok(None);
                };
                path.push(*index);
                Ok(Some((gid, path)))
            }
            _ => Ok(None),
        }
    }

    fn global_name(&self, gid: GpuGlobalId) -> String {
        self.module
            .globals
            .get(gid.0 as usize)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| format!("global_{}", gid.0))
    }

    fn read_global(
        &mut self,
        gid: GpuGlobalId,
        path: &[u32],
        _params: &[OracleValue],
        _locals: &HashMap<u32, OracleValue>,
    ) -> Result<OracleValue, OracleError> {
        let g = self
            .module
            .globals
            .get(gid.0 as usize)
            .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
        if matches!(g.space, GpuAddressSpace::WorkGroup | GpuAddressSpace::StorageReadWrite) {
            self.epoch.record_read(gid.0, path.to_vec(), self.inv_id);
        }
        let root = if g.space == GpuAddressSpace::WorkGroup {
            self.wg_storage.get(&gid.0)
        } else {
            self.globals.get(&gid.0)
        }
        .ok_or_else(|| OracleError::Execution(format!("unbound global `{}`", g.name)))?;
        navigate_read(root, path, self.entry_name, &g.name)
    }

    fn assign(
        &mut self,
        target: &'m GpuPlace,
        value: OracleValue,
        params: &mut [OracleValue],
        locals: &mut HashMap<u32, OracleValue>,
    ) -> Result<(), OracleError> {
        let mut path = Vec::with_capacity(target.projections.len());
        for proj in &target.projections {
            match proj {
                GpuPlaceProj::Field(fi) => path.push(*fi),
                GpuPlaceProj::Index(idx_expr) => {
                    let i = self.eval(idx_expr, params, locals)?.as_index()?;
                    if i < 0 {
                        return Err(OracleError::Bounds {
                            entry: self.entry_name.to_owned(),
                            global: format!("{:?}", target.root),
                            index: i,
                            len: 0,
                        });
                    }
                    path.push(i as u32);
                }
            }
        }
        match target.root {
            GpuPlaceRoot::Local(id) => {
                if path.is_empty() {
                    locals.insert(id, value);
                    Ok(())
                } else {
                    let slot = locals
                        .get_mut(&id)
                        .ok_or_else(|| OracleError::Execution(format!("uninitialized local {id}")))?;
                    navigate_write(slot, &path, value, self.entry_name, "local variable")
                }
            }
            GpuPlaceRoot::Param(pidx) => {
                if let Some(&gid) = self.storage_bindings.get(&pidx) {
                    let g = self
                        .module
                        .globals
                        .get(gid.0 as usize)
                        .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
                    let gname = g.name.clone();
                    self.epoch.record_write(gid.0, path.clone(), self.inv_id);
                    let root = if g.space == GpuAddressSpace::WorkGroup {
                        self.wg_storage.get_mut(&gid.0)
                    } else {
                        self.globals.get_mut(&gid.0)
                    }
                    .ok_or_else(|| OracleError::Execution(format!("unbound global `{gname}`")))?;
                    return navigate_write(root, &path, value, self.entry_name, &gname);
                }
                let slot = params
                    .get_mut(pidx as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid param {pidx}")))?;
                navigate_write(slot, &path, value, self.entry_name, "parameter")
            }
            GpuPlaceRoot::Global(gid) => {
                let g = self
                    .module
                    .globals
                    .get(gid.0 as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
                let gname = g.name.clone();
                self.epoch.record_write(gid.0, path.clone(), self.inv_id);
                let root = if g.space == GpuAddressSpace::WorkGroup {
                    self.wg_storage.get_mut(&gid.0)
                } else {
                    self.globals.get_mut(&gid.0)
                }
                .ok_or_else(|| OracleError::Execution(format!("unbound global `{gname}`")))?;
                navigate_write(root, &path, value, self.entry_name, &gname)
            }
        }
    }
}

fn literal_to_value(lit: GpuLiteral) -> OracleValue {
    match lit {
        GpuLiteral::Bool(b) => OracleValue::Bool(b),
        GpuLiteral::I32(v) => OracleValue::I32(v),
        GpuLiteral::U32(v) => OracleValue::U32(v),
        GpuLiteral::F32(v) => OracleValue::F32(v),
    }
}

fn read_index(
    val: &OracleValue,
    idx: i64,
    entry: &str,
    label: &str,
) -> Result<OracleValue, OracleError> {
    match val {
        OracleValue::Array(items) => {
            if idx < 0 || idx as usize >= items.len() {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: items.len(),
                });
            }
            Ok(items[idx as usize].clone())
        }
        OracleValue::Vec {
            scalar,
            lanes,
            bits,
        } => {
            if idx < 0 || idx as usize >= bits.len() {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: bits.len(),
                });
            }
            let i = idx as usize;
            Ok(match scalar {
                GpuScalar::F32 => OracleValue::F32(lanes[i]),
                GpuScalar::I32 => OracleValue::I32(bits[i] as i32),
                GpuScalar::U32 => OracleValue::U32(bits[i]),
                GpuScalar::Bool => OracleValue::Bool(bits[i] != 0),
            })
        }
        OracleValue::Mat { cols, rows, data } => {
            if idx < 0 || idx as usize >= *cols {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: *cols,
                });
            }
            let start = idx as usize * *rows;
            Ok(OracleValue::vec_f32(&data[start..start + *rows]))
        }
        other => Err(OracleError::Execution(format!("cannot index {other:?}"))),
    }
}

fn read_field(val: &OracleValue, index: usize) -> Result<OracleValue, OracleError> {
    match val {
        OracleValue::Struct { fields, .. } => fields
            .get(index)
            .cloned()
            .ok_or_else(|| OracleError::Execution(format!("invalid field index {index}"))),
        other => Err(OracleError::Execution(format!("field access on {other:?}"))),
    }
}

fn navigate_read(
    root: &OracleValue,
    path: &[u32],
    entry: &str,
    label: &str,
) -> Result<OracleValue, OracleError> {
    let mut cur = root.clone();
    for &step in path {
        cur = match cur {
            OracleValue::Struct { fields, .. } => fields
                .get(step as usize)
                .cloned()
                .ok_or_else(|| OracleError::Execution(format!("invalid field {step} on `{label}`")))?,
            other => read_index(&other, i64::from(step), entry, label)?,
        };
    }
    Ok(cur)
}

fn navigate_write(
    root: &mut OracleValue,
    path: &[u32],
    value: OracleValue,
    entry: &str,
    label: &str,
) -> Result<(), OracleError> {
    if path.is_empty() {
        *root = value;
        return Ok(());
    }
    let step = path[0] as usize;
    let rest = &path[1..];
    match root {
        OracleValue::Array(items) => {
            let len = items.len();
            let slot = items.get_mut(step).ok_or_else(|| OracleError::Bounds {
                entry: entry.to_owned(),
                global: label.to_owned(),
                index: step as i64,
                len,
            })?;
            navigate_write(slot, rest, value, entry, label)
        }
        OracleValue::Struct { fields, .. } => {
            let slot = fields
                .get_mut(step)
                .ok_or_else(|| OracleError::Execution(format!("invalid field {step} on `{label}`")))?;
            navigate_write(slot, rest, value, entry, label)
        }
        OracleValue::Vec {
            scalar,
            lanes,
            bits,
        } if rest.is_empty() => {
            let len = bits.len();
            if step >= len {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: step as i64,
                    len,
                });
            }
            match (scalar, value) {
                (GpuScalar::F32, OracleValue::F32(f)) => {
                    lanes[step] = f;
                    bits[step] = f.to_bits();
                }
                (GpuScalar::U32, OracleValue::U32(u)) => {
                    bits[step] = u;
                    lanes[step] = u as f32;
                }
                (GpuScalar::I32, OracleValue::I32(i)) => {
                    bits[step] = i as u32;
                    lanes[step] = i as f32;
                }
                (GpuScalar::Bool, OracleValue::Bool(b)) => bits[step] = u32::from(b),
                (_, other) => {
                    return Err(OracleError::Execution(format!(
                        "mismatched vector lane write {other:?}"
                    )));
                }
            }
            Ok(())
        }
        other => Err(OracleError::Execution(format!("cannot assign into {other:?}"))),
    }
}

fn push_scalar_component(
    val: &OracleValue,
    target: GpuScalar,
    lanes: &mut Vec<f32>,
    bits: &mut Vec<u32>,
) -> Result<(), OracleError> {
    match (target, val) {
        (GpuScalar::F32, OracleValue::F32(f)) => {
            lanes.push(*f);
            bits.push(f.to_bits());
        }
        (GpuScalar::F32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push((*i as f32).to_bits());
        }
        (GpuScalar::F32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push((*u as f32).to_bits());
        }
        (GpuScalar::U32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push(*u);
        }
        (GpuScalar::U32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push(*i as u32);
        }
        (GpuScalar::I32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push(*i as u32);
        }
        (GpuScalar::I32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push(*u);
        }
        (GpuScalar::Bool, OracleValue::Bool(b)) => bits.push(u32::from(*b)),
        _ => {
            return Err(OracleError::Execution(format!(
                "incompatible vector component {val:?} for {target:?}"
            )));
        }
    }
    Ok(())
}

// Scalar operands broadcast in their original argument position. Extract
// integer components from their bits, never the approximate f32 projection.
fn map_lanes(
    args: &[OracleValue],
    eval: impl Fn(&[OracleValue]) -> Result<OracleValue, OracleError>,
) -> Result<OracleValue, OracleError> {
    use OracleValue as V;
    let mut width = None;
    for arg in args {
        match arg {
            V::Vec {
                scalar,
                lanes,
                bits,
            } => {
                let n = bits.len();
                if !(2..=4).contains(&n)
                    || width.is_some_and(|w| w != n)
                    || (*scalar == GpuScalar::F32 && lanes.len() != n)
                {
                    return Err(OracleError::Execution("inconsistent vector width".into()));
                }
                width = Some(n);
            }
            V::Bool(_) | V::F32(_) | V::I32(_) | V::U32(_) => {}
            _ => return Err(OracleError::Execution("expected scalar or vector".into())),
        }
    }
    let n = width.ok_or_else(|| OracleError::Execution("missing vector".into()))?;
    let mut operands = [V::Unit, V::Unit, V::Unit];
    let inputs = operands
        .get_mut(..args.len())
        .ok_or_else(|| OracleError::Execution("too many vector operands".into()))?;
    let mut lanes = Vec::with_capacity(n);
    let mut bits = Vec::with_capacity(n);
    let mut scalar = GpuScalar::F32;
    for i in 0..n {
        for (input, arg) in inputs.iter_mut().zip(args) {
            *input = match arg {
                V::Vec { .. } => read_index(arg, i as i64, "math", "operand")?,
                _ => arg.clone(),
            };
        }
        let result = eval(inputs)?;
        let kind = match result {
            V::Bool(_) => GpuScalar::Bool,
            V::U32(_) => GpuScalar::U32,
            V::I32(_) => GpuScalar::I32,
            V::F32(_) => GpuScalar::F32,
            _ => return Err(OracleError::Execution("expected scalar result".into())),
        };
        if i != 0 && scalar != kind {
            return Err(OracleError::Execution("inconsistent vector result".into()));
        }
        scalar = kind;
        push_scalar_component(&result, scalar, &mut lanes, &mut bits)?;
    }
    Ok(V::Vec {
        scalar,
        lanes,
        bits,
    })
}

fn eval_unary(op: GpuUnaryOp, v: OracleValue) -> Result<OracleValue, OracleError> {
    match (op, v) {
        (GpuUnaryOp::Neg, OracleValue::F32(x)) => Ok(OracleValue::F32(-x)),
        (GpuUnaryOp::Neg, OracleValue::I32(x)) => Ok(OracleValue::I32(x.wrapping_neg())),
        (_, v @ OracleValue::Vec { .. }) => map_lanes(&[v], |a| eval_unary(op, a[0].clone())),
        (GpuUnaryOp::Not, OracleValue::Bool(b)) => Ok(OracleValue::Bool(!b)),
        (GpuUnaryOp::BitNot, OracleValue::I32(x)) => Ok(OracleValue::I32(!x)),
        (GpuUnaryOp::BitNot, OracleValue::U32(x)) => Ok(OracleValue::U32(!x)),
        (op, other) => Err(OracleError::Execution(format!("invalid unary {op:?} on {other:?}"))),
    }
}

fn eval_binary(op: GpuBinaryOp, l: OracleValue, r: OracleValue) -> Result<OracleValue, OracleError> {
    use GpuBinaryOp::*;
    match (l, r) {
        (OracleValue::Bool(a), OracleValue::Bool(b)) => Ok(OracleValue::Bool(match op {
            Eq => a == b,
            Ne => a != b,
            And => a && b,
            Or => a || b,
            _ => return Err(OracleError::Execution(format!("invalid bool op {op:?}"))),
        })),
        (OracleValue::I32(a), OracleValue::I32(b)) => Ok(match op {
            Add => OracleValue::I32(a.wrapping_add(b)),
            Sub => OracleValue::I32(a.wrapping_sub(b)),
            Mul => OracleValue::I32(a.wrapping_mul(b)),
            Div => OracleValue::I32(if b == 0 { 0 } else { a.wrapping_div(b) }),
            Rem => OracleValue::I32(if b == 0 { 0 } else { a.wrapping_rem(b) }),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            BitAnd => OracleValue::I32(a & b),
            BitOr => OracleValue::I32(a | b),
            BitXor => OracleValue::I32(a ^ b),
            Shl => OracleValue::I32(a.wrapping_shl(b as u32)),
            Shr => OracleValue::I32(a.wrapping_shr(b as u32)),
            _ => return Err(OracleError::Execution(format!("invalid i32 op {op:?}"))),
        }),
        (OracleValue::U32(a), OracleValue::U32(b)) => Ok(match op {
            Add => OracleValue::U32(a.wrapping_add(b)),
            Sub => OracleValue::U32(a.wrapping_sub(b)),
            Mul => OracleValue::U32(a.wrapping_mul(b)),
            Div => OracleValue::U32(a.checked_div(b).unwrap_or(0)),
            Rem => OracleValue::U32(a.checked_rem(b).unwrap_or(0)),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            BitAnd => OracleValue::U32(a & b),
            BitOr => OracleValue::U32(a | b),
            BitXor => OracleValue::U32(a ^ b),
            Shl => OracleValue::U32(a.wrapping_shl(b)),
            Shr => OracleValue::U32(a.wrapping_shr(b)),
            _ => return Err(OracleError::Execution(format!("invalid u32 op {op:?}"))),
        }),
        (OracleValue::F32(a), OracleValue::F32(b)) => Ok(match op {
            Add => OracleValue::F32(a + b),
            Sub => OracleValue::F32(a - b),
            Mul => OracleValue::F32(a * b),
            Div => OracleValue::F32(a / b),
            Rem => OracleValue::F32(a % b),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            _ => return Err(OracleError::Execution(format!("invalid f32 op {op:?}"))),
        }),
        (
            OracleValue::Mat { cols, rows, data },
            OracleValue::Vec { lanes, .. },
        ) if op == Mul && lanes.len() == cols => {
            let mut out = vec![0.0f32; rows];
            for (c, &x) in lanes.iter().enumerate() {
                for (r, slot) in out.iter_mut().enumerate() {
                    *slot += data[c * rows + r] * x;
                }
            }
            Ok(OracleValue::vec_f32(&out))
        }
        (l @ OracleValue::Vec { .. }, r) | (l, r @ OracleValue::Vec { .. }) => {
            map_lanes(&[l, r], |a| eval_binary(op, a[0].clone(), a[1].clone()))
        }
        (l, r) => Err(OracleError::Execution(format!("invalid binary {op:?} on ({l:?}, {r:?})"))),
    }
}

fn eval_cast(v: OracleValue, to: GpuScalar) -> Result<OracleValue, OracleError> {
    match (v, to) {
        (OracleValue::F32(x), GpuScalar::F32) => Ok(OracleValue::F32(x)),
        (OracleValue::I32(x), GpuScalar::F32) => Ok(OracleValue::F32(x as f32)),
        (OracleValue::U32(x), GpuScalar::F32) => Ok(OracleValue::F32(x as f32)),
        (OracleValue::F32(x), GpuScalar::I32) => Ok(OracleValue::I32(x as i32)),
        (OracleValue::I32(x), GpuScalar::I32) => Ok(OracleValue::I32(x)),
        (OracleValue::U32(x), GpuScalar::I32) => Ok(OracleValue::I32(x as i32)),
        (OracleValue::F32(x), GpuScalar::U32) => Ok(OracleValue::U32(x as u32)),
        (OracleValue::I32(x), GpuScalar::U32) => Ok(OracleValue::U32(x as u32)),
        (OracleValue::U32(x), GpuScalar::U32) => Ok(OracleValue::U32(x)),
        (OracleValue::Bool(b), GpuScalar::U32) => Ok(OracleValue::U32(u32::from(b))),
        (OracleValue::Bool(b), GpuScalar::I32) => Ok(OracleValue::I32(i32::from(b))),
        (other, to) => Err(OracleError::Execution(format!("invalid cast {other:?} -> {to:?}"))),
    }
}

fn eval_math(func: GpuMathFn, args: &[OracleValue]) -> Result<OracleValue, OracleError> {
    use GpuMathFn::*;
    if !matches!(
        func,
        Dot | Cross | Length | LengthSq | Normalize | Reflect | Refract | Dpdx | Dpdy | Fwidth
    ) && args.iter().any(|v| matches!(v, OracleValue::Vec { .. })) {
        return map_lanes(args, |a| eval_math(func, a));
    }
    let map1 = |f: fn(f32) -> f32| -> Result<OracleValue, OracleError> {
        Ok(OracleValue::F32(f(args[0].as_f32()?)))
    };
    match func {
        Sin => map1(f32::sin),
        Cos => map1(f32::cos),
        Tan => map1(f32::tan),
        Exp => map1(f32::exp),
        Exp2 => map1(f32::exp2),
        Log => map1(f32::ln),
        Log2 => map1(f32::log2),
        Asin => map1(f32::asin),
        Acos => map1(f32::acos),
        Atan => map1(f32::atan),
        Sqrt => map1(f32::sqrt),
        InverseSqrt => map1(|x| 1.0 / x.sqrt()),
        Abs => match &args[0] {
            OracleValue::I32(x) => Ok(OracleValue::I32(x.wrapping_abs())),
            _ => map1(f32::abs),
        },
        Floor => map1(f32::floor),
        Ceil => map1(f32::ceil),
        DivRn => Ok(OracleValue::F32(args[0].as_f32()? / args[1].as_f32()?)),
        Round => map1(f32::round),
        Fract => map1(|x| x - x.floor()),
        Sign => map1(|x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }),
        Min => match (&args[0], &args[1]) {
            (OracleValue::F32(a), OracleValue::F32(b)) => Ok(OracleValue::F32(a.min(*b))),
            (OracleValue::I32(a), OracleValue::I32(b)) => Ok(OracleValue::I32((*a).min(*b))),
            (OracleValue::U32(a), OracleValue::U32(b)) => Ok(OracleValue::U32((*a).min(*b))),
            _ => Err(OracleError::Execution("invalid min args".into())),
        },
        Max => match (&args[0], &args[1]) {
            (OracleValue::F32(a), OracleValue::F32(b)) => Ok(OracleValue::F32(a.max(*b))),
            (OracleValue::I32(a), OracleValue::I32(b)) => Ok(OracleValue::I32((*a).max(*b))),
            (OracleValue::U32(a), OracleValue::U32(b)) => Ok(OracleValue::U32((*a).max(*b))),
            _ => Err(OracleError::Execution("invalid max args".into())),
        },
        Clamp => match (&args[0], &args[1], &args[2]) {
            (OracleValue::F32(x), OracleValue::F32(lo), OracleValue::F32(hi)) => {
                Ok(OracleValue::F32(x.max(*lo).min(*hi)))
            }
            (OracleValue::I32(x), OracleValue::I32(lo), OracleValue::I32(hi)) => {
                Ok(OracleValue::I32((*x).max(*lo).min(*hi)))
            }
            (OracleValue::U32(x), OracleValue::U32(lo), OracleValue::U32(hi)) => {
                Ok(OracleValue::U32((*x).max(*lo).min(*hi)))
            }
            _ => Err(OracleError::Execution("invalid clamp args".into())),
        },
        Fma => Ok(OracleValue::F32(args[0].as_f32()?.mul_add(args[1].as_f32()?, args[2].as_f32()?))),
        Pow => Ok(OracleValue::F32(args[0].as_f32()?.powf(args[1].as_f32()?))),
        Atan2 => Ok(OracleValue::F32(args[0].as_f32()?.atan2(args[1].as_f32()?))),
        Hypot => Ok(OracleValue::F32(args[0].as_f32()?.hypot(args[1].as_f32()?))),
        Distance => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. }) => Ok(
                OracleValue::F32(a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()),
            ),
            _ => Err(OracleError::Execution("distance expects vectors".into())),
        },
        Step => {
            let edge = args[0].as_f32()?;
            let x = args[1].as_f32()?;
            Ok(OracleValue::F32(if x < edge { 0.0 } else { 1.0 }))
        }
        Mix => {
            let a = args[0].as_f32()?;
            let b = args[1].as_f32()?;
            let t = args[2].as_f32()?;
            Ok(OracleValue::F32(a + (b - a) * t))
        }
        Smoothstep => {
            let e0 = args[0].as_f32()?;
            let e1 = args[1].as_f32()?;
            let x = args[2].as_f32()?;
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            Ok(OracleValue::F32(t * t * (3.0 - 2.0 * t)))
        }
        Dot => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. }) => {
                Ok(OracleValue::F32(a.iter().zip(b).map(|(x, y)| x * y).sum()))
            }
            _ => Err(OracleError::Execution("dot expects vectors".into())),
        },
        LengthSq => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                Ok(OracleValue::F32(lanes.iter().map(|x| x * x).sum()))
            }
            _ => Err(OracleError::Execution("len_sq expects vector".into())),
        },
        Length => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                Ok(OracleValue::F32(lanes.iter().map(|x| x * x).sum::<f32>().sqrt()))
            }
            OracleValue::F32(x) => Ok(OracleValue::F32(x.abs())),
            _ => Err(OracleError::Execution("length expects vector".into())),
        },
        Normalize => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                let len = lanes.iter().map(|x| x * x).sum::<f32>().sqrt();
                // Match VecNormalize in the VM, including positive zero and the
                // single rounding of each quotient.
                let normalized = lanes.iter().map(|x| if len == 0.0 { 0.0 } else { x / len });
                Ok(OracleValue::vec_f32(&normalized.collect::<Vec<_>>()))
            }
            _ => Err(OracleError::Execution("normalize expects vector".into())),
        },
        Cross => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. })
                if a.len() == 3 && b.len() == 3 =>
            {
                Ok(OracleValue::vec_f32(&[
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ]))
            }
            _ => Err(OracleError::Execution("cross expects vec3".into())),
        },
        Reflect => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: i, .. }, OracleValue::Vec { lanes: n, .. }) => {
                let d: f32 = i.iter().zip(n).map(|(x, y)| x * y).sum();
                Ok(OracleValue::vec_f32(
                    &i.iter().zip(n).map(|(x, y)| x - 2.0 * d * y).collect::<Vec<_>>(),
                ))
            }
            _ => Err(OracleError::Execution("reflect expects vectors".into())),
        },
        Refract => match (&args[0], &args[1], &args[2]) {
            (OracleValue::Vec { lanes: i, .. }, OracleValue::Vec { lanes: n, .. }, eta) => {
                let eta = eta.as_f32()?;
                let d: f32 = n.iter().zip(i).map(|(x, y)| x * y).sum();
                let k = 1.0 - eta * eta * (1.0 - d * d);
                if k < 0.0 {
                    Ok(OracleValue::vec_f32(&vec![0.0; i.len()]))
                } else {
                    let s = eta * d + k.sqrt();
                    Ok(OracleValue::vec_f32(
                        &i.iter().zip(n).map(|(iv, nv)| eta * iv - s * nv).collect::<Vec<_>>(),
                    ))
                }
            }
            (OracleValue::F32(i), OracleValue::F32(n), eta) => {
                let eta = eta.as_f32()?;
                let d = n * i;
                let k = 1.0 - eta * eta * (1.0 - d * d);
                Ok(OracleValue::F32(if k < 0.0 {
                    0.0
                } else {
                    eta * i - (eta * d + k.sqrt()) * n
                }))
            }
            _ => Err(OracleError::Execution("refract expects (vec/f32, vec/f32, f32)".into())),
        },
        Dpdx | Dpdy | Fwidth => Err(OracleError::Unsupported(format!(
            "fragment derivative {func:?} requires a 2x2 pixel quad"
        ))),
    }
}

/// Checks unused import cleanliness if `GpuVecSize` is needed in callers.
pub fn vec_size_count(v: GpuVecSize) -> usize {
    v.count() as usize
}
