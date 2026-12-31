# Candidate 7 failures by host

[Candidate 7](https://github.com/robzilla1738/slime/commit/505e61a07aa4ad8b0563323b126a8a2ae8771973) produced 40 failed test executions and two process aborts in the five workspace logs below. The table tracks every occurrence separately. An abort means the binary ended with an access violation before libtest could report a test verdict. Both incomplete jobs still require a full rerun.

| Job | Failed tests | Aborts | Scope |
| --- | --- | --- | --- |
| [Intel 1](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921246) | 7 | 0 | Completed with failures |
| [Intel 2](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047920988) | 6 | 0 | Timed out |
| [Linux](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921263) | 6 | 0 | Timed out |
| [Windows](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921363) | 11 | 2 | Completed with failures |
| [Apple Silicon](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921330) | 10 | 0 | Completed with failures |

The last column lists proposed changes present in [Candidate 13](https://github.com/robzilla1738/slime/commit/a076a1efc54cbc8beffeb595359ca6f4b95d16f1). A commit in the table establishes ancestry only. Check each actual outcome in [the new run](https://github.com/robzilla1738/slime/actions/runs/53007164314). The Windows C01 tests remain blocked on [ThreadSanitizer platform support](https://clang.llvm.org/docs/ThreadSanitizer.html#supported-platforms). The [Metal probe](https://github.com/robzilla1738/slime/pull/435) checks runtime support directly. Hosted execution still needs confirmation.

| Host | Kind | Test or aborted binary | Observed failure and repair under test | Proposed commits |
| --- | --- | --- | --- | --- |
| Intel 1 | test | `slime_shop_one_function_edit_runs_affected_tests_under_200ms` | Warm Shop run crossed 200 ms. Identity hashing and unused interface emission cost time. | `e33f8823` |
| Intel 1 | test | `all_slot_counts_handle_pipeline_refill_fan_in_and_deadlock_graphs` | One-slot native pipeline ran past its clock. Compile independent task and IR units concurrently. | `28249cdd` |
| Intel 1 | test | `attack_map_erase_index_mutations_and_honest_timeout` | Z3 timed out on the real erase proof before the mutation controls. | `76049aa6` `139ec842` |
| Intel 1 | test | `g06_metal_fast_scan_and_radix_sort_exact` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Intel 1 | test | `g06_metal_faults_device_loss_recovery_oom_and_invalid_shader` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Intel 1 | test | `g06_metal_indirect_multiqueue_async_texture_and_render_quad` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Intel 1 | test | `g06_metal_probe_and_core_kernels_lane_exact` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Intel 2 | test | `five_project_sizes_instant_start_and_steady_parity` | 95k first line took 294.81 ms against 100 ms. Image traversal reduced locally. Hosted budget unconfirmed. | `15731cfb` |
| Intel 2 | test | `failed_sibling_cancels_deadline_waiter_without_waiting_for_deadline` | Native cancellation took 4.758 s including compilation. Bound worker concurrency for compilation. | `28249cdd` |
| Intel 2 | test | `select_timeout_fires_and_far_timeout_wakes_promptly` | Compiling the same module three times contributed to 11.177 s versus 5 s. Preserve three isolated processes. | `401ae67d` |
| Intel 2 | test | `all_repository_targets_and_controls_finish_within_10_seconds` | The erase proof exhausted its solver or wall-clock limit. Share the proof deadline and separate timed suites. | `76049aa6` `139ec842` `1db1ac68` |
| Intel 2 | test | `s05_closure_rev_pool_smuggling_dns_and_streaming_e2e` | Delayed TLS write raced connection reuse. Require the write before the next checkout. | `9a360db7` |
| Intel 2 | test | `context_cli_answers_every_builtin_fast_and_under_300_tokens` | Context lookup took 176.7 ms against 150 ms. Run the timed suite outside the worker pool. | `cb7b6302` |
| Linux | test | `slime_shop_one_function_edit_runs_affected_tests_under_200ms` | Warm Shop run crossed 200 ms. Identity hashing and unused interface emission cost time. | `e33f8823` |
| Linux | test | `l11_c_runtime_adversarial_and_freestanding_clean` | The alignment trap leaked the realloc probe's input. | `8a96e121` |
| Linux | test | `review_exhaustive_fixed_vector_and_lanes_parity` | The native reference failed to link against libm. | `21ab26b4` |
| Linux | test | `half_rust_c_native_and_wasm32_bit_exact_parity` | The Linux parity executable lacked the math library at link time. | `21ab26b4` |
| Linux | test | `attack_map_erase_index_mutations_and_honest_timeout` | Z3 timed out on the real erase proof before the mutation controls. | `76049aa6` `139ec842` |
| Linux | test | `all_repository_targets_and_controls_finish_within_10_seconds` | The erase proof exhausted its solver or wall-clock limit. Share the proof deadline and separate timed suites. | `76049aa6` `139ec842` `1db1ac68` |
| Windows | test | `slime_shop_one_function_edit_runs_affected_tests_under_200ms` | Warm Shop run crossed 200 ms. Identity hashing and unused interface emission cost time. | `e33f8823` |
| Windows | test | `c01_review_c_primitives_wrappers_races_sanitizers_and_freestanding` | Clang rejected ThreadSanitizer for the Windows MSVC target during the release race build. | Open |
| Windows | test | `c01_wrappers_untested_exports_and_fuzz_pass_asan_ubsan` | ASan and UBSan completed before the unsupported Windows ThreadSanitizer compile. | Open |
| Windows | test | `c_aggregate_registers_stack_and_indirect_returns` | The client linker could not resolve the target's stack probe for by-value aggregates. | `7e1ad6c3` |
| Windows | test | `t07_native_dwarf_emits_composite_types` | Windows has a PE executable and PDB. The test looked for an unsuffixed DWARF executable. | `a7111d22` |
| Windows | abort | `c03_limits_parity` | Access violation in the large-frame suite. Check stack space before body entry and probe Windows pages. | `f51d0cdd` |
| Windows | abort | `c03_review_cranelift_adversarial` | Access violation during adversarial Cranelift testing. Check actual frame growth before entry. | `f51d0cdd` |
| Windows | test | `p07_emit_all_8_ecosystems_and_run_every_available_host` | The Kotlin compiler was installed as a Windows launcher. Starting a bare command failed. | `114e2564` |
| Windows | test | `native_recording_names_the_effective_host_target` | Implicit MSVC code generation did not stage the selected target's native headers. | `2f16844a` |
| Windows | test | `review_exhaustive_fixed_vector_and_lanes_parity` | Status 0xc00000ff during native traps. Add Win64 unwind metadata to SIMD frames. | `5cd5e56c` |
| Windows | test | `multiversion_lanes_shade_safe_div_switch_and_guards_execute_bit_exact` | Native multiversion process failed. Verify the executable against the host triple. | `b21400df` `5cd5e56c` |
| Windows | test | `attack_map_erase_index_mutations_and_honest_timeout` | Z3 timed out on the real erase proof before the mutation controls. | `76049aa6` `139ec842` |
| Windows | test | `all_repository_targets_and_controls_finish_within_10_seconds` | The erase proof exhausted its solver or wall-clock limit. Share the proof deadline and separate timed suites. | `76049aa6` `139ec842` `1db1ac68` |
| Apple Silicon | test | `five_project_sizes_instant_start_and_steady_parity` | Startup passed. Tiered steady execution took 3.44 ms versus 3.22 ms (1.071×, limit 1.05×). | Open |
| Apple Silicon | test | `slime_shop_one_function_edit_runs_affected_tests_under_200ms` | Warm Shop check took 449.51 ms. Reduce compiler identity and unused interface work. | `e33f8823` |
| Apple Silicon | test | `attack_map_erase_index_mutations_and_honest_timeout` | The erase proof exhausted its 9,000 ms solver budget. | `76049aa6` `139ec842` |
| Apple Silicon | test | `all_repository_targets_and_controls_finish_within_10_seconds` | The same proof timed out in the complete suite. | `76049aa6` `139ec842` `1db1ac68` |
| Apple Silicon | test | `llvm_slices_preserve_abi_fp_and_drop_contracts_across_opt_levels` | ARM retain_filter arithmetic added overflow assumptions (23 → 41). | `29a605ce` |
| Apple Silicon | test | `d03_40_chains_parity_zero_alloc_and_2pct_codegen` | Mach-O counting omitted the co-located c01_sum_chain symbol. | `ca0c9400` |
| Apple Silicon | test | `g06_metal_fast_scan_and_radix_sort_exact` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Apple Silicon | test | `g06_metal_faults_device_loss_recovery_oom_and_invalid_shader` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Apple Silicon | test | `g06_metal_indirect_multiqueue_async_texture_and_render_quad` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |
| Apple Silicon | test | `g06_metal_probe_and_core_kernels_lane_exact` | Apple Paravirtual lacked advertised subgroup support. #435 checks the driver directly. Real hosted execution still required. | `5ac13c14` |

## Other checks

Apple Silicon finished with 4,350 workspace passes, ten failures and 23 ignored cases. Its offline archive exceeded 10,000,000 bytes at 11,793,705. During the seven-app step the macOS editor descriptor test received a poll for `18u32` after a same-content replacement. The test requires an actual notification for the in-place write. This is distinct from the Intel linker count failure below. The separate ARM release performance step passed.

The [Intel build](https://github.com/robzilla1738/slime/actions/runs/52983421106/job/164047921306) recorded a linker planning invocation as another compilation. [Candidate 9](https://github.com/robzilla1738/slime/actions/runs/52990782436/job/164072578392) reproduced it. The corrected call matcher in `216b512f` passed all 22 checks locally with the extracted Candidate 11 Apple Silicon SDK. Intel replay remains required.

The [Candidate 10 Linux job](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968188) passed both the complete offline kit step and conformance, which failed on Candidate 7. Neither step closes the full Linux job. The cancelled Apple Silicon self-check is unresolved.

## Reproduce the reconciliation

Use a checkout containing this report and the Candidate 13 history, with GitHub Actions log access. The script compares the complete multiset of names per job and checks proposal ancestry. It fails if the logs are unavailable or the rows disagree.

```sh
git fetch origin v0.1.0/candidate/13-check
python3 -B - <<'PY'
from collections import Counter
from pathlib import Path
import subprocess
import re
def failures(text):
    for line in text.splitlines():
        failed = re.search(r'\btest (\S+) \.\.\. FAILED\s*$', line)
        crash = re.search(r"process didn't exit successfully: .*?[/\\]([^/\\]+)-[0-9a-f]{16}\.exe. \(exit code: 0xc0000005,", line)
        if failed:
            yield 'test', failed[1]
        elif crash:
            yield 'abort', crash[1]

jobs = {"Intel 1":164047921246,"Intel 2":164047920988,"Linux":164047921263,"Windows":164047921363,"Apple Silicon":164047921330}
expected = Counter()
for host, job in jobs.items():
    result = subprocess.run(
        ["gh", "api", "--allow-escape-sequences", f"repos/robzilla1738/slime/actions/jobs/{job}/logs"],
        stdout=subprocess.PIPE, check=True,
    )
    expected.update((host, *event) for event in failures(result.stdout.decode(errors="replace")))
assert sum(expected.values()) == 42, expected
reported = Counter()
commits = set()
for line in Path("docs/v0.1.0/evidence/orders/R19/candidate-7-failures.md").read_text().splitlines():
    if not line.startswith("| "):
        continue
    parts = [part.strip() for part in line.split("|")[1:-1]]
    if parts[0] not in jobs:
        continue
    host, kind, name, cause, proposed = parts
    reported[host, kind, name.strip(chr(96))] += 1
    commits.update(re.findall(r"\b[0-9a-f]{8}\b", proposed))
assert reported == expected, (expected - reported, reported - expected)
for commit in sorted(commits):
    subprocess.run(["git", "merge-base", "--is-ancestor", commit, "a076a1efc54cbc8beffeb595359ca6f4b95d16f1"], check=True)
print(len(reported), "events matched,", len(commits), "proposed commits verified")
PY
```
