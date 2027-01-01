//! Glass-box codegen inspection (`slime explain codegen`).
//!
//! Reports real, non-fabricated facts from MIR, pre-opt and post-opt LLVM IR,
//! `llvm-objdump` disassembly, symbol tables matching `slime size --why`, and
//! Naga shader manifests (`BindingManifest` + pruned/active columns).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_diagnostics::{FileId, SourceMap};
use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions, GpuAddressSpace, GpuModule, GpuStage};
use slime_interop::ExportModule;
use slime_llvm::{emit_module, resolve_target_cpu, CodegenOptions, OptLevel, Target, TargetCpu};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_mir::no_alloc::{allocation_paths, table_new_may_allocate};
use slime_mir::{
    BinOp, CastKind, Function, Module as MirModule, Operand, Place, Projection, Rvalue, Span,
    Statement, Terminator, TrapCode, UnOp,
};
use slime_pkg::{compile_package_with_sources, CompilePkgOptions, TargetKind};

use crate::cartridge::rewrite_weak_trap_ir;
use crate::commands::{
    detect_app_adapter, json_escape, module_stem, read_source, render_diags, render_mapped_diags,
    resolve_package_dir, try_compile_interop,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Target selector for `slime explain codegen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExplainTarget {
    Native,
    Web,
    Gpu,
}

impl ExplainTarget {
    fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Web => "web",
            Self::Gpu => "gpu",
        }
    }
}

/// Parsed CLI options for `slime explain codegen`.
#[derive(Clone, Debug)]
pub(crate) struct CodegenArgs {
    pub file: String,
    pub func: String,
    pub target: ExplainTarget,
    pub opt: Option<OptLevel>,
    pub target_cpu: TargetCpu,
    pub simd128: Option<bool>,
    pub json: bool,
}

/// Source-to-MIR basic block summary.
#[derive(Clone, Debug)]
pub(crate) struct BlockSummary {
    pub id: u32,
    pub file: Option<String>,
    pub start_line: Option<u32>,
    pub end_line: Option<u32>,
    pub instruction_count: usize,
    pub instructions: Vec<String>,
}

/// A potential trap site observed in MIR.
#[derive(Clone, Debug)]
pub(crate) struct MirTrapSite {
    pub block_id: u32,
    pub line: Option<u32>,
    pub code: String,
    pub kind: String,
}

/// Per-trap-code comparison between MIR, pre-opt LLVM IR, post-opt LLVM IR, and machine code.
#[derive(Clone, Debug)]
pub(crate) struct TrapBreakdown {
    pub code: String,
    pub mir_count: usize,
    pub pre_opt_ir_count: usize,
    pub post_opt_ir_count: usize,
    pub elided_by_llvm: usize,
    pub survives_in_ir: bool,
}

/// A direct heap allocation site observed in MIR.
#[derive(Clone, Debug)]
pub(crate) struct MirAllocSite {
    pub block_id: u32,
    pub line: Option<u32>,
    pub kind: String,
}

/// A transitive allocation path from the inspected function.
#[derive(Clone, Debug)]
pub(crate) struct AllocChain {
    pub kind: String,
    pub path: Vec<String>,
}

/// Measured vectorization facts from post-opt LLVM IR and emitted disassembly.
#[derive(Clone, Debug)]
pub(crate) struct VectorizationReport {
    pub label: String,
    pub width_bits: u32,
    pub ir_vector_types: Vec<String>,
    pub ir_vector_op_count: usize,
    pub asm_vector_inst_count: usize,
    pub sample_asm_insts: Vec<String>,
}

/// Real codegen measurements from LLVM IR, object/WASM symbol table, and `llvm-objdump`.
#[derive(Clone, Debug)]
pub(crate) struct LlvmCodegenReport {
    pub opt_level: String,
    pub target_cpu: String,
    pub resolved_cpu: String,
    pub simd128: bool,
    pub symbol_name: String,
    pub symbol_present: bool,
    pub emitted_bytes: u64,
    pub artifact_raw_bytes: u64,
    pub size_source: &'static str,
    pub pre_opt_ir_found: bool,
    pub post_opt_ir_found: bool,
    pub pre_opt_trap_count: usize,
    pub post_opt_trap_count: usize,
    pub elided_trap_count: usize,
    pub asm_trap_count: usize,
    pub pre_opt_ir_traps: Vec<String>,
    pub surviving_ir_traps: Vec<String>,
    pub surviving_asm_traps: Vec<String>,
    pub heap_calls: Vec<String>,
    pub pre_opt_alloca_count: usize,
    pub stack_allocas: Vec<String>,
    pub stack_frame_bytes: Option<u32>,
    pub vectorization: VectorizationReport,
    pub remarks: Vec<String>,
    pub sync_ops: Vec<String>,
    pub device_selector_hits: Vec<String>,
    pub cpu_simd_dispatch_hits: Vec<String>,
}

/// Shader workgroup variable entry.
#[derive(Clone, Debug)]
pub(crate) struct WorkgroupVarReport {
    pub name: String,
    pub bytes: u32,
}

/// Binding entry for GPU uniform, storage, or opaque resource.
#[derive(Clone, Debug)]
pub(crate) struct GpuBindingReport {
    pub kind: String,
    pub name: String,
    pub group: u32,
    pub binding: u32,
    pub access: String,
    pub bytes: u32,
    pub align: u32,
    pub referenced: bool,
}

/// Column pruning entry (vertex SoA column or storage SoA column).
#[derive(Clone, Debug)]
pub(crate) struct GpuColumnReport {
    pub source: &'static str,
    pub table_name: String,
    pub column_name: String,
    pub stride_bytes: u32,
    pub location: Option<u32>,
    pub format: Option<String>,
    pub active: bool,
}

/// Naga shader inspection details for a `@gpu(...)` entry point.
#[derive(Clone, Debug)]
pub(crate) struct GpuCodegenReport {
    pub stage: String,
    pub workgroup_size: Option<[u32; 3]>,
    pub workgroup_storage_bytes: u32,
    pub workgroup_vars: Vec<WorkgroupVarReport>,
    pub wgsl_name: String,
    pub msl_name: String,
    pub hlsl_name: String,
    pub wgsl_bytes: usize,
    pub spirv_words: usize,
    pub msl_bytes: usize,
    pub hlsl_bytes: usize,
    pub bindings: Vec<GpuBindingReport>,
    pub active_columns: Vec<GpuColumnReport>,
    pub pruned_columns: Vec<GpuColumnReport>,
    pub active_vertex_row_bytes: u32,
}

/// Structured report produced by `slime explain codegen`.
#[derive(Clone, Debug)]
pub(crate) struct CodegenExplainReport {
    pub file: String,
    pub func_name: String,
    pub export_symbol: Option<String>,
    pub target: ExplainTarget,
    pub no_alloc_attr: bool,
    pub no_alloc_verified: bool,
    pub blocks: Vec<BlockSummary>,
    pub mir_traps: Vec<MirTrapSite>,
    pub trap_breakdown: Vec<TrapBreakdown>,
    pub mir_heap_allocs: Vec<MirAllocSite>,
    pub alloc_chains: Vec<AllocChain>,
    pub llvm: Option<LlvmCodegenReport>,
    pub gpu: Option<GpuCodegenReport>,
    pub build: Option<crate::perf_explain::BuildInfo>,
    pub device_selector: Option<crate::perf_explain::DeviceSelectorReport>,
    pub span_facts: Option<crate::perf_explain::MirSpanFacts>,
    pub budgets: Vec<crate::perf_explain::BudgetEval>,
    pub budget_verdict: &'static str,
}

impl CodegenExplainReport {
    pub(crate) fn target_str(&self) -> &'static str {
        self.target.as_str()
    }
}

impl CodegenArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut file = None;
        let mut func = None;
        let mut target = ExplainTarget::Native;
        let mut opt = None;
        let mut target_cpu = None;
        let mut simd128 = None;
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
                "--json" => json = true,
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime explain codegen`"));
                }
                pos => {
                    if file.is_some() {
                        return Err(format!("unexpected extra argument `{pos}`"));
                    }
                    file = Some(pos.to_owned());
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
            file: file.ok_or(
                "usage: slime explain codegen <file|pkg> --fn <NAME> [--target native|web|gpu] [--opt speed|size|none] [--target-cpu ...] [--simd128|--no-simd128] [--json]",
            )?,
            func: func.ok_or("missing required `--fn <NAME>` for `slime explain codegen`")?,
            target,
            opt,
            target_cpu: target_cpu.unwrap_or_default(),
            simd128,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let report = analyze_codegen(&self)?;
        if self.json {
            println!("{}", report.to_json());
        } else {
            print!("{}", report.to_human());
        }
        Ok(0)
    }
}

pub(crate) struct LoadedProgram {
    pub stem: String,
    pub sources: SourceMap,
    pub mir: MirModule,
    pub interop: Option<ExportModule>,
    pub gpu: Option<GpuModule>,
}

pub(crate) fn load_program(args: &CodegenArgs) -> Result<LoadedProgram, String> {
    let opt = default_opt(args.target, args.opt);
    let profile = if opt == OptLevel::O0 {
        BuildProfile::Dev
    } else {
        BuildProfile::Release
    };
    let target_kind = if args.target == ExplainTarget::Web {
        TargetKind::Web
    } else {
        TargetKind::Native
    };
    let mut sources = SourceMap::new();
    if let Some(pkg_dir) = resolve_package_dir(&args.file) {
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: target_kind,
                profile,
                locked: false,
                offline: true,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| render_mapped_diags(&sources, &diags, args.json))?;
        let interop = (!pkg.interop.functions.is_empty()).then_some(pkg.interop);
        Ok(LoadedProgram {
            stem: pkg.graph.root_name.replace('-', "_"),
            sources,
            mir: pkg.mir,
            interop,
            gpu: pkg.gpu,
        })
    } else {
        let src = read_source(&args.file)?;
        sources.add_file(&args.file, src.clone());
        let stem = module_stem(&args.file);
        let edition = slime_pkg::Manifest::source_edition(Path::new(&args.file))?;
        let mut mir = compile_to_mir_for_target_with_edition(
            &stem, &src, profile, target_kind.pointer_width(), edition,
        )
            .map_err(|diags| render_diags(&args.file, &src, &diags, args.json))?;
        verify_mir(&mut mir).map_err(|diags| render_diags(&args.file, &src, &diags, args.json))?;
        let interop = try_compile_interop(&args.file, &src, slime_pkg::AbiExports::ExplicitOnly).ok().flatten();
        Ok(LoadedProgram {
            stem,
            sources,
            mir,
            interop,
            gpu: crate::commands::compile_gpu_source(&args.file, &src, args.json)
                .ok()
                .filter(|gm| gm.functions.iter().any(|f| f.stage.is_some())),
        })
    }
}

fn default_opt(target: ExplainTarget, opt: Option<OptLevel>) -> OptLevel {
    opt.unwrap_or(match target {
        ExplainTarget::Web => OptLevel::Oz,
        ExplainTarget::Native | ExplainTarget::Gpu => OptLevel::O3,
    })
}

fn resolve_function<'a>(
    file: &str,
    requested: &str,
    mir: &'a MirModule,
    interop: Option<&ExportModule>,
    gpu_mod: Option<&GpuModule>,
) -> Result<(&'a Function, Option<String>), String> {
    if let Some(f) = mir.func_by_name(requested) {
        let export_symbol = interop.and_then(|em| {
            em.functions
                .iter()
                .find(|ef| ef.name == f.name)
                .map(|ef| ef.export_symbol.clone())
        });
        return Ok((f, export_symbol));
    }
    if let Some(em) = interop {
        if let Some(ef) = em.functions.iter().find(|ef| ef.export_symbol == requested) {
            if let Some(f) = mir.func_by_name(&ef.name) {
                return Ok((f, Some(ef.export_symbol.clone())));
            }
        }
    }
    let mut names: Vec<&str> = mir
        .functions
        .iter()
        .filter(|f| !f.name.starts_with("__test_"))
        .map(|f| f.name.as_str())
        .collect();
    if let Some(gm) = gpu_mod {
        names.extend(
            gm.functions
                .iter()
                .filter(|f| f.stage.is_some())
                .map(|f| f.name.as_str()),
        );
    }
    names.sort_unstable();
    names.dedup();
    let preview = if names.len() > 24 {
        format!("{} ... (+{} more)", names[..24].join(", "), names.len() - 24)
    } else {
        names.join(", ")
    };
    Err(format!(
        "function `{requested}` not found in `{file}` (available: {preview})"
    ))
}

/// Analyzes a single function across MIR, LLVM IR / machine code, and Naga GPU output.
pub(crate) fn analyze_codegen(args: &CodegenArgs) -> Result<CodegenExplainReport, String> {
    let loaded = load_program(args)?;
    let gpu_mod = loaded.gpu.as_ref();

    let (func, export_symbol) = match resolve_function(
        &args.file,
        &args.func,
        &loaded.mir,
        loaded.interop.as_ref(),
        gpu_mod,
    ) {
        Ok(found) => found,
        Err(err) => {
            // `@gpu` entry points are lowered into `GpuModule` rather than `MirModule`.
            if let Some(gm) = gpu_mod {
                if gm.functions.iter().any(|f| f.name == args.func && f.stage.is_some()) {
                    let gpu = analyze_gpu(gm, &args.func)?;
                    return Ok(CodegenExplainReport {
                        file: args.file.clone(),
                        func_name: args.func.clone(),
                        export_symbol: None,
                        target: args.target,
                        no_alloc_attr: true,
                        no_alloc_verified: true,
                        blocks: Vec::new(),
                        mir_traps: Vec::new(),
                        trap_breakdown: Vec::new(),
                        mir_heap_allocs: Vec::new(),
                        alloc_chains: Vec::new(),
                        llvm: None,
                        gpu: Some(gpu),
                        build: Some(crate::perf_explain::BuildInfo::for_codegen(
                            &loaded.sources,
                            args.target,
                            None,
                        )),
                        device_selector: Some(crate::perf_explain::DeviceSelectorReport {
                            present: true,
                            gpu_symbols: vec!["@gpu".to_owned()],
                            cpu_simd_dispatch_symbols: Vec::new(),
                        }),
                        span_facts: None,
                        budgets: Vec::new(),
                        budget_verdict: "ok",
                    });
                }
            }
            return Err(err);
        }
    };

    let (blocks, mir_traps, mir_heap_allocs) =
        inspect_mir_function(&loaded.sources, &loaded.mir, func);
    let paths = allocation_paths(&loaded.mir, func);
    let no_alloc_verified = paths.is_empty();
    let alloc_chains = paths
        .into_iter()
        .map(|site| AllocChain {
            kind: site.kind.to_owned(),
            path: site
                .hops
                .into_iter()
                .map(|(fid, _)| loaded.mir.functions[fid.index()].name.clone())
                .collect(),
        })
        .collect();

    let gpu = if args.target == ExplainTarget::Gpu || func.gpu_stage.is_some() {
        let gm = gpu_mod
            .ok_or_else(|| format!("`{}` contains no `@gpu` shader module", args.file))?;
        Some(analyze_gpu(gm, &func.name)?)
    } else {
        None
    };

    let llvm = if args.target == ExplainTarget::Gpu || func.gpu_stage.is_some() {
        None
    } else {
        Some(analyze_llvm(args, &loaded, func, export_symbol.as_deref())?)
    };

    let trap_breakdown = build_trap_breakdown(&mir_traps, llvm.as_ref());
    let span_facts = crate::perf_explain::analyze_mir_span_facts(&loaded.sources, &loaded.mir, func);
    let build = crate::perf_explain::BuildInfo::for_codegen(&loaded.sources, args.target, llvm.as_ref());
    let device_selector = if let Some(ref l) = llvm {
        let mut gpu_set: BTreeSet<String> = l.device_selector_hits.iter().cloned().collect();
        let mut cpu_set: BTreeSet<String> = l.cpu_simd_dispatch_hits.iter().cloned().collect();
        let extra = crate::perf_explain::scan_device_selectors(
            std::iter::once(l.symbol_name.as_str()).chain(l.heap_calls.iter().map(String::as_str)),
        );
        gpu_set.extend(extra.gpu_symbols);
        cpu_set.extend(extra.cpu_simd_dispatch_symbols);
        if span_facts.has_gpu_capability {
            gpu_set.insert("Gpu".to_owned());
        }
        crate::perf_explain::DeviceSelectorReport {
            present: !gpu_set.is_empty(),
            gpu_symbols: gpu_set.into_iter().collect(),
            cpu_simd_dispatch_symbols: cpu_set.into_iter().collect(),
        }
    } else {
        crate::perf_explain::DeviceSelectorReport {
            present: span_facts.has_gpu_capability,
            gpu_symbols: if span_facts.has_gpu_capability {
                vec!["@gpu".to_owned()]
            } else {
                Vec::new()
            },
            cpu_simd_dispatch_symbols: Vec::new(),
        }
    };
    let (budgets, budget_verdict) = crate::perf_explain::evaluate_budgets(
        &[],
        Some(func.is_no_alloc),
        Some(no_alloc_verified),
        Some(&span_facts),
        &crate::perf_explain::MeasuredView {
            profile: None,
            transfers: None,
            p99_ns: None,
            energy_nj: None,
            clones: None,
            hidden_clones: None,
        },
    );

    Ok(CodegenExplainReport {
        file: args.file.clone(),
        func_name: func.name.clone(),
        export_symbol,
        target: args.target,
        no_alloc_attr: func.is_no_alloc,
        no_alloc_verified,
        blocks,
        mir_traps,
        trap_breakdown,
        mir_heap_allocs,
        alloc_chains,
        llvm,
        gpu,
        build: Some(build),
        device_selector: Some(device_selector),
        span_facts: Some(span_facts),
        budgets,
        budget_verdict,
    })
}

fn span_line(sources: &SourceMap, span: Span) -> Option<(String, u32)> {
    if span.is_synthetic() {
        return None;
    }
    let src = sources.get(FileId(span.file))?;
    let line = src.line_col(span.start).line as u32;
    Some((src.name().to_owned(), line))
}

fn place_has_index(place: &Place) -> bool {
    place
        .projections
        .iter()
        .any(|p| matches!(p, Projection::Index(_)))
}

fn operand_has_index(op: &Operand) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_has_index(p),
        Operand::Const(_) | Operand::FuncRef(_) => false,
    }
}

fn binop_trap(op: BinOp) -> Option<(&'static str, &'static str)> {
    match op {
        BinOp::CheckedAdd => Some(("IntegerOverflow", "CheckedAdd")),
        BinOp::CheckedSub => Some(("IntegerOverflow", "CheckedSub")),
        BinOp::CheckedMul => Some(("IntegerOverflow", "CheckedMul")),
        BinOp::CheckedDiv => Some(("DivideByZero", "CheckedDiv")),
        BinOp::CheckedRem => Some(("DivideByZero", "CheckedRem")),
        BinOp::Shl => Some(("IntegerOverflow", "CheckedShl")),
        BinOp::Shr => Some(("IntegerOverflow", "CheckedShr")),
        _ => None,
    }
}

fn cast_trap(kind: CastKind) -> Option<&'static str> {
    match kind {
        CastKind::I64ToI32Checked
        | CastKind::U64ToU32Checked
        | CastKind::I64ToU64Checked
        | CastKind::U64ToI64Checked
        | CastKind::I32ToU32Checked
        | CastKind::U32ToI32Checked
        | CastKind::F32ToI32Checked
        | CastKind::F32ToU32Checked
        | CastKind::F64ToU32Checked
        | CastKind::F64ToI64Checked => Some("IntegerOverflow"),
        _ => None,
    }
}

fn inspect_mir_function(
    sources: &SourceMap,
    mir: &MirModule,
    func: &Function,
) -> (Vec<BlockSummary>, Vec<MirTrapSite>, Vec<MirAllocSite>) {
    let mut blocks = Vec::with_capacity(func.blocks.len());
    let mut traps = Vec::new();
    let mut allocs = Vec::new();

    for bb in &func.blocks {
        let mut file = None;
        let mut min_line: Option<u32> = None;
        let mut max_line: Option<u32> = None;
        let mut instructions = Vec::with_capacity(bb.stmts.len() + 1);

        let mut note_span = |sp: Span| {
            if let Some((f, line)) = span_line(sources, sp) {
                if file.is_none() {
                    file = Some(f);
                }
                min_line = Some(min_line.map_or(line, |m| m.min(line)));
                max_line = Some(max_line.map_or(line, |m| m.max(line)));
            }
        };

        for stmt in &bb.stmts {
            let line = span_line(sources, stmt.span()).map(|(_, l)| l);
            note_span(stmt.span());
            instructions.push(format_stmt(mir, stmt));
            collect_stmt_traps_and_allocs(mir, bb.id.0, line, stmt, &mut traps, &mut allocs);
        }

        let term_line = span_line(sources, bb.terminator.span()).map(|(_, l)| l);
        note_span(bb.terminator.span());
        instructions.push(format_terminator(mir, &bb.terminator));
        collect_term_traps(bb.id.0, term_line, &bb.terminator, &mut traps);

        blocks.push(BlockSummary {
            id: bb.id.0,
            file,
            start_line: min_line,
            end_line: max_line,
            instruction_count: instructions.len(),
            instructions,
        });
    }

    (blocks, traps, allocs)
}

fn collect_stmt_traps_and_allocs(
    mir: &MirModule,
    block_id: u32,
    line: Option<u32>,
    stmt: &Statement,
    traps: &mut Vec<MirTrapSite>,
    allocs: &mut Vec<MirAllocSite>,
) {
    let mut push_trap = |code: &str, kind: &str| {
        traps.push(MirTrapSite {
            block_id,
            line,
            code: code.to_owned(),
            kind: kind.to_owned(),
        });
    };
    let mut push_alloc = |kind: &str| {
        allocs.push(MirAllocSite {
            block_id,
            line,
            kind: kind.to_owned(),
        });
    };
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if place_has_index(place) {
                push_trap("OutOfBounds", "SliceIndex");
            }
            match rvalue {
                Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } => {
                    if operand_has_index(op) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                    if matches!(rvalue, Rvalue::UnaryOp { op: UnOp::CheckedNeg, .. }) {
                        push_trap("IntegerOverflow", "CheckedNeg");
                    }
                }
                Rvalue::Cast { kind, operand } => {
                    if operand_has_index(operand) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                    if let Some(code) = cast_trap(*kind) {
                        push_trap(code, "CheckedCast");
                    }
                }
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    if operand_has_index(lhs) || operand_has_index(rhs) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                    if let Some((code, kind)) = binop_trap(*op) {
                        push_trap(code, kind);
                    }
                }
                Rvalue::Aggregate { operands, .. } => {
                    if operands.iter().any(operand_has_index) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                }
                Rvalue::Borrow { place: bp, .. } => {
                    if place_has_index(bp) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                }
                Rvalue::Subslice { place: sp, start, end, .. } => {
                    if place_has_index(sp) || operand_has_index(start) || operand_has_index(end) {
                        push_trap("OutOfBounds", "SliceIndex");
                    }
                    push_trap("OutOfBounds", "Subslice");
                }
                Rvalue::Alloc { .. } => push_alloc("Alloc"),
                Rvalue::TableNew { table_id, capacity }
                    if table_new_may_allocate(mir, *table_id, capacity) => push_alloc("TableNew"),
                Rvalue::TableInsert { .. } => push_alloc("TableInsert"),
                Rvalue::ColumnsNew { .. } => push_alloc("ColumnsNew"),
                Rvalue::ColumnsIntoTable { .. } => push_alloc("ColumnsIntoTable"),
                Rvalue::ColumnsGetAt { .. } => push_trap("OutOfBounds", "ColumnsGetAt"),
                Rvalue::TableGetAt { .. } => push_trap("OutOfBounds", "TableGetAt"),
                Rvalue::TableHandleAt { .. } => push_trap("OutOfBounds", "TableHandleAt"),
                Rvalue::TableGet { .. } => push_trap("StaleHandle", "TableGet"),
                Rvalue::TableGetMut { .. } => push_trap("StaleHandle", "TableGetMut"),
                _ => {}
            }
        }
        Statement::TableReserve { .. } => push_alloc("TableReserve"),
        Statement::ColumnsReserve { .. } => push_alloc("ColumnsReserve"),
        Statement::ColumnsPush { .. } => push_alloc("ColumnsPush"),
        Statement::TableSet { .. } => push_trap("StaleHandle", "TableSet"),
        Statement::TableSetAt { .. } => push_trap("OutOfBounds", "TableSetAt"),
        Statement::TableRemove { .. } => push_trap("StaleHandle", "TableRemove"),
        Statement::TableSwapRemove { .. } => push_trap("StaleHandle", "TableSwapRemove"),
        Statement::TableTake { .. } => push_trap("StaleHandle", "TableTake"),
        Statement::ColumnsSetAt { .. } => push_trap("OutOfBounds", "ColumnsSetAt"),
        Statement::ColumnsRemove { .. } => push_trap("OutOfBounds", "ColumnsRemove"),
        Statement::ColumnsSwapRemove { .. } => push_trap("OutOfBounds", "ColumnsSwapRemove"),
        Statement::Assert { code, .. } => push_trap(code.as_str(), "Assert"),
        _ => {}
    }
}

fn collect_term_traps(
    block_id: u32,
    line: Option<u32>,
    term: &Terminator,
    traps: &mut Vec<MirTrapSite>,
) {
    let mut push = |code: &str, kind: &str| {
        traps.push(MirTrapSite {
            block_id,
            line,
            code: code.to_owned(),
            kind: kind.to_owned(),
        });
    };
    match term {
        Terminator::Branch { cond, .. } | Terminator::SwitchInt { discr: cond, .. }
        | Terminator::Return { value: cond, .. } => {
            if operand_has_index(cond) {
                push("OutOfBounds", "SliceIndex");
            }
        }
        Terminator::Call { callee, args, dst, .. } => {
            if operand_has_index(callee)
                || args.iter().any(operand_has_index)
                || dst.as_ref().is_some_and(place_has_index)
            {
                push("OutOfBounds", "SliceIndex");
            }
        }
        Terminator::Trap { code, .. } => push(code.as_str(), "Trap"),
        Terminator::Goto(_) | Terminator::Unreachable { .. } => {}
    }
}

fn format_stmt(mir: &MirModule, stmt: &Statement) -> String {
    match stmt {
        Statement::Assign { rvalue, .. } => match rvalue {
            Rvalue::Use(_) => "Assign(Use)".to_owned(),
            Rvalue::Borrow { mutable: true, .. } => "Assign(BorrowMut)".to_owned(),
            Rvalue::Borrow { mutable: false, .. } => "Assign(Borrow)".to_owned(),
            Rvalue::BinaryOp { op, .. } => format!("Assign(BinaryOp::{op:?})"),
            Rvalue::UnaryOp { op, .. } => format!("Assign(UnaryOp::{op:?})"),
            Rvalue::Cast { kind, .. } => format!("Assign(Cast::{kind:?})"),
            Rvalue::Aggregate { kind, .. } => format!("Assign(Aggregate::{kind:?})"),
            Rvalue::EnumTag(_) => "Assign(EnumTag)".to_owned(),
            Rvalue::HandleParts(_) => "Assign(HandleParts)".to_owned(),
            Rvalue::StaticBytes(b) => format!("Assign(StaticBytes[{}])", b.len()),
            Rvalue::Subslice { mutable, .. } => {
                if *mutable { "Assign(SubsliceMut)" } else { "Assign(Subslice)" }.to_owned()
            }
            Rvalue::SliceOffset { .. } => "Assign(SliceOffset)".to_owned(),
            Rvalue::Len(_) => "Assign(Len)".to_owned(),
            Rvalue::ReadGlobal(gid) => format!("Assign(ReadGlobal({}))", gid.0),
            Rvalue::TableNew { .. } => "Assign(TableNew)".to_owned(),
            Rvalue::TableLen { .. } => "Assign(TableLen)".to_owned(),
            Rvalue::TableMetric { metric, .. } => format!("Assign(TableMetric::{metric:?})"),
            Rvalue::BufferCapacity { .. } => "Assign(BufferCapacity)".to_owned(),
            Rvalue::BufferView { .. } => "Assign(BufferView)".to_owned(),
            Rvalue::FreezeBuffer { .. } => "Assign(FreezeBuffer)".to_owned(),
            Rvalue::TableContains { .. } => "Assign(TableContains)".to_owned(),
            Rvalue::TableInsert { .. } => "Assign(TableInsert)".to_owned(),
            Rvalue::TableTryInsert { .. } => "Assign(TableTryInsert)".to_owned(),
            Rvalue::TableGet { .. } => "Assign(TableGet)".to_owned(),
            Rvalue::TableGetMut { .. } => "Assign(TableGetMut)".to_owned(),
            Rvalue::TableGetAt { .. } => "Assign(TableGetAt)".to_owned(),
            Rvalue::TableHandleAt { .. } => "Assign(TableHandleAt)".to_owned(),
            Rvalue::ColumnsNew { .. } => "Assign(ColumnsNew)".to_owned(),
            Rvalue::ColumnsLen { .. } => "Assign(ColumnsLen)".to_owned(),
            Rvalue::ColumnsCap { .. } => "Assign(ColumnsCap)".to_owned(),
            Rvalue::ColumnsTryPush { .. } => "Assign(ColumnsTryPush)".to_owned(),
            Rvalue::ColumnsGetAt { .. } => "Assign(ColumnsGetAt)".to_owned(),
            Rvalue::ColumnsProject { fields, mutable, .. } => format!(
                "Assign(ColumnsProject({}{fields:?}))",
                if *mutable { "mut " } else { "" }
            ),
            Rvalue::ColumnsViewLen { .. } => "Assign(ColumnsViewLen)".to_owned(),
            Rvalue::ColumnsViewField { field_pos, .. } => {
                format!("Assign(ColumnsViewField({field_pos}))")
            }
            Rvalue::TableIntoColumns { .. } => "Assign(TableIntoColumns)".to_owned(),
            Rvalue::ColumnsIntoTable { .. } => "Assign(ColumnsIntoTable)".to_owned(),
            Rvalue::Alloc { .. } => "Assign(Alloc)".to_owned(),
        },
        Statement::WriteGlobal { global, .. } => format!("WriteGlobal({})", global.0),
        Statement::TableReserve { .. } => "TableReserve".to_owned(),
        Statement::TableSet { .. } => "TableSet".to_owned(),
        Statement::TableSetAt { .. } => "TableSetAt".to_owned(),
        Statement::TableRemove { .. } => "TableRemove".to_owned(),
        Statement::TableSwapRemove { .. } => "TableSwapRemove".to_owned(),
        Statement::TableTake { swap: false, .. } => "TableTake".to_owned(),
        Statement::TableTake { swap: true, .. } => "TableSwapTake".to_owned(),
        Statement::TableRetainMut { callback, .. } => {
            format!("TableRetainMut({})", mir.functions[callback.index()].name)
        }
        Statement::TablePairMut { callback, .. } => {
            format!("TablePairMut({})", mir.functions[callback.index()].name)
        }
        Statement::TableForEachPairMut { callback, .. } => {
            format!("TableForEachPairMut({})", mir.functions[callback.index()].name)
        }
        Statement::ColumnsReserve { .. } => "ColumnsReserve".to_owned(),
        Statement::ColumnsClear { .. } => "ColumnsClear".to_owned(),
        Statement::ColumnsPush { .. } => "ColumnsPush".to_owned(),
        Statement::ColumnsSetAt { .. } => "ColumnsSetAt".to_owned(),
        Statement::ColumnsPop { .. } => "ColumnsPop".to_owned(),
        Statement::ColumnsRemove { .. } => "ColumnsRemove".to_owned(),
        Statement::ColumnsSwapRemove { .. } => "ColumnsSwapRemove".to_owned(),
        Statement::ColumnsRetainMut { callback, .. } => {
            format!("ColumnsRetainMut({})", mir.functions[callback.index()].name)
        }
        Statement::ColumnsWithAt { callback, mutable, .. } => {
            let kind = if *mutable { "mut" } else { "read" };
            format!("ColumnsWithAt({kind}, {})", mir.functions[callback.index()].name)
        }
        Statement::Swap { .. } => "Swap".to_owned(),
        Statement::CapabilityCall { cap, method, .. } => format!("CapabilityCall({cap}.{method})"),
        Statement::Print { format, newline, .. } => {
            format!("{}({format:?})", if *newline { "Println" } else { "Print" })
        }
        Statement::Drop { .. } => "Drop".to_owned(),
        Statement::StorageLive { local, .. } => format!("StorageLive(_{})", local.0),
        Statement::StorageDead { local, .. } => format!("StorageDead(_{})", local.0),
        Statement::Assert { code, .. } => format!("Assert({})", code.as_str()),
        Statement::Nop { .. } => "Nop".to_owned(),
    }
}

fn format_terminator(mir: &MirModule, term: &Terminator) -> String {
    match term {
        Terminator::Goto(b) => format!("Goto(bb{})", b.0),
        Terminator::Branch { then_block, else_block, .. } => {
            format!("Branch(bb{}, bb{})", then_block.0, else_block.0)
        }
        Terminator::SwitchInt { targets, otherwise, .. } => {
            format!("SwitchInt({} arms, otherwise=bb{})", targets.len(), otherwise.0)
        }
        Terminator::Call { callee, next, .. } => {
            let name = match callee {
                Operand::FuncRef(fid) => mir.functions[fid.index()].name.clone(),
                _ => "indirect".to_owned(),
            };
            format!("Call({name}) -> bb{}", next.0)
        }
        Terminator::Return { .. } => "Return".to_owned(),
        Terminator::Trap { code, .. } => format!("Trap({})", code.as_str()),
        Terminator::Unreachable { .. } => "Unreachable".to_owned(),
    }
}

fn analyze_gpu(gpu_mod: &GpuModule, func_name: &str) -> Result<GpuCodegenReport, String> {
    let Some(gfn) = gpu_mod
        .functions
        .iter()
        .find(|f| f.name == func_name && f.stage.is_some())
    else {
        let mut entries: Vec<&str> = gpu_mod
            .functions
            .iter()
            .filter(|f| f.stage.is_some())
            .map(|f| f.name.as_str())
            .collect();
        entries.sort_unstable();
        return Err(format!(
            "function `{func_name}` is not a `@gpu` entry point (available @gpu entries: {})",
            if entries.is_empty() {
                "none".to_owned()
            } else {
                entries.join(", ")
            }
        ));
    };

    let bundle = compile_gpu_module(gpu_mod, &BackendLimits::default(), &CompileOptions::default())
        .map_err(|e| format!("GPU compile failed: {e}"))?;
    let entry_names = bundle
        .manifest
        .entry_points
        .iter()
        .find(|e| e.source_name == func_name)
        .ok_or_else(|| format!("missing emitted GPU entry point `{func_name}`"))?;

    let mut workgroup_vars = Vec::new();
    for g in &gpu_mod.globals {
        if g.space == GpuAddressSpace::WorkGroup {
            let bytes = slime_gpu::compute_type_layout(gpu_mod, &g.ty, slime_gpu::LayoutRule::Std430)
                .ok()
                .and_then(|tl| tl.size)
                .unwrap_or(0);
            workgroup_vars.push(WorkgroupVarReport {
                name: g.name.clone(),
                bytes,
            });
        }
    }

    let mut bindings = Vec::new();
    for u in &bundle.manifest.uniforms {
        bindings.push(GpuBindingReport {
            kind: "uniform".to_owned(),
            name: u.name.clone(),
            group: u.group,
            binding: u.binding,
            access: "read".to_owned(),
            bytes: u.byte_size,
            align: u.align,
            referenced: true,
        });
    }
    let mut active_columns = Vec::new();
    let mut pruned_columns = Vec::new();
    for s in &bundle.manifest.storage_columns {
        bindings.push(GpuBindingReport {
            kind: "storage".to_owned(),
            name: s.name.clone(),
            group: s.group,
            binding: s.binding,
            access: if s.read_write { "read_write" } else { "read" }.to_owned(),
            bytes: s.elem_stride,
            align: s.elem_align,
            referenced: s.referenced,
        });
        if let (Some(tbl), Some(col)) = (&s.table_name, &s.column_name) {
            let entry = GpuColumnReport {
                source: "storage",
                table_name: tbl.clone(),
                column_name: col.clone(),
                stride_bytes: s.elem_stride,
                location: None,
                format: None,
                active: s.referenced,
            };
            if s.referenced {
                active_columns.push(entry);
            } else {
                pruned_columns.push(entry);
            }
        }
    }
    for r in &bundle.manifest.resources {
        let used = r.entries.iter().any(|e| e == &entry_names.shader_name);
        bindings.push(GpuBindingReport {
            kind: r.kind.to_owned(),
            name: r.name.clone(),
            group: r.group,
            binding: r.binding,
            access: "read".to_owned(),
            bytes: 0,
            align: 0,
            referenced: used,
        });
    }
    for v in &bundle.manifest.vertex_columns {
        let entry = GpuColumnReport {
            source: "vertex",
            table_name: v.table_name.clone(),
            column_name: v.column_name.clone(),
            stride_bytes: v.stride_bytes,
            location: v.location,
            format: v.format.map(str::to_owned),
            active: v.active,
        };
        if v.active {
            active_columns.push(entry);
        } else {
            pruned_columns.push(entry);
        }
    }

    let stage = match gfn.stage {
        Some(GpuStage::Vertex) => "vertex",
        Some(GpuStage::Fragment) => "fragment",
        Some(GpuStage::Compute) => "compute",
        None => "helper",
    };

    Ok(GpuCodegenReport {
        stage: stage.to_owned(),
        workgroup_size: gfn.workgroup_size,
        workgroup_storage_bytes: bundle.manifest.workgroup_storage_bytes,
        workgroup_vars,
        wgsl_name: entry_names.shader_name.clone(),
        msl_name: entry_names.msl_name.clone(),
        hlsl_name: entry_names.hlsl_name.clone(),
        wgsl_bytes: bundle.shaders.wgsl.len(),
        spirv_words: bundle.shaders.spirv_words.len(),
        msl_bytes: bundle.shaders.msl.len(),
        hlsl_bytes: bundle.shaders.hlsl.len(),
        bindings,
        active_columns,
        pruned_columns,
        active_vertex_row_bytes: bundle.manifest.active_vertex_row_bytes(),
    })
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()))
}

fn build_export_lists(
    target: ExplainTarget,
    mir: &MirModule,
    interop: Option<&ExportModule>,
) -> (Vec<String>, Vec<(String, String)>, Option<slime_llvm::AppAdapterSpec>) {
    let mut wasm_exports = Vec::new();
    let mut export_aliases = Vec::new();
    let app_adapter = detect_app_adapter(interop, mir);
    if let Some(em) = interop {
        for f in &em.functions {
            if f.export_symbol != f.name {
                export_aliases.push((f.name.clone(), f.export_symbol.clone()));
            } else {
                wasm_exports.push(f.name.clone());
            }
        }
    } else if target == ExplainTarget::Web {
        for f in &mir.functions {
            if f.gpu_stage.is_none() && f.needs.is_empty() && !f.name.starts_with("__test_") {
                wasm_exports.push(f.name.clone());
            }
        }
    }
    if let Some(ref ad) = app_adapter {
        let owned: BTreeSet<String> = ad.exported_symbols().into_iter().collect();
        export_aliases.retain(|(_, sym)| !owned.contains(sym));
        wasm_exports.retain(|sym| !owned.contains(sym));
    }
    if target == ExplainTarget::Native {
        export_aliases.extend(wasm_exports.iter().cloned().map(|n| (n.clone(), n)));
    }
    (wasm_exports, export_aliases, app_adapter)
}

fn analyze_llvm(
    args: &CodegenArgs,
    loaded: &LoadedProgram,
    func: &Function,
    export_symbol: Option<&str>,
) -> Result<LlvmCodegenReport, String> {
    let opt = default_opt(args.target, args.opt);
    let is_web = args.target == ExplainTarget::Web;
    let simd128 = is_web && args.simd128.unwrap_or(opt == OptLevel::O3);
    let profile = if opt == OptLevel::O0 {
        slime_mir::BuildProfile::Dev
    } else {
        slime_mir::BuildProfile::Release
    };
    let (wasm_exports, export_aliases, app_adapter) =
        build_export_lists(args.target, &loaded.mir, loaded.interop.as_ref());

    let opts = if is_web {
        CodegenOptions {
            target: Target::Wasm32,
            simd128,
            opt_level: opt,
            strip_wasm: true,
            profile,
            wasm_exports,
            export_aliases,
            app_adapter,
            ..CodegenOptions::default()
        }
    } else {
        CodegenOptions {
            target: Target::Native,
            target_cpu: args.target_cpu,
            opt_level: opt,
            profile,
            export_aliases,
            ..CodegenOptions::default()
        }
    };
    let triple = if is_web {
        "wasm32-unknown-unknown"
    } else {
        opts.native_triple.as_str()
    };
    let cpu_info = resolve_target_cpu(opts.target, opts.target_cpu, triple, simd128);
    let emitted = emit_module(&loaded.mir, &opts).map_err(|e| e.to_string())?;
    let ir_text = if is_web {
        emitted.llvm_ir
    } else {
        rewrite_weak_trap_ir(&emitted.llvm_ir)
    };

    let tmp = unique_temp_dir("slime_explain_cg");
    fs::create_dir_all(&tmp).map_err(|e| format!("failed to create temp dir: {e}"))?;
    let result = analyze_llvm_in_dir(
        &tmp,
        &loaded.stem,
        &ir_text,
        &opts,
        simd128,
        &cpu_info.requested,
        &cpu_info.cpu,
        &func.name,
        export_symbol,
    );
    let _ = fs::remove_dir_all(&tmp);
    result
}

#[allow(clippy::too_many_arguments)]
fn analyze_llvm_in_dir(
    tmp: &Path,
    stem: &str,
    ir_text: &str,
    opts: &CodegenOptions,
    simd128: bool,
    requested_cpu: &str,
    resolved_cpu: &str,
    func_name: &str,
    export_symbol: Option<&str>,
) -> Result<LlvmCodegenReport, String> {
    let is_web = opts.target == Target::Wasm32;
    let ll_path = tmp.join(format!("{stem}.ll"));
    let opt_ll_path = tmp.join(format!("{stem}.opt.ll"));
    fs::write(&ll_path, ir_text).map_err(|e| format!("failed to write IR: {e}"))?;

    // Emit post-optimization LLVM IR with pass remarks.
    let mut opt_cmd = slime_llvm::compiler::command("clang")?;
    if is_web {
        opt_cmd.args(["--target=wasm32-unknown-unknown", "-mcpu=generic", "-fno-ident"]);
        if simd128 {
            opt_cmd.arg("-msimd128");
        }
    } else {
        if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
            opt_cmd.arg(flag);
        }
        if !slime_llvm::driver::is_windows_triple(&opts.native_triple) {
            opt_cmd.arg("-fPIC");
        }
    }
    let opt_out = opt_cmd
        .args([
            opts.opt_level.as_flag(),
            "-Rpass=loop-vectorize",
            "-Rpass=slp-vectorizer",
            "-Rpass=inline",
            "-Rpass-missed=loop-vectorize",
            "-S",
            "-emit-llvm",
            "-x",
            "ir",
        ])
        .arg(&ll_path)
        .arg("-o")
        .arg(&opt_ll_path)
        .output()
        .map_err(|e| format!("failed to invoke clang for LLVM IR inspection: {e}"))?;
    if !opt_out.status.success() {
        return Err(format!(
            "clang post-opt IR emit failed:\n{}",
            String::from_utf8_lossy(&opt_out.stderr)
        ));
    }
    let opt_ir = fs::read_to_string(&opt_ll_path)
        .map_err(|e| format!("failed to read post-opt IR: {e}"))?;
    let remarks = collect_remarks(&String::from_utf8_lossy(&opt_out.stderr), func_name, export_symbol);

    let candidate_names: Vec<&str> = match export_symbol {
        Some(alias) if alias != func_name => vec![func_name, alias],
        _ => vec![func_name],
    };
    let pre_body = extract_llvm_fn_body(ir_text, &candidate_names);
    let post_body = extract_llvm_fn_body(&opt_ir, &candidate_names);

    let pre_traps = pre_body
        .as_deref()
        .map(scan_ir_traps)
        .unwrap_or_default();
    let post_traps = post_body
        .as_deref()
        .map(scan_ir_traps)
        .unwrap_or_default();
    let heap_calls = post_body
        .as_deref()
        .map(scan_ir_heap_calls)
        .unwrap_or_default();
    let pre_allocas = pre_body
        .as_deref()
        .map(scan_ir_allocas)
        .unwrap_or_default();
    let post_allocas = post_body
        .as_deref()
        .map(scan_ir_allocas)
        .unwrap_or_default();
    let (ir_vector_types, ir_vector_op_count) = post_body
        .as_deref()
        .map(scan_ir_vectors)
        .unwrap_or_default();
    let sync_ops = post_body
        .as_deref()
        .map(crate::perf_explain::scan_llvm_sync_ops)
        .unwrap_or_default();
    let ir_dev_scan = crate::perf_explain::scan_device_selectors(
        [ir_text, post_body.as_deref().unwrap_or("")],
    );

    let (
        symbol_name,
        symbol_present,
        emitted_bytes,
        artifact_raw_bytes,
        size_source,
        stack_frame_bytes,
        asm_lines,
        asm_syms,
    ) = if is_web {
        inspect_wasm_artifact(tmp, stem, ir_text, opts, simd128, func_name, export_symbol)?
    } else {
        inspect_native_artifact(tmp, stem, &ll_path, opts, func_name, export_symbol)?
    };

    let (asm_trap_count, surviving_asm_traps) = scan_asm_traps(&asm_lines, &asm_syms, is_web);
    let vectorization = analyze_vectorization(
        is_web,
        &opts.native_triple,
        ir_vector_types,
        ir_vector_op_count,
        &asm_lines,
    );

    let pre_opt_trap_count = pre_traps.len();
    let post_opt_trap_count = post_traps.len();

    Ok(LlvmCodegenReport {
        opt_level: opts.opt_level.as_flag().to_owned(),
        target_cpu: requested_cpu.to_owned(),
        resolved_cpu: resolved_cpu.to_owned(),
        simd128,
        symbol_name,
        symbol_present,
        emitted_bytes,
        artifact_raw_bytes,
        size_source,
        pre_opt_ir_found: pre_body.is_some(),
        post_opt_ir_found: post_body.is_some(),
        pre_opt_trap_count,
        post_opt_trap_count,
        elided_trap_count: pre_opt_trap_count.saturating_sub(post_opt_trap_count),
        asm_trap_count,
        surviving_ir_traps: post_traps,
        pre_opt_ir_traps: pre_traps,
        surviving_asm_traps,
        heap_calls,
        pre_opt_alloca_count: pre_allocas.len(),
        stack_allocas: post_allocas,
        stack_frame_bytes,
        vectorization,
        remarks,
        sync_ops,
        device_selector_hits: ir_dev_scan.gpu_symbols,
        cpu_simd_dispatch_hits: ir_dev_scan.cpu_simd_dispatch_symbols,
    })
}

#[derive(Default)]
struct AsmSymbols {
    section: Option<String>,
    by_addr: BTreeMap<(String, u64), String>,
}

struct TextSymbol<'a> {
    section: &'a str,
    addr: u64,
    size: u64,
    name: &'a str,
}

#[allow(clippy::type_complexity)]
fn inspect_wasm_artifact(
    tmp: &Path,
    stem: &str,
    ir_text: &str,
    opts: &CodegenOptions,
    simd128: bool,
    func_name: &str,
    export_symbol: Option<&str>,
) -> Result<(String, bool, u64, u64, &'static str, Option<u32>, Vec<String>, AsmSymbols), String> {
    let wasm_path = tmp.join(format!("{stem}.wasm"));
    let mut symbols = Vec::new();
    slime_llvm::driver::compile_wasm_for_inspection(
        ir_text,
        &wasm_path,
        opts,
        simd128,
        &mut symbols,
    )
    .map_err(|e| e.to_string())?;
    let _ = slime_db::costs::write_wasm_symbols(
        &wasm_path,
        symbols.iter().map(|s| (s.offset, s.bytes, s.name.as_str())),
    )
    .map_err(|e| format!("cannot write Wasm symbol map: {e}"))?;
    let bytes = fs::read(&wasm_path).map_err(|e| format!("failed to read wasm: {e}"))?;
    let stripped_bytes = stripped_wasm_size(&bytes)?;
    let size_rep = slime_db::costs::load_size_report(&wasm_path)?;

    // Also measure stack usage from clang -fstack-usage matching driver.rs.
    let stack_frame_bytes = read_wasm_stack_usage(tmp, stem, opts, simd128, func_name, export_symbol);

    let sym_hit = export_symbol
        .and_then(|alias| size_rep.functions.iter().find(|f| f.name == alias))
        .or_else(|| size_rep.functions.iter().find(|f| f.name == func_name));
    let Some(sym) = sym_hit else {
        let name = export_symbol.unwrap_or(func_name).to_owned();
        return Ok((
            name,
            false,
            0,
            stripped_bytes,
            "inlined_or_stripped",
            stack_frame_bytes,
            Vec::new(),
            AsmSymbols::default(),
        ));
    };

    let objdump = run_llvm_objdump(&["-d"], &wasm_path)?;
    let asm_lines = extract_wasm_disasm(&objdump, &sym.name, func_name);
    Ok((
        sym.name.clone(),
        true,
        sym.bytes,
        stripped_bytes,
        "wasm_sym",
        stack_frame_bytes,
        asm_lines,
        AsmSymbols::default(),
    ))
}

fn read_wasm_stack_usage(
    tmp: &Path,
    stem: &str,
    opts: &CodegenOptions,
    simd128: bool,
    func_name: &str,
    export_symbol: Option<&str>,
) -> Option<u32> {
    let ll = tmp.join(format!("{stem}.ll"));
    let obj = tmp.join(format!("{stem}.su.o"));
    let mut cmd = slime_llvm::compiler::command("clang").ok()?;
    cmd.args(["--target=wasm32-unknown-unknown", "-mcpu=generic", "-fno-ident"])
        .arg(opts.opt_level.as_flag());
    if simd128 {
        cmd.arg("-msimd128");
    }
    let out = cmd
        .args(["-c", "-fstack-usage", "-x", "ir"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let usage = fs::read_to_string(obj.with_extension("su")).ok()?;
    for line in usage.lines() {
        let mut cols = line.split('\t');
        let Some(sym) = cols.next() else { continue };
        let Some(size_s) = cols.next() else { continue };
        let base = sym.rsplit(':').next().unwrap_or(sym);
        if base == func_name || export_symbol.is_some_and(|a| a == base) {
            return size_s.trim().parse::<u32>().ok();
        }
    }
    None
}

fn stripped_wasm_size(bytes: &[u8]) -> Result<u64, String> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return Err("invalid WebAssembly output".to_owned());
    }
    let mut total = 8u64;
    let mut pos = 8usize;
    while pos < bytes.len() {
        let start = pos;
        let id = bytes[pos];
        pos += 1;
        let (len, next) = read_leb_u32(bytes, pos)?;
        let end = next
            .checked_add(len as usize)
            .filter(|&e| e <= bytes.len())
            .ok_or("truncated WebAssembly section")?;
        let keep = if id != 0 {
            true
        } else {
            // `compile_wasm_with_symbols` strips all custom sections except the
            // deterministic `slime.musl.license` notice appended afterward.
            read_leb_u32(bytes, next)
                .ok()
                .and_then(|(nlen, nstart)| {
                    let nend = nstart.checked_add(nlen as usize)?;
                    bytes.get(nstart..nend)
                })
                .is_some_and(|name| name == b"slime.musl.license")
        };
        if keep {
            total += (end - start) as u64;
        }
        pos = end;
    }
    Ok(total)
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Result<(u32, usize), String> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let &b = bytes.get(pos).ok_or("truncated LEB128 in WebAssembly output")?;
        pos += 1;
        result |= u32::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err("invalid LEB128 in WebAssembly output".to_owned())
}

#[allow(clippy::type_complexity)]
fn inspect_native_artifact(
    tmp: &Path,
    stem: &str,
    ll_path: &Path,
    opts: &CodegenOptions,
    func_name: &str,
    export_symbol: Option<&str>,
) -> Result<(String, bool, u64, u64, &'static str, Option<u32>, Vec<String>, AsmSymbols), String> {
    let obj_path = tmp.join(format!("lib{stem}.o"));
    let mut cc = slime_llvm::compiler::command("clang")?;
    if let Some(flag) = opts.target_cpu.clang_flag(&opts.native_triple) {
        cc.arg(flag);
    }
    if !slime_llvm::driver::is_windows_triple(&opts.native_triple) {
        cc.arg("-fPIC");
    }
    let out = cc
        .args([opts.opt_level.as_flag(), "-c", "-x", "ir"])
        .arg(ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .map_err(|e| format!("failed to invoke clang object build: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "clang object build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let size_rep = slime_db::costs::load_size_report(&obj_path)?;
    let syms_text = run_llvm_objdump(&["--syms"], &obj_path)?;
    let sec_text = run_llvm_objdump(&["-h"], &obj_path)?;
    let is_macho = opts.native_triple.contains("apple");
    let coff_syms = if size_rep.kind == slime_interop::SizeKind::Coff {
        let bytes = fs::read(&obj_path).map_err(|e| format!("failed to read COFF object: {e}"))?;
        Some(slime_interop::parse_coff_function_symbols(&bytes)
            .map_err(|e| format!("COFF symbol parse failed: {e}"))?)
    } else {
        None
    };
    let text_syms = if let Some(syms) = &coff_syms {
        let mut parsed: Vec<TextSymbol<'_>> = syms
            .iter()
            .map(|sym| TextSymbol {
                section: sym.section.as_str(),
                addr: sym.address,
                size: sym.bytes,
                name: sym.name.as_str(),
            })
            .collect();
        parsed.sort_by_key(|sym| (sym.section, sym.addr, sym.name));
        parsed
    } else {
        parse_text_symbols(&syms_text, is_macho)
    };
    let by_addr: BTreeMap<(String, u64), String> = text_syms
        .iter()
        .map(|sym| ((sym.section.to_owned(), sym.addr), sym.name.to_owned()))
        .collect();
    let display_name = export_symbol.unwrap_or(func_name);
    let wanted = if is_macho {
        vec![format!("_{display_name}"), format!("_{func_name}"), display_name.to_owned(), func_name.to_owned()]
    } else {
        vec![display_name.to_owned(), func_name.to_owned()]
    };

    // Match ELF symbol bytes directly from `load_size_report` (1:1 with `slime size --why`).
    if !size_rep.functions.is_empty() {
        if let Some(sym) = size_rep.functions.iter().find(|f| wanted.iter().any(|w| w == &f.name)) {
            let objdump = run_llvm_objdump(&["-d", "-r"], &obj_path)?;
            let range = symbol_addr_range(&text_syms, &sec_text, &sym.name);
            let (section, asm_lines) = match range {
                Some((sec, start, end)) => (Some(sec.to_owned()), slice_disasm_by_addr(&objdump, sec, start, end)),
                None => (None, Vec::new()),
            };
            let size_source = if size_rep.kind == slime_interop::SizeKind::Coff {
                "coff_symtab"
            } else {
                "elf_symtab"
            };
            return Ok((
                sym.name.clone(),
                true,
                sym.bytes,
                size_rep.raw_bytes,
                size_source,
                None,
                asm_lines,
                AsmSymbols { section, by_addr },
            ));
        }
        return Ok((
            display_name.to_owned(),
            false,
            0,
            size_rep.raw_bytes,
            "inlined_or_stripped",
            None,
            Vec::new(),
            AsmSymbols { section: None, by_addr },
        ));
    }

    // Mach-O: compute exact symbol extent in `__TEXT,__text` via `llvm-objdump --syms` + `-h`.
    for cand in &wanted {
        if let Some((sec, start, end)) = symbol_addr_range(&text_syms, &sec_text, cand) {
            let objdump = run_llvm_objdump(&["-d", "-r"], &obj_path)?;
            let asm_lines = slice_disasm_by_addr(&objdump, sec, start, end);
            let canonical = cand.strip_prefix('_').unwrap_or(cand).to_owned();
            return Ok((
                canonical,
                true,
                end.saturating_sub(start),
                size_rep.raw_bytes,
                "macho_symtab",
                None,
                asm_lines,
                AsmSymbols { section: Some(sec.to_owned()), by_addr },
            ));
        }
    }

    Ok((
        display_name.to_owned(),
        false,
        0,
        size_rep.raw_bytes,
        "inlined_or_stripped",
        None,
        Vec::new(),
        AsmSymbols { section: None, by_addr },
    ))
}

fn run_llvm_objdump(flags: &[&str], artifact: &Path) -> Result<String, String> {
    let out = ProcessCommand::new("llvm-objdump")
        .args(flags)
        .arg(artifact)
        .output()
        .map_err(|e| format!("failed to run `llvm-objdump` (ensure LLVM bin is on PATH): {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "llvm-objdump failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_text_symbols(syms_text: &str, is_macho: bool) -> Vec<TextSymbol<'_>> {
    let mut text_syms: Vec<TextSymbol<'_>> = Vec::new();
    for line in syms_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(addr_s) = parts.next() else { continue };
        let Ok(addr) = u64::from_str_radix(addr_s, 16) else { continue };
        let rest: Vec<&str> = parts.collect();
        if rest.len() < 3 || !rest.contains(&"F") {
            continue;
        }
        let Some(&name) = rest.last() else { continue };
        if is_macho && is_macho_local_label(name) {
            continue;
        }
        let Some(&section) = rest
            .iter()
            .find(|&&tok| tok == ".text" || tok.starts_with(".text.") || tok == "__TEXT,__text")
        else {
            continue;
        };
        let size = if !is_macho && rest.len() >= 2 {
            u64::from_str_radix(rest[rest.len() - 2], 16).unwrap_or(0)
        } else {
            0
        };
        text_syms.push(TextSymbol { section, addr, size, name });
    }
    text_syms.sort_by_key(|sym| (sym.section, sym.addr, sym.name));
    text_syms
}

fn symbol_addr_range<'a>(
    text_syms: &'a [TextSymbol<'a>],
    sec_text: &str,
    target_sym: &str,
) -> Option<(&'a str, u64, u64)> {
    let sym = text_syms.iter().find(|s| s.name == target_sym)?;
    if sym.size > 0 {
        return Some((sym.section, sym.addr, sym.addr.saturating_add(sym.size)));
    }
    let next_start = text_syms
        .iter()
        .filter(|s| s.section == sym.section && s.addr > sym.addr)
        .map(|s| s.addr)
        .next();
    let end = next_start.or_else(|| find_section_end(sec_text, sym.section))?;
    Some((sym.section, sym.addr, end))
}

fn is_macho_local_label(name: &str) -> bool {
    name.strip_prefix("ltmp")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn find_section_end(sec_text: &str, section: &str) -> Option<u64> {
    let target = if section == "__TEXT,__text" { "__text" } else { section };
    for line in sec_text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && cols[1] == target {
            let size = u64::from_str_radix(cols[2], 16).ok()?;
            let vma = u64::from_str_radix(cols[3], 16).ok()?;
            return Some(vma.saturating_add(size));
        }
    }
    None
}

fn slice_disasm_by_addr(objdump: &str, section: &str, start: u64, end: u64) -> Vec<String> {
    let mut current_section: Option<&str> = None;
    let mut lines = Vec::new();
    for line in objdump.lines() {
        if let Some(rest) = line.strip_prefix("Disassembly of section ") {
            current_section = Some(rest.trim_end_matches(':'));
            continue;
        }
        if current_section != Some(section) {
            continue;
        }
        let trimmed = line.trim_start();
        let Some((addr_s, _)) = trimmed.split_once(':') else { continue };
        if addr_s.is_empty() || !addr_s.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(addr) = u64::from_str_radix(addr_s, 16) else { continue };
        if addr >= start && addr < end {
            lines.push(trimmed.to_owned());
        }
    }
    lines
}

fn extract_wasm_disasm(objdump: &str, sym_name: &str, mir_name: &str) -> Vec<String> {
    let mut in_fn = false;
    let mut lines = Vec::new();
    for line in objdump.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find('<') {
            if let Some(end) = trimmed[idx + 1..].find(">:") {
                let prefix = trimmed[..idx].trim();
                if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let header = &trimmed[idx + 1..idx + 1 + end];
                    if in_fn {
                        break;
                    }
                    if header == sym_name || header == mir_name {
                        in_fn = true;
                        continue;
                    }
                }
            }
        }
        if in_fn && !trimmed.is_empty() && !trimmed.starts_with(".local") {
            lines.push(trimmed.to_owned());
        }
    }
    lines
}

fn extract_llvm_fn_body(ir: &str, names: &[&str]) -> Option<String> {
    for name in names {
        let plain = format!("@{name}(");
        let quoted = format!("@\"{name}\"(");
        let mut inside = false;
        let mut out = String::new();
        for line in ir.lines() {
            if !inside {
                if line.starts_with("define ") && (line.contains(&plain) || line.contains(&quoted)) {
                    inside = true;
                    out.push_str(line);
                    out.push('\n');
                }
                continue;
            }
            out.push_str(line);
            out.push('\n');
            if line == "}" {
                return Some(out);
            }
        }
    }
    None
}

fn scan_ir_traps(body: &str) -> Vec<String> {
    let mut traps = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.contains("@__slime_trap(")
            || t.contains("@__slime_chk_slice_")
            || t.contains("@llvm.sadd.with.overflow.")
            || t.contains("@llvm.uadd.with.overflow.")
            || t.contains("@llvm.ssub.with.overflow.")
            || t.contains("@llvm.usub.with.overflow.")
            || t.contains("@llvm.smul.with.overflow.")
            || t.contains("@llvm.umul.with.overflow.")
            || (t.starts_with("store i32 ") && t.contains("@__slime_trap_code"))
        {
            traps.push(t.to_owned());
        }
    }
    traps
}

fn ir_trap_code(line: &str) -> String {
    if line.contains(".with.overflow.") {
        return "IntegerOverflow".to_owned();
    }
    if line.contains("@__slime_chk_slice_") {
        return "SliceBoundsOrAlignment".to_owned();
    }
    if let Some(pos) = line.find("@__slime_trap(i32 ") {
        let rest = &line[pos + "@__slime_trap(i32 ".len()..];
        let num_s: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = num_s.parse::<u32>() {
            if let Some(tc) = TrapCode::from_u32(n) {
                return tc.as_str().to_owned();
            }
        }
    }
    if let Some(pos) = line.find("store i32 ") {
        if line.contains("@__slime_trap_code") {
            let rest = &line[pos + "store i32 ".len()..];
            let num_s: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = num_s.parse::<u32>() {
                if let Some(tc) = TrapCode::from_u32(n) {
                    return tc.as_str().to_owned();
                }
            }
        }
    }
    "Trap".to_owned()
}

fn build_trap_breakdown(mir_traps: &[MirTrapSite], llvm: Option<&LlvmCodegenReport>) -> Vec<TrapBreakdown> {
    let mut map: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for t in mir_traps {
        map.entry(t.code.clone()).or_default().0 += 1;
    }
    if let Some(rep) = llvm {
        for line in &rep.pre_opt_ir_traps {
            map.entry(ir_trap_code(line)).or_default().1 += 1;
        }
        for line in &rep.surviving_ir_traps {
            map.entry(ir_trap_code(line)).or_default().2 += 1;
        }
    }
    map.into_iter()
        .map(|(code, (mir_count, pre_opt_ir_count, post_opt_ir_count))| TrapBreakdown {
            code,
            mir_count,
            pre_opt_ir_count,
            post_opt_ir_count,
            elided_by_llvm: pre_opt_ir_count.saturating_sub(post_opt_ir_count),
            survives_in_ir: post_opt_ir_count > 0,
        })
        .collect()
}

fn scan_ir_heap_calls(body: &str) -> Vec<String> {
    let mut calls = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if !t.contains("call ") {
            continue;
        }
        let is_alloc = t.contains("@malloc(")
            || t.contains("@calloc(")
            || t.contains("@realloc(")
            || t.contains("@__slime_alloc(")
            || t.contains("@__slime_alloc_aligned(")
            || t.contains("@__slime_bump_alloc(")
            || ((t.contains("@__slime_tbl") || t.contains("@__slime_col"))
                && (t.contains("_new(")
                    || t.contains("_grow(")
                    || t.contains("_grow_slots(")
                    || t.contains("_insert(")
                    || t.contains("_reserve(")
                    || t.contains("_push(")
                    || t.contains("_into_tbl(")));
        if is_alloc {
            calls.push(t.to_owned());
        }
    }
    calls
}

fn scan_ir_allocas(body: &str) -> Vec<String> {
    body.lines()
        .map(str::trim)
        .filter(|t| t.contains("= alloca "))
        .map(str::to_owned)
        .collect()
}

fn scan_ir_vectors(body: &str) -> (Vec<String>, usize) {
    let mut types = BTreeSet::new();
    let mut ops = 0usize;
    for line in body.lines() {
        let t = line.trim();
        let mut line_has_vec = t.contains("shufflevector")
            || t.contains("insertelement")
            || t.contains("extractelement")
            || t.contains("@llvm.vector.");
        let mut rest = t;
        while let Some(lt) = rest.find('<') {
            rest = &rest[lt + 1..];
            let Some(gt) = rest.find('>') else { break };
            let inner = &rest[..gt];
            if let Some((lanes, elem_bits)) = parse_llvm_vector_type(inner) {
                types.insert(format!("<{inner}> ({}b)", lanes.saturating_mul(elem_bits)));
                line_has_vec = true;
            }
            rest = &rest[gt + 1..];
        }
        if line_has_vec {
            ops += 1;
        }
    }
    (types.into_iter().collect(), ops)
}

fn parse_llvm_vector_type(inner: &str) -> Option<(u32, u32)> {
    let (lanes_s, elem) = inner.split_once(" x ")?;
    let lanes: u32 = lanes_s.trim().parse().ok()?;
    let elem_bits = match elem.trim() {
        "half" | "bfloat" => 16,
        "float" => 32,
        "double" => 64,
        s if s.starts_with('i') => s[1..].parse().ok()?,
        _ => return None,
    };
    (lanes > 1).then_some((lanes, elem_bits))
}

fn scan_asm_traps(
    asm_lines: &[String],
    syms: &AsmSymbols,
    is_web: bool,
) -> (usize, Vec<String>) {
    let mut traps = Vec::new();
    for line in asm_lines {
        if is_web {
            if line.contains("unreachable")
                || line.contains("__slime_trap")
                || line.contains("__slime_chk_slice_")
            {
                traps.push(line.clone());
            }
            continue;
        }
        let reloc_sym = if is_reloc_line(line) {
            resolve_reloc_trap_symbol(line, &syms.by_addr)
        } else {
            None
        };
        let is_reloc_trap = is_reloc_line(line)
            && (line.contains("__slime_trap")
                || line.contains("__slime_chk_slice_")
                || reloc_sym.is_some());
        let direct_sym = branch_target_addr(line).and_then(|addr| {
            syms.section
                .as_ref()
                .and_then(|sec| syms.by_addr.get(&(sec.clone(), addr)))
                .map(String::as_str)
        });
        let direct_target_trap = direct_sym
            .is_some_and(|name| name.contains("__slime_trap") || name.contains("__slime_chk_slice_"));
        let direct_named_trap = !is_reloc_line(line)
            && (line.contains("__slime_trap")
                || line.contains("__slime_chk_slice_")
                || has_mnemonic(line, "brk")
                || has_mnemonic(line, "udf")
                || has_mnemonic(line, "ud2"));
        if is_reloc_trap || direct_target_trap || direct_named_trap {
            let label = match reloc_sym.or_else(|| direct_target_trap.then_some(direct_sym).flatten()) {
                Some(sym) if !line.contains(sym) => format!("{line} -> {sym}"),
                _ => line.clone(),
            };
            traps.push(label);
        }
    }
    (traps.len(), traps)
}

/// Resolves x86-64 ELF section-relative call/jump relocations (e.g.
/// `R_X86_64_PLT32 .text.unlikely.+0x7c`) back to their target trap helper.
fn resolve_reloc_trap_symbol<'a>(
    line: &str,
    by_addr: &'a BTreeMap<(String, u64), String>,
) -> Option<&'a str> {
    let (_, rhs) = line.split_once(':')?;
    let mut parts = rhs.split_whitespace();
    let reloc_ty = parts.next()?;
    if !matches!(reloc_ty, "R_X86_64_PLT32" | "R_X86_64_PC32") {
        return None;
    }
    let target = parts.next()?;
    let (sec, addend) = parse_section_reloc_target(target)?;
    // x86-64 rel32 branches compute target = (P + 4) + (S + A - P) = S + A + 4.
    let off = u64::try_from(addend.checked_add(4)?).ok()?;
    let sym = by_addr.get(&(sec.to_owned(), off))?.as_str();
    (sym.contains("__slime_trap") || sym.contains("__slime_chk_slice_")).then_some(sym)
}

fn parse_section_reloc_target(target: &str) -> Option<(&str, i64)> {
    if !target.starts_with('.') {
        return None;
    }
    let idx = target.rfind(['+', '-'])?;
    let sec = &target[..idx];
    let sign = if target.as_bytes()[idx] == b'-' { -1i64 } else { 1i64 };
    let mag_s = &target[idx + 1..];
    let mag = if let Some(hex) = mag_s.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()?
    } else {
        mag_s.parse::<i64>().ok()?
    };
    Some((sec, sign.checked_mul(mag)?))
}

fn is_reloc_line(line: &str) -> bool {
    line.contains("_RELOC_") || line.contains("R_X86_64_") || line.contains("R_AARCH64_")
}

fn branch_target_addr(line: &str) -> Option<u64> {
    if is_reloc_line(line) {
        return None;
    }
    let body = line.split('\t').nth(1)?;
    let mut parts = body.split_whitespace();
    let mnem = parts.next()?;
    if !matches!(mnem, "bl" | "b" | "call" | "callq" | "jmp" | "jmpq") {
        return None;
    }
    let target = parts.next()?;
    let hex = target.strip_prefix("0x")?;
    u64::from_str_radix(hex, 16).ok()
}

fn has_mnemonic(line: &str, mnemonic: &str) -> bool {
    let body = line.split('\t').nth(1).unwrap_or(line);
    body.split_whitespace().next() == Some(mnemonic)
}

fn analyze_vectorization(
    is_web: bool,
    triple: &str,
    ir_vector_types: Vec<String>,
    ir_vector_op_count: usize,
    asm_lines: &[String],
) -> VectorizationReport {
    let is_arm64 = triple.starts_with("arm64-") || triple.starts_with("aarch64-");
    let mut max_bits = 0u32;
    let mut best_label = "none";
    let mut count = 0usize;
    let mut samples = Vec::new();

    for line in asm_lines {
        if !is_web && is_reloc_line(line) {
            continue;
        }
        let detected = if is_web {
            detect_wasm_simd(line)
        } else if is_arm64 {
            detect_neon_simd(line)
        } else {
            detect_x86_simd(line)
        };
        if let Some((bits, label)) = detected {
            count += 1;
            if samples.len() < 6 {
                samples.push(line.clone());
            }
            if bits > max_bits {
                max_bits = bits;
                best_label = label;
            }
        }
    }

    VectorizationReport {
        label: best_label.to_owned(),
        width_bits: max_bits,
        ir_vector_types,
        ir_vector_op_count,
        asm_vector_inst_count: count,
        sample_asm_insts: samples,
    }
}

fn detect_wasm_simd(line: &str) -> Option<(u32, &'static str)> {
    let insn = line.split_once('\t').map_or(line, |(_, r)| r).trim();
    let mnem = insn.split_whitespace().next()?;
    let is_simd = mnem.starts_with("v128.")
        || mnem.starts_with("f32x4.")
        || mnem.starts_with("f64x2.")
        || mnem.starts_with("i64x2.")
        || mnem.starts_with("i32x4.")
        || mnem.starts_with("i16x8.")
        || mnem.starts_with("i8x16.");
    is_simd.then_some((128, "wasm simd128 (128-bit)"))
}

fn detect_neon_simd(line: &str) -> Option<(u32, &'static str)> {
    let insn = line.split_once('\t').map_or(line, |(_, r)| r).trim();
    let mnem = insn.split_whitespace().next()?;
    if mnem.ends_with(".4s")
        || mnem.ends_with(".2d")
        || mnem.ends_with(".8h")
        || mnem.ends_with(".16b")
    {
        return Some((128, "NEON (128-bit)"));
    }
    if mnem.ends_with(".2s") || mnem.ends_with(".4h") || mnem.ends_with(".8b") {
        return Some((64, "NEON (64-bit)"));
    }
    None
}

fn detect_x86_simd(line: &str) -> Option<(u32, &'static str)> {
    let insn = line.split_once('\t').map_or(line, |(_, r)| r).trim();
    let mnem = insn.split_whitespace().next()?;
    if insn.contains("zmm") {
        return Some((512, "AVX-512 (512-bit)"));
    }
    if insn.contains("ymm") {
        return Some((256, "AVX2 (256-bit)"));
    }
    if !insn.contains("xmm") {
        return None;
    }
    if is_self_zeroing_xmm(mnem, insn) {
        return None;
    }
    let packed = mnem.ends_with("ps")
        || mnem.ends_with("pd")
        || mnem.starts_with("padd")
        || mnem.starts_with("psub")
        || mnem.starts_with("pmul")
        || mnem.starts_with("pand")
        || mnem.starts_with("por")
        || mnem.starts_with("pxor")
        || mnem.starts_with("pcmp")
        || mnem.starts_with("pshuf")
        || mnem.starts_with("punpck")
        || mnem.starts_with("movdqu")
        || mnem.starts_with("movdqa")
        || mnem.starts_with("movaps")
        || mnem.starts_with("movups")
        || mnem.starts_with("vpadd")
        || mnem.starts_with("vpsub")
        || mnem.starts_with("vpmul")
        || mnem.starts_with("vmovdqu")
        || mnem.starts_with("vmovdqa");
    if !packed {
        return None;
    }
    let label = if mnem.starts_with('v') {
        "AVX (128-bit)"
    } else {
        "SSE2 (128-bit)"
    };
    Some((128, label))
}

fn is_self_zeroing_xmm(mnem: &str, insn: &str) -> bool {
    if !matches!(mnem, "xorps" | "xorpd" | "pxor" | "vxorps" | "vxorpd" | "vpxor") {
        return false;
    }
    let ops_str = insn.split_once(char::is_whitespace).map_or("", |(_, r)| r);
    let ops: Vec<&str> = ops_str
        .split(',')
        .map(|s| s.trim().trim_start_matches('%'))
        .collect();
    match ops.as_slice() {
        [dst, src] => dst == src,
        [dst, src1, src2] => dst == src1 && src1 == src2,
        _ => false,
    }
}

fn collect_remarks(stderr: &str, func_name: &str, export_symbol: Option<&str>) -> Vec<String> {
    stderr
        .lines()
        .filter(|l| l.contains("remark:"))
        .filter(|l| {
            l.contains(func_name)
                || export_symbol.is_some_and(|a| l.contains(a))
                || !l.contains("in function")
        })
        .map(|l| l.trim().to_owned())
        .collect()
}

pub(crate) fn q(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

pub(crate) fn opt_u32_json(v: Option<u32>) -> String {
    v.map_or_else(|| "null".to_owned(), |n| n.to_string())
}

pub(crate) fn opt_str_json(v: Option<&str>) -> String {
    v.map_or_else(|| "null".to_owned(), q)
}

impl CodegenExplainReport {
    pub(crate) fn to_json(&self) -> String {
        let blocks = self
            .blocks
            .iter()
            .map(|b| {
                let insts = b.instructions.iter().map(|i| q(i)).collect::<Vec<_>>().join(",");
                format!(
                    r#"{{"id":{},"file":{},"start_line":{},"end_line":{},"instruction_count":{},"instructions":[{insts}]}}"#,
                    b.id,
                    opt_str_json(b.file.as_deref()),
                    opt_u32_json(b.start_line),
                    opt_u32_json(b.end_line),
                    b.instruction_count
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let mir_traps = self
            .mir_traps
            .iter()
            .map(|t| {
                format!(
                    r#"{{"block_id":{},"line":{},"code":{},"kind":{}}}"#,
                    t.block_id,
                    opt_u32_json(t.line),
                    q(&t.code),
                    q(&t.kind)
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let breakdown = self
            .trap_breakdown
            .iter()
            .map(|t| {
                format!(
                    r#"{{"code":{},"mir_count":{},"pre_opt_ir_count":{},"post_opt_ir_count":{},"elided_by_llvm":{},"survives_in_ir":{}}}"#,
                    q(&t.code),
                    t.mir_count,
                    t.pre_opt_ir_count,
                    t.post_opt_ir_count,
                    t.elided_by_llvm,
                    t.survives_in_ir
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let mir_allocs = self
            .mir_heap_allocs
            .iter()
            .map(|a| {
                format!(
                    r#"{{"block_id":{},"line":{},"kind":{}}}"#,
                    a.block_id,
                    opt_u32_json(a.line),
                    q(&a.kind)
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let chains = self
            .alloc_chains
            .iter()
            .map(|c| {
                let path = c.path.iter().map(|p| q(p)).collect::<Vec<_>>().join(",");
                format!(r#"{{"kind":{},"path":[{path}]}}"#, q(&c.kind))
            })
            .collect::<Vec<_>>()
            .join(",");

        let llvm_json = match &self.llvm {
            None => "null".to_owned(),
            Some(l) => {
                let s_ir = l.surviving_ir_traps.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let s_asm = l.surviving_asm_traps.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let h_calls = l.heap_calls.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let allocas = l.stack_allocas.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let vtypes = l.vectorization.ir_vector_types.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let vsamp = l.vectorization.sample_asm_insts.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                let remarks = l.remarks.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
                format!(
                    r#"{{"opt_level":{},"target_cpu":{},"resolved_cpu":{},"simd128":{},"symbol_name":{},"symbol_present":{},"emitted_bytes":{},"artifact_raw_bytes":{},"size_source":{},"pre_opt_ir_found":{},"post_opt_ir_found":{},"pre_opt_trap_count":{},"post_opt_trap_count":{},"elided_trap_count":{},"asm_trap_count":{},"surviving_ir_traps":[{s_ir}],"surviving_asm_traps":[{s_asm}],"heap_calls":[{h_calls}],"pre_opt_alloca_count":{},"stack_allocas":[{allocas}],"stack_frame_bytes":{},"vectorization":{{"label":{},"width_bits":{},"ir_vector_types":[{vtypes}],"ir_vector_op_count":{},"asm_vector_inst_count":{},"sample_asm_insts":[{vsamp}]}},"remarks":[{remarks}]}}"#,
                    q(&l.opt_level),
                    q(&l.target_cpu),
                    q(&l.resolved_cpu),
                    l.simd128,
                    q(&l.symbol_name),
                    l.symbol_present,
                    l.emitted_bytes,
                    l.artifact_raw_bytes,
                    q(l.size_source),
                    l.pre_opt_ir_found,
                    l.post_opt_ir_found,
                    l.pre_opt_trap_count,
                    l.post_opt_trap_count,
                    l.elided_trap_count,
                    l.asm_trap_count,
                    l.pre_opt_alloca_count,
                    opt_u32_json(l.stack_frame_bytes),
                    q(&l.vectorization.label),
                    l.vectorization.width_bits,
                    l.vectorization.ir_vector_op_count,
                    l.vectorization.asm_vector_inst_count,
                )
            }
        };

        let gpu_json = match &self.gpu {
            None => "null".to_owned(),
            Some(g) => {
                let wg = match g.workgroup_size {
                    Some([x, y, z]) => format!("[{x},{y},{z}]"),
                    None => "null".to_owned(),
                };
                let wg_vars = g
                    .workgroup_vars
                    .iter()
                    .map(|v| format!(r#"{{"name":{},"bytes":{}}}"#, q(&v.name), v.bytes))
                    .collect::<Vec<_>>()
                    .join(",");
                let bindings = g
                    .bindings
                    .iter()
                    .map(|b| {
                        format!(
                            r#"{{"kind":{},"name":{},"group":{},"binding":{},"access":{},"bytes":{},"align":{},"referenced":{}}}"#,
                            q(&b.kind),
                            q(&b.name),
                            b.group,
                            b.binding,
                            q(&b.access),
                            b.bytes,
                            b.align,
                            b.referenced
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let fmt_cols = |cols: &[GpuColumnReport]| {
                    cols.iter()
                        .map(|c| {
                            format!(
                                r#"{{"source":{},"table_name":{},"column_name":{},"stride_bytes":{},"location":{},"format":{},"active":{}}}"#,
                                q(c.source),
                                q(&c.table_name),
                                q(&c.column_name),
                                c.stride_bytes,
                                opt_u32_json(c.location),
                                opt_str_json(c.format.as_deref()),
                                c.active
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                };
                format!(
                    r#"{{"stage":{},"workgroup_size":{wg},"workgroup_storage_bytes":{},"workgroup_vars":[{wg_vars}],"entry_names":{{"wgsl":{},"msl":{},"hlsl":{}}},"shader_sizes":{{"wgsl_bytes":{},"spirv_words":{},"msl_bytes":{},"hlsl_bytes":{}}},"bindings":[{bindings}],"active_columns":[{}],"pruned_columns":[{}],"active_vertex_row_bytes":{}}}"#,
                    q(&g.stage),
                    g.workgroup_storage_bytes,
                    q(&g.wgsl_name),
                    q(&g.msl_name),
                    q(&g.hlsl_name),
                    g.wgsl_bytes,
                    g.spirv_words,
                    g.msl_bytes,
                    g.hlsl_bytes,
                    fmt_cols(&g.active_columns),
                    fmt_cols(&g.pruned_columns),
                    g.active_vertex_row_bytes
                )
            }
        };

        let emitted_bytes = self
            .llvm
            .as_ref()
            .map_or_else(|| "null".to_owned(), |l| l.emitted_bytes.to_string());
        let size_source = self.llvm.as_ref().map(|l| l.size_source);
        let build_json = self
            .build
            .as_ref()
            .map_or_else(|| "null".to_owned(), crate::perf_explain::BuildInfo::to_json);
        let dev_sel_json = self
            .device_selector
            .as_ref()
            .map_or_else(
                || "null".to_owned(),
                crate::perf_explain::DeviceSelectorReport::to_json,
            );
        let span_facts_json = self
            .span_facts
            .as_ref()
            .map_or_else(|| "null".to_owned(), crate::perf_explain::MirSpanFacts::to_json);
        let llvm_sync_json = self
            .llvm
            .as_ref()
            .map(|l| l.sync_ops.iter().map(|s| q(s)).collect::<Vec<_>>().join(","))
            .unwrap_or_default();
        let budgets_json = self
            .budgets
            .iter()
            .map(crate::perf_explain::BudgetEval::to_json)
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema_version":1,"file":{},"fn":{},"export_symbol":{},"target":{},"emitted_bytes":{emitted_bytes},"size_source":{},"no_alloc_attr":{},"no_alloc_verified":{},"blocks":[{blocks}],"mir_traps":[{mir_traps}],"trap_breakdown":[{breakdown}],"mir_heap_allocs":[{mir_allocs}],"alloc_chains":[{chains}],"llvm":{llvm_json},"gpu":{gpu_json},"build":{build_json},"device_selector":{dev_sel_json},"predicted":{{"is_estimate":true,"mir_spans":{span_facts_json},"llvm_sync_ops":[{llvm_sync_json}]}},"measured":{{"available":false,"is_estimate":false}},"budget_verdict":{},"budgets":[{budgets_json}]}}"#,
            q(&self.file),
            q(&self.func_name),
            opt_str_json(self.export_symbol.as_deref()),
            q(self.target.as_str()),
            opt_str_json(size_source),
            self.no_alloc_attr,
            self.no_alloc_verified,
            q(self.budget_verdict),
        )
    }

    pub(crate) fn to_human(&self) -> String {
        let mut out = String::with_capacity(1024);
        let _ = writeln!(
            out,
            "Codegen Explanation: {} (file={}, target={})",
            self.func_name,
            self.file,
            self.target.as_str()
        );
        if let Some(ref alias) = self.export_symbol {
            let _ = writeln!(out, "  Export symbol: {alias}");
        }
        let _ = writeln!(
            out,
            "  @no_alloc: attr={} verified={}",
            self.no_alloc_attr, self.no_alloc_verified
        );
        if let Some(ref l) = self.llvm {
            let _ = writeln!(
                out,
                "  Size: {} B (symbol={}, source={}, opt={}, cpu={}->{}, simd128={})",
                l.emitted_bytes,
                l.symbol_name,
                l.size_source,
                l.opt_level,
                l.target_cpu,
                l.resolved_cpu,
                l.simd128
            );
            let _ = writeln!(
                out,
                "  Traps: MIR={} | pre-opt IR={} | post-opt IR={} (elided={}) | asm={}",
                self.mir_traps.len(),
                l.pre_opt_trap_count,
                l.post_opt_trap_count,
                l.elided_trap_count,
                l.asm_trap_count
            );
            let _ = writeln!(
                out,
                "  Allocs: MIR={} | LLVM heap calls={} | stack allocas={} (pre-opt={})",
                self.mir_heap_allocs.len(),
                l.heap_calls.len(),
                l.stack_allocas.len(),
                l.pre_opt_alloca_count
            );
            let _ = writeln!(
                out,
                "  Vectorization: {} ({} asm insts, {} IR vector ops)",
                l.vectorization.label,
                l.vectorization.asm_vector_inst_count,
                l.vectorization.ir_vector_op_count
            );
        }
        if let Some(ref d) = self.device_selector {
            let _ = writeln!(
                out,
                "  Device selector: present={} gpu={} cpu_simd_dispatch={}",
                d.present,
                d.gpu_symbols.len(),
                d.cpu_simd_dispatch_symbols.len()
            );
        }
        if let Some(ref sf) = self.span_facts {
            let _ = writeln!(
                out,
                "  [predicted] loops={} clones={} (hidden={}) sync={} transfers={} (full_readbacks={}) allocs={} (in_loop={})",
                sf.loop_block_count,
                sf.clones.len(),
                sf.hidden_clone_count(),
                sf.synchronization.len(),
                sf.transfers.len(),
                sf.full_readback_count(),
                sf.allocs.len(),
                sf.loop_alloc_count()
            );
        }
        let _ = writeln!(out, "  [measured] available=false | budget_verdict={}", self.budget_verdict);
        if let Some(ref g) = self.gpu {
            let wg = g
                .workgroup_size
                .map_or_else(|| "-".to_owned(), |[x, y, z]| format!("({x}, {y}, {z})"));
            let _ = writeln!(
                out,
                "  GPU: stage={} workgroup_size={wg} workgroup_shared={} B",
                g.stage, g.workgroup_storage_bytes
            );
            let _ = writeln!(
                out,
                "  Shaders: WGSL {} B | SPIR-V {} words | MSL {} B | HLSL {} B",
                g.wgsl_bytes, g.spirv_words, g.msl_bytes, g.hlsl_bytes
            );
            let _ = writeln!(
                out,
                "  Bindings: {} | Active columns: {} | Pruned columns: {}",
                g.bindings.len(),
                g.active_columns.len(),
                g.pruned_columns.len()
            );
            for c in &g.pruned_columns {
                let _ = writeln!(
                    out,
                    "    PRUNED [{}] {}.{} ({} B)",
                    c.source, c.table_name, c.column_name, c.stride_bytes
                );
            }
        }
        let _ = writeln!(out, "  MIR blocks ({}):", self.blocks.len());
        for b in &self.blocks {
            let range = match (b.start_line, b.end_line) {
                (Some(s), Some(e)) if s == e => format!("line {s}"),
                (Some(s), Some(e)) => format!("lines {s}..={e}"),
                _ => "synthetic".to_owned(),
            };
            let _ = writeln!(out, "    bb{} [{range}] ({} insts)", b.id, b.instruction_count);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{
        detect_x86_simd, ir_trap_code, parse_text_symbols, scan_asm_traps, slice_disasm_by_addr,
        AsmSymbols,
    };
    use std::collections::BTreeMap;

    #[test]
    fn trap_label_and_x86_zeroing_idioms_are_accurate() {
        assert_eq!(
            ir_trap_code("call void @__slime_chk_slice_24_4(ptr %p, i64 %n)"),
            "SliceBoundsOrAlignment"
        );
        assert_eq!(detect_x86_simd("  10:\txorps %xmm0, %xmm0"), None);
        assert_eq!(detect_x86_simd("  11:\tpxor xmm1, xmm1"), None);
        assert_eq!(detect_x86_simd("  12:\tvxorps xmm2, xmm2, xmm2"), None);
        assert_eq!(
            detect_x86_simd("  13:\txorps %xmm0, %xmm1"),
            Some((128, "SSE2 (128-bit)"))
        );
        assert_eq!(
            detect_x86_simd("  14:\taddps xmm0, xmm1"),
            Some((128, "SSE2 (128-bit)"))
        );
    }

    #[test]
    fn elf_sections_stay_isolated_and_section_relocs_resolve_trap_helpers() {
        let syms_text = "\
0000000000000000 l     F .text.unlikely.\t000000000000003a __slime_chk_slice_24_4
0000000000000080 l     F .text.unlikely.\t000000000000001e __slime_chk_slice_1_1
0000000000000000 g     F .text\t00000000000000a0 integrate_batch
0000000000000590  w    F .text\t0000000000000006 __slime_trap
";
        let parsed = parse_text_symbols(syms_text, false);
        let by_addr: BTreeMap<(String, u64), String> = parsed
            .iter()
            .map(|s| ((s.section.to_owned(), s.addr), s.name.to_owned()))
            .collect();
        let objdump = "\
Disassembly of section .text:
0000000000000000 <integrate_batch>:
      90: e8 00 00 00 00\tcallq\t0x95 <integrate_batch+0x95>
\t\t0000000000000091:  R_X86_64_PLT32\t.text.unlikely.-0x4
      95: e8 00 00 00 00\tcallq\t0x9a <integrate_batch+0x9a>
\t\t0000000000000096:  R_X86_64_PLT32\t.text.unlikely.+0x7c
Disassembly of section .text.unlikely.:
0000000000000000 <__slime_chk_slice_24_4>:
      95: e8 00 00 00 00\tcallq\t0x9a <__slime_chk_slice_24_4+0x3a>
\t\t0000000000000096:  R_X86_64_PLT32\t__slime_trap-0x4
";
        let sliced = slice_disasm_by_addr(objdump, ".text", 0x0, 0xa0);
        assert!(
            sliced.iter().all(|l| !l.contains("__slime_chk_slice_24_4+0x3a")),
            "cold section bled into .text slice: {sliced:?}"
        );
        let syms = AsmSymbols { section: Some(".text".to_owned()), by_addr };
        let (count, traps) = scan_asm_traps(&sliced, &syms, false);
        assert_eq!(count, 2, "{traps:?}");
        assert!(traps[0].ends_with("-> __slime_chk_slice_24_4"), "{traps:?}");
        assert!(traps[1].ends_with("-> __slime_chk_slice_1_1"), "{traps:?}");
    }
}
