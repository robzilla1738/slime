# B03 Evidence — Make optimizer changes independently checkable

## Summary

Implemented a self-contained, zero-new-dependency MIR optimizer (`crates/slime-mir/src/opt/`), an independent solver-backed semantic equivalence verifier with deterministic differential fuzzing (`crates/slime-mir/src/opt_verify/`), reproducible SHA-256 profile identity for profile-guided optimization (`opt/profile.rs`), an LLVM-slice contract verifier (`opt_verify/llvm_slice.rs`), a 300-fault planted-misoptimization attack suite (`b03_planted_faults.rs`), and real-app + LLVM-slice integration tests (`crates/slime-lower/tests/b03_*.rs`).

No edits were made to `Cargo.toml`, `Cargo.lock`, `tools/ci_perf_baseline.json`, `runtime/`, `slime-cli/`, `slime-llvm/`, `slime-cranelift/`, `slime-vm/`, or `slime-tasks/`. `crates/slime-mir/src/lib.rs` gained only two lines (`pub mod opt;` and `pub mod opt_verify;`).

## Environment & Scope

- Base commit: `origin/v0.1.0/integration` (`298ecf592e9aa420120437535fa36504b038c572`)
- Branch: `v0.1.0/work/B03-make-optimizer-changes-independently-che`
- Verification host: Linux x86-64 (`boat.dev`, `bx_ysp6rzbp`, isolated `/tmp/b03/repo`, `rustc 1.101.0`, `clang` LLVM 23, `Z3 4.8.12`)
- Local macOS ARM64 builds were not run (held per shared host policy).
- No perf-override env vars, no `unsafe`, no `.unwrap()` in library code, and no `strip = "symbols"` added.

## Deliverables

1. **Eight MIR optimization passes (`crates/slime-mir/src/opt/passes/`):**
   - `inline`: single-block non-recursive callee inlining under mode/PGO budgets, enforcing matching `is_fast_math`, subset capabilities, empty cleanup tables, and no scoped borrows/drops/linear types.
   - `specialize`: bit-exact constant-argument specialization (`f32:0x...` / `f64:0x...` keys preserve `-0.0` vs `+0.0` and distinct NaN payloads) with exact non-trapping integer/bool constant folding.
   - `dead_store_elim`: cross-block backward liveness removing only pure, trap-free, unborrowed, non-drop plain-local assignments and `Nop`s while keeping all traps, `Print`, `WriteGlobal`, `Drop`, `Assert`, `Swap`, and `CapabilityCall` effects.
   - `bounds_elim`: exact `i128` forward interval fixed-point analysis (with loop widening and branch-edge narrowing, invalidated on borrows/swaps/calls/drops) rewriting proved non-overflowing `CheckedAdd`/`CheckedSub`/`CheckedMul` to `WrapAdd`/`WrapSub`/`WrapMul` and removing statically `true` or block-redundant `Assert`s.
   - `copy_removal`: forward block-local copy propagation for plain, unborrowed `Copy` locals plus `x = Copy(x)` self-copy removal.
   - `vectorize`: SLP-style straight-line `f32` lane packing (`Vec2`/`Vec3`/`Vec4` `VecAdd`/`VecSub`/`VecMul`/`VecDiv`) with zero reassociation and zero FMA contraction; disabled in `Size` mode and hot-only in `ProfileGuided` mode.
   - `fixed_size_alloc`: promotes small, non-escaping, non-loop, single-element (`count == 1`) `Copy` non-drop `Alloc`s into zero-initialized stack locals borrowed via `Rvalue::Borrow`.
   - `cold_outline`: outlines cold terminal trap/error blocks into private `__cold_outline_<fn>_<bb>` helpers while preserving exact `TrapCode` and ordered side effects.
2. **Build modes & reproducible profile identity (`crates/slime-mir/src/opt/profile.rs`):**
   - `OptMode::{None, Speed, Size, ProfileGuided(ProfileData)}`.
   - Pure-Rust FIPS 180-4 SHA-256 (verified against NIST vectors) over canonical length-prefixed `BTreeMap` records with zero timestamps or host paths.
   - Canonical text encode/decode rejects schema mismatches, duplicate keys, malformed lines, trailing garbage, and any single-bit digest tampering.
   - `OptReport` emits Markdown and JSON linking mode, `profile_sha256`, per-pass timings, code growth ratios, proof counts, and fallback names.
3. **Independent equivalence verifier (`crates/slime-mir/src/opt_verify/`):**
   - Shares zero helper code with `crate::opt`.
   - Checks contract/ABI/`is_fast_math`/capability/cleanup metadata and module-level globals/structs/enums/user drops first.
   - Structural alpha-equivalence (`StructuralIdentical`).
   - Bit-precise path-sensitive symbolic execution + exact `i128` interval/overflow prover (`NativeSmtBitVec`) with strict IEEE-754 float handling (never folds `x + 0.0`, `x - x`, `x * 0.0`, `x == x`, reassociation, or FMA).
   - Symbolic index projection encoding (resolves `Projection::Index` to symbolic `SymId`, never raw `LocalId`), cast-range interval bounds (`U32ToU64`, `I32ToI64`, etc.), and definite uninitialized-read detection.
   - Optional SMT-LIB2 rendering and external `z3` escalation (`Z3Smt2`) when `z3`/`SLIME_Z3_BIN` is present.
   - Sound lockstep CFG simulation relation (`RelationalBisimulation`) for unbounded loops, including single-block `Inline` fusion and `__cold_outline_*` expansion plus block-entry `SymId -> Interval` preservation.
   - Clean-room bounded concrete differential fuzzer (`fuzz.rs`) with mixed-radix boundary Cartesian coverage (incl. `MIN`, `MAX`, `±0.0`, `±Inf`, quiet/negative NaNs, subnormals) and SplitMix64 randomness.
4. **LLVM-slice equivalence checker (`crates/slime-mir/src/opt_verify/llvm_slice.rs`):**
   - Checks ABI signatures (normalizing non-ABI attributes after `)`) plus strict FP rules (no unauthorized `fast`/`nnans`/`ninf`/`nsz`/`arcp`/`reassoc`/`contract` flags outside `@fast_math`) and drop-call retention across emitted LLVM IR slices.

## Verification Commands & Results (Linux x86-64, `bx_ysp6rzbp`)

```bash
cargo test --locked --offline -p slime-mir
cargo test --locked --offline -p slime-lower --test b03_llvm_slices -- --nocapture
cargo test --locked --offline -p slime-lower --test b03_apps_equiv -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
```

- `slime-mir` full crate test suite (including `b03_opt_passes` 7/7, `b03_profile_pgo` 4/4, `b03_planted_faults` 1/1, and all pre-existing unit/integration/doc tests): **ALL PASS** (zero regressions).
  - `b03_opt_passes`: **7/7 passed** (`0.04s`) — verifies every single one of the 8 passes transforms its target fixture, proves equivalence, keeps traps/`Print`/`-0.0` vs `+0.0` distinct, emits valid SMT-LIB2, and catches an isolated unsound rewrite.
  - `b03_profile_pgo`: **4/4 passed** (`0.00s`) — NIST SHA-256 vectors, insertion-order reproducibility, text round-trip, tamper/duplicate/version/trailing rejection, bit-exact float constant keys, and mode-bound `profile_identity`.
  - `b03_planted_faults`: **300/300 caught as `Mismatch`** (`2.63s`, **0 silent misses**, **0 false `Proved`**) across all 8 pass classes (`inline`: 38, `specialize`: 38, `dead_store_elim`: 38, `bounds_elim`: 38, `copy_removal`: 38, `vectorize`: 38, `fixed_size_alloc`: 36, `cold_outline`: 36).
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`: **0 warnings, 0 errors** (`31.68s`).
- `bash tools/check_docs_codeblocks.sh`: `OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)`.
- `slime-lower::b03_llvm_slices`: **2/2 passed** (`0.67s`):
  - `bench/slime/order_policy.slime`: `O0` vs `B03+O3` (`4` slices), `O0` vs `Oz` (`4` slices) — OK
  - `bench/slime/dsp.slime`: `O0` vs `B03+O3` (`4` slices), `O0` vs `Oz` (`4` slices) — OK
  - `bench/slime/particles.slime`: `O0` vs `B03+O3` (`26` slices), `O0` vs `Oz` (`26` slices) — OK
  - `bench/slime/retain_filter.slime`: `O0` vs `B03+O3` (`27` slices), `O0` vs `Oz` (`27` slices) — OK
  - Failing controls: caught planted `fast`, `contract`, deleted drop call, and ABI return-type drift; allowed `fast` when explicitly opted in.

## Real-App Equivalence & Per-Pass Cost / Code-Growth Report

From `b03_apps_equiv` (`speed`, `size`, and `profile-guided` across all 13 standalone compilable apps/benchmarks; 0 mismatches, 0 rejections):

- **Final `speed` proof coverage: `246/246` (`100.00%`) proved equal, `0` fallbacks** (exceeds `>= 95%` raised bar):
  - `apps/order_service/src/lib.slime`: `34/34` (`100.00%`)
  - `apps/slime_physics_widget/lib.slime`: `21/21` (`100.00%`)
  - `apps/slime_editor/highlight.slime`: `8/8` (`100.00%`)
  - `apps/notes/src/notes.slime`: `112/112` (`100.00%`)
  - `apps/notes/src/editor.slime`: `21/21` (`100.00%`)
  - `apps/orbit/orbit.slime`: `2/2` (`100.00%`)
  - `apps/fluid/fluid.slime`: `4/4` (`100.00%`)
  - `apps/atlas/atlas.slime`: `23/23` (`100.00%`)
  - `apps/relay/relay.slime`: `8/8` (`100.00%`)
  - `bench/slime/dsp.slime`: `3/3` (`100.00%`)
  - `bench/slime/order_policy.slime`: `3/3` (`100.00%`)
  - `bench/slime/particles.slime`: `3/3` (`100.00%`)
  - `bench/slime/retain_filter.slime`: `4/4` (`100.00%`)

Aggregated per-pass totals across all 3 modes (`speed` + `size` + `profile-guided`, 39 pipeline runs, debug build timing):

| Pass | Opt us | Verify us | Funcs Changed | Proved | Per-Pass Fallbacks | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `inline` | 25,377 | 685,098 | 67 | 729 | 0 | 0 |
| `specialize` | 3,687 | 303,429 | 18 | 720 | 9 | 0 |
| `dead_store_elim` | 446,635 | 256,552 | 27 | 738 | 0 | 0 |
| `bounds_elim` | 367,105 | 900,930 | 54 | 738 | 0 | 0 |
| `copy_removal` | 41,783 | 4,506,614 | 447 | 738 | 0 | 0 |
| `vectorize` | 15,128 | 334,022 | 18 | 738 | 0 | 0 |
| `fixed_size_alloc` | 20,399 | 19,743 | 0 | 738 | 0 | 0 |
| `cold_outline` | 2,088 | 17,617 | 0 | 738 | 0 | 0 |

Sample `speed` code-growth snapshots (`stmts` / `blocks` / `growth`):

- `apps/order_service/src/lib.slime`: `inline` `1.0061x` (`847 -> 855`), `dead_store_elim` `0.9902x` (`855 -> 842`)
- `apps/notes/src/notes.slime`: `inline` `1.0141x` (`4134 -> 4219`), `specialize` `1.0020x` (`4219 -> 4226`, `1909 -> 1914` blocks), `dead_store_elim` `0.9985x` (`4226 -> 4217`), `vectorize` `1.0005x` (`4217 -> 4220`)
- `apps/fluid/fluid.slime`: `inline` `1.1912x` (`247 -> 299`), `vectorize` `1.0741x` (`299 -> 323`)
- `apps/atlas/atlas.slime`: `inline` `1.2126x` (`1155 -> 1446`), `vectorize` `1.0199x` (`1446 -> 1479`)
- `bench/slime/particles.slime`: `inline` `1.5455x` (`134 -> 230`)
- `bench/slime/retain_filter.slime`: `inline` `1.7680x` (`99 -> 195`)

## Honest Disclosures & Remaining Open Gaps

- **Per-pass `specialize` fallbacks (9 across 3 modes):** On `apps/notes/src/notes.slime` (2 functions per mode) and `apps/relay/relay.slime` (1 function per mode), `specialize` created specialized callees called from looping callers; `sym` skipped loops and `bisim` did not expand specialized callees inside loops, so those 3 sites fell back to deterministic differential fuzzing (0 mismatches). The final `speed` outcome table still achieved `246/246` (`100.00%`) proved equal.
- **Standalone multi-file skips (9 files):** `apps/slime_shop/src/lib.slime`, `apps/slimecsv/{aggregate,scan,output}.slime`, `apps/slimegrep/{regex,search}.slime`, and `apps/slimejq/{numbers,query,render}.slime` require multi-file package resolution and were skipped cleanly by the single-file `compile_to_mir_with_profile` harness.
- **Passes with 0 real-app rewrites:** `fixed_size_alloc` and `cold_outline` had 0 eligible sites in those 13 standalone apps; both are exercised and proved equal in `b03_opt_passes` and attacked by 36 planted faults each in `b03_planted_faults`.
- **CLI wiring intentionally deferred:** `slime-cli` was left untouched to stay disjoint from active `T04` golden/help edits and keep `tools/ci_perf_baseline.json` unchanged; the full optimizer, PGO identity, and verifier APIs live in `slime_mir::{opt, opt_verify}`.
- **LLVM-to-machine-code & cross-OS gaps:** `llvm_slice.rs` verifies pre-clang LLVM IR slices handed to LLVM (`-O0` vs `B03+O3` / `Oz`); full LLVM-IR-to-machine-code translation validation (e.g. Alive2 nightly runs), end-to-end `A01`/`A03`/`A08`/`A15`-`A19`/`A33` benchmark campaigns, and non-Linux hosts remain open outside this Linux x86-64 order verification.
