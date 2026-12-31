//! CLI wiring for `slime dap --live <file|pkg>` connecting real compiler
//! lowering (`SourceMap`, `MirModule`, optional `GpuModule`) to `slime_debug::live_dap`.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use slime_debug::{serve_live_stdio, LiveDapConfig, LiveDapSession, VisibilityReport};
use slime_diagnostics::SourceMap;
use slime_mir::Type as MirType;
use slime_vm::Value as VmValue;

use crate::commands::{
    compile_package_with_sources, compile_verified_mir, parse_typed_arg, read_source,
    resolve_package_dir, BuildProfile, CompilePkgOptions, TargetKind,
};

/// Options parsed by `slime dap --live ...`.
#[derive(Clone, Debug)]
pub(crate) struct LiveDapArgs {
    pub file: String,
    pub fn_name: Option<String>,
    pub raw_args: Vec<String>,
    pub capture_reverse: bool,
    pub gpu_kernel: Option<String>,
    pub workgroups: [u32; 3],
    pub dwarf_path: Option<String>,
    pub is_optimized: bool,
}

/// Compile `file` (single file or package) into verified MIR and matching `SourceMap`.
pub(crate) fn compile_for_debug(
    file: &str,
) -> Result<(slime_mir::Module, SourceMap, Option<slime_gpu::GpuModule>), String> {
    compile_for_debug_with_profile(file, BuildProfile::Dev)
}

fn compile_for_debug_with_profile(
    file: &str,
    profile: BuildProfile,
) -> Result<(slime_mir::Module, SourceMap, Option<slime_gpu::GpuModule>), String> {
    let mut sources = SourceMap::new();
    if let Some(pkg_dir) = resolve_package_dir(file) {
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile,
                locked: false,
                offline: false,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| {
            diags
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        slime_hir::register_std_sources(&mut sources);
        Ok((pkg.mir, sources, None))
    } else {
        let source = read_source(file)?;
        let mir = compile_verified_mir(file, &source)?;
        let mut sm = SourceMap::new();
        let fid = sm.add_file(file, source.clone());
        let gpu = try_lower_gpu(file, &source, fid);
        slime_hir::register_std_sources(&mut sm);
        Ok((mir, sm, gpu))
    }
}

fn try_lower_gpu(file: &str, source: &str, fid: slime_diagnostics::FileId) -> Option<slime_gpu::GpuModule> {
    let parsed = slime_syntax::parse(fid, source);
    if !parsed.diagnostics.is_empty() {
        return None;
    }
    let mut sm = SourceMap::new();
    sm.add_file(file, source.to_owned());
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    if !hir.fns.values().any(|f| f.attrs.gpu_stage.is_some()) {
        return None;
    }
    let check = slime_check::check_module(&hir);
    if check.diagnostics.has_errors() {
        return None;
    }
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("kernel");
    slime_lower::lower_to_gpu(stem, &hir, &check).ok()
}

/// Serve a live Content-Length stdio DAP session for a Slime file or package.
pub(crate) fn cmd_dap_live(args: &LiveDapArgs) -> Result<i32, String> {
    let (mir, sources, gpu_opt) = compile_for_debug(&args.file)?;
    let entry_fn = match &args.fn_name {
        Some(n) => n.clone(),
        None if mir.func_by_name("main").is_some() => "main".to_owned(),
        None => mir
            .functions
            .iter()
            .find(|f| f.param_count == 0 && f.gpu_stage.is_none())
            .map(|f| f.name.clone())
            .ok_or_else(|| "no `main` or 0-arg function found (pass `--fn <name>`)".to_owned())?,
    };
    let func = mir
        .func_by_name(&entry_fn)
        .ok_or_else(|| format!("function `{entry_fn}` not found in `{}`", args.file))?;
    if args.raw_args.len() != func.param_count {
        return Err(format!(
            "function `{entry_fn}` expects {} arg(s), got {}",
            func.param_count,
            args.raw_args.len()
        ));
    }
    let param_tys: Vec<MirType> = func.param_locals().iter().map(|l| l.ty.clone()).collect();
    let mut vals: Vec<VmValue> = Vec::with_capacity(args.raw_args.len());
    for (raw, ty) in args.raw_args.iter().zip(&param_tys) {
        vals.push(parse_typed_arg(raw, ty)?);
    }

    let external_visibility: Option<VisibilityReport> = match &args.dwarf_path {
        Some(p) => {
            let mut dw = crate::debugging::inspect_dwarf_variables(
                Path::new(p),
                if args.is_optimized { "release" } else { "dev" },
                args.is_optimized,
            )?;
            // Reconcile DWARF entries against declared MIR user locals matching the
            // audited build profile (tree-shaking dev-only tests and unreachable std
            // helpers on `--optimized`, mirroring `slime-llvm/src/ops/module.rs:70-83`).
            let (audit_mir_owned, audit_sources_owned);
            let (audit_mir, audit_sources) = if args.is_optimized {
                let (rel_mir, rel_sources, _) =
                    compile_for_debug_with_profile(&args.file, BuildProfile::Release)?;
                let rel_roots = slime_mir::release_roots(&rel_mir, &[]);
                audit_mir_owned = slime_mir::tree_shake(&rel_mir, &rel_roots).0;
                audit_sources_owned = rel_sources;
                (&audit_mir_owned, &audit_sources_owned)
            } else {
                (&mir, &sources)
            };
            let mir_vis = slime_debug::audit_module_visibility(
                audit_mir,
                audit_sources,
                &dw.profile,
                false,
            );
            let mut seen_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
            for e in &dw.entries {
                *seen_counts
                    .entry((e.func_name.clone(), e.var_name.clone()))
                    .or_insert(0) += 1;
            }
            for entry in mir_vis.entries {
                if entry.func_name.starts_with("__slime_") {
                    continue;
                }
                let exact_key = (entry.func_name.clone(), entry.var_name.clone());
                let short_fn = if entry.func_name.starts_with("__pkg_") {
                    entry.func_name.rsplit("__").next().unwrap_or(&entry.func_name)
                } else {
                    entry.func_name.as_str()
                };
                let short_key = (short_fn.to_owned(), entry.var_name.clone());
                let matched = if let Some(c) = seen_counts.get_mut(&exact_key).filter(|c| **c > 0) {
                    *c -= 1;
                    true
                } else if exact_key != short_key {
                    if let Some(c) = seen_counts.get_mut(&short_key).filter(|c| **c > 0) {
                        *c -= 1;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !matched {
                    dw.entries.push(slime_debug::VarVisibilityEntry {
                        func_name: entry.func_name,
                        var_name: entry.var_name,
                        line: entry.line,
                        is_param: entry.is_param,
                        visibility: slime_debug::VarVisibility::OptimizedOut {
                            reason: if args.is_optimized {
                                "eliminated or inlined by optimizer (no DWARF DIE)".to_owned()
                            } else {
                                "no DWARF DIE emitted".to_owned()
                            },
                        },
                    });
                }
            }
            Some(dw)
        }
        None => None,
    };

    let cfg = LiveDapConfig {
        entry_fn,
        args: vals,
        capture_reverse: args.capture_reverse,
        max_snapshots: 512,
        is_optimized: args.is_optimized,
        external_visibility,
        eval_step_limit: 50_000,
    };
    let swap_source_name = sources
        .files()
        .next()
        .map(|f| f.name().to_owned())
        .unwrap_or_else(|| args.file.clone());
    let mut session = LiveDapSession::new(mir, sources, cfg)?;
    let file_for_swap = args.file.clone();
    session = session.with_hot_swap_compiler(Box::new(move |new_source: &str| {
        let next_mir = compile_verified_mir(&file_for_swap, new_source)?;
        let mut sm = SourceMap::new();
        sm.add_file(&swap_source_name, new_source.to_owned());
        slime_hir::register_std_sources(&mut sm);
        Ok((next_mir, sm))
    }));
    if let (Some(entry), Some(gmod)) = (args.gpu_kernel.as_deref(), gpu_opt) {
        session = session.with_gpu_kernel(gmod, entry, args.workgroups, BTreeMap::new());
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    serve_live_stdio(&mut session, &mut reader, &mut writer).map_err(|e| e.to_string())?;
    Ok(0)
}
