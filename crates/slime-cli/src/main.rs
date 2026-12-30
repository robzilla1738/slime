//! Entrypoint for the unified `slime` compiler and developer toolchain CLI.

mod args;
mod behavior_diff;
mod cap_providers;
mod cartridge;
mod ci;
mod codegen_explain;
mod commands;
mod jit_tests;
mod compute;
mod context;
mod db_rpc;
mod debugging;
mod entry_contract;
mod dev_host;
mod source_watch;
mod test_plan;
mod test_watch;
mod explain;
mod ffi_links;
mod fix;
mod guide;
mod handles;
mod map;
mod mcp;
mod native_output;
mod net_tls_rpc;
mod runtime_helper;
mod package;
mod native_reuse;
mod native_values;
mod native_views;
mod program_inputs;
mod portable_case;
mod prop_test;
mod replay;
mod specializations;
mod templates;
mod upgrade;
mod v05_cli;

use args::{parse_args, Command, HELP_TEXT};

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&raw_args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(2);
        }
    };

    use slime_db::costs::Program;
    let show = |report: String| {
        println!("{report}");
        0
    };
    let prechecked = entry_contract::precheck(&cmd);
    let res = if let Some(res) = prechecked {
        res
    } else {
        match cmd {
        Command::KeepCase { path, expect, out, reduce_with } =>
            portable_case::keep(&path, &expect, &out, reduce_with.as_deref()),
        Command::KeepSource { path, out, limit } => portable_case::source::export(&path, &out, limit),
        Command::TestCase { path, candidate, json } if path.ends_with(".slime") =>
            portable_case::source::run(&path, &candidate, json)
                .map(|(code, text)| { println!("{text}"); code }),
        Command::TestCase { path, candidate, json } => {
            v05_cli::request::prove_v007_render(&path, &candidate, None, None, json)
                .map(|(code, text)| { println!("{text}"); code })
        }
        Command::Layout {
            file,
            name,
            target,
            json,
        } => Program::load(&file, None, &target)
            .and_then(|p| p.layout(&name, json))
            .map(show),
        Command::Allocation {
            file,
            func,
            offset,
            json,
        } => Program::load(&file, None, "native")
            .and_then(|p| p.allocations(func.as_deref(), offset, json))
            .map(show),
        Command::Why {
            binary,
            source,
            target,
            json,
        } => commands::cmd_why(&binary, source.as_deref(), target.as_deref(), json),
        Command::Map(args) => args.run(),
        Command::BehaviorDiff(args) => args.run(),
        Command::Ci(args) => args.run(),
        Command::Explain(args) => args.run(),
        Command::Fix(args) => args.run(),
        Command::Context(args) => args.run(),
        Command::Guide(args) => args.run(),
        Command::Package(args) => args.run(),
        Command::Mcp => mcp::cmd_mcp(),
        Command::UpgradeDiff(args) => args.run(),
        Command::Usage(usage) => {
            println!("{usage}");
            Ok(0)
        }
        Command::Help => {
            print!("{HELP_TEXT}");
            Ok(0)
        }
        Command::Version => {
            println!("slime {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Command::Yank { name, version, registry } => {
            slime_pkg::yank_registry_version(registry.as_ref(), &name, &version).map(|()| {
                println!("yanked {name}@{version}");
                0
            })
        }
        Command::Restore { name } => {
            slime_pkg::restore_registry_package(std::path::Path::new("."), &name).map(|path| {
                println!("{}", path.display());
                0
            })
        }
        Command::Vendor { source, client } => {
            slime_pkg::vendor_package(source.as_ref(), client.as_ref()).map(|path| {
                println!("{}", path.display());
                0
            })
        }
        Command::New { name, template } => commands::cmd_new(&name, template),
        Command::Check { watch: true, file, locked, offline, json, stdin } => {
            test_watch::check(&file, locked, offline, json, stdin)
        }
        Command::Check {
            watch: false,
            stdin: _,
            file,
            locked,
            offline,
            json,
        } => commands::cmd_check(&file, locked, offline, json),
        Command::Fmt { file, check, json } => commands::cmd_fmt(&file, check, json),
        Command::Run {
            record_clock,
            record_mode,
            record_policy,
            record_out,
            io_cfg,
            file,
            func,
            args,
            backend,
            jit_verify,
            save_run,
            no_record,
            json,
        } => commands::cmd_run(
            record_clock,
            record_mode.as_deref(),
            record_policy.as_deref(),
            record_out.as_deref(),
            &io_cfg,
            &file,
            func.as_deref(),
            &args,
            backend,
            jit_verify,
            save_run.as_deref(),
            no_record,
            json,
        ),
        Command::Test {
            sims,
            file,
            filter,
            max_steps,
            jobs,
            backend,
            jit_verify,
            gpu_oracle,
            fuzz_cases,
            seed,
            locked,
            offline,
            save_run,
            no_record,
            plan,
            watch,
            json,
        } => commands::cmd_test(
            sims,
            &file,
            &filter,
            max_steps,
            jobs,
            backend,
            jit_verify,
            gpu_oracle,
            fuzz_cases,
            seed,
            locked,
            offline,
            save_run.as_deref(),
            no_record,
            plan,
            watch,
            json,
        ),
        Command::Build {
            file,
            target,
            lib,
            window,
            release,
            record,
            fault_inject,
            opt,
            codegen_units,
            target_cpu,
            target_triple,
            simd128,
            host_allocator,
            debug,
            no_strip,
            locked,
            offline,
            emit_iface,
            reuse,
            out,
            emit_llvm,
            emit_shaders,
            emit_glsl_es,
            spirv_y_up,
            spirv_combined_samplers,
            emit_compute,
            bundle_html,
            budget_bytes,
            gzip_budget_bytes,
            budget_kb,
            gzip_budget_kb,
            json,
        } => commands::cmd_build(commands::BuildRequest {
            file: &file,
            target,
            lib,
            window,
            release,
            record,
            fault_inject,
            opt,
            codegen_units,
            target_cpu,
            target_triple: target_triple.as_deref(),
            simd128,
            host_allocator,
            debug,
            no_strip,
            locked,
            offline,
            emit_iface,
            reuse,
            out: out.as_deref(),
            emit_llvm,
            emit_shaders,
            emit_glsl_es,
            spirv_y_up,
            spirv_combined_samplers,
            emit_compute,
            bundle_html,
            budget_bytes,
            gzip_budget_bytes,
            budget_kb,
            gzip_budget_kb,
            json,
        }),
        Command::AssetSize { path, raw_limit, gzip_limit, json } =>
            commands::cmd_asset_size(&path, raw_limit, gzip_limit, json),
        Command::Size {
            binary,
            ledger,
            diff,
            budget_bytes,
            gzip_budget_bytes,
            budget_kb,
            gzip_budget_kb,
            json,
        } => commands::cmd_size(
            &binary,
            ledger,
            diff.as_deref(),
            budget_bytes,
            gzip_budget_bytes,
            budget_kb,
            gzip_budget_kb,
            json,
        ),
        Command::InspectDraw { file, json } => commands::cmd_inspect_draw(&file, json),
        Command::Query {
            file,
            query,
            offset,
            json,
        } => commands::cmd_query(&file, &query, offset, json),
        Command::Dev {
            file,
            func,
            once,
            max_reloads,
            allow_reset,
            json,
        } => commands::cmd_dev(&file, func.as_deref(), once, max_reloads, allow_reset, json),
        Command::Replay {
            file,
            tape,
            tick,
            init_fn,
            step_fn,
            params_fn,
            json,
        } => replay::cmd_replay(replay::ReplayRequest {
            file: &file,
            tape: &tape,
            tick,
            init_fn: init_fn.as_deref(),
            step_fn: step_fn.as_deref(),
            params_fn: params_fn.as_deref(),
            json,
        }),
        Command::Branch {
            orig,
            candidate,
            tape,
            after_tick,
            init_fn,
            step_fn,
            params_fn,
            candidate_params_fn,
            observe,
            json,
        } => replay::cmd_branch_or_compare(
            replay::BranchRequest {
                orig: &orig,
                candidate: &candidate,
                tape: &tape,
                after_tick,
                init_fn: init_fn.as_deref(),
                step_fn: step_fn.as_deref(),
                params_fn: params_fn.as_deref(),
                candidate_params_fn: candidate_params_fn.as_deref(),
                observe: observe.as_deref(),
                json,
            },
            "branch",
        ),
        Command::Compare {
            orig,
            candidate,
            tape,
            after_tick,
            init_fn,
            step_fn,
            params_fn,
            candidate_params_fn,
            observe,
            json,
        } => replay::cmd_branch_or_compare(
            replay::BranchRequest {
                orig: &orig,
                candidate: &candidate,
                tape: &tape,
                after_tick,
                init_fn: init_fn.as_deref(),
                step_fn: step_fn.as_deref(),
                params_fn: params_fn.as_deref(),
                candidate_params_fn: candidate_params_fn.as_deref(),
                observe: observe.as_deref(),
                json,
            },
            "compare",
        ),
        Command::KeepReplay {
            token,
            file,
            name,
            out,
        } => prop_test::cmd_keep_replay(&token, file.as_deref(), name.as_deref(), out.as_deref()),
        Command::Keep {
            orig,
            candidate,
            tape,
            after_tick,
            out,
            init_fn,
            step_fn,
            params_fn,
            candidate_params_fn,
            observe,
        } => replay::cmd_keep(replay::KeepRequest {
            orig: &orig,
            candidate: &candidate,
            tape: &tape,
            after_tick,
            out: &out,
            init_fn: init_fn.as_deref(),
            step_fn: step_fn.as_deref(),
            params_fn: params_fn.as_deref(),
            candidate_params_fn: candidate_params_fn.as_deref(),
            observe: observe.as_deref(),
        }),
        Command::Lsp => commands::cmd_lsp(),
        Command::GpuCost { target, json } => v05_cli::cmd_gpu_cost(&target, json),
        Command::Bind {
            header,
            out_dir,
            name,
            lib,
            json,
        } => v05_cli::cmd_bind(&header, &out_dir, name.as_deref(), lib.as_deref(), json),
        Command::Audit { target, json } => v05_cli::cmd_audit(target.as_deref(), json),
        Command::Add {
            source,
            client_path,
            rev,
            registry,
            pubkey,
            caps,
            allow_trusted,
            json,
        } => v05_cli::cmd_add(
            &source,
            &client_path,
            rev.as_deref(),
            registry.as_deref(),
            pubkey.as_deref(),
            &caps,
            allow_trusted,
            json,
        ),
        Command::AddC {
            lib_name,
            client_path,
            pkg_name,
            json,
        } => v05_cli::cmd_add_c(&lib_name, &client_path, pkg_name.as_deref(), json),
        Command::Publish {
            pkg_path,
            dry_run,
            baseline,
            json,
        } => v05_cli::cmd_publish(&pkg_path, dry_run, baseline.as_deref(), json),
        Command::Open { path, json } if path.ends_with(".slimecase") => portable_case::inspect(&path, json),
        Command::Open { path, json } => v05_cli::cmd_open(&path, json),
        Command::QuerySlimerun {
            path,
            kind,
            at,
            target,
            json,
        } => v05_cli::cmd_query_slimerun(
            &path,
            &kind,
            at.as_deref(),
            target.as_deref(),
            json,
        ),
        Command::Dap { path } => v05_cli::cmd_dap(path.as_deref()),
        Command::Rewind {
            path,
            request,
            at,
            step_back,
            json,
        } => v05_cli::request::rewind_render(&path, request.as_deref(), at.as_deref(), step_back, json).map(|(code, text)| {
            println!("{text}");
            code
        }),
        Command::Prove {
            path, source, original, expect, emit_test, continue_sim, sims, json,
        } => {
            if v05_cli::request::is_slimerun02_file(&path) {
                match source.as_deref() {
                    None => {
                        let msg = "missing `--candidate <pkg>` for SLMRUN02 proof";
                        if json {
                            println!(
                                r#"{{"schema_version":3,"command":"prove","verdict":"inconclusive","error_code":"E_INCONCLUSIVE_MISSING_INPUT","exit_code":4,"detail":"{msg}","sim_runs_passed":0}}"#
                            );
                        } else {
                            eprintln!("error: {msg}");
                        }
                        Ok(4)
                    }
                    Some(candidate) => v05_cli::request::prove_v007_render(
                        &path,
                        candidate,
                        expect.as_deref(),
                        emit_test.as_deref(),
                        json,
                    )
                    .map(|(code, text)| {
                        println!("{text}");
                        code
                    }),
                }
            } else {
                let input = v05_cli::ReplayInput {
                    path: &path,
                    source: source.as_deref(),
                    original: original.as_deref(),
                    expect: expect.as_deref(),
                };
                v05_cli::prove_render(input, sims.max(usize::from(continue_sim)), json).map(|(code, text)| {
                    println!("{text}");
                    code
                })
            }
        }
        Command::KeepSlimerun {
            sims,
            path, name, source, original, expect, out, json,
        } => {
            let input = v05_cli::ReplayInput {
                path: &path,
                source: Some(&source),
                original: original.as_deref(),
                expect: Some(&expect),
            };
            v05_cli::cmd_keep_slimerun(input, sims, &name, out.as_deref(), json)
        }
    }
    };

    match res {
        Ok(code) => std::process::exit(code),
        Err(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(1);
        }
    }
}
