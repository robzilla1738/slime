# L08 Evidence · Make compile-time code predictable

- **Work order:** `docs/v0.1.0/work/L08.md`
- **Branch:** `v0.1.0/work/L08-make-compile-time-code-predictable` (PR #93)
- **Base commit (`origin/v0.1.0/integration`):** `24f28042` (merged `P02` `c1e77ac7`, `L11` `35341d32`, `L09` `115b7d6b`, `D03` `9b0c4cab`, `G01` `bd814341`, `S03` `03bd65e1`, `G04` `9f261b4d`, `G05` `24c3bf17`, `L13` `4e25d22d`, `G02` `d2ec94b2`, and `L10` `d6a732fe`)
- **Proof-first failing commit:** `58941d41` (`crates/slime-lower/tests/l08_comptime_gaps.rs`)
- **Host / toolchain:** `Darwin 27.3.0 arm64`, `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`, `Homebrew clang version 23.1.8`, `node v26.15.1`, `Python 3.15.3`
- **Applicable scorecard rows:** `A01`, `A02`, `A03`, `A04`, `A14`, `A17`

## Summary of Changes

1. **Pure VM compile-time evaluator (`crates/slime-lower/src/comptime_eval.rs`, `comptime_layout.rs`):**
   - Runs ordinary effect-free Slime MIR on `slime_vm::Vm` with `NullCapabilities`.
   - Enforces step, call-depth, memory (`COMPTIME_MEMORY_BUDGET_BYTES = 16 MiB` enforced **in-flight** inside `slime_vm::Vm::charge_memory` before host allocation as well as post-hoc), and output-byte budgets with finite traces (`E0313`).
   - Rejects direct, transitive, and vtable-dispatched (`FatPtrMake` -> `module.vtables`) `extern "c"`, `ExternCall`, `NetWait`, `Task*`, `ParForReduce`, `Atomic*`, `Chan*`, `Lock*`, `CapabilityCall`, `Print`, `WriteGlobal`, mutable/parameter `ReadGlobal`, and unlowered function bodies.
   - Dependency-free FIPS 180-4 `Sha256` content-addressed cache (512-entry bounded FIFO) with **exhaustive** zero-fallback `hash_rvalue_canonical` and `hash_stmt_canonical` covering every MIR variant, zero-allocation `hash_type_key` hashing canonical table/handle/column-view element types and projected field indices (immune to unrelated table declarations), vtable method names, target pointer width (`W32`/`W64`), and declared resource SHA-256 digests.
   - AST `embed(...)` walker run **before** `slime-check` (`source.contains("embed")` — no whitespace bypass), walking `Test`, `Defer`, `ErrDefer`, `Item`, `Trait`, `Impl`, `Const`, `FormatString`, `ArrayRepeat`, `For`, `MapLit`, `EnumShorthand`, `Provide`, `Range`, `Assert`, and `Yield`, sharing `read_declared_resource` with `comptime_block.rs`.
   - Target-width `usize` validation (`W32` refuses values `> u32::MAX`), bit-exact IEEE-754 float formatting, and CPU/GPU `std140` layout reflection.

2. **`comptime { ... }` blocks, `HirVariant.attrs`, and per-package resources (`slime-syntax`, `slime-hir`, `slime-check`, `slime-lower/src/{lib.rs,comptime.rs,comptime_block.rs,t13_t20_t21.rs}`, `slime-db`, `slime-mir`, `slime-pkg`):**
   - `ReflectKind::Block` reusing `ExprKind::ComptimeFor` / `HirExprKind::ComptimeFor` with `slime fmt` round-trip.
   - `HirVariant.attrs: ValidatedAttrs` and variant-attribute hashing in `slime-db/src/hash.rs`.
   - `MirLowerCtx::embed_sites` records every lowered `embed(...)` site; `validate_reachable_embeds` validates **all** transitively reachable lowered callees (direct calls, `MethodCall`s, generics, closures, and `dyn Trait` vtable targets) against `current_declared_resources_for(arg_span.file)` before `E0333` diagnostics can mask `E0313`.
   - `with_declared_resources_by_file` scopes `manifest.resources` per package `FileId` in `slime-pkg/src/compile.rs` so dependency packages use their own declared resources and root manifests cannot grant access to dependencies.
   - `invalidate_comptime_dependents` in `slime-db/src/db.rs` follows both `Resolution::Def` paths and `HirExprKind::MethodCall` transitively inside `comptime { ... }`.

3. **Pure `derive fn` / `@derive_fn` expander & `slime expand` CLI (`crates/slime-lower/src/{expand.rs,derive_prelude.slime}`, `slime-hir/src/attrs.rs`, `slime-pkg/src/compile.rs`, `slime-cli/src/commands/expand/mod.rs`):**
   - `source_may_use_custom_derives` matches `source.contains("@derive") || (source.contains("derive") && source.contains("fn"))` (handles `@derive (Foo)` and `derive\nfn`).
   - Quote-, raw-string-, char-, and comment-aware `apply_hygiene` preserves string literals verbatim while still rewriting identifiers inside `{expr}` string interpolations.
   - Preserves custom struct field attributes from AST `StructBody::Named` alongside `collect_hir_attrs`.
   - Identifier-boundary `.field` matching in `remap_expanded_diagnostics` alongside explicit `origin_field` spans.
   - Collision-proof hygiene, duplicate symbol rejection, cycle/depth trace, output-byte cap, deterministic `(target_name, derive_name)` order, exact origin byte spans, and `slime expand` CLI.

4. **VM allocation-budget enforcement (`crates/slime-vm/src/{vm.rs,iter/rvalues.rs,iter/statements.rs}`):**
   - Added `Vm::set_max_memory_bytes`, `Vm::reserved_bytes`, and `#[inline(never)]` `Vm::charge_memory` (zero-overhead `u64::MAX` fast path when unlimited).
   - Charges before allocating in `TableNew`, `ColumnsNew`, `TableReserve`, `ColumnsReserve`, `TableInsert` growth, `ColumnsPush` growth, and `Alloc`, returning `TrapCode::OutOfMemory` before large host reservations occur.

## Round 1 Review Defects Fixed (`#484`)

1. **`embed` whitespace bypass + missed AST forms (`comptime_eval.rs`):** changed `"embed("` check to `"embed"` and added `ItemKind::Test`, `ItemKind::Trait`, `StmtKind::Defer`, `StmtKind::ErrDefer`, and `StmtKind::Item` walking.
2. **`MethodCall` calling `embed()` in `comptime { ... }` (`t13_t20_t21.rs`, `comptime_block.rs`):** recorded all lowered `embed(...)` sites and validated the full reachable MIR closure against `current_declared_resources_for(arg_span.file)`.
3. **`dyn Trait` (`FatPtrCall`) panic + purity bypass (`comptime_eval.rs`):** traversed `MirIntrinsic::FatPtrMake` `module.vtables` in `reachable_funcs`, hashed vtable concrete types/methods/drop_fn, and rejected unlowered reachable function bodies with `E0313`.
4. **Cache collision on unhandled MIR variants (`comptime_layout.rs`):** removed `hash_discriminant` fallback; implemented exhaustive `hash_rvalue_canonical` and `hash_stmt_canonical`; rejected mutable/parameter `Rvalue::ReadGlobal` in `verify_pure_closure`.
5. **Cache key shift on unrelated table declarations (`comptime_layout.rs`):** replaced raw `table_id.0` / `elem_type.0` / `fields.len()` hashing with canonical `hash_table_key`, `hash_table_elem_key`, and full projected `fields` slices.
6. **Hygiene corrupting string literals (`expand.rs`):** rewrote `apply_hygiene` to skip normal/raw strings, char literals, and `//`/`/* */` comments while rewriting inside `{expr}` interpolations.
7. **Memory budget missing capacity reservations (`slime-vm`, `comptime_eval.rs`):** enforced `Vm::charge_memory` before host reservations (`Vec.with_capacity(4_000_000usize)` traps `OutOfMemory` -> `E0313` instead of passing with `80 B`).
8. **Dependency package `resources` broken in `slime-pkg` (`slime-lower/src/lib.rs`, `slime-pkg/src/compile.rs`):** added `with_declared_resources_by_file` using `package_files`.
9. **`SlimeDb::invalidate_comptime_dependents` missing `MethodCall` (`slime-db/src/db.rs`):** followed matching method definitions transitively when inside `comptime { ... }`.
10. **`source_may_use_custom_derives` missing whitespace variants (`expand.rs`):** matched `@derive` or `derive`+`fn`.
- **Minors (a) & (b):** added `contains_dot_ident` boundary check in `remap_expanded_diagnostics` and preserved custom struct field attrs from AST `StructBody::Named`.

## Module Sizing

All modified/added L08 source files stay under `1,500` lines:
- `crates/slime-lower/src/comptime.rs`: `1,101` lines
- `crates/slime-lower/src/comptime_block.rs`: `558` lines
- `crates/slime-lower/src/comptime_eval.rs`: `1,031` lines
- `crates/slime-lower/src/comptime_layout.rs`: `1,166` lines
- `crates/slime-lower/src/expand.rs`: `1,444` lines
- `crates/slime-vm/src/vm.rs`: `1,475` lines
- `crates/slime-vm/src/iter/rvalues.rs`: `415` lines

## Failing-First Proof vs Passing Controls

On unmodified `24f28042` (`58941d41`), `crates/slime-lower/tests/l08_comptime_gaps.rs` recorded **1 passing control** and **4 failing gaps**. All **5/5** now pass.

## Verification Commands & Results (Round 2)

```bash
export PATH="/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/rustup/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-lower --test l08_comptime_gaps --test l08_comptime_and_derives --test l08_comptime_blocks
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-pkg --test l08_package_derives
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-db --test l08_comptime_invalidation
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-cli --test l08_expand_cli
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked -p slime-vm --lib
```

Final post-merge (`d6a732fe`) / post-size-trim results (macOS ARM64):
- `slime-lower::l08_comptime_and_derives`: **14/14 ok** (`2.68s`) — includes Round 2 regressions for whitespace/`Test`/`Defer` `embed`, `TableGetAt`/`ColumnsProject`/table-order cache invariance, hygiene literal preservation + `@derive (Custom)` + custom field attrs, `Vec.with_capacity(4_000_000usize)` memory budget, and pure/effectful `dyn Trait` zero-panic checks
- `slime-lower::l08_comptime_blocks`: **4/4 ok** (`1.17s`) — includes `round2_method_call_embed_enforces_declared_resources`
- `slime-lower::l08_comptime_gaps`: **5/5 ok** (`0.02s`)
- `slime-pkg::l08_package_derives`: **5/5 ok** (`0.26s`) — includes dependency package `resources` isolation (root cannot grant dependency) + whitespace `embed ("secret.txt")` rejection
- `slime-db::l08_comptime_invalidation`: **2/2 ok** (`0.01s`) — includes `round2_comptime_method_edit_invalidates_caller` (`21 -> 33`)
- `slime-cli::l08_expand_cli`: **2/2 ok** (`1.45s`)
- `slime-vm` `--lib`: **6/6 ok** (`0.00s`)

Pre-split Round 2 regression sweep (same functional code, before moving helpers between `comptime_eval.rs`/`comptime_layout.rs` and `vm.rs`/`iter/rvalues.rs`):
- `slime-lower::t09_comptime_parity`: **3/3 ok** (`18.18s`)
- `slime-lower::{d03_proof, g01_compute_graph, scoped_collections, value_ergonomics}`: **23/23 ok**
- `slime-pkg::{modules, p02_safety, pkg_suite}`: **50/50 ok**
- `slime-db::{embedded_inputs, t09_comptime_db_bench}`: **3/3 ok**
- `slime-cli::{cli_registry_contract, package_assets}`: **5/5 ok**

Workspace checks (post-merge `d6a732fe`):

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
git diff --check
```

- `cargo clippy --locked --workspace --all-targets -- -D warnings`: **0 warnings**
- `bash tools/check_docs_codeblocks.sh`: **95/95 ok** (`check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0`)
- `swarm.py verify --against origin/v0.1.0/integration`: **clean**
- `git diff --check`: **clean**

## Paired Equal-Length-Path Release Size & Speed Guard (Round 2)

Compared `origin/v0.1.0/integration` (`4e25d22d`, before non-overlapping `G02`/`L10` merges) vs L08 Round 2 using equal-length 45-character checkouts (`slime-base-L08` vs `slime-v100-L08`), zero `SLIME_PERF_OVERRIDE`:

```bash
python3 tools/ci_perf_guard.py --slime <base>/target/release/slime --out base_perf.json
python3 tools/ci_perf_guard.py --slime target/release/slime --baseline base_perf.json --out head_perf.json --max-growth-pct 2
```

| Metric | Base (`4e25d22d`) | L08 Round 2 | Delta |
| --- | ---: | ---: | ---: |
| `compiler_bytes` | `31,596,192` | `31,898,880` | **`+302,688 B (+0.958%)`** |
| `dispatch.binary_bytes` | `138,712` | `138,712` | **`+0.000%`** |
| `dispatch.cache_bytes` | `29,033` | `29,033` | **`+0.000%`** |
| `hello.binary_bytes` | `33,528` | `33,528` | **`+0.000%`** |
| `order_service.binary_bytes` | `290,072` | `290,072` | **`+0.000%`** |
| `order_service.cache_bytes` | `158,364` | `158,364` | **`+0.000%`** |
| `shop.binary_bytes` | `172,312` | `172,312` | **`+0.000%`** |
| `shop.cache_bytes` | `45,056` | `45,056` | **`+0.000%`** |

Shared-host `release_build_ms` single-shot readings were noisy under concurrent agent builds (`dispatch +48.3%`, `order_service +5.5%`, `shop +12.1%`, `hello -6.1%`; `ci_perf_guard` exited 0 after `;` display — no `Perf-Override` added). Interleaved min-of-5 `check_ms`:
- `hello`: `5.20 -> 5.44 ms` (`+4.68%`, `+0.24 ms`)
- `dispatch`: `13.04 -> 13.13 ms` (`+0.73%`)
- `order_service`: `24.82 -> 25.31 ms` (`+1.96%`)
- `shop`: `15.18 -> 14.52 ms` (`-4.38%`)

`compiler_bytes` dropped **10,592 B below Round 1** (`+313,280 B / +0.998%` -> **`+302,688 B / +0.958%`**, `13,273 B` headroom under `+1.00%`) by sharing `read_declared_resource`, hashing MIR types directly into `Sha256`, collapsing identical MIR hash match arms, marking cold/hash helpers `#[inline(never)]`, and replacing six private `BTreeMap`/`BTreeSet` instantiations plus `EvalCache`'s `HashMap`/`VecDeque` with small `Vec`s.

## Disclosed Risks & Remaining Scope

- **Non-root submodules in `slime-pkg`:** `expand_packages_if_needed` expands each package's `entry_source`; custom `@derive(...)` inside `mod foo;` child files is not yet expanded automatically.
- **Generic struct layout reflection:** `compute_decl_layout` currently computes layout for concrete struct definitions.
- **Custom derive expansion in `SlimeDb` (minor c):** only `SlimeDb::check_once` expands custom derives (not `update_file` / `set_file_for_target`).
- **Platform / CI coverage:** Verified locally on macOS ARM64 (`vm`, Cranelift JIT, native LLVM `-O2`/`-O3`, and freestanding `wasm32` IR/compile). Linux x86-64, Windows, and quiet-machine timing reruns remain unrun in this PR.
- **Unchanged compatibility surfaces:** Built-in `@derive(Clone, PartialEq)` and `slime-cli/src/specializations.rs` JSON schema remain intact; normal `embed("path")` outside `comptime`/`@derive_fn` remains unchanged.
- **Cleanup:** Temporary baseline worktree (`slime-base-L08`) and `target/` removed prior to submission.
