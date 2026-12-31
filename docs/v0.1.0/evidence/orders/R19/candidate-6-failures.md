# R19 failure ledger for Candidate 6 and follow-up checks

Integration remains at [6788a5b2](https://github.com/robzilla1738/slime/commit/6788a5b27a52cc5809d277e7c8baacfcb5461771). The [Candidate 6 run](https://github.com/robzilla1738/slime/actions/runs/52966968345) reported 146 failed Rust test executions under 84 distinct names across the five workspace logs below. Each row groups the same test across hosts. The Linux run timed out. A missing result cannot establish a pass.

The listed commits identify proposed corrections on [Candidate 9](https://github.com/robzilla1738/slime/commit/1e5fb730cfd88acf96289f1d13180010ce933bad). Some are prerequisites or test-environment changes. Timed failures require an unchanged workload, an unchanged limit and confirmation on the affected host. **Every row remains open for qualification** until the complete repeated platform runs pass on one accepted revision.

| Candidate | Checks |
| --- | --- |
| 6 | The [primary Linux qualification](https://github.com/robzilla1738/slime/actions/runs/52966967053) passed. Control shard 6 received a different CPU. Allocation in `c381f27e` verifies the CPU before sampling. The [performance job](https://github.com/robzilla1738/slime/actions/runs/52966968203) failed the frozen comparison. |
| 7 | [Verification](https://github.com/robzilla1738/slime/actions/runs/52983421106) failed kit size and conformance. The key-sort change in `20a124b6` made eight prior refusals succeed. The table at `0036e234` now requires successful execution of all eight cells. |
| 8 | [Performance](https://github.com/robzilla1738/slime/actions/runs/52987505981) passed the paired comparison. The frozen Shop check took 23.775 ms against 21.01 ms. The parser change in `62852fc7` targets that cost. |
| 9 | [Plan check](https://github.com/robzilla1738/slime/actions/runs/52990782401) passed. See [full CI](https://github.com/robzilla1738/slime/actions/runs/52990782436) and [performance](https://github.com/robzilla1738/slime/actions/runs/52990782268) for the verification results. |

## Additional checks outside the workspace test rows

- The [Linux SDK job](https://github.com/robzilla1738/slime/actions/runs/52988203107/job/164063888305) measured a complete SDK of 9,591,872 bytes at `de05bb6e`, below 10,000,000. The separate standard toolchain measured 16,012,198 bytes, exceeding 15 MiB by 283,558. The overall job failed.
- The Candidate 6 Mac qualification script read an unbound empty array under Bash 3.2. The corrected argument expansion at `930e2486` preserves full-mode arguments.
- On physical Apple M5 Max hardware, all five Metal tests passed at `1e5fb730`. This does not establish a pass on either virtual Mac.
- The Intel Dispatch preview hit a Metal device assertion after the ABI checks. `79bd339e` moves the point map to AppKit. The entire showcase job still requires a pass.
- The Linux timer probe returned too early on an interrupted wait. `5471b9a9` keeps the absolute deadline. The independent test at `3f66ca70` reproduces the old failure. Separate DNS observations at `72533398` prevent the timed-out worker from changing the second measurement.
- Asymmetric fiber completion retained too many stacks across worker caches. `50513a3f` reuses idle capacity. The ownership test at `290bc762` exercises a falling cache limit.
- On `7e9a20e1`, the full editor replay reached edit 93,430. Removing the end of a call before a test declaration produced a different diagnostic range in a clean check. The regression at `ecbcc0bf` failed at both the syntax and database layers. The first fix at `7c30a462` passed 46 checks. Independent review reproduced CR-only comment and V05 interpolation failures. A second probe found a lost declaration after a CR-only comment. The parser now checks the actual token stream. All 50 focused checks passed at `c78e2f3a`, **outside Candidate 9**.

## Failed workspace tests

ARM and Intel refer to macOS. The two Intel shards are separate logs. The table records the first reported source location for a failure. Locations refer to the original code.

| Test | Source | Hosts | Finding and outstanding check | Candidate commits |
| --- | --- | --- | --- | --- |
| `a22_two_hour_durable_soak_20000_receipts_above_1000x` | `w05_world_sim.rs:647` | Intel 2 | Rebuilding recovery maps and repeating store transitions cost more than the simulation budget. | `22811f16` `a874a70f` |
| `acyclic_dag_10x1mib_traps_oom_not_sigsegv_at_o0` | `c03_limits_parity.rs:352` | Windows | Large native frames reached the Windows stack probe before the language guard. | `1a3f669f` |
| `adv_clap_worklet_standalone_adversarial_suite` | `x07_review_audio_adversarial.rs:578` | Windows | The host assumed a POSIX loader on Windows. | `d8016b2d` |
| `adv_go_handle_return_and_keyword_compile` | `p07_review_ecosystems_adversarial.rs:372` | ARM, Intel 2 | Go was missing from the host toolchain. | `d1943e3e` |
| `adv_swift_envelopes_and_alignment_validation` | `p07_review_ecosystems_adversarial.rs:143` | Windows | The Windows runner lacked Swift and the generated thread identity check used a POSIX API. | `8c3b227d` `9309f579` |
| `all_repository_targets_and_controls_finish_within_10_seconds` | `c05_verification_suite.rs:16` | ARM, Intel 2, Linux, Windows | The solver was missing on some hosts. The verification suite also exceeded its 10-second limit under load. | `d1943e3e` `f5624f46` |
| `all_slot_counts_handle_pipeline_refill_fan_in_and_deadlock_graphs` | `r09_task_graphs.rs:176` | Intel 1 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `attack_emitted_ghost_assertions_dump_and_check` | `c05_closure_rev_adversarial.rs:957` | Intel 1, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `attack_map_erase_index_mutations_and_honest_timeout` | `c05_closure_rev_adversarial.rs:574` | ARM, Intel 1, Linux, Windows | Solver provisioning addresses unavailable hosts. The map timeout on equipped hosts remains open. | `d1943e3e` |
| `attack_parser_http_content_length_mutations` | `c05_closure_rev_adversarial.rs:669` | Intel 1, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `blank_host_create_change_debug_test_and_standalone_package` | `y01_review_onboarding_adversarial.rs:288` | Windows | The Windows onboarding check expected the wrong package format. | `44e31d73` |
| `blind_dag_cumulative_stack_overflow_traps_oom_not_sigsegv` | `c03_review_llvm_adversarial.rs:426` | Windows | Large native frames reached the Windows stack probe before the language guard. | `1a3f669f` |
| `blind_failed_table_new_must_release_budget` | `c03_review_cranelift_adversarial.rs:431` | ARM, Intel 2 | A large virtual allocation could succeed. Inject a real failure after charging the budget and check rollback. | `da5ed492` |
| `blind_failed_table_new_releases_budget` | `c03_review_vm_adversarial.rs:118` | ARM, Intel 2 | A large virtual allocation could succeed. Inject a real failure after charging the budget and check rollback. | `da5ed492` |
| `blind_noncopy_heap_struct_arrays_native_asan` | `llvm_p0_review_struct_array_blind.rs:1338` | Windows | Native binary output was subject to Windows text translation. | `423cc9fd` |
| `blind_pure_struct_arrays_all_backends` | `llvm_p0_review_struct_array_blind.rs:1338` | Windows | Native binary output was subject to Windows text translation. | `423cc9fd` |
| `c01_check_contracts_enforces_slime_rt_c_inventory_and_budget` | `c01_proof_first.rs:137` | Windows | Checkout line endings changed the trusted inventory bytes. | `767fa43e` |
| `c01_review_c_primitives_wrappers_races_sanitizers_and_freestanding` | `c01_review_audit_trusted_adversarial.rs:542` | Windows | POSIX-only probes and missing sanitizer tools blocked Windows. Native sanitizer availability remains a separate requirement. | `2feb71f5` `49ea85cf` |
| `c01_wrappers_untested_exports_and_fuzz_pass_asan_ubsan` | `c01_trusted_fence.rs:589` | Windows | POSIX-only probes and missing sanitizer tools blocked Windows. Native sanitizer availability remains a separate requirement. | `2feb71f5` `49ea85cf` |
| `c_aggregate_registers_stack_and_indirect_returns` | `native_handles.rs:7` | Windows | The linker could not resolve the Windows stack probe for the by-value aggregate client. | `7e1ad6c3` |
| `chan_stat_waiters_rendezvous_multi_and_native_o3_no_hoist` | `s07_review_chan_stat_adversarial.rs:283` | ARM | The worker thread still held a TLS allocation at process exit. Verify pool shutdown under the leak checker. | `9d8b7ea6` |
| `clean_replicated_store_passes_n1_n3_n5_and_fault_sweep_above_1000x` | `w05_world_sim.rs:221` | Intel 2 | Rebuilding recovery maps and repeating store transitions cost more than the simulation budget. | `22811f16` `a874a70f` |
| `d03_40_chains_parity_zero_alloc_and_2pct_codegen` | `d03_iter_fusion_40.rs:427` | ARM | The Mach-O instruction counter lost a co-located function name. | `ca0c9400` |
| `detects_contract_traps_vacuous_preconditions_and_forall_oob` | `c05_verification_suite.rs:139` | Intel 2, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `every_builtin_example_runs_on_every_claimed_target` | `builtins_table_verify.rs:129` | ARM, Intel 1, Linux, Windows | Built-in examples required key sorting for fixed arrays and an explicit declassification verdict. | `20a124b6` `8b1ef61c` |
| `every_command_has_golden_help_and_output` | `cli_command_goldens.rs:219` | Windows | Implicit host declarations changed generated bindings. | `00b8d3f9` |
| `failed_sibling_cancels_deadline_waiter_without_waiting_for_deadline` | `r09_task_admission.rs:335` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `failed_sibling_cancels_indefinite_parked_work` | `r09_task_admission.rs:251` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `five_project_sizes_instant_start_and_steady_parity` | `b04_dev_engine.rs:600` | Intel 2 | JIT and cache timings ran under contention. Retest in isolation at the original limits. | `a26502de` |
| `g06_metal_fast_scan_and_radix_sort_exact` | `g06_metal_execution.rs:145` | ARM, Intel 1 | The hosted virtual Metal device lacks required features. Physical passes do not resolve this hosted gap. | Open |
| `g06_metal_faults_device_loss_recovery_oom_and_invalid_shader` | `g06_metal_execution.rs:145` | ARM, Intel 1 | The hosted virtual Metal device lacks required features. Physical passes do not resolve this hosted gap. | Open |
| `g06_metal_indirect_multiqueue_async_texture_and_render_quad` | `g06_metal_execution.rs:145` | ARM, Intel 1 | The hosted virtual Metal device lacks required features. Physical passes do not resolve this hosted gap. | Open |
| `g06_metal_probe_and_core_kernels_lane_exact` | `g06_metal_execution.rs:145` | ARM, Intel 1 | The hosted virtual Metal device lacks required features. Physical passes do not resolve this hosted gap. | Open |
| `generic_sharing_shrinks_by_over_30_percent_and_preserves_outputs_and_specialize` | `l04_lowering_parity.rs:196` | Windows | The native benchmark used an unavailable POSIX clock. | `41e5d379` |
| `gpu_oracle_mode_preserved_under_jit_and_reuse_flags` | `b04_review_cache_adversarial.rs:50` | ARM, Intel 2, Linux, Windows | Shader expectations conflated default lowering with native intrinsics and a rejected data race with an execution failure. | `21aa5bf9` |
| `half_rust_c_native_and_wasm32_bit_exact_parity` | `l07_raised_bar_math.rs:292` | Linux | The Linux driver omitted the system math library. | `21ab26b4` |
| `honest_status_for_unannotated_loop_bad_invariant_no_solver_and_missing_z3` | `c05_verification_suite.rs:161` | Intel 2, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `l07_exhaustive_i16_u16_unary_and_boundary_pairs_across_backends` | `l07_numerics_model.rs:638` | Windows | The Windows numeric drivers used incorrect scalar parameter and return types. | `4c5ac460` |
| `l07_float_literal_receivers_checked_neg_and_endianness` | `l07_numerics_model.rs:984` | Windows | The Windows numeric drivers used incorrect scalar parameter and return types. | `4c5ac460` |
| `l07_wrapping_and_saturating_types_exhaustive_8bit_and_wide_across_backends` | `l07_raised_bar.rs:326` | Windows | The Windows numeric drivers used incorrect scalar parameter and return types. | `4c5ac460` |
| `l11_c_runtime_adversarial_and_freestanding_clean` | `l11_review_rt_adversarial.rs:314` | Linux, Windows | The alignment trap leaked its input on Linux. Windows also required portable process probes. | `8a96e121` `2feb71f5` |
| `l11_executed_fault_injection_preserves_values_on_llvm_try_reserve` | `l11_alloc_and_zst.rs:566` | Windows | The Windows reserve-failure driver exited without diagnostics. Check the sanitizer DLL on PATH and confirm the exact exit and fault path. | `49ea85cf` |
| `llvm_slices_preserve_abi_fp_and_drop_contracts_across_opt_levels` | `b03_llvm_slices.rs:71` | ARM | ARM compaction and scatter introduced extra overflow assumptions. | `29a605ce` |
| `lock_fifo_reentrancy_and_abba_deadlock` | `s02_review_adversarial.rs:903` | ARM, Intel 1, Linux, Windows | The fixture could release a lock before both participants acquired their first lock. | `5d474c08` |
| `loop_slice_versioning_preserves_trap_codes_and_early_return` | `codegen_opt.rs:1053` | Windows | Five native callers disagreed with the Windows slice ABI. | `2c94e07d` |
| `multiversion_lanes_shade_safe_div_switch_and_guards_execute_bit_exact` | `main.rs:76` | Windows | The native SIMD driver selected the wrong host target or omitted the Linux math library. | `b21400df` `21ab26b4` |
| `nested_bounded_scopes_make_progress_with_nested_spawns` | `r09_task_admission.rs:373` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `nested_groups_progress_while_a_slot_is_released` | `r09_task_admission.rs:156` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `one_running_permit_is_released_by_parked_children` | `r09_task_admission.rs:412` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `oracle_matches_physical_metal3_fixtures_when_available` | `gpu_lang_oracle_e2e.rs:290` | Intel 1 | The Metal fixture read an empty render target. Stage pixels from a private texture. | `f9d67675` |
| `outlined_slow_loop_preserves_struct_and_array_projection_writes` | `codegen_opt.rs:1432` | Windows | Five native callers disagreed with the Windows slice ABI. | `2c94e07d` |
| `p07_direct_call_cost_parity_probe` | `p07_ecosystems_e2e.rs:198` | Windows | The direct-call driver needed matching static zlib headers, linkage and a Windows clock. | `d4543da5` `bee24fed` |
| `p07_i06_rich_types_live_all_hosts` | `p07_ecosystems_e2e.rs:198` | Windows | The host could not load the required exported DLL entry points. | `07b59bb2` `30fb238c` |
| `probe_real_installed_headers_status` | `p04_proof_first.rs:297` | Windows | The generator could not invoke the required Windows SDK tooling. | `d923c59f` |
| `r2_review_regressions_notebook_repl_arg0_and_orphan_grandchild` | `y08_scripting_e2e.rs:837` | Intel 2 | The measured child deadline included native compilation during concurrent test execution. | `f5624f46` |
| `refill_two_and_three_slots_with_deadline_and_without` | `r09_task_admission.rs:106` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `relower_matches_cold_across_body_sig_trivia_move_and_delete_edits` | `incremental.rs:76` | ARM, Intel 2, Linux, Windows | Variable-length trivia edits left untouched declarations at stale offsets. | `c4ab30af` |
| `repo_files_random_edits_match_clean_check` | `r13_repo_attack.rs:190` | Linux | Suggestions could bind to the wrong enclosing declaration and edits could relocate diagnostics in a different file. A later malformed edit remains open. | `02c53aeb` `7e9a20e1` |
| `review_exhaustive_fixed_vector_and_lanes_parity` | `v03_review_simd_adversarial.rs:112` | Linux, Windows | The native SIMD driver selected the wrong host target or omitted the Linux math library. | `b21400df` `21ab26b4` |
| `review_scalable_sve_rvv_feature_parity` | `v03_review_simd_adversarial.rs:607` | Windows | The installed Windows toolchain did not contain llc. | `49ea85cf` |
| `review_vec4_many_temporaries_must_not_collide_ssa_names` | `v03_review_simd_adversarial.rs:388` | Windows | The installed Windows toolchain did not contain llc. | `49ea85cf` |
| `ring_overflow_boundary_explains_64bit_address_space_limit` | `c05_closure_regressions.rs:303` | Intel 1, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `round2_regressions_parallel_auto_deadlines_cancel_drops_and_fair_select` | `s07_composition.rs:468` | ARM | The callback probe could complete before a second worker entered. | `d1275e96` |
| `round2_table_insert_columns_push_reserve_rollback_drop_and_snapshot_budget` | `c03_limits_parity.rs:644` | ARM, Intel 1 | A large virtual allocation could succeed. Inject a real failure after charging the budget and check rollback. | `da5ed492` |
| `running_does_not_override_live_bound_or_consume_its_high_bit` | `r09_task_admission.rs:470` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `s05_closure_rev_pool_smuggling_dns_and_streaming_e2e` | `s05_closure_rev_e2e.rs:1055` | ARM, Windows | Connection reuse raced a delayed loopback write. Windows also needed socket readiness for TLS. | `9a360db7` `903d218c` |
| `select_timeout_fires_and_far_timeout_wakes_promptly` | `s07_select.rs:322` | Intel 1 | Concurrent builds consumed the time available to the native deadline and wakeup tests. | `f5624f46` |
| `shader_log2_and_broadcast` | `apex_numeric.rs:47` | ARM, Intel 1, Linux, Windows | Shader expectations conflated default lowering with native intrinsics and a rejected data race with an execution failure. | `21aa5bf9` |
| `shader_math_reaches_all_backends_and_oracle` | `spirv.rs:236` | ARM, Intel 2, Linux, Windows | Shader expectations conflated default lowering with native intrinsics and a rejected data race with an execution failure. | `21aa5bf9` |
| `slice_validation_untaken_branch_and_trap_priority_contract` | `codegen_opt.rs:607` | Windows | Five native callers disagreed with the Windows slice ABI. | `2c94e07d` |
| `slime_explain_covers_all_compiler_codes_and_topics` | `map_explain_e2e.rs:38` | Windows | The diagnostic corpus exceeded the Windows argument length limit. | `c497cdbb` |
| `slime_shop_one_function_edit_runs_affected_tests_under_200ms` | `b04_test_cache.rs:213` | ARM, Intel 1, Linux, Windows | JIT and cache timings ran under contention. Retest in isolation at the original limits. | `a26502de` |
| `split_cents_proves_sum_preservation_and_catches_bug` | `c05_closure_regressions.rs:50` | ARM, Intel 1, Linux, Windows | The expected verification verdict was unavailable without the required solver. | `d1943e3e` |
| `streaming_parser_replaces_rust_module_cargo_only_zero_copy_with_rollback` | `p05_service_bridge_e2e.rs:77` | ARM, Intel 1 | The parallel runner did not preserve Cargo discovery and crate paths. | `ed5cc95b` |
| `synth_and_effect_build_and_match_across_three_hosts` | `x07_audio_hosts_e2e.rs:203` | ARM, Windows | Windows needed a native host loader. A Mac audio underrun remains open. | `d8016b2d` |
| `tasks_deadline_cancels_expired_and_finishes_promptly_before_far_deadline` | `s07_deadline_race.rs:353` | Intel 1 | Concurrent builds consumed the time available to the native deadline and wakeup tests. | `f5624f46` |
| `tests_b::slice_len_and_bounds_checked_index_emit_and_table_type_only_emit` | `tests_b.rs:349` | Windows | Five native callers disagreed with the Windows slice ABI. | `2c94e07d` |
| `tests_b::ticket02_slice_abi_native64_vs_wasm32_and_nested_struct` | `tests_b.rs:625` | Windows | Five native callers disagreed with the Windows slice ABI. | `2c94e07d` |
| `true_deadlock_is_reported_instead_of_hanging` | `r09_task_admission.rs:197` | Intel 2 | Native admission and cancellation probes exceeded deadlines or saw inconsistent permits under load. Check isolated execution and per-task native state. | `f5624f46` `0bc158d1` |
| `twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation` | `ticket21_http.rs:732` | ARM, Intel 2, Linux, Windows | The slow-client workload lost connections before reaching 1,000. Verify isolated execution and descriptor capacity on every host. | `f5624f46` |
| `unsigned_rebuilds_match_across_dirs_envs_and_clocks_without_leaks` | `p08_review_adversarial.rs:195` | Windows | Native COFF objects or archive members differed between clean builds. | `57b8a8f7` |
| `valid_stored_view_runs_on_all_engines` | `borrowed_storage.rs:206` | ARM, Intel 1, Linux, Windows | The standard clone specialization did not lower borrowed slice and string headers. | `6b65eba0` |
| `vendor_installs_only_declared_source_and_rejects_changed_releases` | `cli_e2e.rs:601` | ARM, Intel 1, Linux, Windows | The passive vendor fixture contained an undeclared install hook and needed to prove rejection separately. | `83fee887` |
| `wasm_reuse_matches_clean_and_rejects_tamper_and_symlink` | `b02_review_reuse_adversarial.rs:246` | Windows | The reuse planner misread escaped Windows linker paths. | `2937cf87` |

## Reproduce the inventory

The original workspace logs are public GitHub Actions job logs subject to retention. The inventory counts terminal Rust test lines. It excludes workflow setup failures, benchmark comparisons and the additional checks above.

```sh
mkdir -p target/r19-c6
for job in 163993350991 163993350902 163993350761 163993350940 163993350489
do
  gh api "repos/robzilla1738/slime/actions/jobs/$job/logs" --allow-escape-sequences > "target/r19-c6/$job.log"
done
python3 - <<'PY'
from pathlib import Path
import re
hits = {}
for job in [163993350991, 163993350902, 163993350761, 163993350940, 163993350489]:
    text = Path(f"target/r19-c6/{job}.log").read_text(errors="replace")
    assert "6788a5b27a52cc5809d277e7c8baacfcb5461771" in text
    for line in text.splitlines():
        line = re.sub(r"^\d{4}-\d\d-\d\dT\S+\s+", "", line)
        match = re.match(r"^test (\S+) \.\.\. FAILED", line)
        if match:
            hits.setdefault(match[1], []).append(job)
for name, jobs in sorted(hits.items()):
    print(name, *jobs)
assert len(hits) == 84 and sum(map(len, hits.values())) == 146
PY
```

From a checkout of the verification revision, use the locked toolchain and LLVM 23. The final two commands require the parser correction at `c78e2f3a` merged with Candidate 9.

```sh
git rev-parse HEAD
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B runtime/contracts/check_contracts.py
python3 -B tools/spec_facts.py --check
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo test --locked --offline -p slime-gpu --test g06_metal_execution -- --test-threads=1
cargo clippy --offline --locked --keep-going --workspace --all-targets -- -D warnings
cargo test --offline --locked --no-fail-fast -p slime-syntax --test c7_recovery_fences -p slime-db --test c7_recovery_tail --test c7_review_boundary_edits --test incremental --test db_suite -- --test-threads=1
cargo test --release --offline --locked -p slime-db --test r13_repo_attack -- --nocapture --test-threads=1
```
