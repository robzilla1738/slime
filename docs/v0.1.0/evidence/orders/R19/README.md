# R19 repaired-base qualification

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
The atomic header and platform flag repairs are in this R19 branch. The
Windows path/JSON repair `75b9cb26` and channel fiber repair `145e71b1`
are also committed. Their hosted Windows behavior remains unverified. A
cancelled probe cannot qualify or excuse a case.
After the `-fPIC` repair, native library archiving still calls `ar` from
`crates/slime-cli/src/native_output.rs` on Windows. The Windows CI tool setup
installs LLVM's `llvm-ar`; whether an `ar` alias is present and handles COFF
archives correctly remains **unproven**. The new Windows SDL and CLAP native
paths also have no hosted execution result yet. This is a handoff candidate,
not an R19 acceptance: zero failures and zero unexplained skips in nine
full-suite runs, plus the same-SHA sustained/fault/installer gates, have
not been demonstrated.

At the recorded snapshot, the Mac full diagnostic on `bb127579` passed the
unfiltered 100,000-edit R13 attack and 1,094 other cases. It exposed the raw
fixture marker repaired at `83b218e2`, a Chrome teardown error under load,
and a watcher test whose second rename was stalled past its 75 ms stimulus
window by host I/O. Quiet isolated replays of the Chrome and watcher cases
passed; the full-suite candidate verdict remains unproven. The strict R18
performance probe on the same pre-merge SHA had a green ten-pair same-host
verdict but still missed the inherited frozen Dispatch and Shop check latency
caps (22.22 vs 15.34 ms and 34.27 vs 21.01 ms, respectively).

```sh
gh run view 52579502322 --repo robzilla1738/slime --json headSha,conclusion,jobs
gh api --allow-escape-sequences repos/robzilla1738/slime/actions/jobs/162692405489/logs > target/r19-windows-af4-partial.log
gh run view 52579707313 --repo robzilla1738/slime --json headSha,conclusion,jobs
```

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
