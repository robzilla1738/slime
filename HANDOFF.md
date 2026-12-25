# Slime v0.3 handoff

**Resume on [`codex/v0.3`](https://github.com/robzilla1738/slime/tree/codex/v0.3) · [draft PR #1](https://github.com/robzilla1738/slime/pull/1) · `0.3.0-dev.2`**

**First patch** — Fix the [five independently reproduced compiler defects](docs/v0.3-open-call-order.md). Start with the two conflicting loans. All five pass source checking at `b5417a6`, the last implementation change at this handoff. The branch includes the subsequent documentation and evidence. Release qualification is open.

- [Completion checklist](docs/v0.3-remaining.md) covers every ticket, review, comparison and release decision.
- [Ticket status](#ticket-status) links to implementation evidence. [Development verification](docs/v0.3-dev2-verification.md) separates earlier full runs from focused results.
- [Roadmap](docs/v0.3-roadmap.md#12-release-and-publication) defines acceptance. The version string alone does not establish milestone closure.
- [Apex comparison](docs/v0.3-apex-comparison.md) records integrated fixes and the typed port. Keep the original game findings as historical repros.

## Start from GitHub

Use a fresh directory. The PR base `origin/main` lacks this work. An existing checkout may have a local branch named `main` pointing at the development commits. Compare commit IDs before continuing.

```fish
git clone --branch codex/v0.3 https://github.com/robzilla1738/slime.git slime-v03
cd slime-v03
git rev-parse HEAD origin/codex/v0.3
git status --short
tools/check_env.sh --verify
cargo build --locked -p slime-cli
```

Both hashes should match and status should be empty before edits. Use the [Linux preflight](docs/v0.3-linux-preflight.md) for toolchain pitfalls. The [Linux kit](docs/v0.3-install.md) is built separately. The archived smoke results at `ef12b32` and `bc17a87` describe earlier builds. Use commit `70c5170` for the v0.2.0 benchmark reference. Keep the PR draft and push further approved changes to `HEAD:refs/heads/codex/v0.3`.

## Ticket status

| Ticket | Current state | Next work |
| --- | --- | --- |
| 01 | Implemented, independent audit open | Reproduce clean v0.2 versus candidate benchmarks with pinned binaries and raw replay. Schema 5 preserves exact primary probabilities and explicit unavailable slots; formal comparisons still need approval and fresh baselines. |
| 02 | Completed compiled-WASM gate | Keep its 32 cases in CI. |
| 03 | Development contracts, evaluator and exact W2/W3 field parity implemented; freeze open | The [full field sweep](docs/v0.3-field-parity-evidence.json) matched 550 cases and 55,569,504 words, including handle lookups and a rejected one-bit control. The [scoped independent review](docs/v0.3-field-parity-review.md) covers this parity method. [W7's initial independent review](docs/v0.3-w7-review.md) found stale-consumer and registration controls; its strata contract was clarified before formal timing. The [W9 development registration](docs/v0.3-w9-ui-review.md) passed both actual GUIs. Complete independently held release registrations, W7 scripted repair trials and the W8 participant study, external method approval and fresh matched baselines. |
| 04 | Corpus and historical reductions implemented, review open | Review the [trust inventory](docs/v0.3-trust-inventory.md) independently and verify timing on a dedicated host. |
| 05–07 | Waiting for independent benchmark and safety review | Preserve the preregistered comparison and isolate each optimization. |
| 08 | [Release ledgers and reachability controls](docs/v0.3-release-size.md) | Reconcile remaining unattributed bytes and repeat across platforms. |
| 09–10 | [Three package exercises](docs/v0.3-generics.md) and [standard library](docs/v0.3-stdlib.md) | Distinct fixed-index borrows and partial initialization cleanup passed focused VM, JIT, native and WebAssembly tests; stream failure cleanup passed sanitizers. Native C typed views, including slices nested in tuples, arrays and active enum payloads, passed focused macOS and Linux callers. Nested patterns, generic enum payloads, finite layout checks, mutable range loans and source-order named calls have focused regressions. Independent review found further accepted call and loan programs with wrong behavior; fix [those exact cases](docs/v0.3-open-call-order.md) before release qualification. |
| 11, 13 | [Bounded native importer](docs/v0.3-native-importer.md) | Repeat worker, memory and throughput trials on independent hosts. |
| 12 | [Vendoring](docs/v0.3-offline-packages.md) and [upgrades](docs/v0.3-upgrade.md) | Independent package compatibility trials. |
| 14–15 | [Service and failure model](docs/v0.3-order-service.md) verified fixed-identity replies on both hosts. Only 11/40 Mac and 21/40 Linux runs met both original gates. No complete pair set qualified. Focused admission, allocation, delayed-acknowledgement, same-socket pipeline-order and shutdown-cutoff fixes are committed. | Paired controls isolate the old socket-expiry mechanism; the historical run has insufficient close-phase evidence for attribution. Aligned memory probes found startup V8/native capacity growth but not the later RSS trend. Repeat qualified runs after method registration. Physical power loss remains untested. |
| 16–17 | [Verified MIR reuse](docs/v0.3-incremental.md) and [source debugging](docs/v0.3-debugging.md) implemented | A 1,000-edit Linux trial at `fbc056b` passed parity, but 50k p95 was 477.342 ms. Checker and MIR identity rekeying now pass focused clean-oracle and Linux tests; independent review caught stale Replay capability and navigation hover reuse, both fixed with negative controls. One bounded last-clean snapshot improved a measured recovery edit from 123.021 to 76.671 ms with about 43 MB more transient RSS. The 50 ms target remains open. Run the final 1,000-edit release-candidate trial and debugger gate. |
| 18 | Compiled [CLI and editor parity](docs/v0.3-cost-api.md), ELF and WebAssembly body sizes | Stripped WebAssembly now has a verified linker sidecar with unchanged runtime bytes. A focused Lens probe reduced unassigned raw bytes from 30,948 to 734. Inlined code still has no distinct linked body. Repeat release-size gate on the release candidate. |
| 19 | [Offline Linux kit](docs/v0.3-install.md) and installed Lens SDK development smoke | A clean Linux x86-64 archive at `bc17a87` passed extracted-kit verification, offline examples, upgrade and rollback controls, and installed Lens C11, C++17 and WebAssembly clients. The first smoke stopped on a missing unversioned linker command; the corrected toolchain rerun passed. Complete two independent install and shipping exercises on the final candidate. |
| 20 | [Lens native clients](docs/v0.3-lens-native.md) and [W9 private GUI exercise](docs/v0.3-w9-ui-review.md) | Clean `38e06cb` passed six private cases and 14 selections on both offline HTML (89,174 bytes) and Linux X11 (129,304 bytes). The first X11 run hit the VM command timeout. The unchanged retry passed. Two missing system glyphs prevent a font parity claim. Verify full workloads, matched fonts, cold starts and fresh independently held release checks against both rivals separately per platform. |
| 21 | [GPU readbacks](docs/v0.3-metal.md), [typed resource contract](docs/v0.3-gpu-resources.md), [Apex port](docs/v0.3-apex-comparison.md) and [DSP trials](docs/v0.3-dsp-review.md) | Typed resources and Apex pass focused Metal, Dawn and Chrome checks, including forced shared-memory growth. Alternating warmed JIT callbacks now pass zero-allocation checks on macOS and Linux. A fixed-work Linux control reproduced timing spikes without Slime or audio, but did not attribute the earlier misses; the zero-miss gate is unchanged. Robert confirmed no physical Apple phone/tablet is available for presentation. Sustained 48 kHz output remains unverified. |
| 22 | Experimental Apple hardware evidence | Second machine, app, ABI and installer reproduction before support expansion. |

The [roadmap delivery sequence](docs/v0.3-roadmap.md#11-delivery-sequence) defines the dev.2, alpha, beta and release-candidate gates. Maintain supported native claims for Linux x86-64 until another platform has the required evidence.

## Immediate receiving-agent actions

1. Turn the [five programs](docs/v0.3-open-call-order.md) into failing regressions. Check loans at each argument's source position, including closures that capture an existing view. Unify argument evaluation and binding across ordinary calls, static methods, callbacks and defaults. Retain existing ownership and disjoint-range controls.
2. In parallel, secure independent approval of the [benchmark method](docs/v0.3-method.md), private registration and a separate [safety review](docs/v0.3-trust-inventory.md). Hold Tickets 05–07 until approval. Keep negative evidence, retired seeds and exclusions visible.
3. Follow the [remaining work](docs/v0.3-remaining.md) through the service, editor, DSP and distribution gates. Physical Apple mobile hardware is unavailable. Record that limitation and withhold unsupported presentation claims.
4. Use focused tests while implementing. Reserve full CI (includes Slimefall), the full Metal suite and long trials for one clean pinned candidate. Repeat a suite only for a relevant change or a failure. Record the exact revision, host, command, backend, raw output and exclusions.

## Reproduction commands

These existing controls cover the working cases around the defects. They do not reproduce all five failures by themselves.

```fish
cargo test --locked -p slime-lower --test e2e --test slice_views mutable_range_loans
cargo test --locked -p slime-lower --test e2e call_arguments_evaluate_once_in_source_order_before_formal_reordering
cargo test --locked -p slime-check --test negative_tests rejects_duplicate_named_and_positional_call_slots
```

Choose the relevant boundary checks for each change.

```fish
node bench/test_harness.mjs
node bench/v03/test_evaluator.mjs
cargo test --locked -p slime-llvm --test differential
cargo test --locked -p slime-mir --test semantics_matrix
env SLIME_FUZZ_CASES=10000 cargo test --locked -p slime-lower --test ticket04_differential_fuzz --test word_fuzz
cargo test --locked -p slime-check --test invalid_source_corpus
# Linux JIT boundary with an ASan-capable Rust toolchain
env RUSTC_BOOTSTRAP=1 bash tools/check_jit_asan.sh
```

Full candidate checks on their respective prepared hosts include the following. These commands cover only part of the [release checklist](docs/v0.3-remaining.md#candidate-and-publication).

```fish
# Linux x86-64
env RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 bash tools/ci.sh
# Metal host
node tools/slimefall/test_metal.mjs
```

## Historical full CI at b67e7e8

The later Linux run at `c47b281` passed 19/19 gates. Neither run qualifies the current implementation. See [dev.2 evidence](docs/v0.3-dev2-verification.md) and [dev.1 benchmark replay](docs/v0.3-dev1-verification.md).

The 2026-12-24 extended run used `source /tmp/env` to include the installed LLVM and Xvfb tools, followed by `RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 bash ./tools/ci.sh` at clean code revision `b67e7e8`. It passed **10 of 11 CI gates**. The Rust workspace recorded **193 passed, 1 failed, 0 ignored**. Strict workspace Clippy, benchmark checks, web, C and native runtime sanitizers, X11, the compiled 32-case importer and editor validation passed. The sole failed test was `ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit`.

| Callback block | Budget | Worst | Misses / 300 |
| --- | ---: | ---: | ---: |
| 64 frames | 1.333 ms | 2.091 ms | 4 |
| 128 frames | 2.667 ms | 2.548 ms | 0 |
| 256 frames | 5.333 ms | 4.477 ms | 0 |

The 25-edit series had p95 14.852 ms against a 20 ms limit. The deadline requirement is zero missed callbacks, so the release gate is still open. An earlier attempt on the same revision omitted `/tmp/env` and lacked `clang`, `wasm-ld` and `xvfb-run`. Its 4/11 result was a toolchain setup failure and is not the authoritative code result.
