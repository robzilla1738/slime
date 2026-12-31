# R19 repaired-base qualification

The [Candidate 6 failure ledger](candidate-6-failures.md) tracks 84 distinct
failed workspace tests, additional job failures and proposed corrections
through Candidate 9. Qualification remains open.

## Historical scope

R19 starts from integration `da4e2773b6bac205cdc8b8e07aa64e386aaa518c`.
This page records the controls and the historical failure ledger before the
candidate is merged. The exact accepted merge SHA, three full CI run IDs, the
Linux sustained/fault/installer run ID, and the per-run result artifacts belong
in [PR 48](https://github.com/robzilla1738/slime/pull/48), because adding those
IDs here would change the candidate under test. Every job's `tested_commit`
must equal that one merge SHA; no pre-merge probe counts as a qualification run.

## Failure controls and repair

The initial Windows workflow tested only four COFF cases. The first R19 test
commit `6e00415e` failed on that workflow. The full Windows job now runs locked
strict workspace Clippy, locked workspace tests, wasm32 checks, separate
`slime-wasm` tests and the prior COFF test. `SLIME_ENFORCE_TIMING=0` applies
only to functional workspace tests; strict timing remains in the separate
performance workflow. The promotion gate requires the full-suite labels on
Linux, both Mac architectures and Windows, successful exactly once in each
result file. The independent Windows gate review planted five missing-step
controls and a low-count control in
`tools/tests/r19_review_windows_gate.test.mjs`.

Windows checkout CRLF changed both the line-based workflow test and the
package hashes in `slime.lock`. The `.gitattributes` rules preserve LF for
Slime sources, standard-library files, manifests and locks. Intentional
mixed-ending JSONL fixtures keep their bytes. The workflow test normalizes
its own input line endings. Windows-only Rust cfg warnings and test paths
were repaired without skipping tests.

The R13 repository attack exposed a separate nondeterministic MIR order after
D01 introduced implicit `std.map` helpers. `HashSet` iteration picked a
different helper `FuncId` between fresh lowers. `5bcb9bf3` uses ordered sets
for the helper collection and all dependent signatures. The independent
fresh-vs-fresh regression in `crates/slime-db/tests/r19_review_helper_order.rs`
passed. The 54-file/54-edit attack and full 1,169-file/1,000-edit initial
corpus passed on the repaired branch, including `21_kv_store`.

A Mac full-suite diagnostic on `bb127579` exposed one R19-authored fixture
mistake: a Rust `#[cfg(unix)]` line had been inserted into a raw Slime program
in `ticket23_c_interop.rs`. `83b218e2` removes that line while retaining the
Rust-side Windows cfg guards. The focused C interop suite then passed 5/5,
including the expected E0405 negative case. The same loaded run exposed a
Chrome test that accepted the `CHROME_OK:` script literal even when the
rendered result was `PENDING`, `CHROME_FAIL` or `CHROME_ERR`. `12a732c4`
gives Chrome a private profile and checks the rendered `<pre id="out">` while
retaining its exit-status assertion. An independent DOM mutation established
the old false pass; the changed test compiled locally. The final full-suite
run, rather than that diagnostic, determines its candidate verdict.

```sh
node --test tools/tests/r19*.test.mjs
node --test tools/tests/*.test.mjs
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
SLIME_ENFORCE_TIMING=0 R13_ATTACK_FILES=54 R13_ATTACK_EDITS=54 cargo test --locked --offline -p slime-db --test r13_repo_attack -- --nocapture
SLIME_ENFORCE_TIMING=0 R13_ATTACK_FILES=1169 R13_ATTACK_EDITS=1000 cargo test --locked --offline -p slime-db --test r13_repo_attack -- --nocapture
cargo test --locked --offline -p slime-db --test r19_review_helper_order
cargo test --locked --offline -p slime-cli --test ticket23_c_interop -- --nocapture
cargo test --locked --offline -p slime-cli --test cartridges_e2e --no-run
actionlint -shellcheck= .github/workflows/ci.yml
```

## Original 0.0.10 failures

The original [Mac audit](../../0.0.10/README.md) names 21 failures and the
[Linux audit](../../0.0.10/linux-workspace.md) names 24. Their intersection
contains 20, so there are 25 distinct historical IDs. The R01 timing-disabled
local Mac replay included an additional Git author-guard fixture failure and
omitted the timing-sensitive ownership case; that local result is not a 26th
historical repair case. The table tracks all 25. The final verdict for each
must come from each of the nine full-suite jobs on the accepted SHA.

| Original failing test | Cause and repair commit/order | Final nine-run verdict |
| --- | --- | --- |
| `all_std_modules_parse_format_roundtrip_and_type_check` | Std imports, R06 `7c7ab125` | See PR 48 artifacts |
| `contextual_hints_are_consistent` | Alias/hint fixtures, R14 `d0969b30`, `3ac8b28a` | See PR 48 artifacts |
| `every_builtin_example_runs_on_every_claimed_target` | Invalid Net.wait example, R14 `b8d2006c` | See PR 48 artifacts |
| `execute_all_bundled_tests` | Std imports, R06 `7c7ab125` | See PR 48 artifacts |
| `fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent` | Undefined fixture variable, R14 `76e9a2be` | See PR 48 artifacts |
| `full_lsp_session_over_stdio_framing_on_golden_examples` | Incremental editor state, R13 `0c2c873e` | See PR 48 artifacts |
| `http_client_framing_redirects_and_3backend_parity` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `http_client_get_post_limits_grants_and_tls_verification` | Std HTTP import and IPv6 host prerequisite, R06 `7c7ab125` | See PR 48 artifacts |
| `https_tls_eof_large_body_downgrade_and_3backend_parity` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `moved_declaration_relowers_generated_table_callback` | Incremental lowering, R13 `0c2c873e` | See PR 48 artifacts |
| `semantic_queries_on_golden_particle_arena_and_landing_flight` | Incremental lowering, R13 `0c2c873e` | See PR 48 artifacts |
| `slime_forall_http_fuzz_and_1m_native_parse_never_crash_or_hang` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `slow_response_reader_does_not_head_of_line_block` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `specialization_costs_follow_reuse_reachability_and_linked_bodies` | Stale locked package hashes, R15 `0891f559`, `0c26526e` | See PR 48 artifacts |
| `t06_repo_400loc_parity_and_native_lookup_benchmark` | Ownership/reborrow path, R04 `c65cc094` | See PR 48 artifacts |
| `t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes` | Invalid LLVM intrinsic expectation, R14 `d0969b30` | See PR 48 artifacts |
| `ticket21_main_result_http_error_shape_and_minimal_binary` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation` | Std HTTP import, R06 `7c7ab125` | See PR 48 artifacts |
| `unused_print_emits_zero_helpers_or_imports` | Trap reporting counted as print, R14 `d0969b30` | See PR 48 artifacts |
| `v05_std_modules_check_clean_and_pass_tests_zero_alloc` | Std imports, R06 `7c7ab125` | See PR 48 artifacts |
| `ownership_check_scales_near_linearly_4x_size_within_5x_time` | Ownership scaling, R04 `c65cc094`, R18 `12132d7a` | See PR 48 artifacts |
| `explain_codegen_web_matches_size_why_and_wasm_objdump_1_to_1` | Old host `llvm-objdump` 18 crash; LLVM 23 CI toolchain | See PR 48 artifacts |
| `linked_dynamic_symbols_survive_stripping_without_duplicate_charges` | Old host `ld.lld` launch failure; LLVM 23 CI toolchain | See PR 48 artifacts |
| `one_gib_store_cold_recovery_under_one_second` | Old shared disk full; isolated hosted runner | See PR 48 artifacts |
| `v02_asteroids_dual_target_release_and_rule_change` | SDL3 absent on old Linux host; R19 full-suite setup | See PR 48 artifacts |

The old Linux report also counted 12 failing *test programs* out of 257 but
did not publish their individual names. That aggregate cannot be substituted
for the 24 named Rust tests. R02's reconstructed corpus and the full R19
workspace runs are separate evidence. The original 1,167 ownership corpus
and 16 everyday programs remain an external R02 inventory check; the current
R13 attack does not assert that those originals were supplied.

## Pre-merge diagnostic status

These probes are **not** the nine-run qualification. PR CI on `af4b3565`
reached 236 Windows workspace passes and 19 failures, then a channel liveness
test ran without completion for more than 20 minutes. The run was cancelled
after its partial log was preserved. The failures exposed C11 atomics hidden
from Windows compilation, Unix `-fPIC` passed to MSVC, path serialization and
repository source-guard assumptions, and missing native Windows SDL support.
Those repairs (`398380ae`, `75b9cb26`, `bb127579`, `ad3440e3`, `34258c58`,
`145e71b1`, and the earlier Win32 C layer commits) are in this R19 branch. A
cancelled probe cannot qualify or excuse a case.

### Windows repair probes

Windows was exercised with hosted `windows-latest` jobs on a temporary probe
branch (`v0.1.0/r19-windows-probe`) whose two workflow files are not part of
this candidate. Each shard ran `cargo test --locked --no-fail-fast` with
`SLIME_ENFORCE_TIMING=0`; the target toolchain was MSVC 14.52.37025, LLVM
23.1.3, Node 24, Python 3.12, SQLite 3.55.0, OpenSSL from
`C:\Program Files\OpenSSL`, SDL3 3.4.22 and NSIS. The initial full probe on
`fa90e3f5` reported 205 failing tests; each failure was repaired in its own
commit and re-run in later probes. The last full run before the final checks,
`8eb9c5d5`, passed lower, llvm/cranelift/vm, runtime, data, frontend and rest,
and exposed only the ticket20 hit race and the ticket21 HTTPS timeout hang in
cli. A minimal Winsock probe showed that `WSASocketA(..., flags=0)` sockets
ignore `SO_RCVTIMEO` (recv blocked 3000 ms) while `socket()`/overlapped sockets
time out (219 ms); `5841296c` creates Windows sockets with
`WSA_FLAG_OVERLAPPED`. The targeted hosted run
[52641036814](https://github.com/robzilla1738/slime/actions/runs/52641036814)
on `0712072d` then passed ticket20 6/6 (18.24 s) and ticket21 5/5 (52.17 s).
The final full probe on probe head `3326eb03` (same source tree as `5841296c`)
is run [52642273242](https://github.com/robzilla1738/slime/actions/runs/52642273242);
all seven shards succeeded (head `3326eb03`; 00:03:55Z to 00:23:31Z): 323 test binaries, 1,527 passed, 0 failed, 10 explicitly ignored opt-in/benchmark/network tests (unchanged baseline list). Raw job logs were kept outside Git under `target/probe-final/` (combined SHA-256 `82a673011800fb4e98a1f6f0f91fa2b597068609ec78649b3386572867f81663`).

Local Mac verification on `5841296c` (`BGM-D9NM7V4QQX`, Darwin 27.3.0 arm64,
macOS 27.3.1, rustc/cargo 1.100.1, Homebrew clang 23.1.8, Node v26.15.1,
Python 3.15.3, git 2.56.1):

```sh
git rev-parse HEAD
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-lower --test print_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --offline -p slime-cli --test ticket20_net_security --test ticket21_http
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --offline --workspace --all-targets -- -D warnings
node --test tools/tests/r19*.test.mjs
gh run view 52642273242 --repo robzilla1738/slime --json headSha,conclusion,jobs
gh run view 52641036814 --repo robzilla1738/slime --json headSha,conclusion,jobs
```

Observed locally: `print_parity` 4/4 passed (5.97 s); ticket20 6/6 (5.34 s)
and ticket21 5/5 (8.18 s); strict Clippy finished with no warnings;
`r19*.test.mjs` 10/10 passed. On Windows the same ticket20/ticket21 binaries
passed in 18.24 s and 52.17 s. The local R19 changes cost one C socket flag,
one accepted-stream blocking line, one trap-source map argument, and the
failure ledger below; no test expectation was lowered. The only Windows test not compiled is the Unix-only ELF linker case recorded in the ledger and below; the 10 ignored tests are the existing opt-in/benchmark/network ignores.
Windows MSVC clang has no linkable/runnable ASan+UBSan runtime in this image,
so the sanitizer-instrumented harnesses run the same non-sanitizer assertions
uninstrumented on Windows only (documented in `8efc9f0b`/`82f8725d`); Linux
and macOS still run them instrumented.

### Windows failure ledger

Every Windows test or job failure observed in any pre-merge probe or qualification attempt is recorded below with
its cause and fixing commit. Intermediate probes are diagnostic; the final
full probe above is the pre-merge control. The `dllimport` attempt
`ecea37c6` was a regression on static CRT and was reverted by `95f332db`;
the subsequent trap-report fix uses trap source maps instead of debug info so
the size check remains a real trap-reporting growth check.

| Test | Cause | Fixing commit |
| --- | --- | --- |
| `active_file_tcp_and_database_operations_run_with_real_grants` | DB RPC helper used text-mode stdio framing on Windows | 44d3bb01 |
| `all_eight_row_survival_masks` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `all_list_loop_and_match_spellings_work_across_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `all_slot_counts_handle_pipeline_refill_fan_in_and_deadlock_graphs` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `alternatives_conditional_bindings_and_vector_splats` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `app_adapter_single_owner_native_and_wasm32_distinct_inputs` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `array_of_alternating_enum_payloads_drops_exactly_twice` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `asan_ubsan_native_memory_safety_run` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `assignment_as_match_arm_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `binary_budgets_apply_to_build_size_diff_and_ledger` | MSVC C library build passed unsupported -fPIC | 398380ae |
| `binary_stdio_preserves_all_bytes_across_short_reads_and_eof` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `bounded_tasks_for_loop_parity_peak_cap_and_rejects_unbounded` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `box_get_and_duplicate_from_still_rejected` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `box_recursive_tree_with_drop_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `build_release_links_recorder_only_with_record_flag` | Windows --record link omitted /include recorder flags | f0b7e68d |
| `c11_and_cpp17_generated_header_compiles_and_runs_strictly` | MSVC static CRT exceeded binary size budget; use dynamic CRT in harness | 82f8725d |
| `c_header_name_error_is_located_before_artifacts` | MSVC C ABI compile passed unsupported -fPIC | 398380ae |
| `c_slice_headers_and_narrow_storage_match_the_linked_library` | Windows C ABI slice out-address needed one-field pointer adapter | 59e9f61f |
| `call_inside_interpolated_string_after_comment_or_blank_lines_works_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `call_result_replaces_a_live_sibling_after_argument_evaluation` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `captured_sort_moves_each_equal_key_payload_once_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `chan_v007_wait_progress_and_non_scalar_payloads` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `changing_indices_preserve_siblings_and_retain_all_possible_owners` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `checked_byte_and_unsigned_widening` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `checked_conversions_preserve_values_and_traps` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `checked_integer_boundaries` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `checked_words_and_traps_on_all_backends` | Windows O3 longjmp across generated frames lacked unwind tables | 8ed00466 |
| `ci::tests::compiler_repository_policy_follows_consumers_and_producers` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `ci::tests::shadow_projection_requires_explicit_endpoints_and_local_paths` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `cli_build_native_web_bundle_libs_and_size` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `cli_new_check_fmt_run_and_test` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `cli_real_examples_apps_test_and_native_float_regressions` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `conditional_call_cleans_up_its_result_only_after_return` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `const_generic_enum_and_owned_array_drops_zero_leaks` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `contract_examples_positive_negative_and_wasm_diagnostics` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `copy_directly_indexed_split` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `cost_queries_agree_with_the_open_editor_buffer` | file:// URI not percent-encoded for Windows path in LSP JSON | 75b9cb26 |
| `deadlock_report_names_every_parked_task` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `decodes_20_real_world_json_replies_across_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `default_deny_and_single_host_grant_parity_across_all_three_backends` | Windows accepted test streams inherited nonblocking mode | 3e4a5e14 |
| `desktop-package (Windows GNU cross-compile)` | win32-compat headers staged for MinGW conflicted with MinGW CRT declarations | a4d6b31e |
| `string_owner_moves` | Concurrent tests reused pid+SystemTime temp path on a Windows clock tick; diagnostics came from vector_and_map source | 3cfccffd |
| `diagnostics_for_utf8_mut_addr_plus_length_and_alias_are_accurate` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_arithmetic_and_traps_vm_native_wasm` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `differential_fibonacci_and_size_under_15kb` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_fmin_fmax_no_libm_wasm32_and_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_fuzz_columns_ops_four_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_fuzzer_1000_valid_programs_vm_vs_native` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `differential_mat4_frem_shifts_and_float_cast_traps` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `differential_nested_enums_unit_and_payload_vm_native_wasm` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_pipelines` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_soa_particle_physics_and_table_traps` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `differential_structs_enums_loops_and_vec_compute_kernel` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_table_try_insert_no_alloc_and_reuse` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `differential_with_saturating_multiply` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `direct_mir_traps_and_multifile_spans_match_across_four_backends` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `drain_drops_three_strings_and_both_buffers_on_early_and_normal_exit` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `dropping_table_with_owned_nested_tables_releases_every_allocation` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `dsp_cartridge_builds_and_verifies_web_worklet_and_clap` | Audio test host dropped Windows path separators | 75b9cb26 |
| `dsp_ring_const_generics_five_backends_and_specialization_accounting` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `e2e_differential_math_result_loops_and_traps_vm_native_wasm` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `edition_04_package_partial_writes_and_retries_preserve_response_bytes` | Windows Win32 compat header referenced undefined ERROR_NOT_A_DIRECTORY/_S_IFLNK under MSVC | 9365c40a |
| `embed_preserves_every_byte_on_vm_verified_jit_and_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `empty_buffer_agrees_with_codegen_and_grows_on_first_write` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `enum_sroa_internal_returns_preserve_public_abi` | Windows raw aggregate return ABI in C harness | 82f8725d |
| `errors_point_at_original_dependency_file_and_module_declaration` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `every_builtin_example_runs_on_every_claimed_target` | Windows C runtime tasks source lacked C11 atomics declarations | 34258c58 |
| `everyday_ops_pass_on_vm_jit_and_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `exact_candidate_and_untracked_inputs_are_both_considered` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `exact_powers_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `exit_gate_shrink_and_keep_replay_for_stream_parser_priority_queue_and_order_policy` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `explain_codegen_native_matches_real_ir_traps_allocs_and_objdump` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `export_aliases_native_and_wasm32` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `extrema_preserve_signed_zero_and_select_the_number` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `failed_outer_sibling_unwinds_a_nested_join` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `failed_sibling_cancels_indefinite_parked_work` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `failed_uncle_cancels_a_parent_waiting_to_admit_a_sender` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `fallible_methods_return_none_instead_of_trapping` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `fast_math_links_and_runs_all_math_functions` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `fast_trig_helper_contract_links_and_matches_exact_bits` | Win64 PE has no COFF symbol table; Linux glibc sqrt requires libm | 8efc9f0b, 54a1f44f |
| `file_network_and_database_errors_match_on_vm_jit_and_native` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `five_backend_parity_copy_ops_projections_retain_and_conversions` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `five_backend_parity_oob_traps_and_option_bounds` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `five_backend_parity_retain_edge_lengths_and_patterns` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `five_backend_vector_lanes_survive_growth_removal_and_reuse` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `fix3a_non_copy_vec_field_index_borrow_mutate_and_asan` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `fix3b_text_keyed_maps_and_sets_five_backends_and_asan` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `fix4_first_class_closure_variables_five_backends_and_diagnostics` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `fixed_clock_extended_factories_mut_views_swaps_loans_and_carriers` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `format_string_json_literals_layout_specs_and_strict_checks` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `formatting_values_borrows_without_erasing_on_vm_jit_and_native` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `four_backend_differential_traps_match_byte_for_byte` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `four_backend_parity_all_returned_view_forms` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `fuzzes_1m_random_and_malformed_json_inputs_without_crash` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `generic_channel_sender_values_keep_the_concrete_task_payload` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `generic_struct_turbofish_static_ctor_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `generic_trait_methods_match_across_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `glob_shadowing_mod_fn_namespace_and_ambiguous_import_diagnostics` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `guide::tests::skill_md_stays_strictly_under_6000_tokens_and_sections_lookup` | CRLF checkout changed embedded skill bytes and token count | bb127579 |
| `higher_order_aliases_preserve_mutation_and_transfer` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `higher_order_aliases_thread_lexical_fixed_clock_values` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `higher_order_function_aliases_specialize_at_the_call` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `http_client_framing_redirects_and_3backend_parity` | Net/TLS RPC helper lacked Win32 header include and TLS socket stayed nonblocking | 59e9f61f |
| `http_client_get_post_limits_grants_and_tls_verification` | Windows TLS timeout classification, HTTP test server partial/nonblocking reads, and non-overlapped sockets ignoring SO_RCVTIMEO | 44d3bb01, 59e9f61f, 27bb30fd, acfa23b1, 5841296c |
| `http_encode_validation_and_no_body_status_3backend_parity` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `https_tls_eof_large_body_downgrade_and_3backend_parity` | Net/TLS RPC helper lacked Win32 header include and TLS socket stayed nonblocking | 59e9f61f |
| `inline_mod_app_adapter_checks_and_builds_window` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `integer_literal_extrema_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `integer_negation_traps_even_in_an_unused_lane` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `interpolation_contract_and_fix_idempotence` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `ipv6_loopback_roundtrip_across_all_three_backends` | Nonblocking connect WSAEWOULDBLOCK was not mapped to EINPROGRESS | 44d3bb01 |
| `large_aggregate_copy_uses_mem_intrinsic_on_native_and_wasm` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `late_inference_preserves_wide_numbers_across_backends` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `legacy_brace_warnings_follow_constant_bindings_in_each_module` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `linked_builtin_methods_work_without_privileging_the_importer` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `linked_dynamic_symbols_survive_stripping_without_duplicate_charges` | ELF dynamic-symbol test needs host `ld.lld`, which the Windows LLVM install omits; test is Unix-only (`#[cfg(unix)]`) | 0c4dbb44 |
| `list_literal_into_vec_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `listener_survives_garbage_slowloris_endless_stream_and_flood` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `llvm_ir_purity_no_table_overhead_and_vectorizable_retain_mut` | Windows LLVM distribution omits opt.exe; use clang -O3 pipeline | 8efc9f0b |
| `llvm_native_and_freestanding_wasm` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `local_backed_vec_row_str_view_works_and_unsafe_uses_fail` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `loop_item_borrow_starts_with_the_loop` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `loop_slice_versioning_preserves_trap_codes_and_early_return` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `main_result_ok_and_err_parity_across_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `match_arms_coerce_view_string_and_str` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `match_enum_inside_borrowed_option_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `matrix_native_instrumented` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `merge3_db_deadline_epoch_parity_vm_jit_native` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `merge3_empty_and_cpu_binary_hygiene` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `merge3_native_db_wal_sigkill_durability` | Windows backslash path rejected by db_path_granted canonicalization | 615e5bbb |
| `merge3_net_accept_deadline_parity_vm_jit_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `merge3_standalone_native_tcp_server_fragmented_http_and_hygiene` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `method_and_trait_impl_named_main_remain_allowed` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `minus_layouts_run_or_report_actionable_errors` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `missing_edition_keeps_04_compatibility_and_warns_in_check_run_and_build` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `mixed_compaction_crosses_block_boundaries` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `mixed_editions_follow_the_declaring_package_including_nested_modules` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `mixed_escaped_interpolation_exact_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `mixed_map_set_transactions_match_dense_rows_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `moving_an_active_enum_payload_clears_only_that_slot` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `moving_one_element_keeps_the_other_owned_until_exit` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `moving_one_field_keeps_the_other_owned_until_exit` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `moving_the_indexed_record_owner_before_clear` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `multiline_leading_binary_operators_and_stmt_boundary` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `mutable_array_callbacks_preserve_the_backing_storage` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `named_comparator_sorts_instead_of_silently_skipping_the_call` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `named_text_containers` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `narrow_operators_respect_declared_width` | Windows O3 longjmp across generated frames lacked unwind tables | 8ed00466 |
| `native_and_wasm_export_word_abi` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `native_and_wasm_lend_contiguous_rows_and_utf8_bytes` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `native_nested_buffer_destructors_have_all_row_helpers` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `native_release_serde_comptime_json_1m_roundtrips` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `native_run_keeps_the_selected_private_entry_alongside_tests` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `natural_integer_sort_respects_binding_direction_and_side_effects` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `nearest_division_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `nested_bounded_scopes_make_progress_with_nested_spawns` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `nested_groups_progress_while_a_slot_is_released` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `nested_json_roundtrips_with_independent_number_validation` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `net_wait_all_variants_three_backend_parity` | Windows fiber socket waits needed threadpool wait | f0b7e68d |
| `net_wait_contract_example_checks_and_runs_on_all_claimed_targets` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `net_wait_live_loopback_runs_with_grant_and_denies_without` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `notes_and_dispatch_pass_check_test_and_native_window_modes` | Windows argv decoded as ANSI instead of UTF-8 | f0b7e68d |
| `notes_close_confirmation_cancel_and_discard_keep_or_close_document` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `numeric_carriers_and_checked_conversions` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `observer_borrows_nested_table_and_owner_drops_once` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `one_running_permit_is_released_by_parked_children` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `one_worker_net_wait_parks_for_channel_sibling` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `open_call_order_defects_and_controls` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `optimized_native_and_wasm_release_each_live_buffer_once` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `ordered_removal_preserves_owned_rows_across_compaction_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `outlined_slow_loop_preserves_struct_and_array_projection_writes` | Windows raw aggregate argument ABI in C harness | 82f8725d |
| `owned_columns_raii_drop_asan_ubsan_zero_leaks` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `owned_row_loans_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `ownership_diagnostics_keep_the_original_borrow_location` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `package_diagnostics_preserve_source_types_and_operator_errors` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `packages_real_slime_binary_end_to_end` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `partial_writes_and_retries_preserve_response_bytes` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `print_and_println_match_across_all_five_backends` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `print_directly_indexed_line` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `private_clock_returns_follow_used_fields_and_keep_host_signatures` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `private_clock_returns_preserve_selection_and_call_site_scope` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `private_price_fault_runs_the_downstream_host` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `process_current_dir_works_across_backends_and_requires_capability` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `projected_reassignment_keeps_live_siblings_across_backends` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `r09_dual_bounds_admit_all_children_on_every_task_backend` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `r11_adjacent_notation_boundaries_and_twelve_digit_ties` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_contract_output_matches_on_all_printing_backends` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_first_float_in_a_branch` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_fmt_into_writes_the_callers_array` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_nonfinite_layout_does_not_pad_with_digits` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_owned_strings_use_shortest_unless_precision_is_explicit` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `r11_seeded_patterns_match_independent_formatter_on_every_backend` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `r11_user_functions_cannot_shadow_the_formatter` | Node ESM invoked with Windows drive path instead of file:// URL | 8efc9f0b |
| `radix_and_forwarded_mutation` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `range_iteration_stops_at_the_maximum` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `range_patterns_and_guards_choose_the_first_matching_arm` | Windows O3 longjmp across generated frames lacked unwind tables | 8ed00466 |
| `rebuilding_from_the_same_aggregate_reads_fields_before_cleanup` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `recursive_vec_node_and_enum_ast_five_backends_and_asan_zero_leaks` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `refill_two_and_three_slots_with_deadline_and_without` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `reinitializing_a_field_retains_its_new_owner` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `rejected_prefix_boundaries` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `release_profiles_preserve_entrypoints_and_checks` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `release_wasm_bytes_identical_with_forall_and_verify_tests` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `replacing_a_live_field_drops_its_old_value_first` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `returning_a_field_releases_the_sibling_before_the_callers_result` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `reverse_drain_clips_before_walking_the_range_and_keeps_two_buffers` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `rounding_quarter_steps_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `run_json_separates_stdout_and_result_across_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `running_does_not_override_live_bound_or_consume_its_high_bit` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `runtime_clock_callbacks_cross_aggregate_arguments` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `runtime_clock_callbacks_follow_aggregate_projections` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `runtime_clock_callbacks_use_the_delta_at_each_call` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `runtime_comparator_uses_the_selected_order` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `runtime_selected_callbacks_keep_their_value_and_argument_order` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `runtime_selected_higher_order_helpers_preserve_selection_and_arguments` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `runtime_trap_reports_reason_and_line_on_vm_jit_and_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `rust_and_swift_cartridges_own_handles_tagged_enums_and_result_error_boxes` | Windows COFF consumer lacked UCRT _write symbol | 44d3bb01 |
| `scalar_math_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `scoped_mutable_local_captures_five_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `scoped_sort_preserves_byte_stride_and_distinguishes_equivalent_keys` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `serde_runtime_keeps_literal_braces_independent_of_client_edition` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `server_surface_http_db_process_tasks_concurrent_sigterm_and_hygiene` | Windows test required gzip on PATH; portable flate2 gzip measurement | 615e5bbb |
| `server_surface_ops_vm_jit_native_parity` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `server_surface_opt_in_record_emits_slmrun02_and_default_has_zero_recorder_symbols` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `server_surface_stdin_readline_poll_ready_zero_and_fault_inject_flag` | Windows nonblocking connect mapping and PE symbol probe | 44d3bb01, f0b7e68d |
| `server_surface_tls_and_ws_echo` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `shadow_projection_compares_named_commits_and_excludes_worktree` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `signed_float_range_patterns` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slice_context_coerces_each_selected_array_before_joining` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slice_dom_deduplicates_only_dominated_uses_and_invalidates_mut_headers` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slice_len_and_bounds_checked_index_emit_and_table_type_only_emit` | Windows C harness argv trap re-entry for slice bounds | 82f8725d |
| `slice_validation_untaken_branch_and_trap_priority_contract` | dllimport _write regression crashed static-CRT native trap tests | 95f332db |
| `slime_fix_handles_for_mut_partial_verb_and_safe_diagnostics` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slime_forall_http_fuzz_and_1m_native_parse_never_crash_or_hang` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slime_importer_app_has_real_main_and_non_empty_native_binary` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slime_new_templates_use_edition_05_without_deprecated_kind_or_warnings` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `slow_response_reader_does_not_head_of_line_block` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `smallest_binary_size_stays_within_limit` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::full_buffer_reborrows_keep_the_original_storage` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::mixed_source_programs` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::rebinding_a_view_releases_only_the_previous_loan` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::rebinding_shared_slices_preserves_offsets_and_owners` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::sibling_writes_preserve_borrowed_fields` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `source_campaign::slice_assignment_coerces_before_joining_different_lengths` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `spawn_format_string_capture_and_views` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `spawn_net_listen_and_chan_three_backend_parity` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `spawn_println_output_preserved_three_backend_parity` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `spawn_two_task_net_chan_roundtrip_jit_and_native` | Windows fiber socket waits needed threadpool wait | f0b7e68d |
| `stable_sort_contents_match_independent_rust_reference` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `stale_lockfile_warns_in_check_logs_in_build_and_clarifies_path_e0221` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `standalone_file_defaults_to_edition_05_across_vm_jit_native_and_browser_engine` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `standalone_slime_binary_builds_and_runs_trusted_links_outside_repo` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `std_builtin_methods_work_on_vm_jit_and_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `stepped_drain_returns_range_order_and_releases_all_owners` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `storage_dead_releases_only_remaining_fields` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `struct_with_string_and_vec_shared_across_three_files_and_two_packages` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `supply_chain_net_and_trusted_escalations_are_blocked_and_flagged` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `t06_four_backend_parity_and_asan_ubsan` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t06_repo_400loc_parity_and_native_lookup_benchmark` | Windows C timing harness used POSIX clock_gettime | 8efc9f0b |
| `t07_four_backend_parity_and_asan_ubsan` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t07_json_http_four_backend_parity_and_bench` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t08_four_backend_parity_alloc_counts_and_stdout` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t09_four_backend_parity_and_1m_wire_json_roundtrips` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t10_flagship_programs_4_backend_parity` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t10_four_backend_parity_asan_o3_and_wasm32` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_bound_spawns_join_before_buffer_reuse` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_conc_and_par_for_4_backend_parity` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_generic_channel_forwarding_keeps_the_concrete_payload` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_indexed_parallel_ranges_distinguish_offset_from_value` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_multicapture_views_slice_parfor_and_self_assign` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_parallel_column_views_preserve_projection_and_declaration_order` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12_parallel_unit_bodies_execute_on_all_backends` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12b_chan_no_ghost_send_waiters_zero_pool_destroy_and_lock_with_unit` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t12b_four_backend_concurrency_and_bit_exact_par_for_reduce` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t13_live_sdl3_abi_fixture_linear_and_dlopen` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `t14_c11_native_slimerun_decodes_in_rust_without_secret_leaks` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `t14_default_release_links_zero_record_or_checkpoint_symbols` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `t14_record_enabled_links_and_writes_clean_slimerun_and_checkpoint` | Record runtime link omitted ws2_32 on Windows | c5725e51 |
| `t14_secret_redaction_and_explicit_expose` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `t18_fast_math_emits_fast_flags_only_when_annotated_and_tags_slimerun` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `t18_math_is_bit_exact_across_all_four_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `t18_scalar_asin_acos_parity_and_fast_math` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `table_tbaa_cold_weights_internal_native_linkage_and_debug_coexist` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `take_and_test_as_contextual_names_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `target_abi_widths_and_str_typed_array_trap_interop` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `target_cpu_simd128_defaults_and_wasm_path_determinism` | MSVC object compile passed unsupported -fPIC | 398380ae |
| `ticket02_slice_abi_native64_vs_wasm32_and_nested_struct` | Windows by-value aggregate needed MSVC ABI in C harness | 8bab3e59 |
| `ticket21_main_result_http_error_shape_and_minimal_binary` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `tls_client_rejects_self_signed_wrong_host_and_expired_certs` | Windows TLS client sockets stayed nonblocking after handshake | 59e9f61f |
| `tracks_old_and_new_paths_even_when_content_is_identical` | Windows checkout path spelling rejected as dependency outside repository | 75b9cb26 |
| `trap_free_minimal_native_binary_emits_no_trap_reporting_symbols` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `trap_reporting_is_distinct_from_unused_print_and_keeps_readable_traps` | Windows trap-report _write wrapper/IR assertion and debug-info size skew; dllimport regression reverted | 44d3bb01, 58d03c88, f2f94f72, 95f332db |
| `true_deadlock_is_reported_instead_of_hanging` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `trusted_links_preload_and_native_link_and_missing_lib_fails_loudly` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `try_operator_with_user_written_from_impl_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `ts_and_mjs_wrapper_runs_end_to_end_against_real_wasm_in_node` | Windows interop/pkg/replay test portability: path separators, POSIX tools, node file URLs, C11 flags | 0c4dbb44 |
| `twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation` | Per-fiber Sleep(1) polling starved 1000 waiters; threadpool wait | f0b7e68d |
| `two_owned_fields_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `unified_cartridge_demo_builds_and_runs_all_host_targets` | Windows COFF consumer lacked UCRT _write symbol | 44d3bb01 |
| `user_definitions_cannot_replace_builtin_sort_helpers` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `v02_asteroids_dual_target_release_and_rule_change` | Windows slime-cli harness portability: file:// URLs, EXE_SUFFIX, POSIX tools, path escaping | d1539b65 |
| `v02_multipackage_order_policy_four_clients_and_locked_offline` | Node ESM dynamic import passed Windows path instead of file URL | 27bb30fd |
| `valid_sort_and_disjoint_variants_match_reference_on_all_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `valid_stored_view_runs_on_all_engines` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `vec3_length_alias_matches_expected_lengths_on_vm_jit_native` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `vec_retain_mut_owned_fields_matches_across_all_5_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `vector_lengths_and_non_vector_length_diagnostics` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `vector_values_across_backends` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `verifier_225_regression_tests` | MSVC clang lacks ASan/UBSan runtime; guarded instrumentation retains assertions; MSVC -lm mapping | 8efc9f0b, 82f8725d |
| `wrapped_cluster_and_leading_hole_preserve_copy_row_writeback` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |
| `wrapping_chains_preserve_loop_values_and_checked_overflow` | Windows shim/stdio and Win32 compat declarations missing for native builds | 9365c40a |

Windows test omission: `linked_dynamic_symbols_survive_stripping_without_duplicate_charges`
is `#[cfg(unix)]` in `crates/slime-interop/tests/elf_functions.rs` and is not compiled on
Windows because linking the ELF shared object requires host `ld.lld`, which the Windows
LLVM install does not provide. Linux and macOS run it. This omission and the 10 existing
opt-in/benchmark/network ignores are the complete Windows test exclusions.

Independent reviewer `cedar` returned `815d4929` because `OsFs::sync` changed to open
read+write on every platform (regressing Unix read-only files) and the evidence did not
record the Unix-only ELF test. `71280ba1` keeps `File::open` on Unix and read+write only on
Windows, adds `crates/slime-io/tests/r19_sync_readonly_regression.rs`, and this page now
records the omission. Reviewer's independent probe
`crates/slime-io/tests/r19_cedar_readonly_sync.rs` passes locally (1/1, 0.01 s), as does
the new regression test (1/1, 0.02 s). A focused local rerun on `71280ba1` also passed:
`print_parity` 4/4 (3.53 s), ticket20/ticket21 passed (ticket21 5/5, 10.22 s), strict
Clippy clean, and `r19*.test.mjs` 10/10. Targeted Windows run
[52647518406](https://github.com/robzilla1738/slime/actions/runs/52647518406) on `7bcb07a3`
(merge of `71280ba1`) passed the new sync regression test 1/1 (0.03 s).

Qualification attempt run [52648169536](https://github.com/robzilla1738/slime/actions/runs/52648169536)
on accepted merge `279ba0ae` failed its `desktop-package` job (`162926568916`): the
`x86_64-pc-windows-gnu` notes/dispatch cross-build staged `runtime/win32-compat/slime_win32.h`
for MinGW, whose CRT declarations conflicted (`pid_t`, `mode_t`, `clock_gettime`, `nanosleep`).
`a4d6b31e` limits the compat include and staging to MSVC targets (`_MSC_VER`), so MinGW uses
its own headers. Locally with Homebrew MinGW GCC 16.2.0, `runtime/slime-rt-desktop/*.c`,
`slime_cap_process.c`, `slime_cap_clock.c`, `slime_tasks.c` compile; `target/debug/slime build`
produces valid PE executables for `apps/notes` and `apps/dispatch/desktop/linux` on
`x86_64-pc-windows-gnu`; and `ticket24_cross_compile::cross_compile_all_available_targets`
passes. R19 was reopened for this fix; the failed qualification attempt does not count.

Qualification attempt run [52652183471](https://github.com/robzilla1738/slime/actions/runs/52652183471)
on merge `4cc90f0b` passed desktop-package and Windows clean-machine install but failed Linux and
Windows workspace tests: (a) Linux `fast_trig_helper_contract_links_and_matches_exact_bits`
failed with `ld.lld: undefined symbol: sqrt` because the C math objects keep an external sqrt
under `-fno-builtin` and glibc keeps sqrt in libm; `54a1f44f` adds `-lm` on non-Windows only.
(b) Windows `string_owner_moves` failed with diagnostics at byte 303/line 10 col 13 instead of
byte 220/line 8 col 13; that span exactly matches the `Vec<R>` source from concurrent
`vector_and_map_owner_moves`, proving the two tests shared a pid+`SystemTime` nonce path on a
repeated Windows clock tick; `3cfccffd` adds a process-local atomic counter, leaving all
assertions unchanged. R19 was reopened again for these two fixes.

Qualification attempt run [52648169628](https://github.com/robzilla1738/slime/actions/runs/52648169628)
(Linux performance comparison) still missed the inherited R18 frozen caps: dispatch.check_ms
15.34 -> 24.48 ms (+59.6% > 2%), shop.check_ms 21.01 -> 37.335 ms (+77.7% > 2%),
dispatch.release_build_ms +13.0%, shop.release_build_ms +13.0%; the 15% working guard also
flagged candidate dispatch.release_build_ms (+15.6%/+19.3%), shop.release_build_ms
(+16.5%/+16.8%) and shop.cache_bytes 98280 -> 114232 (+16.2%). The owner decision remains open. The follow-up performance run
[52652183451](https://github.com/robzilla1738/slime/actions/runs/52652183451) on `4cc90f0b`
still missed the frozen 2% check caps: dispatch.check_ms 15.34 -> 16.525 ms (+7.7%) and
shop.check_ms 21.01 -> 24.9 ms (+18.5%); the 15% working guard passed on that run.

Qualification attempt run [52660383344](https://github.com/robzilla1738/slime/actions/runs/52660383344)
on accepted merge `277f87ad` passed Windows MSVC, desktop packaging and the Windows
clean-machine install, cross-targets and the CI self-checks, but Linux failed in
`tools/dist/package_toolchain.sh --verify-preview`: `bench/v03/w7/public-pin.json` still
pinned the pre-`80fb946e` importer source (actual source lines 2707 vs pinned 2699)
after that accepted order gave `apps/slime_importer/src/main.slime` its missing main.
The preview step exited before `node tools/build_showcase.mjs` wrote
`target/showcase/sizes.json`, so step 17 failed on the missing file as well. `831bd575`
recomputes the public pin from the current sources; only the importer main's hashes and
line count changed. The later macOS jobs from this invalid attempt were cancelled once
Linux failed.

Qualification attempt run [52661661357](https://github.com/robzilla1738/slime/actions/runs/52661661357)
on `277f87ad` failed `qualify-linux.yml` twice: (a) `bench/v008/ci/test_audit.py`
expected the old four-job workflow digest and provider inventory; `b0c0d283` pins the
current reviewed `ci.yml` digest
`0db855475d4f69d881931ccd4254986db6615e73ac069ad8b43137098d23c267` and lists the five
reviewed non-shadow v0.1.0 jobs (`cross-targets`, `desktop-package`,
`windows-installer-verify`, `ci-self-check`, `promotion`) in `NON_SHADOW_JOBS`; the
digest still binds every workflow byte and any other job id is rejected.
(b) `record_matrix.py` failed with `service=w5 arm=c4-p2-record unclosed HTTP
connection`: recording events could remain staged in the old worker thread's TLS
buffer when a fiber yielded and resumed on another worker, so a `ResponseSent` event
(monotonic_ns 47546157137571) was appended after `HandleClose` events for the same
connection (monotonic_ns 47546159162343) and the archive closed with
`incomplete_reason: ambiguous_response_framing` and `dropped_events: 1`. `d442c898`
flushed the recording TLS buffer in `st_fiber_yield`, but reviewer cedar returned the
candidate because `slime_task_wait_fd`, `slime_task_wait_fds` and
`st_fiber_trampoline` still switched from a fiber to its worker with raw
`st_fiber_swap`/`SwitchToFiber` without flushing, and the flush macro was disabled on
Windows recording builds. `44d86dee` flushes before every fiber-to-worker swap
(including the Windows trampoline) and enables the flush on Windows; the macro
remains a no-op in non-recording builds. Reviewer cedar's independent static test
`tools/tests/r19_cedar_fiber_recording_flush.test.mjs` failed on the returned
candidate on those three bypassing swaps and passes on `44d86dee`. In the Linux
preflight container on `44d86dee`, a clean release build and five-pair
`record_perf.py` ladder runs for both W5 and Shop produced 20 record archives each
across clients 1/4/16/32, all complete with zero dropped events or bytes and no
incomplete reason; both runs exit only on the legacy statistical budget line
because the release gate uses 30 pairs.

```sh
python3 -B bench/v008/ci/test_audit.py
node bench/v03/w7/test_public.mjs
# Reviewer test copied into tools/tests for the check:
node --test tools/tests/cedar_fiber_check.tmp.test.mjs
# Linux preflight container, 44d86dee:
cargo build --release --locked --offline -p slime-cli --bin slime
target/release/slime build apps/order_service/slime_native/src/main.slime --backend native --release -o target/fix2/w5-default
target/release/slime build apps/order_service/slime_native/src/main.slime --backend native --release --record-runtime -o target/fix2/w5-record
target/release/slime build apps/slime_shop/server/main.slime --backend native --release -o target/fix2/shop-default
target/release/slime build apps/slime_shop/server/main.slime --backend native --release --record-runtime -o target/fix2/shop-record
python3 -B bench/v008/cases/record_perf.py --service w5 --client c --default target/fix2/w5-default/main --record target/fix2/w5-record/main --out target/fix2/w5 --pairs 5
python3 -B bench/v008/cases/record_perf.py --service shop --client c --default target/fix2/shop-default/main --record target/fix2/shop-record/main --out target/fix2/shop --pairs 5
```

Observed: `test_audit.py` 8/8 OK; `test_public.mjs` 3/3 passed; the reviewer
static test passed; the Linux five-pair runs completed every arm and audited all 20
W5 and 20 Shop record archives as complete with zero drops.

Remaining pre-merge facts and risks:

- R19 is not accepted until the normal merge commit gets three full `ci.yml`
  runs (Linux, Mac ARM64, Mac Intel, Windows) and the same-SHA
  `qualify-linux.yml` sustained/fault/installer run. Probe runs do not count.
- The inherited R18 frozen check-latency misses remain open for the owner:
  the strict pre-merge probe on `bb127579` measured Dispatch 22.22 ms vs
  15.34 ms cap and Shop 34.27 ms vs 21.01 ms cap; the earlier recorded values
  were 16.67 vs 15.6468 ms and 25.205 vs 21.4302 ms. Any repeat on the
  accepted SHA must be reported with its exact run ID; this cannot be called
  all repair checks green while those caps remain missed.
- External owner/hardware checks still recorded by `swarm.py status` include
  the R19 Mac hardware run item, R18 missed caps, E01/E08 physical GPU matrix,
  R02 original ownership/everyday corpus, and R12 keyboard/second-language
  input. No publication or tag is implied.

## Same-commit qualification

The integration push starts the first full `ci.yml` run on the accepted merge
SHA. Then manually dispatch the workflow twice, sequentially, without moving
the integration ref. Each run includes Linux, Mac ARM64, Mac Intel and Windows,
so the three runs give three runs on each system. The `ci_result` promotion
artifact names every required job and step, counts tests, records skips and
checks the checkout SHA. Also run `qualify-linux.yml` with its candidate input
set to the same SHA for sustained work, fault sweeps and installer proof.
Keep each run's raw artifacts and separately list any red check or named skip.

```sh
git rev-parse v0.1.0/integration
# The merge push starts run 1. Wait for it to finish before each dispatch.
gh workflow run ci.yml --repo robzilla1738/slime --ref v0.1.0/integration
gh workflow run ci.yml --repo robzilla1738/slime --ref v0.1.0/integration
gh workflow run qualify-linux.yml --repo robzilla1738/slime --ref v0.1.0/integration -f candidate="$(git rev-parse v0.1.0/integration)"
gh run view RUN_ID --repo robzilla1738/slime --json headSha,conclusion,jobs
gh run download RUN_ID --repo robzilla1738/slime --dir target/r19-artifacts/RUN_ID
```

The inherited R18 strict performance job has a same-host paired pass and
10/10 ownership samples, but its frozen Dispatch and Shop check latency caps
remain open. R19 must report any repeat of those frozen misses by exact
measurement and run ID; a provisional swarm acceptance leaves the owner
decision open. It cannot be described as all repair checks green.
