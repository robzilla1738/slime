//! `slime dev` command declaration and implementation.

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"dev"##,
    about: r##"Live Cranelift hot-swap + Naga shader reload"##,
    help: &[
        HelpBlock { order: 94, text: r##"  dev <file|pkg> [--fn F] [--once|--watch] [--max-reloads N] [--allow-reset] [--record-gpu PATH] [--json]
                                                 Live Cranelift hot-swap + Naga shader reload"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"F"##), help: r##"Function to execute on startup and reload"## },
        OptionSpec { flags: &[r##"--once"##], value: None, help: r##"Exit after initial compile/run"## },
        OptionSpec { flags: &[r##"--watch"##], value: None, help: r##"Watch and reload on edits"## },
        OptionSpec { flags: &[r##"--max-reloads"##], value: Some(r##"N"##), help: r##"Maximum watch reloads (0 unlimited)"## },
        OptionSpec { flags: &[r##"--allow-reset"##], value: None, help: r##"Allow fresh JIT session on layout change"## },
        OptionSpec { flags: &[r##"--record-gpu"##], value: Some(r##"PATH"##), help: r##"Write SLMDEVR1 GPU replay envelope on startup for @gpu/@cpu_gpu modules"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON telemetry lines"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "event,file,init_ms,gpu_shaders,result" },
    agent: None,
    run,
};

fn single_fn_body_candidate(
    db: &SlimeDb,
    rep: &slime_db::UpdateReport,
    session: &LiveSession,
    shaders_active: bool,
) -> Option<slime_mir::Function> {
    if shaders_active
        || rep.config_changed
        || rep.target_changed
        || !rep.changed_sigs.is_empty()
        || !rep.changed_generics.is_empty()
        || !rep.changed_effects.is_empty()
        || rep.changed_bodies.len() != 1
    {
        return None;
    }
    let fn_name = rep.changed_bodies[0].strip_prefix("fn:")?;
    if fn_name.contains('.') {
        return None;
    }
    let hir = db.hir(rep.file)?;
    if hir
        .fns
        .values()
        .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
    {
        return None;
    }
    let mir = db.verified_mir(rep.file)?;
    let old = session.module();
    if !mir.embedded_assets.is_empty()
        || !old.embedded_assets.is_empty()
        || !mir.extern_fns.is_empty()
        || !old.extern_fns.is_empty()
        || mir.functions.len() != old.functions.len()
        || mir.structs != old.structs
        || mir.enums != old.enums
        || mir.globals != old.globals
        || mir.table_types != old.table_types
        || mir.tables != old.tables
        || mir.has_function_budgets() != old.has_function_budgets()
        || mir.test_step_limits != old.test_step_limits
        || mir.world_type != old.world_type
        || mir.func_sigs != old.func_sigs
        || mir.vtables != old.vtables
        || mir.fat_ptr_structs != old.fat_ptr_structs
        || mir.shared_structs != old.shared_structs
        || mir.owned_structs != old.owned_structs
        || mir.view_structs != old.view_structs
        || mir.linear_structs != old.linear_structs
        || mir.linear_enums != old.linear_enums
        || mir.narrow_fields != old.narrow_fields
        || mir.narrow_field_shapes != old.narrow_field_shapes
        || mir.narrow_buffer_shapes != old.narrow_buffer_shapes
        || mir.adapted_slice_elements != old.adapted_slice_elements
    {
        return None;
    }
    let next_fn = mir.func_by_name(fn_name)?;
    let prev_fn = old.functions.get(next_fn.id.index())?;
    let sig_same = prev_fn.id == next_fn.id
        && prev_fn.name == next_fn.name
        && prev_fn.intrinsic == next_fn.intrinsic
        && prev_fn.ret_ty == next_fn.ret_ty
        && prev_fn.param_count == next_fn.param_count
        && prev_fn.locals.len() >= prev_fn.param_count
        && next_fn.locals.len() >= next_fn.param_count
        && prev_fn
            .locals
            .iter()
            .zip(&next_fn.locals)
            .take(prev_fn.param_count)
            .all(|(a, b)| a.ty == b.ty && a.mutable == b.mutable)
        && prev_fn.needs == next_fn.needs
        && prev_fn.extern_c == next_fn.extern_c
        && prev_fn.return_loan_shared_mask == next_fn.return_loan_shared_mask
        && prev_fn.return_loan_mut_mask == next_fn.return_loan_mut_mask;
    sig_same.then(|| next_fn.clone())
}

fn fast_hash_u64(hash: blake3::Hash) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&hash.as_bytes()[..8]);
    u64::from_le_bytes(bytes)
}

fn dev_revision(
    db: &SlimeDb,
    id: FileId,
    file: &str,
    source: &str,
) -> Result<(MirModule, Option<(slime_gpu::GpuModule, slime_gpu::CompiledGpuBundle)>), String> {
    let (Some(mir), Some(hir), Some(check)) = (db.verified_mir(id), db.hir(id), db.check_result(id)) else {
        let gpu_mod = compile_gpu_source(file, source, false)?;
        let gpu = if gpu_mod.functions.iter().any(|f| f.stage.is_some()) {
            let bundle = compile_gpu_module(&gpu_mod, &BackendLimits::default(), &CompileOptions::default())
                .map_err(|e| format!("shader compile failed: {e}"))?;
            Some((gpu_mod, bundle))
        } else {
            None
        };
        return Ok((compile_verified_mir(file, source)?, gpu));
    };
    let gpu = if hir.fns.values().any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu) {
        slime_lower::check_gpu_mir_for_target(mir, slime_mir::GpuTargetProfile::portable_emulated_64())
            .map_err(|diags| render_diags(file, source, &diags, false))?;
        let module = slime_lower::lower_to_gpu(&module_stem(file), hir, check)
            .map_err(|diags| render_diags(file, source, &diags, false))?;
        if module.functions.iter().any(|f| f.stage.is_some()) {
            let bundle = compile_gpu_module(&module, &BackendLimits::default(), &CompileOptions::default())
                .map_err(|e| format!("shader compile failed: {e}"))?;
            Some((module, bundle))
        } else {
            None
        }
    } else {
        None
    };
    Ok((mir.clone(), gpu))
}

/// `slime dev <file|pkg> [--fn F] [--once|--watch] [--max-reloads N] [--allow-reset] [--record-gpu PATH] [--json]`
pub fn cmd_dev(
    file: &str,
    func_opt: Option<&str>,
    once: bool,
    max_reloads: usize,
    allow_reset: bool,
    record_gpu: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let init_t = Instant::now();
    use crate::source_watch::{Inputs, Notifications};
    use crate::dev_host::source_hash;
    if let Some(pkg_dir) = resolve_package_dir(file) {
        let mut sources = SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: false,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
        let gpu = if let Some(gpu_mod) = pkg.gpu.as_ref().filter(|m| m.functions.iter().any(|f| f.stage.is_some())) {
            let bundle = compile_gpu_module(gpu_mod, &BackendLimits::default(), &CompileOptions::default())
                .map_err(|e| format!("shader compile failed: {e}"))?;
            Some((gpu_mod, bundle))
        } else {
            None
        };
        if let Some(gpu_out) = record_gpu {
            let Some((gpu_mod, ref bundle)) = gpu else {
                return Err(format!("`--record-gpu` requires `@gpu` or `@cpu_gpu` functions in `{file}`"));
            };
            let lock_bytes = pkg.lockfile.to_toml().into_bytes();
            let _ = write_gpu_replay_envelope(gpu_out, file, &lock_bytes, &pkg.mir, gpu_mod, bundle)?;
        }
        let options = JitOptions { verify_mode: VerifyMode::Full, ..JitOptions::default() };
        let mut session = LiveSession::new(pkg.mir, options).map_err(|e| e.to_string())?;
        let init_ms = init_t.elapsed().as_secs_f64() * 1000.0;
        let gpu_ok = gpu.is_some();
        let initial_val = if let Some(fn_name) = func_opt {
            Some(session.call_by_name(fn_name, Vec::new()).map_err(|e| e.to_string())?)
        } else {
            None
        };
        if json {
            let v_json = initial_val.as_ref().map(value_to_json).unwrap_or_else(|| "null".to_owned());
            println!(
                "{{\"event\":\"ready\",\"file\":\"{}\",\"init_ms\":{init_ms:.3},\"gpu_shaders\":{gpu_ok},\"result\":{v_json}}}",
                json_escape(file)
            );
        } else {
            println!(
                "slime dev ready: {file} ({init_ms:.2} ms, gpu_shaders={gpu_ok}{})",
                initial_val.as_ref().map(|v| format!(", result={}", format_value(v))).unwrap_or_default()
            );
        }
        if !once {
            return Err("`slime dev` watch mode on package directories requires `--once`".to_owned());
        }
        return Ok(0);
    }
    let mut db = SlimeDb::new();
    let source = if once {
        read_source(file)?
    } else {
        crate::source_watch::read_watched_text(file)?
    };
    let edition = Manifest::source_edition(Path::new(file))?;
    let initial = db.set_file_with_edition(file, &source, TargetKind::Native, edition);
    let (mir, mut shaders) = dev_revision(&db, initial.file, file, &source)?;
    if let Some(gpu_out) = record_gpu {
        let Some((ref gpu_mod, ref bundle)) = shaders else {
            return Err(format!("`--record-gpu` requires `@gpu` or `@cpu_gpu` functions in `{file}`"));
        };
        let _ = write_gpu_replay_envelope(gpu_out, file, source.as_bytes(), &mir, gpu_mod, bundle)?;
    }
    let hash = source_hash(&crate::program_inputs::identity(&mir, source.as_bytes()));
    let mut dev_host = crate::dev_host::DevHost::new(file, &source, hash)?;
    let mut inputs = Inputs::single(file, &source, edition, Some(&mir))?;
    inputs.track_requests(db.check_result(initial.file));
    let watch = (!once).then(|| Notifications::new(&inputs));
    if inputs.snapshot() != inputs.files {
        return Err("inputs changed while preparing initial session".into());
    }
    let options = JitOptions { verify_mode: VerifyMode::Full, ..JitOptions::default() };
    let mut session = LiveSession::new(mir, options.clone()).map_err(|e| e.to_string())?;
    let init_ms = init_t.elapsed().as_secs_f64() * 1000.0;
    let gpu_ok = shaders.is_some();

    let initial_val = if let Some(fn_name) = func_opt {
        let v = session
            .call_by_name(fn_name, Vec::new())
            .map_err(|e| e.to_string())?;
        Some(v)
    } else {
        None
    };

    if json {
        let v_json = initial_val
            .as_ref()
            .map(value_to_json)
            .unwrap_or_else(|| "null".to_owned());
        println!(
            "{{\"event\":\"ready\",\"file\":\"{}\",\"init_ms\":{init_ms:.3},\"gpu_shaders\":{gpu_ok},\"result\":{v_json}}}",
            json_escape(file)
        );
    } else {
        println!(
            "slime dev ready: {file} ({init_ms:.2} ms, gpu_shaders={gpu_ok}{})",
            initial_val
                .as_ref()
                .map(|v| format!(", result={}", format_value(v)))
                .unwrap_or_default()
        );
    }

    let Some(mut watch) = watch else { return Ok(0) };

    let abs_path = std::path::absolute(file).map_err(|e| e.to_string())?;
    let mut prev_edition = edition;
    let mut had_assets = db
        .check_result(initial.file)
        .is_some_and(|c| !c.embed_requests.is_empty())
        || !session.module().embedded_assets.is_empty();
    let mut reloads = 0usize;
    loop {
        inputs.files = watch.wait(&inputs, false).files;
        let t0 = Instant::now();
        let read = inputs
            .read(&abs_path)
            .ok_or_else(|| format!("failed to read `{file}`"))
            .and_then(|bytes| {
                String::from_utf8(bytes).map_err(|e| format!("failed to read `{file}`: {e}"))
            })
            .and_then(|text| Manifest::source_edition(&abs_path).map(|edition| (text, edition)));
        let (source, edition) = match read {
            Ok(pair) => pair,
            Err(message) => {
                if json {
                    println!(r#"{{"event":"error","message":"{}"}}"#, json_escape(&message));
                } else {
                    eprintln!("{message}");
                }
                continue;
            }
        };
        let rep = db.set_file_for_watch(file, &source, TargetKind::Native, edition);
        let has_assets = db
            .check_result(rep.file)
            .is_some_and(|c| !c.embed_requests.is_empty())
            || db
                .verified_mir(rep.file)
                .is_some_and(|m| !m.embedded_assets.is_empty());
        let file_hash = blake3::hash(source.as_bytes());
        if prev_edition != edition || had_assets || has_assets {
            let mut observed = match Inputs::single(file, &source, edition, db.verified_mir(rep.file)) {
                Ok(value) => value,
                Err(_) => continue, // A concurrent save changed the inputs. Reconcile again.
            };
            observed.track_requests(db.check_result(rep.file));
            if !inputs.files.keys().eq(observed.files.keys()) {
                watch = Notifications::new(&observed);
            }
            inputs = observed;
            prev_edition = edition;
            had_assets = has_assets;
        } else {
            inputs.files.insert(abs_path.clone(), Some(file_hash));
        }
        if inputs.snapshot() != inputs.files {
            continue;
        }
        if db.has_diagnostics(rep.file) {
            let diags = db.diagnostics(rep.file);
            if diags
                .iter()
                .any(|d| d.severity == slime_diagnostics::Severity::Error)
            {
                if json {
                    println!(
                        "{{\"event\":\"error\",\"diagnostics\":{}}}",
                        db.diagnostics_json(rep.file)
                    );
                } else {
                    eprint!("{}", render_diags(file, &source, &diags, false));
                }
                continue;
            }
        }

        let staged = if let Some(candidate) =
            single_fn_body_candidate(&db, &rep, &session, shaders.is_some())
        {
            if let Some(name) = func_opt.filter(|n| {
                !session
                    .module()
                    .func_by_name(n)
                    .is_some_and(|f| f.param_count == 0)
            }) {
                Err(format!("watched function {name} must exist and take zero arguments"))
            } else if inputs.snapshot() != inputs.files {
                Err("inputs changed while staging reload".to_owned())
            } else {
                let hash = fast_hash_u64(file_hash);
                session
                    .hot_swap_function(candidate)
                    .map_err(|e| e.to_string())
                    .map(|_| (1usize, false, dev_host.apply_body_only_reload(hash, 0)))
            }
        } else {
            dev_revision(&db, rep.file, file, &source).and_then(|(next, next_shaders)| {
                if let Some(name) = func_opt {
                    if !next.func_by_name(name).is_some_and(|f| f.param_count == 0) {
                        return Err(format!("watched function {name} must exist and take zero arguments"));
                    }
                }
                let hash = source_hash(&crate::program_inputs::identity(&next, source.as_bytes()));
                let mut outcome = None;
                let mut accept = || {
                    if inputs.snapshot() != inputs.files {
                        return false;
                    }
                    let result = dev_host.apply_source_reload(&source, hash, u32::from(next_shaders.is_some()));
                    let accepted = matches!(result, slime_app::ReloadOutcome::Committed { .. });
                    outcome = Some(result);
                    accepted
                };
                let (swapped, reset) = if session.can_swap_module(&next) {
                    let count = session.hot_swap_module(next, accept).map_err(|e| e.to_string())?;
                    (count.unwrap_or(0), false)
                } else {
                    if !allow_reset {
                        return Err("live layout changed, keeping current state. Restart or use --allow-reset to permit a fresh session".into());
                    }
                    let fresh = LiveSession::new(next, options.clone()).map_err(|e| e.to_string())?;
                    let accepted = accept();
                    if accepted {
                        session = fresh;
                    }
                    (0, accepted)
                };
                let result = outcome.ok_or("inputs changed while staging reload")?;
                if matches!(result, slime_app::ReloadOutcome::Committed { .. }) {
                    shaders = next_shaders;
                }
                Ok((swapped, reset, result))
            })
        };
        let (swapped, fallback_reset, reload_outcome) = match staged {
            Ok(reload) => reload,
            Err(err) => {
                if json {
                    println!(r#"{{"event":"error","message":"{}"}}"#, json_escape(&err));
                } else {
                    eprintln!("reload rejected (keeping active version): {err}");
                }
                continue;
            }
        };
        let reload_gpu = shaders.is_some();
        let (reload_gen, state_bytes, rolled_back) = match &reload_outcome {
            slime_app::ReloadOutcome::Committed {
                to_gen,
                state_bytes,
                ..
            } => (*to_gen, *state_bytes, false),
            slime_app::ReloadOutcome::RolledBack {
                kept_gen, ..
            } => (*kept_gen, dev_host.coordinator.state.total_bytes(), true),
        };
        let call = func_opt.map(|n| session.call_by_name(n, Vec::new())).transpose();
        let reload_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let (val, failure) = match call {
            Ok(value) => (value, String::new()),
            Err(err) if json => (None, format!(r#","call_error":"{}""#, json_escape(&err.to_string()))),
            Err(err) => {
                eprintln!("watched function failed: {err}");
                (None, String::new())
            }
        };
        reloads += 1;

        if json {
            let v_json = val
                .as_ref()
                .map(value_to_json)
                .unwrap_or_else(|| "null".to_owned());
            println!(
                "{{\"event\":\"reload\",\"reload\":{reloads},\"swapped\":{swapped},\"fallback_reset\":{fallback_reset},\"reload_ms\":{reload_ms:.3},\"gpu_shaders\":{reload_gpu},\"gen\":{reload_gen},\"state_bytes\":{state_bytes},\"schema_rolled_back\":{rolled_back},\"result\":{v_json}{failure}}}"
            );
        } else {
            let reset_note = if fallback_reset { ", fallback_reset=true" } else { "" };
            let rb_note = if rolled_back { ", schema_rolled_back=true" } else { "" };
            println!(
                "reloaded #{reloads}: {swapped} fn(s) hot-swapped in {reload_ms:.2} ms (gen={reload_gen}, state_bytes={state_bytes}, gpu_shaders={reload_gpu}{reset_note}{rb_note}{})",
                val.as_ref()
                    .map(|v| format!(", result={}", format_value(v)))
                    .unwrap_or_default()
            );
        }
        if max_reloads > 0 && reloads >= max_reloads {
            break;
        }
    }
    Ok(0)
}

fn parse_dev(args: &[String]) -> Result<DevArgs, String> {
    let mut file = None;
    let mut func = None;
    let mut once = false;
    let mut max_reloads = 0usize;
    let mut allow_reset = false;
    let mut record_gpu: Option<String> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => func = Some(next_arg(args, &mut i, "--fn")?),
            "--once" => once = true,
            "--watch" => once = false,
            "--allow-reset" => allow_reset = true,
            "--record-gpu" => record_gpu = Some(next_arg(args, &mut i, "--record-gpu")?),
            "--max-reloads" => {
                let raw = next_arg(args, &mut i, "--max-reloads")?;
                max_reloads = raw
                    .parse()
                    .map_err(|_| format!("invalid `--max-reloads` value `{raw}`"))?;
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime dev`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    Ok(DevArgs {
        file: file.ok_or_else(|| "missing <file> for `slime dev`".to_owned())?,
        func,
        once,
        max_reloads,
        allow_reset,
        record_gpu,
        json,
    })
}

struct DevArgs { file: String, func: Option<String>, once: bool, max_reloads: usize, allow_reset: bool, record_gpu: Option<String>, json: bool }

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_dev(args).map_err(CliError::usage)?;
    cmd_dev(&a.file, a.func.as_deref(), a.once, a.max_reloads, a.allow_reset, a.record_gpu.as_deref(), a.json).map_err(CliError::runtime)
}
