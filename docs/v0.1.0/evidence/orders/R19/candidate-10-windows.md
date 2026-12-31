# Candidate 10 on Windows

[Windows x86-64](https://github.com/robzilla1738/slime/actions/runs/52995336146/job/164087968796) at [64e8f34b](https://github.com/robzilla1738/slime/commit/64e8f34b7e6faf6ec5c0c06581b2a7fdfec4dad1) finished with a failed workspace step. Completed test binaries reported 4,327 passes, nine failures and 23 ignored cases. Two more binaries aborted with status 0xc0000005. Their partial counts are excluded. The S07 child crash is already counted as a test failure.

## Failures

The last column identifies the next verification step. No item is closed by this report.

| Kind | Case | Observed result and next check |
| --- | --- | --- |
| test | `c01_review_c_primitives_wrappers_races_sanitizers_and_freestanding` | Clang rejected ThreadSanitizer for MSVC. Keep the requirement open. |
| test | `c01_wrappers_untested_exports_and_fuzz_pass_asan_ubsan` | Clang rejected the second ThreadSanitizer build. Neither Windows run supplies race detector evidence. |
| test | `independent_record_libraries_share_a_final_link` | Both archive members defined the trap default. Verify [shared fallback and host override](https://github.com/robzilla1738/slime/pull/453) with the native linker. |
| test | `t07_native_dwarf_emits_composite_types` | The unsuffixed binary was missing. Verify CodeView records in the native PDB at `a7111d22`. |
| abort | `c03_limits_parity` | Cranelift access violation. Recheck frame entry and probing at `f51d0cdd`. |
| abort | `c03_review_cranelift_adversarial` | The adversarial suite also aborted. Verify the same stack checks on both binaries. |
| test | `p07_emit_all_8_ecosystems_and_run_every_available_host` | The Kotlin launcher could not start. Verify Windows command discovery at `114e2564`. |
| test | `native_recording_names_the_effective_host_target` | The implicit MSVC recording shim could not include slime_win32.h. Verify `2f16844a`. |
| test | `fifty_programs_match_richardson_fd_across_vm_jit_native_o3_and_report_costs` | The driver called clock_gettime on MSVC. Run all 50 cases with the [Windows counter](https://github.com/robzilla1738/slime/pull/459). |
| test | `the_published_pool_is_joined_once_when_the_native_program_exits` | The child crashed after both capacity calls. Verify [early cleanup](https://github.com/robzilla1738/slime/pull/460) at O0 and O3. |
| test | `attack_map_erase_index_mutations_and_honest_timeout` | Z3 4.15.4 exceeded the 9,000 ms solver budget. The real proof timed out at 9,113 ms including prior phases. Retain all mutation and timeout controls. |

## Controls that passed on this host

* `slime_shop_one_function_edit_runs_affected_tests_under_200ms`
* `five_project_sizes_instant_start_and_steady_parity`
* `c_aggregate_registers_stack_and_indirect_returns`
* `review_exhaustive_fixed_vector_and_lanes_parity`
* `multiversion_lanes_shade_safe_div_switch_and_guards_execute_bit_exact`
* `all_repository_targets_and_controls_finish_within_10_seconds`
* `repo_files_random_edits_match_clean_check`

The full C05 target test passed while its separate map mutation test failed. The editor attack suite completed in 2,733.27 seconds before the shared source index landed.

## Reconciliation

Run from the repository root with GitHub CLI access to the archived job.

```sh
python3 - <<'PY'
from collections import Counter
from pathlib import Path
import re
import subprocess

page = Path("docs/v0.1.0/evidence/orders/R19/candidate-10-windows.md").read_text()
url = "repos/robzilla1738/slime/actions/jobs/164087968796/logs"
log = subprocess.check_output(["gh", "api", url, "--allow-escape-sequences"]).decode("utf-8-sig", "replace")
expected = Counter(re.findall(r"^\| (test|abort) \| `([^\x60]+)`", page, re.M))
found = Counter(("test", name) for name in re.findall(r"\btest (\w+) \.\.\. FAILED", log))
aborts = re.findall(r"process didn't exit successfully: .*?[/\\](\w+)-[0-9a-f]+\.exe.*?0xc0000005", log)
found.update(("abort", name) for name in aborts)
assert expected == found and sum(found.values()) == 11, (expected - found, found - expected)
rows = re.findall(r"test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", log)
counts = [sum(map(int, col)) for col in zip(*rows)]
assert counts == [4327, 9, 23], counts
controls = re.findall(r"^\* `(\w+)`", page, re.M)
assert len(controls) == 7
for name in controls:
    assert f"test {name} ... ok" in log, name
print(counts, len(aborts), len(controls))
PY
```
