//! Static GPU pass cost, occupancy, pruning-savings, and CPU/GPU break-even analyzer.
//!
//! Every static metric is explicitly tagged as an estimate (`is_estimate: true` /
//! `"estimate": true` in JSON), with `measured_gpu_ns` reserved as the hook for
//! hardware WebGPU/Vulkan/Metal timestamp query results.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use crate::ir::{
    GpuAddressSpace, GpuExpr, GpuFuncId, GpuFunction, GpuMathFn, GpuModule, GpuPlace,
    GpuPlaceProj, GpuPlaceRoot, GpuStage, GpuStmt, GpuType,
};
use crate::layout::{compute_type_layout, referenced_globals_from, LayoutRule};

/// Target device parameters used to convert static op/byte counts into time estimates.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuCostConfig {
    /// Assumed dispatch invocations (or vertex/fragment count) when none is specified per pass.
    pub invocation_count: u64,
    /// Assumed trip count for `loop`/`for` bodies whose bounds are dynamic.
    pub loop_trip_estimate: u64,
    /// Effective host<->device transfer bandwidth (bytes/second). Default: 12 GB/s (PCIe 3/4 x8).
    pub transfer_bandwidth_bps: f64,
    /// Effective GPU memory bandwidth (bytes/second). Default: 320 GB/s (mid-tier desktop/Apple Silicon).
    pub gpu_mem_bandwidth_bps: f64,
    /// Effective GPU FP32 ALU throughput (ops/second). Default: 8 TFLOP/s.
    pub gpu_alu_ops_per_s: f64,
    /// Effective GPU special-function unit (SFU) throughput (ops/second). Default: 1 TFLOP/s.
    pub gpu_sfu_ops_per_s: f64,
    /// Effective GPU texture sample throughput (samples/second). Default: 200 Gtex/s.
    pub gpu_tex_samples_per_s: f64,
    /// Effective single-core/SIMD CPU ALU throughput for break-even estimates. Default: 80 GFLOP/s.
    pub cpu_alu_ops_per_s: f64,
    /// Fixed command-submission / dispatch overhead (nanoseconds). Default: 15 us.
    pub dispatch_overhead_ns: f64,
    /// Register file capacity per multiprocessor/workgroup unit (32-bit scalar regs). Default: 65536.
    pub max_regs_per_sm: u32,
    /// Shared memory capacity per multiprocessor (bytes). Default: 65536.
    pub max_shared_per_sm: u32,
    /// Maximum concurrent threads per multiprocessor. Default: 1024.
    pub max_threads_per_sm: u32,
}

impl Default for GpuCostConfig {
    fn default() -> Self {
        Self {
            invocation_count: 65_536,
            loop_trip_estimate: 8,
            transfer_bandwidth_bps: 12.0e9,
            gpu_mem_bandwidth_bps: 320.0e9,
            gpu_alu_ops_per_s: 8.0e12,
            gpu_sfu_ops_per_s: 1.0e12,
            gpu_tex_samples_per_s: 200.0e9,
            cpu_alu_ops_per_s: 80.0e9,
            dispatch_overhead_ns: 15_000.0,
            max_regs_per_sm: 65_536,
            max_shared_per_sm: 65_536,
            max_threads_per_sm: 1_024,
        }
    }
}

/// Primary predicted limiter for a shader pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuBottleneckKind {
    /// Dominated by global `@storage` read/write bandwidth.
    MemoryBound,
    /// Dominated by ALU / transcendental instruction throughput.
    ComputeBound,
    /// Dominated by texture sample/fetch throughput.
    TextureBound,
    /// Dominated by host<->device PCIe/staging buffer transfers.
    TransferBound,
    /// Severely throttled by register pressure or workgroup shared memory.
    OccupancyLimited,
    /// No single subsystem strongly dominates.
    Balanced,
}

impl GpuBottleneckKind {
    /// Short snake_case label for JSON and table output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MemoryBound => "memory_bound",
            Self::ComputeBound => "compute_bound",
            Self::TextureBound => "texture_bound",
            Self::TransferBound => "transfer_bound",
            Self::OccupancyLimited => "occupancy_limited",
            Self::Balanced => "balanced",
        }
    }
}

/// Static cost estimate (with hardware timestamp hook) for one `@gpu` entry-point pass.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuPassCost {
    /// Entry-point function name.
    pub pass_name: String,
    /// Shader stage (`"vertex"`, `"fragment"`, or `"compute"`).
    pub stage: &'static str,
    /// Always `true`: marks static metrics as estimates rather than measurements.
    pub is_estimate: bool,
    /// Invocations modeled for this pass.
    pub invocations: u64,
    /// Estimated global `@storage` bytes read per invocation.
    pub memory_read_bytes_per_invocation: u64,
    /// Estimated global `@storage` bytes written per invocation.
    pub memory_write_bytes_per_invocation: u64,
    /// Estimated `@uniform` bytes read per invocation.
    pub uniform_read_bytes_per_invocation: u64,
    /// Estimated ALU operations per invocation.
    pub arithmetic_ops: u64,
    /// Estimated transcendental/SFU operations per invocation.
    pub transcendental_ops: u64,
    /// Estimated texture sample/load operations per invocation.
    pub texture_sample_ops: u64,
    /// Static barrier sites reachable from this pass.
    pub barrier_ops: u64,
    /// Estimated peak live 32-bit scalar registers per invocation.
    pub estimated_live_registers: u32,
    /// Total `@workgroup_var` bytes referenced by this pass.
    pub workgroup_shared_bytes: u32,
    /// Estimated SM wave/thread occupancy in `[0.0, 1.0]`.
    pub estimated_occupancy: f32,
    /// Number of pruned (unreferenced) SoA vertex columns recorded on the module.
    pub pruned_columns: usize,
    /// Bytes saved per vertex by pruning unreferenced SoA columns.
    pub pruned_bytes_saved_per_vertex: u64,
    /// Estimated host<->device bytes transferred for this dispatch.
    pub host_device_transfer_bytes: u64,
    /// Estimated invocation count where GPU dispatch breaks even with CPU execution.
    pub breakeven_dispatch_invocations: u64,
    /// Estimated memory phase duration (ns).
    pub est_memory_ns: f64,
    /// Estimated compute/ALU+SFU phase duration (ns).
    pub est_compute_ns: f64,
    /// Estimated texture phase duration (ns).
    pub est_texture_ns: f64,
    /// Estimated host<->device transfer duration (ns).
    pub est_transfer_ns: f64,
    /// Estimated total pass duration (ns, max of pipe stages + transfer/overhead).
    pub est_total_ns: f64,
    /// Primary predicted bottleneck.
    pub bottleneck: GpuBottleneckKind,
    /// Optional measured GPU duration from hardware timestamp queries (nanoseconds).
    pub measured_gpu_ns: Option<u64>,
}

/// Module-level static cost analysis report spanning all `@gpu` entry points.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuCostReport {
    /// Logical module name.
    pub module_name: String,
    /// Always `true` for static cost analysis outputs.
    pub is_estimate: bool,
    /// Per-pass estimates in declaration order.
    pub passes: Vec<GpuPassCost>,
}

impl GpuCostReport {
    /// Return passes ordered from highest estimated duration (or measured time if attached) to lowest.
    pub fn rank_bottlenecks(&self) -> Vec<&GpuPassCost> {
        let mut ranked: Vec<&GpuPassCost> = self.passes.iter().collect();
        ranked.sort_by(|a, b| {
            let ta = a.measured_gpu_ns.map_or(a.est_total_ns, |ns| ns as f64);
            let tb = b.measured_gpu_ns.map_or(b.est_total_ns, |ns| ns as f64);
            tb.total_cmp(&ta).then_with(|| a.pass_name.cmp(&b.pass_name))
        });
        ranked
    }

    /// Attach a hardware timestamp query measurement (in nanoseconds) to a named pass.
    pub fn attach_timestamp_ns(&mut self, pass_name: &str, measured_gpu_ns: u64) -> bool {
        if let Some(pass) = self.passes.iter_mut().find(|p| p.pass_name == pass_name) {
            pass.measured_gpu_ns = Some(measured_gpu_ns);
            return true;
        }
        false
    }

    /// Serialize this report to self-contained JSON tagging all static fields as estimates.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\"module\":");
        push_json_str(&mut out, &self.module_name);
        let _ = write!(out, ",\"estimate\":{},\"passes\":[", self.is_estimate);
        for (i, p) in self.rank_bottlenecks().into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"pass\":");
            push_json_str(&mut out, &p.pass_name);
            out.push_str(",\"stage\":");
            push_json_str(&mut out, p.stage);
            let _ = write!(
                out,
                ",\"estimate\":true,\"invocations\":{},\"memory_read_bytes_per_invocation\":{},\"memory_write_bytes_per_invocation\":{},\"uniform_read_bytes_per_invocation\":{},\"arithmetic_ops\":{},\"transcendental_ops\":{},\"texture_sample_ops\":{},\"barrier_ops\":{},\"estimated_live_registers\":{},\"workgroup_shared_bytes\":{},\"estimated_occupancy\":{:.3},\"pruned_columns\":{},\"pruned_bytes_saved_per_vertex\":{},\"host_device_transfer_bytes\":{},\"breakeven_dispatch_invocations\":{},\"est_memory_ns\":{:.1},\"est_compute_ns\":{:.1},\"est_texture_ns\":{:.1},\"est_transfer_ns\":{:.1},\"est_total_ns\":{:.1},\"bottleneck\":",
                p.invocations,
                p.memory_read_bytes_per_invocation,
                p.memory_write_bytes_per_invocation,
                p.uniform_read_bytes_per_invocation,
                p.arithmetic_ops,
                p.transcendental_ops,
                p.texture_sample_ops,
                p.barrier_ops,
                p.estimated_live_registers,
                p.workgroup_shared_bytes,
                p.estimated_occupancy,
                p.pruned_columns,
                p.pruned_bytes_saved_per_vertex,
                p.host_device_transfer_bytes,
                p.breakeven_dispatch_invocations,
                p.est_memory_ns,
                p.est_compute_ns,
                p.est_texture_ns,
                p.est_transfer_ns,
                p.est_total_ns,
            );
            push_json_str(&mut out, p.bottleneck.as_str());
            out.push_str(",\"measured_gpu_ns\":");
            match p.measured_gpu_ns {
                Some(ns) => {
                    let _ = write!(out, "{ns}");
                }
                None => out.push_str("null"),
            }
            out.push('}');
        }
        out.push_str("]}");
        out
    }

    /// Render a compact aligned human-readable bottleneck table.
    pub fn render_table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "GPU Cost Estimate (module: {}, static estimate=true)",
            self.module_name
        );
        let _ = writeln!(
            out,
            "{:<22} {:<8} {:>9} {:>8} {:>8} {:>6} {:>6} {:>10} {:>10} {:<17} {:>10}",
            "PASS",
            "STAGE",
            "MEM(B/t)",
            "ALU",
            "SFU",
            "TEX",
            "OCC",
            "EST(us)",
            "BREAKEVN",
            "BOTTLENECK",
            "MEAS(us)"
        );
        for p in self.rank_bottlenecks() {
            let mem = p.memory_read_bytes_per_invocation + p.memory_write_bytes_per_invocation;
            let meas = p
                .measured_gpu_ns
                .map_or_else(|| "-".to_string(), |ns| format!("{:.1}", ns as f64 / 1000.0));
            let _ = writeln!(
                out,
                "{:<22} {:<8} {:>9} {:>8} {:>8} {:>6} {:>5.0}% {:>10.1} {:>10} {:<17} {:>10}",
                p.pass_name,
                p.stage,
                mem,
                p.arithmetic_ops,
                p.transcendental_ops,
                p.texture_sample_ops,
                p.estimated_occupancy * 100.0,
                p.est_total_ns / 1000.0,
                p.breakeven_dispatch_invocations,
                p.bottleneck.as_str(),
                meas
            );
        }
        out
    }
}

/// Analyze every `@gpu` entry point in `module` using static estimates from `config`.
pub fn analyze_gpu_cost(module: &GpuModule, config: &GpuCostConfig) -> GpuCostReport {
    let (pruned_columns, pruned_bytes_saved_per_vertex) = module
        .soa_vertex_columns
        .iter()
        .filter(|c| !c.referenced)
        .fold((0usize, 0u64), |(n, bytes), col| {
            (n + 1, bytes + u64::from(type_scalar_bytes(module, &col.elem_ty)))
        });

    let mut passes = Vec::new();
    for (idx, func) in module.functions.iter().enumerate() {
        let Some(stage) = func.stage else {
            continue;
        };
        let fid = GpuFuncId(idx as u32);
        let stage_name = match stage {
            GpuStage::Vertex => "vertex",
            GpuStage::Fragment => "fragment",
            GpuStage::Compute => "compute",
        };
        let mut acc = PassCounters::default();
        let mut visited = BTreeSet::new();
        let mut local_types = HashMap::new();
        walk_function(
            module,
            fid,
            func,
            config.loop_trip_estimate.max(1),
            1,
            &mut acc,
            &mut visited,
            &mut local_types,
            0,
        );

        let used_globals = referenced_globals_from(module, vec![fid]);
        let mut workgroup_shared_bytes = 0u32;
        let mut transfer_bytes = 0u64;
        for gid in &used_globals {
            let Some(g) = module.globals.get(gid.0 as usize) else {
                continue;
            };
            match g.space {
                GpuAddressSpace::WorkGroup => {
                    let sz = compute_type_layout(module, &g.ty, LayoutRule::Std430)
                        .ok()
                        .and_then(|l| l.size)
                        .unwrap_or(0);
                    workgroup_shared_bytes = workgroup_shared_bytes.saturating_add(sz);
                }
                GpuAddressSpace::Uniform => {
                    let sz = compute_type_layout(module, &g.ty, LayoutRule::Std140)
                        .ok()
                        .and_then(|l| l.size)
                        .unwrap_or(16);
                    transfer_bytes = transfer_bytes.saturating_add(u64::from(sz));
                }
                GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite => {
                    let elem = storage_elem_bytes(module, &g.ty);
                    let rw_mult = if g.space == GpuAddressSpace::StorageReadWrite {
                        2
                    } else {
                        1
                    };
                    transfer_bytes = transfer_bytes
                        .saturating_add(config.invocation_count.saturating_mul(elem).saturating_mul(rw_mult));
                }
                GpuAddressSpace::Handle => {}
            }
        }

        let estimated_live_registers = acc.peak_regs.max(8);
        let wg_threads = func
            .workgroup_size
            .map(|w| w[0].saturating_mul(w[1]).saturating_mul(w[2]).max(1))
            .unwrap_or(64);
        let regs_per_wg = estimated_live_registers.saturating_mul(wg_threads).max(1);
        let max_wg_by_regs = config.max_regs_per_sm / regs_per_wg;
        let max_wg_by_shared = config
            .max_shared_per_sm
            .checked_div(workgroup_shared_bytes)
            .unwrap_or(u32::MAX);
        let max_wg_by_threads = (config.max_threads_per_sm / wg_threads).max(1);
        let active_wgs = max_wg_by_regs.min(max_wg_by_shared).min(max_wg_by_threads);
        let estimated_occupancy =
            ((active_wgs.saturating_mul(wg_threads)) as f32 / config.max_threads_per_sm.max(1) as f32)
                .clamp(0.0, 1.0);
        // Low occupancy degrades effective throughput of latency-sensitive memory/ALU stages.
        let occ_penalty = (1.0 / estimated_occupancy.max(0.125)) as f64 * 0.5 + 0.5;

        let n = config.invocation_count.max(1) as f64;
        let mem_bytes_per_inv = acc
            .mem_read_bytes
            .saturating_add(acc.mem_write_bytes)
            .saturating_add(acc.uniform_read_bytes);
        let est_memory_ns = (n * mem_bytes_per_inv as f64 / config.gpu_mem_bandwidth_bps.max(1.0))
            * 1.0e9
            * occ_penalty;
        let est_alu_ns = (n * acc.arith_ops as f64 / config.gpu_alu_ops_per_s.max(1.0)) * 1.0e9;
        let est_sfu_ns =
            (n * acc.transcendental_ops as f64 / config.gpu_sfu_ops_per_s.max(1.0)) * 1.0e9;
        let est_compute_ns = (est_alu_ns + est_sfu_ns) * occ_penalty;
        let est_texture_ns =
            (n * acc.texture_ops as f64 / config.gpu_tex_samples_per_s.max(1.0)) * 1.0e9;
        let est_transfer_ns =
            (transfer_bytes as f64 / config.transfer_bandwidth_bps.max(1.0)) * 1.0e9;

        let pipe_max = est_memory_ns.max(est_compute_ns).max(est_texture_ns);
        let est_total_ns = pipe_max + est_transfer_ns * 0.25 + config.dispatch_overhead_ns;

        let bottleneck = if estimated_occupancy <= 0.25
            && (acc.peak_regs >= 96 || workgroup_shared_bytes >= config.max_shared_per_sm / 2)
        {
            GpuBottleneckKind::OccupancyLimited
        } else if est_transfer_ns > pipe_max * 1.5 && transfer_bytes > 0 {
            GpuBottleneckKind::TransferBound
        } else if est_texture_ns >= est_memory_ns && est_texture_ns >= est_compute_ns && acc.texture_ops > 0 {
            GpuBottleneckKind::TextureBound
        } else if est_memory_ns >= est_compute_ns * 1.25 {
            GpuBottleneckKind::MemoryBound
        } else if est_compute_ns >= est_memory_ns * 1.25 {
            GpuBottleneckKind::ComputeBound
        } else {
            GpuBottleneckKind::Balanced
        };

        // Break-even invocations: dispatch_overhead / (cpu_time_per_inv - gpu_time_per_inv).
        let cpu_ns_per_inv = ((acc.arith_ops as f64 + acc.transcendental_ops as f64 * 8.0)
            / config.cpu_alu_ops_per_s.max(1.0))
            * 1.0e9
            + (mem_bytes_per_inv as f64 / 40.0e9) * 1.0e9;
        let gpu_ns_per_inv = (est_memory_ns.max(est_compute_ns).max(est_texture_ns) / n)
            + (transfer_bytes as f64 / n / config.transfer_bandwidth_bps.max(1.0)) * 1.0e9 * 0.25;
        let delta = cpu_ns_per_inv - gpu_ns_per_inv;
        let breakeven_dispatch_invocations = if delta <= 0.0 {
            u64::MAX
        } else {
            (config.dispatch_overhead_ns / delta).ceil().max(1.0) as u64
        };

        passes.push(GpuPassCost {
            pass_name: func.name.clone(),
            stage: stage_name,
            is_estimate: true,
            invocations: config.invocation_count,
            memory_read_bytes_per_invocation: acc.mem_read_bytes,
            memory_write_bytes_per_invocation: acc.mem_write_bytes,
            uniform_read_bytes_per_invocation: acc.uniform_read_bytes,
            arithmetic_ops: acc.arith_ops,
            transcendental_ops: acc.transcendental_ops,
            texture_sample_ops: acc.texture_ops,
            barrier_ops: acc.barrier_ops,
            estimated_live_registers,
            workgroup_shared_bytes,
            estimated_occupancy,
            pruned_columns,
            pruned_bytes_saved_per_vertex,
            host_device_transfer_bytes: transfer_bytes,
            breakeven_dispatch_invocations,
            est_memory_ns,
            est_compute_ns,
            est_texture_ns,
            est_transfer_ns,
            est_total_ns,
            bottleneck,
            measured_gpu_ns: None,
        });
    }

    GpuCostReport {
        module_name: module.name.clone(),
        is_estimate: true,
        passes,
    }
}

#[derive(Default)]
struct PassCounters {
    mem_read_bytes: u64,
    mem_write_bytes: u64,
    uniform_read_bytes: u64,
    arith_ops: u64,
    transcendental_ops: u64,
    texture_ops: u64,
    barrier_ops: u64,
    live_regs: u32,
    peak_regs: u32,
}

impl PassCounters {
    fn add_regs(&mut self, regs: u32) {
        self.live_regs = self.live_regs.saturating_add(regs);
        self.peak_regs = self.peak_regs.max(self.live_regs);
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_function(
    module: &GpuModule,
    fid: GpuFuncId,
    func: &GpuFunction,
    loop_trip: u64,
    mult: u64,
    acc: &mut PassCounters,
    visited: &mut BTreeSet<GpuFuncId>,
    local_types: &mut HashMap<u32, GpuType>,
    depth: u32,
) {
    if depth > 32 {
        return;
    }
    let saved_regs = acc.live_regs;
    for p in &func.params {
        acc.add_regs(type_scalar_slots(module, &p.ty));
    }
    walk_stmts(module, fid, func, &func.body, loop_trip, mult, acc, visited, local_types, depth);
    acc.live_regs = saved_regs;
}

#[allow(clippy::too_many_arguments)]
fn walk_stmts(
    module: &GpuModule,
    fid: GpuFuncId,
    func: &GpuFunction,
    stmts: &[GpuStmt],
    loop_trip: u64,
    mult: u64,
    acc: &mut PassCounters,
    visited: &mut BTreeSet<GpuFuncId>,
    local_types: &mut HashMap<u32, GpuType>,
    depth: u32,
) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { id, ty, init, .. } => {
                walk_expr(module, fid, func, init, loop_trip, mult, acc, visited, local_types, depth);
                local_types.insert(*id, ty.clone());
                acc.add_regs(type_scalar_slots(module, ty));
            }
            GpuStmt::Assign { target, value } => {
                walk_expr(module, fid, func, value, loop_trip, mult, acc, visited, local_types, depth);
                for proj in &target.projections {
                    if let GpuPlaceProj::Index(idx) = proj {
                        walk_expr(module, fid, func, idx, loop_trip, mult, acc, visited, local_types, depth);
                    }
                }
                if is_global_storage_write(module, fid, target) {
                    let bytes = estimate_place_bytes(module, func, target, local_types);
                    acc.mem_write_bytes = acc.mem_write_bytes.saturating_add(bytes.saturating_mul(mult));
                }
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                walk_expr(module, fid, func, cond, loop_trip, mult, acc, visited, local_types, depth);
                let saved = acc.live_regs;
                walk_stmts(module, fid, func, then_body, loop_trip, mult, acc, visited, local_types, depth);
                let then_peak = acc.peak_regs;
                acc.live_regs = saved;
                walk_stmts(module, fid, func, else_body, loop_trip, mult, acc, visited, local_types, depth);
                acc.peak_regs = acc.peak_regs.max(then_peak);
                acc.live_regs = saved;
            }
            GpuStmt::Loop { body, continuing } => {
                let inner = mult.saturating_mul(loop_trip);
                walk_stmts(module, fid, func, body, loop_trip, inner, acc, visited, local_types, depth);
                walk_stmts(module, fid, func, continuing, loop_trip, inner, acc, visited, local_types, depth);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    walk_stmts(module, fid, func, std::slice::from_ref(i.as_ref()), loop_trip, mult, acc, visited, local_types, depth);
                }
                let inner = mult.saturating_mul(loop_trip);
                walk_expr(module, fid, func, cond, loop_trip, inner, acc, visited, local_types, depth);
                walk_stmts(module, fid, func, body, loop_trip, inner, acc, visited, local_types, depth);
                if let Some(s) = step {
                    walk_stmts(module, fid, func, std::slice::from_ref(s.as_ref()), loop_trip, inner, acc, visited, local_types, depth);
                }
            }
            GpuStmt::Barrier { .. } | GpuStmt::Expr(GpuExpr::Barrier(_)) => {
                acc.barrier_ops = acc.barrier_ops.saturating_add(mult);
            }
            GpuStmt::Return(Some(e)) | GpuStmt::Expr(e) => {
                walk_expr(module, fid, func, e, loop_trip, mult, acc, visited, local_types, depth);
            }
            GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue | GpuStmt::Discard => {}
            GpuStmt::Atomic { target, value, compare, .. } => {
                walk_expr(module, fid, func, value, loop_trip, mult, acc, visited, local_types, depth);
                if let Some(c) = compare {
                    walk_expr(module, fid, func, c, loop_trip, mult, acc, visited, local_types, depth);
                }
                for proj in &target.projections {
                    if let GpuPlaceProj::Index(idx) = proj {
                        walk_expr(module, fid, func, idx, loop_trip, mult, acc, visited, local_types, depth);
                    }
                }
                acc.mem_write_bytes = acc.mem_write_bytes.saturating_add(4u64.saturating_mul(mult));
            }
            GpuStmt::TextureStore { coord, value, .. } => {
                walk_expr(module, fid, func, coord, loop_trip, mult, acc, visited, local_types, depth);
                walk_expr(module, fid, func, value, loop_trip, mult, acc, visited, local_types, depth);
                acc.texture_ops = acc.texture_ops.saturating_add(mult);
                acc.mem_write_bytes = acc.mem_write_bytes.saturating_add(16u64.saturating_mul(mult));
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    walk_expr(module, fid, func, p, loop_trip, mult, acc, visited, local_types, depth);
                }
                acc.arith_ops = acc.arith_ops.saturating_add(mult);
            }
            GpuStmt::SubgroupCollective { value, .. } => {
                walk_expr(module, fid, func, value, loop_trip, mult, acc, visited, local_types, depth);
                acc.arith_ops = acc.arith_ops.saturating_add(5u64.saturating_mul(mult));
            }
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                walk_expr(module, fid, func, value, loop_trip, mult, acc, visited, local_types, depth);
                if let Some(l) = lane_or_mask {
                    walk_expr(module, fid, func, l, loop_trip, mult, acc, visited, local_types, depth);
                }
                acc.arith_ops = acc.arith_ops.saturating_add(mult);
            }
            GpuStmt::MatrixUnitMulAdd { m, n, k, .. } => {
                let ops = u64::from(*m).saturating_mul(u64::from(*n)).saturating_mul(u64::from(*k)).saturating_mul(2);
                acc.arith_ops = acc.arith_ops.saturating_add(ops.saturating_mul(mult));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_expr(
    module: &GpuModule,
    fid: GpuFuncId,
    func: &GpuFunction,
    expr: &GpuExpr,
    loop_trip: u64,
    mult: u64,
    acc: &mut PassCounters,
    visited: &mut BTreeSet<GpuFuncId>,
    local_types: &mut HashMap<u32, GpuType>,
    depth: u32,
) {
    match expr {
        GpuExpr::Global(gid) => {
            if let Some(g) = module.globals.get(gid.0 as usize) {
                let bytes = storage_elem_bytes(module, &g.ty).saturating_mul(mult);
                match g.space {
                    GpuAddressSpace::Uniform => {
                        acc.uniform_read_bytes = acc.uniform_read_bytes.saturating_add(bytes);
                    }
                    GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite => {
                        acc.mem_read_bytes = acc.mem_read_bytes.saturating_add(bytes);
                    }
                    GpuAddressSpace::Handle | GpuAddressSpace::WorkGroup => {}
                }
            }
        }
        GpuExpr::Param(pidx) => {
            if module.storage_param_space(fid, *pidx).is_some() {
                if let Some(p) = func.params.get(*pidx as usize) {
                    let bytes = storage_elem_bytes(module, &p.ty).saturating_mul(mult);
                    acc.mem_read_bytes = acc.mem_read_bytes.saturating_add(bytes);
                }
            }
        }
        GpuExpr::Index { base, index } => {
            walk_expr(module, fid, func, base, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, index, loop_trip, mult, acc, visited, local_types, depth);
            acc.arith_ops = acc.arith_ops.saturating_add(mult);
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => {
            walk_expr(module, fid, func, base, loop_trip, mult, acc, visited, local_types, depth);
            if matches!(expr, GpuExpr::Unary { .. } | GpuExpr::Cast { .. } | GpuExpr::Bitcast { .. }) {
                acc.arith_ops = acc.arith_ops.saturating_add(mult);
            }
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            walk_expr(module, fid, func, lhs, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, rhs, loop_trip, mult, acc, visited, local_types, depth);
            let lanes = u64::from(expr_lanes(module, func, lhs, local_types));
            acc.arith_ops = acc.arith_ops.saturating_add(lanes.saturating_mul(mult));
        }
        GpuExpr::Math { func: math_fn, args } => {
            for a in args {
                walk_expr(module, fid, func, a, loop_trip, mult, acc, visited, local_types, depth);
            }
            let lanes = args
                .first()
                .map_or(1, |a| u64::from(expr_lanes(module, func, a, local_types)));
            if is_transcendental(*math_fn) {
                acc.transcendental_ops = acc
                    .transcendental_ops
                    .saturating_add(lanes.saturating_mul(mult));
            } else {
                acc.arith_ops = acc.arith_ops.saturating_add(lanes.saturating_mul(mult));
            }
        }
        GpuExpr::Sample { args, .. } => {
            for a in args {
                walk_expr(module, fid, func, a, loop_trip, mult, acc, visited, local_types, depth);
            }
            acc.texture_ops = acc.texture_ops.saturating_add(mult);
            acc.mem_read_bytes = acc.mem_read_bytes.saturating_add(16u64.saturating_mul(mult));
        }
        GpuExpr::Load { coord, level, .. } => {
            walk_expr(module, fid, func, coord, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, level, loop_trip, mult, acc, visited, local_types, depth);
            acc.texture_ops = acc.texture_ops.saturating_add(mult);
            acc.mem_read_bytes = acc.mem_read_bytes.saturating_add(16u64.saturating_mul(mult));
        }
        GpuExpr::Call { func: callee, args } => {
            for (i, a) in args.iter().enumerate() {
                // Passing a storage buffer into a helper parameter does not itself load data.
                if module.storage_param_space(*callee, i as u32).is_none() {
                    walk_expr(module, fid, func, a, loop_trip, mult, acc, visited, local_types, depth);
                }
            }
            if let Some(cf) = module.functions.get(callee.0 as usize) {
                if visited.insert(*callee) {
                    let mut inner_locals = HashMap::new();
                    walk_function(module, *callee, cf, loop_trip, mult, acc, visited, &mut inner_locals, depth + 1);
                    visited.remove(callee);
                }
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. } => {
            for a in args {
                walk_expr(module, fid, func, a, loop_trip, mult, acc, visited, local_types, depth);
            }
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                walk_expr(module, fid, func, c, loop_trip, mult, acc, visited, local_types, depth);
            }
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            walk_expr(module, fid, func, cond, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, then_val, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, else_val, loop_trip, mult, acc, visited, local_types, depth);
            acc.arith_ops = acc.arith_ops.saturating_add(mult);
        }
        GpuExpr::IfElse {
            cond,
            then_body,
            then_value,
            else_body,
            else_value,
            ..
        } => {
            walk_expr(module, fid, func, cond, loop_trip, mult, acc, visited, local_types, depth);
            walk_stmts(module, fid, func, then_body, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, then_value, loop_trip, mult, acc, visited, local_types, depth);
            walk_stmts(module, fid, func, else_body, loop_trip, mult, acc, visited, local_types, depth);
            walk_expr(module, fid, func, else_value, loop_trip, mult, acc, visited, local_types, depth);
        }
        GpuExpr::Barrier(_) => {
            acc.barrier_ops = acc.barrier_ops.saturating_add(mult);
        }
        GpuExpr::Literal(_) | GpuExpr::Local(_) | GpuExpr::Const(_) => {}
    }
}

fn is_transcendental(math_fn: GpuMathFn) -> bool {
    matches!(
        math_fn,
        GpuMathFn::Sin
            | GpuMathFn::Cos
            | GpuMathFn::Tan
            | GpuMathFn::Asin
            | GpuMathFn::Acos
            | GpuMathFn::Atan
            | GpuMathFn::Atan2
            | GpuMathFn::Hypot
            | GpuMathFn::Pow
            | GpuMathFn::Exp
            | GpuMathFn::Exp2
            | GpuMathFn::Log
            | GpuMathFn::Log2
            | GpuMathFn::Sqrt
            | GpuMathFn::InverseSqrt
            | GpuMathFn::Normalize
            | GpuMathFn::Refract
    )
}

fn is_global_storage_write(module: &GpuModule, fid: GpuFuncId, place: &GpuPlace) -> bool {
    match place.root {
        GpuPlaceRoot::Global(gid) => matches!(
            module.globals.get(gid.0 as usize).map(|g| g.space),
            Some(GpuAddressSpace::StorageReadWrite)
        ),
        GpuPlaceRoot::Param(pidx) => {
            module.storage_param_space(fid, pidx) == Some(GpuAddressSpace::StorageReadWrite)
        }
        GpuPlaceRoot::Local(_) => false,
    }
}

fn estimate_place_bytes(
    module: &GpuModule,
    func: &GpuFunction,
    place: &GpuPlace,
    local_types: &HashMap<u32, GpuType>,
) -> u64 {
    let mut ty = match place.root {
        GpuPlaceRoot::Global(gid) => match module.globals.get(gid.0 as usize) {
            Some(g) => g.ty.clone(),
            None => return 4,
        },
        GpuPlaceRoot::Param(i) => match func.params.get(i as usize) {
            Some(p) => p.ty.clone(),
            None => return 4,
        },
        GpuPlaceRoot::Local(id) => match local_types.get(&id) {
            Some(t) => t.clone(),
            None => return 4,
        },
    };
    for proj in &place.projections {
        ty = match (proj, ty) {
            (GpuPlaceProj::Index(_), GpuType::Array { elem, .. })
            | (GpuPlaceProj::Index(_), GpuType::RuntimeArray { elem }) => *elem,
            (GpuPlaceProj::Index(_), GpuType::Vector { scalar, .. }) => GpuType::Scalar(scalar),
            (GpuPlaceProj::Field(idx), GpuType::Struct(sid)) => module
                .structs
                .get(sid.0 as usize)
                .and_then(|s| s.fields.get(*idx as usize))
                .map_or_else(GpuType::f32, |f| f.ty.clone()),
            (_, other) => other,
        };
    }
    u64::from(type_scalar_bytes(module, &ty))
}

fn storage_elem_bytes(module: &GpuModule, ty: &GpuType) -> u64 {
    match ty {
        GpuType::RuntimeArray { elem } => u64::from(type_scalar_bytes(module, elem)),
        other => u64::from(type_scalar_bytes(module, other)),
    }
}

fn type_scalar_bytes(module: &GpuModule, ty: &GpuType) -> u32 {
    type_scalar_slots(module, ty).saturating_mul(4)
}

fn type_scalar_slots(module: &GpuModule, ty: &GpuType) -> u32 {
    match ty {
        GpuType::Unit | GpuType::Texture(_) | GpuType::Sampler { .. } => 0,
        GpuType::Scalar(_) | GpuType::Atomic(_) => 1,
        GpuType::Vector { size, .. } => size.count(),
        GpuType::Matrix { cols, rows } => cols.count().saturating_mul(rows.count()),
        GpuType::Array { elem, len } => type_scalar_slots(module, elem).saturating_mul(*len),
        GpuType::RuntimeArray { elem } => type_scalar_slots(module, elem),
        GpuType::Struct(sid) => module
            .structs
            .get(sid.0 as usize)
            .map_or(1, |s| s.fields.iter().map(|f| type_scalar_slots(module, &f.ty)).sum()),
    }
}

fn expr_lanes(
    module: &GpuModule,
    func: &GpuFunction,
    expr: &GpuExpr,
    local_types: &HashMap<u32, GpuType>,
) -> u32 {
    match expr {
        GpuExpr::VectorCompose { size, .. } => size.count(),
        GpuExpr::Swizzle { components, .. } => components.len() as u32,
        GpuExpr::Local(id) => local_types
            .get(id)
            .map_or(1, |t| type_scalar_slots(module, t).max(1)),
        GpuExpr::Param(i) => func
            .params
            .get(*i as usize)
            .map_or(1, |p| type_scalar_slots(module, &p.ty).max(1)),
        _ => 1,
    }
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
