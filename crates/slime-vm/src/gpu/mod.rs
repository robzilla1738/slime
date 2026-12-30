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
    validate_gpu_module_structural, BackendLimits, GpuAddressSpace, GpuBarrier, GpuBinaryOp,
    GpuBuiltin, GpuError, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId, GpuIoBinding, GpuLiteral,
    GpuMathFn, GpuModule, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuScalar, GpuStage, GpuStmt,
    GpuStructId, GpuType, GpuUnaryOp, GpuVecSize,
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
            GpuType::Scalar(GpuScalar::I32) | GpuType::Atomic(GpuScalar::I32) => Self::I32(0),
            GpuType::Scalar(GpuScalar::U32) | GpuType::Atomic(GpuScalar::U32) | GpuType::Atomic(GpuScalar::Bool) => Self::U32(0),
            GpuType::Scalar(GpuScalar::F16) | GpuType::Scalar(GpuScalar::F32) | GpuType::Atomic(GpuScalar::F16) | GpuType::Atomic(GpuScalar::F32) => Self::F32(0.0),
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


pub mod debugger;
mod exec;
mod eval;
pub use debugger::*;
pub use exec::*;
pub use eval::*;
