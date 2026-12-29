# Known test failures on Linux

One run of the whole test suite on the starting code of v0.1.0, on December 29, 2026: 1,327 tests passed, 24 failed and 11 were ignored. The machine was a shared cloud Linux x86-64 box with 4 cores, so timing says nothing here.

Use it to tell an old failure from a new one. It excuses none of them. R02 owns the full failure list and replaces this page with exact counts.

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 cargo test --locked --workspace --no-fail-fast
```

| Test | What is known |
| --- | --- |
| `all_std_modules_parse_format_roundtrip_and_type_check` | R06. It passed with a trial repair of library imports |
| `contextual_hints_are_consistent` | Not explained yet. Fails the same way with library imports repaired |
| `every_builtin_example_runs_on_every_claimed_target` | Not explained yet. Fails the same way with library imports repaired |
| `execute_all_bundled_tests` | R06. It passed with a trial repair of library imports |
| `explain_codegen_web_matches_size_why_and_wasm_objdump_1_to_1` | This machine: llvm-objdump 18 crashed |
| `fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent` | Not explained yet. Fails the same way with library imports repaired |
| `full_lsp_session_over_stdio_framing_on_golden_examples` | Not explained yet. Fails the same way with library imports repaired |
| `http_client_framing_redirects_and_3backend_parity` | R06. It passed with a trial repair of library imports |
| `http_client_get_post_limits_grants_and_tls_verification` | R06, and after that this machine has no IPv6 |
| `https_tls_eof_large_body_downgrade_and_3backend_parity` | R06. It passed with a trial repair of library imports |
| `linked_dynamic_symbols_survive_stripping_without_duplicate_charges` | This machine: `ld.lld` could not start |
| `moved_declaration_relowers_generated_table_callback` | Not explained yet. Fails the same way with library imports repaired |
| `one_gib_store_cold_recovery_under_one_second` | This machine: the disk was full. Not a known defect |
| `semantic_queries_on_golden_particle_arena_and_landing_flight` | Not explained yet. Fails the same way with library imports repaired |
| `slime_forall_http_fuzz_and_1m_native_parse_never_crash_or_hang` | R06. It passed with a trial repair of library imports |
| `slow_response_reader_does_not_head_of_line_block` | R06. It passed with a trial repair of library imports |
| `specialization_costs_follow_reuse_reachability_and_linked_bodies` | Not explained yet. Fails the same way with library imports repaired |
| `t06_repo_400loc_parity_and_native_lookup_benchmark` | Not explained yet. Fails the same way with library imports repaired |
| `t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes` | Not explained yet. Fails the same way with library imports repaired |
| `ticket21_main_result_http_error_shape_and_minimal_binary` | Not explained yet. Fails the same way with library imports repaired |
| `twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation` | R06. It passed with a trial repair of library imports |
| `unused_print_emits_zero_helpers_or_imports` | Not explained yet. Fails the same way with library imports repaired |
| `v02_asteroids_dual_target_release_and_rule_change` | This machine: SDL3 was not installed |
| `v05_std_modules_check_clean_and_pass_tests_zero_alloc` | R06. It passed with a trial repair of library imports |

Strict Clippy with Rust 1.100 also stops here, with three lints in `slime-mir` and one in `slime-syntax`. R18 repairs them.
