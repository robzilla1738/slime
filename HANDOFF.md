# Slime v0.3 handoff

**Development PR** [codex/v0.3 → main](https://github.com/robzilla1738/slime/pull/1) (draft)

**Local development kit** `0.3.0-dev.2` at `ef12b32`

**Stable release** `v0.2.0` at `70c5170`

**Release status** Local development only. No v0.3 release tag or release candidate.

Start with the [current evidence](docs/v0.3-dev2-verification.md),
[roadmap](docs/v0.3-roadmap.md) and [installation](docs/v0.3-install.md).
Earlier [dev.1 results](docs/v0.3-dev1-verification.md) are historical.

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

## Receiving-agent checkpoint, 25 December 2026

Work continues on the draft [v0.3 PR](https://github.com/robzilla1738/slime/pull/1). `99fb67b` adds mutable range loans and `b5417a6` changes named-call evaluation order. Focused macOS and Linux VM/WebAssembly checks passed for their intended cases. **Independent review then found accepted calls with wrong results and unsafe aliasing.** Start with the exact repros in [open call and range findings](docs/v0.3-open-call-order.md). Keep the PR draft and do not treat these changes as release-ready. The broad Slimefall corpus, Metal suite, full CI and long benchmarks have not been rerun on this revision.

The next implementation priorities are the call/loan correctness defects, the editor's 50 ms diagnostic p95 target, and the service's unattributed later RSS rise. The strict DSP zero-miss gate still fails. The [editor](docs/v0.3-incremental.md), [service](docs/v0.3-order-service.md) and [DSP](docs/v0.3-dsp-review.md) evidence retain failed trials and focused controls. The [editor failure and A/B samples](docs/v0.3-editor-evidence/) are committed; additional ignored raw files under `target/v03-editor-evidence/` remain local development evidence.

Benchmark method approval, independently held W7/W8/W9 exercises, matched Rust/Blood baselines, two independent SDK installs, physical 48 kHz sustained output, final platform/safety reviews and the release-candidate gate suite remain open. Robert confirmed no physical Apple phone or tablet is available; mark mobile presentation unavailable. Do not tag v0.3 until the [roadmap release gates](docs/v0.3-roadmap.md) are verified.

## Immediate receiving-agent actions

1. Inspect local commits with `git log --oneline origin/main..HEAD`. Run `tools/check_env.sh --verify` for the new environment.
2. Read [the verification log](docs/v0.3-dev2-verification.md) before interpreting benchmark or CI numbers. Reproduce the joint Ticket 01 and 03 audit using the pinned manifests and archived raw runs. Seek review by someone other than the implementing agent. Keep failed controls and unsupported workloads visible.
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
