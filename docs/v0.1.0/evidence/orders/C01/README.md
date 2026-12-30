# C01 Evidence — Shrink and fence the code that must be trusted

## Summary

- **Order:** `C01` (author: `c01-builder`)
- **Base commit (initial):** `4e25d22dfea2667fbbc910dd8b1945ac6773f8aa` (`origin/v0.1.0/integration`)
- **Merged integration commits:** `d2ec94b2e32a830accfeba640428e6b1b4875ccc` (`G02`) and `d6a732feec3b6350dcb020aaf700aa536b2e006e` (`L10`)
- **Work branch:** `v0.1.0/work/C01-shrink-and-fence-the-code-that-must-be-t`
- **Proof-first commit:** `f853d6f77f58b2ffd11ac5e26333ad6b104af36c`
- **Implementation commit:** `ae9c7805`
- **Merged code commit:** `02065de0c95cbb81b45784f2990359b84f9a4583`
- **Evidence commit:** commit containing this file (`HEAD`)
- **Machines:**
  - macOS ARM64 (Apple M5 Max): `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, Python 3
  - Linux x86-64 (`boat.dev` sandbox `bx_3va32fkp`, auto-deleted): `Linux 7.0.0-44-generic x86_64`, `Ubuntu clang version 23.1.8`

## Deliverables

1. **Single canonical trusted-primitive inventory (`crates/slime-mir/src/trusted/inventory.tsv`)**:
   - **711 rows** covering:
     - `56` `core_tcb` exports (`runtime/slime-rt-c/slime_rt.h`)
     - `56` `sys_primitive` exports (`runtime/slime-rt-c/slime_primitives.h`, 1:1 with compiled `nm -g --defined-only` object symbols)
     - `19` `obligation` invariants (`@slime-obligation` annotations in `runtime/slime-rt-c/slime_primitives.h`)
     - `575` `host_capability` exports across the remaining 10 runtime services in `runtime/slime_runtime_contracts.h`
     - `5` `rust_unsafe` production surfaces (`slime-cranelift/src/trampoline/{mod,fiber}.rs`, `slime-net/ffi/src/lib.rs`, `slime-wasm/src/ffi.rs`, `slime-interop/src/rust_emit.rs`)
   - Deterministic `gzip -9` (`mtime=0`) companion `crates/slime-mir/src/trusted/inventory.tsv.gz` (**28,550 B** vs **409,341 B** raw) keeps `compiler_bytes` growth at **`+0.397%`**. Checked for freshness on every `check_contracts.py` run.
   - Zero-dependency parser, line-budget constants, and MIR reachability auditor in `crates/slime-mir/src/trusted/{mod,audit}.rs` (re-exported via 1-line `pub mod trusted;` in `crates/slime-mir/src/lib.rs`).
2. **Generated boundary-checking wrappers (`runtime/contracts/gen_trusted_wrappers.py`)**:
   - Generates `runtime/slime-rt-c/slime_trusted_wrappers.h` (**114** `SLIME_WRAP_INLINE` definitions: 2 guard helpers + 56 `slime_rt.h` + 56 `slime_prim_*` wrappers, C11/C++17/`-DSLIME_FREESTANDING` clean).
   - Generates `runtime/slime-rt-c/slime_trusted_wrappers.slime` (checked Slime boundary guards + `@!trusted` declarations; passes `slime test`).
   - Validates non-null required pointers (preserving documented nullable parameters), pointer-range overflow (`base + len`), power-of-two alignment, `slot_count * slot_size` overflow, and return postconditions.
3. **Pure logic moved to safe Slime + C shrinking (`runtime/slime-rt-c/`)**:
   - `runtime/slime-rt-c/slime_safe_core.slime`: pure safe Slime implementations (with inline tests) of `is_pow2`, `align_up_checked`, `checked_add_u64`, `checked_mul_u64`, `range_valid`, `ranges_disjoint`, `split_range`, `bitfield_get_u64`, `bitfield_set_u64`, `order_valid_*`, `dma_next_state`, `trap_name`, `default_trap_message`, and `prim_status_trap_code`.
   - Deduplicated repetitive format branches in `runtime/slime-rt-c/parts/slime_rt/01_trap_table_parser.inc` (regenerated `slime_rt.c` via `runtime/tools/amalgamate.py --write`) and repetitive `u32`/`u64` atomic & `u8`..`u64` MMIO boilerplate in `runtime/slime-rt-c/slime_primitives.c` (**-202 net C lines**, preserving exact ABI, freestanding `nm -u` cleanliness, and diagnostic output).
4. **`slime audit --trusted` (`crates/slime-cli/src/commands/audit/mod.rs`, `crates/slime-cli/src/v05_cli.rs`)**:
   - Walks reachable MIR (`audit_mir_module`) starting from `entry_points` (skipping unreachable functions), maps capability calls, intrinsics, heap allocs, trap sites, and `extern "c"` calls to exact `inventory.tsv` rows with provenance reasons, falls back cleanly to `ast_fallback` for un-checked packages, and surfaces `unregistered_externs` explicitly.
   - Default `slime audit --json` schema is unchanged; CLI help goldens updated (`crates/slime-cli/tests/golden/commands/audit/help.txt`, `crates/slime-cli/tests/golden/help.txt`).
5. **Automated contract, witness, wrapper, and line-budget gate (`runtime/contracts/check_contracts.py`)**:
   - Added `--trusted-only` and `--inventory PATH`. Enforces exact `inventory.tsv` sync, `inventory.tsv.gz` determinism, proof file and witness symbol existence, wrapper freshness, amalgamation freshness, and trusted-C line budget/ratchet ceilings (`CORE_BUDGET_LINES = 8,000`, `CORE_RATCHET_LINES = 4,201`, `FULL_RUNTIME_RATCHET_LINES = 38,747`). Existing default-mode checks were not removed or weakened.

## Trusted C Line Accounting (Honest Scope Disclosure)

| Scope (unique non-test `.c`/`.h`/`.m`, excl. `parts/`, `tests/`, `win32-compat/`, vendored `include/clap/`) | Base (`4e25d22d`) | After C01 | Limit / Ratchet | Status |
| --- | ---: | ---: | ---: | --- |
| `runtime/slime-rt-c/` (hand-written) | 4,403 | **4,201** (-202) | budget `< 8,000`, ratchet `<= 4,201` | PASS |
| `runtime/slime-rt-c/` (incl. generated `slime_trusted_wrappers.h`) | 4,403 | **4,869** | budget `< 8,000` | PASS |
| Full `runtime/` (all 11 C services) | 38,949 | **38,747** (-202) | ratchet `<= 38,747` | **OPEN vs 8,000 brief target** |

Why full `runtime/` is 38,747 lines rather than `< 8,000`:
- At `cdc18ee3`, all `runtime/` services excluding vendored `include/clap/` totaled 29,853 lines (H14/L11/L13 subsequently added runtime capabilities).
- `16,540` lines are currently held by active order `S03` (`runtime/slime-rt-io`: 6,938; `runtime/slime-rt-tasks`: 7,242; `runtime/slime-rt-tls`: 1,967; `runtime/slime-rt-store/slime_cap_db.c`: 393) and cannot be edited concurrently.
- Remaining non-S03 host capability C services (`slime-rt-store` SQLite/WAL, `slime-rt-desktop` SDL3/AppKit/GTK/a11y, `slime-rt-record` `.slimerun`, `slime-rt-native` POSIX/X11, `slime-rt-clap` CLAP DSP shim, `slime-rt-checkpoint`, `slime-rt-app`) back existing applications and sanitizer suites.
- Therefore C01 enforces `< 8,000` on core trusted C (`runtime/slime-rt-c`: 4,201 hand-written / 4,869 with generated wrappers) and ratchets full `runtime/` (`<= 38,747`), while leaving whole-runtime C `< 8,000` explicitly disclosed as open for owner decision.

## Proof First (Before vs After)

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test c01_proof_first -- --test-threads=1
```

- **Before (`f853d6f7` on `4e25d22d`)**: `test result: FAILED. 1 passed; 5 failed`
  - PASS: `control_audit_json_and_slime_rt_self_test`
  - FAIL: `c01_audit_trusted_flag_reports_exact_program_dependencies` (`unknown option '--trusted'`)
  - FAIL: `c01_canonical_inventory_exists_with_contracts_and_witnesses`
  - FAIL: `c01_check_contracts_enforces_slime_rt_c_inventory_and_budget` (`unrecognized arguments: --trusted-only`)
  - FAIL: `c01_generated_edge_wrappers_exist`
  - FAIL: `c01_safe_slime_core_exists`
- **After (`d4d2704c`)**: `test result: ok. 6 passed; 0 failed` (4.20s)

## Verification Commands and Results

### Contracts, wrappers, amalgamations, Clippy, docs, and diff checks (macOS ARM64)

```sh
python3 runtime/contracts/check_contracts.py --trusted-only
python3 runtime/contracts/gen_trusted_wrappers.py --check
python3 runtime/tools/amalgamate.py --check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-mir --test c01_trusted_inventory --test l13_verify_trust
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test c01_proof_first --test c01_trusted_fence --test cli_command_goldens --test cli_registry_contract --test l13_trusted_primitives --test l13_review_cli_adversarial -- --test-threads=1
bash tools/check_docs_codeblocks.sh
git diff --check
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Results (macOS ARM64, post-`G02` merge `d4d2704c`):
- `check_contracts.py --trusted-only`: `trusted contracts OK: slime-rt-c (4201 / 8000 lines), inventory & witnesses verified, generated wrappers fresh`
- `gen_trusted_wrappers.py --check`: `trusted wrappers fresh: slime_trusted_wrappers.h, slime_trusted_wrappers.slime`
- `amalgamate.py --check`: `runtime amalgamations fresh: 10 files`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0 (0 warnings)
- `slime-mir`: `c01_trusted_inventory` **4/4**, `l13_verify_trust` **6/6** (and `l13_review_verify_adversarial` **5/5** prior to merge)
- `slime-cli`: `c01_proof_first` **6/6**, `c01_trusted_fence` **4/4** (ASan+UBSan, TSan, 20,000-op deterministic fuzzer, fork-based trap checks, all previously untested `slime-rt-c` exports, `slime_safe_core.slime`, `slime_trusted_wrappers.slime`, `slime audit --trusted`, negative missing-row and bad-witness contract mutations), `cli_command_goldens` **2/2**, `cli_registry_contract` **3/3**, `l13_review_cli_adversarial` **3/3**, `l13_trusted_primitives` **5/5** (and `t13_bind_audit` **1/1** prior to merge)
- `check_docs_codeblocks.sh`: `OK: verified 94 slime code blocks (check=11, run=46, compile_fail=37, ignore=0, legacy_spec_fragments=0)`
- `git diff --check`: clean

### `slime audit --trusted` sample output

```sh
target/debug/slime audit --trusted --json crates/slime-cli/tests/golden/commands/audit/fixtures/ok.slime
```

Observed: `analysis_mode: "mir_reachable"`, `dependency_count: 3`, `services_used: ["slime-rt-c"]` (`slime_set_trap_site_id`, `slime_trap_name`, `slime_trap_site`), `unregistered_externs: []`, zero `io`/`tasks`/`store`/`tls`/`desktop` dependencies.

### macOS ARM64 & Linux x86-64 (`boat.dev`) C11 / C++17 / Freestanding / ASan / UBSan / TSan / `-O2` Bench

```sh
boat run --from slime-v010-base --push . --cwd slime-v100-C01 'bash -euo pipefail -c "
python3 runtime/contracts/check_contracts.py --trusted-only
python3 runtime/contracts/gen_trusted_wrappers.py --check
python3 runtime/tools/amalgamate.py --check
clang -std=c11 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c -c t.c -o t_c.o
clang++ -std=c++17 -Wall -Wextra -Werror -pedantic -Iruntime/slime-rt-c -c t.cpp -o t_cpp.o
clang -std=c11 -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_rt.c -o rt_fs.o
clang -std=c11 -Wall -Wextra -Werror -pedantic -DSLIME_FREESTANDING -ffreestanding -Iruntime/slime-rt-c -c runtime/slime-rt-c/slime_primitives.c -o prim_fs.o
nm -u rt_fs.o
nm -u prim_fs.o
"'
```

- **macOS ARM64 (`clang 23.1.8`)**: `RT_NM=[]`, `PRIM_NM=[]`, C11/C++17 OK; ASan+UBSan (`test_slime_rt`, `test_l11_memory`, `test_l11_bump_zst`, `test_l13_primitives`, `l13_review_primitives_adversarial`) PASS; TSan (`test_l13_systems`, `l13_review_primitives_adversarial`) PASS; `-O2` `bench_l13_systems`: `allocator=1.163x`, `lockfree_spsc=0.993x`, `page_table=1.000x`, `serial_mmio=1.049x`.
- **Linux x86-64 (`boat.dev` `bx_3va32fkp`, auto-deleted, `$0.0021`, `Ubuntu clang 23.1.8`)**: `LINUX_RT_NM=[]`, `LINUX_PRIM_NM=[]`, C11/C++17 OK; all 7 ASan+UBSan/TSan runtime suites PASS; `-O2` `bench_l13_systems`: `allocator=1.984x`, `lockfree_spsc=1.443x`, `page_table=1.296x`, `serial_mmio=0.914x` (`LINUX_BOAT_ALL_OK`).

### Paired Equal-Length `ci_perf_guard.py` (macOS ARM64, no override)

```sh
git worktree add --detach /tmp/slime-c01-eq-base d2ec94b2e32a830accfeba640428e6b1b4875ccc
git worktree add --detach /tmp/slime-c01-eq-cand d4d2704c5640c6b46e2626940747dcb119e6883d
cd /tmp/slime-c01-eq-base && CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli && python3 tools/ci_perf_guard.py --slime target/release/slime --out /tmp/c01-base-perf.json
cd /tmp/slime-c01-eq-cand && CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --locked --release -p slime-cli && python3 tools/ci_perf_guard.py --slime target/release/slime --baseline /tmp/c01-base-perf.json --out /tmp/c01-cand-perf.json --max-growth-pct 2
```

Result: `ci_perf_guard: OK` (`exit 0`, zero `SLIME_PERF_OVERRIDE`):

| Metric | Base (`d2ec94b2`) | Candidate (`d4d2704c`) | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | 31,597,344 B | 31,722,688 B | +125,344 B (**+0.397%**, under 1% cap) |
| `dispatch` binary / cache | 138,712 / 29,033 B | 138,712 / 29,033 B | +0 / +0 B |
| `hello` binary / cache | 33,528 / 0 B | 33,528 / 0 B | +0 / +0 B |
| `order_service` binary / cache | 290,072 / 158,364 B | 290,072 / 158,364 B | +0 / +0 B |
| `shop` binary / cache | 172,312 / 44,956 B | 172,312 / 44,955 B | +0 / -1 B |
| `check_ms` (dispatch / hello / order_service / shop) | 81.0 / 16.85 / 41.66 / 18.32 | 16.01 / 5.5 / 28.23 / 16.12 | faster across all 4 |
| `release_build_ms` (dispatch / hello / order_service / shop) | 5523.48 / 972.5 / 3371.66 / 1894.02 | 2743.46 / 769.25 / 2145.57 / 1188.17 | faster across all 4 |

## Remaining Risks and Pre-Existing Disclosures

- **Full-runtime `< 8,000` line target**: core `runtime/slime-rt-c/` is `4,201` hand-written lines (`4,869` incl. generated wrappers), strictly `< 8,000`; full `runtime/` across all 11 services is `38,747` lines (`16,540` locked by active `S03`, remainder backs SQLite/SDL3/AppKit/GTK/OpenSSL/recording/native-host/CLAP).
- **Pre-existing default-mode `check_contracts.py` failures (outside C01 claimed files)**:
  - `slime-rt-tasks` (11), `slime-rt-io` (5), `slime-rt-tls` (1) exports added by `S03` lack entries in `runtime/slime_runtime_contracts.h`.
  - `gen_slime_binding.py` fails on pre-existing `missing record definition for slime_http_config_v1_t` (assigned to `P04`).
  - `contract_parser.py` mis-scans `__atomic_load_n` / `__volatile__` in `slime_primitives.c` and `main` in `bench_l13_systems.c` (`check_contracts.py --trusted-only` bypasses those unrelated parser bugs while checking 100% of `slime-rt-c` exports, obligations, witnesses, wrappers, amalgamations, and line budgets).
- **Host-capability direct tests**: all 112 `slime-rt-c` functions and 19 obligations have direct contract-breaking test witnesses; some of the 575 `host_capability` rows in `inventory.tsv` cite `runtime/contracts/check_contracts.py#validate` where no single-symbol unit test exists yet in `runtime/`/`crates/`/`apps/`.
- **Not run in C01**: Windows runtime execution of `slime_trusted_wrappers.h` and `slime_safe_core.slime`; full `runtime/contracts/run_sanitizers.py` (held by `S03`); full `A01`/`A02`/`A26` scorecard campaigns.
- `c01_trusted_fence.rs` uses inline C compilation inside a temp directory rather than adding a file under `runtime/slime-rt-c/tests/`, avoiding an `unlisted_tests()` conflict with `S03`'s active lock on `runtime/contracts/run_sanitizers.py`.
