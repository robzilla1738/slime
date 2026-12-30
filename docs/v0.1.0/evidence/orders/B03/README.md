# B03 Evidence — Make optimizer changes independently checkable

## Summary

Implemented a self-contained, zero-new-dependency MIR optimizer (`crates/slime-mir/src/opt/`), an independent solver-backed semantic equivalence verifier with deterministic differential fuzzing (`crates/slime-mir/src/opt_verify/`), reproducible SHA-256 profile identity for profile-guided optimization (`opt/profile.rs`), an LLVM-slice contract and flag scanner (`opt_verify/llvm_slice.rs`), a 300-fault planted-misoptimization attack suite (`b03_planted_faults.rs`), and real-app + LLVM-slice integration tests (`crates/slime-lower/tests/b03_*.rs`).

No edits were made to `Cargo.toml`, `Cargo.lock`, `tools/ci_perf_baseline.json`, `runtime/`, `slime-cli/`, `slime-llvm/`, `slime-cranelift/`, `slime-vm/`, or `slime-tasks/`. `crates/slime-mir/src/lib.rs` gained only two lines (`pub mod opt;` and `pub mod opt_verify;`).

## Environment & Scope

- Base commit: `origin/v0.1.0/integration` (`298ecf592e9aa420120437535fa36504b038c572`)
- Branch: `v0.1.0/work/B03-make-optimizer-changes-independently-che`
- Verification host: Linux x86-64 (`boat.dev`, `bx_ysp6rzbp`, isolated `/tmp/b03r2/repo`, `rustc 1.101.0`, `clang` LLVM 23, `Z3 4.8.12`)
- Local macOS ARM64 builds were not run (held per shared host policy).
- No perf-override env vars, no `unsafe`, no `.unwrap()` in library code, and no `strip = "symbols"` added.

## Deliverables

1. **Eight MIR optimization passes (`crates/slime-mir/src/opt/passes/`):**
   - `inline`: single-block non-recursive callee inlining under mode/PGO budgets, enforcing matching `is_fast_math`, execution-effect compatibility (`is_may_park`, `is_worker_blocking`, `is_no_alloc`, `is_real_time`), subset capabilities, empty cleanup tables, and no scoped borrows/drops/linear types.
   - `specialize`: bit-exact constant-argument specialization (`f32:0x...` / `f64:0x...` canonical lowercase 8/16-hex keys preserve `-0.0` vs `+0.0` and distinct NaN payloads) with exact non-trapping integer/bool constant folding and exhaustive write/borrow checks (including `CapabilityCall`, `Table*`, `Columns*` `dst`s).
   - `dead_store_elim`: cross-block backward liveness removing only pure, trap-free, unborrowed, non-drop plain-local assignments and `Nop`s while keeping all traps, `Print`, `WriteGlobal`, `Drop`, `Assert`, `Swap`, `CapabilityCall`, `trap_cleanup` live-in locals, and base places of `Subslice`/`Table*`/`Columns*` rvalues.
   - `bounds_elim`: exact `i128` forward interval fixed-point analysis (with loop widening and branch-edge narrowing, invalidated on borrows/swaps/calls/drops) rewriting proved non-overflowing `CheckedAdd`/`CheckedSub`/`CheckedMul` to `WrapAdd`/`WrapSub`/`WrapMul` and removing statically `true` or block-redundant `Assert`s (conservatively clearing `proved_asserts` on every statement outside `Nop`/`Print`/`WriteGlobal`/`Assert`).
   - `copy_removal`: forward block-local copy propagation for plain, unborrowed `Copy` locals plus `x = Copy(x)` self-copy removal.
   - `vectorize`: SLP-style straight-line `f32` lane packing (`Vec2`/`Vec3`/`Vec4` `VecAdd`/`VecSub`/`VecMul`/`VecDiv`) with zero reassociation and zero FMA contraction; disabled in `Size` mode and hot-only in `ProfileGuided` mode.
   - `fixed_size_alloc`: promotes small, non-escaping, non-loop, single-element (`count == 1`) `Copy` non-drop `Alloc`s into zero-initialized stack locals borrowed via `Rvalue::Borrow`.
   - `cold_outline`: outlines cold terminal trap/error blocks into private `__cold_outline_<fn>_<bb>` helpers while preserving exact `TrapCode` and ordered side effects.
2. **Build modes & reproducible profile identity (`crates/slime-mir/src/opt/profile.rs`):**
   - `OptMode::{None, Speed, Size, ProfileGuided(ProfileData)}`.
   - Pure-Rust FIPS 180-4 SHA-256 (verified against NIST vectors) over canonical length-prefixed `BTreeMap` records with zero timestamps or host paths.
   - Canonical text encode/decode rejects schema mismatches, duplicate keys, malformed lines, trailing garbage, non-canonical float hex keys (short, uppercase, signed), and any single-bit digest tampering.
   - `OptReport` preserves worst-case `FallbackTested` / `Rejected` verdicts across passes (later proved passes never overwrite earlier `FallbackTested` or `samples=0` outcomes) and emits Markdown/JSON linking mode, `profile_sha256`, per-pass timings, code growth ratios, proof counts, and fallback names with sample counts.
3. **Independent equivalence verifier (`crates/slime-mir/src/opt_verify/`):**
   - Shares zero helper code with `crate::opt`.
   - Checks contract/ABI/`is_pub`/`is_fast_math`/capability/cleanup metadata plus module-level duplicate names, `entry_points`, globals, structs, enums, and `user_drops` first.
   - Structural alpha-equivalence (`StructuralIdentical`).
   - Bit-precise path-sensitive symbolic execution + exact `i128` interval/overflow prover (`NativeSmtBitVec`) with strict IEEE-754 float handling, live ref/alias resolution (never caching borrow-time snapshots, propagating refs on copy/move, invalidating ref targets across calls), exhaustive collection/alloc operand encoding (zero wildcard operand drops), callee `heap`/`next_heap`/`global_epoch`/`effect_epoch`/`next_opaque` propagation, symbolic index projection encoding, cast-range interval bounds, and definite uninitialized-read detection.
   - Portable core SMT-LIB2 `BitVec` overflow encodings (`sign_extend`/`zero_extend`/`extract`, zero non-standard `bvsaddo`/`bvssubo`/`bvsmulo` ops) verified live on `Z3 4.8.12`.
   - Sound lockstep CFG simulation relation (`RelationalBisimulation`) for unbounded loops with heap-threaded `DerefRead`/`DerefWrite` + `fn_borrowed` clobbering, exhaustive collection/alloc operand encoding, single-block `Inline` fusion, `__cold_outline_*` expansion, `trap_cleanup` live-in propagation, and strict non-downgradeable `bisim::Mismatch` verdicts (fuzz `NoDiff` never converts a `bisim::Mismatch` into `EquivalentByFuzz`).
   - Clean-room bounded concrete differential fuzzer (`fuzz.rs`) with mixed-radix boundary Cartesian coverage and SplitMix64 randomness.
4. **LLVM-slice contract and flag scanner (`crates/slime-mir/src/opt_verify/llvm_slice.rs`):**
   - Contract/flag scanner (not full LLVM IR semantic equivalence validation): checks ABI signatures (normalizing non-ABI attributes after `)`), strict FP flags (`fast`, `nnan`, `ninf`, `nsz`, `arcp`, `reassoc`, `afn`, `contract`), `@llvm.fma.*`/`@llvm.fmuladd.*` intrinsics, drop-call retention, trap-call retention, and `nsw`/`nuw` count stability.

## Round 2 Fixes (all 17 `#1215` defects + latent `dead_store.rs` bug)

- **Verifier soundness (`sym.rs`, `bisim.rs`, `mod.rs`):** resolved all 7 live false-`Proved` cases (cross-block `&mut` deref via heap-threaded `DerefWrite` + `fn_borrowed` clobber, copied `&mut` ref tracking, live non-snapshot ref reads + call target invalidation, exhaustive `encode_other_rvalue`/`encode_other_stmt` operand & metadata encoding, callee `global_epoch`/`effect_epoch`/`next_opaque`/`next_heap`/`heap` propagation); stopped downgrading `bisim::Mismatch` to `EquivalentByFuzz`; added duplicate-fn, `entry_points`, and `is_pub` checks.
- **Report honesty, Z3, scanner, profile (`opt/mod.rs`, `smt.rs`, `llvm_slice.rs`, `profile.rs`):** stopped overwriting `FallbackTested` with later `Proved` verdicts (keeping `samples=0` worst-case honesty); replaced `bvsaddo`/`bvssubo`/`bvsmulo` with portable SMT-LIB2 core `BitVec` encodings verified on `Z3 4.8.12`; fixed `nnan` typo, added `afn`, `@llvm.fma.*`/`@llvm.fmuladd.*`, `trap_calls`, and `nsw`/`nuw` checks (with honest contract-scanner docs); enforced canonical lowercase 8/16-hex float keys.
- **Optimizer passes (`bounds_elim.rs`, `specialize.rs`, `inline.rs`, `dead_store.rs`):** allowlisted only `Nop`/`Print`/`WriteGlobal`/`Assert` to preserve `proved_asserts`; made `specialize::is_written` exhaustive (incl. `CapabilityCall`/`Table*`/`Columns*` `dst` and borrows); enforced `is_may_park`/`is_worker_blocking`/`is_no_alloc`/`is_real_time` in `inline`; kept `trap_cleanup` live-in locals live in `dead_store` (and fixed 10 missing container/base `place_reads` arms in `dead_store::rvalue_reads`, caught live on `order_service` once `#8` stopped masking `bisim::Mismatch`).

## Verification Commands & Results (Linux x86-64, `bx_ysp6rzbp`, `Z3 4.8.12`)

```bash
cargo test --locked --offline -p slime-mir
cargo test --locked --offline -p slime-lower --test b03_llvm_slices -- --nocapture
cargo test --locked --offline -p slime-lower --test b03_apps_equiv -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

- `slime-mir` full crate test suite (including `b03_opt_passes` 10/10, `b03_profile_pgo` 4/4, `b03_planted_faults` 1/1, and all pre-existing unit/integration/doc tests): **ALL PASS**.
  - `b03_opt_passes`: **10/10 passed** (`18.82s`) — includes all Round 2 regression tests covering ref aliasing, exhaustive collection/alloc operands, callee epochs, non-downgraded `bisim::Mismatch`, duplicate/`entry_points`/`is_pub`, live `Z3 4.8.12` portable overflow witnesses, `bounds_elim` assert clearing, `specialize` `CapabilityCall` `dst`, `inline` `is_may_park`/`is_real_time`, `dead_store` `trap_cleanup`, and fallback preservation across passes.
  - `b03_profile_pgo`: **4/4 passed** (`0.00s`) — includes rejection of non-canonical float hex keys (`f32:0x1`, `f32:0x0000000A`, `f32:0x+0000001`, etc.).
  - `b03_planted_faults`: **300/300 caught as `Mismatch`** (`2.53s`, **0 silent misses**, **0 false `Proved`**) across all 8 pass classes (`inline`: 38, `specialize`: 38, `dead_store_elim`: 38, `bounds_elim`: 38, `copy_removal`: 38, `vectorize`: 38, `fixed_size_alloc`: 36, `cold_outline`: 36).
- `slime-lower::b03_llvm_slices`: **2/2 passed** (`1.00s`) — `order_policy` (`4`/`4`), `dsp` (`4`/`4`), `particles` (`26`/`26`), `retain_filter` (`27`/`27`) for `O0` vs `B03+O3` and `O0` vs `Oz`, plus negative controls for `fast`, `nnan`, `afn`, `contract`, `@llvm.fma.f32`, deleted drop, deleted `@__slime_trap`, `nsw`/`nuw` drift, and ABI drift.
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors** (`50.88s`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.

## Real-App Equivalence & Per-Pass Cost / Code-Growth Report

From `b03_apps_equiv` (`speed`, `size`, and `profile-guided` across all 13 standalone compilable apps/benchmarks; **0 mismatches, 0 rejections**):

- **Final `speed` proof coverage: `243/246` (`98.78%`) proved equal, `3` unverified fallbacks (`samples=0`)** (exceeds `>= 95%` raised bar):
  - `B03_METHOD_COUNTS: {"FallbackTested(samples=0)": 3, "Proved(bisimulation)": 119, "Proved(native-smt-bv)": 32, "Proved(z3-smt2)": 1, "Unchanged": 91}`
  - Note: `order_service` (`34/34`), `slime_physics_widget` (`21/21`), `notes` (`110/112`), `relay` (`7/8`), and all remaining standalone apps/benchmarks passed with 0 mismatches.

Aggregated per-pass totals across all 3 modes (`speed` + `size` + `profile-guided`, 39 pipeline runs, debug build timing):

| Pass | Opt us | Verify us | Funcs Changed | Proved | Per-Pass Fallbacks | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `inline` | 24,663 | 472,459 | 56 | 729 | 0 | 0 |
| `specialize` | 3,798 | 301,323 | 18 | 720 | 9 | 0 |
| `dead_store_elim` | 479,210 | 172,079 | 12 | 738 | 0 | 0 |
| `bounds_elim` | 379,363 | 904,756 | 54 | 738 | 0 | 0 |
| `copy_removal` | 43,588 | 4,523,690 | 447 | 738 | 0 | 0 |
| `vectorize` | 16,322 | 294,332 | 18 | 738 | 0 | 0 |
| `fixed_size_alloc` | 22,547 | 21,968 | 0 | 738 | 0 | 0 |
| `cold_outline` | 2,344 | 19,563 | 0 | 738 | 0 | 0 |

Sample `speed` code-growth snapshots (`stmts` / `blocks` / `growth`):

- `apps/order_service/src/lib.slime`: `inline` `1.0061x` (`847 -> 855`)
- `apps/notes/src/notes.slime`: `inline` `1.0141x` (`4134 -> 4219`), `specialize` `1.0020x` (`4219 -> 4226`, `1909 -> 1914` blocks), `dead_store_elim` `0.9985x` (`4226 -> 4217`), `vectorize` `1.0005x` (`4217 -> 4220`)
- `apps/notes/src/editor.slime`: `inline` `1.0084x` (`613 -> 621`), `dead_store_elim` `0.9927x` (`621 -> 614`), `vectorize` `1.0031x` (`614 -> 617`)
- `apps/fluid/fluid.slime`: `inline` `1.1912x` (`247 -> 299`), `vectorize` `1.0741x` (`299 -> 323`)
- `apps/atlas/atlas.slime`: `inline` `1.1220x` (`1155 -> 1322`)

## Honest Disclosures & Remaining Open Gaps

- **3 unverified `specialize` fallbacks (`samples=0`, 9 per-pass occurrences across 3 modes):**
  - `apps/notes/src/notes.slime::TextBoxState_handle_key` (`samples=0; outside exact acyclic symbolic fragment; bisim: block 59 callee differs; fuzz: parameter types outside concrete fuzzer domain`)
  - `apps/notes/src/notes.slime::TextBoxState_move_up` (`samples=0; outside exact acyclic symbolic fragment; bisim: block 5 callee differs; fuzz: parameter types outside concrete fuzzer domain`)
  - `apps/relay/relay.slime::sail` (`samples=0; outside exact acyclic symbolic fragment; bisim: block 53 callee differs; fuzz: parameter types outside concrete fuzzer domain`)
  - These 3 functions are **neither proved nor fuzzed** (`samples=0`) because `specialize` redirected calls to `__spec_*` helpers inside looping callers whose parameter types are outside the concrete fuzzer domain; `opt/mod.rs` now preserves their `FallbackTested(samples=0)` verdict across all later passes instead of hiding them behind `copy_removal`.
- **Standalone multi-file skips (9 files):** `apps/slime_shop/src/lib.slime`, `apps/slimecsv/{aggregate,scan,output}.slime`, `apps/slimegrep/{regex,search}.slime`, and `apps/slimejq/{numbers,query,render}.slime` require multi-file package resolution and were skipped cleanly by the single-file `compile_to_mir_with_profile` harness.
- **Passes with 0 real-app rewrites:** `fixed_size_alloc` and `cold_outline` had 0 eligible sites in those 13 standalone apps; both are exercised and proved equal in `b03_opt_passes` and attacked by 36 planted faults each in `b03_planted_faults`.
- **CLI wiring intentionally deferred:** `slime-cli` was left untouched to stay disjoint from active `T04` golden/help edits and keep `tools/ci_perf_baseline.json` unchanged; the full optimizer, PGO identity, and verifier APIs live in `slime_mir::{opt, opt_verify}`.
- **LLVM-to-machine-code & cross-OS gaps:** `llvm_slice.rs` is a contract and flag scanner (not full IR body equivalence validation; e.g., replacing `ret i32 %a` with `ret i32 0` without violating ABI/FP/drop/trap/`nsw`/`nuw` requires Alive2). Full Alive2 nightly runs, end-to-end `A01`/`A03`/`A08`/`A15`-`A19`/`A33` benchmark campaigns, and non-Linux hosts remain open outside this Linux x86-64 order verification.
