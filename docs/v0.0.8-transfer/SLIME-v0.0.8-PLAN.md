# Slime 0.0.8 release plan

**Approved planning baseline · Historical document**

See the [current handoff](README.md) for measured results and remaining work. The original plan predates the Linux-only fix list and references the source revision reviewed at the time.

[Repository at review][source] · [Development results][report] · [Handoff][handoff] · [Release rules][roadmap] · [Inherited 0.0.7 results][prior]

[Priorities](#1-what-to-do-first) · [Recording data](#why-the-last-result-failed) · [Screenshot decisions](#which-screenshot-ideas-improve-slime) · [Commands](#reproduction-entry-points-after-approval) · [Sign-off](#final-sign-off)

**Goal** — Make recording fast enough to leave on for a bounded incident, prove what happened across retries and crashes, and let a developer verify the fix from an installed Slime toolchain. Keep CPU execution useful without a GPU. A release recommendation requires evidence for the same frozen revision on the required hosts.

**Recommendation** — Start with two pipelined requests to the W5 order service and one reproducible recording-cost comparison. Prove that an optimization preserves every observation before applying it across the recorder. The best addition from the screenshots is a trustworthy compiler answer for the exact API, effects and example a developer is using. Fit it into the existing tooling work. Preserve Slime's syntax and keep a new UI framework and React server rendering out of 0.0.8.

**Review scope** — This plan covers the eight requested priorities. Approval would start engineering on `robzilla1738/slime`, branch `codex/v0.0.8`. The two-hour W5 endurance run remains deferred at the owner's request. Paid trials and publication each need a separate decision. This review used repository evidence only. No code changes or new benchmark runs were made.

## 1. What to do first

| Order | Priority | Work and accountable area | Evidence needed to close |
|---|---|---|---|
| 1 | Critical | [Recording overhead](#2-recording-overhead--critical) · runtime and storage | Both confidence bounds pass in all eight configurations with complete captures. |
| 2 | Critical | [HTTP, cancellation, recovery and ownership](#3-service-correctness-and-recovery--critical) · services and replay | Real socket schedules, independent SQLite checks and matching first failures. Zero false passes. |
| 3 | High | [Allocation, memory and copies](#4-resource-accounting-and-enforcement--high) · runtime and compiler | Enforced ceilings, measured peaks, byte counts and deliberate violations on both hosts. |
| 4 | High | [Sustained editor use](#5-sustained-editor-use--high) · editor and incremental compiler | 10,000 uninterrupted changes, bounded memory, correct diagnostics and an explanation of latency spikes. |
| 5 | High | [Compiler correctness](#6-compiler-correctness--high) · checker and backends | Broader generated families, independent answers and minimized regressions on each supported path. |
| 6 | High | [CPU, SIMD and selection](#7-cpu-simd-and-automatic-selection--high) · code generation and compute | Verified scalar, vector, worker and GPU execution, cost breakdown and recovery on real devices. |
| 7 | Medium | [Dispatch, diagnostics, installation and docs](#8-dispatch-and-the-developer-experience--medium) · product and tools | A clean install reaches a correct result, explains a failure and reproduces the repair offline. |
| 8 | Medium | [Release qualification](#9-automated-qualification-and-release-decision--medium) · CI and distribution | A verifier recomputes each required result and blocks stale, missing and regressed evidence. |

**Order of delivery**

1. **Freeze the baseline.** Recheck branch drift, tool versions, clean tree and prior failures. Run the existing smoke suite before edits. Register the workloads, limits, seeds, evidence paths and independent reviewer for each area. Capture the unmodified recording matrix on an idle host. Keep timing isolated from builds.
2. **Protect behavior before tuning.** Develop the first two tracks together. Add a failing real-socket case and independent state check, then profile a single bottleneck. Review the trace, first failure, before/after cost and any unknowns together. Stop performance work on a path that loses evidence.
3. **Extend coverage.** Apply the resource checks to each optimization. Run long editor sessions and compiler comparisons in separate jobs. Validate the scalar reference before expanding SIMD or changing automatic selection.
4. **Finish the installed experience.** Exercise Dispatch and compiler queries from extracted packages. Resolve documentation drift. Add checks to CI as each change lands, then integrate their results into one release decision.
5. **Freeze a candidate.** Rebuild every deliverable from that revision. Repeat the full matrix and preserve failures. If a fix changes the candidate, issue a new evidence set. Keep prior runs for comparison.

Each change should include a reproducer, the smallest useful patch, a known-good control, a deliberately bad control, a repeatable verification command and the affected measurements. Use separate commits for changes to measurement code and changes to runtime behavior.

## 2. Recording overhead · Critical

### Why the last result failed

The reviewed branch tip is [`6f1e67f`][source]. Only the three 0.0.8 planning and results documents changed after the [`28b25bc` Linux development run][results]. That cloud run passed 22 local CI steps on rerun and produced a verified local compiler and services receipt. The separate cost check missed **8 of 8** configurations. The following numbers are historical. They do not qualify the branch tip.

Ratios are **recorded ÷ default**. Higher throughput and lower latency are better. The [paired protocol][cost] uses 95% bootstrap intervals. The **lower throughput bound must be ≥0.90** and the **upper p99 latency bound must be ≤1.00** in every row. Decisions use unrounded values.

| Service | Clients | Throughput median | Lower bound | p99 median | Upper bound | Miss |
|---|---:|---:|---:|---:|---:|---|
| W5 | 1 | 0.7783 | 0.4483 | 1.4911 | 2.8115 | Both |
| W5 | 4 | 0.7478 | 0.4536 | 1.1545 | 4.2103 | Both |
| W5 | 16 | 0.8558 | 0.6282 | 0.9237 | 2.0449 | Both |
| W5 | 32 | 1.0252 | 0.6580 | 0.9230 | 1.5619 | Both |
| Shop | 1 | 0.7637 | 0.5982 | 1.0974 | 1.4679 | Both |
| Shop | 4 | 0.9959 | 0.8787 | 1.0890 | 2.6320 | Both |
| Shop | 16 | 1.0613 | 0.9678 | 1.1751 | 3.5040 | p99 |
| Shop | 32 | 1.0505 | 0.9652 | 0.9087 | 1.1005 | p99 |

All eight miss the tail-latency requirement. Six also miss throughput. Shop at 32 clients shows why medians alone mislead. Its median p99 improved by about 9%, yet the upper bound allows a 10% slowdown. A successful [offline audit][audit] confirms that the report is consistent. The budget verdict is a separate field.

### Work

- [ ] **Reproduce unchanged.** Build the same service twice with one release compiler, adding only `--record-runtime` to the second build. Use five alternating matched pairs per load, fresh processes and databases, 40 arms per service. Shop uses 10 setup purchases, 100 warmups and 1,000 timed retries on fresh sockets. W5 uses 32 warmups and 100 timed imports on persistent sockets. Preserve the 16 MiB capture limit, full startup-to-shutdown coverage, client timings, drain and flush costs.
- [ ] **Find the cost.** Start with W5 at 1 and 4 clients and Shop at 1 and 16 clients. Measure SQLite scans and serialization, heap and copy accounting, recorder lock wait and hold times, frame construction, redaction, checksums and flushing. Separate Shop connect, accept, send, read and close times using the separate four-client `--shop-phases` diagnostic and loopback controls. These are diagnostic runs. Use uninstrumented release binaries for the verdict.
- [ ] **Change one measured bottleneck at a time.** In [the recorder][recorder] and [SQLite store][store], first test reuse of bounded scratch space and elimination of redundant materialization. If lock contention dominates, prototype preparing immutable payloads outside the shared lock and publishing them in verified event order. Current code already reuses verified prefixes, reserves snapshot capacity and tracks active windows. Measure incremental benefit over those optimizations.
- [ ] **Check equivalence.** Compare ordered inputs, lifecycle events, prestate, reads, transaction intent and outcome, replies, row versions and redaction against a reference run and an independent database reader. Record allowed differences such as ports and timestamps. Exercise shrinking tables, concurrent writers, allocation failure, exact capacity and one byte over. No sampling, skipped snapshots, delayed unbounded queues, weaker durability or slower default build to improve ratios.
- [ ] **Retest all eight.** Keep every arm, original logs, failures and audit results. A missing arm, drop or changed receipt blocks success. Repeat on quiet physical Linux x86-64 and macOS ARM64. Preserve the separate short Shop capture-to-verdict p95 ≤1 s. The fixed-count recording comparison cannot establish sustained throughput.

**Decision rule** — Use the unchanged five-pair gate. The 100 timed W5 imports give little resolution at p99. Pre-register a separate longer, paired investigation on independent blocks when results are noisy. Retain the original verdict even if that investigation looks better. Use at least 30 randomized paired blocks for comparative performance claims. Revert any optimization that breaks replay, increases unbounded retention or merely moves work past the timer.

## 3. Service correctness and recovery · Critical

**Existing coverage** — [Recorder tests][pipeline] handle fragmented, identified HTTP/1.1 requests and a queue of 64 pending exchanges behind an active request. [W5][w5] already has persistent connections, a writer queue and slot generations. [Shop][shop] and [Dispatch][dispatchserver] normally close after one request. Repeated keep-alive calls, actual pipelining and close-after-response behavior need distinct tests.

| Real schedule to add or extend | Independent observation and required outcome |
|---|---|
| Send A and B on one W5 socket before reading A's reply. Repeat with fragmented headers and bodies, coalesced writes, a second connection and slow reads. | Log send and receive order. Use a deterministic barrier to verify the second request reached the socket before the first response was sent. Compare each ordered response to the intended request and committed rows. A sequential exchange cannot pass as a pipeline. |
| Split the next request across reads, disconnect mid-body, reuse a slot, repeat a wire ID or omit it. Exercise the 256-request connection limit and the recorder's separate 64-pending boundary. | No response reaches a new socket generation. Incomplete or ambiguous capture reports a gap. Exercise limits directly in the recorder when the application cannot reach that depth. Shop and Dispatch must close cleanly without a phantom second mutation. |
| Cancel before admission, while queued, while waiting on a writer, or at a pre-commit barrier. Lose the reply after commit and restart. | Observe the actual disconnect and transaction outcome separately. Under a rollback-on-cancel contract, a proven cancelled commit fails. A committed operation with a lost reply returns the original receipt on identical retry. A conflicting reuse is rejected. |
| Interrupt Shop at `before_begin`, `after_begin`, `after_receipt`, `before_commit` and `after_commit`. Interrupt recovery at `recovery_before_commit`. Repeat Dispatch's five termination points and W5 storage/split-transaction cases. | Reopen SQLite independently before retry, after retry and after a second restart. Require atomic state, no duplicate charge or outbox event, correct ledger, recovered capacity and idempotent recovery. Limit claims to process crashes. |
| Interleave same-body purchases with different keys, shared W5 commits, retries, a competing writer, a missing read and a delayed completion. | Verify per-key receipts, row versions and ordered batch membership. Keep shared reads and costs unassigned without direct evidence. A missing ownership proof remains inconclusive. |

**Ownership design** — Use the connection generation and within-connection sequence to identify the wire exchange. Keep the business idempotency key separate. Correlate the admitted writer job with its lifetime and the transaction handle/generation at the writer. Record explicit membership for multi-request batches. Check membership against successive snapshots and final SQLite rows. Never infer one owner from body equality, arrival order or the last live request. If new evidence is required, version it and test old archives with the old coverage limits.

**Proof rules**

- [ ] Extend [the repair campaign][campaign] and [Purchases][purchases]. Retain 102 native variants **per service** for Shop, W5 and Dispatch, split 34 correct, 34 faulty and 34 incomplete. Preserve the separate 102 Purchases edits. Add held-out schedules and an independently authored contract beyond the current arithmetic mutations.
- [ ] Compare `slime prove`, retained `slime test --offline`, the companion test and MCP on verdict, first wrong request, expected/observed value, missing evidence and cleanup. Keep the live concurrency audit separate from serial replay. An earlier proven violation wins even if a retry repairs the final state. With no proven violation, missing mandatory ownership yields `missing_input:transaction_ownership` and exit 4. Malformed evidence is an error. Only fully evidenced, supported cases may pass.
- [ ] Use synthetic private data. Check query, path, headers, nested and unstructured values, shared state, retention and truncated captures before export. Round-trip an approved sanitized case between independent Mac and Linux installations in both directions. A damaged case must block success.
- [ ] Reproduce Mac W5 failures with the matched echo control and native runs separately. Preserve the five-second startup deadline, 40 ms shutdown trigger, submission minimum, 16 steady clients, 80 fresh burst connections, partial disconnects and zero unexpected errors. Retain every reset and correlate it with accept, write and close events. Run the standalone 30-second stress check and independently reconcile acknowledged IDs and committed imports even on failure. Verify TLS disconnect recovery, Relay reconnect, handle lifetimes and child exits.
- [ ] Separately run the W5 ladder at 1, 4, 16 and 32 clients, five 30-second trials per load and implementation after five seconds of warmup. Preserve matched durability, paired references, p99 ≤100 ms, zero unexpected errors, intact data and no leaks. The 7,200-second endurance requirement stays open until authorized.

**Exit** — Zero false acceptances, missed supported positives or first-divergence disagreements. No attribution beyond the observed scope. Every retained defect must have a control that demonstrates the correct fix.

## 4. Resource accounting and enforcement · High

Build on [the Dispatch ledger][resources], `bench/v008/cases/{heap,shop_heap}.py`, `bench/v008/verify/heap_evidence.py` and the compiler's existing `@no_alloc` checks.

- [ ] **Make costs attributable.** Measure allocation count and bytes, live and peak bytes, bytes retained at reply, owned HTTP copies, recorder memory, SQLite snapshot bytes and handle lifetime. Separate generated Slime allocations from runtime, SQLite and host allocations. Track worker transfers, Wasm growth, GPU buffers and readback separately. Overlapping process-wide request windows can count the same work twice. Never sum them as per-request totals.
- [ ] **Reduce demonstrated waste.** Profile materialization of HTTP fields, byte-at-a-time request assembly, repeated map copies, temporary rankings and recorder buffers. Test bounded reuse or scoped views where lifetime checks permit. Prove release on rollback, cancellation, error and shutdown. After a large workload, repeat a small workload and check whether the process releases excess capacity.
- [ ] **Enforce each layer.** Check transitive allocations and effects at compile time. Inspect link maps, dependencies, loaders and idle work in default builds with recording off. Measure simultaneous process-tree RSS with sample gaps and platform limitations disclosed. Compare actual protected artifacts with a pinned, comparable build. Count non-system dependencies such as packaged Linux SQLite.
- [ ] **Test the limits.** Accept exact limits. Force one extra allocation, one extra copy, one byte over, a hidden child, missed samples, a busy worker and a missing counter. A confirmed violation fails. Missing required readings block a pass. Preserve current contract limits and establish any new ceiling from reviewed baselines before trying to optimize it.

| Protected workload | Required check |
|---|---|
| Shop | ≤5 MiB download, ≤64 MiB peak process-tree RSS at 32 clients. Durable cold, warm and retry p95 ≤50, 5 and 2 ms respectively. |
| Dispatch | 100,003 points, ≤1 MiB gzip browser payload with dataset separately itemized, ≤5 MiB fully provisioned native non-system download. Preserve the local idle guard of 5% of one core. |
| Orbit | 100,003 particles, ≤50,000 gzip bytes for the offline HTML and a 64 KiB input log. Preserve recovery and visual quality. |
| Distribution | Native toolchain <15 MiB and offline SDK <10,000,000 bytes per primary host. Report installed bytes separately. |

**Exit** — Every limit names its scope, unit, evidence and response to failure. Reproducible protected regressions over 5% require review and a measured recovery plan even below an absolute ceiling. Keep the smaller historical reference visible.

## 5. Sustained editor use · High

The Linux [250-save run][results] recorded comment/private p95 of **15.706/23.938 ms**, with maxima of **31.488/163.268 ms**. Earlier [Mac external saves][maceditor] missed both limits while the optional descriptor handoff met them locally. The [100,000 mixed edits][mixed] included deliberate restarts. They establish a different property from uninterrupted memory stability.

### Test design

1. **Keep the historical control.** Run [F100][f100], the 100,000-line fixture, for 10,000 alternating watched test edits. Verify every generation against all 1,000 expected test results. Preserve RSS sampling every 100 changes on the same repaired state. Compare the upper median at changes 100–1,000 with 9,100–10,000. Growth is `late / early − 1`.
2. **Exercise real saves.** Use the existing [disk driver][disk] for 2,500 rounds on the 1,000-route fixture. Each round contains four changed saves and one identical save. Require **10,000 changes, 2,500 identical saves and 10,000 corresponding watcher results** in one session. Retain stale-write rejection, cold revision checks and diagnostic recovery. Time through the later of HTTP completion and watcher result. Measure the external watcher, cooperative Mac handoff and in-memory buffer separately.
3. **Proposed additional coverage.** Add a seeded, uninterrupted 10,000-change history with distinct contents and comparable checkpoint states. Mix private edits, renames, signature changes, generated inputs, reverts, broken code and repairs. Include at least 500 planted failures. Check against clean results outside timing. Track watcher, language server, editor and combined tree separately. Keep cache corruption and restart tests in another run.
4. **Account for spikes.** Retain ordered timings and p50, p95, p99 where supported, maximum, counts over budget and the slowest events with source revision. Correlate filesystem acquisition, wakeup, queueing, checking, reconciliation, cache size, disk churn, CPU and RSS. Do not sum overlapping phases. Investigate the largest events and repeated clusters. Reproduce under quiet and loaded conditions separately. Keep outliers in the report.

**Exit** — F100 resident memory ≤2 GiB and growth <10% across equivalent warm windows. Preserve the existing watcher metric, report peak sampling limitations and add OS high-water data where available. No silent restart, stale write, lost diagnostic or incorrect reuse. Required warm p95 limits follow the [scorecard][score].

| Comment | Private diagnostics | Signature affecting 10–50 callers | Private edit through last required test | Warm-service CLI | W7 native consumer | Studio first correct frame |
|---:|---:|---:|---:|---:|---:|---:|
| 20 ms | 30 ms | 150 ms | 250 ms | 100 ms | 2 s | 150 ms |

Use separate drivers for operations outside the disk-save trace. Require 100 independent interactive observations per stratum and host, 100 cold starts and 1,000 warm operations for the applicable measures. A p99 claim needs at least 1,000 observations. A long session alone cannot establish independence.

## 6. Compiler correctness · High

[The current full suite][conformance] covers 100,000 distinct generated positive bodies and 10,000 rejections, plus curated cases. The Linux report lists 110,013 source records and 400,112 backend executions. The primary generator uses six families and one input per positive function. Increasing its seed count alone leaves important combinations untested.

- [ ] Keep the fixed corpus and counts. Add versioned, seed-replayable families with multiple inputs per body, nearby invalid variants and held-out seeds. Record unique bodies separately from data points, backend calls, traps and unsupported paths.
- [ ] Combine checked overflow, boundary shifts and division, signed zero, rounding, subnormals, infinities and NaN classification with nested records, generics, empty slices, UTF-8 boundaries and moved owners. Exercise zero-trip loops, early returns, aliasing, returned views, effectful callbacks, cleanup on panic, channel timeout versus delivery, cancellation, FFI layout and target switches.
- [ ] Compare VM, Cranelift JIT, optimized native LLVM and Wasm against an independent reference. Use exact integer calculations, binary floating-point expectations under the declared policy, literal diagnostic codes and spans, observable effect sequences and legal schedule outcomes. Match the [specified backend limits][semantics]. A Wasm `unreachable` cannot prove the precise trap cause. Documented refusals such as E0426 count separately.
- [ ] Reduce mismatches to a source file, input, seed, compiler identity and expected outcome. Add each minimized result to a permanent fast suite. Run sanitizer, leak, race and scheduling checks on supported hosts. Keep the million-case rotation separate from fixed qualification.

**Exit** — Every required supported observation agrees with its independent answer. Reject wrong-code, wrong-diagnostic, missing observation, hang and crash cases. A shared lowering error can affect all backends, so include hand-scored traps and a deliberately changed result to test the verifier.

## 7. CPU, SIMD and automatic selection · High

**Keep three paths distinct.** [Native SIMD][compute] currently exposes forced entry points for eligible two-input `f32` maps. The generated web loader can choose among eligible implementations. [Dispatch][selector] has its own integer ranking scheduler. Its `score` and `best` kernels are outside the current native float subset.

1. **Improve the CPU baseline.** Profile scalar ranking, temporary arrays, chunking, worker startup, partition copies and final reductions. Measure dense and alternating retain and handle versus plain-array operations on ARM64 and physical x86-64. Keep a fast scalar path for tiny and one-off calls.
2. **Prove SIMD execution.** Run the existing seven-map native suite, disassemble objects and retain vector-instruction mutation checks. Verify unaligned-to-vector but valid inputs, disjoint outputs, overlap refusals, short arrays, odd tails and strict intermediate rounding. Prototype an opt-in scalar/SIMD choice only for proven eligible kernels. Keep explicit modes. Consider integer vector ranking only after profiling shows a net benefit and exact tie behavior is proven.
3. **Measure selection end to end.** Sweep 0, 1, 37, lane and workgroup boundaries ±1, 4,096, 100,003 and 1,000,000 elements. Separate cold, warm, resident and streaming scenarios. Include setup, queueing, uploads, worker messages, completion, reduction, readback and recovery. Explain eligible and rejected paths, fallback and predicted versus actual cost. Invalidate stale timings on device, layout, numerical policy or workload changes. Never repeat a side effect for calibration.
4. **Force failures.** Reject unsupported forced modes clearly. Exercise unavailable workers, constrained memory, device loss before submission, during execution, after completion and during readback. Discard stale completions and publish one answer per generation. Recover pure work on CPU. No reservation can run twice.
5. **Qualify hardware.** Require exact integer winners including ties, empty results and permutations. Check Orbit against frozen float tolerances and long-run invariants. Require physical ARM64 and x86-64 execution, an Apple GPU and a separate discrete family. Keep simulated counters separate. An energy claim requires calibrated measurements at matched quality.

**Exit** — On each required GPU profile, 1,000 resident Dispatch queries at 100,003 points must meet p99 ≤16.67 ms and ≤64 B result readback per query. Report initial upload separately. Verify CPU output and transfer accounting independently. Run both selector comparisons, with and without workers, using eight warmups and 30 randomized blocks per cell. Preserve the 0.025 ms floor. Report the existing selector stretch verdict separately — within 10% of the fastest eligible median in ≥90% of measurable cells, none over 25% slower and no unexpected fallback. Report setup cost and break-even usage.

## 8. Dispatch and the developer experience · Medium

### Which screenshot ideas improve Slime?

The screenshots are developer impressions and design prompts. They supply no comparative benchmark evidence. The recommendations below come from checking those ideas against this branch.

| Idea | Decision for 0.0.8 | Practical change |
|---|---|---|
| Ask the compiler for exact APIs, docs and examples | **Adopt first** | Extend `slime context` and the existing MCP and editor surfaces with a target-aware, unambiguous lookup and an example verified against the installed compiler. |
| Compile-time effects and injectable dependencies | **Strengthen existing behavior** | Slime already infers private helper requirements, declares public `uses` and binds providers with `with`. Show the call chain and binding that introduce or satisfy each requirement. Keep package imports distinct from effects. |
| Keep function signatures readable | **Use tooling** | Collapse long effect lists in the editor with an expandable explanation. Test nested fixed clocks, private helpers, callbacks and missing public declarations. Keep checked public boundaries. Defer a new `needs` keyword or generalized dependency injection. |
| Explicit ownership with inferred lifetimes | **Keep and explain** | Surface where a loan starts, where a move occurs, when a view expires and when `from` is needed. Retain `take`, `mut` and inference for simple origins. |
| Immutable locals and thread safety | **Keep today's default** | [Slime already rejects][immutability] assignment through ordinary `let` with E0405. Pair `let` and `let mut` examples. Test the screenshot's compound assignment. Keep separate race, alias and task-capture checks. Local immutability alone cannot prove thread safety. |
| Short edit/test loop and integrated tests | **Measure and improve** | Use Slime's existing `test`, watch mode and clean comparisons. Track time to the last required test. Explain which checks ran, which reused evidence and why. |
| Packages, FFI and setup friction | **Fix in the installed path** | Diagnose missing tools and incompatible dependencies before a build. Show the exact missing component, detected version, affected target, corrective action and verification command. Test a real C and Rust consumer. |
| Tiny native UI | **Limit to Dispatch** | Exercise existing AppKit and GTK viewers, startup cost and dependencies. Defer a general widget framework until the example and user trials establish demand. |
| React server rendering or a rewrite | **Defer** | The screenshot identifies no blocked Slime workflow. Dispatch already has an offline browser and authoritative native service. Revisit only with an actual application, required JS compatibility and a measured deployment budget. |

### Proposed compiler lookup

Today [`context.rs`][context] loads a native graph, takes the first matching name in a symbol search and can offer a generic snippet. The [0.0.6 capability page][capdocs] lists no source methods for `Net` or `Fs`. The [0.0.8 checker][caps] registers `Net.tcp_connect` and `Fs.open`, among others. A versioned answer would fix a concrete source of confusion.

- [ ] Make the existing lookup accept an explicit compilation target without changing the existing symbol argument. Keep old clients working. Return package, selected target, source digest and span, full signature, parameter modes, return origin, inferred/declared effects and applicable allocation restrictions. Distinguish a compiler fact, authored documentation and an illustrative snippet.
- [ ] **Acceptance example** — Query [`dispatch_score.score`][scorefn] and show `pub fn score(p: Point, @uniform query: Query) -> Rank`, its `@cpu_gpu` attribute and the real tie-break test using `best`. A duplicate symbol must return choices in the new lookup. A changed dependency or target must invalidate the answer. Missing docs or a verified example remain visibly unavailable.
- [ ] Use a small verified example index and the compiler's capability definitions to check 0.0.8 documentation. Preserve historical docs with a version label. For E0315, show the private helper path and the public boundary. Demonstrate that `Clock.Fixed` supplies a frame delta and does not stand in for wall time.
- [ ] Compare CLI JSON, editor navigation and MCP across 1,000 held-out edits in addition to the generated parity suite. Check stale locations, same-named packages, changed effects and layouts, embedded assets and both targets. Require semantic agreement and no invented examples. Measure lookup and save overhead.

### First-use acceptance

1. Walk through [Dispatch][dispatch] outside the checkout from both standard and compact installs and the offline SDK. Verify version, PATH, dependencies and checksums. Provide a CPU-first path with a useful result within 60 seconds after installation, a five-minute offline exercise and a ten-minute full walkthrough. Time setup separately.
2. On the small map, point 7 wins the tie with 11. Two clients race for 7. Exactly one gets the committed 201 and one a 409. Drop the winning reply, reload and retry. Recover identical bytes with one reservation, one version increment and one reservation event. Point 11 now wins. Cancel twice and verify one restoration to 7. The offline map can search but cannot confirm a reservation.
3. Replay the [three builds][incident]. The receipt-only patch fails on the first wrong durable write. The full-map copy passes behavior but opens 32 handles against 30. The repair passes both. Keep handle count, measured copy bytes and time as distinct claims.
4. Verify sandboxed browser file-origin behavior, keyboard and list navigation, screen-reader status, reduced motion, stale/offline states and device loss. Check resize, IME and file picking on each desktop prototype. Retain the earlier managed-browser file restriction as unresolved until a supported real session passes.
5. Use the original 0.0.6 and 0.0.7 archives, lockfile migration, rollback, pin restoration and offline installs. A rebuilt 0.0.7 archive cannot certify the original. Test two independent offline installations and a five-person onboarding pilot. Record time to success, retries and confusing steps. Keep the very early preview warning and distinguish available downloads from development builds.

## 9. Automated qualification and release decision · Medium

Extend [the workflow][ci], [qualification script][qualify] and [receipt verifier][receipt]. Keep the existing smoke and full compiler/service receipts scoped to what they actually run. Add a separate release summary that consumes them alongside independently verified timing, hardware and installation evidence.

| When | Run | What blocks progress |
|---|---|---|
| Each proposed change | Existing CI and smoke, targeted failing and passing controls, short pipeline, editor and selector checks, evidence mutation tests | Wrong answer, lost coverage, misleading verdict, changed reference without review or failed required CI job |
| Scheduled development | Rotate generated seeds, mixed histories, recovery and cancellation schedules, resource controls and sustained F100. Reserve quiet time for performance jobs. | New mismatch or persistent regression gets a minimized case and an owner. Keep incomplete jobs visible. |
| Frozen candidate | Full workflow on both primary hosts, complete suites and dedicated hardware runs, original upgrades, reproducible packages and independent reinspection | Any required failure, absent evidence, unreviewed regression, mixed revision or deferred required test blocks a release recommendation. |

### Verification contract

- [ ] For each gate retain source revision, clean-tree state, build flags, compiler and executable digests, host and device, toolchain, inputs, seed, order, command, thresholds, raw timestamps, samples, logs, reviewer and known gaps. Bind per-host binaries to the same source. Keep standard, compact and SDK identities distinct. Keep sensitive raw evidence private.
- [ ] Recompute verdicts from raw data. Test a swapped executable, altered threshold, missing sample, duplicate run, truncated trace, wrong host, changed job settings, smoke presented as full and a verified report with `within_budget=false`. Only actual required passes count. Distinguish a demonstrated failure, insufficient evidence and a broken runner.
- [ ] Show one row per workload and host with baseline, candidate, interval, limit, delta, status and evidence path. Preserve all failed attempts. A reproducible false acceptance stops qualification immediately. Disable affected reuse or selection and rerun fresh checks. Revert a regressing optimization independently of its regression test.
- [ ] Keep CI selection advisory. Retain the 10,000-transition selection test and 100,000 mixed edits, including interruption, corruption and restart controls. Shadow full CI over at least 100 representative changes and 20 independent downstream failures. Require zero missed failures, real weighted runner minutes, fallback frequency and warm p95 ≤90 s for eligible application changes after runner readiness. Treat 35% lower weighted minutes as a goal. Re-review the pinned workflow in `bench/v008/ci/audit.py` after workflow edits. Always run full release CI.

### Reproduction entry points after approval

Use [the fresh-host instructions][setup] and [distribution guide][dist]. Check Rust ≥1.98, Clang/LLVM and LLD 23, Node 24, Python ≥3.11, SQLite, OpenSSL and platform prerequisites. Set up the pinned tools and build the editor web bindings before real saves. Run from the checkout root with fresh output directories. These are existing entry points. The new schedules, instrumentation, lookup and release summary above still need implementation.

```bash
# Initial check before code changes
git status --short --branch
git rev-parse HEAD
cargo fetch --locked
bash bench/v008/qualify.sh smoke

# Quiet, sequential editor checks
bin="$PWD/target/release/slime"
out=$(mktemp -d "$PWD/target/editor-review.XXXXXX")
node bench/v06/watch.mjs "$bin" 1000 10000 --trace > "$out/watch.jsonl"
node bench/v06/editor-save.mjs "$bin" 1000 2500 > "$out/saves.jsonl"
node bench/v008/editor/verify-save.test.mjs "$bin" "$out/saves.jsonl"
node bench/v008/editor/verify-save.mjs "$bin" "$out/saves.jsonl"

# On the final frozen candidate, separate from performance trials
bash bench/v008/qualify.sh full
# Set evidence_directory to the single directory printed by that run.
read -r -p 'Full evidence directory? ' evidence_directory
python3 -B bench/v008/verify/receipt.py verify full "$bin" "$evidence_directory"
```

Use the [full paired recording commands][paired] for both services. Keep the benchmark exit code and the offline verifier's result even when one fails. For all campaigns, verify under the original environment and job settings. Never combine partial runs to fill gaps.

### Final sign-off

| Evidence still needed | Rule |
|---|---|
| Physical Linux x86-64 and macOS ARM64 | Run the full workspace, compiler, services, editor, docs, installation and resource matrix. Compare independent cold Wasm hashes for policy, importer and Orbit. Preserve Windows COFF checks, platform UI tests and the 30-minute Studio and audio checks. |
| External verification | Require a second operator for portable reproduction, matched hardware and independent review for comparative claims. No electrical claim without a calibrated meter. The 1,200-attempt, two-provider study requires cost approval before paid runs. No agent productivity claim from generated parity tests. |
| Deferred endurance | Keep the two-hour W5 run open. When authorized, require exercised 429 and 503 paths, disconnect and recovery windows, valid telemetry, 20,000 sampled receipts, reconciliation, no leaks and <10% retained RSS growth. Short tests cannot close it. |
| Release materials | Reconcile every open 0.0.7 issue, archive checksums, version metadata, migration, examples, site, playground, warnings and uncut demo. Update the 0.0.8 report and handoff with exact reproducers, losses and untested targets. Preserve prior releases. |

**Decision for this review** — Approve the eight tracks with the narrow compiler lookup and diagnostic improvements in section 8, or identify changes to the scope. The first engineering deliverable would be the baseline matrix and a real W5 pipeline reproducer. Merging to main, tagging and publication remain separate decisions.

[source]: https://github.com/robzilla1738/slime/tree/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991
[report]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-report.md
[handoff]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-handoff.md
[roadmap]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-roadmap.md#release-decision
[prior]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.7-report.md
[results]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-report.md#editor-saves-and-recording-cost-at-28b25bc
[cost]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/cases/record_perf.md
[audit]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/cases/record_perf_verify.md
[recorder]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/runtime/slime-rt-record/slime_runtime_record.c
[store]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/runtime/slime-rt-store/slime_store.c
[pipeline]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/runtime/slime-rt-record/test_runtime_policy.c#L356-L441
[w5]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/order_service/slime_native/src/main.slime
[shop]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/slime_shop/server/main.slime#L907-L1034
[dispatchserver]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/dispatch/server/dispatch.slime#L571-L605
[campaign]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/cases/README.md
[purchases]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/cases/purchases/README.md
[resources]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/resources/README.md
[maceditor]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-report.md#cooperative-disk-watching-on-macos
[mixed]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/selection/README.md#mixed-histories
[f100]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v06/f100/README.md#long-run-memory-and-diagnostic-checks
[disk]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v06/editor-save.mjs#L165-L210
[score]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-roadmap.md#scorecard
[conformance]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/conformance/README.md
[semantics]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-semantics.md
[compute]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/compute/README.md#force-a-native-simd-map
[selector]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/dispatch/compute/README.md
[immutability]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/crates/slime-check/src/checker.rs#L2624-L2643
[context]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/crates/slime-cli/src/context.rs
[capdocs]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/spec/04-capabilities-and-worlds.md#L9-L24
[caps]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/crates/slime-check/src/checker.rs#L9859-L9905
[scorefn]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/packages/dispatch_score/src/lib.slime
[dispatch]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/dispatch/README.md
[incident]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/apps/dispatch/replay/README.md
[ci]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/.github/workflows/ci.yml
[qualify]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/qualify.sh
[receipt]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/bench/v008/verify/receipt.py
[setup]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-handoff.md#fresh-host-setup
[dist]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/tools/dist/README.md
[paired]: https://github.com/robzilla1738/slime/blob/6f1e67f8d11bb0c5a80480a3040f16ef7cd1d991/docs/v0.0.8-report.md#how-to-read-the-paired-trials
