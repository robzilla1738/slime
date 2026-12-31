# V04 · Tune releases with real runs — Evidence

## Summary

Implemented an end-to-end, reproducible, strict-IEEE-754 profile-guided optimization (PGO) pipeline in `slime-llvm` and `slime-cli`, plus an honest Day-1/Day-2 proof harness covering both `apps/slime_shop` and `apps/order_service`.

- **Base branch:** `origin/v0.1.0/integration` (`311b1caea33851aad3a74e810c387971de67fc74`)
- **Work branch:** `v0.1.0/work/V04-tune-releases-with-real-runs`
- **Verification host:** macOS 27.3.1 ARM64 (`rustc 1.100.1`, Apple clang 21.0.0, Python 3.15.3, SQLite 3.55.0, `CARGO_BUILD_JOBS=2 nice -n 10`)
- **Compiler binary SHA-256 (`target/release/slime`):** `b1ec23aa3e8a3e468d87e89ed009c63a00a756f28ebb5d98649408d5428d62ad`
- **Fast-math / safety:** zero fast-math flags (`fast`, `nnan`, `ninf`, `nsz`, `reassoc`, `contract`, `arcp`, `afn`) added; zero new Cargo dependencies; zero edits to `Cargo.*`, `runtime/`, or `tools/ci_perf_baseline.json`; zero recorder/PGO bytes in `PgoMode::Off` builds.

## Deliverables

1. **Profile types, validation, merging, and layout helpers (`crates/slime-llvm/src/profile/pgo.rs`):**
   - `PgoMode::{Off, Generate, Use(ProfileData)}` reusing `B03`'s `slime_mir::opt::ProfileData` and canonical FIPS 180-4 SHA-256 identity.
   - `validate_profile_for_target` enforces schema version, canonical decode integrity, and compatible `(arch, os, env)` target triple.
   - `merge_profiles` merges compatible profiles deterministically via saturating addition.
   - `scale_branch_weights` preserves exact zero counts (`0`) and clamps non-zero downscaled counts to `>= 1` within `[0, i32::MAX]`.
   - `sorted_fn_indices` (hot descending, warm/unknown, cold) and `linker_order_symbols` (`-Wl,-order_file` on Apple `ld64`, `-Wl,--symbol-ordering-file` on Linux `ld.lld`).
2. **Recording extraction (`crates/slime-llvm/src/profile/recording.rs`):**
   - `parse_profile_or_recording` accepts canonical `slime-pgo-profile v1`, `SLMRUN02` (validating FNV-1a64 header/frame checksums, truncation, and monotonic `seq`, extracting `span.func` DB site counts), and `SLMRUN01` (validating checksum and header).
   - Fails closed on `SLMRNG01` in `slime-llvm` (no crate cycle with `slime-replay`); `slime-cli` automatically recovers `SLMRNG01` rings via `slime_replay::recover_ring` before extraction.
3. **Race-free Slime-native PGO instrumentation (`crates/slime-llvm/src/profile/instrument.rs`):**
   - Emits `atomicrmw add ... monotonic` counters for function entries, basic blocks, and unique `Branch`/`SwitchInt` outgoing edges (via critical-edge-safe trampoline blocks), plus a lock-free 4-slot exact-bit-pattern scalar value-profile table per internal non-`main` function parameter (`bool`, `i32`, `i64`, `u32`, `u64`, `f32`, `f64`).
   - Stages a self-contained C11 writer (`slime_pgo_rt.c`) strictly in `PgoMode::Generate` builds (0 bytes linked in normal builds or `runtime/`), snapshotting counters before hashing/writing canonical `slime-pgo-profile v1` with FIPS 180-4 SHA-256 atomically to `$SLIME_PGO_OUT`.
4. **Guarded runtime-value specialization (`crates/slime-llvm/src/profile/specialize.rs`):**
   - Specializes internal non-recursive scalar parameters with dominant runtime values (`>= 16` hits and `>= 80%` share) using exact bit-equality entry guards (`CastKind::F32ToBits` / `F64ToBits` for floats so `-0.0`, `+0.0`, and distinct NaN payloads never collide).
   - Uses a fresh guard entry block (safe even when original entry block is a loop header), folds only exact trap-free integer/bool operations (never float arithmetic), and skips non-simplifying clones.
5. **LLVM IR application (`crates/slime-llvm/src/profile/apply.rs`) & backend/CLI wiring:**
   - Emits `!{!"function_entry_count", i64 N}`, `!{!"branch_weights", ...}` (for CFG edges and specialization guards), `hot`/`cold`/`inlinehint`/`noinline` function attrs, ELF `.text.hot`/`.text.unlikely` sections on Linux, hot-first function emission ordering, and linker order files.
   - Wires `slime-mir::opt::PassId::{Inline, Specialize, ColdOutline}` in `OptMode::ProfileGuided` alongside `V02`'s `proved_opt` and `V04`'s `specialize_hot_values`.
   - Adds `--pgo-generate` and `--pgo-use <PATH>` on `slime build --target native` (`crates/slime-cli/src/commands/{build/mod.rs,shared.rs}`, `package.rs`, `tests/golden/commands/build/help.txt`, `tests/golden/help.txt`), keeping default JSON output byte-for-byte unchanged (`pgo_mode`/`pgo_sha256` emitted only when PGO is active).
6. **Tests & proof harness:**
   - `crates/slime-llvm/tests/v04_pgo.rs` (2/2 tests)
   - `crates/slime-cli/tests/v04_pgo_cli.rs` (1/1 test)
   - `bench/v04_pgo/run_v04_proof.py` (Order service and Shop Day-1 train -> Day-2 replay equivalence + paired AB/BA wall/CPU timing)

## Verification Results (macOS 27.3.1 ARM64, Slot #32)

```text
cargo test --locked --offline -p slime-llvm --test v04_pgo --test h10_public_api_surface --test codegen_opt --test v02_proved_facts
  codegen_opt:            12 passed; 0 failed (0.81s)
  h10_public_api_surface:  3 passed; 0 failed (0.08s)
  v02_proved_facts:        3 passed; 0 failed (0.19s)
  v04_pgo:                 2 passed; 0 failed (0.35s)

cargo clippy --locked --offline -p slime-llvm --no-deps --all-targets -- -D warnings
  0 warnings, 0 errors (3.50s)

cargo test --locked --offline -p slime-cli --test v04_pgo_cli
  v04_pgo_cli:             1 passed; 0 failed (5.17s)

cargo test --locked --offline -p slime-cli --test cli_command_goldens
  global_help_and_version_match_goldens: ok
  every_command_has_golden_help_and_output: pre-existing unrelated `expand` memory_bytes mismatch (25192 vs 10084; same as #1525); `build` golden passed

cargo clippy --locked --offline -p slime-cli --no-deps --test v04_pgo_cli --bin slime -- -D warnings -A clippy::collapsible_match
  0 warnings, 0 errors (22.47s)

cargo build --locked --offline --release -p slime-cli --bin slime
  Finished release profile in 4m 37s (sha256: b1ec23aa3e8a3e468d87e89ed009c63a00a756f28ebb5d98649408d5428d62ad)

SLIME_BIN="$PWD/target/release/slime" SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
  OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

In `v04_pgo::pgo_roundtrip_instrument_specialize_layout_and_ieee754`:
- C11 `slime_pgo_rt.c` FIPS 180-4 SHA-256 and canonical encoding matched `ProfileData::decode_text` byte-for-byte.
- Exact counters recorded: `dispatch = 65`, `float_sign_bits = 64`, `never_called = 0`, `hot_const_arg("dispatch", 0) = Some(("i32:0", 64))`, `hot_const_arg("float_sign_bits", 0) = Some(("f64:0x0000000000000000", 64))`.
- Emitted `PgoMode::Use` IR contains `function_entry_count`, `branch_weights`, `__pgo_val_`, `cold noinline`, hot-first function emission order, and zero fast-math flags.
- Tuned native executable matched exact IEEE-754 bits on `+0.0`, `-0.0`, `0x7ff8000000000001`, and `0x7ff8000000000002`, plus unseen `dispatch(-99, 10)` and `never_called(42)`.

## Order Service & Shop Day-1 / Day-2 Measurements (Honest Results)

Exact compiler commit: `311b1caea33851aad3a74e810c387971de67fc74` (working tree with V04 changes), `slime` SHA-256 `b1ec23aa3e8a3e468d87e89ed009c63a00a756f28ebb5d98649408d5428d62ad`. SQLite FULL durability and loopback HTTP unchanged.

### Run A: `--day1-count 80 --day2-count 80 --rounds 5` (AB/BA)

| Service | Base / Tuned Bytes | Base / Tuned SHA-256 (prefix) | Profile SHA-256 (prefix) | Day-2 Reqs | Answers Identical | Base -> Tuned Elapsed (ms) | Wall Delta | Base -> Tuned CPU (us/req) | CPU Delta |
| --- | ---: | --- | --- | ---: | :---: | ---: | ---: | ---: | ---: |
| `shop` | `172,840` / `189,256` (`+9.5%`) | `8cce1253...` / `013ea7e1...` | `9a29fdc1...` | 128 | **YES (HTTP + SQLite)** | `41.996` -> `43.562` | `-3.73%` | `88.59` -> `87.28` | `+1.47%` |
| `order_service` | `308,024` / `308,344` (`+0.1%`) | `191d05a7...` / `9ad0176e...` | `601e7257...` | 80 | **YES (HTTP + SQLite)** | `62.141` -> `60.966` | `+1.89%` | `841.25` -> `785.11` | `+6.67%` |

### Run B: `--day1-count 200 --day2-count 200 --rounds 7` (AB/BA)

| Service | Base / Tuned Bytes | Base / Tuned SHA-256 (prefix) | Profile SHA-256 (prefix) | Day-2 Reqs | Answers Identical | Base -> Tuned Elapsed (ms) | Wall Delta | Base -> Tuned CPU (us/req) | CPU Delta |
| --- | ---: | --- | --- | ---: | :---: | ---: | ---: | ---: | ---: |
| `shop` | `172,840` / `189,256` (`+9.5%`) | `8cce1253...` / `9acaf4c5...` | `56eb96c2...` | 319 | **YES (HTTP + SQLite)** | `90.045` -> `94.228` | `-4.65%` | `53.15` -> `58.12` | `-9.35%` |
| `order_service` | `308,024` / `308,344` (`+0.1%`) | `191d05a7...` / `33bc21f6...` | `824806e4...` | 200 | **YES (HTTP + SQLite)** | `148.750` -> `142.065` | `+4.49%` | `669.59` -> `652.82` | `+2.51%` |

Full SHA-256 hashes from Run B:
- `shop` base: `8cce125328682445cf99a32edad7f3a64020ad2f57f8894dd8f62c0a1086e2e6`
- `shop` tuned: `9acaf4c5a42839975e182dddf6cd933a56f92a41c43990a678de2c12af2acd2d`
- `shop` profile: `56eb96c2708a27681f3f47ea8318c6691da26ab6c4906b0011de6f7dd4c4e68b`
- `order_service` base: `191d05a7a26c8d85531ae2d6a61e29bd738dece1029f64e168890e771c571589`
- `order_service` tuned: `33bc21f64c040ebb851fd59da9c1eac3d313afeffaf55c22949f5e1276488b93`
- `order_service` profile: `824806e4304daf7a9d2eea428ba96147143a9d203bdbbc6c1ebe0ef3698e6811`

Full SHA-256 hashes from Run A:
- `shop` tuned: `013ea7e13795988f8fecf36f91f20989276564d230ae47b8e5b94c4e2bd1aab8`
- `shop` profile: `9a29fdc16524b7d4d5a5b2aeec809a7713d4d4522b81be1ecafc9154d6b7f05f`
- `order_service` tuned: `9ad0176e5ff8bd5bc995562c07a48bba27cf3de1b5235e94cf601ee33a01233c`
- `order_service` profile: `601e725773b3a23d91ed63ba59e0a8f552843b25ff7bf1fbd42d4d6478077146`

## Honest Disclosures & Remaining Open Gaps

- **Target `>= 10%` speedup on BOTH Order service and Shop NOT YET MET (`--missed`):**
  - Day-2 equivalence is **100% PASS** on both macOS ARM64 (R1) and Linux x86-64 (R2) — every HTTP status, body, and final SQLite table dump identical.
  - macOS ARM64 (R1, `20cfed04`): `order_service` improved `+1.89%..+4.49%` wall (`+2.51%..+6.67%` CPU); `shop` measured `-3.73%..-4.65%` wall (`+1.47%..-9.35%` CPU) with `+16,416 B` (`+9.5%`) binary growth.
  - Linux x86-64 (R2, E2B `slime-linux-x64-v2`, `20cfed04+r2`): `shop` measured `-0.48%` wall (`p50` `0.220 -> 0.215 ms`, CPU `62.7 -> 62.7 us/req` at `SC_CLK_TCK=100` 10 ms tick granularity) with `+26,832 B` (`+17.5%`) ELF binary growth; `order_service` measured `-1.74%` wall (`p50` `1.529 -> 1.547 ms`, CPU `1200.0 -> 1200.0 us/req`) with `+23,440 B` (`+7.0%`) ELF binary growth.
  - Root causes for follow-up:
    1. Kernel SQLite FULL `fsync` durability and unprofiled C runtime objects (`slime_store.c`, `slime_cap_db.c`, `slime_cap_http.c`, `slime_net_v1.c`, `libsqlite3`) dominate request wall-clock time; Clang `-fprofile-instr-generate`/`-fprofile-instr-use` on the C runtime objects is not yet wired.
    2. Binary size growth (`+16 KiB` Mach-O on `shop`, `+23..27 KiB` ELF on Linux from `.text.hot`/`.text.unlikely` section alignment, `inlinehint`, `specialize_hot_values`, and `B03 Inline`) exceeds `A16`'s `<= 2%` Shop cap and suggests tighter inline budgets / linker packing before claiming release-size parity.
- **Controls:**
  - Failing controls verified: corrupted/truncated/non-monotonic `SLMRUN02`, `SLMRNG01` in `slime-llvm` (and incomplete/corrupt-tail `SLMRNG01` in `slime-cli`), wrong target triple, transitive `"local"` merge rejection, tampered `.pgo` SHA-256, mutually exclusive/non-native/non-release CLI flags.
  - Passing controls verified: `PgoMode::Off` emits zero `__slime_pgo_` / `function_entry_count`; `v04_pgo` bit-exact IEEE-754 verification on `+0.0`, `-0.0`, `f32` sNaN `0x7f800001`, `f32` qNaN `0x7fc00001`, and distinct `f64` NaN payloads; `borrow_mutate` invalidation and `i64::MAX` entry-count clamp; `shop` & `order_service` Day-2 HTTP + SQLite equivalence on macOS ARM64 and Linux x86-64.
- **Unrun environments:** macOS ARM64 R2 re-run (R1 ran on macOS ARM64 Slot #32; R2 verified on Linux x86-64 E2B `slime-linux-x64-v2`), Windows x86-64, and Linux ARM64 remain pending CI / future host runs.
- **Pre-existing unrelated test failure:** `cli_command_goldens::every_command_has_golden_help_and_output` fails on `expand` (`memory_bytes` `25192 vs 10084`, matching `#1525`); `global_help_and_version_match_goldens` and `build` goldens pass.
- **Reproducible evidence path:** `python3 bench/v04_pgo/run_v04_proof.py --slime <slime-bin> --day1-count 200 --day2-count 200 --rounds 7`

## Round 2 Verification Results (Linux x86-64, E2B `slime-linux-x64-v2`)

- **Host:** `Linux-6.1.190+-x86_64-with-glibc2.39`, `rustc 1.101.0`, `cargo 1.101.0`, `Ubuntu clang 23.1.8`, `Ubuntu LLD 23.1.8`, Python `3.12.3`, SQLite `3.45.1`
- **Source state:** `20cfed04d7e1a461854a10cd4f0d4d41a303659a+r2` (exact R2 diff, committed immediately after this README update)
- **Compiler binary SHA-256 (`target/release/slime`):** `d458066f7583efd0f78a55bea2bebcf6b9cacf9a241663bf55a8e5ced4af91f0`

```text
cargo test --locked -p slime-llvm --test v04_pgo --test h10_public_api_surface --test codegen_opt --test v02_proved_facts -- --nocapture
  codegen_opt:            12 passed; 0 failed (1.04s, incl. ASan dropping_table_with_owned_nested_tables_releases_every_allocation)
  h10_public_api_surface:  3 passed; 0 failed (0.03s)
  v02_proved_facts:        3 passed; 0 failed (0.13s)
  v04_pgo:                 3 passed; 0 failed (0.44s)

cargo clippy --locked -p slime-llvm --no-deps --all-targets -- -D warnings
  0 warnings, 0 errors (13.00s)

cargo test --locked -p slime-cli --test v04_pgo_cli -- --nocapture
  v04_pgo_cli:             1 passed; 0 failed (0.88s)

cargo clippy --locked -p slime-cli --no-deps --test v04_pgo_cli --bin slime -- -D warnings -A clippy::collapsible_match
  0 warnings, 0 errors (25.29s)

cargo build --locked --release -p slime-cli --bin slime
  Finished release profile in 8m 00s (sha256: d458066f7583efd0f78a55bea2bebcf6b9cacf9a241663bf55a8e5ced4af91f0)

SLIME_BIN="$PWD/target/release/slime" SLIME_BIN_PREBUILT=1 bash tools/check_docs_codeblocks.sh
  OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

### Linux Run C: `--day1-count 200 --day2-count 200 --rounds 7` (AB/BA, per-PID `/proc/<pid>/stat` CPU)

| Service | Base / Tuned Bytes | Base / Tuned SHA-256 (prefix) | Profile SHA-256 (prefix) | Day-2 Reqs | Answers Identical | Base -> Tuned Elapsed (ms) | Wall Delta | Base -> Tuned p50 (ms) | Base -> Tuned CPU (us/req) | CPU Delta |
| --- | ---: | --- | --- | ---: | :---: | ---: | ---: | ---: | ---: | ---: |
| `shop` | `153,648` / `180,480` (`+17.5%`) | `08080210...` / `b92a5248...` | `250aad3f...` | 319 | **YES (HTTP + SQLite)** | `82.065` -> `82.460` | `-0.48%` | `0.220` -> `0.215` | `62.7` -> `62.7` | `0.0%` |
| `order_service` | `333,664` / `357,104` (`+7.0%`) | `ce5850b6...` / `0cea099c...` | `9a0a1448...` | 200 | **YES (HTTP + SQLite)** | `306.382` -> `311.720` | `-1.74%` | `1.529` -> `1.547` | `1200.0` -> `1200.0` | `0.0%` |

Full SHA-256 hashes from Linux Run C:
- `shop` base: `08080210e49e96a5fc87ae24f8d32763dc2255e8c38f53e1fb102a13b1ffa8e5`
- `shop` tuned: `b92a5248e6c99f0751bea8cbf7e74d368c5d367f456d88de64917d9f5fbec436`
- `shop` profile: `250aad3fc491e513ae14a45742922d5179494c6b9197f2f22b4c62d7b19f01ba`
- `order_service` base: `ce5850b66dd7a02f7fbb280573fe2c806dc967cfc3850f21e810e31edd0340ec`
- `order_service` tuned: `0cea099c2dd4fafe3c3a0a6e71db1aa95bf48c6ee3e978d20fdc645077c9af73`
- `order_service` profile: `9a0a1448418b2e17f607caba461c1bcfec9aa98101f4e29c93b59c105797cd98`

*Note:* Linux Run C exercises ELF `.text.hot`/`.text.unlikely` emission and `ld.lld --symbol-ordering-file`; fixing attribute order to `#{attr_group}{section_attr}` in `calls/function.rs` resolved an LLVM IR parse error caught on Linux `clang` (`expected '{' in function body`).

## Applicable Scorecard Rows (`A01`, `A07`, `A33`)

| Row | Criterion | V04 Status | Evidence / Remaining Gap |
| --- | --- | :---: | --- |
| `A01` | Correctness (zero wrong results, unexpected traps, data loss, leaks, or fast-math drift) | **PASS (tested scope)** | Zero fast-math flags; `v04_pgo` bit-exact IEEE-754 checks (`+0.0`, `-0.0`, `f32` sNaN `0x7f800001`, distinct NaN payloads); `borrow_mutate` invalidation regression; 100% Day-2 HTTP + SQLite dump equivalence on Shop and Order service (macOS R1 + Linux R2); fail-closed `SLMRUN02`/`SLMRNG01`/SHA-256/triple checks. |
| `A07` | Durable service W5 (SQLite FULL durability, zero incorrect responses, no tail/CPU regression) | **PARTIAL / OPEN** | Order service Day-2 SQLite FULL durability preserved with zero incorrect responses (`+1.89%..+4.49%` wall macOS R1, `-1.74%` wall Linux R2); full 1/4/16/32-client 1/4-core Rust comparison and `>= 10%` V04 speedup target remain open. |
| `A33` | Kernels against Rust (strict overflow checks & strict IEEE-754) | **OPEN (inherited)** | Not re-run in V04 (covered by `V02` `bench/v02_kernels`); V04 introduces zero fast-math and zero overflow-check removals. |

## Round 2 Fixes (`#1573` / `#1574`)

1. **`specialize.rs` (`A01` stale consts & `f32` sNaN):** invalidate `consts` on `Rvalue::Borrow` (tracking `borrowed` locals across `Deref` writes and `CapabilityCall`), `Swap`, all `Table*`/`Columns*` mutating/destination ops, `StorageLive`/`StorageDead`, and `Drop`; never materialize `ConstValue::F32`/`F64` literals in `propagate_and_fold` (only fold `F32ToBits`/`F64ToBits` directly to integer bit patterns, preventing `fmt_f32` sNaN quietening).
2. **`instrument.rs` (ARM64 ordering & durability):** CAS failure order changed from `memory_order_relaxed` to `memory_order_acquire` before reading `s[1]` when `exp == 2u`; POSIX `rename(tmp, out_path)` now replaces atomically without `remove(out_path)` (`#ifdef _WIN32` guard), checks `ferror(fp)` and `rename()` return value, and aborts dump instead of omitting `carg` if `malloc` fails.
3. **`specialize.rs` + `apply.rs` + `pgo.rs` + `ops/module.rs` (clone hotness & bloat):** `GuardHint` propagates `hot_hits` into `PgoApply::extra_hits`, `fn_temp`, `function_entry_count`, `sorted_fn_indices`, and `linker_order_symbols`; pure copy/call/return substitutions without an actual `BinaryOp`/`Cast`/`Branch`/`SwitchInt` fold no longer trigger cloning.
4. **`recording.rs` + `pgo.rs` + `apply.rs` + `commands/build/mod.rs`:** `extract_slmrun02` enforces JSON-object framing, `format_version == 2`, `complete == true`, `dropped_events == 0`, and valid `RunEventKind` (plus `\uXXXX` decoding); `summarize_slmrun02` enforces `MAX_SLMRUN02_BYTES` and monotonic `seq`; `commands/build/mod.rs` rejects recovered `SLMRNG01` rings with `!complete || corrupt_tail_bytes > 0`; `merge_profiles` tracks the first concrete triple so `"local"`/`""` cannot transitively mix incompatible targets; `apply.rs` clamps `function_entry_count` to `i64::MAX` and splits shared `SwitchInt` target counts across arms.
5. **`calls/function.rs` (counter bias & Linux LLVM IR syntax):** skips `loop_plans` cloning/outlining during `PgoMode::Generate` so hot loops never bypass block/edge counters, and emits `#{attr_group}{section_attr}` (fixing Linux `clang` parse failure on ELF `section ".text.hot"`/`".text.unlikely"`).
6. **`bench/v04_pgo/run_v04_proof.py`:** samples per-PID CPU time (`libproc` `PROC_PIDTASKINFO` on macOS, `/proc/<pid>/stat` on Linux) strictly across the timed request window (excluding startup, 3 warmup `/health` probes, and shutdown).

*Additional honest notes:* In R1, `SLMRUN02` `RequestHeader` omitted `target_triple`; R3 added optional `target_triple` to `RequestHeader` and real `SLMRUN01` count extraction (see Round 3 below), and Round 5 wires sanitized `-DSLIME_TARGET_TRIPLE` from `driver.rs` into live C `build_slmrun02_header` plus end-to-end foreign-target `--pgo-use` rejection tests (`SLMRNG01` `RingHeader` still omits `target_triple`). In Run A/B above (measured on R1 `20cfed04` before R2's clone-suppression fix), `shop` grew `+16,416 B` (`+9.5%`, exceeding `A16`'s `<= 2%` cap) and in Run C (Linux R2) `shop` grew `+26,832 B` (`+17.5%`). `shop_workload` sends 10 fresh orders followed by `count - 10` idempotent replays (`GET /orders/<id>`, `GET /state`, `GET /health`).

## Round 3 Closure (`v0.1.0/fix/v04-closure` off `dcf92ece`, E2B `slime-linux-x64-v2`)

- **Compiler binary SHA-256 (`target/release/slime`):** `db343ca3051925e1a4d805caf22ef8876276bbd579143bfed9dfdd1584c2f4f7`
- **Host:** `Linux-6.1.190+-x86_64-with-glibc2.39`, `rustc 1.101.0`, `Ubuntu clang 23.1.8`, `Ubuntu LLD 23.1.8`, `llvm-profdata-23`, Python `3.12.3`, SQLite `3.45.1` (zero `boat.dev`, zero local Mac Cargo; `driver.rs` `-lm` lines untouched)

### Changes Delivered
1. **Optional `SLMRUN02` `target_triple` (`crates/slime-replay/src/request_run.rs`):** adds `pub target_triple: String` (default `""`, omitted in `to_json` when empty, `str_or(j, "target_triple", "")` in `from_json`, backward-compatible with v2 archives) + `request_header_target_triple_roundtrip_and_default_omission`.
2. **Real `SLMRUN01` event extraction (`crates/slime-llvm/src/profile/recording.rs`):** enforces `MAX_SLMRUN02_BYTES`, `fidelity <= 2`, `portable <= 1`, checked `events_len * 34`, and `slmrun01_event_kind_name` (`1..=12 | 16..=29`), recording `slimerun.<kind_name>.<target_id>` counts + `slmrun01_extracts_real_counts_and_slmrun02_target_triple` negative controls.
3. **Tightened PGO IR bloat knobs (`crates/slime-llvm/src/profile/{pgo,apply,specialize}.rs`):** drops ELF `.text.hot`/`.text.unlikely` section splits (relying on `ld.lld --symbol-ordering-file` / `-Wl,-order_file`), drops extra `inlinehint` on large hot / warm / unknown functions, and tightens `inline_hot_blocks: 40 -> 8`, `inline_hot_stmts: 160 -> 32`, `MAX_GUARDED_SPECS: 16 -> 8`, `MAX_SPEC_BLOCKS: 40 -> 16`.
4. **Clang C-runtime `-fprofile-instr-{generate,use}` (`crates/slime-llvm/src/{emit,driver,runtime/driver/runtime_objects}.rs`, `crates/slime-cli/src/commands/build/mod.rs`, `bench/v04_pgo/run_v04_proof.py`):** compiles native C runtime objects into `.o` with `-fprofile-instr-generate` (keeping `slime_pgo_rt.c` uninstrumented in `tmp.join("pgo_rt")` to avoid `bridge0.o` collision) and auto-detects sibling `<pgo_use>.profdata` on `--pgo-use` (zero CLI flag/golden changes).
5. **Root-cause fix — spawned worker PGO (`crates/slime-llvm/src/calls/function.rs:131,188-189`):** previously skipped `pgo_gen`, `pgo_use`, and `entry_prof_attr` inside `__slime.worker.<id>`, leaving `order_service` (whose writer and HTTP server run inside `spawn { ... }`) stuck at `max_fn_hits = 7`. Enabling worker PGO restores full profiling (`max_fn_hits = 115,200`: `rotr32`, `ascii_lower=22,890`, `is_valid_hdr_name_byte=11,087`, `bytes_eq_str_ci=3,839`). Covered by `worker_functions_receive_pgo_generate_and_use_metadata`.
6. **Root-cause fix — `--pgo-use` CGU parity (`crates/slime-cli/src/commands/build/mod.rs:472-476`):** `!pgo_active` previously forced monolithic `cgu=1` on `--pgo-use` while baseline used `cgu=8`, causing `+29,616 B` (`+19.3%`) on `shop` and `+28,672 B` (`+8.59%`) on `order_service` **before** PGO even ran (`base_cgu1 -> nocpgo` was already `-3,760 B` / `-2.05%` on `shop` and `+1,488 B` / `+0.41%` on `order_service`). Switching `!pgo_active` to `!req.pgo_generate` preserves `cgu=8` on `--pgo-use` (`cgu.rs::define_to_declare` strips `!prof` cleanly on `declare` lines; `units.rs:100` hashes the full unit `.ll` text including `!prof`).

### Round 3 Verification (`iccorfuyowev01vwgdwy9`, `E2B_EXIT=0`, auto-killed)

```text
cargo clippy --locked -p slime-replay -p slime-llvm -p slime-cli --no-deps --all-targets -- -D warnings
  0 warnings, 0 errors (41.36s)
slime-replay::v007_request_replay:      7 passed; 0 failed (0.03s)
slime-llvm::b02_cgu_soundness:          6 passed; 0 failed (0.01s)
slime-llvm::h10_public_api_surface:     3 passed; 0 failed (0.03s)
slime-llvm::v04_pgo:                    5 passed; 0 failed (1.31s)
slime-llvm::v04_review_adversarial:     4 passed; 0 failed (0.11s)
slime-cli::v04_pgo_cli:                 1 passed; 0 failed (1.05s)
```

### Round 3 Size & Timing Ablation (`--day1-count 200 --day2-count 200 --rounds 7`, AB/BA)

| Mode | Service | Base -> Tuned Bytes | Size Delta | Day-2 Identical | Base -> Tuned Elapsed (ms) | Wall Faster | Base -> Tuned p50 (ms) | Base -> Tuned CPU (us/req) |
| --- | --- | ---: | ---: | :---: | ---: | ---: | ---: | ---: |
| `base_cgu1` (diag `irpaozi5zdzwl5ota49gv`, no PGO) | `shop` | `153,648` -> `183,264` | `+19.28%` | — | — | — | — | — |
| `base_cgu1` (diag `irpaozi5zdzwl5ota49gv`, no PGO) | `order_service` | `333,664` -> `362,336` | `+8.59%` | — | — | — | — | — |
| Slime PGO only (`cgu=8`, `iccorfuyowev01vwgdwy9`) | `shop` | `153,648` -> `153,344` | **`-0.20%`** | **YES** | `78.924` -> `80.382` | `-1.85%` | `0.216` -> `0.213` | `62.70` -> `62.70` |
| Slime PGO only (`cgu=8`, `iccorfuyowev01vwgdwy9`) | `order_service` | `333,664` -> `336,032` | **`+0.71%`** | **YES** | `331.414` -> `324.998` | `+1.94%` | `1.609` -> `1.601` | `1250.00` -> `1200.00` |
| Slime PGO + C-PGO (`cgu=8`, `c_pgo_profdata: "applied"`) | `shop` | `153,648` -> `157,440` | `+2.47%` | **YES** | `76.135` -> `78.394` | `-2.97%` | `0.213` -> `0.217` | `62.70` -> `62.70` |
| Slime PGO + C-PGO (`cgu=8`, `c_pgo_profdata: "applied"`) | `order_service` | `333,664` -> `343,128` | `+2.84%` | **YES** | `307.991` -> `307.913` | `+0.03%` | `1.531` -> `1.503` | `1250.00` -> `1250.00` |

Full SHA-256 hashes from Round 3 `run_v04_proof.py` (`iccorfuyowev01vwgdwy9`):
- `shop` base: `954e1ed87430516428d803d9ec922a501e0f7ac869e42f9190316e81ba93ba60`
- `shop` tuned: `42c0658b845aada9432a024b203bd1b4be1d7dd60f07686b5b4720dacba1b647`
- `shop` profile: `516a683a128835ac40fc3b519f87040f5f9fe058e26ed9482a1267e2fa4a00a7`
- `order_service` base: `b03bf178ad0dfd8cae301812c473f2ae2b2f489da1d864cd9a0ff5db69e004b9`
- `order_service` tuned: `3a8756bf35db8b215666e01ca6efc633fb38e5105aa24df63237e0404d8a2dbb`
- `order_service` profile: `6fec2a151b5bc98e37fa1dad624e3c575967e42a720e078e0787d2092f7a8e71`

### Honest Round 3 Status & Diagnostics
- **`<= 2%` binary growth:** **MET for Slime-native PGO (`-0.20%` `shop`, `+0.71%` `order_service`)** after fixing `build/mod.rs:473` CGU parity; `+2.47%` / `+2.84%` when Clang `-O3 -fprofile-instr-use` is applied to the C runtime (`+4,096 B` / `+7,096 B` residual from C-runtime inlining/unrolling).
- **`>= 10%` wall speedup target:** **NOT MET (`--missed`).** SQLite FULL `fsync` durability dominates request wall time on shared E2B Linux VMs (earlier pre-CGU-fix Round 3 run `ioj8qqymp8t7ivocjdcov` measured `shop` `+3.61%` wall / `+19.5%` bytes and `order_service` `-8.8%` wall / `+9.22%` bytes; `i7n6g7um1v3jto9optnj7` measured `shop` `-0.86%`/`-1.10%` and `order_service` `-0.95%`/`+0.97%` with `99.4 ms` vs `300.9 ms` host `fsync` swing).
- **Pre-existing / unrun notes:** `driver.rs` C-PGO `-fprofile-instr-{generate,use}` path runs on native Linux/macOS Clang when `clang_supports_instr_profile` succeeds; Windows/macOS Round 3 runs were not re-run. Note `pgo_order_path` (`linker_order_symbols`) derives names prior to `cgu` renaming (`__slime_cgu_<sym>`), so cross-unit symbols are silently skipped by `ld.lld` (non-cross-unit symbols remain ordered).
- **Killed E2B sandboxes (`slime-linux-x64-v2`):** `i98zn4or13px1iypl5pw7`, `ioj8qqymp8t7ivocjdcov`, `im23yl22grio3c2hqbk41`, `iwlljpsslhn2lvvrrvvfy`, `i7n6g7um1v3jto9optnj7`, `irpaozi5zdzwl5ota49gv`, `iccorfuyowev01vwgdwy9`.

## Round 4 Closure (`v0.1.0/fix/v04-cgu-order-and-cpgo` off Cand #3 `f5646d35`, E2B `slime-linux-x64-v2`)

### Changes Delivered (Zero C Lines, Zero `driver.rs` `-lm` Touches)
1. **CGU-renamed `pgo.order` mapping (`crates/slime-llvm/src/runtime/cgu.rs`, `crates/slime-cli/src/native_reuse/units.rs`, `crates/slime-llvm/src/profile/pgo.rs`, `crates/slime-llvm/src/driver.rs`):**
   - Added `cgu::PartitionedIr` and `cgu::partition_module_ir_with_renames` (preserving `partition_module_ir` signature verbatim).
   - `Units::compile` writes exact unquoted `orig\tmangled` pairs to `dir/cgu.renames` (removing stale files on single-unit / `llvm-split` fallbacks).
   - `driver.rs` computes `pgo.order` after `units.compile`, rewriting promoted internal symbols through `linker_order_symbols_with_renames` (plus safe ASCII identifier check and unit tests for collision disambiguation, `__pgo_val_` clones, Apple `_` prefix, and unsafe-char rejection).
   - **Measured coverage (`idpd6a1y7j9apthutzsd8`):** `shop` `34/37` matched in `unit*.o` (`31` `__slime_cgu_*` previously dropped silently by `ld.lld`); `order_service` `55/58` matched in `unit*.o` (`53` `__slime_cgu_*` previously dropped silently).
2. **C-PGO `-Os` optimization level (`crates/slime-llvm/src/driver.rs`):**
   - Per-object ablation (`idpd6a1y7j9apthutzsd8`, `ig2o6egqzm54vqnd7hxxd`) proved `-O3 -fprofile-instr-use` bloated C runtime `.text` (`slime_store.c` `+7.4..9.3 KB`, `slime_tasks.c` `+8.6 KB` via aggressive hot inlining: `bind_text` `21 -> 1,488 B`, `bind_i64` `22 -> 1,017 B`, `worker_main` `1,152 -> 4,549 B`, `slime_task_run_blocking_current` `202 -> 3,507 B`; total C `+9.3 KB` `shop` / `+11.7 KB` `order_service`), while `-mllvm -hot-callsite-threshold=275` failed to curb bloat (`194,040 B` / `396,776 B` unstripped) and `-O2` remained `+3.08%` on `order_service`.
   - Adding portable `"-Os"` to `pgo_c_flags` overrides `-O3` strictly on PGO-guided C runtime objects while keeping Slime LLVM IR at `-O3`, preserving PGSO shrinking (`rodata` `-3.2 KB` / `-7.7 KB`) and cutting `cpgo` C `.text` `-4.0 KB` / `-10.0 KB` vs baseline.

### Round 4 Verification (`ii5sdsnpghfaem6beftcb`, `ACTIVE=1/6`, `E2B_EXIT=0`, auto-killed)
- `cargo clippy --locked -p slime-llvm -p slime-cli --no-deps --all-targets -- -D warnings`: **0w/0e**
- `slime-llvm --lib pgo::tests`: **2/2 PASS**; `b02_cgu_soundness`: **6/6**; `h10_public_api_surface`: **3/3**; `v04_pgo`: **5/5**; `v04_review_adversarial`: **4/4**; `v04_pgo_cli`: **1/1**
- **Compiler binary SHA-256 (`target/release/slime`, no-LTO fast build):** `5d2012afe8c2ef54b895e23b4a45df85d24f057782710044ef8434f55b7c02c1`

### Round 4 Size & Timing (`--day1-count 200 --day2-count 200 --rounds 7`, AB/BA)

| Mode | Service | Base -> Tuned Bytes | Size Delta (`<= +2%`) | Day-2 Identical | Base -> Tuned Elapsed (ms) | Wall Faster | Base -> Tuned p50 (ms) | Base -> Tuned CPU (us/req) |
| --- | --- | ---: | ---: | :---: | ---: | ---: | ---: | ---: |
| Slime PGO + C-PGO (`-Os`, `c_pgo_profdata: "applied"`) | `shop` | `153,240` -> `148,648` | **`-3.00%`** | **YES** | `71.739` -> `74.161` | `-3.38%` | `0.185` -> `0.187` | `62.70` -> `62.70` |
| Slime PGO + C-PGO (`-Os`, `c_pgo_profdata: "applied"`) | `order_service` | `333,328` -> `336,000` | **`+0.80%`** | **YES** | `367.089` -> `343.191` | **`+6.51%`** (`+6.96%` rps) | `1.803` -> `1.688` | `1350.00` -> `1300.00` (`+3.70%`) |
| Slime PGO only (`cgu=8`, no `.profdata`) | `shop` | `153,240` -> `152,936` | **`-0.20%`** | **YES** | `69.639` -> `67.446` | `+3.15%` | `0.180` -> `0.177` | `31.35` -> `31.35` |
| Slime PGO only (`cgu=8`, no `.profdata`) | `order_service` | `333,328` -> `337,312` | **`+1.20%`** | **YES** | `334.890` -> `355.665` | `-6.20%` | `1.652` -> `1.758` | `1200.00` -> `1350.00` |

Full SHA-256 hashes from Round 4 `run_v04_proof.py` (`ii5sdsnpghfaem6beftcb`):
- `shop` base: `01a944467775fff409f168eb17bdcdf9ee6740b18925e22687ad27cc803eef4e`
- `shop` tuned: `574c11a3c7b6452120a3804e9c9ec1f4c1399c1ccd9c788086c2cc91c8821fc2`
- `shop` profile: `a731f9dc0365da4508ee4cd81bca6524a9354cb3df7fffccd3dddcbf0012c502`
- `order_service` base: `44df979c87d31218fd83cb9af992799527b19e02047fc61fe91aacd19c1bc6b4`
- `order_service` tuned: `b386659f6b2e2afa63aeaee13e1794128621c88b2de0bb0ecd9bb7ed2188b98e`
- `order_service` profile: `a056c4ac83e9689b259c3489b3275228873f1480f315865931e3494ea233d458`

### Honest Round 4 Status
- **`<= 2%` binary growth:** **MET for BOTH Slime-only PGO (`-0.20%` / `+1.20%`) AND Slime + C-PGO `-Os` (`-3.00%` / `+0.80%`).**
- **`>= 10%` wall speedup target:** **still `--missed`** (SQLite FULL `fsync` dominates wall time; `order_service` C-PGO improved `+0.03% -> +6.51%` wall / `+6.96%` rps / `+3.70%` CPU).
- **Killed E2B sandboxes (`slime-linux-x64-v2`):** `i3ffe62l9n8si41ob88ep`, `iml9ulx2tmhxq1dsy84ug`, `idpd6a1y7j9apthutzsd8`, `ig2o6egqzm54vqnd7hxxd`, `ii5sdsnpghfaem6beftcb`.

### Round 5 native archive target identity

This revision follows [PR #316](https://github.com/robzilla1738/slime/pull/316). The reviewer reproduced a missing target field at `458ab4f0` with the host requested implicitly. Record the compiler host when the caller leaves the native triple empty. An explicit triple is validated before use. Live and finalized SLMRUN02 archives share the same header writer.

On Apple Silicon, 23 tests passed across the five binaries below, including foreign-target rejection. The runtime contract check passed at the unchanged ceiling. The writer now reuses the existing live-file cleanup after successful publication and fails a zero-byte write instead of spinning. The speed target above remains open.

```sh
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/check_contracts.py --trusted-only
cargo test --locked --offline --no-fail-fast \
  -p slime-llvm --test v04_pgo --test v04_review_adversarial --test t14_native_record_link \
  -p slime-cli --test v04_pgo_cli --test t14b_cli_record_e2e -- --test-threads=1
git diff --check 6788a5b2 HEAD
```

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **`SLMRNG01` `target_triple` provenance (`crates/slime-replay/src/compact_ring.rs`):** added `pub target_triple: String` on `RingHeader`, optional `REC_TAG_META = 4` JSON frame (omitted when empty so existing v1 images stay byte-identical), shared `write_framed`, `CompactRingWriter::set_target_triple` (rejecting `> 256 B`), `CompactRingWriter::from_archive`, decoding in `recover_ring`, and propagation into `RecoveredRing::to_request_archive().header.target_triple`.
- **Confirmed on base:** `extract_slmrun01` (`crates/slime-llvm/src/profile/recording.rs:202-279`) already extracts real `slimerun.{kind_name}.{target_id}` event counts, and `SLMRUN02` already emits/validates `target_triple`.
- **Verified (`Darwin arm64`):** `slime-replay` `v04_w1d_ring_triple` **1/1**, `t02_compact_ring` **4/4**, `t02_review_adversarial` **12/12**; `slime-llvm` `v04_pgo` **5/5**; `clippy --no-deps -p slime-replay --lib --test v04_w1d_ring_triple -- -D warnings` **0w/0e**.
- **Still open:** `>= 10%` wall speedup / `A16 <= 2%` size bars on fsync-bound Order service & Shop, and live C runtime `SLMRNG01` `REC_TAG_META` emission.
