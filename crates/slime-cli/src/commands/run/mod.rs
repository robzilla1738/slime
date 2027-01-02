//! `slime run` command declaration and implementation.

mod device;

use std::sync::Arc;

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"run"##,
    about: r##"Execute a function (default main on the VM). Effectful runs default to failed-only recording."##,
    help: &[
        HelpBlock { order: 37, text: r##"  run <file|pkg> [--fn F] [--arg T:V]... [--backend vm|jit|tiered|native] [--jit-verify] [--json]
                 [--record off|failed|all] [--record-policy TOML] [--record-out PATH] [--record-gpu PATH]
                 [--record-clock] [--save-run [PATH]] [--no-record]
                 [--device list|ios-sim|ios|android] [--app DIR] [--udid ID] [--serial ID]
                 [--replay-pull PATH] [--dry-run]
    Execute a function (default main on the VM). Effectful runs default to failed-only recording; pure runs stay off (+0 B).
    Host files, TCP and SQLite need explicit grants, even with uses { Fs, Net, Db }.
      --grant-fs DIR              Read and write beneath an existing directory
      --grant-fs-ro               Make the preceding --grant-fs read-only
      --grant-net SPEC            Allow loopback, 127.0.0.1:PORT, listen:IP:PORT|*, or connect:HOST:PORT|* (repeatable)
      --grant-db PATH             Allow one database, a directory ending in / or :memory:
      --io-mode os|memory|recorded|failing  OS by default. Non-OS modes require VM or JIT.
      --record-io PATH            Save provider responses for offline replay (VM or JIT)
      --replay-io PATH            Supply the transcript for --io-mode recorded
      --record-gpu PATH           Write a SHA-256-sealed SLMDEVR1 GPU replay envelope for @gpu/@cpu_gpu modules
      --device TARGET             Deploy/list mobile host (list|ios-sim|ios|android)
      --app DIR                   Mobile host directory (default apps/mobile_host)
      --udid ID                   Target iOS Simulator or physical device UDID
      --serial ID                 Target Android adb serial
      --replay-pull PATH          Pull SLMRUN02 crash replay and open with slime open
      --dry-run                   Validate store rules and print device plan only
    Examples
      slime run write.slime --io-mode os --grant-fs ./data
      slime run read.slime --grant-fs ./data --grant-fs-ro
      slime run server.slime --grant-net 127.0.0.1:8080 --grant-db ./shop.db
      slime run demo.slime --io-mode memory --record-io calls.tsv
      slime run demo.slime --io-mode recorded --replay-io calls.tsv
      slime run math.slime --fn square --arg i32:7 --backend jit --jit-verify --json
      slime run demo.slime --record all --record-policy record.toml --record-out demo.slimerun
      slime run gpu_demo.slime --record-gpu gpu.slmdevr1
      slime run demo.slime --record-clock --save-run clock.slimerun
      slime run demo.slime --no-record
      slime run --device ios-sim --app ./mobile --udid booted --serial dev --replay-pull crash.slimerun --dry-run
    For built executables set SLIME_GRANT_FS_ROOT, SLIME_GRANT_FS_RO=1,
    SLIME_GRANT_NET or SLIME_GRANT_DB in the process environment."## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--fn"##], value: Some(r##"F"##), help: r##"Optional entrypoint function name"## },
        OptionSpec { flags: &[r##"--arg"##], value: Some(r##"T:V"##), help: r##"Typed positional argument (repeatable)"## },
        OptionSpec { flags: &[r##"--backend"##], value: Some(r##"vm|jit|tiered|native"##), help: r##"Execution backend"## },
        OptionSpec { flags: &[r##"--jit-verify"##], value: None, help: r##"Enable Cranelift shadow verifier (jit only)"## },
        OptionSpec { flags: &[r##"--save-run"##], value: Some(r##"PATH"##), help: r##"Save .slimerun recording on crash"## },
        OptionSpec { flags: &[r##"--record"##], value: Some(r##"MODE"##), help: r##"Recording mode off|failed|all"## },
        OptionSpec { flags: &[r##"--record-policy"##], value: Some(r##"TOML"##), help: r##"Recording policy file"## },
        OptionSpec { flags: &[r##"--record-out"##], value: Some(r##"PATH"##), help: r##"Recording output path"## },
        OptionSpec { flags: &[r##"--record-gpu"##], value: Some(r##"PATH"##), help: r##"Write SLMDEVR1 GPU replay envelope for @gpu/@cpu_gpu modules"## },
        OptionSpec { flags: &[r##"--record-clock"##], value: None, help: r##"Record VM clock reads"## },
        OptionSpec { flags: &[r##"--no-record"##], value: None, help: r##"Disable automatic crash recording"## },
        OptionSpec { flags: &[r##"--io-mode"##], value: Some(r##"os|memory|recorded|failing"##), help: r##"Provider I/O mode"## },
        OptionSpec { flags: &[r##"--grant-fs"##], value: Some(r##"DIR"##), help: r##"Read-write filesystem grant"## },
        OptionSpec { flags: &[r##"--grant-fs-ro"##], value: None, help: r##"Make preceding filesystem grant read-only"## },
        OptionSpec { flags: &[r##"--grant-net"##], value: Some(r##"SPEC"##), help: r##"Network grant (repeatable)"## },
        OptionSpec { flags: &[r##"--grant-db"##], value: Some(r##"PATH"##), help: r##"Database grant"## },
        OptionSpec { flags: &[r##"--record-io"##], value: Some(r##"PATH"##), help: r##"Record provider I/O transcript"## },
        OptionSpec { flags: &[r##"--replay-io"##], value: Some(r##"PATH"##), help: r##"Replay provider I/O transcript"## },
        OptionSpec { flags: &[r##"--device"##], value: Some(r##"list|ios-sim|ios|android"##), help: r##"Deploy/list mobile host target"## },
        OptionSpec { flags: &[r##"--app"##], value: Some(r##"DIR"##), help: r##"Mobile host directory"## },
        OptionSpec { flags: &[r##"--udid"##], value: Some(r##"ID"##), help: r##"iOS device or simulator UDID"## },
        OptionSpec { flags: &[r##"--serial"##], value: Some(r##"ID"##), help: r##"Android adb serial"## },
        OptionSpec { flags: &[r##"--replay-pull"##], value: Some(r##"PATH"##), help: r##"Pull SLMRUN02 crash replay and open it"## },
        OptionSpec { flags: &[r##"--dry-run"##], value: None, help: r##"Print device deployment plan without running"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON result"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "backend,fn,result,stdout,elapsed_ms" },
    agent: None,
    run,
};

/// Execute a function with the provider grants selected by `slime run`.
#[allow(clippy::too_many_arguments)]
pub fn cmd_run(
    record_clock: bool,
    record_mode_opt: Option<&str>,
    record_policy_opt: Option<&str>,
    record_out_opt: Option<&str>,
    record_gpu_opt: Option<&str>,
    io_cfg: &crate::cap_providers::RunIoConfig,
    file: &str,
    func_opt: Option<&str>,
    raw_args: &[String],
    backend: RunBackend,
    jit_verify: bool,
    save_run: Option<&str>,
    no_record: bool,
    json: bool,
) -> Result<i32, String> {
    let user_cap_mode = if io_cfg.mode == crate::cap_providers::IoMode::Recorded {
        slime_lower::UserCapIoMode::Replay
    } else if io_cfg.record_io.is_some() {
        slime_lower::UserCapIoMode::Record
    } else {
        slime_lower::UserCapIoMode::Direct
    };
    let mut sources = SourceMap::new();
    let (lockfile, mir, pkg_gpu, _loaded_libs, native_links, source_bytes) = if let Some(pkg_dir) = resolve_package_dir(file) {
        let pkg = slime_lower::with_user_cap_io_mode(user_cap_mode, || {
            compile_package_with_sources(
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
        })
        .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
        if !pkg.graph.warnings.is_empty() {
            eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
        }
        let links = crate::ffi_links::collect_trusted_links(&pkg.graph)?;
        #[cfg(any(unix, windows))]
        let libs = crate::ffi_links::preload_trusted_links_with_paths(&pkg.graph)?;
        #[cfg(not(any(unix, windows)))]
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        let bytes = pkg.lockfile.to_toml().into_bytes();
        (Some(pkg.lockfile), pkg.mir, pkg.gpu, libs, links, bytes)
    } else {
        let source = read_source(file)?;
        let mir = slime_lower::with_user_cap_io_mode(user_cap_mode, || {
            compile_verified_mir(file, &source)
        })?;
        let gpu_mod = if record_gpu_opt.is_some() {
            Some(compile_gpu_source(file, &source, json)?)
        } else {
            None
        };
        let bytes = source.as_bytes().to_vec();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        (None, mir, gpu_mod, Vec::new(), Vec::new(), bytes)
    };
    let has_service_handler = mir
        .func_by_name("handle_request")
        .is_some_and(|f| f.param_count == 8);
    let explicit_record_mode = match record_mode_opt {
        Some(raw) => Some(slime_replay::policy::RecordMode::parse(raw)?),
        None if !no_record
            && save_run.is_none()
            && !record_clock
            && mir_has_effects(&mir) =>
        {
            Some(slime_replay::policy::RecordMode::Failed)
        }
        None => None,
    };
    let default_main_record = record_mode_opt.is_none() && !has_service_handler;
    let show_record_fields = record_mode_opt.is_some();
    if let Some(gpu_out) = record_gpu_opt {
        let gpu_mod = pkg_gpu
            .as_ref()
            .filter(|m| m.functions.iter().any(|f| f.stage.is_some()))
            .ok_or_else(|| format!("`--record-gpu` requires `@gpu` or `@cpu_gpu` compute/render kernels in `{file}`"))?;
        let bundle = compile_gpu_module(gpu_mod, &BackendLimits::default(), &slime_gpu::CompileOptions::default())
            .map_err(|e| format!("shader compile failed: {e}"))?;
        let _ = write_gpu_replay_envelope(gpu_out, file, &source_bytes, &mir, gpu_mod, &bundle)?;
    }
    let default_vm_record = default_main_record
        && explicit_record_mode == Some(slime_replay::policy::RecordMode::Failed);
    let legacy_trace_enabled = !no_record
        && explicit_record_mode != Some(slime_replay::policy::RecordMode::Off)
        && (save_run.is_some() || record_clock);
    let vm_trace_enabled = legacy_trace_enabled || default_vm_record;
    let target_name = match func_opt {
        Some(n) => n.to_owned(),
        None => {
            if mir.func_by_name("main").is_some() {
                "main".to_owned()
            } else {
                mir.functions
                    .iter()
                    .find(|f| f.param_count == 0 && f.gpu_stage.is_none())
                    .map(|f| f.name.clone())
                    .ok_or_else(|| "no `main` or 0-arg function found (specify `--fn <name>`)".to_owned())?
            }
        }
    };
    let func = mir
        .func_by_name(&target_name)
        .ok_or_else(|| format!("function `{target_name}` not found in `{file}`"))?;
    if raw_args.len() != func.param_count {
        return Err(format!(
            "function `{target_name}` expects {} arg(s), got {}",
            func.param_count,
            raw_args.len()
        ));
    }
    let param_tys: Vec<MirType> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let ret_ty = func.ret_ty.clone();
    let mut vals = Vec::with_capacity(raw_args.len());
    for (spec, ty) in raw_args.iter().zip(param_tys.iter()) {
        vals.push(parse_typed_arg(spec, ty)?);
    }

    let has_stdio = func.needs.contains("Stdio");
    let binary_stdout = has_stdio && io_cfg.mode == crate::cap_providers::IoMode::Os && mir.functions.iter().any(|f| {
        f.blocks.iter().any(|b| b.stmts.iter().any(|s| matches!(s,
            slime_mir::Statement::CapabilityCall { cap, method, .. }
                if cap == "Stdio" && method == "write_bytes")))
    });
    if binary_stdout && json {
        return Err("Stdio.write_bytes needs exclusive access to stdout. Remove --json".into());
    }
    let has_print = binary_stdout || mir.functions.iter().any(|f| {
        f.blocks
            .iter()
            .any(|b| b.stmts.iter().any(|s| matches!(s, slime_mir::Statement::Print { .. })))
    });
    let report_denied = !json && matches!(ret_ty, MirType::Enum(id)
        if mir.enums[id.0 as usize].variants.get(1).is_some_and(|v| v.name == "Err"));
    let finish_run = |caps: &crate::cap_providers::HostCapabilities, value: &Value| -> Result<(), String> {
        caps.flush_io_log(io_cfg)?;
        if report_denied {
            caps.report_denied_grants(value);
        }
        Ok(())
    };
    let result_eid = if target_name == "main" {
        slime_llvm::result_main::result_enum_id(&mir, &ret_ty)
    } else {
        None
    };
    let result_ok_is_unit = result_eid
        .map(|eid| slime_llvm::result_main::result_ok_type(&mir, eid) == MirType::Unit)
        .unwrap_or(false);
    let handle_main_result = |mir: &MirModule, v: &Value, printed: &str| -> Result<Option<i32>, String> {
        let Some(eid) = result_eid else { return Ok(None) };
        if json || binary_stdout {
            return Ok(None);
        }
        let Value::Enum { variant, payload, .. } = v else { return Ok(None) };
        if !printed.is_empty() {
            print!("{printed}");
        }
        if *variant == 1 {
            let err_ty = slime_llvm::result_main::result_err_type(mir, eid);
            let msg = if let Some(pv) = payload.first() {
                format_mir_value_for_main(mir, &err_ty, pv, 0)
            } else {
                "()".to_owned()
            };
            eprintln!("error: {msg}");
            return Ok(Some(1));
        }
        let ok_ty = slime_llvm::result_main::result_ok_type(mir, eid);
        if ok_ty != MirType::Unit {
            if let Some(pv) = payload.first() {
                println!("{}", format_mir_value_for_main(mir, &ok_ty, pv, 0));
            }
        }
        Ok(Some(0))
    };
    // Only the target function's reachable call graph decides whether Net
    // needs the TLS RPC sidecar. Importing `std.http` for `serve` also pulls
    // client helpers carrying `Tls` calls into the MIR module; scanning every
    // function would route server-only sockets through the sidecar and lose
    // direct host descriptors for readiness parking.
    let mut run_io_cfg = io_cfg.clone();
    run_io_cfg.use_native_net_tls = io_cfg.mode == crate::cap_providers::IoMode::Os
        && slime_mir::shake::reachable_functions(&mir, &[func.id]).any(|f| {
            f.blocks.iter().any(|b| {
                b.stmts.iter().any(|s| {
                    matches!(s, slime_mir::Statement::CapabilityCall { cap, .. } if cap == "Tls")
                })
            })
        });

    let start = Instant::now();
    // A recorder needs the original MIR, before link resolution or JIT
    // verification. In the ordinary case the session takes sole ownership.
    let mir = Arc::new(mir);
    let recording = explicit_record_mode
        .filter(|mode| *mode != slime_replay::policy::RecordMode::Off)
        .map(|mode| (mode, Arc::clone(&mir)));
    let session_input = |source: Arc<MirModule>| {
        let module = Arc::unwrap_or_clone(source);
        #[cfg(any(unix, windows))]
        {
            let mut module = module;
            crate::ffi_links::assign_mir_extern_libs(&mut module, &_loaded_libs);
            module
        }
        #[cfg(not(any(unix, windows)))]
        module
    };
    let mut captured_vm: Option<crate::v05_cli::VmRecording<'_>> = None;
    let mut captured_caps: Vec<crate::cap_providers::RecordedCapCall> = Vec::new();
    let (backend_name, val_str, val_json, printed) = match backend {
        RunBackend::Vm => {
            let mut vm = Vm::new(&mir);
            // `slime run` should not truncate real-world programs (e.g. large HTTP bodies)
            // at the unit-test default step budget; JIT and native have no step limit.
            vm.config.max_steps = u64::MAX;
            #[cfg(any(unix, windows))]
            crate::ffi_links::register_mir_externs_for_vm(&mut vm, &mir, &_loaded_libs)?;
            let mut host_caps = crate::cap_providers::HostCapabilities::from_config(&run_io_cfg)?;
            let mut observed = crate::v05_cli::VmRecording::new(&mir, &sources, 0);
            observed.lockfile = lockfile.as_ref();
            observed.record_clock = record_clock;
            let call_res = {
                let hook = observed.trace.hook(vm_trace_enabled);
                vm.call_by_name_with_caps(&target_name, vals, &mut host_caps, hook)
            };
            match call_res {
                Ok(v) => {
                    finish_run(&host_caps, &v)?;
                    let stdout = vm.take_stdout();
                    if let Some(code) = handle_main_result(&mir, &v, &stdout)? {
                        return Ok(code);
                    }
                    if legacy_trace_enabled {
                        if let Some(save_raw) = save_run {
                            let save_override = Some(save_raw).filter(|s| !s.is_empty());
                            if let Err(e) = crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                                observed: Some(&observed),
                                save_path: save_override,
                                file,
                                func: &target_name,
                                args: raw_args,
                                is_trap: false,
                                trap_kind: slime_debug::TrapKind::Assertion,
                                trap_code: "OK",
                                message: "ok",
                                line: 1,
                                col: 1,
                                stdout: &stdout,
                                cap_trace: host_caps.recorded_calls(),
                            }) {
                                if !json {
                                    eprintln!("warning: failed to save .slimerun: {e}");
                                }
                            }
                        }
                    }
                    if default_vm_record {
                        captured_vm = Some(observed);
                        captured_caps = host_caps.recorded_calls().to_vec();
                    }
                    ("vm", format_value(&v), value_to_json(&v), stdout)
                }
                Err(VmError::Trap { code, message, span }) => {
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    let mut saved_note = String::new();
                    if legacy_trace_enabled {
                        observed.trap(&vm, span, &target_name);
                        let save_override = save_run.filter(|s| !s.is_empty());
                        let trap_kind = recorded_trap_kind(code);
                        let code_s = format!("{code:?}");
                        match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                            observed: Some(&observed),
                            save_path: save_override,
                            file,
                            func: &target_name,
                            args: raw_args,
                            is_trap: true,
                            trap_kind,
                            trap_code: &code_s,
                            message: &message,
                            line: 0,
                            col: 0,
                            stdout: &stdout,
                            cap_trace: host_caps.recorded_calls(),
                        }) {
                            Ok(p) => saved_note = format!(" (saved .slimerun: {})", p.display()),
                            Err(e) => {
                                saved_note = format!(" (failed to save .slimerun: {e})");
                                if !json {
                                    eprintln!("warning: failed to save .slimerun: {e}");
                                }
                            }
                        }
                    } else if let Some(mode) = explicit_record_mode {
                        let rec_res = if default_main_record {
                            observed.trap(&vm, span, &target_name);
                            let trap_kind = recorded_trap_kind(code);
                            let code_s = format!("{code:?}");
                            crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                                observed: Some(&observed),
                                save_path: record_out_opt,
                                file,
                                func: &target_name,
                                args: raw_args,
                                is_trap: true,
                                trap_kind,
                                trap_code: &code_s,
                                message: &message,
                                line: 0,
                                col: 0,
                                stdout: &stdout,
                                cap_trace: host_caps.recorded_calls(),
                            })
                            .map(|p| Some(p.display().to_string()))
                        } else {
                            let handler_fn = if mir.func_by_name("handle_request").is_some() {
                                "handle_request"
                            } else {
                                &target_name
                            };
                            crate::v05_cli::request::record_service_run_if_enabled(
                                crate::v05_cli::request::ServiceRecording {
                                    mode,
                                    policy_path: record_policy_opt,
                                    out_path: record_out_opt,
                                },
                                file,
                                handler_fn,
                                &mir,
                                &source_bytes,
                                true,
                            )
                        };
                        match rec_res {
                            Ok(Some(p)) => saved_note = format!(" (saved .slimerun: {p})"),
                            Ok(None) => {}
                            Err(e) => saved_note = format!(" (failed to save .slimerun: {e})"),
                        }
                    }
                    let loc = format_source_loc(&sources, span);
                    return Err(format!("vm trap {code:?} ({}): {message}{loc}{saved_note}", code as u32));
                }
                Err(e) => {
                    let stdout = vm.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(format_trap_spans(&e.to_string(), &sources));
                }
            }
        }
        RunBackend::Tiered => {
            let mut jit_options = JitOptions {
                verify_mode: VerifyMode::Full,
                ..JitOptions::default()
            };
            if jit_verify {
                jit_options = jit_options.with_verify(true);
            }
            let mir_tiered = session_input(mir);
            let mut host_caps = crate::cap_providers::HostCapabilities::from_config(&run_io_cfg)?;
            let mut session = TieredSession::new_verified(
                mir_tiered,
                TieredOptions {
                    jit_options,
                    ..TieredOptions::default()
                },
            )
            .map_err(|e| e.to_string())?;
            match session.call_by_name_with_caps(&target_name, vals, &mut host_caps) {
                Ok(v) => {
                    finish_run(&host_caps, &v)?;
                    let stdout = session.take_stdout();
                    if let Some(code) = handle_main_result(session.module(), &v, &stdout)? {
                        return Ok(code);
                    }
                    if default_main_record {
                        captured_caps = host_caps.recorded_calls().to_vec();
                    }
                    ("tiered", format_value(&v), value_to_json(&v), stdout)
                }
                Err(e) => {
                    let stdout = session.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(format_trap_spans(&e.to_string(), &sources));
                }
            }
        }
        RunBackend::Jit => {
            let mut jit_opts = JitOptions {
                verify_mode: VerifyMode::Full,
                ..JitOptions::default()
            };
            if jit_verify {
                jit_opts = jit_opts.with_verify(true);
            }
            let mir_jit = session_input(mir);
            let mut host_caps = crate::cap_providers::HostCapabilities::from_config(&run_io_cfg)?;
            let mut session = LiveSession::new(mir_jit, jit_opts).map_err(|e| e.to_string())?;
            match session.call_by_name_with_caps(&target_name, vals, &mut host_caps) {
                Ok(v) => {
                    finish_run(&host_caps, &v)?;
                    let stdout = session.take_stdout();
                    if let Some(code) = handle_main_result(session.module(), &v, &stdout)? {
                        return Ok(code);
                    }
                    if default_main_record {
                        captured_caps = host_caps.recorded_calls().to_vec();
                    }
                    ("jit", format_value(&v), value_to_json(&v), stdout)
                }
                Err(e) => {
                    let stdout = session.take_stdout();
                    if !json && !stdout.is_empty() {
                        print!("{stdout}");
                    }
                    return Err(format_trap_spans(&e.to_string(), &sources));
                }
            }
        }
        RunBackend::Native => {
            let use_result_wrapper = result_eid.is_some() && !json && !binary_stdout;
            let opts = CodegenOptions {
                target: Target::Native,
                opt_level: OptLevel::O3,
                // The native harness calls this exact function, including a
                // private entry that the module's tests and exports never use.
                wasm_exports: vec![target_name.clone()],
                result_main: use_result_wrapper.then_some(!result_ok_is_unit),
                ..CodegenOptions::default()
            };
            let emitted = slime_llvm::emit::emit_module_with_trap_sources(&mir, &opts, None, Some(&sources))
                .map_err(|e| e.to_string())?;
            // The harness owns C main even when --fn reaches Slime main
            // indirectly through another function.
            let entry_sym = if target_name == "main" { "__slime_user_main" } else { &target_name };
            let ir_owned = if mir.func_by_name("main").is_some() {
                rename_llvm_main(&emitted.llvm_ir)
            } else {
                emitted.llvm_ir
            };
            let split_result = if use_result_wrapper {
                has_print && !result_ok_is_unit
            } else {
                has_print && ret_ty != MirType::Unit
            };
            let harness = if use_result_wrapper {
                build_result_main_harness(split_result)
            } else {
                build_native_harness(entry_sym, &param_tys, &ret_ty, &vals, has_print, split_result, false)?
            };
            let explicit_record = matches!(
                explicit_record_mode,
                Some(slime_replay::policy::RecordMode::All | slime_replay::policy::RecordMode::Failed)
            );
            let mcr_out_opt = explicit_record
                .then_some(record_out_opt)
                .flatten()
                .filter(|p| p.ends_with(".slmmcrr"));
            if mcr_out_opt.is_some() && !slime_llvm::driver::ir_uses_tasks(&ir_owned) {
                return Err(
                    "E_INCONCLUSIVE_UNSUPPORTED_EFFECT: `--record-out` `.slmmcrr` requires a native program using tasks, channels, or locks"
                        .to_owned(),
                );
            }
            let native_record = explicit_record
                && (mcr_out_opt.is_some()
                    || std::env::var_os("SLIME_MCR_OUT").is_some_and(|v| !v.is_empty()));
            let harness = inject_native_runtime_init(harness, &ir_owned, native_record);
            let bin = std::env::temp_dir().join(format!(
                "slime_run_{}_{}",
                module_stem(file),
                std::process::id()
            ));
            let res_file = std::env::temp_dir().join(format!(
                "slime_run_res_{}_{}.txt",
                module_stem(file),
                std::process::id()
            ));
            if !native_record && mir.extern_fns.is_empty() && native_links.is_empty() {
                slime_llvm::driver::compile_native_run(&ir_owned, &bin, &opts, &harness)
            } else {
                slime_llvm::driver::compile_native_with_links(
                    &ir_owned, &bin, &opts, Some(&harness), native_record, &native_links,
                )
            }
            .map_err(|e| e.to_string())?;
            let mut proc = ProcessCommand::new(&bin);
            proc.stdin(std::process::Stdio::inherit());
            if binary_stdout {
                proc.stdout(std::process::Stdio::inherit());
            }
            io_cfg.apply_native_env(&mut proc);
            if let Some(mcr_out) = mcr_out_opt {
                proc.env("SLIME_MCR_OUT", mcr_out);
            }
            if split_result {
                proc.arg(&res_file);
            }
            let out_res = proc.output();
            let _ = fs::remove_file(&bin);
            let result_raw = if split_result {
                let text = fs::read_to_string(&res_file).ok();
                let _ = fs::remove_file(&res_file);
                text
            } else {
                None
            };
            let out = out_res.map_err(|e| format!("failed to execute native binary: {e}"))?;
            if !out.status.success() {
                let code = out.status.code().unwrap_or(1);
                let stdout = String::from_utf8_lossy(&out.stdout);
                if !json && !stdout.is_empty() {
                    print!("{stdout}");
                }
                if use_result_wrapper && code == 1 && !out.stderr.is_empty() {
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), &out.stderr);
                    return Ok(1);
                }
                if code >= 100 {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.trim().is_empty() {
                        return Err(stderr.trim_end().to_owned());
                    }
                    return Err(format!(
                        "native trap code {} ({:?})",
                        code - 100,
                        TrapCode::from_u32((code - 100) as u32)
                    ));
                }
                return Err(format!(
                    "native run failed (exit {code}): {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            if !out.stderr.is_empty() {
                let _ = std::io::Write::write_all(&mut std::io::stderr(), &out.stderr);
            }
            if let Some(mcr_out) = mcr_out_opt {
                if explicit_record_mode == Some(slime_replay::policy::RecordMode::Failed) {
                    let _ = fs::remove_file(mcr_out);
                } else if !std::path::Path::new(mcr_out).is_file() {
                    return Err(format!(
                        "MCR recording `{mcr_out}` was not written (program may not have initialized the task pool)"
                    ));
                }
            }
            let raw = String::from_utf8_lossy(&out.stdout).into_owned();
            if use_result_wrapper {
                if !raw.is_empty() {
                    print!("{raw}");
                }
                if let Some(res_txt) = result_raw.filter(|_| !result_ok_is_unit) {
                    if !res_txt.is_empty() {
                        print!("{res_txt}");
                    }
                }
                return Ok(0);
            }
            if has_print && ret_ty == MirType::Unit {
                ("native", "()".to_owned(), "null".to_owned(), raw)
            } else {
                let (val_src, printed_out) = if split_result {
                    (result_raw.unwrap_or_default(), raw)
                } else {
                    (raw, String::new())
                };
                let s = val_src.trim().to_owned();
                let is_json_num = !s.starts_with('+') && s.parse::<f64>().is_ok_and(f64::is_finite);
                let js = if is_json_num || s == "true" || s == "false" || s == "null" {
                    s.clone()
                } else {
                    format!("\"{}\"", json_escape(&s))
                };
                ("native", s, js, printed_out)
            }
        }
    };
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let recorded_path = if matches!(backend, RunBackend::Native)
        && explicit_record_mode
            .is_some_and(|m| m != slime_replay::policy::RecordMode::Off)
        && (record_out_opt.is_some_and(|p| p.ends_with(".slmmcrr"))
            || std::env::var_os("SLIME_MCR_OUT").is_some_and(|v| !v.is_empty()))
    {
        if explicit_record_mode == Some(slime_replay::policy::RecordMode::All) {
            record_out_opt
                .filter(|p| p.ends_with(".slmmcrr"))
                .map(str::to_owned)
                .or_else(|| std::env::var("SLIME_MCR_OUT").ok().filter(|v| !v.is_empty()))
        } else {
            None
        }
    } else if let Some((mode, mir)) = recording {
        let is_failed = val_str != "0" && target_name == "main" && ret_ty == MirType::I32;
        if default_main_record {
            if is_failed {
                let msg = format!("main exited with {val_str}");
                let p = crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                    observed: captured_vm.as_ref(),
                    save_path: record_out_opt,
                    file,
                    func: &target_name,
                    args: raw_args,
                    is_trap: true,
                    trap_kind: slime_debug::TrapKind::Assertion,
                    trap_code: "NONZERO_EXIT",
                    message: &msg,
                    line: 1,
                    col: 1,
                    stdout: &printed,
                    cap_trace: &captured_caps,
                })?;
                Some(p.display().to_string())
            } else {
                None
            }
        } else {
            let handler_fn = if mir.func_by_name("handle_request").is_some() {
                "handle_request"
            } else {
                &target_name
            };
            crate::v05_cli::request::record_service_run_if_enabled(
                crate::v05_cli::request::ServiceRecording {
                    mode,
                    policy_path: record_policy_opt,
                    out_path: record_out_opt,
                },
                file,
                handler_fn,
                &mir,
                &source_bytes,
                is_failed,
            )?
        }
    } else {
        None
    };
    if json {
        let extra = if show_record_fields {
            if let Some(mode) = explicit_record_mode {
                let rec_j = recorded_path
                    .as_deref()
                    .map(|p| format!("\"{}\"", json_escape(p)))
                    .unwrap_or_else(|| "null".to_owned());
                format!(",\"schema_version\":1,\"command\":\"run\",\"record_mode\":\"{}\",\"recording\":{rec_j},\"error_code\":\"OK\"", mode.as_str())
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        println!(
            "{{\"backend\":\"{backend_name}\",\"fn\":\"{}\",\"result\":{val_json},\"stdout\":\"{}\",\"elapsed_ms\":{elapsed_ms:.3}{extra}}}",
            json_escape(&target_name),
            json_escape(&printed)
        );
    } else if binary_stdout {
        // The stream belongs to the program. Appending a formatted return
        // value (including Unit) would silently corrupt a binary protocol.
        print!("{printed}");
    } else if !printed.is_empty() {
        print!("{printed}");
        if ret_ty != MirType::Unit {
            println!("{val_str}");
        }
    } else {
        println!("{val_str}");
    }
    Ok(0)
}

fn format_source_loc(sources: &slime_diagnostics::SourceMap, span: slime_mir::Span) -> String {
    if span.is_synthetic() {
        return String::new();
    }
    let Some(file) = sources.get(slime_diagnostics::FileId(span.file)) else {
        return String::new();
    };
    let pos = file.line_col(span.start);
    format!(" at {}:{}:{}", file.name(), pos.line, pos.column)
}

fn format_trap_spans(message: &str, sources: &slime_diagnostics::SourceMap) -> String {
    let Some(idx) = message.rfind(" at file#") else {
        return message.to_owned();
    };
    let tail = &message[idx + " at file#".len()..];
    let Some((file_s, rest)) = tail.split_once(':') else {
        return message.to_owned();
    };
    let Some((start_s, end_s)) = rest.split_once("..") else {
        return message.to_owned();
    };
    let (Ok(file_id), Ok(start), Ok(end)) = (
        file_s.parse::<u32>(),
        start_s.parse::<u32>(),
        end_s.trim_end().parse::<u32>(),
    ) else {
        return message.to_owned();
    };
    let loc = format_source_loc(sources, slime_mir::Span::new(file_id, start, end));
    if loc.is_empty() {
        message.to_owned()
    } else {
        format!("{}{loc}", &message[..idx])
    }
}


fn parse_run(args: &[String]) -> Result<RunArgs, String> {
    let mut file = None;
    let mut func = None;
    let mut fn_args = Vec::new();
    let mut backend = RunBackend::Vm;
    let mut jit_verify = false;
    let mut save_run = None;
    let mut record_mode: Option<String> = None;
    let mut record_policy: Option<String> = None;
    let mut record_out: Option<String> = None;
    let mut record_gpu: Option<String> = None;
    let mut record_clock = false;
    let mut no_record = false;
    let mut io_cfg = crate::cap_providers::RunIoConfig::default();
    let mut device_target: Option<String> = None;
    let mut device_app: Option<String> = None;
    let mut device_udid: Option<String> = None;
    let mut device_serial: Option<String> = None;
    let mut device_replay_pull: Option<String> = None;
    let mut device_dry_run = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fn" => func = Some(next_arg(args, &mut i, "--fn")?),
            "--arg" => fn_args.push(next_arg(args, &mut i, "--arg")?),
            "--backend" => {
                let b = next_arg(args, &mut i, "--backend")?;
                backend = match b.as_str() {
                    "vm" => RunBackend::Vm,
                    "jit" => RunBackend::Jit,
                    "tiered" => RunBackend::Tiered,
                    "native" => RunBackend::Native,
                    _ => return Err(format!("unknown backend `{b}` (expected vm|jit|tiered|native)")),
                };
            }
            "--jit-verify" => jit_verify = true,
            "--save-run" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next.ends_with(".slimerun") {
                        i += 1;
                        save_run = Some(next.clone());
                    }
                }
                if save_run.is_none() {
                    save_run = Some(String::new());
                }
            }
            "--record" => {
                let mode = next_arg(args, &mut i, "--record")?;
                if !matches!(mode.as_str(), "off" | "failed" | "all") {
                    return Err(format!("invalid `--record` mode `{mode}` (expected off|failed|all)"));
                }
                record_mode = Some(mode);
            }
            "--record-policy" => record_policy = Some(next_arg(args, &mut i, "--record-policy")?),
            "--record-out" => record_out = Some(next_arg(args, &mut i, "--record-out")?),
            "--record-gpu" => record_gpu = Some(next_arg(args, &mut i, "--record-gpu")?),
            "--record-clock" => record_clock = true,
            "--no-record" => no_record = true,
            "--io-mode" => {
                let m = next_arg(args, &mut i, "--io-mode")?;
                io_cfg.mode = match m.as_str() {
                    "os" => crate::cap_providers::IoMode::Os,
                    "memory" => crate::cap_providers::IoMode::Memory,
                    "recorded" => crate::cap_providers::IoMode::Recorded,
                    "failing" => crate::cap_providers::IoMode::Failing,
                    _ => return Err(format!("invalid `--io-mode` `{m}` (expected os|memory|recorded|failing)")),
                };
            }
            "--grant-fs" => {
                let root = next_arg(args, &mut i, "--grant-fs")?;
                io_cfg.fs_root = Some((std::path::PathBuf::from(root), false));
            }
            "--grant-fs-ro" => {
                if let Some((_, ro)) = io_cfg.fs_root.as_mut() {
                    *ro = true;
                } else {
                    return Err("--grant-fs-ro requires --grant-fs <dir>".to_owned());
                }
            }
            "--grant-net" => io_cfg.net_grant.push(next_arg(args, &mut i, "--grant-net")?),
            "--grant-db" => io_cfg.db_grant = Some(next_arg(args, &mut i, "--grant-db")?),
            "--record-io" => io_cfg.record_io = Some(std::path::PathBuf::from(next_arg(args, &mut i, "--record-io")?)),
            "--replay-io" => io_cfg.replay_io = Some(std::path::PathBuf::from(next_arg(args, &mut i, "--replay-io")?)),
            "--device" => {
                let t = next_arg(args, &mut i, "--device")?;
                if !matches!(t.as_str(), "list" | "ios-sim" | "ios" | "android") {
                    return Err(format!(
                        "unsupported `--device` target `{t}` (expected list|ios-sim|ios|android)"
                    ));
                }
                device_target = Some(t);
            }
            "--app" => device_app = Some(next_arg(args, &mut i, "--app")?),
            "--udid" => device_udid = Some(next_arg(args, &mut i, "--udid")?),
            "--serial" => device_serial = Some(next_arg(args, &mut i, "--serial")?),
            "--replay-pull" => device_replay_pull = Some(next_arg(args, &mut i, "--replay-pull")?),
            "--dry-run" => device_dry_run = true,
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime run`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    // A native process only has OS providers. Silently ignoring a requested
    // memory provider could turn a simulated write into a real one.
    if backend == RunBackend::Native
        && (io_cfg.mode != crate::cap_providers::IoMode::Os
            || io_cfg.record_io.is_some()
            || io_cfg.replay_io.is_some())
    {
        return Err("--backend native requires --io-mode os. Use --backend vm or jit for memory, --record-io or --replay-io".into());
    }
    if io_cfg.replay_io.is_some() && io_cfg.mode != crate::cap_providers::IoMode::Recorded {
        return Err("--replay-io requires --io-mode recorded".into());
    }
    if matches!(
        io_cfg.mode,
        crate::cap_providers::IoMode::Recorded | crate::cap_providers::IoMode::Failing
    ) && io_cfg.record_io.is_some()
    {
        return Err("--record-io requires --io-mode os or memory".into());
    }
    if io_cfg.mode != crate::cap_providers::IoMode::Recorded && !io_cfg.net_grant.is_empty() {
        io_cfg.net_grant()?;
    }
    if jit_verify && backend != RunBackend::Jit {
        return Err("--jit-verify requires --backend jit".to_owned());
    }
    if record_clock && (backend != RunBackend::Vm || no_record) {
        return Err("--record-clock requires VM recording".into());
    }
    if record_mode.as_deref() == Some("off") && (save_run.is_some() || record_clock) {
        return Err("--record off cannot be combined with --save-run or --record-clock".into());
    }
    if device_target.is_none()
        && (device_app.is_some()
            || device_udid.is_some()
            || device_serial.is_some()
            || device_replay_pull.is_some()
            || device_dry_run)
    {
        return Err("--app, --udid, --serial, --replay-pull, and --dry-run require --device".into());
    }
    let resolved_file = if device_target.is_some() {
        file.unwrap_or_default()
    } else {
        file.ok_or_else(|| "missing <file> for `slime run`".to_owned())?
    };
    Ok(RunArgs {
        record_clock,
        record_mode,
        record_policy,
        record_out,
        record_gpu,
        io_cfg,
        file: resolved_file,
        func,
        args: fn_args,
        backend,
        jit_verify,
        save_run,
        no_record,
        device_target,
        device_app,
        device_udid,
        device_serial,
        device_replay_pull,
        device_dry_run,
        json,
    })
}

struct RunArgs {
    record_clock: bool,
    record_mode: Option<String>,
    record_policy: Option<String>,
    record_out: Option<String>,
    record_gpu: Option<String>,
    io_cfg: crate::cap_providers::RunIoConfig,
    file: String,
    func: Option<String>,
    args: Vec<String>,
    backend: RunBackend,
    jit_verify: bool,
    save_run: Option<String>,
    no_record: bool,
    device_target: Option<String>,
    device_app: Option<String>,
    device_udid: Option<String>,
    device_serial: Option<String>,
    device_replay_pull: Option<String>,
    device_dry_run: bool,
    json: bool,
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    let a = parse_run(raw).map_err(CliError::usage)?;
    if let Some(target) = a.device_target.as_deref() {
        let app = a
            .device_app
            .as_deref()
            .or_else(|| (!a.file.is_empty()).then_some(a.file.as_str()));
        return device::run_device(
            target,
            app,
            a.device_udid.as_deref(),
            a.device_serial.as_deref(),
            a.device_replay_pull.as_deref(),
            a.device_dry_run,
            a.json,
        )
        .map_err(CliError::runtime);
    }
    if let Some(result) = crate::entry_contract::run_precheck(&a.file, a.func.as_deref()) {
        return result.map_err(CliError::runtime);
    }
    cmd_run(
        a.record_clock, a.record_mode.as_deref(), a.record_policy.as_deref(), a.record_out.as_deref(), a.record_gpu.as_deref(),
        &a.io_cfg, &a.file, a.func.as_deref(), &a.args, a.backend, a.jit_verify,
        a.save_run.as_deref(), a.no_record, a.json,
    ).map_err(CliError::runtime)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn run_help_lists_and_demonstrates_every_parsed_option() {
        let help = crate::cli::usage_for("run").expect("run help");
        // Discover literal flags directly from parse_run, including aliases. A
        // second hand-maintained list could miss a new flag in both places.
        let parser = include_str!("mod.rs")
            .split_once("fn parse_run(")
            .expect("run parser")
            .1
            .split_once("\n}")
            .expect("end of run parser")
            .0;
        let flags: BTreeSet<_> = parser
            .split('"')
            .filter(|s| s.starts_with("--") && !s.contains(char::is_whitespace))
            .collect();
        assert!(!flags.is_empty());
        let (usage, examples) = help.split_once("    Examples\n").expect("run examples");
        let listed: BTreeSet<_> = usage
            .split_ascii_whitespace()
            .map(|word| word.trim_matches(['[', ']']))
            .filter(|word| word.starts_with("--"))
            .collect();
        let mut shown = BTreeSet::new();
        for example in examples
            .lines()
            .filter_map(|line| line.trim().strip_prefix("slime run "))
        {
            let args: Vec<_> = example.split_ascii_whitespace().map(String::from).collect();
            parse_run(&args).unwrap_or_else(|e| panic!("invalid example {example}: {e}"));
            shown.extend(example.split_ascii_whitespace().filter(|word| word.starts_with("--")));
        }
        assert_eq!(flags, listed, "run usage and parser disagree");
        assert_eq!(flags, shown, "run examples and parser disagree");
    }

    #[test]
    fn grant_fs_resets_read_only_for_subsequent_grant() {
        let parse = |raw: &[&str]| {
            let args: Vec<String> = raw.iter().map(|s| (*s).to_owned()).collect();
            parse_run(&args).expect("parse_run").io_cfg.fs_root
        };
        assert_eq!(
            parse(&["app.slime", "--grant-fs", "./a", "--grant-fs-ro", "--grant-fs", "./b"]),
            Some((std::path::PathBuf::from("./b"), false))
        );
        assert_eq!(
            parse(&["app.slime", "--grant-fs", "./a", "--grant-fs-ro"]),
            Some((std::path::PathBuf::from("./a"), true))
        );
        assert_eq!(
            parse(&["app.slime", "--grant-fs", "./a", "--grant-fs", "./b", "--grant-fs-ro"]),
            Some((std::path::PathBuf::from("./b"), true))
        );
    }
}
