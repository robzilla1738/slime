//! Horizon pricing for checked graph plans. A candidate names an installed
//! implementation. The planner never probes one by executing the workload.

use std::fmt;

use super::{
    plan_execution, select_device, BufferLayoutKind, BufferShape, ComputeGraph,
    DeviceCapabilities, DeviceKind, ExecutionLimits, ExecutionPlan, GraphDiagnostic, GraphOp,
    PlanOptions,
};
use crate::{Module, Span};

/// CPU implementations are separate options even when the same numeric
/// capabilities apply. GPU numbers are stable within the machine profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Route {
    Scalar,
    Simd,
    AllCores,
    Gpu(u32),
}

impl Route {
    /// Canonical stable route identifier used in replay tokens and reports.
    pub fn as_label(self) -> String {
        match self {
            Self::Scalar => "scalar".into(),
            Self::Simd => "simd".into(),
            Self::AllCores => "all_cores".into(),
            Self::Gpu(id) => format!("gpu:{id}"),
        }
    }

    /// Parse a route label previously produced by [`Self::as_label`].
    pub fn parse_label(label: &str) -> Option<Self> {
        match label {
            "scalar" => Some(Self::Scalar),
            "simd" => Some(Self::Simd),
            "all_cores" => Some(Self::AllCores),
            _ => label.strip_prefix("gpu:").and_then(|s| {
                if s.is_empty()
                    || !s.bytes().all(|b| b.is_ascii_digit())
                    || (s.len() > 1 && s.starts_with('0'))
                {
                    return None;
                }
                s.parse::<u32>().ok().map(Self::Gpu)
            }),
        }
    }

    pub const fn is_gpu(self) -> bool {
        matches!(self, Self::Gpu(_))
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_label())
    }
}

/// Caller-supplied identities for the exact toolchain, graph and contracts,
/// host and driver inventory, and current workload size. Change the machine
/// identifier when the device list or available CPU features change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Profile {
    pub compiler: u64,
    pub kernel: u64,
    pub machine: u64,
    pub elements: u64,
}

impl Profile {
    /// Coarse log2 element-count bucket (`0` for empty, `ilog2(n) + 1` otherwise).
    pub const fn size_bucket(self) -> u8 {
        if self.elements == 0 {
            0
        } else {
            self.elements.ilog2() as u8 + 1
        }
    }

    /// Versioned key excluding exact size, for nearest-bucket fallback lookup.
    pub const fn kernel_key(self) -> (u64, u64, u64) {
        (self.compiler, self.kernel, self.machine)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Burst {
    /// Remaining calls, including the one about to run.
    pub calls: u32,
    /// True only for immutable inputs that can be retained between calls.
    pub reuse_inputs: bool,
}

/// Metadata identifying a calibrated cumulative energy meter domain.
/// Readings from mismatched domains or calibration IDs are never compared.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct EnergyMeta {
    pub calibration_id: String,
    pub domain: String,
    pub resolution_nj: u64,
}

impl EnergyMeta {
    pub fn is_valid(&self) -> bool {
        !self.calibration_id.trim().is_empty()
            && !self.domain.trim().is_empty()
            && self.resolution_nj > 0
    }
}

/// Host wall-clock components must be disjoint. Readback includes only
/// data needed by the consumer. Set it to zero for a device-side consumer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Cost {
    pub setup_ns: u64,
    pub compile_ns: u64,
    pub pack_ns: u64,
    pub upload_ns: u64,
    pub compute_ns: u64,
    pub download_ns: u64,
    pub sync_ns: u64,
    /// Calibrated energy per completed invocation, if a meter was present.
    pub energy_nj: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Live {
    /// Pipeline and device already initialized.
    pub prepared: bool,
    /// The same input version is still packed and present on this route.
    pub resident: bool,
    /// Extra queue wait per request under the current load.
    pub contention_ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Price {
    pub total_ns: u128,
    pub total_nj: Option<u128>,
    pub uploads: u32,
}

impl Cost {
    /// Disjoint steady-state invocation duration excluding setup, compile, pack, and upload.
    pub const fn steady_ns(self) -> u128 {
        self.compute_ns as u128 + self.download_ns as u128 + self.sync_ns as u128
    }

    /// One-time initialization cost paid only when the route is not yet prepared.
    pub const fn cold_ns(self) -> u128 {
        self.setup_ns as u128 + self.compile_ns as u128
    }

    /// Total transfer-in cost paid per upload event.
    pub const fn upload_event_ns(self) -> u128 {
        self.pack_ns as u128 + self.upload_ns as u128
    }

    pub fn price(self, burst: Burst, live: Live) -> Price {
        let calls = u128::from(burst.calls);
        let prepare = u128::from(!live.prepared && burst.calls != 0);
        let uploads = if burst.reuse_inputs {
            u32::from(!live.resident && burst.calls != 0)
        } else {
            burst.calls
        };
        let per_call = self.steady_ns().saturating_add(u128::from(live.contention_ns));
        let total_ns = prepare
            .saturating_mul(self.cold_ns())
            .saturating_add(u128::from(uploads).saturating_mul(self.upload_event_ns()))
            .saturating_add(calls.saturating_mul(per_call));
        Price {
            total_ns,
            total_nj: self.energy_nj.map(|e| u128::from(e).saturating_mul(calls)),
            uploads,
        }
    }
}

/// Static memory-access pattern derived from a graph or kernel descriptor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum AccessPattern {
    #[default]
    Elementwise,
    Stencil1D,
    Stencil2D,
    Gather,
    ReductionOrScan,
    Render,
}

/// Hardware-independent static workload features used for regime-bucketed cost priors.
/// Never encodes kernel names or benchmark identities.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KernelFeatures {
    pub ops_per_element: u32,
    pub loads_per_element: u32,
    pub writes_per_element: u32,
    pub strided_loads: u32,
    pub branchy: bool,
    pub vectorizable: bool,
    pub pattern: AccessPattern,
    pub input_bytes_per_element: u32,
    pub output_bytes_per_element: u32,
    pub resident_readback_bytes: u64,
}

impl KernelFeatures {
    /// Extract coarse static features directly from a validated [`ComputeGraph`] and MIR module.
    pub fn from_graph(graph: &ComputeGraph, mir: &Module) -> Self {
        let mut out = Self {
            vectorizable: true,
            ..Self::default()
        };
        for node in &graph.nodes {
            match &node.op {
                GraphOp::Map { .. } => {
                    out.loads_per_element = out.loads_per_element.saturating_add(1);
                    out.writes_per_element = out.writes_per_element.saturating_add(1);
                }
                GraphOp::Zip { inputs, .. } => {
                    out.loads_per_element = out.loads_per_element.saturating_add(inputs.len() as u32);
                    out.writes_per_element = out.writes_per_element.saturating_add(1);
                }
                GraphOp::Filter { .. } => {
                    out.loads_per_element = out.loads_per_element.saturating_add(1);
                    out.writes_per_element = out.writes_per_element.saturating_add(1);
                    out.branchy = true;
                    out.vectorizable = false;
                }
                GraphOp::PrefixScan { .. } | GraphOp::Reduce { .. } => {
                    out.loads_per_element = out.loads_per_element.saturating_add(1);
                    out.pattern = AccessPattern::ReductionOrScan;
                    out.vectorizable = false;
                }
                GraphOp::Scatter { .. } => {
                    out.loads_per_element = out.loads_per_element.saturating_add(2);
                    out.writes_per_element = out.writes_per_element.saturating_add(1);
                    out.strided_loads = out.strided_loads.saturating_add(1);
                    out.pattern = AccessPattern::Gather;
                    out.vectorizable = false;
                }
                GraphOp::RenderConsumer { .. } => {
                    out.pattern = AccessPattern::Render;
                    out.vectorizable = false;
                }
            }
            for cb in node.op.callbacks() {
                if let Some(f) = mir.functions.get(cb.index()) {
                    let stmts: u32 = f.blocks.iter().map(|b| b.stmts.len() as u32).sum();
                    out.ops_per_element = out.ops_per_element.saturating_add(stmts);
                    if f.blocks.len() > 1 {
                        out.branchy = true;
                    }
                }
            }
        }
        for h in &graph.external_inputs {
            if let Some(decl) = graph.buffer(h.id) {
                let sz = crate::layout::type_size_align(
                    mir,
                    &decl.elem_ty,
                    crate::types::LayoutRule::Std430,
                )
                .map_or(4, |(s, _)| s.max(1));
                out.input_bytes_per_element = out.input_bytes_per_element.saturating_add(sz);
            }
        }
        for h in &graph.final_outputs {
            if let Some(decl) = graph.buffer(h.id) {
                let sz = crate::layout::type_size_align(
                    mir,
                    &decl.elem_ty,
                    crate::types::LayoutRule::Std430,
                )
                .map_or(4, |(s, _)| s.max(1));
                out.output_bytes_per_element = out.output_bytes_per_element.saturating_add(sz);
            }
        }
        out
    }

    /// Arithmetic intensity (ALU ops per memory load) for Roofline classification.
    pub fn arithmetic_intensity(&self) -> f64 {
        f64::from(self.ops_per_element) / f64::from(self.loads_per_element.max(1))
    }

    /// Coarse pattern class separating contiguous maps, halo stencils, and strided gathers.
    pub const fn pattern_group(&self) -> AccessPattern {
        match self.pattern {
            AccessPattern::Stencil1D | AccessPattern::Stencil2D => AccessPattern::Stencil1D,
            AccessPattern::Gather => AccessPattern::Gather,
            _ => AccessPattern::Elementwise,
        }
    }
}

/// Memory-bound anchor curve `(pattern_group, sorted (elements, median_ns) anchors, tail_slope)`.
pub type MemCurve = (AccessPattern, Vec<(u64, u64)>, f64);

/// Fitted Roofline curve for one backend: `sync_ns(n) + max(floor, max(t_mem(n, pattern), bias + n * ops * alu_ns_per_op))`.
/// Fitted strictly from calibration observations across size regimes so launch/RPC sync overhead,
/// DRAM bandwidth slope, and compute throughput remain decoupled.
#[derive(Clone, Debug, Default)]
pub struct RooflineModel {
    /// Per pattern group: sorted `(elements, median_ns)` anchors for memory-bound workloads.
    pub mem_curves: Vec<MemCurve>,
    /// Optional sorted `(elements, median_sync_ns)` anchors when host sync/RPC is measured disjointly.
    pub sync_curve: Vec<(u64, u64)>,
    /// Marginal nanoseconds per `(element * op)` on compute-bound kernels.
    pub alu_ns_per_op: f64,
    /// Fixed launch/dispatch floor nanoseconds from small memory-bound workloads.
    pub launch_floor_ns: u64,
    /// Ridge point (ops per load) separating memory-bound from compute-bound kernels.
    pub ridge_intensity: f64,
}

fn median_u64(vals: &mut [u64]) -> u64 {
    vals.sort_unstable();
    vals[vals.len() / 2]
}

fn median_f64(vals: &mut [f64]) -> f64 {
    vals.sort_by(f64::total_cmp);
    vals[vals.len() / 2]
}

fn interp_curve(pts: &[(u64, u64)], elements: u64, slope: f64, fallback: f64) -> f64 {
    if pts.is_empty() {
        fallback
    } else if elements <= pts[0].0 {
        pts[0].1 as f64
    } else if elements >= pts[pts.len() - 1].0 {
        let (s_last, t_last) = pts[pts.len() - 1];
        t_last as f64 + (elements - s_last) as f64 * slope
    } else {
        let hi = pts.iter().position(|&(s, _)| s > elements).unwrap_or(pts.len() - 1);
        let (lo_s, lo_t) = pts[hi - 1];
        let (hi_s, hi_t) = pts[hi];
        let frac = (elements - lo_s) as f64 / (hi_s - lo_s).max(1) as f64;
        lo_t as f64 + (hi_t as f64 - lo_t as f64) * frac
    }
}

impl RooflineModel {
    /// Fit a Roofline cost model strictly from `(elements, features, measured_ns)` samples.
    pub fn fit(samples: &[(u64, KernelFeatures, u64)]) -> Self {
        Self::fit_inner(samples, &[])
    }

    /// Fit a Roofline model with disjoint `(elements, features, compute_ns, sync_ns)` samples
    /// so fixed host wait/RPC overhead stays separated from device compute scaling.
    pub fn fit_decomposed(samples: &[(u64, KernelFeatures, u64, u64)]) -> Self {
        let compute: Vec<(u64, KernelFeatures, u64)> =
            samples.iter().map(|&(n, f, c, _)| (n, f, c)).collect();
        let sync: Vec<(u64, KernelFeatures, u64)> =
            samples.iter().map(|&(n, f, _, s)| (n, f, s)).collect();
        Self::fit_inner(&compute, &sync)
    }

    fn fit_inner(
        samples: &[(u64, KernelFeatures, u64)],
        sync_samples: &[(u64, KernelFeatures, u64)],
    ) -> Self {
        const RIDGE: f64 = 4.0;
        let mut sizes: Vec<u64> = samples.iter().map(|s| s.0).collect();
        sizes.sort_unstable();
        sizes.dedup();

        let mut mem_curves = Vec::new();
        let mut elem_anchors = std::collections::BTreeMap::new();
        for pat in [
            AccessPattern::Elementwise,
            AccessPattern::Stencil1D,
            AccessPattern::Gather,
        ] {
            let mut pts = Vec::new();
            for &sz in &sizes {
                let mut light: Vec<u64> = samples
                    .iter()
                    .filter(|s| {
                        s.0 == sz
                            && s.1.pattern_group() == pat
                            && s.1.arithmetic_intensity() <= RIDGE
                    })
                    .map(|s| s.2)
                    .collect();
                if !light.is_empty() {
                    let med = median_u64(&mut light);
                    pts.push((sz, med));
                    if pat == AccessPattern::Elementwise {
                        elem_anchors.insert(sz, med);
                    }
                }
            }
            let slope = if pts.len() >= 2 {
                let (s0, t0) = pts[pts.len() - 2];
                let (s1, t1) = pts[pts.len() - 1];
                if s1 > s0 {
                    t1.saturating_sub(t0) as f64 / (s1 - s0) as f64
                } else {
                    0.0
                }
            } else if let Some(&(s0, t0)) = pts.first() {
                t0 as f64 / s0.max(1) as f64
            } else {
                0.0
            };
            if !pts.is_empty() {
                mem_curves.push((pat, pts, slope));
            }
        }

        let mut sync_curve = Vec::new();
        if !sync_samples.is_empty() {
            for &sz in &sizes {
                let mut vals: Vec<u64> = sync_samples
                    .iter()
                    .filter(|s| s.0 == sz && s.1.arithmetic_intensity() <= RIDGE)
                    .map(|s| s.2)
                    .collect();
                if vals.is_empty() {
                    vals = sync_samples
                        .iter()
                        .filter(|s| s.0 == sz)
                        .map(|s| s.2)
                        .collect();
                }
                if !vals.is_empty() {
                    sync_curve.push((sz, median_u64(&mut vals)));
                }
            }
        }

        let launch_floor_ns = mem_curves
            .iter()
            .find(|(p, _, _)| *p == AccessPattern::Elementwise)
            .and_then(|(_, pts, _)| pts.iter().take(2).map(|&(_, t)| t).min())
            .unwrap_or(0);

        // Estimate compute throughput strictly from compute-bound samples at larger sizes
        // (top half of observed sizes) where launch overhead does not dominate.
        let size_cutoff = sizes.get(sizes.len() / 2).copied().unwrap_or(0);
        let mut alu_rates = Vec::new();
        for &(sz, feat, ns) in samples {
            if sz >= size_cutoff && sz > 0 && feat.arithmetic_intensity() > RIDGE && feat.ops_per_element > 0 {
                let base = elem_anchors.get(&sz).copied().unwrap_or(launch_floor_ns);
                let excess = ns.saturating_sub(base) as f64;
                alu_rates.push(excess / (sz as f64 * f64::from(feat.ops_per_element)));
            }
        }
        let alu_ns_per_op = if alu_rates.is_empty() {
            0.0
        } else {
            median_f64(&mut alu_rates)
        };

        Self {
            mem_curves,
            sync_curve,
            alu_ns_per_op,
            launch_floor_ns,
            ridge_intensity: RIDGE,
        }
    }

    /// Predict steady-state invocation time (ns) for `(elements, features)`.
    pub fn predict_ns(&self, elements: u64, features: KernelFeatures) -> u64 {
        let pat = features.pattern_group();
        let curve = self
            .mem_curves
            .iter()
            .find(|(p, _, _)| *p == pat)
            .or_else(|| {
                self.mem_curves
                    .iter()
                    .find(|(p, _, _)| *p == AccessPattern::Elementwise)
            })
            .or_else(|| self.mem_curves.first());
        let t_mem = match curve {
            None => self.launch_floor_ns as f64,
            Some((_, pts, slope)) => {
                interp_curve(pts, elements, *slope, self.launch_floor_ns as f64)
            }
        };
        let t_alu = if features.arithmetic_intensity() > self.ridge_intensity {
            self.launch_floor_ns as f64
                + elements as f64 * f64::from(features.ops_per_element) * self.alu_ns_per_op
        } else {
            0.0
        };
        let t_sync = if self.sync_curve.is_empty() {
            0.0
        } else {
            // Host RPC/wait overhead saturates across sizes (zero slope extrapolation).
            interp_curve(&self.sync_curve, elements, 0.0, 0.0)
        };
        let est = t_sync + (self.launch_floor_ns as f64).max(t_mem.max(t_alu));
        if est.is_finite() && est > 0.0 {
            est.round().min(u64::MAX as f64) as u64
        } else {
            1
        }
    }
}

/// Capability profile helper for CPU SIMD execution.
pub fn simd_device(name: impl Into<String>) -> DeviceCapabilities {
    DeviceCapabilities {
        kind: DeviceKind::Software,
        name: name.into(),
        native_f64: true,
        native_i64: true,
        exact_rounding: true,
        checked_overflow: true,
        supports_render: false,
        max_buffer_bytes: u64::MAX,
        max_dispatch_elements: u64::MAX,
        max_workgroup_size_x: 4,
    }
}

/// Capability profile helper for multicore CPU execution.
pub fn all_cores_device(name: impl Into<String>, threads: u32) -> DeviceCapabilities {
    DeviceCapabilities {
        kind: DeviceKind::Software,
        name: name.into(),
        native_f64: true,
        native_i64: true,
        exact_rounding: true,
        checked_overflow: true,
        supports_render: false,
        max_buffer_bytes: u64::MAX,
        max_dispatch_elements: u64::MAX,
        max_workgroup_size_x: threads.max(1),
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub route: Route,
    pub device: DeviceCapabilities,
    /// Frozen calibration for offline selection and cold-start estimates.
    pub estimate: Cost,
}

impl Candidate {
    /// Prepare a G07 plan only after the same legality checks as fixed placement.
    pub fn plan(
        &self,
        graph: &ComputeGraph,
        mir: &Module,
    ) -> Result<ExecutionPlan, Vec<GraphDiagnostic>> {
        let dev = &self.device;
        select_device(graph, mir, std::slice::from_ref(dev))?;
        let is_cpu = matches!(dev.kind, DeviceKind::Scalar | DeviceKind::Software);
        if is_cpu == self.route.is_gpu()
            || dev.max_dispatch_elements == 0
            || dev.max_workgroup_size_x == 0
            || dev.max_buffer_bytes == 0
        {
            return Err(vec![GraphDiagnostic::new(
                "E_GRAPH_DEVICE",
                "route family or dispatch limits are incompatible with the device",
                Span::synthetic(),
            )]);
        }
        // Verify byte-stride layout and explicit buffer capacity on every buffer,
        // including external inputs that `validate_compute_graph` only checked on outputs.
        let mut extra_diags = Vec::new();
        for decl in &graph.buffers {
            let rule = match decl.layout {
                BufferLayoutKind::Std140 if !is_cpu => crate::types::LayoutRule::Std140,
                BufferLayoutKind::Std430 | BufferLayoutKind::Tiled { .. } if !is_cpu => {
                    crate::types::LayoutRule::Std430
                }
                BufferLayoutKind::Std140
                | BufferLayoutKind::Std430
                | BufferLayoutKind::Tiled { .. }
                | BufferLayoutKind::Packed
                | BufferLayoutKind::SoA { .. }
                | BufferLayoutKind::StableIndex => crate::types::LayoutRule::Abi,
            };
            let Some((elem_size, elem_align)) =
                crate::layout::type_size_align(mir, &decl.elem_ty, rule)
            else {
                extra_diags.push(GraphDiagnostic::new(
                    "E_GRAPH_SHAPE",
                    format!(
                        "buffer `{}` has unsized or unsupported byte stride for layout {:?}",
                        decl.name, decl.layout
                    ),
                    decl.span,
                ));
                continue;
            };
            let elem_align = elem_align.max(1);
            let Some(stride) = elem_size
                .max(1)
                .checked_add(elem_align - 1)
                .map(|v| (v / elem_align) * elem_align)
            else {
                extra_diags.push(GraphDiagnostic::new(
                    "E_GRAPH_CAPACITY",
                    format!("buffer `{}` byte stride overflows u32", decl.name),
                    decl.span,
                ));
                continue;
            };
            if let (Some(cap), Some(count)) = (decl.byte_capacity, decl.shape.element_count()) {
                match count.checked_mul(u64::from(stride)) {
                    None => extra_diags.push(GraphDiagnostic::new(
                        "E_GRAPH_CAPACITY",
                        format!(
                            "buffer `{}` byte size overflows u64 (elements={count}, stride={stride})",
                            decl.name
                        ),
                        decl.span,
                    )),
                    Some(needed) if needed > cap => extra_diags.push(GraphDiagnostic::new(
                        "E_GRAPH_CAPACITY",
                        format!(
                            "buffer `{}` requires {needed} bytes (stride={stride}), exceeding declared capacity {cap}",
                            decl.name
                        ),
                        decl.span,
                    )),
                    Some(_) => {}
                }
            }
        }
        if !extra_diags.is_empty() {
            return Err(extra_diags);
        }
        let limits = ExecutionLimits::from_device(dev, dev.max_buffer_bytes);
        let plan = plan_execution(graph, mir, &limits, &PlanOptions::default())?;
        if plan
            .buffer_bytes
            .values()
            .any(|&size| size > dev.max_buffer_bytes)
        {
            return Err(vec![GraphDiagnostic::new(
                "E_GRAPH_CAPACITY",
                "planned buffer exceeds the device limit",
                Span::synthetic(),
            )]);
        }
        Ok(plan)
    }
}

/// Resolve a common dynamic lane count before pricing. A graph with multiple
/// distinct dynamic extents must be specialized by the caller first.
pub fn bind_size(graph: &ComputeGraph, elements: u64) -> Result<ComputeGraph, GraphDiagnostic> {
    let mut bound = graph.clone();
    let shapes = bound
        .buffers
        .iter_mut()
        .map(|b| (&mut b.shape, b.span))
        .chain(
            bound
                .nodes
                .iter_mut()
                .map(|node| (&mut node.shape, node.span)),
        );
    for (shape, span) in shapes {
        if let BufferShape::Dynamic1D { max_len } = shape {
            if max_len.is_some_and(|n| elements > n) {
                return Err(GraphDiagnostic::new(
                    "E_GRAPH_SHAPE",
                    "workload exceeds dynamic bound",
                    span,
                ));
            }
            *shape = BufferShape::Dense1D(elements);
        }
    }
    Ok(bound)
}
