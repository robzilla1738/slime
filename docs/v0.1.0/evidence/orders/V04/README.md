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

*Additional honest notes:* `SLMRUN02` `RequestHeader` currently omits a `target_triple` field, so real `SLMRUN02`/recovered `SLMRNG01` recordings inherit `default_target_triple` unless a `target_triple` field is supplied. In Run A/B above (measured on R1 `20cfed04` before R2's clone-suppression fix), `shop` grew `+16,416 B` (`+9.5%`, exceeding `A16`'s `<= 2%` cap) and in Run C (Linux R2) `shop` grew `+26,832 B` (`+17.5%`). `shop_workload` sends 10 fresh orders followed by `count - 10` idempotent replays (`GET /orders/<id>`, `GET /state`, `GET /health`).
