//! Horizon pricing for checked graph plans. A candidate names an installed
//! implementation. The planner never probes one by executing the workload.

use super::{
    plan_execution, select_device, BufferShape, ComputeGraph, DeviceCapabilities, DeviceKind,
    ExecutionLimits, ExecutionPlan, GraphDiagnostic, PlanOptions,
};
use crate::{Module, Span};

/// CPU implementations are separate options even when the same numeric
/// capabilities apply. GPU numbers are stable within the machine profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Route {
    Scalar,
    Simd,
    AllCores,
    Gpu(u32),
}

/// Caller-supplied identities for the exact toolchain, graph and contracts,
/// host and driver inventory, and current workload size. Change the machine
/// identifier when the device list or available CPU features change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Profile {
    pub compiler: u64,
    pub kernel: u64,
    pub machine: u64,
    pub elements: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Burst {
    /// Remaining calls, including the one about to run.
    pub calls: u32,
    /// True only for immutable inputs that can be retained between calls.
    pub reuse_inputs: bool,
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
    pub fn price(self, burst: Burst, live: Live) -> Price {
        let calls = u128::from(burst.calls);
        let prepare = u128::from(!live.prepared && burst.calls != 0);
        let uploads = if burst.reuse_inputs {
            u32::from(!live.resident && burst.calls != 0)
        } else {
            burst.calls
        };
        let sum = |parts: &[u64]| parts.iter().copied().map(u128::from).sum::<u128>();
        Price {
            total_ns: prepare * sum(&[self.setup_ns, self.compile_ns])
                + u128::from(uploads) * sum(&[self.pack_ns, self.upload_ns])
                + calls
                    * sum(&[
                        self.compute_ns,
                        self.download_ns,
                        self.sync_ns,
                        live.contention_ns,
                    ]),
            total_nj: self.energy_nj.map(|e| u128::from(e) * calls),
            uploads,
        }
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
        if is_cpu == matches!(self.route, Route::Gpu(_))
            || dev.max_dispatch_elements == 0
            || dev.max_workgroup_size_x == 0
        {
            return Err(vec![GraphDiagnostic::new(
                "E_GRAPH_DEVICE",
                "route family or dispatch limits are incompatible with the device",
                Span::synthetic(),
            )]);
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
