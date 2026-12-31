//! Unified source-span performance explanation, 5-view replayable profiling,
//! budget checking, byte reconciliation, and counterfactual change verification.
//!
//! Strictly separates static `predicted` estimates (`is_estimate: true`) from
//! observed `measured` counters (`available: false` when absent). Never
//! fabricates hardware counters and rejects hard budgets whose evidence is
//! missing or estimate-only.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::Instant;

use slime_diagnostics::{FileId, SourceMap};
use slime_gpu::{analyze_gpu_cost, GpuCostConfig, GpuModule};
use slime_llvm::{emit::llvm_type_size_align, OptLevel, Target, TargetCpu};
use slime_mir::no_alloc::table_new_may_allocate;
use slime_mir::{
    Function, MirIntrinsic, Module as MirModule, Operand, Place, Projection, Rvalue, Span,
    Statement, Terminator, Type,
};
use slime_pkg::sha256_hex;
use slime_replay::mini_json::{parse as parse_json, Json};
use slime_replay::observability::load_recording_archive;
use slime_replay::profiler::{
    profile_report, verify_change, CauseKind, ProfileReport, ProfileTrace, ProfileView,
};
use slime_vm::Vm;

use crate::codegen_explain::{
    analyze_codegen, load_program, opt_str_json, opt_u32_json, q, CodegenArgs,
    CodegenExplainReport, ExplainTarget, LlvmCodegenReport,
};
use crate::native_output::provenance::COMPILER_CONTENT_SHA256;

/// GPU/device selector symbols forbidden in CPU-only library artifacts.
const GPU_DEVICE_SELECTOR_PATTERNS: &[&str] = &[
    "MTLCreateSystemDefaultDevice",
    "MTLCopyAllDevices",
    "vkCreateInstance",
    "vkEnumeratePhysicalDevices",
    "D3D12CreateDevice",
    "slime_select_device",
    "slime_choose_device",
    "slime_device_select",
    "slime_gpu_init",
    "slime_gpu_create",
    "slime_gpu_dispatch",
    "slime_gpu_readback",
    "__slime_gpu_",
    "wgpuInstanceCreate",
    "wgpuAdapterRequest",
    "NativeGpuDriver",
];

/// Source location with 1-based line and column and optional source line snippet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpanLoc {
    pub file: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    pub snippet: Option<String>,
}

impl SpanLoc {
    pub(crate) fn from_span(sources: &SourceMap, span: Span) -> Self {
        if span.is_synthetic() {
            return Self::default();
        }
        let Some(sf) = sources.get(FileId(span.file)) else {
            return Self::default();
        };
        let lc = sf.line_col(span.start);
        let snippet = sf
            .source()
            .lines()
            .nth(lc.line.saturating_sub(1))
            .map(|l| l.trim().to_owned());
        Self {
            file: Some(sf.name().to_owned()),
            line: Some(lc.line as u32),
            col: Some(lc.column as u32),
            snippet,
        }
    }

    pub(crate) fn display_short(&self) -> String {
        match (&self.file, self.line, self.col) {
            (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c}"),
            (Some(f), Some(l), None) => format!("{f}:{l}"),
            (None, Some(l), _) => format!("line {l}"),
            _ => "synthetic".to_owned(),
        }
    }

    pub(crate) fn to_json(&self) -> String {
        format!(
            r#"{{"file":{},"line":{},"col":{},"snippet":{}}}"#,
            opt_str_json(self.file.as_deref()),
            opt_u32_json(self.line),
            opt_u32_json(self.col),
            opt_str_json(self.snippet.as_deref()),
        )
    }
}

/// Deterministic build provenance linking every report to its exact compiler and input bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BuildInfo {
    pub compiler_version: String,
    pub compiler_content_sha256: String,
    pub source_sha256: Option<String>,
    pub target_triple: String,
    pub resolved_cpu: String,
    pub opt_level: String,
    pub profile: String,
}

impl BuildInfo {
    pub(crate) fn for_codegen(
        sources: &SourceMap,
        target: ExplainTarget,
        llvm: Option<&LlvmCodegenReport>,
    ) -> Self {
        let mut digest_input = Vec::new();
        for id in 0..u32::MAX {
            let Some(sf) = sources.get(FileId(id)) else {
                break;
            };
            digest_input.extend_from_slice(sf.name().as_bytes());
            digest_input.push(0);
            digest_input.extend_from_slice(sf.source().as_bytes());
            digest_input.push(0);
        }
        let source_sha256 = (!digest_input.is_empty()).then(|| sha256_hex(&digest_input));
        let (target_triple, resolved_cpu, opt_level) = match llvm {
            Some(l) => (
                if target == ExplainTarget::Web {
                    "wasm32-unknown-unknown".to_owned()
                } else {
                    std::env::consts::ARCH.to_owned()
                },
                l.resolved_cpu.clone(),
                l.opt_level.clone(),
            ),
            None => (
                if target == ExplainTarget::Gpu {
                    "gpu-naga".to_owned()
                } else if target == ExplainTarget::Web {
                    "wasm32-unknown-unknown".to_owned()
                } else {
                    std::env::consts::ARCH.to_owned()
                },
                "unspecified".to_owned(),
                "unspecified".to_owned(),
            ),
        };
        let profile = if opt_level == "-O0" { "dev" } else { "release" }.to_owned();
        Self {
            compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            compiler_content_sha256: COMPILER_CONTENT_SHA256.to_owned(),
            source_sha256,
            target_triple,
            resolved_cpu,
            opt_level,
            profile,
        }
    }

    pub(crate) fn for_input_bytes(bytes: &[u8]) -> Self {
        Self {
            compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            compiler_content_sha256: COMPILER_CONTENT_SHA256.to_owned(),
            source_sha256: Some(sha256_hex(bytes)),
            target_triple: std::env::consts::ARCH.to_owned(),
            resolved_cpu: "recording".to_owned(),
            opt_level: "recorded".to_owned(),
            profile: "recorded".to_owned(),
        }
    }

    pub(crate) fn to_json(&self) -> String {
        format!(
            r#"{{"compiler_version":{},"compiler_content_sha256":{},"source_sha256":{},"target_triple":{},"resolved_cpu":{},"opt_level":{},"profile":{}}}"#,
            q(&self.compiler_version),
            q(&self.compiler_content_sha256),
            opt_str_json(self.source_sha256.as_deref()),
            q(&self.target_triple),
            q(&self.resolved_cpu),
            q(&self.opt_level),
            q(&self.profile),
        )
    }
}

/// Source-attributed explicit or hidden clone site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CloneSite {
    pub loc: SpanLoc,
    pub block_id: u32,
    pub in_loop: bool,
    pub kind: &'static str,
    pub explicit: bool,
    pub target_type: String,
    pub estimated_bytes: Option<u32>,
    pub call_chain: Vec<String>,
}

/// Source-attributed synchronization operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncSite {
    pub loc: SpanLoc,
    pub block_id: u32,
    pub in_loop: bool,
    pub kind: &'static str,
    pub detail: String,
}

/// Source-attributed host<->device transfer or readback site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransferSite {
    pub loc: SpanLoc,
    pub block_id: u32,
    pub in_loop: bool,
    pub direction: &'static str,
    pub kind: &'static str,
    pub full_readback: bool,
    pub detail: String,
    pub estimated_bytes: Option<u64>,
}

/// Source-attributed MIR allocation site with loop flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AllocSpanSite {
    pub loc: SpanLoc,
    pub block_id: u32,
    pub in_loop: bool,
    pub kind: String,
}

/// Device-selector scan distinguishing GPU selectors from CPU SIMD dispatchers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DeviceSelectorReport {
    pub present: bool,
    pub gpu_symbols: Vec<String>,
    pub cpu_simd_dispatch_symbols: Vec<String>,
}

impl DeviceSelectorReport {
    pub(crate) fn to_json(&self) -> String {
        let gpu = self.gpu_symbols.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
        let cpu = self
            .cpu_simd_dispatch_symbols
            .iter()
            .map(|s| q(s))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"present":{},"gpu_symbols":[{gpu}],"cpu_simd_dispatch_symbols":[{cpu}]}}"#,
            self.present
        )
    }
}

/// Combined MIR source-span facts reused by `codegen_explain` and `perf_explain`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MirSpanFacts {
    pub loop_block_count: usize,
    pub clones: Vec<CloneSite>,
    pub synchronization: Vec<SyncSite>,
    pub transfers: Vec<TransferSite>,
    pub allocs: Vec<AllocSpanSite>,
    pub has_gpu_capability: bool,
}

impl MirSpanFacts {
    pub(crate) fn hidden_clone_count(&self) -> usize {
        self.clones.iter().filter(|c| !c.explicit).count()
    }

    pub(crate) fn full_readback_count(&self) -> usize {
        self.transfers.iter().filter(|t| t.full_readback).count()
    }

    pub(crate) fn loop_alloc_count(&self) -> usize {
        self.allocs.iter().filter(|a| a.in_loop).count()
    }

    pub(crate) fn to_json(&self) -> String {
        let clones = self
            .clones
            .iter()
            .map(|c| {
                let chain = c.call_chain.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                format!(
                    r#"{{"loc":{},"block_id":{},"in_loop":{},"kind":{},"explicit":{},"target_type":{},"estimated_bytes":{},"call_chain":[{chain}]}}"#,
                    c.loc.to_json(),
                    c.block_id,
                    c.in_loop,
                    q(c.kind),
                    c.explicit,
                    q(&c.target_type),
                    opt_u32_json(c.estimated_bytes),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let sync = self
            .synchronization
            .iter()
            .map(|s| {
                format!(
                    r#"{{"loc":{},"block_id":{},"in_loop":{},"kind":{},"detail":{}}}"#,
                    s.loc.to_json(),
                    s.block_id,
                    s.in_loop,
                    q(s.kind),
                    q(&s.detail),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let xfers = self
            .transfers
            .iter()
            .map(|t| {
                format!(
                    r#"{{"loc":{},"block_id":{},"in_loop":{},"direction":{},"kind":{},"full_readback":{},"detail":{},"estimated_bytes":{}}}"#,
                    t.loc.to_json(),
                    t.block_id,
                    t.in_loop,
                    q(t.direction),
                    q(t.kind),
                    t.full_readback,
                    q(&t.detail),
                    t.estimated_bytes.map_or_else(|| "null".to_owned(), |n| n.to_string()),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let allocs = self
            .allocs
            .iter()
            .map(|a| {
                format!(
                    r#"{{"loc":{},"block_id":{},"in_loop":{},"kind":{}}}"#,
                    a.loc.to_json(),
                    a.block_id,
                    a.in_loop,
                    q(&a.kind),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"loop_block_count":{},"hidden_clone_count":{},"full_readback_count":{},"loop_alloc_count":{},"has_gpu_capability":{},"clones":[{clones}],"synchronization":[{sync}],"transfers":[{xfers}],"allocs":[{allocs}]}}"#,
            self.loop_block_count,
            self.hidden_clone_count(),
            self.full_readback_count(),
            self.loop_alloc_count(),
            self.has_gpu_capability,
        )
    }
}

/// Independent transfer and residency counters from runtime execution or capture JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TransferTotals {
    pub initial_upload_bytes: u64,
    pub per_frame_upload_bytes: u64,
    pub explicit_readback_bytes: u64,
    pub implicit_full_readback_bytes: u64,
    pub host_copy_bytes: u64,
    pub device_copy_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub resident_peak_bytes: u64,
    pub total_allocations: u64,
    pub loop_allocations: u64,
    pub barriers_executed: u64,
    pub dispatches_executed: u64,
}

impl TransferTotals {
    pub(crate) fn total_readback_bytes(&self) -> u64 {
        self.explicit_readback_bytes
            .saturating_add(self.implicit_full_readback_bytes)
    }

    pub(crate) fn total_transfer_bytes(&self) -> u64 {
        self.initial_upload_bytes
            .saturating_add(self.per_frame_upload_bytes)
            .saturating_add(self.explicit_readback_bytes)
            .saturating_add(self.implicit_full_readback_bytes)
            .saturating_add(self.host_copy_bytes)
            .saturating_add(self.device_copy_bytes)
    }

    fn as_byte_map(&self) -> BTreeMap<&'static str, u64> {
        let mut m = BTreeMap::new();
        m.insert("initial_upload_bytes", self.initial_upload_bytes);
        m.insert("per_frame_upload_bytes", self.per_frame_upload_bytes);
        m.insert("explicit_readback_bytes", self.explicit_readback_bytes);
        m.insert("implicit_full_readback_bytes", self.implicit_full_readback_bytes);
        m.insert("host_copy_bytes", self.host_copy_bytes);
        m.insert("device_copy_bytes", self.device_copy_bytes);
        m.insert("total_readback_bytes", self.total_readback_bytes());
        m.insert("total_transfer_bytes", self.total_transfer_bytes());
        m
    }

    fn from_json(j: &Json) -> Result<Self, String> {
        let req_u64 = |key: &str| -> Result<u64, String> {
            match j.get(key) {
                None | Some(Json::Null) => Ok(0),
                Some(v) => v.as_u64().ok_or_else(|| {
                    format!("transfer counter `{key}` must be a non-negative integer")
                }),
            }
        };
        Ok(Self {
            initial_upload_bytes: req_u64("initial_upload_bytes")?,
            per_frame_upload_bytes: req_u64("per_frame_upload_bytes")?,
            explicit_readback_bytes: req_u64("explicit_readback_bytes")?,
            implicit_full_readback_bytes: req_u64("implicit_full_readback_bytes")?,
            host_copy_bytes: req_u64("host_copy_bytes")?,
            device_copy_bytes: req_u64("device_copy_bytes")?,
            scratch_peak_bytes: req_u64("scratch_peak_bytes")?,
            resident_peak_bytes: req_u64("resident_peak_bytes")?,
            total_allocations: req_u64("total_allocations")?,
            loop_allocations: req_u64("loop_allocations")?,
            barriers_executed: req_u64("barriers_executed")?,
            dispatches_executed: req_u64("dispatches_executed")?,
        })
    }

    fn to_json(&self) -> String {
        format!(
            r#"{{"initial_upload_bytes":{},"per_frame_upload_bytes":{},"explicit_readback_bytes":{},"implicit_full_readback_bytes":{},"host_copy_bytes":{},"device_copy_bytes":{},"total_readback_bytes":{},"total_transfer_bytes":{},"scratch_peak_bytes":{},"resident_peak_bytes":{},"total_allocations":{},"loop_allocations":{},"barriers_executed":{},"dispatches_executed":{}}}"#,
            self.initial_upload_bytes,
            self.per_frame_upload_bytes,
            self.explicit_readback_bytes,
            self.implicit_full_readback_bytes,
            self.host_copy_bytes,
            self.device_copy_bytes,
            self.total_readback_bytes(),
            self.total_transfer_bytes(),
            self.scratch_peak_bytes,
            self.resident_peak_bytes,
            self.total_allocations,
            self.loop_allocations,
            self.barriers_executed,
            self.dispatches_executed,
        )
    }
}

/// One byte reconciliation discrepancy against an independent counter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReconciliationMismatch {
    pub counter: String,
    pub reported: u64,
    pub independent: u64,
}

/// Reconciliation result comparing reported byte totals with independent counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconciliationReport {
    pub checked: bool,
    pub ok: bool,
    pub mismatches: Vec<ReconciliationMismatch>,
}

impl ReconciliationReport {
    fn to_json(&self) -> String {
        let mm = self
            .mismatches
            .iter()
            .map(|m| {
                format!(
                    r#"{{"counter":{},"reported":{},"independent":{}}}"#,
                    q(&m.counter),
                    m.reported,
                    m.independent,
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"checked":{},"ok":{},"mismatches":[{mm}]}}"#,
            self.checked, self.ok
        )
    }
}

/// Observed source-attributed runtime event in a capture JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ObservedEvent {
    pub loc: SpanLoc,
    pub kind: String,
    pub bytes: u64,
    pub in_loop: bool,
    pub detail: String,
}

/// Observed buffer residency state from a resident backend or capture JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResidencyEntry {
    pub slot: String,
    pub version: u64,
    pub bytes: u64,
    pub status: String,
    pub uploads: u64,
    pub readbacks: u64,
    pub evictions: u64,
    pub direct_render_binding: bool,
}

/// Route decision alternative parsed from a G08 `Decision::to_json()` record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RouteAlternative {
    pub route: String,
    pub selected: bool,
    pub legal: bool,
    pub total_ns: Option<u64>,
    pub uploads: Option<u64>,
    pub total_nj: Option<u64>,
    pub codes: Vec<String>,
}

/// Route selection report from G08 `Decision`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacementReport {
    pub route: String,
    pub reason: String,
    pub total_ns: u64,
    pub replay: String,
    pub alternatives: Vec<RouteAlternative>,
}

impl PlacementReport {
    fn to_json(&self) -> String {
        let alts = self
            .alternatives
            .iter()
            .map(|a| {
                let codes = a.codes.iter().map(|c| q(c)).collect::<Vec<_>>().join(",");
                format!(
                    r#"{{"route":{},"selected":{},"legal":{},"total_ns":{},"uploads":{},"total_nj":{},"codes":[{codes}]}}"#,
                    q(&a.route),
                    a.selected,
                    a.legal,
                    a.total_ns.map_or_else(|| "null".to_owned(), |n| n.to_string()),
                    a.uploads.map_or_else(|| "null".to_owned(), |n| n.to_string()),
                    a.total_nj.map_or_else(|| "null".to_owned(), |n| n.to_string()),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"route":{},"reason":{},"total_ns":{},"replay":{},"alternatives":[{alts}]}}"#,
            q(&self.route),
            q(&self.reason),
            self.total_ns,
            q(&self.replay),
        )
    }
}

/// Hard budget specification (`KEY=LIMIT`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BudgetSpec {
    pub key: String,
    pub limit: f64,
}

impl BudgetSpec {
    fn parse(raw: &str) -> Result<Self, String> {
        let (k, v) = raw
            .split_once('=')
            .ok_or_else(|| format!("invalid `--budget` `{raw}` (expected KEY=LIMIT)"))?;
        let key = k.trim();
        if key.is_empty() {
            return Err(format!("empty budget key in `{raw}`"));
        }
        let limit = v
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .ok_or_else(|| format!("invalid budget limit `{v}` for `{key}`"))?;
        Ok(Self {
            key: key.to_owned(),
            limit,
        })
    }
}

/// Evaluated hard budget status. Missing or estimate-only evidence fails closed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BudgetEval {
    pub key: String,
    pub limit: f64,
    pub observed: Option<f64>,
    pub status: &'static str,
    pub evidence_kind: &'static str,
    pub reason: String,
}

impl BudgetEval {
    pub(crate) fn to_json(&self) -> String {
        let obs = self
            .observed
            .map_or_else(|| "null".to_owned(), format_json_f64);
        format!(
            r#"{{"key":{},"limit":{},"observed":{obs},"status":{},"evidence_kind":{},"reason":{}}}"#,
            q(&self.key),
            format_json_f64(self.limit),
            q(self.status),
            q(self.evidence_kind),
            q(&self.reason),
        )
    }
}

/// Ranked root-cause suggestion combining 5-view profiler causes with G10 span/budget causes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnifiedSuggestion {
    pub cause: String,
    pub view: String,
    pub source: &'static str,
    pub target: String,
    pub loc: Option<SpanLoc>,
    pub score: f64,
    pub primary_metric: f64,
    pub evidence: String,
    pub recommended_change: String,
}

impl UnifiedSuggestion {
    fn to_json(&self) -> String {
        let loc_json = self
            .loc
            .as_ref()
            .map_or_else(|| "null".to_owned(), SpanLoc::to_json);
        format!(
            r#"{{"cause":{},"view":{},"source":{},"target":{},"loc":{loc_json},"score":{},"primary_metric":{},"evidence":{},"recommended_change":{}}}"#,
            q(&self.cause),
            q(&self.view),
            q(self.source),
            q(&self.target),
            format_json_f64(self.score),
            format_json_f64(self.primary_metric),
            q(&self.evidence),
            q(&self.recommended_change),
        )
    }
}

/// Parsed CLI options for `slime explain perf`.
#[derive(Clone, Debug)]
pub(crate) struct PerfArgs {
    pub input: String,
    pub func: Option<String>,
    pub target: ExplainTarget,
    pub opt: Option<OptLevel>,
    pub target_cpu: TargetCpu,
    pub simd128: Option<bool>,
    pub view: ProfileView,
    pub trace: Option<String>,
    pub compare: Option<String>,
    pub expect_cause: Option<String>,
    pub budgets: Vec<BudgetSpec>,
    pub independent_counters: Option<String>,
    pub artifact: Option<String>,
    pub run_vm: bool,
    pub json: bool,
}

impl PerfArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut input = None;
        let mut func = None;
        let mut target = ExplainTarget::Native;
        let mut opt = None;
        let mut target_cpu = None;
        let mut simd128 = None;
        let mut view = ProfileView::All;
        let mut trace = None;
        let mut compare = None;
        let mut expect_cause = None;
        let mut budgets = Vec::new();
        let mut independent_counters = None;
        let mut artifact = None;
        let mut run_vm = false;
        let mut json = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--fn" => {
                    i += 1;
                    func = Some(args.get(i).cloned().ok_or("missing value for `--fn`")?);
                }
                "--target" => {
                    i += 1;
                    let raw = args.get(i).ok_or("missing value for `--target`")?;
                    target = match raw.as_str() {
                        "native" => ExplainTarget::Native,
                        "web" | "wasm" => ExplainTarget::Web,
                        "gpu" => ExplainTarget::Gpu,
                        other => {
                            return Err(format!(
                                "unknown target `{other}` (expected native|web|gpu)"
                            ));
                        }
                    };
                }
                "--opt" => {
                    i += 1;
                    let raw = args.get(i).ok_or("missing value for `--opt`")?;
                    opt = Some(match raw.as_str() {
                        "speed" => OptLevel::O3,
                        "size" => OptLevel::Oz,
                        "none" => OptLevel::O0,
                        other => {
                            return Err(format!(
                                "unknown optimization `{other}` (expected speed|size|none)"
                            ));
                        }
                    });
                }
                "--target-cpu" => {
                    i += 1;
                    let raw = args.get(i).ok_or("missing value for `--target-cpu`")?;
                    target_cpu = Some(TargetCpu::parse(raw).map_err(|e| e.message)?);
                }
                "--simd128" => simd128 = Some(true),
                "--no-simd128" => simd128 = Some(false),
                "--view" => {
                    i += 1;
                    let raw = args.get(i).ok_or("missing value for `--view`")?;
                    view = ProfileView::parse(raw)?;
                }
                "--trace" => {
                    i += 1;
                    trace = Some(args.get(i).cloned().ok_or("missing value for `--trace`")?);
                }
                "--compare" => {
                    i += 1;
                    compare = Some(args.get(i).cloned().ok_or("missing value for `--compare`")?);
                }
                "--expect-cause" => {
                    i += 1;
                    expect_cause = Some(
                        args.get(i)
                            .cloned()
                            .ok_or("missing value for `--expect-cause`")?,
                    );
                }
                "--budget" => {
                    i += 1;
                    let raw = args.get(i).ok_or("missing value for `--budget`")?;
                    budgets.push(BudgetSpec::parse(raw)?);
                }
                "--independent-counters" => {
                    i += 1;
                    independent_counters = Some(
                        args.get(i)
                            .cloned()
                            .ok_or("missing value for `--independent-counters`")?,
                    );
                }
                "--artifact" => {
                    i += 1;
                    artifact = Some(args.get(i).cloned().ok_or("missing value for `--artifact`")?);
                }
                "--run" => run_vm = true,
                "--json" => json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime explain perf`"));
                }
                pos => {
                    if input.is_some() {
                        return Err(format!("unexpected extra argument `{pos}`"));
                    }
                    input = Some(pos.to_owned());
                }
            }
            i += 1;
        }
        if target_cpu.is_some() && target != ExplainTarget::Native {
            return Err("--target-cpu is only supported with --target native".to_owned());
        }
        if simd128.is_some() && target != ExplainTarget::Web {
            return Err("--simd128/--no-simd128 requires --target web".to_owned());
        }
        Ok(Self {
            input: input.ok_or(
                "usage: slime explain perf <file|pkg|recording.slimerun|trace.json> [--fn NAME] [--target native|web|gpu] [--opt speed|size|none] [--target-cpu ...] [--simd128|--no-simd128] [--view all|time|alloc|cache|lock|gpu] [--trace FILE] [--compare AFTER] [--expect-cause CAUSE] [--budget KEY=LIMIT]... [--independent-counters FILE] [--artifact FILE] [--run] [--json]",
            )?,
            func,
            target,
            opt,
            target_cpu: target_cpu.unwrap_or_default(),
            simd128,
            view,
            trace,
            compare,
            expect_cause,
            budgets,
            independent_counters,
            artifact,
            run_vm,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let before = analyze_perf(&self, &self.input)?;
        if let Some(ref after_path) = self.compare {
            let after = analyze_perf(&self, after_path)?;
            let expected = self
                .expect_cause
                .clone()
                .or_else(|| before.suggestions.first().map(|s| s.cause.clone()))
                .ok_or_else(|| "no dominant cause found; pass `--expect-cause`".to_owned())?;
            let cmp = compare_reports(&before, &after, &expected);
            if self.json {
                println!("{}", cmp.to_json());
            } else {
                println!(
                    "compare cause={} verdict={} before={:.2} after={:.2} reduction_pct={:.2}",
                    cmp.cause, cmp.verdict, cmp.before_metric, cmp.after_metric, cmp.reduction_pct
                );
            }
            return Ok(if cmp.verdict == "improved" { 0 } else { 1 });
        }

        if self.json {
            println!("{}", before.to_json(self.view));
        } else {
            print!("{}", before.to_human(self.view));
        }
        let budget_failed = before.budget_verdict != "ok";
        let recon_failed = before.reconciliation.checked && !before.reconciliation.ok;
        Ok(if budget_failed || recon_failed { 1 } else { 0 })
    }
}

/// Optional G10 runtime capture extensions attached to a `ProfileTrace` JSON file.
#[derive(Clone, Debug, Default)]
struct CaptureData {
    trace: ProfileTrace,
    transfers: Option<TransferTotals>,
    independent_counters: Option<BTreeMap<String, u64>>,
    events: Vec<ObservedEvent>,
    placement: Option<PlacementReport>,
    residency: Vec<ResidencyEntry>,
    p99_ns: Option<u64>,
    energy_nj: Option<u64>,
    measured_clones: Option<u64>,
    measured_hidden_clones: Option<u64>,
    embedded_budgets: Vec<BudgetSpec>,
}

/// Unified G10 performance report separating `predicted` estimates from `measured` counters.
#[derive(Clone, Debug)]
pub(crate) struct PerfReport {
    pub input: String,
    pub source_kind: &'static str,
    pub deterministic: bool,
    pub build: BuildInfo,
    pub codegen: Option<CodegenExplainReport>,
    pub mir_facts: Option<MirSpanFacts>,
    pub gpu_predicted_json: Option<String>,
    pub device_selector: DeviceSelectorReport,
    pub measured_available: bool,
    pub profile: Option<ProfileReport>,
    pub transfers: Option<TransferTotals>,
    pub events: Vec<ObservedEvent>,
    pub placement: Option<PlacementReport>,
    pub residency: Vec<ResidencyEntry>,
    pub p99_ns: Option<u64>,
    pub energy_nj: Option<u64>,
    pub measured_clones: Option<u64>,
    pub measured_hidden_clones: Option<u64>,
    pub reconciliation: ReconciliationReport,
    pub budgets: Vec<BudgetEval>,
    pub budget_verdict: &'static str,
    pub suggestions: Vec<UnifiedSuggestion>,
}

/// Counterfactual before/after verification result across 5-view and G10 source causes.
#[derive(Clone, Debug)]
pub(crate) struct PerfCompare {
    pub cause: String,
    pub verdict: String,
    pub before_metric: f64,
    pub after_metric: f64,
    pub reduction_pct: f64,
    pub regressed_views: Vec<String>,
}

impl PerfCompare {
    fn to_json(&self) -> String {
        let reg = self
            .regressed_views
            .iter()
            .map(|r| q(r))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema_version":1,"cause":{},"verdict":{},"before_metric":{},"after_metric":{},"reduction_pct":{},"regressed_views":[{reg}]}}"#,
            q(&self.cause),
            q(&self.verdict),
            format_json_f64(self.before_metric),
            format_json_f64(self.after_metric),
            format_json_f64(self.reduction_pct),
        )
    }
}

/// Analyze MIR function statements for source-span clones, synchronization, transfers, and allocs.
pub(crate) fn analyze_mir_span_facts(
    sources: &SourceMap,
    mir: &MirModule,
    func: &Function,
) -> MirSpanFacts {
    let loop_blocks = find_loop_blocks(func);
    let clone_helpers = find_clone_helper_chains(mir);
    let mut facts = MirSpanFacts {
        loop_block_count: loop_blocks.len(),
        has_gpu_capability: func.gpu_stage.is_some()
            || func.needs.caps.iter().any(|c| c.eq_ignore_ascii_case("gpu")),
        ..MirSpanFacts::default()
    };

    // Track `TableNew` spans per block so `clone_buffer` lowering (`TableNew` + `BufferView` same span)
    // is reported once as an explicit or hidden buffer clone.
    let mut seen_buffer_clones: BTreeSet<(u32, Option<u32>, Option<u32>)> = BTreeSet::new();

    for bb in &func.blocks {
        let in_loop = loop_blocks.contains(&bb.id.0);
        let mut buffer_view_spans: BTreeSet<Span> = BTreeSet::new();
        for stmt in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::BufferView { .. },
                span,
                ..
            } = stmt
            {
                buffer_view_spans.insert(*span);
            }
        }

        for stmt in &bb.stmts {
            let sp = stmt.span();
            let loc = SpanLoc::from_span(sources, sp);
            let explicit_clone_syntax = loc
                .snippet
                .as_deref()
                .is_some_and(snippet_has_explicit_clone);

            match stmt {
                Statement::Assign { rvalue, .. } => match rvalue {
                    Rvalue::Use(op) => {
                        check_operand_copy(
                            mir,
                            func,
                            op,
                            &loc,
                            bb.id.0,
                            in_loop,
                            explicit_clone_syntax,
                            &mut facts.clones,
                        );
                    }
                    Rvalue::Aggregate { operands, .. } => {
                        for op in operands {
                            check_operand_copy(
                                mir,
                                func,
                                op,
                                &loc,
                                bb.id.0,
                                in_loop,
                                explicit_clone_syntax,
                                &mut facts.clones,
                            );
                        }
                    }
                    Rvalue::TableNew { table_id, capacity } => {
                        if table_new_may_allocate(mir, *table_id, capacity) {
                            facts.allocs.push(AllocSpanSite {
                                loc: loc.clone(),
                                block_id: bb.id.0,
                                in_loop,
                                kind: "TableNew".to_owned(),
                            });
                        }
                        if buffer_view_spans.contains(&sp)
                            && seen_buffer_clones.insert((bb.id.0, loc.line, loc.col))
                        {
                            let kind = if explicit_clone_syntax {
                                "explicit_clone"
                            } else {
                                "hidden_buffer_clone"
                            };
                            facts.clones.push(CloneSite {
                                loc: loc.clone(),
                                block_id: bb.id.0,
                                in_loop,
                                kind,
                                explicit: explicit_clone_syntax,
                                target_type: format!("table#{}", table_id.0),
                                estimated_bytes: None,
                                call_chain: vec![func.name.clone()],
                            });
                        }
                    }
                    Rvalue::Alloc { .. } => facts.allocs.push(AllocSpanSite {
                        loc,
                        block_id: bb.id.0,
                        in_loop,
                        kind: "Alloc".to_owned(),
                    }),
                    Rvalue::TableInsert { .. } => facts.allocs.push(AllocSpanSite {
                        loc,
                        block_id: bb.id.0,
                        in_loop,
                        kind: "TableInsert".to_owned(),
                    }),
                    Rvalue::ColumnsNew { .. } => facts.allocs.push(AllocSpanSite {
                        loc,
                        block_id: bb.id.0,
                        in_loop,
                        kind: "ColumnsNew".to_owned(),
                    }),
                    Rvalue::ColumnsIntoTable { .. } => facts.allocs.push(AllocSpanSite {
                        loc,
                        block_id: bb.id.0,
                        in_loop,
                        kind: "ColumnsIntoTable".to_owned(),
                    }),
                    _ => {}
                },
                Statement::TableReserve { .. } => facts.allocs.push(AllocSpanSite {
                    loc,
                    block_id: bb.id.0,
                    in_loop,
                    kind: "TableReserve".to_owned(),
                }),
                Statement::ColumnsReserve { .. } => facts.allocs.push(AllocSpanSite {
                    loc,
                    block_id: bb.id.0,
                    in_loop,
                    kind: "ColumnsReserve".to_owned(),
                }),
                Statement::ColumnsPush { .. } => facts.allocs.push(AllocSpanSite {
                    loc,
                    block_id: bb.id.0,
                    in_loop,
                    kind: "ColumnsPush".to_owned(),
                }),
                Statement::Swap { .. } => facts.synchronization.push(SyncSite {
                    loc,
                    block_id: bb.id.0,
                    in_loop,
                    kind: "swap",
                    detail: "in-place Swap".to_owned(),
                }),
                Statement::CapabilityCall { cap, method, .. } => {
                    if cap.eq_ignore_ascii_case("gpu") {
                        facts.has_gpu_capability = true;
                        classify_gpu_call(
                            cap,
                            method,
                            &loc,
                            bb.id.0,
                            in_loop,
                            &mut facts.synchronization,
                            &mut facts.transfers,
                        );
                    }
                    if cap.eq_ignore_ascii_case("lock")
                        || cap.eq_ignore_ascii_case("chan")
                        || cap.eq_ignore_ascii_case("atomic")
                    {
                        facts.synchronization.push(SyncSite {
                            loc,
                            block_id: bb.id.0,
                            in_loop,
                            kind: "capability_sync",
                            detail: format!("{cap}.{method}"),
                        });
                    }
                }
                _ => {}
            }
        }

        let term_loc = SpanLoc::from_span(sources, bb.terminator.span());
        let term_explicit_clone = term_loc
            .snippet
            .as_deref()
            .is_some_and(snippet_has_explicit_clone);
        if let Terminator::Call { callee, args, .. } = &bb.terminator {
            for op in args {
                check_operand_copy(
                    mir,
                    func,
                    op,
                    &term_loc,
                    bb.id.0,
                    in_loop,
                    term_explicit_clone,
                    &mut facts.clones,
                );
            }
            if let Operand::FuncRef(fid) = callee {
                if let Some(target_fn) = mir.functions.get(fid.index()) {
                    inspect_call_target(
                        target_fn,
                        &func.name,
                        &term_loc,
                        bb.id.0,
                        in_loop,
                        term_explicit_clone,
                        &clone_helpers,
                        &mut facts,
                    );
                }
            }
        }
    }

    facts
}

/// Scan LLVM IR text and/or emitted symbol names for GPU device selectors vs CPU SIMD dispatch.
pub(crate) fn scan_device_selectors<'a>(
    texts: impl IntoIterator<Item = &'a str>,
) -> DeviceSelectorReport {
    let mut gpu = BTreeSet::new();
    let mut cpu_simd = BTreeSet::new();
    for text in texts {
        for line in text.lines() {
            for pat in GPU_DEVICE_SELECTOR_PATTERNS {
                if line.contains(pat) {
                    gpu.insert((*pat).to_owned());
                }
            }
            if let Some(sym) = extract_slime_map_auto_symbol(line) {
                cpu_simd.insert(sym);
            }
        }
    }
    DeviceSelectorReport {
        present: !gpu.is_empty(),
        gpu_symbols: gpu.into_iter().collect(),
        cpu_simd_dispatch_symbols: cpu_simd.into_iter().collect(),
    }
}

/// Scan a built object, shared library, executable, or `.wasm` binary for GPU device selectors.
pub(crate) fn scan_artifact_device_selectors(path: &Path) -> Result<DeviceSelectorReport, String> {
    if let Ok(bytes) = fs::read(path) {
        if bytes.starts_with(b"\0asm") {
            return scan_wasm_device_selectors(&bytes);
        }
    }
    let out = std::process::Command::new("llvm-objdump")
        .args(["--syms"])
        .arg(path)
        .output()
        .map_err(|e| format!("failed to run `llvm-objdump --syms`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "llvm-objdump --syms failed for `{}`: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let syms = String::from_utf8_lossy(&out.stdout);
    let mut rep = scan_device_selectors([syms.as_ref()]);
    // Also check undefined imports in Mach-O/ELF if `llvm-nm -u` is available.
    if let Ok(nm_out) = std::process::Command::new("llvm-nm")
        .args(["-u"])
        .arg(path)
        .output()
    {
        if nm_out.status.success() {
            let nm_text = String::from_utf8_lossy(&nm_out.stdout);
            let extra = scan_device_selectors([nm_text.as_ref()]);
            if extra.present {
                rep.present = true;
            }
            let mut gpu_set: BTreeSet<String> = rep.gpu_symbols.into_iter().collect();
            gpu_set.extend(extra.gpu_symbols);
            rep.gpu_symbols = gpu_set.into_iter().collect();
        }
    }
    Ok(rep)
}

/// Safe pure-Rust WebAssembly symbol scanner (avoids `llvm-objdump --syms` crashes on stripped Wasm).
fn scan_wasm_device_selectors(bytes: &[u8]) -> Result<DeviceSelectorReport, String> {
    if bytes.len() < 8 || &bytes[..4] != b"\0asm" {
        return Err("invalid WebAssembly binary".to_owned());
    }
    let mut texts: Vec<String> = Vec::new();
    let mut pos = 8usize;
    while pos < bytes.len() {
        let id = bytes[pos];
        pos += 1;
        let (sec_len, next) = read_leb_u32(bytes, pos)?;
        let end = next
            .checked_add(sec_len as usize)
            .filter(|&e| e <= bytes.len())
            .ok_or("truncated WebAssembly section")?;
        let payload = &bytes[next..end];
        if id == 2 || id == 7 {
            extract_wasm_names(payload, id == 2, &mut texts)?;
        } else if id == 0 {
            let (nlen, npos) = read_leb_u32(payload, 0)?;
            let nend = npos
                .checked_add(nlen as usize)
                .filter(|&e| e <= payload.len())
                .ok_or("truncated WebAssembly custom section name")?;
            let name = std::str::from_utf8(&payload[npos..nend])
                .map_err(|_| "invalid UTF-8 in WebAssembly custom section name")?;
            texts.push(name.to_owned());
            if &payload[npos..nend] == b"name" {
                let body = String::from_utf8_lossy(&payload[nend..]);
                texts.push(body.into_owned());
            }
        }
        pos = end;
    }
    Ok(scan_device_selectors(texts.iter().map(String::as_str)))
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Result<(u32, usize), String> {
    let mut val = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let &b = bytes.get(pos).ok_or("truncated LEB128")?;
        pos += 1;
        val |= u32::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok((val, pos));
        }
        shift += 7;
    }
    Err("invalid LEB128".to_owned())
}

fn extract_wasm_names(
    payload: &[u8],
    is_import: bool,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    let kind_label = if is_import { "import" } else { "export" };
    for _ in 0..count {
        let (l1, p1) = read_leb_u32(payload, pos)?;
        let e1 = p1
            .checked_add(l1 as usize)
            .filter(|&e| e <= payload.len())
            .ok_or_else(|| format!("truncated WebAssembly {kind_label} name"))?;
        let s1 = std::str::from_utf8(&payload[p1..e1])
            .map_err(|_| format!("invalid UTF-8 in WebAssembly {kind_label} name"))?;
        out.push(s1.to_owned());
        pos = e1;
        if is_import {
            let (l2, p2) = read_leb_u32(payload, pos)?;
            let e2 = p2
                .checked_add(l2 as usize)
                .filter(|&e| e <= payload.len())
                .ok_or("truncated WebAssembly import field name")?;
            let s2 = std::str::from_utf8(&payload[p2..e2])
                .map_err(|_| "invalid UTF-8 in WebAssembly import field name")?;
            out.push(s2.to_owned());
            pos = e2;
            let &kind = payload
                .get(pos)
                .ok_or("truncated WebAssembly import descriptor")?;
            pos += 1;
            match kind {
                0x00 => {
                    let (_, np) = read_leb_u32(payload, pos)?;
                    pos = np;
                }
                0x01 => {
                    if pos + 1 > payload.len() {
                        return Err("truncated WebAssembly table import".to_owned());
                    }
                    pos += 1;
                    let &fl = payload
                        .get(pos)
                        .ok_or("truncated WebAssembly table import limits")?;
                    pos += 1;
                    let (_, np) = read_leb_u32(payload, pos)?;
                    pos = np;
                    if fl & 1 != 0 {
                        let (_, np2) = read_leb_u32(payload, pos)?;
                        pos = np2;
                    }
                }
                0x02 => {
                    let &fl = payload
                        .get(pos)
                        .ok_or("truncated WebAssembly memory import limits")?;
                    pos += 1;
                    let (_, np) = read_leb_u32(payload, pos)?;
                    pos = np;
                    if fl & 1 != 0 {
                        let (_, np2) = read_leb_u32(payload, pos)?;
                        pos = np2;
                    }
                }
                0x03 => {
                    if pos + 2 > payload.len() {
                        return Err("truncated WebAssembly global import".to_owned());
                    }
                    pos += 2;
                }
                other => {
                    return Err(format!("invalid WebAssembly import kind 0x{other:02x}"));
                }
            }
        } else {
            // Export entry: kind byte + LEB128 index.
            if pos + 1 > payload.len() {
                return Err("truncated WebAssembly export descriptor".to_owned());
            }
            pos += 1;
            let (_, np) = read_leb_u32(payload, pos)?;
            pos = np;
        }
    }
    Ok(())
}

/// Scan post-opt LLVM IR function body lines for synchronization instructions.
pub(crate) fn scan_llvm_sync_ops(ir_body: &str) -> Vec<String> {
    ir_body
        .lines()
        .map(str::trim)
        .filter(|l| {
            l.starts_with("fence ")
                || l.contains(" atomicrmw ")
                || l.contains(" cmpxchg ")
                || l.contains("@llvm.nvvm.barrier")
        })
        .map(str::to_owned)
        .collect()
}

/// Evaluate `@no_alloc` and CLI/capture hard budgets strictly rejecting unavailable evidence.
pub(crate) fn evaluate_budgets(
    specs: &[BudgetSpec],
    no_alloc_attr: Option<bool>,
    no_alloc_verified: Option<bool>,
    mir_facts: Option<&MirSpanFacts>,
    measured: &MeasuredView<'_>,
) -> (Vec<BudgetEval>, &'static str) {
    let mut evals = Vec::new();
    if no_alloc_attr == Some(true) {
        let ok = no_alloc_verified == Some(true);
        evals.push(BudgetEval {
            key: "@no_alloc".to_owned(),
            limit: 0.0,
            observed: no_alloc_verified.map(|v| if v { 0.0 } else { 1.0 }),
            status: if ok { "satisfied" } else { "violated" },
            evidence_kind: if no_alloc_verified.is_some() {
                "verified_mir"
            } else {
                "missing"
            },
            reason: if ok {
                "no allocation paths reachable in MIR".to_owned()
            } else {
                "reachable heap allocation violates @no_alloc".to_owned()
            },
        });
    }

    for spec in specs {
        let (obs, kind, missing_reason) = lookup_budget_evidence(&spec.key, mir_facts, measured);
        let eval = match obs {
            Some(val) if val <= spec.limit => BudgetEval {
                key: spec.key.clone(),
                limit: spec.limit,
                observed: Some(val),
                status: "satisfied",
                evidence_kind: kind,
                reason: format!("{val} <= {}", spec.limit),
            },
            Some(val) => BudgetEval {
                key: spec.key.clone(),
                limit: spec.limit,
                observed: Some(val),
                status: "violated",
                evidence_kind: kind,
                reason: format!("{val} > {}", spec.limit),
            },
            None => BudgetEval {
                key: spec.key.clone(),
                limit: spec.limit,
                observed: None,
                status: "unavailable",
                evidence_kind: kind,
                reason: missing_reason,
            },
        };
        evals.push(eval);
    }

    let has_unavailable = evals.iter().any(|e| e.status == "unavailable");
    let has_violated = evals.iter().any(|e| e.status == "violated");
    let verdict = if has_unavailable {
        "rejected_unavailable_evidence"
    } else if has_violated {
        "violated"
    } else {
        "ok"
    };
    (evals, verdict)
}

/// Borrowed bundle of real measured counters used for budget enforcement.
pub(crate) struct MeasuredView<'a> {
    pub profile: Option<&'a ProfileReport>,
    pub transfers: Option<&'a TransferTotals>,
    pub p99_ns: Option<u64>,
    pub energy_nj: Option<u64>,
    pub clones: Option<u64>,
    pub hidden_clones: Option<u64>,
}

fn lookup_budget_evidence(
    key: &str,
    mir_facts: Option<&MirSpanFacts>,
    m: &MeasuredView<'_>,
) -> (Option<f64>, &'static str, String) {
    let missing_transfer = || {
        (
            None,
            "missing",
            format!("hard budget `{key}` requires measured transfer counters"),
        )
    };
    match key {
        "max_readback_bytes" => match m.transfers {
            Some(t) => (Some(t.total_readback_bytes() as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_implicit_readback_bytes" => match m.transfers {
            Some(t) => (
                Some(t.implicit_full_readback_bytes as f64),
                "measured",
                String::new(),
            ),
            None => missing_transfer(),
        },
        "max_explicit_readback_bytes" => match m.transfers {
            Some(t) => (
                Some(t.explicit_readback_bytes as f64),
                "measured",
                String::new(),
            ),
            None => missing_transfer(),
        },
        "max_transfer_bytes" => match m.transfers {
            Some(t) => (Some(t.total_transfer_bytes() as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_initial_upload_bytes" => match m.transfers {
            Some(t) => (Some(t.initial_upload_bytes as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_per_frame_upload_bytes" => match m.transfers {
            Some(t) => (
                Some(t.per_frame_upload_bytes as f64),
                "measured",
                String::new(),
            ),
            None => missing_transfer(),
        },
        "max_host_copy_bytes" => match m.transfers {
            Some(t) => (Some(t.host_copy_bytes as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_device_copy_bytes" => match m.transfers {
            Some(t) => (Some(t.device_copy_bytes as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_scratch_bytes" => match m.transfers {
            Some(t) => (Some(t.scratch_peak_bytes as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_resident_bytes" => match m.transfers {
            Some(t) => (Some(t.resident_peak_bytes as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_barriers" => match m.transfers {
            Some(t) => (Some(t.barriers_executed as f64), "measured", String::new()),
            None => missing_transfer(),
        },
        "max_loop_allocs" => match m.transfers {
            Some(t) => (Some(t.loop_allocations as f64), "measured", String::new()),
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires measured loop allocation counters"),
            ),
        },
        "max_allocs" => {
            let xfer_allocs = m.transfers.map(|t| t.total_allocations);
            let prof_allocs = m
                .profile
                .filter(|p| p.alloc_available)
                .map(|p| p.trace.alloc.iter().map(|a| a.alloc_count).sum::<u64>());
            match (xfer_allocs, prof_allocs) {
                (Some(0), Some(pa)) => return (Some(pa as f64), "measured", String::new()),
                (Some(ta), Some(pa)) => return (Some(ta.max(pa) as f64), "measured", String::new()),
                (Some(ta), None) => return (Some(ta as f64), "measured", String::new()),
                (None, Some(pa)) => return (Some(pa as f64), "measured", String::new()),
                (None, None) => {}
            }
            (
                None,
                "missing",
                format!("hard budget `{key}` requires measured allocation counters"),
            )
        }
        "max_clones" => {
            if let Some(c) = m.clones {
                (Some(c as f64), "measured", String::new())
            } else if let Some(f) = mir_facts {
                (Some(f.clones.len() as f64), "verified_mir", String::new())
            } else {
                (
                    None,
                    "missing",
                    format!("hard budget `{key}` requires MIR clone analysis or measured clone counts"),
                )
            }
        }
        "max_hidden_clones" => {
            if let Some(c) = m.hidden_clones {
                (Some(c as f64), "measured", String::new())
            } else if let Some(f) = mir_facts {
                (
                    Some(f.hidden_clone_count() as f64),
                    "verified_mir",
                    String::new(),
                )
            } else {
                (
                    None,
                    "missing",
                    format!("hard budget `{key}` requires MIR clone analysis or measured hidden clone counts"),
                )
            }
        }
        "max_wall_ns" => match m.profile.filter(|p| p.total_wall_ns > 0) {
            Some(p) => (Some(p.total_wall_ns as f64), "measured", String::new()),
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires measured wall-clock duration"),
            ),
        },
        "max_p99_ns" => match m.p99_ns {
            Some(ns) => (Some(ns as f64), "measured", String::new()),
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires measured p99 latency"),
            ),
        },
        "max_lock_wait_ns" => match m.profile.filter(|p| p.lock_available) {
            Some(p) => (
                Some(p.trace.locks.iter().map(|l| l.wait_ns).sum::<u64>() as f64),
                "measured",
                String::new(),
            ),
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires measured lock contention counters"),
            ),
        },
        "max_cache_miss_rate" => match m.profile.filter(|p| p.cache_available) {
            Some(p) => {
                let hits: u64 = p.trace.cache.iter().map(|c| c.hits).sum();
                let misses: u64 = p.trace.cache.iter().map(|c| c.misses).sum();
                let total = hits.saturating_add(misses);
                if total == 0 {
                    (
                        None,
                        "missing",
                        "cache counter sample count is zero".to_owned(),
                    )
                } else {
                    (Some(misses as f64 / total as f64), "measured", String::new())
                }
            }
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires hardware/runtime cache counters"),
            ),
        },
        "max_gpu_ns" => match m.profile.filter(|p| p.gpu_available) {
            Some(p) => {
                let has_estimates = p.trace.gpu.is_empty() || p.trace.gpu.iter().any(|g| g.estimated);
                if has_estimates {
                    (
                        None,
                        "predicted_rejected",
                        format!("hard budget `{key}` rejects static or mixed GPU estimates; supply hardware timestamp counters for every pass"),
                    )
                } else {
                    let ns: u64 = p.trace.gpu.iter().map(|g| g.total_ns()).sum();
                    (Some(ns as f64), "measured", String::new())
                }
            }
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires measured GPU timestamp counters"),
            ),
        },
        "max_energy_nj" => match m.energy_nj {
            Some(nj) => (Some(nj as f64), "measured", String::new()),
            None => (
                None,
                "missing",
                format!("hard budget `{key}` requires calibrated energy meter evidence"),
            ),
        },
        other => (
            None,
            "missing",
            format!("unknown hard budget key `{other}` (no verified counter binding)"),
        ),
    }
}

fn analyze_perf(args: &PerfArgs, input_path: &str) -> Result<PerfReport, String> {
    let path = Path::new(input_path);
    let mut capture: Option<CaptureData> = None;
    let mut source_kind = "source";
    let mut codegen: Option<CodegenExplainReport> = None;
    let mut mir_facts: Option<MirSpanFacts> = None;
    let mut gpu_predicted_json: Option<String> = None;
    let build: BuildInfo;
    let mut device_selector = DeviceSelectorReport::default();

    let is_recording = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e == "slimerun" || e == "slimering");
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e == "json");

    if is_recording {
        source_kind = "recording";
        let bytes = fs::read(path)
            .map_err(|e| format!("failed to read recording `{input_path}`: {e}"))?;
        let archive = load_recording_archive(&bytes)?;
        let label = path.file_stem().and_then(|s| s.to_str()).unwrap_or("recording");
        build = BuildInfo::for_input_bytes(&bytes);
        capture = Some(CaptureData {
            trace: ProfileTrace::from_request_archive(&archive, label),
            ..CaptureData::default()
        });
    } else if is_json {
        source_kind = "capture";
        let bytes = fs::read(path)
            .map_err(|e| format!("failed to read trace/capture `{input_path}`: {e}"))?;
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| format!("capture `{input_path}` is not valid UTF-8"))?;
        build = BuildInfo::for_input_bytes(&bytes);
        capture = Some(parse_capture_json(&text)?);
    } else {
        let cg_opt = args.func.as_deref().map(|fn_name| CodegenArgs {
            file: input_path.to_owned(),
            func: fn_name.to_owned(),
            target: args.target,
            opt: args.opt,
            target_cpu: args.target_cpu,
            simd128: args.simd128,
            json: args.json,
        });
        let loaded = load_program(&CodegenArgs {
            file: input_path.to_owned(),
            func: args.func.clone().unwrap_or_default(),
            target: args.target,
            opt: args.opt,
            target_cpu: args.target_cpu,
            simd128: args.simd128,
            json: args.json,
        })?;
        if let Some(ref cg_args) = cg_opt {
            let rep = analyze_codegen(cg_args)?;
            build = BuildInfo::for_codegen(&loaded.sources, args.target, rep.llvm.as_ref());
            if let Some(ref d) = rep.device_selector {
                device_selector = d.clone();
            }
            if let Some(f) = loaded.mir.func_by_name(&rep.func_name) {
                mir_facts = Some(analyze_mir_span_facts(&loaded.sources, &loaded.mir, f));
            }
            codegen = Some(rep);
        } else {
            // Module-wide scan when `--fn` is omitted: pick all non-test user functions.
            let mut combined = MirSpanFacts::default();
            for f in &loaded.mir.functions {
                if f.name.starts_with("__test_") {
                    continue;
                }
                let one = analyze_mir_span_facts(&loaded.sources, &loaded.mir, f);
                combined.loop_block_count += one.loop_block_count;
                combined.clones.extend(one.clones);
                combined.synchronization.extend(one.synchronization);
                combined.transfers.extend(one.transfers);
                combined.allocs.extend(one.allocs);
                combined.has_gpu_capability |= one.has_gpu_capability;
            }
            build = BuildInfo::for_codegen(&loaded.sources, args.target, None);
            mir_facts = Some(combined);
        }

        if let Some(ref gm) = loaded.gpu {
            gpu_predicted_json = Some(gpu_cost_json_from_module(gm));
        }

        if args.run_vm {
            let entry = args
                .func
                .as_deref()
                .or_else(|| {
                    loaded
                        .mir
                        .functions
                        .iter()
                        .find(|f| f.name == "main")
                        .map(|f| f.name.as_str())
                })
                .ok_or("`--run` requires `--fn <NAME>` or a `main` function")?;
            let f = loaded
                .mir
                .func_by_name(entry)
                .ok_or_else(|| format!("function `{entry}` not found for `--run`"))?;
            if f.param_count != 0 {
                return Err(format!(
                    "`--run` currently supports 0-argument functions (`{entry}` takes {})",
                    f.param_count
                ));
            }
            let mut vm = Vm::new(&loaded.mir);
            let t0 = Instant::now();
            let _ = vm
                .call_by_name(entry, Vec::new())
                .map_err(|e| format!("VM execution of `{entry}` trapped: {e:?}"))?;
            let wall_ns = (t0.elapsed().as_nanos() as u64).max(1);
            let heap = vm.debug_heap_resources();
            let elem_sz = std::mem::size_of::<slime_vm::Value>() as u64;
            let bytes_alloc = heap.alloc_count.saturating_mul(elem_sz).max(heap.reserved_bytes);
            let trace = ProfileTrace {
                workload: entry.to_owned(),
                source: "live_vm".to_owned(),
                total_wall_ns: wall_ns,
                request_count: 1,
                time: vec![slime_replay::profiler::TimeEntry {
                    name: entry.to_owned(),
                    calls: 1,
                    inclusive_ns: wall_ns,
                    exclusive_ns: wall_ns,
                    max_ns: wall_ns,
                }],
                alloc: if heap.alloc_count > 0 {
                    vec![slime_replay::profiler::AllocEntry {
                        site: entry.to_owned(),
                        alloc_count: heap.alloc_count,
                        bytes_allocated: bytes_alloc,
                        bytes_freed: bytes_alloc.saturating_sub(heap.reserved_bytes),
                        peak_live_bytes: heap.reserved_bytes,
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            };
            capture = Some(CaptureData {
                trace,
                ..CaptureData::default()
            });
        }
    }

    if let Some(ref trace_path) = args.trace {
        let bytes = fs::read(trace_path)
            .map_err(|e| format!("failed to read `--trace` `{trace_path}`: {e}"))?;
        if bytes.starts_with(slime_replay::SLMRUN02_MAGIC)
            || bytes.starts_with(slime_replay::SLMRNG01_MAGIC)
        {
            let archive = load_recording_archive(&bytes)?;
            let label = Path::new(trace_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("recording");
            capture = Some(CaptureData {
                trace: ProfileTrace::from_request_archive(&archive, label),
                ..CaptureData::default()
            });
        } else {
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("`--trace` `{trace_path}` is neither a recording nor UTF-8 JSON"))?;
            capture = Some(parse_capture_json(&text)?);
        }
    }

    if let Some(ref art_path) = args.artifact {
        let scanned = scan_artifact_device_selectors(Path::new(art_path))?;
        device_selector = scanned;
    }

    let mut independent_map = capture
        .as_ref()
        .and_then(|c| c.independent_counters.clone());
    if let Some(ref indep_path) = args.independent_counters {
        let raw = fs::read_to_string(indep_path)
            .map_err(|e| format!("failed to read `--independent-counters` `{indep_path}`: {e}"))?;
        independent_map = Some(parse_counter_map(&raw)?);
    }

    let profile = capture.as_ref().map(|c| profile_report(&c.trace));
    let transfers = capture.as_ref().and_then(|c| c.transfers.clone());
    let events = capture
        .as_ref()
        .map(|c| c.events.clone())
        .unwrap_or_default();
    let placement = capture.as_ref().and_then(|c| c.placement.clone());
    let residency = capture
        .as_ref()
        .map(|c| c.residency.clone())
        .unwrap_or_default();
    let p99_ns = capture.as_ref().and_then(|c| c.p99_ns);
    let energy_nj = capture.as_ref().and_then(|c| c.energy_nj);
    let measured_clones = capture.as_ref().and_then(|c| c.measured_clones);
    let measured_hidden_clones = capture.as_ref().and_then(|c| c.measured_hidden_clones);

    let reconciliation = reconcile_counters(transfers.as_ref(), independent_map.as_ref());

    let mut all_budgets = args.budgets.clone();
    if let Some(ref c) = capture {
        all_budgets.extend(c.embedded_budgets.iter().cloned());
    }
    let (budgets, budget_verdict) = evaluate_budgets(
        &all_budgets,
        codegen.as_ref().map(|c| c.no_alloc_attr),
        codegen.as_ref().map(|c| c.no_alloc_verified),
        mir_facts.as_ref(),
        &MeasuredView {
            profile: profile.as_ref(),
            transfers: transfers.as_ref(),
            p99_ns,
            energy_nj,
            clones: measured_clones,
            hidden_clones: measured_hidden_clones,
        },
    );

    let suggestions = rank_unified_suggestions(
        profile.as_ref(),
        mir_facts.as_ref(),
        codegen.as_ref(),
        transfers.as_ref(),
        &events,
        &residency,
        &budgets,
        gpu_predicted_json.as_deref(),
    );

    Ok(PerfReport {
        input: input_path.to_owned(),
        source_kind,
        deterministic: true,
        build,
        codegen,
        mir_facts,
        gpu_predicted_json,
        device_selector,
        measured_available: capture.is_some(),
        profile,
        transfers,
        events,
        placement,
        residency,
        p99_ns,
        energy_nj,
        measured_clones,
        measured_hidden_clones,
        reconciliation,
        budgets,
        budget_verdict,
        suggestions,
    })
}

fn reconcile_counters(
    reported: Option<&TransferTotals>,
    independent: Option<&BTreeMap<String, u64>>,
) -> ReconciliationReport {
    let Some(indep) = independent else {
        return ReconciliationReport::default();
    };
    let Some(rep) = reported else {
        return ReconciliationReport {
            checked: true,
            ok: false,
            mismatches: indep
                .iter()
                .map(|(k, &v)| ReconciliationMismatch {
                    counter: k.clone(),
                    reported: 0,
                    independent: v,
                })
                .collect(),
        };
    };
    let rep_map = rep.as_byte_map();
    let mut mismatches = Vec::new();
    for (k, &expected) in indep {
        let actual = rep_map.get(k.as_str()).copied().unwrap_or(0);
        if actual != expected {
            mismatches.push(ReconciliationMismatch {
                counter: k.clone(),
                reported: actual,
                independent: expected,
            });
        }
    }
    ReconciliationReport {
        checked: true,
        ok: mismatches.is_empty(),
        mismatches,
    }
}

fn parse_counter_map(raw: &str) -> Result<BTreeMap<String, u64>, String> {
    let j = parse_json(raw)?;
    let obj = j
        .as_obj()
        .ok_or("independent counters JSON must be an object")?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let n = v
            .as_u64()
            .ok_or_else(|| format!("independent counter `{k}` must be a non-negative integer"))?;
        out.insert(k.clone(), n);
    }
    Ok(out)
}

fn parse_capture_json(raw: &str) -> Result<CaptureData, String> {
    let j = parse_json(raw)?;
    let trace = ProfileTrace::from_json(raw)?;
    let transfers = match j.get("transfers") {
        None | Some(Json::Null) => None,
        Some(v) => Some(TransferTotals::from_json(v)?),
    };
    let independent_counters = match j.get("independent_counters") {
        None | Some(Json::Null) => None,
        Some(ic) => {
            let obj = ic
                .as_obj()
                .ok_or("embedded `independent_counters` must be a JSON object")?;
            let mut map = BTreeMap::new();
            for (k, v) in obj {
                let n = v.as_u64().ok_or_else(|| {
                    format!("embedded independent counter `{k}` must be a non-negative integer")
                })?;
                map.insert(k.clone(), n);
            }
            Some(map)
        }
    };
    let mut events = Vec::new();
    if let Some(arr) = j.get("events").and_then(Json::as_arr) {
        for item in arr {
            let loc = SpanLoc {
                file: item.get("file").and_then(Json::as_str).map(str::to_owned),
                line: item.get("line").and_then(Json::as_u64).map(|n| n as u32),
                col: item.get("col").and_then(Json::as_u64).map(|n| n as u32),
                snippet: item
                    .get("snippet")
                    .and_then(Json::as_str)
                    .map(str::to_owned),
            };
            events.push(ObservedEvent {
                loc,
                kind: item
                    .get("kind")
                    .and_then(Json::as_str)
                    .unwrap_or("event")
                    .to_owned(),
                bytes: j_u64(item, "bytes"),
                in_loop: item
                    .get("in_loop")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
                detail: item
                    .get("detail")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_owned(),
            });
        }
    }
    let placement = j.get("placement").and_then(|p| {
        let route = p.get("route").and_then(Json::as_str)?.to_owned();
        let reason = p
            .get("reason")
            .and_then(Json::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let replay = p
            .get("replay")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        let alternatives = p
            .get("alternatives")
            .and_then(Json::as_arr)
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| {
                        Some(RouteAlternative {
                            route: a.get("route").and_then(Json::as_str)?.to_owned(),
                            selected: a.get("selected").and_then(Json::as_bool).unwrap_or(false),
                            legal: a.get("legal").and_then(Json::as_bool).unwrap_or(false),
                            total_ns: a.get("total_ns").and_then(Json::as_u64),
                            uploads: a.get("uploads").and_then(Json::as_u64),
                            total_nj: a.get("total_nj").and_then(Json::as_u64),
                            codes: a
                                .get("codes")
                                .and_then(Json::as_arr)
                                .map(|cs| {
                                    cs.iter()
                                        .filter_map(Json::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(PlacementReport {
            route,
            reason,
            total_ns: j_u64(p, "total_ns"),
            replay,
            alternatives,
        })
    });
    let mut residency = Vec::new();
    if let Some(arr) = j.get("residency").and_then(Json::as_arr) {
        for r in arr {
            residency.push(ResidencyEntry {
                slot: r
                    .get("slot")
                    .and_then(Json::as_str)
                    .unwrap_or("slot")
                    .to_owned(),
                version: j_u64(r, "version"),
                bytes: j_u64(r, "bytes"),
                status: r
                    .get("status")
                    .and_then(Json::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                uploads: j_u64(r, "uploads"),
                readbacks: j_u64(r, "readbacks"),
                evictions: j_u64(r, "evictions"),
                direct_render_binding: r
                    .get("direct_render_binding")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            });
        }
    }
    let mut embedded_budgets = Vec::new();
    if let Some(arr_val) = j.get("budgets") {
        if !matches!(arr_val, Json::Null) {
            let arr = arr_val
                .as_arr()
                .ok_or("embedded `budgets` must be a JSON array")?;
            for b in arr {
                let key = b
                    .get("key")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .ok_or("embedded budget entry missing non-empty string `key`")?;
                let lim = b
                    .get("limit")
                    .and_then(Json::as_f64)
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .ok_or_else(|| {
                        format!("embedded budget `{key}` requires a finite non-negative numeric `limit`")
                    })?;
                embedded_budgets.push(BudgetSpec {
                    key: key.to_owned(),
                    limit: lim,
                });
            }
        }
    }
    Ok(CaptureData {
        trace,
        transfers,
        independent_counters,
        events,
        placement,
        residency,
        p99_ns: j.get("p99_ns").and_then(Json::as_u64),
        energy_nj: j.get("energy_nj").and_then(Json::as_u64),
        measured_clones: j.get("clones").and_then(Json::as_u64),
        measured_hidden_clones: j.get("hidden_clones").and_then(Json::as_u64),
        embedded_budgets,
    })
}

fn gpu_cost_json_from_module(gm: &GpuModule) -> String {
    analyze_gpu_cost(gm, &GpuCostConfig::default()).to_json()
}

#[allow(clippy::too_many_arguments)]
fn rank_unified_suggestions(
    profile: Option<&ProfileReport>,
    mir_facts: Option<&MirSpanFacts>,
    codegen: Option<&CodegenExplainReport>,
    transfers: Option<&TransferTotals>,
    events: &[ObservedEvent],
    residency: &[ResidencyEntry],
    budgets: &[BudgetEval],
    gpu_predicted_json: Option<&str>,
) -> Vec<UnifiedSuggestion> {
    let mut out = Vec::new();

    // 1. Observed 5-view suggestions from `slime-replay`.
    if let Some(p) = profile {
        for s in &p.suggestions {
            out.push(UnifiedSuggestion {
                cause: s.cause.as_str().to_owned(),
                view: s.view.clone(),
                source: "measured",
                target: s.target.clone(),
                loc: None,
                score: s.score,
                primary_metric: s.primary_metric,
                evidence: s.evidence.clone(),
                recommended_change: s.recommended_change.clone(),
            });
        }
    }

    // 2. Observed implicit full readbacks.
    if let Some(t) = transfers {
        if t.implicit_full_readback_bytes > 0 {
            let loc = events
                .iter()
                .find(|e| e.kind == "implicit_full_readback")
                .map(|e| e.loc.clone());
            out.push(UnifiedSuggestion {
                cause: "implicit_full_readback".to_owned(),
                view: "gpu".to_owned(),
                source: "measured",
                target: loc.as_ref().map_or_else(|| "readback".to_owned(), SpanLoc::display_short),
                loc,
                score: 1.65 + (t.implicit_full_readback_bytes as f64 / (1024.0 * 1024.0)).min(0.5),
                primary_metric: t.implicit_full_readback_bytes as f64,
                evidence: format!(
                    "implicit_full_readback_bytes={}",
                    t.implicit_full_readback_bytes
                ),
                recommended_change:
                    "keep intermediate buffers resident on device or replace full readback with a <=64 B summary readback"
                        .to_owned(),
            });
        }
        if t.loop_allocations > 0 {
            out.push(UnifiedSuggestion {
                cause: "loop_allocation".to_owned(),
                view: "alloc".to_owned(),
                source: "measured",
                target: "resident_loop".to_owned(),
                loc: None,
                score: 1.35 + (t.loop_allocations as f64 / 100.0).min(0.4),
                primary_metric: t.loop_allocations as f64,
                evidence: format!("loop_allocations={}", t.loop_allocations),
                recommended_change:
                    "pre-allocate reusable scratch buffers before entering the frame/iteration loop"
                        .to_owned(),
            });
        }
    }

    // 3. Observed residency churn (evictions or repeated uploads).
    if let Some(worst) = residency
        .iter()
        .filter(|r| r.evictions > 0 || r.uploads > 1)
        .max_by_key(|r| r.uploads.saturating_add(r.evictions.saturating_mul(2)))
    {
        let churn = worst.uploads.saturating_add(worst.evictions.saturating_mul(2));
        out.push(UnifiedSuggestion {
            cause: "residency_churn".to_owned(),
            view: "gpu".to_owned(),
            source: "measured",
            target: worst.slot.clone(),
            loc: None,
            score: 1.25 + (churn as f64 / 20.0).min(0.5),
            primary_metric: churn as f64,
            evidence: format!(
                "slot={} uploads={} evictions={} bytes={}",
                worst.slot, worst.uploads, worst.evictions, worst.bytes
            ),
            recommended_change:
                "stabilize buffer version/size across calls and keep device buffers resident instead of re-uploading"
                    .to_owned(),
        });
    }

    // 4. Static MIR source-span causes (predicted/structural, clearly tagged).
    if let Some(facts) = mir_facts {
        if let Some(rb) = facts.transfers.iter().find(|t| t.full_readback) {
            let count = facts.full_readback_count();
            let boost = if rb.in_loop { 0.35 } else { 0.0 };
            out.push(UnifiedSuggestion {
                cause: "implicit_full_readback".to_owned(),
                view: "gpu".to_owned(),
                source: "predicted",
                target: rb.loc.display_short(),
                loc: Some(rb.loc.clone()),
                score: 1.55 + boost,
                primary_metric: count as f64,
                evidence: format!(
                    "{count} full readback site(s) initiated at {} ({})",
                    rb.loc.display_short(),
                    rb.detail
                ),
                recommended_change:
                    "avoid full buffer readbacks; keep data resident or read back a bounded <=64 B summary"
                        .to_owned(),
            });
        }
        if let Some(hc) = facts
            .clones
            .iter()
            .filter(|c| !c.explicit)
            .max_by_key(|c| (u8::from(c.in_loop), c.estimated_bytes.unwrap_or(0)))
        {
            let hidden = facts.hidden_clone_count();
            let boost = if hc.in_loop { 0.40 } else { 0.0 };
            out.push(UnifiedSuggestion {
                cause: "hidden_clone".to_owned(),
                view: "alloc".to_owned(),
                source: "predicted",
                target: hc.loc.display_short(),
                loc: Some(hc.loc.clone()),
                score: 1.15 + boost,
                primary_metric: hidden as f64,
                evidence: format!(
                    "{hidden} hidden clone site(s), initiating at {} (kind={}, type={}, in_loop={})",
                    hc.loc.display_short(),
                    hc.kind,
                    hc.target_type,
                    hc.in_loop
                ),
                recommended_change:
                    "pass a borrowed view/slice instead of copying owning values or calling clone helpers inside hot paths"
                        .to_owned(),
            });
        }
        if let Some(al) = facts.allocs.iter().find(|a| a.in_loop) {
            let n = facts.loop_alloc_count();
            out.push(UnifiedSuggestion {
                cause: "loop_allocation".to_owned(),
                view: "alloc".to_owned(),
                source: "predicted",
                target: al.loc.display_short(),
                loc: Some(al.loc.clone()),
                score: 1.10 + (n as f64 / 20.0).min(0.3),
                primary_metric: n as f64,
                evidence: format!(
                    "{n} MIR allocation site(s) inside loop, first at {} ({})",
                    al.loc.display_short(),
                    al.kind
                ),
                recommended_change:
                    "hoist buffer allocation outside the loop and clear/reuse capacity each iteration"
                        .to_owned(),
            });
        }
        let loop_sync: Vec<&SyncSite> = facts.synchronization.iter().filter(|s| s.in_loop).collect();
        if !loop_sync.is_empty() {
            let first = loop_sync[0];
            out.push(UnifiedSuggestion {
                cause: "sync_barrier_overhead".to_owned(),
                view: "lock".to_owned(),
                source: "predicted",
                target: first.loc.display_short(),
                loc: Some(first.loc.clone()),
                score: 1.05 + (loop_sync.len() as f64 / 10.0).min(0.3),
                primary_metric: loop_sync.len() as f64,
                evidence: format!(
                    "{} sync/barrier op(s) inside loop, first at {} ({})",
                    loop_sync.len(),
                    first.loc.display_short(),
                    first.detail
                ),
                recommended_change:
                    "batch work between barriers and move synchronization outside inner loops"
                        .to_owned(),
            });
        }
        if facts.loop_block_count > 0 {
            if let Some(cg) = codegen {
                if let Some(ref ll) = cg.llvm {
                    if ll.vectorization.width_bits == 0 {
                        out.push(UnifiedSuggestion {
                            cause: "unvectorized_hot_loop".to_owned(),
                            view: "time".to_owned(),
                            source: "predicted",
                            target: cg.func_name.clone(),
                            loc: cg.blocks.iter().find_map(|b| {
                                b.start_line.map(|line| SpanLoc {
                                    file: b.file.clone(),
                                    line: Some(line),
                                    col: None,
                                    snippet: None,
                                })
                            }),
                            score: 0.78,
                            primary_metric: 0.0,
                            evidence: format!(
                                "loop_blocks={} asm_vector_insts=0 opt={} cpu={}",
                                facts.loop_block_count, ll.opt_level, ll.resolved_cpu
                            ),
                            recommended_change:
                                "remove loop-carried dependencies/checked traps or use contiguous SoA slices with --opt speed"
                                    .to_owned(),
                        });
                    }
                }
            }
        }
    }

    // 5. Predicted GPU barrier spam from Naga/IR cost analysis (when no measured GPU trace overrides).
    if let Some(raw_gpu) = gpu_predicted_json {
        if let Ok(jg) = parse_json(raw_gpu) {
            if let Some(passes) = jg.get("passes").and_then(Json::as_arr) {
                for pass in passes {
                    let barriers = j_u64(pass, "barrier_ops");
                    let name = pass
                        .get("pass")
                        .and_then(Json::as_str)
                        .unwrap_or("gpu_pass");
                    if barriers >= 4 {
                        out.push(UnifiedSuggestion {
                            cause: "sync_barrier_overhead".to_owned(),
                            view: "gpu".to_owned(),
                            source: "predicted",
                            target: name.to_owned(),
                            loc: None,
                            score: 1.25 + (barriers as f64 / 32.0).min(0.4),
                            primary_metric: barriers as f64,
                            evidence: format!("gpu pass={name} static barrier_ops={barriers}"),
                            recommended_change:
                                "fuse workgroup stages or use subgroup collectives to eliminate redundant barriers"
                                    .to_owned(),
                        });
                    }
                }
            }
        }
    }

    // 6. Violated hard budgets surface prominently.
    for b in budgets {
        if b.status == "violated" {
            out.push(UnifiedSuggestion {
                cause: "budget_violation".to_owned(),
                view: "budget".to_owned(),
                source: b.evidence_kind,
                target: b.key.clone(),
                loc: None,
                score: 1.80,
                primary_metric: b.observed.unwrap_or(0.0),
                evidence: format!("{} ({})", b.key, b.reason),
                recommended_change: format!("reduce `{}` below {}", b.key, b.limit),
            });
        }
    }

    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.cause.cmp(&b.cause))
            .then_with(|| a.target.cmp(&b.target))
            .then_with(|| {
                a.loc
                    .as_ref()
                    .and_then(|l| l.line)
                    .cmp(&b.loc.as_ref().and_then(|l| l.line))
            })
    });
    out
}

fn g10_cause_metric(rep: &PerfReport, cause: &str) -> f64 {
    match cause {
        "implicit_full_readback" => rep
            .transfers
            .as_ref()
            .map(|t| t.implicit_full_readback_bytes as f64)
            .filter(|&v| v > 0.0)
            .or_else(|| rep.mir_facts.as_ref().map(|f| f.full_readback_count() as f64))
            .unwrap_or(0.0),
        "hidden_clone" => rep
            .measured_hidden_clones
            .map(|v| v as f64)
            .or_else(|| rep.mir_facts.as_ref().map(|f| f.hidden_clone_count() as f64))
            .unwrap_or(0.0),
        "loop_allocation" => rep
            .transfers
            .as_ref()
            .map(|t| t.loop_allocations as f64)
            .filter(|&v| v > 0.0)
            .or_else(|| rep.mir_facts.as_ref().map(|f| f.loop_alloc_count() as f64))
            .unwrap_or(0.0),
        "sync_barrier_overhead" => rep
            .mir_facts
            .as_ref()
            .map(|f| f.synchronization.iter().filter(|s| s.in_loop).count() as f64)
            .unwrap_or(0.0),
        "residency_churn" => rep
            .residency
            .iter()
            .map(|r| r.uploads.saturating_add(r.evictions.saturating_mul(2)) as f64)
            .sum(),
        "unvectorized_hot_loop" => rep
            .codegen
            .as_ref()
            .and_then(|c| c.llvm.as_ref())
            .map_or(0.0, |l| if l.vectorization.width_bits == 0 { 1.0 } else { 0.0 }),
        "budget_violation" => rep.budgets.iter().filter(|b| b.status == "violated").count() as f64,
        _ => 0.0,
    }
}

fn compare_reports(before: &PerfReport, after: &PerfReport, cause: &str) -> PerfCompare {
    if let (Ok(ck), Some(bp), Some(ap)) = (
        CauseKind::parse(cause),
        before.profile.as_ref(),
        after.profile.as_ref(),
    ) {
        let vc = verify_change(bp, ap, ck);
        return PerfCompare {
            cause: cause.to_owned(),
            verdict: vc.verdict,
            before_metric: vc.before_metric,
            after_metric: vc.after_metric,
            reduction_pct: vc.reduction_pct,
            regressed_views: vc.regressed_views,
        };
    }
    let bm = g10_cause_metric(before, cause);
    let am = g10_cause_metric(after, cause);
    let reduction_pct = if bm > 0.0 {
        ((bm - am) / bm) * 100.0
    } else {
        0.0
    };
    let verdict = if bm > 0.0 && am < bm && reduction_pct >= 20.0 {
        "improved"
    } else if am > bm {
        "regressed"
    } else {
        "unchanged"
    };
    PerfCompare {
        cause: cause.to_owned(),
        verdict: verdict.to_owned(),
        before_metric: bm,
        after_metric: am,
        reduction_pct,
        regressed_views: Vec::new(),
    }
}

impl PerfReport {
    pub(crate) fn to_json(&self, view: ProfileView) -> String {
        let mir_json = self
            .mir_facts
            .as_ref()
            .map_or_else(|| "null".to_owned(), MirSpanFacts::to_json);
        let gpu_pred = self
            .gpu_predicted_json
            .as_deref()
            .unwrap_or("null");
        let codegen_pred = match &self.codegen {
            Some(cg) => {
                let vec_json = cg.llvm.as_ref().map_or_else(
                    || "null".to_owned(),
                    |l| {
                        format!(
                            r#"{{"label":{},"width_bits":{},"asm_vector_inst_count":{},"ir_vector_op_count":{}}}"#,
                            q(&l.vectorization.label),
                            l.vectorization.width_bits,
                            l.vectorization.asm_vector_inst_count,
                            l.vectorization.ir_vector_op_count,
                        )
                    },
                );
                let llvm_sync = cg
                    .llvm
                    .as_ref()
                    .map(|l| l.sync_ops.iter().map(|s| q(s)).collect::<Vec<_>>().join(","))
                    .unwrap_or_default();
                let alloc_chains = cg
                    .alloc_chains
                    .iter()
                    .map(|c| {
                        let path = c.path.iter().map(|p| q(p)).collect::<Vec<_>>().join(",");
                        format!(r#"{{"kind":{},"path":[{path}]}}"#, q(&c.kind))
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    r#"{{"fn":{},"target":{},"no_alloc_attr":{},"no_alloc_verified":{},"vectorization":{vec_json},"llvm_sync_ops":[{llvm_sync}],"alloc_chains":[{alloc_chains}]}}"#,
                    q(&cg.func_name),
                    q(cg.target_str()),
                    cg.no_alloc_attr,
                    cg.no_alloc_verified,
                )
            }
            None => "null".to_owned(),
        };

        let profile_json = self
            .profile
            .as_ref()
            .map_or_else(|| "null".to_owned(), |p| p.to_json(view).to_compact());
        let transfers_json = self
            .transfers
            .as_ref()
            .map_or_else(|| "null".to_owned(), TransferTotals::to_json);
        let events_json = self
            .events
            .iter()
            .map(|e| {
                format!(
                    r#"{{"loc":{},"kind":{},"bytes":{},"in_loop":{},"detail":{}}}"#,
                    e.loc.to_json(),
                    q(&e.kind),
                    e.bytes,
                    e.in_loop,
                    q(&e.detail),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let placement_json = self
            .placement
            .as_ref()
            .map_or_else(|| "null".to_owned(), PlacementReport::to_json);
        let residency_json = self
            .residency
            .iter()
            .map(|r| {
                format!(
                    r#"{{"slot":{},"version":{},"bytes":{},"status":{},"uploads":{},"readbacks":{},"evictions":{},"direct_render_binding":{}}}"#,
                    q(&r.slot),
                    r.version,
                    r.bytes,
                    q(&r.status),
                    r.uploads,
                    r.readbacks,
                    r.evictions,
                    r.direct_render_binding,
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let budgets_json = self
            .budgets
            .iter()
            .map(BudgetEval::to_json)
            .collect::<Vec<_>>()
            .join(",");
        let suggestions_json = self
            .suggestions
            .iter()
            .map(UnifiedSuggestion::to_json)
            .collect::<Vec<_>>()
            .join(",");

        format!(
            r#"{{"schema_version":1,"input":{},"source_kind":{},"deterministic":{},"build":{},"device_selector":{},"predicted":{{"is_estimate":true,"mir":{mir_json},"codegen":{codegen_pred},"gpu":{gpu_pred}}},"measured":{{"available":{},"is_estimate":false,"profile":{profile_json},"transfers":{transfers_json},"events":[{events_json}],"placement":{placement_json},"residency":[{residency_json}],"p99_ns":{},"energy_nj":{},"clones":{},"hidden_clones":{}}},"reconciliation":{},"budget_verdict":{},"budgets":[{budgets_json}],"suggestions":[{suggestions_json}]}}"#,
            q(&self.input),
            q(self.source_kind),
            self.deterministic,
            self.build.to_json(),
            self.device_selector.to_json(),
            self.measured_available,
            self.p99_ns.map_or_else(|| "null".to_owned(), |n| n.to_string()),
            self.energy_nj.map_or_else(|| "null".to_owned(), |n| n.to_string()),
            self.measured_clones
                .map_or_else(|| "null".to_owned(), |n| n.to_string()),
            self.measured_hidden_clones
                .map_or_else(|| "null".to_owned(), |n| n.to_string()),
            self.reconciliation.to_json(),
            q(self.budget_verdict),
        )
    }

    pub(crate) fn to_human(&self, view: ProfileView) -> String {
        let mut out = String::with_capacity(512);
        let _ = writeln!(
            out,
            "Perf Explanation: {} (source={}, deterministic={}, build={})",
            self.input,
            self.source_kind,
            self.deterministic,
            &self.build.compiler_content_sha256[..self.build.compiler_content_sha256.len().min(12)]
        );
        let _ = writeln!(
            out,
            "  device_selector: present={} gpu_symbols={} cpu_simd_dispatch={}",
            self.device_selector.present,
            self.device_selector.gpu_symbols.len(),
            self.device_selector.cpu_simd_dispatch_symbols.len()
        );
        if let Some(ref f) = self.mir_facts {
            let _ = writeln!(
                out,
                "  [predicted] loops={} clones={} (hidden={}) sync={} transfers={} (full_readbacks={}) allocs={} (in_loop={})",
                f.loop_block_count,
                f.clones.len(),
                f.hidden_clone_count(),
                f.synchronization.len(),
                f.transfers.len(),
                f.full_readback_count(),
                f.allocs.len(),
                f.loop_alloc_count()
            );
            for c in &f.clones {
                let _ = writeln!(
                    out,
                    "    clone [{}] {} ({}, in_loop={})",
                    c.kind,
                    c.loc.display_short(),
                    c.target_type,
                    c.in_loop
                );
            }
            for t in &f.transfers {
                let _ = writeln!(
                    out,
                    "    transfer [{}] {} (full_readback={}, in_loop={})",
                    t.kind,
                    t.loc.display_short(),
                    t.full_readback,
                    t.in_loop
                );
            }
        }
        if let Some(ref p) = self.profile {
            let _ = write!(out, "  [measured]\n{}", p.to_text(view));
        } else {
            let _ = writeln!(out, "  [measured] available=false");
        }
        if let Some(ref t) = self.transfers {
            let _ = writeln!(
                out,
                "  transfers: upload={} B frame_upload={} B explicit_rb={} B implicit_full_rb={} B host_copy={} B total={} B",
                t.initial_upload_bytes,
                t.per_frame_upload_bytes,
                t.explicit_readback_bytes,
                t.implicit_full_readback_bytes,
                t.host_copy_bytes,
                t.total_transfer_bytes()
            );
        }
        if self.reconciliation.checked {
            let _ = writeln!(
                out,
                "  reconciliation: ok={} mismatches={}",
                self.reconciliation.ok,
                self.reconciliation.mismatches.len()
            );
        }
        let _ = writeln!(out, "  budget_verdict: {}", self.budget_verdict);
        for b in &self.budgets {
            let _ = writeln!(
                out,
                "    budget {} limit={} status={} ({}: {})",
                b.key, b.limit, b.status, b.evidence_kind, b.reason
            );
        }
        if let Some(top) = self.suggestions.first() {
            let _ = writeln!(
                out,
                "  top_suggestion: {} [{}] target={} score={:.2}: {}",
                top.cause, top.source, top.target, top.score, top.evidence
            );
            let _ = writeln!(out, "    fix: {}", top.recommended_change);
        }
        out
    }
}

fn find_loop_blocks(func: &Function) -> BTreeSet<u32> {
    let n = func.blocks.len();
    let mut id_to_idx = BTreeMap::new();
    for (idx, bb) in func.blocks.iter().enumerate() {
        id_to_idx.insert(bb.id.0, idx);
    }
    let succs: Vec<Vec<usize>> = func
        .blocks
        .iter()
        .map(|bb| match &bb.terminator {
            Terminator::Goto(b) => id_to_idx.get(&b.0).copied().into_iter().collect(),
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => [then_block.0, else_block.0]
                .into_iter()
                .filter_map(|id| id_to_idx.get(&id).copied())
                .collect(),
            Terminator::SwitchInt {
                targets, otherwise, ..
            } => targets
                .iter()
                .map(|(_, b)| b.0)
                .chain(std::iter::once(otherwise.0))
                .filter_map(|id| id_to_idx.get(&id).copied())
                .collect(),
            Terminator::Call { next, .. } => id_to_idx.get(&next.0).copied().into_iter().collect(),
            Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {
                Vec::new()
            }
        })
        .collect();

    // Iterative Tarjan SCC to avoid stack overflow on large CFGs.
    let mut index = 0usize;
    let mut indices = vec![None; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut tarjan_stack = Vec::new();
    let mut loops = BTreeSet::new();

    for start in 0..n {
        if indices[start].is_some() {
            continue;
        }
        let mut work = vec![(start, 0usize)];
        indices[start] = Some(index);
        low[start] = index;
        index += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;

        while let Some((v, edge_idx)) = work.last_mut() {
            let cur = *v;
            if *edge_idx < succs[cur].len() {
                let w = succs[cur][*edge_idx];
                *edge_idx += 1;
                if indices[w].is_none() {
                    indices[w] = Some(index);
                    low[w] = index;
                    index += 1;
                    tarjan_stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    if let Some(wi) = indices[w] {
                        low[cur] = low[cur].min(wi);
                    }
                }
            } else {
                let cur_low = low[cur];
                let cur_idx = indices[cur];
                work.pop();
                if let Some((parent, _)) = work.last() {
                    low[*parent] = low[*parent].min(cur_low);
                }
                if cur_idx == Some(cur_low) {
                    let mut scc = Vec::new();
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        scc.push(w);
                        if w == cur {
                            break;
                        }
                    }
                    let is_loop = scc.len() >= 2
                        || (scc.len() == 1 && succs[scc[0]].contains(&scc[0]));
                    if is_loop {
                        for idx in scc {
                            loops.insert(func.blocks[idx].id.0);
                        }
                    }
                }
            }
        }
    }
    loops
}

fn find_clone_helper_chains(mir: &MirModule) -> BTreeMap<usize, Vec<String>> {
    let mut direct: BTreeSet<usize> = BTreeSet::new();
    let mut callers: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (idx, f) in mir.functions.iter().enumerate() {
        if matches!(
            f.intrinsic,
            Some(MirIntrinsic::SharedClone { .. } | MirIntrinsic::WeakClone { .. })
        ) || ident_has_word(&f.name, "clone")
        {
            direct.insert(idx);
        }
        for bb in &f.blocks {
            for stmt in &bb.stmts {
                if let Statement::Assign {
                    rvalue: Rvalue::Use(Operand::Copy(p)),
                    ..
                } = stmt
                {
                    if let Some(ty) = place_type(mir, f, p) {
                        if !mir.is_type_copy(&ty) {
                            direct.insert(idx);
                        }
                    }
                }
                if let Statement::Assign {
                    rvalue: Rvalue::BufferView { .. },
                    span,
                    ..
                } = stmt
                {
                    if bb.stmts.iter().any(|s| {
                        s.span() == *span
                            && matches!(
                                s,
                                Statement::Assign {
                                    rvalue: Rvalue::TableNew { .. },
                                    ..
                                }
                            )
                    }) {
                        direct.insert(idx);
                    }
                }
            }
            if let Terminator::Call {
                callee: Operand::FuncRef(fid),
                ..
            } = &bb.terminator
            {
                callers.entry(fid.index()).or_default().push(idx);
            }
        }
    }

    let mut chains: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut queue = std::collections::VecDeque::new();
    for &d in &direct {
        chains.insert(d, vec![mir.functions[d].name.clone()]);
        queue.push_back(d);
    }
    while let Some(callee) = queue.pop_front() {
        let Some(base_chain) = chains.get(&callee).cloned() else {
            continue;
        };
        if base_chain.len() >= 6 {
            continue;
        }
        if let Some(cs) = callers.get(&callee) {
            for &caller in cs {
                if let std::collections::btree_map::Entry::Vacant(e) = chains.entry(caller) {
                    let mut next = vec![mir.functions[caller].name.clone()];
                    next.extend(base_chain.iter().cloned());
                    e.insert(next);
                    queue.push_back(caller);
                }
            }
        }
    }
    chains
}

#[allow(clippy::too_many_arguments)]
fn check_operand_copy(
    mir: &MirModule,
    func: &Function,
    op: &Operand,
    loc: &SpanLoc,
    block_id: u32,
    in_loop: bool,
    explicit_clone: bool,
    clones: &mut Vec<CloneSite>,
) {
    let Operand::Copy(place) = op else { return };
    let Some(ty) = place_type(mir, func, place) else {
        return;
    };
    let is_copy = mir.is_type_copy(&ty);
    let size = llvm_type_size_align(mir, &ty, Target::Native).0;
    if !is_copy {
        clones.push(CloneSite {
            loc: loc.clone(),
            block_id,
            in_loop,
            kind: if explicit_clone {
                "explicit_clone"
            } else {
                "hidden_clone_copy"
            },
            explicit: explicit_clone,
            target_type: format!("{ty:?}"),
            estimated_bytes: (size > 0).then_some(size),
            call_chain: vec![func.name.clone()],
        });
    } else if in_loop && size >= 64 && !explicit_clone {
        clones.push(CloneSite {
            loc: loc.clone(),
            block_id,
            in_loop,
            kind: "hidden_large_copy",
            explicit: false,
            target_type: format!("{ty:?}"),
            estimated_bytes: Some(size),
            call_chain: vec![func.name.clone()],
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_call_target(
    target_fn: &Function,
    caller_name: &str,
    loc: &SpanLoc,
    block_id: u32,
    in_loop: bool,
    explicit_clone: bool,
    clone_helpers: &BTreeMap<usize, Vec<String>>,
    facts: &mut MirSpanFacts,
) {
    if let Some(ref intr) = target_fn.intrinsic {
        match intr {
            MirIntrinsic::SharedClone { .. } => {
                facts.clones.push(CloneSite {
                    loc: loc.clone(),
                    block_id,
                    in_loop,
                    kind: if explicit_clone {
                        "shared_clone"
                    } else {
                        "hidden_clone_call"
                    },
                    explicit: explicit_clone,
                    target_type: "Shared".to_owned(),
                    estimated_bytes: None,
                    call_chain: vec![caller_name.to_owned(), target_fn.name.clone()],
                });
                return;
            }
            MirIntrinsic::WeakClone { .. } => {
                facts.clones.push(CloneSite {
                    loc: loc.clone(),
                    block_id,
                    in_loop,
                    kind: if explicit_clone {
                        "weak_clone"
                    } else {
                        "hidden_clone_call"
                    },
                    explicit: explicit_clone,
                    target_type: "Weak".to_owned(),
                    estimated_bytes: None,
                    call_chain: vec![caller_name.to_owned(), target_fn.name.clone()],
                });
                return;
            }
            MirIntrinsic::LockAcquire
            | MirIntrinsic::LockRelease
            | MirIntrinsic::LockWith { .. } => {
                facts.synchronization.push(SyncSite {
                    loc: loc.clone(),
                    block_id,
                    in_loop,
                    kind: "lock",
                    detail: format!("{intr:?}"),
                });
            }
            MirIntrinsic::ChanSend { .. }
            | MirIntrinsic::ChanTrySendOwned { .. }
            | MirIntrinsic::ChanRecv { .. }
            | MirIntrinsic::ChanTryRecv { .. }
            | MirIntrinsic::ChanRecvState { .. }
            | MirIntrinsic::ChanRecvWait { .. }
            | MirIntrinsic::ChanSendWait { .. }
            | MirIntrinsic::ChanSelectWait => {
                facts.synchronization.push(SyncSite {
                    loc: loc.clone(),
                    block_id,
                    in_loop,
                    kind: "channel",
                    detail: format!("{intr:?}"),
                });
            }
            MirIntrinsic::AtomicU64Load
            | MirIntrinsic::AtomicU64Store
            | MirIntrinsic::AtomicU64FetchAdd
            | MirIntrinsic::AtomicU64CompareExchange
            | MirIntrinsic::AtomicBoolLoad
            | MirIntrinsic::AtomicBoolStore
            | MirIntrinsic::AtomicBoolSwap => {
                facts.synchronization.push(SyncSite {
                    loc: loc.clone(),
                    block_id,
                    in_loop,
                    kind: "atomic",
                    detail: format!("{intr:?}"),
                });
            }
            _ => {}
        }
    }

    let low_name = target_fn.name.to_ascii_lowercase();
    if low_name.ends_with(".readback")
        || low_name.ends_with("_readback")
        || low_name.ends_with("::readback")
        || low_name == "readback"
    {
        facts.has_gpu_capability = true;
        classify_gpu_call(
            "Gpu",
            "readback",
            loc,
            block_id,
            in_loop,
            &mut facts.synchronization,
            &mut facts.transfers,
        );
    }

    if let Some(chain) = clone_helpers.get(&target_fn.id.index()) {
        // Only flag non-trivial helper clone calls (avoid flagging the caller recursing into itself).
        if target_fn.name != caller_name {
            let mut full_chain = vec![caller_name.to_owned()];
            full_chain.extend(chain.iter().cloned());
            facts.clones.push(CloneSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                kind: if explicit_clone {
                    "explicit_clone"
                } else {
                    "hidden_clone_call"
                },
                explicit: explicit_clone,
                target_type: target_fn.name.clone(),
                estimated_bytes: None,
                call_chain: full_chain,
            });
        }
    }
}

fn classify_gpu_call(
    cap: &str,
    method: &str,
    loc: &SpanLoc,
    block_id: u32,
    in_loop: bool,
    sync: &mut Vec<SyncSite>,
    transfers: &mut Vec<TransferSite>,
) {
    let m = method.to_ascii_lowercase();
    match m.as_str() {
        "readback" | "map_read" | "copy_to_host" | "download" => {
            // Never infer narrow/bounded readbacks from variable names or comments in source text.
            let full = true;
            transfers.push(TransferSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                direction: "device_to_host",
                kind: "full_readback",
                full_readback: full,
                detail: format!("{cap}.{method}"),
                estimated_bytes: None,
            });
            sync.push(SyncSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                kind: "gpu_readback_sync",
                detail: format!("{cap}.{method}"),
            });
        }
        "map_write" | "upload" | "write_buffer" => {
            transfers.push(TransferSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                direction: "host_to_device",
                kind: "upload",
                full_readback: false,
                detail: format!("{cap}.{method}"),
                estimated_bytes: None,
            });
        }
        "submit" | "wait" | "fence_wait" | "cancel" | "barrier" => {
            sync.push(SyncSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                kind: "gpu_sync",
                detail: format!("{cap}.{method}"),
            });
        }
        "dispatch" => {
            transfers.push(TransferSite {
                loc: loc.clone(),
                block_id,
                in_loop,
                direction: "device_dispatch",
                kind: "dispatch",
                full_readback: false,
                detail: format!("{cap}.{method}"),
                estimated_bytes: None,
            });
        }
        _ => {}
    }
}

fn place_type(mir: &MirModule, func: &Function, place: &Place) -> Option<Type> {
    let mut ty = func.locals.get(place.local.index())?.ty.clone();
    for proj in &place.projections {
        ty = match proj {
            Projection::Field(idx) => match ty {
                Type::Struct(sid) => mir.structs.get(sid.index())?.fields.get(*idx as usize)?.ty.clone(),
                Type::Tuple(elems) => elems.get(*idx as usize)?.clone(),
                _ => return None,
            },
            Projection::Index(_) => match ty {
                Type::Array(inner, _) | Type::Slice { elem: inner, .. } => *inner,
                _ => return None,
            },
            Projection::Deref => match ty {
                Type::Ref { inner, .. } => *inner,
                _ => return None,
            },
            Projection::Downcast(_) => return Some(ty),
        };
    }
    Some(ty)
}

fn snippet_has_explicit_clone(snippet: &str) -> bool {
    let code = strip_comments_and_strings(snippet);
    let bytes = code.as_bytes();
    let needle = b"clone";
    let mut pos = 0;
    while let Some(rel) = code[pos..].find("clone") {
        let start = pos + rel;
        let end = start + needle.len();
        let before_ok = start == 0
            || !bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_';
        let rest = code[end..].trim_start();
        if before_ok && rest.starts_with('(') {
            return true;
        }
        pos = end;
    }
    false
}

fn ident_has_word(name: &str, word: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.eq_ignore_ascii_case(word))
}

fn strip_comments_and_strings(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut block_depth = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if block_depth > 0 {
            if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                block_depth += 1;
                i += 2;
                continue;
            }
            if ch == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                block_depth -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_str {
            if ch == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if ch == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn extract_slime_map_auto_symbol(line: &str) -> Option<String> {
    let idx = line.find("slime_map_")?;
    let rest = &line[idx..];
    let sym: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    sym.ends_with("_auto").then_some(sym)
}

fn j_u64(j: &Json, key: &str) -> u64 {
    j.get(key).and_then(Json::as_u64).unwrap_or(0)
}

fn format_json_f64(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    let rounded = (v * 10_000.0).round() / 10_000.0;
    format!("{rounded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_rejects_unavailable_and_estimate_only_evidence() {
        let specs = vec![
            BudgetSpec::parse("max_energy_nj=1000").expect("spec"),
            BudgetSpec::parse("max_gpu_ns=5000000").expect("spec"),
            BudgetSpec::parse("max_readback_bytes=64").expect("spec"),
        ];
        let est_profile = profile_report(&ProfileTrace {
            workload: "est".to_owned(),
            source: "gpu_cost_estimate".to_owned(),
            total_wall_ns: 1000,
            request_count: 1,
            gpu: vec![slime_replay::profiler::GpuEntry {
                pass: "main".to_owned(),
                stage: "compute".to_owned(),
                invocations: 64,
                memory_ns: 100,
                compute_ns: 100,
                texture_ns: 0,
                transfer_ns: 0,
                occupancy: 1.0,
                estimated: true,
            }],
            ..Default::default()
        });
        let (evals, verdict) = evaluate_budgets(
            &specs,
            None,
            None,
            None,
            &MeasuredView {
                profile: Some(&est_profile),
                transfers: None,
                p99_ns: None,
                energy_nj: None,
                clones: None,
                hidden_clones: None,
            },
        );
        assert_eq!(verdict, "rejected_unavailable_evidence");
        assert_eq!(evals[0].status, "unavailable");
        assert_eq!(evals[0].evidence_kind, "missing");
        assert_eq!(evals[1].status, "unavailable");
        assert_eq!(evals[1].evidence_kind, "predicted_rejected");
        assert_eq!(evals[2].status, "unavailable");
    }

    #[test]
    fn reconciliation_catches_one_byte_mismatch() {
        let rep = TransferTotals {
            initial_upload_bytes: 400,
            explicit_readback_bytes: 64,
            ..Default::default()
        };
        let mut ok_map = BTreeMap::new();
        ok_map.insert("initial_upload_bytes".to_owned(), 400);
        ok_map.insert("total_readback_bytes".to_owned(), 64);
        ok_map.insert("total_transfer_bytes".to_owned(), 464);
        let ok = reconcile_counters(Some(&rep), Some(&ok_map));
        assert!(ok.checked && ok.ok && ok.mismatches.is_empty());

        let mut bad_map = ok_map;
        bad_map.insert("total_readback_bytes".to_owned(), 65);
        let bad = reconcile_counters(Some(&rep), Some(&bad_map));
        assert!(bad.checked && !bad.ok && bad.mismatches.len() == 1);
        assert_eq!(bad.mismatches[0].counter, "total_readback_bytes");
    }

    #[test]
    fn device_selector_scan_distinguishes_cpu_simd_from_gpu_selector() {
        let cpu_only = scan_device_selectors(["T _slime_map_f32_auto\nT _slime_map_f32_simd"]);
        assert!(!cpu_only.present);
        assert!(cpu_only.gpu_symbols.is_empty());
        assert_eq!(cpu_only.cpu_simd_dispatch_symbols, vec!["slime_map_f32_auto"]);

        let gpu = scan_device_selectors(["U _MTLCreateSystemDefaultDevice\nT slime_map_f32_auto"]);
        assert!(gpu.present);
        assert_eq!(gpu.gpu_symbols, vec!["MTLCreateSystemDefaultDevice"]);
    }

    #[test]
    fn explicit_clone_ignores_comments_and_strings() {
        assert!(!snippet_has_explicit_clone("let y = x // x.clone()"));
        assert!(!snippet_has_explicit_clone("let y = x /* x.clone() */"));
        assert!(!snippet_has_explicit_clone("let s = \"a.clone()\""));
        assert!(!snippet_has_explicit_clone("let y = my_clone(x)"));
        assert!(!snippet_has_explicit_clone("let y = cyclone(x)"));
        assert!(snippet_has_explicit_clone("let y = x.clone()"));
        assert!(!ident_has_word("cyclone", "clone"));
        assert!(ident_has_word("dup_clone_helper", "clone"));
    }

    #[test]
    fn round2_review_regressions_fail_closed() {
        // 1. Mixed measured + estimated GPU passes must reject max_gpu_ns.
        let mixed = profile_report(&ProfileTrace {
            workload: "mixed".to_owned(),
            source: "mixed".to_owned(),
            total_wall_ns: 1_000,
            request_count: 1,
            gpu: vec![
                slime_replay::profiler::GpuEntry {
                    pass: "tiny".to_owned(),
                    stage: "compute".to_owned(),
                    invocations: 1,
                    memory_ns: 100,
                    compute_ns: 0,
                    texture_ns: 0,
                    transfer_ns: 0,
                    occupancy: 1.0,
                    estimated: false,
                },
                slime_replay::profiler::GpuEntry {
                    pass: "huge".to_owned(),
                    stage: "compute".to_owned(),
                    invocations: 1024,
                    memory_ns: 100_000_000,
                    compute_ns: 0,
                    texture_ns: 0,
                    transfer_ns: 0,
                    occupancy: 1.0,
                    estimated: true,
                },
            ],
            ..Default::default()
        });
        let (evals, verdict) = evaluate_budgets(
            &[BudgetSpec::parse("max_gpu_ns=1000").expect("spec")],
            None,
            None,
            None,
            &MeasuredView {
                profile: Some(&mixed),
                transfers: None,
                p99_ns: None,
                energy_nj: None,
                clones: None,
                hidden_clones: None,
            },
        );
        assert_eq!(verdict, "rejected_unavailable_evidence");
        assert_eq!(evals[0].evidence_kind, "predicted_rejected");

        // 2. Corrupted embedded independent_counters, budgets, and TransferTotals fail closed.
        assert!(parse_capture_json(r#"{"independent_counters":{"total_readback_bytes":"bad"}}"#).is_err());
        assert!(parse_capture_json(r#"{"budgets":[{"key":"max_readback_bytes","limit":-10}]}"#).is_err());
        assert!(parse_capture_json(r#"{"budgets":[{"key":"","limit":10}]}"#).is_err());
        assert!(parse_capture_json(r#"{"transfers":{"implicit_full_readback_bytes":"4096"}}"#).is_err());
        assert!(parse_capture_json(r#"{"transfers":{"implicit_full_readback_bytes":-1}}"#).is_err());

        // 3. Readback classification ignores variable/comment words like `summary`.
        let mut sync = Vec::new();
        let mut xfers = Vec::new();
        classify_gpu_call(
            "Gpu",
            "readback",
            &SpanLoc {
                file: Some("t.slime".to_owned()),
                line: Some(10),
                col: Some(5),
                snippet: Some("let summary = gpu_readback(buf) // prefix".to_owned()),
            },
            0,
            false,
            &mut sync,
            &mut xfers,
        );
        assert_eq!(xfers.len(), 1);
        assert!(xfers[0].full_readback);
        assert_eq!(xfers[0].kind, "full_readback");

        // 4. Truncated Wasm import count and custom section name length fail closed.
        let huge_import = b"\0asm\x01\x00\x00\x00\x02\x05\xff\xff\xff\xff\x0f";
        assert!(scan_wasm_device_selectors(huge_import).is_err());
        let bad_custom = b"\0asm\x01\x00\x00\x00\x00\x02\x09a";
        assert!(scan_wasm_device_selectors(bad_custom).is_err());

        // 5. max_allocs falls back to profile.alloc when transfers.total_allocations == 0.
        let prof_alloc = profile_report(&ProfileTrace {
            workload: "alloc".to_owned(),
            source: "vm".to_owned(),
            total_wall_ns: 10,
            request_count: 1,
            alloc: vec![slime_replay::profiler::AllocEntry {
                site: "f".to_owned(),
                alloc_count: 7,
                bytes_allocated: 128,
                bytes_freed: 0,
                peak_live_bytes: 128,
            }],
            ..Default::default()
        });
        let zero_xfer = TransferTotals::default();
        let (a_evals, a_verdict) = evaluate_budgets(
            &[BudgetSpec::parse("max_allocs=3").expect("spec")],
            None,
            None,
            None,
            &MeasuredView {
                profile: Some(&prof_alloc),
                transfers: Some(&zero_xfer),
                p99_ns: None,
                energy_nj: None,
                clones: None,
                hidden_clones: None,
            },
        );
        assert_eq!(a_verdict, "violated");
        assert_eq!(a_evals[0].observed, Some(7.0));
    }
}
