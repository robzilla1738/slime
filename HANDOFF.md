# Slime v0.3 Session Handoff

> **Resume from the [dev.1 verification log](docs/v0.3-dev1-verification.md).** The tables below describe the original handoff at `65d3a2b`. The active benchmark harness counts full ordering cycles. Clang verified the WASM32 table stride is 48 bytes. The independent freeze review remains open.

> **Date:** 2026-12-23 · **Branch:** `main` · **Previous Stable Release:** `v0.2.0` (`70c5170`)  
> **Authoritative Roadmap:** [`docs/v0.3-roadmap.md`](docs/v0.3-roadmap.md) (all 22 tickets, Sections 1–13)  
> **Frozen Methodology & Cost API:** [`docs/v0.3-method.md`](docs/v0.3-method.md) · [`docs/v0.3-cost-api.md`](docs/v0.3-cost-api.md)  
> **v0.2 Baseline Report:** [`docs/v0.2-report.md`](docs/v0.2-report.md)

---

## 1. Product Positioning & Non-Negotiable Rules

- **Core Identity:** Slime is a **fast, memory-safe, zero-GC, data-oriented systems language for building sub-megabyte (`< 1,000,000 B`) native desktop apps, web apps, games, creative tools, audio/DSP, and drop-in WASM or C libraries from one codebase.**
- **Rewind / Branch / Compare (`@world`, `Tape`, `Run`):** Strictly an **opt-in, zero-release-overhead developer superpower** (`--dev` only), never the headline identity and physically excluded from `--release` artifacts.
- **Anti-Psychosis / Honesty Bar:**
  - Never fabricate timings or device claims for unavailable hardware, missing compilers (`blood`), or unrun human studies.
  - Keep checked arithmetic, ownership, handle semantics, and exact survivor order intact — never disable overflow traps or enable `-ffast-math` to chase benchmark speed.
  - Freeze and independently sign off **Ticket 03** contracts before applying **Tickets 05–07** LLVM/MIR optimization patches.
  - Every ticket has a named implementer and a different read-only independent reviewer.
- **User Preference:** Execute via `/swarm` using **`gemini-4-neon-xhigh`** workers ("no nerfs, use neon extra sub agents").

---

## 2. Verified Green State at Handoff

Every single check below passed cleanly on this exact commit before push:

- **`./tools/ci.sh`:** **10/10 gates passed, 0 failed, 0 clippy warnings** across all **17 workspace crates** (`slime 0.2.0`):
  - Gate 1: `tools/check_env.sh --verify` (now also reports `spirv-val` and `gdb`)
  - Gate 2: `cargo test --workspace` (all 17 crates green)
  - Gate 3: `cargo clippy --workspace --all-targets -- -D warnings` (exit 0)
  - Gate 4–5: `runtime/slime-rt-web` `self_test.mjs` & `test_app_bundle.mjs` (`slime_app_release.mjs` 11,170 B / 3,991 B gz)
  - Gate 6: `runtime/slime-rt-c` (clang/gcc/C++17/freestanding/ASan+UBSan)
  - Gate 7: `runtime/slime-rt-native` (clang/gcc/ASan+UBSan/PPM+PNG+WAV + new `slime_streams.{h,c}` tests!)
  - Gate 8: `tools/measure_native_ladder.sh` (`14,360 → 14,720 → 18,808 → 22,912 B` stripped, Xvfb + ASan+UBSan)
  - Gate 9: **NEW Ticket 02 Compiled-WASM Gate** — builds fresh `packages/order_policy` into `/tmp`, runs `test_bounded_failures.mjs --compiled --wasm` (**32/32** configs, **7/7** oracle probes, `backend=compiled-wasm`, SHA-256 verified), `web_client.mjs`, **10/10** `--test-negative` checks, plus direct missing & malformed WASM rejection!
  - Gate 10: `tools/validate_editor.mjs`
- **`node bench/v03/test_evaluator.mjs`:** **PASS** (contract manifest SHA-256 + positive + 5/5 negative rejections + W1/W2/W3/W4/W6 oracles)
- **`node bench/test_harness.mjs`:** **PASS** (quantiles/units/6-perm/Williams-4/bootstrap/Holm + 4/4 Ticket 01 provenance blockers + byte-identical regeneration + historical `bench/results.json` preserved + 5/5 Ticket 03 evaluator negative checks)
- **`packages/lens_core`:** `slime check` (**0 errors**) & `slime test` (**4/4 passed**, `11.47 ms`)
- **`apps/slime_importer` & `packages/order_policy`:** `slime check` (**0 errors**), `slime test` (**4/4** + **3/3** passed)

---

## 3. Complete Ticket-by-Ticket Status (Tickets 01–22)

| Ticket | Title | Status | Landed Files | Exact Remaining Work for Next Session |
| :---: | :--- | :--- | :--- | :--- |
| **01** | Pin the benchmark build | **LANDED — NEEDS AUDIT** | `bench/run_benchmarks.mjs`, `bench/harness.c`, `bench/lib/{provenance,stats}.mjs`, `bench/summarize_run.mjs`, `bench/test_harness.mjs` (historical `bench/results.json` preserved untouched) | Have independent reviewer (`verifier-2` + `verifier-3`) audit Ticket 01 + run a clean pinned baseline run into `/tmp/slime_v03_runs/` comparing v0.2 (`70c5170`) vs candidate under the exact new harness. |
| **02** | Make the 32-case gate exercise Slime | **DONE & APPROVED** | `apps/slime_importer/clients/{test_bounded_failures.mjs,web_client.mjs}`, `tools/ci.sh` Gate 9 | **Closed.** Audited and approved by `verifier-2` (`#251`, `#267`). |
| **03** | Define the comparison kit | **LANDED — NEEDS JOINT FREEZE AUDIT** | `docs/v0.3-method.md` (**approved** by `verifier-3`), `bench/v03/{contracts/*.json,fixtures/*,oracles/oracles.mjs,rust/v03_benches.rs,slime/*.slime,harness_v03.c,evaluate.mjs,test_evaluator.mjs}` | Have `verifier-3` independently audit `bench/v03/` code/contracts/fixtures against `docs/v0.3-method.md` (`v0.3-contract-1`), confirm clean execution of `harness_v03.c` + Rust/Slime kernels, and mark Reviewer column approved before starting Tickets 05–07. |
| **04** | Protect semantics across all backends | **PARTIAL (~55%)** | `crates/slime-mir/src/semantics.rs`, `crates/slime-vm/src/vm.rs` (drop/move/enum fixes), `crates/slime-llvm/src/emit.rs` (7 soundness fixes: assign eval order, foreign slice validation, runtime enum tag checks, ZST safety, deterministic `FMin`/`FMax` `±0.0`, alloc overflow guard, idempotent table drop) | 1. Fix the 3 critical cross-crate bugs listed in §4 below (`0xff` hex literal parser, VM forwarded `mut` ref, and paired `ParamMode::Borrow` + recursive `Table`-in-`Struct` drop + `layout.rs` `(72,8)`/`(56,4)`).<br>2. Add `crates/slime-mir/tests/semantics_matrix.rs` + `crates/slime-llvm/tests/ticket04_differential_fuzz.rs` (5-way VM == Cranelift == LLVM `-O0`/`-O3` == WASM32 + independent slow `RefTableModel` + delta-shrinker) and execute **`SLIME_FUZZ_CASES=10000` valid + `2,000` invalid** (`crates/slime-check/tests/invalid_source_corpus.rs`).<br>3. Audit with `verifier`. |
| **05** | Close the dense particle gap | **BLOCKED ON 03–04** | Frozen contract & phased fixtures in `bench/v03/` | After 03–04 close: archive baseline LLVM IR/asm/`-Rpass=loop-vectorize` remarks, then land isolated, bisect-able optimization patches (invariant load hoisting, explicit induction ranges, alias/disjoint-access facts) while retaining checked overflow & passing Ticket 04. |
| **06** | Make stable filtering efficient | **BLOCKED ON 03–04** | Frozen 7-survival × 3-pattern contract & fixtures in `bench/v03/` | After 03–04 close: implement stable two-cursor compactor with fast prefix before first removal, zero self-copies, contiguous survivor moves where valid, ownership-bearing row support; benchmark entire 0%–100% survival curve (plain vs identity-preserving). |
| **07** | Improve enum-heavy business logic | **BLOCKED ON 03–04** | Frozen split kernel contract in `bench/v03/` | After 03–04 close: compact enum tags, reduce temporary stack traffic, direct lowering of single-use matches, preserve committed ABI, verify CLI/C/C++/WASM/oracle agreement. |
| **08** | Make checked code small by default | **NOT STARTED** | Existing `BuildProfile::Release` + `ByteLedger` | Trace reachability from exports/descriptors/init, prune dead specializations/mock providers/dead shader bindings, compare `-Oz` vs `-O3` profiles, verify unused heavy dependency adds 0 bytes and used dependency names first call path (`--why`). |
| **09** | Make reusable code predictable | **PARTIAL (~50%)** | `crates/slime-hir/src/{hir,lib,lower}.rs`, `crates/slime-check/src/checker.rs` (`E0316` conflicting impls, `E0317` ambiguous calls, `E0318` unsatisfied bounds, generic structs/methods/bounds, `E0404` disjoint field/index exclusivity, `E0409` escaping/refilled views, `as_slice`/`split_at_mut`) | 1. Implement generic struct/enum/method monomorphization & trait-bounded dispatch in `crates/slime-lower/src/mir_lower.rs`.<br>2. Fix the 3 `#247` `mir_lower.rs` gaps (see §4.4 below) unblocking all 10 `std/*.slime` VM tests.<br>3. Build & test the 3 canonical library exercises (generic priority queue, memory+stream parser, owned index with borrowed read views) + failing/corrected diagnostic pairs + MIR drop verification on early return/`?`/partial init/combined errors. |
| **10** | Build a practical standard library in layers | **PARTIAL (~60%)** | `std/io.slime` (Layer 1 freestanding parse/fmt/checked conv/Ord), `std/utf8.slime` (Layer 3 iter/validate/JSON+ASCII escape+surrogate pairs), `std/json.slime` (NEW strict RFC 8259 streaming+slice w/ duplicate-key policy), `std/csv.slime` (NEW strict `slime-csv/1` split-CRLF), `crates/slime-stdlib/` (`StdLayer`, 10/10 modules verified + live zero-alloc VM tests) | 1. Extend `std/collections.slime` (Layer 2: `RingDeque`, `MinHeap`, binary search, stable merge sort, tombstone-safe deterministic `FlatMap`/`FlatSet`, `table<T>` dynamic helpers + generic containers once Ticket 09 MIR lands) with complexity/allocation/invalidation docs.<br>2. Once `#247` + hex literal fixes land, run live `slime-vm` tests across all 10 `std/*.slime` modules + exhaustive **1-byte and multi-byte chunk-split equivalence** tests for UTF-8, CSV, and JSON asserting `vm.alloc_count == 0`.<br>3. Add Layer 4 host wrappers (paths/files/stdio/env/timers) cleanly gated out of freestanding builds. Audit with `verifier-3`. |
| **11** | Turn the importer into an actual utility | **PARTIAL (~55%)** | `runtime/slime-rt-native/slime_streams.{h,c}` + `test_streams.c` (**approved** `#267`), `crates/slime-cli/src/commands.rs` auto-linking `cli_main.c`, `apps/slime_importer/src/main.slime` (fixed-layout `@no_alloc` `@export` C-ABI streaming core: `ParsedLineOut`, `StreamSummary`, `Utf8StreamState`, `probe_u8_stride`; 4/4 tests passing) | 1. Write `apps/slime_importer/src/cli_main.c` linking automatically via `slime build apps/slime_importer --target native --release` (`_Static_assert` on struct offsets, `--help`, `--dry-run`, `-o` atomic temp write + `SIGINT`/`SIGTERM` cleanup, `--on-invalid`/`--on-overflow`/`--on-conflict`, `--dedup=none|window|disk`, exit codes).<br>2. Add `apps/slime_importer/clients/test_streaming_cli.mjs` testing split multi-byte UTF-8 (`--chunk-bytes 1/2/3/5`), broken pipe (`| head -n 5`), malformed amount offsets, mid-write cancel cleanup, and **1 GiB input verifying peak RSS ≤64 MiB**. Audit with `verifier-3`. |
| **12** | Make packages trustworthy to use and easy to change | **NOT STARTED** | Existing `crates/slime-pkg/` (v0.2 manifests, SHA-256 lockfile, `--locked --offline`, `.slime.iface.json`) | Add `[exports]` surface & target enforcement (`E0215`), reject install scripts (`E0216`), version conflicts (`E0213`), case-sensitive path validation (`E0214`), ABI mismatch (`E0222`), `vendor_package_graph` + offline cache with portable relative paths, and `upgrade.rs` (`diff_package_interfaces` + private-body inlining invalidation + upgrade/downgrade test). |
| **13** | Ship a bounded native worker library | **NOT STARTED** | `runtime/slime-rt-native/` foundation | Implement fixed bounded worker pool (`runtime/slime-rt-native/slime_workers.{h,c}`) over owned jobs, bounded queues, scoped joining, sequential fallback mode, ordered commit stage with bounded admission window, cancellation states, and live-edit epoch pinning. Run the 32-case matrix + multi-job workload across 1 and 4 real OS threads with instrumented thread IDs & overlapping-work proof. |
| **14** | Deliver one real persistent service | **NOT STARTED** | `libsqlite3-dev 3.45.1` already installed on VM | Build `apps/slime_order_service/` + narrow C11 HTTP/SQLite adapter (`runtime/slime-rt-native/slime_service.{h,c}`): loopback import/lookup/health, bounded request/nesting/job/deadline limits, parameterized single-tx idempotency (reject same ID + different payload), crash-after-commit/before-reply restart retry test, busy/disk-full/slow-client/graceful-shutdown tests. |
| **15** | Check invariants under real failures | **NOT STARTED** | Depends on 13–14 | Build independent finite state-transition model checker for importer/service (2 request IDs: submit/duplicate/cancel/commit/lost-reply/restart/query), publish depth/state count/assumptions/unexplored paths, replay witness per transition class against real service, inject adapter-boundary faults + minimize counterexamples + verify seeded bug (splitting request record from tx) is caught. |
| **16** | Make editing responsive and correct | **NOT STARTED** | Plan audited in `#269` | Split `DefFingerprint` in `slime-db` (`sig`/`body`/`generic`/`effect`/`layout`/`visibility` + target/config hashes), fix trivia-edit span preservation in `db.rs` Fast Path 2, per-file `line_starts`, stale-edit cancellation (`doc_version`/`db_epoch`) in `slime-db` + `slime-lsp`, `estimated_cache_bytes()`, and **1,000-edit seeded benchmark** across **1k, 10k, and 50k-line** multi-package fixtures with 0 discrepancies vs cold. |
| **17** | Provide real source debugging | **NOT STARTED** | `gdb` + `llvm-dwarfdump` already installed on VM | Emit Linux DWARF metadata in `slime-llvm` (`--debug` profile + optional `.debug` sidecars for `--release`), wire `slime build --debug`, and add scripted GDB test setting a breakpoint inside a dependency, inspecting a local, stepping a call, and mapping a checked overflow trap to its Slime line. |
| **18** | Expose costs with the same information in CLI & editor | **PARTIAL (~40%)** | `docs/v0.3-cost-api.md` (**approved** `#255`), `crates/slime-interop/src/cost_report.rs` + `tests/cost_report_tests.rs` (3/3 passed: C11 & WASM32 `_Static_assert` parity + negative wrong-offset check + `SizeWhyReport` sum invariant) | 1. Wire `slime-db/src/cost.rs` (`inspect_layout`, `explain_allocation`, `explain_size_why`) + `slime-mir` allocation call-chain helper + `slime-lsp` (`slime/inspectLayout`, `slime/explainAllocation`, `slime/explainSize`).<br>2. Wire `slime-cli` (`slime inspect layout`, `slime size --why`, `slime query explain-allocation`, `slime bench`) and test CLI == DB == LSP JSON parity. |
| **19** | Let someone install and ship Slime without the compiler team | **NOT STARTED** | `tools/`, `crates/slime-cli/src/templates.rs` | Build versioned Linux x86-64 release tarball + installer/uninstaller/rollback script (`tools/package_release.sh`), integrity SHA-256 manifest, dependency check, tested standalone templates (CLI, library, GPU app with zero checkout paths), error index doc, and clean-environment install + upgrade + rollback verification script. |
| **20** | Build Lens, a local log inspector | **PARTIAL (~35%)** | `packages/lens_core/{CONTRACT.md,slime.toml,src/lib.slime,fixtures/{sample,edge_cases}.jsonl}` (**`slime check` 0 errors, `slime test` 4/4 passed!**) | 1. Add independent oracle (`packages/lens_core/fixtures/oracle.mjs`) + verify bit-for-bit parity against `lens_core` compiled to native & WASM (`--lib`).<br>2. Build `apps/lens/` sharing `packages/lens_core`: (a) streaming CLI (`stdin`/paths/selection/histogram/broken-pipe), (b) virtualized X11 desktop GUI (`< 1,000,000 B` stripped, scroll/select/clipboard/keyboard), (c) offline chunked-file browser WASM app (`< 1,000,000 B` single-file HTML, verified live in Chrome with network disabled & memory growth), (d) C11/C++17/TS embedder tests. Audit with `verifier-3`. |
| **21** | Validate actual GPU and DSP behavior | **PARTIAL (~25%)** | `spirv-val v2025.1` installed; `crates/slime-gpu/tests/shader_suite.rs` validates graphics+compute SPIR-V via `spirv-val` + negative corrupt-SPIR-V rejection | 1. Add compute-dispatch execution test (explicitly labeled software/mock vs hardware — note no `/dev/dri` physical GPU or 120 Hz panel on this VM; optional Lavapipe software Vulkan check if installed & explicitly labeled software).<br>2. Run sustained 48 kHz DSP callback + live-edit concurrency + code-retirement reclamation + memory-plateau stress in `slime-cranelift` (explicitly noting no `/dev/snd` DAC).<br>3. Publish per-target/per-level matrix in `docs/v0.3-platforms.md`. |
| **22** | Port one additional desktop target behind an evidence gate | **NOT STARTED (CONDITIONAL PREVIEW)** | Linux x86-64 only today | Since no physical Windows/macOS machine is available on this VM, implement cross-target ABI/layout/object emission preview (e.g., Windows x86-64 MS x64 ABI or macOS ARM64 AAPCS64 target layout + `_Static_assert`/IR/object tests) strictly labeled **"build-only / experimental preview"** while keeping supported native claim Linux-specific per Ticket 22. |

---

## 4. Critical Bugs & Discoveries Already Uncovered (Fix Early!)

Do **not** rediscover these from scratch — all four were confirmed live in Wave 1:

1. **Hex integer literal lowering bug (`#265`, `#270`):** `0xffu32`, `0x80u32`, `0x7fu32`, etc. are misparsed as base-10 in `crates/slime-lower/src/mir_lower.rs` (`lower_literal`, ~L4642; `0xffu32` emits `0`, `0x80u32` emits decimal `80`). Both `apps/slime_importer/src/main.slime` and `std/utf8.slime` worked around this with decimal literals; fix `lower_literal` for `0x`/`0b`/`0o` prefixes and add regression tests across VM + LLVM + Cranelift!
2. **Forwarded `mut` ref params in `slime-vm` (`#265`, `#268`):** Calling `callee(mut st)` from inside `caller(mut st)` persists mutations properly in `slime-llvm`, but loses mutations in `crates/slime-vm/src/vm.rs` (`make_ref_target`). Fix and add a VM + differential regression test.
3. **CRITICAL Paired Fix for Nested `Table`-in-`Struct` Drop Leak (`#252`, `#268`):**
   - `crates/slime-llvm/src/emit.rs` currently leaks heap columns when dropping a `Type::Struct` containing a `Type::Table` field (caught under ASan+LSan), AND `crates/slime-mir/src/layout.rs` reports `Type::Table` as `(48, 8)` instead of actual `(72, 8)` Native / `(56, 4)` Wasm32.
   - **TRAP TO AVOID:** `crates/slime-lower/src/mir_lower.rs:493-500` lowers `ParamMode::Borrow` non-Copy structs (`GameWorld`) BY VALUE instead of `Type::Ref { mutable: false, inner }`, so `ownership.rs` inserts `Drop(world)` in read-only observers (`asteroids_score`, `app_render_pack`). **Fix `mir_lower.rs` borrowed non-Copy struct lowering FIRST (or in the same PR)** before enabling recursive `Table`-in-`Struct` drops in `slime-llvm` — otherwise `apps/slime_asteroids` observers UAF immediately!
4. **3 `crates/slime-lower/src/mir_lower.rs` gaps blocking live `slime-vm` tests on all `std/*.slime` (`#247`):**
   - User method calls (`L3918–3956`): `mut self` / `mut` args lack `Rvalue::Borrow` and `[T; N] -> [T]` slice args aren't monomorphized (unlike `lower_call` `L2490–2553`).
   - Qualified enum struct-variant patterns (`L1747–1886`): `HirPatternKind::Struct` (e.g., `StreamError.Combined { primary, cleanup }`) falls through to `_ => {}`.
   - Missing built-in methods/casts (`L3454–3916`): `("dot", vec) -> BinOp::VecDot`, `("pow", F32|F64)`, and `CastKind` arms (`to_f64`, `to_i32`, `to_u32`, `to_usize`, `to_i64`/`trunc_i64`, identity casts, `to_u8`).

---

## 5. Host VM Capabilities & Honest Boundaries

- **Available on VM:** Linux x86-64 (4-core Intel Xeon Platinum 8581C), `rustc 1.100.0`, `clang`/`lld`/`wasm-ld 18.1.3`, `gcc`, `binaryen` (`wasm-opt 108`), `wabt 1.0.34`, `spirv-tools` (`spirv-val v2025.1`), `gdb`, `llvm-dwarfdump`, `libsqlite3-dev 3.45.1`, `libx11-dev`, `xvfb-run`, `Google Chrome 158.0.8127.36`, `node v22.23.5`, `python3 3.12.16`.
- **Unavailable on VM (disclose transparently — NEVER fabricate):** `blood` compiler, `lldb`, `metal`/`dxc`/`fxc`, `/dev/dri` physical GPU & 120 Hz display, `/dev/snd` physical audio DAC, physical Windows/macOS hosts, 5-participant human usability study.
- **Note:** When starting a fresh remote VM session, run `./tools/check_env.sh --verify` and reinstall any apt packages if the new VM image lacks `libx11-dev`, `xvfb`, `spirv-tools`, or `libsqlite3-dev`.

---

## 6. Recommended Disjoint Swarm Roster & Next-Session Execution Plan

Reuse this exact **11-worker `gemini-4-neon-xhigh` disjoint ownership map** (zero file overlap, 3 read-only verifiers):

| Worker | Strict Disjoint Ownership | Immediate Next-Session Tasks |
| :--- | :--- | :--- |
| `frontend` | `Cargo.toml`, `crates/slime-{diagnostics,syntax,hir,check,lower,pkg}/` | Fix hex literals (`#265`), `#247` `mir_lower.rs` gaps, `ParamMode::Borrow` non-Copy struct lowering (`#268`), Ticket 09 MIR monomorphization + 3 exercises, 2,000-case invalid corpus, Ticket 12 (`slime-pkg` vendoring/upgrade diff). |
| `mir-core` | `crates/slime-{mir,vm,llvm,replay}/` | Fix VM forwarded `mut` ref (`#265`), enable paired nested `Table`-in-`Struct` drop + `layout.rs` `(72,8)`/`(56,4)`, complete Ticket 04 5-way 10,000-case fuzzer + shrinker, then (after Ticket 03 freeze) Tickets 05–07 LLVM/MIR opts, Ticket 08 pruning, Ticket 17 DWARF, Ticket 22 build-only ABI preview. |
| `jit` | `crates/slime-cranelift/`, `bench/` | Close Ticket 01 & 03 joint audit with `verifier-2`/`verifier-3`, run clean pinned v0.3 baseline + final matched Rust vs. Slime W1–W6/W10 suites with chronological JSONL + bootstrap CIs, complete Ticket 21 sustained Cranelift DSP + retirement/plateau stress. |
| `toolchain` | `crates/slime-cli/`, `crates/slime-gpu/`, `runtime/`, `tools/`, `editors/` | Ticket 13 `slime_workers.{h,c}`, Ticket 14 `slime_service.{h,c}` (HTTP+SQLite), Ticket 17 CLI `--debug` + scripted GDB test, Ticket 18 CLI commands (`inspect layout`, `size --why`, `query explain-allocation`, `bench`), Ticket 19 Linux tarball/installer/rollback, Ticket 21 GPU validation matrix, final `tools/ci.sh`. |
| `architect` | `crates/slime-{interop,db,lsp}/`, `docs/`, `README.md` | Ticket 18 `slime-db`/`slime-lsp` parity, Ticket 16 fine-grained incremental DB + 1,000-edit 1k/10k/50k benchmark, final v0.3 docs (`docs/v0.3-safety.md`, `docs/v0.3-platforms.md`, `docs/v0.3-report.md`, updated `README.md`/`docs/`). |
| `stdlib` | `std/`, `crates/slime-stdlib/` | Ticket 10 Layer 2 collections (`std/collections.slime`), exhaustive 1-byte/multi-byte split-equivalence VM tests across all 10 `std/*.slime` modules once `#247` lands, Layer 4 host wrappers. |
| `apps-lens` | `packages/lens_core/`, `apps/lens/` | Independent `packages/lens_core/fixtures/oracle.mjs` + native/WASM parity, then `apps/lens/` CLI, virtualized X11 desktop (`< 1,000,000 B`), offline chunked-file browser WASM (`< 1,000,000 B`, live Chrome check), and C11/C++17/TS embedder tests. |
| `services` | `packages/order_policy/`, `apps/slime_importer/`, `apps/slime_order_service/` | Ticket 11 `apps/slime_importer/src/cli_main.c` + `test_streaming_cli.mjs` + 1 GiB ≤64 MiB RSS proof, Ticket 13 multi-thread 32-case + multi-job importer test, Ticket 14 `apps/slime_order_service/` loopback HTTP+SQLite + crash-after-commit recovery, Ticket 15 finite state-transition model checker + fault injection + seeded bug catch. |
| `verifier`, `verifier-2`, `verifier-3` | **Strictly read-only** | Independent Ticket 03 contract freeze audit (`verifier-3` + `verifier-2`), Ticket 04/09/12 audit (`verifier`), Ticket 01/05–08/13–14/17–19/21 CI/bench/runtime audit (`verifier-2`), Ticket 10/11/15/16/18/20/docs audit (`verifier-3`). |

---

## 7. Ready-to-Paste Prompt for Next Session

```text
/swarm Resume Slime v0.3 end-to-end from HANDOFF.md and docs/v0.3-roadmap.md using gemini-4-neon-xhigh subagents with zero nerfs. Start by finishing v0.3.0-dev.1 (joint Ticket 01+03 audit freeze, the 4 bugs in HANDOFF.md §4, and Ticket 04 10,000-case fuzzer), then drive sequentially through dev.2 (Tickets 05–12, 16), alpha (13, 17, 18, Lens CLI), beta (14, 15, 19, Lens X11/Web, 21), and rc/v0.3.0 (matched Rust benchmarks, Ticket 22 experimental preview, docs/v0.3-{safety,platforms,report}.md, full CI, and clean push to GitHub).
```
