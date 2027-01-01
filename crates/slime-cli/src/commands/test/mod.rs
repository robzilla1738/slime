//! `slime test` command declaration and implementation.

use crate::cli::*;
use super::shared::*;
use crate::test_plan::Mode;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"test"##,
    about: r##"Run tests in VM/JIT, GPU oracle, and `forall` properties"##,
    help: &[
        HelpBlock { order: 60, text: r##"  test TEST.slimecase --offline --candidate PATH [--json]"## },
        HelpBlock { order: 61, text: r##"  test TEST.slime --offline --candidate PATH [--json]"## },
        HelpBlock { order: 63, text: r##"  test <file|pkg> [--sims N] [--watch] [--plan|--reuse|--all [--fresh]] [--filter PAT]... [--backend vm|jit] [--max-steps N] [--jobs N] [--jit-verify] [--gpu-oracle]
                  [--fuzz-cases N] [--seed S] [--allow-clock] [--locked] [--offline] [--json]
                                                 Run tests in VM/JIT, GPU oracle, and `forall` properties
                                                 --sims N requires N additional sibling orders per selected plain VM test
                                                 --allow-clock grants system time to tests without a clock fixture
                                                 --plan predicts reuse and runs all requested tests
                                                 --reuse accepts eligible local VM passes"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--sims"##], value: Some(r##"N"##), help: r##"Additional VM sibling orders per plain test (repeatable)"## },
        OptionSpec { flags: &[r##"--watch"##], value: None, help: r##"Watch current workspace"## },
        OptionSpec { flags: &[r##"--plan"##], value: None, help: r##"Observe test verdict plan"## },
        OptionSpec { flags: &[r##"--reuse"##], value: None, help: r##"Consume eligible local VM passes"## },
        OptionSpec { flags: &[r##"--all"##], value: None, help: r##"Run all tests"## },
        OptionSpec { flags: &[r##"--fresh"##], value: None, help: r##"Require a clean single invocation"## },
        OptionSpec { flags: &[r##"--filter"##], value: Some(r##"PAT"##), help: r##"Substring filter (repeatable)"## },
        OptionSpec { flags: &[r##"--backend"##], value: Some(r##"vm|jit"##), help: r##"Test backend"## },
        OptionSpec { flags: &[r##"--max-steps"##], value: Some(r##"N"##), help: r##"VM step limit"## },
        OptionSpec { flags: &[r##"--jobs"##], value: Some(r##"N"##), help: r##"JIT worker count (1..=256)"## },
        OptionSpec { flags: &[r##"--jit-verify"##], value: None, help: r##"Enable Cranelift shadow verifier"## },
        OptionSpec { flags: &[r##"--gpu-oracle"##], value: None, help: r##"Run GPU shader oracle"## },
        OptionSpec { flags: &[r##"--fuzz-cases"##], value: Some(r##"N"##), help: r##"Seeded cases per forall property test"## },
        OptionSpec { flags: &[r##"--allow-clock"##], value: None, help: r##"Allow system Clock calls in tests without a clock fixture"## },
        OptionSpec { flags: &[r##"--seed"##], value: Some(r##"S"##), help: r##"PRNG seed"## },
        OptionSpec { flags: &[r##"--locked"##], value: None, help: r##"Enforce slime.lock verification"## },
        OptionSpec { flags: &[r##"--offline"##], value: None, help: r##"Forbid network/non-local fetches"## },
        OptionSpec { flags: &[r##"--save-run"##], value: Some(r##"PATH"##), help: r##"Save .slimerun recording on failure"## },
        OptionSpec { flags: &[r##"--no-record"##], value: None, help: r##"Disable automatic failure recording"## },
        OptionSpec { flags: &[r##"--candidate"##], value: Some(r##"PATH"##), help: r##"Retained case candidate (special form)"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON test report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "file,backend,jit_verify,gpu_oracle,passed,failed,executed,reused,elapsed_ms,tests" },
    agent: Some(AgentToolSpec {
    name: r##"slime_test_plan"##,
    description: r##"Run tests with dependency/reuse planning (`slime test --plan --json`)."##,
    args: &[
        AgentArg { name: r##"path"##, kind: AgentArgType::String, minimum: None, required: true },
        AgentArg { name: r##"offline"##, kind: AgentArgType::Boolean, minimum: None, required: false },
    ],
    additional_properties: false,
    order: 110,
    handler: crate::mcp::tool_test_plan,
}),
    run,
};

/// Shared in-process `slime test --plan --json` entry point for CLI and MCP.
pub(crate) fn test_plan_render(file: &str, offline: bool) -> Result<(i32, String), String> {
    let start = Instant::now();
    let compile = || compile_tests(file, false, offline, true, false, false);
    let mut program = match crate::test_plan::prepare(true, compile) {
        Ok(program) => program,
        Err(CompileError::Diagnostics(diagnostics)) => return Ok((1, diagnostics)),
        Err(error) => return Err(error.into_message()),
    };
    let mut summary = String::new();
    let code = run_tests(
        0,
        &mut program,
        file,
        &[],
        None,
        1,
        TestBackend::Vm,
        false,
        false,
        64,
        0,
        None,
        true,
        false,
        crate::test_plan::Mode::Observe,
        true,
        start,
        &mut summary,
    )?;
    Ok((code, summary))
}

fn can_plan(mode: Mode, sims: usize, gpu_oracle: bool, filter: &[String], save_run: Option<&str>) -> bool {
    mode != Mode::Full && sims == 0 && !gpu_oracle && filter.is_empty() && save_run.is_none()
}

/// `slime test <file|pkg> [--filter PAT] [--backend vm|jit] [--jit-verify] [--gpu-oracle] [--fuzz-cases N] [--seed S] [--allow-clock] [--locked] [--offline] [--json]`
#[allow(clippy::too_many_arguments)]
pub fn cmd_test(
    sims: usize,
    file: &str,
    filter: &[String],
    max_steps: Option<u64>,
    jobs: usize,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    locked: bool,
    offline: bool,
    save_run: Option<&str>,
    no_record: bool,
    allow_clock: bool,
    plan: crate::test_plan::Mode,
    watch: bool,
    json: bool,
) -> Result<i32, String> {
    let execute = |program: &mut TestProgram, start, summary: &mut String| {
        run_tests(sims, program, file, filter, max_steps, jobs, backend, jit_verify, gpu_oracle, fuzz_cases,
                  seed, save_run, no_record, allow_clock, plan, json, start, summary)
    };
    let planning = can_plan(plan, sims, gpu_oracle, filter, save_run);
    let compile = || crate::test_plan::prepare(planning, || {
        compile_tests(file, locked, offline, json, watch, gpu_oracle)
    });
    if watch {
        return crate::test_watch::run(
            file,
            json,
            crate::test_watch::Mode::Tests,
            || compile().map_err(CompileError::into_message),
            execute,
        );
    }
    let start = Instant::now();
    let mut program = match compile() {
        Ok(program) => program,
        Err(CompileError::Diagnostics(diagnostics)) if json => {
            println!("{diagnostics}");
            return Ok(1);
        }
        Err(error) => return Err(error.into_message()),
    };
    let mut summary = String::new();
    let code = execute(&mut program, start, &mut summary)?;
    if json { println!("{summary}"); }
    Ok(code)
}

pub(crate) struct TestProgram {
    pub mir: MirModule,
    pub sources: SourceMap,
    pub lockfile: Option<slime_pkg::Lockfile>,
    pub inputs: crate::source_watch::Inputs,
    pub bodies: crate::test_plan::BodyCache,
    // Valid across TestProgram::patch because closed_leaf and patch_release
    // never alter StaticBytes literals, is_step flags, or parking intrinsics.
    vm_cache: Option<slime_vm::VmImageCache>,
    jit_suite: crate::jit_tests::PreparedJitSuite,
    pub(crate) pending_empty: Option<(u64, usize)>,
    ast_names: Vec<(String, Option<u64>)>,
    pub(crate) gpu: Option<slime_gpu::GpuModule>,
    #[cfg(any(unix, windows))]
    _loaded_libs: Vec<(String, std::sync::Arc<slime_cranelift::trampoline::DynamicLib>)>,
    #[cfg(not(any(unix, windows)))]
    _loaded_libs: Vec<()>,
}


#[cfg(test)]
pub(crate) fn compile_tests_for_watch(file: &str) -> Result<TestProgram, String> {
    compile_tests(file, false, true, true, true, false).map_err(CompileError::into_message)
}

fn compile_tests(
    file: &str,
    locked: bool,
    offline: bool,
    json: bool,
    watch: bool,
    gpu_oracle: bool,
) -> Result<TestProgram, CompileError> {
    let mut inputs = crate::source_watch::Inputs::default();
    let mut sources = SourceMap::new();
    let mut lockfile = None;
    let (ast_names, mir, gpu, _loaded_libs): (Vec<_>, _, _, Vec<_>) = if let Some(pkg_dir) = resolve_package_dir(file) {
        // Tests consume verified MIR, sources and graph metadata. They
        // never publish package interfaces, including in watch mode.
        let pkg = slime_pkg::check_package_with_target_and_features(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked,
                offline,
                ..Default::default()
            },
            None,
            &[],
            &mut sources,
        )
        .map_err(|diags| CompileError::Diagnostics(render_mapped_diags(&sources, &diags, json)))?;
        if !pkg.graph.warnings.is_empty() {
            eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
        }
        #[cfg(any(unix, windows))]
        let libs = crate::ffi_links::preload_trusted_links_with_paths(&pkg.graph)?;
        #[cfg(not(any(unix, windows)))]
        let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
        if watch {
            inputs = crate::source_watch::Inputs::package(&pkg, locked)?;
        }
        lockfile = Some(pkg.lockfile);
        (pkg.hir.tests.iter().map(|t| (t.name.clone(), pkg.hir.def(t.def_id).and_then(|d| d.attrs.max_steps))).collect(), pkg.mir, pkg.gpu, libs)
    } else {
        let source = if watch {
            crate::source_watch::read_watched_text(file)?
        } else {
            read_source(file)?
        };
        let edition = Manifest::source_edition(Path::new(file))?;
        let render = |diags: Vec<Diagnostic>| {
            CompileError::Diagnostics(render_diags(file, &source, &diags, json))
        };
        let (hir, check) = slime_lower::compile_source_for_target_with_edition(
            &source, TargetKind::Native.pointer_width(), edition,
        ).map_err(render)?;
        let mut mir = slime_lower::lower_to_mir_with_profile(
            &module_stem(file), &hir, &check, BuildProfile::Dev,
        ).map_err(render)?;
        slime_lower::verify_mir(&mut mir).map_err(render)?;
        if watch {
            inputs = crate::source_watch::Inputs::single(file, &source, edition, Some(&mir))?;
            inputs.track_requests(Some(&check));
        }
        let gpu = gpu_oracle.then(|| {
            slime_lower::lower_to_gpu(&module_stem(file), &hir, &check).map_err(render)
        }).transpose()?;
        let names = hir.tests.iter().map(|t| (t.name.clone(), hir.def(t.def_id).and_then(|d| d.attrs.max_steps))).collect();
        sources.add_file(file, source);
        slime_hir::register_std_sources(&mut sources);
        (names, mir, gpu, Vec::new())
    };
    Ok(TestProgram { bodies: Default::default(), vm_cache: None, jit_suite: Default::default(), pending_empty: None, mir, sources, lockfile, inputs, ast_names, gpu, _loaded_libs })
}

#[allow(clippy::too_many_arguments)]
fn run_tests(
    sims: usize,
    program: &mut TestProgram,
    file: &str,
    filter: &[String],
    max_steps: Option<u64>,
    jobs: usize,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    save_run: Option<&str>,
    no_record: bool,
    allow_clock: bool,
    plan: crate::test_plan::Mode,
    json: bool,
    total_start: Instant,
    summary: &mut String,
) -> Result<i32, String> {
    let TestProgram { bodies, vm_cache, jit_suite, pending_empty, inputs, ast_names, mir, sources, lockfile, gpu, _loaded_libs } = program;
    let (ast_names, mir, sources, lockfile, _loaded_libs) = (&*ast_names, &*mir, &*sources, &*lockfile, &*_loaded_libs);
    let mut tests = Vec::new();
    let mut budgets = Vec::new();
    for f in &mir.functions {
        if !f.name.starts_with("__test_") {
            continue;
        }
        let idx = f
            .name
            .strip_prefix("__test_")
            .and_then(|s| s.split('_').next())
            .and_then(|n| n.parse::<usize>().ok());
        let (label, attr) = idx.and_then(|i| ast_names.get(i).cloned())
            .unwrap_or_else(|| (f.name.clone(), None));
        if !filter.is_empty() && !filter.iter().any(|pat| label.contains(pat)) {
            continue;
        }
        budgets.push(match max_steps.or(attr).unwrap_or(100_000_000) {
            0 => u64::MAX,
            n => n,
        });
        tests.push((label, f.name.clone(), f.id));
    }

    if sims > 0 {
        if mir.contains_secrets || !mir.extern_fns.is_empty() || mir.functions.iter().any(|f| f.is_fast_math) {
            return Err("--sims requires deterministic modules without secrets, fast math or foreign calls".into());
        }
        if tests.is_empty() {
            return Err("--sims selected no tests".into());
        }
        for (label, name, id) in &tests {
            if mir.forall_tests.contains_key(name) || !mir.functions[id.index()].needs.is_empty() {
                return Err(format!("--sims requires plain VM tests without capabilities: {label}"));
            }
        }
    }

    let backend_name = match backend {
        TestBackend::Vm => "vm",
        TestBackend::Jit => "jit",
    };
    let mut jit_opts = JitOptions {
        verify_mode: VerifyMode::Full,
        ..JitOptions::default()
    };
    if jit_verify {
        jit_opts = jit_opts.with_verify(true);
        jit_opts.opt_level = "none";
    }
    let effective_verify = backend == TestBackend::Jit && jit_opts.verify_memory;

    use crate::test_plan::{Mode, Plan};
    let plan_backend_tag = match (backend, effective_verify) {
        (TestBackend::Vm, _) => "vm-v2",
        (TestBackend::Jit, false) => "jit-v2",
        (TestBackend::Jit, true) => "jit-verify-v2",
    };
    let can_plan = can_plan(plan, sims, gpu_oracle, filter, save_run);
    // Opening the store invalidates prior verdicts before execution. An
    // empty watched suite executes nothing, so defer eviction to publication.
    let mut cache = if can_plan && tests.is_empty() && !inputs.files.is_empty() {
        *pending_empty = Some((seed, fuzz_cases));
        None
    } else if can_plan {
        match Plan::open_for_backend(file, seed, fuzz_cases, plan_backend_tag) {
            Ok(mut store) => {
                store.functions = std::mem::take(bodies);
                Some(store)
            },
            Err(e) => {
                eprintln!("test plan unavailable, running full suite: {e}");
                None
            }
        }
    } else { None };
    if tests.is_empty() && !gpu_oracle && !json {
        println!("running 0 tests in {file}");
    }
    let mut reused = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut results_json = String::from("[");

    let image = std::cell::LazyCell::new(|| {
        let cache = vm_cache.get_or_insert_with(|| slime_vm::VmImageCache::new(mir));
        slime_vm::VmImage::from_cache(mir, cache)
    });
    // A package is lowered and compiled once, even for repeated --filter.
    // FFI may carry process-global state, so keep those suites serial.
    if backend == TestBackend::Jit && jobs > 1 && !mir.extern_fns.is_empty() {
        return Err("--jobs > 1 requires a module without foreign calls".into());
    }
    let jit_compile_ms = std::cell::Cell::new(None);
    let jit_cell = std::cell::OnceCell::new();
    let mut ensure_jit = || -> &Result<crate::jit_tests::Compiled, String> {
        jit_cell.get_or_init(|| {
            let start = Instant::now();
            let compiled = {
                #[cfg(any(unix, windows))]
                {
                    let mut mir_jit = mir.clone();
                    crate::ffi_links::assign_mir_extern_libs(&mut mir_jit, _loaded_libs);
                    jit_suite
                        .prepare_or_update(&mir_jit, &tests, jit_opts.clone())
                        .map(|(compiled, _)| compiled)
                }
                #[cfg(not(any(unix, windows)))]
                {
                    jit_suite
                        .prepare_or_update(mir, &tests, jit_opts.clone())
                        .map(|(compiled, _)| compiled)
                }
            };
            jit_compile_ms.set(Some(start.elapsed().as_secs_f64() * 1000.0));
            compiled
        })
    };
    let mut batch = std::collections::VecDeque::new();
    let mut run_ms = 0.0f64;
    for (i, (test_name, fn_name, fid)) in tests.iter().enumerate() {
        let t0 = Instant::now();
        let max_steps = budgets[i];
        let decision = cache.as_mut().map(|store| store.decide(mir, *fid, fn_name, max_steps));
        let predicted = decision.as_ref().is_some_and(|d| d.hit());
        let reuse = predicted && plan == Mode::Reuse;
        let mut observed = crate::v05_cli::VmRecording::new(mir, sources, seed);
        observed.lockfile = lockfile.as_ref();
        let mut test_output = String::new();
        let mut test_trap = None;
        let mut cap_trace = Vec::new();
        let mut alternative_failed = false;
        let mut jit_ms = None;
        let is_jit = backend == TestBackend::Jit && !mir.forall_tests.contains_key(fn_name);
        let releases = (!is_jit).then(|| mir.release_tests.get(fn_name)).flatten()
            .map(|text| slime_replay::releases::ReleaseGuard::decode(text)).transpose();
        let (err_msg, mut extra_json) = if let Err(message) = &releases {
            (Some(message.clone()), String::new())
        } else if reuse {
            reused += 1;
            (None, String::new())
        } else if is_jit {
            if batch.is_empty() {
                let mut count = 0usize;
                for (j, (_, name, _)) in tests[i..].iter().take(jobs).enumerate() {
                    if mir.forall_tests.contains_key(name) {
                        break;
                    }
                    if j > 0 && plan == Mode::Reuse {
                        break;
                    }
                    count += 1;
                }
                let jit_res = ensure_jit();
                let batch_start = Instant::now();
                batch = crate::jit_tests::batch(jit_res, &image, sources, &tests[i..i + count], allow_clock)?;
                run_ms += batch_start.elapsed().as_secs_f64() * 1000.0;
            }
            let result = batch.pop_front().ok_or("missing JIT test result")?;
            jit_ms = Some(result.ms);
            if !json && !result.stdout.is_empty() {
                print!("{}", result.stdout);
            }
            test_trap = result.trap;
            cap_trace = result.cap_trace;
            test_output = result.stdout;
            (result.message, String::new())
        } else if let Some(params) = mir.forall_tests.get(fn_name) {
            let outcome = crate::prop_test::run_forall_test(
                &image, sources, file, test_name, fn_name, params, fuzz_cases, seed, max_steps, allow_clock,
            );
            let fields = crate::prop_test::forall_outcome_json_fields(&outcome);
            (outcome.error, fields)
        } else {
            let releases = releases?;
            let fixture = crate::jit_tests::fixture(mir, fn_name)?;
            let mut replay = fixture.as_ref().map(|tape| tape.replay());
            let mut sandbox = TestCaps {
                replay: slime_replay::ReplayCapabilityProvider::from_image(&image),
                host: crate::cap_providers::HostCapabilities::test_providers(allow_clock),
            };
            let caps: &mut dyn slime_vm::CapabilityProvider = match &mut replay {
                Some(provider) => provider,
                None => &mut sandbox,
            };
            let mut simulation = (sims > 0).then(|| crate::v05_cli::Exploration::new(sims));
            let msg = {
                let mut vm = image.instantiate();
                #[cfg(any(unix, windows))]
                crate::ffi_links::register_mir_externs_for_vm(&mut vm, mir, _loaded_libs)?;
                vm.config.max_steps = max_steps;
                if releases.is_some() || simulation.is_some() {
                    vm.trace_collections();
                }
                let hook = observed.trace.hook(!no_record);
                let res = match simulation.as_mut().and_then(|s| s.reference()) {
                    Some(schedule) => {
                        vm.call_scheduled_with_caps(fn_name, Vec::new(), schedule, caps, hook)
                    }
                    None => vm.call(*fid, Vec::new(), caps, hook),
                };
                let stdout = vm.take_stdout();
                if !json && !stdout.is_empty() {
                    print!("{stdout}");
                }
                match res {
                    Ok(_) => {
                        let error = releases.as_ref().and_then(|guard| {
                            guard.check(vm.collection_releases()).err()
                        });
                        if error.is_some() {
                            test_output = stdout;
                            error
                        } else {
                            simulation.as_mut().and_then(|orders| {
                                let error = orders.check_test(&vm, fn_name, &stdout).err();
                                alternative_failed = error.is_some();
                                if !json { println!("  {test_name}{}", orders.summary()); }
                                error
                            })
                        }
                    }
                    Err(VmError::Trap { code, message, span }) => {
                        test_trap = Some(code);
                        observed.trap(&vm, span, fn_name);
                        test_output = stdout;
                        Some(format_located_trap(sources, span, code, &message))
                    }
                    Err(e) => Some(e.to_string()),
                }
            };
            let msg = replay.as_ref().and_then(|provider| provider.finish().err()).or(msg);
            if msg.is_some() && !no_record {
                cap_trace.extend_from_slice(sandbox.host.recorded_calls());
            }
            let fields = simulation.map(|orders| format!(",{}", orders.fields())).unwrap_or_default();
            (msg, fields)
        };
        let ms = jit_ms.unwrap_or_else(|| t0.elapsed().as_secs_f64() * 1000.0);
        let ok = err_msg.is_none();
        if plan != Mode::Full {
            let reason = decision.as_ref().map_or("full_execution", |d| d.reason);
            let _ = write!(extra_json, r#","reason":"{reason}","would_reuse":{predicted},"reused":{reuse},"dependencies":["#);
            let start = extra_json.len();
            if let Some(d) = &decision {
                for (i, id) in d.dependencies.iter().enumerate() {
                    if i > 0 {
                        extra_json.push(',');
                    }
                    extra_json.push('"');
                    append_json_escaped(&mut extra_json, &mir.functions[id.index()].name);
                    extra_json.push('"');
                }
            }
            extra_json.push(']');
            let deps = start..extra_json.len() - 1;
            if let Some(blocker) = decision.as_ref().and_then(|d| d.blocker) {
                let _ = write!(extra_json, r#","blocker":"{blocker}""#);
                if !json { println!("  {reason} ({blocker}) [{}]", &extra_json[deps]); }
            } else if !json {
                println!("  {reason} [{}]", &extra_json[deps]);
            }
            if let (Some(store), Some(d)) = (&mut cache, decision) {
                store.record(d, ok);
            }
        }
        if ok {
            passed += 1;
        } else {
            failed += 1;
            // The ordinary trace cannot stand in for a failing alternative.
            if !no_record && !alternative_failed {
                // A single explicit file names the first failure. Subsequent
                // failures receive their own file in the same directory.
                let save_override = save_run.filter(|s| !s.is_empty()).map(|s| {
                    if failed == 1 {
                        return s.to_owned();
                    }
                    Path::new(s).with_extension(format!("{failed}.slimerun")).to_string_lossy().into_owned()
                });
                let msg = err_msg.as_deref().unwrap_or("test failed");
                match crate::v05_cli::save_crash_slimerun(&crate::v05_cli::CrashRecord {
                    observed: Some(&observed),
                    save_path: save_override.as_deref(),
                    file,
                    func: fn_name,
                    args: &[],
                    is_trap: true,
                    trap_kind: test_trap.map(recorded_trap_kind).unwrap_or(slime_debug::TrapKind::Assertion),
                    trap_code: &test_trap.map(|code| format!("{code:?}")).unwrap_or_else(|| "TEST_FAIL".into()),
                    message: msg,
                    line: 0,
                    col: 0,
                    stdout: &test_output,
                    cap_trace: &cap_trace,
                }) {
                    Ok(p) => {
                        let _ = write!(extra_json, r#","recording":"{}""#, json_escape(&p.to_string_lossy()));
                        if !json {
                            eprintln!("saved failure recording: {}", p.display());
                        }
                    }
                    Err(e) => {
                        if !json {
                            eprintln!("warning: failed to save failure recording: {e}");
                        }
                        if save_override.is_some() {
                            return Err(format!("failed to save `--save-run` recording: {e}"));
                        }
                    }
                }
            }
        }
        if !json {
            if ok {
                let status = if reuse { "reused" } else { "ok" };
                println!("test {test_name} ... {status} ({ms:.2} ms)");
            } else {
                println!("test {test_name} ... FAILED ({ms:.2} ms): {}", err_msg.as_deref().unwrap_or(""));
            }
        }
        if i > 0 {
            results_json.push(',');
        }
        let err_json = err_msg
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let _ = write!(
            results_json,
            "{{\"name\":\"{}\",\"passed\":{ok},\"elapsed_ms\":{ms:.3},\"error\":{err_json}{extra_json}}}",
            json_escape(test_name)
        );
    }
    if let Some(gpu) = gpu.as_ref().filter(|_| gpu_oracle) {
        run_gpu_oracle(
            gpu,
            &mut passed,
            &mut failed,
            filter,
            json,
            &mut results_json,
            !tests.is_empty(),
        )?;
    }
    if let Some(mut store) = cache {
        *bodies = std::mem::take(&mut store.functions);
        if let Err(e) = store.finish() { eprintln!("could not persist test verdicts: {e}"); }
    }
    let executed = passed + failed - reused;
    results_json.push(']');
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    if json {
        let plan_extra = if plan != Mode::Full {
            let mode_s = if plan == Mode::Observe { "observe" } else { "reuse" };
            let (err_code, exit_code) = if failed == 0 { ("OK", 0) } else { ("E_TEST_FAILED", 1) };
            format!(",\"schema_version\":1,\"command\":\"test_plan\",\"mode\":\"{mode_s}\",\"error_code\":\"{err_code}\",\"exit_code\":{exit_code}")
        } else {
            String::new()
        };
        let timing_extra = match jit_compile_ms.get() {
            Some(compile_ms) => format!(r#","compile_ms":{compile_ms:.3},"run_ms":{run_ms:.3}"#),
            None => String::new(),
        };
        *summary = format!(
            "{{\"file\":\"{}\",\"backend\":\"{backend_name}\",\"jit_verify\":{effective_verify},\"gpu_oracle\":{gpu_oracle},\"passed\":{passed},\"failed\":{failed},\"executed\":{executed},\"reused\":{reused},\"elapsed_ms\":{total_ms:.3}{timing_extra}{plan_extra},\"tests\":{results_json}}}",
            json_escape(file)
        );
    } else if let Some(compile_ms) = jit_compile_ms.get() {
        let mode = if effective_verify { "; jit-verify enabled" } else { "" };
        println!("test result: {passed} passed; {failed} failed ({total_ms:.2} ms; compile {compile_ms:.2} ms, run {run_ms:.2} ms{mode})");
    } else {
        println!("test result: {passed} passed; {failed} failed ({total_ms:.2} ms)");
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

fn run_gpu_oracle(
    gpu_mod: &slime_gpu::GpuModule,
    passed: &mut usize,
    failed: &mut usize,
    filter: &[String],
    json: bool,
    results_json: &mut String,
    need_comma_first: bool,
) -> Result<(), String> {
    use slime_gpu::{GpuAddressSpace, GpuStage, GpuType};
    use slime_vm::gpu_oracle::{run_compute, run_fragment, run_vertex, OracleValue};
    use std::collections::BTreeMap;

    let mut emitted_any = need_comma_first;
    for (index, func) in gpu_mod.functions.iter().enumerate() {
        let Some(stage) = func.stage else {
            continue;
        };
        let label = format!("gpu_oracle::{}", func.name);
        if !filter.is_empty() && !filter.iter().any(|pat| label.contains(pat)) {
            continue;
        }
        let t0 = Instant::now();
        let mut coverage = None;
        let err_msg = if gpu_mod.pointwise.contains_key(&(index as u32)) {
            match slime_vm::gpu_oracle::probe_pointwise(gpu_mod, slime_gpu::GpuFuncId(index as u32)) {
                Ok(observed) => {
                    coverage = Some(observed);
                    None
                }
                Err(error) => Some(error.to_string()),
            }
        } else {
            let mut globals = BTreeMap::new();
            let wg_total = func
                .workgroup_size
                .map(|[x, y, z]| (x as usize) * (y as usize) * (z as usize))
                .unwrap_or(1)
                .max(256);
            for (idx, g) in gpu_mod.globals.iter().enumerate() {
                if g.space == GpuAddressSpace::WorkGroup {
                    continue;
                }
                let val = match &g.ty {
                    GpuType::RuntimeArray { elem } => OracleValue::Array(
                        (0..wg_total)
                            .map(|_| OracleValue::zero_for(gpu_mod, elem))
                            .collect(),
                    ),
                    other => OracleValue::zero_for(gpu_mod, other),
                };
                globals.insert(idx as u32, val);
            }
            match stage {
                GpuStage::Compute => run_compute(gpu_mod, &func.name, [1, 1, 1], &mut globals)
                    .err()
                    .map(|e| e.to_string()),
                GpuStage::Vertex => {
                    let params = func
                        .params
                        .iter()
                        .map(|p| OracleValue::zero_for(gpu_mod, &p.ty))
                        .collect();
                    run_vertex(gpu_mod, &func.name, params, &globals)
                        .err()
                        .map(|e| e.to_string())
                }
                GpuStage::Fragment => {
                    let params = func
                        .params
                        .iter()
                        .map(|p| OracleValue::zero_for(gpu_mod, &p.ty))
                        .collect();
                    run_fragment(gpu_mod, &func.name, params, &globals)
                        .err()
                        .map(|e| e.to_string())
                }
            }
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = err_msg.is_none();
        if ok {
            *passed += 1;
        } else {
            *failed += 1;
        }
        if !json {
            if let Some(c) = coverage {
                println!("test {label} ... ok ({ms:.2} ms, {} records written, {} tail records unchanged)",
                    c.verified_records, c.untouched_tail);
            } else if ok {
                println!("test {label} ... ok ({ms:.2} ms)");
            } else {
                println!("test {label} ... FAILED ({ms:.2} ms): {}", err_msg.as_deref().unwrap_or(""));
            }
        }
        if emitted_any {
            results_json.push(',');
        }
        emitted_any = true;
        let err_json = err_msg
            .as_deref()
            .map(|m| format!("\"{}\"", json_escape(m)))
            .unwrap_or_else(|| "null".to_owned());
        let details = coverage.map(|c| format!(
            r#","verified_records":{},"untouched_tail":{}"#, c.verified_records, c.untouched_tail
        )).unwrap_or_default();
        let _ = write!(
            results_json,
            "{{\"name\":\"{}\",\"passed\":{ok},\"elapsed_ms\":{ms:.3},\"error\":{err_json},\"gpu_oracle\":true{details}}}",
            json_escape(&label)
        );
    }
    Ok(())
}


pub(crate) struct TestCaps<'m> {
    pub(crate) replay: slime_replay::ReplayCapabilityProvider<'m>,
    pub(crate) host: crate::cap_providers::HostCapabilities,
}

impl slime_vm::CapabilityProvider for TestCaps<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "Replay" {
            return self.replay.call(cap, method, args);
        }
        if cap == "Gpu" {
            return Ok(Value::Unit);
        }
        self.host.call(cap, method, args)
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        self.host.clock_now_ns()
    }

    fn is_virtual_clock(&self) -> bool {
        self.host.is_virtual_clock()
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        self.host.advance_virtual_clock_to(target_ns)
    }

    fn try_call_net_in_task(
        &mut self,
        task_id: u32,
        method: &str,
        args: &[Value],
    ) -> Option<Result<Option<Value>, TrapCode>> {
        self.host.try_call_net_in_task(task_id, method, args)
    }

    fn wait_external_event(&mut self, timeout_ns: Option<u64>) -> bool {
        self.host.wait_external_event(timeout_ns)
    }
}

fn parse_test(args: &[String]) -> Result<TestArgs, String> {
    let mut file = None;
    let mut filter = Vec::new();
    let mut max_steps = None;
    let mut jobs = None;
    let mut backend = TestBackend::Vm;
    let mut jit_verify = false;
    let mut gpu_oracle = false;
    let mut fuzz_cases: usize = 64;
    let mut seed: u64 = 0;
    let mut locked = false;
    let mut offline = false;
    let mut save_run = None;
    let mut no_record = false;
    let mut allow_clock = false;
    let mut plan = Mode::Full;
    let mut all = false;
    let mut fresh = false;
    let mut watch = false;
    let mut sims = 0;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--sims" => sims = parse_sims(args, &mut i)?,
            "--filter" => filter.push(next_arg(args, &mut i, "--filter")?),
            "--max-steps" => {
                let value = next_arg(args, &mut i, "--max-steps")?;
                max_steps = Some(value.parse::<u64>().map_err(|_| "expected --max-steps N (0 disables the limit)")?);
            }
            "--jobs" => {
                let value = next_arg(args, &mut i, "--jobs")?;
                jobs = Some(value.parse::<usize>().ok().filter(|n| (1..=256).contains(n))
                    .ok_or("--jobs must be in 1..=256")?);
            }
            "--fuzz-cases" => {
                let raw = next_arg(args, &mut i, "--fuzz-cases")?;
                fuzz_cases = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--fuzz-cases` `{raw}`"))?;
                if fuzz_cases == 0 {
                    return Err("`--fuzz-cases` must be at least 1".to_owned());
                }
            }
            "--seed" => {
                let raw = next_arg(args, &mut i, "--seed")?;
                seed = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid `--seed` `{raw}`"))?;
            }
            "--backend" => {
                let b = next_arg(args, &mut i, "--backend")?;
                backend = match b.as_str() {
                    "vm" => TestBackend::Vm,
                    "jit" => TestBackend::Jit,
                    _ => return Err(format!("unknown test backend `{b}` (expected vm|jit)")),
                };
            }
            "--jit-verify" => jit_verify = true,
            "--gpu-oracle" => gpu_oracle = true,
            "--locked" => locked = true,
            "--allow-clock" => allow_clock = true,
            "--offline" => offline = true,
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
            "--no-record" => no_record = true,
            "--all" => all = true,
            "--fresh" => fresh = true,
            "--watch" => watch = true,
            "--plan" | "--reuse" => {
                if plan != Mode::Full { return Err("choose either --plan or --reuse".into()); }
                plan = if args[i] == "--plan" { Mode::Observe } else { Mode::Reuse };
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime test`")),
            pos => {
                if file.is_some() {
                    return Err(format!("unexpected extra argument `{pos}`"));
                }
                file = Some(pos.to_owned());
            }
        }
        i += 1;
    }
    if jit_verify && backend != TestBackend::Jit {
        return Err("--jit-verify requires --backend jit".to_owned());
    }
    if backend == TestBackend::Vm {
        if jobs.is_some() {
            return Err("--jobs requires --backend jit".into());
        }
        if max_steps.is_none() {
            if let Some(value) = std::env::var_os("SLIME_VM_MAX_STEPS") {
                max_steps = Some(value.to_str().and_then(|s| s.parse().ok())
                    .ok_or("SLIME_VM_MAX_STEPS must be an unsigned integer")?);
            }
        }
    } else if max_steps.is_some() {
        return Err("--max-steps requires --backend vm".into());
    }
    if (all || fresh) && (!filter.is_empty() || plan != Mode::Full) {
        return Err("--all and --fresh require a full suite without --filter, --plan or --reuse".into());
    }
    if fresh && watch {
        return Err("--fresh requires a single clean invocation without --watch".into());
    }
    if sims > 0 && (backend != TestBackend::Vm || gpu_oracle || save_run.is_some()) {
        return Err("--sims requires VM tests without --gpu-oracle or --save-run".into());
    }
    Ok(TestArgs {
        sims,
        file: file.ok_or_else(|| "missing <file|pkg> for `slime test`".to_owned())?,
        filter,
        max_steps,
        jobs: jobs.unwrap_or(1),
        backend,
        jit_verify,
        gpu_oracle,
        fuzz_cases,
        seed,
        locked,
        offline,
        save_run,
        no_record,
        allow_clock,
        plan,
        watch,
        json,
    })
}

struct TestArgs {
    sims: usize,
    file: String,
    filter: Vec<String>,
    max_steps: Option<u64>,
    jobs: usize,
    backend: TestBackend,
    jit_verify: bool,
    gpu_oracle: bool,
    fuzz_cases: usize,
    seed: u64,
    locked: bool,
    offline: bool,
    save_run: Option<String>,
    no_record: bool,
    allow_clock: bool,
    plan: crate::test_plan::Mode,
    watch: bool,
    json: bool,
}

pub(crate) fn run(raw: &[String]) -> Result<i32, CliError> {
    if raw.first().is_some_and(|s| s.ends_with(".slimecase") || (s.ends_with(".slime") && raw.iter().any(|o| o == "--candidate"))) {
        let (opts, json) = match raw.split_last() {
            Some((last, opts)) if last == "--json" => (opts, true),
            _ => (raw, false),
        };
        let (path, candidate) = match opts {
            [path, offline, flag, candidate] if offline == "--offline" && flag == "--candidate" => (path.clone(), candidate.clone()),
            _ => return Err(CliError::usage("usage: slime test TEST.slimecase --offline --candidate PATH [--json]")),
        };
        return if path.ends_with(".slime") {
            crate::portable_case::source::run(&path, &candidate, json)
                .map(|(code, text)| { println!("{text}"); code })
                .map_err(CliError::runtime)
        } else {
            crate::v05_cli::request::prove_v007_render(&path, &candidate, None, None, json)
                .map(|(code, text)| { println!("{text}"); code })
                .map_err(CliError::runtime)
        };
    }
    let a = parse_test(raw).map_err(CliError::usage)?;
    cmd_test(
        a.sims, &a.file, &a.filter, a.max_steps, a.jobs, a.backend, a.jit_verify,
        a.gpu_oracle, a.fuzz_cases, a.seed, a.locked, a.offline, a.save_run.as_deref(),
        a.no_record, a.allow_clock, a.plan, a.watch, a.json,
    ).map_err(CliError::runtime)
}


pub(crate) fn format_located_trap(
    sources: &SourceMap,
    span: slime_mir::Span,
    code: TrapCode,
    message: &str,
) -> String {
    let location = slime_diagnostics::Span::new(FileId(span.file), span.start, span.end);
    match sources.locate(location) {
        Some((src, start, _)) => format!("{}:{start}: {code:?}: {message}", src.name()),
        None => format!("trap {code:?} ({}): {message}", code as u32),
    }
}
