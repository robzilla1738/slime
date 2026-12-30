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

- **Target `>= 10%` speedup on BOTH Order service and Shop NOT YET MET on macOS ARM64 (`--missed`):**
  - Day-2 equivalence is **100% PASS** (every HTTP status, body, and final SQLite table dump identical).
  - `order_service` improved `+1.89%..+4.49%` wall (`+2.51%..+6.67%` CPU); `shop` measured `-3.73%..-4.65%` wall (`+1.47%..-9.35%` CPU) with `+16,416 B` (`+9.5%`) binary growth from expanded `inlinehint` / `specialize_hot_values` / `B03 Inline`.
  - Root causes for follow-up:
    1. Kernel SQLite FULL `fsync` durability and unprofiled C runtime objects (`slime_store.c`, `slime_cap_db.c`, `slime_cap_http.c`, `slime_net_v1.c`, `libsqlite3`) dominate request wall-clock time; Clang `-fprofile-instr-generate`/`-fprofile-instr-use` on the C runtime objects is not yet wired.
    2. `shop` `+16 KiB` code-size growth suggests `inline_hot_blocks=40`/`inline_hot_stmts=160` + unconditional `B03 Inline` should be tuned tighter (and measured with CPU-only / `warm_receipt` isolation on Linux x86-64 quiet hosts).
- **Controls:**
  - Failing controls verified: corrupted/truncated/non-monotonic `SLMRUN02`, `SLMRNG01` in `slime-llvm`, wrong target triple, tampered `.pgo` SHA-256, mutually exclusive/non-native/non-release CLI flags.
  - Passing controls verified: `PgoMode::Off` emits zero `__slime_pgo_` / `function_entry_count`; `v04_pgo` bit-exact IEEE-754 verification on `+0.0`, `-0.0`, and distinct NaN payloads; `shop` & `order_service` Day-2 HTTP + SQLite equivalence.
- **Unrun environments:** Linux x86-64 (ELF `.text.hot`/`.text.unlikely` + `ld.lld --symbol-ordering-file`) and Windows verification remain pending CI.
- **Pre-existing unrelated test failure:** `cli_command_goldens::every_command_has_golden_help_and_output` fails on `expand` (`memory_bytes` `25192 vs 10084`, matching `#1525`); `global_help_and_version_match_goldens` and `build` goldens pass.
- **Reproducible evidence path:** `python3 bench/v04_pgo/run_v04_proof.py --slime <slime-bin> --day1-count 200 --day2-count 200 --rounds 7`
