# Slime v0.3 handoff

**Branch** `main`

**Latest development checkpoint** `3c15716`

**Stable release** `v0.2.0` at `70c5170`

**Release status** v0.3 is still at the dev.1 checkpoint. There is no v0.3 tag.

Start with the [roadmap](docs/v0.3-roadmap.md), [dev.1 verification log](docs/v0.3-dev1-verification.md), [safety evidence](docs/v0.3-safety.md), [benchmark method](docs/v0.3-method.md) and [cost API design](docs/v0.3-cost-api.md). The verification log records test counts, revisions, limits and failed runs. This file is the current work queue. Historical results in the verification log are labeled by revision and must not be treated as a green release result.

## Current development work

- The [revision 2 benchmark review](docs/v0.3-benchmark-review.md) records the new contracts and pinned replay of v0.2 and dev.1. The matched runs cover five legacy kernels. Approval, held-out inputs and the full W2–W4 candidate comparison remain open.
- [Target-width review](docs/v0.3-semantics-review.md) and [DSP review](docs/v0.3-dsp-review.md) cover the compiler changes. Revision `a3fa2fa` passed 11 Linux gates and 200 Rust tests. Five of ten extra timing runs failed. This remains a release blocker.
- Checkpoint `3c15716` adds [generic priority queue and graph traversal](docs/v0.3-generics.md), [offline packages](docs/v0.3-offline-packages.md), [upgrade checks](docs/v0.3-upgrade.md), mapped package diagnostics and Mach-O size accounting. The graph oracle is now the twelfth CI gate. Record full CI for this revision separately.
- The earlier ticket table below is historical. The library exercises, service, tooling, Lens, hardware, distribution and release requirements in the [roadmap](docs/v0.3-roadmap.md) remain in scope.

## Earlier dev.1 result and constraints

- Ticket 02's 32 compiled WebAssembly importer configurations pass. Ticket 01 provenance and Ticket 03 benchmark contracts have implementation and development replays, but the **joint independent audit and freeze remain open**. The development seed audit found seven evaluation seeds in the tracked development fixture. A reviewer needs to resolve that disclosure and the W7–W9 prose-only contract scope before approving the freeze. Do not begin Tickets 05–07 performance patches before this review.
- Ticket 04 has a five-path VM, Cranelift, LLVM native `-O0` and `-O3`, and LLVM WASM32 corpus. Two seeds passed 100,000 valid program/input pairs each. The checker rejected 2,000 invalid source mutations with corrected controls. Integer, table, ownership, math, range and guard reductions are detailed in the verification log. The four original handoff bug groups have fixes and regressions. Independent safety review remains open.
- Recent JIT changes release executable mappings when the last pinned code owner exits and keep warmed host callback frames across compatible body swaps. The separate seven-test Linux Rust AddressSanitizer run with leak detection passed. See [the sanitizer script](tools/check_jit_asan.sh) and the verification log for the limits of this evidence.
- `b67e7e8` adds a WebAssembly slice memory-span check. Its failing-before-fix regression covers length, first-element read and write at LLVM `-O0` and `-O3`, plus a range that becomes valid after memory growth. All 15 LLVM differential tests, the two semantics matrix tests and targeted strict Clippy passed. A full CI result for that exact code revision is recorded below.
- The most recent completed extended CI before `b67e7e8` was at `bc49a91`. It passed 10 of 11 gates with 192 Rust tests passing and one DSP deadline failure. A separate optimized Cranelift run passed 20 of 21 tests and also missed one audio deadline. The thresholds were not changed. CPU-only timing here is not a sustained physical-device test.
- The public development demos were previously deployed at <https://slime-wasm.frosty-kid-6682.chatgpt.site>. Recheck the deployed revision before making any new-release claim. No v0.3 release artifact or release tag has been published.

## Ticket status

| Ticket | Current state | Next work |
| --- | --- | --- |
| 01 | Implemented, independent audit open | Reproduce clean v0.2 versus candidate benchmarks with pinned binaries and raw replay. |
| 02 | Completed compiled-WASM gate | Keep its 32 cases in CI. |
| 03 | Development contracts and evaluator implemented, freeze open | Independent review of manifests, exposed seeds, W7–W9 definitions and matched comparison rules. |
| 04 | Corpus and historical reductions implemented, review open | Independent unsafe-boundary audit, address unresolved pointer-width and real-time findings. |
| 05–07 | Deferred by 03–04 | Record baseline IR and assembly, then make isolated particle, filter and enum optimizations. |
| 08 | Pending | Release reachability and size evidence. |
| 09–10 | Partial | Finish generic lowering and standard library exercises. The bundled ten-module VM checks now run. |
| 11 | Partial | Build the real importer CLI and bounded streaming tests. |
| 12 | Pending | Package surface, offline vendor and upgrade compatibility checks. |
| 13 | Pending | Bounded native workers and real concurrent importer exercise. |
| 14–15 | Pending | Persistent service and independent failure model. |
| 16–17 | Pending | Incremental editing evidence and source debugging. |
| 18 | Partial design and ABI tests | Wire matching cost reports through CLI, DB and LSP. |
| 19 | Pending | Versioned installable Linux artifact and rollback tests. |
| 20 | Partial parser package | Independent Lens oracle, CLI, X11 and offline Web apps. |
| 21 | Partial shader validation and DSP audit | Physical GPU/audio evidence where available, sustained concurrency and platform matrix. |
| 22 | Pending conditional preview | Build-only cross-target ABI evidence, labeled experimental. |

The [roadmap delivery sequence](docs/v0.3-roadmap.md#11-delivery-sequence) defines the dev.2, alpha, beta and release-candidate gates. Maintain supported native claims for Linux x86-64 until another platform has the required evidence. Do not claim device performance from this CPU-only runner.

## Immediate receiving-agent actions

1. Confirm `git status --porcelain` is empty and `git rev-parse HEAD` matches GitHub `main`. Run `tools/check_env.sh --verify` for the new environment.
2. Read [the verification log](docs/v0.3-dev1-verification.md) before interpreting benchmark or CI numbers. Reproduce the joint Ticket 01 and 03 audit using the pinned manifests and archived raw runs. Seek review by someone other than the implementing agent. Keep failed controls and unsupported workloads visible.
3. Keep Ticket 04's valid, invalid and historical regression corpus green. Run the Linux host sanitizer check on touched JIT boundaries. Fix or honestly report the strict DSP deadline gate. Sustained output on an actual 48 kHz device remains necessary for Ticket 21.
4. Proceed through the roadmap's milestone order. Start Tickets 05–07 only after the benchmark freeze. Keep the compiled order-policy fixture, checked arithmetic, ownership, exact survivor order and declared output contracts intact.
5. Before announcing v0.3.0, complete matched Rust benchmarks, platform and safety reports, full CI, independent review, installable artifacts and a clean push. Publish exclusions and failed evidence with any remaining gaps.

## Reproduction commands

```sh
node bench/test_harness.mjs
node bench/v03/test_evaluator.mjs
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-mir --test semantics_matrix
SLIME_FUZZ_CASES=10000 cargo test --locked -p slime-lower --test ticket04_differential_fuzz --test word_fuzz
cargo test --locked -p slime-check --test invalid_source_corpus
RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 ./tools/ci.sh
# Optional Linux host sanitizer, with an ASan-capable Rust toolchain
RUSTC_BOOTSTRAP=1 bash tools/check_jit_asan.sh
```

The long CI command retains strict timing gates and can fail on this shared runner. Record the actual command, revision, passing counts and failures. The [verification log](docs/v0.3-dev1-verification.md) gives benchmark replay commands and test-specific limitations.

## Full CI at b67e7e8

The 2026-12-24 extended run used `source /tmp/env` to include the installed LLVM and Xvfb tools, followed by `RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 bash ./tools/ci.sh` at clean code revision `b67e7e8`. It passed **10 of 11 CI gates**. The Rust workspace recorded **193 passed, 1 failed, 0 ignored**. Strict workspace Clippy, benchmark checks, web, C and native runtime sanitizers, X11, the compiled 32-case importer and editor validation passed. The sole failed test was `ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit`.

| Callback block | Budget | Worst | Misses / 300 |
| --- | ---: | ---: | ---: |
| 64 frames | 1.333 ms | 2.091 ms | 4 |
| 128 frames | 2.667 ms | 2.548 ms | 0 |
| 256 frames | 5.333 ms | 4.477 ms | 0 |

The 25-edit series had p95 14.852 ms against a 20 ms limit. The deadline requirement is zero missed callbacks, so the release gate is still open. An earlier attempt on the same revision omitted `/tmp/env` and lacked `clang`, `wasm-ld` and `xvfb-run`. Its 4/11 result was a toolchain setup failure and is not the authoritative code result.
