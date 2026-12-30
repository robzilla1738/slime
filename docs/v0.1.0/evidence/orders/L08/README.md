# L08 Evidence · Make compile-time code predictable

- **Work order:** `docs/v0.1.0/work/L08.md`
- **Branch:** `v0.1.0/work/L08-make-compile-time-code-predictable`
- **Base commit (`origin/v0.1.0/integration`):** `24f28042` (merged `P02` `c1e77ac7`, `L11` `35341d32`, `L09` `115b7d6b`, `D03` `9b0c4cab`, `G01` `bd814341`, and `S03` PR #86 `03bd65e1`)
- **Proof-first failing commit:** `58941d41` (`crates/slime-lower/tests/l08_comptime_gaps.rs`)
- **Host / toolchain:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `node v26.15.1`, `Python 3.15.3`
- **Applicable scorecard rows:** `A01`, `A02`, `A03`, `A04`, `A14`, `A17`

## Summary of Changes

1. **Pure VM compile-time evaluator (`crates/slime-lower/src/comptime_eval.rs`, `comptime_layout.rs`):**
   - Runs ordinary effect-free Slime MIR on `slime_vm::Vm` with `NullCapabilities`.
   - Enforces budgets (`COMPTIME_STEP_BUDGET = 1_000_000`, `COMPTIME_MAX_DEPTH = 64`, `COMPTIME_MEMORY_BUDGET_BYTES = 16 MiB`, `COMPTIME_MAX_OUTPUT_BYTES = 1 MiB`) and finite frame/recursion traces (`E0313`).
   - Rejects direct and transitive `extern "c"`, `ExternCall`, `NetWait`, `Task*`, `ParForReduce`, `Atomic*`, `Chan*`, `Lock*`, `CapabilityCall`, `Print`, and `WriteGlobal`.
   - Dependency-free FIPS 180-4 `Sha256` content-addressed cache (512-entry bounded FIFO) keyed strictly on reachable functions/types normalized by name, target pointer width (`W32`/`W64`), and SHA-256 hashes of manifest-declared `resources`. Reordering unrelated declarations leaves cache keys unchanged.
   - Exhaustive AST `embed(...)` walker (including `FormatString`, `ArrayRepeat`, `For`, `MapLit`, `EnumShorthand`, `Provide`, `Range`, `Assert`, `Yield`) run **before** `slime-check` to eliminate existence-oracle probing, with `./` normalization and `validate_embed_path` traversal blocking.
   - Target-width `usize` validation (`W32` refuses values `> u32::MAX` for web builds, never host width).
   - Bit-exact IEEE-754 float formatting (`f32.from_bits`/`f64.from_bits` for `-0.0`, `NaN`, `±inf`).
   - Target CPU (`slime-interop`) and GPU `std140` (`slime-gpu`) layout reflection (`offset`, `size`, `align`, `gpu_offset`, `gpu_size`, `gpu_align`, `is_pub`).

2. **`comptime { ... }` blocks and `HirVariant.attrs` (`slime-syntax`, `slime-hir`, `slime-check`, `slime-lower/src/{comptime.rs,comptime_block.rs}`, `slime-db`, `slime-mir`):**
   - Added `ReflectKind::Block` reusing `ExprKind::ComptimeFor` / `HirExprKind::ComptimeFor` so all AST/HIR traversal passes handle `comptime { ... }` uniformly, with formatting round-trip in `slime-syntax/src/format/expr.rs`.
   - Added `HirVariant.attrs: ValidatedAttrs` and variant-attribute hashing in `slime-db/src/hash.rs` (`variant:Enum.Variant` projection invalidates selectively when `@copy` or other attrs change).
   - Evaluates `comptime { ... }` on `slime-vm` with forward-reference body lowering fixpoint, zero synthetic `__slime_comptime_*` functions leaked into emitted MIR, runtime local capture rejection (`E0313`), manifest `resources` enforcement via `with_declared_resources`, and bit-exact materialization back to MIR (`Unit`, scalars, IEEE-754 floats, `Vec2`/`Vec3`/`Vec4`/`Mat4`, `Tuple`, `Array`, `Struct`, `Enum`, `Table`).
   - Added `Module::comptime_origins` and `Module::comptime_stats` in `slime-mir/src/ops/module.rs` (updated `slime-cli/src/native_reuse.rs`).
   - Added `invalidate_comptime_dependents` in `slime-db/src/db.rs` so editing a pure callee's body invalidates transitive `comptime { ... }` callers (verified `computed()` updates `14 -> 21`, never stale) while keeping unrelated definitions cached.

3. **Pure `derive fn` / `@derive_fn` expander & `slime expand` CLI (`crates/slime-lower/src/{expand.rs,derive_prelude.slime}`, `slime-hir/src/attrs.rs`, `slime-pkg/src/compile.rs`, `slime-cli/src/commands/expand/mod.rs`):**
   - Accepts both contextual `derive fn name(info: TypeInfo) -> Items` (`slime-syntax/src/forms/item/mod.rs`) and `@derive_fn`.
   - Pure Slime schema/builder prelude (`FieldInfo`, `VariantInfo`, `TypeInfo`, `ParamSpec`, `FieldSpec`, `VariantSpec`, `ItemSpec`, `Items`, `item_fn`, `item_method`, `item_const`, `item_struct`, `item_enum`, `hyg`, and typed template helpers `lines_for_fields`, `lines_for_variants`, `add_methods_for_fields`), loaded only when a file uses custom derives.
   - Collision-proof hygiene (`_h_<tag>_` checked against source identifiers), duplicate top-level/method collision rejection, cycle and `max_depth` detection with full ancestry trace, `max_output_bytes` cap, deterministic `(target_name, derive_name)` expansion order, exact formatted origin byte spans, and declaration/field-blaming diagnostic remapping (`remap_expanded_diagnostics`).
   - Wired into `slime-lower::compile_source_for_target_with_edition`, `SlimeDb::check_once`, and `slime-pkg::compile_graph_inner` (enforcing `slime.toml` `resources` and remapping diagnostics to original package `FileId`s).
   - Added `slime expand <file> [--target native|web] [--origins] [--sizes] [--json] [--out FILE]`, auto-discovered by `crates/slime-cli/build.rs`.

4. **Module sizing & release compiler size hygiene:**
   - Split `comptime.rs` (`1,101` lines) + `comptime_block.rs` (`834` lines) and `comptime_eval.rs` (`1,405` lines) + `comptime_layout.rs` (`329` lines) so every added/grown L08 file stays under `1,500` lines.
   - Eliminated `Debug`-format hashing of `Statement`/`Rvalue`/`MirIntrinsic`, replaced 3 `quicksort` monomorphizations with compact insertion sort / `BTreeMap`, replaced `write!("{b:02x}")` in `Sha256::finish_hex` with a hex table loop, and added `#[inline(never)]` boundaries so release `compiler_bytes` stays under `+1.00%`.

## Failing-First Proof vs Passing Controls

On unmodified `24f28042` (`58941d41`), `crates/slime-lower/tests/l08_comptime_gaps.rs` recorded:
- **1 passing control:** `control_existing_comptime_for_reflection_passes`
- **4 failing gaps:** `gap_comptime_block_eval_not_supported_yet`, `gap_layout_reflection_properties_missing`, `gap_comptime_if_index_and_variant_attrs_missing`, `gap_derive_fn_not_supported_yet`

After Phase 1 + Phase 2, all **5/5** pass in `l08_comptime_gaps.rs`.

## Verification Commands & Results

```bash
export PATH="/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/rustup/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test l08_comptime_gaps --test l08_comptime_and_derives --test l08_comptime_blocks --test t09_comptime_parity
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --test l08_package_derives --test p02_safety
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-db --test l08_comptime_invalidation --test t09_comptime_db_bench
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l08_expand_cli
```

Results (macOS ARM64):
- `slime-lower::l08_comptime_gaps`: **5/5 ok** (`0.01s`)
- `slime-lower::l08_comptime_and_derives`: **9/9 ok** (`1.49s` — all 5 pure derives eq/JSON/SQL/CLI/state machine across VM/JIT/native, GPU layout reflection across VM/JIT/native/wasm32, bad-field blame, recursive cycle/depth trace, hygiene/collisions, forbidden effects + step/depth/memory/output limits, VM LUT/parser/units/asset caching/`W32`/`W64` `usize`, typed templates + `embed()` AST bypass guards, reorder byte stability)
- `slime-lower::l08_comptime_blocks`: **3/3 ok** (`0.71s` — forward ref, LUT, parser table, unit speed, `-0.0` bit parity across VM, Cranelift JIT, native LLVM `-O3`, and wasm32 IR/compile; literal `E0319` + computed `E0313` `W32` `usize` rejection; runtime local capture, transitive `println`, step budget, depth trace, undeclared embed; `fmt` round-trip)
- `slime-lower::t09_comptime_parity`: **3/3 ok** (`19.97s`)
- `slime-lower::{d03_proof, g01_compute_graph, scoped_collections, value_ergonomics}`: **27/27 ok** (pre-size-trim run on `87a515d1`)
- `slime-pkg::l08_package_derives`: **4/4 ok** (`0.03s` — declared resource read + invalidation, undeclared resource `E0313` in both `@derive_fn` and `comptime { ... }`, bad-field remap to original `SourceMap` `FileId`)
- `slime-pkg::p02_safety`: **16/16 ok** (`2.57s`)
- `slime-pkg::{modules, pkg_suite}`: **34/34 ok** (pre-size-trim run on `87a515d1`)
- `slime-db::l08_comptime_invalidation`: **1/1 ok** (`0.01s` — variant `@copy` projection hash isolation, `fn:computed` invalidated `14 -> 21`, `fn:unrelated` reused)
- `slime-db::t09_comptime_db_bench`: **1/1 ok** (`0.65s`)
- `slime-db::embedded_inputs`: **2/2 ok** (pre-size-trim run on `87a515d1`)
- `slime-cli::l08_expand_cli`: **2/2 ok** (`3.96s` — standalone `slime expand` for `derive_eq` and all 5 derives passing `fmt --check`, `check`, and `run`, plus `--origins`, `--sizes`, `--json`, and `slime check --json` bad-field blame)
- `slime-cli::{cli_registry_contract, package_assets}`: **5/5 ok** (pre-size-trim run on `87a515d1`)

Workspace checks:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check origin/v0.1.0/integration..HEAD
```

- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings** (after `type PendingDerive` alias in `expand.rs`)
- `bash tools/check_docs_codeblocks.sh`: **94/94 ok**
- `swarm.py verify --against origin/v0.1.0/integration`: **clean**
- `git diff --check origin/v0.1.0/integration..HEAD`: **clean**

## Paired Equal-Length-Path Release Size & Speed Guard

Compared `origin/v0.1.0/integration` (`03bd65e1`) vs L08 (`a456a33b` code, `slime-base-L08` vs `slime-v100-L08`, both 45-character paths) with zero `SLIME_PERF_OVERRIDE`:

```bash
python3 tools/ci_perf_guard.py --slime target/release/slime --out base_perf.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline base_perf.json --out head_perf.json --max-growth-pct 2
```

| Metric | Base (`03bd65e1`) | L08 | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,399,328` | `31,712,608` | **`+313,280 B (+0.998%)`** |
| `dispatch.binary_bytes` | `138,712` | `138,712` | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` | `29,033` | **`+0.000%`** |
| `hello.binary_bytes` | `33,528` | `33,528` | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072` | `290,072` | **`+0.000%`** |
| `order_service.cache_bytes` | `158,364` | `158,364` | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` | `172,312` | **`+0.000%`** |
| `shop.cache_bytes` | `45,052` | `45,052` | **`+0.000%`** |
| `dispatch.release_build_ms` | `2,282.84` | `849.95` | `-62.768%` |
| `order_service.release_build_ms` | `1,804.80` | `1,714.88` | `-4.982%` |
| `shop.release_build_ms` | `981.99` | `878.58` | `-10.531%` |

Interleaved min-of-5 `check_ms` (paired 45-char checkouts, concurrent host load):
- `hello`: `5.64 ms -> 5.43 ms` (`-3.61%`)
- `dispatch`: `14.70 ms -> 14.58 ms` (`-0.79%`)
- `order_service`: `27.61 ms -> 27.70 ms` (`+0.33%`)
- `shop`: `15.79 ms -> 16.50 ms` (`+4.51%`, `0.71 ms` jitter on shared host; `-3.127%` in `ci_perf_guard`)

## Disclosed Risks & Remaining Scope

- **Non-root submodules in `slime-pkg`:** `expand_packages_if_needed` expands each package's `entry_source`; custom `@derive(...)` inside `mod foo;` child files is not yet expanded automatically.
- **Generic struct layout reflection:** `compute_decl_layout` currently computes layout for concrete struct definitions (passes empty `t_args` to `ty_to_gpu_layout_ty`).
- **Missing `embed(...)` inside `comptime { ... }` without manifest:** `slime-check` reports `E0333` when the file does not exist on disk before `lower_comptime_block` checks `declared_resources`; when the file exists on disk (tested in `slime-pkg::l08_package_derives`), `lower_comptime_block` rejects undeclared reads with `E0313`.
- **Single-file `slime expand` syntax for `derive fn`:** `slime expand` and `expand_source` emit standalone code without `@derive_fn` or custom `@derive(...)`; `slime fmt` prints `derive fn` as `@derive_fn fn` (both parse identically).
- **Platform / CI coverage:** Verified locally on macOS ARM64 (`vm`, Cranelift JIT, native LLVM `-O2`/`-O3`, and freestanding `wasm32` IR/compile). Linux x86-64, Windows, and quiet-machine timing reruns remain unrun in this PR.
- **Unchanged compatibility surfaces:** Built-in `@derive(Clone, PartialEq)` and `slime-cli/src/specializations.rs` JSON schema remain intact; normal `embed("path")` outside `comptime`/`@derive_fn` remains unchanged for existing tests.
- **Cleanup:** Temporary equal-length baseline worktree and `target/` removed prior to submission.
